//! What the Matches tab says, made from the library's answer.

use openlib::library::MAX_SLOTS;
use serde_json::{Map, Value, json};

use crate::desktop::{
    SuggestRow, SuggestSide,
    sets::count,
    tint::key_code,
    workspace::{array, make_row, string},
};

/// The longest title on a button.
const TITLE: usize = 26;

/// With no more than this many tracks the tab offers to loosen a rule.
pub(super) const FEW: u64 = 5;

pub(super) fn short(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_owned();
    }
    let start: String = text.chars().take(most - 1).collect();
    format!("{}…", start.trim_end())
}

fn title(track: &Value) -> &str {
    match string(track, "title") {
        "" => "Untitled track",
        title => title,
    }
}

/// With one decimal when it has any.
fn tempo(value: &Value) -> Option<String> {
    let bpm = value.as_f64().filter(|bpm| *bpm > 0.0)?;
    Some(format!("{}", (bpm * 10.0).round() / 10.0))
}

/// The lines under the title: what is before the slot, what comes after it, the plan and what
/// it holds.
#[derive(Debug, PartialEq)]
pub(super) struct Around {
    pub before: SuggestSide,
    pub after: SuggestSide,
    pub plan: String,
    pub now: String,
    pub spoken: String,
}

fn side(words: impl Into<slint::SharedString>) -> SuggestSide {
    SuggestSide {
        words: words.into(),
        ..Default::default()
    }
}

/// A track beside the slot, and how it is said. `at` is "After" or "Before".
fn neighbor(at: &str, track: &Value) -> (SuggestSide, String) {
    let words = format!("{at} {}", title(track));
    if track["inLibrary"] != true {
        let words = format!("{words}, no longer in your library");
        return (side(words.as_str()), words);
    }
    let bpm = tempo(&track["bpm"]);
    let key = key_code(string(track, "key"));
    let missing = match (&bpm, key.is_empty()) {
        (Some(_), false) => "",
        (Some(_), true) => ", no key",
        (None, false) => ", no BPM",
        (None, true) => ", no BPM or key",
    };
    let mut said = words.clone();
    if let Some(bpm) = &bpm {
        said.push_str(&format!(", {bpm} BPM"));
    }
    if !key.is_empty() {
        said.push_str(&format!(", key {key}"));
    }
    let shown = SuggestSide {
        words: format!("{words}{missing}").into(),
        bpm: bpm.unwrap_or_default().into(),
        key: key.into(),
    };
    (shown, said + missing)
}

/// The track that is matched, and how it is said.
pub(super) fn track(track: &Value) -> (SuggestSide, String) {
    let bpm = tempo(&track["bpm"]).map(|bpm| format!("{bpm} BPM"));
    let key = key_code(string(track, "key"));
    let mut said = vec![title(track).to_owned()];
    said.extend(bpm.clone());
    if !key.is_empty() {
        said.push(format!("key {key}"));
    }
    let shown = SuggestSide {
        words: title(track).into(),
        bpm: bpm.unwrap_or_default().into(),
        key: key.into(),
    };
    (shown, said.join(", "))
}

/// `slots` counts the slot that is asked about, also when it is a new one.
pub(super) fn around(answer: &Value, slots: usize) -> Around {
    let slot = answer["slot"].as_u64().unwrap_or(1) as usize;
    let (first, last) = (slot <= 1, slot >= slots);
    let plain = |words: &str| (side(words), words.to_owned());
    let (before, before_said) = match &answer["previous"] {
        Value::Null if first && last => plain("The only slot in the set"),
        Value::Null if first => plain("First in the set"),
        Value::Null => plain("After an empty slot"),
        track => neighbor("After", track),
    };
    let (after, after_said) = match &answer["next"] {
        Value::Null if first && last => plain(""),
        Value::Null if last => plain("Last in the set"),
        Value::Null => plain("Before an empty slot"),
        track => neighbor("Before", track),
    };
    let plan = answer["target"]
        .as_f64()
        .map_or(String::new(), |level| format!("planned energy {level}"));
    let now = match &answer["current"] {
        Value::Null => String::new(),
        track => title(track).to_owned(),
    };
    let named = |name: &str, words: &str| match words {
        "" => String::new(),
        words => format!("{name} {words}"),
    };
    let said = [before_said, after_said, plan.clone(), named("now", &now)];
    let said: Vec<_> = said.into_iter().filter(|part| !part.is_empty()).collect();
    Around {
        spoken: said.join(", "),
        before,
        after,
        plan,
        now,
    }
}

/// "Slot 4 of 12".
pub(super) fn heading(answer: &Value, slots: usize) -> String {
    let slot = &answer["slot"];
    if answer["slotId"].is_null() {
        format!("New slot {slot}")
    } else {
        format!("Slot {slot} of {slots}")
    }
}

/// "38 tracks fit, best first".
pub(super) fn count_text(answer: &Value) -> String {
    match answer["total"].as_u64().unwrap_or_default() as usize {
        0 => "No track fits".into(),
        1 => "1 track fits".into(),
        total => format!("{} fit, best first", count(total, "track")),
    }
}

/// "Left out: 3 without a BPM, 1 without a key."
pub(super) fn left_out(answer: &Value) -> Option<String> {
    let unknown = &answer["unknown"];
    let left: Vec<_> = [
        ("bpm", "a BPM"),
        ("key", "a key"),
        ("energy", "an energy level"),
    ]
    .into_iter()
    .filter_map(|(field, name)| {
        let tracks = unknown[field].as_u64().filter(|tracks| *tracks > 0)?;
        Some(format!("{tracks} without {name}"))
    })
    .collect();
    (!left.is_empty()).then(|| format!("Left out: {}.", left.join(", ")))
}

/// What the primary button does.
pub(super) fn fill_label(answer: &Value) -> String {
    if answer["slotId"].is_null() {
        format!("Add as slot {}", answer["slot"])
    } else if answer["current"].is_null() {
        format!("Fill slot {}", answer["slot"])
    } else {
        format!("Replace {}", short(title(&answer["current"]), TITLE))
    }
}

pub(super) fn queued_text(track: &str) -> String {
    format!("{} is in the queue.", short(track, TITLE))
}

/// What came of putting this track in. `next` is the slot the tab goes on to.
pub(super) fn filled_text(answer: &Value, track: &str, next: Option<usize>) -> String {
    let slot = &answer["slot"];
    let track = short(track, TITLE);
    if !answer["slotId"].is_null() && !answer["current"].is_null() {
        return format!(
            "Slot {slot}: {track} instead of {}.",
            short(title(&answer["current"]), TITLE)
        );
    }
    let done = format!("{track} is in slot {slot}.");
    match next {
        Some(next) => format!("{done} Now slot {next}."),
        None => format!("{done} No slot is empty."),
    }
}

/// A note of the library, short enough for the panel.
pub(super) fn note(text: &str) -> &str {
    match text {
        "There is no track on either side, so BPM and key are not compared." => {
            "No track on either side to compare with."
        }
        text => text,
    }
}

fn capital(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(char::to_uppercase);
    first.into_iter().flatten().chain(letters).collect()
}

/// A row, without its cover. Outside of a set there is only one way in to speak of.
pub(super) fn row(row: &Value, in_set: bool) -> SuggestRow {
    let shown = make_row(row, false);
    let level = row["energyLevel"].as_u64();
    let estimated = row["energySource"] == "estimate";
    // The energy stands beside the artist, so what shows of the reason leaves it out.
    let words = |field: &str, all: bool| {
        let parts = array(&row[field]).iter();
        let parts =
            parts.filter(|part| all || !matches!(string(part, "kind"), "energy" | "noEnergy"));
        let texts = parts.map(|part| {
            let text = string(part, "text");
            match text.strip_prefix("In ") {
                Some(rest) if !in_set && part["kind"] == "mix" => rest,
                _ if !in_set && part["kind"] == "weakIn" => "Weak mix",
                _ => text,
            }
        });
        texts.collect::<Vec<_>>().join(" · ")
    };
    let weak = array(&row["warnings"])
        .iter()
        .any(|warning| matches!(string(warning, "kind"), "weakIn" | "weakOut"));
    let reason = |all: bool| {
        let parts = [words("warnings", all), words("reasons", all)].into_iter();
        let parts = parts.filter(|part| !part.is_empty()).collect::<Vec<_>>();
        capital(&parts.join(" · "))
    };
    let energy = level.map(|level| format!("energy {}{level}", if estimated { "~" } else { "" }));
    let detail = [Some(shown.artist.to_string()), energy]
        .into_iter()
        .flatten();
    let detail = detail.filter(|part| !part.is_empty()).collect::<Vec<_>>();
    let mut said = vec![shown.title.to_string(), shown.artist.to_string()];
    if shown.bpm != "—" {
        said.push(format!("{} BPM", shown.bpm));
    }
    if shown.key != "—" {
        said.push(format!("key {}", shown.key));
    }
    said.extend(level.map(|level| {
        let source = if estimated {
            "estimated energy"
        } else {
            "energy"
        };
        format!("{source} {level}")
    }));
    said.extend(match shown.rating_value {
        0 => None,
        1 => Some("1 star".to_owned()),
        stars => Some(format!("{stars} stars")),
    });
    said.extend(Some(reason(true)).filter(|reason| !reason.is_empty()));
    SuggestRow {
        id: string(row, "trackId").into(),
        title: shown.title,
        detail: detail.join(" · ").into(),
        bpm: shown.bpm,
        key: shown.key,
        reason: reason(false).into(),
        weak,
        spoken: said.join(", ").into(),
        ..Default::default()
    }
}

/// A button that lets more tracks in.
#[derive(Debug, PartialEq)]
pub(super) struct Loosen {
    pub label: String,
    pub spoken: String,
    /// Each holds `options` or `rules`.
    pub changes: Vec<Value>,
}

/// What the library proposes when only a few tracks fit.
pub(super) fn loosen(answer: &Value) -> Vec<Loosen> {
    if answer["total"].as_u64().unwrap_or_default() > FEW {
        return Vec::new();
    }
    let offer = |name: String, adds: &Value, changes: Vec<Value>| {
        // These hold for every slot, so they do not look like the rules above.
        let of_set = changes.iter().any(|change| change["rules"].is_object());
        let name = if of_set {
            format!("{name}, in the whole set")
        } else {
            name
        };
        let tracks = count(adds.as_u64().unwrap_or_default() as usize, "track");
        Loosen {
            label: format!("{name} +{adds}"),
            spoken: format!("{name}, adds {tracks}"),
            changes,
        }
    };
    let single: Vec<_> = array(&answer["loosen"])
        .iter()
        .take(3)
        .map(|change| {
            offer(
                string(change, "label").to_owned(),
                &change["adds"],
                vec![change["change"].clone()],
            )
        })
        .collect();
    if !single.is_empty() {
        return single;
    }
    let pair = &answer["loosenPair"];
    if pair.is_null() {
        return Vec::new();
    }
    let labels: Vec<_> = array(&pair["labels"])
        .iter()
        .filter_map(Value::as_str)
        .collect();
    vec![offer(
        labels.join(" and ").replace(" and Any ", " and any "),
        &pair["adds"],
        array(&pair["changes"]).to_vec(),
    )]
}

/// The set's rules among these changes, together.
pub(super) fn set_rules(changes: &[Value]) -> Map<String, Value> {
    let rules = changes
        .iter()
        .filter_map(|change| change["rules"].as_object());
    rules
        .flatten()
        .map(|(rule, value)| (rule.clone(), value.clone()))
        .collect()
}

/// What several names come to on one line.
pub(super) fn chosen_text(chosen: &[String], none: &str) -> String {
    match chosen {
        [] => none.to_owned(),
        [name] => name.clone(),
        [first, rest @ ..] => format!("{first} +{}", rest.len()),
    }
}

/// The name on the button for presets.
pub(super) fn preset_label(preset: Option<&Value>, options: &Value) -> String {
    let Some(preset) = preset else {
        return "Presets".into();
    };
    let name = short(string(preset, "name"), 18);
    if preset["options"] == *options {
        name
    } else {
        format!("{name}, changed")
    }
}

/// Where to go on after a slot was filled: the next empty one, going around.
pub(super) fn next_empty(set: &Value, after: &str) -> Option<(String, usize)> {
    let slots = array(&set["slots"]);
    let id = crate::desktop::sets::next_empty(slots, after)?;
    let index = slots.iter().position(|slot| slot["id"] == id.as_str())?;
    Some((id, index + 1))
}

/// The set as it is, for an answer whose slot has gone.
pub(super) fn has_slot(set: &Value, id: &str) -> bool {
    array(&set["slots"]).iter().any(|slot| slot["id"] == id)
}

/// What an answer would say about a slot of this set before any track is looked at. Without a
/// slot it is a new one at the end. `track` finds a track of the library.
pub(super) fn unanswered<'a>(
    set: &Value,
    slot: Option<&str>,
    track: impl Fn(&str) -> Option<&'a Value>,
) -> Option<Value> {
    let slots = array(&set["slots"]);
    let at = match slot {
        Some(id) => slots.iter().position(|slot| slot["id"] == id)?,
        // Where a full set goes instead is known in a moment.
        None if slots.len() >= MAX_SLOTS => return None,
        None => slots.len(),
    };
    let shown = |index: Option<usize>| {
        let slot = index.and_then(|index| slots.get(index));
        let Some(slot) = slot.filter(|slot| !slot["trackId"].is_null()) else {
            return Value::Null;
        };
        let known = track(string(slot, "trackId")).unwrap_or(&Value::Null);
        json!({"title": slot["title"], "inLibrary": slot["inLibrary"],
            "bpm": known["bpm"], "key": known["key"]})
    };
    Some(json!({
        "revision": set["revision"], "slotId": slot, "slot": at + 1, "total": 0,
        "previous": shown(at.checked_sub(1)), "current": shown(Some(at)),
        "next": shown(Some(at + 1)),
    }))
}

/// The same for what goes after a track.
pub(super) fn unanswered_track(track: Option<&Value>) -> Value {
    json!({"total": 0, "previous": track})
}

/// Fields of the answer that belong to all rows.
pub(super) fn without_rows(mut answer: Value) -> (Value, Vec<Value>) {
    let rows = array(&answer["rows"]).to_vec();
    answer["rows"] = json!([]);
    (answer, rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(title: &str, bpm: Value, key: Value) -> Value {
        json!({"title": title, "bpm": bpm, "key": key, "inLibrary": true})
    }

    #[test]
    fn the_surroundings_in_words() {
        let answer = json!({
            "slot": 4, "target": 7.5, "previous": track("Night Driver", json!(124.0), json!("8A")),
            "next": track("Low Light", json!(126.04), json!("Em")),
        });
        let side = |words: &str, bpm: &str, key: &str| SuggestSide {
            words: words.into(),
            bpm: bpm.into(),
            key: key.into(),
        };
        let full = around(&answer, 12);
        assert_eq!(full.before, side("After Night Driver", "124", "8A"));
        assert_eq!(full.after, side("Before Low Light", "126", "9A"));
        assert_eq!(full.plan, "planned energy 7.5");
        assert_eq!(
            full.spoken,
            "After Night Driver, 124 BPM, key 8A, Before Low Light, 126 BPM, key 9A, \
             planned energy 7.5"
        );
        let words = |slot, slots, previous: Value, next: Value| {
            let answer = json!({"slot": slot, "previous": previous, "next": next, "target": null});
            let around = around(&answer, slots);
            [around.before, around.after].map(|side| side.words.to_string())
        };
        let null = || Value::Null;
        assert_eq!(
            words(1, 3, null(), null()),
            ["First in the set", "Before an empty slot"]
        );
        assert_eq!(
            words(3, 3, null(), null()),
            ["After an empty slot", "Last in the set"]
        );
        assert_eq!(
            words(1, 1, null(), null()),
            ["The only slot in the set", ""]
        );
        let gone = json!({"title": "Lost", "inLibrary": false});
        let bare = track("Bare", null(), null());
        assert_eq!(
            words(2, 3, gone, bare),
            [
                "After Lost, no longer in your library",
                "Before Bare, no BPM or key"
            ]
        );
        let (shown, said) = super::track(&answer["previous"]);
        assert_eq!(shown, side("Night Driver", "124 BPM", "8A"));
        assert_eq!(said, "Night Driver, 124 BPM, key 8A");
    }

    #[test]
    fn counts_and_buttons() {
        let fit = |total| count_text(&json!({"total": total}));
        assert_eq!(fit(38), "38 tracks fit, best first");
        assert_eq!(
            (fit(1), fit(0)),
            ("1 track fits".into(), "No track fits".into())
        );
        let left = |bpm, key, energy| {
            left_out(&json!({"unknown": {"bpm": bpm, "key": key, "energy": energy}}))
        };
        assert_eq!(left(0, 0, 0), None);
        assert_eq!(
            left(3, 1, 0).unwrap(),
            "Left out: 3 without a BPM, 1 without a key."
        );
        assert_eq!(
            left(0, 0, 2).unwrap(),
            "Left out: 2 without an energy level."
        );

        let empty = json!({"slotId": "a", "slot": 4, "current": null});
        let full = json!({"slotId": "a", "slot": 4, "current": {"title": "Night Driver"}});
        let new = json!({"slotId": null, "slot": 13, "current": null});
        assert_eq!(fill_label(&empty), "Fill slot 4");
        assert_eq!(fill_label(&full), "Replace Night Driver");
        assert_eq!(fill_label(&new), "Add as slot 13");
        assert_eq!(heading(&empty, 12), "Slot 4 of 12");
        assert_eq!(heading(&new, 13), "New slot 13");
        assert_eq!(
            filled_text(&empty, "River Glow", Some(6)),
            "River Glow is in slot 4. Now slot 6."
        );
        assert_eq!(
            filled_text(&new, "River Glow", None),
            "River Glow is in slot 13. No slot is empty."
        );
        assert_eq!(
            filled_text(&full, "River Glow", None),
            "Slot 4: River Glow instead of Night Driver."
        );
    }

    #[test]
    fn an_estimate_is_never_a_fact() {
        let shown = |level: Value, source: &str| {
            row(
                &json!({
                    "trackId": "t", "title": "River Glow", "artist": "Dusk", "bpm": 125.0, "key": "Am",
                    "energyLevel": level, "energySource": source, "rating": null,
                    "reasons": [{"kind": "mix", "text": "In +1 BPM, same key"}],
                    "warnings": [{"kind": "weakOut", "text": "Weak mix out"}],
                }),
                true,
            )
        };
        let guess = shown(json!(7), "estimate");
        assert_eq!(
            guess.spoken,
            "River Glow, Dusk, 125 BPM, key 8A, estimated energy 7, \
             Weak mix out · In +1 BPM, same key"
        );
        assert!(guess.weak);
        assert_eq!(guess.detail, "Dusk · energy ~7");
        let set = shown(json!(7), "manual");
        assert!(set.spoken.contains(", energy 7,"));
        let unknown = shown(Value::Null, "");
        assert!(!unknown.spoken.contains("energy"));
        assert_eq!(unknown.detail, "Dusk");
    }

    #[test]
    fn the_energy_is_said_with_the_plan_and_shown_beside_the_artist() {
        let row = row(
            &json!({
                "trackId": "t", "title": "River Glow", "artist": "Dusk", "energyLevel": 7,
                "energySource": "manual", "warnings": [], "reasons": [
                    {"kind": "mix", "text": "In +1 BPM, same key"},
                    {"kind": "energy", "text": "energy 7, plan 6"},
                    {"kind": "genre", "text": "Disco"},
                ],
            }),
            true,
        );
        assert_eq!(row.detail, "Dusk · energy 7");
        assert_eq!(row.reason, "In +1 BPM, same key · Disco");
        assert!(row.spoken.contains("energy 7, plan 6"));
    }

    #[test]
    fn loosening_is_for_a_handful_and_names_the_set() {
        let change = json!({"options": {"bpm": "any"}});
        let rules = json!({"rules": {"noRepeats": false}});
        let mut answer = json!({
            "total": 0, "loosenPair": null, "loosen": [
                {"label": "Any BPM", "adds": 14, "change": change},
                {"label": "Allow repeats", "adds": 1, "change": rules},
            ],
        });
        let offers = loosen(&answer);
        assert_eq!(offers[0].label, "Any BPM +14");
        assert_eq!(offers[1].label, "Allow repeats, in the whole set +1");
        assert_eq!(
            offers[1].spoken,
            "Allow repeats, in the whole set, adds 1 track"
        );
        answer["total"] = json!(6);
        assert!(loosen(&answer).is_empty());
        answer["total"] = json!(0);
        answer["loosen"] = json!([]);
        assert!(loosen(&answer).is_empty());
        answer["loosenPair"] =
            json!({"labels": ["Any BPM", "Any key"], "adds": 4, "changes": [change, change]});
        let offers = loosen(&answer);
        assert_eq!((offers.len(), offers[0].changes.len()), (1, 2));
        assert_eq!(offers[0].label, "Any BPM and any key +4");
    }

    #[test]
    fn rules_of_the_set_change_together() {
        let changes = [
            json!({"rules": {"noRepeats": false}}),
            json!({"options": {"bpm": "any"}}),
            json!({"rules": {"artistSpacing": 0}}),
        ];
        assert_eq!(
            json!(set_rules(&changes)),
            json!({"noRepeats": false, "artistSpacing": 0})
        );
        assert!(set_rules(&changes[1..2]).is_empty());
    }

    #[test]
    fn a_slot_without_an_answer_still_has_its_place() {
        let set = json!({"revision": 4, "slots": [
            {"id": "a", "trackId": "t", "title": "Night Driver", "inLibrary": true},
            {"id": "b", "trackId": null},
        ]});
        let known = json!({"bpm": 124.0, "key": "8A"});
        let answer = |slot| unanswered(&set, slot, |id| (id == "t").then_some(&known));
        let second = answer(Some("b")).unwrap();
        assert_eq!(heading(&second, 2), "Slot 2 of 2");
        assert_eq!(fill_label(&second), "Fill slot 2");
        let beside = around(&second, 2);
        assert_eq!(
            [beside.before.words, beside.before.bpm, beside.after.words],
            ["After Night Driver", "124", "Last in the set"]
        );
        assert_eq!(
            (&second["total"], &second["revision"]),
            (&json!(0), &json!(4))
        );
        assert_eq!(
            fill_label(&answer(Some("a")).unwrap()),
            "Replace Night Driver"
        );
        assert_eq!(heading(&answer(None).unwrap(), 3), "New slot 3");
        assert!(answer(Some("gone")).is_none());
        let full = json!({"slots": vec![json!({"id": "a"}); MAX_SLOTS]});
        assert!(unanswered(&full, None, |_| None).is_none());
    }

    #[test]
    fn names_on_buttons() {
        assert_eq!(chosen_text(&[], "Any"), "Any");
        let names = ["House", "Disco", "Dub"].map(String::from);
        assert_eq!(chosen_text(&names[..1], "Any"), "House");
        assert_eq!(chosen_text(&names, "Any"), "House +2");
        let preset = json!({"name": "Warm-up", "options": {"bpm": 3}});
        assert_eq!(preset_label(None, &json!({})), "Presets");
        assert_eq!(preset_label(Some(&preset), &json!({"bpm": 3})), "Warm-up");
        assert_eq!(
            preset_label(Some(&preset), &json!({"bpm": 4})),
            "Warm-up, changed"
        );
        assert_eq!(short("Ångström and more", 9), "Ångström…");
        assert_eq!(short("Short", 9), "Short");
    }

    #[test]
    fn the_next_empty_slot_goes_around() {
        let set = json!({"slots": [
            {"id": "a", "trackId": null}, {"id": "b", "trackId": "t"}, {"id": "c", "trackId": "u"},
        ]});
        assert_eq!(next_empty(&set, "c"), Some(("a".into(), 1)));
        assert_eq!(next_empty(&set, "gone"), None);
        assert!(has_slot(&set, "b") && !has_slot(&set, "d"));
    }
}
