//! Energy's part of the smoke test: real pointer and key events, checked against the library and
//! against the names VoiceOver reads.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::mpsc::Sender,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use slint::{
    ComponentHandle, LogicalPosition, Model, SharedString,
    platform::{Key, PointerEventButton, WindowEvent},
};

use super::super::{
    Energy as EnergyView, TableLayout, Workflows,
    focus::{find, voice},
    workspace::AnalysisFailure,
};
use super::set_steps::{hold, through};
use super::{Controller, MainWindow, Workspace, array, keys::send, string};

type Act = Box<dyn Fn(&Stage) -> Result<()>>;
type Check = Box<dyn Fn(&Stage) -> bool>;
/// Columns left of Energy that are out of the way while it is tested.
const WIDE_COLUMNS: [&str; 5] = ["waveform", "rating", "genre", "duration", "audioSpecs"];

type Step = (&'static str, Act, Check);

struct Stage {
    controller: Controller,
    ui: slint::Weak<MainWindow>,
    backend: openlib::Backend,
    /// The track that Track details is about.
    track: RefCell<String>,
    /// A number to compare with in a later step.
    kept: Cell<i32>,
}

pub(super) struct EnergySteps {
    stage: Stage,
    steps: Vec<Step>,
    at: usize,
    since: Cell<Option<Instant>>,
}

impl EnergySteps {
    pub(super) fn new(controller: Controller, ui: &MainWindow, backend: openlib::Backend) -> Self {
        let mut steps = details();
        steps.extend(menus());
        steps.extend(estimates());
        steps.extend(edits_at_once());
        steps.extend(jobs_at_once());
        steps.extend(table());
        steps.extend(forms());
        steps.extend(scale());
        Self {
            stage: Stage {
                controller,
                ui: ui.as_weak(),
                backend,
                track: RefCell::default(),
                kept: Cell::default(),
            },
            steps,
            at: 0,
            since: Cell::new(None),
        }
    }

    /// Whether every step has passed.
    pub(super) fn tick(&mut self) -> Result<bool> {
        let Some((name, act, check)) = self.steps.get(self.at) else {
            return Ok(true);
        };
        let stage = &self.stage;
        let Some(since) = self.since.get() else {
            self.since.set(Some(Instant::now()));
            act(stage).with_context(|| format!("Energy: {name}"))?;
            return Ok(false);
        };
        if check(stage) {
            self.at += 1;
            self.since.set(None);
            return Ok(false);
        }
        // Estimates take a while in a debug build on a busy computer.
        let estimating = stage.view(|view| view.get_manual_analysis());
        let late = since.elapsed() >= Duration::from_secs(if estimating { 40 } else { 10 });
        if late {
            stage.picture("OPENLIB_SMOKE_FAILURE_SCREENSHOT")?;
        }
        let ui = stage.ui();
        let energy = ui.global::<EnergyView>();
        ensure!(
            !late,
            "Energy: {name}: did not happen. Message “{}”, form “{}” with “{}”, details {} ~{} “{}”, rows {:?}, page “{}”, keyboard on {:?}.",
            stage.notice(),
            stage.view(|view| view.get_form_title()),
            stage.view(|view| view.get_form_error()),
            energy.get_level(),
            energy.get_estimate(),
            energy.get_origin(),
            stage.energies(),
            ui.global::<Workflows>().get_status(),
            voice(&ui),
        );
        Ok(false)
    }
}

impl Stage {
    fn ui(&self) -> MainWindow {
        self.ui.unwrap()
    }

    fn view<T>(&self, read: impl FnOnce(&Workspace) -> T) -> T {
        read(&self.ui().global::<Workspace>())
    }

    fn energy<T>(&self, read: impl FnOnce(&EnergyView) -> T) -> T {
        read(&self.ui().global::<EnergyView>())
    }

    fn command(&self, command: &str) {
        self.view(|view| view.invoke_command(command.into()));
    }

    fn notice(&self) -> String {
        self.view(|view| view.get_notice()).into()
    }

    fn idle(&self) -> bool {
        self.view(|view| !view.get_busy() && !view.get_manual_analysis())
    }

    fn form(&self) -> String {
        self.view(|view| view.get_form_title()).into()
    }

    /// The energy column from top to bottom.
    fn energies(&self) -> Vec<String> {
        self.view(|view| {
            view.get_tracks()
                .iter()
                .map(|row| row.energy.into())
                .collect()
        })
    }

    /// The track in Track details as the library has it.
    fn saved(&self) -> Value {
        self.backend
            .run("getTrack", json!({"id": *self.track.borrow()}))
            .unwrap_or_default()
    }

    /// The track in a row of the table.
    fn row(&self, index: usize) -> String {
        let row = self.view(|view| view.get_tracks()).row_data(index);
        row.unwrap_or_default().id.into()
    }

    fn undo_step(&self) -> Result<i32> {
        let step = self.backend.run("libraryStep", json!({}))?;
        Ok(step.as_i64().context("No step.")? as i32)
    }

    /// Puts failures in Library activity, of energy where it is true.
    fn fail(&self, energy: &[bool]) {
        let failures = energy
            .iter()
            .enumerate()
            .map(|(index, &energy)| AnalysisFailure {
                id: self.row(index),
                label: format!("Failure {index}"),
                reanalyze: Vec::new(),
                missing_key: false,
                phrases: false,
                energy,
                vibe: false,
            });
        self.controller.state().borrow_mut().analysis_failures = failures.collect();
    }

    fn failures(&self) -> Vec<bool> {
        let state = self.controller.state().borrow();
        let failures = state.analysis_failures.iter();
        failures.map(|failure| failure.energy).collect()
    }

    fn all(&self) -> Vec<Value> {
        let state = self.backend.run("workspaceState", json!({}));
        array(&state.unwrap_or_default()["tracks"]).to_vec()
    }

    /// Estimates need 24 seconds of sound and most demo files are shorter. This plays all but the
    /// last two in the table twice, so that two of them still cannot be estimated.
    fn lengthen_demo(&self) -> Result<()> {
        let paths: Vec<String> = {
            let state = self.controller.state().borrow();
            let tracks = state.visible.iter().rev().skip(2);
            tracks
                .filter_map(|id| state.catalog.track(id))
                .map(|track| string(track, "path").to_owned())
                .collect()
        };
        for path in paths {
            let file = std::fs::read(&path)?;
            ensure!(
                path.contains("demo-audio-v1") && file.len() > 44 && &file[36..40] == b"data",
                "{path} is not a demo file."
            );
            let sound = &file[44..];
            let size = u32::try_from(sound.len() * 2)?;
            let mut longer = file[..44].to_vec();
            longer[4..8].copy_from_slice(&(size + 36).to_le_bytes());
            longer[40..44].copy_from_slice(&size.to_le_bytes());
            longer.extend_from_slice(sound);
            longer.extend_from_slice(sound);
            std::fs::write(&path, longer)?;
        }
        Ok(())
    }

    fn press(&self, key: impl Into<SharedString>) -> Result<()> {
        send(&self.ui(), &[], &key.into())
    }

    /// Brings a later field of a form into view for a picture.
    fn tabs(&self, count: usize) -> Result<()> {
        (0..count).try_for_each(|_| self.press(Key::Tab))
    }

    /// Presses the key until VoiceOver would read this name.
    fn reach(&self, key: Key, name: &str) -> Result<()> {
        for _ in 0..30 {
            if voice(&self.ui()).label == name {
                return Ok(());
            }
            self.press(key)?;
        }
        anyhow::bail!("The keys never came to “{name}”.")
    }

    /// Clicks the control whose name starts like this, at a part of its width.
    fn click(&self, name: &str, part: f32) -> Result<()> {
        let ui = self.ui();
        let (_, [left, top, width, height]) =
            find(&ui, name).with_context(|| format!("Nothing is called “{name}”."))?;
        let position = LogicalPosition::new(left + width * part, top + height * 0.5);
        let button = PointerEventButton::Left;
        for event in [
            WindowEvent::PointerMoved { position },
            WindowEvent::PointerPressed { position, button },
            WindowEvent::PointerReleased { position, button },
        ] {
            ui.window().dispatch_event_with_result(event)?;
        }
        Ok(())
    }

    fn set_field(&self, label: &str, value: &str) -> Result<()> {
        let index = self
            .view(|view| view.get_form_fields())
            .iter()
            .position(|field| field.label == label)
            .with_context(|| format!("The form has no “{label}”."))?;
        self.view(|view| view.invoke_change_form(index as i32, value.into()));
        Ok(())
    }

    fn submit(&self) {
        self.view(|view| view.invoke_submit_form());
    }

    fn select_first(&self, count: i32) {
        self.view(|view| {
            view.invoke_select(0, false, false);
            view.invoke_select(count - 1, true, false);
        });
    }

    fn open_menu(&self) {
        self.view(|view| view.invoke_open_context_menu("track".into(), "".into(), 0, 300.0, 200.0));
    }

    fn picture(&self, variable: &str) -> Result<()> {
        if let Some(path) = std::env::var_os(variable) {
            let pixels = self.ui().window().take_snapshot()?;
            image::save_buffer(
                path,
                pixels.as_bytes(),
                pixels.width(),
                pixels.height(),
                image::ColorType::Rgba8,
            )?;
        }
        Ok(())
    }
}

fn step(
    name: &'static str,
    act: impl Fn(&Stage) -> Result<()> + 'static,
    check: impl Fn(&Stage) -> bool + 'static,
) -> Step {
    (name, Box::new(act), Box::new(check))
}

fn details() -> Vec<Step> {
    vec![
        step(
            "Track details of a track without energy",
            |stage| {
                stage.command("clear-filters");
                stage.view(|view| view.invoke_navigate("library".into()));
                stage.lengthen_demo()?;
                stage.view(|view| view.invoke_select(0, false, false));
                stage.command("inspect");
                let id = stage.view(|view| view.get_inspector_id());
                stage.track.replace(id.into());
                Ok(())
            },
            |stage| {
                stage.energy(|energy| energy.get_origin()) == "Not set"
                    && find(&stage.ui(), "Energy, not set").is_some()
            },
        ),
        step(
            "a click on a step sets it",
            |stage| stage.click("Energy, not set", 0.65),
            |stage| {
                stage.energy(|energy| energy.get_origin()) == "Set by you"
                    && stage.saved()["energyManual"] == 7
                    && voice(&stage.ui()).role == "slider"
            },
        ),
        step(
            "arrows change it, one save each",
            |stage| {
                stage.press(Key::RightArrow)?;
                stage.press(Key::UpArrow)?;
                stage.press(Key::LeftArrow)
            },
            |stage| {
                stage.energy(|energy| energy.get_level()) == 8 && stage.saved()["energyManual"] == 8
            },
        ),
        step(
            "Delete clears it",
            |stage| stage.press(Key::Delete),
            |stage| {
                stage.energy(|energy| energy.get_level()) == 0
                    && stage.saved()["energyManual"].is_null()
                    && find(&stage.ui(), "Estimate energy…").is_some()
            },
        ),
        step(
            "Estimate asks first",
            |stage| stage.click("Estimate energy…", 0.5),
            |stage| {
                stage.form() == "Estimate energy"
                    && stage
                        .view(|view| view.get_form_description())
                        .contains("they can be wrong")
                    && stage.view(|view| view.get_form_fields()).row_count() == 0
            },
        ),
        step(
            "and shows the estimate as one",
            |stage| {
                stage.picture("OPENLIB_SMOKE_ENERGY_ESTIMATE_SCREENSHOT")?;
                stage.submit();
                Ok(())
            },
            |stage| {
                stage.idle()
                    && stage.notice() == "Energy estimated for 1 track"
                    && stage.energy(|energy| energy.get_origin()) == "Estimated"
                    && find(&stage.ui(), "Estimated energy").is_some()
                    && stage.energies().iter().any(|text| text.starts_with('~'))
            },
        ),
        step(
            "Return agrees with the estimate",
            |stage| {
                stage.kept.set(stage.energy(|energy| energy.get_estimate()));
                stage.picture("OPENLIB_SMOKE_ENERGY_ESTIMATED_SCREENSHOT")?;
                stage.reach(Key::Tab, "Estimated energy")?;
                stage.press(Key::Return)
            },
            |stage| {
                let level = stage.kept.get();
                stage.saved()["energyManual"] == level
                    && stage.energy(|energy| energy.get_origin())
                        == format!("Set by you · estimated {level}")
            },
        ),
        step(
            "it can be a reference",
            |stage| {
                // Tab also scrolls it into view in a low window.
                stage.reach(Key::Tab, "Use as a reference")?;
                stage.press(" ")
            },
            |stage| {
                stage.saved()["energyReference"] == true
                    && stage.energy(|energy| energy.get_reference())
            },
        ),
        step(
            "Use estimate clears both",
            |stage| {
                stage.picture("OPENLIB_SMOKE_ENERGY_DETAILS_SCREENSHOT")?;
                stage.click("Use estimated energy", 0.5)
            },
            |stage| {
                let saved = stage.saved();
                saved["energyManual"].is_null()
                    && saved["energyReference"].is_null()
                    && saved["energySource"] == "estimate"
                    && !stage.energy(|energy| energy.get_reference())
                    && stage.energy(|energy| energy.get_origin()) == "Estimated"
            },
        ),
        step(
            "Clear takes an estimate too",
            |stage| stage.click("Clear energy", 0.5),
            |stage| {
                let saved = stage.saved();
                saved["energyLevel"].is_null()
                    && saved["energyEstimate"].is_null()
                    && stage.energy(|energy| energy.get_origin()) == "Not set"
                    && stage.notice().starts_with("Energy cleared on “")
                    && find(&stage.ui(), "Clear energy").is_none()
            },
        ),
        step(
            "and undo brings it back",
            |stage| {
                stage.command("undo");
                Ok(())
            },
            |stage| {
                stage.idle()
                    && stage.energy(|energy| energy.get_origin()) == "Estimated"
                    && stage.saved()["energySource"] == "estimate"
            },
        ),
        step(
            "Track details scroll to their last button",
            |stage| {
                let (_, [left, top, width, height]) =
                    find(&stage.ui(), "Find matches").context("No Track details.")?;
                let position = LogicalPosition::new(left + width / 2.0, top + height / 2.0);
                stage
                    .ui()
                    .window()
                    .dispatch_event_with_result(WindowEvent::PointerScrolled {
                        position,
                        delta_x: 0.0,
                        delta_y: -4000.0,
                    })?;
                Ok(())
            },
            |stage| {
                // The panel ends a little above the window. A button cut off there is as good
                // as gone.
                let ui = stage.ui();
                let window = ui.window();
                let height = window.size().height as f32 / window.scale_factor();
                find(&ui, "Copy path")
                    .is_some_and(|(_, [_, top, _, button])| top + button <= height - 20.0)
            },
        ),
    ]
}

fn menus() -> Vec<Step> {
    vec![
        step(
            "the track menu with the keyboard",
            |stage| {
                stage.command("panel:dismiss");
                stage.select_first(4);
                stage.open_menu();
                Ok(())
            },
            |stage| stage.view(|view| view.get_menu_open() && view.get_menu_title() == "4 tracks"),
        ),
        step(
            "7 in the Energy submenu",
            |stage| {
                stage.reach(Key::DownArrow, "Energy")?;
                stage.press(Key::RightArrow)?;
                ensure!(
                    stage
                        .view(|view| view.get_menu_sub_items())
                        .iter()
                        .all(|item| !item.checked),
                    "Something is checked before anything is set."
                );
                stage.reach(Key::DownArrow, "7")?;
                stage.press(Key::Return)
            },
            |stage| {
                stage.notice() == "Energy 7 on 4 tracks"
                    && stage.view(|view| view.get_notice_action()) == "Undo"
                    && stage.energies()[..4] == ["7", "7", "7", "7"]
            },
        ),
        step(
            "the menu checks the shared value",
            |stage| {
                stage.open_menu();
                stage.reach(Key::DownArrow, "Energy")?;
                stage.press(Key::RightArrow)?;
                stage.reach(Key::DownArrow, "7")
            },
            |stage| {
                let items = stage.view(|view| view.get_menu_sub_items());
                let checked: Vec<_> = items.iter().filter(|item| item.checked).collect();
                checked.len() == 1 && checked[0].label == "7"
            },
        ),
        step(
            "the File submenu still has its own rows",
            |stage| {
                stage.picture("OPENLIB_SMOKE_ENERGY_MENU_SCREENSHOT")?;
                stage.press(Key::LeftArrow)?;
                stage.reach(Key::DownArrow, "Files")?;
                stage.press(Key::RightArrow)
            },
            |stage| {
                let items = stage.view(|view| view.get_menu_sub_items());
                items.iter().any(|item| item.action == "copy-titles")
                    && items.iter().all(|item| !item.checkable)
            },
        ),
        step(
            "the message's Undo takes it back in one step",
            |stage| {
                stage.press(Key::Escape)?;
                stage.click("Undo, Energy", 0.5)
            },
            |stage| {
                stage.idle()
                    && stage.notice() == "Library change undone"
                    && !stage.energies().contains(&"7".to_owned())
            },
        ),
        step(
            "⌘K sets it too",
            |stage| {
                stage.command("commands");
                stage.view(|view| {
                    view.set_command_query("set energy to 5".into());
                    view.invoke_filter_commands("set energy to 5".into());
                    view.invoke_choose_command(0);
                });
                Ok(())
            },
            |stage| {
                stage.notice() == "Energy 5 on 4 tracks"
                    && stage.energies()[..4] == ["5", "5", "5", "5"]
            },
        ),
        step(
            "Undo refuses after another edit",
            |stage| {
                let first = stage.view(|view| view.get_tracks()).row_data(0);
                let id = first.unwrap_or_default().id;
                stage.backend.run(
                    "updateTrack",
                    json!({"id": id.as_str(), "changes": {"energyManual": 3}}),
                )?;
                stage.click("Undo, Energy", 0.5)
            },
            |stage| stage.idle() && stage.notice().contains("changed since"),
        ),
    ]
}

fn estimates() -> Vec<Step> {
    vec![
        step(
            "estimating several, some a second time",
            |stage| {
                stage.controller.refresh();
                stage.command("select-all");
                stage.command("energy-estimate");
                Ok(())
            },
            |stage| {
                stage.view(|view| view.get_form_fields()).row_count() == 1
                    && find(&stage.ui(), "Estimate again").is_some()
            },
        ),
        step(
            "Stop in Library activity",
            |stage| {
                stage.picture("OPENLIB_SMOKE_ENERGY_AGAIN_SCREENSHOT")?;
                stage.set_field("Estimate again", "true")?;
                stage.submit();
                stage.view(|view| view.set_activity_open(true));
                stage.command("stop-analysis");
                Ok(())
            },
            |stage| stage.idle() && stage.notice().starts_with("Stopped. Energy estimated for"),
        ),
        step(
            "estimates fill the table and the message says what is missing",
            |stage| {
                stage.command("energy-estimate");
                stage.submit();
                stage.picture("OPENLIB_SMOKE_ENERGY_ACTIVITY_SCREENSHOT")
            },
            |stage| {
                stage.idle()
                    && stage.notice().contains("could not be estimated")
                    && stage.view(|view| view.get_activity_failures()).row_count() > 0
                    && stage.energies().iter().filter(|text| text.starts_with('~')).count() > 1
                    // Values set by hand are kept.
                    && stage.energies()[..4] == ["3", "5", "5", "5"]
            },
        ),
    ]
}

/// Commands that come before the table has read the edit before them.
fn edits_at_once() -> Vec<Step> {
    vec![
        step(
            "a change back before the table knows of it",
            |stage| {
                stage.view(|view| view.set_activity_open(false));
                stage.select_first(1);
                stage.track.replace(stage.row(0));
                stage.kept.set(stage.undo_step()?);
                stage.energy(|energy| energy.invoke_set(7));
                stage.open_menu();
                let menu = stage.view(|view| view.get_menu_items());
                let row = menu.iter().position(|item| item.action == "energy-menu");
                let row = row.context("No Energy submenu.")? as i32;
                stage.view(|view| view.invoke_open_sub_menu(row));
                let items = stage.view(|view| view.get_menu_sub_items());
                ensure!(
                    items.iter().all(|item| item.checked == (item.label == "7")),
                    "The menu does not check the edit on its way."
                );
                stage.view(|view| view.invoke_close_menu());
                stage.command("energy:3");
                ensure!(
                    stage.energy(|energy| energy.get_level()) == 3,
                    "Track details still show the older edit."
                );
                Ok(())
            },
            |stage| {
                stage
                    .undo_step()
                    .is_ok_and(|now| now == stage.kept.get() + 2)
                    && stage.saved()["energyManual"] == 3
                    && stage.notice().starts_with("Energy 3 on “")
                    && stage.energies()[0] == "3"
            },
        ),
        step(
            "and with another track",
            |stage| {
                stage.select_first(2);
                stage.kept.set(stage.undo_step()?);
                stage.energy(|energy| energy.invoke_set(8));
                stage.command("energy:5");
                Ok(())
            },
            |stage| {
                stage
                    .undo_step()
                    .is_ok_and(|now| now == stage.kept.get() + 2)
                    && stage.notice() == "Energy 5 on 2 tracks"
                    && stage.energies()[..2] == ["5", "5"]
            },
        ),
        step(
            "Use estimates drops only the set values",
            |stage| {
                stage.select_first(6);
                stage.command("energy:estimates");
                Ok(())
            },
            |stage| {
                stage.notice() == "Using the estimate on 4 tracks"
                    && stage.energies()[..4]
                        .iter()
                        .all(|text| text.starts_with('~'))
            },
        ),
        step(
            "and undo brings those back",
            |stage| {
                stage.command("undo");
                Ok(())
            },
            |stage| stage.idle() && stage.energies()[..4] == ["5", "5", "5", "5"],
        ),
        step(
            "Clear leaves no energy and counts",
            |stage| {
                stage.select_first(6);
                stage.command("energy:clear");
                Ok(())
            },
            |stage| {
                stage.notice() == "Energy cleared on 6 tracks"
                    && stage.energies()[..6]
                        .iter()
                        .all(|text| !text.contains(|c: char| c.is_ascii_digit()))
            },
        ),
        step(
            "and says when there is nothing",
            |stage| {
                stage.command("energy:clear");
                Ok(())
            },
            |stage| {
                stage.notice() == "There is no energy to clear."
                    && stage.view(|view| view.get_notice_action()).is_empty()
            },
        ),
        step(
            "the values come back with their estimates",
            |stage| {
                stage.command("undo");
                Ok(())
            },
            |stage| {
                stage.idle()
                    && stage.energies()[..4] == ["5", "5", "5", "5"]
                    && !stage.saved()["energyEstimate"].is_null()
            },
        ),
        step(
            "as they were",
            |stage| {
                stage.select_first(1);
                stage.command("energy:3");
                Ok(())
            },
            |stage| stage.energies()[..4] == ["3", "5", "5", "5"],
        ),
    ]
}

/// Jobs, stops and retries that meet.
fn jobs_at_once() -> Vec<Step> {
    let gate: Rc<RefCell<Option<Sender<()>>>> = Rc::default();
    let (held, release) = (gate.clone(), gate);
    let done: Rc<RefCell<Rc<Cell<bool>>>> = Rc::default();
    let asked = done.clone();
    vec![
        step(
            "a job is stopped, and the stop is late",
            move |stage| {
                held.replace(Some(hold(stage.controller.assets())?));
                stage.controller.run_estimates(vec![stage.row(0)], true);
                stage.command("stop-analysis");
                Ok(())
            },
            |stage| stage.idle(),
        ),
        step(
            "the next job does not hear of it",
            |stage| {
                let ids = (0..4).map(|index| stage.row(index)).collect();
                stage.controller.run_estimates(ids, true);
                Ok(())
            },
            move |stage| {
                release.take();
                stage.idle() && stage.notice() == "Energy estimated for 4 tracks"
            },
        ),
        step(
            "Retry keeps an entry it cannot start",
            |stage| {
                stage.fail(&[true, false]);
                stage.controller.run_estimates(vec![stage.row(0)], true);
                for start in [
                    &(|| stage.controller.retry_failure(0)) as &dyn Fn(),
                    &|| stage.controller.retry_failure(1),
                    &|| stage.controller.retry_analysis(),
                ] {
                    stage.view(|view| view.invoke_dismiss_notice());
                    start();
                    ensure!(
                        stage.failures() == [true, false]
                            && stage.notice().starts_with("Wait for the analysis"),
                        "The entries are {:?} after “{}”.",
                        stage.failures(),
                        stage.notice()
                    );
                }
                Ok(())
            },
            |stage| stage.idle(),
        ),
        step(
            "Retry all estimates after the analysis",
            |stage| {
                stage.controller.retry_analysis();
                ensure!(stage.failures().is_empty(), "They are still listed.");
                Ok(())
            },
            |stage| {
                stage.idle()
                    && stage.failures().is_empty()
                    && stage.notice() == "Energy estimated for 1 track"
            },
        ),
        step(
            "a stopped analysis gives the estimates back",
            |stage| {
                stage.fail(&[true, false]);
                stage.controller.retry_analysis();
                stage.command("stop-analysis");
                Ok(())
            },
            |stage| stage.idle() && stage.failures() == [true],
        ),
        step(
            "one more look at the library after one on its way",
            |stage| {
                let mut state = stage.controller.state().borrow_mut();
                state.analysis_failures.clear();
                // Analysis in the background would read the library too.
                state.analysis_paused = true;
                stage.kept.set(state.revision as i32);
                drop(state);
                stage.controller.refresh();
                stage.controller.refresh_again();
                stage.controller.refresh_again();
                Ok(())
            },
            |stage| stage.controller.state().borrow().revision as i32 >= stage.kept.get() + 2,
        ),
        step(
            "and no third",
            move |stage| {
                asked.replace(through(stage.controller.jobs())?);
                Ok(())
            },
            move |stage| {
                done.borrow().get()
                    && stage.controller.state().borrow().revision as i32 == stage.kept.get() + 2
            },
        ),
        step(
            "analysis in the background goes on",
            |stage| {
                stage.controller.state().borrow_mut().analysis_paused = false;
                Ok(())
            },
            |_| true,
        ),
    ]
}

fn table() -> Vec<Step> {
    vec![
        step(
            "the Energy column",
            |stage| {
                stage.view(|view| view.set_activity_open(false));
                let ui = stage.ui();
                let layout = ui.global::<TableLayout>();
                ensure!(
                    !layout
                        .get_columns()
                        .iter()
                        .any(|column| column.id == "energyLevel"),
                    "The column shows before it is chosen."
                );
                layout.invoke_open_editor();
                layout.invoke_set_visible("energyLevel".into(), true);
                // Brings it into view in a narrow window too.
                for wide in WIDE_COLUMNS {
                    layout.invoke_set_visible(wide.into(), false);
                }
                layout.invoke_apply_editor();
                Ok(())
            },
            |stage| find(&stage.ui(), "Sort by Energy").is_some(),
        ),
        step(
            "sorts from low to high, unknown last",
            |stage| stage.click("Sort by Energy", 0.4),
            |stage| sorted(stage, false),
        ),
        step(
            "and from high to low, unknown still last",
            |stage| {
                stage.view(|view| view.invoke_sort("energyLevel".into()));
                Ok(())
            },
            |stage| sorted(stage, true),
        ),
        step(
            "rows say an estimate is one",
            |stage| {
                stage.picture("OPENLIB_SMOKE_ENERGY_TABLE_SCREENSHOT")?;
                let guess = stage
                    .view(|view| view.get_tracks())
                    .iter()
                    .position(|row| row.energy_estimated);
                let index = guess.context("No row has an estimate.")? as i32;
                stage.view(|view| view.invoke_select(index, false, false));
                stage.ui().invoke_focus_table();
                Ok(())
            },
            |stage| voice(&stage.ui()).label.contains(", estimated energy "),
        ),
        step(
            "Space still plays from the energy steps",
            |stage| {
                stage.command("inspect");
                stage.click("Estimated energy", 0.05)?;
                stage.press(Key::Backspace)?;
                let playing = stage.ui().global::<super::Deck>().get_playing();
                stage.kept.set(playing.into());
                stage.press(" ")
            },
            |stage| {
                let playing = stage.ui().global::<super::Deck>().get_playing();
                i32::from(playing) != stage.kept.get()
            },
        ),
        step(
            "and pauses again",
            |stage| stage.press(" "),
            |stage| i32::from(stage.ui().global::<super::Deck>().get_playing()) == stage.kept.get(),
        ),
    ]
}

fn sorted(stage: &Stage, descending: bool) -> bool {
    let rows: Vec<_> = stage.view(|view| view.get_tracks()).iter().collect();
    let known: Vec<_> = rows
        .iter()
        .map(|row| row.energy_level)
        .take_while(|level| *level > 0)
        .collect();
    stage.view(|view| view.get_sort_field() == "energyLevel" && view.get_sort_descending())
        == descending
        && known.len() > 4
        && known.len() < rows.len()
        && rows[known.len()..].iter().all(|row| row.energy_level == 0)
        && known.windows(2).all(|pair| {
            if descending {
                pair[0] >= pair[1]
            } else {
                pair[0] <= pair[1]
            }
        })
}

fn forms() -> Vec<Step> {
    vec![
        step(
            "a wrong filter is refused",
            |stage| {
                stage.command("panel:dismiss");
                stage.command("filters");
                stage.set_field("Energy from", "11")?;
                stage.submit();
                Ok(())
            },
            |stage| {
                stage
                    .view(|view| view.get_form_error())
                    .contains("from 1 to 10")
            },
        ),
        step(
            "a range filters the table",
            |stage| {
                stage.set_field("Energy from", "4")?;
                stage.set_field("Energy to", "6")?;
                stage.tabs(7)?;
                stage.picture("OPENLIB_SMOKE_ENERGY_FILTER_SCREENSHOT")?;
                stage.submit();
                Ok(())
            },
            |stage| {
                let rows = stage.view(|view| view.get_tracks());
                stage.view(|view| view.get_active_filter_count()) == 2
                    && rows.row_count() >= 3
                    && rows.iter().all(|row| (4..=6).contains(&row.energy_level))
            },
        ),
        step(
            "it becomes rules of a smart playlist",
            |stage| {
                stage.command("smart-from-filter");
                Ok(())
            },
            |stage| {
                let fields: Vec<_> = stage.view(|view| view.get_form_fields()).iter().collect();
                let values: Vec<_> = fields
                    .iter()
                    .skip(5)
                    .map(|field| field.value.as_str())
                    .collect();
                values == ["Energy", "At least", "4", "Energy", "At most", "6"]
                    && fields[6].options.iter().all(|name| name != "Contains")
            },
        ),
        step(
            "another field brings its comparisons, and back",
            |stage| {
                stage.tabs(7)?;
                stage.picture("OPENLIB_SMOKE_ENERGY_RULES_SCREENSHOT")?;
                stage.view(|view| {
                    view.invoke_change_form(5, "Title".into());
                    view.invoke_change_form(6, "Contains".into());
                });
                let fields = stage.view(|view| view.get_form_fields());
                let title = fields.row_data(6).unwrap_or_default();
                ensure!(
                    title.options.iter().any(|name| name == "Contains"),
                    "Title has no “Contains”."
                );
                stage.view(|view| view.invoke_change_form(5, "Energy".into()));
                stage.view(|view| view.invoke_change_form(0, "Middle".into()));
                Ok(())
            },
            |stage| {
                let fields = stage.view(|view| view.get_form_fields());
                fields.row_data(6).unwrap_or_default().value == "At least"
            },
        ),
        step(
            "the smart playlist has the same tracks",
            |stage| {
                stage
                    .kept
                    .set(stage.view(|view| view.get_tracks()).row_count() as i32);
                stage.command("clear-filters");
                stage.submit();
                Ok(())
            },
            |stage| {
                stage.idle()
                    && stage.view(|view| view.get_heading()) == "Middle"
                    && stage.view(|view| view.get_tracks()).row_count() as i32 == stage.kept.get()
            },
        ),
        step(
            "tracks without energy can be found",
            |stage| {
                stage.view(|view| view.invoke_navigate("library".into()));
                stage.command("filters");
                stage.set_field("Missing metadata", "Energy")?;
                stage.submit();
                Ok(())
            },
            |stage| {
                let energies = stage.energies();
                !energies.is_empty() && energies.iter().all(String::is_empty)
            },
        ),
        step(
            "the bulk edit form",
            |stage| {
                stage.command("clear-filters");
                stage.select_first(2);
                stage.command("bulk-edit");
                stage.set_field("Energy", "9")
            },
            |stage| stage.form() == "Edit track metadata",
        ),
        step(
            "sets energy and leaves the rest",
            |stage| {
                stage.submit();
                Ok(())
            },
            |stage| {
                stage.idle()
                    && stage.form().is_empty()
                    && stage
                        .energies()
                        .iter()
                        .filter(|text| text.as_str() == "9")
                        .count()
                        == 2
            },
        ),
        step(
            "Copy energy says what would change",
            |stage| {
                stage.command("select-all");
                stage.command("energy-copy");
                Ok(())
            },
            |stage| {
                stage.form() == "Copy energy to stars or comment"
                    && stage
                        .view(|view| view.get_form_description())
                        .contains("would get new stars")
            },
        ),
        step(
            "the text follows the choice",
            |stage| {
                stage.picture("OPENLIB_SMOKE_ENERGY_COPY_SCREENSHOT")?;
                stage.set_field("Copy to", super::energy::COMMENT)
            },
            |stage| {
                stage
                    .view(|view| view.get_form_description())
                    .contains("would get a new comment")
            },
        ),
        step(
            "a value that changed since then is asked about again",
            |stage| {
                let all = stage.all();
                let five = all.iter().find(|track| track["energyManual"] == 5);
                let id = &five.context("No track is at 5.")?["id"];
                stage.backend.run(
                    "updateTrack",
                    json!({"id": id, "changes": {"energyManual": 6}}),
                )?;
                stage.submit();
                Ok(())
            },
            |stage| {
                stage.idle()
                    && stage.form() == "Copy energy to stars or comment"
                    && stage
                        .view(|view| view.get_form_error())
                        .contains("changed since this was opened")
                    && stage
                        .view(|view| view.get_form_description())
                        .contains("would get a new comment")
                    && !stage
                        .all()
                        .iter()
                        .any(|track| string(track, "comment").starts_with("E0"))
            },
        ),
        step(
            "the comments get the code",
            |stage| {
                stage.submit();
                Ok(())
            },
            |stage| {
                stage
                    .notice()
                    .starts_with("Energy copied to the comment of")
                    && stage
                        .all()
                        .iter()
                        .filter(|track| string(track, "comment").starts_with("E09"))
                        .count()
                        == 2
            },
        ),
        step(
            "one Undo takes all of them back",
            |stage| stage.click("Undo, Energy copied", 0.5),
            |stage| {
                stage.idle()
                    && !stage
                        .all()
                        .iter()
                        .any(|track| string(track, "comment").starts_with("E0"))
            },
        ),
    ]
}

fn scale() -> Vec<Step> {
    let page = |stage: &Stage| {
        let ui = stage.ui();
        let page = ui.global::<Workflows>();
        page.get_title() == "Tune energy estimates" && !page.get_busy() && !page.get_failed()
    };
    let has_action = |stage: &Stage, name: &str| {
        let ui = stage.ui();
        let page = ui.global::<Workflows>();
        page.get_actions().iter().any(|action| action.label == name)
    };
    vec![
        step(
            "Settings has an Energy section",
            |stage| {
                stage.view(|view| view.invoke_open_shelf("settings".into()));
                Ok(())
            },
            |stage| find(&stage.ui(), "Tune estimates to your library").is_some(),
        ),
        step(
            "the page without references says how to make them",
            |stage| {
                stage.picture("OPENLIB_SMOKE_ENERGY_SETTINGS_SCREENSHOT")?;
                stage.click("Tune estimates to your library", 0.5)
            },
            move |stage| {
                let ui = stage.ui();
                let rows = ui.global::<Workflows>().get_rows();
                page(stage)
                    && rows.row_count() == 1
                    && rows.row_data(0).unwrap_or_default().title == "No reference tracks yet"
            },
        ),
        step(
            "references that contradict are named",
            |stage| {
                stage.picture("OPENLIB_SMOKE_ENERGY_NO_REFERENCES_SCREENSHOT")?;
                let mut tracks: Vec<_> = stage
                    .all()
                    .into_iter()
                    .filter(|track| track["energyEstimate"].is_u64())
                    .collect();
                tracks.sort_by_key(|track| track["energyEstimate"].as_u64());
                ensure!(tracks.len() > 2, "Too few estimates.");
                for (track, level) in [(&tracks[0], 9), (&tracks[tracks.len() - 1], 2)] {
                    stage.backend.run(
                        "updateTrack",
                        json!({"id": track["id"],
                            "changes": {"energyManual": level, "energyReference": true}}),
                    )?;
                }
                stage.command("workflow:energy");
                Ok(())
            },
            move |stage| {
                let ui = stage.ui();
                let rows = ui.global::<Workflows>().get_rows();
                page(stage)
                    && rows.row_count() == 3
                    && rows.row_data(0).is_some_and(|row| {
                        row.detail.contains("measures lower than")
                            || row.detail.contains("measure the same")
                    })
                    && !has_action(stage, "Apply")
            },
        ),
        step(
            "without the contradiction it can be applied",
            |stage| {
                stage.picture("OPENLIB_SMOKE_ENERGY_CONTRADICTION_SCREENSHOT")?;
                let ui = stage.ui();
                ui.global::<Workflows>().invoke_act_extra(1, 0);
                Ok(())
            },
            move |stage| {
                let ui = stage.ui();
                let rows = ui.global::<Workflows>().get_rows();
                page(stage)
                    && rows.row_count() == 2
                    && rows
                        .row_data(0)
                        .is_some_and(|row| row.title.contains("would change level"))
                    && has_action(stage, "Apply")
            },
        ),
        step(
            "Apply tunes the estimates",
            |stage| {
                stage.picture("OPENLIB_SMOKE_ENERGY_TUNE_SCREENSHOT")?;
                stage.click("Apply", 0.5)
            },
            move |stage| {
                let ui = stage.ui();
                let status = ui.global::<Workflows>().get_status();
                page(stage)
                    && status.starts_with("Estimates tuned.")
                    && !has_action(stage, "Apply")
                    && has_action(stage, "Reset to the standard scale")
            },
        ),
        step(
            "Reset goes back",
            |stage| stage.click("Reset to the standard scale", 0.5),
            move |stage| {
                let ui = stage.ui();
                let status = ui.global::<Workflows>().get_status();
                page(stage)
                    && status.starts_with("Estimates are back")
                    && has_action(stage, "Apply")
            },
        ),
        step(
            "the table as it was",
            |stage| {
                stage.view(|view| view.invoke_navigate("library".into()));
                let ui = stage.ui();
                let layout = ui.global::<TableLayout>();
                layout.invoke_open_editor();
                layout.invoke_set_visible("energyLevel".into(), false);
                for wide in WIDE_COLUMNS {
                    layout.invoke_set_visible(wide.into(), true);
                }
                layout.invoke_apply_editor();
                stage.command("clear-filters");
                stage.command("clear-selection");
                stage.view(|view| view.invoke_dismiss_notice());
                for _ in 0..2 {
                    if !stage.view(|view| view.get_sort_field()).is_empty() {
                        stage.view(|view| view.invoke_sort("energyLevel".into()));
                    }
                }
                stage
                    .controller
                    .state()
                    .borrow_mut()
                    .analysis_failures
                    .clear();
                stage.controller.set_analysis_status("");
                Ok(())
            },
            |stage| {
                stage.view(|view| view.get_sort_field()).is_empty()
                    && find(&stage.ui(), "Sort by Energy").is_none()
            },
        ),
    ]
}
