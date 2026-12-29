//! Stars from a menu and from the stage. The table and Track details have their own way in.

use anyhow::Result;
use serde_json::{Value, json};
use slint::ComponentHandle;

use super::{
    Controller, Deck, MainWindow, MenuOption,
    menus::item,
};

pub(super) fn bind(ui: &MainWindow, controller: &Controller) {
    let this = controller.clone();
    ui.global::<Deck>().on_rate(move |id, stars| {
        if !id.is_empty() {
            this.rate(vec![id.into()], stars);
        }
    });
}

impl Controller {
    /// "rate:0" to "rate:5". False when it is another command.
    pub(super) fn rate_command(&self, command: &str, ids: &[String]) -> Result<bool> {
        let Some(stars) = command.strip_prefix("rate:") else { return Ok(false) };
        anyhow::ensure!(!ids.is_empty(), "Select tracks first.");
        self.rate(ids.to_vec(), stars.parse()?);
        Ok(true)
    }

    /// One undo step. The stage shows it at once, so that quick key presses add up.
    fn rate(&self, ids: Vec<String>, stars: i32) {
        let rating = if stars <= 0 { Value::Null } else { json!(stars.min(5)) };
        let updates: Vec<_> = ids
            .iter()
            .map(|id| json!({"id": id, "changes": {"rating": rating}}))
            .collect();
        let playback = self.playback();
        if let Some(playback) = &playback {
            playback.rating_started(&ids, stars.clamp(0, 5));
        }
        self.queue_edit("updateTrackChanges", json!({"updates": updates}), move |saved| {
            if let Some(playback) = &playback {
                playback.rating_finished(&ids, saved.then(|| rating.clone()));
            }
        });
    }

    /// The Rating submenu for these tracks.
    pub(super) fn rating_menu(&self, ids: &[String]) -> Vec<MenuOption> {
        let state = self.state().borrow();
        let tracks = ids.iter().filter_map(|id| state.catalog.track(id));
        rating_menu(&tracks.map(stars_of).collect::<Vec<_>>())
    }
}

fn stars_of(track: &Value) -> i32 {
    track["rating"].as_f64().unwrap_or_default().round() as i32
}

/// Checks only what all the tracks share.
fn rating_menu(rated: &[i32]) -> Vec<MenuOption> {
    let shared = rated.first().filter(|first| rated.iter().all(|stars| stars == *first));
    (0..=5)
        .map(|stars| {
            let checked = shared == Some(&stars);
            let label = match stars {
                0 => "No stars".to_owned(),
                1 => "1 star".to_owned(),
                _ => format!("{stars} stars"),
            };
            MenuOption {
                icon: if checked { "check" } else { "" }.into(),
                checkable: true,
                checked,
                ..item(&label, &format!("rate:{stars}"))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_checks_only_stars_all_tracks_share() {
        let checked = |rated: &[i32]| {
            let items = rating_menu(rated);
            assert_eq!(items.len(), 6);
            items.iter().position(|item| item.checked)
        };
        assert_eq!(checked(&[0]), Some(0));
        assert_eq!(checked(&[4, 4]), Some(4));
        assert_eq!(checked(&[4, 0]), None);
        assert_eq!(checked(&[]), None);
        assert_eq!(rating_menu(&[1])[1].label, "1 star");
    }
}
