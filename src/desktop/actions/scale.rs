//! `--scale-test`: the real window on a generated library of 10,000 tracks, measured.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    fs,
    io::{Cursor, Write},
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use rayon::prelude::*;
use serde_json::json;
use slint::{
    ComponentHandle, LogicalPosition, LogicalSize, Model, RenderingState, SharedString, Timer,
    TimerMode,
    platform::{Key, PointerEventButton, WindowEvent},
};

use super::{Controller, MainWindow, Workspace};
use crate::desktop::{Sets, TableLayout};

const TRACKS: usize = 10_000;
/// Distinct audio files with artwork. The other tracks are clones of them.
const SOURCES: usize = 200;
const WINDOW: (f32, f32) = (1280.0, 800.0);
const ROW: f32 = 48.0;
/// At the end of the list the first row in view is past this one.
const LAST_TOP: usize = TRACKS - 20;
const RUN_LIMIT: Duration = Duration::from_secs(100);
const SETTLE_LIMIT: Duration = Duration::from_secs(10);
/// Places visited so that more than 2,000 covers are decoded.
const WALK_VIEWS: usize = 70;
const WALK_START: usize = 1000;
const WALK_STRIDE: usize = 40;
/// As many as a set can hold, less one to add.
const SLOTS: usize = 999;
// Where the controls sit in a window of that size.
const HEADER_Y: f32 = 130.0;
const ROW_Y: f32 = 265.0;
const CHECKBOX_X: f32 = 223.0;
const TITLE_X: f32 = 292.0;
const BPM_X: f32 = 745.0;
const ROWS_TOP: f32 = 146.0;
const COVER_X: f32 = 253.0;
const WAVE_X: std::ops::Range<usize> = 456..686;

const WORDS: [&str; 16] = [
    "velvet", "signal", "harbor", "static", "ember", "orbit", "paper", "neon", "drift", "hollow",
    "mirror", "copper", "vapor", "summit", "prism", "tidal",
];
const GENRES: [&str; 8] = [
    "House", "Techno", "Disco", "Breaks", "Trance", "Electro", "Garage", "Ambient",
];

fn missing_file(index: usize) -> bool {
    index % 500 == 3
}

fn corrupt_file(index: usize) -> bool {
    index % 500 == 5
}

fn untagged(index: usize) -> bool {
    index % 20 == 7
}

/// The flat colour of a source's artwork: 216 colours, 40 levels apart.
fn colour(source: usize) -> [u8; 3] {
    [source % 6, source / 6 % 6, source / 36 % 6].map(|step| step as u8 * 40 + 24)
}

fn expected_colour(index: usize) -> Option<[u8; 3]> {
    (!missing_file(index) && !corrupt_file(index) && !untagged(index))
        .then(|| colour(index % SOURCES))
}

fn noise(seed: u64) -> impl Iterator<Item = u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    std::iter::repeat_with(move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 24) as u8
    })
}

fn wav(path: &Path) -> Result<()> {
    let samples = 2000u32;
    let mut file = fs::File::create(path)?;
    file.write_all(b"RIFF")?;
    file.write_all(&(samples * 2 + 36).to_le_bytes())?;
    file.write_all(b"WAVEfmt ")?;
    file.write_all(&16u32.to_le_bytes())?;
    file.write_all(&[1, 0, 1, 0])?;
    file.write_all(&22050u32.to_le_bytes())?;
    file.write_all(&44100u32.to_le_bytes())?;
    file.write_all(&[2, 0, 16, 0])?;
    file.write_all(b"data")?;
    file.write_all(&(samples * 2).to_le_bytes())?;
    file.write_all(&vec![0; samples as usize * 2])?;
    Ok(())
}

fn artwork(source: usize) -> Result<Vec<u8>> {
    let base = colour(source);
    let mut grain = noise(source as u64 + 1);
    let image = image::RgbImage::from_fn(500, 500, |_, _| {
        let shade = i16::from(grain.next().unwrap_or_default() % 33) - 16;
        image::Rgb(base.map(|level| (i16::from(level) + shade).clamp(0, 255) as u8))
    });
    let mut bytes = Vec::new();
    image.write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Jpeg)?;
    Ok(bytes)
}

fn tagged(path: &Path, picture: Vec<u8>) -> Result<()> {
    use lofty::{
        config::WriteOptions,
        picture::Picture,
        tag::{Tag, TagExt, TagType},
    };
    wav(path)?;
    let mut tag = Tag::new(TagType::Id3v2);
    tag.push_picture(Picture::from_reader(&mut Cursor::new(picture))?);
    tag.save_to_path(path, WriteOptions::default())?;
    Ok(())
}

pub(in crate::desktop) fn generate(directory: &Path) -> Result<()> {
    let started = Instant::now();
    let sources = directory.join("sources");
    let audio = directory.join("audio");
    fs::create_dir_all(&sources)?;
    fs::create_dir_all(&audio)?;
    (0..SOURCES)
        .into_par_iter()
        .try_for_each(|source| tagged(&sources.join(format!("{source}.wav")), artwork(source)?))?;
    let plain = sources.join("plain.wav");
    wav(&plain)?;
    let path = |index: usize| audio.join(format!("{index:05}.wav"));
    (0..TRACKS).into_par_iter().try_for_each(|index| {
        if missing_file(index) {
            return Ok(());
        }
        if corrupt_file(index) {
            return fs::write(path(index), b"not audio").map_err(anyhow::Error::from);
        }
        let source = if untagged(index) {
            plain.clone()
        } else {
            sources.join(format!("{}.wav", index % SOURCES))
        };
        fs::copy(source, path(index))?;
        Ok(())
    })?;

    // Noise under a slowly changing level, so that waveforms have shape.
    let samples: Vec<u8> = noise(7)
        .take(1 << 20)
        .enumerate()
        .map(|(index, level)| (usize::from(level) * (2 + index / 2400 * 7 % 9) / 10) as u8)
        .collect();
    let mut db = rusqlite::Connection::open(directory.join("library.sqlite"))?;
    let write = db.transaction()?;
    {
        let mut track = write.prepare("INSERT INTO tracks (id, path, data) VALUES (?, ?, ?)")?;
        let mut wave =
            write.prepare("INSERT INTO waveform_details VALUES (?, ?, 1, ?, 100, ?)")?;
        for index in 0..TRACKS {
            let id = format!("t{index:05}");
            let file = path(index);
            let file = file.to_str().context("Temporary path is not text.")?;
            let seconds = 150 + index * 37 % 240;
            let cues: Vec<_> = (0..index % 5)
                .map(|slot| {
                    json!({"time": slot * 16, "type": "cue", "name": "Cue", "slot": slot,
                        "color": "#22d3ee"})
                })
                .collect();
            let data = json!({
                "id": id, "path": file,
                "title": format!("{} {} {index:05}", WORDS[index % 16], WORDS[index / 16 % 16]),
                "artist": format!("{} {}", WORDS[index * 7 % 16], WORDS[index * 3 % 13]),
                "album": format!("{} sessions", WORDS[index % 11]),
                "genre": GENRES[index % 8], "bpm": 90 + index * 13 % 90,
                "key": format!("{}{}", index % 12 + 1, if index % 2 == 0 { "A" } else { "B" }),
                "duration": seconds, "rating": index % 6, "cues": cues, "grid": [],
                "tags": [WORDS[index % 9], WORDS[index % 7]], "archived": false,
                "comment": "", "year": 1990 + index % 35, "incoming": false,
                "addedAt": "2026-01-01T00:00:00Z",
                "peaks": (0..200).map(|peak| f64::from(samples[index + peak]) / 255.0)
                    .collect::<Vec<_>>(),
            });
            track.execute(rusqlite::params![id, file, data.to_string()])?;
            let length = seconds * 100 * 4;
            let offset = index * 101 % (samples.len() - length);
            wave.execute(rusqlite::params![
                id,
                file,
                seconds as i64,
                &samples[offset..offset + length]
            ])?;
        }
    }
    write.commit()?;
    println!(
        "Generated {TRACKS} tracks in {:.1} s.",
        started.elapsed().as_secs_f32()
    );
    Ok(())
}

#[derive(Clone, Copy)]
enum Input {
    Wheel(f32),
    /// Scrolls until the given row is at the top.
    WheelTo(usize),
    Key(Key, bool),
    Type(char),
    Command(char),
    Click(f32, f32),
}

#[derive(Clone, Copy, PartialEq)]
enum Sample {
    Wheel,
    Arrow,
    Other,
}

#[derive(Clone, Copy)]
enum Step {
    Ready,
    /// One event, timed around its dispatch.
    Send(Input, Sample),
    /// One event, timed until the frame that shows its result.
    Action(&'static str, Input),
    /// Waits for every row in view to have its cover and waveform.
    Settle(&'static str),
    /// The first row in view lies between these two.
    At(usize, usize),
    /// The window's pixels show each row's own artwork and a waveform. Needs a row at the very top.
    Drawn,
    Scrolling(bool),
    Expect(&'static str, fn(&Workspace) -> bool),
    /// The given row's artwork, decoded earlier, has been let go.
    Released(usize),
    Memory(usize),
    Screenshot,
    /// Creates a set of this many slots.
    MakeSet(usize),
    /// Does something to the open set, then waits until the library has answered and it is
    /// drawn. Counts the longest time the UI thread was busy.
    Set(&'static str, fn(&Controller, &MainWindow)),
    SetDone(&'static str, u64),
}

#[derive(Default)]
struct Frames {
    started: Cell<Option<Instant>>,
    count: Cell<u64>,
    last_end: Cell<Option<Instant>>,
    scrolling: Cell<bool>,
    times: RefCell<Vec<Duration>>,
}

#[derive(Default)]
struct Measures {
    wheel: Vec<Duration>,
    arrow: Vec<Duration>,
    /// Gaps between heartbeats while scrolling: layout, drawing and presenting included.
    gaps: Vec<Duration>,
    /// Time until the view was complete.
    settles: Vec<(&'static str, Duration)>,
    actions: Vec<(&'static str, Duration)>,
    /// The longest gap between heartbeats in each step with the long set.
    set: Vec<(&'static str, Duration)>,
    memory: [u64; 3],
}

struct Run {
    controller: Controller,
    ui: slint::Weak<MainWindow>,
    steps: VecDeque<Step>,
    frames: Rc<Frames>,
    measures: Measures,
    since: Instant,
    /// The frame count and start of an action awaiting its frame.
    awaiting: Option<(&'static str, u64, Instant)>,
    long_set: Rc<RefCell<Option<serde_json::Value>>>,
    busy: Duration,
}

fn script() -> VecDeque<Step> {
    use Input::{Click, Command, Key as Press, Type, Wheel, WheelTo};
    use Sample::{Arrow, Other};
    let mut steps = VecDeque::from([Step::Ready, Step::Settle("first load"), Step::At(0, 0), Step::Drawn, Step::Screenshot]);
    let mut add = |step| steps.push_back(step);
    // Focuses the table by clicking a title.
    add(Step::Send(Click(340.0, ROW_Y), Other));
    add(Step::Expect("a click selects one row", |view| {
        view.get_selection_count() == 1
    }));
    for (label, input, row) in [
        ("End, unseen", Press(Key::End, false), LAST_TOP),
        ("Home", Press(Key::Home, false), 0),
        ("jump to row 5000", WheelTo(5000), 5000),
        ("jump to row 2500", WheelTo(2500), 2500),
        ("jump to row 7500", WheelTo(7500), 7500),
    ] {
        add(Step::Send(input, Other));
        add(Step::Settle(label));
        if row == LAST_TOP {
            add(Step::At(row, TRACKS));
        } else {
            add(Step::At(row, row));
            add(Step::Drawn);
        }
    }
    add(Step::Send(Press(Key::Home, false), Other));
    add(Step::Settle("Home"));

    // The wheel leaves the cursor where it was. The keyboard brings its row back into view.
    add(Step::Send(WheelTo(500), Other));
    add(Step::Settle("away from the cursor"));
    add(Step::At(500, 500));
    add(Step::Expect("scrolling keeps the cursor", |view| {
        view.get_cursor_index() == 0
    }));
    add(Step::Send(Command('f'), Other));
    add(Step::Send(Press(Key::Escape, false), Other));
    add(Step::Settle("back at the cursor"));
    add(Step::At(0, 0));

    // Viewing more artwork than the cache holds forces it to let some go.
    for view in 0..WALK_VIEWS {
        add(Step::Send(WheelTo(WALK_START + view * WALK_STRIDE), Other));
        add(Step::Settle("walk"));
    }
    add(Step::Released(WALK_START));
    add(Step::Send(Press(Key::Home, false), Other));
    add(Step::Settle("Home"));

    add(Step::Scrolling(true));
    for _ in 0..180 {
        add(Step::Send(Wheel(-96.0), Sample::Wheel));
    }
    add(Step::Settle("after steady scroll"));
    add(Step::At(360, 360));
    add(Step::Scrolling(false));
    add(Step::Send(Press(Key::Home, false), Other));
    add(Step::Settle("Home"));

    let flings = (TRACKS as f32 * ROW / 2400.0).ceil() as usize + 1;
    for (pass, delta, label, row) in [
        (1, -2400.0, "fling to end", LAST_TOP),
        (2, 2400.0, "fling to start", 0),
    ] {
        add(Step::Scrolling(true));
        for _ in 0..flings {
            add(Step::Send(Wheel(delta), Sample::Wheel));
        }
        add(Step::Settle(label));
        add(Step::At(row, if row == 0 { 0 } else { TRACKS }));
        add(Step::Scrolling(false));
        add(Step::Memory(pass));
    }
    add(Step::Send(Press(Key::End, false), Other));
    add(Step::Settle("End, seen"));
    add(Step::At(LAST_TOP, TRACKS));
    add(Step::Send(Press(Key::Home, false), Other));
    add(Step::Settle("Home, seen"));

    add(Step::Scrolling(true));
    for _ in 0..150 {
        add(Step::Send(Press(Key::DownArrow, true), Arrow));
    }
    for _ in 0..50 {
        add(Step::Send(Press(Key::UpArrow, true), Arrow));
    }
    for _ in 0..15 {
        add(Step::Send(Press(Key::PageDown, true), Other));
    }
    add(Step::Settle("after key repeat"));
    add(Step::At(200, 400));
    add(Step::Scrolling(false));
    add(Step::Send(Press(Key::Home, false), Other));
    add(Step::Settle("Home"));

    add(Step::Send(Command('f'), Other));
    for letter in "velvet orbit".chars() {
        add(Step::Action("search keystroke", Type(letter)));
    }
    add(Step::Expect("typing searched", |view| {
        view.get_query() == "velvet orbit" && view.get_tracks().row_count() < TRACKS
    }));
    add(Step::Settle("search result"));
    add(Step::Action("search clear", Press(Key::Escape, false)));
    add(Step::Expect("Escape cleared the search", |view| {
        view.get_query().is_empty() && view.get_tracks().row_count() == TRACKS
    }));
    add(Step::Settle("search cleared"));

    for _ in 0..2 {
        add(Step::Action("sort change", Click(BPM_X, HEADER_Y)));
    }
    add(Step::Expect("the BPM header sorts", |view| {
        view.get_sort_field() == "bpm" && view.get_sort_descending()
    }));
    add(Step::Settle("sorted by BPM"));
    add(Step::Action("sort change", Click(TITLE_X, HEADER_Y)));
    add(Step::Expect("the Title header sorts", |view| {
        view.get_sort_field() == "title"
    }));
    add(Step::Settle("sorted by title"));

    add(Step::Set("filter by rating", |_, ui| {
        ui.global::<super::super::FilterRow>().invoke_choose("rating".into(), 4, 0);
    }));
    add(Step::Expect("the rating filter", |view| view.get_tracks().row_count() < TRACKS));
    add(Step::Set("filter by genre", |controller, _| {
        let genre = controller.state().borrow().catalog.genres[0].clone();
        controller.set_quick_filter("genre", &genre);
    }));
    add(Step::Set("filter by rating off", |_, ui| {
        ui.global::<super::super::FilterRow>().invoke_choose("rating".into(), 0, 0);
    }));
    add(Step::Set("filter by genre off", |controller, _| controller.set_quick_filter("genre", "All genres")));
    add(Step::Expect("no filter", |view| view.get_tracks().row_count() == TRACKS));

    add(Step::Send(Click(340.0, ROW_Y), Other));
    add(Step::Action("select all", Command('a')));
    add(Step::Expect("select all", |view| {
        view.get_selection_count() as usize == TRACKS
    }));
    add(Step::Action("clear selection", Click(CHECKBOX_X, HEADER_Y)));
    add(Step::Expect("the header box clears", |view| {
        view.get_selection_count() == 0
    }));
    add(Step::Screenshot);

    add(Step::MakeSet(SLOTS));
    add(Step::Set("open", |_, _| {}));
    add(Step::Set("add", |controller, _| {
        controller.add_to_set(vec!["t05000".into()]);
    }));
    add(Step::Set("remove the first slot", |_, ui| {
        let sets = ui.global::<Sets>();
        if let Some(slot) = sets.get_slots().row_data(0) {
            sets.invoke_slot_command(slot.id, "remove".into());
        }
    }));
    add(Step::Set("covers", |controller, _| {
        let all = (0..SLOTS).map(|index| format!("t{index:05}")).collect();
        controller.update_set_covers(&all);
    }));
    add(Step::Scrolling(true));
    for _ in 0..120 {
        add(Step::Set("wheel", |_, ui| {
            let _ = ui.window().dispatch_event_with_result(WindowEvent::PointerScrolled {
                position: LogicalPosition::new(WINDOW.0 - 150.0, WINDOW.1 * 0.7),
                delta_x: 0.0,
                delta_y: -400.0,
            });
        }));
    }
    add(Step::Scrolling(false));
    add(Step::Screenshot);
    add(Step::Set("open the timeline", |_, ui| ui.global::<Sets>().invoke_command("timeline".into())));
    for _ in 0..20 {
        add(Step::Set("timeline key", |_, ui| ui.global::<super::super::Curves>().invoke_key("next".into())));
    }
    add(Step::Screenshot);
    add(Step::Set("close the timeline", |_, ui| ui.global::<super::super::Curves>().invoke_cancel()));
    add(Step::Set("open the curve", |_, ui| ui.global::<Sets>().invoke_command("curve".into())));
    add(Step::Set("choose a shape", |_, ui| ui.global::<super::super::Curves>().invoke_choose_shape(2)));
    for _ in 0..20 {
        add(Step::Set("curve key", |_, ui| ui.global::<super::super::Curves>().invoke_key("up".into())));
    }
    add(Step::Set("apply the curve", |_, ui| ui.global::<super::super::Curves>().invoke_apply()));
    add(Step::Set("open the reorder preview", |_, ui| ui.global::<Sets>().invoke_command("reorder".into())));
    add(Step::Scrolling(true));
    for _ in 0..120 {
        add(Step::Set("wheel over the preview", |_, ui| {
            let _ = ui.window().dispatch_event_with_result(WindowEvent::PointerScrolled {
                position: LogicalPosition::new(WINDOW.0 / 2.0, WINDOW.1 / 2.0),
                delta_x: 0.0,
                delta_y: -400.0,
            });
        }));
    }
    add(Step::Scrolling(false));
    add(Step::Screenshot);
    add(Step::Set("compare the orders", |_, ui| ui.global::<super::super::SetPlan>().invoke_set_before(true)));
    add(Step::Set("close the preview", |_, ui| ui.global::<super::super::SetPlan>().invoke_cancel()));
    add(Step::Set("open matches", |controller, _| controller.open_suggestions(None)));
    add(Step::Set("change a rule", |_, ui| {
        ui.global::<super::super::Suggest>().invoke_choose("bpm".into(), 3);
        ui.global::<super::super::Suggest>().invoke_choose("key".into(), 2);
    }));
    for _ in 0..30 {
        add(Step::Set("matches wheel", |_, ui| {
            let _ = ui.window().dispatch_event_with_result(WindowEvent::PointerScrolled {
                position: LogicalPosition::new(WINDOW.0 - 150.0, WINDOW.1 * 0.7),
                delta_x: 0.0,
                delta_y: -400.0,
            });
        }));
    }
    add(Step::Screenshot);
    add(Step::Set("close matches", |controller, _| controller.show_panel("dismiss")));
    steps
}

#[cfg(windows)]
fn resident_bytes() -> Result<u64> {
    use windows::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::GetCurrentProcess,
    };

    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = size_of_val(&counters) as u32;
    // SAFETY: Windows is told how large `counters` is.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) }.ok()?;
    Ok(counters.WorkingSetSize as u64)
}

#[cfg(not(windows))]
fn resident_bytes() -> Result<u64> {
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()?;
    Ok(String::from_utf8(output.stdout)?.trim().parse::<u64>()? * 1024)
}

/// Saves the window to `OPENLIB_SCALE_SCREENSHOT`, for finding what a failed step saw.
fn screenshot(ui: &MainWindow) -> Result<()> {
    if let Some(path) = std::env::var_os("OPENLIB_SCALE_SCREENSHOT") {
        let pixels = ui.window().take_snapshot()?;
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

fn send(ui: &MainWindow, controller: &Controller, input: Input) -> Result<()> {
    let window = ui.window();
    let centre = LogicalPosition::new(WINDOW.0 / 2.0, WINDOW.1 * 0.7);
    let scroll = |delta_y: f32| WindowEvent::PointerScrolled {
        position: centre,
        delta_x: 0.0,
        delta_y,
    };
    let key = |text: SharedString, repeat: bool| -> Result<()> {
        window.dispatch_event_with_result(if repeat {
            WindowEvent::KeyPressRepeated { text: text.clone() }
        } else {
            WindowEvent::KeyPressed { text: text.clone() }
        })?;
        window.dispatch_event_with_result(WindowEvent::KeyReleased { text })?;
        Ok(())
    };
    match input {
        Input::Wheel(delta) => {
            window.dispatch_event_with_result(scroll(delta))?;
        }
        Input::WheelTo(row) => {
            let (first, _) = controller.table().visible_range();
            let top = if first == 0 { 0 } else { first + 6 };
            window.dispatch_event_with_result(scroll((top as f32 - row as f32) * ROW))?;
        }
        Input::Key(code, repeat) => key(code.into(), repeat)?,
        Input::Type(letter) => key(letter.to_string().into(), false)?,
        Input::Command(letter) => {
            // Slint reports the Command key as Control on macOS.
            let command: SharedString = Key::Control.into();
            window.dispatch_event_with_result(WindowEvent::KeyPressed {
                text: command.clone(),
            })?;
            key(letter.to_string().into(), false)?;
            window.dispatch_event_with_result(WindowEvent::KeyReleased { text: command })?;
        }
        Input::Click(x, y) => {
            let position = LogicalPosition::new(x, y);
            let button = PointerEventButton::Left;
            window.dispatch_event_with_result(WindowEvent::PointerMoved { position })?;
            window.dispatch_event_with_result(WindowEvent::PointerPressed { position, button })?;
            window.dispatch_event_with_result(WindowEvent::PointerReleased { position, button })?;
            window.dispatch_event_with_result(WindowEvent::PointerExited)?;
        }
    }
    Ok(())
}

impl Run {
    /// Whether every row in view is complete. Fails on anything that is wrong rather than late.
    fn complete(&self, ui: &MainWindow) -> Result<bool> {
        let rows = ui.global::<Workspace>().get_tracks();
        let layout = ui.global::<TableLayout>();
        let table = self.controller.table();
        let (first, last) = table.visible_range();
        let count = last.saturating_sub(first + 12);
        let top = self.top_row();
        ensure!(count > 4, "The table reported no viewport.");
        for index in top..(top + count).min(rows.row_count()) {
            let row = rows.row_data(index).context("A row in view is gone.")?;
            let track: usize = row.id.as_str()[1..].parse()?;
            match expected_colour(track) {
                None => ensure!(
                    !row.has_cover,
                    "Row {index} ({}) has no artwork but shows some.",
                    row.id
                ),
                Some(_) if !row.has_cover => return Ok(false),
                Some(expected) => {
                    let pixels = row
                        .cover
                        .to_rgba8()
                        .context("A row cover has no pixels.")?;
                    let mut sum = [0u64; 3];
                    for pixel in pixels.as_slice() {
                        for (total, level) in sum.iter_mut().zip([pixel.r, pixel.g, pixel.b]) {
                            *total += u64::from(level);
                        }
                    }
                    let mean = sum.map(|total| total / pixels.as_slice().len().max(1) as u64);
                    ensure!(
                        mean.iter()
                            .zip(expected)
                            .all(|(&mean, level)| mean.abs_diff(u64::from(level)) <= 14),
                        "Row {index} ({}) shows another track's artwork: {mean:?}, not {expected:?}.",
                        row.id
                    );
                }
            }
            if !table.waves.ready(&row.id) {
                return Ok(false);
            }
            ensure!(
                layout
                    .invoke_wave(row.id.clone(), layout.get_wave_revision(), 0, false)
                    .size()
                    .width
                    > 0,
                "Row {index} ({}) has no waveform.",
                row.id
            );
        }
        Ok(true)
    }

    fn top_row(&self) -> usize {
        match self.controller.table().visible_range().0 {
            0 => 0,
            first => first + 6,
        }
    }

    fn check_drawn(&self, ui: &MainWindow) -> Result<()> {
        // A mouse resting on a row would put the play button over its cover.
        ui.window()
            .dispatch_event_with_result(WindowEvent::PointerExited)?;
        let pixels = ui.window().take_snapshot()?;
        let scale = pixels.width() as f32 / WINDOW.0;
        let at = |x: f32, y: f32| {
            let index = (y * scale) as usize * pixels.width() as usize + (x * scale) as usize;
            let pixel = pixels.as_slice()[index];
            [pixel.r, pixel.g, pixel.b]
        };
        let rows = ui.global::<Workspace>().get_tracks();
        let top = self.top_row();
        for place in 0..((WINDOW.1 - ROWS_TOP) / ROW) as usize {
            let row = rows.row_data(top + place).context("A row in view is gone.")?;
            let middle = ROWS_TOP + ROW * (place as f32 + 0.5);
            if let Some(expected) = expected_colour(row.id.as_str()[1..].parse()?) {
                let shown = at(COVER_X, middle);
                ensure!(
                    shown.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 24),
                    "{} is drawn with artwork {shown:?}, not {expected:?}.",
                    row.id
                );
            }
            let lit = WAVE_X
                .filter(|&x| at(x as f32, middle).iter().all(|&level| level > 80))
                .count();
            ensure!(
                lit * 10 >= WAVE_X.len() * 9,
                "{} is drawn without its waveform ({lit} of {} points).",
                row.id,
                WAVE_X.len()
            );
        }
        Ok(())
    }

    fn check_caches(&self, ui: &MainWindow) -> Result<()> {
        let rows = ui.global::<Workspace>().get_tracks();
        let with_art: Vec<_> = rows
            .iter()
            .filter(|row| row.has_cover)
            .map(|row| row.id)
            .collect();
        let table = self.controller.table();
        let (covers, held) = table.cover_cache(with_art.iter().map(SharedString::as_str));
        let (bands, images) = table.waves.sizes();
        let (first, last) = table.visible_range();
        let window = last - first + 24;
        ensure!(held, "Rows hold covers the cache has let go.");
        ensure!(covers <= 2000 + window, "{covers} covers are cached.");
        ensure!(bands <= 2000 + window + 40, "{bands} waveforms are cached.");
        ensure!(images <= 150, "{images} waveform images are cached.");
        Ok(())
    }

    /// Runs the next step, or returns true when none is left.
    fn advance(&mut self) -> Result<bool> {
        let ui = self.ui.upgrade().context("OpenLib window disappeared.")?;
        let view = ui.global::<Workspace>();
        if let Some((name, count, sent)) = self.awaiting {
            match self.frames.last_end.get() {
                Some(end) if self.frames.count.get() > count => {
                    self.measures.actions.push((name, end - sent));
                    self.awaiting = None;
                }
                _ => {
                    ensure!(sent.elapsed() < SETTLE_LIMIT, "No frame followed {name}.");
                    return Ok(false);
                }
            }
        }
        let Some(&step) = self.steps.front() else {
            return Ok(true);
        };
        match step {
            Step::Ready => {
                if !view.get_ready() || view.get_tracks().row_count() != TRACKS {
                    ensure!(
                        self.since.elapsed() < Duration::from_secs(30),
                        "The library did not load."
                    );
                    return Ok(false);
                }
                println!(
                    "Library on screen {:.0} ms after the window opened.",
                    millis(self.since.elapsed())
                );
                self.since = Instant::now();
            }
            Step::Send(input, sample) => {
                let sent = Instant::now();
                send(&ui, &self.controller, input)?;
                let taken = sent.elapsed();
                match sample {
                    Sample::Wheel => self.measures.wheel.push(taken),
                    Sample::Arrow => self.measures.arrow.push(taken),
                    Sample::Other => {}
                }
                self.since = sent;
            }
            Step::Action(name, input) => {
                let count = self.frames.count.get();
                let sent = Instant::now();
                send(&ui, &self.controller, input)?;
                ui.window().request_redraw();
                self.awaiting = Some((name, count, sent));
                self.since = sent;
            }
            Step::Settle(name) => {
                // Until a frame follows the input, the table still reports the old viewport.
                let drawn = self.frames.last_end.get().is_some_and(|end| end > self.since);
                if !drawn {
                    ui.window().request_redraw();
                }
                if !drawn || !self.complete(&ui)? {
                    ensure!(
                        self.since.elapsed() < SETTLE_LIMIT,
                        "The view never completed: {name}."
                    );
                    return Ok(false);
                }
                self.measures
                    .settles
                    .push((name, self.since.elapsed()));
                self.check_caches(&ui)?;
            }
            Step::At(from, to) => {
                let top = self.top_row();
                ensure!(
                    (from..=to).contains(&top),
                    "The table is at row {top}, not between {from} and {to}."
                );
            }
            Step::Drawn => self.check_drawn(&ui)?,
            Step::Scrolling(scrolling) => self.frames.scrolling.set(scrolling),
            Step::Expect(what, holds) => ensure!(
                holds(&view),
                "Expected: {what}. Query {:?}, sort {:?} descending {}, {} rows, {} selected.",
                view.get_query(),
                view.get_sort_field(),
                view.get_sort_descending(),
                view.get_tracks().row_count(),
                view.get_selection_count()
            ),
            Step::Released(index) => {
                let rows = view.get_tracks();
                let row = rows.row_data(index).context("The row is gone.")?;
                ensure!(!row.has_cover, "Row {index} still holds its cover after trimming.");
                self.check_caches(&ui)?;
            }
            Step::Memory(pass) => self.measures.memory[pass] = resident_bytes()?,
            Step::Screenshot => screenshot(&ui)?,
            Step::MakeSet(slots) => {
                let ids: Vec<_> = (0..slots).map(|index| format!("t{index:05}")).collect();
                let made = self.long_set.clone();
                self.controller.run_action(
                    "createSet",
                    json!({"name": "Long", "trackIds": ids}),
                    move |set| *made.borrow_mut() = set.ok(),
                );
            }
            Step::Set(name, act) => {
                if name == "open" {
                    let Some(set) = self.long_set.borrow_mut().take() else {
                        ensure!(self.since.elapsed() < SETTLE_LIMIT, "The long set was not made.");
                        return Ok(false);
                    };
                    let started = Instant::now();
                    self.controller.show_set(set);
                    self.measures.set.push((name, started.elapsed()));
                } else {
                    let started = Instant::now();
                    act(&self.controller, &ui);
                    self.measures.set.push((name, started.elapsed()));
                }
                self.steps.pop_front();
                self.steps.push_front(Step::SetDone(name, self.frames.count.get()));
                ui.window().request_redraw();
                self.busy = Duration::ZERO;
                self.since = Instant::now();
                return Ok(false);
            }
            Step::SetDone(name, frame) => {
                let plan = ui.global::<super::super::SetPlan>();
                let planned = !plan.get_open() || plan.get_rows().row_count() == SLOTS;
                let done = planned && self.controller.sets().idle() && self.controller.suggest_idle() && self.frames.count.get() > frame;
                if !done || self.since.elapsed() < Duration::from_millis(if name.starts_with("wheel") { 0 } else { 250 }) {
                    ensure!(self.since.elapsed() < SETTLE_LIMIT, "The long set never settled: {name}.");
                    return Ok(false);
                }
                self.measures.set.push((name, self.busy));
            }
        }
        self.steps.pop_front();
        Ok(false)
    }
}

fn millis(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

fn p95(times: &[Duration]) -> f64 {
    let mut sorted = times.to_vec();
    sorted.sort();
    sorted
        .get((sorted.len().saturating_sub(1)) * 95 / 100)
        .map_or(0.0, |&time| millis(time))
}

fn worst(times: impl Iterator<Item = Duration>) -> f64 {
    times.map(millis).fold(0.0, f64::max)
}

/// Prints every budget with its measurement and returns the names of those missed.
fn report(measures: &Measures, frames: &[Duration]) -> Vec<&'static str> {
    let action = |prefix: &str| {
        worst(
            measures
                .actions
                .iter()
                .filter(|(name, _)| name.starts_with(prefix))
                .map(|(_, time)| *time),
        )
    };
    let growth = measures.memory[2].saturating_sub(measures.memory[1]) as f64 / 1_048_576.0;
    let budgets = [
        ("wheel event, p95 ms", p95(&measures.wheel), 8.0),
        ("arrow event, p95 ms", p95(&measures.arrow), 8.0),
        ("frame while scrolling, p95 ms", p95(frames), 16.7),
        ("UI thread busy while scrolling, p95 ms", p95(&measures.gaps), 16.7),
        (
            "longest stall while scrolling, ms",
            worst(measures.gaps.iter().copied()),
            50.0,
        ),
        (
            "view complete after a jump, worst ms",
            worst(measures.settles.iter().map(|s| s.1)),
            1000.0,
        ),
        ("search keystroke, worst ms", action("search"), 100.0),
        ("sort change, worst ms", action("sort"), 100.0),
        ("select all, worst ms", action("select all"), 100.0),
        (
            "filter change, worst ms",
            worst(measures.set.iter().filter(|(name, _)| name.starts_with("filter")).map(|(_, time)| *time)),
            100.0,
        ),
        ("memory growth on second pass, MB", growth, 50.0),
    ];
    println!("\n{:<40}{:>10}{:>10}", "Measurement", "measured", "budget");
    let mut missed = Vec::new();
    for (name, value, budget) in budgets {
        let pass = value <= budget;
        println!(
            "{name:<40}{value:>10.1}{budget:>10.1}  {}",
            if pass { "pass" } else { "FAIL" }
        );
        if !pass {
            missed.push(name);
        }
    }
    let walk: Vec<_> = measures
        .settles
        .iter()
        .filter(|s| s.0 == "walk")
        .map(|s| s.1)
        .collect();
    let list = |items: &mut dyn Iterator<Item = (&str, Duration)>| {
        items
            .map(|(name, time)| format!("{name} {:.0}", millis(time)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    println!(
        "\nviews (ms): {}",
        list(
            &mut measures
                .settles
                .iter()
                .filter(|s| s.0 != "walk")
                .map(|s| (s.0, s.1))
        )
    );
    println!(
        "walk over {WALK_VIEWS} unseen places: p95 {:.0} ms, worst {:.0} ms",
        p95(&walk),
        worst(walk.iter().copied())
    );
    // Once each for a change; every turn of the wheel counts.
    for name in [
        "filter by rating", "filter by genre", "filter by rating off", "filter by genre off",
        "open", "add", "remove the first slot", "covers", "wheel", "open the timeline",
        "timeline key", "close the timeline", "open the curve", "choose a shape", "curve key",
        "apply the curve", "open the reorder preview", "wheel over the preview", "compare the orders",
        "close the preview", "open matches", "change a rule", "matches wheel",
        "close matches",
    ] {
        let times = measures.set.iter().filter(|(of, _)| *of == name);
        println!(
            "set of {SLOTS} slots, {name}: UI thread busy for {:.1} ms at most",
            worst(times.map(|(_, time)| *time))
        );
    }
    println!(
        "actions (ms): {}",
        list(&mut measures.actions.iter().map(|a| (a.0, a.1)))
    );
    println!(
        "{} wheel, {} arrow, {} scrolling frames (worst {:.1} ms); resident {} then {} MB",
        measures.wheel.len(),
        measures.arrow.len(),
        frames.len(),
        worst(frames.iter().copied()),
        measures.memory[1] / 1_048_576,
        measures.memory[2] / 1_048_576,
    );
    missed
}

pub(in crate::desktop) fn run_scale(
    controller: &Controller,
    ui: &MainWindow,
    directory: &Path,
) -> Result<()> {
    let library = directory.to_path_buf();
    std::thread::spawn(move || {
        std::thread::sleep(RUN_LIMIT);
        eprintln!("The scale test did not finish within {RUN_LIMIT:?}.");
        // Exiting here skips the temporary directory's own clean-up.
        let _ = fs::remove_dir_all(library);
        std::process::exit(2);
    });
    let started = Instant::now();
    ui.window().set_size(LogicalSize::new(WINDOW.0, WINDOW.1));
    controller.state().borrow_mut().analysis_paused = true;
    let frames = Rc::new(Frames::default());
    let notified = frames.clone();
    ui.window()
        .set_rendering_notifier(move |state, _| match state {
            RenderingState::BeforeRendering => notified.started.set(Some(Instant::now())),
            RenderingState::AfterRendering => {
                let end = Instant::now();
                if let Some(start) = notified.started.take()
                    && notified.scrolling.get()
                {
                    notified.times.borrow_mut().push(end - start);
                }
                notified.count.set(notified.count.get() + 1);
                notified.last_end.set(Some(end));
            }
            _ => {}
        })
        .map_err(|error| anyhow::anyhow!("Frames cannot be timed: {error:?}"))?;

    let run = Rc::new(RefCell::new(Run {
        controller: controller.clone(),
        ui: ui.as_weak(),
        steps: script(),
        frames: frames.clone(),
        measures: Measures::default(),
        since: Instant::now(),
        awaiting: None,
        long_set: Rc::default(),
        busy: Duration::ZERO,
    }));
    let outcome = Rc::new(RefCell::new(None));

    // The gap between two beats is how long the UI thread could not answer.
    let heartbeat = Timer::default();
    let beat = Cell::new(None::<Instant>);
    let watched = run.clone();
    let scrolling = frames.clone();
    heartbeat.start(TimerMode::Repeated, Duration::from_millis(4), move || {
        let now = Instant::now();
        let last = beat.replace(Some(now));
        if let Some(last) = last
            && let Ok(mut run) = watched.try_borrow_mut()
        {
            run.busy = run.busy.max(now - last);
        }
        if let (Some(last), true) = (last, scrolling.scrolling.get())
            && let Ok(mut run) = watched.try_borrow_mut()
        {
            run.measures.gaps.push(now - last);
        }
    });

    let driver = Timer::default();
    let driven = run.clone();
    let finished = outcome.clone();
    driver.start(TimerMode::Repeated, Duration::from_millis(16), move || {
        if finished.borrow().is_some() {
            return;
        }
        let advanced = driven.borrow_mut().advance();
        if advanced.is_err()
            && let Some(ui) = driven.borrow().ui.upgrade()
            && let Err(error) = screenshot(&ui)
        {
            eprintln!("{error:#}");
        }
        match advanced {
            Ok(false) => {}
            value => {
                *finished.borrow_mut() = Some(value.map(|_| ()));
                let _ = slint::quit_event_loop();
            }
        }
    });
    ui.run()?;
    driver.stop();
    heartbeat.stop();
    let result = outcome
        .borrow_mut()
        .take()
        .context("The scale test ended before completion.")?;
    result?;
    ensure!(
        !frames.times.borrow().is_empty(),
        "No frames were rendered while scrolling."
    );
    let missed = report(&run.borrow().measures, &frames.times.borrow());
    println!("Run took {:.1} s.", started.elapsed().as_secs_f32());
    if !missed.is_empty() {
        bail!("Scale test missed: {}.", missed.join("; "));
    }
    println!("Scale test passed.");
    Ok(())
}
