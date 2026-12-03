use std::{cell::RefCell, collections::VecDeque, rc::Rc};

use serde_json::{Value, json};
use slint::ComponentHandle;

use super::{
    super::IncomingReview, Controller, Deck, MainWindow, Workspace, manual, model, string, title,
};

#[derive(Default)]
struct Session {
    queue: VecDeque<String>,
    playlists: Vec<String>,
    last_tags: String,
    saved: usize,
    skipped: usize,
}

impl Session {
    fn advance(&mut self, saved_tags: Option<&str>) {
        if self.queue.pop_front().is_none() {
            return;
        }
        if let Some(tags) = saved_tags {
            self.saved += 1;
            if !tags.trim().is_empty() {
                self.last_tags = tags.to_owned();
            }
        } else {
            self.skipped += 1;
        }
    }

    fn result(&self) -> String {
        format!(
            "{} reviewed · {} left in Incoming for later",
            self.saved, self.skipped
        )
    }
}

pub(super) fn bind(ui: &MainWindow, app: &Controller) {
    let session = Rc::new(RefCell::new(Session::default()));
    let review = ui.global::<IncomingReview>();
    let app_start = app.clone();
    let state = session.clone();
    review.on_start(move || {
        let Some(ui) = app_start.ui() else { return };
        let workspace = app_start.state().borrow();
        let queue: VecDeque<_> = workspace
            .visible
            .iter()
            .filter(|id| {
                workspace
                    .catalog
                    .track(id)
                    .is_some_and(|track| track["incoming"] == true && track["archived"] != true)
            })
            .cloned()
            .collect();
        if queue.is_empty() {
            app_start.notice("No visible incoming tracks to review.", false);
            return;
        }
        let mut choices: Vec<_> = workspace
            .catalog
            .playlists
            .iter()
            .filter(|playlist| manual(playlist))
            .map(|playlist| {
                let mut names = vec![string(playlist, "name").to_owned()];
                let id = string(playlist, "id").to_owned();
                let mut parent = string(playlist, "parentId");
                // Catalog playlist editing disallows cycles; cap malformed imported ancestry.
                for _ in 0..12 {
                    let Some(folder) = workspace.catalog.playlist(parent) else {
                        break;
                    };
                    names.push(string(folder, "name").to_owned());
                    parent = string(folder, "parentId");
                }
                names.reverse();
                (names.join(" / "), id)
            })
            .collect();
        choices.sort_by(|x, y| {
            x.0.to_lowercase()
                .cmp(&y.0.to_lowercase())
                .then_with(|| x.cmp(y))
        });
        drop(workspace);
        let mut state = state.borrow_mut();
        let last_tags = std::mem::take(&mut state.last_tags);
        *state = Session {
            queue,
            playlists: choices.iter().map(|(_, id)| id.clone()).collect(),
            last_tags,
            ..Session::default()
        };
        let review = ui.global::<IncomingReview>();
        review.set_playlist_names(model(
            std::iter::once("Don’t add to a playlist".into())
                .chain(choices.into_iter().map(|(name, _)| name.into()))
                .collect(),
        ));
        review.set_playlist_index(0);
        review.set_open(true);
        show_track(&app_start, &mut state);
    });

    let app_play = app.clone();
    let state = session.clone();
    review.on_audition(move || {
        if let Some(ui) = app_play.ui()
            && let Some(id) = state.borrow().queue.front()
            && ui.global::<IncomingReview>().get_can_audition()
            && !ui.global::<Workspace>().get_busy()
        {
            let deck = ui.global::<Deck>();
            let review = ui.global::<IncomingReview>();
            deck.invoke_audition_id(id.as_str().into(), false);
            review.set_audition_error(if deck.get_error() {
                deck.get_message()
            } else {
                "".into()
            });
        }
    });
    let app_skip = app.clone();
    let state = session.clone();
    review.on_skip(move || {
        if let Some(ui) = app_skip.ui()
            && !ui.global::<Workspace>().get_busy()
        {
            stop_current_audition(&ui, &state.borrow());
            let mut state = state.borrow_mut();
            state.advance(None);
            show_track(&app_skip, &mut state);
        }
    });
    let app_close = app.clone();
    let state = session.clone();
    review.on_close(move || {
        if let Some(ui) = app_close.ui()
            && !ui.global::<Workspace>().get_busy()
        {
            stop_current_audition(&ui, &state.borrow());
            state.borrow_mut().queue.clear();
            close(&ui);
        }
    });
    let app_save = app.clone();
    let state = session.clone();
    review.on_save(move || {
        let Some(ui) = app_save.ui() else { return };
        if ui.global::<Workspace>().get_busy() {
            return;
        }
        let review = ui.global::<IncomingReview>();
        let rating = review.get_rating();
        let add_tags = review.get_add_tags().trim().to_owned();
        let mut payload = {
            let state = state.borrow();
            let Some(id) = state.queue.front() else { return };
            let index = usize::try_from(review.get_playlist_index()).unwrap_or_default();
            json!({"id": id, "playlistId": index.checked_sub(1).and_then(|i| state.playlists.get(i))})
        };
        if rating == 0 {
            payload["rating"] = Value::Null;
        } else if (1..=5).contains(&rating) {
            payload["rating"] = json!(rating);
        }
        if !add_tags.is_empty() {
            payload["addTags"] = json!(add_tags.as_str());
        }
        review.set_error("".into());
        let this = app_save.clone();
        let state = state.clone();
        app_save.run_action("commitIncomingReview", payload, move |result| {
            let Some(ui) = this.ui() else { return };
            match result {
                Ok(_) => {
                    let mut state = state.borrow_mut();
                    stop_current_audition(&ui, &state);
                    state.advance(Some(&add_tags));
                    show_track(&this, &mut state);
                    this.refresh();
                }
                Err(error) => {
                    ui.global::<IncomingReview>().set_error(format!("{error:#}").into());
                }
            }
        });
    });
}

fn close(ui: &MainWindow) {
    ui.global::<IncomingReview>().set_open(false);
    ui.invoke_focus_table();
}

fn stop_current_audition(ui: &MainWindow, session: &Session) {
    let deck = ui.global::<Deck>();
    if deck.get_auditioning()
        && session
            .queue
            .front()
            .is_some_and(|id| deck.get_track_id() == id.as_str())
    {
        deck.invoke_stop_audition();
    }
}

fn show_track(app: &Controller, state: &mut Session) {
    let Some(ui) = app.ui() else { return };
    let review = ui.global::<IncomingReview>();
    while let Some(id) = state.queue.front() {
        let workspace = app.state().borrow();
        if let Some(track) = workspace.catalog.track(id)
            && track["incoming"] == true
            && track["archived"] != true
        {
            review.set_track_id(id.as_str().into());
            review.set_title(title(track).into());
            review.set_artist(string(track, "artist").into());
            let mut details = Vec::new();
            if let Some(bpm) = track["bpm"].as_f64().filter(|bpm| *bpm > 0.0) {
                details.push(format!("{bpm:.1} BPM"));
            }
            if let Some(key) = track["key"].as_str().filter(|key| !key.is_empty()) {
                details.push(key.to_owned());
            }
            review.set_details(details.join("  ·  ").into());
            review.set_can_audition(track["missing"] != true);
            review.set_current_rating(
                track["rating"]
                    .as_f64()
                    .filter(|rating| (1.0..=5.0).contains(rating))
                    .map_or(0, |rating| rating.round() as i32),
            );
            review.set_current_tags(
                super::array(&track["tags"])
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
                    .into(),
            );
            review.set_rating(-1);
            review.set_add_tags("".into());
            review.set_last_tags(state.last_tags.as_str().into());
            review.set_error("".into());
            review.set_audition_error("".into());
            review.set_progress(
                format!(
                    "Track {} of {}",
                    state.saved + state.skipped + 1,
                    state.saved + state.skipped + state.queue.len()
                )
                .into(),
            );
            ui.invoke_focus_incoming();
            return;
        }
        drop(workspace);
        // Watch or catalog changes can remove pending tracks while a session is open.
        state.queue.pop_front();
    }
    close(&ui);
    app.notice(&state.result(), false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skipping_advances_without_replacing_repeated_tags() {
        let mut review = Session {
            queue: ["first", "second", "third"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            ..Session::default()
        };
        review.advance(Some("Peak, Singalong"));
        assert_eq!(review.queue.front().unwrap(), "second");
        review.advance(None);
        assert_eq!(review.queue.front().unwrap(), "third");
        assert_eq!(review.last_tags, "Peak, Singalong");
        review.advance(Some(""));
        assert_eq!(review.result(), "2 reviewed · 1 left in Incoming for later");
        assert_eq!(review.last_tags, "Peak, Singalong");
    }
}
