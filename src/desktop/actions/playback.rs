//! `--playback-test`: the real window playing a generated track in silence, checking that
//! the zoomed waveform moves steadily and with the sound.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    f32::consts::TAU,
    fs,
    io::{BufWriter, Write},
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use openlib::DetailWave;
use serde_json::json;
use slint::{
    ComponentHandle, LogicalPosition, LogicalSize, Model, RenderingState, Timer, TimerMode,
    platform::{PointerEventButton, WindowEvent},
};

use super::{super::focus::find, Controller, Deck, MainWindow, Workspace};

const RATE: u32 = 44_100;
const SECONDS: u32 = 90;
const WINDOW: (f32, f32) = (1280.0, 800.0);
const RUN_LIMIT: Duration = Duration::from_secs(60);
const STEP_LIMIT: Duration = Duration::from_secs(8);
/// Long enough after a start for the clock to settle.
const SETTLE: Duration = Duration::from_millis(1200);
const STEADY: Duration = Duration::from_secs(12);
/// The moment in the screenshots: a kick comes in just after it.
const SHOWN: f32 = 40.2;

/// A kick on every beat at 120 BPM, a bass line, and hats between the beats.
fn sample(index: u32) -> f32 {
    let time = index as f32 / RATE as f32;
    let beat = time % 0.5;
    let kick =
        (TAU * (48.0 * beat + 6.0 * (1.0 - (-beat * 30.0).exp()))).sin() * (-beat * 9.0).exp();
    let bass = (TAU * 82.4 * (time % 1.0)).sin() * (beat * 4.0).min(1.0);
    let off = (time + 0.25) % 0.5;
    let grain = (index.wrapping_mul(2_654_435_761) >> 16) as f32 / 32_768.0 - 1.0;
    // The level rises over 16 seconds so that the whole track has a shape.
    let level = 0.4 + 0.6 * (time % 16.0) / 16.0;
    (0.6 * kick + 0.22 * bass + 0.16 * grain * (-off * 45.0).exp()) * level
}

pub(in crate::desktop) fn generate(directory: &Path) -> Result<()> {
    let count = RATE * SECONDS;
    let samples: Vec<f32> = (0..count).map(sample).collect();
    let path = directory.join("pulse.wav");
    let mut file = BufWriter::new(fs::File::create(&path)?);
    file.write_all(b"RIFF")?;
    file.write_all(&(count * 2 + 36).to_le_bytes())?;
    file.write_all(b"WAVEfmt ")?;
    for field in [16, 0x1_0001, RATE, RATE * 2, 0x10_0002] {
        file.write_all(&field.to_le_bytes())?;
    }
    file.write_all(b"data")?;
    file.write_all(&(count * 2).to_le_bytes())?;
    for sample in &samples {
        file.write_all(&((sample * f32::from(i16::MAX)) as i16).to_le_bytes())?;
    }
    file.into_inner()?.sync_all()?;

    // The saved waveform, 100 bins a second.
    let wave = DetailWave::from_samples(samples.iter().copied(), RATE);
    let peak = |span: &[[i16; 2]]| {
        let loudest = span
            .iter()
            .flatten()
            .map(|value| value.unsigned_abs())
            .max();
        f32::from(loudest.unwrap_or(0)) / f32::from(i16::MAX)
    };
    let saved: Vec<u8> = wave
        .extremes()
        .chunks(DetailWave::EXTREMES_PER_SECOND as usize / 100)
        .enumerate()
        .flat_map(|(bin, span)| {
            let mut levels = [peak(span), 0.0, 0.0, 0.0];
            for index in bin * 10..(bin * 10 + 10).min(wave.band_count()) {
                for (level, band) in levels[1..].iter_mut().zip(wave.bands(index)) {
                    *level = level.max(band);
                }
            }
            levels.map(|level| (level * 255.0).round() as u8)
        })
        .collect();
    let peaks: Vec<f32> = wave.extremes().chunks(1200).map(peak).collect();

    // Nothing may be heard.
    fs::write(
        directory.join("deck-settings.json"),
        json!({"volume": 0.0, "snap": true, "palette": 0, "version": 1}).to_string(),
    )?;
    let file = path.to_str().context("Temporary path is not text.")?;
    let data = json!({
        "id": "pulse", "path": file, "title": "Pulse", "artist": "Playback test", "album": "",
        "genre": "", "bpm": 120, "key": "8A", "duration": SECONDS, "rating": 0,
        "cues": [{"time": 20.0, "end": 20.5, "type": "loop", "name": "Loop", "slot": 0,
            "color": "#22d3ee"}],
        "grid": [{"time": 0.0, "bpm": 120.0, "beat": 1}], "tags": [], "archived": false,
        "comment": "", "year": 2026, "incoming": false, "addedAt": "2026-01-01T00:00:00Z",
        "peaks": peaks, "waveformVersion": 1,
    });
    let db = rusqlite::Connection::open(directory.join("library.sqlite"))?;
    db.execute(
        "INSERT INTO tracks (id, path, data) VALUES (?, ?, ?)",
        rusqlite::params!["pulse", file, data.to_string()],
    )?;
    db.execute(
        "INSERT INTO waveform_details VALUES (?, ?, 1, ?, 100, ?)",
        rusqlite::params!["pulse", file, i64::from(SECONDS), saved],
    )?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum Step {
    /// Starts the track and waits for its decoded waveform.
    Start,
    OpenPrepare,
    /// One zoom level closer.
    ZoomIn,
    Follow,
    /// Lets the player settle, then compares its clock with the device's.
    Clock(&'static str),
    Steady,
    Pause,
    Resume,
    SeekPaused(f32),
    SeekPlaying(f32),
    Loop,
    Screenshot(&'static str),
}

const SCRIPT: [Step; 21] = [
    Step::Start,
    Step::Clock("play"),
    Step::OpenPrepare,
    Step::Pause,
    Step::SeekPaused(SHOWN),
    Step::Screenshot("8s"),
    Step::ZoomIn,
    Step::ZoomIn,
    Step::ZoomIn,
    Step::Screenshot("1s"),
    Step::Follow,
    Step::Resume,
    Step::Clock("pause, seek, resume"),
    Step::Steady,
    Step::Pause,
    Step::Resume,
    Step::Clock("resume"),
    Step::SeekPlaying(60.0),
    Step::Clock("live seek"),
    Step::Loop,
    Step::Clock("loop"),
];

struct Frame {
    start: Instant,
    end: Instant,
    position: f64,
    covered: bool,
}

struct Run {
    controller: Controller,
    ui: slint::Weak<MainWindow>,
    steps: VecDeque<Step>,
    frames: Rc<RefCell<Vec<Frame>>>,
    /// When the current step began to wait, once it has acted.
    acted: Option<Instant>,
    seen: usize,
    note: f64,
    clocks: Vec<(&'static str, f64, f64)>,
    steady: std::ops::Range<usize>,
    idle_frames: usize,
}

impl Run {
    /// Does the next thing in the script. `Ok(true)` once nothing is left.
    fn advance(&mut self) -> Result<bool> {
        let Some(&step) = self.steps.front() else {
            return Ok(true);
        };
        let ui = self.ui.upgrade().context("The window disappeared.")?;
        let deck = ui.global::<Deck>();
        let playback = self.controller.playback().context("There is no player.")?;
        let first = self.acted.is_none();
        let waited = self.acted.get_or_insert_with(Instant::now).elapsed();
        if step != Step::Steady {
            ensure!(
                waited < STEP_LIMIT,
                "Step {} timed out.",
                SCRIPT.len() - self.steps.len()
            );
        }
        let done = match step {
            Step::Start => {
                let view = ui.global::<Workspace>();
                if !view.get_ready() || view.get_tracks().row_count() == 0 {
                    // Keep waiting for the table, and act when it is there.
                    self.acted = None;
                    return Ok(false);
                }
                if first {
                    view.invoke_play(0);
                    ensure!(deck.get_playing(), "Playback did not start.");
                }
                playback.detail_state().1
            }
            Step::OpenPrepare => {
                if first {
                    deck.invoke_toggle_preparation();
                }
                playback.detail_state().0
            }
            Step::ZoomIn => {
                if first {
                    self.note = f64::from(deck.get_view_span());
                    deck.set_pinch_x(-1.0);
                    deck.set_pinch_direction(1);
                    deck.set_pinch_nonce(deck.get_pinch_nonce().wrapping_add(1));
                }
                f64::from(deck.get_view_span()) < self.note && playback.detail_state().0
            }
            Step::Follow => {
                // Zooming by pinching stopped it.
                let window = ui.window();
                let (_, [left, top, width, height]) = find(&ui, "Follow playhead")
                    .context("There is no Follow button in the window.")?;
                let position = LogicalPosition::new(left + width / 2.0, top + height / 2.0);
                let button = PointerEventButton::Left;
                window.dispatch_event_with_result(WindowEvent::PointerMoved { position })?;
                window
                    .dispatch_event_with_result(WindowEvent::PointerPressed { position, button })?;
                window.dispatch_event_with_result(WindowEvent::PointerReleased {
                    position,
                    button,
                })?;
                window.dispatch_event_with_result(WindowEvent::PointerExited)?;
                true
            }
            Step::Pause => {
                if first {
                    let drawn = deck.get_position();
                    deck.invoke_toggle();
                    ensure!(!deck.get_playing(), "Playback did not pause.");
                    ensure!(
                        deck.get_position() == drawn,
                        "Pausing moved the picture by {:.1} ms.",
                        (deck.get_position() - drawn) * 1000.0
                    );
                }
                if waited < Duration::from_millis(500) {
                    self.seen = self.frames.borrow().len();
                }
                if waited < Duration::from_millis(1500) {
                    false
                } else {
                    let idle = self.frames.borrow().len() - self.seen;
                    self.idle_frames = self.idle_frames.max(idle);
                    true
                }
            }
            Step::Resume => {
                let resting = deck.get_position();
                deck.invoke_toggle();
                ensure!(deck.get_playing(), "Playback did not resume.");
                let moved = deck.get_position() - resting;
                ensure!(
                    (0.0..0.02).contains(&moved),
                    "Resuming moved the picture by {moved} s."
                );
                true
            }
            Step::SeekPaused(target) => {
                deck.invoke_seek_seconds(target);
                ensure!(deck.get_position() == target, "The seek missed its target.");
                true
            }
            Step::SeekPlaying(target) => {
                let began = Instant::now();
                deck.invoke_seek_seconds(target);
                let call = millis(began.elapsed());
                let (raw, _, _) = playback.clocks().context("There is no player.")?;
                let silence = call + (f64::from(target) - raw).max(0.0) * 1000.0;
                println!(
                    "live seek: {call:.1} ms on the UI thread, {silence:.1} ms until the new sound"
                );
                ensure!(deck.get_playing(), "The seek stopped playback.");
                true
            }
            Step::Loop => {
                if first {
                    deck.invoke_activate_cue(0);
                }
                let position = deck.get_position();
                ensure!(
                    (20.0..=20.6).contains(&position),
                    "The loop is at {position:.3} s."
                );
                // About three rounds.
                waited > Duration::from_millis(1700)
            }
            Step::Clock(name) => {
                let settled = if name == "loop" {
                    // Each round starts the clock afresh, so any moment past the start counts.
                    Duration::from_millis(0)
                } else {
                    SETTLE
                };
                let (raw, device, latency) = playback.clocks().context("There is no player.")?;
                if first {
                    // Not a number, and so a failure, until it is measured.
                    self.clocks.push((name, f64::NAN, latency));
                }
                if waited >= settled && device > 0.1 + if name == "loop" { 20.0 } else { 0.0 } {
                    let entry = self.clocks.last_mut().context("There is no entry.")?;
                    let error = (raw - device) * 1000.0;
                    if entry.1.is_nan() || error.abs() > entry.1.abs() {
                        entry.1 = error;
                    }
                }
                waited > settled + Duration::from_millis(500)
            }
            Step::Steady => {
                if first {
                    let start = self.frames.borrow().len();
                    self.steady = start..start;
                    ensure!(
                        deck.get_view_span() == 1.0,
                        "The view shows {} s.",
                        deck.get_view_span()
                    );
                }
                self.steady.end = self.frames.borrow().len();
                let middle = deck.get_view_start() + deck.get_view_span() / 2.0;
                ensure!(
                    (middle - deck.get_position()).abs() < 0.05,
                    "The view does not follow the playhead. Was the Follow button clicked?"
                );
                let done = waited > STEADY;
                ensure!(
                    !done || self.steady.len() > 100,
                    "Too few frames were drawn. Is the window in view?"
                );
                done
            }
            Step::Screenshot(name) => {
                // The detail arrives a moment after a seek.
                if !playback.detail_state().0 || waited < Duration::from_millis(300) {
                    return Ok(false);
                }
                if let Some(directory) = std::env::var_os("OPENLIB_PLAYBACK_SCREENSHOTS") {
                    let pixels = ui.window().take_snapshot()?;
                    image::save_buffer(
                        Path::new(&directory).join(format!("{name}.png")),
                        pixels.as_bytes(),
                        pixels.width(),
                        pixels.height(),
                        image::ColorType::Rgba8,
                    )?;
                }
                true
            }
        };
        if done {
            self.steps.pop_front();
            self.acted = None;
        }
        Ok(false)
    }
}

fn millis(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

/// The median, the 95th percentile and the largest.
fn spread(values: impl Iterator<Item = f64>) -> (f64, f64, f64) {
    let mut sorted: Vec<f64> = values.collect();
    sorted.sort_by(f64::total_cmp);
    let at = |share: usize| {
        sorted
            .get(sorted.len().saturating_sub(1) * share / 100)
            .copied()
            .unwrap_or(f64::NAN)
    };
    (at(50), at(95), at(100))
}

/// The speed of the straight line through `(time, position)` and each point's distance to
/// it. macOS plays 44.1 kHz files 0.13 % fast on a 48 kHz output, sound and clock alike,
/// so a fixed speed of 1 would show that as an error.
fn line_errors(points: &[(f64, f64)]) -> (f64, Vec<f64>) {
    let count = points.len() as f64;
    let time = points.iter().map(|point| point.0).sum::<f64>() / count;
    let position = points.iter().map(|point| point.1).sum::<f64>() / count;
    let covariance: f64 = points.iter().map(|p| (p.0 - time) * (p.1 - position)).sum();
    let variance: f64 = points.iter().map(|p| (p.0 - time).powi(2)).sum();
    let speed = covariance / variance;
    let errors = points
        .iter()
        .map(|p| (p.1 - position - speed * (p.0 - time)).abs())
        .collect();
    (speed, errors)
}

/// Prints every measurement against its limit and returns the names of those missed.
fn report(run: &Run) -> Vec<String> {
    let frames = run.frames.borrow();
    let steady = &frames[run.steady.clone()];
    // Frames start on the display's own beat. When they end varies with the drawing.
    let first = steady[0].start;
    let gaps = spread(
        steady
            .windows(2)
            .map(|pair| millis(pair[1].start - pair[0].start)),
    );
    let draws = spread(steady.iter().map(|frame| millis(frame.end - frame.start)));
    let points: Vec<(f64, f64)> = steady
        .iter()
        .map(|frame| (millis(frame.start - first), frame.position * 1000.0))
        .collect();
    let (speed, errors) = line_errors(&points);
    let errors = spread(errors.into_iter());
    let steps = spread(
        steady
            .windows(2)
            .map(|pair| (pair[1].position - pair[0].position) * 1000.0),
    );
    let uncovered = steady.iter().filter(|frame| !frame.covered).count();
    println!(
        "{} frames at 1 s zoom\n  (median, p95, worst in ms)\n  shown position against a steady clock {errors:.2?}\n  frame gap {gaps:.2?}\n  drawing {draws:.2?}\n  position step {steps:.2?}",
        steady.len()
    );
    let mut checks = vec![
        // The position set by a 16 ms timer again, as it used to be, gives 0.8 to 1.4 ms.
        (
            "shown position against a steady clock, p95 ms".to_owned(),
            errors.1,
            0.6,
        ),
        (
            "playback speed off by, %".to_owned(),
            (speed - 1.0).abs() * 100.0,
            0.3,
        ),
        ("frame gap, p95 ms".to_owned(), gaps.1, 18.5),
        (
            "frames with a gap in the detail".to_owned(),
            uncovered as f64,
            0.0,
        ),
        (
            "frames drawn in a paused second".to_owned(),
            run.idle_frames as f64,
            5.0,
        ),
    ];
    checks.extend(run.clocks.iter().map(|(name, error, _)| {
        (
            format!("clock against the device after {name}, ms"),
            error.abs(),
            5.0,
        )
    }));
    println!("\n{:<60}{:>10}{:>10}", "Measurement", "measured", "limit");
    let mut missed = Vec::new();
    for (name, value, limit) in checks {
        let pass = value <= limit;
        println!(
            "{name:<60}{value:>10.2}{limit:>10.1}  {}",
            if pass { "pass" } else { "FAIL" }
        );
        if !pass {
            missed.push(name);
        }
    }
    if let Some((_, _, latency)) = run.clocks.last() {
        println!("output latency {:.1} ms", latency * 1000.0);
    }
    missed
}

pub(in crate::desktop) fn run_playback(
    controller: &Controller,
    ui: &MainWindow,
    directory: &Path,
) -> Result<()> {
    let library = directory.to_path_buf();
    std::thread::spawn(move || {
        std::thread::sleep(RUN_LIMIT);
        eprintln!("The playback test did not finish within {RUN_LIMIT:?}.");
        // Exiting here skips the temporary directory's own clean-up.
        let _ = fs::remove_dir_all(library);
        std::process::exit(2);
    });
    controller.state().borrow_mut().analysis_paused = true;
    ui.window().set_size(LogicalSize::new(WINDOW.0, WINDOW.1));

    let frames = Rc::new(RefCell::new(Vec::new()));
    let drawn = frames.clone();
    let began = Cell::new(Instant::now());
    let weak = ui.as_weak();
    let player = controller.clone();
    ui.window()
        .set_rendering_notifier(move |state, _| {
            if let RenderingState::BeforeRendering = state {
                began.set(Instant::now());
            }
            if let RenderingState::AfterRendering = state
                && let Some(ui) = weak.upgrade()
            {
                drawn.borrow_mut().push(Frame {
                    start: began.get(),
                    end: Instant::now(),
                    position: ui.global::<Deck>().get_position().into(),
                    covered: player
                        .playback()
                        .is_some_and(|playback| playback.detail_state().0),
                });
            }
        })
        .map_err(|error| anyhow::anyhow!("Frames cannot be timed: {error:?}"))?;

    let run = Rc::new(RefCell::new(Run {
        controller: controller.clone(),
        ui: ui.as_weak(),
        steps: SCRIPT.into(),
        frames,
        acted: None,
        seen: 0,
        note: 0.0,
        clocks: Vec::new(),
        steady: 0..0,
        idle_frames: 0,
    }));
    let outcome = Rc::new(Cell::new(None));
    let driver = Timer::default();
    let driven = run.clone();
    let finished = outcome.clone();
    driver.start(
        TimerMode::Repeated,
        Duration::from_millis(40),
        move || match driven.borrow_mut().advance() {
            Ok(false) => {}
            value => {
                finished.set(Some(value));
                let _ = slint::quit_event_loop();
            }
        },
    );
    ui.run()?;
    driver.stop();
    outcome
        .take()
        .context("The playback test ended before completion.")??;
    let missed = report(&run.borrow());
    if !missed.is_empty() {
        bail!("Playback test missed: {}.", missed.join("; "));
    }
    println!("Playback test passed.");
    Ok(())
}
