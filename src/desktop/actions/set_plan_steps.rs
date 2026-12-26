//! The pins, the rules, filling and reordering in the smoke test: real pointer and key events,
//! checked against the library and against what VoiceOver reads.

use anyhow::{Context as _, Result};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, platform::Key};

use super::super::{
    PlanRow, SetPlan, Sets,
    focus::{find, voice},
};
use super::set_steps::{Act, COMMAND, Check, SHIFT, Stage, step};
use super::{Deck, Workspace, array, string};

/// Title, BPM and key. The genre keeps every other track of the library out of the plans.
const FITTING: [(&str, f64, &str); 7] = [
    ("Gap Alpha", 124.0, "8A"),
    ("Gap Bravo", 126.0, "9A"),
    ("Gap Charlie", 125.0, "8A"),
    ("Gap Delta", 126.0, "9A"),
    ("Gap Echo", 127.0, "9A"),
    ("Gap Foxtrot", 127.0, "10A"),
    ("Gap Golf", 126.0, "8A"),
];
/// Two groups that clash with each other, taken in turn.
const TANGLED: [(&str, f64, &str); 6] = [
    ("Knot One", 120.0, "8A"),
    ("Far One", 140.0, "2A"),
    ("Knot Two", 121.0, "8A"),
    ("Far Two", 141.0, "2A"),
    ("Knot Three", 122.0, "8A"),
    ("Far Three", 142.0, "2A"),
];
const GENRE: &str = "Smoke plans";
const LIST: &str = "Planned from";
const GAPS: &str = "Gap night";
const TANGLE: &str = "Tangled night";
const AWAY: &str = "Gap elsewhere";

fn id_of(stage: &Stage, title: &str) -> String {
    let state = stage.controller.state().borrow();
    let track = state
        .catalog
        .tracks
        .iter()
        .find(|track| track["title"] == title);
    track.map_or(String::new(), |track| string(track, "id").to_owned())
}

/// Tracks whose files are there, or nothing would be suggested.
fn make_library(stage: &Stage) -> Result<()> {
    let state = stage.backend.run("state", json!({}))?;
    let demo = array(&state["tracks"])
        .iter()
        .find(|track| track["missing"] != true);
    let demo = std::path::PathBuf::from(string(demo.context("No demo tracks.")?, "path"));
    let directory = demo.parent().context("No folder.")?.join("plans");
    std::fs::create_dir_all(&directory)?;
    let mut tracks = Vec::new();
    for (index, (title, bpm, key)) in FITTING.into_iter().chain(TANGLED).enumerate() {
        let path = directory.join(format!("{title}.wav"));
        std::fs::copy(&demo, &path)?;
        tracks.push(json!({
            "path": path, "title": title, "artist": format!("Planner {index}"), "genre": GENRE,
            "bpm": bpm, "key": key, "duration": 300.0,
        }));
    }
    stage.backend.run(
        "importLibraryData",
        json!({"tracks": tracks, "playlists": []}),
    )?;
    let from = json!({"filters": {"genres": [GENRE]}, "prefer": {"energy": false}});
    let nothing = json!({"filters": {"genres": [GENRE], "bpm": {"min": 500}}});
    stage
        .backend
        .run("rememberSuggestOptions", json!({"options": from}))?;
    stage.backend.run(
        "saveSuggestPreset",
        json!({"name": "Very fast", "options": nothing}),
    )?;
    let state = stage.backend.run("state", json!({}))?;
    let mut tracks = array(&state["tracks"]).iter();
    let track = tracks.find(|track| track["title"] == "Gap Delta");
    let ids = [track.context("A track was not imported.")?["id"].clone()];
    let list = stage
        .backend
        .run("createPlaylist", json!({"name": LIST, "trackIds": ids}))?;
    let listed = json!({"filters": {"playlistId": list["id"]}});
    stage.backend.run(
        "saveSuggestPreset",
        json!({"name": "With a list", "options": listed}),
    )?;
    stage.controller.refresh();
    Ok(())
}

fn make_sets(stage: &Stage) -> Result<()> {
    let matched = |title: &str| json!({"query": title, "trackId": id_of(stage, title)});
    let empty = |query: &str| json!({"query": query, "trackId": null});
    for (name, items) in [
        (
            GAPS,
            vec![
                matched("Gap Alpha"),
                empty(""),
                matched("Gap Bravo"),
                empty("Low - Unknown"),
                empty(""),
            ],
        ),
        (AWAY, vec![matched("Gap Alpha"), empty("")]),
        (
            TANGLE,
            TANGLED.iter().map(|track| matched(track.0)).collect(),
        ),
    ] {
        let payload = json!({"name": name, "items": items});
        stage.backend.run("createSetFromMatches", payload)?;
    }
    stage.controller.reload_sets();
    open_set(stage, GAPS);
    Ok(())
}

fn open_set(stage: &Stage, name: &str) {
    stage.controller.open_set(string(&stage.saved(name), "id"));
}

fn shows(stage: &Stage, name: &str) -> bool {
    stage.settled() && stage.ui().global::<Sets>().get_name() == name
}

fn slots(name: &str, stage: &Stage) -> Vec<Value> {
    array(&stage.saved(name)["slots"]).to_vec()
}

fn titles(name: &str, stage: &Stage) -> Vec<String> {
    let titles = slots(name, stage);
    titles
        .iter()
        .map(|slot| string(slot, "title").to_owned())
        .collect()
}

fn pinned(name: &str, stage: &Stage) -> Vec<bool> {
    slots(name, stage)
        .iter()
        .map(|slot| slot["pinned"] == true)
        .collect()
}

/// How many slots hold a track.
fn full(name: &str, stage: &Stage) -> usize {
    slots(name, stage)
        .iter()
        .filter(|slot| !slot["trackId"].is_null())
        .count()
}

fn row(stage: &Stage, index: usize) -> PlanRow {
    let rows = stage.ui().global::<SetPlan>().get_rows();
    rows.row_data(index).unwrap_or_default()
}

/// The kept track goes to the archive or comes back, behind the sheet.
fn archive_kept(stage: &Stage, archived: bool) -> Result<()> {
    let id = stage.kept.borrow()[1].clone();
    let payload = json!({"id": id, "archived": archived});
    stage.backend.run("archiveTrack", payload)?;
    stage.controller.refresh();
    Ok(())
}

fn text(stage: &Stage, pick: fn(&SetPlan) -> slint::SharedString) -> String {
    pick(&stage.ui().global::<SetPlan>()).into()
}

fn headline(stage: &Stage) -> String {
    text(stage, |view| view.get_headline())
}

fn submit(stage: &Stage) -> String {
    text(stage, |view| view.get_submit())
}

/// The sheet is there with a plan for what its controls say.
fn planned(stage: &Stage) -> bool {
    let ui = stage.ui();
    let view = ui.global::<SetPlan>();
    view.get_open() && view.get_ready() && !view.get_slow()
}

fn closed(stage: &Stage) -> bool {
    !stage.ui().global::<SetPlan>().get_open()
}

fn on_row(stage: &Stage, index: i32) -> bool {
    let now = voice(&stage.ui());
    stage.ui().global::<SetPlan>().get_cursor() == index
        && now.role == "list-item"
        && now.path.iter().any(|name| name == "Slots as they would be")
}

/// The keyboard is back in the slots, where it was before the menu.
fn in_slots(stage: &Stage) -> bool {
    let now = voice(&stage.ui());
    now.path.iter().any(|name| name.starts_with("Slots of "))
}

fn menu(stage: &Stage, action: &str) -> Result<()> {
    stage.click("Set actions")?;
    stage.choose(action)
}

fn change_form(stage: &Stage, index: i32, value: &str) {
    let ui = stage.ui();
    ui.global::<Workspace>()
        .invoke_change_form(index, value.into());
}

fn form_title(stage: &Stage) -> String {
    stage.ui().global::<Workspace>().get_form_title().into()
}

type Steps = Vec<(&'static str, Act, Check)>;

pub(super) fn steps() -> Steps {
    let mut steps = pins();
    steps.extend(rules());
    steps.extend(filling());
    steps.extend(reordering());
    steps.extend(elsewhere());
    steps
}

fn pins() -> Steps {
    vec![
        step("tracks for the plans", make_library, |stage| {
            !id_of(stage, "Far Three").is_empty()
        }),
        step("sets to plan", make_sets, |stage| {
            shows(stage, GAPS) && find(&stage.ui(), "Empty slot 2").is_some()
        }),
        step(
            "P pins the slot at the cursor",
            |stage| {
                // Marks the target, and takes the mark away.
                stage.click(&stage.slot(0))?;
                stage.click(&stage.slot(0))?;
                stage.letter(&[], "p")
            },
            |stage| {
                stage.settled()
                    && pinned(GAPS, stage) == [true, false, false, false, false]
                    && stage.slot(0).contains(", pinned")
                    && stage.ui().global::<Sets>().get_undo() == "Pin Gap Alpha"
                    && voice(&stage.ui()).label.contains(", pinned")
            },
        ),
        step(
            "⌘Z takes the pin away",
            |stage| stage.letter(COMMAND, "z"),
            |stage| stage.settled() && !pinned(GAPS, stage)[0] && !stage.slot(0).contains("pinned"),
        ),
        step(
            "the slot's menu has it",
            |stage| stage.press(SHIFT, Key::F10),
            |stage| stage.ui().global::<Workspace>().get_menu_open(),
        ),
        step(
            "Pin in the menu",
            |stage| stage.choose("pin"),
            |stage| stage.settled() && pinned(GAPS, stage)[0],
        ),
        step(
            "a pinned slot still moves by hand",
            |stage| {
                stage.picture("OPENLIB_SMOKE_PINS_SCREENSHOT")?;
                stage.press(super::set_steps::OPTION, Key::DownArrow)
            },
            |stage| {
                stage.settled()
                    && titles(GAPS, stage)[1] == "Gap Alpha"
                    && pinned(GAPS, stage)[1]
                    && voice(&stage.ui())
                        .label
                        .contains("slot 2, 124 BPM, key 8A, pinned")
            },
        ),
        step(
            "and back",
            |stage| stage.press(super::set_steps::OPTION, Key::UpArrow),
            |stage| stage.settled() && pinned(GAPS, stage)[0],
        ),
        step(
            "an empty slot has nothing to pin",
            |stage| {
                stage.press(&[], Key::DownArrow)?;
                stage.letter(&[], "p")
            },
            |stage| {
                stage.settled()
                    && stage.notice() == "Only a slot with a track can be pinned."
                    && pinned(GAPS, stage)[0]
            },
        ),
    ]
}

fn rules() -> Steps {
    vec![
        step(
            "the details have the rules",
            |stage| menu(stage, "details"),
            |stage| {
                let fields = stage.ui().global::<Workspace>().get_form_fields();
                form_title(stage) == "Set details"
                    && fields.row_count() == 7
                    && fields
                        .row_data(4)
                        .is_some_and(|field| field.value == "Not allowed")
                    && find(&stage.ui(), "Same track twice").is_some()
            },
        ),
        step(
            "a wrong number is refused",
            |stage| {
                stage.picture("OPENLIB_SMOKE_SET_RULES_SCREENSHOT")?;
                change_form(stage, 5, "21");
                stage.click("Save")
            },
            |stage| {
                let error = stage.ui().global::<Workspace>().get_form_error();
                error.contains("from 0 to 20")
            },
        ),
        step(
            "the changed rules are saved",
            |stage| {
                change_form(stage, 4, "Allowed");
                change_form(stage, 5, "2");
                stage.click("Save")
            },
            |stage| {
                form_title(stage).is_empty()
                    && stage.settled()
                    && stage.saved(GAPS)["undo"] == "Change set rules"
                    && stage.saved(GAPS)["rules"]
                        == json!({"noRepeats": false, "artistSpacing": 2, "skipSessions": 0})
            },
        ),
        step(
            "the form shows them again",
            |stage| menu(stage, "details"),
            |stage| {
                let fields = stage.ui().global::<Workspace>().get_form_fields();
                let value = |index| fields.row_data(index).unwrap_or_default().value;
                form_title(stage) == "Set details" && value(4) == "Allowed" && value(5) == "2"
            },
        ),
        step(
            "a fill names the rules of the set",
            |stage| {
                stage.press(&[], Key::Escape)?;
                menu(stage, "fill")
            },
            |stage| {
                planned(stage)
                    && text(stage, |view| view.get_rules()).ends_with(
                        "In this set: the same track may come twice, 2 tracks between two by an artist",
                    )
            },
        ),
        step(
            "undone, they are at their usual",
            |stage| {
                stage.press(&[], Key::Escape)?;
                stage.click("Undo Change set rules")
            },
            |stage| {
                closed(stage) && stage.settled() && stage.saved(GAPS)["rules"]["noRepeats"] == true
            },
        ),
    ]
}

fn filling() -> Steps {
    vec![
        step(
            "Fill empty slots shows a plan",
            |stage| menu(stage, "fill"),
            |stage| {
                planned(stage)
                    && find(&stage.ui(), "Fill 2 empty slots, Gap night").is_some()
                    && headline(stage).starts_with("2 of 2 filled · ")
                    && submit(stage) == "Fill 2 slots"
                    && on_row(stage, 1)
                    && voice(&stage.ui()).label.contains(", proposed")
                    && row(stage, 0).quiet
                    && row(stage, 0).pinned
                    && !row(stage, 3).can_tick
                    && row(stage, 3).detail.contains("tracklist")
                    && full(GAPS, stage) == 2
            },
        ),
        step(
            "Space plays the track of the row",
            |stage| {
                stage.picture("OPENLIB_SMOKE_FILL_SCREENSHOT")?;
                stage.letter(&[], " ")
            },
            |stage| {
                let ui = stage.ui();
                let deck = ui.global::<Deck>();
                deck.get_playing() && deck.get_track_id() == row(stage, 1).track_id
            },
        ),
        step(
            "and its cover pauses it",
            |stage| stage.click(&format!("Pause {}", row(stage, 1).title)),
            |stage| !stage.ui().global::<Deck>().get_playing() && !closed(stage),
        ),
        step(
            "Return leaves the slot empty",
            |stage| {
                stage.press(&[], Key::DownArrow)?;
                stage.press(&[], Key::UpArrow)?;
                stage.press(&[], Key::Return)
            },
            |stage| {
                planned(stage)
                    && !row(stage, 1).ticked
                    && row(stage, 1).track_id.is_empty()
                    && row(stage, 1).detail == "You left this slot out."
                    && headline(stage).starts_with("1 of 2 filled")
                    && submit(stage) == "Fill 1 slot"
                    && on_row(stage, 1)
            },
        ),
        step(
            "its box puts it back",
            |stage| {
                stage.picture("OPENLIB_SMOKE_FILL_LEFT_OUT_SCREENSHOT")?;
                stage.click("Fill slot 2")
            },
            |stage| planned(stage) && row(stage, 1).ticked && submit(stage) == "Fill 2 slots",
        ),
        step(
            "a planned track that leaves the library is planned again",
            |stage| {
                let row = row(stage, 1);
                stage.keep(vec![row.title.into(), row.track_id.into()]);
                archive_kept(stage, true)
            },
            |stage| planned(stage) && row(stage, 1).title != stage.kept.borrow()[0].as_str(),
        ),
        step(
            "and again when it is back",
            |stage| archive_kept(stage, false),
            |stage| {
                planned(stage)
                    && row(stage, 1).title == stage.kept.borrow()[0].as_str()
                    && submit(stage) == "Fill 2 slots"
            },
        ),
        step(
            "slots with a tracklist line join in",
            |stage| stage.click("Also fill slots with a tracklist line"),
            |stage| {
                planned(stage)
                    && submit(stage) == "Fill 3 slots"
                    && row(stage, 3).ticked
                    && row(stage, 3).note.starts_with("instead of “Low - Unknown”")
                    && find(&stage.ui(), "Fill 3 empty slots, ").is_some()
            },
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
                if been.len() > 3 && been[0] == now.label {
                    return been.iter().all(|label| label != "outside");
                }
                let inside = now
                    .path
                    .iter()
                    .any(|name| name.starts_with("Fill 3 empty slots, "));
                been.push(if inside { now.label } else { "outside".into() });
                drop(been);
                let _ = stage.press(&[], Key::Tab);
                false
            },
        ),
        step(
            "a preset nothing fits says what would help",
            |stage| {
                stage.picture("OPENLIB_SMOKE_FILL_NAMED_SCREENSHOT")?;
                stage.ui().global::<SetPlan>().invoke_choose_preset(1);
                Ok(())
            },
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<SetPlan>();
                headline(stage) == "No track fits any empty slot."
                    && view.get_detail().contains("would help")
                    && !view.get_ready()
                    && row(stage, 1).detail.starts_with("No track fits here.")
                    && !row(stage, 1).can_tick
            },
        ),
        step(
            "and the rules used last bring the plan back",
            |stage| {
                stage.picture("OPENLIB_SMOKE_FILL_NOTHING_SCREENSHOT")?;
                stage.ui().global::<SetPlan>().invoke_choose_preset(0);
                Ok(())
            },
            |stage| planned(stage) && submit(stage) == "Fill 3 slots",
        ),
        step(
            "rules that choose from a playlist",
            |stage| {
                stage.ui().global::<SetPlan>().invoke_choose_preset(2);
                Ok(())
            },
            |stage| planned(stage) && row(stage, 1).title == "Gap Delta",
        ),
        step(
            "a playlist that changed is planned from again",
            |stage| {
                let state = stage.backend.run("state", json!({}))?;
                let mut lists = array(&state["playlists"]).iter();
                let list = lists.find(|list| list["name"] == LIST);
                let id = &list.context("The playlist is gone.")?["id"];
                let changes = json!({"trackIds": [id_of(stage, "Gap Golf")]});
                stage
                    .backend
                    .run("updatePlaylist", json!({"id": id, "changes": changes}))?;
                stage.controller.refresh();
                Ok(())
            },
            |stage| planned(stage) && row(stage, 1).title == "Gap Golf",
        ),
        step(
            "back to the rules used last",
            |stage| {
                stage.ui().global::<SetPlan>().invoke_choose_preset(0);
                Ok(())
            },
            |stage| planned(stage) && submit(stage) == "Fill 3 slots",
        ),
        step(
            "a set that changed underneath is planned again",
            |stage| {
                let id = stage.saved(GAPS)["id"].clone();
                stage
                    .backend
                    .run("editSet", json!({"id": id, "op": "insert", "empty": 1}))?;
                stage.click("Fill 3 slots")
            },
            |stage| {
                planned(stage)
                    && text(stage, |view| view.get_error()).starts_with("The set changed")
                    && submit(stage) == "Fill 4 slots"
                    && full(GAPS, stage) == 2
                    && stage.settled()
            },
        ),
        step(
            "the plan is taken in one step",
            |stage| {
                stage.picture("OPENLIB_SMOKE_FILL_STALE_SCREENSHOT")?;
                let rows = stage.ui().global::<SetPlan>().get_rows();
                stage.keep(rows.iter().map(|row| row.title.into()).collect());
                stage.click("Fill 4 slots")
            },
            |stage| {
                closed(stage)
                    && stage.settled()
                    && titles(GAPS, stage) == *stage.kept.borrow()
                    && full(GAPS, stage) == 6
                    && stage.ui().global::<Sets>().get_undo() == "Fill 4 empty slots"
                    && stage.ui().global::<Sets>().get_cursor() == 1
                    && in_slots(stage)
            },
        ),
        step(
            "⌘Z empties them again",
            |stage| stage.letter(COMMAND, "z"),
            |stage| stage.settled() && full(GAPS, stage) == 2,
        ),
        step(
            "and ⇧⌘Z fills them",
            |stage| stage.letter(&[Key::Control, Key::Shift], "z"),
            |stage| stage.settled() && titles(GAPS, stage) == *stage.kept.borrow(),
        ),
        step(
            "a full set has nothing to fill",
            |stage| stage.click("Set actions"),
            |stage| {
                let items = stage.ui().global::<Workspace>().get_menu_items();
                let off = |action: &str| {
                    items
                        .iter()
                        .any(|item| item.action == action && item.disabled)
                };
                off("fill") && !off("reorder")
            },
        ),
    ]
}

fn reordering() -> Steps {
    vec![
        step(
            "a set with weak transitions",
            |stage| {
                stage.press(&[], Key::Escape)?;
                open_set(stage, TANGLE);
                Ok(())
            },
            |stage| {
                shows(stage, TANGLE)
                    && stage.ui().global::<Sets>().get_weak() == 5
                    && find(&stage.ui(), "Knot One").is_some()
            },
        ),
        step(
            "its fourth slot stays where it is",
            |stage| {
                let id = string(&slots(TANGLE, stage)[3], "id").to_owned();
                stage
                    .ui()
                    .global::<Sets>()
                    .invoke_slot_command(id.into(), "pin".into());
                Ok(())
            },
            |stage| stage.settled() && pinned(TANGLE, stage)[3],
        ),
        step(
            "Reorder shows the new order",
            |stage| {
                stage.command("set-reorder");
                Ok(())
            },
            |stage| {
                planned(stage)
                    && find(&stage.ui(), "Reorder for smoother mixes, Tangled night").is_some()
                    && headline(stage).starts_with("Weak transitions 5 → 1 · ")
                    && headline(stage).ends_with(" · 1 pinned stayed")
                    && row(stage, 3).title == "Far Two"
                    && row(stage, 3).pinned
                    && row(stage, 3).moved.is_empty()
                    && (0..6).any(|index| {
                        let row = row(stage, index);
                        row.moved.starts_with("from ") && row.spoken.contains("moved from slot ")
                    })
                    && voice(&stage.ui()).role == "list-item"
            },
        ),
        step(
            "Now shows the order as it is",
            |stage| {
                stage.picture("OPENLIB_SMOKE_REORDER_SCREENSHOT")?;
                stage.click("Now")
            },
            |stage| {
                stage.ui().global::<SetPlan>().get_before()
                    && row(stage, 0).title == "Knot One"
                    && row(stage, 1).title == "Far One"
                    && row(stage, 1).rating == 3
                    && (0..6).any(|index| row(stage, index).moved.starts_with("to "))
            },
        ),
        step(
            "→ goes back to the new one",
            |stage| {
                stage.picture("OPENLIB_SMOKE_REORDER_NOW_SCREENSHOT")?;
                stage.press(SHIFT, Key::Backtab)
            },
            |stage| {
                // From the first control inside, around to the choice.
                if voice(&stage.ui()).label != "Now" {
                    let _ = stage.press(&[], Key::Tab);
                    return false;
                }
                stage.press(&[], Key::RightArrow).is_ok()
                    && !stage.ui().global::<SetPlan>().get_before()
            },
        ),
        step(
            "Escape leaves the set as it is",
            |stage| stage.press(&[], Key::Escape),
            |stage| {
                closed(stage)
                    && stage.settled()
                    && titles(TANGLE, stage) == TANGLED.map(|track| track.0)
                    && !voice(&stage.ui()).role.is_empty()
            },
        ),
        step(
            "from the menu of the set",
            |stage| menu(stage, "reorder"),
            planned,
        ),
        step(
            "the new order is taken in one step",
            |stage| {
                let rows = stage.ui().global::<SetPlan>().get_rows();
                stage.keep(rows.iter().map(|row| row.title.into()).collect());
                stage.click("Use this order")
            },
            |stage| {
                closed(stage)
                    && stage.settled()
                    && titles(TANGLE, stage) == *stage.kept.borrow()
                    && pinned(TANGLE, stage)[3]
                    && stage.ui().global::<Sets>().get_weak() == 1
                    && stage.ui().global::<Sets>().get_undo() == "Reorder set"
                    && in_slots(stage)
            },
        ),
        step(
            "⌘Z brings the old order",
            |stage| stage.letter(COMMAND, "z"),
            |stage| stage.settled() && titles(TANGLE, stage) == TANGLED.map(|track| track.0),
        ),
        step(
            "⇧⌘Z the new one",
            |stage| stage.letter(&[Key::Control, Key::Shift], "z"),
            |stage| stage.settled() && titles(TANGLE, stage) == *stage.kept.borrow(),
        ),
        step(
            "nothing better is said as it is",
            |stage| menu(stage, "reorder"),
            |stage| {
                headline(stage) == "No order with fewer weak transitions was found."
                    && submit(stage).is_empty()
                    && find(&stage.ui(), "Close").is_some()
                    && find(&stage.ui(), "Now").is_none()
                    && row(stage, 5).title == stage.kept.borrow()[5].as_str()
            },
        ),
        step(
            "Close closes it",
            |stage| {
                stage.picture("OPENLIB_SMOKE_REORDER_NOTHING_SCREENSHOT")?;
                stage.click("Close")
            },
            |stage| closed(stage) && in_slots(stage),
        ),
    ]
}

/// A set that is not in the panel, and answers that come too late.
fn elsewhere() -> Steps {
    vec![
        step(
            "a sheet left before its answer stays closed",
            |stage| {
                menu(stage, "reorder")?;
                stage.press(&[], Key::Escape)?;
                stage.keep(Vec::new());
                Ok(())
            },
            |stage| {
                // Several ticks, so the answer has come by then.
                stage.kept.borrow_mut().push(String::new());
                closed(stage) && stage.kept.borrow().len() > 10 && stage.settled()
            },
        ),
        step(
            "a set that is not open is planned too",
            |stage| {
                let id = string(&stage.saved(AWAY), "id").to_owned();
                let ui = stage.ui();
                ui.global::<Sets>()
                    .invoke_row_command(id.into(), "fill".into());
                Ok(())
            },
            |stage| planned(stage) && submit(stage) == "Fill 1 slot",
        ),
        step(
            "and says so with an Undo",
            |stage| stage.click("Fill 1 slot"),
            |stage| {
                closed(stage)
                    && full(AWAY, stage) == 2
                    && stage.notice() == "Filled an empty slot in “Gap elsewhere”"
                    && find(&stage.ui(), "Undo, Filled").is_some()
            },
        ),
        step(
            "which empties it",
            |stage| stage.click("Undo, Filled"),
            |stage| full(AWAY, stage) == 1 && stage.controller.sets().idle(),
        ),
        step(
            "the plans put away",
            |stage| {
                stage
                    .backend
                    .run("rememberSuggestOptions", json!({"options": null}))?;
                stage.controller.close_set();
                Ok(())
            },
            |stage| stage.ui().global::<Sets>().get_open_id().is_empty(),
        ),
    ]
}
