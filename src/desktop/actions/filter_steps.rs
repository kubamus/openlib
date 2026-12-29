//! The filter row, what a star and a level mean, and marking as reviewed in the smoke test:
//! real pointer and key events, checked against the table and what VoiceOver reads.

use anyhow::{Context as _, Result};
use serde_json::json;
use slint::{ComponentHandle, LogicalPosition, Model, platform::{Key, WindowEvent}};

use super::super::{
    FilterRow, Scales, StepTip, Workflows,
    focus::{controls, find, voice},
};
use super::set_steps::{SHIFT, Stage, Step, step};
use super::{Workspace, array, string};

fn view<T>(stage: &Stage, read: impl FnOnce(&Workspace) -> T) -> T {
    read(&stage.ui().global::<Workspace>())
}

fn row<T>(stage: &Stage, read: impl FnOnce(&FilterRow) -> T) -> T {
    read(&stage.ui().global::<FilterRow>())
}

fn seen(stage: &Stage, name: &str) -> bool {
    find(&stage.ui(), name).is_some()
}

fn says(stage: &Stage, name: &str) -> bool {
    voice(&stage.ui()).label.starts_with(name)
}

/// Every row passes, and there are some.
fn shows(stage: &Stage, passes: impl Fn(i32, i32) -> bool) -> bool {
    let rows = view(stage, |view| view.get_tracks());
    rows.row_count() > 0 && rows.iter().all(|row| passes(row.energy_level, row.rating_value))
}

fn energy(stage: &Stage) -> (Option<u8>, Option<u8>) {
    let state = stage.controller.state().borrow();
    (state.filters.energy_min, state.filters.energy_max)
}

/// The selection bar holds all of its buttons, and the window holds the bar.
fn bar_holds(stage: &Stage, names: &[&str]) -> bool {
    let ui = stage.ui();
    let width = ui.window().size().to_logical(ui.window().scale_factor()).width;
    let Some((_, [left, _, wide, _])) = find(&ui, "Selected tracks") else { return false };
    // Names that are in the window twice are looked for in the bar.
    let inside = |name: &str| {
        controls(&ui).iter().any(|control| {
            let [x, _, wide_too, _] = control.area;
            control.label.starts_with(name)
                && control.path.iter().any(|name| name == "Selected tracks")
                && x >= left
                && x + wide_too <= left + wide - 7.0
        })
    };
    // With a hidden selection there is no room for this label beside the count.
    let gave_way = || find(&ui, "Add to playlist").is_some_and(|(_, [_, _, wide, _])| wide < 40.0);
    (!stage.narrow || gave_way()) && left + wide <= width && names.iter().all(|name| inside(name)) && inside("Clear selection")
}

/// The filters in the row, in order.
fn shown(stage: &Stage) -> Vec<String> {
    let pins = row(stage, |row| row.get_pins());
    pins.iter().filter(|pin| pin.shown).map(|pin| pin.id.into()).collect()
}

/// The stars of the first row in the table. The stage above it has some too.
fn table_stars(stage: &Stage) -> Option<[f32; 4]> {
    let mut controls = controls(&stage.ui()).into_iter();
    controls.find(|control| control.role == "slider" && control.label == "Rating").map(|control| control.area)
}

/// The middle of a step of a row with this many.
fn at_step(stage: &Stage, name: &str, step: usize, count: usize) -> Result<LogicalPosition> {
    stage.at(name, ((step as f32 - 0.5) / count as f32, 0.5))
}

/// Gives some tracks an energy and stars, and puts three of them into Incoming.
fn make_values(stage: &Stage) -> Result<()> {
    let state = stage.backend.run("state", json!({}))?;
    let ids: Vec<_> = array(&state["tracks"]).iter().map(|track| string(track, "id").to_owned()).collect();
    for (index, id) in ids.iter().enumerate() {
        let (energy, rating) = [(2, 1), (5, 5), (7, 4), (8, 5), (10, 3), (4, 2)][index % 6];
        let changes = json!({
            "energyManual": energy, "rating": rating, "key": if index % 2 == 0 { "8A" } else { "Am" },
            "incoming": (6..9).contains(&index),
        });
        stage.backend.run("updateTrack", json!({"id": id, "changes": changes}))?;
    }
    stage.command("clear-filters");
    stage.command("panel:dismiss");
    view(stage, |view| view.invoke_navigate("library".into()));
    stage.controller.refresh();
    Ok(())
}

/// What the window knows. The library itself is ahead of it for a moment.
fn incoming(stage: &Stage) -> usize {
    stage.controller.state().borrow().incoming_ids().len()
}

pub(super) fn steps() -> Vec<Step> {
    vec![
        step("tracks with energy and stars", make_values, |stage| {
            incoming(stage) == 3 && shows(stage, |energy, rating| energy > 0 && rating > 0)
        }),
        step(
            "the Energy button opens its chooser",
            |stage| {
                stage.keep(vec![format!("{:?}", stage.at("Filter by energy", (0.0, 0.0))?)]);
                stage.click("Filter by energy")
            },
            |stage| seen(stage, "Levels") && seen(stage, "Any energy"),
        ),
        step(
            "a click on 7 shows 7 at once, stays open and moves nothing",
            |stage| stage.click_at(at_step(stage, "Levels", 7, 10)?),
            |stage| {
                let place = stage.at("Filter by energy: 7", (0.0, 0.0));
                row(stage, |row| row.get_menu() == "energy")
                    && shows(stage, |energy, _| energy == 7)
                    && place.is_ok_and(|place| stage.kept.borrow()[0] == format!("{place:?}"))
            },
        ),
        step(
            "Add range waits for the other end",
            |stage| {
                stage.picture("OPENLIB_SMOKE_FILTER_EXACT_SCREENSHOT")?;
                stage.click("Add range")
            },
            |stage| seen(stage, "Now choose the other end.") && energy(stage) == (Some(7), Some(7)),
        ),
        step(
            "Escape only ends the waiting",
            |stage| {
                stage.picture("OPENLIB_SMOKE_FILTER_WAITING_SCREENSHOT")?;
                stage.press(&[], Key::Escape)
            },
            |stage| {
                !seen(stage, "Now choose the other end.")
                    && row(stage, |row| row.get_menu() == "energy")
                    && energy(stage) == (Some(7), Some(7))
            },
        ),
        step(
            "Escape with the button down",
            |stage| {
                stage.click("Add range")?;
                stage.grab(at_step(stage, "Levels", 4, 10)?)?;
                stage.press(&[], Key::Escape)
            },
            |stage| !seen(stage, "Now choose the other end.") && row(stage, |row| row.get_menu() == "energy"),
        ),
        step(
            "chooses nothing when it comes up",
            |stage| stage.release(at_step(stage, "Levels", 4, 10)?),
            |stage| energy(stage) == (Some(7), Some(7)) && seen(stage, "Add range"),
        ),
        step(
            "the other end can be below",
            |stage| {
                stage.click("Add range")?;
                stage.click_at(at_step(stage, "Levels", 4, 10)?)
            },
            |stage| {
                seen(stage, "Filter by energy: 4–7")
                    && seen(stage, "4, Warm-up, chosen")
                    && seen(stage, "5, Groove, in range")
                    && shows(stage, |energy, _| (4..=7).contains(&energy))
            },
        ),
        step(
            "Only one level keeps the lower end",
            |stage| {
                stage.picture("OPENLIB_SMOKE_FILTER_RANGE_SCREENSHOT")?;
                stage.click("Only one level")
            },
            |stage| energy(stage) == (Some(4), Some(4)) && seen(stage, "Add range"),
        ),
        step(
            "a drag is a range, and up to the top has a plus",
            |stage| {
                stage.grab(at_step(stage, "Levels", 5, 10)?)?;
                stage.release(at_step(stage, "Levels", 10, 10)?)
            },
            |stage| {
                seen(stage, "Filter by energy: 5+") && shows(stage, |energy, _| energy >= 5)
            },
        ),
        step(
            "a click starts again with one",
            |stage| stage.click_at(at_step(stage, "Levels", 5, 10)?),
            |stage| energy(stage) == (Some(5), Some(5)),
        ),
        step(
            "a click on the only one takes it off",
            |stage| stage.click_at(at_step(stage, "Levels", 5, 10)?),
            |stage| energy(stage) == (None, None) && row(stage, |row| row.get_menu() == "energy"),
        ),
        step(
            "Escape gives the keyboard to the button, which opens it",
            |stage| {
                stage.press(&[], Key::Escape)?;
                Ok(())
            },
            |stage| row(stage, |row| row.get_menu().is_empty()) && says(stage, "Filter by energy"),
        ),
        step(
            "on the row of steps",
            |stage| stage.press(&[], Key::Return),
            |stage| says(stage, "7, High energy"),
        ),
        step(
            "arrows move and choose nothing, Return does",
            |stage| {
                stage.press(&[], Key::RightArrow)?;
                stage.keep(vec![format!("{:?}", energy(stage))]);
                stage.press(&[], Key::Return)
            },
            |stage| *stage.kept.borrow() == ["(None, None)"] && energy(stage) == (Some(8), Some(8)),
        ),
        step(
            "⇧ and an arrow make it a range, to either side",
            |stage| {
                stage.press(SHIFT, Key::RightArrow)?;
                stage.press(SHIFT, Key::LeftArrow)?;
                stage.press(SHIFT, Key::LeftArrow)?;
                stage.press(SHIFT, Key::LeftArrow)
            },
            |stage| energy(stage) == (Some(6), Some(8)) && says(stage, "6, Groove, chosen"),
        ),
        step(
            "Escape leaves the filter as it is",
            |stage| stage.press(&[], Key::Escape),
            |stage| {
                row(stage, |row| row.get_menu().is_empty()) && seen(stage, "Filter by energy: 6–8")
            },
        ),
        step(
            "Any takes only this filter off",
            |stage| {
                stage.controller.set_quick_filter("prep", "No cues");
                stage.click("Filter by energy")?;
                stage.click("Any energy")
            },
            |stage| {
                let state = stage.controller.state().borrow();
                state.filters.energy_min.is_none() && state.filters.energy_max.is_none() && state.filters.prep == "No cues"
            },
        ),
        step(
            "the other scale in its place starts on a step of its own",
            |stage| {
                stage.command("clear-filters");
                stage.click_at(at_step(stage, "Levels", 9, 10)?)?;
                stage.command("filter:rating");
                Ok(())
            },
            |stage| seen(stage, "Stars") && says(stage, "4 stars, Hit"),
        ),
        step(
            "no step beyond the scale is taken",
            |stage| {
                row(stage, |row| row.invoke_choose("rating".into(), 7, 7));
                stage.keep(vec![format!("{:?}", stage.controller.state().borrow().filters.rating)]);
                stage.press(&[], Key::End)?;
                stage.press(&[], Key::RightArrow)?;
                stage.press(&[], Key::Return)
            },
            |stage| {
                *stage.kept.borrow() == ["None"]
                    && stage.controller.state().borrow().filters.rating == Some(5)
            },
        ),
        step(
            "exactly five stars",
            |stage| {
                stage.command("clear-filters");
                stage.picture("OPENLIB_SMOKE_FILTER_RATING_SCREENSHOT")?;
                stage.click_at(at_step(stage, "Stars", 5, 5)?)
            },
            |stage| shows(stage, |_, rating| rating == 5) && row(stage, |row| row.get_own()),
        ),
        step(
            "Escape closes it",
            |stage| stage.press(&[], Key::Escape),
            |stage| row(stage, |row| row.get_menu().is_empty()),
        ),
        // The sheet.
        step(
            "Customize filters is in the menu of a filter",
            |stage| {
                stage.command("clear-filters");
                view(stage, |view| view.invoke_open_context_menu("filter".into(), "energy".into(), 0, 300.0, 200.0));
                stage.choose("customize-filters")
            },
            |stage| {
                row(stage, |row| row.get_editor_open())
                    && seen(stage, "BPM ranges")
                    && seen(stage, "Move Energy down")
                    && row(stage, |row| row.get_options().row_count()) == 8
            },
        ),
        step(
            "wrong ranges are refused in words",
            |stage| {
                stage.picture("OPENLIB_SMOKE_FILTER_SHEET_SCREENSHOT")?;
                row(stage, |row| row.set_ranges("-100, 120-110".into()));
                stage.click("Apply")
            },
            |stage| {
                row(stage, |row| row.get_editor_open() && row.get_error().contains("ends before it starts"))
            },
        ),
        step(
            "Key comes first, with other ranges",
            |stage| {
                row(stage, |row| {
                    row.set_ranges("-120, 120–150".into());
                    row.invoke_set_pinned("key".into(), true);
                    for index in (1..8).rev() {
                        row.invoke_move_pin(index, -1);
                    }
                });
                stage.click("Apply")
            },
            |stage| {
                let saved = stage.backend.run("getFilterRow", json!({})).unwrap_or_default();
                let keys = row(stage, |row| row.get_key_options());
                let ranges = view(stage, |view| view.get_bpm_options());
                shown(stage).first().is_some_and(|id| id == "key")
                    && saved["pins"][0] == "key"
                    && ranges.iter().collect::<Vec<_>>() == ["Any BPM", "Under 120", "120–150"]
                    // Two spellings of one key are one choice.
                    && keys.iter().collect::<Vec<_>>() == ["Any key", "8A"]
            },
        ),
        step(
            "a filter behind More filters is named there",
            |stage| {
                let mut state = stage.controller.state().borrow_mut();
                state.filters.missing = "album".into();
                drop(state);
                stage.controller.render_tracks();
                Ok(())
            },
            |stage| seen(stage, "More filters… Also on: Missing album"),
        ),
        step(
            "unpinned from the menu",
            |stage| {
                stage.command("clear-filters");
                view(stage, |view| view.invoke_open_context_menu("filter".into(), "key".into(), 0, 300.0, 200.0));
                stage.choose("unpin:key")
            },
            |stage| {
                let saved = stage.backend.run("getFilterRow", json!({})).unwrap_or_default();
                !shown(stage).contains(&"key".into()) && saved["pins"][0] == "energy"
            },
        ),
        step(
            "Reset defaults",
            |stage| {
                stage.command("customize-filters");
                stage.click("Reset defaults")?;
                stage.click("Apply")
            },
            |stage| {
                let saved = stage.backend.run("getFilterRow", json!({})).unwrap_or_default();
                saved["bpmRanges"] == json!([]) && saved["pins"][6] == "prep"
            },
        ),
        // What a star means.
        step(
            "the stars are in view",
            |stage| {
                // In a narrow window the column is past the edge. The second
                // row: the first one's name is also in the player.
                let row = view(stage, |view| view.get_tracks()).row_data(1).context("Too few rows.")?;
                let position = stage.at(&format!("{}, {}", row.title, row.artist), (0.2, 0.5))?;
                let delta_x = if stage.narrow { -200.0 } else { 0.0 };
                stage.event(WindowEvent::PointerScrolled { position, delta_x, delta_y: 0.0 })
            },
            |stage| {
                let width = stage.ui().window().size().to_logical(stage.ui().window().scale_factor()).width;
                table_stars(stage).is_some_and(|[x, ..]| x + 90.0 < width)
            },
        ),
        step(
            "a star says what it means, above it",
            |stage| {
                let row = view(stage, |view| view.get_tracks()).row_data(3).context("Too few rows.")?;
                let cell = stage.at(&format!("{}, {}", row.title, row.artist), (0.0, 0.0))?;
                let [x, _, _, height] = table_stars(stage).context("No stars.")?;
                stage.point(LogicalPosition::new(x + 10.0 + 3.0 * 14.0 + 6.0, cell.y + height / 2.0))
            },
            |stage| {
                let ui = stage.ui();
                let tip = ui.global::<StepTip>();
                tip.get_shown() && tip.get_text() == "4 stars · Hit — Most recognize it quickly."
            },
        ),
        step(
            "the next star changes the words without a gap",
            |stage| {
                stage.picture("OPENLIB_SMOKE_FILTER_TIP_SCREENSHOT")?;
                let row = view(stage, |view| view.get_tracks()).row_data(3).context("Too few rows.")?;
                let cell = stage.at(&format!("{}, {}", row.title, row.artist), (0.0, 0.0))?;
                let [x, _, _, height] = table_stars(stage).context("No stars.")?;
                stage.point(LogicalPosition::new(x + 10.0 + 4.0 * 14.0 + 6.0, cell.y + height / 2.0))?;
                let ui = stage.ui();
                let tip = ui.global::<StepTip>();
                stage.keep(vec![tip.get_shown().to_string()]);
                Ok(())
            },
            |stage| {
                let ui = stage.ui();
                let tip = ui.global::<StepTip>();
                *stage.kept.borrow() == ["true"] && tip.get_shown() && tip.get_text().starts_with("5 stars · Anthem")
            },
        ),
        step(
            "the words can be changed",
            |stage| {
                stage.point(LogicalPosition::new(4.0, 4.0))?;
                stage.command("workflow:scale-words");
                Ok(())
            },
            |stage| {
                let ui = stage.ui();
                let page = ui.global::<Workflows>();
                page.get_open() && !page.get_busy() && page.get_fields().row_count() == 20
            },
        ),
        step(
            "and the table says them",
            |stage| {
                let ui = stage.ui();
                ui.global::<Workflows>().invoke_edit(6, "Banger".into());
                stage.click("Save")
            },
            |stage| {
                let ui = stage.ui();
                let tips = ui.global::<Scales>().get_rating_tips();
                !ui.global::<Workflows>().get_busy()
                    && tips.row_data(3).is_some_and(|tip| tip == "4 stars · Banger — Most recognize it quickly.")
            },
        ),
        step(
            "the standard words come back",
            |stage| stage.click("Use the standard words"),
            |stage| {
                let ui = stage.ui();
                let names = ui.global::<Scales>().get_rating_names();
                !ui.global::<Workflows>().get_busy() && names.row_data(3).is_some_and(|name| name == "Hit")
            },
        ),
        // Incoming.
        step(
            "Incoming says what its button does",
            |stage| {
                stage.ui().global::<Workflows>().invoke_close();
                view(stage, |view| view.invoke_navigate("incoming".into()));
                Ok(())
            },
            |stage| seen(stage, "Mark all 3 reviewed"),
        ),
        step(
            "a selection is what it is about",
            |stage| {
                stage.picture("OPENLIB_SMOKE_FILTER_INCOMING_SCREENSHOT")?;
                view(stage, |view| view.invoke_select(1, false, false));
                Ok(())
            },
            |stage| seen(stage, "Mark 1 reviewed"),
        ),
        step(
            "a selection that is filtered out can still be marked, with nothing to see",
            |stage| {
                stage.controller.state().borrow_mut().filters.genre = "No such genre".into();
                stage.controller.render_tracks();
                Ok(())
            },
            |stage| {
                view(stage, |view| view.get_tracks().row_count()) == 0 && seen(stage, "Mark 1 reviewed, 1 hidden")
            },
        ),
        step(
            "the button does it",
            |stage| stage.click("Mark 1 reviewed, 1 hidden"),
            |stage| {
                // Without a selection and without a row there is nothing left to mark.
                incoming(stage) == 2 && stage.notice() == "1 track marked as reviewed" && !seen(stage, "Mark ")
            },
        ),
        step(
            "and the message takes it back",
            |stage| {
                stage.command("clear-filters");
                stage.click("Undo, 1 track")
            },
            |stage| incoming(stage) == 3 && seen(stage, "Mark all 3 reviewed"),
        ),
        step(
            "the selection bar keeps all its buttons",
            |stage| {
                view(stage, |view| view.invoke_select(0, false, false));
                view(stage, |view| view.invoke_select(1, false, true));
                let row = view(stage, |view| view.get_tracks()).row_data(0).context("No rows.")?;
                let mut state = stage.controller.state().borrow_mut();
                state.query = row.title.into();
                drop(state);
                stage.controller.render_tracks();
                Ok(())
            },
            |stage| {
                view(stage, |view| view.get_hidden_selection_count()) == 1
                    && bar_holds(stage, &["Add to playlist", "Tag", "Edit", "Mark 2 reviewed, 1 hidden", "More selection", "Clear hidden"])
            },
        ),
        step(
            "what it marks leaves the selection",
            |stage| {
                stage.picture("OPENLIB_SMOKE_FILTER_BAR_SCREENSHOT")?;
                stage.controller.state().borrow_mut().query.clear();
                stage.controller.render_tracks();
                stage.command("review-selected");
                Ok(())
            },
            |stage| incoming(stage) == 1 && view(stage, |view| view.get_selection_count()) == 0,
        ),
        step(
            "the two come back for the palette",
            |stage| {
                stage.command("undo");
                Ok(())
            },
            |stage| incoming(stage) == 3,
        ),
        step(
            "which is about two of them, and they get reviewed elsewhere",
            |stage| {
                view(stage, |view| view.invoke_select(0, false, false));
                view(stage, |view| view.invoke_select(1, false, true));
                let ids = stage.controller.state().borrow().review_selected();
                stage.command("commands");
                view(stage, |view| view.set_command_query("mark 2 reviewed".into()));
                stage.backend.run("reviewIncoming", json!({"ids": ids}))?;
                stage.controller.refresh();
                Ok(())
            },
            |stage| incoming(stage) == 1 && view(stage, |view| view.get_selection_count()) == 0,
        ),
        step(
            "it leaves the third one alone",
            |stage| {
                view(stage, |view| view.invoke_choose_command(0));
                Ok(())
            },
            |stage| stage.notice() == "No incoming tracks to review." && incoming(stage) == 1,
        ),
        step(
            "and without a selection the bar's button marks nothing",
            |stage| {
                stage.command("review-selected");
                Ok(())
            },
            |stage| stage.notice() == "No incoming tracks to review." && incoming(stage) == 1,
        ),
        step(
            "the two come back",
            |stage| {
                stage.command("undo");
                Ok(())
            },
            |stage| incoming(stage) == 3,
        ),
        step(
            "all of them",
            |stage| {
                stage.command("clear-filters");
                stage.command("clear-selection");
                stage.click("Mark all 3 reviewed")
            },
            |stage| stage.notice() == "3 tracks marked as reviewed" && incoming(stage) == 0,
        ),
        step(
            "the message takes it back",
            |stage| stage.click("Undo, 3 tracks"),
            |stage| incoming(stage) == 3 && seen(stage, "Mark all 3 reviewed"),
        ),
        step(
            "the sidebar's menu marks them all",
            |stage| {
                view(stage, |view| view.invoke_navigate("library".into()));
                view(stage, |view| view.invoke_open_context_menu("incoming".into(), "".into(), 0, 100.0, 200.0));
                stage.choose("review-all-incoming")
            },
            |stage| incoming(stage) == 0,
        ),
        step(
            "in a playlist the bar has room for Remove",
            |stage| {
                let tracks = view(stage, |view| view.get_tracks());
                let ids: Vec<_> = tracks.iter().take(3).map(|row| row.id.to_string()).collect();
                let list = stage.backend.run("createPlaylist", json!({"name": "Bar", "trackIds": ids}))?;
                stage.keep(vec![format!("playlist:{}", string(&list, "id"))]);
                stage.controller.refresh();
                Ok(())
            },
            |stage| stage.controller.state().borrow().catalog.playlists.iter().any(|list| list["name"] == "Bar"),
        ),
        step(
            "with a hidden selection too",
            |stage| {
                let list = stage.kept.borrow()[0].clone();
                view(stage, |view| view.invoke_navigate(list.into()));
                stage.controller.select_all();
                let row = view(stage, |view| view.get_tracks()).row_data(0).context("No rows.")?;
                stage.controller.state().borrow_mut().query = row.title.into();
                stage.controller.render_tracks();
                Ok(())
            },
            |stage| {
                bar_holds(stage, &["Add to playlist", "Tag", "Edit", "Remove", "More selection", "Clear hidden"])
            },
        ),
        step(
            "the end",
            |stage| {
                stage.picture("OPENLIB_SMOKE_FILTER_PLAYLIST_BAR_SCREENSHOT")?;
                stage.command("clear-selection");
                view(stage, |view| view.invoke_navigate("library".into()));
                Ok(())
            },
            |stage| view(stage, |view| view.get_selection_count()) == 0,
        ),
    ]
}
