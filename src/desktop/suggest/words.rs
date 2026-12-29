//! What the Matches tab says, made from the library's answer.

use openlib::library::MAX_SLOTS;
use serde_json::{Map, Value, json};

use crate::desktop::{
    SuggestRow,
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

/// The line under the heading, what the slot holds, and all of it in a sentence.
#[derive(Debug, PartialEq)]
pub(super) struct Around {
    pub facts: String,
    pub now: String,
    pub spoken: String,
}

/// A track beside the slot, as it shows and as it is said. `at` is "After" or "Before".
fn neighbor(at: &str, track: &Value) -> (String, String) {
    let words = |title: &str| format!("{at} {title}");
    let (mut shown, mut said) = (words(&short(title(track), TITLE)), words(title(track)));
    if track["inLibrary"] != true {
        let gone = ", no longer in your library";
        return (shown + gone, said + gone);
    }
    let bpm = tempo(&track["bpm"]);
    let key = key_code(string(track, "key"));
    let missing = match (&bpm, key.is_empty()) {
        (Some(_), false) => "",
        (Some(_), true) => ", no key",
        (None, false) => ", no BPM",
        (None, true) => ", no BPM or key",
    };
    if let Some(bpm) = &bpm {
        shown.push_str(&format!(", {bpm} BPM"));
        said.push_str(&format!(", {bpm} BPM"));
    }
    if !key.is_empty() {
        shown.push_str(&format!(", {key}"));
        said.push_str(&format!(", key {key}"));
    }
    (shown + missing, said + missing)
}

/// The track that is matched: the heading, its BPM and key, and how it is said.
pub(super) fn track(track: &Value) -> [String; 3] {
    let bpm = tempo(&track["bpm"]).map(|bpm| format!("{bpm} BPM"));
    let key = Some(key_code(string(track, "key"))).filter(|key| !key.is_empty());
    let facts: Vec<_> = bpm.iter().cloned().chain(key.clone()).collect();
    let mut said = vec![title(track).to_owned()];
    said.extend(bpm);
    said.extend(key.map(|key| format!("key {key}")));
    [
        format!("Goes with {}", title(track)),
        facts.join(", "),
        said.join(", "),
    ]
}

/// `slots` counts the slot that is asked about, also when it is a new one.
pub(super) fn around(answer: &Value, slots: usize) -> Around {
    let slot = answer["slot"].as_u64().unwrap_or(1) as usize;
    let (first, last) = (slot <= 1, slot >= slots);
    let plain = |words: &str| (words.to_owned(), words.to_owned());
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
    let joined = |parts: &[String]| {
        let parts = parts.iter().filter(|part| !part.is_empty());
        parts.map(String::as_str).collect::<Vec<_>>().join(", ")
    };
    // Within the line only names start with a capital.
    let after = after.replacen("Before ", "before ", 1);
    let after = after.replacen("Last in", "last in", 1);
    Around {
        facts: joined(&[before, after, plan.clone()]),
        spoken: joined(&[before_said, after_said, plan, named("now", &now)]),
        now,
    }
}

/// "Slot 4 of 12", as it is said.
pub(super) fn heading(answer: &Value, slots: usize) -> String {
    let slot = &answer["slot"];
    if answer["slotId"].is_null() {
        format!("New slot {slot}")
    } else {
        format!("Slot {slot} of {slots}")
    }
}

/// What sounds like this track: the heading, what is asked, and how the track is said.
pub(super) fn like(track: &Value) -> [String; 3] {
    let [_, _, said] = self::track(track);
    [
        format!("Sounds like {}", title(track)),
        "Any BPM and key, closest first".to_owned(),
        said,
    ]
}

/// "17 tracks fit, 4 left out without BPM or key".
pub(super) fn count_text(answer: &Value) -> String {
    let fit = match answer["total"].as_u64().unwrap_or_default() as usize {
        0 => "No track fits".into(),
        1 => "1 track fits".into(),
        total => format!("{} fit", count(total, "track")),
    };
    let unknown = [
        ("bpm", "BPM"),
        ("key", "key"),
        ("energy", "energy"),
        ("vibe", "vibe"),
    ];
    let unknown = unknown.into_iter().filter(|(field, _)| {
        answer["unknown"][field]
            .as_u64()
            .is_some_and(|some| some > 0)
    });
    let names: Vec<_> = unknown.map(|(_, name)| name).collect();
    let names = match names.as_slice() {
        [] => return fit,
        [name] => (*name).to_owned(),
        [names @ .., last] => format!("{} or {last}", names.join(", ")),
    };
    format!("{fit}, {} left out without {names}", answer["leftOut"])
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

pub(super) fn capital(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(char::to_uppercase);
    first.into_iter().flatten().chain(letters).collect()
}

/// A reason in words. What tracks sound like is said the same everywhere.
pub(in crate::desktop) fn reason_text(part: &Value) -> String {
    match (string(part, "kind"), string(part, "level")) {
        ("similar", "close") => "sounds close".into(),
        ("similar", _) => "somewhat alike".into(),
        ("vibe", _) => {
            let matched = array(&part["matched"]).iter();
            let matched: Vec<_> = matched.filter_map(Value::as_str).collect();
            matched.join(", ")
        }
        _ => string(part, "text").to_owned(),
    }
}

/// How a track goes with the one that others are to sound like, as it shows and as it is said.
/// `shared` are vibes that both have.
fn alike(row: &Value, shared: &[String]) -> [String; 2] {
    let near = match string(row, "similar") {
        _ if row["sameRecording"] == true => "same recording",
        "close" => "sounds close",
        "some" => "somewhat alike",
        _ => "sounds different",
    };
    let mix = array(&row["reasons"])
        .iter()
        .find(|part| part["kind"] == "mix");
    let mix = mix.map_or("", |mix| string(mix, "text"));
    let mix = mix.strip_prefix("In ").unwrap_or(mix);
    let mix: Vec<_> = mix.split(", ").filter(|part| !part.is_empty()).collect();
    let words = |all: bool| {
        // BPM and key stand at the end of the row, so only what helps is said of them.
        let quiet =
            |part: &str| part == "same tempo" || part == "key clash" || part.ends_with("unknown");
        let mix = mix.iter().filter(|part| all || !quiet(part));
        let shared = shared.iter().map(String::as_str);
        let parts: Vec<_> = std::iter::once(near)
            .chain(mix.copied())
            .chain(shared)
            .collect();
        capital(&parts.join(", "))
    };
    [words(false), words(true)]
}

/// A row, without its cover. Outside of a set there is only one way in to speak of.
pub(in crate::desktop) fn row(row: &Value, in_set: bool) -> SuggestRow {
    // The energy stands beside the artist, so what shows of the reason leaves it out. Where the
    // track only goes in, "In" says nothing.
    let words = |field: &str, all: bool| {
        let sound = |part: &Value| matches!(string(part, "kind"), "vibe" | "similar");
        let (heard, rest): (Vec<_>, Vec<_>) = array(&row[field])
            .iter()
            .filter(|part| all || !matches!(string(part, "kind"), "energy" | "noEnergy"))
            .partition(|part| sound(part));
        let mut texts: Vec<_> = rest
            .into_iter()
            .map(|part| {
                let text = reason_text(part);
                match text.strip_prefix("In ") {
                    Some(rest)
                        if part["kind"] == "mix"
                            && !(in_set && (all || text.contains(" · Out "))) =>
                    {
                        rest.to_owned()
                    }
                    _ if !in_set && part["kind"] == "weakIn" => "Weak mix".to_owned(),
                    _ => text,
                }
            })
            .collect();
        if !heard.is_empty() {
            let heard: Vec<_> = heard.into_iter().map(reason_text).collect();
            let heard = heard.join(", ");
            // How it sounds goes with the BPM and key it follows.
            match texts.first_mut() {
                Some(mix) if !mix.contains(" · ") => {
                    let short = mix.strip_prefix("same tempo, ").filter(|_| !all);
                    *mix = format!("{}, {heard}", short.unwrap_or(mix));
                }
                _ => texts.insert(texts.len().min(1), heard),
            }
        }
        texts.join(" · ")
    };
    let weak = array(&row["warnings"])
        .iter()
        .any(|warning| matches!(string(warning, "kind"), "weakIn" | "weakOut"));
    let reason = |all: bool| {
        let parts = [words("warnings", all), words("reasons", all)].into_iter();
        let parts = parts.filter(|part| !part.is_empty()).collect::<Vec<_>>();
        capital(&parts.join(" · "))
    };
    line(row, [reason(false), reason(true)], weak)
}

/// The same for a track that sounds like the one that is matched, at any BPM and key.
pub(super) fn similar_row(row: &Value, shared: &[String]) -> SuggestRow {
    line(row, alike(row, shared), false)
}

/// `reason` is what shows of it, then all of it.
fn line(row: &Value, [reason, whole]: [String; 2], weak: bool) -> SuggestRow {
    let shown = make_row(row, false);
    let level = row["energyLevel"].as_u64();
    let estimated = row["energySource"] == "estimate";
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
    said.extend(Some(whole).filter(|reason| !reason.is_empty()));
    let tip = [shown.title.to_string(), detail.join(" · "), reason.clone()];
    let tip: Vec<_> = tip.into_iter().filter(|line| !line.is_empty()).collect();
    SuggestRow {
        id: string(row, "trackId").into(),
        title: shown.title,
        tip: tip.join("\n").into(),
        bpm: shown.bpm,
        key: shown.key,
        reason: reason.into(),
        weak,
        spoken: said.join(", ").into(),
        ..Default::default()
    }
}

/// A button that lets more tracks in.
#[derive(Debug, PartialEq)]
pub(super) struct Loosen {
    pub label: String,
    /// "+21 tracks".
    pub adds: String,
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
            adds: format!("+{tracks}"),
            label: name.clone(),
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

/// An answer about what sounds alike, from the row at `offset` on. Tracks that were never
/// listened to come last, and nothing can be said about them.
pub(super) fn only_heard(mut answer: Value, offset: usize) -> Value {
    let rows = answer["rows"].as_array_mut();
    let kept = rows.and_then(|rows| {
        let before = rows.len();
        rows.retain(|row| !row["similar"].is_null());
        (rows.len() < before).then_some(rows.len())
    });
    if let Some(kept) = kept {
        answer["total"] = json!(offset + kept);
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn how_it_sounds_follows_bpm_and_key() {
        let sound = [
            json!({"kind": "vibe", "text": "sounds dark, Warehouse", "matched": ["dark", "Warehouse"]}),
            json!({"kind": "similar", "text": "sounds very similar", "level": "close"}),
        ];
        let shown = |mix: &str, in_set| {
            let mut reasons = vec![
                json!({"kind": "mix", "text": mix}),
                json!({"kind": "genre", "text": "Disco"}),
            ];
            reasons.extend(sound.clone());
            row(
                &json!({"title": "River Glow", "reasons": reasons, "warnings": []}),
                in_set,
            )
        };
        let track = shown("In same tempo, same key", false);
        assert_eq!(
            track.reason,
            "Same key, dark, Warehouse, sounds close · Disco"
        );
        assert!(
            track
                .spoken
                .ends_with("Same tempo, same key, dark, Warehouse, sounds close · Disco")
        );
        assert_eq!(
            shown("In key up · Out key down", true).reason,
            "In key up · Out key down · dark, Warehouse, sounds close · Disco"
        );
    }

    #[test]
    fn what_sounds_alike_says_so_first() {
        let shown = |mix: &str, similar: &str, same: bool, shared: &[&str]| {
            let shared: Vec<_> = shared.iter().map(|vibe| (*vibe).to_owned()).collect();
            let row = json!({
                "title": "River Glow", "similar": similar, "sameRecording": same,
                "reasons": [{"kind": "mix", "text": mix}],
                "warnings": [{"kind": "weakIn", "text": "Weak mix in"}],
            });
            similar_row(&row, &shared)
        };
        let far = shown("In +20 BPM, key clash", "close", false, &[]);
        assert_eq!(far.reason, "Sounds close, +20 BPM");
        assert!(!far.weak && far.spoken.ends_with("+20 BPM, key clash"));
        assert_eq!(
            shown("In same tempo, same key", "some", false, &["dark"]).reason,
            "Somewhat alike, same key, dark"
        );
        assert_eq!(
            shown("In same tempo, same key", "close", true, &[]).reason,
            "Same recording, same key"
        );
        assert_eq!(shown("", "far", false, &[]).reason, "Sounds different");
    }

    #[test]
    fn tracks_nobody_listened_to_are_not_alike() {
        let rows = json!([{"similar": "close"}, {"similar": "far"}, {"similar": null}]);
        let cut = only_heard(json!({"rows": rows, "total": 90}), 60);
        assert_eq!((array(&cut["rows"]).len(), &cut["total"]), (2, &json!(62)));
        let whole = only_heard(json!({"rows": [{"similar": "far"}], "total": 90}), 0);
        assert_eq!(whole["total"], 90);
    }

    fn track(title: &str, bpm: Value, key: Value) -> Value {
        json!({"title": title, "bpm": bpm, "key": key, "inLibrary": true})
    }

    #[test]
    fn the_surroundings_in_words() {
        let answer = json!({
            "slot": 4, "target": 7.5, "previous": track("Night Driver", json!(124.0), json!("8A")),
            "next": track("Low Light", json!(126.04), json!("Em")),
        });
        let full = around(&answer, 12);
        assert_eq!(
            full.facts,
            "After Night Driver, 124 BPM, 8A, before Low Light, 126 BPM, 9A, planned energy 7.5"
        );
        assert_eq!(
            full.spoken,
            "After Night Driver, 124 BPM, key 8A, Before Low Light, 126 BPM, key 9A, \
             planned energy 7.5"
        );
        let words = |slot, slots, previous: Value, next: Value| {
            let answer = json!({"slot": slot, "previous": previous, "next": next, "target": null});
            around(&answer, slots).facts
        };
        let null = || Value::Null;
        assert_eq!(
            words(1, 3, null(), null()),
            "First in the set, before an empty slot"
        );
        assert_eq!(
            words(3, 3, null(), null()),
            "After an empty slot, last in the set"
        );
        assert_eq!(words(1, 1, null(), null()), "The only slot in the set");
        let gone = json!({"title": "Lost", "inLibrary": false});
        let bare = track("Bare", null(), null());
        assert_eq!(
            words(2, 3, gone, bare),
            "After Lost, no longer in your library, before Bare, no BPM or key"
        );
        assert_eq!(
            super::track(&answer["previous"]),
            [
                "Goes with Night Driver",
                "124 BPM, 8A",
                "Night Driver, 124 BPM, key 8A"
            ]
        );
        assert_eq!(super::track(&track("Bare", null(), null()))[1], "");
    }

    #[test]
    fn counts_and_buttons() {
        let fit = |total| count_text(&json!({"total": total}));
        assert_eq!(fit(38), "38 tracks fit");
        assert_eq!(
            (fit(1), fit(0)),
            ("1 track fits".into(), "No track fits".into())
        );
        let left = |bpm, key, energy| {
            let unknown = json!({"bpm": bpm, "key": key, "energy": energy});
            count_text(&json!({"total": 17, "leftOut": 4, "unknown": unknown}))
        };
        assert_eq!(left(0, 0, 0), "17 tracks fit");
        assert_eq!(left(4, 0, 0), "17 tracks fit, 4 left out without BPM");
        assert_eq!(
            left(3, 2, 0),
            "17 tracks fit, 4 left out without BPM or key"
        );
        assert_eq!(
            left(3, 2, 1),
            "17 tracks fit, 4 left out without BPM, key or energy"
        );

        let vibe = json!({"total": 1, "leftOut": 3, "unknown": {"bpm": 1, "vibe": 2}});
        assert_eq!(
            count_text(&vibe),
            "1 track fits, 3 left out without BPM or vibe"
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
        assert_eq!(
            guess.tip,
            "River Glow\nDusk · energy ~7\nWeak mix out · +1 BPM, same key"
        );
        let set = shown(json!(7), "manual");
        assert!(set.spoken.contains(", energy 7,"));
        let unknown = shown(Value::Null, "");
        assert!(!unknown.spoken.contains("energy"));
        assert!(unknown.tip.starts_with("River Glow\nDusk\n"));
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
        assert!(row.tip.contains("\nDusk · energy 7\n"));
        assert_eq!(row.reason, "+1 BPM, same key · Disco");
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
        assert_eq!(
            (offers[0].label.as_str(), offers[0].adds.as_str()),
            ("Any BPM", "+14 tracks")
        );
        assert_eq!(offers[1].label, "Allow repeats, in the whole set");
        assert_eq!(offers[1].adds, "+1 track");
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
        assert_eq!(offers[0].label, "Any BPM and any key");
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
            beside.facts,
            "After Night Driver, 124 BPM, 8A, last in the set"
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
