//! Quick actions on the loaded track and on rows in the smoke test: real pointer and key events,
//! checked against the library and what VoiceOver reads.

use anyhow::{Context as _, Result};
use serde_json::{Value, json};
use slint::{
    ComponentHandle, LogicalPosition, Model,
    platform::{Key, PointerEventButton, WindowEvent},
};

use super::super::{Suggest, focus::voice};
use super::set_steps::{COMMAND, SHIFT, Stage, Step, step};
use super::{Deck, Workspace};

const STARS: &str = "Rating of the loaded track";

fn view<T>(stage: &Stage, read: impl FnOnce(&Workspace) -> T) -> T {
    read(&stage.ui().global::<Workspace>())
}

fn deck<T>(stage: &Stage, read: impl FnOnce(&Deck) -> T) -> T {
    read(&stage.ui().global::<Deck>())
}

/// The track that is kept as the loaded one, as the library has it.
fn loaded(stage: &Stage) -> Value {
    let id = stage.kept.borrow()[0].clone();
    stage.backend.run("getTrack", json!({"id": id})).unwrap_or_default()
}

/// The library and the stage agree on the stars.
fn rated(stage: &Stage, stars: i32) -> bool {
    loaded(stage)["rating"].as_f64().unwrap_or_default() == f64::from(stars)
        && deck(stage, |deck| deck.get_rating()) == stars
}

fn click_star(stage: &Stage, star: usize) -> Result<()> {
    stage.click_at(stage.at(STARS, ((10.0 + 17.0 * star as f32 - 10.0) / 102.0, 0.5))?)
}

/// The selected rows, by their place.
fn selected(stage: &Stage) -> Vec<usize> {
    let rows = view(stage, |view| view.get_tracks());
    rows.iter().enumerate().filter(|(_, row)| row.selected).map(|(index, _)| index).collect()
}

fn queued(stage: &Stage) -> Vec<String> {
    deck(stage, |deck| deck.get_queue()).iter().map(|track| track.id.into()).collect()
}

fn search(stage: &Stage, text: &str) {
    view(stage, |view| {
        view.set_query(text.into());
        view.invoke_search(text.into());
    });
}

/// The kept track is loaded, and a search leaves it out.
fn left_out(stage: &Stage) -> bool {
    let kept = stage.kept.borrow()[0].clone();
    let rows = view(stage, |view| view.get_tracks());
    deck(stage, |deck| deck.get_track_id()) == kept.as_str()
        && rows.row_count() > 0
        && rows.iter().all(|row| row.id != kept.as_str())
}

/// Where the title of the stage is. Slint moves things between events, as it does for a hand, so
/// a right click on it takes a step for each.
fn title(stage: &Stage) -> Result<LogicalPosition> {
    stage.at(&deck(stage, |deck| deck.get_title()), (0.05, 0.4))
}

/// The Matches tab is about the track with this title.
fn matches_for(stage: &Stage, title: &str) -> bool {
    stage.ui().global::<Suggest>().get_around().starts_with(title)
}

fn on_row(stage: &Stage) -> bool {
    voice(&stage.ui()).role == "list-item"
}

pub(super) fn steps() -> Vec<Step> {
    let mut steps = on_the_stage();
    steps.extend(on_rows());
    steps
}

fn on_the_stage() -> Vec<Step> {
    vec![
        step(
            "a loaded track",
            |stage| {
                stage.command("clear-filters");
                stage.command("panel:dismiss");
                view(stage, |view| view.invoke_navigate("library".into()));
                deck(stage, |deck| {
                    deck.set_preparation_open(false);
                    deck.invoke_clear_queue();
                });
                stage.keep(vec![stage.row(0).id.into(), stage.row(0).title.into()]);
                view(stage, |view| view.invoke_play(0));
                Ok(())
            },
            |stage| {
                deck(stage, |deck| deck.get_playing()) && deck(stage, |deck| deck.get_track_id()) == stage.row(0).id
            },
        ),
        step(
            "another row selected, and no stars",
            |stage| {
                deck(stage, |deck| {
                    deck.invoke_toggle();
                    deck.invoke_rate(deck.get_track_id(), 0);
                });
                view(stage, |view| view.invoke_select(2, false, false));
                Ok(())
            },
            |stage| rated(stage, 0) && selected(stage) == [2],
        ),
        step(
            "a star on the stage rates the loaded track",
            |stage| click_star(stage, 4),
            |stage| rated(stage, 4) && selected(stage) == [2] && stage.row(0).rating_value == 4,
        ),
        step("one undo takes it back", |stage| stage.letter(COMMAND, "z"), |stage| rated(stage, 0)),
        step("a star again", |stage| click_star(stage, 5), |stage| rated(stage, 5)),
        step(
            "quick arrows add up",
            |stage| {
                stage.press(&[], Key::LeftArrow)?;
                stage.press(&[], Key::LeftArrow)?;
                stage.press(&[], Key::LeftArrow)
            },
            |stage| rated(stage, 2) && voice(&stage.ui()).label == STARS,
        ),
        step("a click on the last star clears it", |stage| click_star(stage, 2), |stage| rated(stage, 0)),
        step(
            "stars from the table show on the stage",
            |stage| {
                view(stage, |view| view.invoke_quick_rate(0, 3));
                Ok(())
            },
            |stage| rated(stage, 3),
        ),
        step(
            "a search that leaves the loaded track out",
            |stage| {
                search(stage, &stage.row(2).title);
                view(stage, |view| view.invoke_select(0, false, false));
                Ok(())
            },
            |stage| left_out(stage) && selected(stage) == [0],
        ),
        step(
            "the menu of the stage is about the loaded track",
            |stage| stage.click("More for "),
            |stage| {
                view(stage, |view| view.get_menu_open() && view.get_menu_at_pointer())
                    && view(stage, |view| view.get_menu_title()) == deck(stage, |deck| deck.get_title())
            },
        ),
        step(
            "it queues that track and leaves the table alone",
            |stage| stage.choose("queue"),
            |stage| queued(stage) == stage.kept.borrow()[..1] && left_out(stage) && selected(stage) == [0],
        ),
        step(
            "the pointer goes to the title",
            |stage| {
                deck(stage, |deck| deck.invoke_clear_queue());
                stage.point(title(stage)?)
            },
            |stage| queued(stage).is_empty(),
        ),
        step(
            "a right click on it opens the menu too",
            |stage| {
                let (position, button) = (title(stage)?, PointerEventButton::Right);
                stage.event(WindowEvent::PointerPressed { position, button })
            },
            |stage| {
                view(stage, |view| view.get_menu_open())
                    && view(stage, |view| view.get_menu_title()) == deck(stage, |deck| deck.get_title())
            },
        ),
        step(
            "its Rating submenu rates the loaded track",
            |stage| {
                let (position, button) = (title(stage)?, PointerEventButton::Right);
                stage.event(WindowEvent::PointerReleased { position, button })?;
                let items = view(stage, |view| view.get_menu_items());
                let index = items.iter().position(|item| item.action == "rating-menu").context("No Rating.")?;
                view(stage, |view| {
                    view.invoke_open_sub_menu(index as i32);
                    view.invoke_choose_sub_option(1);
                });
                Ok(())
            },
            |stage| rated(stage, 1) && left_out(stage) && selected(stage) == [0],
        ),
        step(
            "Find matches is about it as well",
            |stage| {
                stage.click("More for ")?;
                stage.choose("find-matches")
            },
            |stage| {
                stage.ui().global::<Suggest>().get_shown()
                    && matches_for(stage, &stage.kept.borrow()[1])
                    && left_out(stage)
                    && selected(stage) == [0]
            },
        ),
        step(
            "another track is loaded under the open menu",
            |stage| {
                stage.command("panel:dismiss");
                stage.click("More for ")?;
                view(stage, |view| view.invoke_play(0));
                Ok(())
            },
            |stage| {
                view(stage, |view| view.get_menu_open())
                    && deck(stage, |deck| deck.get_playing())
                    && deck(stage, |deck| deck.get_track_id()) == stage.row(0).id
            },
        ),
        step(
            "Show in the library still means the one in the heading",
            |stage| {
                deck(stage, |deck| deck.invoke_toggle());
                stage.choose("show")
            },
            |stage| {
                let index = view(stage, |view| view.get_cursor_index());
                view(stage, |view| view.get_inspector_id()) == stage.kept.borrow()[0].as_str()
                    && stage.row(index.max(0) as usize).id == stage.kept.borrow()[0].as_str()
                    && view(stage, |view| view.get_query()).is_empty()
            },
        ),
    ]
}

fn on_rows() -> Vec<Step> {
    vec![
        step(
            "two selected rows, and the pointer on another",
            |stage| {
                stage.command("panel:dismiss");
                stage.ui().invoke_focus_table();
                view(stage, |view| {
                    view.invoke_select(1, false, false);
                    view.invoke_select(2, true, false);
                });
                stage.point(stage.at(&stage.track(4), (0.2, 0.5))?)
            },
            |stage| selected(stage) == [1, 2],
        ),
        step(
            "its queue button takes that row alone, and a double click plays nothing",
            |stage| {
                let button = format!("Queue {}", stage.row(4).title);
                stage.click(&button)?;
                stage.click(&button)
            },
            |stage| {
                queued(stage) == [stage.row(4).id.as_str()]
                    && selected(stage) == [1, 2]
                    && !deck(stage, |deck| deck.get_playing())
                    && deck(stage, |deck| deck.get_track_id()) != stage.row(4).id
            },
        ),
        step(
            "its other button opens the menu of that row",
            |stage| stage.click(&format!("Menu of {}", stage.row(4).title)),
            |stage| {
                view(stage, |view| view.get_menu_open())
                    && view(stage, |view| view.get_menu_title()) == stage.row(4).title
                    && selected(stage) == [4]
            },
        ),
        step(
            "Escape goes back to the row",
            |stage| stage.press(&[], Key::Escape),
            |stage| !view(stage, |view| view.get_menu_open()) && on_row(stage),
        ),
        step(
            "U queues the selection",
            |stage| {
                deck(stage, |deck| deck.invoke_clear_queue());
                view(stage, |view| {
                    view.invoke_select(1, false, false);
                    view.invoke_select(2, true, false);
                });
                stage.letter(&[], "u")
            },
            |stage| queued(stage) == [stage.row(1).id.as_str(), stage.row(2).id.as_str()],
        ),
        step(
            "P adds to a playlist",
            |stage| {
                view(stage, |view| view.invoke_select(3, false, false));
                stage.letter(&[], "p")
            },
            |stage| view(stage, |view| view.get_form_title()) == "Add to playlist",
        ),
        step(
            "Escape leaves the form",
            |stage| stage.press(&[], Key::Escape),
            |stage| view(stage, |view| view.get_form_title()).is_empty() && on_row(stage),
        ),
        step(
            "S finds matches",
            |stage| stage.letter(&[], "s"),
            |stage| {
                stage.ui().global::<Suggest>().get_shown()
                    && matches_for(stage, &stage.row(3).title)
            },
        ),
        step(
            "R goes to the rating in Track details",
            |stage| stage.letter(&[], "r"),
            |stage| {
                view(stage, |view| view.get_inspector_id()) == stage.row(3).id
                    && voice(&stage.ui()).label.starts_with("Rate ")
            },
        ),
        step(
            "Escape gives the keyboard back to the table",
            |stage| stage.press(&[], Key::Escape),
            |stage| !view(stage, |view| view.get_inspector_open()) && on_row(stage),
        ),
        step(
            "E goes to the energy",
            |stage| stage.letter(&[], "e"),
            |stage| {
                let now = voice(&stage.ui());
                now.role == "slider" && (now.label.starts_with("Energy") || now.label == "Estimated energy")
            },
        ),
        step(
            "Escape gives it back again",
            |stage| stage.press(&[], Key::Escape),
            |stage| !view(stage, |view| view.get_inspector_open()) && on_row(stage),
        ),
        step(
            "the search field",
            |stage| {
                stage.command("panel:dismiss");
                stage.press(SHIFT, Key::F6)
            },
            |stage| voice(&stage.ui()).role == "text-input",
        ),
        step(
            "typing there does none of it",
            |stage| {
                for letter in ["u", "p", "s", "r", "e"] {
                    stage.letter(&[], letter)?;
                }
                Ok(())
            },
            |stage| {
                view(stage, |view| view.get_query()) == "upsre"
                    && queued(stage).len() == 2
                    && view(stage, |view| view.get_form_title()).is_empty()
                    && !view(stage, |view| view.get_inspector_open())
                    && voice(&stage.ui()).role == "text-input"
            },
        ),
        step(
            "the end",
            |stage| {
                stage.press(&[], Key::Escape)?;
                deck(stage, |deck| deck.invoke_clear_queue());
                stage.command("clear-selection");
                Ok(())
            },
            |stage| view(stage, |view| view.get_query()).is_empty() && queued(stage).is_empty(),
        ),
    ]
}
