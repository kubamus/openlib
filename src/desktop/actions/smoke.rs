use super::super::IncomingReview;
use super::{Controller, Deck, MainWindow, SpectrogramState, Workflows, Workspace};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use slint::ComponentHandle;

pub(in crate::desktop) fn run_smoke(
    controller: &Controller,
    ui: &MainWindow,
    backend: openlib::Backend,
) -> Result<()> {
    use slint::{Model, Timer, TimerMode};
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        time::{Duration, Instant},
    };

    if let Some(width) = std::env::var("OPENLIB_SMOKE_WIDTH")
        .ok()
        .and_then(|value| value.parse::<f32>().ok())
    {
        ui.window().set_size(slint::LogicalSize::new(width, 720.0));
    }
    let result = Rc::new(RefCell::new(None));
    let timer = Timer::default();
    let weak = ui.as_weak();
    let phase = Cell::new(0);
    let started = Instant::now();
    let target = RefCell::new(String::new());
    let review_target = RefCell::new(String::new());
    let review_playlist = RefCell::new(String::new());
    let controller = controller.clone();
    controller.state().borrow_mut().analysis_paused = true;
    let outcome = result.clone();
    timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        if outcome.borrow().is_some() {
            return;
        }
        let run = || -> Result<bool> {
            ensure!(
                started.elapsed() < Duration::from_secs(60),
                "Native smoke test timed out at step {}.",
                phase.get()
            );
            let ui = weak.upgrade().context("OpenLib window disappeared.")?;
            let view = ui.global::<Workspace>();
            let deck = ui.global::<Deck>();
            let workflows = ui.global::<Workflows>();
            match phase.get() {
                0 if view.get_ready() => {
                    ensure!(
                        view.get_tracks().row_count() == 0,
                        "Smoke catalog must start empty."
                    );
                    view.invoke_command("demo".into());
                    phase.set(1);
                }
                1 if view.get_tracks().row_count() >= 10 => {
                    let tracks = view.get_tracks();
                    let first = tracks.row_data(0).context("Demo track not rendered.")?;
                    target.replace(first.id.to_string());
                    view.set_query(first.title.clone());
                    view.invoke_search(first.title);
                    ensure!(
                        view.get_tracks().row_count() == 1,
                        "Search did not narrow the catalog."
                    );
                    view.invoke_select(0, false, false);
                    view.invoke_command("inspect".into());
                    ensure!(
                        view.get_inspector_id() == first.id,
                        "Inspector did not follow selection."
                    );
                    view.invoke_command("set-session".into());
                    view.invoke_play(0);
                    controller.run_action(
                        "analyzeTrack",
                        json!({"id":first.id.as_str(), "background":true}),
                        {
                            let refresh = controller.refresh_callback();
                            move |result| {
                                if result.is_ok() {
                                    refresh();
                                }
                            }
                        },
                    );
                    phase.set(2);
                }
                2 if deck.get_playing() && deck.get_position() > 0.02 => {
                    ensure!(
                        deck.get_track_id() == target.borrow().as_str(),
                        "Wrong track loaded."
                    );
                    ensure!(deck.get_duration() > 5.0, "Demo audio has no duration.");
                    deck.invoke_toggle();
                    deck.invoke_seek_to(0.5);
                    ensure!(
                        (deck.get_position() - deck.get_duration() / 2.0).abs() < 0.5,
                        "Native seek did not reach the midpoint."
                    );
                    view.invoke_edit_field(8, "Verified in native smoke test".into());
                    view.invoke_command("save-metadata".into());
                    phase.set(3);
                }
                3 if !view.get_inspector_dirty()
                    && !view.get_busy()
                    && deck.get_peaks().row_count() > 0 =>
                {
                    let track = backend.run("getTrack", json!({"id": target.borrow().as_str()}))?;
                    ensure!(
                        track["comment"] == "Verified in native smoke test",
                        "Metadata was not saved."
                    );
                    view.invoke_command("clear-filters".into());
                    if let Some(path) = std::env::var_os("OPENLIB_SMOKE_SCREENSHOT") {
                        let pixels = ui.window().take_snapshot()?;
                        image::save_buffer(
                            path,
                            pixels.as_bytes(),
                            pixels.width(),
                            pixels.height(),
                            image::ColorType::Rgba8,
                        )?;
                    }
                    ensure!(
                        (0..600).step_by(4).any(|y| ui
                            .invoke_file_drop_destination(80.0, y as f32)
                            .starts_with("playlist:")),
                        "The sidebar did not expose a manual playlist as a file-drop target."
                    );
                    crate::desktop::table::smoke_layout(&ui)?;
                    ensure!(
                        view.get_session_count() == 1,
                        "Set session did not capture the played track."
                    );
                    view.invoke_command("commands".into());
                    view.set_command_query("new playlist".into());
                    view.invoke_filter_commands("new playlist".into());
                    ensure!(
                        view.get_commands().row_count() == 1,
                        "Command search did not return New playlist."
                    );
                    view.invoke_choose_command(0);
                    ensure!(
                        view.get_form_title() == "New playlist",
                        "New playlist command did not open the editor."
                    );
                    view.invoke_change_form(0, "Smoke test playlist".into());
                    view.invoke_submit_form();
                    phase.set(4);
                }
                4 if view.get_heading() == "Smoke test playlist" => {
                    ensure!(
                        view.get_tracks().row_count() == 1,
                        "New playlist did not retain the selected track."
                    );
                    let playlist = view.get_view();
                    let transfer = view.invoke_transfer_for_track(
                        target.borrow().as_str().into(),
                        view.get_selection_revision(),
                    );
                    ensure!(
                        view.invoke_can_drop_on_playlist(transfer.clone()),
                        "Playlist did not accept the selected track."
                    );
                    view.invoke_drop_on_playlist(playlist, transfer);
                    phase.set(5);
                }
                5 if !view.get_busy() => {
                    workflows.invoke_show("export".into());
                    phase.set(6);
                }
                6 if workflows.get_open() && !workflows.get_busy() => {
                    workflows.invoke_execute(0);
                    phase.set(7);
                }
                7 if !workflows.get_busy() => {
                    ensure!(
                        workflows.get_title() == "Export Rekordbox XML" && !workflows.get_failed(),
                        "Export preview failed. {}",
                        workflows.get_status()
                    );
                    ensure!(
                        backend
                            .run("playHistory", json!({}))?
                            .as_array()
                            .is_some_and(|history| !history.is_empty()),
                        "Playback history was not recorded."
                    );
                    workflows.invoke_close();
                    view.invoke_command("set-session".into());
                    ensure!(
                        view.get_form_title() == "Save set session",
                        "Set session editor did not open."
                    );
                    view.invoke_change_form(0, "Smoke recorded set".into());
                    view.invoke_submit_form();
                    phase.set(8);
                }
                8 if view.get_heading() == "Smoke recorded set" => {
                    ensure!(
                        view.get_tracks().row_count() == 1 && view.get_session_count() == -1,
                        "Set session did not create its playlist."
                    );
                    view.invoke_command("compare".into());
                    view.invoke_change_form(2, "All tracks".into());
                    view.invoke_change_form(3, "Smoke merged set".into());
                    view.invoke_submit_form();
                    phase.set(9);
                }
                9 if view.get_heading() == "Smoke merged set" => {
                    ensure!(
                        view.get_tracks().row_count() > 1,
                        "Playlist merge did not include both playlists."
                    );
                    view.invoke_command("sort-playlist".into());
                    view.invoke_change_form(0, "Title".into());
                    view.invoke_change_form(1, "Descending".into());
                    view.invoke_submit_form();
                    phase.set(10);
                }
                10 if !view.get_busy() && view.get_form_title().is_empty() => {
                    let tracks = view.get_tracks();
                    let first = tracks
                        .row_data(0)
                        .context("Sorted playlist missing a first track.")?;
                    let last = tracks
                        .row_data(tracks.row_count() - 1)
                        .context("Sorted playlist missing its last track.")?;
                    if super::fold(first.title.as_str()) <= super::fold(last.title.as_str()) {
                        return Ok(false);
                    }
                    view.invoke_navigate("library".into());
                    view.invoke_select(0, false, false);
                    view.invoke_command("tag-selection".into());
                    view.invoke_change_form(0, "Readiness check".into());
                    view.invoke_submit_form();
                    phase.set(11);
                }
                11 if !view.get_busy() && view.get_form_title().is_empty() => {
                    let track = backend.run("getTrack", json!({"id": target.borrow().as_str()}))?;
                    ensure!(
                        track["tags"]
                            .as_array()
                            .is_some_and(|tags| tags.iter().any(|tag| tag == "Readiness check")),
                        "Bulk tag edit did not save its addition."
                    );
                    workflows.invoke_show("cues".into());
                    phase.set(12);
                }
                12 if workflows.get_open() && !workflows.get_busy() => {
                    let original = workflows.get_markers().row_count();
                    ensure!(original > 0, "Cue template editor opened without markers.");
                    workflows.invoke_add_marker();
                    ensure!(
                        workflows.get_markers().row_count() == original + 1,
                        "Cue template could not add a marker."
                    );
                    workflows.invoke_remove_marker(original as i32);
                    ensure!(
                        workflows.get_markers().row_count() == original,
                        "Cue template could not remove a marker."
                    );
                    workflows.invoke_close();
                    deck.set_preparation_open(true);
                    deck.invoke_request_detail(0.0, 12.0, true);
                    phase.set(13);
                }
                13 => {
                    if let Some(path) = std::env::var_os("OPENLIB_SMOKE_PRECISION_SCREENSHOT") {
                        let pixels = ui.window().take_snapshot()?;
                        image::save_buffer(
                            path,
                            pixels.as_bytes(),
                            pixels.width(),
                            pixels.height(),
                            image::ColorType::Rgba8,
                        )?;
                    }
                    deck.set_preparation_open(false);
                    // Verify quick-filter prep reset ("Any prep status") clears active filters
                    view.invoke_set_quick_filter("prep".into(), "Has cues".into());
                    ensure!(view.get_filters_active(), "Prep filter did not activate.");
                    view.invoke_set_quick_filter("prep".into(), "Any prep status".into());
                    ensure!(
                        !view.get_filters_active(),
                        "Resetting prep filter to 'Any prep status' left filters active."
                    );
                    // Verify anchored menu opens and closes cleanly (not command palette modal)
                    view.invoke_command("import-options".into());
                    ensure!(
                        view.get_menu_open() && view.get_menu_items().row_count() >= 4,
                        "Import options anchored menu did not open."
                    );
                    view.invoke_close_menu();
                    ensure!(!view.get_menu_open(), "Anchored menu did not close.");
                    // Verify deck mute/unmute round-trip
                    let prev_vol = deck.get_volume();
                    deck.invoke_toggle_mute();
                    ensure!(deck.get_volume() <= 0.001, "Deck did not mute.");
                    deck.invoke_toggle_mute();
                    ensure!(
                        (deck.get_volume() - prev_vol).abs() < 0.05,
                        "Deck did not restore previous volume after unmute."
                    );
                    // Verify workflow aliases open the actual target screens (not Library tools fallback)
                    view.invoke_command("workflow:mixable".into());
                    phase.set(14);
                }
                14 if workflows.get_open() && !workflows.get_busy() => {
                    ensure!(
                        workflows.get_title() == "Find mixable tracks",
                        "workflow:mixable opened '{}' instead of Find mixable tracks.",
                        workflows.get_title()
                    );
                    workflows.invoke_close();
                    view.invoke_command("workflow:file-tags".into());
                    phase.set(15);
                }
                15 if workflows.get_open() && !workflows.get_busy() => {
                    ensure!(
                        workflows.get_title() == "Write audio tags",
                        "workflow:file-tags opened '{}' instead of Write audio tags.",
                        workflows.get_title()
                    );
                    workflows.invoke_close();
                    // Verify inline rating + Inspector setTrackTag assignment with many library tags
                    for tag in [
                        "Booty Shake",
                        "Club Classics",
                        "Disco Polo",
                        "EDM",
                        "Emotional",
                        "Funny",
                        "Group Dance",
                        "Hands Up",
                        "Oldschool Hip-Hop",
                        "Party Rap",
                        "Pogo",
                        "Sexy",
                        "Singalong",
                        "Street Rap",
                        "Summer",
                        "Vixa",
                    ] {
                        let _ = backend.run("createTag", json!({"name": tag}));
                    }
                    view.invoke_select(0, false, false);
                    view.invoke_command("inspect".into());
                    view.invoke_quick_rate(0, 4);
                    view.invoke_change_track_tag("Party Rap".into(), true);
                    phase.set(16);
                }
                16 if !view.get_busy() => {
                    let track = backend.run("getTrack", json!({"id": target.borrow().as_str()}))?;
                    let has_tag = track["tags"]
                        .as_array()
                        .is_some_and(|tags| tags.iter().any(|tag| tag == "Party Rap"));
                    let rated = track["rating"].as_f64() == Some(4.0);
                    if !has_tag
                        || !rated
                        || view.get_inspector_known_tag_rows().row_count() < 3
                        || view.get_inspector_tag_rows().row_count() < 1
                    {
                        return Ok(false);
                    }
                    ensure!(
                        !view.get_notice_error(),
                        "Tagging or rating raised an error toast: {}",
                        view.get_notice()
                    );
                    if let Some(path) = std::env::var_os("OPENLIB_SMOKE_TAGS_SCREENSHOT") {
                        let pixels = ui.window().take_snapshot()?;
                        image::save_buffer(
                            path,
                            pixels.as_bytes(),
                            pixels.width(),
                            pixels.height(),
                            image::ColorType::Rgba8,
                        )?;
                    }
                    // Verify navigation Back / Forward history
                    ensure!(view.get_can_go_back(), "Expected back navigation history.");
                    view.invoke_go_back();
                    ensure!(
                        view.get_can_go_forward(),
                        "Expected forward navigation history."
                    );
                    view.invoke_go_forward();
                    // Verify inspect-playing (⌘J) jumps back to the playing track
                    view.invoke_command("inspect-playing".into());
                    ensure!(
                        view.get_inspector_id() == target.borrow().as_str(),
                        "inspect-playing did not focus playing track."
                    );
                    // Now test Spectrogram modal
                    view.invoke_command("spectrogram".into());
                    phase.set(17);
                }
                17 => {
                    let spec = ui.global::<SpectrogramState>();
                    ensure!(spec.get_open(), "Spectrogram modal did not open.");
                    if !spec.get_loading() {
                        ensure!(
                            spec.get_error().is_empty(),
                            "Spectrogram failed: {}",
                            spec.get_error()
                        );
                        ensure!(
                            spec.get_duration() > 0.0 && spec.get_freq_ticks().row_count() > 0,
                            "Spectrogram did not populate axes and duration."
                        );
                        if let Some(path) = std::env::var_os("OPENLIB_SMOKE_SPECTROGRAM_SCREENSHOT")
                        {
                            let pixels = ui.window().take_snapshot()?;
                            image::save_buffer(
                                path,
                                pixels.as_bytes(),
                                pixels.width(),
                                pixels.height(),
                                image::ColorType::Rgba8,
                            )?;
                        }
                        spec.invoke_close();
                        view.invoke_command("commands".into());
                        ensure!(view.get_command_mode(), "Command palette did not open.");
                        view.invoke_cancel_form();
                        ensure!(
                            !view.get_command_mode(),
                            "Dismissed palette retained command mode."
                        );
                        view.invoke_command("commands".into());
                        ensure!(view.get_command_mode(), "Command palette did not reopen.");
                        view.invoke_cancel_form();

                        view.set_query("smoke view".into());
                        view.invoke_search("smoke view".into());
                        view.invoke_set_quick_filter("prep".into(), "Has cues".into());
                        view.invoke_sort("title".into());
                        let original_layout = controller.table().current_preferences();
                        let mut compact_layout = original_layout.clone();
                        compact_layout["widths"]["title"] = json!(321);
                        compact_layout["density"] = json!("compact");
                        controller.table().replace_preferences(&ui, &compact_layout);
                        view.invoke_command("save-working-view".into());
                        view.invoke_change_form(0, "Smoke saved view".into());
                        view.invoke_submit_form();
                        phase.set(18);
                    }
                }
                18 if !view.get_busy() && view.get_form_title().is_empty() => {
                    let before_apply = backend.run("listWorkingViews", json!({}))?;
                    ensure!(
                        before_apply[0]["name"] == "Smoke saved view",
                        "Saved working view was not persisted."
                    );
                    view.invoke_command("clear-filters".into());
                    view.invoke_sort("bpm".into());
                    let mut layout = controller.table().current_preferences();
                    layout["widths"]["title"] = json!(176);
                    layout["density"] = json!("default");
                    controller.table().replace_preferences(&ui, &layout);

                    view.invoke_command("open-working-view".into());
                    ensure!(
                        view.get_commands().row_count() == 1,
                        "Saved view was not available."
                    );
                    view.invoke_choose_command(0);
                    ensure!(
                        view.get_query() == "smoke view"
                            && view.get_prep_index() == 2
                            && view.get_sort_field() == "title"
                            && ui.global::<super::super::TableLayout>().get_compact()
                            && controller.table().current_preferences()["widths"]["title"] == 321,
                        "Applying the view did not restore search, prep, sort and layout."
                    );
                    let state = backend.run("workspaceState", json!({}))?;
                    let playlist = state["playlists"]
                        .as_array()
                        .and_then(|lists| {
                            lists
                                .iter()
                                .find(|list| list["name"] == "Smoke test playlist")
                        })
                        .and_then(|list| list["id"].as_str())
                        .context("Smoke test playlist is unavailable for Gig Readiness.")?;
                    view.invoke_navigate(format!("playlist:{playlist}").into());
                    view.invoke_command("workflow:gig".into());
                    phase.set(19);
                }
                19 if workflows.get_open() && !workflows.get_busy() => {
                    ensure!(
                        !workflows.get_failed() && workflows.get_actions().row_count() == 1,
                        "Gig Readiness setup failed. {}",
                        workflows.get_status()
                    );
                    workflows.invoke_execute(0);
                    phase.set(20);
                }
                20 if !workflows.get_busy() => {
                    ensure!(
                        workflows.get_title() == "Gig readiness · Smoke test playlist"
                            && workflows.get_status().contains("audio files")
                            && workflows
                                .get_rows()
                                .iter()
                                .any(|row| row.title == "Export coverage · Rekordbox XML"),
                        "Gig Readiness did not check the current playlist with export coverage."
                    );
                    let export_index = workflows
                        .get_actions()
                        .iter()
                        .position(|action| action.label == "Review export")
                        .context("Gig Readiness has no export review action.")?;
                    workflows.invoke_execute(export_index as i32);
                    phase.set(21);
                }
                21 if !workflows.get_busy() => {
                    ensure!(
                        workflows.get_title() == "Export Rekordbox XML"
                            && workflows
                                .get_description()
                                .starts_with("Smoke test playlist"),
                        "Gig Readiness exported the wrong scope. {}",
                        workflows.get_status()
                    );
                    workflows.invoke_close();
                    let library = backend.run("workspaceState", json!({}))?;
                    let incoming: Vec<_> = crate::desktop::workspace::array(&library["tracks"])
                        .iter()
                        .take(2)
                        .map(|track| track["id"].clone())
                        .collect();
                    ensure!(
                        incoming.len() == 2,
                        "Smoke review requires two incoming tracks."
                    );
                    backend.run(
                        "updateTracks",
                        json!({"ids":incoming,"changes":{"incoming":true}}),
                    )?;
                    let playlist = backend.run(
                        "createPlaylist",
                        json!({"name":"Incoming smoke destination"}),
                    )?;
                    review_playlist.replace(
                        playlist["id"]
                            .as_str()
                            .context("No review playlist ID.")?
                            .to_owned(),
                    );
                    view.invoke_command("incoming".into());
                    controller.refresh();
                    phase.set(22);
                }
                22 if view.get_tracks().row_count() == 2 && !view.get_busy() => {
                    let review = ui.global::<IncomingReview>();
                    view.invoke_command("quick-review-incoming".into());
                    ensure!(review.get_open(), "Quick review did not open.");
                    review_target.replace(review.get_track_id().to_string());
                    press_review_key(&ui, "4");
                    ensure!(review.get_rating() == 4, "Keyboard rating was not applied.");
                    review.set_add_tags("Smoke review tag".into());
                    let choices = review.get_playlist_names();
                    let index = (0..choices.row_count())
                        .find(|&index| {
                            choices
                                .row_data(index)
                                .is_some_and(|label| label == "Incoming smoke destination")
                        })
                        .context("Review did not list its manual destination.")?;
                    review.set_playlist_index(index as i32);
                    press_review_key(&ui, slint::platform::Key::Return);
                    phase.set(23);
                }
                23 if !view.get_busy() => {
                    let review = ui.global::<IncomingReview>();
                    ensure!(
                        review.get_error().is_empty(),
                        "Review failed: {}",
                        review.get_error()
                    );
                    ensure!(
                        review.get_open(),
                        "Quick review did not advance to the second track."
                    );
                    ensure!(
                        review.get_track_id() != review_target.borrow().as_str(),
                        "Review did not advance."
                    );
                    ensure!(
                        review.get_last_tags() == "Smoke review tag",
                        "Review did not remember last tags."
                    );
                    let reviewed =
                        backend.run("getTrack", json!({"id": review_target.borrow().as_str()}))?;
                    ensure!(
                        reviewed["incoming"] == false
                            && reviewed["rating"].as_i64() == Some(4)
                            && crate::desktop::workspace::array(&reviewed["tags"])
                                .iter()
                                .any(|tag| tag == "Smoke review tag"),
                        "Review did not save rating, tags and status."
                    );
                    let library = backend.run("workspaceState", json!({}))?;
                    ensure!(
                        crate::desktop::workspace::array(&library["playlists"])
                            .iter()
                            .any(|list| list["id"] == review_playlist.borrow().as_str()
                                && list["trackIds"] == json!([review_target.borrow().as_str()])),
                        "Reviewed track was not added to the playlist."
                    );
                    let deferred = review.get_track_id();
                    press_review_key(&ui, "s");
                    ensure!(!review.get_open(), "Skip did not finish the review.");
                    let deferred = backend.run("getTrack", json!({"id":deferred.as_str()}))?;
                    ensure!(
                        deferred["incoming"] == true,
                        "Skipped track was removed from Incoming."
                    );
                    return Ok(true);
                }
                _ => {}
            }
            Ok(false)
        };
        match run() {
            Ok(false) => {}
            value => {
                *outcome.borrow_mut() = Some(value.map(|_| ()));
                let _ = slint::quit_event_loop();
            }
        }
    });
    ui.run()?;
    timer.stop();
    let result = result
        .borrow_mut()
        .take()
        .context("The native smoke test ended before completion.")?;
    result?;
    println!("Native desktop smoke passed.");
    Ok(())
}

fn press_review_key(ui: &MainWindow, key: impl Into<slint::SharedString>) {
    use slint::platform::WindowEvent;
    let text = key.into();
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}
