#[cfg(debug_assertions)]
mod action_steps;
mod analyze;
mod bulk;
mod commands;
#[cfg(debug_assertions)]
mod column_steps;
#[cfg(debug_assertions)]
mod curve_steps;
mod energy;
#[cfg(debug_assertions)]
mod filter_steps;
mod genres;
#[cfg(debug_assertions)]
mod energy_steps;
mod icons;
#[cfg(debug_assertions)]
mod keys;
mod menus;
mod markers;
#[cfg(debug_assertions)]
mod playback;
mod playlists;
mod rating;
#[cfg(debug_assertions)]
mod scale;
#[cfg(debug_assertions)]
mod set_plan_steps;
#[cfg(debug_assertions)]
mod set_steps;
mod sets;
#[cfg(debug_assertions)]
mod smoke;
mod suggest;
#[cfg(debug_assertions)]
mod suggest_steps;
#[cfg(debug_assertions)]
mod transition_steps;
mod vibe_maker;
#[cfg(debug_assertions)]
mod vibe_steps;
mod vibe_words;
mod vibes;

pub(super) use analyze::fields_for as analysis_fields;
use commands::CommandEntry;
pub(super) use energy::{Energy, cell as energy_cell, progress as estimate_progress};
pub(super) use menus::MenuTarget;
pub(super) use vibe_words::{chosen as chosen_vibes, Own as OwnVibe, own_vibes, words_of_tracks as vibe_words};
pub(super) use vibes::{Vibes, progress as vibe_progress};
use playlists::append_rule;
#[cfg(debug_assertions)]
pub(super) use playback::{generate as generate_playback_library, run_playback};
#[cfg(debug_assertions)]
pub(super) use scale::{generate as generate_scale_library, run_scale};
#[cfg(debug_assertions)]
pub(super) use keys::send;
#[cfg(debug_assertions)]
pub(super) use smoke::{Parts, run_smoke};

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString, NSWorkspace};
use objc2_foundation::{NSArray, NSString, NSURL};
use openlib::library::{AUDIO_EXTENSIONS, is_audio};
use rfd::{FileDialog, MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model};

use super::{
    Deck, EditorField, MainWindow, MenuOption, SpectrogramState, SpectrogramTick,
    Workflows, Workspace,
    table::format_specs,
    workspace::{
        Controller, Filters, array, choice_field, fold, manual, metadata_change, model, refill, shown,
        string, text_field, title,
    },
};

#[derive(Clone)]
enum FormKind {
    Commands(Vec<CommandEntry>),
    Actions(Vec<(String, &'static str)>),
    /// The playlist being edited, or the tracks a new manual one starts with.
    /// Without either, a new one takes the table's selection.
    Playlist(Option<Value>, Option<Vec<String>>),
    AddTo(Vec<(String, String)>, Vec<String>),
    Filters,
    Bulk(bulk::BulkEdit),
    Marker {
        track: Value,
        grid: bool,
        index: Option<usize>,
    },
    Change(&'static str, Value, String),
    Analyze(Vec<String>),
    Compare(Vec<(String, String)>),
    PlaylistOrder(Value),
    PlaylistOrderReady {
        playlist: Value,
        order: Vec<String>,
    },
    SavePlayback {
        ids: Vec<String>,
        session: bool,
    },
    Report,
    Shortcuts,
    ManageTags,
    /// The tracks the new set starts with.
    NewSet(Option<Vec<String>>),
    /// The set's id, and its details when the form opened.
    SetDetails(String, Value),
    EstimateEnergy(energy::Targets),
    CopyEnergy(energy::Copy),
    Preset(suggest::PresetForm),
    AnalyzeVibe(vibes::Offers),
}

#[derive(Clone)]
pub(super) struct Form {
    kind: FormKind,
    title: String,
    description: String,
    fields: Vec<EditorField>,
    actions: Vec<String>,
    /// Every library tag, when the form can change them.
    tags: Option<Vec<bulk::TagSwitch>>,
    submit: String,
    danger: bool,
}

impl Form {
    fn new(kind: FormKind, title: &str, description: &str, submit: &str) -> Self {
        Self {
            kind,
            title: title.into(),
            description: description.into(),
            fields: Vec::new(),
            actions: Vec::new(),
            tags: None,
            submit: submit.into(),
            danger: false,
        }
    }

    fn value(&self, index: usize) -> &str {
        self.fields
            .get(index)
            .map_or("", |field| field.value.as_str().trim())
    }
}

pub(super) fn bind(ui: &MainWindow, controller: &Controller) {
    let deck = ui.global::<Deck>();
    let action = controller.clone();
    deck.on_analyze_grid(move |id, quality, fit_mode, refit_only| {
        let Some(ui) = action.ui() else { return };
        let deck = ui.global::<Deck>();
        if id.is_empty() || id != deck.get_track_id() || deck.get_auditioning()
            || ui.global::<Workspace>().get_busy()
        {
            return;
        }
        let grid = action.state().borrow().catalog.track(id.as_str())
            .map(|track| track["grid"].clone());
        let Some(grid) = grid else { return };
        let protected = openlib::grid_is_protected(&grid);
        if protected && refit_only {
            return;
        }
        if protected && MessageDialog::new()
            .set_level(MessageLevel::Warning)
            .set_title("Replace the saved beatgrid?")
            .set_description("OpenLib will analyze this track again and replace its saved beatgrid. You can undo the replacement.")
            .set_buttons(MessageButtons::YesNo)
            .show() != MessageDialogResult::Yes
        {
            return;
        }
        let done = action.clone();
        deck.set_grid_analysis_id(id.clone());
        action.run_action("analyzeTrack", json!({
            "id": id.as_str(),
            "reanalyze": ["bpm", "grid"],
            "replaceGrid": protected,
            "expectedGrid": grid,
            "beatModel": if quality == 1 { "small" } else { "full" },
            "gridMode": match fit_mode { 1 => "fixed", 2 => "flexible", _ => "auto" },
            "refitCached": refit_only,
        }), move |result| {
            if let Some(ui) = done.ui() {
                ui.global::<Deck>().set_grid_analysis_id("".into());
            }
            match result {
                Ok(value) => {
                    if let Some(error) = value["gridError"].as_str() {
                        done.notice(error, true);
                    }
                    done.table().waves.invalidate([id.as_str()]);
                    done.refresh();
                }
                Err(error) => {
                    if refit_only && let Some(ui) = done.ui() {
                        let deck = ui.global::<Deck>();
                        if deck.get_track_id() == id {
                            deck.set_grid_refit_ready(false);
                        }
                    }
                    done.notice(&format!("{error:#}"), true);
                }
            }
        });
        if !ui.global::<Workspace>().get_busy() {
            deck.set_grid_analysis_id("".into());
        }
    });
    let this = controller.clone();
    deck.on_analyze_phrases(move |id| {
        let Some(ui) = this.ui() else { return };
        let deck = ui.global::<Deck>();
        let workspace = ui.global::<Workspace>();
        if id.is_empty()
            || id != deck.get_track_id()
            || deck.get_auditioning()
            || workspace.get_busy()
            || ui.global::<Workflows>().get_busy()
            || !deck.get_phrase_analysis_id().is_empty()
        {
            return;
        }
        deck.set_phrase_analysis_id(id.clone());
        let done = this.clone();
        this.run_action(
            "analyzePhraseMap",
            json!({"id": id.as_str()}),
            move |result| {
                if let Some(ui) = done.ui() {
                    let deck = ui.global::<Deck>();
                    deck.set_phrase_analysis_id("".into());
                    if deck.get_track_id() == id && result.is_ok() {
                        deck.invoke_reload_phrases();
                    }
                }
                if let Err(error) = result {
                    done.notice(&format!("{error:#}"), true);
                }
            },
        );
        if !workspace.get_busy() {
            deck.set_phrase_analysis_id("".into());
        }
    });
    let this = controller.clone();
    deck.on_open_phrases(move |suggestions| {
        let Some(ui) = this.ui() else { return };
        let deck = ui.global::<Deck>();
        let id = deck.get_track_id();
        if id.is_empty() || deck.get_auditioning() || ui.global::<Workflows>().get_busy() {
            return;
        }
        this.save_metadata();
        deck.set_preparation_open(false);
        let page = if suggestions { "phrase-cues" } else { "phrases" };
        ui.global::<Workflows>().invoke_show_for_track(page.into(), id);
    });
    let deck = ui.global::<Deck>();
    let action = controller.clone();
    deck.on_edit_cue(move |id, index| {
        action.select_id(id.as_str());
        if let Err(error) = action.marker_action(false, index, "edit") {
            action.notice(&format!("{error:#}"), true);
        }
    });
    let action = controller.clone();
    let weak = ui.as_weak();
    deck.on_edit_grid(move |id| {
        action.select_id(id.as_str());
        let position = weak
            .upgrade()
            .map_or(0.0, |ui| f64::from(ui.global::<Deck>().get_position()));
        let index = action
            .state()
            .borrow()
            .catalog
            .track(id.as_str())
            .and_then(|track| {
                array(&track["grid"])
                    .iter()
                    .enumerate()
                    .filter_map(|(index, marker)| Some((index, marker["time"].as_f64()?)))
                    .filter(|(_, time)| *time <= position)
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(index, _)| index as i32)
            })
            .unwrap_or(-1);
        if let Err(error) = action.marker_action(true, index, "edit") {
            action.notice(&format!("{error:#}"), true);
        }
    });
    let action = controller.clone();
    deck.on_show_memory_cues(move |id| {
        action.select_id(id.as_str());
        if let Some(ui) = action.ui() {
            action.show_panel("details");
            ui.global::<Workspace>().set_inspector_preparation(true);
        }
        action.render_inspector(true);
    });
    let action = controller.clone();
    deck.on_analyze_waveform(move |id| action.analyze_selection(vec![id.to_string()], Vec::new()));
    let this = controller.clone();
    ui.global::<SpectrogramState>().on_close(move || {
        {
            let mut state = this.state().borrow_mut();
            state.spectrogram_gen = state.spectrogram_gen.wrapping_add(1);
        }
        if let Some(ui) = this.ui() {
            let spec = ui.global::<SpectrogramState>();
            spec.set_open(false);
            spec.set_loading(false);
            spec.set_image(slint::Image::default());
            ui.invoke_return_focus();
        }
    });
    let workspace = ui.global::<Workspace>();
    let this = controller.clone();
    workspace.on_command(move |command| {
        if let Err(error) = this.command(command.as_str()) {
            this.notice(&format!("{error:#}"), true);
        }
    });
    let this = controller.clone();
    workspace.on_playlist_command(move |id, command| {
        let playlist = id
            .strip_prefix("playlist:")
            .and_then(|pid| this.state().borrow().catalog.playlist(pid).cloned());
        let handled = match command.as_str() {
            "edit-playlist" => {
                if let Some(list) = playlist {
                    this.playlist_form("edit-playlist", Some(&list), None);
                }
                true
            }
            "favorite-playlist" => {
                if let Some(list) = playlist {
                    if list["isFolder"] != true {
                        let favorite = list["favorite"] != true;
                        this.change(
                            "updatePlaylist",
                            json!({"id": list["id"], "favorite": favorite}),
                            if favorite {
                                "Added to Favorites"
                            } else {
                                "Removed from Favorites"
                            },
                        );
                    }
                }
                true
            }
            "playlist-timeline" => {
                if let Some(list) = playlist {
                    this.open_playlist_timeline(string(&list, "id"), string(&list, "name"));
                }
                true
            }
            "delete-playlist" => {
                if let Some(list) = playlist {
                    let is_folder = list["isFolder"] == true;
                    this.confirm_styled(
                        if is_folder {
                            "Delete folder?"
                        } else {
                            "Delete playlist?"
                        },
                        &format!(
                            "“{}” will be removed. {}",
                            string(&list, "name"),
                            if is_folder {
                                "Its contents move up one level."
                            } else {
                                "Its tracks stay in the library."
                            }
                        ),
                        "deletePlaylist",
                        json!({"id": list["id"]}),
                        if is_folder {
                            "Delete folder"
                        } else {
                            "Delete playlist"
                        },
                        if is_folder {
                            "Folder deleted"
                        } else {
                            "Playlist deleted"
                        },
                        true,
                    );
                }
                true
            }
            _ => false,
        };
        if !handled {
            if this.state().borrow().view != id.as_str() {
                this.navigate(id.as_str());
            }
            if let Err(error) = this.command(command.as_str()) {
                this.notice(&format!("{error:#}"), true);
            }
        }
    });
    let this = controller.clone();
    workspace.on_context_command(move |index, command| {
        let target = {
            let state = this.state().borrow();
            state
                .visible
                .get(index as usize)
                .filter(|id| {
                    !state.selected.contains(*id)
                        || matches!(
                            command.as_str(),
                            "inspect"
                                | "reveal"
                                | "rate-track"
                                | "tags-track"
                                | "copy-track-path"
                                | "load-deck"
                                | "workflow:phrases"
                                | "find-matches"
                                | "find-similar"
                                | "edit-rating"
                                | "edit-energy"
                        ) && state.cursor.as_ref() != Some(*id)
                })
                .cloned()
        };
        if let Some(id) = target {
            this.select_id(&id);
        }
        if let Err(error) = this.command(command.as_str()) {
            this.notice(&format!("{error:#}"), true);
        }
    });
    let this = controller.clone();
    workspace.on_change_form(move |index, value| {
        if let Some(form) = this.state().borrow_mut().form.as_mut()
            && let Some(field) = form.fields.get_mut(index as usize)
        {
            if field.options.row_count() == 0 {
                field.value = value;
            } else {
                set_choice(field, value.as_str());
            }
        }
        this.form_choice_changed(index as usize);
    });
    let this = controller.clone();
    workspace.on_toggle_form_tag(move |name| this.toggle_form_tag(name.as_str()));
    let this = controller.clone();
    workspace.on_filter_form_tags(move |query| this.show_form_tags(query.as_str()));
    let this = controller.clone();
    workspace.on_manage_tag(move |action, name, renamed| {
        this.manage_tag(action.as_str(), name.as_str(), renamed.as_str())
    });
    let this = controller.clone();
    workspace.on_submit_form(move || {
        if let Err(error) = this.submit_form() {
            this.form_error(&format!("{error:#}"));
        }
    });
    let this = controller.clone();
    workspace.on_cancel_form(move || this.dismiss_form());
    let this = controller.clone();
    workspace.on_filter_commands(move |query| this.filter_commands(query.as_str()));
    let this = controller.clone();
    workspace.on_choose_command(move |index| {
        if let Err(error) = this.choose_command(index as usize) {
            this.notice(&format!("{error:#}"), true);
        }
    });
    let this = controller.clone();
    workspace.on_form_action(move |index| {
        if let Err(error) = this.form_action(index as usize) {
            this.form_error(&format!("{error:#}"));
        }
    });
    let this = controller.clone();
    workspace.on_rate_track(move |rating| this.rate_inspected(rating));
    let this = controller.clone();
    workspace.on_quick_rate(move |index, stars| this.apply_quick_rate(index, stars));
    menus::bind(&workspace, controller);
    energy::bind(ui, controller);
    rating::bind(ui, controller);
    vibes::bind(ui, controller);
    let this = controller.clone();
    workspace.on_close_quick_rate(move || {
        if let Some(ui) = this.ui() {
            ui.global::<Workspace>().set_quick_rate_index(-1);
        }
    });
    let this = controller.clone();
    workspace.on_change_track_tag(move |tag, add| this.change_inspector_tag(tag.as_str(), add));
    let this = controller.clone();
    workspace.on_filter_inspector_tags(move |query| this.filter_inspector_tags(query.as_str()));
    let this = controller.clone();
    workspace.on_set_quick_filter(move |kind, value| {
        this.set_quick_filter(kind.as_str(), value.as_str())
    });
    let this = controller.clone();
    workspace.on_dismiss_notice(move || this.dismiss_notice());
    let this = controller.clone();
    workspace.on_pause_notice(move |paused| this.pause_notice(paused));
    let this = controller.clone();
    workspace.on_retry_failure(move |index| this.retry_failure(index as usize));
    let this = controller.clone();
    workspace.on_marker_action(move |grid, index, action| {
        if let Err(error) = this.marker_action(grid, index, action.as_str()) {
            this.notice(&format!("{error:#}"), true);
        }
    });
}

impl Controller {
    fn show_form(&self, form: Form) {
        if let Some(ui) = self.ui() {
            let view = ui.global::<Workspace>();
            let command_mode = matches!(form.kind, FormKind::Commands(_));
            view.set_command_mode(command_mode);
            view.set_command_query("".into());
            view.set_form_has_image(false);
            view.set_form_image(slint::Image::default());
            view.set_form_title(form.title.as_str().into());
            view.set_form_description(form.description.as_str().into());
            view.set_form_submit_label(form.submit.as_str().into());
            view.set_form_danger(form.danger);
            view.set_form_error("".into());
            view.set_form_fields(model(form.fields.clone()));
            view.set_form_actions(model(
                form.actions
                    .iter()
                    .map(|label| label.as_str().into())
                    .collect(),
            ));
            view.set_form_shortcuts(model(if matches!(form.kind, FormKind::Shortcuts) {
                commands::shortcut_sections()
            } else {
                Vec::new()
            }));
            view.set_form_tag_query("".into());
            view.set_form_has_tags(form.tags.is_some());
            view.set_form_manages_tags(matches!(form.kind, FormKind::ManageTags));
            self.state().borrow_mut().form = Some(form);
            self.show_form_tags("");
            if command_mode {
                self.filter_commands("");
            }
            ui.invoke_focus_editor();
        }
    }

    fn dismiss_form(&self) {
        if let Some(ui) = self.ui() {
            if ui.global::<Workspace>().get_busy() {
                return;
            }
            self.state().borrow_mut().form = None;
            ui.global::<Workspace>().set_form_title("".into());
            ui.invoke_return_focus();
        }
    }

    fn form_error(&self, message: &str) {
        if let Some(ui) = self.ui() {
            ui.global::<Workspace>().set_form_error(message.into());
        }
    }

    fn report(&self, title: &str, body: &str) {
        self.show_form(Form::new(FormKind::Report, title, body, ""));
    }

    fn open_workflow(&self, id: &str) -> Result<()> {
        match id {
            "tools" => {
                self.open_shelf("prepare");
                return Ok(());
            }
            "settings" => {
                self.open_shelf("settings");
                return Ok(());
            }
            _ => {}
        }
        if matches!(
            id,
            "export" | "import" | "rekordbox" | "tags" | "tags-import" | "file-tags" | "organize"
        ) {
            self.ensure_draft_clean()?;
        } else {
            self.save_metadata();
        }
        if let Some(ui) = self.ui() {
            ui.global::<Workflows>().invoke_show(id.into());
        }
        Ok(())
    }

    /// Selects and scrolls to a track, leaving the view and filters only if they hide it.
    pub(super) fn reveal_track(&self, id: &str) {
        let Some(ui) = self.ui() else { return };
        ui.global::<Workspace>().set_shelf("".into());
        let shown = || self.state().borrow().visible.iter().any(|row| row == id);
        if !shown() {
            if ui.global::<Workflows>().get_open() && !ui.global::<Workflows>().get_busy() {
                ui.global::<Workflows>().set_open(false);
            }
            if self.state().borrow().view != "library" {
                self.navigate("library");
            }
            if !shown() {
                let mut state = self.state().borrow_mut();
                state.filters = Filters::default();
                state.query.clear();
                drop(state);
                ui.global::<Workspace>().set_query("".into());
                self.render_tracks();
            }
        }
        self.select_id(id);
        ui.invoke_reveal_cursor();
    }

    /// Shows a track in the library, with its details beside it.
    fn inspect_track(&self, id: &str) {
        let Some(ui) = self.ui() else { return };
        self.reveal_track(id);
        self.show_panel("details");
        ui.global::<Workspace>().set_inspector_preparation(false);
        self.render_inspector(true);
        ui.invoke_reveal_cursor();
    }

    fn close_inspector(&self) {
        self.save_metadata();
        if let Some(ui) = self.ui() {
            let view = ui.global::<Workspace>();
            view.set_inspector_wants("".into());
            view.set_inspector_open(false);
        }
    }

    /// Uncovers the library. Returns false while a tool is still working.
    fn leave_tools(&self) -> bool {
        let Some(ui) = self.ui() else {
            return false;
        };
        if ui.global::<Workflows>().get_busy() {
            return false;
        }
        if ui.global::<Workflows>().get_open() {
            ui.global::<Workflows>().invoke_close();
        }
        ui.global::<Workspace>().set_shelf("".into());
        true
    }

    /// The only way the right panel changes, so what it opens is always visible:
    /// "matches", "details", "queue", "set", "dismiss" (back to its resting state, with Matches) or "hide".
    pub(super) fn show_panel(&self, panel: &str) {
        if !self.leave_tools() {
            return;
        }
        let Some(ui) = self.ui() else {
            return;
        };
        let view = ui.global::<Workspace>();
        let deck = ui.global::<Deck>();
        if panel != "details" && view.get_inspector_open() {
            self.close_inspector();
        }
        if (panel == "queue") != deck.get_queue_open() {
            deck.invoke_toggle_queue();
        }
        if panel == "matches" {
            self.aim_matches();
        }
        ui.global::<super::Suggest>().set_shown(panel == "matches");
        let sets = ui.global::<super::Sets>();
        sets.set_shown(panel == "set" && !sets.get_open_id().is_empty());
        match panel {
            "details" => {
                view.set_inspector_open(true);
                self.render_inspector(true);
            }
            "matches" | "hide" => {
                let open = panel == "matches";
                if view.get_panel_open() != open {
                    view.set_panel_open(open);
                    view.invoke_save_pane_sizes();
                }
            }
            _ => {}
        }
        if matches!(panel, "dismiss" | "hide") {
            ui.invoke_focus_table();
        }
    }

    pub fn command(&self, command: &str) -> Result<()> {
        let state = self.state().borrow();
        let ids = state.selected_ids();
        let playlist = state.current_playlist().cloned();
        let cursor = state.cursor.clone();
        let track = cursor
            .as_deref()
            .and_then(|id| state.catalog.track(id))
            .cloned();
        let view = state.view.clone();
        drop(state);
        // These act on the track table, so bring it back if a tool page covers it.
        if matches!(
            command,
            "inspect" | "edit-rating" | "edit-energy" | "inspect-playing" | "filters" | "select-all" | "clear-filters"
                | "toggle-mix-filter"
        ) && let Some(ui) = self.ui()
        {
            ui.global::<Workspace>().set_shelf("".into());
        }
        if self.set_builder_command(command, &ids, playlist.as_ref())?
            || self.rate_command(command, &ids)?
            || self.energy_command(command, &ids, cursor.as_deref())?
            || self.vibe_command(command, &ids, cursor.as_deref())?
        {
            return Ok(());
        }
        match command {
            "shelf:prepare" | "shelf:cleanup" | "shelf:transfer" => {
                self.open_shelf(&command["shelf:".len()..]);
            }
            "toggle-phrase-background" => {
                let this = self.clone();
                self.work(
                    |backend| {
                        let current = backend.run("phraseBackgroundSettings", json!({}))?;
                        backend.run("setPhraseBackgroundAnalysis", json!({"enabled":current["enabled"] != true}))
                    },
                    move |result| match result {
                        Ok(state) => {
                            this.notice(
                                if state["enabled"] == true {
                                    "Phrase analysis enabled for new imports."
                                } else {
                                    "Phrase analysis disabled for new imports."
                                },
                                false,
                            );
                            this.refresh();
                        }
                        Err(error) => this.notice(&format!("{error:#}"), true),
                    },
                );
            }
            "select-all" => self.select_all(),
            "inspect-playing" => {
                if let Some(ui) = self.ui() {
                    let id = ui.global::<Deck>().get_track_id();
                    ensure!(!id.is_empty(), "Load a track first.");
                    self.inspect_track(&id);
                }
            }
            "rate-track" => {
                let Some(ui) = self.ui() else {
                    return Ok(());
                };
                let state = self.state().borrow();
                if let Some(id) = cursor.as_deref()
                    && let Some(pos) = state.visible.iter().position(|row| row == id)
                    && let Some(t) = state.catalog.track(id)
                {
                    let view = ui.global::<Workspace>();
                    view.set_quick_rate_title(title(t).into());
                    view.set_quick_rate_current(t["rating"].as_f64().unwrap_or(0.0).round() as i32);
                    view.set_quick_rate_index(pos as i32);
                }
            }
            "inspect" => {
                self.show_panel("details");
                if cursor.is_none() {
                    let first = self.state().borrow().visible.first().cloned();
                    if let Some(id) = first {
                        self.select_id(&id);
                    }
                }
                self.render_inspector(true);
            }
            // Track details with the keyboard on one of its scales.
            "edit-rating" | "edit-energy" => {
                self.show_panel("details");
                if let Some(ui) = self.ui() {
                    let view = ui.global::<Workspace>();
                    // A tool page that is still at work stays in front.
                    let shown = view.get_inspector_open() && !ui.global::<Workflows>().get_open();
                    if shown && !view.get_inspector_id().is_empty() {
                        view.set_inspector_preparation(false);
                        view.set_inspector_wants(command["edit-".len()..].into());
                    }
                }
            }
            "close-inspector" => {
                self.close_inspector();
                if let Some(ui) = self.ui() {
                    ui.invoke_focus_table();
                }
            }
            action if action.starts_with("panel:") => self.show_panel(&action["panel:".len()..]),
            "find-matches" => self.find_matches(None),
            "find-similar" => {
                // The button in Track details goes with its tab, so the keyboard moves along.
                if self
                    .ui()
                    .is_some_and(|ui| ui.global::<Workspace>().get_inspector_open())
                {
                    self.take_keyboard();
                }
                self.find_similar(None);
            }
            // From a button that goes with the tab it is in, so the keyboard moves along.
            "inspected-matches" => {
                self.take_keyboard();
                self.find_matches(None);
            }
            "mix-matches" => {
                self.take_keyboard();
                self.find_matches(self.mix_reference().as_deref());
            }
            "leave-tools" => {
                self.leave_tools();
            }
            "save-metadata" => self.save_metadata_explicit(),
            "revert-metadata" => self.revert_metadata(),
            "import" | "import-folder" => {
                let dialog = FileDialog::new().set_title(if command == "import-folder" {
                    "Import music from a folder"
                } else {
                    "Import music"
                });
                let paths = if command == "import-folder" {
                    dialog.pick_folder().into_iter().collect()
                } else {
                    dialog
                        .add_filter("Audio files", AUDIO_EXTENSIONS)
                        .pick_files()
                        .unwrap_or_default()
                };
                self.import(paths);
            }
            "import-options" | "export-options" | "view-options" | "playlist-options"
            | "selection-actions" => self.button_menu(command),
            "demo" => self.change("loadDemo", json!({}), "Demo library ready"),
            "undo" => {
                self.save_metadata();
                self.change("undo", json!({}), "Library change undone");
            }
            "filters" => self.filters_form(),
            "toggle-mix-filter" => self.toggle_mix_filter()?,
            "clear-filters" => {
                let mut state = self.state().borrow_mut();
                state.filters = Filters::default();
                state.query.clear();
                drop(state);
                if let Some(ui) = self.ui() {
                    ui.global::<Workspace>().set_query("".into());
                }
                self.render_tracks();
            }
            "new-playlist" | "edit-playlist" | "smart-from-filter" => {
                self.playlist_form(command, playlist.as_ref(), None)
            }
            "delete-playlist" => {
                let list = playlist.context("Choose a playlist.")?;
                let is_folder = list["isFolder"] == true;
                self.confirm_styled(
                    if is_folder {
                        "Delete folder?"
                    } else {
                        "Delete playlist?"
                    },
                    &format!(
                        "“{}” will be removed. {}",
                        string(&list, "name"),
                        if is_folder {
                            "Its contents move up one level."
                        } else {
                            "Its tracks stay in the library."
                        }
                    ),
                    "deletePlaylist",
                    json!({"id":list["id"]}),
                    if is_folder {
                        "Delete folder"
                    } else {
                        "Delete playlist"
                    },
                    if is_folder {
                        "Folder deleted"
                    } else {
                        "Playlist deleted"
                    },
                    true,
                );
            }
            "playlist-remove" => {
                ensure!(!ids.is_empty(), "Select tracks first.");
                let list = playlist
                    .filter(manual)
                    .context("Choose a manual playlist.")?;
                self.change(
                    "updateRegularPlaylist",
                    json!({"id": list["id"], "removeTrackIds": ids}),
                    "Tracks removed from playlist",
                );
            }
            "playlist-up" | "playlist-down" => {
                self.reorder(playlist, &ids, command == "playlist-up")?
            }
            "add-to-playlist" => self.add_to_playlist_form(&ids)?,
            "compare" => self.compare_form(playlist.as_ref())?,
            "queue" | "play-next" => {
                ensure!(!ids.is_empty(), "Select tracks first.");
                if let Some(playback) = self.playback() {
                    let state = self.state().borrow();
                    playback.enqueue(
                        ids.iter().filter_map(|id| state.catalog.track(id)).cloned(),
                        command == "play-next",
                    );
                }
            }
            "reveal" => reveal_file(string(&track.context("Select a track.")?, "path"))?,
            "relink" => {
                let track = track.context("Select a track.")?;
                if let Some(path) = FileDialog::new()
                    .set_title("Choose the replacement audio file")
                    .add_filter("Audio files", AUDIO_EXTENSIONS)
                    .pick_file()
                {
                    self.change(
                        "relinkTrack",
                        json!({"id":track["id"], "path":path}),
                        "Audio file relinked",
                    );
                }
            }
            "tags-track" => self.bulk_form(vec![cursor.context("Select a track.")?], true)?,
            "bulk-edit" | "tag-selection" => {
                self.ensure_draft_clean()?;
                self.bulk_form(ids, command == "tag-selection")?
            }
            "sort-playlist" | "shuffle-playlist" | "save-order" => {
                self.stored_playlist_order(playlist, command)?
            }
            "favorite-playlist" => {
                let list = playlist.context("Choose a playlist.")?;
                let favorite = list["favorite"] != true;
                self.change(
                    "updatePlaylist",
                    json!({"id":list["id"], "favorite":favorite}),
                    if favorite {
                        "Playlist marked as favorite"
                    } else {
                        "Playlist removed from favorites"
                    },
                );
            }
            "save-history" | "set-session" => self.playback_playlist(command == "set-session")?,
            "end-set-session" => {
                self.state().borrow_mut().session = None;
                self.publish_session();
                self.notice("Set session ended", false);
            }
            "copy-titles" => {
                ensure!(!ids.is_empty(), "Select tracks first.");
                let state = self.state().borrow();
                let names = ids
                    .iter()
                    .filter_map(|id| state.catalog.track(id))
                    .map(title)
                    .collect::<Vec<_>>();
                copy_text(&names.join("\n"))?;
                self.notice(&format!("Copied {} track titles", names.len()), false);
            }
            "copy-track-path" => {
                copy_text(string(&track.context("Select a track.")?, "path"))?;
                self.notice("File path copied", false);
            }
            "load-deck" => {
                let track = track.context("Select a track.")?;
                if let Some(deck) = self.playback() {
                    deck.load(&track);
                }
            }
            "clear-selection" => self.clear_selection(false),
            "clear-hidden-selection" => self.clear_selection(true),
            "review-incoming" => {
                let ids = self.state().borrow().review().ids;
                self.review_incoming(ids)?;
            }
            action if action.starts_with("review:") => {
                let mut ids: Vec<String> = serde_json::from_str(&action["review:".len()..])?;
                let new = self.state().borrow().incoming_ids();
                ids.retain(|id| new.contains(id));
                self.review_incoming(ids)?;
            }
            "review-selected" => {
                let ids = self.state().borrow().review_selected();
                self.review_incoming(ids)?;
            }
            "review-all-incoming" => {
                let ids = self.state().borrow().incoming_ids();
                self.review_incoming(ids)?;
            }
            "customize-filters" => {
                self.dismiss_form();
                self.open_filter_editor();
            }
            "filter:energy" | "filter:rating" => {
                self.leave_tools();
                self.open_scale_filter(&command["filter:".len()..]);
            }
            action if action.starts_with("unpin:") => self.unpin_filter(&action["unpin:".len()..]),
            "archive" => {
                ensure!(!ids.is_empty(), "Select tracks first.");
                let restore = view == "archive";
                self.change(
                    "archiveTracks",
                    json!({"ids":ids, "archived": !restore}),
                    if restore {
                        "Tracks restored"
                    } else {
                        "Tracks archived"
                    },
                );
            }
            "delete-tracks" => {
                ensure!(!ids.is_empty(), "Select tracks first.");
                self.confirm_styled(
                    "Remove selected tracks?",
                    &format!(
                        "{} tracks will be removed from OpenLib and its playlists. Their audio files stay on disk.",
                        ids.len()
                    ),
                    "deleteTracks",
                    json!({"ids":ids}),
                    "Remove tracks",
                    "Tracks removed",
                    true,
                );
            }
            "set-downbeat" => {
                let t = track.context("Select a track.")?;
                let bpm = t["bpm"]
                    .as_f64()
                    .filter(|&b| b > 0.0)
                    .context("Set a BPM before placing beat 1.")?;
                let pos = self
                    .ui()
                    .filter(|ui| ui.global::<Deck>().get_track_id() == string(&t, "id"))
                    .map_or(0.0, |ui| f64::from(ui.global::<Deck>().get_position()));
                let pos = (pos * 1000.0).round() / 1000.0;
                let mut grid = array(&t["grid"]).to_vec();
                if let Some(first) = grid.first_mut() {
                    first["time"] = json!(pos);
                    first["bpm"] = json!(bpm);
                    first["beat"] = json!(1);
                } else {
                    grid.push(json!({"time": pos, "bpm": bpm, "beat": 1}));
                }
                self.change(
                    "updateTrack",
                    json!({"id": t["id"], "changes": {"grid": grid}}),
                    "Downbeat saved",
                );
            }
            "analyze" => self.ask_analysis(ids)?,
            "analyze-inspected" => {
                let track = track.context("Select a track.")?;
                self.ask_analysis(vec![string(&track, "id").into()])?;
            }
            "analyze-now" => self.analyze_selection(ids, Vec::new()),
            "analyze-unanalyzed" => {
                let state = self.state().borrow();
                let ids = state
                    .catalog
                    .tracks
                    .iter()
                    .filter(|track| {
                        track["archived"] != true
                            && track["missing"] != true
                            && (track["hasPeaks"] != true || track["waveformVersion"] != 1)
                    })
                    .map(|track| string(track, "id").into())
                    .collect();
                drop(state);
                self.analyze_selection(ids, Vec::new());
            }
            "stop-analysis" => self.stop_analysis(),
            "missing-keys" => {
                let state = self.state().borrow();
                let ids = state
                    .catalog
                    .tracks
                    .iter()
                    .filter(|track| {
                        track["archived"] != true
                            && track["missing"] != true
                            && string(track, "key").is_empty()
                    })
                    .map(|track| string(track, "id").into())
                    .collect();
                drop(state);
                self.analyze_missing_keys(ids);
            }
            "activity" => {
                if let Some(ui) = self.ui() {
                    let view = ui.global::<Workspace>();
                    view.set_activity_open(!view.get_activity_open());
                }
            }
            "pause-analysis" | "resume-analysis" => {
                self.state().borrow_mut().analysis_paused = command == "pause-analysis";
                self.set_analysis_status(if command == "pause-analysis" {
                    "Analysis paused"
                } else {
                    ""
                });
            }
            "retry-analysis" => self.retry_analysis(),
            "spectrogram" => self.spectrogram(track.context("Select a track.")?),
            "manage-tags" => self.manage_tags(),
            "commands" => {
                // The mode outlives its form, so the title decides whether one is open.
                if self.ui().is_some_and(|ui| {
                    let view = ui.global::<Workspace>();
                    view.get_command_mode() && !view.get_form_title().is_empty()
                }) {
                    self.dismiss_form();
                } else {
                    self.command_palette();
                }
            }
            "track-columns" => {
                if let Some(ui) = self.ui() {
                    if ui.global::<Workflows>().get_open() {
                        self.navigate(&view);
                    }
                    ui.global::<super::TableLayout>().invoke_open_editor();
                }
            }
            "waveform-look" => {
                if let Some(ui) = self.ui() {
                    // The library shows what each choice does.
                    if ui.global::<Workflows>().get_open() {
                        self.navigate(&view);
                    }
                    ui.global::<Workspace>().set_shelf("".into());
                    ui.global::<Deck>().set_look_open(true);
                }
            }
            "shortcuts" => self.keyboard_shortcuts(),
            "missing" | "incoming" | "history" | "archive-view" => {
                self.navigate(if command == "archive-view" {
                    "archive"
                } else {
                    command
                })
            }
            action if action.starts_with("playlist:") => self.navigate(action),
            "library" => self.navigate("library"),
            action if action.starts_with("workflow:") => {
                self.open_workflow(&action["workflow:".len()..])?
            }
            _ => {}
        }
        Ok(())
    }

    pub fn import(&self, paths: Vec<PathBuf>) {
        let playlist = self
            .state()
            .borrow()
            .current_playlist()
            .filter(|list| manual(list))
            .map(|list| string(list, "id").into());
        self.import_into(paths, playlist);
    }

    pub fn import_into(&self, paths: Vec<PathBuf>, playlist: Option<String>) {
        if paths.is_empty() {
            return;
        }
        if !paths.iter().any(|path| path.is_dir() || is_audio(path)) {
            self.notice("Choose supported audio files or a music folder.", true);
            return;
        }
        let this = self.clone();
        self.notice("Reading music files…", false);
        self.run_action(
            "importFiles",
            json!({"paths":paths, "playlistId":playlist}),
            move |result| match result {
                Ok(value) => {
                    let ids = array(&value["tracks"])
                        .iter()
                        .filter_map(|track| track["id"].as_str())
                        .map(str::to_owned)
                        .collect();
                    this.state().borrow_mut().last_import = ids;
                    let imported = value["imported"].as_u64().unwrap_or(0);
                    let skipped = value["skipped"].as_u64().unwrap_or(0);
                    let added = value["playlistAdded"].as_u64().unwrap_or(0);
                    let errors = array(&value["errors"]);
                    let mut summary = format!("{imported} imported");
                    if added > 0 {
                        summary.push_str(&format!(" · {added} added to playlist"));
                    }
                    if skipped > 0 {
                        summary.push_str(&format!(" · {skipped} skipped"));
                    }
                    let skipped_items = array(&value["skippedFiles"]);
                    if !errors.is_empty() || !skipped_items.is_empty() {
                        if !errors.is_empty() {
                            summary.push_str(&format!(" · {} failed", errors.len()));
                        }
                        let mut report = summary.clone();
                        if !errors.is_empty() {
                            report.push_str("\n\nFailed files:");
                            for entry in errors.iter().take(30) {
                                report.push_str(&format!(
                                    "\n• {} — {}",
                                    string(entry, "path"),
                                    string(entry, "error")
                                ));
                            }
                            if errors.len() > 30 {
                                report.push_str(&format!("\n…and {} more", errors.len() - 30));
                            }
                        }
                        if !skipped_items.is_empty() {
                            report.push_str("\n\nSkipped files:");
                            for entry in skipped_items.iter().take(20) {
                                report.push_str(&format!(
                                    "\n• {} — {}",
                                    file_name(string(entry, "path")),
                                    string(entry, "reason")
                                ));
                            }
                        }
                        this.report("Audio import results", &report);
                    } else if imported > 0 && playlist.is_none() {
                        this.navigate("last-import");
                    }
                    this.notice(&summary, !errors.is_empty());
                    this.refresh();
                }
                Err(error) => this.notice(&format!("{error:#}"), true),
            },
        );
    }

    fn confirm_styled(
        &self,
        title: &str,
        description: &str,
        action: &'static str,
        payload: Value,
        submit: &str,
        success: &str,
        danger: bool,
    ) {
        let mut form = Form::new(
            FormKind::Change(action, payload, success.into()),
            title,
            description,
            submit,
        );
        form.danger = danger;
        self.show_form(form);
    }

    fn review_incoming(&self, ids: Vec<String>) -> Result<()> {
        ensure!(!ids.is_empty(), "No incoming tracks to review.");
        let this = self.clone();
        self.work(
            move |backend| {
                let (result, step) = energy::edit_once(backend, "reviewIncoming", json!({"ids": ids}))?;
                Ok(json!({"reviewed": result["reviewed"], "step": step}))
            },
            move |result| match result {
                Ok(value) => {
                    let count = value["reviewed"].as_u64().unwrap_or_default();
                    let message = format!("{count} {} marked as reviewed", if count == 1 { "track" } else { "tracks" });
                    this.notice_with_library_undo(&message, value["step"].clone());
                    this.refresh();
                }
                Err(error) => this.notice(&format!("{error:#}"), true),
            },
        );
        Ok(())
    }

    pub(super) fn change(&self, action: &'static str, payload: Value, success: &str) {
        let this = self.clone();
        let success = success.to_owned();
        self.run_action(action, payload, move |result| match result {
            Ok(_) => {
                this.dismiss_form();
                this.notice(&success, false);
                this.refresh();
            }
            Err(error) => {
                let message = format!("{error:#}");
                if this.state().borrow().form.is_some() {
                    this.form_error(&message);
                } else {
                    this.notice(&message, true);
                }
            }
        });
    }

    /// The form has no field for "Mixes with", so applying it leaves that filter on.
    fn apply_form_filters(&self, mut filters: Filters) {
        let mut state = self.state().borrow_mut();
        filters.mix = state.filters.mix.clone();
        state.filters = filters;
    }

    fn filters_form(&self) {
        let (filters, vibes) = {
            let state = self.state().borrow();
            let vibes = vibe_words::write(&state.filters.vibes, &state.catalog.vibes);
            (state.filters.clone(), vibes)
        };
        let text = |value: Option<f64>| value.map(|value| value.to_string()).unwrap_or_default();
        let mut form = Form::new(
            FormKind::Filters,
            "Filter tracks",
            "",
            "Apply filters",
        );
        form.fields = vec![
            text_field("Minimum BPM", &text(filters.bpm_min), "Any"),
            text_field("Maximum BPM", &text(filters.bpm_max), "Any"),
            text_field("Musical key", &filters.key, "Any"),
            text_field("Genre", &filters.genre, "Any"),
            text_field(
                "Require all tags",
                &filters.tag,
                "Separate tags with commas",
            ),
            text_field(
                "Minimum rating",
                &filters.rating.map(|n| n.to_string()).unwrap_or_default(),
                "Any",
            ),
            text_field(
                "Maximum rating",
                &filters.rating_max.map(|n| n.to_string()).unwrap_or_default(),
                "Any",
            ),
            text_field("Energy from", &shown(&json!(filters.energy_min)), "Any, 1 to 10"),
            text_field("Energy to", &shown(&json!(filters.energy_max)), "Any, 1 to 10"),
            text_field("Vibe", &vibes, "Such as Dark, Driving"),
            choice_field(
                "Preparation",
                &filters.prep,
                options(&["Any", "Needs analysis", "Has cues", "No cues"]),
            ),
        ];
        let selected = match filters.missing.as_str() {
            "artist" => "Artist",
            "album" => "Album",
            "genre" => "Genre",
            "key" => "Musical key",
            "bpm" => "BPM",
            "rating" => "Rating",
            "energyLevel" => "Energy",
            "vibes" => "Vibe",
            "tags" => "Tags",
            _ => "Any",
        };
        form.fields.push(choice_field(
            "Missing metadata",
            selected,
            options(&[
                "Any",
                "Artist",
                "Album",
                "Genre",
                "Musical key",
                "BPM",
                "Rating",
                "Energy",
                "Vibe",
                "Tags",
            ]),
        ));
        // What belongs together shares a row, so that the whole form is in view.
        for left in [0, 2, 5, 7, 9] {
            form.fields[left].half = 1;
            form.fields[left + 1].half = 2;
        }
        form.actions = options(&["Clear filters", "Save as smart playlist…", "Customize filters…"]);
        self.show_form(form);
    }

    fn manage_tags(&self) {
        let this = self.clone();
        self.run_action("listTags", json!({}), move |result| match result {
            Ok(tags) => {
                let Some(ui) = this.ui() else { return };
                let rows = {
                    let state = this.state().borrow();
                    let mut counts = std::collections::HashMap::<String, i32>::new();
                    for tag in state
                        .catalog
                        .tracks
                        .iter()
                        .flat_map(|track| array(&track["tags"]))
                        .filter_map(Value::as_str)
                    {
                        *counts.entry(fold(tag)).or_default() += 1;
                    }
                    let mut names: Vec<&str> = array(&tags)
                        .iter()
                        .filter_map(|tag| tag.as_str().or_else(|| tag["name"].as_str()))
                        .collect();
                    names.sort_by_key(|name| fold(name));
                    names
                        .into_iter()
                        .map(|name| super::TagOption {
                            name: name.into(),
                            state: counts.get(&fold(name)).copied().unwrap_or_default(),
                        })
                        .collect()
                };
                let open = matches!(
                    this.state().borrow().form,
                    Some(Form { kind: FormKind::ManageTags, .. })
                );
                if !open {
                    this.show_form(Form::new(
                        FormKind::ManageTags,
                        "Manage tags",
                        "Changes apply to every track with the tag.",
                        "",
                    ));
                }
                this.form_error("");
                let view = ui.global::<Workspace>();
                view.set_managed_tags(refill(view.get_managed_tags(), rows));
            }
            Err(error) => this.notice(&format!("{error:#}"), true),
        });
    }

    fn manage_tag(&self, action: &str, name: &str, renamed: &str) {
        let (name, renamed) = (name.trim().to_owned(), renamed.trim().to_owned());
        let this = self.clone();
        match action {
            "create" if !name.is_empty() => {
                self.run_action("createTag", json!({"name": name}), move |result| {
                    this.tags_changed(result.map(|_| ()));
                });
            }
            "rename" if !renamed.is_empty() => {
                self.run_action(
                    "renameTag",
                    json!({"name": name, "newName": renamed}),
                    move |result| {
                        if result.is_ok() {
                            let mut state = this.state().borrow_mut();
                            if fold(&state.filters.tag) == fold(&name) {
                                state.filters.tag = renamed;
                            }
                        }
                        this.tags_changed(result.map(|_| ()));
                    },
                );
            }
            "delete" => self.confirm_styled(
                "Delete tag?",
                &format!("“{name}” will be removed from all tracks."),
                "deleteTag",
                json!({"name": name, "removeFromTracks": true}),
                "Delete tag",
                "Tag deleted",
                true,
            ),
            _ => {}
        }
    }

    fn tags_changed(&self, result: Result<()>) {
        match result {
            Ok(()) => {
                self.refresh();
                self.manage_tags();
            }
            Err(error) => self.form_error(&format!("{error:#}")),
        }
    }

    fn submit_form(&self) -> Result<()> {
        let Some(form) = self.state().borrow().form.clone() else {
            return Ok(());
        };
        match &form.kind {
            FormKind::Actions(actions) => {
                let (_, command) = actions
                    .iter()
                    .find(|(label, _)| label == form.value(0))
                    .context("Choose an action.")?;
                self.dismiss_form();
                if let Err(error) = self.command(command) {
                    self.notice(&format!("{error:#}"), true);
                }
            }
            FormKind::Playlist(old, ids) => {
                self.save_playlist(&form, old.as_ref(), ids.as_deref())?
            },
            FormKind::Filters => {
                let filters = read_filters(&form, &self.state().borrow().catalog.vibes)?;
                self.apply_form_filters(filters);
                self.dismiss_form();
                self.render_tracks();
                if let Some(ui) = self.ui() {
                    ui.invoke_reset_table();
                }
            }
            FormKind::AddTo(choices, ids) => {
                let (_, id) = choices
                    .iter()
                    .find(|(label, _)| label == form.value(0))
                    .context("Choose a playlist.")?;
                self.change(
                    "updateRegularPlaylist",
                    json!({"id":id, "addTrackIds":ids}),
                    "Tracks added to playlist",
                );
            }
            FormKind::Bulk(bulk) => self.submit_bulk(&form, bulk)?,
            FormKind::PlaylistOrder(playlist) => {
                self.apply_playlist_sort(playlist, form.value(0), form.value(1) == "Descending")
            }
            FormKind::PlaylistOrderReady { playlist, order } => {
                self.write_playlist_order(playlist, order.clone())
            }
            FormKind::SavePlayback { ids, session } => {
                self.submit_playback_list(form.value(0), ids.clone(), *session)?
            }
            FormKind::Marker { track, grid, index } => {
                self.save_marker(&form, track, *grid, *index, false)?
            }
            FormKind::Change(action, payload, success) => {
                self.change(action, payload.clone(), success)
            }
            FormKind::EstimateEnergy(targets) => self.submit_estimate(&form, targets)?,
            FormKind::CopyEnergy(copy) => self.submit_energy_copy(&form, copy)?,
            FormKind::AnalyzeVibe(offers) => self.submit_vibes(&form, offers)?,
            FormKind::Analyze(ids) => self.submit_analysis(&form, ids),
            FormKind::Compare(choices) => self.submit_comparison(&form, choices)?,
            FormKind::NewSet(_) | FormKind::SetDetails(..) => self.submit_set_form(&form)?,
            FormKind::Preset(kind) => self.submit_preset(&form, kind)?,
            FormKind::Commands(_) | FormKind::Report | FormKind::Shortcuts | FormKind::ManageTags => {
                self.dismiss_form()
            }
        }
        Ok(())
    }

    fn form_action(&self, index: usize) -> Result<()> {
        let Some(mut form) = self.state().borrow().form.clone() else {
            return Ok(());
        };
        match &form.kind {
            FormKind::Playlist(..) => {
                if index == 0 {
                    append_rule(
                        &mut form,
                        &json!({"field": "artist", "operator": "contains", "value": ""}),
                        &[],
                    );
                    set_choice(&mut form.fields[1], "Smart playlist");
                } else if form.fields.len() > 5 {
                    form.fields.truncate(form.fields.len() - 3);
                }
                self.show_form(form);
            }
            FormKind::SavePlayback { session: true, .. } => {
                self.dismiss_form();
                self.command("end-set-session")?;
            }
            FormKind::Filters => {
                if index == 0 {
                    self.dismiss_form();
                    self.command("clear-filters")?;
                } else if index == 2 {
                    // What was typed is kept.
                    let filters = read_filters(&form, &self.state().borrow().catalog.vibes)?;
                    self.apply_form_filters(filters);
                    self.filters_changed();
                    self.command("customize-filters")?;
                } else {
                    let filters = read_filters(&form, &self.state().borrow().catalog.vibes)?;
                    self.apply_form_filters(filters);
                    self.dismiss_form();
                    self.render_tracks();
                    self.command("smart-from-filter")?;
                }
            }
            FormKind::Marker { track, grid, index: marker_index } => {
                if form.actions.get(index).is_some_and(|label| label == "Use playhead") {
                    if let Some(ui) = self.ui() {
                        let pos = f64::from(ui.global::<Deck>().get_position());
                        if let Some(field) = form.fields.first_mut() {
                            field.value = format!("{pos:.3}").into();
                        }
                        self.show_form(form);
                    }
                } else {
                    self.save_marker(&form, track, *grid, *marker_index, true)?;
                }
            }
            FormKind::Actions(actions) => {
                let (_, command) = actions.get(index).context("Choose an action.")?;
                self.dismiss_form();
                if let Err(error) = self.command(command) {
                    self.notice(&format!("{error:#}"), true);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn copy_text(value: &str) -> Result<()> {
    let board = NSPasteboard::generalPasteboard();
    board.clearContents();
    ensure!(
        board.setString_forType(&NSString::from_str(value), unsafe {
            NSPasteboardTypeString
        }),
        "Could not copy to the clipboard."
    );
    Ok(())
}

fn reveal_file(path: &str) -> Result<()> {
    let location = Path::new(path);
    ensure!(
        location.is_absolute() && location.exists(),
        "This file is unavailable."
    );
    let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(path), location.is_dir());
    NSWorkspace::sharedWorkspace()
        .activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
    Ok(())
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn options(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn set_choice(field: &mut EditorField, value: &str) {
    use slint::Model;
    if let Some(index) = field.options.iter().position(|option| option == value) {
        field.option_index = index as i32;
        field.value = value.into();
    }
}

fn number(value: &str, label: &str) -> Result<f64> {
    let number: f64 = value
        .parse()
        .with_context(|| format!("Enter a number for {label}."))?;
    ensure!(number.is_finite(), "Enter a finite number for {label}.");
    Ok(number)
}

fn read_filters(form: &Form, own: &[OwnVibe]) -> Result<Filters> {
    let bpm_min = metadata_change("bpm", form.value(0))?.as_f64();
    let bpm_max = metadata_change("bpm", form.value(1))?.as_f64();
    ensure!(
        !matches!((bpm_min, bpm_max), (Some(min), Some(max)) if min > max),
        "Minimum BPM must be at most maximum BPM."
    );
    let (energy_min, energy_max) = (energy::level(form.value(7))?, energy::level(form.value(8))?);
    ensure!(
        !matches!((energy_min, energy_max), (Some(min), Some(max)) if min > max),
        "Energy from must be at most Energy to."
    );
    let stars = |index| -> Result<Option<i64>> { Ok(metadata_change("rating", form.value(index))?.as_i64()) };
    let (rating, rating_max) = (stars(5)?, stars(6)?);
    ensure!(
        !matches!((rating, rating_max), (Some(min), Some(max)) if min > max),
        "Minimum rating must be at most maximum rating."
    );
    Ok(Filters {
        bpm_min,
        bpm_max,
        energy_min,
        energy_max,
        key: form.value(2).into(),
        genre: form.value(3).into(),
        tag: form.value(4).into(),
        rating,
        rating_max,
        vibes: vibe_words::read(form.value(9), own)?,
        mix: None,
        missing: match form.value(11) {
            "Musical key" => "key".into(),
            "Energy" => "energyLevel".into(),
            "Vibe" => "vibes".into(),
            "Any" | "" => "".into(),
            value => value.to_ascii_lowercase(),
        },
        prep: if form.value(10) == "Any" {
            String::new()
        } else {
            form.value(10).into()
        },
    })
}
