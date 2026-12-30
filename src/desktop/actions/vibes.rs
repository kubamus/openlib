//! What tracks sound like, in the library: Track details, the filter, listening to tracks and
//! the model that takes. See `ui/vibes.slint`.
//!
//! The model is fetched by one thread of its own. `Vibes::download` is the only place that starts
//! or holds it, so there is never a second download.

use std::{
    cell::{Cell, RefCell},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use openlib::{
    library::VibeModelMissing,
    vibe_model::{SIZE, VibeModel},
};
use serde_json::{Value, json};
use slint::ComponentHandle;

use super::super::{
    system,
    Deck, VibeCell, Vibes as View,
    workspace::{AnalysisFailure, AnalysisProgress, State},
};
use super::{
    Controller, Form, FormKind, MainWindow, Workspace, array, choice_field, genres::Genres, refill,
    string, title, vibe_maker::Maker, vibe_words as words,
};

const ABOUT: &str = "OpenLib listens to a few parts of each track, about a second a track on a recent Mac. The result is an estimate and can be wrong.";
const BUSY: &str = "Wait for the analysis that is running, or stop it in Library activity.";
/// While results come in, the table is read again no more often than this.
const SHOW_EVERY: Duration = Duration::from_secs(2);

/// The tracks to listen to, and whether also those that were heard before.
#[derive(Clone, Default)]
struct Wanted {
    ids: Vec<String>,
    again: bool,
}

/// What the form offers: a label, and what it stands for.
#[derive(Clone)]
pub(super) struct Offers(Vec<(String, Wanted)>);

struct Download {
    got: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    worker: JoinHandle<Result<bool>>,
}

pub(in crate::desktop) struct Vibes {
    model: Arc<VibeModel>,
    download: RefCell<Option<Download>>,
    /// Tracks to listen to as soon as the model is there.
    waiting: RefCell<Option<Wanted>>,
    /// How many results the table was last read for, and when.
    seen: Cell<(usize, Instant)>,
    /// They wait for the analysis that was started with them.
    retry: RefCell<Vec<String>>,
    pub(super) maker: Maker,
    pub(super) genres: Genres,
    /// Makes up the sounds and the download, for tests of the window.
    #[cfg(debug_assertions)]
    pub(super) rehearsal: Cell<bool>,
}

impl Vibes {
    pub(in crate::desktop) fn new(directory: &Path) -> Self {
        Self {
            model: Arc::new(VibeModel::new(directory)),
            download: RefCell::default(),
            waiting: RefCell::default(),
            seen: Cell::new((0, Instant::now())),
            retry: RefCell::default(),
            maker: Maker::default(),
            genres: Genres::default(),
            #[cfg(debug_assertions)]
            rehearsal: Cell::new(
                super::super::isolated_run()
                    && std::env::var_os("OPENLIB_REHEARSE_VIBES").is_some(),
            ),
        }
    }

    pub(in crate::desktop) fn downloading(&self) -> bool {
        self.download.borrow().is_some()
    }

    /// The tracks that are listened to once the model is there.
    pub(super) fn waiting_ids(&self) -> Vec<String> {
        let waiting = self.waiting.borrow();
        waiting.as_ref().map_or_else(Vec::new, |wanted| wanted.ids.clone())
    }

    pub(in crate::desktop) fn retry_later(&self, id: String) {
        self.retry.borrow_mut().push(id);
    }

    fn rehearsing(&self) -> bool {
        #[cfg(debug_assertions)]
        return self.rehearsal.get();
        #[cfg(not(debug_assertions))]
        false
    }

    /// Stops the download and waits for it: a partial file is deleted by the one that wrote it.
    pub(in crate::desktop) fn finish(&self) {
        if let Some(download) = self.download.take() {
            download.stop.store(true, Ordering::Relaxed);
            let _ = download.worker.join();
        }
    }
}

/// Fetches the model, or in a rehearsal an empty file of its size.
fn fetch(model: &VibeModel, rehearsal: bool, stop: &AtomicBool, got: &AtomicU64) -> Result<bool> {
    let wanted = || !stop.load(Ordering::Relaxed);
    if !rehearsal {
        return model.download(&wanted, &|received, _| {
            got.store(received, Ordering::Relaxed)
        });
    }
    for step in 1..=20 {
        if !wanted() {
            return Ok(false);
        }
        thread::sleep(Duration::from_millis(60));
        got.store(SIZE / 20 * step, Ordering::Relaxed);
    }
    let path = model.path();
    std::fs::create_dir_all(path.parent().context("The model has no folder.")?)?;
    std::fs::File::create(path)?.set_len(SIZE)?;
    Ok(true)
}

fn tracks(count: usize) -> String {
    format!("{count} {}", if count == 1 { "track" } else { "tracks" })
}

fn needs(track: &Value) -> bool {
    track["archived"] != true && track["missing"] != true && track["vibes"].is_null()
}

pub(in crate::desktop) fn progress(job: &AnalysisProgress) -> String {
    let what = if job.cancel.load(Ordering::Relaxed) {
        "Stopping"
    } else {
        "Analyzing vibe"
    };
    let done = job.done.load(Ordering::Relaxed);
    format!("{what} · {done} of {}", tracks(job.total))
}

/// The message at the end. `reasons` has one entry for every track that failed.
fn outcome(analyzed: usize, total: usize, stopped: bool, reasons: &[&str]) -> String {
    let mut text = if stopped {
        format!("Stopped. Vibe analyzed for {analyzed} of {}", tracks(total))
    } else {
        format!("Vibe analyzed for {}", tracks(analyzed))
    };
    if let Some(first) = reasons.first() {
        text.push_str(&format!(". {} could not be analyzed", reasons.len()));
        if reasons.iter().all(|reason| reason == first) {
            text.push_str(&format!(": {first}"));
        } else {
            text.push_str(". Library activity says why");
        }
    }
    text
}

fn offers(selected: &[&Value], library: &[Value]) -> Offers {
    let ids = |tracks: Vec<&Value>| -> Vec<String> {
        tracks
            .iter()
            .map(|track| string(track, "id").to_owned())
            .collect()
    };
    let found: Vec<_> = selected
        .iter()
        .copied()
        .filter(|track| track["missing"] != true)
        .collect();
    let new: Vec<_> = found
        .iter()
        .copied()
        .filter(|track| track["vibes"].is_null())
        .collect();
    let all: Vec<_> = library.iter().filter(|track| needs(track)).collect();
    let mut offers = Vec::new();
    if !new.is_empty() {
        let label = if new.len() == found.len() {
            format!("Selected ({})", new.len())
        } else {
            format!("Selected without a vibe ({})", new.len())
        };
        offers.push((
            label,
            Wanted {
                ids: ids(new.clone()),
                again: false,
            },
        ));
    }
    if found.len() > new.len() {
        let label = format!("Selected, again ({})", found.len());
        offers.push((
            label,
            Wanted {
                ids: ids(found),
                again: true,
            },
        ));
    }
    if all.len() > new.len() || (offers.is_empty() && !all.is_empty()) {
        let label = format!("Every track without a vibe ({})", all.len());
        offers.push((
            label,
            Wanted {
                ids: ids(all),
                again: false,
            },
        ));
    }
    Offers(offers)
}

fn megabytes(bytes: u64) -> u64 {
    (bytes as f64 / 1e6).round() as u64
}

pub(super) fn bind(ui: &MainWindow, controller: &Controller) {
    let view = ui.global::<View>();
    let this = controller.clone();
    view.on_toggle(move |id| {
        this.choose_vibe(&id);
    });
    let this = controller.clone();
    view.on_clear(move || this.filter_vibes(Vec::new()));
    let this = controller.clone();
    view.on_close(move || this.close_vibe_sheet());
    let this = controller.clone();
    view.on_close_beside(move || {
        if !this.vibes().maker.is_open() {
            this.close_vibe_sheet();
        }
    });
    let this = controller.clone();
    view.on_download(move || this.start_download());
    let this = controller.clone();
    view.on_cancel_download(move || this.cancel_download());
    let this = controller.clone();
    view.on_play(move |id| {
        if let Err(error) = this.play_from_sheet(&id) {
            this.notice(&format!("{error:#}"), true);
        }
    });
    super::vibe_maker::bind(ui, controller);
    super::genres::bind(ui, controller);
}

impl Controller {
    /// The commands of the menus, ⌘K and the pages. False when it is another command.
    pub(super) fn vibe_command(
        &self,
        command: &str,
        ids: &[String],
        cursor: Option<&str>,
    ) -> Result<bool> {
        match command {
            "analyze-vibe" => {
                let cursor = cursor.filter(|_| ids.is_empty()).map(str::to_owned);
                let ids: Vec<_> = ids.iter().cloned().chain(cursor).collect();
                self.ask_vibes(&ids)?;
            }
            "analyze-vibe-all" => self.ask_vibes(&[])?,
            "vibe-filter" => {
                self.leave_tools();
                if let Some(ui) = self.ui() {
                    ui.global::<View>().set_menu_open(true);
                }
            }
            "vibe-download" => {
                if !self.vibes().model.installed() {
                    self.show_vibe_sheet("model");
                    self.start_download();
                }
            }
            "vibe-remove-download" => self.remove_vibe_model()?,
            "new-vibe" => self.open_vibe_maker(&[]),
            "new-vibe-selection" => {
                ensure!(!ids.is_empty(), "Select tracks first.");
                self.open_vibe_maker(ids);
            }
            "suggest-genres" => self.open_genres(),
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Asks which tracks. Without the model the sheet about it comes in place of the form, and
    /// the first offer is what follows.
    pub(in crate::desktop) fn ask_vibes(&self, ids: &[String]) -> Result<()> {
        let offers = {
            let state = self.state().borrow();
            let selected: Vec<_> = ids
                .iter()
                .filter_map(|id| state.catalog.track(id))
                .collect();
            // Every track is no answer to someone who chose some.
            ensure!(
                selected.is_empty() || selected.iter().any(|track| track["missing"] != true),
                "The audio file is missing. Relink it before analyzing its vibe."
            );
            offers(&selected, &state.catalog.tracks)
        };
        let Some((first, wanted)) = offers.0.first().cloned() else {
            ensure!(
                !self.state().borrow().catalog.tracks.is_empty(),
                "Import music first."
            );
            self.notice("Every track is analyzed already.", false);
            return Ok(());
        };
        if !self.vibes().model.installed() {
            return self.start_vibes(wanted);
        }
        let mut form = Form::new(
            FormKind::AnalyzeVibe(offers.clone()),
            "Analyze vibe",
            &system::words(ABOUT),
            "Analyze",
        );
        let labels: Vec<_> = offers.0.iter().map(|(label, _)| label.clone()).collect();
        if labels.len() > 1 {
            form.fields = vec![choice_field("Tracks", &first, labels)];
        } else {
            form.description = format!("{first}.\n\n{}", system::words(ABOUT));
        }
        self.show_form(form);
        Ok(())
    }

    pub(super) fn submit_vibes(&self, form: &Form, offers: &Offers) -> Result<()> {
        // A single offer needs no choice.
        let chosen = match offers.0.as_slice() {
            [only] => Some(only),
            all => all.iter().find(|(label, _)| label == form.value(0)),
        };
        let (_, wanted) = chosen.context("Choose the tracks to analyze.")?;
        ensure!(self.state().borrow().manual_analysis.is_none(), BUSY);
        self.dismiss_form();
        self.start_vibes(wanted.clone())
    }

    /// Listens to the tracks, after the model was fetched if it is missing.
    fn start_vibes(&self, wanted: Wanted) -> Result<()> {
        let vibes = self.vibes();
        if vibes.model.installed() && !vibes.downloading() {
            ensure!(self.state().borrow().manual_analysis.is_none(), BUSY);
            self.run_vibes(wanted);
            return Ok(());
        }
        {
            let mut waiting = vibes.waiting.borrow_mut();
            let waiting = waiting.get_or_insert_default();
            waiting.again |= wanted.again;
            for id in wanted.ids {
                if !waiting.ids.contains(&id) {
                    waiting.ids.push(id);
                }
            }
        }
        self.show_vibe_sheet("model");
        self.render_model();
        Ok(())
    }

    pub(super) fn start_vibes_for(&self, ids: Vec<String>) -> Result<()> {
        self.start_vibes(Wanted { ids, again: false })
    }

    /// One after the other on the analysis worker, with progress and Stop in Library activity.
    fn run_vibes(&self, wanted: Wanted) {
        let Wanted { ids, again } = wanted;
        let job = Arc::new(AnalysisProgress {
            total: ids.len(),
            done: AtomicUsize::new(0),
            cancel: AtomicBool::new(false),
            ended: Mutex::new(false),
            energy: false,
            vibe: true,
        });
        self.state().borrow_mut().manual_analysis = Some(Arc::clone(&job));
        self.vibes().seen.set((0, Instant::now()));
        self.show_estimating(true);
        self.set_analysis_status(&progress(&job));
        self.render_vibe_maker();
        let rehearsal = self.vibes().rehearsing();
        let action = if rehearsal {
            "rehearseVibes"
        } else {
            "analyzeVibes"
        };
        let this = self.clone();
        let running = Arc::clone(&job);
        let queued = self.analysis().submit(
            move |backend| {
                let (mut analyzed, mut failed, mut no_model) = (0, Vec::new(), false);
                let mut left = Vec::new();
                for (index, id) in ids.iter().enumerate() {
                    if running.cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    // The model stays loaded for the next track.
                    let result = backend.run(
                        action,
                        json!({"ids": [id], "again": again, "more": true, "pause": 40}),
                    );
                    let (status, reason) = match &result {
                        Ok(result) => {
                            let result = &result["results"][0];
                            (
                                string(result, "status"),
                                string(result, "reason").to_owned(),
                            )
                        }
                        Err(error) if error.is::<VibeModelMissing>() => {
                            no_model = true;
                            left = ids[index..].to_vec();
                            break;
                        }
                        Err(error) => ("failed", format!("{error:#}")),
                    };
                    match status {
                        "cancelled" => break,
                        "analyzed" | "fresh" => analyzed += 1,
                        _ => failed.push(json!({"id": id, "reason": reason})),
                    }
                    running.done.fetch_add(1, Ordering::Relaxed);
                }
                // Only now is the model let go. Without it there is nothing to let go.
                if !rehearsal && !no_model {
                    let _ = backend.run(action, json!({"ids": []}));
                }
                running.end();
                Ok(json!({"analyzed": analyzed, "failed": failed, "left": left}))
            },
            move |result| this.vibes_done(&job, again, result),
        );
        if let Err(error) = queued {
            self.state().borrow_mut().manual_analysis = None;
            self.show_estimating(false);
            self.notice(&format!("{error:#}"), true);
        }
    }

    fn vibes_done(&self, job: &AnalysisProgress, again: bool, result: Result<Value>) {
        self.state().borrow_mut().manual_analysis = None;
        self.show_estimating(false);
        let (message, trouble) = match &result {
            Ok(value) => {
                let failed = array(&value["failed"]);
                let mut state = self.state().borrow_mut();
                for entry in failed {
                    let id = string(entry, "id");
                    let name = state.catalog.track(id).map_or("Track", title);
                    let label = format!("{name} · Vibe: {}", string(entry, "reason"));
                    state.analysis_failures.push(AnalysisFailure {
                        id: id.to_owned(),
                        label,
                        reanalyze: Vec::new(),
                        missing_key: false,
                        phrases: false,
                        energy: false,
                        vibe: true,
                    });
                }
                let excess = state.analysis_failures.len().saturating_sub(50);
                state.analysis_failures.drain(..excess);
                let reasons: Vec<_> = failed.iter().map(|entry| string(entry, "reason")).collect();
                let analyzed = value["analyzed"].as_u64().unwrap_or_default() as usize;
                let stopped = job.done.load(Ordering::Relaxed) < job.total;
                (
                    outcome(analyzed, job.total, stopped, &reasons),
                    !failed.is_empty(),
                )
            }
            Err(error) => (format!("{error:#}"), true),
        };
        let left = result
            .as_ref()
            .map_or(&[][..], |value| array(&value["left"]));
        if left.is_empty() {
            self.set_analysis_status(&message);
            self.notice(&message, trouble);
        } else {
            // Someone deleted the file meanwhile.
            self.set_analysis_status("");
            let ids = left
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            if let Err(error) = self.start_vibes(Wanted { ids, again }) {
                self.notice(&format!("{error:#}"), true);
            }
        }
        self.refresh_again();
        self.render_vibe_maker();
    }

    /// Reads the table again for the results that came in, a batch at a time.
    pub(in crate::desktop) fn show_new_vibes(&self) {
        let done = match &self.state().borrow().manual_analysis {
            Some(job) if job.vibe => job.done.load(Ordering::Relaxed),
            _ => return,
        };
        let (seen, at) = self.vibes().seen.get();
        if done > seen && at.elapsed() >= SHOW_EVERY {
            self.vibes().seen.set((done, Instant::now()));
            self.refresh_again();
        }
    }

    pub(in crate::desktop) fn retry_vibe(&self, id: String) {
        if let Err(error) = self.start_vibes(Wanted {
            ids: vec![id],
            again: true,
        }) {
            self.notice(&format!("{error:#}"), true);
        }
    }

    /// The last of what `retry_analysis` started. Tracks of a retry that was stopped go back to
    /// the list.
    pub(in crate::desktop) fn retry_vibes(&self, stopped: bool) {
        if self.state().borrow().manual_analysis.is_some() {
            return;
        }
        let ids = self.vibes().retry.take();
        if ids.is_empty() {
            return;
        }
        if !stopped {
            if let Err(error) = self.start_vibes(Wanted { ids, again: true }) {
                self.notice(&format!("{error:#}"), true);
            }
            return;
        }
        let mut state = self.state().borrow_mut();
        for id in ids {
            let name = state.catalog.track(&id).map_or("Track", title);
            let label = format!("{name} · Vibe: stopped before it was tried again");
            state.analysis_failures.push(AnalysisFailure {
                id,
                label,
                reanalyze: Vec::new(),
                missing_key: false,
                phrases: false,
                energy: false,
                vibe: true,
            });
        }
        drop(state);
        self.publish_activity();
    }

    /// OpenLib closes: the track being listened to is given up, and the model let go.
    pub(in crate::desktop) fn end_vibes(&self) {
        let job = self
            .state()
            .borrow()
            .manual_analysis
            .clone()
            .filter(|job| job.vibe);
        if let Some(job) = job {
            job.cancel.store(true, Ordering::Relaxed);
            self.cancel_estimates(job);
            self.assets().finish();
            self.analysis().finish();
        }
    }

    // The model.

    fn start_download(&self) {
        let vibes = self.vibes();
        if vibes.downloading() || vibes.model.installed() {
            return;
        }
        if let Some(ui) = self.ui() {
            ui.global::<View>().set_model_error("".into());
        }
        let (got, stop) = (
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        let (model, rehearsal) = (Arc::clone(&vibes.model), vibes.rehearsing());
        let worker = {
            let (got, stop) = (Arc::clone(&got), Arc::clone(&stop));
            thread::Builder::new()
                .name("openlib-vibe-model".into())
                .spawn(move || fetch(&model, rehearsal, &stop, &got))
        };
        match worker {
            Ok(worker) => {
                vibes.download.replace(Some(Download { got, stop, worker }));
                self.publish_activity();
            }
            Err(error) => self.download_failed(&format!("The download could not start: {error}")),
        }
        self.render_model();
    }

    /// It stays there until its thread has ended, so that no second one can start meanwhile.
    fn cancel_download(&self) {
        let vibes = self.vibes();
        if let Some(download) = vibes.download.borrow().as_ref() {
            download.stop.store(true, Ordering::Relaxed);
        }
        self.render_model();
    }

    fn download_failed(&self, message: &str) {
        let Some(ui) = self.ui() else { return };
        ui.global::<View>().set_model_error(message.into());
        if ui.global::<View>().get_dialog() != "model" {
            self.notice(
                &format!("The vibe model was not downloaded. {message}"),
                true,
            );
        }
    }

    /// Part of every tick.
    pub(in crate::desktop) fn poll_vibes(&self) {
        let vibes = self.vibes();
        let ended = vibes
            .download
            .borrow()
            .as_ref()
            .map(|download| download.worker.is_finished());
        match ended {
            Some(false) => self.render_model(),
            Some(true) => self.download_ended(),
            None => {
                let free = self.state().borrow().manual_analysis.is_none();
                if free && vibes.waiting.borrow().is_some() && vibes.model.installed() {
                    let wanted = vibes.waiting.take().unwrap_or_default();
                    self.run_vibes(wanted);
                }
            }
        }
    }

    fn download_ended(&self) {
        let vibes = self.vibes();
        let Some(download) = vibes.download.take() else {
            return;
        };
        let stopped = download.stop.load(Ordering::Relaxed);
        let result = download.worker.join();
        let result =
            result.unwrap_or_else(|_| Err(anyhow::anyhow!("The download stopped unexpectedly.")));
        let open = self
            .ui()
            .is_some_and(|ui| ui.global::<View>().get_dialog() == "model");
        match result {
            Ok(true) => {
                // Cancelled too late to matter for the model, but not for what was to follow.
                if stopped {
                    vibes.waiting.take();
                }
                if vibes.waiting.borrow().is_none() {
                    self.notice("The vibe model is ready.", false);
                }
                if open {
                    self.close_vibe_sheet();
                }
                self.reload_vibe_page();
            }
            Ok(false) if stopped => {
                // What was to follow is asked for again with the button, while it is in view.
                if !open {
                    vibes.waiting.take();
                }
                self.notice("Download cancelled", false);
            }
            Ok(false) => self.download_failed("The download stopped unexpectedly."),
            Err(error) => {
                self.download_failed(&format!("{error:#}"));
                if !open {
                    vibes.waiting.take();
                }
            }
        }
        self.publish_activity();
        self.render_model();
    }

    fn remove_vibe_model(&self) -> Result<()> {
        ensure!(!self.vibes().downloading(), "Cancel the download first.");
        let listening = matches!(&self.state().borrow().manual_analysis, Some(job) if job.vibe);
        ensure!(
            !listening,
            "Wait until the vibe analysis has ended, or stop it."
        );
        self.vibes().model.remove()?;
        self.notice("Download removed. What was analyzed stays.", false);
        self.reload_vibe_page();
        Ok(())
    }

    fn render_model(&self) {
        let Some(ui) = self.ui() else { return };
        let vibes = self.vibes();
        let view = ui.global::<View>();
        let count = vibes
            .waiting
            .borrow()
            .as_ref()
            .map(|wanted| wanted.ids.len());
        view.set_purpose(
            count
                .map_or_else(String::new, |count| {
                    format!("Then it analyzes {}.", tracks(count))
                })
                .into(),
        );
        view.set_model_submit(
            if count.is_some() {
                "Download and analyze"
            } else {
                "Download"
            }
            .into(),
        );
        let download = vibes.download.borrow();
        view.set_downloading(download.is_some());
        if let Some(download) = download.as_ref() {
            let got = download.got.load(Ordering::Relaxed);
            view.set_share(got as f32 / SIZE as f32);
            let text = if download.stop.load(Ordering::Relaxed) {
                "Stopping…".into()
            } else if got >= SIZE {
                "Checking the download…".into()
            } else {
                format!("{} of {} MB", megabytes(got), megabytes(SIZE))
            };
            view.set_progress(text.into());
        }
    }

    // The sheets.

    pub(super) fn show_vibe_sheet(&self, sheet: &str) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        view.set_menu_open(false);
        if sheet == "model" && view.get_dialog() != "model" {
            view.set_model_error("".into());
        }
        view.set_dialog(sheet.into());
        self.render_model();
    }

    fn close_vibe_sheet(&self) {
        let Some(ui) = self.ui() else { return };
        if ui.global::<Workspace>().get_busy() {
            return;
        }
        let vibes = self.vibes();
        let view = ui.global::<View>();
        match view.get_dialog().as_str() {
            "model" => {
                if !vibes.downloading() && !vibes.model.installed() {
                    vibes.waiting.take();
                }
                // It was opened from the vibe that is being made.
                if vibes.maker.is_open() {
                    self.show_vibe_sheet("maker");
                    self.render_vibe_maker();
                    return;
                }
            }
            "maker" => vibes.maker.close(),
            "genres" => vibes.genres.close(),
            _ => return,
        }
        view.set_dialog("".into());
        ui.invoke_return_focus();
    }

    pub(super) fn end_vibe_sheet(&self) {
        self.close_vibe_sheet();
    }

    fn play_from_sheet(&self, id: &str) -> Result<()> {
        let Some(ui) = self.ui() else { return Ok(()) };
        let deck = ui.global::<Deck>();
        if deck.get_track_id() == id && !deck.get_auditioning() {
            deck.invoke_toggle();
            return Ok(());
        }
        self.mix_command(id, "play")
    }

    // Track details and the filter.

    pub(in crate::desktop) fn render_vibe(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let state = self.state().borrow();
        let track = state.cursor.as_ref().and_then(|id| state.catalog.track(id));
        let mut lines = track.map(words::lines).unwrap_or_default();
        let own = track.map(|track| words::own_of_track(track, &state.catalog.vibes));
        drop(state);
        let less = lines.split_off(lines.len().min(words::LESS_RELIABLE / 2));
        view.set_known(!lines.is_empty());
        view.set_lines(refill(view.get_lines(), lines));
        view.set_less_lines(refill(view.get_less_lines(), less));
        view.set_own(own.unwrap_or_default().into());
    }

    pub(in crate::desktop) fn render_vibe_filter(&self, state: &State) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let on = &state.filters.vibes;
        let cell = |id: &str, name: &str| VibeCell {
            id: id.into(),
            label: name.into(),
            on: on.iter().any(|chosen| chosen == id),
            partial: false,
        };
        let poles = words::POLES
            .iter()
            .map(|(id, name)| cell(id, name))
            .collect();
        let yours = state
            .catalog
            .vibes
            .iter()
            .map(|(id, name)| cell(id, name))
            .collect();
        view.set_any_known(state.catalog.heard);
        view.set_poles(refill(view.get_poles(), poles));
        view.set_yours(refill(view.get_yours(), yours));
        view.set_chosen(words::chosen(on, &state.catalog.vibes).into());
    }

    /// No track is on both sides, so the other pole of a pair goes off.
    fn choose_vibe(&self, id: &str) {
        let mut chosen = self.state().borrow().filters.vibes.clone();
        if let Some(index) = chosen.iter().position(|chosen| chosen == id) {
            chosen.remove(index);
        } else {
            let other = words::opposite(id);
            chosen.retain(|chosen| Some(chosen.as_str()) != other);
            chosen.push(id.to_owned());
        }
        self.filter_vibes(chosen);
    }

    fn filter_vibes(&self, vibes: Vec<String>) {
        self.state().borrow_mut().filters.vibes = vibes;
        self.render_tracks();
        if let Some(ui) = self.ui() {
            ui.invoke_reset_table();
        }
    }

    /// The page in Settings says whether the model is there.
    fn reload_vibe_page(&self) {
        if let Some(ui) = self.ui() {
            let pages = ui.global::<super::Workflows>();
            if pages.get_open() && pages.get_title() == "Vibes" && !pages.get_busy() {
                pages.invoke_show("vibes".into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(offers: &Offers) -> Vec<(&str, usize, bool)> {
        let offers = offers.0.iter();
        offers
            .map(|(label, wanted)| (label.as_str(), wanted.ids.len(), wanted.again))
            .collect()
    }

    #[test]
    fn only_what_there_is_to_analyze_is_offered() {
        let library = [
            json!({"id": "a", "vibes": null}),
            json!({"id": "b", "vibes": []}),
            json!({"id": "c"}),
            json!({"id": "gone", "missing": true}),
            json!({"id": "old", "archived": true}),
        ];
        let of = |ids: &[usize]| {
            let selected: Vec<_> = ids.iter().map(|&index| &library[index]).collect();
            offers(&selected, &library)
        };
        assert_eq!(
            labels(&of(&[])),
            [("Every track without a vibe (2)", 2, false)]
        );
        assert_eq!(
            labels(&of(&[0, 1, 3])),
            [
                ("Selected without a vibe (1)", 1, false),
                ("Selected, again (2)", 2, true),
                ("Every track without a vibe (2)", 2, false),
            ]
        );
        // The whole library is selected already.
        assert_eq!(labels(&of(&[0, 2])), [("Selected (2)", 2, false)]);
        assert!(offers(&[&library[3]], &library[3..]).0.is_empty());
    }

    #[test]
    fn the_end_message_counts_and_says_why() {
        assert_eq!(outcome(1, 1, false, &[]), "Vibe analyzed for 1 track");
        assert_eq!(
            outcome(2, 9, true, &["Silent.", "Silent."]),
            "Stopped. Vibe analyzed for 2 of 9 tracks. 2 could not be analyzed: Silent."
        );
        assert!(outcome(2, 4, false, &["A", "B"]).ends_with("Library activity says why"));
    }

    #[test]
    fn a_rehearsed_download_can_be_stopped_and_installs() {
        let folder = tempfile::tempdir().unwrap();
        let model = VibeModel::new(folder.path());
        let got = AtomicU64::new(0);
        assert!(!fetch(&model, true, &AtomicBool::new(true), &got).unwrap());
        assert!(!model.installed());
        assert!(fetch(&model, true, &AtomicBool::new(false), &got).unwrap());
        assert!(model.installed());
        assert_eq!(got.load(Ordering::Relaxed) / 1_000_000, 281);
    }
}
