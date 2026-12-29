//! Vibes in the smoke test: real pointer and key events, checked against the library and against
//! what VoiceOver reads. The sounds and the download are made up, see `Vibes::rehearsal`.

use anyhow::{Context as _, Result, ensure};
use serde_json::{Map, json};
use slint::{
    ComponentHandle, Model,
    platform::{Key, WindowEvent},
};

use super::super::{
    Vibes, Workflows,
    focus::{find, voice},
    workspace::AnalysisFailure,
};
use super::set_steps::{SHIFT, Stage, Step, step};
use super::{Workspace, array, string};

/// Enough of them to compare genres with.
const LABELLED: usize = 32;
const NIGHT: [i8; 7] = [-4, 3, 2, -3, -3, 1, 0];
const DAY: [i8; 7] = [4, -3, -2, 3, 3, -1, 0];
const WITHOUT: [&str; 3] = ["Vibe Open 1", "Vibe Open 2", "Vibe Open 3"];

fn night(index: usize) -> String {
    format!("Vibe Night {index:02}")
}

fn make_library(stage: &Stage) -> Result<()> {
    stage.controller.vibes().rehearsal.set(true);
    let state = stage.backend.run("state", json!({}))?;
    let demo = array(&state["tracks"])
        .iter()
        .find(|track| track["missing"] != true);
    let demo = std::path::PathBuf::from(string(demo.context("No demo tracks.")?, "path"));
    let directory = demo.parent().context("No folder.")?.join("vibes");
    std::fs::create_dir_all(&directory)?;
    let labelled = (0..LABELLED).map(|index| match index % 2 {
        0 => (night(index), "Techno"),
        _ => (format!("Vibe Day {index:02}"), "Disco"),
    });
    let mut tracks = Vec::new();
    for (title, genre) in labelled.chain(WITHOUT.map(|title| (title.to_owned(), ""))) {
        let path = directory.join(format!("{title}.wav"));
        std::fs::copy(&demo, &path)?;
        let artist = format!("Artist of {title}");
        tracks.push(json!({"path": path, "title": title, "artist": artist, "genre": genre, "duration": 300.0}));
    }
    stage.backend.run(
        "importLibraryData",
        json!({"tracks": tracks, "playlists": []}),
    )?;
    stage.command("clear-filters");
    stage.controller.refresh();
    Ok(())
}

/// Gives the tracks sounds that belong together, and the demo tracks some in between.
fn make_sounds(stage: &Stage) -> Result<()> {
    let mut sounds = Map::new();
    let tracks = stage.controller.state().borrow().catalog.tracks.clone();
    for (index, track) in tracks.iter().enumerate() {
        let title = string(track, "title");
        let mut sound = match title {
            _ if title.starts_with("Vibe Night") || title.starts_with("Vibe Open") => NIGHT,
            _ if title.starts_with("Vibe Day") => DAY,
            _ => [0, 0, 0, 5, 0, 5, 5],
        };
        // No two tracks are quite the same.
        sound[6] = (index % 3) as i8 - 1;
        sounds.insert(string(track, "id").to_owned(), json!(sound));
    }
    let ids: Vec<_> = sounds.keys().cloned().collect();
    let payload = json!({"ids": ids, "again": true, "sounds": sounds});
    let result = stage.backend.run("rehearseVibes", payload)?;
    let heard = array(&result["results"])
        .iter()
        .filter(|one| one["status"] == "analyzed");
    ensure!(
        heard.count() > LABELLED,
        "Not every track was analyzed: {result}"
    );
    stage.controller.refresh();
    Ok(())
}

fn vibes<T>(stage: &Stage, read: impl FnOnce(&Vibes) -> T) -> T {
    read(&stage.ui().global::<Vibes>())
}

fn view<T>(stage: &Stage, read: impl FnOnce(&Workspace) -> T) -> T {
    read(&stage.ui().global::<Workspace>())
}

fn dialog(stage: &Stage) -> String {
    vibes(stage, |vibes| vibes.get_dialog()).into()
}

fn seen(stage: &Stage, name: &str) -> bool {
    find(&stage.ui(), name).is_some()
}

fn says(stage: &Stage, name: &str) -> bool {
    voice(&stage.ui()).label == name
}

fn scroll_details(stage: &Stage) -> Result<()> {
    let (position, delta_x, delta_y) = (stage.at("Energy, not set", (0.5, 0.5))?, 0.0, -300.0);
    stage.event(WindowEvent::PointerScrolled {
        position,
        delta_x,
        delta_y,
    })
}

fn idle(stage: &Stage) -> bool {
    view(stage, |view| {
        !view.get_busy() && !view.get_manual_analysis()
    })
}

fn row(stage: &Stage, title: &str) -> Option<i32> {
    let rows = view(stage, |view| view.get_tracks());
    rows.iter()
        .position(|row| row.title == title)
        .map(|index| index as i32)
}

fn select(stage: &Stage, titles: &[String]) -> Result<()> {
    for (index, title) in titles.iter().enumerate() {
        let row = row(stage, title).with_context(|| format!("“{title}” is not in the table."))?;
        view(stage, |view| view.invoke_select(row, false, index > 0));
    }
    Ok(())
}

fn genre(stage: &Stage, title: &str) -> String {
    let state = stage.backend.run("state", json!({})).unwrap_or_default();
    let track = array(&state["tracks"])
        .iter()
        .find(|track| track["title"] == title);
    track.map_or(String::new(), |track| string(track, "genre").to_owned())
}

fn own_vibes(stage: &Stage) -> usize {
    let answer = stage
        .backend
        .run("customVibes", json!({}))
        .unwrap_or_default();
    array(&answer["vibes"]).len()
}

/// The page in Settings: its rows, each with its text and its buttons.
fn page(stage: &Stage, title: &str, button: &str) -> Option<(i32, i32)> {
    let ui = stage.ui();
    let pages = ui.global::<Workflows>();
    if pages.get_busy() {
        return None;
    }
    let rows = pages.get_rows();
    let at = rows.iter().position(|row| row.title == title)?;
    let buttons = rows.row_data(at)?.extra_actions;
    let button = buttons.iter().position(|label| label == button)?;
    Some((at as i32, button as i32))
}

fn press_on_page(stage: &Stage, title: &str, button: &str) -> Result<()> {
    let (row, button) =
        page(stage, title, button).with_context(|| format!("No “{button}” for “{title}”."))?;
    stage
        .ui()
        .global::<Workflows>()
        .invoke_act_extra(row, button);
    Ok(())
}

pub(super) fn steps() -> Vec<Step> {
    let mut steps = analysis();
    steps.extend(filter());
    steps.extend(making());
    steps.extend(settings());
    steps.extend(genres());
    steps
}

fn analysis() -> Vec<Step> {
    vec![
        step("a library without vibes", make_library, |stage| {
            row(stage, WITHOUT[2]).is_some()
        }),
        step(
            "Track details of a track that is not analyzed",
            |stage| {
                select(stage, &[night(0)])?;
                stage.command("inspect");
                Ok(())
            },
            |stage| {
                // Under what is in view of a low window.
                let ui = stage.ui();
                let bottom = ui.window().size().to_logical(ui.window().scale_factor()).height - 60.0;
                if !find(&ui, "Not analyzed yet").is_some_and(|(_, [_, top, ..])| top < bottom) {
                    let _ = scroll_details(stage);
                }
                seen(stage, "Not analyzed yet") && !vibes(stage, |vibes| vibes.get_known())
            },
        ),
        step(
            "the filter offers the analysis while there is none",
            |stage| {
                stage.command("vibe-filter");
                Ok(())
            },
            |stage| {
                seen(stage, "Filter by vibe")
                    && !vibes(stage, |vibes| vibes.get_any_known())
                    && says(stage, "Analyze vibe…")
            },
        ),
        step(
            "Escape closes it",
            |stage| stage.press(&[], Key::Escape),
            |stage| !vibes(stage, |vibes| vibes.get_menu_open()),
        ),
        step(
            "without the model it is offered first",
            |stage| {
                select(stage, &[night(0), night(2)])?;
                stage.command("analyze-vibe");
                Ok(())
            },
            |stage| {
                dialog(stage) == "model"
                    && vibes(stage, |vibes| vibes.get_purpose()) == "Then it analyzes 2 tracks."
                    && voice(&stage.ui()).inside("Vibe model")
            },
        ),
        step(
            "nothing was fetched before the button",
            |stage| {
                stage.picture("OPENLIB_SMOKE_VIBE_MODEL_SCREENSHOT")?;
                stage.click("Download and analyze")
            },
            |stage| vibes(stage, |vibes| vibes.get_downloading()) && seen(stage, "Cancel download"),
        ),
        step(
            "it can be cancelled",
            |stage| stage.click("Cancel download"),
            |stage| {
                !vibes(stage, |vibes| vibes.get_downloading())
                    && stage.notice() == "Download cancelled"
                    && seen(stage, "Download and analyze")
            },
        ),
        step(
            "a closed sheet leaves the download running",
            |stage| {
                stage.click("Download and analyze")?;
                stage.press(&[], Key::Escape)
            },
            |stage| {
                dialog(stage).is_empty()
                    && vibes(stage, |vibes| vibes.get_downloading())
                    && view(stage, |view| view.get_activity_running())
            },
        ),
        step(
            "and the analysis follows by itself",
            |_| Ok(()),
            |stage| {
                idle(stage)
                    && stage.notice() == "Vibe analyzed for 2 tracks"
                    && vibes(stage, |vibes| vibes.get_known())
            },
        ),
        step(
            "the lines are one stop, and the arrows read them",
            |stage| {
                let line = vibes(stage, |vibes| vibes.get_lines())
                    .row_data(0)
                    .context("No lines.")?;
                stage.keep(vec![line.spoken.into()]);
                stage.click(&stage.kept.borrow()[0])?;
                stage.press(&[], Key::End)?;
                stage.press(&[], Key::Home)
            },
            |stage| says(stage, &stage.kept.borrow()[0]),
        ),
        step(
            "the form offers what there is",
            |stage| {
                stage.picture("OPENLIB_SMOKE_VIBE_DETAILS_SCREENSHOT")?;
                select(stage, &[night(0), night(4)])?;
                stage.command("analyze-vibe");
                Ok(())
            },
            |stage| {
                view(stage, |view| view.get_form_title()) == "Analyze vibe"
                    && view(stage, |view| view.get_form_fields())
                        .row_data(0)
                        .is_some_and(|field| {
                            field.options.row_count() == 3
                                && field.value == "Selected without a vibe (1)"
                        })
            },
        ),
        step(
            "all others can be stopped",
            |stage| {
                view(stage, |view| view.invoke_cancel_form());
                stage.command("analyze-vibe-all");
                view(stage, |view| view.invoke_submit_form());
                stage.command("stop-analysis");
                Ok(())
            },
            |stage| idle(stage) && stage.notice().starts_with("Stopped. Vibe analyzed for "),
        ),
        step(
            "a track that failed can be tried again",
            |stage| {
                let row = row(stage, &night(6)).context("Not in the table.")?;
                let id = view(stage, |view| view.get_tracks())
                    .row_data(row as usize)
                    .unwrap_or_default()
                    .id;
                stage.controller.state().borrow_mut().analysis_failures = vec![AnalysisFailure {
                    id: id.into(),
                    label: "Vibe Night 06 · Vibe: silent".into(),
                    reanalyze: Vec::new(),
                    missing_key: false,
                    phrases: false,
                    energy: false,
                    vibe: true,
                }];
                stage.command("retry-analysis");
                Ok(())
            },
            |stage| {
                idle(stage)
                    && stage.notice() == "Vibe analyzed for 1 track"
                    && stage
                        .controller
                        .state()
                        .borrow()
                        .analysis_failures
                        .is_empty()
            },
        ),
    ]
}

fn filter() -> Vec<Step> {
    vec![
        step("sounds that belong together", make_sounds, |stage| {
            let rows = view(stage, |view| view.get_tracks());
            rows.iter()
                .any(|row| row.title == night(0) && row.vibe == "Dark, driving, hard, electronic")
        }),
        step(
            "the filter takes a click",
            |stage| {
                stage.command("panel:hide");
                stage.command("vibe-filter");
                Ok(())
            },
            |stage| voice(&stage.ui()).inside("Vibes a track must have"),
        ),
        step(
            "Dark",
            |stage| stage.click("Dark"),
            |stage| {
                vibes(stage, |vibes| vibes.get_chosen()) == "Dark"
                    && row(stage, "Vibe Day 01").is_none()
            },
        ),
        step(
            "and keys: driving below it",
            |stage| {
                stage.press(&[], Key::DownArrow)?;
                stage.press(&[], Key::RightArrow)?;
                stage.letter(&[], " ")
            },
            |stage| {
                vibes(stage, |vibes| vibes.get_chosen()) == "Dark, driving"
                    && view(stage, |view| view.get_active_filter_count()) == 1
                    && row(stage, &night(0)).is_some()
            },
        ),
        step(
            "the other side of a pair replaces it",
            |stage| {
                stage.picture("OPENLIB_SMOKE_VIBE_FILTER_SCREENSHOT")?;
                stage.click("Bright")
            },
            |stage| {
                vibes(stage, |vibes| vibes.get_chosen()) == "Bright, driving"
                    && row(stage, &night(0)).is_none()
            },
        ),
        step(
            "Clear shows every track",
            |stage| stage.click("Clear vibes"),
            |stage| {
                vibes(stage, |vibes| vibes.get_chosen().is_empty())
                    && row(stage, "Vibe Day 01").is_some()
            },
        ),
        step(
            "Escape leaves the menu, and the table sorts by the words",
            |stage| {
                stage.press(&[], Key::Escape)?;
                view(stage, |view| view.invoke_sort("vibes".into()));
                Ok(())
            },
            |stage| {
                let rows = view(stage, |view| view.get_tracks());
                let words: Vec<_> = rows.iter().map(|row| row.vibe.to_lowercase()).collect();
                !vibes(stage, |vibes| vibes.get_menu_open())
                    && words.is_sorted()
                    && !words[0].is_empty()
            },
        ),
        step(
            "it becomes a rule of a smart playlist",
            |stage| {
                view(stage, |view| view.invoke_sort("title".into()));
                vibes(stage, |vibes| vibes.invoke_toggle("driving".into()));
                stage.command("smart-from-filter");
                Ok(())
            },
            |stage| {
                let fields = view(stage, |view| view.get_form_fields());
                let values: Vec<_> = fields.iter().skip(5).map(|field| field.value).collect();
                values == ["Vibe", "Is", "Driving"]
            },
        ),
        step(
            "and the filter goes",
            |stage| {
                view(stage, |view| view.invoke_cancel_form());
                stage.command("clear-filters");
                Ok(())
            },
            |stage| vibes(stage, |vibes| vibes.get_chosen().is_empty()),
        ),
    ]
}

fn making() -> Vec<Step> {
    vec![
        step(
            "a vibe from the selection",
            |stage| {
                select(stage, &[night(0), night(2), night(4), "Vibe Day 01".into()])?;
                stage.command("new-vibe-selection");
                Ok(())
            },
            |stage| {
                dialog(stage) == "maker"
                    && vibes(stage, |vibes| vibes.get_examples()).row_count() == 4
                    && vibes(stage, |vibes| vibes.get_having_hint().is_empty())
                    && voice(&stage.ui()).inside("New vibe")
            },
        ),
        step(
            "Delete takes an example out",
            |stage| {
                stage.press(&[], Key::Tab)?;
                stage.press(&[], Key::Tab)?;
                // Sorted by title, the one that does not belong is the first.
                stage.press(&[], Key::Delete)
            },
            |stage| {
                vibes(stage, |vibes| vibes.get_examples()).row_count() == 3
                    && vibes(stage, |vibes| vibes.get_maker_note()) == "Give it a name to save it."
                    && vibes(stage, |vibes| vibes.get_having_title()).starts_with("16 more tracks")
            },
        ),
        step(
            "a search adds one",
            |stage| {
                stage.press(SHIFT, Key::Tab)?;
                for letter in ["n", "i", "g", "h", "t", " ", "0", "6"] {
                    stage.letter(&[], letter)?;
                }
                stage.press(&[], Key::Return)
            },
            |stage| {
                vibes(stage, |vibes| vibes.get_examples()).row_count() == 4
                    && vibes(stage, |vibes| vibes.get_search().is_empty())
            },
        ),
        step(
            "a click beside it loses nothing",
            |stage| {
                stage.press(SHIFT, Key::Tab)?;
                for letter in ["W", "a", "r", "e"] {
                    stage.letter(&[], letter)?;
                }
                stage.click_at(slint::LogicalPosition::new(4.0, 300.0))
            },
            |stage| {
                dialog(stage) == "maker"
                    && vibes(stage, |vibes| {
                        vibes.get_maker_ready() && vibes.get_name() == "Ware"
                    })
            },
        ),
        step(
            "Save says how many tracks have it",
            |stage| {
                stage.picture("OPENLIB_SMOKE_VIBE_MAKER_SCREENSHOT")?;
                stage.click("Save vibe")
            },
            |stage| {
                dialog(stage).is_empty()
                    && stage
                        .notice()
                        .starts_with("“Ware” saved. 19 tracks have it")
                    && vibes(stage, |vibes| vibes.get_yours()).row_count() == 1
            },
        ),
        step(
            "it is in the filter, the table and the details",
            |stage| {
                select(stage, &[night(0)])?;
                stage.command("inspect");
                vibes(stage, |vibes| {
                    let id = vibes.get_yours().row_data(0).unwrap_or_default().id;
                    vibes.invoke_toggle(id);
                });
                Ok(())
            },
            |stage| {
                view(stage, |view| view.get_tracks()).row_count() == 19
                    && view(stage, |view| view.get_tracks())
                        .iter()
                        .all(|row| row.vibe.ends_with("Ware"))
                    && vibes(stage, |vibes| vibes.get_own()) == "Ware"
            },
        ),
    ]
}

fn settings() -> Vec<Step> {
    vec![
        step(
            "the page in Settings",
            |stage| {
                stage.command("workflow:vibes");
                Ok(())
            },
            |stage| {
                page(stage, "Ware", "Delete…").is_some()
                    && page(stage, "Model", "Remove download").is_some()
            },
        ),
        step(
            "a fit is shown before it is made",
            |stage| {
                stage.picture("OPENLIB_SMOKE_VIBE_SETTINGS_SCREENSHOT")?;
                press_on_page(stage, "Fit to your library", "Fit…")
            },
            |stage| {
                let ui = stage.ui();
                let pages = ui.global::<Workflows>();
                !pages.get_busy()
                    && pages.get_title() == "Fit to your library"
                    && pages.get_can_go_back()
            },
        ),
        step(
            "Delete asks",
            |stage| {
                stage.picture("OPENLIB_SMOKE_VIBE_FIT_SCREENSHOT")?;
                stage.ui().global::<Workflows>().invoke_back();
                press_on_page(stage, "Ware", "Delete…")
            },
            |stage| {
                let pages = stage.ui().global::<Workflows>().get_title();
                pages == "Delete “Ware”?" && own_vibes(stage) == 1
            },
        ),
        step(
            "and the filter lets go of it",
            |stage| {
                stage.ui().global::<Workflows>().invoke_execute(0);
                Ok(())
            },
            |stage| {
                own_vibes(stage) == 0
                    && vibes(stage, |vibes| {
                        vibes.get_chosen().is_empty() && vibes.get_yours().row_count() == 0
                    })
                    && page(stage, "Vibes of your own", "New from examples…").is_some()
            },
        ),
        step(
            "the download can be removed",
            |stage| press_on_page(stage, "Model", "Remove download"),
            |stage| {
                page(stage, "Model", "Download").is_some()
                    && stage.notice().starts_with("Download removed.")
            },
        ),
    ]
}

fn genres() -> Vec<Step> {
    vec![
        step(
            "genres for the tracks without one",
            |stage| {
                stage.command("leave-tools");
                stage.command("suggest-genres");
                Ok(())
            },
            |stage| {
                let rows = vibes(stage, |vibes| vibes.get_genres());
                let open = |title: &str| {
                    rows.iter()
                        .any(|row| row.title == title && row.genre == "Techno" && row.ticked)
                };
                dialog(stage) == "genres"
                    && WITHOUT.iter().all(|title| open(title))
                    && voice(&stage.ui()).inside("Suggest genres")
            },
        ),
        step(
            "Return leaves one out",
            |stage| {
                stage.picture("OPENLIB_SMOKE_VIBE_GENRES_SCREENSHOT")?;
                let count = vibes(stage, |vibes| vibes.get_genres()).row_count();
                stage.keep(vec![count.to_string()]);
                stage.press(&[], Key::DownArrow)?;
                stage.press(&[], Key::Return)
            },
            |stage| {
                let rows = vibes(stage, |vibes| vibes.get_genres());
                rows.row_data(1).is_some_and(|row| !row.ticked)
                    && rows.iter().filter(|row| !row.ticked).count() == 1
            },
        ),
        step(
            "nothing is written before the button",
            |stage| {
                ensure!(
                    genre(stage, WITHOUT[0]).is_empty(),
                    "A genre was written already."
                );
                stage.click(&vibes(stage, |vibes| vibes.get_genres_submit()))
            },
            |stage| {
                let set = WITHOUT
                    .iter()
                    .filter(|title| genre(stage, title) == "Techno")
                    .count();
                dialog(stage).is_empty() && set >= 2 && stage.notice().starts_with("Genre set on ")
            },
        ),
        step(
            "one step takes them back",
            |stage| {
                stage.command("undo");
                Ok(())
            },
            |stage| WITHOUT.iter().all(|title| genre(stage, title).is_empty()),
        ),
    ]
}
