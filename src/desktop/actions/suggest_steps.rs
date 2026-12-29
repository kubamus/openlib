//! The part of the smoke test for the Matches tab. Runs among the set builder's steps.

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    fs,
    path::Path,
    rc::Rc,
    sync::mpsc::Sender,
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use serde_json::{Value, json};
use slint::{
    ComponentHandle, LogicalPosition, Model,
    platform::{Key, WindowEvent},
};

use super::set_steps::{Act, COMMAND, Check, SHIFT, Stage, hold, step};
use super::{Deck, Workspace, array, string};
use crate::desktop::{
    SetPlan, Sets, Suggest, Vibes, Workflows,
    focus::{controls, find, follow_typing, voice},
};

type Step = (&'static str, Act, Check);

/// Title, BPM, key, energy, stars and genre. An energy below zero is an estimate, zero is unknown.
const TRACKS: [(&str, f64, &str, i64, i64, &str); 14] = [
    ("North Pier", 100.0, "8A", 4, 4, "Dub"),
    ("Tin Roof", 101.0, "9A", 6, 3, "Dub"),
    ("Clear Water", 100.0, "8A", 5, 5, "House"),
    ("Soft Engine", 101.0, "9A", 5, 2, "Dub"),
    ("Blue Static", 100.5, "8A", -6, 0, "House"),
    ("Long Shadow", 99.0, "8A", 7, 3, "Dub"),
    ("Paper Moon", 102.0, "9A", 3, 0, "Disco"),
    ("Second Wind", 101.0, "8A", 8, 4, "House"),
    ("Harbor Bell", 108.0, "8A", 5, 4, "Dub"),
    ("Wrong Key", 100.0, "2A", 5, 4, "Disco"),
    ("No Tempo", 0.0, "8A", 5, 0, "House"),
    ("No Key", 100.0, "", 5, 0, "House"),
    ("Last Light", 102.0, "9A", 7, 5, "Disco"),
    ("Bare Walls", 0.0, "", 5, 0, "House"),
];
/// More tracks that only fit at any BPM, enough for a second page.
const FAR: usize = 90;
const FAR_TITLE: &str = "Far away 88";
const SET: &str = "Suggest night";
const ARTIST: &str = "The Suggested";
const PAIR: &str = "Suggest pair";
const FULL: &str = "Suggest full";
const LIST: &str = "Suggested from";
const WHOLE: &str = "Suggested from all";
const LATE: &str = "Suggest late";
const NO_ROOM: &str = "This set has no room for another slot.";

/// The tab's properties, for as long as the statement.
macro_rules! view {
    ($stage:expr) => {
        $stage.ui().global::<Suggest>()
    };
}

fn silence(path: &Path) -> Result<()> {
    const RATE: u32 = 8000;
    let data = 20 * RATE;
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
    bytes.resize(bytes.len() + data as usize, 128);
    fs::write(path, bytes)?;
    Ok(())
}

/// An estimate only counts for the file it was made from: its size and when it was written.
fn signature(path: &str) -> Result<Vec<u8>> {
    let file = fs::metadata(path)?;
    let written = file.modified()?.duration_since(std::time::UNIX_EPOCH)?;
    let parts = [0, 0, file.len() as i64, written.as_nanos() as i64, 0];
    Ok(parts.into_iter().flat_map(i64::to_le_bytes).collect())
}

/// Real files, because only tracks that can be played are suggested.
fn make_library(stage: &Stage) -> Result<()> {
    let state = stage.backend.run("state", json!({}))?;
    let demo = array(&state["tracks"]).first().context("No demo tracks.")?;
    let library = Path::new(string(demo, "path"))
        .ancestors()
        .nth(2)
        .context("The demo track is not in the library's folder.")?;
    let directory = library.join("suggest");
    fs::create_dir_all(&directory)?;
    let first = directory.join("North Pier.wav");
    silence(&first)?;
    let far: Vec<_> = (1..=FAR)
        .map(|index| format!("Far away {index:02}"))
        .collect();
    let far = far
        .iter()
        .map(|title| (title.as_str(), 140.0, "8A", 0, 0, "Far"));
    let mut tracks = Vec::new();
    for (title, bpm, key, _, stars, genre) in TRACKS.into_iter().chain(far) {
        let path = directory.join(format!("{title}.wav"));
        if path != first {
            fs::copy(&first, &path)?;
        }
        let mut track = json!({"path": path, "title": title, "artist": ARTIST,
            "genre": genre, "rating": stars, "duration": 300.0});
        if bpm > 0.0 {
            track["bpm"] = json!(bpm);
        }
        if !key.is_empty() {
            track["key"] = json!(key);
        }
        tracks.push(track);
    }
    let payload = json!({"tracks": tracks, "playlists": []});
    stage.backend.run("importLibraryData", payload)?;
    let state = stage.backend.run("state", json!({}))?;
    let track = |title: &str| {
        let mut tracks = array(&state["tracks"]).iter();
        tracks
            .find(|track| track["title"] == title)
            .cloned()
            .context("A track was not imported.")
    };
    let db = rusqlite::Connection::open(library.join("library.sqlite"))?;
    db.busy_timeout(Duration::from_secs(5))?;
    for (title, _, _, energy, ..) in TRACKS {
        let track = track(title)?;
        let id = string(&track, "id");
        if energy > 0 {
            db.execute(
                "UPDATE tracks SET data = json_set(data, '$.energyManual', ?2) WHERE id = ?1",
                rusqlite::params![id, energy],
            )?;
        } else if energy < 0 {
            // What the usual scale puts at 6.
            let path = string(&track, "path");
            db.execute(
                "INSERT INTO energy_estimates VALUES (?1, ?2, ?3, 1, 0.5167, NULL, '[]', 1.0)",
                rusqlite::params![id, path, signature(path)?],
            )?;
        }
    }
    drop(db);
    // North Pier, empty, Tin Roof, empty, empty, Last Light.
    let ids = ["North Pier", "Tin Roof", "Last Light"].map(track);
    let ids: Vec<_> = ids
        .into_iter()
        .map(|track| Ok(track?["id"].clone()))
        .collect::<Result<_>>()?;
    let set = stage.backend.run(
        "createSet",
        json!({"name": SET, "targetSeconds": 1800, "trackIds": ids,
            "curve": {"shape": "custom", "low": 40, "high": 70,
                "points": [{"at": 0, "energy": 40}, {"at": 10000, "energy": 70}]}}),
    )?;
    for (at, empty) in [(2, 2), (1, 1)] {
        let payload = json!({"id": set["id"], "op": "insert", "at": at, "empty": empty});
        stage.backend.run("editSet", payload)?;
    }
    stage.controller.refresh();
    Ok(())
}

/// The titles in the tab.
fn shown(stage: &Stage) -> Vec<String> {
    let rows = view!(stage).get_rows();
    rows.iter().map(|row| row.title.into()).collect()
}

fn fits(stage: &Stage, title: &str) -> bool {
    shown(stage).iter().any(|shown| shown == title)
}

/// Why the track with this title fits.
fn reason(stage: &Stage, title: &str) -> String {
    let rows = view!(stage).get_rows();
    let row = rows.iter().find(|row| row.title == title);
    row.unwrap_or_default().reason.into()
}

/// Every question has its answer.
fn answered(stage: &Stage) -> bool {
    stage.controller.suggesting() && stage.controller.suggest_idle()
}

fn ready(stage: &Stage) -> bool {
    answered(stage) && stage.settled()
}

fn at_slot(stage: &Stage, title: &str) -> bool {
    ready(stage) && view!(stage).get_in_slot() && view!(stage).get_title() == title
}

/// This track is matched, with or without a set.
fn at_track(stage: &Stage, title: &str) -> bool {
    answered(stage) && !view!(stage).get_in_slot() && view!(stage).get_around().starts_with(title)
}

fn closed(stage: &Stage) -> bool {
    !stage.controller.suggesting()
}

/// The keyboard is back on this slot.
fn on_slot(stage: &Stage, words: &str) -> bool {
    let now = voice(&stage.ui());
    closed(stage)
        && now.path.iter().any(|name| name.starts_with("Slots of"))
        && now.label.contains(words)
}

fn on_row(stage: &Stage, title: &str) -> bool {
    let now = voice(&stage.ui());
    now.role == "list-item"
        && now.path.iter().any(|name| name == "Matches")
        && now.label.starts_with(title)
}

fn note(stage: &Stage) -> String {
    view!(stage).get_note().into()
}

fn slots(stage: &Stage) -> Vec<String> {
    let set = stage.saved(SET);
    let slots = array(&set["slots"]).iter();
    slots.map(|slot| string(slot, "title").into()).collect()
}

/// The first row, to look for later.
fn keep_first(stage: &Stage) -> Result<()> {
    let first = shown(stage).into_iter().next().context("Nothing fits.")?;
    stage.keep(vec![first]);
    Ok(())
}

/// A row of the tab. The table behind has the same titles.
fn click_row(stage: &Stage, index: usize) -> Result<()> {
    let row = view!(stage).get_rows().row_data(index);
    stage.click(&row.context("Too few tracks fit.")?.spoken)
}

fn kept(stage: &Stage) -> String {
    stage.kept.borrow().first().cloned().unwrap_or_default()
}

/// The kept track goes to the archive or comes back, behind the tab.
fn archive_kept(stage: &Stage, archived: bool) -> Result<()> {
    let id = stage.kept.borrow()[1].clone();
    let payload = json!({"id": id, "archived": archived});
    stage.backend.run("archiveTrack", payload)?;
    stage.controller.refresh();
    Ok(())
}

/// Chooses from a list that opens, by the keys.
fn pick(stage: &Stage, name: &str, index: usize) -> Result<()> {
    stage.click(name)?;
    stage.press(&[], Key::Home)?;
    for _ in 0..index {
        stage.press(&[], Key::DownArrow)?;
    }
    stage.press(&[], Key::Return)
}

fn type_into(stage: &Stage, field: &str, text: &str) -> Result<()> {
    stage.click(field)?;
    // The menu hears of the keyboard's move only with the next tick, and ⌘A is the table's too.
    follow_typing(&stage.ui());
    stage.letter(COMMAND, "a")?;
    if text.is_empty() {
        return stage.press(&[], Key::Backspace);
    }
    for letter in text.chars() {
        stage.letter(&[], &letter.to_string())?;
    }
    Ok(())
}

/// Goes from control to control until the keyboard is in this one.
fn tab_to(stage: &Stage, name: &str) -> Result<()> {
    for _ in 0..30 {
        stage.press(&[], Key::Tab)?;
        if voice(&stage.ui()).path.iter().any(|part| part == name) {
            return Ok(());
        }
    }
    bail!("Tab does not reach “{name}”.")
}

/// Clicks something in the options, scrolled into view.
fn option(stage: &Stage, name: &str) -> Result<()> {
    let ui = stage.ui();
    let window = ui.window();
    let height = window.size().to_logical(window.scale_factor()).height;
    let done = stage.at("Done, back", (0.0, 1.0))?;
    let position = LogicalPosition::new(done.x - 60.0, done.y + 120.0);
    // All the way up, then down.
    for delta_y in std::iter::once(5000.0).chain([-60.0; 40]) {
        stage.event(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.0,
            delta_y,
        })?;
        if let Some((_, [_, top, _, tall])) = find(&ui, name)
            && top > done.y
            && top + tall < height - 10.0
        {
            return stage.click(name);
        }
    }
    bail!("The options have no “{name}”.")
}

fn select(stage: &Stage, title: &str) -> Result<()> {
    stage.controller.reveal_track(&track_id(stage, title)?);
    Ok(())
}

/// The title of the row at the cursor.
fn chosen(stage: &Stage) -> String {
    let row = view!(stage).get_cursor().max(0) as usize;
    shown(stage).into_iter().nth(row).unwrap_or_default()
}

/// Keeps a track that is only among the rows after the first ones, and chooses it.
fn choose_far(stage: &Stage) -> Result<()> {
    let at = shown(stage).iter().position(|title| title == FAR_TITLE);
    let at = at.filter(|at| *at >= 60);
    let at = at.context("The track is not on the second page.")?;
    view!(stage).set_cursor(at as i32);
    stage.keep(vec![FAR_TITLE.into()]);
    Ok(())
}

fn rename(stage: &Stage, title: &str, to: &str) -> Result<()> {
    let payload = json!({"id": id_of(stage, title)?, "changes": {"title": to}});
    stage.backend.run("updateTrack", payload)?;
    stage.controller.refresh();
    Ok(())
}

fn queued(stage: &Stage) -> Vec<String> {
    let queue = stage.ui().global::<Deck>().get_queue();
    queue.iter().map(|track| track.title.into()).collect()
}

/// The tabs are beside each other, all in a panel that is this wide.
fn tabs_fit(stage: &Stage, panel: f32, names: &[&str]) -> bool {
    let ui = stage.ui();
    let window = ui.window();
    let end = window.size().to_logical(window.scale_factor()).width - 8.0;
    let mut from = end - panel + 14.0;
    for name in names {
        let Some((_, [left, _, width, _])) = find(&ui, name) else {
            return false;
        };
        if left < from - 0.5 || width < 10.0 {
            return false;
        }
        from = left + width + 14.0;
    }
    // What is left after the last tab.
    from - 14.0 <= end - 8.0
}

fn queue_twelve(stage: &Stage) {
    let tracks = stage.controller.state().borrow().catalog.tracks.clone();
    let there = tracks.iter().filter(|track| track["genre"] == "Far");
    if let Some(playback) = stage.controller.playback() {
        playback.enqueue(there.take(12), false);
    }
}

fn options_open(stage: &Stage) -> bool {
    ready(stage) && view!(stage).get_options_open()
}

fn change_form(stage: &Stage, value: &str) {
    let ui = stage.ui();
    let view = ui.global::<Workspace>();
    view.invoke_change_form(0, value.into());
    view.invoke_submit_form();
}

fn form_closed(stage: &Stage) -> bool {
    let ui = stage.ui();
    let view = ui.global::<Workspace>();
    view.get_form_title().is_empty() && !view.get_busy() && ready(stage)
}

fn escape(stage: &Stage) -> Result<()> {
    stage.press(&[], Key::Escape)
}

pub(super) fn steps() -> Vec<Step> {
    let mut steps = after_a_track();
    steps.extend(ways_in());
    steps.extend(rules());
    steps.extend(presets());
    steps.extend(filling());
    steps.extend(learning());
    steps.extend(refusals());
    steps.extend(limits());
    steps.extend(late());
    steps.extend(among_the_set());
    steps.extend(vibes());
    steps
}

/// What goes after a track, without a set.
fn after_a_track() -> Vec<Step> {
    let gate: Rc<RefCell<Option<Sender<()>>>> = Rc::default();
    let (held, release) = (gate.clone(), gate);
    /// Nothing is being analyzed by hand.
    fn analyzed(stage: &Stage) -> bool {
        let state = stage.controller.state().borrow();
        state.manual_analysis.is_none()
    }
    vec![
        step("tracks to suggest", make_library, |stage| {
            let state = stage.controller.state().borrow();
            state.catalog.tracks.len() > FAR + TRACKS.len()
        }),
        step(
            "nothing to match",
            |stage| {
                stage.command("library");
                stage.command("panel:dismiss");
                if let Some(playback) = stage.controller.playback() {
                    playback.unload();
                }
                stage.controller.state().borrow_mut().cursor = None;
                stage.command("panel:matches");
                Ok(())
            },
            |stage| {
                answered(stage)
                    && view!(stage).get_no_track()
                    && find(&stage.ui(), "Find tracks that mix well").is_some()
                    && find(&stage.ui(), "BPM rule").is_none()
            },
        ),
        step(
            "a track’s menu in the table",
            |stage| {
                stage.picture("OPENLIB_SMOKE_MATCHES_EMPTY_SCREENSHOT")?;
                stage.command("panel:dismiss");
                stage
                    .controller
                    .reveal_track(&track_id(stage, "North Pier")?);
                stage.ui().invoke_focus_table();
                stage.press(SHIFT, Key::F10)?;
                stage.choose("find-matches")
            },
            |stage| {
                at_track(stage, "North Pier, 100 BPM, key 8A")
                    && fits(stage, "Clear Water")
                    && fits(stage, "Tin Roof")
                    && !fits(stage, "North Pier")
                    && !fits(stage, "Harbor Bell")
                    && !reason(stage, "Tin Roof").starts_with("In ")
                    && !reason(stage, "Tin Roof").is_empty()
                    && voice(&stage.ui()).inside("All tracks")
            },
        ),
        step(
            "it follows the selection",
            |stage| {
                stage.picture("OPENLIB_SMOKE_MATCHES_TRACK_SCREENSHOT")?;
                select(stage, "Tin Roof")
            },
            |stage| at_track(stage, "Tin Roof, 101 BPM, key 9A") && fits(stage, "Soft Engine"),
        ),
        step(
            "the BPM rule by the pointer",
            |stage| pick(stage, "BPM rule", 0),
            |stage| {
                answered(stage) && view!(stage).get_bpm_mode() == 0 && !fits(stage, "Last Light")
            },
        ),
        step(
            "the key rule by the pointer",
            |stage| {
                pick(stage, "BPM rule", 1)?;
                pick(stage, "Key rule", 2)
            },
            |stage| answered(stage) && view!(stage).get_key_mode() == 2 && fits(stage, "Wrong Key"),
        ),
        step(
            "keys that mix again",
            |stage| pick(stage, "Key rule", 1),
            |stage| answered(stage) && !fits(stage, "Wrong Key"),
        ),
        step(
            "any BPM and any key",
            |stage| {
                pick(stage, "BPM rule", 3)?;
                pick(stage, "Key rule", 2)
            },
            |stage| answered(stage) && shown(stage).len() == 60 && fits(stage, "Wrong Key"),
        ),
        step(
            "a second page",
            |stage| {
                click_row(stage, 0)?;
                stage.press(&[], Key::End)
            },
            |stage| answered(stage) && shown(stage).len() > FAR,
        ),
        step(
            "a track from there stays chosen when the library changes",
            |stage| {
                choose_far(stage)?;
                rename(stage, "Far away 02", "Far off 02")
            },
            |stage| answered(stage) && fits(stage, "Far off 02") && chosen(stage) == kept(stage),
        ),
        step(
            "and is the one that is added",
            |stage| stage.press(&[], Key::Return),
            |stage| queued(stage).last() == Some(&kept(stage)),
        ),
        step(
            "also after another rule",
            |stage| pick(stage, "Key rule", 1),
            |stage| {
                answered(stage)
                    && view!(stage).get_key_mode() == 1
                    && !fits(stage, "Wrong Key")
                    && chosen(stage) == kept(stage)
            },
        ),
        step(
            "until it no longer fits",
            |stage| pick(stage, "BPM rule", 1),
            |stage| {
                answered(stage)
                    && view!(stage).get_bpm_mode() == 1
                    && !fits(stage, &kept(stage))
                    && view!(stage).get_cursor() == 0
            },
        ),
        step(
            "the primary button adds to the queue",
            |stage| {
                click_row(stage, 1)?;
                let title = shown(stage).into_iter().nth(1).context("Too few fit.")?;
                stage.keep(vec![title]);
                stage.click("Add to queue")
            },
            |stage| {
                answered(stage)
                    && queued(stage).last() == Some(&kept(stage))
                    && at_track(stage, "Tin Roof")
            },
        ),
        step(
            "Return adds the next one",
            |stage| {
                click_row(stage, 0)?;
                keep_first(stage)?;
                stage.press(&[], Key::Return)
            },
            |stage| {
                queued(stage).last() == Some(&kept(stage))
                    && note(stage) == format!("{} is in the queue.", kept(stage))
                    && on_row(stage, &kept(stage))
            },
        ),
        step(
            "a track without a BPM and a key",
            |stage| {
                stage.ui().global::<Deck>().invoke_clear_queue();
                select(stage, "Bare Walls")
            },
            |stage| {
                answered(stage)
                    && view!(stage).get_bare()
                    && shown(stage).is_empty()
                    && find(&stage.ui(), "Analyze this track first").is_some()
                    && !voice(&stage.ui()).label.is_empty()
            },
        ),
        step(
            "Analyze… does not take the track that comes next",
            |stage| {
                select(stage, "North Pier")?;
                stage.click("Analyze…")
            },
            |stage| {
                let ui = stage.ui();
                analyzed(stage)
                    && at_track(stage, "North Pier")
                    && ui.global::<Workspace>().get_form_title().is_empty()
            },
        ),
        step(
            "an answer that takes long",
            move |stage| {
                held.replace(Some(hold(stage.controller.jobs())?));
                select(stage, "Clear Water")
            },
            |stage| view!(stage).get_slow(),
        ),
        step(
            "and meanwhile the bare track again",
            |stage| {
                stage.keep(Vec::new());
                select(stage, "Bare Walls")
            },
            after_a_while,
        ),
        step(
            "is no longer waited for",
            move |_| {
                release.take();
                Ok(())
            },
            |stage| answered(stage) && view!(stage).get_bare() && !view!(stage).get_slow(),
        ),
        step(
            "Analyze…",
            |stage| {
                // It is stopped before it starts, so the track stays bare.
                let gate = hold(stage.controller.analysis())?;
                stage.click("Analyze…")?;
                ensure!(!analyzed(stage), "Nothing is analyzed.");
                stage.command("stop-analysis");
                drop(gate);
                Ok(())
            },
            |stage| analyzed(stage) && answered(stage) && view!(stage).get_bare(),
        ),
        step(
            "one with only a key",
            |stage| {
                stage.picture("OPENLIB_SMOKE_MATCHES_NOKEY_SCREENSHOT")?;
                select(stage, "No Tempo")
            },
            |stage| {
                at_track(stage, "No Tempo, key 8A")
                    && !shown(stage).is_empty()
                    && note(stage).starts_with("This track has no BPM")
            },
        ),
        step(
            "a track that leaves the library is no longer matched",
            |stage| {
                stage.keep(vec![String::new(), track_id(stage, "No Tempo")?]);
                archive_kept(stage, true)
            },
            |stage| answered(stage) && view!(stage).get_no_track(),
        ),
        step(
            "Escape only closes the panel where it lies over the table",
            |stage| {
                archive_kept(stage, false)?;
                stage.ui().invoke_focus_table();
                escape(stage)
            },
            |stage| {
                if stage.narrow {
                    closed(stage)
                } else {
                    answered(stage)
                }
            },
        ),
        step(
            "the details of a track",
            |stage| {
                select(stage, "North Pier")?;
                stage.command("panel:details");
                Ok(())
            },
            |stage| find(&stage.ui(), "Find matches").is_some(),
        ),
        step(
            "their button",
            |stage| stage.click("Find matches"),
            |stage| at_track(stage, "North Pier") && on_row(stage, &shown(stage)[0]),
        ),
        step(
            "Escape in the list goes back to the table",
            escape,
            |stage| {
                let now = voice(&stage.ui());
                now.path.iter().any(|name| name == "All tracks") && closed(stage) == stage.narrow
            },
        ),
        step(
            "another track on the deck",
            |stage| {
                stage.command("panel:matches");
                select(stage, "Tin Roof")?;
                stage.command("load-deck");
                select(stage, "North Pier")
            },
            |stage| at_track(stage, "North Pier"),
        ),
        step(
            "has a button under More",
            |stage| stage.click("More options"),
            |stage| {
                view!(stage).get_options_open()
                    && find(&stage.ui(), "Match the loaded track").is_some()
            },
        ),
        step(
            "is matched by its button",
            |stage| stage.click("Match the loaded track"),
            |stage| {
                at_track(stage, "Tin Roof")
                    && on_row(stage, &shown(stage)[0])
                    && find(&stage.ui(), "Match the loaded track").is_none()
            },
        ),
        step(
            "a track from there stays until another one is selected",
            |stage| {
                stage.press(SHIFT, Key::F10)?;
                keep_first(stage)?;
                stage.choose("matches")
            },
            |stage| at_track(stage, &kept(stage)),
        ),
        step(
            "without a selection it is about the loaded track",
            |stage| {
                stage.controller.state().borrow_mut().cursor = None;
                stage.controller.refresh_mix();
                stage.command("panel:matches");
                Ok(())
            },
            |stage| at_track(stage, "Tin Roof"),
        ),
        step(
            "listening to a match",
            |stage| {
                keep_first(stage)?;
                click_row(stage, 0)?;
                stage.letter(&[], " ")
            },
            |stage| {
                let ui = stage.ui();
                let deck = ui.global::<Deck>();
                deck.get_title() == kept(stage) && deck.get_playing()
            },
        ),
        step(
            "keeps the list",
            |stage| stage.letter(&[], " "),
            |stage| {
                !stage.ui().global::<Deck>().get_playing()
                    && at_track(stage, "Tin Roof")
                    && fits(stage, &kept(stage))
            },
        ),
        step(
            "and then goes",
            |stage| {
                // An empty deck leaves the panel its height for what follows.
                if let Some(playback) = stage.controller.playback() {
                    playback.unload();
                }
                select(stage, "Soft Engine")
            },
            |stage| at_track(stage, "Soft Engine"),
        ),
        step(
            "one that was matched before",
            |stage| {
                let id = track_id(stage, "North Pier")?;
                stage.controller.find_matches(Some(&id));
                Ok(())
            },
            |stage| at_track(stage, "North Pier"),
        ),
        step(
            "the tab put away",
            |stage| {
                stage.command("panel:hide");
                Ok(())
            },
            closed,
        ),
        step(
            "does not come back after another selection",
            |stage| {
                select(stage, "Tin Roof")?;
                select(stage, "Soft Engine")?;
                stage.command("panel:matches");
                Ok(())
            },
            |stage| at_track(stage, "Soft Engine"),
        ),
        step(
            "the tab itself",
            |stage| {
                stage.command("panel:details");
                stage.click("Matches")
            },
            |stage| at_track(stage, "Soft Engine"),
        ),
        step(
            "three tabs fit the smallest panel",
            |stage| {
                queue_twelve(stage);
                stage.ui().global::<Workspace>().set_inspector_size(1.0);
                Ok(())
            },
            |stage| {
                tabs_fit(
                    stage,
                    290.0,
                    &["Matches", "Track details", "Queue, 12 tracks"],
                )
            },
        ),
        step(
            "as wide as before",
            |stage| {
                stage.picture("OPENLIB_SMOKE_MATCHES_TABS_SCREENSHOT")?;
                stage.ui().global::<Workspace>().set_inspector_size(0.0);
                stage.ui().global::<Deck>().invoke_clear_queue();
                Ok(())
            },
            |stage| queued(stage).is_empty(),
        ),
        step(
            "all of it put away",
            |stage| {
                stage.command("panel:hide");
                Ok(())
            },
            closed,
        ),
    ]
}

fn ways_in() -> Vec<Step> {
    vec![
        step(
            "a set with empty slots",
            |stage| {
                let id = string(&stage.saved(SET), "id").to_owned();
                stage.controller.open_set(&id);
                Ok(())
            },
            |stage| {
                stage.settled()
                    && stage.ui().global::<Sets>().get_slots().row_count() == 6
                    && find(&stage.ui(), "Empty slot 2").is_some()
            },
        ),
        step(
            "the slot's button",
            |stage| {
                stage.click("Empty slot 2")?;
                stage.picture("OPENLIB_SMOKE_SUGGEST_SLOT_SCREENSHOT")?;
                stage.click("Find a match for")
            },
            |stage| {
                at_slot(stage, "Slot 2 of 6")
                    && fits(stage, "Clear Water")
                    && fits(stage, "Soft Engine")
                    && !fits(stage, "North Pier")
                    && !fits(stage, "Harbor Bell")
                    && !fits(stage, "Wrong Key")
                    && !fits(stage, "No Tempo")
                    && view!(stage)
                        .get_around()
                        .contains("After North Pier, 100 BPM, key 8A")
                    && view!(stage).get_count().contains(" left out without BPM")
                    && on_row(stage, &shown(stage)[0])
            },
        ),
        step(
            "four tabs fit it too",
            |stage| {
                queue_twelve(stage);
                stage.ui().global::<Workspace>().set_inspector_size(1.0);
                Ok(())
            },
            |stage| {
                tabs_fit(
                    stage,
                    330.0,
                    &["Matches", "Track details", "Queue, 12 tracks", "Set, "],
                )
            },
        ),
        step(
            "wide again",
            |stage| {
                stage.picture("OPENLIB_SMOKE_MATCHES_SET_TABS_SCREENSHOT")?;
                stage.ui().global::<Workspace>().set_inspector_size(0.0);
                stage.ui().global::<Deck>().invoke_clear_queue();
                Ok(())
            },
            |stage| queued(stage).is_empty(),
        ),
        step(
            "Escape goes back to the slot",
            |stage| {
                stage.picture("OPENLIB_SMOKE_MATCHES_SLOT_SCREENSHOT")?;
                escape(stage)
            },
            |stage| on_slot(stage, "slot 2"),
        ),
        step(
            "S on the slot",
            |stage| stage.letter(&[], "s"),
            |stage| at_slot(stage, "Slot 2 of 6"),
        ),
        step("closing again", escape, |stage| on_slot(stage, "slot 2")),
        step(
            "the slot's menu",
            |stage| {
                stage.press(SHIFT, Key::F10)?;
                stage.choose("suggest")
            },
            |stage| at_slot(stage, "Slot 2 of 6"),
        ),
        step("closing after the menu", escape, |stage| {
            on_slot(stage, "slot 2")
        }),
        step(
            "the set's menu",
            |stage| {
                stage.click("Set actions")?;
                stage.choose("suggest")
            },
            |stage| at_slot(stage, "Slot 2 of 6"),
        ),
        step("closing after the set's menu", escape, closed),
        step(
            "the command",
            |stage| {
                stage.command("suggest-tracks");
                Ok(())
            },
            |stage| at_slot(stage, "Slot 2 of 6"),
        ),
        step(
            "→ goes to the next slot",
            |stage| stage.press(&[], Key::RightArrow),
            |stage| {
                at_slot(stage, "Slot 3 of 6")
                    && view!(stage).get_put_label() == "Replace Tin Roof"
                    && view!(stage).get_now() == "Tin Roof"
            },
        ),
        step(
            "the tab again stays on that slot",
            |stage| {
                stage.controller.show_panel("matches");
                Ok(())
            },
            |stage| at_slot(stage, "Slot 3 of 6"),
        ),
        step(
            "← goes back, twice to the first",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_REPLACE_SCREENSHOT")?;
                stage.press(&[], Key::LeftArrow)?;
                stage.press(&[], Key::LeftArrow)
            },
            |stage| {
                at_slot(stage, "Slot 1 of 6")
                    && view!(stage).get_around().starts_with("First in the set")
                    && !view!(stage).get_has_before()
            },
        ),
        step(
            "the arrow button",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_FIRST_SCREENSHOT")?;
                stage.click("Slot after")
            },
            |stage| at_slot(stage, "Slot 2 of 6"),
        ),
    ]
}

fn rules() -> Vec<Step> {
    vec![
        step(
            "Escape in an open choice closes only that",
            |stage| {
                stage.click("BPM rule")?;
                escape(stage)
            },
            |stage| ready(stage) && view!(stage).get_bpm_mode() == 1,
        ),
        step(
            "the same BPM",
            |stage| pick(stage, "BPM rule", 0),
            |stage| ready(stage) && view!(stage).get_bpm_mode() == 0 && !fits(stage, "Second Wind"),
        ),
        step(
            "a custom BPM",
            |stage| pick(stage, "BPM rule", 2),
            |stage| ready(stage) && find(&stage.ui(), "Largest difference in BPM").is_some(),
        ),
        step(
            "a wrong one is said and changes nothing",
            |stage| {
                stage.keep(shown(stage));
                type_into(stage, "Largest difference in BPM", "x")?;
                stage.press(&[], Key::Return)
            },
            |stage| {
                ready(stage)
                    && view!(stage).get_note_is_error()
                    && note(stage).starts_with("Enter a difference from 0 to 50 BPM")
                    && shown(stage) == *stage.kept.borrow()
            },
        ),
        step(
            "a right one",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_WRONG_SCREENSHOT")?;
                type_into(stage, "Largest difference in BPM", "8")
            },
            |stage| ready(stage) && !view!(stage).get_note_is_error() && fits(stage, "Harbor Bell"),
        ),
        step(
            "any BPM",
            |stage| pick(stage, "BPM rule", 3),
            |stage| {
                ready(stage)
                    && view!(stage).get_rows().row_count() == 60
                    && fits(stage, "Far away 01")
            },
        ),
        step(
            "more rows come with the end of the list",
            |stage| {
                keep_first(stage)?;
                click_row(stage, 0)?;
                stage.press(&[], Key::End)
            },
            |stage| {
                ready(stage)
                    && view!(stage).get_rows().row_count() > FAR
                    && view!(stage).get_cursor() == 59
            },
        ),
        step(
            "the other options",
            |stage| stage.click("More options"),
            |stage| options_open(stage) && voice(&stage.ui()).label.starts_with("Done"),
        ),
        step(
            "Reset",
            |stage| stage.click("Reset all rules"),
            |stage| {
                ready(stage)
                    && view!(stage).get_bpm_mode() == 1
                    && !view!(stage).get_can_reset()
                    && !fits(stage, "Harbor Bell")
            },
        ),
        step(
            "no key rule",
            |stage| pick(stage, "Key rule", 2),
            |stage| ready(stage) && view!(stage).get_key_mode() == 2 && fits(stage, "Wrong Key"),
        ),
        step(
            "a strict one",
            |stage| pick(stage, "Key rule", 0),
            |stage| ready(stage) && view!(stage).get_key_mode() == 0 && !fits(stage, "Wrong Key"),
        ),
        step(
            "a loose one, without half time",
            |stage| {
                pick(stage, "Key rule", 1)?;
                option(stage, "Half and double time")
            },
            |stage| {
                ready(stage) && view!(stage).get_key_mode() == 1 && !view!(stage).get_half_double()
            },
        ),
        step(
            "rating instead of the plan",
            |stage| {
                option(stage, "Close to the energy plan")?;
                option(stage, "Higher rating")
            },
            |stage| {
                ready(stage)
                    && view!(stage).get_prefer_rating()
                    && !view!(stage).get_prefer_energy()
                    && reason(stage, "Clear Water").ends_with("5 stars")
            },
        ),
        step(
            "preferred genres open",
            |stage| option(stage, "Preferred genres"),
            |stage| find(&stage.ui(), "Disco").is_some(),
        ),
        step(
            "a preferred genre is a reason",
            |stage| option(stage, "Disco"),
            |stage| ready(stage) && reason(stage, "Paper Moon").ends_with("Disco"),
        ),
        step(
            "only one genre",
            |stage| {
                option(stage, "Preferred genres")?;
                stage.click("Reset all rules")?;
                option(stage, "Only from genres")?;
                option(stage, "Disco")
            },
            |stage| {
                ready(stage)
                    && view!(stage).get_option_count() == 1
                    && shown(stage) == ["Paper Moon"]
                    && view!(stage).get_loosen().row_count() > 0
            },
        ),
        step(
            "nothing fits",
            |stage| {
                stage.picture("OPENLIB_SMOKE_MATCHES_OPTIONS_SCREENSHOT")?;
                view!(stage).set_energy_from("9".into());
                view!(stage).invoke_typed(true);
                Ok(())
            },
            |stage| {
                ready(stage)
                    && shown(stage).is_empty()
                    && view!(stage).get_count() == "No track fits"
                    && view!(stage).get_loosen().row_count() > 0
            },
        ),
        step("Escape goes back to the matches", escape, |stage| {
            ready(stage)
                && !view!(stage).get_options_open()
                && voice(&stage.ui()).path.iter().any(|name| name == "Matches")
        }),
        step(
            "a rule is loosened",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_NONE_SCREENSHOT")?;
                let labels = view!(stage).get_loosen();
                let mut labels = labels.iter();
                let energy = labels.find(|loosen| loosen.label.starts_with("Any energy"));
                stage.click(&energy.context("Energy is not offered.")?.spoken)
            },
            |stage| {
                ready(stage)
                    && view!(stage).get_energy_from().is_empty()
                    && shown(stage) == ["Paper Moon"]
            },
        ),
        step(
            "Reset takes the filters away",
            |stage| {
                stage.click("More options, 1 set")?;
                option(stage, "Only from genres")?;
                stage.click("Reset all rules")
            },
            |stage| ready(stage) && view!(stage).get_option_count() == 0 && shown(stage).len() > 4,
        ),
    ]
}

fn presets() -> Vec<Step> {
    let menu_open = |stage: &Stage| stage.ui().global::<Workspace>().get_menu_open();
    vec![
        step(
            "rules to save",
            |stage| {
                tab_to(stage, "Higher rating")?;
                stage.letter(&[], " ")
            },
            |stage| ready(stage) && view!(stage).get_prefer_rating(),
        ),
        step(
            "the presets",
            |stage| option(stage, "Presets, "),
            move |stage| menu_open(stage),
        ),
        step(
            "a preset needs a name",
            |stage| {
                stage.choose("preset-save")?;
                change_form(stage, " ");
                Ok(())
            },
            |stage| {
                let ui = stage.ui();
                ui.global::<Workspace>().get_form_error() == "Enter a preset name."
            },
        ),
        step(
            "saving one",
            |stage| {
                change_form(stage, "Best rated");
                Ok(())
            },
            |stage| form_closed(stage) && view!(stage).get_preset_label() == "Best rated",
        ),
        step(
            "a change is named",
            |stage| stage.click("Reset all rules"),
            |stage| ready(stage) && view!(stage).get_preset_label() == "Best rated, changed",
        ),
        step(
            "loading it again",
            |stage| {
                option(stage, "Presets, ")?;
                stage.picture("OPENLIB_SMOKE_SUGGEST_PRESETS_SCREENSHOT")?;
                let ui = stage.ui();
                let items = ui.global::<Workspace>().get_menu_items();
                let saved = items.iter().find(|item| item.label == "Best rated");
                stage.choose(&saved.context("The preset is not in the menu.")?.action)
            },
            |stage| {
                ready(stage)
                    && view!(stage).get_prefer_rating()
                    && view!(stage).get_preset_label() == "Best rated"
            },
        ),
        step(
            "renaming it",
            |stage| {
                option(stage, "Presets, ")?;
                stage.choose("preset-rename")?;
                change_form(stage, "Stars first");
                Ok(())
            },
            |stage| form_closed(stage) && view!(stage).get_preset_label() == "Stars first",
        ),
        step(
            "deleting asks first",
            |stage| {
                option(stage, "Presets, ")?;
                stage.choose("preset-delete")
            },
            |stage| stage.ui().global::<Workspace>().get_form_title() == "Delete preset?",
        ),
        step(
            "and leaves the rules",
            |stage| {
                stage.ui().global::<Workspace>().invoke_submit_form();
                Ok(())
            },
            |stage| {
                form_closed(stage)
                    && view!(stage).get_preset_label() == "Presets"
                    && view!(stage).get_prefer_rating()
            },
        ),
        step(
            "Escape in the menu closes only that",
            |stage| {
                stage.click("Reset all rules")?;
                option(stage, "Presets, ")?;
                escape(stage)
            },
            move |stage| ready(stage) && !menu_open(stage) && !view!(stage).get_can_reset(),
        ),
    ]
}

fn filling() -> Vec<Step> {
    vec![
        step(
            "Done",
            |stage| stage.click("Done, back"),
            |stage| {
                ready(stage)
                    && !view!(stage).get_options_open()
                    && voice(&stage.ui()).inside("Matches")
            },
        ),
        step(
            "Space plays the chosen track",
            |stage| {
                let title = shown(stage).into_iter().nth(1).context("Too few fit.")?;
                stage.keep(vec![title]);
                click_row(stage, 1)?;
                stage.letter(&[], " ")
            },
            |stage| {
                let ui = stage.ui();
                let deck = ui.global::<Deck>();
                deck.get_title() == kept(stage) && deck.get_playing() && on_row(stage, &kept(stage))
            },
        ),
        step(
            "Space stops it",
            |stage| stage.letter(&[], " "),
            |stage| !stage.ui().global::<Deck>().get_playing(),
        ),
        step(
            "a surprise is only chosen",
            |stage| {
                stage.click("More options")?;
                option(stage, "Surprise me")
            },
            |stage| {
                ready(stage)
                    && !view!(stage).get_options_open()
                    && note(stage).starts_with("Surprise: ")
                    && slots(stage)[1].is_empty()
            },
        ),
        step(
            "Return fills the slot and goes to the next empty one",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_SURPRISE_SCREENSHOT")?;
                keep_first(stage)?;
                stage.press(&[], Key::Home)?;
                stage.press(&[], Key::Return)
            },
            |stage| {
                at_slot(stage, "Slot 4 of 6")
                    && slots(stage)[1] == kept(stage)
                    && note(stage) == format!("{} is in slot 2. Now slot 4.", kept(stage))
                    && on_row(stage, &shown(stage)[0])
            },
        ),
        step(
            "⌘Z takes it out and goes back",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_FILLED_SCREENSHOT")?;
                stage.letter(COMMAND, "z")
            },
            |stage| {
                at_slot(stage, "Slot 2 of 6")
                    && slots(stage)[1].is_empty()
                    && note(stage) == "Slot 2 is empty again."
            },
        ),
        step(
            "the button fills it too",
            |stage| {
                keep_first(stage)?;
                stage.click("Fill slot 2")
            },
            |stage| at_slot(stage, "Slot 4 of 6") && slots(stage)[1] == kept(stage),
        ),
        step(
            "a set that another copy changed",
            |stage| {
                let id = stage.saved(SET)["id"].clone();
                let payload = json!({"id": id, "changes": {"overlapSeconds": 20}});
                stage.backend.run("updateSet", payload)?;
                stage.keep(slots(stage));
                stage.press(&[], Key::Return)
            },
            |stage| {
                at_slot(stage, "Slot 4 of 6")
                    && note(stage).starts_with("The set has changed, ")
                    && slots(stage) == *stage.kept.borrow()
            },
        ),
        step(
            "a double click only plays",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_CHANGED_SCREENSHOT")?;
                keep_first(stage)?;
                click_row(stage, 0)?;
                click_row(stage, 0)
            },
            |stage| {
                stage.ui().global::<Deck>().get_title() == kept(stage)
                    && stage.ui().global::<Deck>().get_playing()
                    && at_slot(stage, "Slot 4 of 6")
                    && slots(stage)[3].is_empty()
            },
        ),
        step(
            "Pause, and the primary button",
            |stage| {
                stage.click(&format!("Pause {}", chosen(stage)))?;
                stage.click("Fill slot 4")
            },
            |stage| {
                !stage.ui().global::<Deck>().get_playing()
                    && at_slot(stage, "Slot 5 of 6")
                    && slots(stage)[3] == kept(stage)
            },
        ),
        step(
            "a rule of the set is loosened in the set",
            |stage| {
                let id = stage.saved(SET)["id"].clone();
                let payload = json!({"id": id, "changes": {"rules": {"artistSpacing": 5}}});
                stage.backend.run("updateSet", payload)?;
                stage.controller.refresh();
                Ok(())
            },
            |stage| {
                let loosen = view!(stage).get_loosen();
                let label = "No artist spacing, in the whole set";
                ready(stage) && loosen.iter().any(|loosen| loosen.label.starts_with(label))
            },
        ),
        step(
            "and says so",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_SPACING_SCREENSHOT")?;
                stage.click("No artist spacing")
            },
            |stage| {
                at_slot(stage, "Slot 5 of 6")
                    && note(stage) == "That rule is changed for the whole set."
                    && stage.saved(SET)["rules"]["artistSpacing"] == 0
                    && !shown(stage).is_empty()
            },
        ),
        step(
            "a track that leaves the library leaves the list",
            |stage| {
                let row = view!(stage).get_rows().row_data(0);
                let row = row.context("Nothing fits.")?;
                stage.keep(vec![row.title.into(), row.id.into()]);
                archive_kept(stage, true)
            },
            |stage| at_slot(stage, "Slot 5 of 6") && !shown(stage).contains(&kept(stage)),
        ),
        step(
            "and comes back with it",
            |stage| archive_kept(stage, false),
            |stage| at_slot(stage, "Slot 5 of 6") && shown(stage).contains(&kept(stage)),
        ),
        step(
            "the last empty slot",
            |stage| {
                keep_first(stage)?;
                // The track chosen before is still chosen.
                stage.press(&[], Key::Home)?;
                stage.click("Fill slot 5")
            },
            |stage| {
                at_slot(stage, "Slot 5 of 6")
                    && note(stage).ends_with("No slot is empty.")
                    && slots(stage)[4] == kept(stage)
                    && view!(stage).get_put_label().starts_with("Replace ")
            },
        ),
        step(
            "another track in its place",
            |stage| {
                keep_first(stage)?;
                stage.click("Replace ")
            },
            |stage| {
                at_slot(stage, "Slot 5 of 6")
                    && note(stage).contains(" instead of ")
                    && slots(stage)[4] == kept(stage)
            },
        ),
        step(
            "a new slot at the end",
            |stage| {
                stage.click("Slot after")?;
                stage.click("Slot after")
            },
            |stage| {
                at_slot(stage, "New slot 7")
                    && view!(stage).get_put_label() == "Add as slot 7"
                    && !view!(stage).get_has_after()
            },
        ),
        step(
            "is only made with its track",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_NEW_SCREENSHOT")?;
                ensure!(slots(stage).len() == 6, "There is a slot already.");
                keep_first(stage)?;
                stage.click("Add as slot 7")
            },
            |stage| at_slot(stage, "Slot 7 of 7") && slots(stage)[6] == kept(stage),
        ),
        step(
            "another selected row does not leave the slot",
            |stage| {
                keep_first(stage)?;
                click_row(stage, 0)?;
                stage.press(SHIFT, Key::F10)?;
                stage.choose("show")
            },
            |stage| {
                let state = stage.controller.state().borrow();
                let selected = state
                    .cursor
                    .as_deref()
                    .and_then(|id| state.catalog.track(id));
                selected.is_some_and(|track| track["title"] == kept(stage))
                    && at_slot(stage, "Slot 7 of 7")
            },
        ),
        step(
            "the selected track instead",
            |stage| stage.click("Selected track"),
            |stage| at_track(stage, &kept(stage)) && find(&stage.ui(), "Add to queue").is_some(),
        ),
        step(
            "a match's two buttons",
            |stage| {
                let first = shown(stage).into_iter().next().context("Nothing fits.")?;
                stage.click(&format!("{first}, Add to queue"))?;
                // The table under the panel has a button with the same name.
                let name = format!("Add {first} ");
                let all = controls(&stage.ui());
                let button = all.iter().find(|one| {
                    one.path.iter().any(|part| part == "Matches") && one.label.starts_with(&name)
                });
                let (x, y) = button.context("The match has no button for the set.")?.middle();
                stage.click_at(LogicalPosition::new(x, y))?;
                stage.keep(vec![kept(stage), first]);
                Ok(())
            },
            |stage| {
                let first = stage.kept.borrow()[1].clone();
                stage.settled()
                    && queued(stage) == [first.clone()]
                    && slots(stage).len() == 8
                    && slots(stage).contains(&first)
            },
        ),
        step(
            "taken back",
            |stage| {
                stage.ui().global::<Deck>().invoke_clear_queue();
                stage.ui().global::<Sets>().invoke_command("undo".into());
                Ok(())
            },
            |stage| ready(stage) && queued(stage).is_empty() && slots(stage).len() == 7,
        ),
        step(
            "stays when the tab is left",
            |stage| {
                stage.command("panel:details");
                stage.click("Matches")
            },
            |stage| at_track(stage, &kept(stage)),
        ),
        step(
            "and the slot comes back",
            |stage| stage.click("Set slot"),
            |stage| at_slot(stage, "Slot 7 of 7"),
        ),
        step(
            "the panel put away",
            |stage| {
                stage.command("panel:hide");
                Ok(())
            },
            closed,
        ),
        step(
            "the same rules the next time",
            |stage| {
                stage.command("suggest-tracks");
                Ok(())
            },
            |stage| ready(stage) && !view!(stage).get_can_reset(),
        ),
        step(
            "closed again",
            |stage| {
                stage.command("panel:hide");
                Ok(())
            },
            closed,
        ),
    ]
}

fn learning() -> Vec<Step> {
    fn page(stage: &Stage, title: &str) -> bool {
        let ui = stage.ui();
        let page = ui.global::<Workflows>();
        page.get_title() == title && !page.get_busy() && !page.get_failed()
    }
    fn learns(stage: &Stage) -> Value {
        let state = stage.backend.run("suggestLearning", json!({}));
        state.unwrap_or_default()
    }
    vec![
        step(
            "Settings has the matches",
            |stage| {
                let ui = stage.ui();
                ui.global::<Workspace>()
                    .invoke_open_shelf("settings".into());
                Ok(())
            },
            |stage| find(&stage.ui(), "Track columns").is_some(),
        ),
        step(
            "further down, as the groups above can fill the window",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_SETTINGS_SCREENSHOT")?;
                let position = stage.at("Track columns", (0.5, 0.5))?;
                stage.event(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: -200.0 })
            },
            |stage| find(&stage.ui(), "Matches").is_some(),
        ),
        step(
            "their page",
            |stage| stage.click("Matches"),
            |stage| {
                page(stage, "Matches")
                    && find(&stage.ui(), "Learn from my sets").is_some()
                    && learns(stage)["on"] == false
            },
        ),
        step(
            "the switch works at once",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_LEARNING_SCREENSHOT")?;
                stage.click("Learn from my sets")
            },
            |stage| page(stage, "Matches") && learns(stage)["on"] == true,
        ),
        step(
            "and by the keyboard",
            |stage| {
                for _ in 0..12 {
                    if voice(&stage.ui()).label == "Learn from my sets" {
                        break;
                    }
                    stage.press(&[], Key::Tab)?;
                }
                stage.letter(&[], " ")
            },
            |stage| page(stage, "Matches") && learns(stage)["on"] == false,
        ),
        step(
            "which stays on the switch",
            |stage| stage.letter(&[], " "),
            |stage| {
                page(stage, "Matches")
                    && learns(stage)["on"] == true
                    && voice(&stage.ui()).label == "Learn from my sets"
            },
        ),
        step(
            "starting over asks",
            |stage| stage.click("Start over…"),
            |stage| page(stage, "Start over?"),
        ),
        step(
            "and counts from now",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_START_OVER_SCREENSHOT")?;
                stage.click("Forget and start over")
            },
            |stage| {
                page(stage, "Matches")
                    && learns(stage)["since"].is_string()
                    && learns(stage)["kept"] == 0
                    && slots(stage).len() == 7
            },
        ),
        step(
            "leaving the page",
            |stage| {
                stage.controller.close_set();
                stage.press(&[], Key::Escape)
            },
            |stage| stage.ui().global::<Sets>().get_open_id().is_empty(),
        ),
    ]
}

fn slots_of(stage: &Stage, name: &str) -> Vec<String> {
    let set = stage.saved(name);
    let slots = array(&set["slots"]).iter();
    slots.map(|slot| string(slot, "title").into()).collect()
}

fn id_of(stage: &Stage, title: &str) -> Result<Value> {
    let state = stage.backend.run("state", json!({}))?;
    let mut tracks = array(&state["tracks"]).iter();
    let track = tracks.find(|track| track["title"] == title);
    Ok(track.context("There is no such track.")?["id"].clone())
}

fn track_id(stage: &Stage, title: &str) -> Result<String> {
    Ok(id_of(stage, title)?.as_str().unwrap_or_default().to_owned())
}

fn open_set(stage: &Stage, name: &str) {
    let id = string(&stage.saved(name), "id").to_owned();
    stage.controller.open_set(&id);
}

fn choose_list(stage: &Stage, name: &str) -> Result<()> {
    let at = view!(stage)
        .get_playlists()
        .iter()
        .position(|list| list == name);
    let at = at.context("The playlist cannot be chosen.")?;
    view!(stage).invoke_choose("playlist".into(), at as i32);
    Ok(())
}

/// Puts every track but one in the archive, or brings those back.
fn archive_others(stage: &Stage, title: &str, archived: bool) -> Result<()> {
    if archived {
        let state = stage.backend.run("state", json!({}))?;
        let others = array(&state["tracks"])
            .iter()
            .filter(|track| track["title"] != title && track["archived"] != true);
        stage.keep(others.map(|track| string(track, "id").to_owned()).collect());
    }
    let ids = stage.kept.borrow().clone();
    let payload = json!({"ids": ids, "archived": archived});
    stage.backend.run("archiveTracks", payload)?;
    stage.controller.refresh();
    Ok(())
}

/// Some ticks have gone by since the step kept nothing.
fn after_a_while(stage: &Stage) -> bool {
    stage.kept.borrow_mut().push(String::new());
    stage.kept.borrow().len() > 10
}

/// Rules of the set that only help together, and questions the library refuses.
fn refusals() -> Vec<Step> {
    fn gone(stage: &Stage) -> bool {
        ready(stage)
            && shown(stage).is_empty()
            && view!(stage).get_count().is_empty()
            && view!(stage)
                .get_message()
                .starts_with("The playlist to suggest from no longer exists.")
    }
    vec![
        step(
            "one track, and two rules of the set against it",
            |stage| {
                let items = [id_of(stage, "North Pier")?, Value::Null];
                let items = items.map(|id| json!({"query": "", "trackId": id}));
                let set = json!({"name": PAIR, "items": items});
                let set = stage.backend.run("createSetFromMatches", set)?;
                let rules = json!({"rules": {"artistSpacing": 1}});
                let payload = json!({"id": set["id"], "changes": rules});
                stage.backend.run("updateSet", payload)?;
                archive_others(stage, "North Pier", true)?;
                open_set(stage, PAIR);
                Ok(())
            },
            |stage| {
                stage.settled() && stage.ui().global::<Sets>().get_name() == PAIR && {
                    let state = stage.controller.state().borrow();
                    let mut tracks = state.catalog.tracks.iter();
                    tracks.all(|track| track["title"] == "North Pier" || track["archived"] == true)
                }
            },
        ),
        step(
            "are offered together",
            |stage| {
                stage.command("suggest-tracks");
                Ok(())
            },
            |stage| {
                let loosen = view!(stage).get_loosen();
                let label = "Allow repeats and No artist spacing, in the whole set";
                at_slot(stage, "Slot 2 of 2") && loosen.iter().any(|loosen| loosen.label == label)
            },
        ),
        step(
            "both change in one step, and → waits for that",
            |stage| {
                stage.click("Allow repeats and No artist spacing")?;
                stage.press(&[], Key::RightArrow)
            },
            |stage| {
                let rules = &stage.saved(PAIR)["rules"];
                at_slot(stage, "Slot 2 of 2")
                    && note(stage) == "Those rules are changed for the whole set."
                    && shown(stage) == ["North Pier"]
                    && rules["noRepeats"] == false
                    && rules["artistSpacing"] == 0
            },
        ),
        step(
            "⌘Z brings both back",
            |stage| stage.letter(COMMAND, "z"),
            |stage| {
                let rules = &stage.saved(PAIR)["rules"];
                at_slot(stage, "Slot 2 of 2")
                    && shown(stage).is_empty()
                    && rules["noRepeats"] == true
                    && rules["artistSpacing"] == 1
            },
        ),
        step(
            "the other tracks and a playlist",
            |stage| {
                let id = stage.saved(PAIR)["id"].clone();
                let payload = json!({"id": id, "changes": {"rules": null}});
                stage.backend.run("updateSet", payload)?;
                let ids = [id_of(stage, "Clear Water")?, id_of(stage, "Soft Engine")?];
                let list = json!({"name": LIST, "trackIds": ids});
                stage.backend.run("createPlaylist", list)?;
                archive_others(stage, "North Pier", false)
            },
            |stage| {
                let lists = view!(stage).get_playlists();
                let mut lists = lists.iter();
                ready(stage) && fits(stage, "Clear Water") && lists.any(|list| list == LIST)
            },
        ),
        step(
            "only from the playlist",
            |stage| choose_list(stage, LIST),
            |stage| {
                ready(stage)
                    && shown(stage).len() == 2
                    && fits(stage, "Clear Water")
                    && fits(stage, "Soft Engine")
            },
        ),
        step(
            "a track that leaves the playlist leaves the list",
            |stage| {
                let state = stage.backend.run("state", json!({}))?;
                let mut lists = array(&state["playlists"]).iter();
                let list = lists.find(|list| list["name"] == LIST);
                let id = string(list.context("The playlist is gone.")?, "id").to_owned();
                let changes = json!({"trackIds": [id_of(stage, "Clear Water")?]});
                let payload = json!({"id": id, "changes": changes});
                stage.backend.run("updatePlaylist", payload)?;
                stage.controller.refresh();
                Ok(())
            },
            |stage| ready(stage) && shown(stage) == ["Clear Water"],
        ),
        step(
            "a new genre can be chosen at once",
            |stage| {
                let payload =
                    json!({"id": id_of(stage, "Paper Moon")?, "changes": {"genre": "Zydeco"}});
                stage.backend.run("updateTrack", payload)?;
                stage.controller.refresh();
                Ok(())
            },
            |stage| {
                let lists = view!(stage).get_lists();
                let genres = lists.row_data(0).unwrap_or_default().options;
                ready(stage) && genres.iter().any(|genre| genre.name == "Zydeco")
            },
        ),
        step(
            "more than one page of tracks",
            |stage| {
                view!(stage).invoke_choose("bpm".into(), 3);
                choose_list(stage, "Any")
            },
            |stage| ready(stage) && shown(stage).len() == 60,
        ),
        step(
            "the second page of a slot",
            |stage| {
                view!(stage).invoke_viewport(50, 58);
                Ok(())
            },
            |stage| ready(stage) && shown(stage).len() > FAR,
        ),
        step(
            "a track from there stays chosen for the slot",
            |stage| {
                choose_far(stage)?;
                rename(stage, "Far off 02", "Far away 02")
            },
            |stage| ready(stage) && fits(stage, "Far away 02") && chosen(stage) == kept(stage),
        ),
        step(
            "the first one again",
            |stage| {
                view!(stage).set_cursor(0);
                view!(stage).invoke_viewport(0, 8);
                Ok(())
            },
            |stage| ready(stage) && view!(stage).get_cursor() == 0,
        ),
        step(
            "a playlist of all of them",
            |stage| {
                let state = stage.backend.run("state", json!({}))?;
                let tracks = array(&state["tracks"]).iter();
                let ids: Vec<_> = tracks.map(|track| track["id"].clone()).collect();
                let list = json!({"name": WHOLE, "trackIds": ids});
                stage.backend.run("createPlaylist", list)?;
                stage.controller.refresh();
                Ok(())
            },
            |stage| {
                ready(stage)
                    && view!(stage)
                        .get_playlists()
                        .iter()
                        .any(|list| list == WHOLE)
            },
        ),
        step(
            "to suggest from",
            |stage| choose_list(stage, WHOLE),
            |stage| ready(stage) && shown(stage).len() == 60,
        ),
        step(
            "deleted by another copy before the next page",
            |stage| {
                let state = stage.backend.run("state", json!({}))?;
                let mut lists = array(&state["playlists"]).iter();
                let list = lists.find(|list| list["name"] == WHOLE);
                let id = list.context("The playlist is gone.")?["id"].clone();
                stage.backend.run("deletePlaylist", json!({"id": id}))?;
                view!(stage).invoke_viewport(50, 58);
                Ok(())
            },
            gone,
        ),
        step(
            "and all tracks again",
            |stage| choose_list(stage, "Any"),
            |stage| ready(stage) && shown(stage).len() >= 60,
        ),
        step(
            "a playlist that another copy deleted",
            |stage| {
                let state = stage.backend.run("state", json!({}))?;
                let mut lists = array(&state["playlists"]).iter();
                let list = lists.find(|list| list["name"] == LIST);
                let id = list.context("The playlist is gone.")?["id"].clone();
                stage.backend.run("deletePlaylist", json!({"id": id}))?;
                choose_list(stage, LIST)
            },
            |stage| {
                gone(stage)
                    && at_slot(stage, "Slot 2 of 2")
                    && view!(stage)
                        .get_around()
                        .starts_with("After North Pier, 100 BPM")
            },
        ),
        step(
            "leaves nothing to load or put in",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_GONE_SCREENSHOT")?;
                view!(stage).invoke_viewport(0, 8);
                stage.press(&[], Key::Return)?;
                stage.keep(Vec::new());
                Ok(())
            },
            |stage| after_a_while(stage) && gone(stage) && slots_of(stage, PAIR)[1].is_empty(),
        ),
        step(
            "and the way to the next slot",
            |stage| stage.click("Slot after"),
            |stage| {
                gone(stage)
                    && at_slot(stage, "New slot 3")
                    && view!(stage).get_around().starts_with("After an empty slot")
            },
        ),
        step(
            "a new slot comes after what another copy added",
            |stage| {
                let id = stage.saved(PAIR)["id"].clone();
                let tracks = [id_of(stage, "Tin Roof")?];
                let payload = json!({"id": id, "op": "insert", "trackIds": tracks});
                stage.backend.run("editSet", payload)?;
                stage.click("More options")?;
                stage.click("Reset all rules")?;
                stage.click("Done, back")
            },
            |stage| {
                at_slot(stage, "New slot 4")
                    && view!(stage).get_around().starts_with("After Tin Roof")
                    && view!(stage).get_put_label() == "Add as slot 4"
                    && !shown(stage).is_empty()
            },
        ),
        step(
            "also when it is made",
            |stage| {
                keep_first(stage)?;
                stage.click("Add as slot 4")
            },
            |stage| {
                let slots = slots_of(stage, PAIR);
                at_slot(stage, "Slot 2 of 4") && slots[2] == "Tin Roof" && slots[3] == kept(stage)
            },
        ),
    ]
}

/// A plan over the tab, and a set that can take no more.
fn limits() -> Vec<Step> {
    fn planning(stage: &Stage) -> bool {
        stage.ui().global::<SetPlan>().get_open()
    }
    vec![
        step(
            "a plan opens over the tab",
            |stage| {
                stage.ui().global::<Sets>().invoke_command("fill".into());
                Ok(())
            },
            |stage| planning(stage) && ready(stage),
        ),
        step("and leaves it as it was", escape, |stage| {
            !planning(stage) && at_slot(stage, "Slot 2 of 4")
        }),
        step(
            "a set with no room",
            |stage| {
                let item = json!({"query": "", "trackId": id_of(stage, "North Pier")?});
                let items = vec![item; openlib::library::MAX_SLOTS];
                let payload = json!({"name": FULL, "items": items});
                stage.backend.run("createSetFromMatches", payload)?;
                open_set(stage, FULL);
                Ok(())
            },
            |stage| {
                !planning(stage)
                    && stage.ui().global::<Sets>().get_name() == FULL
                    && stage.settled()
            },
        ),
        step(
            "opens on its last slot and says why",
            |stage| {
                stage.command("suggest-tracks");
                Ok(())
            },
            |stage| {
                at_slot(stage, "Slot 1000 of 1000")
                    && note(stage) == NO_ROOM
                    && !view!(stage).get_has_after()
            },
        ),
        step(
            "the slot before it",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_FULL_SCREENSHOT")?;
                stage.press(&[], Key::LeftArrow)
            },
            |stage| at_slot(stage, "Slot 999 of 1000") && view!(stage).get_has_after(),
        ),
        step(
            "and the last again",
            |stage| stage.press(&[], Key::RightArrow),
            |stage| at_slot(stage, "Slot 1000 of 1000") && note(stage) != NO_ROOM,
        ),
        step(
            "with nothing after it",
            |stage| stage.press(&[], Key::RightArrow),
            |stage| at_slot(stage, "Slot 1000 of 1000") && note(stage) == NO_ROOM,
        ),
        step(
            "the full set put away",
            |stage| {
                stage.controller.close_set();
                Ok(())
            },
            // Without the set it is about the selected track again.
            |stage| {
                answered(stage)
                    && !view!(stage).get_in_slot()
                    && find(&stage.ui(), "Selected track").is_none()
                    && stage.ui().global::<Sets>().get_open_id().is_empty()
            },
        ),
        step(
            "the end",
            |stage| {
                stage.command("panel:hide");
                Ok(())
            },
            closed,
        ),
    ]
}

/// Goes to a slot, counted from 1, as from elsewhere.
fn go_to(stage: &Stage, slot: usize) -> Result<()> {
    let set = stage.saved(LATE);
    let slot = array(&set["slots"]).get(slot - 1);
    let id = string(slot.context("There is no such slot.")?, "id").to_owned();
    stage.controller.open_suggestions(Some(&id));
    Ok(())
}

fn set_command(stage: &Stage, command: &str) -> Result<()> {
    stage.ui().global::<Sets>().invoke_command(command.into());
    Ok(())
}

/// Puts the first match in, and leaves before the library can answer.
fn put_first(stage: &Stage) -> Result<()> {
    keep_first(stage)?;
    view!(stage).invoke_put(0);
    Ok(())
}

/// Whether the slot, counted from 1, holds the kept track, and is empty otherwise.
fn holds(stage: &Stage, slot: usize, kept_one: bool) -> bool {
    let title = if kept_one { kept(stage) } else { String::new() };
    slots_of(stage, LATE).get(slot - 1) == Some(&title)
}

/// Saves that end after the tab went on, and undo from wherever it is.
fn late() -> Vec<Step> {
    let gate: Rc<RefCell<Option<Sender<()>>>> = Rc::default();
    let (held, release) = (gate.clone(), gate);
    let (released, undone) = (Cell::new(false), Cell::new(false));
    vec![
        step(
            "a set for late answers",
            |stage| {
                let items = [
                    id_of(stage, "North Pier")?,
                    Value::Null,
                    id_of(stage, "Tin Roof")?,
                    Value::Null,
                    Value::Null,
                ];
                let items = items.map(|id| json!({"query": "", "trackId": id}));
                let set = json!({"name": LATE, "items": items});
                stage.backend.run("createSetFromMatches", set)?;
                open_set(stage, LATE);
                Ok(())
            },
            |stage| stage.settled() && stage.ui().global::<Sets>().get_name() == LATE,
        ),
        step(
            "its first empty slot",
            |stage| go_to(stage, 2),
            |stage| at_slot(stage, "Slot 2 of 5"),
        ),
        step(
            "a fill does not take the tab from a track",
            |stage| {
                put_first(stage)?;
                let id = track_id(stage, "Tin Roof")?;
                stage.controller.find_matches(Some(&id));
                Ok(())
            },
            |stage| ready(stage) && at_track(stage, "Tin Roof") && holds(stage, 2, true),
        ),
        step(
            "nor does its undo",
            |stage| set_command(stage, "undo"),
            |stage| ready(stage) && at_track(stage, "Tin Roof") && holds(stage, 2, false),
        ),
        step(
            "the slot, with another selection meanwhile",
            |stage| {
                go_to(stage, 2)?;
                select(stage, "Clear Water")?;
                select(stage, "Soft Engine")
            },
            |stage| at_slot(stage, "Slot 2 of 5"),
        ),
        step(
            "takes the pin away too",
            |stage| {
                view!(stage).invoke_command("track".into());
                Ok(())
            },
            |stage| at_track(stage, "Soft Engine"),
        ),
        step(
            "that slot again",
            |stage| go_to(stage, 2),
            |stage| at_slot(stage, "Slot 2 of 5"),
        ),
        step(
            "a fill does not take the tab from a slot chosen elsewhere",
            |stage| {
                put_first(stage)?;
                go_to(stage, 5)
            },
            |stage| at_slot(stage, "Slot 5 of 5") && holds(stage, 2, true),
        ),
        step(
            "the slot between",
            |stage| go_to(stage, 4),
            |stage| at_slot(stage, "Slot 4 of 5"),
        ),
        step(
            "a first save does not end a second one",
            |stage| {
                put_first(stage)?;
                view!(stage).invoke_command("track".into());
                view!(stage).invoke_command("slot".into());
                view!(stage).invoke_put(1);
                Ok(())
            },
            // The second was for the slot as it was before the first.
            |stage| {
                at_slot(stage, "Slot 4 of 5")
                    && holds(stage, 4, true)
                    && !note(stage).contains(" is in slot ")
                    && stage.notice().is_empty()
            },
        ),
        step(
            "undo of the first",
            |stage| set_command(stage, "undo"),
            |stage| at_slot(stage, "Slot 4 of 5") && holds(stage, 4, false),
        ),
        step(
            "a fill on its way when the tab is left",
            move |stage| {
                held.replace(Some(hold(stage.controller.jobs())?));
                put_first(stage)?;
                stage.command("panel:queue");
                Ok(())
            },
            move |stage| {
                // The library only answers once the tab is gone.
                if closed(stage) && !released.replace(true) {
                    release.take();
                }
                released.get() && stage.settled() && holds(stage, 4, true)
            },
        ),
        step(
            "does not move it when it is back",
            |stage| {
                stage.command("panel:matches");
                Ok(())
            },
            |stage| at_slot(stage, "Slot 4 of 5"),
        ),
        step(
            "another slot",
            |stage| go_to(stage, 1),
            |stage| at_slot(stage, "Slot 1 of 5"),
        ),
        step(
            "undo goes back to the slot that was filled then",
            |stage| set_command(stage, "undo"),
            |stage| {
                at_slot(stage, "Slot 4 of 5")
                    && holds(stage, 4, false)
                    && note(stage) == "Slot 4 is empty again."
            },
        ),
        step(
            "done again",
            |stage| set_command(stage, "redo"),
            |stage| at_slot(stage, "Slot 4 of 5") && holds(stage, 4, true),
        ),
        step(
            "from another slot",
            |stage| go_to(stage, 1),
            |stage| at_slot(stage, "Slot 1 of 5"),
        ),
        step(
            "the tab left once more",
            |stage| {
                stage.command("panel:queue");
                Ok(())
            },
            closed,
        ),
        step(
            "and back",
            |stage| {
                stage.command("panel:matches");
                Ok(())
            },
            |stage| at_slot(stage, "Slot 1 of 5"),
        ),
        step(
            "undone again it goes back once more",
            |stage| set_command(stage, "undo"),
            |stage| at_slot(stage, "Slot 4 of 5") && holds(stage, 4, false),
        ),
        step(
            "done once more",
            |stage| {
                set_command(stage, "redo")?;
                go_to(stage, 1)
            },
            |stage| at_slot(stage, "Slot 1 of 5") && holds(stage, 4, true),
        ),
        step(
            "undone while the tab is away",
            |stage| {
                stage.command("panel:queue");
                Ok(())
            },
            move |stage| {
                if closed(stage) && !undone.replace(true) {
                    let _ = set_command(stage, "undo");
                }
                undone.get() && stage.settled() && holds(stage, 4, false)
            },
        ),
        step(
            "it stays where it was",
            |stage| {
                stage.command("panel:matches");
                Ok(())
            },
            |stage| at_slot(stage, "Slot 1 of 5"),
        ),
    ]
}

/// From the list into the set, and what the library is watched for with a plan beside the tab.
fn among_the_set() -> Vec<Step> {
    fn planning(stage: &Stage) -> bool {
        stage.ui().global::<SetPlan>().get_open()
    }
    vec![
        step(
            "A adds the chosen match to the set",
            |stage| {
                stage.controller.take_keyboard();
                stage.keep(vec![chosen(stage)]);
                click_row(stage, view!(stage).get_cursor() as usize)?;
                stage.letter(&[], "a")
            },
            |stage| {
                at_slot(stage, "Slot 1 of 5")
                    && slots_of(stage, LATE).contains(&kept(stage))
                    // It is in the set now, and so no longer among the matches.
                    && !fits(stage, &kept(stage))
            },
        ),
        step(
            "a match dragged over the Set tab",
            |stage| {
                keep_first(stage)?;
                let row = view!(stage).get_rows().row_data(0).unwrap_or_default();
                stage.grab(stage.at(&row.spoken, (0.5, 0.5))?)?;
                let tab = stage.at("Set, ", (0.5, 0.5))?;
                stage.point(tab)?;
                stage.point(LogicalPosition::new(tab.x + 1.0, tab.y))
            },
            |stage| {
                stage.ui().global::<Sets>().get_shown() && find(&stage.ui(), "Empty slot").is_some()
            },
        ),
        step(
            "drops into an empty slot",
            |stage| stage.release(stage.at("Empty slot", (0.5, 0.65))?),
            |stage| stage.settled() && slots_of(stage, LATE).contains(&kept(stage)),
        ),
        step(
            "a playlist for the tab and a plan",
            |stage| {
                let list = json!({"name": LIST, "trackIds": [id_of(stage, "Clear Water")?]});
                stage.backend.run("createPlaylist", list)?;
                stage.controller.refresh();
                go_to(stage, 1)
            },
            |stage| {
                let mut lists = view!(stage).get_playlists().iter().collect::<Vec<_>>();
                lists.retain(|list| list == LIST);
                at_slot(stage, "Slot 1 of 5") && !lists.is_empty()
            },
        ),
        step(
            "the tab chooses from it",
            |stage| choose_list(stage, LIST),
            |stage| ready(stage) && stage.controller.suggest_playlist().is_some(),
        ),
        step(
            "and so does the plan",
            |stage| set_command(stage, "fill"),
            |stage| planning(stage) && ready(stage) && stage.controller.plan_playlist().is_some(),
        ),
        step(
            "without the tab only the plan's playlist counts",
            |stage| {
                stage.controller.show_panel("hide");
                Ok(())
            },
            |stage| planning(stage) && closed(stage) && stage.controller.suggest_watched(),
        ),
        step(
            "the tab beside the plan again",
            |stage| {
                stage.controller.show_panel("matches");
                Ok(())
            },
            |stage| planning(stage) && ready(stage),
        ),
        step("without the plan only the tab's", escape, |stage| {
            !planning(stage) && ready(stage) && stage.controller.suggest_watched()
        }),
        step(
            "any playlist",
            |stage| choose_list(stage, "Any"),
            |stage| ready(stage) && stage.controller.suggest_playlist().is_none(),
        ),
        step(
            "all of that put away",
            |stage| {
                stage.controller.close_set();
                stage.command("panel:matches");
                stage.command("panel:dismiss");
                Ok(())
            },
            |stage| stage.ui().global::<Sets>().get_open_id().is_empty(),
        ),
    ]
}

/// A made-up sound for a track: how much it has of two things that tracks can have in common,
/// then how dark (or bright, below zero) and how vocal it is.
const SOUNDS: [(&str, [f32; 4]); 9] = [
    ("North Pier", [1.0, 0.0, 0.5, 0.0]),
    ("Paper Moon", [1.0, 0.0, 0.5, 0.0]),
    ("Clear Water", [1.0, 0.3, 0.5, 0.0]),
    ("Long Shadow", [1.0, 0.9, 0.5, 0.0]),
    ("Soft Engine", [1.0, 0.1, -0.5, 0.0]),
    ("Tin Roof", [1.0, 0.9, -0.5, 0.0]),
    ("Wrong Key", [1.0, 0.2, 0.0, 0.0]),
    ("Harbor Bell", [0.0, 1.0, 0.0, 0.3]),
    ("Bare Walls", [1.0, 0.3, 0.0, 0.0]),
];

/// As if these tracks had been listened to. The model is not there in a test.
fn seed_vibes(stage: &Stage) -> Result<()> {
    const AXES: &[u8] = include_bytes!("../../../assets/models/vibe-axes.bin");
    const LONG: usize = 512;
    let along = |axis: usize, at: usize| {
        let at = (axis * LONG + at) * 4;
        f32::from_le_bytes([AXES[at], AXES[at + 1], AXES[at + 2], AXES[at + 3]])
    };
    let state = stage.backend.run("state", json!({}))?;
    let tracks = array(&state["tracks"]);
    let path = string(tracks.first().context("No tracks.")?, "path");
    let library = Path::new(path)
        .ancestors()
        .find(|folder| folder.join("library.sqlite").exists());
    let db = rusqlite::Connection::open(library.context("No library.")?.join("library.sqlite"))?;
    db.busy_timeout(Duration::from_secs(5))?;
    for (title, [one, other, dark, vocal]) in SOUNDS {
        let mut sound: Vec<_> = (0..LONG)
            .map(|at| vocal * along(3, at) - dark * along(0, at))
            .collect();
        sound[10] += one;
        sound[11] += other;
        let long = sound.iter().map(|part| part * part).sum::<f32>().sqrt();
        let bytes: Vec<_> = sound
            .iter()
            .flat_map(|part| (part / long).to_le_bytes())
            .collect();
        let track = tracks.iter().find(|track| track["title"] == title);
        let track = track.context("A track is gone.")?;
        let path = string(track, "path");
        db.execute(
            "INSERT OR REPLACE INTO track_vibes VALUES (?1, ?2, ?3, 1, ?4, 60.0)",
            rusqlite::params![string(track, "id"), path, signature(path)?, bytes],
        )?;
    }
    stage.controller.refresh();
    Ok(())
}

fn vibe_words(stage: &Stage) -> String {
    view!(stage).get_vibe_words().into()
}

/// These come in this order, whatever stands between them.
fn in_order(stage: &Stage, titles: &[&str]) -> bool {
    let shown = shown(stage);
    let mut rest = shown.iter();
    titles.iter().all(|title| rest.any(|shown| shown == title))
}

fn similar_to(stage: &Stage, title: &str) -> bool {
    at_track(stage, title)
        && view!(stage).get_like()
        && view!(stage).get_heading() == format!("Sounds like {title}")
}

/// What the sound of tracks does here: the third menu, a filter, and what sounds alike.
fn vibes() -> Vec<Step> {
    fn planning(stage: &Stage) -> bool {
        stage.ui().global::<SetPlan>().get_open()
    }
    vec![
        step(
            "a library nobody listened to",
            |stage| {
                stage.command("panel:matches");
                select(stage, "North Pier")
            },
            |stage| at_track(stage, "North Pier") && vibe_words(stage) == "Any vibe",
        ),
        step(
            "its vibe menu only offers to analyze",
            |stage| stage.click("Vibe"),
            |stage| {
                let ui = stage.ui();
                view!(stage).get_vibe_open()
                    && find(&ui, "Analyze vibe…").is_some()
                    && find(&ui, "Go more towards").is_none()
                    && voice(&ui).inside("Vibe of the matches")
            },
        ),
        step("Escape closes only that", escape, |stage| {
            !view!(stage).get_vibe_open()
                && at_track(stage, "North Pier")
                && voice(&stage.ui()).label == "Vibe"
        }),
        step(
            "what sounds like a track nobody listened to",
            |stage| {
                stage.picture("OPENLIB_SMOKE_MATCHES_VIBE_SCREENSHOT")?;
                stage.click("Find similar, ")
            },
            |stage| {
                similar_to(stage, "North Pier")
                    && view!(stage).get_gap() == "track"
                    && shown(stage).is_empty()
                    && find(&stage.ui(), "Analyze vibe…").is_some()
                    && find(&stage.ui(), "BPM rule").is_none()
            },
        ),
        step(
            "its analysis is of this track, also with others selected",
            |stage| {
                let others = HashSet::from([
                    track_id(stage, "Clear Water")?,
                    track_id(stage, "Long Shadow")?,
                ]);
                stage.controller.state().borrow_mut().selected = others;
                stage.click("Analyze vibe…")
            },
            |stage| {
                let ui = stage.ui();
                let vibes = ui.global::<Vibes>();
                vibes.get_dialog() == "model"
                    && vibes.get_purpose() == "Then it analyzes 1 track."
                    && track_id(stage, "North Pier")
                        .is_ok_and(|id| stage.controller.vibes().waiting_ids() == [id])
            },
        ),
        step(
            "not of one that is about to take its place",
            |stage| {
                escape(stage)?;
                select(stage, "Tin Roof")?;
                stage.click("Analyze vibe…")?;
                let dialog = stage.ui().global::<Vibes>().get_dialog();
                ensure!(dialog.is_empty(), "It asks about a track that does not show yet.");
                Ok(())
            },
            |stage| similar_to(stage, "Tin Roof"),
        ),
        step(
            "back to the first",
            |stage| select(stage, "North Pier"),
            |stage| {
                stage.ui().global::<Vibes>().get_dialog().is_empty()
                    && similar_to(stage, "North Pier")
            },
        ),
        step("Escape goes back to the mixes", escape, |stage| {
            at_track(stage, "North Pier") && !view!(stage).get_like() && fits(stage, "Clear Water")
        }),
        step("the same tracks, listened to", seed_vibes, |stage| {
            answered(stage) && !view!(stage).get_no_vibes()
        }),
        step(
            "the vibe menu by the keys",
            |stage| {
                click_row(stage, 0)?;
                // Past More.
                stage.press(SHIFT, Key::Backtab)?;
                stage.press(SHIFT, Key::Backtab)?;
                stage.letter(&[], " ")
            },
            |stage| {
                let now = voice(&stage.ui());
                view!(stage).get_vibe_open()
                    && now.inside("Stay close to this track’s sound")
                    && now.label == "Off"
            },
        ),
        step(
            "darker",
            |stage| {
                stage.press(&[], Key::Tab)?;
                stage.letter(&[], " ")
            },
            |stage| {
                answered(stage)
                    && vibe_words(stage) == "Darker"
                    && voice(&stage.ui()).label == "Dark"
                    && reason(stage, "Clear Water") == "Same key, dark"
                    && !reason(stage, "Soft Engine").contains("dark")
                    && in_order(stage, &["Clear Water", "Long Shadow", "Soft Engine"])
            },
        ),
        step(
            "and close, with the arrows",
            |stage| {
                stage.picture("OPENLIB_SMOKE_MATCHES_VIBES_SCREENSHOT")?;
                stage.press(SHIFT, Key::Backtab)?;
                stage.press(&[], Key::RightArrow)
            },
            |stage| {
                answered(stage)
                    && vibe_words(stage) == "Darker, close in sound"
                    && reason(stage, "Clear Water") == "Same key, dark, sounds close"
                    && reason(stage, "Long Shadow").contains("dark, somewhat alike")
            },
        ),
        step(
            "its opposite takes its place",
            |stage| stage.click("Bright"),
            |stage| {
                let poles = view!(stage).get_poles();
                answered(stage)
                    && vibe_words(stage) == "Brighter, close in sound"
                    && poles.iter().filter(|pole| pole.on).count() == 1
            },
        ),
        step(
            "a fifth is refused",
            |stage| {
                for name in ["Driving", "Hard", "Organic", "Vocal"] {
                    stage.click(name)?;
                }
                Ok(())
            },
            |stage| {
                answered(stage)
                    && vibe_words(stage) == "Brighter + 4"
                    && view!(stage).get_vibe_note() == "Four at most. Switch one off."
                    && find(&stage.ui(), "Four at most").is_some()
            },
        ),
        step(
            "all of it is remembered",
            |stage| {
                stage.picture("OPENLIB_SMOKE_MATCHES_VIBES_FULL_SCREENSHOT")?;
                escape(stage)?;
                stage.command("panel:hide");
                Ok(())
            },
            closed,
        ),
        step(
            "when the tab is back",
            |stage| {
                stage.command("panel:matches");
                Ok(())
            },
            |stage| at_track(stage, "North Pier") && vibe_words(stage) == "Brighter + 4",
        ),
        step(
            "and saved in a preset",
            |stage| {
                stage.click("More options")?;
                option(stage, "Presets, ")?;
                stage.choose("preset-save")?;
                change_form(stage, "Bright ones");
                Ok(())
            },
            |stage| {
                let title = stage.ui().global::<Workspace>().get_form_title();
                title.is_empty()
                    && answered(stage)
                    && view!(stage).get_preset_label() == "Bright ones"
            },
        ),
        step(
            "Reset takes it away",
            |stage| stage.click("Reset all rules"),
            |stage| answered(stage) && vibe_words(stage) == "Any vibe",
        ),
        step(
            "a vibe a track must have",
            |stage| {
                option(stage, "Must-have vibes")?;
                option(stage, "Dark")
            },
            |stage| {
                answered(stage)
                    && view!(stage).get_option_count() == 1
                    && view!(stage).get_must_words() == "Dark"
                    && view!(stage)
                        .get_count()
                        .contains(" left out without BPM, key or vibe")
                    && shown(stage).len() == 3
                    && !fits(stage, "Soft Engine")
            },
        ),
        step(
            "can be loosened",
            |stage| {
                stage.picture("OPENLIB_SMOKE_MATCHES_MUST_SCREENSHOT")?;
                escape(stage)
            },
            |stage| answered(stage) && !view!(stage).get_options_open(),
        ),
        step(
            "by the row under the list",
            |stage| {
                // A notice from before may still lie over the row.
                stage.ui().global::<Workspace>().invoke_dismiss_notice();
                stage.click("Any vibe, adds")
            },
            |stage| {
                answered(stage)
                    && view!(stage).get_option_count() == 0
                    && fits(stage, "Soft Engine")
            },
        ),
        step(
            "a rule that must stay",
            |stage| pick(stage, "BPM rule", 0),
            |stage| answered(stage) && view!(stage).get_bpm_mode() == 0,
        ),
        step(
            "what sounds alike, from the menu of a track",
            |stage| {
                stage.ui().invoke_focus_table();
                stage.press(SHIFT, Key::F10)?;
                stage.choose("find-similar")
            },
            |stage| {
                similar_to(stage, "North Pier")
                    // Only what was listened to, the closest first, at any BPM and key.
                    && in_order(stage, &["Paper Moon", "Clear Water", "Long Shadow", "Harbor Bell"])
                    && shown(stage).len() == SOUNDS.len() - 1
                    && reason(stage, "Paper Moon").starts_with("Same recording")
                    && reason(stage, "Clear Water").starts_with("Sounds close, same key, dark")
                    && reason(stage, "Harbor Bell").starts_with("Sounds different, +8 BPM, same key")
            },
        ),
        step(
            "follows the selection",
            |stage| {
                stage.picture("OPENLIB_SMOKE_MATCHES_SIMILAR_SCREENSHOT")?;
                select(stage, "Long Shadow")
            },
            |stage| similar_to(stage, "Long Shadow") && shown(stage)[0] != "Long Shadow",
        ),
        step(
            "and works without a BPM and a key",
            |stage| select(stage, "Bare Walls"),
            |stage| similar_to(stage, "Bare Walls") && fits(stage, "Clear Water"),
        ),
        step(
            "Return adds one to the queue",
            |stage| {
                click_row(stage, 0)?;
                keep_first(stage)?;
                stage.press(&[], Key::Return)
            },
            |stage| queued(stage).last() == Some(&kept(stage)) && similar_to(stage, "Bare Walls"),
        ),
        step(
            "a row's own menu",
            |stage| {
                stage.press(SHIFT, Key::F10)?;
                stage.choose("similar")
            },
            |stage| similar_to(stage, &kept(stage)),
        ),
        step(
            "back to the mixes, with their rules",
            |stage| {
                stage.ui().global::<Deck>().invoke_clear_queue();
                select(stage, "North Pier")?;
                stage.click("Back to mixes")
            },
            |stage| {
                at_track(stage, "North Pier")
                    && !view!(stage).get_like()
                    && view!(stage).get_heading() == "Goes with North Pier"
                    && view!(stage).get_bpm_mode() == 0
                    && vibe_words(stage) == "Any vibe"
            },
        ),
        step(
            "the set again",
            |stage| {
                pick(stage, "BPM rule", 1)?;
                let id = string(&stage.saved(SET), "id").to_owned();
                stage.controller.open_set(&id);
                Ok(())
            },
            |stage| closed(stage) && !stage.ui().global::<Sets>().get_open_id().is_empty(),
        ),
        step(
            "with its own matches",
            |stage| {
                stage.controller.open_suggestions(None);
                Ok(())
            },
            |stage| ready(stage) && view!(stage).get_in_slot(),
        ),
        step(
            "close to the sound of the set, by the same menu",
            |stage| {
                stage.click("Vibe")?;
                let heading = find(&stage.ui(), "Stay close to the sound of this set");
                ensure!(heading.is_some(), "The menu is not about the set.");
                stage.click("Very close")?;
                stage.click("Dark")?;
                escape(stage)
            },
            |stage| ready(stage) && vibe_words(stage) == "Darker, very close in sound",
        ),
        step(
            "a fill uses it too",
            |stage| set_command(stage, "fill"),
            |stage| {
                let rules = stage.ui().global::<SetPlan>().get_rules();
                planning(stage) && rules.contains("darker, very close in sound")
            },
        ),
        step(
            "what sounds alike belongs to the selected track",
            |stage| {
                escape(stage)?;
                stage.command("find-similar");
                Ok(())
            },
            |stage| similar_to(stage, "North Pier") && !planning(stage),
        ),
        step(
            "and the slot is still there",
            |stage| stage.click("Set slot"),
            |stage| ready(stage) && view!(stage).get_in_slot() && !view!(stage).get_like(),
        ),
        step(
            "all of the vibes put away",
            |stage| {
                stage.click("More options")?;
                stage.click("Reset all rules")?;
                stage.controller.close_set();
                stage.command("panel:matches");
                stage.command("panel:dismiss");
                Ok(())
            },
            |stage| stage.ui().global::<Sets>().get_open_id().is_empty(),
        ),
    ]
}
