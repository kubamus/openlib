//! The vibes of the Matches tab: the words of its third menu, and the cells to choose from.

use openlib::Backend;
use serde_json::{Value, json};

use super::words::capital;
use crate::desktop::{
    VibeCell,
    workspace::{array, string},
};

/// The library takes no more to steer towards.
const MOST: usize = 4;
pub(super) const TOO_MANY: &str = "Four at most. Switch one off.";

/// Id, name, and the way towards it. Opposites stand beside each other, and the two pairs that
/// are least reliable come last.
const POLES: [(&str, &str, &str); 14] = [
    ("dark", "Dark", "darker"),
    ("bright", "Bright", "brighter"),
    ("chilled", "Chilled", "more chilled"),
    ("driving", "Driving", "more driving"),
    ("smooth", "Smooth", "smoother"),
    ("hard", "Hard", "harder"),
    ("electronic", "Electronic", "more electronic"),
    ("organic", "Organic", "more organic"),
    ("melodic", "Melodic", "more melodic"),
    ("percussive", "Percussive", "more percussive"),
    ("instrumental", "Instrumental", "more instrumental"),
    ("vocal", "Vocal", "more vocal"),
    ("varied", "Varied", "more varied"),
    ("hypnotic", "Hypnotic", "more hypnotic"),
];
const RELIABLE: usize = 10;

/// How much it counts that a track sounds like the rest, as the library calls it.
pub(in crate::desktop) const SIMILAR: [&str; 3] = ["off", "close", "very"];
const CLOSE: [&str; 3] = ["", "close in sound", "very close in sound"];

/// The user's own vibes: id and name.
pub(in crate::desktop) type Own = Vec<(String, String)>;

pub(in crate::desktop) fn own(backend: &Backend) -> Value {
    // Without their names the rest still works.
    let answer = backend.run("customVibes", json!({})).unwrap_or_default();
    let vibes = array(&answer["vibes"]).iter();
    vibes
        .map(|vibe| json!({"id": vibe["id"], "name": vibe["name"]}))
        .collect()
}

pub(in crate::desktop) fn read_own(vibes: &Value) -> Own {
    let text = |vibe, field| string(vibe, field).to_owned();
    let vibes = array(vibes).iter();
    vibes
        .map(|vibe| (text(vibe, "id"), text(vibe, "name")))
        .collect()
}

fn pole(id: &str) -> Option<usize> {
    POLES.iter().position(|(pole, ..)| *pole == id)
}

/// As it is said of a track: "dark", or the name the user gave it.
pub(in crate::desktop) fn name<'a>(id: &'a str, own: &'a Own) -> &'a str {
    if pole(id).is_some() {
        return id;
    }
    let vibe = own.iter().find(|(own, _)| own == id);
    vibe.map_or("a deleted vibe", |(_, name)| name)
}

fn towards(id: &str, own: &Own) -> String {
    pole(id).map_or_else(
        || format!("more {}", name(id, own)),
        |at| POLES[at].2.to_owned(),
    )
}

/// Switches a vibe on or off, and its opposite off. False when there would be too many.
pub(in crate::desktop) fn flip(chosen: &mut Vec<String>, id: &str, limited: bool) -> bool {
    if let Some(at) = chosen.iter().position(|chosen| chosen == id) {
        chosen.remove(at);
        return true;
    }
    let opposite = pole(id).map(|at| POLES[at ^ 1].0);
    let opposite = chosen.iter().position(|chosen| Some(&**chosen) == opposite);
    if limited && opposite.is_none() && chosen.len() >= MOST {
        return false;
    }
    if let Some(at) = opposite {
        chosen.remove(at);
    }
    chosen.push(id.to_owned());
    true
}

/// Everything that is asked of the sound, in words for the middle of a sentence.
pub(in crate::desktop) fn steering(vibes: &[String], similar: usize, own: &Own) -> Vec<String> {
    let close = CLOSE.get(similar).filter(|words| !words.is_empty());
    let vibes = vibes.iter().map(|id| towards(id, own));
    vibes
        .chain(close.map(|words| (*words).to_owned()))
        .collect()
}

/// What the menu shows, the same where there is little room, and all of it as it is said.
pub(super) fn menu(vibes: &[String], similar: usize, own: &Own) -> [String; 3] {
    let all = steering(vibes, similar, own);
    let Some(first) = all.first() else {
        return ["Any vibe"; 3].map(str::to_owned);
    };
    let plus = |first: &str, rest: usize| match rest {
        0 => capital(first),
        rest => format!("{} + {rest}", capital(first)),
    };
    let said = capital(&all.join(", "));
    let brief = first.strip_prefix("more ").unwrap_or(first);
    let brief = brief.strip_suffix(" in sound").unwrap_or(brief);
    [
        if all.len() > 2 {
            plus(first, all.len() - 1)
        } else {
            said.clone()
        },
        plus(brief, all.len() - 1),
        said,
    ]
}

/// The cells of `VibeGrid`: the poles, then the user's own.
pub(super) fn cells(chosen: &[String], own: &Own) -> [Vec<VibeCell>; 2] {
    let cell = |id: &str, label: &str| VibeCell {
        id: id.into(),
        label: label.into(),
        on: chosen.iter().any(|chosen| chosen == id),
        partial: false,
    };
    let mut yours: Vec<_> = own.iter().map(|(id, name)| cell(id, name)).collect();
    // One that was deleted can still be switched off.
    let gone = chosen.iter().filter(|id| pole(id).is_none());
    let gone = gone.filter(|id| own.iter().all(|(own, _)| own != *id));
    yours.extend(gone.map(|id| cell(id, "Deleted vibe")));
    [POLES.map(|(id, label, _)| cell(id, label)).into(), yours]
}

/// The first vibes that both tracks have, without those that are less reliable.
pub(super) fn shared(one: &Value, other: &Value, own: &Own) -> Vec<String> {
    let others = array(&other["vibes"]);
    let vibes = array(&one["vibes"]).iter();
    let vibes = vibes.filter(|vibe| others.contains(vibe));
    let ids = vibes.filter_map(Value::as_str);
    ids.filter(|id| pole(id).is_none_or(|at| at < RELIABLE))
        .take(2)
        .map(|id| name(id, own).to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    fn mine() -> Own {
        vec![("custom:1".into(), "Warehouse".into())]
    }

    #[test]
    fn the_menu_says_what_it_does() {
        let menu = |vibes: &[&str], similar| menu(&ids(vibes), similar, &mine());
        assert_eq!(menu(&[], 0), ["Any vibe"; 3]);
        assert_eq!(menu(&["dark"], 0), ["Darker"; 3]);
        assert_eq!(
            menu(&["dark", "vocal"], 0),
            ["Darker, more vocal", "Darker + 1", "Darker, more vocal"]
        );
        assert_eq!(menu(&[], 1), ["Close in sound", "Close", "Close in sound"]);
        assert_eq!(menu(&["vocal"], 0)[1], "Vocal");
        assert_eq!(
            menu(&["dark", "vocal"], 2),
            [
                "Darker + 2",
                "Darker + 2",
                "Darker, more vocal, very close in sound"
            ]
        );
        assert_eq!(menu(&["custom:1"], 0)[0], "More Warehouse");
        assert_eq!(menu(&["custom:2"], 0)[0], "More a deleted vibe");
    }

    #[test]
    fn opposites_exclude_each_other_and_a_fifth_is_refused() {
        let mut chosen = ids(&["dark", "driving", "hard", "organic"]);
        assert!(!flip(&mut chosen, "vocal", true));
        assert!(flip(&mut chosen, "bright", true));
        assert_eq!(chosen, ["driving", "hard", "organic", "bright"]);
        assert!(flip(&mut chosen, "vocal", false));
        assert_eq!(chosen.len(), 5);
        assert!(flip(&mut chosen, "hard", true));
        assert!(!chosen.contains(&"hard".to_owned()));
    }

    #[test]
    fn a_deleted_vibe_can_be_switched_off() {
        let [poles, yours] = cells(&ids(&["bright", "custom:2"]), &mine());
        assert_eq!(poles.len(), 14);
        assert!(poles[1].on && !poles[0].on);
        let yours: Vec<_> = yours.iter().map(|cell| (&*cell.label, cell.on)).collect();
        assert_eq!(yours, [("Warehouse", false), ("Deleted vibe", true)]);
    }

    #[test]
    fn what_two_tracks_share_is_only_what_can_be_relied_on() {
        let one = json!({"vibes": ["dark", "vocal", "custom:1"]});
        let other = json!({"vibes": ["dark", "hard", "vocal", "custom:1"]});
        assert_eq!(shared(&one, &other, &mine()), ["dark", "Warehouse"]);
        assert!(shared(&one, &json!({"vibes": null}), &mine()).is_empty());
    }
}
