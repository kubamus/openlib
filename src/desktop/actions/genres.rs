//! Genres for tracks without one, from tracks of the user's that sound like them. Nothing is
//! written before the button is pressed. See `GenreSheet` in `ui/vibes.slint`.

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
};

use serde_json::{Value, json};
use slint::ComponentHandle;

use super::super::{VibeRow, Vibes as View};
use super::{Controller, MainWindow, array, energy::edit_once, refill, string, vibe_maker::spoken};

#[derive(Default)]
pub(super) struct Genres {
    open: RefCell<Option<Sheet>>,
    /// Counts how often the library was asked, so that a late answer is dropped.
    asked: Cell<u64>,
}

#[derive(Default)]
struct Sheet {
    /// What `suggestGenres` said. Null until it has answered.
    answer: Value,
    /// Tracks the user left out.
    off: HashSet<String>,
    error: String,
}

impl Genres {
    pub(super) fn close(&self) {
        self.open.take();
        self.asked.set(self.asked.get() + 1);
    }
}

impl Sheet {
    fn chosen(&self) -> impl Iterator<Item = &Value> {
        let suggestions = array(&self.answer["suggestions"]).iter();
        suggestions.filter(|one| !self.off.contains(string(one, "trackId")))
    }

    fn count(&self, field: &str) -> usize {
        self.answer[field].as_u64().unwrap_or_default() as usize
    }

    /// What there is, or why there is nothing.
    fn line(&self) -> String {
        if self.answer.is_null() {
            return if self.error.is_empty() {
                "Comparing how your tracks sound…"
            } else {
                ""
            }
            .into();
        }
        let found = array(&self.answer["suggestions"]).len();
        let (unsure, unheard) = (self.count("unsure"), self.count("notAnalyzed"));
        let (labelled, needed) = (self.count("labelled"), self.count("needed"));
        let without = found + unsure + unheard;
        if without == 0 {
            return "Every track has a genre.".into();
        }
        if labelled < needed {
            return format!(
                "OpenLib compares with tracks that have a genre and are analyzed. It needs {needed} of them, and there {} {labelled}.",
                if labelled == 1 { "is" } else { "are" }
            );
        }
        if found + unsure == 0 {
            return if unheard == 1 {
                "The track without a genre is not analyzed yet.".into()
            } else {
                format!("The {unheard} tracks without a genre are not analyzed yet.")
            };
        }
        let rest = match unsure + unheard {
            0 => String::new(),
            1 => " 1 gets no suggestion.".into(),
            rest => format!(" {rest} get no suggestion."),
        };
        let of = if without == 1 { "track" } else { "tracks" };
        let sound = if found == 1 { "sounds" } else { "sound" };
        match found {
            0 => format!("No clear suggestion for the {without} {of} without a genre."),
            _ => format!(
                "{found} of {without} {of} without a genre {sound} like others in your library.{rest}"
            ),
        }
    }

    fn note(&self) -> String {
        match self.count("notAnalyzed") {
            _ if self.answer.is_null() => String::new(),
            0 if array(&self.answer["suggestions"]).is_empty() => String::new(),
            0 => "One step to undo".into(),
            1 => "1 of them is not analyzed yet".into(),
            count => format!("{count} of them are not analyzed yet"),
        }
    }

    /// More analyzed tracks can change the answer.
    fn offers(&self) -> bool {
        let without = array(&self.answer["suggestions"]).len() + self.count("unsure");
        self.count("notAnalyzed") > 0
            || (without > 0 && self.count("labelled") < self.count("needed"))
    }

    fn submit(&self) -> String {
        if array(&self.answer["suggestions"]).is_empty() {
            return String::new();
        }
        match self.chosen().count() {
            0 => "Set no genres".into(),
            1 => "Set genre of 1 track".into(),
            count => format!("Set genre of {count} tracks"),
        }
    }

    fn rows(&self) -> Vec<VibeRow> {
        let row = |one: &Value| {
            let support: Vec<_> = array(&one["support"])
                .iter()
                .filter_map(Value::as_str)
                .collect();
            let note = format!(
                "{} of the {} nearest: {}",
                one["agree"],
                one["of"],
                support.join(", ")
            );
            let title = match string(one, "title").trim() {
                "" => "Untitled track",
                title => title,
            };
            VibeRow {
                id: string(one, "trackId").into(),
                title: title.into(),
                detail: string(one, "artist").into(),
                genre: string(one, "genre").into(),
                ticked: !self.off.contains(string(one, "trackId")),
                spoken: spoken(&[title, string(one, "artist"), string(one, "genre"), &note]),
                note: note.into(),
                warn: false,
            }
        };
        array(&self.answer["suggestions"]).iter().map(row).collect()
    }
}

pub(super) fn bind(ui: &MainWindow, controller: &Controller) {
    let view = ui.global::<View>();
    let this = controller.clone();
    view.on_tick(move |index| {
        if let Some(sheet) = this.vibes().genres.open.borrow_mut().as_mut() {
            let one = array(&sheet.answer["suggestions"]).get(index.max(0) as usize);
            let Some(id) = one.map(|one| string(one, "trackId").to_owned()) else {
                return;
            };
            if !sheet.off.remove(&id) {
                sheet.off.insert(id);
            }
        }
        this.render_genres();
    });
    let this = controller.clone();
    view.on_apply_genres(move || this.apply_genres());
}

impl Controller {
    pub(super) fn open_genres(&self) {
        self.vibes().genres.open.replace(Some(Sheet::default()));
        self.show_vibe_sheet("genres");
        self.ask_genres();
    }

    fn ask_genres(&self) {
        let genres = &self.vibes().genres;
        let asked = genres.asked.get() + 1;
        genres.asked.set(asked);
        let this = self.clone();
        let queued = self.jobs().submit(
            |backend| backend.run("suggestGenres", json!({})),
            move |result| {
                if this.vibes().genres.asked.get() != asked {
                    return;
                }
                if let Some(sheet) = this.vibes().genres.open.borrow_mut().as_mut() {
                    match result {
                        Ok(answer) => sheet.answer = answer,
                        Err(error) => sheet.error = format!("{error:#}"),
                    }
                }
                this.render_genres();
            },
        );
        if let (Err(error), Some(sheet)) = (queued, genres.open.borrow_mut().as_mut()) {
            sheet.error = format!("{error:#}");
        }
        self.render_genres();
    }

    fn render_genres(&self) {
        let Some(ui) = self.ui() else { return };
        let open = self.vibes().genres.open.borrow();
        let Some(sheet) = open.as_ref() else { return };
        let view = ui.global::<View>();
        view.set_genres(refill(view.get_genres(), sheet.rows()));
        view.set_genres_line(sheet.line().into());
        view.set_genres_note(sheet.note().into());
        view.set_genres_error(sheet.error.as_str().into());
        view.set_genres_submit(sheet.submit().into());
        view.set_genres_offer(sheet.offers());
    }

    /// Writes exactly what is shown. If a genre was changed meanwhile nothing is written, and the
    /// sheet shows what is true now.
    fn apply_genres(&self) {
        let updates: Vec<_> = {
            let open = self.vibes().genres.open.borrow();
            let Some(sheet) = open.as_ref() else { return };
            sheet.chosen().map(|one| one["update"].clone()).collect()
        };
        if updates.is_empty() {
            return;
        }
        let count = updates.len();
        let this = self.clone();
        self.work(
            move |backend| {
                let (_, step) =
                    edit_once(backend, "updateTrackChanges", json!({"updates": updates}))?;
                Ok(step)
            },
            move |result| match result {
                Ok(step) => {
                    this.end_vibe_sheet();
                    let on = if count == 1 {
                        "1 track".into()
                    } else {
                        format!("{count} tracks")
                    };
                    this.notice_with_library_undo(&format!("Genre set on {on}"), step);
                    this.refresh();
                }
                Err(error) => {
                    if let Some(sheet) = this.vibes().genres.open.borrow_mut().as_mut() {
                        sheet.error = format!("{error:#}");
                    }
                    this.ask_genres();
                    this.refresh();
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet(found: usize, unsure: usize, unheard: usize, labelled: usize) -> Sheet {
        let one = |index: usize| {
            json!({"trackId": format!("t{index}"), "title": "Blue Hour", "artist": "Rin Mata",
                "genre": "Breaks", "agree": 9, "of": 10, "support": ["Halftone", "Cutaway"]})
        };
        let answer = json!({
            "suggestions": (0..found).map(one).collect::<Vec<_>>(),
            "unsure": unsure, "notAnalyzed": unheard, "labelled": labelled, "needed": 30,
        });
        Sheet {
            answer,
            ..Default::default()
        }
    }

    #[test]
    fn it_says_what_was_found_and_why_there_is_nothing() {
        assert_eq!(
            sheet(31, 16, 0, 200).line(),
            "31 of 47 tracks without a genre sound like others in your library. 16 get no suggestion."
        );
        assert_eq!(sheet(0, 0, 0, 200).line(), "Every track has a genre.");
        assert_eq!(
            sheet(0, 5, 0, 200).line(),
            "No clear suggestion for the 5 tracks without a genre."
        );
        assert!(
            sheet(0, 5, 0, 12)
                .line()
                .contains("It needs 30 of them, and there are 12.")
        );
        assert_eq!(
            sheet(0, 0, 1, 40).line(),
            "The track without a genre is not analyzed yet."
        );
        assert!(Sheet::default().line().starts_with("Comparing"));
    }

    #[test]
    fn analysis_is_offered_only_where_it_can_help() {
        assert!(sheet(0, 5, 0, 12).offers() && sheet(2, 0, 3, 40).offers());
        assert!(!sheet(0, 5, 0, 40).offers());
        assert!(!sheet(0, 0, 0, 12).offers(), "there is nothing to find a genre for");
        assert_eq!(sheet(2, 0, 3, 40).note(), "3 of them are not analyzed yet");
        assert_eq!(sheet(2, 1, 0, 40).note(), "One step to undo");
        assert_eq!(sheet(0, 5, 0, 40).note(), "");
    }

    #[test]
    fn the_button_counts_what_is_checked() {
        let mut sheet = sheet(2, 0, 0, 40);
        assert_eq!(sheet.submit(), "Set genre of 2 tracks");
        sheet.off.insert("t0".into());
        assert_eq!(sheet.submit(), "Set genre of 1 track");
        let rows = sheet.rows();
        assert_eq!((rows[0].ticked, rows[1].ticked), (false, true));
        assert_eq!(rows[0].note, "9 of the 10 nearest: Halftone, Cutaway");
        assert_eq!(
            rows[0].spoken,
            "Blue Hour, Rin Mata, Breaks, 9 of the 10 nearest: Halftone, Cutaway"
        );
        sheet.off.insert("t1".into());
        assert_eq!(sheet.submit(), "Set no genres");
        assert_eq!(self::sheet(0, 1, 0, 40).submit(), "");
    }
}
