mod bulk;
mod commands;
mod markers;
#[cfg(debug_assertions)]
mod playback;
mod playlists;
#[cfg(debug_assertions)]
mod scale;
#[cfg(debug_assertions)]
mod smoke;

use commands::CommandEntry;
use playlists::append_rule;
#[cfg(debug_assertions)]
pub(super) use playback::{generate as generate_playback_library, run_playback};
#[cfg(debug_assertions)]
pub(super) use scale::{generate as generate_scale_library, run_scale};
#[cfg(debug_assertions)]
pub(super) use smoke::run_smoke;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString, NSWorkspace};
use objc2_foundation::{NSArray, NSString, NSURL};
use openlib::library::{AUDIO_EXTENSIONS, is_audio};
use rfd::{FileDialog, MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model};

use super::{
    CommandItem, Deck, EditorField, MainWindow, MenuOption, SpectrogramState, SpectrogramTick,
    Workflows, Workspace,
    table::format_specs,
    workspace::{
        Controller, Filters, array, choice_field, fold, manual, metadata_change, model, shown,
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
}

#[derive(Clone)]
pub(super) struct Form {
    kind: FormKind,
    title: String,
    description: String,
    fields: Vec<EditorField>,
    actions: Vec<String>,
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
    deck.on_analyze_waveform(move |id| action.analyze_selection(vec![id.to_string()], ""));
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
            ui.invoke_focus_table();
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
    workspace.on_filter_commands_category(move |cat_idx| {
        if let Some(ui) = this.ui() {
            let view = ui.global::<Workspace>();
            view.set_command_category_index(cat_idx);
            let query = view.get_command_query();
            this.filter_commands(query.as_str());
        }
    });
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
    let this = controller.clone();
    workspace.on_choose_menu_option(move |index| {
        let action = {
            let state = this.state().borrow();
            state.menu_actions.get(index.max(0) as usize).cloned()
        };
        if let Some(ui) = this.ui() {
            ui.global::<Workspace>().set_menu_open(false);
        }
        if let Some(action) = action
            && let Err(error) = this.command(&action)
        {
            this.notice(&format!("{error:#}"), true);
        }
    });
    let this = controller.clone();
    workspace.on_close_menu(move || {
        this.state().borrow_mut().menu_actions.clear();
        if let Some(ui) = this.ui() {
            ui.global::<Workspace>().set_menu_open(false);
            ui.invoke_focus_table();
        }
    });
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
            if let FormKind::Commands(ref entries) = form.kind {
                let mut cats = vec!["All commands".to_owned()];
                for entry in entries {
                    if !entry.category.is_empty() && !cats.contains(&entry.category) {
                        cats.push(entry.category.clone());
                    }
                }
                view.set_command_categories(model(cats.into_iter().map(Into::into).collect()));
                view.set_command_category_index(0);
            }
            self.state().borrow_mut().form = Some(form);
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
            ui.invoke_focus_table();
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

    fn choice_actions(&self, title: &str, actions: &[(&str, &'static str)]) {
        if let Some(ui) = self.ui() {
            let view = ui.global::<Workspace>();
            let items: Vec<MenuOption> = actions
                .iter()
                .map(|(name, command)| MenuOption {
                    label: (*name).into(),
                    action: (*command).into(),
                    danger: matches!(*command, "delete-playlist" | "delete-tracks"),
                })
                .collect();
            self.state().borrow_mut().menu_actions =
                actions.iter().map(|(_, cmd)| (*cmd).to_owned()).collect();
            view.set_menu_title(title.into());
            view.set_menu_items(model(items));
            view.set_menu_open(true);
        }
    }

    fn filter_commands(&self, query: &str) {
        let Some(ui) = self.ui() else {
            return;
        };
        let view = ui.global::<Workspace>();
        let cat_idx = view.get_command_category_index().max(0) as usize;
        let category = if cat_idx == 0 {
            String::new()
        } else {
            view.get_command_categories()
                .row_data(cat_idx)
                .map(|s| s.to_string())
                .unwrap_or_default()
        };
        let state = self.state().borrow();
        let Some(Form {
            kind: FormKind::Commands(entries),
            ..
        }) = &state.form
        else {
            return;
        };
        let matched = matching_commands(entries, query, &category);
        view.set_commands(model(
            matched
                .iter()
                .map(|entry| entry.label.as_str().into())
                .collect(),
        ));
        view.set_command_items(model(
            matched
                .into_iter()
                .map(|entry| CommandItem {
                    label: entry.label.as_str().into(),
                    hint: entry.hint.as_str().into(),
                    category: entry.category.as_str().into(),
                })
                .collect(),
        ));
    }

    fn choose_command(&self, index: usize) -> Result<()> {
        let Some(ui) = self.ui() else {
            return Ok(());
        };
        let view = ui.global::<Workspace>();
        let query = view.get_command_query();
        let cat_idx = view.get_command_category_index().max(0) as usize;
        let category = if cat_idx == 0 {
            String::new()
        } else {
            view.get_command_categories()
                .row_data(cat_idx)
                .map(|s| s.to_string())
                .unwrap_or_default()
        };
        let command = {
            let state = self.state().borrow();
            let Some(Form {
                kind: FormKind::Commands(entries),
                ..
            }) = &state.form
            else {
                return Ok(());
            };
            matching_commands(entries, query.as_str(), &category)
                .get(index)
                .map(|entry| entry.action.clone())
        };
        if let Some(command) = command {
            self.dismiss_form();
            self.command(&command)?;
        }
        Ok(())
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

    fn close_inspector(&self) {
        self.save_metadata();
        if let Some(ui) = self.ui() {
            let view = ui.global::<Workspace>();
            view.set_inspector_open(false);
            view.set_inspector_text_focused(false);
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
    /// "mixes", "details", "queue", "dismiss" (back to its resting state) or "hide".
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
        view.set_mixes_open(panel == "mixes");
        match panel {
            "details" => {
                view.set_inspector_open(true);
                self.render_inspector(true);
            }
            "mixes" | "hide" => {
                view.set_panel_open(panel == "mixes");
                view.invoke_save_pane_sizes();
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
            "inspect" | "inspect-playing" | "filters" | "select-all" | "clear-filters"
                | "toggle-mix-filter"
        ) && let Some(ui) = self.ui()
        {
            ui.global::<Workspace>().set_shelf("".into());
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
                    self.reveal_track(&id);
                    self.show_panel("details");
                    ui.global::<Workspace>().set_inspector_preparation(false);
                    self.render_inspector(true);
                    ui.invoke_reveal_cursor();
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
            "close-inspector" => {
                self.close_inspector();
                if let Some(ui) = self.ui() {
                    ui.invoke_focus_table();
                }
            }
            action if action.starts_with("panel:") => self.show_panel(&action["panel:".len()..]),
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
            "import-options" => self.choice_actions(
                "Import",
                &[
                    ("Import music files…", "import"),
                    ("Import a folder…", "import-folder"),
                    ("Import a DJ library…", "workflow:import"),
                    ("Import tags and ratings…", "workflow:tags"),
                    ("Load demo library", "demo"),
                ],
            ),
            "export-options" => self.choice_actions(
                "Export",
                &[
                    ("Export DJ library…", "workflow:export"),
                    ("Update Rekordbox…", "workflow:rekordbox"),
                    ("Back up library…", "workflow:backup"),
                ],
            ),
            "view-options" => {
                let can_undo = self.state().borrow().catalog.can_undo;
                let mut options = vec![
                    ("Track columns…", "track-columns"),
                    ("More filters…", "filters"),
                    ("Show mixes next", "panel:mixes"),
                    ("Show track details", "panel:details"),
                    ("Show playback queue", "panel:queue"),
                    ("Library activity", "activity"),
                ];
                if can_undo {
                    options.push(("Undo last library edit", "undo"));
                }
                self.choice_actions("View options", &options);
            }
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
            "playlist-options" => {
                let mut options = vec![
                    ("Edit playlist…", "edit-playlist"),
                    ("New playlist…", "new-playlist"),
                    ("Compare or merge playlists…", "compare"),
                    ("Toggle playlist favorite", "favorite-playlist"),
                    ("Export playlist…", "workflow:export"),
                    ("Delete playlist…", "delete-playlist"),
                ];
                if playlist.as_ref().is_some_and(manual) {
                    options.extend([
                        ("Sort playlist tracks…", "sort-playlist"),
                        ("Shuffle playlist tracks…", "shuffle-playlist"),
                        ("Save current sort…", "save-order"),
                    ]);
                }
                if playlist.as_ref().is_some_and(manual) && !ids.is_empty() {
                    options.extend([
                        ("Move selection up", "playlist-up"),
                        ("Move selection down", "playlist-down"),
                        ("Remove selected tracks", "playlist-remove"),
                    ]);
                }
                self.choice_actions("Playlist actions", &options);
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
                let state = self.state().borrow();
                let scope = if ids.is_empty() { &state.visible } else { &ids };
                let ids = scope
                    .iter()
                    .filter(|id| {
                        state
                            .catalog
                            .track(id)
                            .is_some_and(|track| track["incoming"] == true)
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                drop(state);
                ensure!(!ids.is_empty(), "No incoming tracks to review.");
                self.change(
                    "reviewIncoming",
                    json!({"ids":ids}),
                    "Incoming tracks marked as reviewed",
                );
            }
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
            "selection-actions" => {
                let mut actions = vec![
                    ("Add to playlist…", "add-to-playlist"),
                    ("Export selection…", "workflow:export"),
                    ("Play next", "play-next"),
                    ("Add to queue", "queue"),
                    ("Bulk edit…", "bulk-edit"),
                    ("Add or remove tags…", "tag-selection"),
                    ("Analyze selected tracks…", "analyze"),
                    ("Write audio tags…", "workflow:write-tags"),
                    ("Organize audio files…", "workflow:organize"),
                    ("Copy track titles", "copy-titles"),
                    ("Archive or restore selection", "archive"),
                    ("Remove from library…", "delete-tracks"),
                    ("Clear selection", "clear-selection"),
                ];
                if playlist.as_ref().is_some_and(manual) {
                    actions.insert(1, ("Remove from this playlist", "playlist-remove"));
                }
                match view.as_str() {
                    "incoming" => actions.push(("Mark incoming files reviewed", "review-incoming")),
                    "missing" => actions.push(("Relink from a folder", "workflow:relink")),
                    _ => {}
                }
                self.choice_actions("Track actions", &actions);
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
            "analyze" => {
                ensure!(!ids.is_empty(), "Select tracks first.");
                let mut form = Form::new(
                    FormKind::Analyze(ids),
                    "Analyze selected tracks",
                    "Fill missing values or replace one field.",
                    "Analyze",
                );
                form.fields.push(choice_field(
                    "Fields",
                    "Missing fields and waveform",
                    options(&[
                        "Missing fields and waveform",
                        "BPM",
                        "Musical key",
                        "Beat grid",
                        "BPM and key",
                        "BPM and grid",
                        "Key and grid",
                        "BPM, key and grid",
                    ]),
                ));
                self.show_form(form);
            }
            "analyze-inspected" => {
                let track = track.context("Select a track.")?;
                self.analyze_selection(vec![string(&track, "id").into()], "");
            }
            "analyze-now" => self.analyze_selection(ids, ""),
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
                self.analyze_selection(ids, "");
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
                self.analyze_selection(ids, "Missing keys only");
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
        let filters = self.state().borrow().filters.clone();
        let text = |value: Option<f64>| value.map(|value| value.to_string()).unwrap_or_default();
        let mut form = Form::new(
            FormKind::Filters,
            "Filter tracks",
            "Filters apply to the current collection and combine with search.",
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
                "Tags",
            ]),
        ));
        form.actions = options(&["Clear filters", "Save as smart playlist…"]);
        self.show_form(form);
    }

    pub(super) fn analyze_selection(&self, ids: Vec<String>, kind: &str) {
        self.dismiss_form();
        self.run_analysis(
            ids,
            match kind {
                "BPM" => vec!["bpm"],
                "Musical key" => vec!["key"],
                "Beat grid" => vec!["grid"],
                "BPM and key" => vec!["bpm", "key"],
                "BPM and grid" => vec!["bpm", "grid"],
                "Key and grid" => vec!["key", "grid"],
                "BPM, key and grid" => vec!["bpm", "key", "grid"],
                _ => Vec::new(),
            },
            kind == "Missing keys only",
        );
    }

    fn manage_tags(&self) {
        let this = self.clone();
        self.run_action("listTags", json!({}), move |result| match result {
            Ok(tags) => {
                let tags = array(&tags)
                    .iter()
                    .filter_map(|tag| tag.as_str().or_else(|| tag["name"].as_str()))
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                let mut form = Form::new(
                    FormKind::Actions(vec![]),
                    "Manage tags",
                    "Tag updates apply across the OpenLib library.",
                    "",
                );
                form.fields = vec![
                    choice_field(
                        "Existing tag",
                        "",
                        std::iter::once("Choose a tag".into()).chain(tags).collect(),
                    ),
                    text_field("New name", "", "Enter a tag name"),
                ];
                form.actions = options(&["Create", "Rename", "Delete"]);
                this.show_form(form);
            }
            Err(error) => this.notice(&format!("{error:#}"), true),
        });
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
                let filters = read_filters(&form)?;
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
            FormKind::Analyze(ids) => self.analyze_selection(ids.clone(), form.value(0)),
            FormKind::Compare(choices) => self.submit_comparison(&form, choices)?,
            FormKind::Commands(_) | FormKind::Report => self.dismiss_form(),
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
                    );
                    set_choice(&mut form.fields[1], "Smart playlist");
                } else if form.fields.len() > 5 {
                    form.fields.truncate(form.fields.len() - 3);
                }
                self.show_form(form);
            }
            FormKind::Bulk(_) => self.bulk_tag_choice(form, index)?,
            FormKind::SavePlayback { session: true, .. } => {
                self.dismiss_form();
                self.command("end-set-session")?;
            }
            FormKind::Filters => {
                if index == 0 {
                    self.dismiss_form();
                    self.command("clear-filters")?;
                } else {
                    self.apply_form_filters(read_filters(&form)?);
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
            FormKind::Actions(actions) if form.title == "Manage tags" && actions.is_empty() => {
                let name = form.value(1).to_owned();
                let old = form.value(0).to_owned();
                if index == 0 {
                    ensure!(!name.is_empty(), "Enter the new tag name.");
                    let this = self.clone();
                    self.run_action("createTag", json!({"name": name}), move |result| match result {
                        Ok(_) => {
                            this.notice("Tag created", false);
                            this.refresh();
                            this.manage_tags();
                        }
                        Err(error) => this.form_error(&format!("{error:#}")),
                    });
                } else {
                    ensure!(old != "Choose a tag", "Choose an existing tag.");
                    if index == 1 {
                        ensure!(!name.is_empty(), "Enter the new tag name.");
                        let this = self.clone();
                        let old_filter = old.clone();
                        let new_filter = name.clone();
                        self.run_action(
                            "renameTag",
                            json!({"name": old, "newName": name}),
                            move |result| match result {
                                Ok(_) => {
                                    {
                                        let mut state = this.state().borrow_mut();
                                        if fold(&state.filters.tag) == fold(&old_filter) {
                                            state.filters.tag = new_filter.clone();
                                        }
                                    }
                                    this.notice("Tag renamed", false);
                                    this.refresh();
                                    this.manage_tags();
                                }
                                Err(error) => this.form_error(&format!("{error:#}")),
                            },
                        );
                    } else {
                        self.confirm_styled(
                            "Delete tag?",
                            &format!("“{old}” will be removed from all tracks."),
                            "deleteTag",
                            json!({"name": old, "removeFromTracks": true}),
                            "Delete tag",
                            "Tag deleted",
                            true,
                        );
                    }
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

fn matching_commands<'a>(
    entries: &'a [CommandEntry],
    query: &str,
    category: &str,
) -> Vec<&'a CommandEntry> {
    let folded_query = fold(query.trim());
    let words: Vec<&str> = folded_query.split_whitespace().collect();
    let mut scored: Vec<(u8, usize, &'a CommandEntry)> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| category.is_empty() || entry.category == category)
        .filter_map(|(pos, entry)| {
            if words.is_empty() {
                return Some((0, pos, entry));
            }
            let label = fold(&entry.label);
            let hint = fold(&entry.hint);
            let kw = fold(&entry.keywords);
            let cat = fold(&entry.category);
            let matched = words.iter().all(|w| {
                label.contains(w) || hint.contains(w) || kw.contains(w) || cat.contains(w)
            });
            if !matched {
                return None;
            }
            let rank = if label == folded_query {
                0
            } else if label.starts_with(&folded_query) {
                1
            } else if words.iter().all(|w| label.contains(w)) {
                2
            } else {
                3
            };
            Some((rank, pos, entry))
        })
        .collect();
    scored.sort_by_key(|&(rank, pos, _)| (rank, pos));
    scored.into_iter().map(|(_, _, entry)| entry).collect()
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

fn read_filters(form: &Form) -> Result<Filters> {
    let bpm_min = metadata_change("bpm", form.value(0))?.as_f64();
    let bpm_max = metadata_change("bpm", form.value(1))?.as_f64();
    ensure!(
        !matches!((bpm_min, bpm_max), (Some(min), Some(max)) if min > max),
        "Minimum BPM must be at most maximum BPM."
    );
    Ok(Filters {
        bpm_min,
        bpm_max,
        key: form.value(2).into(),
        genre: form.value(3).into(),
        tag: form.value(4).into(),
        rating: metadata_change("rating", form.value(5))?.as_i64(),
        mix: None,
        missing: match form.value(7) {
            "Musical key" => "key".into(),
            "Any" | "" => "".into(),
            value => value.to_ascii_lowercase(),
        },
        prep: if form.value(6) == "Any" {
            String::new()
        } else {
            form.value(6).into()
        },
    })
}
