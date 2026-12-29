//! Energy in the library: setting it, asking for estimates, and copying it to other fields.
//!
//! An estimate is written `~7`, never like a value the user set.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use openlib::Backend;
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, SharedString};

use super::super::{
    Energy as EnergyView,
    workspace::{AnalysisFailure, AnalysisProgress, State},
};
use super::{
    Controller, EditorField, Form, FormKind, MainWindow, MenuOption, Workspace, array,
    choice_field,
    menus::{enabled, item, section},
    options, playlists, string, title,
};

const ABOUT: &str =
    "Estimates come from rhythm, bass and brightness. Check them by ear: they can be wrong.";
const STARS: &str = "Stars, two points each";
pub(super) const COMMENT: &str = "Comment, as E07";
/// While estimates come in, the table is read again no more often than this.
const SHOW_EVERY: Duration = Duration::from_secs(2);

/// What the user changed in Track details or a menu and the catalog does not have yet.
#[derive(Clone, Copy)]
struct Edit {
    serial: u64,
    saved: bool,
    level: Option<u8>,
    reference: bool,
    /// The estimate goes too.
    cleared: bool,
}

/// What a menu, ⌘K or the steps ask for on some tracks.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Change {
    Set(u8),
    /// No energy is left: neither a set value nor an estimate.
    Clear,
    /// Drops the set value where there is an estimate to go back to.
    UseEstimate,
}

pub(in crate::desktop) struct Energy {
    edits: RefCell<HashMap<String, Edit>>,
    serial: Cell<u64>,
    /// How many estimates the table was last read for, and when.
    seen: Cell<(usize, Instant)>,
    /// They wait for the analysis that was started with them.
    retry: RefCell<Vec<AnalysisFailure>>,
}

impl Default for Energy {
    fn default() -> Self {
        Self {
            edits: RefCell::default(),
            serial: Cell::default(),
            seen: Cell::new((0, Instant::now())),
            retry: RefCell::default(),
        }
    }
}

impl Energy {
    /// A new catalog has every edit that was saved before it was read.
    pub(in crate::desktop) fn snapshot(&self) {
        self.edits.borrow_mut().retain(|_, edit| !edit.saved);
    }

    pub(in crate::desktop) fn retry_later(&self, failure: AnalysisFailure) {
        self.retry.borrow_mut().push(failure);
    }

    fn start(&self, id: &str, level: Option<u8>, reference: bool) -> u64 {
        let serial = self.serial.get() + 1;
        self.serial.set(serial);
        // A value set right after a clear does not bring the estimate back.
        let cleared = self.edits.borrow().get(id).is_some_and(|edit| edit.cleared);
        let edit = Edit {
            serial,
            cleared,
            saved: false,
            level,
            reference: reference && level.is_some(),
        };
        self.edits.borrow_mut().insert(id.to_owned(), edit);
        serial
    }

    fn start_clear(&self, id: &str) -> u64 {
        let serial = self.start(id, None, false);
        if let Some(edit) = self.edits.borrow_mut().get_mut(id) {
            edit.cleared = true;
        }
        serial
    }

    fn finish(&self, id: &str, serial: u64, saved: bool) {
        let mut edits = self.edits.borrow_mut();
        // A later edit of the same track decides for itself.
        if edits.get(id).is_some_and(|edit| edit.serial == serial) {
            if saved {
                edits.get_mut(id).expect("just found").saved = true;
            } else {
                edits.remove(id);
            }
        }
    }
}

/// What Track details says about one track.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Facts {
    level: Option<u8>,
    estimate: Option<u8>,
    stale: bool,
    unclear: bool,
    reference: bool,
}

impl Facts {
    fn of(track: &Value, edit: Option<&Edit>) -> Self {
        let kept = !edit.is_some_and(|edit| edit.cleared);
        Self {
            level: edit.map_or_else(|| set_level(track), |edit| edit.level),
            estimate: whole(&track["energyEstimate"]).filter(|_| kept),
            stale: kept && track["energyStale"] == true,
            unclear: kept && track["energyUnclear"] == true,
            reference: edit.map_or(track["energyReference"] == true, |edit| edit.reference),
        }
    }

    /// Where the value is from, and what can be done about it.
    fn origin(&self) -> (String, &'static str) {
        match (self.level, self.estimate) {
            (Some(_), Some(estimate)) => {
                (format!("Set by you · estimated {estimate}"), "Use estimate")
            }
            (Some(_), None) => ("Set by you".into(), ""),
            (None, Some(_)) => ("Estimated".into(), ""),
            _ if self.stale => ("The file changed since it was estimated".into(), "Estimate"),
            _ if self.unclear => ("Not set, and could not be estimated".into(), ""),
            _ => ("Not set".into(), "Estimate"),
        }
    }
}

/// The tracks to estimate, and those of them without a current estimate.
#[derive(Clone)]
pub(super) struct Targets {
    ids: Vec<String>,
    new: Vec<String>,
}

/// What copying to either field would do, as the library previewed it.
#[derive(Clone)]
pub(super) struct Copy {
    ids: Vec<String>,
    stars: Value,
    comment: Value,
}

impl Copy {
    /// From `copy_previews`.
    fn new(ids: Vec<String>, mut previews: Value) -> Self {
        Self {
            ids,
            stars: previews[0].take(),
            comment: previews[1].take(),
        }
    }
}

fn whole(value: &Value) -> Option<u8> {
    value.as_u64().and_then(|level| u8::try_from(level).ok())
}

fn set_level(track: &Value) -> Option<u8> {
    whole(&track["energyLevel"]).filter(|_| track["energySource"] == "manual")
}

/// What copying energy would do, to the stars and to the comment.
fn copy_previews(backend: &Backend, ids: &[String]) -> Result<Value> {
    let preview = |to: &str| backend.run("energyExport", json!({"ids": ids, "as": to}));
    Ok(json!([preview("stars")?, preview("comment")?]))
}

/// Runs an edit. Gives what it returned and its undo step, which is null when nothing changed.
pub(super) fn edit_once(backend: &Backend, action: &str, payload: Value) -> Result<(Value, Value)> {
    let (result, step) = backend.run_edit(action, payload)?;
    Ok((result, json!(step)))
}

/// For a row of the table: the text, the level or 0, and whether it is an estimate.
pub(in crate::desktop) fn cell(track: &Value) -> (SharedString, i32, bool) {
    let estimated = track["energySource"] == "estimate";
    whole(&track["energyLevel"]).map_or_else(Default::default, |level| {
        let mark = if estimated { "~" } else { "" };
        (format!("{mark}{level}").into(), level.into(), estimated)
    })
}

/// A level typed into a form. Empty is none.
pub(super) fn level(text: &str) -> Result<Option<u8>> {
    if text.is_empty() {
        return Ok(None);
    }
    let level = text.parse().ok().filter(|level| (1..=10).contains(level));
    Ok(Some(
        level.context("Energy must be a whole number from 1 to 10.")?,
    ))
}

pub(super) fn bulk_field() -> EditorField {
    let mut choices = options(&["Keep energy", "Clear energy"]);
    choices.extend((1..=10).map(|level: u8| level.to_string()));
    choice_field("Energy", "", choices)
}

/// The change the bulk form asks for, or none to leave energy alone.
pub(super) fn bulk_change(value: &str) -> Option<Value> {
    if value == "Clear energy" {
        return Some(Value::Null);
    }
    value.parse::<u8>().ok().map(|level| json!(level))
}

fn tracks(count: usize) -> String {
    format!("{count} {}", if count == 1 { "track" } else { "tracks" })
}

pub(in crate::desktop) fn progress(job: &AnalysisProgress) -> String {
    let what = if job.cancel.load(Ordering::Relaxed) {
        "Stopping"
    } else {
        "Estimating energy"
    };
    let done = job.done.load(Ordering::Relaxed);
    format!("{what} · {done} of {}", tracks(job.total))
}

/// The message at the end. `reasons` has one entry for every track without an estimate.
fn outcome(estimated: usize, total: usize, stopped: bool, reasons: &[&str]) -> String {
    let mut text = if stopped {
        format!(
            "Stopped. Energy estimated for {estimated} of {}",
            tracks(total)
        )
    } else {
        format!("Energy estimated for {}", tracks(estimated))
    };
    if let Some(first) = reasons.first() {
        let count = reasons.len();
        text.push_str(&format!(". {count} could not be estimated"));
        if reasons.iter().all(|reason| reason == first) {
            text.push_str(&format!(": {first}"));
        } else {
            text.push_str(". Library activity says why");
        }
    }
    text
}

fn estimate_note(count: usize, away: usize) -> String {
    let mut text = format!("{}. Energy you set yourself is kept.", tracks(count));
    if away > 0 {
        text.push_str(&format!(
            " {} without an audio file {} left out.",
            tracks(away),
            if away == 1 { "is" } else { "are" }
        ));
    }
    format!("{text}\n\n{ABOUT}")
}

fn copy_note(preview: &Value, stars: bool) -> String {
    let count = |field: &str| preview[field].as_u64().unwrap_or_default() as usize;
    let changed = count("changed");
    let mut text = match (changed, stars) {
        (0, _) => "Nothing would change.".to_owned(),
        (_, true) => format!("{} would get new stars.", tracks(changed)),
        (_, false) => format!(
            "{} would get a new comment. The rest of the comment stays.",
            tracks(changed)
        ),
    };
    let replaced = count("ratingsReplaced");
    if replaced > 0 {
        let rating = if replaced == 1 { "rating" } else { "ratings" };
        text.push_str(&format!(" {replaced} {rating} would be replaced."));
    }
    let unchanged = count("unchanged");
    if changed > 0 && unchanged > 0 {
        text.push_str(&format!(" {} already right.", are(unchanged)));
    }
    let unknown = count("unknown");
    if unknown > 0 {
        let verb = if unknown == 1 { "has" } else { "have" };
        text.push_str(&format!(
            " {unknown} {verb} no energy and would be left out."
        ));
    }
    text.push_str(
        "\n\nEstimates are copied too. Nothing is written to your files until you export or write tags.",
    );
    text
}

fn are(count: usize) -> String {
    format!("{count} {}", if count == 1 { "is" } else { "are" })
}

pub(super) fn bind(ui: &MainWindow, controller: &Controller) {
    let view = ui.global::<EnergyView>();
    let this = controller.clone();
    view.on_set(move |level| this.set_inspected_energy(u8::try_from(level).ok()));
    let this = controller.clone();
    view.on_offered(move || {
        let Some((id, facts)) = this.inspected_energy() else {
            return;
        };
        if facts.level.is_some() {
            this.edit_inspected_energy(id, None, false);
        } else if let Err(error) = this.ask_estimate(vec![id]) {
            this.notice(&format!("{error:#}"), true);
        }
    });
    let this = controller.clone();
    view.on_refer(move |on| {
        if let Some((id, facts)) = this.inspected_energy() {
            this.edit_inspected_energy(id, facts.level, on);
        }
    });
}

impl Controller {
    /// The commands of the track menu and ⌘K. False when it is another command.
    pub(super) fn energy_command(
        &self,
        command: &str,
        ids: &[String],
        cursor: Option<&str>,
    ) -> Result<bool> {
        let targets = || {
            let mut ids = ids.to_vec();
            if ids.is_empty() {
                ids.extend(cursor.map(str::to_owned));
            }
            ensure!(!ids.is_empty(), "Select tracks first.");
            Ok(ids)
        };
        match command {
            "energy-estimate" => self.ask_estimate(targets()?)?,
            "energy-copy" => self.ask_energy_copy(targets()?),
            "energy:clear" => self.change_energy(targets()?, Change::Clear),
            "energy:estimates" => self.change_energy(targets()?, Change::UseEstimate),
            _ => match command.strip_prefix("energy:") {
                Some(value) => {
                    let level = level(value)?.context("Choose a level.")?;
                    self.change_energy(targets()?, Change::Set(level));
                }
                None => return Ok(false),
            },
        }
        Ok(true)
    }

    /// Whether ⌘K has something to clear, and a set value with an estimate to go back to: on the
    /// selection, or else on the track at the cursor.
    pub(super) fn energy_offers(&self, state: &State) -> (bool, bool) {
        let edits = self.energy().edits.borrow();
        let mut ids = state.selected_ids();
        if ids.is_empty() {
            ids.extend(state.cursor.clone());
        }
        let facts = ids.iter().filter_map(|id| Some(Facts::of(state.catalog.track(id)?, edits.get(id))));
        offers(&facts.collect::<Vec<_>>())
    }

    /// The Energy submenu for the selection.
    pub(super) fn energy_menu(&self) -> Vec<MenuOption> {
        let state = self.state().borrow();
        let edits = self.energy().edits.borrow();
        let ids = state.selected_ids();
        let tracks: Vec<_> = ids
            .iter()
            .filter_map(|id| Some((state.catalog.track(id)?, edits.get(id))))
            .collect();
        energy_menu(&tracks)
    }

    /// Queued behind earlier edits, and the library decides what changes: the catalog can be
    /// behind both. One undo step, with Undo in its message.
    pub(super) fn change_energy(&self, ids: Vec<String>, change: Change) {
        let (name, edits) = {
            let state = self.state().borrow();
            let energy = self.energy();
            let name = match ids.as_slice() {
                [id] => state.catalog.track(id).map(|track| title(track).to_owned()),
                _ => None,
            };
            let start = |id: &String| {
                let track = state.catalog.track(id).unwrap_or(&Value::Null);
                let facts = Facts::of(track, energy.edits.borrow().get(id));
                let serial = match change {
                    Change::Set(level) => energy.start(id, Some(level), facts.reference),
                    Change::Clear => energy.start_clear(id),
                    // Only what has both changes, so only that shows ahead of the library.
                    Change::UseEstimate if facts.level.is_some() && facts.estimate.is_some() => {
                        energy.start(id, None, false)
                    }
                    Change::UseEstimate => return None,
                };
                Some((id.clone(), serial))
            };
            let edits: Vec<_> = ids.iter().filter_map(start).collect();
            (name, Rc::new(edits))
        };
        self.render_energy();
        let count = ids.len();
        let updates: Vec<_> = ids
            .iter()
            .map(|id| match change {
                Change::Set(level) => json!({"id": id, "changes": {"energyManual": level}}),
                Change::Clear => json!({"id": id, "changes": {}, "energy": "clear"}),
                Change::UseEstimate => json!({"id": id, "changes": {}, "energy": "estimate"}),
            })
            .collect();
        let finish = {
            let this = self.clone();
            move |result: Result<Value>| {
                for (id, serial) in edits.iter() {
                    this.energy().finish(id, *serial, result.is_ok());
                }
                let result = match result {
                    Ok(result) => result,
                    Err(error) => {
                        this.render_energy();
                        this.notice(&format!("{error:#}"), true);
                        return;
                    }
                };
                let changed = result["changed"].as_u64().unwrap_or_default() as usize;
                let on = |count: usize| {
                    let name = name.as_ref().map(|name| format!("“{name}”"));
                    name.unwrap_or_else(|| tracks(count))
                };
                let message = match change {
                    Change::Set(level) => format!("Energy {level} on {}", on(count)),
                    Change::Clear if changed == 0 => "There is no energy to clear.".into(),
                    Change::Clear => format!("Energy cleared on {}", on(changed)),
                    Change::UseEstimate if changed == 0 => {
                        "There is no set value with an estimate to go back to.".into()
                    }
                    Change::UseEstimate => format!("Using the estimate on {}", on(changed)),
                };
                if changed == 0 {
                    this.notice(&message, false);
                } else {
                    this.notice_with_library_undo(&message, result["step"].clone());
                }
                this.refresh();
            }
        };
        let refused = finish.clone();
        let queued = self.jobs().submit(
            move |backend| {
                let payload = json!({"updates": updates});
                let (changed, step) = edit_once(backend, "updateTrackChanges", payload)?;
                Ok(json!({"changed": array(&changed).len(), "step": step}))
            },
            finish,
        );
        if let Err(error) = queued {
            refused(Err(error));
        }
    }

    fn inspected_energy(&self) -> Option<(String, Facts)> {
        let state = self.state().borrow();
        let id = state.cursor.clone()?;
        let track = state.catalog.track(&id)?;
        let facts = Facts::of(track, self.energy().edits.borrow().get(&id));
        Some((id, facts))
    }

    pub(in crate::desktop) fn render_energy(&self) {
        let Some(ui) = self.ui() else { return };
        let facts = self
            .inspected_energy()
            .map_or_else(Facts::default, |(_, facts)| facts);
        let view = ui.global::<EnergyView>();
        let (origin, offer) = facts.origin();
        view.set_level(facts.level.unwrap_or_default().into());
        view.set_estimate(facts.estimate.unwrap_or_default().into());
        view.set_origin(origin.into());
        view.set_offer(offer.into());
        view.set_reference(facts.reference);
    }

    fn set_inspected_energy(&self, level: Option<u8>) {
        let Some((id, facts)) = self.inspected_energy() else {
            return;
        };
        match level.filter(|level| *level > 0) {
            Some(level) if facts.level != Some(level) => {
                self.edit_inspected_energy(id, Some(level), facts.reference);
            }
            None if facts.level.or(facts.estimate).is_some() => {
                self.change_energy(vec![id], Change::Clear);
            }
            _ => {}
        }
    }

    /// Shows at once and saves in order, so that no quick key press is lost.
    fn edit_inspected_energy(&self, id: String, level: Option<u8>, reference: bool) {
        let old = self.inspected_energy().map(|(_, facts)| facts);
        let changes = if old.is_some_and(|facts| facts.level != level) {
            json!({"energyManual": level})
        } else {
            json!({"energyReference": reference})
        };
        let serial = self.energy().start(&id, level, reference);
        self.render_energy();
        let this = self.clone();
        self.queue_edit(
            "updateTrack",
            json!({"id": id, "changes": changes}),
            move |saved| {
                this.energy().finish(&id, serial, saved);
                if !saved {
                    this.render_energy();
                }
            },
        );
    }

    fn ask_estimate(&self, ids: Vec<String>) -> Result<()> {
        let (targets, away) = {
            let state = self.state().borrow();
            let found: Vec<_> = ids
                .iter()
                .filter_map(|id| state.catalog.track(id))
                .filter(|track| track["missing"] != true)
                .collect();
            let names = |tracks: &[&Value]| {
                let ids = tracks.iter().map(|track| string(track, "id").to_owned());
                ids.collect::<Vec<_>>()
            };
            let new: Vec<_> = found
                .iter()
                .copied()
                .filter(|track| track["energyEstimate"].is_null() && track["energyUnclear"] != true)
                .collect();
            let targets = Targets {
                ids: names(&found),
                new: names(&new),
            };
            (targets, ids.len() - found.len())
        };
        ensure!(
            !targets.ids.is_empty(),
            "The audio file is missing. Relink it before estimating energy."
        );
        let mut form = Form::new(
            FormKind::EstimateEnergy(targets.clone()),
            "Estimate energy",
            &estimate_note(targets.ids.len(), away),
            "Estimate",
        );
        let fresh = targets.ids.len() - targets.new.len();
        if fresh > 0 {
            form.fields.push(EditorField {
                label: "Estimate again".into(),
                placeholder: if targets.ids.len() == 1 {
                    "Has an estimate".into()
                } else {
                    format!("{fresh} of {} have one", targets.ids.len()).into()
                },
                toggle: true,
                ..Default::default()
            });
        }
        self.show_form(form);
        Ok(())
    }

    pub(super) fn submit_estimate(&self, form: &Form, targets: &Targets) -> Result<()> {
        let again = form.value(0) == "true";
        let ids = if again { &targets.ids } else { &targets.new };
        ensure!(
            !ids.is_empty(),
            "There is an estimate already. Switch on “Estimate again” to make a new one."
        );
        ensure!(
            self.state().borrow().manual_analysis.is_none(),
            "Wait for the analysis that is running, or stop it in Library activity."
        );
        self.dismiss_form();
        self.run_estimates(ids.clone(), again);
        Ok(())
    }

    /// One after the other on the analysis worker, with progress and Stop in Library activity.
    pub(in crate::desktop) fn run_estimates(&self, ids: Vec<String>, again: bool) {
        let job = {
            let mut state = self.state().borrow_mut();
            if state.manual_analysis.is_some() {
                drop(state);
                self.notice("A track analysis is already running.", true);
                return;
            }
            let job = Arc::new(AnalysisProgress {
                total: ids.len(),
                done: AtomicUsize::new(0),
                cancel: AtomicBool::new(false),
                ended: Mutex::new(false),
                energy: true,
                vibe: false,
            });
            state.manual_analysis = Some(Arc::clone(&job));
            job
        };
        self.energy().seen.set((0, Instant::now()));
        self.show_estimating(true);
        self.set_analysis_status(&progress(&job));
        let this = self.clone();
        let running = Arc::clone(&job);
        let queued = self.analysis().submit(
            move |backend| {
                let mut estimated = 0;
                let mut failed = Vec::new();
                for id in ids {
                    if running.cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let result =
                        backend.run("estimateEnergy", json!({"ids": [id], "again": again}));
                    let (status, reason) = match &result {
                        Ok(result) => {
                            let result = &result["results"][0];
                            (
                                string(result, "status"),
                                string(result, "reason").to_owned(),
                            )
                        }
                        Err(error) => ("failed", format!("{error:#}")),
                    };
                    match status {
                        "cancelled" => break,
                        "estimated" | "fresh" => estimated += 1,
                        _ => failed.push(json!({"id": id, "reason": reason})),
                    }
                    running.done.fetch_add(1, Ordering::Relaxed);
                }
                running.end();
                Ok(json!({"estimated": estimated, "failed": failed}))
            },
            move |result| this.estimates_done(&job, result),
        );
        if let Err(error) = queued {
            self.state().borrow_mut().manual_analysis = None;
            self.show_estimating(false);
            self.notice(&format!("{error:#}"), true);
        }
    }

    pub(super) fn show_estimating(&self, on: bool) {
        if let Some(ui) = self.ui() {
            ui.global::<Workspace>().set_manual_analysis(on);
        }
    }

    fn estimates_done(&self, job: &AnalysisProgress, result: Result<Value>) {
        let message = {
            let mut state = self.state().borrow_mut();
            state.manual_analysis = None;
            result.map(|value| {
                let failed = array(&value["failed"]);
                for entry in failed {
                    let id = string(entry, "id");
                    let name = state.catalog.track(id).map_or("Track", title);
                    let label = format!("{name} · Energy: {}", string(entry, "reason"));
                    state.analysis_failures.push(AnalysisFailure {
                        id: id.to_owned(),
                        label,
                        reanalyze: Vec::new(),
                        missing_key: false,
                        phrases: false,
                        energy: true,
                        vibe: false,
                    });
                }
                let excess = state.analysis_failures.len().saturating_sub(50);
                state.analysis_failures.drain(..excess);
                let reasons: Vec<_> = failed.iter().map(|entry| string(entry, "reason")).collect();
                let estimated = value["estimated"].as_u64().unwrap_or_default() as usize;
                let stopped = job.cancel.load(Ordering::Relaxed)
                    && job.done.load(Ordering::Relaxed) < job.total;
                let message = outcome(estimated, job.total, stopped, &reasons);
                (message, !failed.is_empty())
            })
        };
        let (message, trouble) = message.unwrap_or_else(|error| (format!("{error:#}"), true));
        self.show_estimating(false);
        self.set_analysis_status(&message);
        self.notice(&message, trouble);
        self.refresh_again();
        self.retry_vibes(job.cancel.load(Ordering::Relaxed));
    }

    /// Reads the table again for the estimates that came in, a batch at a time.
    pub(in crate::desktop) fn show_new_estimates(&self) {
        let done = match &self.state().borrow().manual_analysis {
            Some(job) if job.energy => job.done.load(Ordering::Relaxed),
            _ => return,
        };
        let (seen, at) = self.energy().seen.get();
        if done > seen && at.elapsed() >= SHOW_EVERY {
            self.energy().seen.set((done, Instant::now()));
            self.refresh_again();
        }
    }

    /// The analysis worker is busy with the track, so another one has to tell it.
    pub(in crate::desktop) fn cancel_estimates(&self, job: Arc<AnalysisProgress>) {
        let action = if job.vibe { "cancelVibes" } else { "cancelEnergy" };
        let sent = self.assets().submit(
            move |backend| job.unless_ended(|| backend.run(action, json!({}))),
            |_| {},
        );
        if let Err(error) = sent {
            self.notice(&format!("{error:#}"), true);
        }
        self.publish_activity();
    }

    /// After `retry_analysis`, and after the analysis it started, which has to finish first. One
    /// that the user stopped gives the estimates back to the list.
    pub(in crate::desktop) fn retry_estimates(&self, stopped: bool) {
        if self.state().borrow().manual_analysis.is_some() {
            return;
        }
        let failures = self.energy().retry.take();
        if failures.is_empty() {
            return;
        }
        if stopped {
            self.state().borrow_mut().analysis_failures.extend(failures);
            self.publish_activity();
            return;
        }
        self.run_estimates(failures.into_iter().map(|entry| entry.id).collect(), true);
    }

    fn ask_energy_copy(&self, ids: Vec<String>) {
        let this = self.clone();
        let asked = ids.clone();
        self.work(
            move |backend| copy_previews(backend, &ids),
            move |result| match result {
                Ok(previews) => {
                    let copy = Copy::new(asked, previews);
                    let mut form = Form::new(
                        FormKind::CopyEnergy(copy.clone()),
                        "Copy energy to stars or comment",
                        &copy_note(&copy.stars, true),
                        "Copy",
                    );
                    form.fields = vec![choice_field("Copy to", STARS, options(&[STARS, COMMENT]))];
                    this.show_form(form);
                }
                Err(error) => this.notice(&format!("{error:#}"), true),
            },
        );
    }

    /// Does what the form says, or nothing: then the form stays open with what is true now.
    pub(super) fn submit_energy_copy(&self, form: &Form, copy: &Copy) -> Result<()> {
        let stars = form.value(0) == STARS;
        let preview = if stars { &copy.stars } else { &copy.comment };
        let changed = preview["changed"].as_u64().unwrap_or_default() as usize;
        ensure!(changed > 0, "There is nothing to copy.");
        let to = if stars { "stars" } else { "comment" };
        let ids = copy.ids.clone();
        let payload = json!({"ids": ids, "as": to, "apply": true, "expected": preview["entries"]});
        let this = self.clone();
        self.work(
            move |backend| match edit_once(backend, "energyExport", payload) {
                Ok((_, step)) => Ok(json!({"step": step})),
                Err(error) => {
                    let previews = copy_previews(backend, &ids).unwrap_or_default();
                    Ok(json!({"refused": format!("{error:#}"), "ids": ids, "previews": previews}))
                }
            },
            move |result| match result {
                Ok(mut result) if result["refused"].is_string() => {
                    if result["previews"].is_array() {
                        let ids = array(&result["ids"]).iter().filter_map(Value::as_str);
                        let ids = ids.map(str::to_owned).collect();
                        this.show_fresh_copy(Copy::new(ids, result["previews"].take()));
                    }
                    this.form_error(string(&result, "refused"));
                }
                Ok(result) => {
                    this.dismiss_form();
                    this.notice_with_library_undo(
                        &format!("Energy copied to the {to} of {}", tracks(changed)),
                        result["step"].clone(),
                    );
                    this.refresh();
                }
                Err(error) => this.form_error(&format!("{error:#}")),
            },
        );
        Ok(())
    }

    fn show_fresh_copy(&self, copy: Copy) {
        if let Some(form) = self.state().borrow_mut().form.as_mut()
            && matches!(form.kind, FormKind::CopyEnergy(_))
        {
            form.kind = FormKind::CopyEnergy(copy);
        }
        self.form_choice_changed(0);
        self.refresh();
    }

    /// Some choices change what the rest of their form says.
    pub(super) fn form_choice_changed(&self, index: usize) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<Workspace>();
        let mut state = self.state().borrow_mut();
        let own = state.catalog.vibes.clone();
        let Some(form) = state.form.as_mut() else {
            return;
        };
        if let FormKind::CopyEnergy(copy) = &form.kind {
            let stars = form.value(0) == STARS;
            let note = copy_note(if stars { &copy.stars } else { &copy.comment }, stars);
            form.description.clone_from(&note);
            drop(state);
            view.set_form_description(note.into());
            view.set_form_error("".into());
        } else if matches!(form.kind, FormKind::Playlist(..))
            && playlists::offer_operators(form, index, &own)
        {
            let changed: Vec<_> = form.fields[index + 1..].iter().take(2).cloned().collect();
            drop(state);
            for (offset, field) in changed.into_iter().enumerate() {
                view.get_form_fields().set_row_data(index + 1 + offset, field);
            }
        }
    }
}

/// Whether there is energy to clear, and whether there are estimates to go back to.
fn offers(facts: &[Facts]) -> (bool, bool) {
    (
        facts.iter().any(|facts| facts.level.or(facts.estimate).is_some()),
        facts.iter().any(|facts| facts.level.is_some() && facts.estimate.is_some()),
    )
}

fn energy_menu(tracks: &[(&Value, Option<&Edit>)]) -> Vec<MenuOption> {
    let facts: Vec<_> = tracks
        .iter()
        .map(|(track, edit)| Facts::of(track, *edit))
        .collect();
    let shared = facts
        .first()
        .and_then(|first| first.level)
        .filter(|first| facts.iter().all(|facts| facts.level == Some(*first)));
    let mut items: Vec<_> = (1..=10)
        .map(|level| {
            let checked = shared == Some(level);
            MenuOption {
                icon: if checked { "check" } else { "" }.into(),
                checkable: true,
                checked,
                ..item(&level.to_string(), &format!("energy:{level}"))
            }
        })
        .collect();
    let (clear, estimates) = offers(&facts);
    items.push(section(enabled(item("Clear", "energy:clear"), clear)));
    items.push(enabled(item("Use estimates", "energy:estimates"), estimates));
    items.push(section(enabled(
        item("Estimate energy…", "energy-estimate"),
        tracks.iter().any(|(track, _)| track["missing"] != true),
    )));
    items.push(enabled(
        item("Copy to stars or comment…", "energy-copy"),
        clear,
    ));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_estimate_never_looks_like_a_set_value() {
        let set = json!({"energyLevel": 7, "energySource": "manual", "energyEstimate": 6});
        let guess = json!({"energyLevel": 7, "energySource": "estimate", "energyEstimate": 7});
        assert_eq!(cell(&set), ("7".into(), 7, false));
        assert_eq!(cell(&guess), ("~7".into(), 7, true));
        assert_eq!(
            cell(&json!({"energyLevel": null})),
            (SharedString::default(), 0, false)
        );
        assert_eq!((set_level(&set), set_level(&guess)), (Some(7), None));
    }

    #[test]
    fn only_what_would_change_something_is_offered() {
        let offered = |track: Value, edit: Option<&Edit>| offers(&[Facts::of(&track, edit)]);
        let set = json!({"energyLevel": 7, "energySource": "manual"});
        assert_eq!(offered(set, None), (true, false));
        let both = json!({"energyLevel": 7, "energySource": "manual", "energyEstimate": 6});
        assert_eq!(offered(both.clone(), None), (true, true));
        assert_eq!(offered(json!({"energyLevel": 6, "energySource": "estimate", "energyEstimate": 6}), None), (true, false));
        assert_eq!(offered(json!({"energyLevel": null}), None), (false, false));
        // It was cleared a moment ago, and the catalog does not know yet.
        let cleared = Edit { serial: 1, saved: false, level: None, reference: false, cleared: true };
        assert_eq!(offered(both, Some(&cleared)), (false, false));
    }

    #[test]
    fn track_details_say_where_the_value_is_from() {
        let origin = |track: Value| {
            let (text, offer) = Facts::of(&track, None).origin();
            format!("{text}|{offer}")
        };
        let manual = |estimate| json!({"energyLevel": 8, "energySource": "manual", "energyEstimate": estimate});
        assert_eq!(
            origin(manual(json!(6))),
            "Set by you · estimated 6|Use estimate"
        );
        assert_eq!(origin(manual(Value::Null)), "Set by you|");
        assert_eq!(
            origin(json!({"energyLevel": 6, "energySource": "estimate", "energyEstimate": 6})),
            "Estimated|"
        );
        assert_eq!(
            origin(json!({"energyStale": true})),
            "The file changed since it was estimated|Estimate"
        );
        assert_eq!(
            origin(json!({"energyUnclear": true})),
            "Not set, and could not be estimated|"
        );
        assert_eq!(origin(json!({})), "Not set|Estimate");
    }

    #[test]
    fn an_edit_shows_until_the_catalog_has_it() {
        let energy = Energy::default();
        let track = json!({"energyLevel": 3, "energySource": "manual", "energyReference": true});
        let shown = || Facts::of(&track, energy.edits.borrow().get("a"));
        let first = energy.start("a", Some(4), true);
        let second = energy.start("a", Some(5), true);
        energy.finish("a", first, true);
        energy.snapshot();
        assert_eq!((shown().level, shown().reference), (Some(5), true));
        energy.finish("a", second, true);
        assert_eq!(shown().level, Some(5));
        energy.snapshot();
        assert_eq!(shown().level, Some(3));
        // Nothing can be a reference without a level, and a refused edit goes back.
        let refused = energy.start("a", None, true);
        assert_eq!((shown().level, shown().reference), (None, false));
        energy.finish("a", refused, false);
        assert_eq!(shown().level, Some(3));
    }

    #[test]
    fn the_menu_checks_only_a_value_all_tracks_share() {
        let track = |level: u8, source: &str| json!({"energyLevel": level, "energySource": source});
        let (seven, eight, guess) = (track(7, "manual"), track(8, "manual"), track(7, "estimate"));
        let checked = |tracks: &[&Value]| {
            let tracks: Vec<_> = tracks.iter().map(|track| (*track, None)).collect();
            let items = energy_menu(&tracks);
            assert_eq!(items.len(), 14);
            let mut found = items.iter().filter(|item| item.checked);
            let first = found.next().map(|item| item.label.to_string());
            assert!(found.next().is_none());
            (first, !items[10].disabled)
        };
        assert_eq!(checked(&[&seven, &seven]), (Some("7".into()), true));
        assert_eq!(checked(&[&seven, &eight]), (None, true));
        assert_eq!(checked(&[&seven, &guess]), (None, true));
        assert_eq!(checked(&[&guess]), (None, false));
        assert!(energy_menu(&[(&json!({"missing": true}), None)])[12].disabled);
        // Clear is there for an estimate too; going back needs a set value and an estimate.
        let estimated = json!({"energyLevel": 4, "energySource": "estimate", "energyEstimate": 4});
        let both = json!({"energyLevel": 7, "energySource": "manual", "energyEstimate": 4});
        let offered = |track: &Value| {
            let items = energy_menu(&[(track, None)]);
            (!items[10].disabled, !items[11].disabled)
        };
        assert_eq!(offered(&estimated), (true, false));
        assert_eq!(offered(&both), (true, true));
        assert_eq!(offered(&seven), (true, false));
        assert_eq!(offered(&json!({})), (false, false));
    }

    #[test]
    fn the_menu_shows_an_edit_the_catalog_does_not_have() {
        let energy = Energy::default();
        let set = json!({"energyLevel": 3, "energySource": "manual"});
        let menu = || {
            let edits = energy.edits.borrow();
            let items = energy_menu(&[(&set, edits.get("a"))]);
            let checked = items.iter().find(|item| item.checked);
            let checked = checked.map(|item| item.label.to_string());
            (checked, !items[10].disabled, !items[13].disabled)
        };
        assert_eq!(menu(), (Some("3".into()), true, true));
        energy.start("a", Some(7), false);
        assert_eq!(menu(), (Some("7".into()), true, true));
        energy.start("a", None, false);
        assert_eq!(menu(), (None, false, false));
        // A clear takes the estimate along at once, also under a value set right after it.
        let set = json!({"energyLevel": 3, "energySource": "manual", "energyEstimate": 5});
        energy.start_clear("b");
        let facts = Facts::of(&set, energy.edits.borrow().get("b"));
        assert_eq!((facts.level, facts.estimate), (None, None));
        energy.start("b", Some(2), false);
        let facts = Facts::of(&set, energy.edits.borrow().get("b"));
        assert_eq!((facts.level, facts.estimate), (Some(2), None));
    }

    #[test]
    fn a_late_stop_finds_its_job_ended() {
        let job = AnalysisProgress {
            total: 1,
            done: AtomicUsize::new(0),
            cancel: AtomicBool::new(true),
            ended: Mutex::new(false),
            energy: true,
            vibe: false,
        };
        let told = Cell::new(0);
        let tell = || {
            told.set(told.get() + 1);
            Ok(Value::Null)
        };
        job.unless_ended(tell).unwrap();
        job.end();
        job.unless_ended(tell).unwrap();
        assert_eq!(told.get(), 1);
    }

    #[test]
    fn forms_take_whole_levels_and_leave_empty_alone() {
        assert_eq!(level("").unwrap(), None);
        assert_eq!(level("10").unwrap(), Some(10));
        for wrong in ["0", "11", "7.5", "loud"] {
            assert!(level(wrong).is_err(), "{wrong}");
        }
        assert_eq!(bulk_change("Keep energy"), None);
        assert_eq!(bulk_change(""), None);
        assert_eq!(bulk_change("Clear energy"), Some(Value::Null));
        assert_eq!(bulk_change("9"), Some(json!(9)));
    }

    #[test]
    fn the_end_message_counts_and_says_why() {
        assert_eq!(
            outcome(10, 10, false, &[]),
            "Energy estimated for 10 tracks"
        );
        assert_eq!(
            outcome(1, 3, false, &["Silent.", "Silent."]),
            "Energy estimated for 1 track. 2 could not be estimated: Silent."
        );
        assert_eq!(
            outcome(3, 9, true, &["Silent.", "Too short."]),
            "Stopped. Energy estimated for 3 of 9 tracks. 2 could not be estimated. Library activity says why"
        );
    }

    #[test]
    fn the_copy_form_says_what_would_be_replaced() {
        let preview = json!({"changed": 10, "unchanged": 1, "unknown": 3, "ratingsReplaced": 2});
        let note = copy_note(&preview, true);
        assert!(note.starts_with(
            "10 tracks would get new stars. 2 ratings would be replaced. 1 is already right. 3 have no energy and would be left out."
        ));
        assert!(note.contains("Nothing is written to your files until"));
        let none = copy_note(&json!({"changed": 0, "unchanged": 4}), false);
        assert!(none.starts_with("Nothing would change.\n"));
    }
}
