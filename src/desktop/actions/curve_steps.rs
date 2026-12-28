//! The part of the smoke test for energy curves and timelines. Runs among the set builder's steps.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, platform::Key};

use super::set_steps::{Act, COMMAND, Check, OPTION, SHIFT, Stage, hold, step, through};
use super::{Deck, Workspace, array, string};
use crate::desktop::{
    Curves, Sets,
    focus::{find, voice},
};

/// Title, minutes, BPM, key and energy. Below zero it is an estimate, zero is unknown.
const TRACKS: [(&str, f64, f64, &str, f64); 12] = [
    ("Amber Tide", 6.2, 118.0, "8A", 3.0),
    ("Paper Lanterns", 5.4, 119.0, "8A", 4.0),
    ("Slow Orbit", 6.8, 120.0, "9A", -5.0),
    ("Glass Harbor", 5.9, 121.0, "9B", 6.0),
    ("Signal Bloom", 5.1, 122.0, "10A", -7.0),
    ("Night Ferry", 6.0, 123.0, "10A", 8.0),
    ("Copper Rain", 4.8, 0.0, "", 0.0),
    ("Low Ceiling", 5.6, 122.0, "11A", 5.0),
    ("Red Meridian", 6.4, 124.0, "11B", -8.0),
    ("Iron Garden", 5.2, 126.0, "12A", 9.0),
    ("Last Platform", 5.8, 126.0, "12A", 9.0),
    ("Home by Dawn", 6.6, 121.0, "1A", 0.0),
];
const SET: &str = "Curve night";
/// The library sessions start on 12 June 2026, 19:00 UTC.
const SESSION: i64 = 1_781_290_800_000;

fn id_of(stage: &Stage, title: &str) -> String {
    let state = stage.controller.state().borrow();
    let mut tracks = state.catalog.tracks.iter();
    let track = tracks.find(|track| track["title"] == title);
    track.map_or(String::new(), |track| string(track, "id").to_owned())
}

/// Tracks as long as real ones, without audio. Estimates cannot be asked for without a file.
fn make_library(stage: &Stage) -> Result<()> {
    let state = stage.backend.run("state", json!({}))?;
    let demo = array(&state["tracks"]).first().context("No demo tracks.")?;
    let directory = std::path::Path::new(string(demo, "path"))
        .ancestors()
        .nth(2)
        .context("The demo track is not in the library's folder.")?;
    let tracks: Vec<_> = TRACKS
        .iter()
        .map(|&(title, minutes, bpm, key, _)| {
            let mut track = json!({"path": directory.join(format!("away/{title}.wav")),
                "title": title, "artist": "The Smoke Tests", "duration": minutes * 60.0});
            if bpm > 0.0 {
                track["bpm"] = json!(bpm);
                track["key"] = json!(key);
            }
            track
        })
        .collect();
    stage.backend.run(
        "importLibraryData",
        json!({"tracks": tracks, "playlists": []}),
    )?;
    let state = stage.backend.run("state", json!({}))?;
    let db = rusqlite::Connection::open(directory.join("library.sqlite"))?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    for (index, &(title, _, _, _, energy)) in TRACKS.iter().enumerate() {
        let mut found = array(&state["tracks"]).iter();
        let track = found
            .find(|track| track["title"] == title)
            .context("A track was not imported.")?;
        let (id, path) = (string(track, "id"), string(track, "path"));
        if energy > 0.0 {
            db.execute(
                "UPDATE tracks SET data = json_set(data, '$.energyManual', ?2) WHERE id = ?1",
                rusqlite::params![id, energy as i64],
            )?;
        } else if energy < 0.0 {
            db.execute(
                "INSERT INTO energy_estimates VALUES (?1, ?2, zeroblob(40), 1, ?3, NULL, '[]', 1.0)",
                rusqlite::params![id, path, RAW[(-energy) as usize - 5]],
            )?;
        }
        if index < 8 {
            db.execute(
                "INSERT INTO play_events (id, track_id, started_at) VALUES (?, ?, ?)",
                // Before everything played in this run.
                rusqlite::params![index as i64 - 100, id, SESSION + index as i64 * 290_000],
            )?;
        }
    }
    drop(db);
    stage.controller.refresh();
    Ok(())
}

/// Raw estimates that the usual scale puts at 5 to 8.
const RAW: [f64; 4] = [0.4333, 0.5167, 0.6, 0.6833];

fn points(stage: &Stage) -> Vec<(f32, f32)> {
    let points = stage.ui().global::<Curves>().get_points();
    points.iter().map(|point| (point.x, point.y)).collect()
}

fn keep_points(stage: &Stage) {
    stage.keep(
        points(stage)
            .iter()
            .map(|point| format!("{point:?}"))
            .collect(),
    );
}

fn points_changed(stage: &Stage) -> bool {
    let now: Vec<_> = points(stage)
        .iter()
        .map(|point| format!("{point:?}"))
        .collect();
    now != *stage.kept.borrow()
}

/// A place in the plot of the editor, in the window.
fn on_plot(stage: &Stage, x: f32, y: f32) -> Result<LogicalPosition> {
    let first = points(stage)[0];
    let point = stage.at("Point 1 of", (0.5, 0.5))?;
    Ok(LogicalPosition::new(
        point.x - first.0 + x,
        point.y - first.1 + y,
    ))
}

fn open(stage: &Stage, timeline: bool) -> bool {
    let ui = stage.ui();
    let view = ui.global::<Curves>();
    let title = if timeline {
        "Energy, BPM and key, "
    } else {
        "Energy curve, "
    };
    view.get_open()
        && view.get_timeline() == timeline
        && voice(&ui).path.iter().any(|name| name.starts_with(title))
}

fn closed(stage: &Stage) -> bool {
    let ui = stage.ui();
    !ui.global::<Curves>().get_open()
        && find(&ui, "Energy curve, Curve").is_none()
        && !ui.global::<Workspace>().get_busy()
}

/// Goes on with Tab until the keyboard is on something with this name.
fn tab_to(stage: &Stage, name: &str) -> bool {
    voice(&stage.ui()).label.starts_with(name) || {
        let _ = stage.press(&[], Key::Tab);
        false
    }
}

fn said(stage: &Stage, start: &str) -> bool {
    stage.ui().global::<Curves>().get_note().starts_with(start)
}

fn words(stage: &Stage) -> String {
    let ui = stage.ui();
    let view = ui.global::<Curves>();
    format!("{} · {}", view.get_words(), view.get_words_more())
}

fn type_into(stage: &Stage, field: &str, text: &str) -> Result<()> {
    type_only(stage, field, text)?;
    stage.press(&[], Key::Return)
}

fn type_only(stage: &Stage, field: &str, text: &str) -> Result<()> {
    stage.click(field)?;
    stage.letter(COMMAND, "a")?;
    for letter in text.chars() {
        stage.letter(&[], &letter.to_string())?;
    }
    Ok(())
}

/// The energy field holds this, and the message is about it.
fn wrong_energy(stage: &Stage, text: &str) -> bool {
    let ui = stage.ui();
    let view = ui.global::<Curves>();
    view.get_error() == "Enter an energy from 1 to 10." && view.get_point_energy() == text
}

/// Another copy of the app changes the set.
fn change_elsewhere(stage: &Stage, name: &str, changes: Value) -> Result<()> {
    let id = stage.saved(name)["id"].clone();
    let payload = json!({"id": id, "changes": changes});
    stage.backend.run("updateSet", payload)?;
    Ok(())
}

fn press_space(stage: &Stage) -> Result<()> {
    let playing = stage.ui().global::<Deck>().get_playing();
    stage.keep(vec![playing.to_string()]);
    stage.letter(&[], " ")
}

fn space_worked(stage: &Stage) -> bool {
    let playing = stage.ui().global::<Deck>().get_playing();
    playing.to_string() != stage.kept.borrow()[0]
}

fn change_form(stage: &Stage, index: i32, value: &str) {
    stage
        .ui()
        .global::<Workspace>()
        .invoke_change_form(index, value.into());
}

fn curve(stage: &Stage) -> Value {
    stage.saved(SET)["curve"].clone()
}

fn resize(stage: &Stage, height: f32) {
    let ui = stage.ui();
    let window = ui.window();
    let width = window.size().to_logical(window.scale_factor()).width;
    window.set_size(LogicalSize::new(width, height));
}

/// The least height with the least width.
fn usual_height(stage: &Stage) -> f32 {
    if stage.narrow { 620.0 } else { 860.0 }
}

pub(super) fn steps() -> Vec<(&'static str, Act, Check)> {
    let mut steps = making();
    steps.extend(editing());
    steps.extend(timelines());
    steps
}

fn making() -> Vec<(&'static str, Act, Check)> {
    vec![
        step("tracks with energy", make_library, |stage| {
            !id_of(stage, "Home by Dawn").is_empty()
        }),
        step(
            "a shape in the New set form",
            |stage| {
                let ids = TRACKS.iter().map(|track| id_of(stage, track.0)).collect();
                stage
                    .controller
                    .set_from_history_form("Twelve tracks.", ids);
                change_form(stage, 0, SET);
                change_form(stage, 2, "50");
                change_form(stage, 3, "Peaks and valleys");
                Ok(())
            },
            |stage| {
                let fields = stage.ui().global::<Workspace>().get_form_fields();
                let field = fields.row_data(3).unwrap_or_default();
                // No range beside it.
                fields.row_count() == 5 && field.label == "Energy curve"
            },
        ),
        step(
            "the new set has the curve",
            |stage| {
                stage.picture("OPENLIB_SMOKE_CURVE_FORM_SCREENSHOT")?;
                stage.ui().global::<Workspace>().invoke_submit_form();
                Ok(())
            },
            |stage| {
                let curve = curve(stage);
                curve["shape"] == "peaksAndValleys"
                    && (&curve["low"], &curve["high"]) == (&json!(40), &json!(90))
                    && stage.ui().global::<Sets>().get_name() == SET
                    && stage.slot(0).contains("energy 3, planned energy 5.1")
                    && stage.slot(2).contains("estimated energy")
                    && !stage.slot(6).contains(" energy 0")
            },
        ),
        step(
            "a low window has no room for the strip",
            |stage| {
                resize(stage, 640.0);
                Ok(())
            },
            |stage| {
                stage.ui().global::<Curves>().get_has_strip()
                    && find(&stage.ui(), "Energy curve, ").is_none()
            },
        ),
        step(
            "a tall one has",
            |stage| {
                resize(stage, 900.0);
                Ok(())
            },
            |stage| {
                !stage.ui().global::<Curves>().get_strip_line().is_empty()
                    // Six are more than 1.5 away, and two have no energy.
                    && find(&stage.ui(), "Energy curve, 4 of 10 tracks fit your plan.").is_some()
            },
        ),
        step(
            "the slot under the pointer is named",
            |stage| stage.point(stage.at("Energy curve, ", (0.1, 0.3))?),
            |stage| {
                find(
                    &stage.ui(),
                    "Energy curve, slot 1, energy 3, planned energy",
                )
                .is_some()
            },
        ),
        step(
            "the strip follows the keyboard",
            |stage| {
                stage.click(&stage.slot(0))?;
                stage.press(&[], Key::DownArrow)?;
                stage.press(&[], Key::DownArrow)
            },
            |stage| find(&stage.ui(), "Energy curve, slot 3, estimated energy").is_some(),
        ),
    ]
}

fn editing() -> Vec<(&'static str, Act, Check)> {
    let previewed: Rc<RefCell<Rc<Cell<bool>>>> = Rc::default();
    let asked = previewed.clone();
    vec![
        step(
            "a click on the strip opens the editor",
            |stage| {
                stage.picture("OPENLIB_SMOKE_CURVE_STRIP_SCREENSHOT")?;
                stage.click("Energy curve, ")
            },
            |stage| open(stage, false),
        ),
        step(
            "Tab comes to the plot",
            |stage| {
                resize(stage, usual_height(stage));
                Ok(())
            },
            |stage| tab_to(stage, "Point 1 of"),
        ),
        step(
            "→ goes to the next point",
            |stage| {
                keep_points(stage);
                stage.press(&[], Key::RightArrow)
            },
            |stage| voice(&stage.ui()).label.starts_with("Point 2 of") && !points_changed(stage),
        ),
        step(
            "↑ raises it and says so",
            |stage| {
                stage.keep(vec![points(stage)[1].1.to_string()]);
                stage.press(&[], Key::UpArrow)
            },
            |stage| {
                points(stage)[1].1 < stage.kept.borrow()[0].parse().unwrap()
                    && said(stage, "Point 2 of")
                    && stage.ui().global::<Curves>().get_shape() == 6
            },
        ),
        step(
            "⌥→ moves it on",
            |stage| {
                stage.keep(vec![points(stage)[1].0.to_string()]);
                stage.press(OPTION, Key::RightArrow)
            },
            |stage| points(stage)[1].0 > stage.kept.borrow()[0].parse().unwrap(),
        ),
        step(
            "A adds a point",
            |stage| {
                stage.keep(vec![points(stage).len().to_string()]);
                stage.letter(&[], "a")
            },
            |stage| {
                points(stage).len() == stage.kept.borrow()[0].parse::<usize>().unwrap() + 1
                    && said(stage, "Added. Point 3 of")
            },
        ),
        step(
            "⌫ removes it",
            |stage| stage.press(&[], Key::Backspace),
            |stage| {
                points(stage).len() == stage.kept.borrow()[0].parse::<usize>().unwrap()
                    && said(stage, "Removed. Now on Point 2")
            },
        ),
        step(
            "the first point stays",
            |stage| {
                stage.press(&[], Key::Home)?;
                stage.press(&[], Key::Backspace)
            },
            |stage| said(stage, "The first and last point stay"),
        ),
        step("Space still plays or pauses", press_space, space_worked),
        step("and back", press_space, space_worked),
        step(
            "the pointer reads the plan where no track is near",
            |stage| {
                let last = points(stage).last().copied().unwrap_or_default().0;
                stage.point(on_plot(stage, last * 0.995, 150.0)?)?;
                // Between the third and the fourth.
                stage.point(on_plot(stage, last * 0.34, 5.0)?)
            },
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Curves>();
                view.get_scrubbing()
                    && view.get_words().starts_with("17 min · plan ")
                    && view.get_words_more().is_empty()
                    && view.get_mark_energy() < 0.0
            },
        ),
        step(
            "and the track beside it at any height",
            |stage| {
                let last = points(stage).last().copied().unwrap_or_default().0;
                stage.point(on_plot(stage, last * 0.066, 5.0)?)
            },
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Curves>();
                view.get_words().starts_with("Slot 1 · 3 min · plan 5.1")
                    && view.get_words_more() == "Amber Tide 3, 118 BPM, 8A"
                    && view.get_mark_plan() >= 0.0
                    && view.get_mark_energy() > view.get_mark_plan()
            },
        ),
        step(
            "a point is dragged",
            |stage| {
                stage.picture("OPENLIB_SMOKE_CURVE_EDITOR_SCREENSHOT")?;
                keep_points(stage);
                let from = points(stage)[1];
                stage.grab(on_plot(stage, from.0, from.1)?)?;
                stage.release(on_plot(stage, from.0 + 12.0, from.1 + 40.0)?)
            },
            |stage| points_changed(stage) && voice(&stage.ui()).label.starts_with("Point 2 of"),
        ),
        step(
            "a click on the line adds one",
            |stage| {
                stage.keep(vec![points(stage).len().to_string()]);
                let [a, b] = [points(stage)[0], points(stage)[1]];
                stage.click_at(on_plot(stage, (a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)?)
            },
            |stage| {
                points(stage).len() == stage.kept.borrow()[0].parse::<usize>().unwrap() + 1
                    && stage.ui().global::<Curves>().get_chosen() == 1
            },
        ),
        step(
            "an energy that does not exist is refused",
            |stage| type_into(stage, "Energy of the point", "11"),
            |stage| {
                let error = stage.ui().global::<Curves>().get_error();
                error == "Enter an energy from 1 to 10."
            },
        ),
        step(
            "a typed energy is taken",
            |stage| type_into(stage, "Energy of the point", "8.5"),
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Curves>();
                view.get_error().is_empty() && words(stage).contains("plan 8.5")
            },
        ),
        step(
            "a typed time is taken",
            |stage| type_into(stage, "Time of the point", "2:30"),
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Curves>();
                view.get_error().is_empty() && view.get_point_time() == "2.5"
            },
        ),
        step(
            "text that is being typed survives a resize",
            |stage| {
                type_only(stage, "Energy of the point", "7.5")?;
                keep_points(stage);
                // The sheet stops growing in a taller window than the usual wide one.
                resize(stage, if stage.narrow { 680.0 } else { 640.0 });
                Ok(())
            },
            |stage| {
                points_changed(stage) && stage.ui().global::<Curves>().get_point_energy() == "7.5"
            },
        ),
        step(
            "and so does what is wrong with it",
            |stage| {
                type_into(stage, "Energy of the point", "11")?;
                keep_points(stage);
                resize(stage, usual_height(stage));
                Ok(())
            },
            |stage| points_changed(stage) && wrong_energy(stage, "11"),
        ),
        step(
            "a drag does nothing then",
            |stage| {
                keep_points(stage);
                let from = points(stage)[1];
                stage.grab(on_plot(stage, from.0, from.1)?)?;
                stage.release(on_plot(stage, from.0 + 12.0, from.1 + 40.0)?)
            },
            |stage| !points_changed(stage) && wrong_energy(stage, "11"),
        ),
        step(
            "nor does drawing",
            |stage| {
                stage.click("Draw the curve freely")?;
                let last = points(stage).last().copied().unwrap_or_default().0;
                stage.grab(on_plot(stage, last * 0.4, 60.0)?)?;
                stage.release(on_plot(stage, last * 0.8, 20.0)?)?;
                stage.click("Draw the curve freely")
            },
            |stage| {
                !points_changed(stage)
                    && wrong_energy(stage, "11")
                    && stage.ui().global::<Curves>().get_stroke().is_empty()
            },
        ),
        step(
            "Remove goes on without it",
            |stage| {
                stage.keep(vec![points(stage).len().to_string()]);
                stage.click("Remove point")
            },
            |stage| {
                points(stage).len() + 1 == stage.kept.borrow()[0].parse::<usize>().unwrap()
                    && stage.ui().global::<Curves>().get_error().is_empty()
            },
        ),
        step(
            "there is no point after the last",
            |stage| {
                stage.ui().global::<Curves>().invoke_choose(99);
                Ok(())
            },
            |stage| {
                let last = points(stage).len() as i32 - 1;
                stage.ui().global::<Curves>().get_chosen() == last
                    && words(stage).starts_with("Point ")
            },
        ),
        step(
            "drawing a part",
            |stage| {
                keep_points(stage);
                stage.click("Draw the curve freely")?;
                let last = points(stage).last().copied().unwrap_or_default().0;
                stage.grab(on_plot(stage, last * 0.4, 60.0)?)?;
                for at in 1..=20 {
                    let part = at as f32 / 20.0;
                    let y = 70.0 + (part * 9.0).sin() * 45.0;
                    stage.point(on_plot(stage, last * (0.4 + 0.45 * part), y)?)?;
                }
                stage.picture("OPENLIB_SMOKE_CURVE_DRAW_SCREENSHOT")?;
                stage.release(on_plot(stage, last * 0.85, 60.0)?)
            },
            |stage| {
                points_changed(stage)
                    && stage.ui().global::<Curves>().get_stroke().is_empty()
                    && points(stage).len() > 4
            },
        ),
        step(
            "From my tracks starts at the usual ones",
            |stage| {
                stage.click("Draw the curve freely")?;
                stage.click("From my tracks…")
            },
            |stage| {
                let anchors = stage.ui().global::<Curves>().get_anchors();
                let titles: Vec<_> = anchors.iter().map(|anchor| anchor.title).collect();
                titles == ["Amber Tide", "Night Ferry", "", "", "Home by Dawn"]
                    && anchors
                        .iter()
                        .map(|anchor| anchor.asks)
                        .eq([false, false, false, false, true])
                    && find(&stage.ui(), "Energy of Home by Dawn").is_some()
            },
        ),
        step(
            "an estimated opener is said to be one",
            |stage| {
                stage.ui().global::<Curves>().invoke_choose_anchor(0, 2);
                Ok(())
            },
            |stage| find(&stage.ui(), "estimated energy 5").is_some(),
        ),
        step(
            "and one set by hand is not",
            |stage| {
                stage.ui().global::<Curves>().invoke_choose_anchor(0, 0);
                Ok(())
            },
            |stage| find(&stage.ui(), "energy 3").is_some(),
        ),
        step(
            "a track without energy is asked about",
            |stage| {
                stage.picture("OPENLIB_SMOKE_CURVE_TRACKS_SCREENSHOT")?;
                keep_points(stage);
                stage.click("Preview the curve")
            },
            |stage| !stage.ui().global::<Curves>().get_error().is_empty() && !points_changed(stage),
        ),
        step(
            "with its energy, the curve goes through the tracks",
            |stage| {
                stage.ui().global::<Curves>().invoke_give_level(4, 4);
                stage.click("Preview the curve")
            },
            |stage| {
                said(stage, "Curve from your tracks")
                    && stage.ui().global::<Curves>().get_error().is_empty()
                    && points_changed(stage)
                    && curve(stage)["shape"] == "peaksAndValleys"
            },
        ),
        step(
            "a preview that comes late does not cover a newer shape",
            move |stage| {
                let gate = hold(stage.controller.jobs())?;
                stage.click("Preview the curve")?;
                stage.ui().global::<Curves>().invoke_choose_shape(2);
                asked.replace(through(stage.controller.jobs())?);
                drop(gate);
                Ok(())
            },
            move |stage| previewed.borrow().get() && stage.ui().global::<Curves>().get_shape() == 2,
        ),
        step(
            "another preview is taken",
            |stage| stage.click("Preview the curve"),
            |stage| stage.ui().global::<Curves>().get_shape() == 6,
        ),
        step(
            "a set that changed elsewhere is not written over",
            |stage| {
                keep_points(stage);
                change_elsewhere(stage, SET, json!({"targetSeconds": 2400}))?;
                stage.click("Apply")
            },
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Curves>();
                let titles: Vec<_> = view.get_anchors().iter().map(|row| row.title).collect();
                open(stage, false)
                    && !view.get_saving()
                    && view.get_error().contains("Your curve is kept")
                    && view.get_shape() == 6
                    // The same curve over another length.
                    && points_changed(stage)
                    && titles == ["Amber Tide", "Night Ferry", "", "", "Home by Dawn"]
                    && curve(stage)["shape"] == "peaksAndValleys"
            },
        ),
        step(
            "Apply saves it as one step, and nothing changes on the way",
            |stage| {
                let gate = hold(stage.controller.jobs())?;
                stage.click("Apply")?;
                keep_points(stage);
                let ui = stage.ui();
                let view = ui.global::<Curves>();
                ensure!(view.get_saving(), "It is not saving.");
                view.invoke_choose_shape(1);
                view.invoke_key("up".into());
                view.invoke_key("clear".into());
                let from = points(stage)[1];
                stage.grab(on_plot(stage, from.0, from.1)?)?;
                stage.release(on_plot(stage, from.0, from.1 + 40.0)?)?;
                view.set_point_energy("2".into());
                view.invoke_commit();
                ensure!(
                    !points_changed(stage) && view.get_shape() == 6 && open(stage, false),
                    "It can be edited while it is saved."
                );
                drop(gate);
                Ok(())
            },
            |stage| {
                closed(stage)
                    && curve(stage)["shape"] == "custom"
                    && stage.saved(SET)["undo"] == "Set energy curve"
                    && voice(&stage.ui())
                        .path
                        .iter()
                        .all(|name| !name.starts_with("Energy curve,"))
            },
        ),
        step(
            "⌘Z takes it back",
            |stage| stage.letter(COMMAND, "z"),
            |stage| stage.settled() && curve(stage)["shape"] == "peaksAndValleys",
        ),
        step(
            "and ⇧⌘Z brings it again",
            |stage| stage.letter(&[Key::Control, Key::Shift], "z"),
            |stage| stage.settled() && curve(stage)["shape"] == "custom",
        ),
        step(
            "the set's menu opens the editor too",
            |stage| {
                stage.click("Set actions")?;
                stage.choose("curve")
            },
            |stage| open(stage, false),
        ),
        step(
            "Tab stays inside",
            |stage| {
                stage.keep(vec![voice(&stage.ui()).label]);
                stage.press(&[], Key::Tab)
            },
            |stage| {
                let now = voice(&stage.ui());
                let mut been = stage.kept.borrow_mut();
                if been.len() > 8 && been[0] == now.label {
                    return been.iter().all(|label| label != "outside");
                }
                let inside = now
                    .path
                    .iter()
                    .any(|name| name.starts_with("Energy curve, "));
                been.push(if inside { now.label } else { "outside".into() });
                drop(been);
                let _ = stage.press(&[], Key::Tab);
                false
            },
        ),
        step(
            "⇧Tab goes the other way",
            |stage| stage.press(SHIFT, Key::Backtab),
            |stage| {
                open(stage, false) && stage.kept.borrow().last() == Some(&voice(&stage.ui()).label)
            },
        ),
        step(
            "Escape leaves the set as it was",
            |stage| {
                stage.ui().global::<Curves>().invoke_choose_shape(1);
                stage.press(&[], Key::Escape)
            },
            |stage| closed(stage) && stage.settled() && curve(stage)["shape"] == "custom",
        ),
        step(
            "⌘K has it, and Clear empties the plot",
            |stage| {
                stage.command("set-curve");
                Ok(())
            },
            |stage| open(stage, false) && stage.click("Clear curve").is_ok(),
        ),
        step(
            "Apply then removes the curve and the strip",
            |stage| stage.click("Apply"),
            |stage| {
                closed(stage)
                    && curve(stage).is_null()
                    && stage.saved(SET)["undo"] == "Clear energy curve"
                    && !stage.ui().global::<Curves>().get_has_strip()
                    && !stage.slot(0).contains("planned energy")
            },
        ),
        step(
            "a set that is not open can have one",
            |stage| {
                // The sets part leaves one with this name, when it runs.
                if stage.saved("Friday").is_null() {
                    stage.backend.run("createSet", json!({"name": "Friday"}))?;
                }
                let id = string(&stage.saved("Friday"), "id").to_owned();
                let ui = stage.ui();
                ui.global::<Sets>()
                    .invoke_row_command(id.into(), "curve".into());
                Ok(())
            },
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Curves>();
                open(stage, false)
                    && !view.get_has_curve()
                    && view.get_headline().starts_with("Plan how the energy")
            },
        ),
        step(
            "a set that is gone is said to be",
            |stage| {
                stage.picture("OPENLIB_SMOKE_CURVE_EMPTY_SCREENSHOT")?;
                let id = stage.saved("Friday")["id"].clone();
                stage.keep(vec![id.as_str().unwrap_or_default().into()]);
                stage.backend.run("deleteSet", json!({"id": id}))?;
                stage.ui().global::<Curves>().invoke_choose_shape(4);
                stage.click("Apply")
            },
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Curves>();
                view.get_error() == "Set no longer exists."
                    && view.get_shape() == 4
                    && !view.get_saving()
            },
        ),
        step(
            "one that came back has changed",
            |stage| {
                let id = stage.kept.borrow()[0].clone();
                stage.backend.run("restoreDeletedSet", json!({"id": id}))?;
                stage.click("Apply")
            },
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Curves>();
                view.get_error().contains("Your curve is kept")
                    && view.get_shape() == 4
                    && !view.get_saving()
            },
        ),
        step(
            "which a message says",
            |stage| stage.click("Apply"),
            |stage| {
                closed(stage)
                    && stage.notice() == "Set energy curve · “Friday”"
                    && stage.saved("Friday")["curve"]["shape"] == "opening"
            },
        ),
        step(
            "with an Undo",
            |stage| stage.click("Undo, Set energy curve"),
            |stage| stage.saved("Friday")["curve"].is_null(),
        ),
    ]
}

fn timelines() -> Vec<(&'static str, Act, Check)> {
    vec![
        step(
            "the timeline of the set",
            |stage| {
                stage.click("Undo Clear energy curve")?;
                stage.click("Set actions")?;
                stage.choose("timeline")
            },
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Curves>();
                open(stage, true)
                    && view.get_rows() == 12
                    && view.get_missing()
                        == "Of 12 tracks: 2 without energy, 1 without BPM, 1 without key."
                    && tab_to(stage, "Slot 1 of 12")
            },
        ),
        step(
            "→ goes to the next track and VoiceOver reads it",
            |stage| {
                stage.press(&[], Key::RightArrow)?;
                stage.press(&[], Key::RightArrow)
            },
            |stage| {
                let label = voice(&stage.ui()).label;
                label.starts_with("Slot 3 of 12") && label.contains("Slow Orbit, estimated energy")
            },
        ),
        step(
            "End goes to the last",
            |stage| {
                stage.picture("OPENLIB_SMOKE_TIMELINE_SET_SCREENSHOT")?;
                stage.press(&[], Key::End)
            },
            |stage| {
                voice(&stage.ui()).label.starts_with("Slot 12 of 12")
                    && words(stage).contains("Home by Dawn, no energy")
            },
        ),
        step(
            "a click goes to the track under it",
            |stage| {
                let at = stage.at("Slot 12 of 12", (0.05, 0.3))?;
                stage.click_at(at)
            },
            |stage| voice(&stage.ui()).label.starts_with("Slot 1 of 12"),
        ),
        step(
            "Escape closes it",
            |stage| stage.press(&[], Key::Escape),
            closed,
        ),
        step(
            "the timeline of a playlist",
            |stage| {
                let playlists = stage.backend.run("state", json!({}))?["playlists"].clone();
                let mut lists = array(&playlists).iter();
                let list = lists.find(|list| list["name"] == "Peak Hour");
                let id = format!("playlist:{}", string(list.context("No playlist.")?, "id"));
                let ui = stage.ui();
                let view = ui.global::<Workspace>();
                view.invoke_playlist_command(id.into(), "playlist-timeline".into());
                Ok(())
            },
            |stage| {
                open(stage, true)
                    && stage.ui().global::<Curves>().get_name() == "Peak Hour"
                    && words(stage).starts_with("Track 1 of ")
            },
        ),
        step(
            "Done closes it",
            |stage| {
                stage.picture("OPENLIB_SMOKE_TIMELINE_PLAYLIST_SCREENSHOT")?;
                stage.click("Done")
            },
            closed,
        ),
        step(
            "past sessions, the newest first",
            |stage| {
                let id = id_of(stage, "Slow Orbit");
                stage.backend.run("recordPlayback", json!({"id": id}))?;
                stage.command("session-timeline");
                Ok(())
            },
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Curves>();
                open(stage, true)
                    && view.get_sessions().row_count() >= 2
                    && view.get_session() == 0
                    && view.get_basis().contains("When it stopped is not recorded")
            },
        ),
        step(
            "an older one",
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Curves>();
                view.invoke_choose_session(view.get_sessions().row_count() as i32 - 1);
                Ok(())
            },
            |stage| {
                stage.ui().global::<Curves>().get_rows() == 8
                    && open(stage, true)
                    && words(stage).contains("Amber Tide 3")
            },
        ),
        step(
            "leaving the sessions",
            |stage| {
                stage.picture("OPENLIB_SMOKE_TIMELINE_SESSION_SCREENSHOT")?;
                stage.press(&[], Key::Escape)
            },
            closed,
        ),
        step(
            "the window as it was",
            |stage| {
                stage.controller.close_set();
                resize(stage, if stage.narrow { 720.0 } else { 860.0 });
                Ok(())
            },
            |stage| stage.ui().global::<Sets>().get_open_id().is_empty(),
        ),
    ]
}
