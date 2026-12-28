//! The transition preview in the smoke test: real pointer and key events, checked against the
//! library and against what VoiceOver reads. The deck is muted meanwhile.

use std::{f32::consts::TAU, fs, path::Path, time::Duration};

use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use slint::{
    ComponentHandle, LogicalPosition, Model,
    platform::{Key, PointerEventButton, WindowEvent},
};

use super::set_steps::{Act, Check, SHIFT, Stage, step};
use super::{Deck, Workspace, array, string};
use crate::desktop::{
    Sets, Transition, Workflows,
    focus::{find, voice},
    transition::{Goal, Opening},
};

type Step = (&'static str, Act, Check);

/// Title, BPM and key. The genre keeps every other track of the library out of the list.
const TRACKS: [(&str, f64, &str); 8] = [
    ("Mix Harbour", 124.0, "8A"),
    ("Mix Lantern", 125.5, "9A"),
    ("Mix Granite", 122.0, "3A"),
    ("Mix Willow", 124.0, "8A"),
    ("Mix Nameless", 0.0, ""),
    ("Mix Vanished", 124.0, "8A"),
    ("Mix Orbit", 126.0, "9A"),
    ("Mix Cedar", 123.0, "8A"),
];
const GENRE: &str = "Smoke mixes";
const SET: &str = "Mix night";
const LENGTH: f64 = 120.0;
const FIRST_BEAT: f64 = 0.4;

macro_rules! view {
    ($stage:expr) => {
        $stage.ui().global::<Transition>()
    };
}

/// A kick on every beat, very quiet.
fn sound(path: &Path, bpm: f64) -> Result<()> {
    const RATE: u32 = 8000;
    let data = LENGTH as u32 * RATE;
    let mut bytes = Vec::from(*b"RIFF");
    bytes.extend((data + 36).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend([1, 0, 1, 0]);
    bytes.extend(RATE.to_le_bytes());
    bytes.extend(RATE.to_le_bytes());
    bytes.extend([1, 0, 8, 0]);
    bytes.extend(b"data");
    bytes.extend(data.to_le_bytes());
    let beat = 60.0 / if bpm > 0.0 { bpm } else { 120.0 };
    bytes.extend((0..data).map(|index| {
        let since = (f64::from(index) / f64::from(RATE) - FIRST_BEAT).rem_euclid(beat) as f32;
        (128.0 + 6.0 * (-since * 30.0).exp() * (since * 60.0 * TAU).sin()) as u8
    }));
    fs::write(path, bytes)?;
    Ok(())
}

/// What an analysis would save: louder from the second part on, and quieter at the end.
fn bins(bpm: f64) -> Vec<u8> {
    let beat = 60.0 / if bpm > 0.0 { bpm } else { 120.0 };
    let level = |index: usize| {
        let time = index as f64 / 100.0;
        let part = if (30.0..90.0).contains(&time) {
            1.0
        } else {
            0.55
        };
        let since = ((time - FIRST_BEAT) / beat).rem_euclid(4.0);
        let kick = (-since.fract() * 5.0).exp() * part;
        let clap = (-(since - 1.0).rem_euclid(2.0) * 6.0).exp() * part;
        let hat = (-(since + 0.5).fract() * 7.0).exp() * 0.6;
        let peak = (kick as f32)
            .max(clap as f32 * 0.8)
            .max(hat as f32 * 0.5)
            .max(0.08);
        [peak, kick as f32, clap as f32 * 0.7, hat as f32 * 0.6].map(|level| (level * 255.0) as u8)
    };
    (0..LENGTH as usize * 100).flat_map(level).collect()
}

fn phrases(bpm: f64, vocals: Value) -> Value {
    let bar = 240.0 / bpm;
    let at = |bars: f64| FIRST_BEAT + bars * bar;
    let section = |from: f64, to: f64, label: &str| json!({"start": from, "end": to, "label": label, "confidence": 0.9, "mixAnchor": from});
    let (drop, last) = (at(16.0), at(44.0));
    let phrase = |from: f64| json!({"start": at(from), "end": at(from + 8.0), "confidence": 0.9});
    json!({"duration": LENGTH, "algorithm": "smoke fixture",
        "sections": [section(at(0.0), drop, "intro"), section(drop, last, "drop"),
            section(last, LENGTH, "outro")],
        "phrases": [phrase(0.0), phrase(8.0), phrase(16.0), phrase(24.0), phrase(36.0), phrase(44.0)],
        "vocalEvents": vocals})
}

fn id_of(stage: &Stage, title: &str) -> Result<String> {
    let state = stage.controller.state().borrow();
    let track = state
        .catalog
        .tracks
        .iter()
        .find(|track| track["title"] == title);
    Ok(string(track.context("A track is not in the library.")?, "id").to_owned())
}

fn make_library(stage: &Stage) -> Result<()> {
    let state = stage.backend.run("state", json!({}))?;
    let demo = array(&state["tracks"]).first().context("No demo tracks.")?;
    let library = Path::new(string(demo, "path")).ancestors().nth(2);
    let library = library.context("The demo track is not in the library's folder.")?;
    let directory = library.join("mixes");
    fs::create_dir_all(&directory)?;
    let mut tracks = Vec::new();
    for (index, (title, bpm, key)) in TRACKS.into_iter().enumerate() {
        let path = directory.join(format!("{title}.wav"));
        sound(&path, bpm)?;
        let mut track = json!({"path": path, "title": title, "artist": format!("Mixer {index}"),
            "genre": GENRE, "duration": LENGTH});
        if bpm > 0.0 {
            track["bpm"] = json!(bpm);
            track["key"] = json!(key);
            track["grid"] = json!([{"time": FIRST_BEAT, "bpm": bpm, "beat": 1}]);
        }
        tracks.push(track);
    }
    let payload = json!({"tracks": tracks, "playlists": []});
    stage.backend.run("importLibraryData", payload)?;
    let rules = json!({"filters": {"genres": [GENRE]}, "prefer": {"energy": false}});
    stage
        .backend
        .run("rememberSuggestOptions", json!({"options": rules}))?;

    let state = stage.backend.run("state", json!({}))?;
    let track = |title: &str| {
        let found = array(&state["tracks"])
            .iter()
            .find(|track| track["title"] == title);
        found.cloned().context("A track was not imported.")
    };
    let db = rusqlite::Connection::open(library.join("library.sqlite"))?;
    db.busy_timeout(Duration::from_secs(5))?;
    // One was never analyzed, so its wave comes from its audio.
    for (title, bpm, _) in TRACKS.into_iter().filter(|track| track.0 != "Mix Willow") {
        let track = track(title)?;
        db.execute(
            "INSERT OR REPLACE INTO waveform_details VALUES (?1, ?2, 1, ?3, 100, ?4)",
            rusqlite::params![
                string(&track, "id"),
                string(&track, "path"),
                LENGTH,
                bins(bpm)
            ],
        )?;
    }
    drop(db);
    for (title, vocals) in [
        (
            "Mix Harbour",
            json!([{"time": 92.0, "kind": "start", "confidence": 0.9},
            {"time": 100.0, "kind": "end", "confidence": 0.9}]),
        ),
        ("Mix Lantern", json!([])),
    ] {
        let bpm = TRACKS
            .iter()
            .find(|track| track.0 == title)
            .map_or(120.0, |track| track.1);
        let payload = json!({"id": track(title)?["id"], "map": phrases(bpm, vocals)});
        stage.backend.run("savePhraseMap", payload)?;
    }
    // Harbour, Lantern, empty, Granite, Nameless, Vanished, Willow.
    let order = [
        "Mix Harbour",
        "Mix Lantern",
        "Mix Granite",
        "Mix Nameless",
        "Mix Vanished",
        "Mix Willow",
    ];
    let ids = order.map(|title| Ok(track(title)?["id"].clone()));
    let ids = ids.into_iter().collect::<Result<Vec<_>>>()?;
    let set = stage
        .backend
        .run("createSet", json!({"name": SET, "trackIds": ids}))?;
    let empty = json!({"id": set["id"], "op": "insert", "at": 2, "empty": 1});
    stage.backend.run("editSet", empty)?;
    fs::remove_file(directory.join("Mix Vanished.wav"))?;
    stage.controller.refresh();
    Ok(())
}

/// Hides the file of a track, or brings it back. The library does not notice.
fn put_away(stage: &Stage, title: &str, away: bool) -> Result<()> {
    let id = id_of(stage, title)?;
    let path = {
        let state = stage.controller.state().borrow();
        let track = state.catalog.track(&id).context("No such track.")?;
        Path::new(string(track, "path")).to_owned()
    };
    let hidden = path.with_extension("away");
    let (from, to) = if away {
        (&path, &hidden)
    } else {
        (&hidden, &path)
    };
    fs::rename(from, to)?;
    Ok(())
}

fn slot_id(stage: &Stage, index: usize) -> String {
    let set = stage.saved(SET);
    string(&set["slots"][index], "id").to_owned()
}

fn slots(stage: &Stage) -> Vec<String> {
    let set = stage.saved(SET);
    let slots = array(&set["slots"]).iter();
    slots.map(|slot| string(slot, "title").into()).collect()
}

/// The keyboard on this slot.
fn go_to(stage: &Stage, index: usize) -> Result<()> {
    let name = stage.slot(index);
    if find(&stage.ui(), &name).is_some() {
        return stage.click(&name);
    }
    // The list takes the keyboard as it appears.
    let ui = stage.ui();
    ui.global::<Sets>().set_cursor(index as i32);
    ui.global::<Sets>().set_wants_keys(true);
    Ok(())
}

fn on_slot(stage: &Stage, title: &str) -> bool {
    let now = voice(&stage.ui());
    now.path.iter().any(|name| name.starts_with("Slots of")) && now.label.contains(title)
}

/// The sheet shows these two, and everything it asked for is there.
fn shows(stage: &Stage, from: &str, to: &str) -> bool {
    let ui = stage.ui();
    let view = ui.global::<Transition>();
    view.get_open()
        && stage.controller.preview_idle()
        && view.get_from().title == from
        && view.get_to().title == to
        && view.get_total() > 1.0
}

fn harbour(stage: &Stage) -> bool {
    shows(stage, "Mix Harbour", "Mix Lantern")
}

fn closed(stage: &Stage) -> bool {
    !view!(stage).get_open()
}

fn keyboard_on(stage: &Stage, name: &str) -> bool {
    voice(&stage.ui()).label.starts_with(name)
}

fn tab_to(stage: &Stage, name: &str) -> Result<()> {
    for _ in 0..30 {
        if keyboard_on(stage, name) {
            return Ok(());
        }
        stage.press(&[], Key::Tab)?;
    }
    anyhow::bail!("Tab did not reach “{name}”.")
}

fn note(stage: &Stage) -> String {
    view!(stage).get_note().into()
}

fn seconds(point: &str) -> f64 {
    let (minutes, seconds) = point.split_once(':').unwrap_or(("0", "0"));
    minutes.parse::<f64>().unwrap_or(0.0) * 60.0 + seconds.parse::<f64>().unwrap_or(0.0)
}

/// Moves a wave by hand, one way and over the threshold first.
fn pull(stage: &Stage, name: &str, by: f32) -> Result<()> {
    let from = stage.at(name, (0.5, 0.6))?;
    let button = PointerEventButton::Left;
    stage.point(from)?;
    stage.event(WindowEvent::PointerPressed {
        position: from,
        button,
    })?;
    for part in 1..=5 {
        stage.point(LogicalPosition::new(
            from.x + by * part as f32 / 5.0,
            from.y,
        ))?;
    }
    let position = LogicalPosition::new(from.x + by, from.y);
    stage.event(WindowEvent::PointerReleased { position, button })
}

fn escape(stage: &Stage) -> Result<()> {
    stage.press(&[], Key::Escape)
}

fn size(stage: &Stage, small: bool) {
    if stage.narrow {
        let height = if small { 620.0 } else { 720.0 };
        let size = slint::LogicalSize::new(820.0, height);
        stage.ui().window().set_size(size);
    }
}

fn keep_number(stage: &Stage, value: impl ToString) {
    stage.keep(vec![value.to_string()]);
}

fn kept_number(stage: &Stage) -> f64 {
    let kept = stage.kept.borrow();
    kept.first()
        .and_then(|value| value.parse().ok())
        .unwrap_or(-1.0)
}

pub(super) fn steps() -> Vec<Step> {
    let mut steps = opening();
    steps.extend(controls());
    steps.extend(trying());
    steps.extend(elsewhere());
    steps.extend(highlights());
    steps
}

fn opening() -> Vec<Step> {
    vec![
        step(
            "tracks for transitions",
            |stage| {
                size(stage, true);
                make_library(stage)
            },
            |stage| id_of(stage, "Mix Orbit").is_ok(),
        ),
        step(
            "their set in the panel",
            |stage| {
                let set = stage.saved(SET);
                stage.controller.open_set(string(&set, "id"));
                Ok(())
            },
            |stage| stage.settled() && find(&stage.ui(), &format!("Set, {SET}")).is_some(),
        ),
        step(
            "a track on the deck, playing without sound",
            |stage| {
                let ui = stage.ui();
                ui.global::<Deck>().invoke_adjust_volume(0.0);
                let id = id_of(stage, "Mix Orbit")?;
                stage.controller.mix_command(&id, "play")?;
                go_to(stage, 0)
            },
            |stage| {
                let ui = stage.ui();
                ui.global::<Deck>().get_playing() && on_slot(stage, "Mix Harbour")
            },
        ),
        step(
            "T on the first slot says why not",
            |stage| stage.letter(&[], "t"),
            |stage| closed(stage) && stage.notice().contains("slot 1: no slot above"),
        ),
        step(
            "the menu says so too",
            |stage| {
                let id = slot_id(stage, 3);
                let ui = stage.ui();
                ui.global::<Workspace>().invoke_open_context_menu(
                    "slot".into(),
                    id.into(),
                    3,
                    300.0,
                    300.0,
                );
                Ok(())
            },
            |stage| {
                let items = stage.ui().global::<Workspace>().get_menu_items();
                items.iter().any(|item| {
                    item.disabled && item.label == "Preview transition (empty slot above)"
                })
            },
        ),
        step(
            "the menu goes",
            |stage| {
                escape(stage)?;
                go_to(stage, 1)
            },
            |stage| on_slot(stage, "Mix Lantern"),
        ),
        step(
            "T opens the preview and pauses the deck",
            |stage| stage.letter(&[], "t"),
            |stage| {
                let ui = stage.ui();
                harbour(stage)
                    && !ui.global::<Deck>().get_playing()
                    && !view!(stage).get_playing()
                    && keyboard_on(stage, "Play")
                    && view!(stage).get_sentence().starts_with("+1.5 BPM, key up")
            },
        ),
        step(
            "nothing starts the deck behind it",
            |stage| {
                let ui = stage.ui();
                let deck = ui.global::<Deck>();
                deck.invoke_step(1);
                deck.invoke_step(-1);
                deck.invoke_toggle();
                let other = id_of(stage, "Mix Cedar")?;
                deck.invoke_play_id(other.as_str().into());
                stage.controller.mix_command(&other, "play")
            },
            |stage| {
                let ui = stage.ui();
                let deck = ui.global::<Deck>();
                harbour(stage) && !deck.get_playing() && deck.get_title() == "Mix Orbit"
            },
        ),
        step(
            "what VoiceOver finds there",
            |stage| {
                stage.picture("OPENLIB_SMOKE_TRANSITION_SCREENSHOT")?;
                let ui = stage.ui();
                for name in [
                    "Transition preview",
                    "A, outgoing track, Mix Harbour, Mixer 0, 124 BPM, key 8A",
                    "B, incoming track, Mix Lantern",
                    "Mix out point of Mix Harbour",
                    "Mix in point of Mix Lantern",
                    "Waveform of Mix Harbour",
                    "Loop the outgoing track",
                    "Loop length, incoming track",
                    "Save the incoming loop as a hot cue",
                    "Crossfader",
                    "Automatic crossfade",
                    "Overlap length",
                    "Nudge the incoming track",
                    "Tempo sync",
                    "Key shift of the incoming track",
                    "Try another…",
                    "Close",
                ] {
                    ensure!(find(&ui, name).is_some(), "Nothing is called “{name}”.");
                }
                let view = ui.global::<Transition>();
                ensure!(view.get_from().note.is_empty(), "Its vocals are known.");
                ensure!(
                    view.get_to().note == "Vocals not known",
                    "Not said of vocals."
                );
                ensure!(
                    view.get_from().picture.size().width > 1000,
                    "No wave was painted."
                );
                Ok(())
            },
            |_| true,
        ),
    ]
}

fn controls() -> Vec<Step> {
    vec![
        step(
            "Space plays",
            |stage| stage.letter(&[], " "),
            |stage| view!(stage).get_playing() && view!(stage).get_t() > 0.3,
        ),
        step(
            "Space pauses from another control",
            |stage| {
                stage.press(&[], Key::Tab)?;
                stage.letter(&[], " ")
            },
            |stage| !view!(stage).get_playing() && !keyboard_on(stage, "Play"),
        ),
        step(
            "a click on a wave goes there",
            |stage| {
                let at = stage.at("Waveform of Mix Harbour", (0.5, 0.6))?;
                stage.click_at(at)
            },
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Transition>();
                (view.get_t() / view.get_total() - 0.5).abs() < 0.01
                    && keyboard_on(stage, "Mix out point of Mix Harbour")
            },
        ),
        step(
            "→ moves the mix point by a bar",
            |stage| {
                let ui = stage.ui();
                keep_number(stage, seconds(&ui.global::<Transition>().get_from().point));
                stage.press(&[], Key::RightArrow)?;
                // Until it is planned, no loop is saved from the old point.
                ensure!(view!(stage).get_from().moved, "It did not move at once.");
                view!(stage).invoke_save_loop(false);
                ensure!(!view!(stage).get_saving(), "A loop was saved too early.");
                Ok(())
            },
            |stage| {
                let moved = seconds(&view!(stage).get_from().point) - kept_number(stage);
                harbour(stage) && (1.0..=3.0).contains(&moved) && !view!(stage).get_from().moved
            },
        ),
        step(
            "four beats back are a bar",
            |stage| {
                for _ in 0..4 {
                    stage.press(SHIFT, Key::LeftArrow)?;
                }
                Ok(())
            },
            |stage| harbour(stage) && seconds(&view!(stage).get_from().point) == kept_number(stage),
        ),
        step(
            "dragging the wave moves it by whole bars",
            |stage| {
                let ui = stage.ui();
                keep_number(stage, seconds(&ui.global::<Transition>().get_to().point));
                let bar = view!(stage).get_to().bar / view!(stage).get_total();
                let (_, [_, _, width, _]) =
                    find(&ui, "Waveform of Mix Lantern").context("There is no wave.")?;
                // By its words this time, which stay where they are.
                pull(stage, "Mix in point of", -(bar * width * 2.2))
            },
            |stage| {
                let moved = seconds(&view!(stage).get_to().point) - kept_number(stage);
                harbour(stage) && (3.0..=4.0).contains(&moved) && view!(stage).get_to_shift() == 0.0
            },
        ),
        step(
            "with ⌥ it stays where it is let go",
            |stage| {
                let ui = stage.ui();
                keep_number(stage, ui.global::<Transition>().get_to().bar);
                let text = slint::SharedString::from(Key::Alt);
                stage.event(WindowEvent::KeyPressed { text: text.clone() })?;
                pull(stage, "Waveform of Mix Lantern", 24.0)?;
                stage.event(WindowEvent::KeyReleased { text })
            },
            |stage| harbour(stage) && note(stage).contains("not both on a known downbeat"),
        ),
        step(
            "a longer overlap",
            |stage| stage.click_at(stage.at("Overlap length", (0.9, 0.5))?),
            |stage| {
                harbour(stage)
                    && view!(stage).get_overlap_bars() == 16
                    && view!(stage).get_overlap() > 25.0
            },
        ),
        step(
            "the crossfader by hand",
            |stage| stage.click("Crossfader"),
            |stage| view!(stage).get_by_hand() && (view!(stage).get_fade() - 0.5).abs() < 0.05,
        ),
        step(
            "and back to automatic",
            |stage| stage.click("Automatic crossfade"),
            |stage| !view!(stage).get_by_hand(),
        ),
        step(
            "the nudge, by tens with ⇧",
            |stage| {
                tab_to(stage, "Nudge")?;
                stage.press(SHIFT, Key::RightArrow)?;
                stage.press(&[], Key::RightArrow)?;
                stage.press(&[], Key::RightArrow)
            },
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Transition>();
                // The wave moves too, so that its head stays under the playhead.
                view.get_nudge() == 12
                    && (view.get_to().offset - 0.012).abs() < 1e-6
                    && (view.get_to_head() - view.get_t()).abs() < 0.001
            },
        ),
        step(
            "tempo sync off",
            |stage| stage.click("Tempo sync"),
            |stage| harbour(stage) && !view!(stage).get_sync() && !view!(stage).get_unsynced(),
        ),
        step(
            "and on, with the key up",
            |stage| {
                stage.click("Tempo sync")?;
                let at = stage.at("Key shift", (0.9, 0.5))?;
                stage.click_at(at)
            },
            |stage| {
                harbour(stage)
                    && view!(stage).get_sync()
                    && view!(stage).get_semitones() == 1
                    && view!(stage).get_to().key_after == "4A"
            },
        ),
        step(
            "the suggested shift",
            |stage| {
                stage.picture("OPENLIB_SMOKE_TRANSITION_WARNING_SCREENSHOT")?;
                stage.click("Match key")
            },
            |stage| harbour(stage) && view!(stage).get_match_key_label().is_empty(),
        ),
        step(
            "a loop",
            |stage| stage.click("Loop the incoming track"),
            |stage| view!(stage).get_to().looping && view!(stage).get_to().loop_bars == 4,
        ),
        step(
            "is saved on a pad",
            |stage| {
                stage.picture("OPENLIB_SMOKE_TRANSITION_LOOP_SCREENSHOT")?;
                stage.click("Save the incoming loop")
            },
            |stage| {
                let id = id_of(stage, "Mix Lantern").unwrap_or_default();
                let state = stage.controller.state().borrow();
                let track = state.catalog.track(&id).cloned().unwrap_or_default();
                let cue = &track["cues"][0];
                let length = cue["end"].as_f64().zip(cue["time"].as_f64());
                let span = f64::from(view!(stage).get_to().loop_span);
                let rate = 124.0 / 125.5;
                note(stage).starts_with("Loop saved on pad 1 of “Mix Lantern”")
                    && array(&track["cues"]).len() == 1
                    && cue["name"] == "Mix in"
                    && length.is_some_and(|(end, start)| (end - start - span * rate).abs() < 0.002)
                    && harbour(stage)
            },
        ),
        step(
            "a long loop goes on after a pause",
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Transition>();
                view.invoke_seek(view.get_total() + 2.0);
                view.invoke_toggle();
                view.invoke_toggle();
                view.invoke_toggle();
                Ok(())
            },
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Transition>();
                view.get_playing() && view.get_t() > view.get_total() + 2.1
            },
        ),
        step(
            "new audio that cannot be loaded stops the old",
            |stage| {
                let ui = stage.ui();
                ui.global::<Transition>().invoke_set_loop(true, false);
                ui.global::<Transition>().invoke_seek(1.0);
                put_away(stage, "Mix Harbour", true)?;
                for _ in 0..12 {
                    ui.global::<Transition>().invoke_move(false, false, false);
                }
                ensure!(view!(stage).get_playing(), "It stopped too early.");
                Ok(())
            },
            |stage| {
                view!(stage).get_note_is_error()
                    && !view!(stage).get_playing()
                    && !view!(stage).get_from().moved
            },
        ),
        step(
            "playing tries again and says so again",
            |stage| {
                view!(stage).invoke_toggle();
                Ok(())
            },
            |stage| {
                // It is through with trying once the error is back.
                view!(stage).get_note_is_error()
                    && !stage.controller.preview_waits()
                    && !view!(stage).get_playing()
            },
        ),
        step(
            "and plays when the file is there again",
            |stage| {
                put_away(stage, "Mix Harbour", false)?;
                view!(stage).invoke_toggle();
                Ok(())
            },
            |stage| {
                harbour(stage) && view!(stage).get_playing() && !view!(stage).get_note_is_error()
            },
        ),
        step(
            "quiet again",
            |stage| {
                view!(stage).invoke_toggle();
                Ok(())
            },
            |stage| !view!(stage).get_playing(),
        ),
    ]
}

fn trying() -> Vec<Step> {
    vec![
        step(
            "Try another",
            |stage| stage.click("Try another"),
            |stage| {
                harbour(stage)
                    && view!(stage).get_rows().row_count() > 1
                    && voice(&stage.ui())
                        .path
                        .iter()
                        .any(|name| name == "Tracks that fit here")
            },
        ),
        step(
            "↓ and Return put one into the preview",
            |stage| {
                stage.press(&[], Key::DownArrow)?;
                let row = view!(stage)
                    .get_rows()
                    .row_data(1)
                    .context("Too few rows.")?;
                stage.keep(vec![row.title.into()]);
                stage.press(&[], Key::Return)
            },
            |stage| {
                shows(stage, "Mix Harbour", &stage.kept.borrow()[0])
                    && slots(stage)[1] == "Mix Lantern"
                    && view!(stage).get_put_label() == "Put in slot 2"
                    && view!(stage).get_back_label() == "Back to Mix Lantern"
            },
        ),
        step(
            "Space plays the row",
            |stage| stage.letter(&[], " "),
            |stage| view!(stage).get_playing(),
        ),
        step(
            "another one goes on playing",
            |stage| {
                stage.picture("OPENLIB_SMOKE_TRANSITION_TRY_SCREENSHOT")?;
                stage.press(&[], Key::UpArrow)?;
                let row = view!(stage).get_rows().row_data(0).context("No rows.")?;
                stage.keep(vec![row.title.into()]);
                stage.press(&[], Key::Return)
            },
            |stage| {
                shows(stage, "Mix Harbour", &stage.kept.borrow()[0]) && view!(stage).get_playing()
            },
        ),
        step(
            "back to what was there",
            |stage| stage.click("Back to Mix Lantern"),
            |stage| {
                harbour(stage)
                    && view!(stage).get_put_label().is_empty()
                    && !voice(&stage.ui()).label.is_empty()
            },
        ),
        step(
            "one to put in",
            |stage| {
                let rows = view!(stage).get_rows();
                let at = rows.iter().position(|row| row.title == "Mix Cedar");
                let row = rows.row_data(at.context("Cedar does not fit.")?);
                stage.click(&row.context("No row.")?.spoken)
            },
            |stage| shows(stage, "Mix Harbour", "Mix Cedar"),
        ),
        step(
            "only the button changes the set",
            |stage| stage.click("Put in slot 2"),
            |stage| {
                stage.settled()
                    && slots(stage)[1] == "Mix Cedar"
                    && view!(stage).get_put_label().is_empty()
                    && note(stage).starts_with("“Mix Cedar” is in slot 2 now.")
            },
        ),
        step("Escape leaves the list", escape, |stage| {
            !view!(stage).get_trying() && view!(stage).get_open() && keyboard_on(stage, "P")
        }),
        step("and then the preview", escape, |stage| {
            let ui = stage.ui();
            closed(stage)
                && on_slot(stage, "Mix Cedar")
                && !ui.global::<Deck>().get_playing()
                && ui.global::<Deck>().get_title() == "Mix Orbit"
        }),
        step(
            "the deck can play again",
            |stage| {
                stage.ui().global::<Deck>().invoke_toggle();
                Ok(())
            },
            |stage| stage.ui().global::<Deck>().get_playing(),
        ),
        step(
            "and rests",
            |stage| {
                stage.ui().global::<Deck>().invoke_toggle();
                Ok(())
            },
            |stage| !stage.ui().global::<Deck>().get_playing(),
        ),
        step(
            "one step of the set takes it back",
            |stage| {
                stage.ui().global::<Sets>().invoke_command("undo".into());
                Ok(())
            },
            |stage| stage.settled() && slots(stage)[1] == "Mix Lantern",
        ),
        step(
            "a track for a new slot",
            |stage| {
                let set = stage.saved(SET);
                // Short ones are ready sooner.
                view!(stage).invoke_set_overlap(2);
                stage.controller.open_preview(Opening {
                    tracks: [id_of(stage, "Mix Willow")?, id_of(stage, "Mix Cedar")?],
                    anchors: [None, None],
                    outgoing: false,
                    goal: Goal::New {
                        set: string(&set, "id").into(),
                        revision: set["revision"].clone(),
                        at: json!(array(&set["slots"]).len()),
                    },
                    placed: None,
                });
                Ok(())
            },
            |stage| {
                shows(stage, "Mix Willow", "Mix Cedar")
                    && view!(stage).get_put_label() == "Put in a new slot"
                    && view!(stage).get_title() == "Slot 7 into 8"
                    && !view!(stage).get_from().no_wave
                    && view!(stage).get_from().picture.size().width > 100
            },
        ),
        step(
            "is put in one",
            |stage| {
                stage.picture("OPENLIB_SMOKE_TRANSITION_RAW_SCREENSHOT")?;
                stage.click("Put in a new slot")
            },
            |stage| stage.settled() && slots(stage).len() == 8 && slots(stage)[7] == "Mix Cedar",
        ),
        step(
            "tracks for the slot just made",
            |stage| stage.click("Try another"),
            |stage| view!(stage).get_rows().row_count() > 0 && stage.controller.preview_idle(),
        ),
        step(
            "another one for it",
            |stage| {
                let rows = view!(stage).get_rows();
                let at = rows.iter().position(|row| row.title != "Mix Cedar");
                let at = at.context("Nothing else fits.")?;
                stage.keep(vec![rows.row_data(at).unwrap_or_default().title.into()]);
                view!(stage).invoke_choose(at as i32);
                Ok(())
            },
            |stage| {
                shows(stage, "Mix Willow", &stage.kept.borrow()[0])
                    && view!(stage).get_put_label() == "Put in slot 8"
            },
        ),
        step(
            "takes its place",
            |stage| stage.click("Put in slot 8"),
            |stage| {
                stage.settled()
                    && slots(stage).len() == 8
                    && slots(stage)[7] == stage.kept.borrow()[0]
                    && view!(stage).get_put_label().is_empty()
            },
        ),
        step(
            "taken back, the first one is there again",
            |stage| {
                stage.ui().global::<Sets>().invoke_command("undo".into());
                Ok(())
            },
            |stage| stage.settled() && shows(stage, "Mix Willow", "Mix Cedar"),
        ),
        step(
            "without the slot there is nothing to play",
            |stage| {
                stage.ui().global::<Sets>().invoke_command("undo".into());
                Ok(())
            },
            |stage| {
                stage.settled()
                    && slots(stage).len() == 7
                    && note(stage) == "This slot is no longer in the set."
                    && !view!(stage).get_ready()
                    && view!(stage).get_put_label().is_empty()
            },
        ),
        step(
            "closed as well",
            |stage| {
                view!(stage).invoke_set_overlap(16);
                escape(stage)
            },
            closed,
        ),
    ]
}

fn elsewhere() -> Vec<Step> {
    vec![
        step(
            "the fifth slot in view",
            |stage| {
                stage.ui().global::<Sets>().set_cursor(4);
                Ok(())
            },
            |stage| find(&stage.ui(), &stage.slot(4)).is_some(),
        ),
        step(
            "a click on the way in opens it too",
            |stage| {
                let slot = stage.slot(4);
                let at = stage.at(&slot, (0.5, 0.15))?;
                stage.click_at(at)
            },
            |stage| {
                shows(stage, "Mix Granite", "Mix Nameless")
                    && view!(stage).get_unsynced()
                    && note(stage).contains("BPM is unknown")
                    && view!(stage).get_nudge() == 0
                    && view!(stage).get_overlap_bars() == 16
            },
        ),
        step(
            "without a BPM a drag stays where it is put",
            |stage| {
                stage.picture("OPENLIB_SMOKE_TRANSITION_UNKNOWN_SCREENSHOT")?;
                pull(stage, "Waveform of Mix Nameless", -60.0)
            },
            |stage| {
                shows(stage, "Mix Granite", "Mix Nameless")
                    && seconds(&view!(stage).get_to().point) > 1.0
            },
        ),
        step("closed again", escape, closed),
        step(
            "the second slot in view",
            |stage| {
                stage.ui().global::<Sets>().set_cursor(1);
                Ok(())
            },
            |stage| find(&stage.ui(), &stage.slot(1)).is_some(),
        ),
        step(
            "⌘K knows it",
            |stage| {
                go_to(stage, 1)?;
                stage.command("slot-transition");
                Ok(())
            },
            |stage| view!(stage).get_open() && view!(stage).get_from().title == "Mix Harbour",
        ),
        step("and closed", escape, closed),
        step(
            "a match for a track",
            |stage| {
                let id = id_of(stage, "Mix Harbour")?;
                stage.controller.mix_command(&id, "matches")
            },
            |stage| {
                stage.controller.suggesting()
                    && stage.controller.suggest_idle()
                    && voice(&stage.ui()).path.iter().any(|name| name == "Matches")
                    && voice(&stage.ui()).role == "list-item"
            },
        ),
        step(
            "T previews it",
            |stage| stage.letter(&[], "T"),
            |stage| {
                view!(stage).get_open()
                    && stage.controller.preview_idle()
                    && view!(stage).get_from().title == "Mix Harbour"
                    && view!(stage).get_put_label() == "Add to queue"
            },
        ),
        step(
            "to the queue",
            |stage| {
                let ui = stage.ui();
                keep_number(stage, ui.global::<Deck>().get_queue().row_count());
                // Matches has a button with this name under the sheet.
                tab_to(stage, "Add to queue")?;
                stage.press(&[], Key::Return)
            },
            |stage| {
                let ui = stage.ui();
                ui.global::<Deck>().get_queue().row_count() as f64 > kept_number(stage)
                    && note(stage).ends_with("is in the queue now.")
            },
        ),
        step("back at the match", escape, |stage| {
            closed(stage) && voice(&stage.ui()).path.iter().any(|name| name == "Matches")
        }),
        step(
            "a match for a slot",
            |stage| {
                stage.controller.open_suggestions(Some(&slot_id(stage, 1)));
                Ok(())
            },
            |stage| {
                stage.controller.suggest_idle()
                    && stage.ui().global::<crate::desktop::Suggest>().get_in_slot()
                    && stage
                        .ui()
                        .global::<crate::desktop::Suggest>()
                        .get_rows()
                        .row_count()
                        > 0
            },
        ),
        step(
            "previews from the track before",
            |stage| {
                let row = stage
                    .ui()
                    .global::<crate::desktop::Suggest>()
                    .get_rows()
                    .row_data(0);
                stage
                    .controller
                    .mix_command(&row.context("No match.")?.id, "transition")
            },
            |stage| {
                view!(stage).get_open()
                    && stage.controller.preview_idle()
                    && view!(stage).get_from().title == "Mix Harbour"
                    && view!(stage).get_put_label() == "Put in slot 2"
            },
        ),
        step("that one closed", escape, closed),
        step(
            "the phrase screen's pair",
            |stage| {
                let ui = stage.ui();
                ui.global::<Workflows>()
                    .invoke_show_for_track("phrases".into(), id_of(stage, "Mix Harbour")?.into());
                Ok(())
            },
            |stage| {
                let ui = stage.ui();
                let workflows = ui.global::<Workflows>();
                workflows.get_open()
                    && !workflows.get_busy()
                    && action(stage, "Pre-align next track…").is_some()
            },
        ),
        step(
            "its incoming track",
            |stage| run_action(stage, "Pre-align next track…"),
            |stage| {
                stage.ui().global::<Workflows>().get_title() == "Pre-align next track"
                    && action(stage, "Build alignment preview").is_some()
            },
        ),
        step(
            "is aligned",
            |stage| {
                let ui = stage.ui();
                let workflows = ui.global::<Workflows>();
                let field = workflows
                    .get_fields()
                    .iter()
                    .find(|field| field.label == "Incoming track");
                let field = field.context("No field for the track.")?;
                let choice = field
                    .options
                    .iter()
                    .position(|name| name.contains("Mix Lantern"));
                workflows.invoke_choose(field.index, choice.context("Not to choose.")? as i32);
                run_action(stage, "Build alignment preview")
            },
            |stage| action(stage, "Preview mix").is_some(),
        ),
        step(
            "Preview mix opens the sheet with its points",
            |stage| run_action(stage, "Preview mix"),
            |stage| harbour(stage) && view!(stage).get_put_label().is_empty(),
        ),
        step("Escape leaves the phrase screen open", escape, |stage| {
            closed(stage) && stage.ui().global::<Workflows>().get_open()
        }),
        step(
            "the set again",
            |stage| {
                stage.ui().global::<Workflows>().invoke_close();
                stage.command("panel:set");
                go_to(stage, 0)
            },
            |stage| on_slot(stage, "Mix Harbour"),
        ),
    ]
}

fn action(stage: &Stage, label: &str) -> Option<i32> {
    let ui = stage.ui();
    let workflows = ui.global::<Workflows>();
    let actions = workflows.get_actions();
    let at = actions.iter().position(|action| action.label == label)?;
    (!workflows.get_busy()).then_some(at as i32)
}

fn run_action(stage: &Stage, label: &str) -> Result<()> {
    let index = action(stage, label).context("The screen has no such button.")?;
    stage.ui().global::<Workflows>().invoke_execute(index);
    Ok(())
}

/// Near the end of the transition that plays.
fn to_the_end(stage: &Stage) -> Result<()> {
    let ui = stage.ui();
    let view = ui.global::<Transition>();
    view.invoke_seek(view.get_total() - 0.3);
    Ok(())
}

fn highlights() -> Vec<Step> {
    vec![
        step(
            "Play transitions",
            |stage| {
                stage.ui().global::<Transition>().invoke_set_overlap(8);
                let id = string(&stage.saved(SET), "id").to_owned();
                stage.controller.set_command(&id, "play-transitions");
                Ok(())
            },
            |stage| {
                harbour(stage)
                    && view!(stage).get_playing()
                    && view!(stage).get_title() == "Transition 1 of 2"
                    && view!(stage)
                        .get_sentence()
                        .starts_with("slots 1 into 2, +1.5 BPM")
                    && note(stage)
                        == "4 transitions left out: 2 beside an empty slot, 2 with a missing file."
                    && view!(stage).get_overlap_bars() == 8
            },
        ),
        step(
            "the next one by itself",
            |stage| {
                stage.picture("OPENLIB_SMOKE_TRANSITION_TOUR_SCREENSHOT")?;
                to_the_end(stage)
            },
            |stage| {
                shows(stage, "Mix Granite", "Mix Nameless")
                    && view!(stage).get_playing()
                    && view!(stage).get_title() == "Transition 2 of 2"
                    && !view!(stage).get_has_next()
            },
        ),
        step("stops at the end", to_the_end, |stage| {
            !view!(stage).get_playing() && note(stage).starts_with("That was the end")
        }),
        step(
            "Previous",
            |stage| stage.click("Previous transition"),
            |stage| {
                harbour(stage) && !view!(stage).get_playing() && !view!(stage).get_has_previous()
            },
        ),
        step(
            "Play transitions without a file that the library still lists",
            |stage| {
                escape(stage)?;
                put_away(stage, "Mix Nameless", true)?;
                let id = string(&stage.saved(SET), "id").to_owned();
                stage.controller.set_command(&id, "play-transitions");
                Ok(())
            },
            |stage| harbour(stage) && view!(stage).get_playing(),
        ),
        step("leaves that one out and ends", to_the_end, |stage| {
            let said = "That was the end: 1 transition played. 1 transition skipped";
            !view!(stage).get_playing()
                && note(stage).starts_with(said)
                && !view!(stage).get_note_is_error()
        }),
        step(
            "closed for good",
            |stage| {
                put_away(stage, "Mix Nameless", false)?;
                escape(stage)
            },
            |stage| closed(stage) && on_slot(stage, "Mix Harbour"),
        ),
        step(
            "all of that put away too",
            |stage| {
                size(stage, false);
                stage.controller.close_set();
                stage.command("panel:dismiss");
                Ok(())
            },
            |stage| stage.ui().global::<Sets>().get_open_id().is_empty(),
        ),
    ]
}
