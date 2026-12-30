use super::keys::Keys;
use super::energy_steps::EnergySteps;
use super::set_steps::SetSteps;
use super::{Controller, Deck, MainWindow, SpectrogramState, Workflows, Workspace};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use slint::ComponentHandle;

/// The parts of the smoke test, in their order. Each one also runs on its own.
const PARTS: [&str; 12] = [
    "app", "keys", "energy", "sets", "curves", "columns", "plans", "matches", "transitions",
    "vibes", "filters", "actions",
];

/// The parts that were asked for.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::desktop) struct Parts(Vec<&'static str>);

impl Parts {
    /// From names with commas between them, or `all`.
    pub(in crate::desktop) fn parse(names: &str) -> Result<Self> {
        if names == "all" {
            return Ok(Self(PARTS.into()));
        }
        let asked: Vec<_> = names.split(',').map(str::trim).collect();
        for name in &asked {
            ensure!(
                PARTS.contains(name),
                "The smoke test has no part “{name}”. Its parts are {}.",
                PARTS.join(", ")
            );
        }
        let wanted = |part: &&str| asked.contains(part);
        Ok(Self(PARTS.into_iter().filter(wanted).collect()))
    }

    pub(super) fn has(&self, part: &str) -> bool {
        self.0.contains(&part)
    }
}

/// Says how long a part took, so that a slow one shows.
pub(super) fn passed(part: &str, since: std::time::Instant) {
    println!("Smoke: {part} passed in {:.1} s.", since.elapsed().as_secs_f64());
}

/// A curated marker gives the test fixed times regardless of what the local detector finds in
/// the demo's steady groove.
fn save_sections(backend: &openlib::Backend, id: &str, duration: f64) -> Result<()> {
    let edited = json!({"duration":duration,"algorithm":"smoke fixture",
        "sections":[{"start":0.0,"end":2.123,"label":"intro","confidence":0.6},
                    {"start":2.123,"end":duration,"label":"chorus","confidence":0.9}],
        "phrases":[{"start":2.123,"end":duration,"confidence":0.85}],"vocalEvents":[]});
    backend.run("savePhraseMap", json!({"id":id,"map":edited}))?;
    Ok(())
}

pub(in crate::desktop) fn run_smoke(
    controller: &Controller,
    ui: &MainWindow,
    backend: openlib::Backend,
    parts: Parts,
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
    let timer = Rc::new(Timer::default());
    let pace = Rc::downgrade(&timer);
    let keys = RefCell::new(Keys::new());
    let set_steps = RefCell::new(SetSteps::new(controller.clone(), ui, backend.clone(), &parts));
    let energy_steps = RefCell::new(EnergySteps::new(controller.clone(), ui, backend.clone()));
    let weak = ui.as_weak();
    let phase = Cell::new(0);
    let started = Instant::now();
    let since = Cell::new(started);
    let target = RefCell::new(String::new());
    let cues_before_phrase_apply = RefCell::new(Vec::new());
    let phrase_cue_row = Cell::new(0);
    let controller = controller.clone();
    controller.state().borrow_mut().analysis_paused = true;
    let outcome = result.clone();
    timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        if outcome.borrow().is_some() {
            return;
        }
        let run = || -> Result<bool> {
            ensure!(
                started.elapsed() < Duration::from_secs(300),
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
                1 if view.get_tracks().row_count() >= 10 && !parts.has("app") => {
                    // What the app part leaves behind, which the others start from: a compact
                    // table, and an analyzed track with two sections on the deck.
                    crate::desktop::table::smoke_layout(&ui)?;
                    let first = view.get_tracks().row_data(0).context("Demo track not rendered.")?;
                    target.replace(first.id.to_string());
                    view.invoke_play(0);
                    backend.run("analyzeTrack", json!({"id": first.id.as_str()}))?;
                    phase.set(30);
                }
                30 if deck.get_playing() && deck.get_duration() > 5.0 => {
                    deck.invoke_toggle();
                    save_sections(&backend, &target.borrow(), deck.get_duration().into())?;
                    deck.invoke_reload_phrases();
                    phase.set(31);
                }
                31 if !deck.get_phrase_loading() && deck.get_phrase_sections().row_count() == 2 => {
                    if let Some(timer) = pace.upgrade() {
                        timer.set_interval(Duration::from_millis(20));
                    }
                    passed("setup", since.replace(Instant::now()));
                    phase.set(24);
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
                    // A new style redraws the waveform, and the panel previews every style.
                    view.invoke_command("waveform-look".into());
                    ensure!(deck.get_look_open(), "The waveform look did not open.");
                    let drawn = deck.get_overview_played();
                    deck.invoke_set_wave_look(2, true, false);
                    ensure!(
                        deck.get_wave_style() == 2 && deck.get_wave_upright(),
                        "The waveform look did not change."
                    );
                    ensure!(
                        drawn.to_rgba8().context("No waveform.")?.as_bytes()
                            != deck.get_overview_played().to_rgba8().context("No waveform.")?.as_bytes(),
                        "The waveform kept its old look."
                    );
                    deck.invoke_refresh_previews();
                    ensure!(
                        deck.get_style_previews().row_count() == 4 && deck.get_palettes().row_count() == 7,
                        "The waveform look has no previews."
                    );
                    deck.invoke_set_wave_look(0, false, false);
                    deck.set_look_open(false);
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
                        view.get_command_items().row_count() == 1,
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
                    // A new library starts at Rekordbox XML, which has no columns.
                    ensure!(workflows.get_columns().row_count() == 0, "XML offered columns.");
                    workflows.invoke_choose(0, 6);
                    ensure!(
                        workflows.get_columns().row_count() == 26
                            && workflows.get_chosen_columns() == 12
                            && workflows.get_key_chosen()
                            && workflows.get_key_notation() == 0,
                        "CSV did not start with the default columns."
                    );
                    workflows.invoke_toggle_column(6);
                    ensure!(
                        workflows.get_chosen_columns() == 11 && !workflows.get_key_chosen(),
                        "The key column did not switch off."
                    );
                    workflows.invoke_pick_columns("none".into());
                    ensure!(
                        !workflows.get_actions().row_data(0).is_some_and(|review| review.enabled),
                        "A file without columns could be reviewed."
                    );
                    workflows.invoke_pick_columns("all".into());
                    workflows.invoke_choose_key_notation(1);
                    ensure!(
                        workflows.get_chosen_columns() == 26 && workflows.get_key_notation() == 1,
                        "All columns or Camelot could not be chosen."
                    );
                    workflows.invoke_pick_columns("default".into());
                    ensure!(workflows.get_chosen_columns() == 12, "Default did not come back.");
                    workflows.invoke_choose(0, 0);
                    ensure!(workflows.get_columns().row_count() == 0, "Columns stayed for XML.");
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
                    view.invoke_toggle_form_tag("Readiness check".into());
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
                    deck.invoke_toggle_queue();
                    ensure!(deck.get_queue_open(), "The queue did not open.");
                    deck.invoke_toggle_preparation();
                    ensure!(
                        deck.get_preparation_open() && deck.get_queue_open()
                            && deck.get_preparation_tab() == 0 && deck.get_pads().row_count() == 8,
                        "Prepare did not open its Cues tab beside the queue."
                    );
                    phase.set(13);
                }
                13 if deck.get_detail_image().size().width > 0 => {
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
                    deck.set_preparation_tab(1);
                    if let Some(path) = std::env::var_os("OPENLIB_SMOKE_BEATGRID_SCREENSHOT") {
                        let pixels = ui.window().take_snapshot()?;
                        image::save_buffer(
                            path,
                            pixels.as_bytes(),
                            pixels.width(),
                            pixels.height(),
                            image::ColorType::Rgba8,
                        )?;
                    }
                    deck.invoke_toggle_queue();
                    ensure!(
                        !deck.get_queue_open() && deck.get_preparation_open(),
                        "Closing the queue closed Prepare."
                    );
                    deck.invoke_toggle_preparation();
                    deck.invoke_toggle_preparation();
                    ensure!(
                        deck.get_preparation_open() && deck.get_preparation_tab() == 1,
                        "Prepare did not remember its active tab."
                    );
                    deck.invoke_toggle_preparation();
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
                    // A right click selects the row, then its menu acts on it.
                    view.invoke_command("clear-selection".into());
                    let clicked = view.get_tracks().row_data(0).context("No row to right-click.")?;
                    view.invoke_open_context_menu("track".into(), clicked.id.clone(), 0, 600.0, 400.0);
                    let items = view.get_menu_items();
                    ensure!(
                        view.get_menu_open() && view.get_menu_at_pointer() && view.get_selection_count() == 1
                            && view.get_menu_title() == clicked.title
                            && view.get_menu_sub_items().row_count() >= 5,
                        "The track menu did not open for the right-clicked row."
                    );
                    let queued = deck.get_queue().row_count();
                    let add = items.iter().position(|item| item.action == "queue");
                    view.invoke_choose_menu_option(add.context("The track menu cannot queue.")? as i32);
                    ensure!(
                        !view.get_menu_open() && deck.get_queue().row_count() == queued + 1,
                        "The track menu did not add the track to the queue."
                    );
                    deck.invoke_remove_queued(queued as i32);
                    // Verify deck mute/unmute round-trip
                    let prev_vol = deck.get_volume();
                    deck.invoke_toggle_mute();
                    ensure!(deck.get_volume() <= 0.001, "Deck did not mute.");
                    deck.invoke_toggle_mute();
                    ensure!(
                        (deck.get_volume() - prev_vol).abs() < 0.05,
                        "Deck did not restore previous volume after unmute."
                    );
                    view.invoke_command("workflow:diagnostics".into());
                    phase.set(14);
                }
                14 if workflows.get_open() && !workflows.get_busy() => {
                    ensure!(
                        workflows.get_title() == "Export diagnostics"
                            && workflows.get_actions().row_count() == 1,
                        "The diagnostics page did not open."
                    );
                    workflows.invoke_close();
                    // Verify a workflow alias opens the actual target screen (not Library tools fallback)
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
                        || view.get_inspector_tag_options().row_count() < 16
                        || !view
                            .get_inspector_tag_options()
                            .iter()
                            .any(|tag| tag.name == "Party Rap" && tag.state == 2)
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
                    view.invoke_command("manage-tags".into());
                    phase.set(40);
                }
                40 if !view.get_busy() && view.get_managed_tags().row_count() > 0 => {
                    ensure!(
                        view.get_managed_tags().iter().any(|tag| tag.name == "Party Rap" && tag.state == 1),
                        "Manage tags does not count the tagged track."
                    );
                    view.invoke_manage_tag("rename".into(), "Party Rap".into(), "Party Rap 2".into());
                    phase.set(41);
                }
                41 if !view.get_busy()
                    && view.get_managed_tags().iter().any(|tag| tag.name == "Party Rap 2") =>
                {
                    let track = backend.run("getTrack", json!({"id": target.borrow().as_str()}))?;
                    ensure!(
                        track["tags"].as_array().is_some_and(|tags| {
                            tags.iter().any(|tag| tag == "Party Rap 2")
                                && !tags.iter().any(|tag| tag == "Party Rap")
                        }),
                        "Renaming a tag did not reach its track."
                    );
                    view.invoke_cancel_form();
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
                        deck.invoke_toggle_preparation();
                        deck.set_preparation_tab(2);
                        deck.invoke_analyze_phrases(target.borrow().as_str().into());
                        phase.set(18);
                    }
                }
                18 if !view.get_busy() && !deck.get_phrase_loading() => {
                    ensure!(
                        deck.get_phrase_ready() && deck.get_phrase_sections().row_count() > 0,
                        "Deck analysis did not publish sections beside the waveform."
                    );
                    deck.invoke_open_phrases(false);
                    phase.set(19);
                }
                19 if workflows.get_open() && !workflows.get_busy() => {
                    ensure!(
                        !workflows.get_failed() && workflows.get_title() == "Phrase prep"
                            && workflows.get_status().contains("Sections"),
                        "Deck could not open the phrase editor: {}", workflows.get_status()
                    );
                    let id = target.borrow();
                    let result = backend.run("getPhraseMap", json!({"id": id.as_str()}))?;
                    let duration = result["map"]["duration"].as_f64()
                        .filter(|duration| *duration > 5.0)
                        .context("The deck did not persist analysis for its loaded track.")?;
                    let track = backend.run("getTrack", json!({"id": id.as_str()}))?;
                    cues_before_phrase_apply.replace(
                        track["cues"].as_array().cloned().unwrap_or_default(),
                    );
                    save_sections(&backend, &id, duration)?;
                    workflows.invoke_close();
                    deck.invoke_reload_phrases();
                    phase.set(20);
                }
                20 if !deck.get_phrase_loading() => {
                    ensure!(
                        deck.get_phrase_sections().row_count() == 2
                            && deck.get_phrases().row_data(0).is_some_and(|phrase| (phrase.start - 2.123).abs() < 0.001)
                            && deck.get_suggested_cues().row_count() > 0,
                        "Deck timeline did not load the updated section, phrase, and cue markers."
                    );
                    if let Some(path) = std::env::var_os("OPENLIB_SMOKE_PHRASE_SCREENSHOT") {
                        let pixels = ui.window().take_snapshot()?;
                        image::save_buffer(
                            path,
                            pixels.as_bytes(),
                            pixels.width(),
                            pixels.height(),
                            image::ColorType::Rgba8,
                        )?;
                    }
                    deck.invoke_open_phrases(true);
                    phase.set(21);
                }
                21 if !workflows.get_busy() => {
                    ensure!(
                        !workflows.get_failed() && workflows.get_title() == "Review phrase cue suggestions",
                        "Cue review did not open: {}", workflows.get_status()
                    );
                    let index = workflows.get_rows().iter().position(|row| {
                        row.action == "Preview" && row.extra_actions.iter().any(|label| label == "Add hot cue")
                    }).context("Cue review has no playable, unsaved suggestion.")? as i32;
                    phrase_cue_row.set(index);
                    workflows.invoke_act_row(index);
                    phase.set(22);
                }
                22 if deck.get_auditioning() => {
                    let track = backend.run("getTrack", json!({"id":target.borrow().as_str()}))?;
                    ensure!(
                        track["cues"].as_array() == Some(&*cues_before_phrase_apply.borrow()),
                        "Preview wrote a cue before confirmation."
                    );
                    deck.invoke_clear_phrase_prep();
                    workflows.invoke_act_extra(phrase_cue_row.get(), 0);
                    phase.set(23);
                }
                23 if !workflows.get_busy() => {
                    ensure!(
                        !workflows.get_failed() && workflows.get_status().contains("Hot cue added"),
                        "Cue confirmation failed: {}", workflows.get_status()
                    );
                    let track = backend.run("getTrack", json!({"id":target.borrow().as_str()}))?;
                    let cues = track["cues"].as_array().context("No hot cues found.")?;
                    let previous = cues_before_phrase_apply.borrow();
                    ensure!(
                        cues.len() == previous.len() + 1 && previous.iter().all(|cue| cues.contains(cue)),
                        "Confirmation did not add exactly one new hot cue."
                    );
                    workflows.invoke_close();
                    if let Some(timer) = pace.upgrade() {
                        timer.set_interval(Duration::from_millis(20));
                    }
                    passed("app", since.replace(Instant::now()));
                    phase.set(24);
                }
                24 if !parts.has("keys") => phase.set(25),
                24 => {
                    if keys.borrow_mut().tick(&ui)? {
                        passed("keys", since.replace(Instant::now()));
                        phase.set(25);
                    }
                }
                25 if !parts.has("energy") => phase.set(26),
                25 => {
                    if energy_steps.borrow_mut().tick()? {
                        passed("energy", since.replace(Instant::now()));
                        phase.set(26);
                    }
                }
                26 => return set_steps.borrow_mut().tick(),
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

#[cfg(test)]
mod tests {
    use super::Parts;

    #[test]
    fn parts_are_asked_for_by_name() {
        let parts = |names| Parts::parse(names).map(|parts| parts.0);
        assert_eq!(parts("matches, sets").unwrap(), ["sets", "matches"]);
        assert_eq!(parts("all").unwrap(), super::PARTS);
        let error = parts("sets,match").unwrap_err().to_string();
        assert!(error.contains("no part “match”") && error.contains("transitions"));
        assert!(parts("sets,").is_err() && parts("").is_err());
    }
}
