//! What the preview says and marks.

use openlib::transition::Plan;
use serde_json::Value;
use slint::Color;

use super::{answer::Facts, picture::Lane};
use crate::desktop::{
    system,
    MixLabel, MixMark, MixSide,
    playback::{clock_text, cue_color, section_look},
    sets::count,
    tint::key_code,
    workspace::{array, make_row, string, title},
};

/// The powers of two up to 16 bars, the largest that fits into `most`.
pub(super) fn fitting(bars: u32, most: u32) -> u32 {
    let fits = [16, 8, 4, 2, 1]
        .into_iter()
        .find(|size| *size <= bars.min(most));
    fits.unwrap_or(1)
}

fn number(value: f64) -> String {
    format!("{}", (value * 10.0).round() / 10.0)
}

/// One bar, or "7.5 bars" when the audio ran out.
fn bars(value: f64) -> String {
    if value == 1.0 {
        "1 bar".into()
    } else {
        format!("{} bars", number(value))
    }
}

fn capital(text: &str) -> String {
    let mut words = text.to_owned();
    if let Some(first) = words.get(..1).map(str::to_uppercase) {
        words.replace_range(..1, &first);
    }
    words
}

/// Where a mix point comes from.
pub(super) fn label(label: &str) -> String {
    if label == "Manual" {
        "Set by hand".into()
    } else {
        capital(label)
    }
}

/// How they go together: "+1.5 BPM, key up". In highlights the slots come first.
pub(super) fn sentence(reason: &str, slots: Option<usize>) -> String {
    match slots {
        Some(number) => format!("slots {} into {number}, {reason}", number - 1),
        None => capital(reason),
    }
}

/// What the switch for tempo sync adds to its name.
pub(super) fn sync(plan: &Plan, wanted: bool) -> String {
    if !wanted {
        "Each plays at its own speed".into()
    } else if !plan.synced {
        "These two cannot be synced".into()
    } else if (plan.rate - 1.0).abs() >= 0.0005 {
        format!("B plays at {:.1}% of its speed", plan.rate * 100.0)
    } else {
        "B plays at the tempo of A".into()
    }
}

/// The key B is heard in, with the shift: "9A" or "10A, +1". `after` is empty until the shift
/// is planned.
pub(super) fn shifted_key(key: &str, after: &str, shift: i32) -> String {
    let shift = match shift {
        0 if key.is_empty() => return "No shift".into(),
        0 => return key.into(),
        _ => format!("{}{}", if shift < 0 { "−" } else { "+" }, shift.abs()),
    };
    if after.is_empty() {
        shift
    } else {
        format!("{after}, {shift}")
    }
}

/// What to know about the plan, the most important first.
pub(super) fn warnings(plan: &Plan) -> String {
    let vocals = (plan.vocal_overlap.risk == "likely" || plan.vocal_overlap.risk == "possible")
        .then(|| plan.vocal_overlap.description.clone());
    let mut all: Vec<String> = Vec::new();
    // Switching sync off says enough by itself.
    if !plan.synced && !plan.sync_note.starts_with("Tempo sync is off") {
        all.push(plan.sync_note.clone());
    }
    let no_bpm = plan.from.bpm.is_none() || plan.to.bpm.is_none();
    for warning in plan.warnings.iter().cloned().chain(vocals) {
        // The tooltip of each mix point says the first, and without a BPM the second is plain.
        let said = warning.starts_with("No phrase point")
            || no_bpm && warning.starts_with("The mix points are not both");
        if !said && !warning.is_empty() && !all.contains(&warning) {
            all.push(warning);
        }
    }
    all.join(" ")
}

pub(super) fn match_key(plan: &Plan) -> Option<(i32, String)> {
    let shift = plan.suggested_shift?;
    if plan.key_fits || shift == plan.semitones {
        return None;
    }
    let sign = if shift < 0 { "−" } else { "+" };
    let label = match shift {
        0 => "Match key (no shift)".into(),
        _ => format!("Match key ({sign}{})", shift.abs()),
    };
    Some((shift, label))
}

/// What a side shows without a plan, from the track as the library lists it.
pub(super) fn track(track: &Value, incoming: bool) -> MixSide {
    let shown = make_row(track, false);
    let known = |text: &str| {
        if text == "—" {
            String::new()
        } else {
            text.to_owned()
        }
    };
    let (bpm, key) = (known(&shown.bpm), known(&shown.key));
    let mut said = vec![
        if incoming {
            "B, incoming track"
        } else {
            "A, outgoing track"
        }
        .to_owned(),
        shown.title.to_string(),
    ];
    said.push(shown.artist.to_string());
    said.push(if bpm.is_empty() {
        "BPM unknown".into()
    } else {
        format!("{bpm} BPM")
    });
    said.push(if key.is_empty() {
        "key unknown".into()
    } else {
        format!("key {key}")
    });
    said.retain(|part| !part.is_empty());
    MixSide {
        title: title(track).into(),
        artist: shown.artist,
        bpm: if bpm.is_empty() {
            "BPM unknown".into()
        } else {
            format!("{bpm} BPM").into()
        },
        key: key_code(&key).into(),
        spoken: said.join(", ").into(),
        ..MixSide::default()
    }
}

/// The vocal ranges of a phrase map. None when nothing is known.
pub(super) fn vocals(map: &Value, duration: f64) -> Option<Vec<(f64, f64)>> {
    let mut events: Vec<(f64, bool)> = array(&map["vocalEvents"])
        .iter()
        .filter_map(|event| Some((event["time"].as_f64()?, event["kind"] == "start")))
        .collect();
    if events.is_empty() {
        return None;
    }
    events.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut ranges = Vec::new();
    let mut since = None;
    for (time, starts) in events {
        if starts {
            since.get_or_insert(time);
        } else if let Some(start) = since.take() {
            ranges.push((start, time));
        }
    }
    ranges.extend(since.map(|start| (start, duration)));
    Some(ranges)
}

/// About how wide words in a label lane are, on the safe side. Slint checks them against the
/// mix point again, by their true width.
fn width(text: &str) -> f64 {
    let letter = |letter: char| match letter {
        'i' | 'l' | 'j' | 't' | 'f' | 'r' | ' ' | '.' | ':' | '1' => 4.6,
        'm' | 'w' | 'M' | 'W' => 11.0,
        letter if letter.is_uppercase() => 8.8,
        _ => 7.4,
    };
    text.chars().map(letter).sum()
}

/// The words beside a wave that is `room` px wide, where they do not overlap. The mix point
/// comes first, then `note` at the right end, the sections and the vocals. A section that is
/// covered at its start is named after what covers it.
pub(super) fn labels(
    marks: &[MixMark],
    lead: f64,
    total: f64,
    room: f64,
    point: &str,
    note: &str,
) -> Vec<MixLabel> {
    const GAP: f64 = 12.0;
    if room <= 0.0 || total <= 0.0 {
        return Vec::new();
    }
    let second = room / total;
    let mix = lead * second;
    let mut taken = vec![(mix - GAP, mix + 8.0 + width(point) + GAP)];
    if !note.is_empty() {
        taken.push((room - width(note) - GAP, room));
    }
    let mut labels = Vec::new();
    for kind in [1, 3] {
        for mark in marks.iter().filter(|mark| mark.kind == kind) {
            let wide = width(&mark.label);
            let mut x = (f64::from(mark.at) * second).max(0.0);
            // Each may push it on once.
            for _ in 0..taken.len() {
                let over = taken.iter().find(|(from, to)| x < *to && x + wide > *from);
                let Some((_, to)) = over else { break };
                x = *to;
            }
            let end = (f64::from(mark.end) * second).min(room);
            // The word "Vocals" may be longer than they are, but starts where they do.
            let fits = if kind == 1 {
                x + wide <= end
            } else {
                x < end && x + wide <= room
            };
            if fits && !taken.iter().any(|(from, to)| x < *to && x + wide > *from) {
                taken.push((x - GAP, x + wide + GAP));
                labels.push(MixLabel {
                    at: (x / second) as f32,
                    text: mark.label.clone(),
                });
            }
        }
    }
    labels
}

/// Phrases, sections, hot cues and vocals that can come into view.
pub(super) fn marks(facts: &Facts, lane: Lane, total: f64) -> Vec<MixMark> {
    let mut marks = Vec::new();
    let mut add = |kind: i32, start: f64, end: f64, label: String, tint: Color| {
        let (at, end) = (lane.t(start), lane.t(end));
        if end >= -total && at <= 2.0 * total {
            marks.push(MixMark {
                kind,
                at: at as f32,
                end: end as f32,
                label: label.into(),
                tint,
            });
        }
    };
    let span = |item: &Value| {
        let start = item["start"].as_f64()?;
        let end = item["end"].as_f64()?.min(facts.duration);
        (start < end).then_some((start, end))
    };
    let map = &facts.phrases["map"];
    let none = Color::default();
    for phrase in array(&map["phrases"]) {
        if let Some((start, _)) = span(phrase) {
            add(0, start, start, String::new(), none);
        }
    }
    for section in array(&map["sections"]) {
        if let Some((start, end)) = span(section) {
            let (label, tint) = section_look(section);
            add(1, start, end, label, tint);
        }
    }
    for (start, end) in vocals(map, facts.duration).unwrap_or_default() {
        add(3, start, end, "Vocals".into(), none);
    }
    for (index, cue) in array(&facts.track["cues"]).iter().enumerate() {
        if let (Some(time), Some(slot)) = (cue["time"].as_f64(), cue["slot"].as_u64()) {
            add(2, time, time, (slot + 1).to_string(), cue_color(cue, index));
        }
    }
    marks
}

/// The value of a wave for VoiceOver: the mix point, what is there and what is unknown.
pub(super) fn wave(plan: &Plan, incoming: bool, vocals_known: bool, warped: bool) -> String {
    let track = if incoming { &plan.to } else { &plan.from };
    let mut said = vec![clock_text(track.anchor), label(&track.label)];
    if !track.downbeat_known {
        said.push("bar start unknown".into());
    }
    if !vocals_known {
        said.push("vocals unknown".into());
    }
    if warped {
        said.push(format!("overlap {}", bars(plan.overlap_bars)));
    }
    said.retain(|part| !part.is_empty());
    said.join(", ")
}

pub(super) fn loop_saved(reply: &Value, name: &str) -> String {
    let pad = reply["slot"].as_u64().unwrap_or_default() + 1;
    if reply["exists"] == true {
        format!("This loop is already on pad {pad} of “{name}”.")
    } else {
        format!("Loop saved on pad {pad} of “{name}”. {} in the library takes it back.", system::words("⌘Z"))
    }
}

pub(super) fn tour_title(at: usize, all: usize) -> String {
    format!("Transition {} of {all}", at + 1)
}

pub(super) fn tour_start(set: &Value, left_out: &str) -> String {
    let name = string(set, "name");
    if left_out.is_empty() {
        format!("Every transition of “{name}”.")
    } else {
        left_out.to_owned()
    }
}

pub(super) fn skipped(size: usize) -> String {
    format!(
        "{} skipped, because the audio could not be loaded.",
        count(size, "transition")
    )
}

pub(super) fn tour_end(all: usize, skipped: usize, left_out: &str) -> String {
    let played = count(all.saturating_sub(skipped), "transition");
    let mut said = vec![format!("That was the end: {played} played.")];
    if skipped > 0 {
        said.push(self::skipped(skipped));
    }
    said.push(left_out.into());
    said.join(" ").trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn plan() -> Plan {
        let side = |anchor: f64| {
            json!({"trackId": "x", "anchor": anchor, "start": 0, "end": 60, "label": "Outro",
                "confidence": 0.8, "bpm": 124.0, "barSeconds": 2.0, "downbeatKnown": true,
                "barsAfter": 8, "loopEnds": [2, 4, 6, 8, 10, 12, 14, 16]})
        };
        serde_json::from_value(json!({
            "from": side(312.0), "to": side(16.0), "lead": 4, "overlap": 16, "tail": 4,
            "total": 24, "overlapBars": 8, "rate": 1.0123, "synced": true, "syncNote": "",
            "semitones": 0, "keyFrom": "8A", "keyTo": "3A", "keyAfter": "3A", "keyFits": false,
            "suggestedShift": -1,
            "vocalOverlap": {"risk": "unknown", "seconds": null, "description": "Not enough."},
            "gridAligned": true, "warnings": ["Check by ear."],
        }))
        .unwrap()
    }

    #[test]
    fn how_they_go_together_is_short() {
        assert_eq!(sentence("+1.5 BPM, key up", None), "+1.5 BPM, key up");
        assert_eq!(sentence("same tempo", None), "Same tempo");
        assert_eq!(
            sentence("same tempo", Some(5)),
            "slots 4 into 5, same tempo"
        );
        let mut plan = plan();
        assert_eq!(sync(&plan, true), "B plays at 101.2% of its speed");
        plan.synced = false;
        assert_eq!(sync(&plan, true), "These two cannot be synced");
        assert_eq!(sync(&plan, false), "Each plays at its own speed");
    }

    #[test]
    fn the_key_says_what_is_heard_and_the_shift() {
        assert_eq!(shifted_key("9A", "", 0), "9A");
        assert_eq!(shifted_key("9A", "4A", 1), "4A, +1");
        assert_eq!(shifted_key("9A", "", -2), "−2");
        assert_eq!(shifted_key("", "", 0), "No shift");
    }

    #[test]
    fn labels_never_overlap_and_the_mix_point_wins() {
        let mark = |kind: i32, at: f32, end: f32, label: &str| MixMark {
            kind,
            at,
            end,
            label: label.into(),
            ..MixMark::default()
        };
        // 10 px are a second, and the mix point is at 100 px.
        let shown = |marks: &[MixMark], note: &str| -> Vec<(String, f32)> {
            let labels = labels(marks, 10.0, 60.0, 600.0, "Mix out 1:25", note);
            let labels = labels.iter();
            labels
                .map(|label| (label.text.to_string(), label.at))
                .collect()
        };
        let marks = [
            mark(1, -20.0, 10.0, "Chorus"),
            mark(1, 10.0, 80.0, "Outro"),
            mark(3, 10.0, 12.0, "Vocals"),
            mark(3, 40.0, 45.0, "Vocals"),
        ];
        let all = shown(&marks, "");
        let names: Vec<_> = all.iter().map(|label| label.0.as_str()).collect();
        assert_eq!(names, ["Chorus", "Outro", "Vocals"]);
        assert_eq!((all[0].1, all[2].1), (0.0, 40.0));
        // After the words of the mix point, though it starts with it.
        assert!((18.0..24.0).contains(&all[1].1));
        // One that is over before there is room is not named.
        assert!(shown(&[mark(1, 10.0, 18.0, "Intro")], "").is_empty());
        assert!(shown(&[mark(1, 50.0, 60.0, "Drop")], "Vocals not known").is_empty());
        assert!(super::labels(&marks, 10.0, 60.0, 0.0, "", "").is_empty());
    }

    #[test]
    fn what_is_unknown_of_vocals_is_not_a_warning_but_an_overlap_is() {
        let mut plan = plan();
        assert_eq!(warnings(&plan), "Check by ear.");
        plan.vocal_overlap.risk = "likely".into();
        plan.vocal_overlap.description = "Vocals overlap.".into();
        plan.synced = false;
        plan.sync_note = "The tempos are too far apart to sync.".into();
        assert_eq!(
            warnings(&plan),
            "The tempos are too far apart to sync. Check by ear. Vocals overlap."
        );
        plan.sync_note = "Tempo sync is off. Each track plays at its own speed.".into();
        assert_eq!(warnings(&plan), "Check by ear. Vocals overlap.");
        // What shows beside the mix point is not said twice.
        plan.warnings
            .push("No phrase point to use in the incoming track.".into());
        assert_eq!(warnings(&plan), "Check by ear. Vocals overlap.");
    }

    #[test]
    fn a_key_shift_is_offered_only_when_it_helps() {
        let mut plan = plan();
        assert_eq!(match_key(&plan), Some((-1, "Match key (−1)".into())));
        plan.key_fits = true;
        assert_eq!(match_key(&plan), None);
        plan.key_fits = false;
        plan.suggested_shift = None;
        assert_eq!(match_key(&plan), None);
    }

    #[test]
    fn vocals_are_ranges_or_unknown() {
        assert_eq!(vocals(&json!({"vocalEvents": []}), 60.0), None);
        let map = json!({"vocalEvents": [
            {"time": 30.0, "kind": "end"}, {"time": 16.0, "kind": "start"},
            {"time": 50.0, "kind": "start"},
        ]});
        assert_eq!(vocals(&map, 60.0), Some(vec![(16.0, 30.0), (50.0, 60.0)]));
        assert!(wave(&plan(), true, false, false).ends_with("vocals unknown"));
    }

    #[test]
    fn loops_and_overlaps_go_in_powers_of_two() {
        assert_eq!(
            [fitting(4, 16), fitting(4, 3), fitting(16, 9), fitting(4, 0)],
            [4, 2, 8, 1]
        );
    }

    #[test]
    fn a_saved_loop_names_its_pad() {
        let saved = loop_saved(&json!({"exists": false, "slot": 2}), "North Pier");
        assert!(saved.starts_with("Loop saved on pad 3 of “North Pier”."));
        assert!(loop_saved(&json!({"exists": true, "slot": 0}), "X").contains("already on pad 1"));
    }

    #[test]
    fn highlights_say_where_they_are_and_what_is_left_out() {
        assert_eq!(tour_title(2, 12), "Transition 3 of 12");
        assert_eq!(tour_end(1, 0, ""), "That was the end: 1 transition played.");
        assert_eq!(
            tour_end(3, 1, ""),
            "That was the end: 2 transitions played. 1 transition skipped, because the audio could not be loaded."
        );
        assert_eq!(
            tour_end(2, 0, "1 transition left out: 1 with a missing file."),
            "That was the end: 2 transitions played. 1 transition left out: 1 with a missing file."
        );
    }
}
