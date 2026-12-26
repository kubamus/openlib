//! What waits to be done to a set. Every accepted edit belongs to its set, open or not, and is
//! worked out when its turn comes, on the last state the library returned for that set.

use std::{
    collections::{BTreeMap, VecDeque},
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use super::{Controller, Edit, array, plan, string};
use crate::desktop::{MainWindow, Workspace};
use slint::ComponentHandle;

/// On quit, how long accepted edits may take. The library can be busy with something long.
const LAST_EDITS: Duration = Duration::from_secs(30);

type Build = Box<dyn FnOnce(&Value, Option<&str>) -> Option<Edit>>;
type Done = Box<dyn FnOnce(&Controller, anyhow::Result<Value>)>;

enum Turn {
    Edit {
        /// Not made in the panel, so a message says what happened.
        outside: bool,
        build: Build,
    },
    /// ⌘Z from outside the panel. The library's when nothing of the set is left for it.
    Undo { build: Build },
    Task {
        action: &'static str,
        payload: Value,
        /// Makes no sense without the edits before it, so it goes with them when one is refused.
        needs_edits: bool,
        done: Done,
    },
}

struct Waiting {
    turn: Turn,
    claim: Option<Claim>,
}

#[derive(Default)]
pub(super) struct Queue {
    waiting: VecDeque<Waiting>,
    /// The library has something of this set to answer.
    sending: bool,
    /// The set and its target, while the set is not the open one.
    pub away: Option<(Value, Option<String>)>,
}

/// Whether ⌘Z means the open set, seen from the edits accepted for it.
///
/// Every accepted edit is a claim with a number. A claim no longer counts once the library has
/// been edited after it.
#[derive(Default)]
pub(super) struct UndoOwner {
    /// The newest claim.
    last: u64,
    /// The newest claim that no longer counts.
    passed: u64,
    /// The newest claim whose edit changed the set.
    kept: u64,
    /// Accepted edits still on their way. They count until they turn out to change nothing.
    pending: BTreeMap<u64, Pending>,
    library_step: Option<i64>,
    /// Claims the library has yet to place among its own edits.
    unplaced: usize,
}

struct Pending {
    /// `passed` as it was when the claim was made.
    passed: u64,
    placed: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Claim(u64);

impl UndoOwner {
    pub fn is_set(&self) -> bool {
        self.kept
            .max(self.pending.keys().next_back().copied().unwrap_or(0))
            > self.passed
    }

    fn claim(&mut self) -> Claim {
        self.last += 1;
        self.unplaced += 1;
        let claim = Pending {
            passed: self.passed,
            placed: false,
        };
        self.pending.insert(self.last, claim);
        Claim(self.last)
    }

    fn settle(&mut self, claim: Claim, changed: bool) {
        self.pending.remove(&claim.0);
        if changed {
            self.kept = self.kept.max(claim.0);
        }
    }

    fn is_placed(&self, claim: Claim) -> bool {
        self.pending.get(&claim.0).is_none_or(|claim| claim.placed)
    }

    /// Whether ⌘Z was only the set's because of edits that all came to nothing. Asked when the
    /// claim of the ⌘Z itself is placed and has its turn.
    fn given_back(&self, undo: Claim) -> bool {
        self.pending
            .get(&undo.0)
            .is_some_and(|claim| self.kept <= claim.passed)
    }

    pub fn release(&mut self) {
        self.passed = self.last;
    }

    /// The library's newest undo step in a catalog snapshot. A newer one takes ⌘Z back.
    pub fn library_at(&mut self, step: Option<i64>) {
        // A claim still to be placed was made after this snapshot was asked for, or is about to
        // hear of a step at least as new.
        if self.unplaced > 0 {
            return;
        }
        let before = std::mem::replace(&mut self.library_step, step);
        if before.is_some() && step > before {
            self.release();
        }
    }

    /// The library's newest undo step when the claim was made. A newer one than the claim before
    /// it saw came in between.
    fn placed(&mut self, claim: Claim, step: Option<i64>) {
        self.unplaced -= 1;
        if step.is_some() {
            let before = std::mem::replace(&mut self.library_step, step);
            if before.is_some() && step > before {
                let older = claim.0 - 1;
                self.passed = self.passed.max(older);
                for (_, later) in self.pending.range_mut(claim.0..) {
                    later.passed = later.passed.max(older);
                }
            }
        }
        if let Some(claim) = self.pending.get_mut(&claim.0) {
            claim.placed = true;
        }
    }
}

fn set_busy(ui: &MainWindow, busy: bool) {
    ui.global::<Workspace>().set_busy(busy);
}

impl Controller {
    /// Queues an edit of the open set.
    pub(super) fn edit_set(
        &self,
        outside: bool,
        build: impl FnOnce(&Value, Option<&str>) -> Option<Edit> + 'static,
    ) {
        if let Some(id) = self.sets().open_id() {
            self.edit_set_at(&id, outside, build);
        }
    }

    pub(super) fn edit_set_at(
        &self,
        id: &str,
        outside: bool,
        build: impl FnOnce(&Value, Option<&str>) -> Option<Edit> + 'static,
    ) {
        let build = Box::new(build);
        self.enqueue(id, true, Turn::Edit { outside, build });
    }

    /// Queues ⌘Z, meant for whatever was edited last.
    pub(super) fn undo_last(
        &self,
        build: impl FnOnce(&Value, Option<&str>) -> Option<Edit> + 'static,
    ) {
        if let Some(id) = self.sets().open_id() {
            let build = Box::new(build);
            self.enqueue(&id, true, Turn::Undo { build });
        }
    }

    /// Runs something on a set once its accepted edits are through. Errors become a message.
    pub(in crate::desktop) fn after_set_edits(
        &self,
        id: &str,
        action: &'static str,
        needs_edits: bool,
        done: impl FnOnce(&Controller, Value) + 'static,
    ) {
        let turn = Turn::Task {
            action,
            payload: json!({"id": id}),
            needs_edits,
            done: Box::new(move |this, result| match result {
                Ok(value) => done(this, value),
                Err(error) => this.notice(&format!("{error:#}"), true),
            }),
        };
        self.enqueue(id, false, turn);
    }

    /// Asks the library something about a set once its accepted edits are through.
    pub(in crate::desktop) fn ask_set(
        &self,
        id: &str,
        action: &'static str,
        mut payload: Value,
        done: impl FnOnce(&Controller, anyhow::Result<Value>) + 'static,
    ) {
        payload["id"] = json!(id);
        let turn = Turn::Task {
            action,
            payload,
            needs_edits: false,
            done: Box::new(done),
        };
        self.enqueue(id, false, turn);
    }

    /// An edit of what was shown at the revision in the payload. The library refuses it when the
    /// set has moved on since, and nothing else is dropped for that.
    pub(in crate::desktop) fn change_shown_set(
        &self,
        id: &str,
        action: &'static str,
        mut payload: Value,
        done: impl FnOnce(&Controller, anyhow::Result<Value>) + 'static,
    ) {
        payload["id"] = json!(id);
        let then = match (payload["op"].as_str(), payload["slotId"].as_str()) {
            (Some("fill"), Some(slot)) => super::Then::Filled(slot.into()),
            (Some("insert"), _) => super::Then::Inserted,
            _ => super::Then::Nothing,
        };
        let before = self.known_set(id).map(|(set, _)| set).unwrap_or_default();
        let turn = Turn::Task {
            action,
            payload,
            needs_edits: false,
            done: Box::new(move |this, result| {
                if let Ok(set) = &result {
                    this.set_edited(&before, set.clone(), then, false);
                }
                done(this, result);
            }),
        };
        self.enqueue(id, true, turn);
    }

    /// Saves changed details. The window is busy until then, as for any other form. With a
    /// revision, not null, the library refuses when the set is no longer at it.
    pub(in crate::desktop) fn save_set_details(
        &self,
        id: &str,
        changes: Value,
        revision: Value,
        done: impl FnOnce(&Controller, anyhow::Result<Value>) + 'static,
    ) {
        let payload = json!({"id": id, "changes": changes, "expectedRevision": revision});
        self.save_set(id, "updateSet", payload, done);
    }

    /// Sends an edit as it is, with the revision it was made on. The window is busy until then.
    pub(in crate::desktop) fn save_set(
        &self,
        id: &str,
        action: &'static str,
        payload: Value,
        done: impl FnOnce(&Controller, anyhow::Result<Value>) + 'static,
    ) {
        let Some(ui) = self.ui() else { return };
        if ui.global::<Workspace>().get_busy() {
            self.notice("Wait for the current library action to finish.", false);
            return;
        }
        set_busy(&ui, true);
        let turn = Turn::Task {
            action,
            payload,
            needs_edits: false,
            done: Box::new(move |this, result| {
                if let Some(ui) = this.ui() {
                    set_busy(&ui, false);
                }
                done(this, result);
            }),
        };
        self.enqueue(id, true, turn);
    }

    fn enqueue(&self, id: &str, claims: bool, turn: Turn) {
        let sets = self.sets();
        let claims = claims && sets.open_id().as_deref() == Some(id);
        let claim = claims.then(|| sets.undo_owner.borrow_mut().claim());
        let mut queues = sets.queues.borrow_mut();
        let queue = queues.entry(id.to_owned()).or_default();
        queue.waiting.push_back(Waiting { turn, claim });
        drop(queues);
        if let Some(claim) = claim {
            self.place_claim(id, claim);
        }
        self.next_turn(id);
    }

    /// Asks the library which of its own edits came before this claim.
    fn place_claim(&self, id: &str, claim: Claim) {
        let (this, id) = (self.clone(), id.to_owned());
        let queued = self.jobs().submit(
            |backend| backend.run("libraryStep", json!({})),
            move |step| {
                let step = step.ok().and_then(|step| step.as_i64());
                this.sets().undo_owner.borrow_mut().placed(claim, step);
                // ⌘Z waits for this.
                this.next_turn(&id);
            },
        );
        if queued.is_err() {
            self.sets().undo_owner.borrow_mut().placed(claim, None);
        }
    }

    fn settle_claim(&self, claim: Option<Claim>, changed: bool) {
        if let Some(claim) = claim {
            self.sets().undo_owner.borrow_mut().settle(claim, changed);
        }
    }

    /// The set as the library last returned it, and its target.
    fn known_set(&self, id: &str) -> Option<(Value, Option<String>)> {
        let sets = self.sets();
        if sets.open_id().as_deref() == Some(id) {
            return Some((sets.open.borrow().clone()?, sets.target.borrow().clone()));
        }
        sets.queues.borrow().get(id)?.away.clone()
    }

    fn next_turn(&self, id: &str) {
        let sets = self.sets();
        loop {
            let mut queues = sets.queues.borrow_mut();
            let Some(queue) = queues.get_mut(id).filter(|queue| !queue.sending) else {
                return;
            };
            let Some(mut next) = queue.waiting.pop_front() else {
                queues.remove(id);
                return;
            };
            if let (Turn::Undo { .. }, Some(claim)) = (&next.turn, next.claim)
                && !sets.undo_owner.borrow().is_placed(claim)
            {
                queue.waiting.push_front(next);
                return;
            }
            drop(queues);
            if let Turn::Undo { build } = next.turn {
                if let Some(claim) = next.claim
                    && sets.undo_owner.borrow().given_back(claim)
                {
                    self.settle_claim(next.claim, false);
                    if let Some(ui) = self.ui()
                        && ui.global::<Workspace>().get_can_undo()
                    {
                        ui.global::<Workspace>().invoke_command("undo".into());
                    }
                    continue;
                }
                next.turn = Turn::Edit {
                    outside: false,
                    build,
                };
            }
            let known = self.known_set(id);
            let claim = next.claim;
            match next.turn {
                Turn::Edit { outside, build } => {
                    let Some((set, target)) = known else {
                        let turn = Turn::Edit { outside, build };
                        if let Some(queue) = sets.queues.borrow_mut().get_mut(id) {
                            queue.waiting.push_front(Waiting { turn, claim });
                        }
                        return self.read_set(id);
                    };
                    let Some(edit) = build(&set, target.as_deref()) else {
                        self.settle_claim(claim, false);
                        continue;
                    };
                    let mut payload = edit.payload;
                    payload["id"] = set["id"].clone();
                    payload["expectedRevision"] = set["revision"].clone();
                    let then = edit.then;
                    self.send_turn(id, edit.action, payload, move |this, id, result| {
                        match result {
                            Ok(changed) => {
                                let step = changed["revision"] != set["revision"];
                                this.settle_claim(claim, step);
                                if step {
                                    this.set_edited(&set, changed, then, outside);
                                }
                            }
                            Err(error) => {
                                this.settle_claim(claim, false);
                                this.notice(&format!("{error:#}"), true);
                                this.drop_edits(id);
                                // Out of date or gone, so read it before the next edit.
                                this.read_set(id);
                            }
                        }
                    });
                }
                Turn::Undo { .. } => unreachable!("made an edit above"),
                Turn::Task {
                    action,
                    payload,
                    done,
                    ..
                } => {
                    let before = known.map(|(set, _)| set["revision"].clone());
                    self.send_turn(id, action, payload, move |this, id, result| {
                        let step = result.as_ref().is_ok_and(|set| {
                            set["id"] == id && Some(&set["revision"]) != before.as_ref()
                        });
                        this.settle_claim(claim, step);
                        if let Ok(set) = &result
                            && set["id"] == id
                            && set["slots"].is_array()
                        {
                            this.keep_set(id, set.clone());
                        }
                        done(this, result);
                    });
                }
            }
        }
    }

    /// Sends one turn to the library. The set's next one waits for the answer.
    fn send_turn(
        &self,
        id: &str,
        action: &'static str,
        payload: Value,
        done: impl FnOnce(&Controller, &str, anyhow::Result<Value>) + 'static,
    ) {
        let hold = |controller: &Controller, id: &str, sending: bool| {
            if let Some(queue) = controller.sets().queues.borrow_mut().get_mut(id) {
                queue.sending = sending;
            }
        };
        hold(self, id, true);
        let (this, owned) = (self.clone(), id.to_owned());
        let queued = self.jobs().submit(
            move |backend| backend.run(action, payload),
            move |result| {
                hold(&this, &owned, false);
                done(&this, &owned, result);
                this.next_turn(&owned);
            },
        );
        if let Err(error) = queued {
            // The library is closed; nothing more can be done for this set.
            self.notice(&format!("{error:#}"), true);
            self.sets().queues.borrow_mut().remove(id);
            if let Some(ui) = self.ui() {
                set_busy(&ui, false);
            }
        }
    }

    fn read_set(&self, id: &str) {
        let payload = json!({"id": id});
        self.send_turn(id, "getSet", payload, |this, id, result| match result {
            Ok(set) => {
                this.keep_set(id, set);
                if this.sets().open_id().as_deref() == Some(id) {
                    this.render_set();
                }
            }
            Err(error) => {
                this.drop_edits(id);
                if this.sets().open_id().as_deref() == Some(id) {
                    this.set_is_gone();
                } else {
                    this.notice(&format!("{error:#}"), true);
                }
            }
        });
    }

    /// Remembers what the library says a set is now.
    pub(super) fn keep_set(&self, id: &str, set: Value) {
        let sets = self.sets();
        if sets.open_id().as_deref() == Some(id) {
            sets.open.replace(Some(set));
        } else if let Some(queue) = sets.queues.borrow_mut().get_mut(id) {
            let target = queue.away.take().and_then(|(_, target)| target);
            queue.away = Some((set, target));
        }
    }

    /// Moves the target on after an edit and returns the slot to show.
    pub(super) fn settle_target(
        &self,
        before: &Value,
        set: &Value,
        then: super::Then,
    ) -> Option<String> {
        let sets = self.sets();
        let id = string(set, "id");
        if sets.open_id().as_deref() == Some(id) {
            return plan::after_edit(before, set, then, &mut sets.target.borrow_mut());
        }
        let mut queues = sets.queues.borrow_mut();
        let (_, target) = queues.get_mut(id)?.away.as_mut()?;
        plan::after_edit(before, set, then, target)
    }

    /// Lets go of the edits that waited for one that was refused, and of what needs them.
    pub(super) fn drop_edits(&self, id: &str) {
        let mut dropped = Vec::new();
        if let Some(queue) = self.sets().queues.borrow_mut().get_mut(id) {
            for waiting in std::mem::take(&mut queue.waiting) {
                match &waiting.turn {
                    Turn::Task {
                        needs_edits: false, ..
                    } => queue.waiting.push_back(waiting),
                    _ => dropped.push(waiting.claim),
                }
            }
        }
        for claim in dropped {
            self.settle_claim(claim, false);
        }
    }

    /// The open set leaves the panel. Its queue takes the set along while it has work.
    pub(super) fn put_set_away(&self) {
        let sets = self.sets();
        let target = sets.target.take();
        sets.undo_owner.borrow_mut().release();
        if let Some(set) = sets.open.take()
            && let Some(queue) = sets.queues.borrow_mut().get_mut(string(&set, "id"))
        {
            queue.away = Some((set, target));
        }
    }

    /// Lets every accepted edit reach the library before it closes.
    pub(in crate::desktop) fn finish_set_edits(&self) {
        let until = Instant::now() + LAST_EDITS;
        while !self.sets().idle() {
            if Instant::now() > until {
                eprintln!("Some set edits could not be saved before OpenLib closed.");
                return;
            }
            self.jobs().poll();
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// The gap a drop goes into. Slots can come, go and move before the drop has its turn.
pub(super) struct Gap {
    before: Option<String>,
    after: Option<String>,
}

impl Gap {
    pub fn at(slots: &[Value], index: usize) -> Self {
        let id = |index: usize| Some(string(slots.get(index)?, "id").to_owned());
        Self {
            before: index.checked_sub(1).and_then(id),
            after: id(index),
        }
    }

    /// Where the gap is now, or the end when both of its sides have gone.
    pub fn find(&self, set: &Value) -> usize {
        let slots = array(&set["slots"]);
        let place = |id: &Option<String>| {
            let id = id.as_deref()?;
            slots.iter().position(|slot| slot["id"] == id)
        };
        place(&self.after)
            .or_else(|| place(&self.before).map(|index| index + 1))
            .unwrap_or(slots.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(ids: &str) -> Value {
        json!({"slots": ids.chars().map(|id| json!({"id": id.to_string()})).collect::<Vec<_>>()})
    }

    #[test]
    fn a_gap_is_found_again_after_other_edits() {
        let find = |index, now| Gap::at(array(&set("abc")["slots"]), index).find(&set(now));
        // Between b and c, after a was removed, moved, or b went.
        assert_eq!((find(2, "bc"), find(2, "bca"), find(2, "ac")), (1, 1, 1));
        // c went, then both.
        assert_eq!((find(2, "xab"), find(2, "xa")), (3, 2));
        assert_eq!((find(0, "xabc"), find(3, "abcx")), (1, 3));
        assert_eq!(Gap::at(&[], 0).find(&set("")), 0);
    }

    #[test]
    fn undo_is_the_sets_from_the_moment_an_edit_is_accepted() {
        let mut owner = UndoOwner::default();
        owner.library_at(Some(4));
        assert!(!owner.is_set());
        let claim = owner.claim();
        assert!(owner.is_set());
        // A refresh for a rating from before the edit.
        owner.library_at(Some(5));
        assert!(owner.is_set());
        owner.placed(claim, Some(5));
        owner.settle(claim, true);
        owner.library_at(Some(5));
        assert!(owner.is_set());
        // A rating after it.
        owner.library_at(Some(6));
        assert!(!owner.is_set());
    }

    #[test]
    fn a_claim_that_came_to_nothing_goes_back_to_whoever_had_it() {
        let mut owner = UndoOwner::default();
        owner.library_at(Some(4));
        let accept = |owner: &mut UndoOwner, step| {
            let claim = owner.claim();
            owner.placed(claim, Some(step));
            claim
        };
        let nothing = accept(&mut owner, 4);
        let undo = accept(&mut owner, 4);
        owner.settle(nothing, false);
        assert!(owner.given_back(undo));
        owner.settle(undo, false);
        assert!(!owner.is_set());

        let real = accept(&mut owner, 4);
        let nothing = accept(&mut owner, 4);
        let undo = accept(&mut owner, 4);
        owner.settle(real, true);
        owner.settle(nothing, false);
        // The set leaving the panel does not change what the ⌘Z was for.
        owner.release();
        assert!(!owner.is_set() && !owner.given_back(undo));
    }

    #[test]
    fn a_library_edit_between_two_claims_takes_undo_from_the_first() {
        let mut owner = UndoOwner::default();
        owner.library_at(Some(4));
        let add = owner.claim();
        owner.placed(add, Some(4));
        owner.settle(add, true);
        // A rating, a drop that changes nothing, and ⌘Z, all before the refresh.
        let nothing = owner.claim();
        let undo = owner.claim();
        owner.settle(nothing, false);
        assert!(!owner.is_placed(undo));
        owner.placed(nothing, Some(5));
        owner.placed(undo, Some(5));
        assert!(owner.is_placed(undo) && owner.given_back(undo));
        owner.settle(undo, false);
        assert!(!owner.is_set());

        // A rating after ⌘Z does not change what it was for.
        let add = owner.claim();
        let undo = owner.claim();
        let later = owner.claim();
        owner.placed(add, Some(5));
        owner.placed(undo, Some(5));
        owner.placed(later, Some(6));
        owner.settle(add, true);
        assert!(!owner.given_back(undo));
    }
}
