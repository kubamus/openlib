//! The words for what tracks sound like, and nothing else.

use anyhow::{Context, Result, bail};
use openlib_ui::VibeLine;
use serde_json::Value;

use super::{array, fold, string};

/// The two ends of every axis, in the order of the screens. Two in a row stand opposite.
pub(in crate::desktop) const POLES: [(&str, &str); 14] = [
    ("dark", "Dark"),
    ("bright", "Bright"),
    ("chilled", "Chilled"),
    ("driving", "Driving"),
    ("smooth", "Smooth"),
    ("hard", "Hard"),
    ("electronic", "Electronic"),
    ("organic", "Organic"),
    ("melodic", "Melodic"),
    ("percussive", "Percussive"),
    ("instrumental", "Instrumental"),
    ("vocal", "Vocal"),
    ("varied", "Varied"),
    ("hypnotic", "Hypnotic"),
];
/// Where each of those axes is in `vibePositions`, which has the order of the library.
const PLACES: [usize; 7] = [0, 1, 2, 4, 5, 3, 6];
/// The first poles that are less reliable: one axis in this table, for the last two pairs.
pub(super) const LESS_RELIABLE: usize = 10;
/// From here a side is clear, as in the library.
const CLEAR: i64 = 2;
/// What a rule says about a vibe that was deleted since.
pub(super) const DELETED: &str = "A deleted vibe";

/// A vibe of the user's: its id and its name.
pub(in crate::desktop) type Own = (String, String);

/// From the answer of `customVibes`.
pub(in crate::desktop) fn own_vibes(answer: &Value) -> Vec<Own> {
    let vibe = |vibe| {
        (
            string(vibe, "id").to_owned(),
            string(vibe, "name").to_owned(),
        )
    };
    array(&answer["vibes"]).iter().map(vibe).collect()
}

fn pole(id: &str) -> Option<&'static str> {
    POLES.iter().find(|pole| pole.0 == id).map(|pole| pole.1)
}

/// The other end of the axis of a pole. A vibe of the user's has none.
pub(super) fn opposite(id: &str) -> Option<&'static str> {
    let index = POLES.iter().position(|pole| pole.0 == id)?;
    Some(POLES[index ^ 1].0)
}

fn name<'a>(id: &str, own: &'a [Own]) -> Option<&'a str> {
    pole(id).or_else(|| Some(own.iter().find(|vibe| vibe.0 == id)?.1.as_str()))
}

/// "Dark, driving, Warehouse": one phrase, but the user's names stay as they wrote them.
fn phrase(ids: &[&str], own: &[Own]) -> String {
    let mut text = String::new();
    for id in ids {
        let Some(name) = name(id, own) else { continue };
        if text.is_empty() {
            text.push_str(name);
        } else {
            text.push_str(", ");
            text.push_str(if pole(id).is_some() { id } else { name });
        }
    }
    text
}

/// For the table: without the less reliable ones. Empty for a track that is not analyzed.
pub(in crate::desktop) fn of_track(track: &Value, own: &[Own]) -> String {
    let Some(vibes) = track["vibes"].as_array() else {
        return String::new();
    };
    let has = |id: &str| vibes.iter().any(|vibe| vibe == id);
    let poles = POLES[..LESS_RELIABLE].iter().map(|pole| pole.0);
    let ids: Vec<_> = poles
        .chain(own.iter().map(|vibe| vibe.0.as_str()))
        .filter(|id| has(id))
        .collect();
    if ids.is_empty() {
        "In between".into()
    } else {
        phrase(&ids, own)
    }
}

/// Writes the words of every track into `workspaceState`, on the worker that read it.
pub(in crate::desktop) fn words_of_tracks(snapshot: &mut Value) {
    let own = own_vibes(&snapshot["customVibes"]);
    let mut heard = false;
    for track in snapshot["tracks"].as_array_mut().into_iter().flatten() {
        heard |= !track["vibes"].is_null();
        let words = of_track(track, &own);
        if !words.is_empty() {
            track["vibeWords"] = words.into();
        }
    }
    snapshot["heard"] = heard.into();
}

/// The user's vibes that a track has.
pub(super) fn own_of_track(track: &Value, own: &[Own]) -> String {
    let vibes = array(&track["vibes"]);
    let names = own
        .iter()
        .filter(|vibe| vibes.iter().any(|id| *id == vibe.0));
    let names: Vec<_> = names.map(|vibe| vibe.1.as_str()).collect();
    names.join(", ")
}

/// What the filter asks for, short enough for its button.
pub(in crate::desktop) fn chosen(ids: &[String], own: &[Own]) -> String {
    let order = POLES
        .iter()
        .map(|pole| pole.0)
        .chain(own.iter().map(|vibe| vibe.0.as_str()));
    let ids: Vec<_> = order
        .filter(|id| ids.iter().any(|chosen| chosen == id))
        .collect();
    match ids.as_slice() {
        [first, _, _, ..] => format!("{} + {}", phrase(&[first], own), ids.len() - 1),
        few => phrase(few, own),
    }
}

/// The lines of Track details.
pub(super) fn lines(track: &Value) -> Vec<VibeLine> {
    let positions = array(&track["vibePositions"]);
    let line = |(index, place): (usize, usize)| {
        let [left, right] = [index * 2, index * 2 + 1].map(|pole| POLES[pole].1);
        let position = positions[place].as_i64().unwrap_or_default().clamp(-5, 5);
        let side = if position.abs() < CLEAR {
            "in between"
        } else if position < 0 {
            left
        } else {
            right
        };
        let trusted = index * 2 < LESS_RELIABLE;
        VibeLine {
            left: left.into(),
            right: right.into(),
            position: position as i32,
            clear: if trusted && position.abs() >= CLEAR {
                position.signum() as i32
            } else {
                0
            },
            spoken: format!(
                "{left} and {}: {}{}",
                right.to_lowercase(),
                side.to_lowercase(),
                if trusted { "" } else { ", less reliable" }
            )
            .into(),
        }
    };
    if positions.len() < PLACES.len() {
        return Vec::new();
    }
    PLACES.into_iter().enumerate().map(line).collect()
}

/// Every vibe with a name no other has, for a choice or a text field.
pub(super) fn choices(own: &[Own]) -> Vec<Own> {
    let mut all: Vec<Own> = POLES
        .iter()
        .map(|&(id, name)| (id.into(), name.into()))
        .collect();
    for (id, name) in own {
        let taken = fold(name) == fold(DELETED)
            || all.iter().any(|other| fold(&other.1) == fold(name));
        let name = if taken {
            format!("{name} (yours)")
        } else {
            name.clone()
        };
        all.push((id.clone(), name));
    }
    all
}

/// The vibes typed as names with commas between them.
pub(super) fn read(text: &str, own: &[Own]) -> Result<Vec<String>> {
    let choices = choices(own);
    let mut ids: Vec<String> = Vec::new();
    for name in text
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        let found = choices.iter().find(|choice| fold(&choice.1) == fold(name));
        let (id, _) = found.with_context(|| {
            format!(
                "There is no vibe “{name}”. Use words such as Dark or Driving, or a vibe of yours."
            )
        })?;
        if let Some(other) = opposite(id).filter(|other| ids.iter().any(|id| id == other)) {
            bail!("No track is both {other} and {id}. Choose one of them.");
        }
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    Ok(ids)
}

/// The names that `read` understands.
pub(super) fn write(ids: &[String], own: &[Own]) -> String {
    let choices = choices(own);
    let names = ids
        .iter()
        .filter_map(|id| choices.iter().find(|choice| choice.0 == *id));
    names
        .map(|choice| choice.1.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn own() -> Vec<Own> {
        vec![
            ("custom:1".into(), "Warehouse".into()),
            ("custom:2".into(), "dark".into()),
        ]
    }

    #[test]
    fn the_table_leaves_out_what_is_less_reliable() {
        let words = |vibes: Value| of_track(&json!({"vibes": vibes}), &own());
        assert_eq!(words(json!(["driving", "dark", "vocal"])), "Dark, driving");
        assert_eq!(words(json!(["custom:1", "hard"])), "Hard, Warehouse");
        assert_eq!(words(json!(["custom:1"])), "Warehouse");
        assert_eq!(words(json!(["hypnotic"])), "In between");
        assert_eq!(words(Value::Null), "");
    }

    #[test]
    fn the_button_names_two_and_counts_the_rest() {
        let words = |ids: &[&str]| {
            let ids: Vec<_> = ids.iter().map(|id| (*id).to_owned()).collect();
            chosen(&ids, &own())
        };
        assert_eq!(words(&[]), "");
        assert_eq!(words(&["driving", "dark"]), "Dark, driving");
        assert_eq!(words(&["custom:1", "driving", "dark"]), "Dark + 2");
        assert_eq!(words(&["gone"]), "");
    }

    #[test]
    fn a_line_says_which_side_is_clear() {
        let lines = lines(&json!({"vibePositions": [-4, 3, 1, -3, 0, -2, 5]}));
        let shown: Vec<_> = lines
            .iter()
            .map(|line| (line.clear, line.spoken.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                (-1, "Dark and bright: dark"),
                (1, "Chilled and driving: driving"),
                (0, "Smooth and hard: in between"),
                (0, "Electronic and organic: in between"),
                (-1, "Melodic and percussive: melodic"),
                (0, "Instrumental and vocal: instrumental, less reliable"),
                (0, "Varied and hypnotic: hypnotic, less reliable"),
            ]
        );
        assert!(super::lines(&json!({"vibePositions": null})).is_empty());
    }

    #[test]
    fn typed_names_are_found_or_refused() {
        let own = own();
        let ids = read(" driving, WAREHOUSE,, driving, dark (yours)", &own).unwrap();
        assert_eq!(ids, ["driving", "custom:1", "custom:2"]);
        assert_eq!(write(&ids, &own), "Driving, Warehouse, dark (yours)");
        // Not to be mistaken for what stands for a deleted one.
        let gone = [("custom:3".into(), DELETED.into())];
        assert_ne!(choices(&gone).last().unwrap().1, DELETED);
        assert!(
            read("Loud", &own)
                .unwrap_err()
                .to_string()
                .contains("“Loud”")
        );
        let both = read("Dark, bright", &own).unwrap_err().to_string();
        assert_eq!(
            both,
            "No track is both dark and bright. Choose one of them."
        );
        assert!(read("", &own).unwrap().is_empty());
    }

    /// Against the library itself, so that neither order can change alone.
    #[test]
    fn every_line_is_about_the_axis_it_names() {
        let folder = tempfile::tempdir().unwrap();
        let backend = openlib::Backend::open(&folder.path().join("library.sqlite")).unwrap();
        let scale = backend.run("vibeScale", json!({})).unwrap();
        for (index, place) in PLACES.into_iter().enumerate() {
            let axis = &scale["axes"][place];
            assert_eq!(axis["low"], POLES[index * 2].0);
            assert_eq!(axis["high"], POLES[index * 2 + 1].0);
        }
    }

    #[test]
    fn opposites_are_the_two_ends_of_one_axis() {
        assert_eq!(opposite("dark"), Some("bright"));
        assert_eq!(opposite("hypnotic"), Some("varied"));
        assert_eq!(opposite("custom:1"), None);
    }
}
