//! The rules of the set builder that need no window: where a track goes, what ⌘Z undoes,
//! what a drop means, and the words for all of it.

use std::collections::HashSet;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::Then;
use crate::desktop::workspace::{array, string};

/// Where the next added track goes.
#[derive(Debug, PartialEq)]
pub(super) enum Place {
    /// Into the empty target. The number is what the slot is called.
    Fill(String, usize),
    /// After the filled target: the index to insert at, which is also the target's number.
    After(usize),
    End,
}

pub(super) fn place(slots: &[Value], target: Option<&str>) -> Place {
    let Some(index) = target.and_then(|id| slots.iter().position(|slot| slot["id"] == id)) else {
        return Place::End;
    };
    if slots[index]["trackId"].is_null() {
        Place::Fill(string(&slots[index], "id").into(), index + 1)
    } else {
        Place::After(index + 1)
    }
}

impl Place {
    /// Follows "Add" or "Add Night Driver".
    pub(super) fn hint(&self) -> String {
        match self {
            Self::Fill(_, number) => format!("to slot {number}"),
            Self::After(number) => format!("after slot {number}"),
            Self::End => "at the end of the set".into(),
        }
    }
}

/// The next empty slot after this one, going around once.
pub(in crate::desktop) fn next_empty(slots: &[Value], after: &str) -> Option<String> {
    let from = slots.iter().position(|slot| slot["id"] == after)?;
    let (before, rest) = slots.split_at(from + 1);
    rest.iter()
        .chain(before)
        .find(|slot| slot["trackId"].is_null())
        .map(|slot| string(slot, "id").into())
}

/// Moves the target on after an edit, and returns the slot that was filled or added last.
pub(super) fn after_edit(
    before: &Value,
    set: &Value,
    then: Then,
    target: &mut Option<String>,
) -> Option<String> {
    let (old, slots) = (array(&before["slots"]), array(&set["slots"]));
    match then {
        Then::Nothing => None,
        Then::Filled(id) => {
            let was_empty = old
                .iter()
                .any(|slot| slot["id"] == id.as_str() && slot["trackId"].is_null());
            if was_empty {
                *target = next_empty(slots, &id);
            }
            Some(id)
        }
        Then::Inserted => {
            let known: HashSet<&str> = old.iter().map(|slot| string(slot, "id")).collect();
            let added = slots
                .iter()
                .map(|slot| string(slot, "id"))
                .rfind(|id| !known.contains(id))
                .map(str::to_owned);
            if target.is_some() && added.is_some() {
                target.clone_from(&added);
            }
            added
        }
    }
}

/// Moves the target on when a plan has filled it.
pub(super) fn after_plan(before: &Value, set: &Value, target: &mut Option<String>) {
    let holds = |set: &Value, id: &str| {
        let slot = array(&set["slots"]).iter().find(|slot| slot["id"] == id);
        slot.is_some_and(|slot| !slot["trackId"].is_null())
    };
    if let Some(id) = target.clone()
        && !holds(before, &id)
        && holds(set, &id)
    {
        *target = next_empty(array(&set["slots"]), &id);
    }
}

/// Whether ⌘Z and ⇧⌘Z belong to the open set instead of the library.
pub(super) fn undo_in_set(shown: bool, keyboard_in_it: bool, edited_last: bool) -> bool {
    shown && (keyboard_in_it || edited_last)
}

/// Which part of a row a drop is over.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Zone {
    Before,
    On,
    After,
}

/// The height of the transition above each row, and of the whole item. As in `ui/sets.slint`.
pub(super) const JOIN: f32 = 20.0;
pub(super) const ITEM: f32 = 66.0;
/// This much of the row's own top and bottom still means "between".
const EDGE: f32 = 9.0;

/// A slot that is moved always goes between rows. A track can also go into one.
pub(super) fn zone(y: f32, moving: bool) -> Zone {
    let row = (ITEM - JOIN) / 2.0;
    if moving {
        return if y < JOIN + row {
            Zone::Before
        } else {
            Zone::After
        };
    }
    match y {
        y if y < JOIN + EDGE => Zone::Before,
        y if y > ITEM - EDGE => Zone::After,
        _ => Zone::On,
    }
}

/// The index to insert at, or to move to, counted in the list as it is now.
pub(super) fn drop_at(row: usize, zone: Zone) -> usize {
    row + usize::from(zone == Zone::After)
}

/// `to` for moving a slot one place up or down, or nothing at the ends.
pub(super) fn step_to(index: usize, count: usize, down: bool) -> Option<usize> {
    if down {
        (index + 1 < count).then_some(index + 2)
    } else {
        index.checked_sub(1)
    }
}

fn length(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        60..10_800 => format!("{} min", (seconds + 30) / 60),
        _ => {
            let minutes = (seconds + 30) / 60;
            match minutes % 60 {
                0 => format!("{} h", minutes / 60),
                rest => format!("{} h {rest} min", minutes / 60),
            }
        }
    }
}

/// "48 min of 60 min". A "~" says that some lengths are missing from it.
pub(super) fn length_text(set: &Value) -> String {
    let seconds = |key: &str| set[key].as_u64().unwrap_or_default();
    let estimated = length(seconds("estimatedSeconds"));
    let about = if seconds("unknownDurations") > 0 {
        "~"
    } else {
        ""
    };
    match set["targetSeconds"].as_u64() {
        Some(target) => format!("{about}{estimated} of {}", length(target)),
        None => format!("{about}{estimated}"),
    }
}

/// Why the length has a "~".
pub(super) fn unknown_text(set: &Value) -> String {
    match set["unknownDurations"].as_u64().unwrap_or_default() {
        0 => String::new(),
        1 => "1 track has no known length".into(),
        count => format!("{count} tracks have no known length"),
    }
}

pub(super) fn date_text(date: &str) -> String {
    chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").map_or_else(
        |_| date.to_owned(),
        |date| date.format("%-d %b %Y").to_string(),
    )
}

pub(in crate::desktop) fn count(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// What the transition into a slot says, and whether it is weak. An empty or missing
/// neighbour already says that there is nothing to judge.
pub(in crate::desktop) fn join(set: &Value, index: usize) -> (&str, i32) {
    let Some(mix) = index
        .checked_sub(1)
        .and_then(|before| array(&set["transitions"]).get(before))
    else {
        return ("", 0);
    };
    match string(mix, "rating") {
        "smooth" => (string(mix, "reason"), 1),
        "workable" => (string(mix, "reason"), 2),
        "weak" => (string(mix, "reason"), 3),
        _ if mix["key"] == "unknown" && string(mix, "reason").contains("BPM") => {
            (string(mix, "reason"), 0)
        }
        _ => ("", 0),
    }
}

pub(super) fn weak(set: &Value) -> Vec<usize> {
    (0..array(&set["slots"]).len())
        .filter(|&index| join(set, index).1 == 3)
        .collect()
}

/// The next weak transition after the row marked now, going around.
pub(super) fn next_weak(weak: &[usize], marked: i32) -> Option<usize> {
    weak.iter()
        .find(|&&index| index as i32 > marked)
        .or(weak.first())
        .copied()
}

/// What a slot shows and what VoiceOver says for it.
pub(in crate::desktop) struct SlotText {
    pub title: String,
    pub detail: String,
    /// 0 a track, 1 empty, 2 no longer in the library.
    pub kind: i32,
    pub spoken: String,
}

/// `bpm` and `key` are shown as in the table, "—" when unknown. `energy` is only said.
pub(in crate::desktop) fn slot_text(
    slot: &Value,
    number: usize,
    (bpm, key): (&str, &str),
    file_missing: bool,
    energy: &str,
    (join, rating): (&str, i32),
    target: bool,
) -> SlotText {
    let (title, artist) = (string(slot, "title"), string(slot, "artist"));
    let mut said = Vec::new();
    let (title, detail, kind) = if slot["trackId"].is_null() {
        said.push(format!("Empty slot {number}"));
        if title.is_empty() {
            ("Choose a track".to_owned(), String::new(), 1)
        } else {
            said.push(title.to_owned());
            (title.to_owned(), "Choose a track".to_owned(), 1)
        }
    } else {
        let name = if title.is_empty() {
            "Untitled track"
        } else {
            title
        };
        said.push(name.to_owned());
        if !artist.is_empty() {
            said.push(artist.to_owned());
        }
        said.push(format!("slot {number}"));
        if slot["inLibrary"] == true {
            let detail = match (file_missing, artist) {
                (true, _) => "Audio file missing",
                (false, artist) => artist,
            };
            if file_missing {
                said.push("audio file missing".into());
            }
            (name.to_owned(), detail.to_owned(), 0)
        } else {
            said.push("no longer in the library".into());
            (name.to_owned(), "No longer in the library".to_owned(), 2)
        }
    };
    if kind == 0 {
        if !matches!(bpm, "" | "—") {
            said.push(format!("{bpm} BPM"));
        }
        if !matches!(key, "" | "—") {
            said.push(format!("key {key}"));
        }
    }
    if !energy.is_empty() {
        said.push(energy.to_owned());
    }
    if slot["pinned"] == true {
        said.push("pinned".into());
    }
    if !join.is_empty() {
        let weak = if rating == 3 {
            "weak transition"
        } else {
            "transition"
        };
        said.push(format!("{weak} from the slot before: {join}"));
    }
    if target {
        said.push("the next track goes here".into());
    }
    SlotText {
        title,
        detail,
        kind,
        spoken: said.join(", "),
    }
}

/// The step "Add Night Driver" as a message: "Added Night Driver to “Friday”".
pub(super) fn message(step: &str, set: &str) -> String {
    if let Some(what) = step
        .strip_prefix("Add ")
        .and_then(|rest| rest.strip_suffix(" to Maybe"))
    {
        format!("Added {what} to Maybe in “{set}”")
    } else if let Some(what) = step.strip_prefix("Add ") {
        format!("Added {what} to “{set}”")
    } else if let Some(what) = step.strip_prefix("Replace ") {
        format!("Replaced {what} in “{set}”")
    } else if let Some(what) = step.strip_prefix("Fill ") {
        format!("Filled {what} in “{set}”")
    } else if step == "Reorder set" {
        format!("Reordered “{set}”")
    } else {
        format!("{step} · “{set}”")
    }
}

/// What a set from playback history starts with.
pub(super) fn history_text(plays: usize, gone: usize, limited: bool) -> String {
    let mut text = format!(
        "Starts with {}, in the order played.",
        count(plays, "track")
    );
    if limited {
        text.push_str(" Only the latest 1,000 plays are used.");
    }
    if gone > 0 {
        let gone = count(gone, "track");
        text.push_str(&format!(" {gone} no longer in the library, left out."));
    }
    text
}

/// What came of `saveSetAsPlaylist`, with what was left out.
pub(super) fn saved_text(set: &str, result: &Value) -> String {
    let number = |key: &str| result[key].as_u64().unwrap_or_default() as usize;
    let left: Vec<_> = [
        ("skippedEmpty", "empty slot"),
        ("skippedMissing", "missing track"),
        ("skippedRepeats", "repeat"),
    ]
    .into_iter()
    .filter(|(key, _)| number(key) > 0)
    .map(|(key, noun)| count(number(key), noun))
    .collect();
    let saved = format!(
        "“{set}” saved as a playlist with {}",
        count(number("added"), "track")
    );
    if left.is_empty() {
        saved
    } else {
        format!("{saved}. Left out: {}", left.join(", "))
    }
}

/// The form's name, date, target in minutes and overlap in seconds, as set fields.
pub(in crate::desktop) fn read_details(fields: [&str; 4]) -> Result<Value> {
    let [name, date, target, overlap] = fields.map(str::trim);
    ensure!(!name.is_empty(), "Enter a name for the set.");
    let date = (!date.is_empty())
        .then(|| {
            chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
                .ok()
                .map(|date| date.format("%Y-%m-%d").to_string())
                .context("Enter the date as year-month-day, such as 2026-06-12.")
        })
        .transpose()?;
    let number = |text: &str| {
        text.replace(',', ".")
            .parse::<f64>()
            .ok()
            .filter(|number| number.is_finite())
    };
    let target = (!target.is_empty())
        .then(|| {
            number(target)
                .map(|minutes| (minutes * 60.0).round())
                .filter(|seconds| (1.0..=604_800.0).contains(seconds))
                .context("Enter the target length in minutes, such as 60.")
        })
        .transpose()?;
    let overlap = if overlap.is_empty() {
        32.0
    } else {
        number(overlap)
            .filter(|seconds| (0.0..=300.0).contains(seconds))
            .context("Enter the overlap in seconds, from 0 to 300.")?
    };
    Ok(json!({"name": name, "date": date, "targetSeconds": target, "overlapSeconds": overlap}))
}

/// The choice for a track that comes twice, as it is worded in the form.
pub(in crate::desktop) const REPEATS: [&str; 2] = ["Not allowed", "Allowed"];

/// The form's rules for suggestions and fills, as set rules. An empty number is none.
pub(in crate::desktop) fn read_rules([repeats, spacing, sessions]: [&str; 3]) -> Result<Value> {
    let number = |text: &str, most: u32, wrong: &'static str| {
        let text = text.trim();
        if text.is_empty() {
            return Ok(0);
        }
        let number = text.parse::<u32>().ok().filter(|number| *number <= most);
        number.context(wrong)
    };
    Ok(json!({
        "noRepeats": repeats != REPEATS[1],
        "artistSpacing": number(spacing, 20, "Enter how many tracks go between two by the same artist, from 0 to 20.")?,
        "skipSessions": number(sessions, 50, "Enter how many of the last sessions to leave out, from 0 to 50.")?,
    }))
}

/// The fields that are not what they were when the form opened.
pub(in crate::desktop) fn changed_details(before: &Value, now: &Value) -> Value {
    let fields = now.as_object().into_iter().flatten();
    fields
        .filter(|(field, value)| before[field.as_str()] != **value)
        .map(|(field, value)| (field.clone(), value.clone()))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// Minutes for the form, without a needless ".0".
pub(in crate::desktop) fn minutes(seconds: Option<f64>) -> String {
    seconds.map_or_else(String::new, |seconds| {
        format!("{}", (seconds / 60.0 * 100.0).round() / 100.0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Slots named a, b, c…: a letter is filled, "-" is empty.
    fn slots(pattern: &str) -> Vec<Value> {
        pattern
            .chars()
            .zip('a'..)
            .map(|(mark, id)| {
                let track = (mark != '-').then(|| mark.to_string());
                json!({"id": id.to_string(), "trackId": track})
            })
            .collect()
    }

    #[test]
    fn a_track_goes_into_an_empty_target_or_after_a_full_one() {
        let set = slots("x-y");
        assert_eq!(place(&set, Some("b")), Place::Fill("b".into(), 2));
        assert_eq!(place(&set, Some("a")), Place::After(1));
        assert_eq!(place(&set, Some("c")), Place::After(3));
        assert_eq!(place(&set, None), Place::End);
        assert_eq!(place(&set, Some("gone")), Place::End);
        assert_eq!(place(&[], None), Place::End);
        assert_eq!(place(&set, Some("b")).hint(), "to slot 2");
        assert_eq!(place(&set, Some("a")).hint(), "after slot 1");
        assert_eq!(place(&set, None).hint(), "at the end of the set");
    }

    #[test]
    fn the_next_empty_slot_is_looked_for_after_the_filled_one_first() {
        assert_eq!(next_empty(&slots("-x-"), "b").as_deref(), Some("c"));
        assert_eq!(next_empty(&slots("-xy"), "b").as_deref(), Some("a"));
        assert_eq!(next_empty(&slots("xyz"), "b"), None);
        assert_eq!(next_empty(&slots("-x-"), "gone"), None);
    }

    #[test]
    fn undo_follows_the_keyboard_or_the_last_edit_while_the_set_shows() {
        assert!(undo_in_set(true, true, false));
        assert!(undo_in_set(true, false, true));
        assert!(!undo_in_set(true, false, false));
        assert!(!undo_in_set(false, false, true));
    }

    #[test]
    fn a_drop_goes_into_a_row_or_between_two() {
        for (y, dropped, moved) in [
            (0.0, Zone::Before, Zone::Before),
            (JOIN, Zone::Before, Zone::Before),
            (JOIN + 12.0, Zone::On, Zone::Before),
            (JOIN + 30.0, Zone::On, Zone::After),
            (ITEM - 1.0, Zone::After, Zone::After),
        ] {
            assert_eq!((zone(y, false), zone(y, true)), (dropped, moved), "{y}");
        }
        assert_eq!((drop_at(2, Zone::Before), drop_at(2, Zone::After)), (2, 3));
    }

    #[test]
    fn keys_move_a_slot_by_one_and_stop_at_the_ends() {
        assert_eq!((step_to(0, 3, false), step_to(2, 3, true)), (None, None));
        // `to` counts before the move, so one down is two on.
        assert_eq!(
            (step_to(1, 3, false), step_to(1, 3, true)),
            (Some(0), Some(3))
        );
    }

    #[test]
    fn lengths_read_against_the_target() {
        let set = |estimated: u64, target: Option<u64>, unknown: u64| json!({"estimatedSeconds": estimated, "targetSeconds": target, "unknownDurations": unknown});
        assert_eq!(length_text(&set(2880, Some(3600), 0)), "48 min of 60 min");
        assert_eq!(length_text(&set(2880, Some(3600), 2)), "~48 min of 60 min");
        assert_eq!(length_text(&set(42, None, 0)), "42 s");
        assert_eq!(length_text(&set(5400, Some(14_400), 0)), "90 min of 4 h");
        assert_eq!(length_text(&set(12_000, None, 0)), "3 h 20 min");
        assert_eq!(
            unknown_text(&set(0, None, 1)),
            "1 track has no known length"
        );
        assert_eq!(
            unknown_text(&set(0, None, 3)),
            "3 tracks have no known length"
        );
        assert_eq!(unknown_text(&set(0, None, 0)), "");
        assert_eq!(date_text("2026-06-02"), "2 Jun 2026");
    }

    #[test]
    fn slots_say_what_they_hold_and_how_they_follow() {
        let set = json!({
            "slots": [{}, {}, {}],
            "transitions": [
                {"rating": "weak", "key": "clash", "reason": "−4 BPM, key clash"},
                {"rating": "unknown", "key": "unknown", "reason": "empty slot"},
            ],
        });
        assert_eq!(join(&set, 0), ("", 0));
        assert_eq!(join(&set, 1), ("−4 BPM, key clash", 3));
        assert_eq!(join(&set, 2), ("", 0));
        assert_eq!(weak(&set), [1]);

        let track =
            json!({"trackId": "t", "title": "Night Driver", "artist": "Low", "inLibrary": true});
        let energy = "energy 7, planned energy 6";
        let text = slot_text(&track, 2, ("124", "8A"), false, energy, join(&set, 1), true);
        assert_eq!((text.kind, text.detail.as_str()), (0, "Low"));
        assert_eq!(
            text.spoken,
            "Night Driver, Low, slot 2, 124 BPM, key 8A, energy 7, planned energy 6, \
             weak transition from the slot before: −4 BPM, key clash, the next track goes here"
        );
        let gone =
            json!({"trackId": "t", "title": "Night Driver", "artist": "Low", "inLibrary": false});
        let text = slot_text(&gone, 1, ("", ""), false, "", ("", 0), false);
        assert_eq!(
            (text.kind, text.detail.as_str()),
            (2, "No longer in the library")
        );
        let empty = json!({"trackId": null, "title": "", "artist": ""});
        let text = slot_text(&empty, 3, ("", ""), false, "", ("", 0), false);
        assert_eq!(
            (text.title.as_str(), text.spoken.as_str()),
            ("Choose a track", "Empty slot 3")
        );
        let asked = json!({"trackId": null, "title": "Low - Unknown", "artist": ""});
        let text = slot_text(&asked, 3, ("", ""), false, "", ("", 0), false);
        assert_eq!(
            (text.title.as_str(), text.detail.as_str()),
            ("Low - Unknown", "Choose a track")
        );
    }

    #[test]
    fn weak_transitions_are_stepped_through_in_turn() {
        assert_eq!(next_weak(&[2, 5], -1), Some(2));
        assert_eq!(next_weak(&[2, 5], 2), Some(5));
        assert_eq!(next_weak(&[2, 5], 5), Some(2));
        assert_eq!(next_weak(&[], 0), None);
    }

    #[test]
    fn messages_say_what_happened() {
        assert_eq!(
            message("Add Night Driver", "Friday"),
            "Added Night Driver to “Friday”"
        );
        assert_eq!(
            message("Add 2 tracks to Maybe", "Friday"),
            "Added 2 tracks to Maybe in “Friday”"
        );
        assert_eq!(
            message("Replace A with B", "Friday"),
            "Replaced A with B in “Friday”"
        );
        assert_eq!(
            message("Fill 5 empty slots", "Friday"),
            "Filled 5 empty slots in “Friday”"
        );
        assert_eq!(message("Reorder set", "Friday"), "Reordered “Friday”");
        let result =
            json!({"added": 1, "skippedEmpty": 2, "skippedMissing": 0, "skippedRepeats": 1});
        assert_eq!(
            saved_text("Friday", &result),
            "“Friday” saved as a playlist with 1 track. Left out: 2 empty slots, 1 repeat"
        );
    }

    #[test]
    fn a_set_from_history_says_what_it_leaves_out() {
        assert_eq!(
            history_text(1, 0, false),
            "Starts with 1 track, in the order played."
        );
        assert_eq!(
            history_text(998, 2, true),
            "Starts with 998 tracks, in the order played. Only the latest 1,000 plays are used. \
             2 tracks no longer in the library, left out."
        );
    }

    #[test]
    fn only_changed_details_are_sent() {
        let before = read_details(["Friday", "2026-06-12", "60", "32"]).unwrap();
        let sent = |fields| changed_details(&before, &read_details(fields).unwrap());
        assert_eq!(sent([" Friday", "2026-06-12", "60.0", ""]), json!({}));
        assert_eq!(
            sent(["Saturday", "", "60", "32"]),
            json!({"name": "Saturday", "date": null})
        );
    }

    #[test]
    fn rules_are_read_and_only_the_changed_one_is_sent() {
        let before = read_rules(["Not allowed", "", "2"]).unwrap();
        assert_eq!(
            before,
            json!({"noRepeats": true, "artistSpacing": 0, "skipSessions": 2})
        );
        let now = read_rules(["Allowed", " 0 ", "2"]).unwrap();
        assert_eq!(changed_details(&before, &now), json!({"noRepeats": false}));
        for wrong in [["", "21", ""], ["", "1.5", ""], ["", "", "51"], ["", "", "-1"]] {
            assert!(read_rules(wrong).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn the_target_moves_on_after_an_edit() {
        let set = |pattern| json!({"slots": slots(pattern)});
        let mut target = Some("b".to_owned());
        let shown = after_edit(
            &set("x--"),
            &set("xy-"),
            Then::Filled("b".into()),
            &mut target,
        );
        assert_eq!(
            (shown.as_deref(), target.as_deref()),
            (Some("b"), Some("c"))
        );
        let shown = after_edit(&set("xy"), &set("xyz"), Then::Inserted, &mut target);
        assert_eq!(
            (shown.as_deref(), target.as_deref()),
            (Some("c"), Some("c"))
        );
        let mut target = None;
        after_edit(&set("x"), &set("xy"), Then::Inserted, &mut target);
        assert_eq!(target, None);
    }

    #[test]
    fn the_target_leaves_a_slot_that_a_plan_filled() {
        let set = |pattern| json!({"slots": slots(pattern)});
        let after = |target: &str, now| {
            let mut target = Some(target.to_owned());
            after_plan(&set("x---"), &set(now), &mut target);
            target
        };
        assert_eq!(after("b", "xyz-").as_deref(), Some("d"));
        assert_eq!(after("b", "xyzz"), None);
        assert_eq!(after("d", "xyz-").as_deref(), Some("d"));
        assert_eq!(after("a", "xyz-").as_deref(), Some("a"));
    }

    #[test]
    fn the_form_reads_minutes_and_seconds() {
        assert_eq!(
            read_details([" Friday ", "2026-06-12", "60", ""]).unwrap(),
            json!({"name": "Friday", "date": "2026-06-12", "targetSeconds": 3600.0, "overlapSeconds": 32.0})
        );
        assert_eq!(
            read_details(["A", "", "", "0"]).unwrap(),
            json!({"name": "A", "date": null, "targetSeconds": null, "overlapSeconds": 0.0})
        );
        for wrong in [
            ["", "", "", ""],
            ["A", "12.6.2026", "", ""],
            ["A", "", "soon", ""],
            ["A", "", "0", ""],
            ["A", "", "", "301"],
        ] {
            assert!(read_details(wrong).is_err(), "{wrong:?}");
        }
        assert_eq!(
            (minutes(Some(3600.0)), minutes(Some(5430.0)), minutes(None)),
            ("60".into(), "90.5".into(), String::new())
        );
    }
}
