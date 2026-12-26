//! "Mixes next": tracks that follow the reference harmonically and in tempo.

use std::{cell::RefCell, rc::Rc};

use anyhow::{Context, Result, bail};
use openlib::{KeyRelation, MIX_TOLERANCE, key_relation, tempo_match, wheel_position};
use serde_json::Value;
use slint::{ComponentHandle, Model, VecModel};

use super::{
    MixRow, Workspace,
    tint::key_code,
    workspace::{Controller, fold, make_row, string, title},
};

const PER_GROUP: usize = 4;
const GROUPS: [(KeyRelation, &str); 4] = [
    (KeyRelation::Same, "Same key"),
    (KeyRelation::Up, "Lift the room"),
    (KeyRelation::Down, "Ease off"),
    (KeyRelation::Relative, "Change the mood"),
];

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

    fn compare(&self, track: &Value) -> Option<(KeyRelation, f64, f64)> {
        let bpm = track["bpm"].as_f64()?;
        let (effective, offset) = tempo_match(self.bpm, bpm, MIX_TOLERANCE)?;
        let relation = key_relation(self.key, wheel_position(string(track, "key"))?);
        (relation != KeyRelation::Other).then_some((relation, effective, offset))
    }

    /// The reference itself always passes.
    pub(super) fn includes(&self, track: &Value) -> bool {
        string(track, "id") == self.id || self.compare(track).is_some()
    }
}

struct Entry<'a> {
    track: &'a Value,
    delta: String,
    heading: &'static str,
    badge: String,
}

/// Up to four tracks per group, closest tempo first. Only the first of a group is headed.
fn plan<'a>(reference: &Pin, tracks: impl Iterator<Item = &'a Value>) -> Vec<Entry<'a>> {
    let mut found: Vec<_> = tracks
        .filter(|track| {
            string(track, "id") != reference.id
                && track["archived"] != true
                && track["missing"] != true
        })
        .filter_map(|track| {
            let (relation, effective, offset) = reference.compare(track)?;
            Some((relation, offset, fold(title(track)), effective, track))
        })
        .collect();
    found.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.2.cmp(&b.2)));
    GROUPS
        .iter()
        .flat_map(|&(group, heading)| {
            found
                .iter()
                .filter(move |item| item.0 == group)
                .take(PER_GROUP)
                .enumerate()
                .map(move |(index, &(_, _, _, effective, track))| {
                    let first = index == 0;
                    Entry {
                        track,
                        delta: delta(reference.bpm, track["bpm"].as_f64(), effective),
                        heading: if first { heading } else { "" },
                        badge: if first {
                            key_code(string(track, "key"))
                        } else {
                            String::new()
                        },
                    }
                })
        })
        .collect()
}

fn delta(reference: f64, bpm: Option<f64>, effective: f64) -> String {
    let bpm = bpm.unwrap_or(effective);
    if effective > bpm {
        return "half-time".into();
    }
    if effective < bpm {
        return "double-time".into();
    }
    match (effective - reference).round() as i64 {
        0 => "same".into(),
        up if up > 0 => format!("+{up}"),
        down => format!("−{}", -down),
    }
}

#[derive(Default)]
pub(super) struct Mixes {
    pub(super) rows: Rc<VecModel<MixRow>>,
    /// Reference and catalog revision the rows were computed from.
    computed: RefCell<Option<(Option<String>, u64)>>,
}

impl Mixes {
    pub(super) fn ids(&self) -> Vec<String> {
        self.rows.iter().map(|row| row.id.into()).collect()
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
    pub(super) fn refresh_mixes(&self) {
        self.follow_selection();
        let Some(ui) = self.ui() else { return };
        let reference = self.mix_reference();
        let state = self.state().borrow();
        if !state.ready {
            return;
        }
        let computed = Some((reference.clone(), state.revision));
        if *self.mixes().computed.borrow() == computed {
            return;
        }
        self.mixes().computed.replace(computed);
        let reference = reference.and_then(|id| state.catalog.track(&id));
        let pin = reference.and_then(Pin::of);
        let rows: Vec<MixRow> = pin
            .as_ref()
            .map(|pin| plan(pin, state.catalog.tracks.iter()))
            .unwrap_or_default()
            .into_iter()
            .map(|entry| {
                let row = make_row(entry.track, false);
                let cover = self.table().cached_cover(entry.track);
                MixRow {
                    id: row.id,
                    title: row.title,
                    artist: row.artist,
                    bpm: row.bpm,
                    delta: entry.delta.into(),
                    key: row.key,
                    has_cover: cover.is_some(),
                    cover: cover.unwrap_or_default(),
                    heading: entry.heading.into(),
                    badge: entry.badge.into(),
                }
            })
            .collect();
        let view = ui.global::<Workspace>();
        view.set_mix_label(pin.map(|pin| pin.label).unwrap_or_default().into());
        view.set_mix_title(reference.map(title).unwrap_or_default().into());
        drop(state);
        super::workspace::refill(self.mixes().rows.clone().into(), rows);
        self.schedule_table_covers();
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
    fn groups_order_by_tempo_then_title() {
        let reference = track("now", "10A", 126.0);
        let mut tracks = vec![
            reference.clone(),
            track("mood", "10B", 126.0),
            track("down", "9A", 124.0),
            track("up", "11A", 127.0),
            track("same-far", "10A", 130.0),
            track("same-b", "Bm", 126.2),
            track("same-a", "10A", 125.8),
            track("same-half", "10A", 64.0),
            track("same-double", "10A", 248.0),
            track("too-fast", "10A", 140.0),
            track("clash", "4A", 126.0),
        ];
        for (name, flag) in [("archived", "archived"), ("missing", "missing")] {
            let mut hidden = track(name, "10A", 126.0);
            hidden[flag] = json!(true);
            tracks.push(hidden);
        }
        let pin = Pin::of(&reference).unwrap();
        let rows: Vec<_> = plan(&pin, tracks.iter())
            .into_iter()
            .map(|entry| {
                (
                    string(entry.track, "id").to_owned(),
                    entry.heading,
                    entry.badge,
                    entry.delta,
                )
            })
            .collect();
        let row = |id: &str, heading, badge: &str, delta: &str| {
            (id.to_owned(), heading, badge.to_owned(), delta.to_owned())
        };
        assert_eq!(
            rows,
            [
                row("same-a", "Same key", "10A", "same"),
                row("same-b", "", "", "same"),
                row("same-double", "", "", "double-time"),
                row("same-half", "", "", "half-time"),
                row("up", "Lift the room", "11A", "+1"),
                row("down", "Ease off", "9A", "−2"),
                row("mood", "Change the mood", "10B", "same"),
            ]
        );
        assert!(pin.includes(&reference) && pin.includes(&tracks[1]));
        assert!(!pin.includes(&tracks[10]));
        assert_eq!(pin.detail(), "now · 126 BPM");
        assert!(Pin::of(&track("silent", "", 126.0)).is_none());
    }
}
