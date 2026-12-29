//! Filling the empty slots of a set and putting it in another order, shown before it is done.
//! See `ui/set-plan.slint`.
//!
//! A plan belongs to one revision of the set. What is applied is exactly what is shown, or
//! nothing: when the set has moved on, the sheet plans again and says so.

mod words;

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::Rc,
    time::Duration,
};

use anyhow::Result;
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, SharedString, Timer, TimerMode, VecModel};

use super::{
    Deck, MainWindow, PlanRow, SetPlan as View, Workspace,
    actions::energy_cell,
    sets::{count, slot_text},
    suggest::vibes::{self, Own},
    suggest_options::SuggestOptions,
    workspace::{Controller, array, make_row, model, refill, string},
};
use words::{Line, Shown};

/// Changes of a control that follow each other count as one.
const PAUSE: Duration = Duration::from_millis(150);
/// Anything quicker does not say that it is working.
const SLOW: Duration = Duration::from_millis(300);
/// Rows whose covers are kept ready, from the first one in view.
const ROWS_WITH_COVERS: usize = 16;

#[derive(Default)]
pub(super) struct Planner {
    open: RefCell<Option<Sheet>>,
    /// How many sheets were opened, so an answer never lands in a later one.
    opened: Cell<u64>,
    rows: Rc<VecModel<PlanRow>>,
    first_row: Cell<usize>,
    pause: Timer,
    slow: Timer,
}

struct Sheet {
    id: String,
    kind: Kind,
    /// The set the plan is made on. Null until it was read.
    set: Value,
    answer: Value,
    /// Counts what was asked for. An answer to an older one is dropped.
    version: u64,
    /// The library has something to answer.
    sending: bool,
    /// The set has to be read again first.
    unread: bool,
    /// It was read for this very question, so an error is not about an older one.
    fresh: bool,
    /// The answer is not to what the controls say now.
    planning: bool,
    /// What the library said against the plan, and the revision that was made on.
    refused: Option<(Value, String)>,
    error: String,
}

enum Kind {
    Fill(Fill),
    Reorder {
        /// The order as it is now is shown.
        before: bool,
    },
}

#[derive(Default)]
struct Fill {
    /// The rules used last, then the presets. Empty until they were read.
    rules: Vec<(String, SuggestOptions)>,
    /// The user's vibes, which the rules can name.
    vibes: Own,
    chosen: usize,
    named: bool,
    /// Slots that are to stay empty.
    skip: HashSet<String>,
}

impl Fill {
    fn options(&self) -> Option<&SuggestOptions> {
        self.rules.get(self.chosen).map(|(_, options)| options)
    }
}

impl Sheet {
    fn is_fill(&self) -> bool {
        matches!(self.kind, Kind::Fill(_))
    }

    fn rows(&self) -> Vec<Shown> {
        match &self.kind {
            Kind::Fill(fill) => words::filled(&self.set, &self.answer, &fill.skip, fill.named),
            Kind::Reorder { before } => words::reordered(&self.set, &self.answer, *before),
        }
    }

    /// The edit that makes the set what is shown, and the slot it changes first.
    fn edit(&self) -> Option<(Value, String)> {
        let answer = &self.answer;
        let (edit, first) = match self.kind {
            Kind::Fill(_) => {
                let first = array(&answer["assignments"]).first()?;
                let edit = json!({"op": "fillEmpty", "assignments": answer["assignments"]});
                (edit, first)
            }
            Kind::Reorder { .. } => {
                let first = array(&answer["moves"]).first()?;
                (json!({"op": "reorder", "order": answer["order"]}), first)
            }
        };
        let mut edit = edit;
        edit["id"] = json!(self.id);
        edit["expectedRevision"] = answer["revision"].clone();
        Some((edit, string(first, "slotId").to_owned()))
    }

    fn title(&self) -> String {
        match &self.kind {
            Kind::Fill(fill) => match words::holes(&self.set, fill.named).count() {
                0 => "Fill empty slots".into(),
                slots => format!("Fill {}", count(slots, "empty slot")),
            },
            Kind::Reorder { .. } => "Reorder for smoother mixes".into(),
        }
    }

    /// Without one there is nothing to use.
    fn submit(&self) -> String {
        match &self.kind {
            Kind::Fill(_) => match array(&self.answer["assignments"]).len() {
                0 => "Fill slots".into(),
                slots => format!("Fill {}", count(slots, "slot")),
            },
            Kind::Reorder { .. } if self.answer["better"] == false => String::new(),
            Kind::Reorder { .. } => "Use this order".into(),
        }
    }

    fn rules(&self) -> String {
        let Kind::Fill(fill) = &self.kind else {
            return String::new();
        };
        let Some(options) = fill.options() else {
            return String::new();
        };
        // Without a curve there is no plan to be near to.
        let mut options = options.to_json();
        if self.set["curve"].is_null() {
            options["prefer"]["energy"] = json!(false);
        }
        let of_set = words::set_rules(&self.set["rules"]);
        let options = SuggestOptions::from_json(&options).summary(&fill.vibes);
        if of_set.is_empty() {
            format!("Rules: {options}")
        } else {
            format!("Rules: {options}. In this set: {of_set}")
        }
    }
}

/// Reads the rules when they are not known yet, then asks for the plan. An error of the plan
/// comes back beside the rules, because other rules can be the way out.
fn plan_fill(
    backend: &openlib::Backend,
    mut payload: Value,
    options: Option<Value>,
) -> Result<Value> {
    let (presets, options) = match options {
        Some(options) => (Value::Null, options),
        None => {
            let mut presets = backend.run("suggestPresets", json!({}))?;
            presets["vibes"] = vibes::own(backend);
            let last = presets["last"].clone();
            (presets, last)
        }
    };
    payload["options"] = SuggestOptions::from_json(&options).to_json();
    Ok(match backend.run("previewFill", payload) {
        Ok(plan) => json!({"presets": presets, "plan": plan}),
        Err(error) if error.downcast_ref::<openlib::PlaylistGone>().is_some() => json!({
            "presets": presets,
            "error": "The playlist these rules choose from no longer exists. Change it in Matches, under More.",
        }),
        Err(error) => json!({"presets": presets, "error": format!("{error:#}")}),
    })
}

pub(super) fn bind(ui: &MainWindow, controller: &Controller) {
    let view = ui.global::<View>();
    view.set_rows(controller.planner().rows.clone().into());
    let this = controller.clone();
    view.on_choose_preset(move |index| {
        this.change_plan(|fill| {
            fill.chosen = (index.max(0) as usize).min(fill.rules.len().saturating_sub(1));
        });
    });
    let this = controller.clone();
    view.on_set_named(move |named| this.change_plan(|fill| fill.named = named));
    let this = controller.clone();
    view.on_set_before(move |now| {
        if let Some(Sheet {
            kind: Kind::Reorder { before },
            ..
        }) = this.planner().open.borrow_mut().as_mut()
        {
            *before = now;
        }
        this.render_plan_sheet();
    });
    let this = controller.clone();
    view.on_tick(move |index| {
        let row = this.planner().rows.row_data(index.max(0) as usize);
        if let Some(row) = row.filter(|row| row.can_tick) {
            this.change_plan(|fill| {
                let id = row.id.to_string();
                if !fill.skip.remove(&id) {
                    fill.skip.insert(id);
                }
            });
        }
    });
    let this = controller.clone();
    view.on_play(move |index| this.play_planned(index));
    let this = controller.clone();
    view.on_viewport(move |first| {
        this.planner().first_row.set(first.max(0) as usize);
        this.schedule_table_covers();
    });
    let this = controller.clone();
    view.on_apply(move || this.apply_plan());
    let this = controller.clone();
    view.on_cancel(move || this.close_plan());
}

impl Planner {
    /// The tracks of the rows in view, whose covers are wanted.
    pub fn cover_ids(&self) -> Vec<String> {
        self.rows
            .iter()
            .skip(self.first_row.get())
            .take(ROWS_WITH_COVERS)
            .filter(|row| !row.track_id.is_empty())
            .map(|row| row.track_id.into())
            .collect()
    }
}

impl Controller {
    fn planner(&self) -> &Planner {
        &self.sets().planner
    }

    /// Opens the plan of a set: tracks for its empty slots, or another order.
    pub(super) fn open_set_plan(&self, id: &str, name: &str, reorder: bool) {
        let Some(ui) = self.ui() else { return };
        let planner = self.planner();
        planner.opened.set(planner.opened.get() + 1);
        planner.first_row.set(0);
        planner.rows.set_vec(Vec::new());
        planner.open.replace(Some(Sheet {
            id: id.into(),
            kind: if reorder {
                Kind::Reorder { before: false }
            } else {
                Kind::Fill(Fill::default())
            },
            set: Value::Null,
            answer: Value::Null,
            version: 0,
            sending: false,
            unread: true,
            fresh: false,
            planning: false,
            refused: None,
            error: String::new(),
        }));
        let view = ui.global::<View>();
        view.set_name(name.into());
        view.set_reorder(reorder);
        view.set_cursor(0);
        view.set_open(true);
        self.watch_library();
        self.plan_again(Duration::ZERO);
        self.render_plan_sheet();
    }

    pub(super) fn planning(&self) -> bool {
        self.planner().open.borrow().is_some()
    }

    /// The playlist the plan chooses from.
    pub(super) fn plan_playlist(&self) -> Option<String> {
        match &self.planner().open.borrow().as_ref()?.kind {
            Kind::Fill(fill) => fill.options()?.playlist.clone(),
            Kind::Reorder { .. } => None,
        }
    }

    /// The library is not what the plan was made from. The set may show other titles too.
    pub(super) fn plan_library_changed(&self) {
        if let Some(sheet) = self.planner().open.borrow_mut().as_mut() {
            sheet.unread = true;
        } else {
            return;
        }
        self.plan_again(PAUSE);
        self.render_plan_sheet();
    }

    /// A control was changed. What is shown stays until the new plan is there.
    fn change_plan(&self, change: impl FnOnce(&mut Fill)) {
        if self
            .ui()
            .is_none_or(|ui| ui.global::<Workspace>().get_busy())
        {
            return;
        }
        if let Some(sheet) = self.planner().open.borrow_mut().as_mut()
            && let Kind::Fill(fill) = &mut sheet.kind
        {
            change(fill);
            sheet.error.clear();
        }
        self.watch_playlist();
        self.plan_again(PAUSE);
        self.render_plan_sheet();
    }

    fn plan_again(&self, pause: Duration) {
        let planner = self.planner();
        if let Some(sheet) = planner.open.borrow_mut().as_mut() {
            sheet.version += 1;
            if !std::mem::replace(&mut sheet.planning, true) {
                let this = self.clone();
                planner.slow.start(TimerMode::SingleShot, SLOW, move || {
                    // Slint still fires a timer that was stopped in the same round.
                    let open = this.planner().open.borrow();
                    let waiting = open.as_ref().is_some_and(|sheet| sheet.planning);
                    if let Some(ui) = this.ui().filter(|_| waiting) {
                        ui.global::<View>().set_slow(true);
                    }
                });
            }
        }
        if pause.is_zero() {
            return self.send_plan();
        }
        let this = self.clone();
        planner
            .pause
            .start(TimerMode::SingleShot, pause, move || this.send_plan());
    }

    /// Asks the library, one question at a time. The set's own edits come before it.
    fn send_plan(&self) {
        let planner = self.planner();
        let mut open = planner.open.borrow_mut();
        let Some(sheet) = open
            .as_mut()
            .filter(|sheet| sheet.planning && !sheet.sending)
        else {
            return;
        };
        sheet.sending = true;
        let (opened, version, id) = (planner.opened.get(), sheet.version, sheet.id.clone());
        if sheet.unread {
            drop(open);
            self.ask_set(&id, "getSet", json!({}), move |this, result| {
                if this.planner().opened.get() == opened {
                    this.take_set(result);
                }
            });
            return;
        }
        let mut payload = json!({"id": id, "expectedRevision": sheet.set["revision"]});
        let (this, done) = (self.clone(), move |this: &Self, result| {
            if this.planner().opened.get() == opened {
                this.take_plan(version, result);
            }
        });
        let queued = match &sheet.kind {
            Kind::Fill(fill) => {
                // The set can have lost slots since they were left out.
                let left_out = words::holes(&sheet.set, true).filter(|id| fill.skip.contains(*id));
                payload["skip"] = json!(left_out.collect::<Vec<_>>());
                payload["includeNamed"] = json!(fill.named);
                let options = fill.options().map(SuggestOptions::to_json);
                self.jobs().submit(
                    move |backend| plan_fill(backend, payload, options),
                    move |result| done(&this, result),
                )
            }
            Kind::Reorder { .. } => self.jobs().submit(
                move |backend| Ok(json!({"plan": backend.run("previewReorder", payload)?})),
                move |result| done(&this, result),
            ),
        };
        drop(open);
        if let Err(error) = queued {
            self.plan_failed(&format!("{error:#}"));
        }
    }

    fn take_set(&self, result: Result<Value>) {
        let set = match result {
            Ok(set) => set,
            Err(error) => return self.plan_failed(&format!("{error:#}")),
        };
        let mut changed = false;
        if let Some(sheet) = self.planner().open.borrow_mut().as_mut() {
            sheet.sending = false;
            sheet.unread = false;
            sheet.fresh = true;
            if let Some((revision, reason)) = sheet.refused.take() {
                changed = revision != set["revision"];
                sheet.error = if changed {
                    "The set changed, so this is a new plan. Check it before you use it.".into()
                } else {
                    reason
                };
            }
            sheet.set = set;
        }
        // The Set tab may show the older one too.
        if changed {
            self.render_set();
            self.reload_sets();
        }
        self.send_plan();
    }

    fn take_plan(&self, version: u64, result: Result<Value>) {
        let mut first = false;
        let mut again = false;
        let mut failed = None;
        if let Some(sheet) = self.planner().open.borrow_mut().as_mut() {
            sheet.sending = false;
            let mut result = result;
            if let (Kind::Fill(fill), Ok(answer)) = (&mut sheet.kind, &result)
                && answer["presets"].is_object()
            {
                let presets = &answer["presets"];
                let last = SuggestOptions::from_json(&presets["last"]);
                fill.vibes = vibes::read_own(&presets["vibes"]);
                fill.rules = vec![("Rules used last".to_owned(), last)];
                fill.rules
                    .extend(array(&presets["presets"]).iter().map(|preset| {
                        let options = SuggestOptions::from_json(&preset["options"]);
                        (string(preset, "name").to_owned(), options)
                    }));
            }
            if let Ok(answer) = &result
                && let Some(error) = answer["error"].as_str()
            {
                result = Err(anyhow::anyhow!("{error}"));
            }
            if sheet.version != version {
                again = true;
            } else {
                match result {
                    Ok(mut answer) => {
                        first = sheet.answer.is_null();
                        sheet.answer = answer["plan"].take();
                        sheet.planning = false;
                        sheet.fresh = false;
                    }
                    Err(error) => failed = Some(format!("{error:#}")),
                }
            }
        }
        // The rules can have come with this answer.
        self.watch_playlist();
        if again {
            return self.send_plan();
        }
        if let Some(error) = failed {
            return self.plan_failed(&error);
        }
        self.stop_waiting();
        self.render_plan_sheet();
        if first {
            self.show_first_change();
        }
        self.schedule_table_covers();
    }

    /// There is no plan. The set may have moved on, so it is read again before that is final.
    fn plan_failed(&self, error: &str) {
        let mut again = false;
        if let Some(sheet) = self.planner().open.borrow_mut().as_mut() {
            sheet.sending = false;
            again = !sheet.fresh && !sheet.unread;
            if again {
                sheet.unread = true;
                sheet.refused = Some((sheet.set["revision"].clone(), error.to_owned()));
            } else {
                sheet.planning = false;
                sheet.answer = Value::Null;
                sheet.error = error.to_owned();
            }
        }
        if again {
            return self.send_plan();
        }
        self.stop_waiting();
        self.render_plan_sheet();
    }

    fn stop_waiting(&self) {
        self.planner().slow.stop();
        if let Some(ui) = self.ui() {
            ui.global::<View>().set_slow(false);
        }
    }

    fn close_plan(&self) {
        let Some(ui) = self.ui() else { return };
        if ui.global::<Workspace>().get_busy() {
            return;
        }
        let planner = self.planner();
        planner.opened.set(planner.opened.get() + 1);
        planner.open.replace(None);
        self.watch_playlist();
        planner.pause.stop();
        self.stop_waiting();
        ui.global::<View>().set_open(false);
        planner.rows.set_vec(Vec::new());
        ui.invoke_return_focus();
    }

    fn apply_plan(&self) {
        let planned = {
            let mut open = self.planner().open.borrow_mut();
            let Some(sheet) = open.as_mut().filter(|sheet| !sheet.planning) else {
                return;
            };
            sheet.error.clear();
            sheet
                .edit()
                .map(|edit| (sheet.id.clone(), sheet.set.clone(), edit))
        };
        let Some((id, before, (edit, first))) = planned else {
            return;
        };
        // The sheet stays until the library has answered, so a refusal costs nothing.
        self.save_set(&id, "editSet", edit, move |this, result| match result {
            Ok(set) => {
                this.close_plan();
                this.set_planned(&before, &set, &first);
            }
            Err(error) => {
                if let Some(sheet) = this.planner().open.borrow_mut().as_mut() {
                    sheet.unread = true;
                    sheet.refused = Some((sheet.set["revision"].clone(), format!("{error:#}")));
                }
                this.plan_again(Duration::ZERO);
                this.render_plan_sheet();
            }
        });
    }

    /// As in the Set tab. The track that is loaded already is only paused, or goes on.
    fn play_planned(&self, index: i32) {
        let row = self.planner().rows.row_data(index.max(0) as usize);
        let (Some(row), Some(ui)) = (row.filter(|row| row.kind == 0), self.ui()) else {
            return;
        };
        let deck = ui.global::<Deck>();
        if deck.get_track_id() == row.track_id && !deck.get_auditioning() {
            deck.invoke_toggle();
        } else if let Err(error) = self.mix_command(&row.track_id, "play") {
            if let Some(sheet) = self.planner().open.borrow_mut().as_mut() {
                sheet.error = format!("{error:#}");
            }
            self.render_plan_sheet();
        }
    }

    fn show_first_change(&self) {
        let first = self.planner().rows.iter().position(|row| !row.quiet);
        if let (Some(first), Some(ui)) = (first, self.ui()) {
            ui.global::<View>().set_cursor(first as i32);
        }
    }

    fn render_plan_sheet(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let planner = self.planner();
        let open = planner.open.borrow();
        let Some(sheet) = open.as_ref() else { return };
        // Nothing is known of the slots before the first answer.
        let ready = !sheet.answer.is_null();
        if ready || !sheet.planning {
            let rows = sheet.rows().into_iter().enumerate();
            let rows = rows
                .map(|(index, shown)| self.plan_row(index + 1, shown))
                .collect();
            refill(planner.rows.clone().into(), rows);
        }
        let (line, detail) = match &sheet.kind {
            _ if !ready => (Line::default(), String::new()),
            Kind::Fill(fill) => words::fill_words(&sheet.set, &sheet.answer, fill.named),
            Kind::Reorder { .. } => words::reorder_words(&sheet.set, &sheet.answer),
        };
        view.set_title(sheet.title().into());
        view.set_rules(sheet.rules().into());
        view.set_headline(line.shown.into());
        view.set_headline_spoken(line.spoken.into());
        view.set_detail(detail.into());
        view.set_note(if sheet.is_fill() {
            words::notes(&sheet.answer).into()
        } else {
            SharedString::new()
        });
        view.set_error(sheet.error.as_str().into());
        view.set_submit(sheet.submit().into());
        view.set_ready(!sheet.planning && sheet.edit().is_some());
        match &sheet.kind {
            Kind::Fill(fill) => {
                let names: Vec<SharedString> =
                    fill.rules.iter().map(|(name, _)| name.into()).collect();
                if !view.get_presets().iter().eq(names.iter().cloned()) {
                    view.set_presets(model(names));
                }
                view.set_preset(fill.chosen as i32);
                view.set_has_named(words::has_named(&sheet.set));
                view.set_named(fill.named);
                view.set_before(false);
            }
            Kind::Reorder { before } => {
                view.set_better(sheet.answer["better"] == true);
                view.set_before(*before);
            }
        }
    }

    /// A row with what the catalog says about its track.
    fn plan_row(&self, number: usize, shown: Shown) -> PlanRow {
        let slot = &shown.slot;
        let state = self.state().borrow();
        let track = slot["trackId"]
            .as_str()
            .and_then(|id| state.catalog.track(id));
        let known = track
            .map(|track| make_row(track, false))
            .unwrap_or_default();
        let (energy, level, estimated) = track.map(energy_cell).unwrap_or_default();
        let energy_said = match level {
            0 => String::new(),
            level if estimated => format!("estimated energy {level}"),
            level => format!("energy {level}"),
        };
        let cover = track.and_then(|track| self.table().cached_cover(track));
        let text = slot_text(
            slot,
            number,
            (&known.bpm, &known.key),
            known.missing,
            &energy_said,
            (&shown.join, shown.rating),
            false,
        );
        let mut said = vec![text.spoken];
        if let Some((side, place)) = shown.moved.split_once(' ') {
            said.push(format!("moved {side} slot {place}"));
        }
        if text.kind == 0 && shown.tick.is_some() {
            said.push("proposed".into());
        }
        if !shown.note.is_empty() {
            said.push(words::aloud(&shown.note));
        }
        let empty = text.kind == 1;
        let title = if empty && string(slot, "title").is_empty() {
            "Empty slot".to_owned()
        } else {
            text.title
        };
        let (detail, note) = if empty {
            (shown.note, String::new())
        } else {
            (text.detail, shown.note)
        };
        PlanRow {
            id: string(slot, "id").into(),
            track_id: string(slot, "trackId").into(),
            kind: text.kind,
            title: title.into(),
            detail: detail.into(),
            note: note.into(),
            bpm: known.bpm,
            key: known.key,
            energy,
            has_cover: cover.is_some(),
            cover: cover.unwrap_or_default(),
            join: shown.join.into(),
            rating: shown.rating,
            pinned: slot["pinned"] == true,
            quiet: shown.quiet,
            can_tick: shown.tick.is_some(),
            ticked: shown.tick == Some(true),
            moved: shown.moved.into(),
            spoken: said.join(", ").into(),
        }
    }

    /// Covers that were decoded, or let go of.
    pub(super) fn update_plan_covers(&self, tracks: &HashSet<String>) {
        let rows = &self.planner().rows;
        if rows.row_count() == 0 {
            return;
        }
        let state = self.state().borrow();
        for index in 0..rows.row_count() {
            if let Some(mut row) = rows.row_data(index)
                && tracks.contains(row.track_id.as_str())
            {
                let track = state.catalog.track(&row.track_id);
                let cover = track.and_then(|track| self.table().cached_cover(track));
                row.has_cover = cover.is_some();
                row.cover = cover.unwrap_or_default();
                rows.set_row_data(index, row);
            }
        }
    }
}
