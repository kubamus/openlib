//! The set builder: the Sets page and the open set in the side panel.
//!
//! The library owns every set. An edit is sent with the revision it was made on, and what
//! comes back replaces what is shown.

mod plan;
mod queue;

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
};

use anyhow::{Context, Result};
use serde_json::{Value, json};
use slint::{ComponentHandle, DataTransfer, Model, VecModel};

use super::{
    MainWindow, SetRow, SetSlot, Sets as SetsView, Workspace,
    curve::{Curves, Plans},
    suggest::Suggestions,
    drag::{dragged_ids, is_track_drag},
    set_plan::Planner,
    transition::Previews,
    workspace::{Controller, array, fold, make_row, string},
};
use plan::{Place, Zone};
pub(super) use plan::{
    REPEATS, changed_details, count, join, minutes, next_empty, read_details, read_rules, slot_text,
};
use queue::{Gap, Queue, UndoOwner};

/// Rows whose covers are kept ready, from the first one in view.
const ROWS_WITH_COVERS: usize = 24;

/// One change to the open set, without its id and revision.
struct Edit {
    action: &'static str,
    payload: Value,
    then: Then,
}

/// What the edit does to the target and the keyboard's place in the list.
enum Then {
    Nothing,
    /// This slot was filled; go on with the next empty one.
    Filled(String),
    /// New slots appeared. The target moves on to the last of them if there was one.
    Inserted,
}

impl Edit {
    fn new(payload: Value) -> Self {
        Self {
            action: "editSet",
            payload,
            then: Then::Nothing,
        }
    }

    fn then(mut self, then: Then) -> Self {
        self.then = then;
        self
    }
}

/// What the message's Undo button takes back.
#[derive(Clone)]
pub(super) enum NoticeUndo {
    /// The last step of a set, as long as it is still at this revision.
    Step { id: String, revision: Value },
    /// A deleted set, and whether it was open.
    Deleted { id: String, open: bool },
    /// This step of the library, as long as it is still the last one.
    Library { step: Value },
}

#[derive(Default)]
pub(super) struct Sets {
    list: RefCell<Vec<Value>>,
    query: RefCell<String>,
    open: RefCell<Option<Value>>,
    target: RefCell<Option<String>>,
    undo_owner: RefCell<UndoOwner>,
    /// By set, only while a set has something waiting.
    queues: RefCell<HashMap<String, Queue>>,
    first_row: Cell<usize>,
    notice_undo: RefCell<Option<NoticeUndo>>,
    rows: Rc<VecModel<SetRow>>,
    slots: Rc<VecModel<SetSlot>>,
    maybe: Rc<VecModel<SetSlot>>,
    pub curves: Curves,
    pub planner: Planner,
    /// What the matches or a plan were made from, while either shows.
    facts: RefCell<Option<Facts>>,
    pub suggest: Suggestions,
    pub previews: Previews,
}

#[derive(PartialEq)]
struct Facts {
    /// `Catalog::mixing_facts`.
    tracks: u64,
    /// The playlists they choose from, and their `Catalog::playlist_facts`.
    playlists: Vec<(String, u64)>,
}

/// A slot or a track on the Maybe shelf, being dragged.
enum SetDrag {
    Slot(String),
    Maybe(String),
}

fn set_drag(data: &DataTransfer) -> Option<Rc<SetDrag>> {
    data.user_data()?.downcast().ok()
}

impl Sets {
    pub fn count(&self) -> usize {
        self.list.borrow().len()
    }

    pub fn list(&self) -> Vec<Value> {
        self.list.borrow().clone()
    }

    pub fn open_id(&self) -> Option<String> {
        Some(string(self.open.borrow().as_ref()?, "id").to_owned())
    }

    /// Whether the set was there when the library was last read.
    pub fn lists(&self, id: &str) -> bool {
        self.list.borrow().iter().any(|set| set["id"] == id)
    }

    pub fn open_name(&self) -> Option<String> {
        Some(string(self.open.borrow().as_ref()?, "name").to_owned())
    }

    /// The slot with this id and its index.
    pub fn slot(&self, id: &str) -> Option<(usize, Value)> {
        let open = self.open.borrow();
        let slots = array(&open.as_ref()?["slots"]);
        let index = slots.iter().position(|slot| slot["id"] == id)?;
        Some((index, slots[index].clone()))
    }

    /// The title of a track on the Maybe shelf, and whether the library still has it.
    pub fn shelved(&self, track: &str) -> Option<(String, bool)> {
        let open = self.open.borrow();
        let entry = array(&open.as_ref()?["shelf"])
            .iter()
            .find(|entry| entry["trackId"] == track)?;
        Some((string(entry, "title").into(), entry["inLibrary"] == true))
    }

    pub fn slot_count(&self) -> usize {
        self.slots.row_count()
    }

    /// How many slots of the open set hold a track, and how many are empty.
    pub fn filled_and_empty(&self) -> (usize, usize) {
        let open = self.open.borrow();
        let slots = open.as_ref().map_or(&[][..], |set| array(&set["slots"]));
        let filled = slots.iter().filter(|slot| !slot["trackId"].is_null());
        let filled = filled.count();
        (filled, slots.len() - filled)
    }

    pub fn is_target(&self, id: &str) -> bool {
        self.target.borrow().as_deref() == Some(id)
    }

    /// The tracks of the rows in view, whose covers are wanted.
    pub fn cover_ids(&self) -> Vec<String> {
        let planned = self.planner.cover_ids();
        let open = self.open.borrow();
        let set = open.as_ref().unwrap_or(&Value::Null);
        array(&set["slots"])
            .iter()
            .skip(self.first_row.get())
            .take(ROWS_WITH_COVERS)
            .chain(array(&set["shelf"]).iter().take(ROWS_WITH_COVERS))
            .filter_map(|entry| entry["trackId"].as_str())
            .map(str::to_owned)
            .chain(planned)
            .chain(self.suggest.cover_ids())
            .chain(self.previews.cover_ids())
            .collect()
    }

    fn place(&self) -> Place {
        let open = self.open.borrow();
        let slots = open.as_ref().map_or(&[][..], |set| array(&set["slots"]));
        plan::place(slots, self.target.borrow().as_deref())
    }

    pub fn open_set(&self) -> Option<Value> {
        self.open.borrow().clone()
    }

    /// The slot that is marked, or the one the keyboard was on last.
    pub fn slot_at_hand(&self, ui: Option<MainWindow>) -> Option<String> {
        let marked = self.target.borrow().clone();
        marked.or_else(|| {
            let cursor = ui?.global::<SetsView>().get_cursor();
            let row = self.slots.row_data(usize::try_from(cursor).ok()?)?;
            Some(row.id.into())
        })
    }

    /// Whether these are the playlists that are watched, for the smoke test.
    #[cfg(debug_assertions)]
    pub fn watches(&self, playlists: &[(String, u64)]) -> bool {
        let facts = self.facts.borrow();
        facts
            .as_ref()
            .is_some_and(|facts| facts.playlists == playlists)
    }

    /// Whether every accepted edit is through.
    pub fn idle(&self) -> bool {
        self.queues.borrow().is_empty()
    }
}

pub(super) fn bind(ui: &MainWindow, controller: &Controller) {
    let view = ui.global::<SetsView>();
    let sets = controller.sets();
    view.set_rows(sets.rows.clone().into());
    view.set_slots(sets.slots.clone().into());
    view.set_maybe(sets.maybe.clone().into());
    let this = controller.clone();
    view.on_search(move |query| {
        this.sets().query.replace(query.into());
        this.render_sets_page();
    });
    let this = controller.clone();
    view.on_row_command(move |id, action| this.set_command(&id, &action));
    let this = controller.clone();
    view.on_command(move |action| {
        if let Some(id) = this.sets().open_id() {
            this.set_command(&id, &action);
        }
    });
    let this = controller.clone();
    view.on_slot_command(move |id, action| this.slot_command(&id, &action));
    let this = controller.clone();
    view.on_maybe_command(move |id, action| this.maybe_command(&id, &action));
    let this = controller.clone();
    view.on_add(move |track| this.add_to_set(vec![track.into()]));
    let this = controller.clone();
    view.on_takes_undo(move |shown, keyboard| {
        plan::undo_in_set(shown, keyboard, this.sets().undo_owner.borrow().is_set())
    });
    let this = controller.clone();
    view.on_step(move |redo, keyboard| this.step_set(redo, !keyboard));
    let this = controller.clone();
    view.on_next_weak(move || this.next_weak());
    let this = controller.clone();
    view.on_viewport(move |first| {
        this.sets().first_row.set(first.max(0) as usize);
        this.schedule_table_covers();
    });
    view.on_drag_slot(|id| transfer(SetDrag::Slot(id.into())));
    view.on_drag_maybe(|id| transfer(SetDrag::Maybe(id.into())));
    let this = controller.clone();
    view.on_drop_zone(move |index, y, data| {
        this.zone_for(index, y, &data)
            .map_or(-1, |zone| match zone {
                Zone::Before => 0,
                Zone::On => 1,
                Zone::After => 2,
            })
    });
    let this = controller.clone();
    view.on_drop_on_slot(move |index, y, data| {
        if let Some(zone) = this.zone_for(index, y, &data) {
            this.drop_on_slot(index as usize, zone, &data);
        }
    });
    let this = controller.clone();
    view.on_can_drop_at_end(move |data| {
        this.sets().open_id().is_some() && (is_track_drag(&data) || set_drag(&data).is_some())
    });
    let this = controller.clone();
    view.on_drop_at_end(move |data| {
        this.drop_between(None, &data);
    });
    let this = controller.clone();
    view.on_can_drop_on_maybe(move |data| match set_drag(&data).as_deref() {
        // An empty slot has nothing to keep.
        Some(SetDrag::Slot(id)) => this
            .sets()
            .slot(id)
            .is_some_and(|(_, slot)| !slot["trackId"].is_null()),
        Some(SetDrag::Maybe(_)) => false,
        None => is_track_drag(&data),
    });
    let this = controller.clone();
    view.on_drop_on_maybe(move |data| {
        if let Some(SetDrag::Slot(id)) = set_drag(&data).as_deref() {
            this.slot_command(id, "maybe");
        } else if let Some(ids) = dragged_ids(&this, &data) {
            this.edit_set(false, move |_, _| {
                Some(Edit::new(json!({"op": "shelfAdd", "trackIds": ids})))
            });
        }
    });
    let this = controller.clone();
    ui.global::<Workspace>()
        .on_undo_notice(move || this.undo_notice());
}

fn transfer(drag: SetDrag) -> DataTransfer {
    let mut data = DataTransfer::default();
    data.set_user_data(Rc::new(drag));
    data
}

impl Controller {
    /// The sets in a fresh catalog snapshot. `asked` is the set that was open back then.
    pub(super) fn receive_sets(&self, snapshot: &Value, asked: Option<&str>) {
        let sets = self.sets();
        let step = snapshot["undoStep"].as_i64();
        sets.undo_owner.borrow_mut().library_at(step);
        sets.list.replace(array(&snapshot["sets"]).to_vec());
        self.render_sets_page();
        let open = &snapshot["openSet"];
        if asked.is_some() && sets.open_id().as_deref() == asked {
            if open.is_object() {
                sets.open.replace(Some(open.clone()));
                self.render_set();
            } else {
                self.set_is_gone();
            }
        }
        self.library_moved();
        self.preview_library_changed();
    }

    /// Remembers what the matches or an open plan were made from.
    pub(super) fn watch_library(&self) {
        let tracks = self.state().borrow().catalog.mixing_facts();
        let playlists = self.playlists_in_use();
        self.sets().facts.replace(Some(Facts { tracks, playlists }));
    }

    /// The matches or the plan can choose from another playlist now.
    pub(super) fn watch_playlist(&self) {
        let playlists = self.playlists_in_use();
        if let Some(facts) = self.sets().facts.borrow_mut().as_mut() {
            facts.playlists = playlists;
        }
    }

    pub(super) fn playlists_in_use(&self) -> Vec<(String, u64)> {
        let used = [self.suggest_playlist(), self.plan_playlist()];
        let state = self.state().borrow();
        used.into_iter()
            .flatten()
            .map(|id| {
                let facts = state.catalog.playlist_facts(&id);
                (id, facts)
            })
            .collect()
    }

    /// A fresh snapshot. The matches and an open plan ask again if what they go by is different.
    fn library_moved(&self) {
        let sets = self.sets();
        if !self.planning() && !self.suggesting() {
            sets.facts.replace(None);
            return;
        }
        let before = sets.facts.take();
        self.watch_library();
        if before != *sets.facts.borrow() {
            self.plan_library_changed();
            self.suggest_library_changed();
        } else {
            // There can still be another playlist or tag to choose.
            self.render_choices();
        }
    }

    pub(super) fn reload_sets(&self) {
        let this = self.clone();
        self.set_job("listSets", json!({}), move |list| {
            this.sets().list.replace(array(&list).to_vec());
            this.render_sets_page();
            this.render_navigation();
        });
    }

    /// Runs on the library's worker without holding up anything else. Errors become a message.
    fn set_job(&self, action: &'static str, payload: Value, done: impl FnOnce(Value) + 'static) {
        let this = self.clone();
        let queued = self.jobs().submit(
            move |backend| backend.run(action, payload),
            move |result| match result {
                Ok(value) => done(value),
                Err(error) => this.notice(&format!("{error:#}"), true),
            },
        );
        if let Err(error) = queued {
            self.notice(&format!("{error:#}"), true);
        }
    }

    pub(super) fn open_set(&self, id: &str) {
        let this = self.clone();
        self.set_job("getSet", json!({"id": id}), move |set| {
            this.show_set(set);
        });
    }

    /// Puts a set in the side panel.
    pub(super) fn show_set(&self, set: Value) {
        let sets = self.sets();
        if sets.open_id().as_deref() != Some(string(&set, "id")) {
            self.put_set_away();
            // Edits still on their way go on where they were going.
            if let Some(queue) = sets.queues.borrow_mut().get_mut(string(&set, "id"))
                && let Some((_, target)) = queue.away.take()
            {
                sets.target.replace(target);
            }
            sets.first_row.set(0);
            if let Some(ui) = self.ui() {
                let view = ui.global::<SetsView>();
                view.set_cursor(0);
                view.set_maybe_cursor(0);
                view.set_maybe_open(false);
            }
        }
        sets.open.replace(Some(set));
        self.render_set();
        self.show_panel("set");
        self.reload_sets();
    }

    pub(super) fn close_set(&self) {
        let sets = self.sets();
        if sets.open_id().is_none() {
            return;
        }
        self.put_set_away();
        self.render_set();
        if let Some(ui) = self.ui()
            && ui.global::<SetsView>().get_shown()
        {
            ui.global::<SetsView>().set_shown(false);
            ui.global::<super::Focus>().invoke_settle();
        }
    }

    fn set_is_gone(&self) {
        let name = self.sets().open_name().unwrap_or_default();
        let id = self.sets().open_id();
        if let Some(id) = &id {
            self.drop_edits(id);
        }
        self.close_set();
        if let Some(id) = id {
            self.preview_set_gone(&id);
        }
        self.notice(&format!("“{name}” no longer exists."), false);
    }

    /// Takes in what an edit made of a set, open or not.
    fn set_edited(&self, before: &Value, set: Value, then: Then, outside: bool) {
        let sets = self.sets();
        let id = string(&set, "id").to_owned();
        let reveal = self.settle_target(before, &set, then);
        let message = plan::message(string(&set, "undo"), string(&set, "name"));
        let undo = NoticeUndo::Step {
            id: id.clone(),
            revision: set["revision"].clone(),
        };
        let stepped = set["undo"].is_null() || !set["redo"].is_null();
        self.keep_set(&id, set);
        if sets.open_id().as_deref() == Some(id.as_str()) {
            self.render_set();
            if let Some(id) = reveal
                && let Some((index, _)) = sets.slot(&id)
                && let Some(ui) = self.ui()
            {
                ui.global::<SetsView>().set_cursor(index as i32);
            }
        }
        // The page has a line for the open set too.
        let page = self
            .ui()
            .is_some_and(|ui| ui.global::<Workspace>().get_shelf() == "sets");
        if page || sets.open_id().as_deref() != Some(id.as_str()) {
            self.reload_sets();
        }
        if outside && !stepped {
            self.notice_with_undo(&message, undo);
        }
    }

    fn step_set(&self, redo: bool, outside: bool) {
        let (action, name) = if redo {
            ("redoSet", "redo")
        } else {
            ("undoSet", "undo")
        };
        let this = self.clone();
        let step = move |set: &Value, _: Option<&str>| {
            let Some(step) = set[name].as_str() else {
                let set = string(set, "name");
                this.notice(&format!("Nothing to {name} in “{set}”"), false);
                return None;
            };
            if outside {
                let done = if redo { "Redone" } else { "Undone" };
                this.notice(&format!("{done}: {step}"), false);
            }
            Some(Edit {
                action,
                payload: json!({}),
                then: Then::Nothing,
            })
        };
        if outside && !redo {
            self.undo_last(step);
        } else {
            self.edit_set(false, step);
        }
    }

    /// Adds tracks where the target says, from anywhere outside the panel.
    pub(super) fn add_to_set(&self, ids: Vec<String>) {
        if ids.is_empty() {
            return;
        }
        if self.sets().open_id().is_none() {
            self.notice("Open a set first.", true);
            return;
        }
        self.edit_set(true, move |set, target| {
            Some(match plan::place(array(&set["slots"]), target) {
                Place::Fill(slot, _) => {
                    Edit::new(json!({"op": "fill", "slotId": slot, "trackIds": ids}))
                        .then(Then::Filled(slot))
                }
                Place::After(at) => Edit::new(json!({"op": "insert", "at": at, "trackIds": ids}))
                    .then(Then::Inserted),
                Place::End => {
                    Edit::new(json!({"op": "insert", "trackIds": ids})).then(Then::Inserted)
                }
            })
        });
    }

    pub(super) fn slot_command(&self, id: &str, action: &str) {
        let sets = self.sets();
        let Some((_, slot)) = sets.slot(id) else {
            return;
        };
        let slot_id = id.to_owned();
        match action {
            "suggest" => self.open_suggestions(Some(id)),
            "transition" => self.preview_slot(id),
            "target" => {
                let on = !sets.is_target(id);
                sets.target.replace(on.then_some(slot_id));
                self.render_set();
            }
            "play" | "show" => {
                // An empty slot has nothing to play.
                let Some(track) = slot["trackId"].as_str() else {
                    return;
                };
                if let Err(error) = self.mix_command(track, action) {
                    self.notice(&format!("{error:#}"), true);
                }
            }
            "replace" => {
                let Some(track) = self.state().borrow().cursor.clone() else {
                    return;
                };
                self.edit_set(false, move |_, _| {
                    Some(
                        Edit::new(json!({"op": "fill", "slotId": slot_id, "trackId": track}))
                            .then(Then::Filled(slot_id)),
                    )
                });
            }
            "pin" | "unpin" | "toggle-pin" => {
                if slot["trackId"].is_null() {
                    self.notice("Only a slot with a track can be pinned.", false);
                    return;
                }
                let wanted = (action != "toggle-pin").then_some(action == "pin");
                self.edit_set(false, move |set, _| {
                    // As it is by then, so pressing twice comes back to where it was.
                    let slot = array(&set["slots"])
                        .iter()
                        .find(|slot| slot["id"] == slot_id.as_str())
                        .filter(|slot| !slot["trackId"].is_null())?;
                    let pinned = wanted.unwrap_or(slot["pinned"] != true);
                    Some(Edit::new(
                        json!({"op": "pin", "slotIds": [slot_id], "pinned": pinned}),
                    ))
                });
            }
            "up" | "down" => {
                let down = action == "down";
                self.edit_set(false, move |set, _| {
                    let slots = array(&set["slots"]);
                    let index = slots
                        .iter()
                        .position(|slot| slot["id"] == slot_id.as_str())?;
                    let to = plan::step_to(index, slots.len(), down)?;
                    Some(Edit::new(
                        json!({"op": "move", "slotIds": [slot_id], "to": to}),
                    ))
                });
            }
            "add-empty" => self.edit_set(false, move |set, _| {
                let index = array(&set["slots"])
                    .iter()
                    .position(|slot| slot["id"] == slot_id.as_str())?;
                Some(
                    Edit::new(json!({"op": "insert", "empty": 1, "at": index + 1}))
                        .then(Then::Inserted),
                )
            }),
            "clear" => self.edit_set(false, move |_, _| {
                Some(Edit::new(json!({"op": "clear", "slotId": slot_id})))
            }),
            "maybe" | "remove" => {
                if action == "maybe" && slot["trackId"].is_null() {
                    return;
                }
                let op = if action == "maybe" {
                    "shelve"
                } else {
                    "remove"
                };
                self.edit_set(false, move |set, _| {
                    // Pressed twice before the first one was through.
                    array(&set["slots"])
                        .iter()
                        .any(|slot| slot["id"] == slot_id.as_str())
                        .then(|| Edit::new(json!({"op": op, "slotIds": [slot_id]})))
                });
            }
            _ => {}
        }
    }

    pub(super) fn maybe_command(&self, track: &str, action: &str) {
        let track = track.to_owned();
        match action {
            "play" | "show" => {
                if let Err(error) = self.mix_command(&track, action) {
                    self.notice(&format!("{error:#}"), true);
                }
            }
            "back" => self.edit_set(false, move |set, target| {
                Some(match plan::place(array(&set["slots"]), target) {
                    Place::Fill(slot, _) => {
                        Edit::new(json!({"op": "unshelve", "trackId": track, "slotId": slot}))
                            .then(Then::Filled(slot))
                    }
                    Place::After(at) => {
                        Edit::new(json!({"op": "unshelve", "trackId": track, "at": at}))
                            .then(Then::Inserted)
                    }
                    Place::End => {
                        Edit::new(json!({"op": "unshelve", "trackId": track})).then(Then::Inserted)
                    }
                })
            }),
            "remove" => self.edit_set(false, move |_, _| {
                Some(Edit::new(json!({"op": "shelfRemove", "trackIds": [track]})))
            }),
            _ => {}
        }
    }

    /// What can be done with a whole set, open or not.
    pub(super) fn set_command(&self, id: &str, action: &str) {
        let open = self.sets().open_id().as_deref() == Some(id);
        match action {
            "open" if open => self.show_panel("set"),
            "open" => self.open_set(id),
            "close" => self.close_set(),
            "undo" | "redo" => self.step_set(action == "redo", false),
            "add-empty" => self.edit_set(false, |_, _| {
                Some(Edit::new(json!({"op": "insert", "empty": 1})).then(Then::Inserted))
            }),
            "curve" | "timeline" => self.open_set_curve(id, action == "timeline"),
            "fill" | "reorder" => {
                let name = if open {
                    self.sets().open_name()
                } else {
                    let list = self.sets().list();
                    let set = list.iter().find(|set| set["id"] == id);
                    set.map(|set| string(set, "name").to_owned())
                };
                self.open_set_plan(id, &name.unwrap_or_default(), action == "reorder");
            }
            "suggest" => self.open_suggestions(None),
            "play-transitions" => self.play_transitions(id),
            "details" => self.after_set_edits(id, "getSet", false, |this, set| {
                this.set_details_form(&set);
            }),
            "duplicate" => {
                let source = id.to_owned();
                self.after_set_edits(id, "duplicateSet", true, move |this, copy| {
                    let name = string(&copy, "name").to_owned();
                    if this.sets().open_id() == Some(source) {
                        this.show_set(copy);
                    } else {
                        this.reload_sets();
                    }
                    this.notice(&format!("“{name}” created"), false);
                });
            }
            "playlist" => self.after_set_edits(id, "saveSetAsPlaylist", true, |this, result| {
                let name = string(&result["playlist"], "name");
                this.notice(&plan::saved_text(name, &result), false);
                this.refresh();
            }),
            "delete" => self.after_set_edits(id, "deleteSet", false, |this, gone| {
                let id = string(&gone, "id").to_owned();
                // Nothing can be added to it any more.
                this.drop_edits(&id);
                // Another one may have been opened since.
                let open = this.sets().open_id().as_ref() == Some(&id);
                if open {
                    this.close_set();
                }
                this.reload_sets();
                this.notice_with_undo(
                    &format!("“{}” deleted", string(&gone, "name")),
                    NoticeUndo::Deleted { id, open },
                );
            }),
            _ => {}
        }
    }

    /// Takes in a set whose details were changed in the form.
    pub(super) fn set_details_saved(&self, set: &Value) {
        if self.sets().open_id().as_deref() == Some(string(set, "id")) {
            self.render_set();
        } else {
            let message = format!("“{}” saved", string(set, "name"));
            self.notice(&message, false);
        }
        self.reload_sets();
    }

    /// Without a step there is nothing of its own to take back, so there is no Undo either.
    pub(super) fn notice_with_library_undo(&self, message: &str, step: Value) {
        if step.is_null() {
            self.notice(message, false);
            return;
        }
        self.notice_with_undo(message, NoticeUndo::Library { step });
    }

    /// Takes in a set whose curve was applied. Only a panel that shows it says enough.
    pub(super) fn set_curve_saved(&self, set: &Value, shown: bool) {
        let id = string(set, "id").to_owned();
        if self.sets().open_id().as_ref() == Some(&id) {
            self.render_set();
        }
        self.reload_sets();
        if !shown {
            let undo = NoticeUndo::Step {
                id,
                revision: set["revision"].clone(),
            };
            let message = plan::message(string(set, "undo"), string(set, "name"));
            self.notice_with_undo(&message, undo);
        }
    }

    /// Takes in a set that was filled or reordered, with the first changed slot in view.
    pub(super) fn set_planned(&self, before: &Value, set: &Value, first: &str) {
        let id = string(set, "id").to_owned();
        let sets = self.sets();
        let open = sets.open_id().as_ref() == Some(&id);
        if open {
            plan::after_plan(before, set, &mut sets.target.borrow_mut());
            self.render_set();
            if let (Some((index, _)), Some(ui)) = (sets.slot(first), self.ui()) {
                let view = ui.global::<SetsView>();
                view.set_cursor(index as i32);
                view.set_reveal(view.get_reveal() + 1);
            }
        }
        self.reload_sets();
        let shown = open
            && self
                .ui()
                .is_some_and(|ui| ui.global::<SetsView>().get_shown());
        if !shown {
            let undo = NoticeUndo::Step {
                id,
                revision: set["revision"].clone(),
            };
            let message = plan::message(string(set, "undo"), string(set, "name"));
            self.notice_with_undo(&message, undo);
        }
    }

    fn notice_with_undo(&self, message: &str, undo: NoticeUndo) {
        self.notice(message, false);
        self.sets().notice_undo.replace(Some(undo));
        self.offer_undo_in_notice();
    }

    fn undo_notice(&self) {
        let undo = self.sets().notice_undo.take();
        self.dismiss_notice();
        match undo {
            Some(NoticeUndo::Step { id, revision }) => {
                let this = self.clone();
                self.edit_set_at(&id.clone(), false, move |set, _| {
                    if set["revision"] != revision {
                        this.notice(
                            "The set has changed since. Undo in the set goes back step by step.",
                            true,
                        );
                        return None;
                    }
                    // Nothing else would show it.
                    if this.sets().open_id() != Some(id) {
                        this.notice(&format!("Undone: {}", string(set, "undo")), false);
                    }
                    Some(Edit {
                        action: "undoSet",
                        payload: json!({}),
                        then: Then::Nothing,
                    })
                });
            }
            Some(NoticeUndo::Deleted { id, open }) => {
                let this = self.clone();
                self.set_job("restoreDeletedSet", json!({"id": id}), move |set| {
                    let name = string(&set, "name").to_owned();
                    if open {
                        this.show_set(set);
                    } else {
                        this.reload_sets();
                    }
                    this.notice(&format!("“{name}” is back"), false);
                });
            }
            Some(NoticeUndo::Library { step }) => {
                self.change("undo", json!({"step": step}), "Library change undone");
            }
            None => {}
        }
    }

    fn next_weak(&self) {
        let Some(ui) = self.ui() else { return };
        let sets = self.sets();
        let view = ui.global::<SetsView>();
        let open = sets.open.borrow();
        let Some(set) = open.as_ref() else { return };
        let Some(index) = plan::next_weak(&plan::weak(set), view.get_marked()) else {
            return;
        };
        view.set_marked(index as i32);
        view.set_cursor(index as i32);
        view.set_weak_note(
            format!(
                "Slot {} to {}: {}",
                index,
                index + 1,
                plan::join(set, index).0
            )
            .into(),
        );
    }

    fn zone_for(&self, index: i32, y: f32, data: &DataTransfer) -> Option<Zone> {
        let sets = self.sets();
        let open = sets.open.borrow();
        let slot = array(&open.as_ref()?["slots"]).get(usize::try_from(index).ok()?)?;
        match set_drag(data).as_deref() {
            Some(SetDrag::Slot(id)) if slot["id"] == id.as_str() => None,
            Some(SetDrag::Slot(_)) => Some(plan::zone(y, true)),
            Some(SetDrag::Maybe(_)) => Some(plan::zone(y, false)),
            None => is_track_drag(data).then(|| plan::zone(y, false)),
        }
    }

    fn drop_on_slot(&self, index: usize, zone: Zone, data: &DataTransfer) {
        if zone != Zone::On {
            self.drop_between(Some(plan::drop_at(index, zone)), data);
            return;
        }
        let Some(slot) = self
            .sets()
            .slots
            .row_data(index)
            .map(|row| row.id.to_string())
        else {
            return;
        };
        let edit = match set_drag(data).as_deref() {
            Some(SetDrag::Maybe(track)) => {
                json!({"op": "unshelve", "trackId": track, "slotId": slot})
            }
            Some(SetDrag::Slot(_)) => return,
            None => match dragged_ids(self, data) {
                Some(ids) => json!({"op": "fill", "slotId": slot, "trackIds": ids}),
                None => return,
            },
        };
        self.edit_set(false, move |_, _| {
            Some(Edit::new(edit).then(Then::Filled(slot)))
        });
    }

    /// Without an index the drop was below all slots, so it goes to the end.
    fn drop_between(&self, at: Option<usize>, data: &DataTransfer) {
        let (key, edit) = match set_drag(data).as_deref() {
            Some(SetDrag::Slot(id)) => ("to", Edit::new(json!({"op": "move", "slotIds": [id]}))),
            Some(SetDrag::Maybe(track)) => (
                "at",
                Edit::new(json!({"op": "unshelve", "trackId": track})).then(Then::Inserted),
            ),
            None => match dragged_ids(self, data) {
                Some(ids) => (
                    "at",
                    Edit::new(json!({"op": "insert", "trackIds": ids})).then(Then::Inserted),
                ),
                None => return,
            },
        };
        let gap = at.and_then(|at| {
            let open = self.sets().open.borrow();
            Some(Gap::at(array(&open.as_ref()?["slots"]), at))
        });
        self.edit_set(false, move |set, _| {
            let slots = array(&set["slots"]);
            // The slot itself can have gone since the drop.
            if let Some(id) = edit.payload["slotIds"].get(0)
                && !slots.iter().any(|slot| slot["id"] == *id)
            {
                return None;
            }
            let mut edit = edit;
            edit.payload[key] = json!(gap.map_or(slots.len(), |gap| gap.find(set)));
            Some(edit)
        });
    }

    fn publish_undo(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<SetsView>();
        let open = self.sets().open.borrow();
        let step = |name: &str| open.as_ref().map_or("", |set| string(set, name));
        view.set_undo(step("undo").into());
        view.set_redo(step("redo").into());
    }

    pub(super) fn render_sets_page(&self) {
        let Some(ui) = self.ui() else { return };
        let sets = self.sets();
        let query = fold(sets.query.borrow().trim());
        let rows = sets
            .list
            .borrow()
            .iter()
            .filter(|set| fold(string(set, "name")).contains(&query))
            .map(|set| {
                let number = |key: &str| set[key].as_u64().unwrap_or_default() as usize;
                let tracks = number("trackCount");
                let empty = number("slotCount").saturating_sub(tracks);
                let mut detail = vec![plan::count(tracks, "track")];
                if let Some(date) = set["date"].as_str() {
                    detail.insert(0, plan::date_text(date));
                }
                if empty > 0 {
                    detail.push(plan::count(empty, "empty slot"));
                }
                SetRow {
                    id: string(set, "id").into(),
                    name: string(set, "name").into(),
                    detail: detail.join(" · ").into(),
                    length: if tracks == 0 && set["targetSeconds"].is_null() {
                        String::new()
                    } else {
                        plan::length_text(set)
                    }
                    .into(),
                }
            })
            .collect();
        super::workspace::refill(sets.rows.clone().into(), rows);
        ui.global::<SetsView>().set_total(sets.count() as i32);
    }

    /// Shows the open set as it is now, with what the catalog says about its tracks.
    pub(super) fn render_set(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<SetsView>();
        let sets = self.sets();
        let open = sets.open.borrow();
        let empty = Value::Null;
        let set = open.as_ref().unwrap_or(&empty);
        let slots = array(&set["slots"]);
        // The keyboard stays with its slot, wherever that goes.
        let cursor = view.get_cursor();
        let on = sets
            .slots
            .row_data(cursor.max(0) as usize)
            .and_then(|row| slots.iter().position(|slot| slot["id"] == row.id.as_str()));
        {
            let mut target = sets.target.borrow_mut();
            if !target
                .as_deref()
                .is_some_and(|id| slots.iter().any(|slot| slot["id"] == id))
            {
                *target = None;
            }
        }
        let state = self.state().borrow();
        let target = sets.target.borrow();
        let plans = Plans::new(set);
        let row =
            |entry: &Value, index: usize, energy: &str, join: (&str, i32), is_target: bool| {
                let track = entry["trackId"]
                    .as_str()
                    .and_then(|id| state.catalog.track(id));
                let shown = track
                    .map(|track| make_row(track, false))
                    .unwrap_or_default();
                let cover = track.and_then(|track| self.table().cached_cover(track));
                let text = plan::slot_text(
                    entry,
                    index + 1,
                    (&shown.bpm, &shown.key),
                    shown.missing,
                    energy,
                    join,
                    is_target,
                );
                SetSlot {
                    id: string(entry, "id").into(),
                    track_id: string(entry, "trackId").into(),
                    kind: text.kind,
                    title: text.title.into(),
                    detail: text.detail.into(),
                    bpm: shown.bpm,
                    key: shown.key,
                    has_cover: cover.is_some(),
                    cover: cover.unwrap_or_default(),
                    join: join.0.into(),
                    rating: join.1,
                    target: is_target,
                    pinned: entry["pinned"] == true,
                    spoken: text.spoken.into(),
                    ..Default::default()
                }
            };
        let slot_rows: Vec<_> = slots
            .iter()
            .enumerate()
            .map(|(index, slot)| {
                let is_target = slot["id"].as_str() == target.as_deref();
                let energy = plans.spoken(index);
                let mut shown = row(slot, index, &energy, plan::join(set, index), is_target);
                plans.add_to(index, &mut shown);
                shown
            })
            .collect();
        let maybe_rows: Vec<_> = array(&set["shelf"])
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let mut shown = row(entry, index, "", ("", 0), false);
                // Its place on the shelf means nothing.
                shown.spoken = [shown.title.as_str(), shown.detail.as_str()]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ")
                    .into();
                shown
            })
            .collect();
        let target_index = slots.iter().position(|slot| {
            slot["id"]
                .as_str()
                .is_some_and(|id| target.as_deref() == Some(id))
        });
        drop((target, state));
        let emptied = slot_rows.is_empty() && sets.slots.row_count() > 0
            || maybe_rows.is_empty() && sets.maybe.row_count() > 0;
        let last = slot_rows.len() as i32 - 1;
        super::workspace::refill(sets.slots.clone().into(), slot_rows);
        super::workspace::refill(sets.maybe.clone().into(), maybe_rows);
        view.set_cursor(
            on.map_or(cursor, |index| index as i32)
                .clamp(0, last.max(0)),
        );
        view.set_target_index(target_index.map_or(-1, |index| index as i32));
        self.show_strip(set);
        let weak = plan::weak(set);
        // The library refreshes by itself while it draws waveforms. The step through the weak
        // transitions goes on from where it was.
        let stays = view.get_open_id() == string(set, "id")
            && usize::try_from(view.get_marked()).is_ok_and(|marked| weak.contains(&marked));
        if !stays {
            view.set_marked(-1);
            view.set_weak_note("".into());
        }
        view.set_open_id(string(set, "id").into());
        view.set_name(string(set, "name").into());
        view.set_length(
            if set.is_null() {
                String::new()
            } else {
                plan::length_text(set)
            }
            .into(),
        );
        view.set_unknown_length(plan::unknown_text(set).into());
        view.set_weak(weak.len() as i32);
        view.set_add_hint(sets.place().hint().into());
        drop(open);
        self.publish_undo();
        // The list goes with its last row, and the keyboard with the list.
        if emptied {
            ui.global::<super::Focus>().invoke_settle();
        }
        self.suggest_set_changed();
        self.preview_set_changed();
        self.schedule_table_covers();
    }

    /// Covers that were decoded, or let go of, for tracks in the open set.
    pub(super) fn update_set_covers(&self, tracks: &HashSet<String>) {
        self.update_plan_covers(tracks);
        self.update_suggest_covers(tracks);
        self.update_preview_covers(tracks);
        let sets = self.sets();
        let state = self.state().borrow();
        let open = sets.open.borrow();
        let Some(set) = open.as_ref() else { return };
        for (entries, model) in [("slots", &sets.slots), ("shelf", &sets.maybe)] {
            for (index, entry) in array(&set[entries]).iter().enumerate() {
                if entry["trackId"]
                    .as_str()
                    .is_some_and(|id| tracks.contains(id))
                    && let Some(mut row) = model.row_data(index)
                {
                    let cover = state
                        .catalog
                        .track(&row.track_id)
                        .and_then(|track| self.table().cached_cover(track));
                    row.has_cover = cover.is_some();
                    row.cover = cover.unwrap_or_default();
                    model.set_row_data(index, row);
                }
            }
        }
    }

    /// Reads what was played, for a form that starts a set from it.
    pub(super) fn history_for_set(&self) {
        let this = self.clone();
        self.set_job("recentPlays", json!({}), move |recent| {
            let ids: Vec<String> = array(&recent["trackIds"])
                .iter()
                .filter_map(|id| Some(id.as_str()?.to_owned()))
                .collect();
            let gone = recent["goneTracks"].as_u64().unwrap_or_default() as usize;
            if ids.is_empty() {
                let reason = if gone > 0 {
                    "The tracks played last are no longer in the library."
                } else {
                    "Play a track before making a set from history."
                };
                this.notice(reason, true);
                return;
            }
            let text = plan::history_text(ids.len(), gone, recent["limited"] == true);
            this.set_from_history_form(&text, ids);
        });
    }

    /// The track the table's cursor is on, which can replace the one in a slot.
    pub(super) fn cursor_title(&self) -> Option<String> {
        let state = self.state().borrow();
        let track = state.catalog.track(state.cursor.as_deref()?)?;
        Some(super::workspace::title(track).to_owned())
    }

    /// The set in the panel, for what can only be done with one open.
    pub(super) fn require_open_set(&self) -> Result<String> {
        self.sets().open_id().context("Open a set first.")
    }
}
