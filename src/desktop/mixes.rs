//! The "Mixes with" filter, and what the menus of a track outside the table do.

use anyhow::{Context, Result, bail};
use openlib::{KeyRelation, MIX_TOLERANCE, key_relation, tempo_match, wheel_position};
use serde_json::Value;
use slint::ComponentHandle;

use super::{
    Workspace,
    tint::key_code,
    workspace::{Controller, string, title},
};

/// A reference track's tempo and key, held so that a filter keeps meaning the same thing.
#[derive(Clone)]
pub(super) struct Pin {
    id: String,
    title: String,
    bpm: f64,
    key: (i32, bool),
    /// The wheel code of the reference track's key.
    pub(super) label: String,
}

impl Pin {
    /// `None` without both a BPM and a recognised key.
    pub(super) fn of(track: &Value) -> Option<Self> {
        Some(Self {
            id: string(track, "id").to_owned(),
            title: title(track).to_owned(),
            bpm: track["bpm"].as_f64().filter(|&bpm| bpm > 0.0)?,
            key: wheel_position(string(track, "key"))?,
            label: key_code(string(track, "key")),
        })
    }

    pub(super) fn detail(&self) -> String {
        let bpm = (self.bpm * 10.0).round() / 10.0;
        format!("{} · {bpm} BPM", self.title)
    }

    fn fits(&self, track: &Value) -> bool {
        let tempo = track["bpm"].as_f64();
        tempo.is_some_and(|bpm| tempo_match(self.bpm, bpm, MIX_TOLERANCE).is_some())
            && wheel_position(string(track, "key"))
                .is_some_and(|key| key_relation(self.key, key) != KeyRelation::Other)
    }

    /// The reference itself always passes.
    pub(super) fn includes(&self, track: &Value) -> bool {
        string(track, "id") == self.id || self.fits(track)
    }
}

impl Controller {
    /// The loaded deck track, or the cursor track when nothing is loaded.
    pub(super) fn mix_reference(&self) -> Option<String> {
        self.playback()
            .and_then(|playback| playback.loaded_track_id())
            .or_else(|| self.state().borrow().cursor.clone())
    }

    /// The selection, the loaded track or the library may be different.
    pub(super) fn refresh_mix(&self) {
        self.follow_selection();
        let Some(ui) = self.ui() else { return };
        let reference = self.mix_reference();
        let state = self.state().borrow();
        let reference = reference.and_then(|id| state.catalog.track(&id));
        let view = ui.global::<Workspace>();
        let label = reference.and_then(Pin::of).map(|pin| pin.label);
        let came = view.get_mix_label().is_empty() != label.is_none();
        view.set_mix_label(label.unwrap_or_default().into());
        view.set_mix_title(reference.map(title).unwrap_or_default().into());
        if came {
            self.render_filter_row(&state);
        }
    }

    pub(super) fn toggle_mix_filter(&self) -> Result<()> {
        let reference = self.mix_reference();
        let mut state = self.state().borrow_mut();
        if state.filters.mix.take().is_none() {
            let pin = reference
                .and_then(|id| state.catalog.track(&id))
                .and_then(Pin::of)
                .context("Choose a track with a BPM and a musical key first.")?;
            state.filters.mix = Some(pin);
        }
        drop(state);
        self.render_tracks();
        if let Some(ui) = self.ui() {
            ui.invoke_reset_table();
        }
        Ok(())
    }

    /// Acts on a suggested track, which need not be part of the current view.
    pub(super) fn mix_command(&self, id: &str, action: &str) -> Result<()> {
        let track = self
            .state()
            .borrow()
            .catalog
            .track(id)
            .cloned()
            .context("Track no longer exists.")?;
        match action {
            "show" => self.reveal_track(id),
            "matches" => {
                self.take_keyboard();
                self.find_matches(Some(id));
            }
            "similar" => {
                self.take_keyboard();
                self.find_similar(Some(id));
            }
            "transition" => self.preview_match(id),
            "add-to-set" => self.add_to_set(vec![id.to_owned()]),
            "add-to-playlist" => self.add_to_playlist_form(&[id.to_owned()])?,
            "play" | "load" | "play-next" | "queue" => {
                if let Some(playback) = self.playback() {
                    match action {
                        "play" => playback.play(&track),
                        "load" => playback.load(&track),
                        _ => playback.enqueue([&track], action == "play-next"),
                    }
                }
            }
            _ => bail!("Unknown action: {action}"),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn track(id: &str, key: &str, bpm: f64) -> Value {
        json!({"id": id, "title": id, "key": key, "bpm": bpm})
    }

    #[test]
    fn a_reference_passes_what_fits_its_key_and_tempo() {
        let reference = track("now", "10A", 126.0);
        let pin = Pin::of(&reference).unwrap();
        assert!(pin.includes(&reference));
        for (key, bpm) in [
            ("10A", 130.0),
            ("Bm", 126.2),
            ("10B", 126.0),
            ("9A", 124.0),
            ("11A", 127.0),
            ("10A", 64.0),
            ("10A", 248.0),
        ] {
            assert!(pin.includes(&track("other", key, bpm)), "{key} {bpm}");
        }
        assert!(!pin.includes(&track("too-fast", "10A", 140.0)));
        assert!(!pin.includes(&track("clash", "4A", 126.0)));
        assert_eq!(pin.detail(), "now · 126 BPM");
        assert!(Pin::of(&track("silent", "", 126.0)).is_none());
    }
}
