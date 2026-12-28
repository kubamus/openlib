//! Which neighbouring slots of a set can be played one after the other.

use serde_json::Value;

use crate::desktop::{
    sets::count,
    workspace::{array, string},
};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Pair {
    /// The slot that is mixed into, and its number.
    pub slot: String,
    pub number: usize,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Pairs {
    pub pairs: Vec<Pair>,
    beside_empty: usize,
    missing: usize,
}

impl Pairs {
    /// `playable` says whether the library has the track and its file. A gap is never bridged.
    pub fn of(set: &Value, playable: impl Fn(&str) -> bool) -> Self {
        let mut found = Self::default();
        for (index, slots) in array(&set["slots"]).windows(2).enumerate() {
            let [Some(from), Some(to)] =
                [&slots[0], &slots[1]].map(|slot| slot["trackId"].as_str())
            else {
                found.beside_empty += 1;
                continue;
            };
            if playable(from) && playable(to) {
                found.pairs.push(Pair {
                    slot: string(&slots[1], "id").into(),
                    number: index + 2,
                    from: from.into(),
                    to: to.into(),
                });
            } else {
                found.missing += 1;
            }
        }
        found
    }

    /// How many transitions are left out, and why. Empty when all are played.
    pub fn left_out(&self) -> String {
        let reasons = [
            (self.beside_empty, "beside an empty slot"),
            (self.missing, "with a missing file"),
        ];
        let reasons: Vec<_> = reasons
            .into_iter()
            .filter(|(size, _)| *size > 0)
            .map(|(size, why)| format!("{size} {why}"))
            .collect();
        match self.beside_empty + self.missing {
            0 => String::new(),
            all => format!(
                "{} left out: {}.",
                count(all, "transition"),
                reasons.join(", ")
            ),
        }
    }
}

/// Why the transition into a slot cannot be played, if it cannot.
pub(in crate::desktop) fn blocked(
    set: &Value,
    index: usize,
    playable: impl Fn(&str) -> bool,
) -> Option<&'static str> {
    let slots = array(&set["slots"]);
    let track = |index: usize| slots.get(index).and_then(|slot| slot["trackId"].as_str());
    let Some(above) = index.checked_sub(1) else {
        return Some("no slot above");
    };
    match (track(above), track(index)) {
        (_, None) => Some("empty slot"),
        (None, _) => Some("empty slot above"),
        (Some(from), Some(to)) => (!playable(from) || !playable(to)).then_some("file missing"),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn set(tracks: &[Option<&str>]) -> Value {
        let slot = |(index, track): (usize, &Option<&str>)| json!({"id": format!("s{}", index + 1), "trackId": track});
        json!({"slots": tracks.iter().enumerate().map(slot).collect::<Vec<_>>()})
    }

    #[test]
    fn neighbours_are_paired_and_gaps_are_never_bridged() {
        let set = set(&[
            Some("a"),
            Some("b"),
            None,
            Some("c"),
            Some("gone"),
            Some("d"),
            Some("d"),
        ]);
        let found = Pairs::of(&set, |id| id != "gone");
        let pairs: Vec<_> = found
            .pairs
            .iter()
            .map(|pair| (pair.from.as_str(), pair.to.as_str(), pair.number))
            .collect();
        assert_eq!(pairs, [("a", "b", 2), ("d", "d", 7)]);
        assert_eq!(
            found.left_out(),
            "4 transitions left out: 2 beside an empty slot, 2 with a missing file."
        );
    }

    #[test]
    fn nothing_is_said_when_nothing_is_left_out() {
        let found = Pairs::of(&set(&[Some("a"), Some("b")]), |_| true);
        assert_eq!((found.pairs.len(), found.left_out().as_str()), (1, ""));
        assert_eq!(Pairs::of(&json!({}), |_| true), Pairs::default());
    }

    #[test]
    fn a_slot_says_why_it_has_no_transition() {
        let set = set(&[Some("a"), Some("b"), None, Some("c"), Some("gone")]);
        let why = |index| blocked(&set, index, |id| id != "gone");
        assert_eq!(why(0), Some("no slot above"));
        assert_eq!(why(1), None);
        assert_eq!(why(2), Some("empty slot"));
        assert_eq!(why(3), Some("empty slot above"));
        assert_eq!(why(4), Some("file missing"));
    }
}
