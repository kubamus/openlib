//! The part of the smoke test for the Suggestions sheet. Runs among the set builder's steps.

use std::{fs, path::Path, time::Duration};

use anyhow::{Context as _, Result, bail, ensure};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, platform::Key};

use super::set_steps::{Act, COMMAND, Check, SHIFT, Stage, hold, step};
use super::{Deck, Workspace, array, string};
use crate::desktop::{
    SetPlan, Sets, Suggest, Workflows,
    focus::{find, voice},
};

type Step = (&'static str, Act, Check);

/// Title, BPM, key, energy, stars and genre. An energy below zero is an estimate, zero is unknown.
const TRACKS: [(&str, f64, &str, i64, i64, &str); 13] = [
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
];
/// More tracks that only fit at any BPM, enough for a second page.
const FAR: usize = 90;
const SET: &str = "Suggest night";
const ARTIST: &str = "The Suggested";
const PAIR: &str = "Suggest pair";
const FULL: &str = "Suggest full";
const LIST: &str = "Suggested from";
const WHOLE: &str = "Suggested from all";
const NO_ROOM: &str = "This set has no room for another slot.";

/// The sheet's properties, for as long as the statement.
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

/// The titles in the sheet.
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
fn ready(stage: &Stage) -> bool {
    view!(stage).get_open() && stage.controller.suggest_idle() && stage.settled()
}

fn at_slot(stage: &Stage, title: &str) -> bool {
    ready(stage) && view!(stage).get_title() == format!("Suggestions · {title}")
}

fn closed(stage: &Stage) -> bool {
    !view!(stage).get_open() && find(&stage.ui(), "Surprise me").is_none()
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
        && now.path.iter().any(|name| name == "Tracks that fit")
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

/// A row of the sheet. The table behind has the same titles.
fn click_row(stage: &Stage, index: usize) -> Result<()> {
    let row = view!(stage).get_rows().row_data(index);
    stage.click(&row.context("Too few tracks fit.")?.spoken)
}

fn kept(stage: &Stage) -> String {
    stage.kept.borrow().first().cloned().unwrap_or_default()
}

/// The kept track goes to the archive or comes back, behind the sheet.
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
    let mut steps = ways_in();
    steps.extend(rules());
    steps.extend(presets());
    steps.extend(filling());
    steps.extend(learning());
    steps.extend(refusals());
    steps.extend(limits());
    steps
}

fn ways_in() -> Vec<Step> {
    vec![
        step("tracks to suggest", make_library, |stage| {
            let state = stage.controller.state().borrow();
            state.catalog.tracks.len() > FAR + TRACKS.len()
        }),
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
                stage.click("Suggest tracks for")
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
                    && view!(stage).get_count().contains("1 without a BPM")
                    && on_row(stage, &shown(stage)[0])
            },
        ),
        step(
            "Escape closes it and gives the keyboard back",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_SCREENSHOT")?;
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
            "⌘] goes to the next slot",
            |stage| stage.letter(COMMAND, "]"),
            |stage| {
                at_slot(stage, "Slot 3 of 6") && view!(stage).get_fill_label() == "Replace Tin Roof"
            },
        ),
        step(
            "⌘[ goes back, twice to the first",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_REPLACE_SCREENSHOT")?;
                stage.letter(COMMAND, "[")?;
                stage.letter(COMMAND, "[")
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
            |stage| stage.click("Off"),
            |stage| ready(stage) && view!(stage).get_key_mode() == 2 && fits(stage, "Wrong Key"),
        ),
        step(
            "a strict one, by the arrows",
            |stage| {
                tab_to(stage, "Key rule")?;
                stage.press(&[], Key::LeftArrow)?;
                stage.press(&[], Key::LeftArrow)
            },
            |stage| ready(stage) && view!(stage).get_key_mode() == 0 && !fits(stage, "Wrong Key"),
        ),
        step(
            "a loose one, without half time",
            |stage| {
                stage.click("Loose")?;
                stage.click("Half and double time")
            },
            |stage| {
                ready(stage) && view!(stage).get_key_mode() == 1 && !view!(stage).get_half_double()
            },
        ),
        step(
            "rating instead of the plan",
            |stage| {
                stage.click("Close to the energy plan")?;
                stage.click("Higher rating")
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
            |stage| stage.click("Preferred genres"),
            |stage| find(&stage.ui(), "Disco").is_some(),
        ),
        step(
            "a preferred genre is a reason",
            |stage| stage.click("Disco"),
            |stage| ready(stage) && reason(stage, "Paper Moon").ends_with("Disco"),
        ),
        step(
            "the filters open",
            |stage| {
                stage.click("Preferred genres")?;
                stage.click("Reset all rules")?;
                stage.click("Only from, ")
            },
            |stage| ready(stage) && find(&stage.ui(), "Only from genres").is_some(),
        ),
        step(
            "only one genre",
            |stage| {
                stage.click("Only from genres")?;
                stage.click("Disco")
            },
            |stage| {
                ready(stage)
                    && view!(stage).get_filter_count() == 1
                    && shown(stage) == ["Paper Moon"]
                    && view!(stage).get_loosen().row_count() > 0
            },
        ),
        step(
            "nothing fits",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_FILTERS_SCREENSHOT")?;
                view!(stage).set_energy_from("9".into());
                view!(stage).invoke_typed(true);
                Ok(())
            },
            |stage| {
                ready(stage)
                    && shown(stage).is_empty()
                    && view!(stage)
                        .get_count()
                        .starts_with("No track fits these rules.")
                    && view!(stage).get_loosen().row_count() > 0
            },
        ),
        step(
            "a loosened rule shows on the left",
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
                stage.click("Only from genres")?;
                stage.click("Reset all rules")
            },
            |stage| ready(stage) && view!(stage).get_filter_count() == 0 && shown(stage).len() > 4,
        ),
        step(
            "Only from closes",
            |stage| stage.click("Only from, "),
            |stage| !view!(stage).get_filters_open(),
        ),
    ]
}

fn presets() -> Vec<Step> {
    let menu_open = |stage: &Stage| stage.ui().global::<Workspace>().get_menu_open();
    vec![
        step(
            "rules to save",
            |stage| stage.click("Higher rating"),
            |stage| ready(stage) && view!(stage).get_prefer_rating(),
        ),
        step(
            "the presets",
            |stage| stage.click("Presets, "),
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
                stage.click("Presets, ")?;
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
                stage.click("Presets, ")?;
                stage.choose("preset-rename")?;
                change_form(stage, "Stars first");
                Ok(())
            },
            |stage| form_closed(stage) && view!(stage).get_preset_label() == "Stars first",
        ),
        step(
            "deleting asks first",
            |stage| {
                stage.click("Presets, ")?;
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
                stage.click("Presets, ")?;
                escape(stage)
            },
            move |stage| ready(stage) && !menu_open(stage) && !view!(stage).get_can_reset(),
        ),
    ]
}

fn filling() -> Vec<Step> {
    vec![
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
            |stage| stage.click("Surprise me"),
            |stage| {
                ready(stage) && note(stage).starts_with("Surprise: ") && slots(stage)[1].is_empty()
            },
        ),
        step(
            "Return fills the slot and goes to the next empty one",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_SURPRISE_SCREENSHOT")?;
                keep_first(stage)?;
                click_row(stage, 0)?;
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
                    && note(stage).starts_with("Undone: ")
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
            "a double click",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_CHANGED_SCREENSHOT")?;
                keep_first(stage)?;
                click_row(stage, 0)?;
                click_row(stage, 0)
            },
            |stage| at_slot(stage, "Slot 5 of 6") && slots(stage)[3] == kept(stage),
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
                    && view!(stage).get_fill_label().starts_with("Replace ")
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
                stage.letter(COMMAND, "]")?;
                stage.letter(COMMAND, "]")
            },
            |stage| {
                at_slot(stage, "New slot 7")
                    && view!(stage).get_fill_label() == "Add as slot 7"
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
            "Show in library closes the sheet",
            |stage| {
                click_row(stage, 0)?;
                stage.press(SHIFT, Key::F10)?;
                stage.choose("show")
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
            "closing with the button",
            |stage| stage.click("Close suggestions"),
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
            "Settings has the suggestions",
            |stage| {
                let ui = stage.ui();
                ui.global::<Workspace>()
                    .invoke_open_shelf("settings".into());
                Ok(())
            },
            |stage| {
                find(&stage.ui(), "Suggestions, ")
                    .or(find(&stage.ui(), "Suggestions"))
                    .is_some()
            },
        ),
        step(
            "their page",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SUGGEST_SETTINGS_SCREENSHOT")?;
                stage.click("Suggestions")
            },
            |stage| {
                page(stage, "Suggestions")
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
            |stage| page(stage, "Suggestions") && learns(stage)["on"] == true,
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
            |stage| page(stage, "Suggestions") && learns(stage)["on"] == false,
        ),
        step(
            "which stays on the switch",
            |stage| stage.letter(&[], " "),
            |stage| {
                page(stage, "Suggestions")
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
                page(stage, "Suggestions")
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
                let label = "Allow repeats and No artist spacing, in the whole set +1";
                at_slot(stage, "Slot 2 of 2") && loosen.iter().any(|loosen| loosen.label == label)
            },
        ),
        step(
            "both change in one step, and ⌘] waits for that",
            |stage| {
                stage.click("Allow repeats and No artist spacing")?;
                stage.letter(COMMAND, "]")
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
                    && note(stage).starts_with("Undone: ")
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
                stage.keep(vec![id]);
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
                let payload = json!({"id": kept(stage)});
                stage.backend.run("deletePlaylist", payload)?;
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
            |stage| stage.letter(COMMAND, "]"),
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
                stage.click("Reset all rules")
            },
            |stage| {
                at_slot(stage, "New slot 4")
                    && view!(stage).get_around().starts_with("After Tin Roof")
                    && view!(stage).get_fill_label() == "Add as slot 4"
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

/// Two sheets at once, and a set that can take no more.
fn limits() -> Vec<Step> {
    fn planning(stage: &Stage) -> bool {
        stage.ui().global::<SetPlan>().get_open()
    }
    vec![
        step(
            "no plan opens over the suggestions",
            |stage| {
                stage.ui().global::<Sets>().invoke_command("fill".into());
                stage.keep(Vec::new());
                Ok(())
            },
            |stage| after_a_while(stage) && !planning(stage) && ready(stage),
        ),
        step(
            "and none under a plan that came first",
            |stage| {
                escape(stage)?;
                let gate = hold(stage.controller.jobs())?;
                stage.command("suggest-tracks");
                stage.ui().global::<Sets>().invoke_command("fill".into());
                drop(gate);
                stage.keep(Vec::new());
                Ok(())
            },
            |stage| after_a_while(stage) && planning(stage) && closed(stage) && stage.settled(),
        ),
        step(
            "a set with no room",
            |stage| {
                escape(stage)?;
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
                stage.letter(COMMAND, "[")
            },
            |stage| at_slot(stage, "Slot 999 of 1000") && view!(stage).get_has_after(),
        ),
        step(
            "and the last again",
            |stage| stage.letter(COMMAND, "]"),
            |stage| at_slot(stage, "Slot 1000 of 1000") && note(stage) != NO_ROOM,
        ),
        step(
            "with nothing after it",
            |stage| stage.letter(COMMAND, "]"),
            |stage| at_slot(stage, "Slot 1000 of 1000") && note(stage) == NO_ROOM,
        ),
        step(
            "the full set put away",
            |stage| {
                stage.click("Close suggestions")?;
                stage.controller.close_set();
                Ok(())
            },
            |stage| closed(stage) && stage.ui().global::<Sets>().get_open_id().is_empty(),
        ),
    ]
}
