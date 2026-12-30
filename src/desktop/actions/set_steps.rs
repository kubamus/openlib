//! The set builder's part of the smoke test: real pointer and key events, checked against the
//! library and against the names VoiceOver reads.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::mpsc::{Sender, channel},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use slint::{
    ComponentHandle, LogicalPosition, Model, SharedString,
    platform::{Key, PointerEventButton, WindowEvent},
};

use super::super::{
    Deck, Focus, Sets, Suggest, Transition, Workflows,
    focus::{find, voice},
    jobs::Jobs,
};
use super::{Controller, MainWindow, Workspace, array, keys::send, smoke::Parts, string};

pub(super) const COMMAND: &[Key] = &[Key::Control];
pub(super) const SHIFT: &[Key] = &[Key::Shift];
pub(super) const OPTION: &[Key] = &[Key::Alt];

pub(super) type Act = Box<dyn Fn(&Stage) -> Result<()>>;
pub(super) type Check = Box<dyn Fn(&Stage) -> bool>;
/// What a step is called, what it does, and what must then become true.
pub(super) type Step = (&'static str, Act, Check);

/// What the steps work with.
pub(super) struct Stage {
    pub(super) controller: Controller,
    ui: slint::Weak<MainWindow>,
    pub(super) backend: openlib::Backend,
    /// The panel lies over the table.
    pub(super) narrow: bool,
    /// Something to compare with in a later step.
    pub(super) kept: RefCell<Vec<String>>,
}

pub(super) struct SetSteps {
    stage: Stage,
    steps: Vec<Step>,
    /// The number of steps up to the end of each part.
    ends: Vec<(&'static str, usize)>,
    begun: Option<Instant>,
    at: usize,
    since: Cell<Option<Instant>>,
}

impl Stage {
    pub(super) fn ui(&self) -> MainWindow {
        self.ui.unwrap()
    }

    /// The open set as the library has it.
    fn set(&self) -> Value {
        let id = self.controller.sets().open_id().unwrap_or_default();
        self.backend
            .run("getSet", json!({"id": id}))
            .unwrap_or_default()
    }

    fn titles(&self) -> Vec<String> {
        titles(&self.set())
    }

    /// The set with this name as the library has it, open or not.
    pub(super) fn saved(&self, name: &str) -> Value {
        let list = self.backend.run("listSets", json!({})).unwrap_or_default();
        let set = array(&list).iter().find(|set| set["name"] == name);
        let id = set.map_or(Value::Null, |set| set["id"].clone());
        self.backend
            .run("getSet", json!({"id": id}))
            .unwrap_or_default()
    }

    /// Adds two rows of the table before the library can answer, and keeps what should come of it.
    fn add_two(&self) {
        let rows = [self.row(6), self.row(7)];
        let mut titles = self.titles();
        titles.extend(rows.iter().map(|row| row.title.to_string()));
        self.keep(titles);
        for row in rows {
            self.controller.add_to_set(vec![row.id.into()]);
        }
    }

    fn sets_command(&self, command: &str) {
        self.ui().global::<Sets>().invoke_command(command.into());
    }

    /// Turns the wheel over the control with this name.
    fn wheel(&self, name: &str, delta_y: f32) -> Result<()> {
        let position = self.at(name, (0.5, 0.5))?;
        self.event(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.0,
            delta_y,
        })
    }

    /// The panel shows what the library has, and nothing is on its way.
    pub(super) fn settled(&self) -> bool {
        self.controller.sets().idle()
            && self
                .controller
                .sets()
                .open_set()
                .is_some_and(|set| set["revision"] == self.set()["revision"])
    }

    pub(super) fn keep(&self, values: Vec<String>) {
        self.kept.replace(values);
    }

    pub(super) fn notice(&self) -> String {
        self.ui().global::<Workspace>().get_notice().into()
    }

    pub(super) fn command(&self, command: &str) {
        self.ui()
            .global::<Workspace>()
            .invoke_command(command.into());
    }

    pub(super) fn row(&self, index: usize) -> super::super::TrackRow {
        self.ui()
            .global::<Workspace>()
            .get_tracks()
            .row_data(index)
            .unwrap_or_default()
    }

    /// What a row of the table is called, from the start.
    pub(super) fn track(&self, index: usize) -> String {
        let row = self.row(index);
        let loaded = self.ui().global::<super::Deck>().get_track_id() == row.id;
        // The stage above the table has the same names.
        format!(
            "{}, {}{}",
            row.title,
            row.artist,
            if loaded { ", loaded" } else { "" }
        )
    }

    /// What a slot is called, with everything that is read for it.
    pub(super) fn slot(&self, index: usize) -> String {
        let slot = self.ui().global::<Sets>().get_slots().row_data(index);
        slot.unwrap_or_default().spoken.into()
    }

    pub(super) fn press(&self, modifiers: &[Key], key: Key) -> Result<()> {
        send(&self.ui(), modifiers, &key.into())
    }

    pub(super) fn letter(&self, modifiers: &[Key], letter: &str) -> Result<()> {
        send(&self.ui(), modifiers, &SharedString::from(letter))
    }

    /// A place in the control with this name, as parts of its size.
    pub(super) fn at(&self, name: &str, (x, y): (f32, f32)) -> Result<LogicalPosition> {
        let (_, [left, top, width, height]) =
            find(&self.ui(), name).with_context(|| format!("Nothing is called “{name}”."))?;
        Ok(LogicalPosition::new(left + width * x, top + height * y))
    }

    pub(super) fn event(&self, event: WindowEvent) -> Result<()> {
        self.ui().window().dispatch_event_with_result(event)?;
        Ok(())
    }

    pub(super) fn point(&self, position: LogicalPosition) -> Result<()> {
        self.event(WindowEvent::PointerMoved { position })
    }

    pub(super) fn click(&self, name: &str) -> Result<()> {
        self.click_at(self.at(name, (0.5, 0.6))?)
    }

    pub(super) fn click_at(&self, position: LogicalPosition) -> Result<()> {
        let button = PointerEventButton::Left;
        self.point(position)?;
        self.event(WindowEvent::PointerPressed { position, button })?;
        self.event(WindowEvent::PointerReleased { position, button })
    }

    pub(super) fn grab(&self, position: LogicalPosition) -> Result<()> {
        self.point(position)?;
        let button = PointerEventButton::Left;
        self.event(WindowEvent::PointerPressed { position, button })?;
        for step in 1..=4 {
            self.point(LogicalPosition::new(
                position.x + 4.0 * step as f32,
                position.y + 3.0 * step as f32,
            ))?;
        }
        Ok(())
    }

    pub(super) fn release(&self, position: LogicalPosition) -> Result<()> {
        // Twice: what is under the pointer is only known after the first.
        self.point(position)?;
        self.point(LogicalPosition::new(position.x + 1.0, position.y))?;
        self.event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        })
    }

    pub(super) fn choose(&self, action: &str) -> Result<()> {
        let ui = self.ui();
        let view = ui.global::<Workspace>();
        let index = view
            .get_menu_items()
            .iter()
            .position(|item| item.action == action && !item.disabled)
            .with_context(|| format!("The menu has no “{action}”."))?;
        view.invoke_choose_menu_option(index as i32);
        Ok(())
    }

    pub(super) fn picture(&self, variable: &str) -> Result<()> {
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

fn titles(set: &Value) -> Vec<String> {
    array(&set["slots"])
        .iter()
        .map(|slot| string(slot, "title").to_owned())
        .collect()
}

/// Keeps a worker busy until this is dropped.
pub(super) fn hold(jobs: &Jobs) -> Result<Sender<()>> {
    let (gate, held) = channel::<()>();
    jobs.submit(
        move |_| {
            let _ = held.recv_timeout(Duration::from_secs(30));
            Ok(Value::Null)
        },
        |_| {},
    )?;
    Ok(gate)
}

/// Turns true when the worker is through with everything that was asked of it before.
pub(super) fn through(jobs: &Jobs) -> Result<Rc<Cell<bool>>> {
    let done = Rc::new(Cell::new(false));
    let flag = done.clone();
    jobs.submit(|_| Ok(Value::Null), move |_| flag.set(true))?;
    Ok(done)
}

pub(super) fn step(
    name: &'static str,
    act: impl Fn(&Stage) -> Result<()> + 'static,
    check: impl Fn(&Stage) -> bool + 'static,
) -> Step {
    (name, Box::new(act), Box::new(check))
}

impl SetSteps {
    pub(super) fn new(
        controller: Controller,
        ui: &MainWindow,
        backend: openlib::Backend,
        parts: &Parts,
    ) -> Self {
        let (steps, ends) = all_steps(parts);
        let width = ui
            .window()
            .size()
            .to_logical(ui.window().scale_factor())
            .width;
        let asked = std::env::var("OPENLIB_SMOKE_WIDTH")
            .ok()
            .and_then(|value| value.parse().ok());
        Self {
            stage: Stage {
                controller,
                ui: ui.as_weak(),
                backend,
                // Before the window is there it has no width. It opens wide.
                narrow: asked.unwrap_or(width) < 1100.0 && (asked.is_some() || width > 0.0),
                kept: RefCell::default(),
            },
            steps,
            ends,
            begun: None,
            at: 0,
            since: Cell::new(None),
        }
    }

    /// Whether every step has passed.
    pub(super) fn tick(&mut self) -> Result<bool> {
        let begun = *self.begun.get_or_insert_with(Instant::now);
        while let Some(&(part, _)) = self.ends.first().filter(|(_, end)| *end == self.at) {
            super::smoke::passed(part, begun);
            self.begun = Some(Instant::now());
            self.ends.remove(0);
        }
        let Some((name, act, check)) = self.steps.get(self.at) else {
            return Ok(true);
        };
        let Some(since) = self.since.get() else {
            self.since.set(Some(Instant::now()));
            act(&self.stage).with_context(|| format!("Sets: {name}"))?;
            return Ok(false);
        };
        if check(&self.stage) {
            self.at += 1;
            self.since.set(None);
            return Ok(false);
        }
        let stage = &self.stage;
        // On a slowed-down Mac the unoptimised build needs over 10 s to prepare a transition.
        let preparing = stage.ui().global::<Transition>().get_slow();
        let limit = Duration::from_secs(if preparing { 30 } else { 8 });
        if since.elapsed() >= limit {
            stage.picture("OPENLIB_SMOKE_FAILURE_SCREENSHOT")?;
        }
        ensure!(
            since.elapsed() < limit,
            "Sets: {name}: did not happen. Message “{}”, slots {:?}, keyboard on {:?}, kept {:?}, view {:?}.",
            stage.notice(),
            stage.titles(),
            voice(&stage.ui()),
            stage.kept.borrow(),
            stage
                .ui()
                .global::<Sets>()
                .get_slots()
                .iter()
                .map(|slot| slot.spoken)
                .collect::<Vec<_>>(),
        );
        Ok(false)
    }
}

/// The keyboard is on this slot, which is read with these words.
fn on_slot(stage: &Stage, index: i32, words: &str) -> bool {
    let now = voice(&stage.ui());
    stage.ui().global::<Sets>().get_cursor() == index
        && now.role == "list-item"
        && now.path.iter().any(|name| name.starts_with("Slots of"))
        && now.label.contains(words)
}

/// The steps of these parts, and where each part ends. The last two steps of the sets close the
/// library, so every other part comes before them.
fn all_steps(parts: &Parts) -> (Vec<Step>, Vec<(&'static str, usize)>) {
    let mut sets = steps();
    let quitting = sets.split_off(sets.len() - 2);
    let mut steps = Vec::new();
    let mut ends = Vec::new();
    for (part, inside) in [
        ("sets", sets),
        ("curves", super::curve_steps::steps()),
        ("columns", super::column_steps::steps()),
        ("plans", super::set_plan_steps::steps()),
        ("matches", super::suggest_steps::steps()),
        ("transitions", super::transition_steps::steps()),
        ("vibes", super::vibe_steps::steps()),
        ("filters", super::filter_steps::steps()),
        ("actions", super::action_steps::steps()),
    ] {
        if parts.has(part) {
            steps.extend(inside);
            ends.push((part, steps.len()));
        }
    }
    if parts.has("sets") {
        // Nothing has passed before its last step has.
        steps.extend(quitting);
        if ends.len() == 1 {
            ends[0].1 = steps.len();
        } else {
            ends[0].0 = "sets, all but quitting";
            ends.push(("sets, quitting", steps.len()));
        }
    }
    (steps, ends)
}

/// 30 seconds of MP3 that look much shorter from their beginning, with a loop up to second 40.
/// Only Windows guesses such a length, and only FFmpeg can make the file.
fn track_without_a_length(stage: &Stage) -> Result<Option<Value>> {
    if !cfg!(windows) {
        return Ok(None);
    }
    let state = stage.backend.run("state", json!({}))?;
    let demo = array(&state["tracks"]).iter().find(|track| track["missing"] != true);
    let demo = std::path::PathBuf::from(string(demo.context("No demo tracks.")?, "path"));
    let path = demo.with_file_name("no-length.mp3");
    let made = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("anoisesrc=d=5:a=0.01:r=44100,apad=whole_dur=30")
        .args(["-c:a", "libmp3lame", "-q:a", "2", "-write_xing", "0"])
        .arg(&path)
        .status();
    if !made.is_ok_and(|status| status.success()) {
        eprintln!("Skipped: FFmpeg cannot write MP3.");
        return Ok(None);
    }
    let cues = json!([{"slot": 0, "type": "loop", "name": "Late", "time": 20.0, "end": 40.0}]);
    let track = json!({"path": path, "title": "No length", "cues": cues});
    stage
        .backend
        .run("importLibraryData", json!({"tracks": [track], "playlists": []}))?;
    let state = stage.backend.run("state", json!({}))?;
    let mut tracks = array(&state["tracks"]).iter();
    let track = tracks.find(|track| track["title"] == "No length").cloned();
    Ok(Some(track.context("The track was not imported.")?))
}

fn steps() -> Vec<Step> {
    vec![
        // An empty page, and a new set.
        step(
            "the Sets page",
            |stage| {
                stage.command("clear-filters");
                stage
                    .ui()
                    .global::<Workspace>()
                    .invoke_navigate("sets".into());
                Ok(())
            },
            |stage| {
                let ui = stage.ui();
                voice(&ui).label == "Sets"
                    && find(&ui, "New set").is_some()
                    && find(&ui, "From a tracklist").is_some()
            },
        ),
        step(
            "the New set button opens the form",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SETS_EMPTY_SCREENSHOT")?;
                stage.click("New set")
            },
            |stage| stage.ui().global::<Workspace>().get_form_title() == "New set",
        ),
        step(
            "a wrong date is refused",
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Workspace>();
                view.invoke_change_form(0, "Friday".into());
                view.invoke_change_form(1, "soon".into());
                view.invoke_change_form(2, "10".into());
                view.invoke_submit_form();
                Ok(())
            },
            |stage| {
                stage
                    .ui()
                    .global::<Workspace>()
                    .get_form_error()
                    .contains("year-month-day")
            },
        ),
        step(
            "the new set opens in the panel",
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Workspace>();
                view.invoke_change_form(1, "2026-06-12".into());
                view.invoke_submit_form();
                Ok(())
            },
            |stage| {
                let ui = stage.ui();
                let sets = ui.global::<Sets>();
                sets.get_shown()
                    && sets.get_name() == "Friday"
                    && sets.get_length() == "0 s of 10 min"
                    && find(&ui, "Set, Friday").is_some()
                    && sets.get_total() == 1
            },
        ),
        step(
            "the set's menu",
            |stage| stage.click("Set actions"),
            |stage| stage.ui().global::<Workspace>().get_menu_open(),
        ),
        step(
            "an empty slot",
            |stage| stage.choose("add-empty"),
            |stage| stage.settled() && find(&stage.ui(), "Empty slot 1").is_some(),
        ),
        // Fill by the button of a table row.
        step(
            "a click makes the slot the target",
            |stage| stage.click("Empty slot 1"),
            |stage| {
                stage.ui().global::<Sets>().get_add_hint() == "to slot 1"
                    && find(&stage.ui(), "Empty slot 1, the next track goes here").is_some()
            },
        ),
        step(
            "the pointer over a track",
            |stage| {
                if stage.narrow {
                    stage.command("panel:dismiss");
                }
                Ok(())
            },
            |stage| {
                let title = stage.row(0).title;
                stage
                    .at(&stage.track(0), (0.3, 0.5))
                    .and_then(|at| stage.point(at))
                    .is_ok()
                    && find(&stage.ui(), &format!("Add {title} to slot 1")).is_some()
            },
        ),
        step(
            "its add button fills the slot",
            |stage| {
                stage.keep(vec![stage.row(0).title.into()]);
                stage.click(&format!("Add {} to slot 1", stage.row(0).title))
            },
            |stage| {
                let ui = stage.ui();
                stage.settled()
                    && stage.titles() == *stage.kept.borrow()
                    && stage.notice() == format!("Added {} to “Friday”", stage.row(0).title)
                    && ui.global::<Workspace>().get_notice_action() == "Undo"
                    && ui.global::<Sets>().get_undo() == format!("Add {}", stage.row(0).title)
            },
        ),
        step(
            "A adds the track at the cursor",
            |stage| {
                stage
                    .ui()
                    .global::<Workspace>()
                    .invoke_select(1, false, false);
                stage.ui().invoke_focus_table();
                stage.letter(&[], "a")
            },
            |stage| {
                stage.settled()
                    && stage.titles().len() == 2
                    && stage.row(1).title == stage.titles()[1]
            },
        ),
        step(
            "the message's Undo takes it back",
            |stage| stage.click("Undo, Added"),
            |stage| {
                stage.settled()
                    && stage.titles().len() == 1
                    && stage.ui().global::<Sets>().get_redo().starts_with("Add ")
            },
        ),
        // From Matches, over the Set tab, into the set.
        step(
            "an empty slot below",
            |stage| {
                stage.command("panel:set");
                stage
                    .ui()
                    .global::<Sets>()
                    .invoke_command("add-empty".into());
                Ok(())
            },
            |stage| {
                stage.settled()
                    && stage.titles().len() == 2
                    && find(&stage.ui(), "Empty slot 2").is_some()
            },
        ),
        step(
            "Matches",
            |stage| {
                stage.command("panel:matches");
                Ok(())
            },
            |stage| {
                let ui = stage.ui();
                ui.global::<Suggest>().get_rows().row_count() > 0
                    && !ui.global::<Sets>().get_shown()
                    && find(&ui, "Set, Friday").is_some()
            },
        ),
        step(
            "a match dragged over the Set tab opens it",
            |stage| {
                let mix = stage
                    .ui()
                    .global::<Suggest>()
                    .get_rows()
                    .row_data(0)
                    .context("No matches.")?;
                stage.keep(vec![mix.title.to_string()]);
                stage.grab(stage.at(&mix.spoken, (0.5, 0.5))?)?;
                let tab = stage.at("Set, Friday", (0.5, 0.5))?;
                stage.point(tab)?;
                stage.point(LogicalPosition::new(tab.x + 1.0, tab.y))
            },
            |stage| {
                stage.ui().global::<Sets>().get_shown()
                    && find(&stage.ui(), "Empty slot 2").is_some()
            },
        ),
        step(
            "and drops into the empty slot",
            |stage| stage.release(stage.at("Empty slot 2", (0.5, 0.65))?),
            |stage| {
                stage.settled()
                    && stage.titles().len() == 2
                    && stage.titles()[1] == stage.kept.borrow()[0]
            },
        ),
        // A selection from the table goes between two slots.
        step(
            "two tracks dropped between the slots",
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Workspace>();
                view.invoke_select(2, false, false);
                view.invoke_select(3, true, false);
                let (first, second) = (stage.titles().remove(0), stage.titles().remove(1));
                stage.keep(vec![
                    first,
                    stage.row(2).title.into(),
                    stage.row(3).title.into(),
                    second,
                ]);
                if stage.narrow {
                    let data = view.invoke_transfer_for_track(stage.row(2).id, 0);
                    ensure!(
                        ui.global::<Sets>().invoke_drop_zone(1, 5.0, data.clone()) == 0,
                        "Not between the slots."
                    );
                    ui.global::<Sets>().invoke_drop_on_slot(1, 5.0, data);
                    return Ok(());
                }
                stage.grab(stage.at(&stage.track(2), (0.3, 0.5))?)?;
                stage.release(stage.at(&stage.slot(1), (0.5, 0.1))?)
            },
            |stage| {
                stage.settled()
                    && stage.titles() == *stage.kept.borrow()
                    && stage.ui().global::<Sets>().get_undo() == "Add 2 tracks"
            },
        ),
        // The keyboard.
        step(
            "the slots take the keyboard",
            |stage| {
                stage.command("clear-selection");
                stage.click(&stage.slot(0))?;
                stage.press(&[], Key::End)
            },
            |stage| {
                on_slot(stage, 3, "slot 4")
                    && voice(&stage.ui())
                        .label
                        .contains("transition from the slot before: ")
            },
        ),
        step(
            "Home",
            |stage| stage.press(&[], Key::Home),
            |stage| on_slot(stage, 0, "slot 1"),
        ),
        step(
            "⌥↓ moves a slot, twice in a row",
            |stage| {
                let mut titles = stage.titles();
                let moved = titles.remove(0);
                titles.insert(2, moved);
                stage.keep(titles);
                stage.press(OPTION, Key::DownArrow)?;
                stage.press(OPTION, Key::DownArrow)
            },
            |stage| {
                stage.settled()
                    && stage.titles() == *stage.kept.borrow()
                    && on_slot(stage, 2, "slot 3")
            },
        ),
        step(
            "the undo button names the move",
            |stage| {
                let title = stage.titles()[2].clone();
                let undo = format!("Undo Move {title}");
                stage.click(&undo)
            },
            |stage| {
                let ui = stage.ui();
                stage.settled()
                    && stage.titles()[1] == stage.kept.borrow()[2]
                    && find(&ui, &format!("Redo Move {}", stage.kept.borrow()[2])).is_some()
            },
        ),
        step(
            "a slot dragged below the third one",
            |stage| {
                let mut titles = stage.titles();
                let moved = titles.remove(0);
                titles.insert(2, moved);
                stage.keep(titles);
                stage.grab(stage.at(&stage.slot(0), (0.4, 0.6))?)?;
                stage.release(stage.at(&stage.slot(2), (0.4, 0.9))?)
            },
            |stage| stage.settled() && stage.titles() == *stage.kept.borrow(),
        ),
        step(
            "Return makes a target",
            |stage| {
                // Pressed without a click before it, which would change the target.
                stage.ui().global::<Sets>().set_cursor(1);
                stage.press(&[], Key::Return)
            },
            |stage| {
                on_slot(stage, 1, "the next track goes here")
                    && stage.ui().global::<Sets>().get_add_hint() == "after slot 2"
            },
        ),
        step(
            "Return again takes it away",
            |stage| stage.press(&[], Key::Return),
            |stage| stage.ui().global::<Sets>().get_add_hint() == "at the end of the set",
        ),
        // Maybe, and back.
        step(
            "M moves a slot to Maybe",
            |stage| {
                stage.keep(stage.titles());
                stage.letter(&[], "m")
            },
            |stage| {
                stage.settled()
                    && stage.titles().len() == 3
                    && find(&stage.ui(), "Maybe, 1 track").is_some()
            },
        ),
        step(
            "Maybe opens",
            |stage| stage.click("Maybe, 1 track"),
            |stage| {
                find(
                    &stage.ui(),
                    &format!("Put {} back in the set", stage.kept.borrow()[1]),
                )
                .is_some()
            },
        ),
        step(
            "and gives the track back, at the end",
            |stage| stage.click(&format!("Put {} back in the set", stage.kept.borrow()[1])),
            |stage| {
                stage.settled()
                    && stage.titles().last() == stage.kept.borrow().get(1)
                    && find(&stage.ui(), "Maybe, ").is_none()
            },
        ),
        step(
            "a slot dropped on Maybe",
            |stage| {
                let title = stage.titles()[0].clone();
                stage.keep(vec![title.clone()]);
                stage.grab(stage.at(&stage.slot(0), (0.4, 0.6))?)?;
                stage.release(stage.at("Maybe", (0.5, 0.5))?)
            },
            |stage| {
                stage.settled()
                    && stage.titles().len() == 3
                    && array(&stage.set()["shelf"])[0]["title"] == stage.kept.borrow()[0].as_str()
            },
        ),
        step(
            "the shelf's track dropped between slots",
            |stage| {
                let title = stage.kept.borrow()[0].clone();
                stage.grab(stage.at(&format!("Put {title} back"), (-3.0, 0.5))?)?;
                let between = stage.at(&stage.slot(1), (0.4, 0.05))?;
                stage.point(between)?;
                stage.point(LogicalPosition::new(between.x + 1.0, between.y))?;
                stage.picture("OPENLIB_SMOKE_SET_DROP_SCREENSHOT")?;
                stage.release(between)
            },
            |stage| {
                stage.settled()
                    && stage.titles().len() == 4
                    && stage.titles()[1] == stage.kept.borrow()[0]
            },
        ),
        // ⌘Z belongs to the set or to the library, whichever was edited last.
        step(
            "a rating in the library",
            |stage| {
                stage.keep(stage.titles());
                stage.ui().global::<Workspace>().invoke_quick_rate(5, 4);
                Ok(())
            },
            |stage| {
                stage.row(5).rating_value == 4 && stage.ui().global::<Workspace>().get_can_undo()
            },
        ),
        step(
            "⌘Z on the table undoes the rating",
            |stage| {
                stage.ui().invoke_focus_table();
                stage.letter(COMMAND, "z")
            },
            |stage| {
                stage.row(5).rating_value != 4
                    && !stage.ui().global::<Workspace>().get_busy()
                    && stage.titles() == *stage.kept.borrow()
            },
        ),
        step(
            "⌘Z in the set undoes the set",
            |stage| {
                let sets = stage.ui().global::<Sets>().get_undo();
                ensure!(
                    sets.starts_with("Move ") || sets.starts_with("Add "),
                    "Unexpected step {sets}."
                );
                stage.click(&stage.slot(0))?;
                stage.letter(COMMAND, "z")
            },
            |stage| stage.settled() && stage.titles().len() == 3,
        ),
        step(
            "⇧⌘Z brings it back",
            |stage| send(&stage.ui(), &[Key::Control, Key::Shift], &"z".into()),
            |stage| stage.settled() && stage.titles() == *stage.kept.borrow(),
        ),
        // Transitions.
        step(
            "a weak transition",
            |stage| {
                // Tracks at the ends of the tempo range clash.
                let state = stage.backend.run("workspaceState", json!({}))?;
                let mut tracks: Vec<&Value> = array(&state["tracks"])
                    .iter()
                    .filter(|track| track["bpm"].as_f64() > Some(0.0))
                    .collect();
                tracks.sort_by(|a, b| {
                    a["bpm"]
                        .as_f64()
                        .unwrap()
                        .total_cmp(&b["bpm"].as_f64().unwrap())
                });
                let ids = [tracks[0], tracks[tracks.len() - 1], tracks[0]]
                    .map(|track| string(track, "id").to_owned());
                stage.controller.add_to_set(ids.into());
                Ok(())
            },
            |stage| {
                let sets = stage.ui().global::<Sets>().get_weak();
                let weak = array(&stage.set()["transitions"])
                    .iter()
                    .filter(|mix| mix["rating"] == "weak")
                    .count();
                stage.settled() && stage.titles().len() == 7 && weak >= 1 && sets == weak as i32
            },
        ),
        step(
            "choosing the count goes to the first one",
            |stage| {
                let many = stage.ui().global::<Sets>().get_weak();
                stage.click(&if many == 1 {
                    "1 weak transition".into()
                } else {
                    format!("{many} weak transitions")
                })
            },
            |stage| {
                let ui = stage.ui();
                let sets = ui.global::<Sets>();
                let marked = sets.get_marked();
                marked > 0
                    && marked == sets.get_cursor()
                    && sets
                        .get_slots()
                        .row_data(marked as usize)
                        .is_some_and(|slot| {
                            slot.rating == 3
                                && !slot.join.is_empty()
                                && slot.spoken.contains("weak transition from the slot before")
                        })
                    && sets
                        .get_weak_note()
                        .starts_with(&format!("Slot {marked} to {}", marked + 1))
            },
        ),
        step(
            "and stays there when the library refreshes",
            |stage| {
                let marked = stage.ui().global::<Sets>().get_marked();
                stage.keep(vec![marked.to_string()]);
                stage.controller.render_set();
                Ok(())
            },
            |stage| {
                let marked = stage.ui().global::<Sets>().get_marked();
                stage.settled() && stage.kept.borrow()[0] == marked.to_string()
            },
        ),
        step(
            "the Set tab",
            |stage| stage.picture("OPENLIB_SMOKE_SET_SCREENSHOT"),
            |_| true,
        ),
        // A set that changed behind the window's back.
        step(
            "an edit on an old revision",
            |stage| {
                let set = stage.set();
                stage.keep(vec![set["revision"].to_string()]);
                stage.backend.run("editSet", json!({
                    "id": set["id"], "expectedRevision": set["revision"], "op": "insert", "empty": 1
                }))?;
                stage.ui().global::<Sets>().set_cursor(0);
                stage.click(&stage.slot(0))?;
                // The second one waits for the first, and goes with it.
                stage.press(&[], Key::Backspace)?;
                stage.sets_command("add-empty");
                Ok(())
            },
            |stage| {
                stage
                    .notice()
                    .starts_with("This set changed since it was opened")
                    && stage.settled()
                    && stage.titles().len() == 8
                    && stage.ui().global::<Sets>().get_slots().row_count() == 8
            },
        ),
        step(
            "⌫ on the reloaded set",
            |stage| {
                stage.ui().global::<Workspace>().invoke_dismiss_notice();
                stage.press(&[], Key::End)?;
                stage.press(&[], Key::Backspace)
            },
            |stage| stage.settled() && stage.titles().len() == 7 && on_slot(stage, 6, "slot 7"),
        ),
        step(
            "⇧F10 opens the slot's menu",
            |stage| stage.press(SHIFT, Key::F10),
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Workspace>();
                view.get_menu_open()
                    && view.get_menu_title() == stage.titles()[6]
                    && view
                        .get_menu_items()
                        .iter()
                        .any(|item| item.action == "maybe")
            },
        ),
        step(
            "Escape goes back to the slot",
            |stage| stage.press(&[], Key::Escape),
            |stage| {
                !stage.ui().global::<Workspace>().get_menu_open() && on_slot(stage, 6, "slot 7")
            },
        ),
        step(
            "a playlist of it",
            |stage| {
                stage
                    .ui()
                    .global::<Sets>()
                    .invoke_command("playlist".into());
                Ok(())
            },
            |stage| {
                stage
                    .notice()
                    .starts_with("“Friday” saved as a playlist with ")
                    && !stage.ui().global::<Workspace>().get_busy()
                    && stage
                        .ui()
                        .global::<Workspace>()
                        .get_playlists()
                        .iter()
                        .any(|row| row.name == "Friday")
            },
        ),
        // A tracklist with a line nothing matches.
        step(
            "a tracklist",
            |stage| {
                stage.command("workflow:tracklist");
                Ok(())
            },
            |stage| {
                let ui = stage.ui();
                let work = ui.global::<Workflows>();
                work.get_open() && !work.get_busy() && work.get_fields().row_count() == 2
            },
        ),
        step(
            "⌘[ in its text field does not leave",
            |stage| {
                // The label comes first; the field is under it.
                let field = stage.at("Tracklist, one track per line", (0.5, 4.0))?;
                stage.click_at(field)?;
                stage.letter(&[], "x")?;
                stage.letter(COMMAND, "[")
            },
            |stage| {
                let ui = stage.ui();
                ui.global::<Workflows>().get_open()
                    && ui.global::<Focus>().get_in_text()
                    && voice(&ui).role == "text-input"
            },
        ),
        step(
            "its review",
            |stage| {
                let ui = stage.ui();
                let work = ui.global::<Workflows>();
                let row = stage.row(2);
                stage.keep(vec![row.title.to_string()]);
                work.invoke_edit(
                    0,
                    format!(
                        "[00:00] {} - {}\n[04:10] Nobody Real - Zzyzx Qwfpgj",
                        row.artist, row.title
                    )
                    .into(),
                );
                work.invoke_execute(0);
                Ok(())
            },
            |stage| {
                let ui = stage.ui();
                let work = ui.global::<Workflows>();
                let rows = work.get_rows();
                !work.get_busy()
                    && work.get_title() == "Review the tracklist"
                    && rows.row_count() == 2
                    && rows.row_data(0).is_some_and(|row| {
                        row.choice == 1
                            && row.title.starts_with("[00:00]")
                            && row
                                .options
                                .row_data(1)
                                .is_some_and(|option| option.contains('%'))
                    })
                    && rows.row_data(1).is_some_and(|row| {
                        row.choice == 0
                            && row
                                .options
                                .row_data(0)
                                .is_some_and(|option| option.starts_with("No match"))
                    })
            },
        ),
        step(
            "the set from it opens with a gap",
            |stage| {
                stage.picture("OPENLIB_SMOKE_TRACKLIST_SCREENSHOT")?;
                let ui = stage.ui();
                let work = ui.global::<Workflows>();
                work.invoke_edit(0, "Closing set".into());
                work.invoke_execute(0);
                Ok(())
            },
            |stage| {
                let ui = stage.ui();
                !ui.global::<Workflows>().get_open()
                    && ui.global::<Sets>().get_shown()
                    && ui.global::<Sets>().get_name() == "Closing set"
                    && stage.titles()
                        == [
                            stage.kept.borrow()[0].as_str(),
                            "Nobody Real - Zzyzx Qwfpgj",
                        ]
                    && find(&ui, "Empty slot 2, Nobody Real - Zzyzx Qwfpgj").is_some()
            },
        ),
        step(
            "an empty slot has nothing to play",
            |stage| {
                stage.ui().global::<Workspace>().invoke_dismiss_notice();
                let id = string(&stage.set()["slots"][1], "id").into();
                stage
                    .ui()
                    .global::<Sets>()
                    .invoke_slot_command(id, "play".into());
                Ok(())
            },
            |stage| stage.notice().is_empty(),
        ),
        // The page with two sets.
        step(
            "both sets on the page",
            |stage| {
                stage.command("sets");
                Ok(())
            },
            |stage| {
                let ui = stage.ui();
                ui.global::<Sets>().get_rows().row_count() == 2
                    && find(&ui, "Friday, 12 Jun 2026 · 7 tracks, ").is_some()
                    && ui
                        .global::<Workspace>()
                        .get_navigation()
                        .iter()
                        .any(|row| row.id == "sets" && row.count == "2")
            },
        ),
        step(
            "a search",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SETS_SCREENSHOT")?;
                stage.click("Search sets")?;
                stage.letter(&[], "f")
            },
            |stage| {
                let rows = stage.ui().global::<Sets>().get_rows();
                rows.row_count() == 1 && rows.row_data(0).is_some_and(|row| row.name == "Friday")
            },
        ),
        step(
            "⇧F10 on its row",
            |stage| {
                stage.press(&[], Key::Tab)?;
                stage.press(&[], Key::Tab)?;
                Ok(())
            },
            |stage| {
                // On through the clear button and the page's two buttons to the list.
                if voice(&stage.ui()).role == "list-item" {
                    return true;
                }
                let _ = stage.press(&[], Key::Tab);
                false
            },
        ),
        step(
            "opens the menu of the set",
            |stage| stage.press(SHIFT, Key::F10),
            |stage| {
                let ui = stage.ui();
                ui.global::<Workspace>().get_menu_title() == "Friday"
                    && ui.global::<Workspace>().get_menu_items().row_count() == 10
            },
        ),
        step(
            "deleting it",
            |stage| stage.choose("delete"),
            |stage| {
                stage.notice() == "“Friday” deleted" && stage.ui().global::<Sets>().get_total() == 1
            },
        ),
        step(
            "the message's Undo brings it back",
            |stage| stage.click("Undo, “Friday” deleted"),
            |stage| {
                stage.notice() == "“Friday” is back" && stage.ui().global::<Sets>().get_total() == 2
            },
        ),
        step(
            "a click opens a set",
            |stage| {
                stage.ui().global::<Sets>().set_query("".into());
                stage.ui().global::<Sets>().invoke_search("".into());
                stage.click("Friday, 12 Jun")
            },
            |stage| {
                let ui = stage.ui();
                ui.global::<Sets>().get_name() == "Friday"
                    && ui.global::<Sets>().get_shown()
                    && ui.global::<Workspace>().get_shelf().is_empty()
                    && stage.titles().len() == 7
            },
        ),
        step(
            "⌘Z before the library has answered an edit",
            |stage| {
                let id = stage.row(0).id.to_string();
                stage.controller.add_to_set(vec![id]);
                stage.ui().global::<Sets>().invoke_step(false, false);
                Ok(())
            },
            |stage| {
                stage.settled()
                    && stage.titles().len() == 7
                    && stage.notice() == format!("Undone: Add {}", stage.row(0).title)
            },
        ),
        step(
            "one more track",
            |stage| {
                let id = stage.row(0).id.to_string();
                stage.controller.add_to_set(vec![id]);
                Ok(())
            },
            |stage| stage.settled() && stage.titles().len() == 8,
        ),
        step(
            "the page counts it",
            |stage| {
                stage.command("sets");
                Ok(())
            },
            |stage| find(&stage.ui(), "Friday, 12 Jun 2026 · 8 tracks, ").is_some(),
        ),
        step(
            "back to the set",
            |stage| stage.click("Friday, 12 Jun"),
            |stage| stage.ui().global::<Sets>().get_shown(),
        ),
        step(
            "without the track",
            |stage| {
                stage.ui().global::<Sets>().invoke_step(false, true);
                Ok(())
            },
            |stage| stage.settled() && stage.titles().len() == 7,
        ),
        // Accepted edits reach the library whatever comes right after them.
        step(
            "two quick adds, then closing the set",
            |stage| {
                stage.add_two();
                stage.sets_command("close");
                ensure!(stage.controller.sets().open_id().is_none(), "Still open.");
                Ok(())
            },
            |stage| {
                stage.controller.sets().idle()
                    && titles(&stage.saved("Friday")) == *stage.kept.borrow()
            },
        ),
        step(
            "the message's Undo works on the closed set",
            |stage| stage.click("Undo, Added"),
            |stage| {
                stage.controller.sets().idle()
                    && titles(&stage.saved("Friday")).len() == 8
                    && stage.notice() == format!("Undone: Add {}", stage.row(7).title)
            },
        ),
        step(
            "the set again",
            |stage| {
                let id = string(&stage.saved("Friday"), "id").to_owned();
                stage.controller.open_set(&id);
                Ok(())
            },
            |stage| stage.settled() && stage.titles().len() == 8,
        ),
        step(
            "two quick adds, then a duplicate",
            |stage| {
                stage.add_two();
                stage.sets_command("duplicate");
                Ok(())
            },
            |stage| {
                stage.settled()
                    && stage.ui().global::<Sets>().get_name() == "Friday copy"
                    && stage.titles() == *stage.kept.borrow()
                    && titles(&stage.saved("Friday")) == *stage.kept.borrow()
            },
        ),
        step(
            "two quick adds, then a playlist",
            |stage| {
                let set = stage.set();
                let last = string(&set["slots"][9], "id");
                stage
                    .ui()
                    .global::<Sets>()
                    .invoke_slot_command(last.into(), "remove".into());
                stage.add_two();
                stage.sets_command("playlist");
                Ok(())
            },
            |stage| {
                let state = stage
                    .backend
                    .run("workspaceState", json!({}))
                    .unwrap_or_default();
                let list = array(&state["playlists"])
                    .iter()
                    .find(|list| list["name"] == "Friday copy");
                stage.settled()
                    && list.is_some_and(|list| {
                        let ids = array(&list["trackIds"]);
                        ids.contains(&json!(stage.row(6).id.as_str()))
                            && ids.contains(&json!(stage.row(7).id.as_str()))
                    })
            },
        ),
        // ⌘Z means what was accepted last, not what was answered last.
        step(
            "a rating, an add, and ⌘Z at once",
            |stage| {
                stage.keep(stage.titles());
                stage.ui().global::<Workspace>().invoke_quick_rate(5, 3);
                stage.ui().invoke_focus_table();
                stage.letter(&[], "a")?;
                stage.letter(COMMAND, "z")
            },
            |stage| {
                stage.settled()
                    && stage.notice().starts_with("Undone: Add ")
                    && stage.titles() == *stage.kept.borrow()
                    && stage.row(5).rating_value == 3
            },
        ),
        step(
            "a rating, a drop that changes nothing, and ⌘Z at once",
            |stage| {
                let ui = stage.ui();
                ui.global::<Workspace>().invoke_quick_rate(5, 1);
                let id = string(&stage.set()["slots"][0], "trackId").into();
                let data = ui.global::<Workspace>().invoke_transfer_for_track(id, -1);
                ui.global::<Sets>().invoke_drop_on_slot(0, 40.0, data);
                ui.invoke_focus_table();
                stage.letter(COMMAND, "z")
            },
            |stage| {
                stage.settled()
                    && stage.notice() == "Library change undone"
                    && stage.row(5).rating_value == 3
                    && stage.titles() == *stage.kept.borrow()
            },
        ),
        step(
            "a drop that changes nothing leaves ⌘Z to the library",
            |stage| {
                stage.ui().global::<Workspace>().invoke_quick_rate(5, 2);
                Ok(())
            },
            |stage| stage.row(5).rating_value == 2,
        ),
        step(
            "which takes the rating back",
            |stage| {
                let set = stage.set();
                let ui = stage.ui();
                let id = string(&set["slots"][0], "trackId").into();
                let data = ui.global::<Workspace>().invoke_transfer_for_track(id, -1);
                ui.global::<Sets>().invoke_drop_on_slot(0, 40.0, data);
                ui.invoke_focus_table();
                stage.letter(COMMAND, "z")
            },
            |stage| {
                stage.settled()
                    && stage.row(5).rating_value == 3
                    && stage.titles() == *stage.kept.borrow()
            },
        ),
        step(
            "an add with a message",
            |stage| {
                stage
                    .controller
                    .add_to_set(vec![stage.row(1).id.to_string()]);
                Ok(())
            },
            |stage| {
                stage.settled()
                    && stage
                        .notice()
                        .starts_with(&format!("Added {}", stage.row(1).title))
            },
        ),
        step(
            "its Undo with a second add under way",
            |stage| {
                let mut titles = stage.titles();
                titles.push(stage.row(2).title.into());
                stage.keep(titles);
                stage
                    .controller
                    .add_to_set(vec![stage.row(2).id.to_string()]);
                stage.ui().global::<Workspace>().invoke_undo_notice();
                Ok(())
            },
            |stage| {
                stage.settled()
                    && stage.titles() == *stage.kept.borrow()
                    && stage.notice().starts_with("The set has changed since")
            },
        ),
        step(
            "a drop between two slots behind a removal",
            |stage| {
                let mut titles = stage.titles();
                titles.remove(0);
                titles.insert(1, stage.row(3).title.into());
                stage.keep(titles);
                let first = string(&stage.set()["slots"][0], "id").into();
                let ui = stage.ui();
                let data = ui
                    .global::<Workspace>()
                    .invoke_transfer_for_track(stage.row(3).id, -1);
                let sets = ui.global::<Sets>();
                sets.invoke_slot_command(first, "remove".into());
                sets.invoke_drop_on_slot(2, 5.0, data);
                Ok(())
            },
            |stage| stage.settled() && stage.titles() == *stage.kept.borrow(),
        ),
        // The details form.
        step(
            "the details",
            |stage| {
                stage.sets_command("details");
                Ok(())
            },
            |stage| stage.ui().global::<Workspace>().get_form_title() == "Set details",
        ),
        step(
            "saved without a change",
            |stage| {
                stage.keep(vec![stage.set()["revision"].to_string()]);
                stage.ui().global::<Workspace>().invoke_submit_form();
                Ok(())
            },
            |stage| {
                let revision = stage.set()["revision"].to_string();
                stage.ui().global::<Workspace>().get_form_title().is_empty()
                    && *stage.kept.borrow() == [revision]
            },
        ),
        step(
            "the details again",
            |stage| {
                stage.sets_command("details");
                Ok(())
            },
            |stage| stage.ui().global::<Workspace>().get_form_title() == "Set details",
        ),
        step(
            "a new name leaves a newer date alone",
            |stage| {
                let id = stage.set()["id"].clone();
                let changes = json!({"date": "2027-01-02"});
                stage
                    .backend
                    .run("updateSet", json!({"id": id, "changes": changes}))?;
                let ui = stage.ui();
                let view = ui.global::<Workspace>();
                view.invoke_change_form(0, "Saturday".into());
                view.invoke_submit_form();
                Ok(())
            },
            |stage| {
                let set = stage.set();
                stage.settled()
                    && stage.ui().global::<Workspace>().get_form_title().is_empty()
                    && (&set["name"], &set["date"]) == (&json!("Saturday"), &json!("2027-01-02"))
            },
        ),
        // Scrolled away from the cursor.
        step(
            "a long set",
            |stage| {
                let id = stage.row(0).id.to_string();
                stage.controller.add_to_set(vec![id; 30]);
                Ok(())
            },
            |stage| {
                let count = stage.titles().len();
                // The list scrolls to the last one a moment after the library has answered.
                stage.settled() && count > 30 && find(&stage.ui(), &stage.slot(count - 1)).is_some()
            },
        ),
        step(
            "its first slot",
            |stage| {
                stage.picture("OPENLIB_SMOKE_LONG_SET_SCREENSHOT")?;
                stage.click(&stage.slot(stage.titles().len() - 1))?;
                stage.press(&[], Key::Home)
            },
            |stage| on_slot(stage, 0, "slot 1"),
        ),
        step(
            "the wheel leaves the cursor and points VoiceOver at no other slot",
            |stage| stage.wheel(&stage.slot(1), -1200.0),
            |stage| {
                stage.ui().global::<Sets>().get_cursor() == 0 && voice(&stage.ui()).role == "list"
            },
        ),
        step(
            "⇧Tab out of the slots",
            |stage| stage.press(SHIFT, Key::Backtab),
            |stage| voice(&stage.ui()).role == "button",
        ),
        step(
            "Tab brings the first slot back into view",
            |stage| stage.press(&[], Key::Tab),
            |stage| {
                on_slot(stage, 0, "slot 1")
                    && find(&stage.ui(), &stage.slot(0)).is_some_and(|(_, [_, y, ..])| y > 100.0)
            },
        ),
        step(
            "⌥↓ on a slot out of view shows it",
            |stage| {
                stage.wheel(&stage.slot(1), -1200.0)?;
                stage.press(OPTION, Key::DownArrow)
            },
            |stage| stage.settled() && on_slot(stage, 1, "slot 2"),
        ),
        // The other ways to start one.
        step(
            "from playback history",
            |stage| {
                for row in [2, 4, 2] {
                    let id = stage.row(row).id;
                    stage
                        .backend
                        .run("recordPlayback", json!({"id": id.as_str()}))?;
                }
                stage.command("set-from-history");
                Ok(())
            },
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Workspace>();
                view.get_form_title() == "New set"
                    && view.get_form_description().contains("in the order played")
            },
        ),
        step(
            "has every play in order",
            |stage| {
                stage.ui().global::<Workspace>().invoke_submit_form();
                Ok(())
            },
            |stage| {
                let played = [2, 4, 2].map(|row| stage.row(row).title.to_string());
                stage
                    .ui()
                    .global::<Sets>()
                    .get_name()
                    .starts_with("Played ")
                    && stage.titles().ends_with(&played)
            },
        ),
        step(
            "from a selection",
            |stage| {
                stage
                    .ui()
                    .global::<Workspace>()
                    .invoke_select(0, false, false);
                stage.command("create-set");
                stage
                    .ui()
                    .global::<Workspace>()
                    .invoke_change_form(0, "Warm up".into());
                stage.ui().global::<Workspace>().invoke_submit_form();
                Ok(())
            },
            |stage| {
                stage.ui().global::<Sets>().get_name() == "Warm up"
                    && stage.titles() == [stage.row(0).title.as_str()]
            },
        ),
        step(
            "the shortcuts name the set's keys",
            |stage| {
                stage.command("shortcuts");
                Ok(())
            },
            |stage| {
                stage
                    .ui()
                    .global::<Workspace>()
                    .get_form_shortcuts()
                    .iter()
                    .any(|section| section.title == "Set")
            },
        ),
        step(
            "Escape closes them",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SHORTCUTS_SCREENSHOT")?;
                stage.press(&[], Key::Escape)
            },
            |stage| stage.ui().global::<Workspace>().get_form_title().is_empty(),
        ),
        step(
            "an open set that is deleted closes its tab",
            |stage| {
                let id = stage.controller.sets().open_id().context("No open set.")?;
                stage.backend.run("deleteSet", json!({"id": id}))?;
                stage.controller.refresh();
                Ok(())
            },
            |stage| {
                let ui = stage.ui();
                ui.global::<Sets>().get_open_id().is_empty()
                    && !ui.global::<Sets>().get_shown()
                    && stage.notice() == "“Warm up” no longer exists."
                    && find(&ui, "Set, ").is_none()
            },
        ),
        step(
            "a loop past the guessed end of a track is kept until the real end is known",
            |stage| {
                stage.keep(Vec::new());
                let Some(track) = track_without_a_length(stage)? else {
                    return Ok(());
                };
                stage.keep(vec![string(&track, "id").to_owned()]);
                let playback = stage.controller.playback().context("No deck.")?;
                playback.load(&track);
                stage.ui().global::<Deck>().invoke_activate_cue(0);
                let wanted = (Some((20.0, 40.0)), false);
                ensure!(playback.loop_and_record() == wanted, "The cue: {:?}", playback.loop_and_record());
                playback.play_at(&track, 20.0, Some(40.0));
                ensure!(playback.loop_and_record() == wanted, "The marker: {:?}", playback.loop_and_record());
                Ok(())
            },
            |stage| {
                let kept = stage.kept.borrow();
                let Some(id) = kept.first() else { return true };
                let Some(playback) = stage.controller.playback() else { return false };
                let end = playback.loop_and_record().0.map_or(0.0, |(_, end)| end);
                let plays = stage.backend.run("recentPlays", json!({})).unwrap_or_default();
                (end - 30.0).abs() < 0.1 && plays.to_string().contains(id.as_str())
            },
        ),
        step(
            "a set to quit with",
            |stage| {
                let id = string(&stage.saved("Friday"), "id").to_owned();
                stage.controller.open_set(&id);
                Ok(())
            },
            |stage| stage.settled(),
        ),
        step(
            "a track on the deck to quit with",
            |stage| {
                stage.ui().global::<Deck>().invoke_play_id(stage.row(0).id);
                Ok(())
            },
            |stage| {
                let ui = stage.ui();
                let deck = ui.global::<Deck>();
                deck.get_track_id() == stage.row(0).id && deck.get_ready_for_cues()
            },
        ),
        // Last, because the library is closed after it.
        step(
            "two quick adds and deck edits, then quitting",
            |stage| {
                stage.add_two();
                let ui = stage.ui();
                let deck = ui.global::<Deck>();
                // Enough before the last one that it still waits when the library closes.
                for _ in 0..300 {
                    deck.invoke_set_cue(7, false);
                    deck.set_saving_cues(false);
                }
                deck.invoke_set_beat_one();
                stage.controller.finish();
                // At once, because the process may end now.
                let track = stage.backend.run("getTrack", json!({"id": deck.get_track_id().as_str()}))?;
                ensure!(
                    array(&track["grid"]).iter().any(|marker| marker["gridEdited"] == true),
                    "The last deck edit was not saved."
                );
                Ok(())
            },
            |stage| titles(&stage.saved("Friday")) == *stage.kept.borrow(),
        ),
    ]
}
