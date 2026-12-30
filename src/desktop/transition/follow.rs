//! What the sheet does when things around it change: a plan or audio arrives or fails, the set
//! is another one now, a track is gone. Nothing here touches the window or the engine.

use serde_json::Value;

use super::{Controls, Goal, Pair, Pairs, Sheet, Shown, picture::Lane};
use crate::desktop::workspace::{array, string};

/// What a new plan means for the audio.
#[derive(Debug, PartialEq)]
pub(super) enum Audio {
    /// It is the one in use.
    There,
    /// It is on its way already.
    Coming,
    Wanted,
}

/// What became of the pair when the set was read again.
#[derive(Debug, PartialEq)]
pub(super) enum Follow {
    Same,
    /// There is another pair now, and nothing left of the one before.
    Pair,
    /// There is nothing to play any more.
    Lost,
}

impl Goal {
    pub fn set(&self) -> Option<&str> {
        match self {
            Self::Slot { set, .. } | Self::New { set, .. } => Some(set),
            Self::Queue => None,
        }
    }

    /// The slot that was made at `at`, in the set as it is after that.
    pub fn made(set: &Value, at: &Value, track: &str) -> Option<Self> {
        let slots = array(&set["slots"]);
        let holds = |index: &usize| {
            slots
                .get(*index)
                .is_some_and(|slot| slot["trackId"] == track)
        };
        let index = at.as_u64().map(|at| at as usize).filter(holds);
        let index = index.or_else(|| (0..slots.len()).rev().find(holds))?;
        Some(Self::Slot {
            set: string(set, "id").into(),
            revision: set["revision"].clone(),
            slot: string(&slots[index], "id").into(),
            number: index + 1,
        })
    }
}

impl Sheet {
    /// The audio of a plan is on its way.
    pub fn underway(&self) -> bool {
        self.audio != 0 && (!self.heard || self.audio != self.used.0)
    }

    /// The plan whose audio is on its way, or else the one in use.
    pub fn newest(&self) -> Option<&Shown> {
        self.pending.as_ref().or(self.shown.as_ref())
    }

    /// Takes in a plan. While another one is heard, that one also stays in the picture.
    pub fn take_plan(&mut self, id: u64, new: Shown) -> Audio {
        let same = |shown: &Option<Shown>| shown.as_ref().is_some_and(|it| it.plan == new.plan);
        if self.heard && same(&self.shown) {
            self.shown = Some(new);
            self.pending = None;
            self.audio = self.used.0;
            return Audio::There;
        }
        let coming = if self.heard {
            &mut self.pending
        } else {
            &mut self.shown
        };
        let known = self.audio != 0 && same(coming);
        *coming = Some(new);
        if known {
            return Audio::Coming;
        }
        self.audio = id;
        Audio::Wanted
    }

    /// The audio of the newest plan is in use now.
    pub fn take_audio(&mut self, id: u64) {
        self.shown = self.pending.take().or(self.shown.take());
        self.heard = true;
        self.audio = id;
        self.used = (id, self.shown.as_ref().map_or(0.0, |shown| shown.plan.lead));
        if let (Some(tour), Goal::Slot { slot, .. }) = (&mut self.tour, &self.goal) {
            tour.skipped.remove(slot);
        }
    }

    /// The place of the highlight before (-1) or after (1) this one. None once the pair is gone.
    pub fn beside(&self, by: i32) -> Option<usize> {
        let tour = self.tour.as_ref().filter(|_| self.lost.is_none())?;
        let at = tour.at.checked_add_signed(by as isize)?;
        (at < tour.pairs.len()).then_some(at)
    }

    /// Nothing can be played until it is asked for again. True if the highlights were about to
    /// play a pair of their own and go on without it. One with a tried track stays.
    pub fn fail(&mut self, message: &str) -> bool {
        let own = self.tour.as_ref().is_some_and(|tour| {
            let pair = &tour.pairs[tour.at];
            self.ids == [pair.from.as_str(), pair.to.as_str()]
        });
        let skip = own && !self.trying && self.wanted && !self.heard;
        self.shown = self.pending.take().or(self.shown.take());
        self.stop();
        self.note = Some((message.into(), true));
        skip
    }

    /// The controls whose plan was refused go back to those of the one that shows.
    pub fn restore_anchors(&mut self) {
        if let Some(shown) = &self.shown {
            self.controls.anchors = shown.anchors;
        }
    }

    fn stop(&mut self) {
        // No question has this number.
        self.asked = 0;
        self.planning = false;
        self.audio = 0;
        self.heard = false;
        self.wanted = false;
    }

    /// How far the wave of a side was moved and is not planned yet, in seconds of the preview.
    pub fn shift(&self, side: usize) -> f64 {
        let Some((shown, at)) = self.shown.as_ref().zip(self.controls.anchors[side]) else {
            return 0.0;
        };
        let planned = [&shown.plan.from, &shown.plan.to][side].anchor;
        if (planned - at).abs() < 1e-6 {
            return 0.0;
        }
        let lane = Lane::of(&shown.plan, side == 1);
        lane.t(planned) - lane.t(at)
    }

    /// What was asked about this place in the set is about another one now.
    fn leave_place(&mut self) {
        self.place += 1;
        self.trying = false;
        self.searching = false;
        self.tries.clear();
        self.list_note.clear();
    }

    /// To another pair of the set, as it is there.
    pub fn enter(&mut self, pair: &Pair) {
        if let Goal::Slot { slot, number, .. } = &mut self.goal {
            slot.clone_from(&pair.slot);
            *number = pair.number;
        }
        self.placed = Some(pair.to.clone());
        self.original.clone_from(&pair.to);
        self.leave_place();
        self.go_to([pair.from.clone(), pair.to.clone()]);
    }

    /// Another pair, with nothing left of this one.
    pub fn go_to(&mut self, ids: [String; 2]) {
        for (side, id) in ids.iter().enumerate() {
            if self.ids[side] != *id {
                self.known[side] = None;
            }
        }
        self.ids = ids;
        self.controls = Controls::default();
        self.stop();
        self.shown = None;
        self.pending = None;
        self.lost = None;
        self.emptied = false;
        self.note = None;
    }

    /// The pair is gone. It can come back when the set or the library changes again.
    pub fn lose(&mut self, why: &str) -> Follow {
        if self.lost.as_deref() == Some(why) {
            return Follow::Same;
        }
        self.stop();
        self.pending = None;
        self.next = None;
        self.fetching = None;
        self.leave_place();
        self.lost = Some(why.into());
        self.note = Some((why.into(), true));
        Follow::Lost
    }

    /// Reads the pair, and all of the highlights, from the set as it is now.
    pub fn follow(&mut self, set: &Value, playable: impl Fn(&str) -> bool) -> Follow {
        if let Some(tour) = &mut self.tour {
            let found = Pairs::of(set, &playable);
            tour.left_out = found.left_out();
            let before = tour.pairs[tour.at].clone();
            let same = found.pairs.iter().position(|pair| pair.slot == before.slot);
            let near = found
                .pairs
                .iter()
                .position(|pair| pair.number >= before.number);
            let at = same.or(near).or(found.pairs.len().checked_sub(1));
            let Some(at) = at else {
                self.tour = None;
                return self.lose("No two slots that follow each other can be played any more.");
            };
            tour.pairs = found.pairs;
            tour.at = at;
            if same.is_none() {
                let pair = tour.pairs[at].clone();
                if let Goal::Slot { revision, .. } = &mut self.goal {
                    *revision = set["revision"].clone();
                }
                self.next = None;
                self.enter(&pair);
                let number = before.number;
                self.note = Some((
                    format!("The transition into slot {number} is no longer in the set."),
                    false,
                ));
                return Follow::Pair;
            }
            let next = tour.pairs.get(at + 1);
            self.next.take_if(|fetched| {
                fetched.at != at + 1 || next.is_none_or(|pair| !fetched.is_of(pair))
            });
        }

        let varies = self.varies();
        let slots = array(&set["slots"]);
        let track = |index: Option<usize>| {
            let slot = slots.get(index?)?;
            slot["trackId"].as_str().map(str::to_owned)
        };
        let mut ids = self.ids.clone();
        match &mut self.goal {
            Goal::Queue => return Follow::Same,
            Goal::New { revision, at, .. } => {
                *revision = set["revision"].clone();
                *at = slots.len().into();
                let Some(last) = track(slots.len().checked_sub(1)) else {
                    return self.lose("The last slot is empty now.");
                };
                if varies == 1 {
                    ids[0] = last;
                }
            }
            Goal::Slot {
                revision,
                slot,
                number,
                ..
            } => {
                *revision = set["revision"].clone();
                let Some(at) = slots.iter().position(|row| row["id"] == slot.as_str()) else {
                    return self.lose("This slot is no longer in the set.");
                };
                *number = at + 1;
                let number = *number;
                let own = self.emptied || self.placed.as_ref() == Some(&self.ids[varies]);
                let first = own || self.placed.as_ref() == Some(&self.original);
                self.placed = track(Some(at));
                if first {
                    let there = self.placed.clone();
                    self.original = there.unwrap_or_else(|| self.ids[varies].clone());
                }
                match &self.placed {
                    Some(there) if own => ids[varies].clone_from(there),
                    None if own => {
                        self.emptied = true;
                        return self.lose(&format!("Slot {number} is empty now."));
                    }
                    _ => {}
                }
                let (beside, side) = if varies == 1 {
                    (at.checked_sub(1), "before")
                } else {
                    (Some(at + 1), "after")
                };
                let Some(beside) = track(beside) else {
                    let why = format!("There is no track {side} slot {number} any more.");
                    return self.lose(&why);
                };
                ids[1 - varies] = beside;
            }
        }
        if !ids.iter().all(|id| playable(id)) {
            return match self.lost {
                Some(_) => Follow::Same,
                None => self.lose("A file of this transition is missing."),
            };
        }
        if ids == self.ids && self.lost.is_none() {
            return Follow::Same;
        }
        if ids[1 - varies] != self.ids[1 - varies] {
            self.leave_place();
        }
        self.go_to(ids);
        self.note = Some((
            "The set has changed. These are the two in it now.".into(),
            false,
        ));
        Follow::Pair
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use openlib::{Backend, transition};
    use serde_json::json;

    use super::*;
    use openlib::platform::Canonical;
    use crate::desktop::transition::{Opening, Plan, Tour};

    struct Night {
        _directory: tempfile::TempDir,
        backend: Backend,
        /// The ids of tracks a to f.
        tracks: Vec<String>,
        set: String,
    }

    impl Night {
        /// A set of the first tracks, by their numbers.
        fn new(order: &[usize]) -> Self {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path().canonical().unwrap();
            let backend = Backend::open(&root.join("catalog.sqlite")).unwrap();
            let tracks: Vec<_> = ["a", "b", "c", "d", "e", "f"]
                .map(|name| json!({"path": root.join(format!("{name}.wav")), "title": name}))
                .into();
            backend
                .run("importLibraryData", json!({"tracks": tracks}))
                .unwrap();
            let state = backend.run("workspaceState", json!({})).unwrap();
            let mut tracks: Vec<_> = array(&state["tracks"])
                .iter()
                .map(|track| {
                    (
                        string(track, "title").to_owned(),
                        string(track, "id").to_owned(),
                    )
                })
                .collect();
            tracks.sort();
            let tracks: Vec<_> = tracks.into_iter().map(|track| track.1).collect();
            let ids: Vec<_> = order.iter().map(|index| tracks[*index].clone()).collect();
            let set = backend
                .run("createSet", json!({"name": "Night", "trackIds": ids}))
                .unwrap();
            Self {
                _directory: directory,
                backend,
                tracks,
                set: string(&set, "id").into(),
            }
        }

        fn read(&self) -> Value {
            self.run("getSet", json!({}))
        }

        fn run(&self, action: &str, mut payload: Value) -> Value {
            payload["id"] = json!(self.set);
            self.backend.run(action, payload).unwrap()
        }

        fn slot(&self, index: usize) -> String {
            string(&self.read()["slots"][index], "id").into()
        }

        fn goal(&self, index: usize) -> Goal {
            let set = self.read();
            Goal::Slot {
                set: self.set.clone(),
                revision: set["revision"].clone(),
                slot: self.slot(index),
                number: index + 1,
            }
        }

        fn sheet(&self, from: usize, to: usize, goal: Goal, placed: Option<usize>) -> Sheet {
            let opening = Opening {
                tracks: [self.tracks[from].clone(), self.tracks[to].clone()],
                anchors: [None, None],
                outgoing: false,
                goal,
                placed: placed.map(|index| self.tracks[index].clone()),
            };
            Sheet::new(opening, None)
        }

        fn tour(&self) -> Sheet {
            let pairs = Pairs::of(&self.read(), |_| true).pairs;
            let mut sheet = self.sheet(0, 1, self.goal(1), Some(1));
            sheet.enter(&pairs[0]);
            sheet.tour = Some(Tour {
                pairs,
                at: 0,
                left_out: String::new(),
                skipped: HashSet::new(),
                step: 1,
            });
            sheet
        }

        /// What "Put" does with the answer of the library.
        fn put(&self, sheet: &mut Sheet) {
            let track = sheet.ids[1].clone();
            let set = match sheet.goal.clone() {
                Goal::New { revision, at, .. } => {
                    let set = self.run(
                        "editSet",
                        json!({"op": "insert", "at": at, "trackIds": [track],
                            "expectedRevision": revision}),
                    );
                    sheet.goal = Goal::made(&set, &at, &track).unwrap();
                    set
                }
                Goal::Slot { revision, slot, .. } => self.run(
                    "editSet",
                    json!({"op": "fill", "slotId": slot, "trackId": track,
                        "expectedRevision": revision}),
                ),
                Goal::Queue => unreachable!(),
            };
            sheet.take_put(&track, true);
            assert_eq!(sheet.follow(&set, |_| true), Follow::Same);
        }

        fn names(&self, ids: &[String]) -> Vec<usize> {
            let at = |id: &String| self.tracks.iter().position(|track| track == id).unwrap();
            ids.iter().map(at).collect()
        }

        fn order(&self) -> Vec<usize> {
            let set = self.read();
            let slots = array(&set["slots"]).iter();
            let ids: Vec<_> = slots.map(|slot| string(slot, "trackId").into()).collect();
            self.names(&ids)
        }
    }

    fn plan(anchor: f64) -> Plan {
        let track = |id: &str| json!({"id": id, "bpm": 120.0, "duration": 100.0, "grid": [{"time": 0.0, "bpm": 120.0, "beat": 1}]});
        let payload = json!({"fromAnchor": anchor});
        transition::plan(
            &track("a"),
            &track("b"),
            &Value::Null,
            &Value::Null,
            &payload,
        )
        .unwrap()
    }

    fn shown(anchor: f64) -> Shown {
        Shown {
            plan: plan(anchor),
            anchors: [Some(anchor), None],
            reason: String::new(),
            pictures: [None, None],
            waves: [true; 2],
            marks: Default::default(),
            vocals_known: [false; 2],
        }
    }

    fn anchor(shown: &Option<Shown>) -> Option<f64> {
        shown.as_ref().map(|shown| shown.plan.from.anchor)
    }

    #[test]
    fn a_new_slot_is_the_goal_of_the_next_placement_and_can_be_undone() {
        let night = Night::new(&[0, 1]);
        let goal = Goal::New {
            set: night.set.clone(),
            revision: night.read()["revision"].clone(),
            at: json!(2),
        };
        let mut sheet = night.sheet(1, 2, goal, None);
        night.put(&mut sheet);
        assert_eq!(sheet.goal, night.goal(2));
        assert_eq!(sheet.put_label(), "");
        // Another one, into the slot just made.
        sheet.go_to([night.tracks[1].clone(), night.tracks[3].clone()]);
        assert_eq!(sheet.put_label(), "Put in slot 3");
        night.put(&mut sheet);
        assert_eq!(night.order(), [0, 1, 3]);

        let undone = night.run("undoSet", json!({}));
        assert_eq!(sheet.follow(&undone, |_| true), Follow::Pair);
        assert_eq!(night.names(&sheet.ids), [1, 2]);
        let undone = night.run("undoSet", json!({}));
        assert_eq!(sheet.follow(&undone, |_| true), Follow::Lost);
        assert!(sheet.put_label().is_empty() && !sheet.heard);
        assert_eq!(night.order(), [0, 1]);
        let redone = night.run("redoSet", json!({}));
        assert_eq!(sheet.follow(&redone, |_| true), Follow::Pair);
        assert_eq!(night.names(&sheet.ids), [1, 2]);
    }

    #[test]
    fn a_pair_is_read_again_when_its_slot_or_its_neighbour_changes() {
        let night = Night::new(&[0, 1, 2]);
        let mut sheet = night.sheet(0, 1, night.goal(1), Some(1));
        let edit = |payload: Value| night.run("editSet", payload);
        sheet.take_plan(3, shown(20.0));
        sheet.take_audio(3);
        sheet.asked = 4;
        let place = sheet.place;

        // Another slot is no business of this one.
        let set = edit(json!({"op": "fill", "slotId": night.slot(2), "trackId": night.tracks[4]}));
        assert_eq!(sheet.follow(&set, |_| true), Follow::Same);
        assert!(sheet.heard);
        // The neighbour: nothing asked or heard before counts any more.
        let set = edit(json!({"op": "fill", "slotId": night.slot(0), "trackId": night.tracks[3]}));
        assert_eq!(sheet.follow(&set, |_| true), Follow::Pair);
        assert_eq!(night.names(&sheet.ids), [3, 1]);
        assert!(!sheet.heard && sheet.asked == 0 && sheet.audio == 0 && sheet.place != place);
        // The slot itself.
        let set = edit(json!({"op": "fill", "slotId": night.slot(1), "trackId": night.tracks[5]}));
        assert_eq!(sheet.follow(&set, |_| true), Follow::Pair);
        assert_eq!(night.names(&sheet.ids), [3, 5]);
        // A track that is only tried stays, with the new neighbour.
        sheet.go_to([night.tracks[3].clone(), night.tracks[2].clone()]);
        let set = edit(json!({"op": "fill", "slotId": night.slot(0), "trackId": night.tracks[0]}));
        assert_eq!(sheet.follow(&set, |_| true), Follow::Pair);
        assert_eq!(night.names(&sheet.ids), [0, 2]);
        assert_eq!(sheet.put_label(), "Put in slot 2");

        // Without its file, and with it again.
        let gone = night.tracks[2].clone();
        assert_eq!(sheet.follow(&set, |id| id != gone), Follow::Lost);
        assert_eq!(sheet.follow(&set, |id| id != gone), Follow::Same);
        assert_eq!(sheet.follow(&set, |_| true), Follow::Pair);
        let set = edit(json!({"op": "remove", "slotIds": [night.slot(0)]}));
        assert_eq!(sheet.follow(&set, |_| true), Follow::Lost);
        assert!(sheet.lost.as_ref().unwrap().contains("before slot 1"));
        assert_eq!(sheet.put_label(), "");
    }

    #[test]
    fn highlights_follow_the_set() {
        let night = Night::new(&[0, 1, 2, 3]);
        let mut sheet = night.tour();
        // A track put in here goes out in the next transition.
        sheet.go_to([night.tracks[0].clone(), night.tracks[4].clone()]);
        night.put(&mut sheet);
        let tour = sheet.tour.as_ref().unwrap();
        assert_eq!(tour.pairs[1].from, night.tracks[4]);

        // The slot goes: on to the next pair, in silence.
        sheet.wanted = true;
        let set = night.run(
            "editSet",
            json!({"op": "remove", "slotIds": [night.slot(1)]}),
        );
        assert_eq!(sheet.follow(&set, |_| true), Follow::Pair);
        assert_eq!(night.names(&sheet.ids), [0, 2]);
        assert!(!sheet.wanted);
        assert_eq!(sheet.goal, night.goal(1));

        // A track is lost, and then nothing is left.
        let gone = night.tracks[2].clone();
        let set = night.run(
            "editSet",
            json!({"op": "insert", "at": 3, "trackIds": [night.tracks[5]]}),
        );
        assert_eq!(sheet.follow(&set, |id| id != gone), Follow::Pair);
        assert_eq!(night.names(&sheet.ids), [3, 5]);
        assert_eq!(sheet.follow(&set, |_| false), Follow::Lost);
        assert!(sheet.tour.is_none() && sheet.lost.is_some());
    }

    #[test]
    fn what_is_drawn_and_what_is_heard_change_together() {
        let night = Night::new(&[0, 1]);
        let mut sheet = night.sheet(0, 1, night.goal(1), Some(1));
        // Nothing is heard yet, so the first plan shows at once.
        assert_eq!(sheet.take_plan(1, shown(20.0)), Audio::Wanted);
        assert!(sheet.underway() && anchor(&sheet.shown) == Some(20.0));
        assert_eq!(sheet.take_plan(2, shown(20.0)), Audio::Coming);
        assert_eq!(sheet.audio, 1);
        sheet.take_audio(1);
        assert!(!sheet.underway());

        // Then the old one stays until the new audio is there.
        sheet.controls.anchors[0] = Some(30.0);
        assert!((sheet.shift(0) + 10.0).abs() < 1e-9 && sheet.shift(1) == 0.0);
        assert_eq!(sheet.take_plan(3, shown(30.0)), Audio::Wanted);
        assert_eq!(anchor(&sheet.shown), Some(20.0));
        assert!(sheet.heard && sheet.underway() && sheet.shift(0) != 0.0);
        // And back before it was.
        assert_eq!(sheet.take_plan(4, shown(20.0)), Audio::There);
        assert!(!sheet.underway() && sheet.audio == 1);
        assert_eq!(sheet.take_plan(5, shown(30.0)), Audio::Wanted);
        sheet.take_audio(5);
        assert_eq!((anchor(&sheet.shown), sheet.shift(0)), (Some(30.0), 0.0));

        // One that fails while the old one plays: nothing is left to play.
        assert_eq!(sheet.take_plan(6, shown(40.0)), Audio::Wanted);
        assert!(!sheet.fail("No."));
        assert_eq!(anchor(&sheet.shown), Some(40.0));
        assert!(!sheet.heard && !sheet.underway() && sheet.note.as_ref().unwrap().1);
        // The same plan is prepared anew.
        assert_eq!(sheet.take_plan(7, shown(40.0)), Audio::Wanted);
        assert_eq!(sheet.audio, 7);
        // A failed first load too.
        sheet.fail("No.");
        assert_eq!(sheet.take_plan(8, shown(40.0)), Audio::Wanted);
    }

    #[test]
    fn only_highlights_that_were_about_to_play_go_on_without_a_pair() {
        let night = Night::new(&[0, 1, 2]);
        let mut single = night.sheet(0, 1, night.goal(1), Some(1));
        single.wanted = true;
        assert!(!single.fail("No."));
        let mut tour = night.tour();
        assert!(!tour.fail("No."));
        tour.wanted = true;
        assert!(tour.fail("No."));
        // A changed control that fails while it plays only stops it.
        tour.take_plan(1, shown(20.0));
        tour.take_audio(1);
        tour.wanted = true;
        assert!(!tour.fail("No."));

        // Nor does a track that was tried, with the list open or closed.
        let mut tour = night.tour();
        for trying in [true, false] {
            tour.go_to([night.tracks[0].clone(), night.tracks[4].clone()]);
            tour.trying = trying;
            tour.wanted = true;
            assert!(!tour.fail("No."));
            assert_eq!(tour.tour.as_ref().unwrap().at, 0);
            assert_eq!(tour.note, Some(("No.".into(), true)));
        }
        // The pair of the set again, first with the list open.
        tour.go_to([night.tracks[0].clone(), night.tracks[1].clone()]);
        tour.trying = true;
        tour.wanted = true;
        assert!(!tour.fail("No."));
        tour.trying = false;
        tour.wanted = true;
        assert!(tour.fail("No."));
    }

    #[test]
    fn there_is_no_way_on_from_a_pair_that_is_gone() {
        let night = Night::new(&[0, 1, 2, 3]);
        let mut sheet = night.tour();
        assert_eq!((sheet.beside(-1), sheet.beside(1)), (None, Some(1)));
        let pair = sheet.tour.as_ref().unwrap().pairs[1].clone();
        sheet.tour.as_mut().unwrap().at = 1;
        sheet.enter(&pair);
        assert_eq!((sheet.beside(-1), sheet.beside(1)), (Some(0), Some(2)));
        assert_eq!(sheet.lose("This set no longer exists."), Follow::Lost);
        assert_eq!((sheet.beside(-1), sheet.beside(1)), (None, None));
        // Until the set is there again.
        assert_eq!(sheet.follow(&night.read(), |_| true), Follow::Pair);
        assert_eq!(night.names(&sheet.ids), [1, 2]);
        assert_eq!((sheet.beside(-1), sheet.beside(1)), (Some(0), Some(2)));
        assert_eq!(night.sheet(0, 1, night.goal(1), Some(1)).beside(1), None);
    }

    #[test]
    fn nothing_that_was_asked_about_one_slot_is_told_about_another() {
        let night = Night::new(&[0, 1, 2]);
        let mut sheet = night.tour();
        sheet.trying = true;
        sheet.searching = true;
        sheet.tries = vec![json!({"trackId": "x"})];
        let place = sheet.place;
        let pair = sheet.tour.as_ref().unwrap().pairs[1].clone();
        sheet.enter(&pair);
        assert_ne!(sheet.place, place);
        assert!(!sheet.trying && !sheet.searching && sheet.tries.is_empty());
        // Another track in the same slot is still the same question.
        let place = sheet.place;
        sheet.go_to([pair.from, night.tracks[5].clone()]);
        assert_eq!(sheet.place, place);
    }
}
