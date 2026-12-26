//! What a plan for a set shows, worked out from the set and the library's answer.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::desktop::{
    sets::{count, join},
    workspace::{array, string},
};

/// A slot as it would be, without what the catalog says about its track.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Shown {
    /// The slot as in `getSet`, with the track it would hold.
    pub slot: Value,
    /// Why this track, or why none.
    pub note: String,
    /// "from 7".
    pub moved: String,
    pub join: String,
    pub rating: i32,
    /// Not part of what would change.
    pub quiet: bool,
    /// Whether the slot is to be filled, when that can be chosen.
    pub tick: Option<bool>,
}

/// A line of text, and the same without signs that are only clear to the eye.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Line {
    pub shown: String,
    pub spoken: String,
}

fn number(value: &Value) -> usize {
    value.as_u64().unwrap_or_default() as usize
}

/// A line of the tracklist that has no match yet.
fn is_named(slot: &Value) -> bool {
    slot["trackId"].is_null() && !string(slot, "title").trim().is_empty()
}

pub(super) fn has_named(set: &Value) -> bool {
    array(&set["slots"]).iter().any(is_named)
}

/// The empty slots that can be filled, leaving out those with a tracklist line unless `named`.
pub(super) fn holes(set: &Value, named: bool) -> impl Iterator<Item = &str> {
    array(&set["slots"])
        .iter()
        .filter(move |slot| slot["trackId"].is_null() && (named || !is_named(slot)))
        .map(|slot| string(slot, "id"))
}

/// What speaks for a proposed track besides the mixes, which have lines of their own.
fn note(row: &Value, line: &str) -> String {
    let reasons = array(&row["reasons"])
        .iter()
        .filter(|reason| reason["kind"] != "mix");
    let warnings = array(&row["warnings"])
        .iter()
        .filter(|warning| !matches!(string(warning, "kind"), "weakIn" | "weakOut"));
    let mut said: Vec<String> = reasons
        .chain(warnings)
        .map(|reason| string(reason, "text").to_owned())
        .collect();
    if !line.trim().is_empty() {
        said.insert(0, format!("instead of “{}”", line.trim()));
    }
    said.join(" · ")
}

/// "energy ~7, plan 7.5 · 4 stars" for VoiceOver.
pub(super) fn aloud(note: &str) -> String {
    let parts = note.split(" · ").map(|part| {
        part.strip_prefix("energy ~").map_or_else(
            || part.to_owned(),
            |rest| {
                format!(
                    "estimated energy {}",
                    rest.replace("plan", "planned energy")
                )
            },
        )
    });
    parts.collect::<Vec<_>>().join(", ")
}

/// Every slot of the set as a fill would leave it. Without an answer yet, as it is.
pub(super) fn filled(
    set: &Value,
    answer: &Value,
    skip: &HashSet<String>,
    include_named: bool,
) -> Vec<Shown> {
    let slots = array(&set["slots"]);
    let tried: HashMap<_, _> = ["slots", "skipped"]
        .into_iter()
        .flat_map(|list| array(&answer[list]))
        .map(|entry| (string(entry, "slotId"), entry))
        .collect();
    let proposed = |index: usize| {
        let row = &tried.get(string(&slots[index], "id"))?["row"];
        row.is_object().then_some(row)
    };
    // A proposed track says how it mixes on both sides. The other transitions stay.
    let side = |row: &Value, side: &str| {
        let mix = array(&row["reasons"])
            .iter()
            .find(|reason| reason["kind"] == "mix");
        mix.map_or(Value::Null, |mix| mix[side].clone())
    };
    let transitions: Vec<_> = (1..slots.len())
        .map(|index| {
            if let Some(row) = proposed(index) {
                side(row, "in")
            } else if let Some(row) = proposed(index - 1) {
                side(row, "out")
            } else {
                set["transitions"][index - 1].clone()
            }
        })
        .collect();
    let mixes = json!({ "transitions": transitions });
    slots
        .iter()
        .enumerate()
        .map(|(index, slot)| {
            let (words, rating) = join(&mixes, index);
            let shown = Shown {
                slot: slot.clone(),
                join: words.to_owned(),
                rating,
                quiet: true,
                ..Shown::default()
            };
            if !slot["trackId"].is_null() {
                return shown;
            }
            let id = string(slot, "id");
            let entry = tried.get(id).copied().unwrap_or(&Value::Null);
            let tick = (include_named || !is_named(slot)).then(|| !skip.contains(id));
            if let Some(row) = proposed(index) {
                return Shown {
                    slot: json!({
                        "id": id, "trackId": row["trackId"], "title": row["title"],
                        "artist": row["artist"], "inLibrary": true,
                    }),
                    note: note(row, string(slot, "title")),
                    quiet: false,
                    tick,
                    ..shown
                };
            }
            // Where nothing fits there is nothing to leave out.
            let nothing_fits = entry["loosen"].is_array();
            Shown {
                note: string(entry, "reason").to_owned(),
                tick: tick.filter(|_| !nothing_fits && !entry.is_null()),
                ..shown
            }
        })
        .collect()
}

/// The set in the new order, or as it is now.
pub(super) fn reordered(set: &Value, answer: &Value, before: bool) -> Vec<Shown> {
    let slots = array(&set["slots"]);
    let moves = array(&answer["moves"]);
    let (from, to) = if before {
        ("from", "to")
    } else {
        ("to", "from")
    };
    // By the place that is shown, where the other one is.
    let other: HashMap<_, _> = moves
        .iter()
        .map(|entry| (number(&entry[from]), number(&entry[to])))
        .collect();
    let by_id: HashMap<_, _> = slots
        .iter()
        .map(|slot| (string(slot, "id"), slot))
        .collect();
    let order = array(&answer["order"]);
    let now = before || order.is_empty();
    let listed: Vec<&Value> = if now {
        slots.iter().collect()
    } else {
        order
            .iter()
            .filter_map(|id| by_id.get(id.as_str()?).copied())
            .collect()
    };
    let mixes = if now { set } else { answer };
    listed
        .into_iter()
        .enumerate()
        .map(|(index, slot)| {
            let (words, rating) = join(mixes, index);
            let moved = other
                .get(&(index + 1))
                .map(|place| format!("{} {place}", if before { "to" } else { "from" }))
                .unwrap_or_default();
            Shown {
                slot: slot.clone(),
                quiet: moved.is_empty(),
                moved,
                join: words.to_owned(),
                rating,
                ..Shown::default()
            }
        })
        .collect()
}

/// "weak transitions 4 → 1".
fn weak(answer: &Value) -> Line {
    let [before, after] = ["before", "after"].map(|when| number(&answer[when]["weak"]));
    let same = |text: String| Line {
        shown: text.clone(),
        spoken: text,
    };
    match (before, after) {
        (0, 0) => same("no weak transitions".into()),
        _ if before == after => same(format!("{}, as before", count(after, "weak transition"))),
        _ => Line {
            shown: format!("weak transitions {before} → {after}"),
            spoken: format!("weak transitions go from {before} to {after}"),
        },
    }
}

fn joined(parts: Vec<Line>) -> Line {
    let list = |pick: fn(&Line) -> &str, between: &str| {
        parts.iter().map(pick).collect::<Vec<_>>().join(between)
    };
    Line {
        shown: capital(&list(|line| &line.shown, " · ")),
        spoken: capital(&list(|line| &line.spoken, ", ")),
    }
}

fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

fn plain(text: impl Into<String>) -> Line {
    let text = text.into();
    Line {
        shown: text.clone(),
        spoken: text,
    }
}

/// What a fill comes to, and what to do about the slots that stay empty.
pub(super) fn fill_words(set: &Value, answer: &Value, include_named: bool) -> (Line, String) {
    let tried = array(&answer["slots"]);
    let filled = number(&answer["filled"]);
    let total = holes(set, include_named).count();
    if filled == 0 {
        return if !tried.is_empty() {
            (plain("No track fits any empty slot."), advice(tried))
        } else if total > 0 {
            (plain("Every empty slot is left out."), String::new())
        } else if has_named(set) {
            let detail = "Switch on the choice above to fill them with other tracks.";
            (
                plain("Every empty slot has a line of your tracklist."),
                detail.into(),
            )
        } else {
            (plain("This set has no empty slots."), String::new())
        };
    }
    let mut parts = vec![plain(format!("{filled} of {total} filled")), weak(answer)];
    let after = &answer["after"];
    if number(&after["planned"]) > 0 {
        parts.push(plain(format!(
            "{} of {} fit your plan",
            number(&after["fitting"]),
            count(number(&after["planned"]), "track")
        )));
    }
    let detail = if number(&answer["left"]) > 0 {
        advice(tried)
    } else {
        String::new()
    };
    (joined(parts), detail)
}

/// The change that helps in the most slots nothing fits, and where to make it.
fn advice(tried: &[Value]) -> String {
    let left: Vec<_> = tried.iter().filter(|slot| slot["row"].is_null()).collect();
    // The label, whether it is a rule of the set, and in how many slots. The first one wins.
    let mut found: Vec<(String, bool, usize)> = Vec::new();
    let mut add =
        |label: String, of_set: bool| match found.iter_mut().find(|(known, ..)| *known == label) {
            Some((.., slots)) => *slots += 1,
            None => found.push((label, of_set, 1)),
        };
    for slot in &left {
        for change in array(&slot["loosen"]) {
            add(
                format!("“{}”", string(change, "label")),
                change["change"]["rules"].is_object(),
            );
        }
        let pair = &slot["loosenPair"];
        if let [one, two] = array(&pair["labels"]) {
            let of_set = array(&pair["changes"])
                .iter()
                .all(|change| change["rules"].is_object());
            let names = [one, two].map(|label| label.as_str().unwrap_or_default());
            add(format!("“{}” with “{}”", names[0], names[1]), of_set);
        }
    }
    let most = found.iter().map(|(.., slots)| *slots).max();
    let best = found.iter().find(|(.., slots)| Some(*slots) == most);
    match best {
        Some((label, of_set, slots)) => {
            let place = if *of_set {
                "the set’s details"
            } else {
                "a slot’s Suggestions"
            };
            let reach = if left.len() == 1 {
                String::new()
            } else {
                format!(", in {slots} of {} slots", left.len())
            };
            format!("{label} would help{reach}. Change it in {place}.")
        }
        None => "No single change helps. Try other rules in a slot’s Suggestions.".into(),
    }
}

/// What another order comes to, and what gets worse or better with it besides.
pub(super) fn reorder_words(set: &Value, answer: &Value) -> (Line, String) {
    let pinned = array(&set["slots"])
        .iter()
        .filter(|slot| slot["pinned"] == true)
        .count();
    if answer["better"] != true {
        let detail = if pinned > 0 && number(&answer["before"]["weak"]) > 0 {
            format!("{} kept in place.", count(pinned, "pinned track"))
        } else {
            String::new()
        };
        return (plain(string(answer, "message")), detail);
    }
    let mut parts = vec![
        weak(answer),
        plain(format!("{} moved", array(&answer["moves"]).len())),
    ];
    if pinned > 0 {
        parts.push(plain(format!("{pinned} pinned stayed")));
    }
    let change = |key: &str| {
        let [before, after] = ["before", "after"].map(|when| number(&answer[when][key]));
        (after.abs_diff(before), after < before)
    };
    let mut detail = Vec::new();
    let (by, fewer) = change("fitting");
    if by > 0 {
        let verb = if by == 1 { "fits" } else { "fit" };
        let more = if fewer { "fewer" } else { "more" };
        detail.push(format!(
            "{by} {more} track{} {verb} your energy plan",
            if by == 1 { "" } else { "s" }
        ));
    } else if number(&answer["after"]["planned"]) > 0 {
        detail.push("as many tracks fit your energy plan as before".into());
    }
    if let (by, true) = change("smooth") {
        detail.push(count(by, "fewer smooth transition"));
    }
    (joined(parts), capital(&detail.join(" · ")))
}

/// Set-wide rules that are not at their usual, after the options.
pub(super) fn set_rules(rules: &Value) -> String {
    let mut said = Vec::new();
    if rules["noRepeats"] == false {
        said.push("the same track may come twice".to_owned());
    }
    match number(&rules["artistSpacing"]) {
        0 => {}
        slots => said.push(format!(
            "{} between two by an artist",
            count(slots, "track")
        )),
    }
    match number(&rules["skipSessions"]) {
        0 => {}
        1 => said.push("nothing from the last session".into()),
        sessions => said.push(format!("nothing from the last {sessions} sessions")),
    }
    said.join(", ")
}

/// The library's remarks, as many as there is room for.
pub(super) fn notes(answer: &Value) -> String {
    match array(&answer["notes"]) {
        [] => String::new(),
        [only] => only.as_str().unwrap_or_default().into(),
        [first, rest @ ..] => format!(
            "{} {} more like it.",
            first.as_str().unwrap_or_default(),
            rest.len()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A letter is filled, "-" is empty, "?" has a line of a tracklist. The ids are 1, 2, 3…
    fn set(pattern: &str) -> Value {
        let slots: Vec<_> = pattern
            .chars()
            .enumerate()
            .map(|(index, mark)| {
                let track = mark.is_alphabetic().then(|| mark.to_string());
                let title = match mark {
                    '-' => String::new(),
                    '?' => "Low - Unknown".into(),
                    mark => mark.to_string(),
                };
                json!({
                    "id": (index + 1).to_string(), "trackId": track, "title": title,
                    "artist": "", "inLibrary": track.is_some(), "pinned": mark == 'P',
                })
            })
            .collect();
        let mixes: Vec<_> = (1..slots.len())
            .map(|index| json!({"rating": "smooth", "key": "same", "reason": format!("was {index}")}))
            .collect();
        json!({"slots": slots, "transitions": mixes})
    }

    fn mix(rating: &str, reason: &str) -> Value {
        json!({"rating": rating, "key": "same", "reason": reason})
    }

    #[test]
    fn a_fill_shows_new_tracks_with_the_mixes_on_both_sides() {
        let answer = json!({
            "slots": [
                {"slotId": "2", "row": {
                    "trackId": "n", "title": "New", "artist": "Low",
                    "reasons": [
                        {"kind": "mix", "text": "…", "in": mix("weak", "in"), "out": mix("smooth", "out")},
                        {"kind": "energy", "text": "energy ~7, plan 7.5"},
                    ],
                    "warnings": [{"kind": "weakIn", "text": "Weak mix in"}, {"kind": "repeat", "text": "Already in slot 9"}],
                }, "loosen": []},
                {"slotId": "4", "row": null, "reason": "No track fits here.", "loosen": []},
            ],
            "skipped": [
                {"slotId": "5", "reason": "You left this slot out."},
                {"slotId": "6", "reason": "This line of your tracklist has no match yet."},
            ],
        });
        let skip = HashSet::from(["5".to_owned()]);
        let rows = filled(&set("a-b--?"), &answer, &skip, false);
        let brief: Vec<_> = rows
            .iter()
            .map(|row| (row.join.as_str(), row.rating, row.quiet, row.tick))
            .collect();
        assert_eq!(
            brief,
            [
                ("", 0, true, None),
                ("in", 3, false, Some(true)),
                ("out", 1, true, None),
                ("was 3", 1, true, None),
                ("was 4", 1, true, Some(false)),
                ("was 5", 1, true, None),
            ]
        );
        assert_eq!(rows[1].slot["title"], "New");
        assert_eq!(rows[1].note, "energy ~7, plan 7.5 · Already in slot 9");
        assert_eq!(rows[3].note, "No track fits here.");
        assert_eq!(rows[5].slot["title"], "Low - Unknown");
        assert_eq!(
            note(&answer["slots"][0]["row"], "Low - Unknown"),
            "instead of “Low - Unknown” · energy ~7, plan 7.5 · Already in slot 9"
        );
        assert_eq!(
            aloud("energy ~7, plan 7.5 · 4 stars"),
            "estimated energy 7, planned energy 7.5, 4 stars"
        );
        // Before the answer nothing can be chosen.
        let rows = filled(&set("a-"), &Value::Null, &HashSet::new(), false);
        assert_eq!((rows.len(), rows[1].tick), (2, None));
    }

    #[test]
    fn a_new_order_says_where_each_track_was_and_the_old_one_where_it_goes() {
        let answer = json!({
            "better": true, "order": ["3", "2", "1"],
            "moves": [{"from": 3, "to": 1}, {"from": 1, "to": 3}],
            "transitions": [mix("smooth", "new 1"), mix("workable", "new 2")],
            "before": {"weak": 2, "fitting": 5, "planned": 6, "smooth": 1},
            "after": {"weak": 0, "fitting": 2, "planned": 6, "smooth": 1},
        });
        let brief = |before| -> Vec<_> {
            reordered(&set("aPc"), &answer, before)
                .into_iter()
                .map(|row| (string(&row.slot, "id").to_owned(), row.moved, row.join))
                .collect()
        };
        let row =
            |id: &str, moved: &str, join: &str| (id.to_owned(), moved.to_owned(), join.to_owned());
        assert_eq!(
            brief(false),
            [
                row("3", "from 3", ""),
                row("2", "", "new 1"),
                row("1", "from 1", "new 2")
            ]
        );
        assert_eq!(
            brief(true),
            [
                row("1", "to 3", ""),
                row("2", "", "was 1"),
                row("3", "to 1", "was 2")
            ]
        );
        let (line, detail) = reorder_words(&set("aPc"), &answer);
        assert_eq!(
            line.shown,
            "Weak transitions 2 → 0 · 2 moved · 1 pinned stayed"
        );
        assert_eq!(
            line.spoken,
            "Weak transitions go from 2 to 0, 2 moved, 1 pinned stayed"
        );
        assert_eq!(detail, "3 fewer tracks fit your energy plan");
    }

    #[test]
    fn what_gets_worse_is_said_and_nothing_better_is_no_promise() {
        let answer = |before: [u64; 3], after: [u64; 3]| {
            let side = |[weak, fitting, smooth]: [u64; 3]| json!({"weak": weak, "fitting": fitting, "planned": 6, "smooth": smooth});
            json!({"better": true, "moves": [], "before": side(before), "after": side(after)})
        };
        let detail = |before, after| reorder_words(&set("abc"), &answer(before, after)).1;
        assert_eq!(
            detail([2, 5, 3], [1, 4, 1]),
            "1 fewer track fits your energy plan · 2 fewer smooth transitions"
        );
        assert_eq!(
            detail([2, 4, 1], [1, 6, 3]),
            "2 more tracks fit your energy plan"
        );
        assert_eq!(
            detail([2, 4, 1], [1, 4, 2]),
            "As many tracks fit your energy plan as before"
        );
        let nothing = json!({"better": false, "message": "No order with fewer weak transitions was found.", "before": {"weak": 2}});
        let (line, detail) = reorder_words(&set("aPc"), &nothing);
        assert_eq!(
            line.shown,
            "No order with fewer weak transitions was found."
        );
        assert_eq!(detail, "1 pinned track kept in place.");
    }

    #[test]
    fn a_fill_is_summed_up_before_and_after() {
        let answer = json!({
            "slots": [{"row": {}}, {"row": {}}], "filled": 2, "left": 0,
            "before": {"weak": 1}, "after": {"weak": 2, "fitting": 9, "planned": 12},
        });
        let (line, detail) = fill_words(&set("a-b-c-?"), &answer, false);
        assert_eq!(
            line.shown,
            "2 of 3 filled · weak transitions 1 → 2 · 9 of 12 tracks fit your plan"
        );
        assert!(line.spoken.contains("weak transitions go from 1 to 2"));
        assert_eq!(detail, "");
        let line = |before: u64, after: u64| {
            weak(&json!({"before": {"weak": before}, "after": {"weak": after}})).shown
        };
        assert_eq!(line(0, 0), "no weak transitions");
        assert_eq!(line(1, 1), "1 weak transition, as before");
    }

    #[test]
    fn with_nothing_to_fill_it_says_what_would_help_and_where() {
        let any = json!({"label": "Any BPM", "adds": 3, "change": {"options": {"bpm": "any"}}});
        let key = json!({"label": "Any key", "adds": 9, "change": {"options": {"key": "off"}}});
        let rule =
            json!({"label": "Allow repeats", "adds": 1, "change": {"rules": {"noRepeats": false}}});
        let words = |slots: Value| {
            let answer = json!({"slots": slots, "filled": 0, "left": 2});
            let (line, detail) = fill_words(&set("a--"), &answer, false);
            assert_eq!(line.shown, "No track fits any empty slot.");
            detail
        };
        assert_eq!(
            words(json!([{"loosen": [key, any]}, {"loosen": [any]}])),
            "“Any BPM” would help, in 2 of 2 slots. Change it in a slot’s Suggestions."
        );
        assert_eq!(
            words(json!([{"loosen": [rule]}])),
            "“Allow repeats” would help. Change it in the set’s details."
        );
        let pair = json!({"labels": ["Any BPM", "Any key"], "adds": 4, "changes": [{"options": {}}, {"options": {}}]});
        assert_eq!(
            words(json!([{"loosen": [], "loosenPair": pair}])),
            "“Any BPM” with “Any key” would help. Change it in a slot’s Suggestions."
        );
        assert!(words(json!([{"loosen": []}])).starts_with("No single change helps."));

        let none = json!({"slots": [], "filled": 0});
        let said = |pattern: &str, named| fill_words(&set(pattern), &none, named).0.shown;
        assert_eq!(said("a-", false), "Every empty slot is left out.");
        assert_eq!(
            said("a?", false),
            "Every empty slot has a line of your tracklist."
        );
        assert_eq!(said("a?", true), "Every empty slot is left out.");
        assert_eq!(said("a", false), "This set has no empty slots.");
    }

    #[test]
    fn rules_of_the_set_and_notes_are_short() {
        assert_eq!(
            set_rules(&json!({"noRepeats": true, "artistSpacing": 0, "skipSessions": 0})),
            ""
        );
        assert_eq!(
            set_rules(&json!({"noRepeats": false, "artistSpacing": 3, "skipSessions": 2})),
            "the same track may come twice, 3 tracks between two by an artist, \
             nothing from the last 2 sessions"
        );
        assert_eq!(notes(&json!({"notes": []})), "");
        assert_eq!(notes(&json!({"notes": ["One."]})), "One.");
        assert_eq!(
            notes(&json!({"notes": ["One.", "Two.", "Three."]})),
            "One. 2 more like it."
        );
    }
}
