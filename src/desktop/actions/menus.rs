//! Right-click menus and the menus behind buttons.

use anyhow::{Context, Result, ensure};
use slint::{ComponentHandle, Model};

use super::super::filter_row;
use super::super::system::words;
use super::{
    Controller, Deck, MenuOption, Workflows, Workspace, icons, manual, model, reveal_file, string,
    title,
};

/// What the open menu acts on.
#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::desktop) enum MenuTarget {
    /// Commands of the app, which act on the selection and the current view.
    #[default]
    App,
    /// The selection, opened from the row at this place in the table.
    Track(i32),
    Playlist(String),
    Mix(String),
    Queue(i32),
    Pad(i32),
    Set(String),
    Slot(String),
    /// A track on the Maybe shelf of the open set.
    Maybe(String),
    /// The track that was on the deck when the menu opened.
    Deck(String),
    /// Presets of the Matches tab.
    Presets,
}

/// What decides the contents of the track menu.
#[derive(Clone, Copy, Default)]
struct TrackMenu<'a> {
    count: usize,
    /// The only track is loaded and playing.
    playing: bool,
    /// None of the tracks has its file.
    missing: bool,
    manual: bool,
    view: &'a str,
    /// A set is open, so tracks can be added to it.
    set_open: bool,
    /// Behind the selection bar's button instead of at the pointer.
    bar: bool,
}

pub(super) fn item(label: &str, action: &str) -> MenuOption {
    MenuOption {
        label: label.into(),
        action: action.into(),
        icon: icons::icon(action).into(),
        shortcut: shortcut(action).into(),
        danger: matches!(action, "delete-playlist" | "delete-tracks"),
        ..Default::default()
    }
}

fn shortcut(action: &str) -> &'static str {
    match action {
        "import" => "⌘O",
        "workflow:export" => "⌘E",
        "undo" => "⌘Z",
        "new-playlist" => "⌘N",
        "inspect" => "⌘I",
        "delete-tracks" => "⌫",
        _ => "",
    }
}

pub(super) fn section(option: MenuOption) -> MenuOption {
    MenuOption { section: true, ..option }
}

pub(super) fn enabled(option: MenuOption, enabled: bool) -> MenuOption {
    MenuOption { disabled: !enabled, ..option }
}

/// With its keys as they are called on this system.
fn shown(option: MenuOption) -> MenuOption {
    MenuOption { shortcut: words(&option.shortcut).as_ref().into(), ..option }
}

/// With the key that does the same in the table.
fn keyed(key: &str, option: MenuOption) -> MenuOption {
    MenuOption { shortcut: key.into(), ..option }
}

fn without_shortcut(option: MenuOption) -> MenuOption {
    MenuOption { shortcut: "".into(), ..option }
}

fn track_menu(menu: TrackMenu<'_>) -> (Vec<MenuOption>, Vec<MenuOption>) {
    let one = menu.count == 1;
    let found = !menu.missing;
    let mut items = Vec::new();
    if one && !menu.bar {
        items.push(if menu.playing {
            item("Pause", "pause")
        } else {
            enabled(item("Play", "play"), found)
        });
    }
    items.push(enabled(item("Play next", "play-next"), found));
    items.push(enabled(keyed("U", item("Add to queue", "queue")), found));
    items.push(section(keyed("P", item("Add to playlist…", "add-to-playlist"))));
    if menu.set_open {
        items.push(keyed("A", item("Add to the open set", "add-to-set")));
    }
    items.push(item("Create set…", "create-set"));
    items.push(item("Tags…", "tag-selection"));
    // Their keys open Track details, which is about one track.
    let scale = |key, label, action| {
        let option = MenuOption { opens: true, ..item(label, action) };
        if one { keyed(key, option) } else { option }
    };
    items.push(scale("R", "Rating", "rating-menu"));
    items.push(scale("E", "Energy", "energy-menu"));
    items.push(if one {
        item("Details", "inspect")
    } else {
        item("Edit details…", "bulk-edit")
    });
    if menu.manual {
        items.push(MenuOption {
            shortcut: "⌫".into(),
            ..item("Remove from this playlist", "playlist-remove")
        });
    }
    if one {
        items.push(section(keyed("S", item("Find matches", "find-matches"))));
        items.push(item("Find similar", "find-similar"));
        items.push(MenuOption { opens: true, ..item("Analyze", "analyze-menu") });
        items.push(enabled(item("Spectrogram", "spectrogram"), found));
    } else {
        items.push(section(MenuOption { opens: true, ..item("Analyze", "analyze-menu") }));
        items.push(item("New vibe from selection…", "new-vibe-selection"));
    }
    match menu.view {
        "incoming" => items.push(item("Mark as reviewed", "review-selected")),
        "missing" => items.push(item("Relink from a folder…", "workflow:relink")),
        _ => {}
    }
    if menu.bar {
        items.push(item("Export selection…", "workflow:export"));
    }
    items.push(section(MenuOption {
        opens: true,
        ..item(if one { "File" } else { "Files" }, "file-menu")
    }));
    items.push(item(
        if menu.view == "archive" { "Restore to library" } else { "Archive" },
        "archive",
    ));
    let delete = item("Remove from library…", "delete-tracks");
    items.push(if menu.manual {
        // Here ⌫ alone takes the track out of the playlist.
        MenuOption { shortcut: "⌘⌫".into(), ..delete }
    } else {
        delete
    });
    if menu.bar {
        items.push(section(item("Clear selection", "clear-selection")));
    }

    let mut files = Vec::new();
    if one {
        files.push(enabled(item("Load without playing", "load-deck"), found));
        files.push(section(enabled(item(&words("Reveal in Finder"), "reveal"), found)));
        if menu.missing {
            files.push(item("Relink…", "relink"));
        }
        files.push(item("Copy path", "copy-track-path"));
    }
    files.push(item(if one { "Copy title" } else { "Copy titles" }, "copy-titles"));
    files.push(section(enabled(item("Write tags to file…", "workflow:write-tags"), found)));
    files.push(enabled(item("Rename and move…", "workflow:organize"), found));
    (items, files)
}

/// The menu of the loaded track.
fn deck_menu(missing: bool, set_open: bool) -> Vec<MenuOption> {
    let opens = |label, action| MenuOption { opens: true, ..item(label, action) };
    let mut items = vec![
        item("Find matches", "find-matches"),
        item("Find similar", "find-similar"),
        section(enabled(item("Add to queue", "queue"), !missing)),
        item("Add to playlist…", "add-to-playlist"),
    ];
    if set_open {
        items.push(item("Add to the open set", "add-to-set"));
    }
    items.extend([
        section(opens("Rating", "rating-menu")),
        opens("Energy", "energy-menu"),
        item("Tags…", "tag-selection"),
        section(opens("Analyze", "analyze-menu")),
        keyed("⌘J", item("Show in the library", "show")),
        enabled(item(&words("Reveal in Finder"), "reveal"), !missing),
    ]);
    items
}

/// Everything that listens to the selected tracks.
fn analyze_menu(count: usize, missing: bool) -> Vec<MenuOption> {
    let mut items = vec![
        enabled(item("BPM, key, and beatgrid…", "analyze"), !missing),
        enabled(item("Vibe…", "analyze-vibe"), !missing),
    ];
    if count == 1 {
        items.push(item("Phrases…", "workflow:phrases"));
    }
    items
}

/// The next row that can be chosen, wrapping around. Stays put when there is none.
fn step(disabled: &[bool], from: i32, direction: i32) -> i32 {
    let count = disabled.len() as i32;
    if count == 0 {
        return -1;
    }
    let start = if from < 0 && direction < 0 { 0 } else { from };
    (1..=count)
        .map(|distance| (start + direction * distance).rem_euclid(count))
        .find(|&index| !disabled[index as usize])
        .unwrap_or(from)
}

pub(super) fn bind(workspace: &Workspace<'_>, controller: &Controller) {
    let this = controller.clone();
    workspace.on_choose_menu_option(move |index| this.choose_menu(false, index));
    let this = controller.clone();
    workspace.on_choose_sub_option(move |index| this.choose_menu(true, index));
    let this = controller.clone();
    workspace.on_close_menu(move || {
        this.state().borrow_mut().menu_target = MenuTarget::default();
        if let Some(ui) = this.ui() {
            ui.global::<Workspace>().set_menu_open(false);
            ui.invoke_return_focus();
        }
    });
    let this = controller.clone();
    workspace.on_open_context_menu(move |kind, id, index, x, y| {
        if let Err(error) = this.context_menu(kind.as_str(), id.as_str(), index, x, y) {
            this.notice(&format!("{error:#}"), true);
        }
    });
    let this = controller.clone();
    workspace.on_menu_step(move |sub, from, direction| {
        let disabled: Vec<bool> = this
            .menu_rows(sub)
            .iter()
            .map(|row| row.disabled)
            .collect();
        step(&disabled, from, direction)
    });
    let this = controller.clone();
    workspace.on_open_sub_menu(move |index| {
        let ids = {
            let state = this.state().borrow();
            match &state.menu_target {
                MenuTarget::Deck(id) => vec![id.clone()],
                _ => state.selected_ids(),
            }
        };
        let rows = match this.menu_rows(false).get(index.max(0) as usize) {
            Some(row) if row.action == "rating-menu" => this.rating_menu(&ids),
            Some(row) if row.action == "energy-menu" => this.energy_menu(&ids),
            Some(row) if row.action == "analyze-menu" => {
                let state = this.state().borrow();
                let mut tracks = ids.iter().filter_map(|id| state.catalog.track(id));
                analyze_menu(ids.len(), tracks.all(|track| track["missing"] == true))
            }
            _ => this.state().borrow().menu_files.clone(),
        };
        if let Some(ui) = this.ui() {
            ui.global::<Workspace>().set_menu_sub_items(model(rows.into_iter().map(shown).collect()));
        }
    });
}

impl Controller {
    fn menu_rows(&self, sub: bool) -> Vec<MenuOption> {
        self.ui().map_or_else(Vec::new, |ui| {
            let view = ui.global::<Workspace>();
            let rows = if sub { view.get_menu_sub_items() } else { view.get_menu_items() };
            rows.iter().collect()
        })
    }

    pub(super) fn show_menu(
        &self,
        title: &str,
        (items, files): (Vec<MenuOption>, Vec<MenuOption>),
        target: MenuTarget,
        pointer: Option<(f32, f32)>,
    ) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<Workspace>();
        {
            let mut state = self.state().borrow_mut();
            state.menu_target = target;
            state.menu_files.clone_from(&files);
        }
        view.set_menu_title(title.into());
        view.set_menu_items(model(items.into_iter().map(shown).collect()));
        view.set_menu_sub_items(model(files.into_iter().map(shown).collect()));
        view.set_menu_at_pointer(pointer.is_some());
        if let Some((x, y)) = pointer {
            view.set_menu_anchor_x(x);
            view.set_menu_anchor_y(y);
        }
        view.set_menu_open(true);
    }

    fn choose_menu(&self, sub: bool, index: i32) {
        let Some(ui) = self.ui() else { return };
        let Some(row) = usize::try_from(index)
            .ok()
            .and_then(|index| self.menu_rows(sub).into_iter().nth(index))
            .filter(|row| !row.disabled && !row.opens)
        else {
            return;
        };
        let view = ui.global::<Workspace>();
        let target = std::mem::take(&mut self.state().borrow_mut().menu_target);
        view.set_menu_open(false);
        ui.invoke_return_focus();
        let deck = ui.global::<Deck>();
        let action = row.action.as_str();
        match target {
            MenuTarget::Track(index) if action == "play" => view.invoke_play(index),
            MenuTarget::Track(_) if action == "pause" => deck.invoke_toggle(),
            MenuTarget::App | MenuTarget::Track(_) => {
                if let Err(error) = self.command(action) {
                    self.notice(&format!("{error:#}"), true);
                }
            }
            MenuTarget::Playlist(id) if action == "open" => view.invoke_navigate(id.into()),
            MenuTarget::Playlist(id) => view.invoke_playlist_command(id.into(), row.action),
            MenuTarget::Mix(id) => view.invoke_mix_command(id.into(), row.action),
            MenuTarget::Queue(index) => match action {
                "play" => deck.invoke_play_queued(index),
                "up" => deck.invoke_move_queued(index, -1),
                "down" => deck.invoke_move_queued(index, 1),
                _ => deck.invoke_remove_queued(index),
            },
            MenuTarget::Set(id) => self.set_command(&id, action),
            MenuTarget::Slot(id) => self.slot_command(&id, action),
            MenuTarget::Maybe(id) => self.maybe_command(&id, action),
            MenuTarget::Presets => self.preset_command(action),
            MenuTarget::Deck(id) => {
                if let Err(error) = self.deck_command(id, action) {
                    self.notice(&format!("{error:#}"), true);
                }
            }
            MenuTarget::Pad(slot) => match action {
                "edit" => {
                    if let Some(pad) = deck.get_pads().iter().find(|pad| pad.slot == slot) {
                        deck.invoke_edit_cue(deck.get_track_id(), pad.index);
                    }
                }
                "set" => deck.invoke_set_cue(slot, false),
                "loop" => deck.invoke_set_cue(slot, true),
                _ => deck.invoke_remove_cue(slot),
            },
        }
    }

    /// Acts on the track the menu was opened for, which the table need not show and which may no
    /// longer be on the deck. Only showing it changes the selection.
    fn deck_command(&self, id: String, action: &str) -> Result<()> {
        let path = {
            let state = self.state().borrow();
            let track = state.catalog.track(&id).context("Track no longer exists.")?;
            string(track, "path").to_owned()
        };
        match action {
            "find-matches" => self.mix_command(&id, "matches"),
            "find-similar" => self.mix_command(&id, "similar"),
            "queue" | "add-to-playlist" | "add-to-set" => self.mix_command(&id, action),
            "tag-selection" => self.bulk_form(vec![id], true),
            "analyze" => self.ask_analysis(vec![id]),
            "workflow:phrases" => {
                let Some(ui) = self.ui() else { return Ok(()) };
                if !ui.global::<Workflows>().get_busy() {
                    self.save_metadata();
                    ui.global::<Deck>().set_preparation_open(false);
                    ui.global::<Workflows>().invoke_show_for_track("phrases".into(), id.into());
                }
                Ok(())
            }
            "show" => {
                self.inspect_track(&id);
                Ok(())
            }
            "reveal" => reveal_file(&path),
            _ => {
                let ids = [id];
                let known = self.rate_command(action, &ids)?
                    || self.energy_command(action, &ids, None)?
                    || self.vibe_command(action, &ids, None)?;
                ensure!(known, "Unknown action: {action}");
                Ok(())
            }
        }
    }

    /// Counts and flags for the selection as it is now.
    fn selection_menu(&self, bar: bool) -> (String, (Vec<MenuOption>, Vec<MenuOption>)) {
        let playing = self.ui().and_then(|ui| {
            let deck = ui.global::<Deck>();
            deck.get_playing().then(|| deck.get_track_id())
        });
        let state = self.state().borrow();
        let ids = state.selected_ids();
        let mut tracks = ids.iter().filter_map(|id| state.catalog.track(id));
        let heading = match (ids.len(), tracks.clone().next()) {
            (1, Some(track)) => title(track).to_owned(),
            (count, _) => format!("{count} tracks"),
        };
        let menu = track_menu(TrackMenu {
            count: ids.len(),
            playing: ids.len() == 1 && playing.is_some_and(|id| id == ids[0].as_str()),
            missing: tracks.all(|track| track["missing"] == true),
            manual: state.current_playlist().is_some_and(manual),
            view: &state.view,
            set_open: self.sets().open_id().is_some(),
            bar,
        });
        (heading, menu)
    }

    fn context_menu(&self, kind: &str, id: &str, index: i32, x: f32, y: f32) -> Result<()> {
        let Some(ui) = self.ui() else { return Ok(()) };
        let view = ui.global::<Workspace>();
        if view.get_busy() {
            return Ok(());
        }
        let deck = ui.global::<Deck>();
        let (heading, items, target) = match kind {
            "track" => {
                let row = usize::try_from(index)
                    .ok()
                    .and_then(|index| self.state().borrow().visible.get(index).cloned())
                    .context("Track no longer exists.")?;
                // A click inside a selection of several keeps it.
                let alone = {
                    let state = self.state().borrow();
                    !state.selected.contains(&row)
                        || state.selected_ids().len() == 1 && state.cursor.as_ref() != Some(&row)
                };
                if alone {
                    self.select_id(&row);
                }
                let (heading, items) = self.selection_menu(false);
                (heading, items, MenuTarget::Track(index))
            }
            "deck" => {
                if id.is_empty() || deck.get_auditioning() {
                    return Ok(());
                }
                let state = self.state().borrow();
                let track = state.catalog.track(id).context("Track no longer exists.")?;
                let items = deck_menu(track["missing"] == true, self.sets().open_id().is_some());
                (title(track).to_owned(), (items, Vec::new()), MenuTarget::Deck(id.into()))
            }
            "filter" => {
                let mut items = Vec::new();
                if let Some(label) = filter_row::pin_label(id) {
                    items.push(item(&format!("Unpin {label}"), &format!("unpin:{id}")));
                }
                items.push(item("Customize filters…", "customize-filters"));
                ("Filter row".to_owned(), (items, Vec::new()), MenuTarget::App)
            }
            "incoming" => {
                let any = !self.state().borrow().incoming_ids().is_empty();
                let items = vec![
                    enabled(item("Mark all reviewed", "review-all-incoming"), any),
                    item("Watch a folder…", "workflow:watch"),
                ];
                ("Incoming".to_owned(), (items, Vec::new()), MenuTarget::App)
            }
            "playlist" => {
                let state = self.state().borrow();
                let list = id
                    .strip_prefix("playlist:")
                    .and_then(|id| state.catalog.playlist(id))
                    .context("Playlist no longer exists.")?;
                let items = playlist_menu(
                    list["isFolder"] == true,
                    manual(list),
                    list["favorite"] == true,
                );
                let heading = string(list, "name").to_owned();
                (heading, (items, Vec::new()), MenuTarget::Playlist(id.into()))
            }
            "mix" => {
                let state = self.state().borrow();
                let track = state.catalog.track(id).context("Track no longer exists.")?;
                let mut items = vec![
                    item("Play", "play"),
                    item("Play next", "play-next"),
                    item("Add to queue", "queue"),
                    item("Load without playing", "load"),
                    section(item("Add to playlist…", "add-to-playlist")),
                    section(MenuOption {
                        shortcut: "T".into(),
                        ..item("Preview transition…", "transition")
                    }),
                    item("Find matches", "matches"),
                    item("Find similar", "similar"),
                    item("Show in library", "show"),
                ];
                if self.sets().open_id().is_some() {
                    items.insert(5, item("Add to the open set", "add-to-set"));
                }
                (title(track).to_owned(), (items, Vec::new()), MenuTarget::Mix(id.into()))
            }
            "queue" => {
                let queue = deck.get_queue();
                let Some(row) = queue.row_data(index as usize) else {
                    return Ok(());
                };
                let items = vec![
                    item("Play", "play"),
                    section(enabled(item("Move up", "up"), index > 0)),
                    enabled(item("Move down", "down"), index as usize + 1 < queue.row_count()),
                    section(item("Remove from queue", "remove")),
                ];
                (row.title.into(), (items, Vec::new()), MenuTarget::Queue(index))
            }
            "pad" => {
                let Some(pad) = deck.get_pads().iter().find(|pad| pad.slot == index) else {
                    return Ok(());
                };
                let set = if pad.populated { "Move to playhead" } else { "Set cue at playhead" };
                let items = vec![
                    item(set, "set"),
                    item("Set 4-beat loop at playhead", "loop"),
                    section(enabled(item("Edit cue…", "edit"), pad.populated)),
                    enabled(item("Clear", "clear"), pad.populated),
                ];
                (format!("Hot cue {}", index + 1), (items, Vec::new()), MenuTarget::Pad(index))
            }
            _ => match self.set_menu(kind, id) {
                Some((heading, items, target)) => (heading, (items, Vec::new()), target),
                None => return Ok(()),
            },
        };
        self.show_menu(&heading, items, target, Some((x, y)));
        Ok(())
    }

    /// The menus that open under a button.
    pub(super) fn button_menu(&self, command: &str) {
        let (heading, items) = match command {
            "import-options" => (
                "Import".to_owned(),
                vec![
                    item("Import music files…", "import"),
                    item("Import a folder…", "import-folder"),
                    section(item("Import a DJ library…", "workflow:import")),
                    item("Import tags and ratings…", "workflow:tags"),
                    section(item("Load demo library", "demo")),
                ],
            ),
            "export-options" => (
                "Export".to_owned(),
                vec![
                    item("Export DJ library…", "workflow:export"),
                    #[cfg(target_os = "macos")]
                    item("Update Rekordbox…", "workflow:rekordbox"),
                    section(item("Back up library…", "workflow:backup")),
                ],
            ),
            "view-options" => {
                let mut items = vec![
                    item("Track columns…", "track-columns"),
                    item("More filters…", "filters"),
                    section(item("Show matches", "panel:matches")),
                    item("Show track details", "panel:details"),
                    item("Show playback queue", "panel:queue"),
                    section(item("Library activity", "activity")),
                ];
                if self.state().borrow().catalog.can_undo {
                    items.push(item("Undo last library edit", "undo"));
                }
                ("View options".to_owned(), items)
            }
            "playlist-options" => {
                let state = self.state().borrow();
                let list = state.current_playlist();
                let own_order = list.is_some_and(manual);
                let mut items = vec![
                    item("Edit playlist…", "edit-playlist"),
                    if list.is_some_and(|list| list["favorite"] == true) {
                        item("Remove from favorites", "favorite-playlist")
                    } else {
                        item("Add to favorites", "favorite-playlist")
                    },
                ];
                if own_order {
                    items.extend([
                        section(item("Sort tracks…", "sort-playlist")),
                        item("Shuffle tracks…", "shuffle-playlist"),
                        item("Save current sort…", "save-order"),
                    ]);
                }
                if own_order && !state.selected.is_empty() {
                    items.extend([
                        section(item("Move selection up", "playlist-up")),
                        item("Move selection down", "playlist-down"),
                        item("Remove selected tracks", "playlist-remove"),
                    ]);
                }
                if list.is_some_and(|list| list["isFolder"] != true) {
                    items.push(section(item("Create set…", "set-from-playlist")));
                    items.push(item("Energy, BPM and key…", "playlist-timeline"));
                }
                items.extend([
                    section(item("Compare or merge…", "compare")),
                    item("Export playlist…", "workflow:export"),
                    item("New playlist…", "new-playlist"),
                    section(item("Delete playlist…", "delete-playlist")),
                ]);
                ("Playlist actions".to_owned(), items)
            }
            _ => {
                let (heading, items) = self.selection_menu(true);
                self.show_menu(&heading, items, MenuTarget::App, None);
                return;
            }
        };
        self.show_menu(&heading, (items, Vec::new()), MenuTarget::App, None);
    }
}

fn playlist_menu(folder: bool, manual: bool, favorite: bool) -> Vec<MenuOption> {
    let mut items = vec![item("Open", "open"), item("Rename and edit…", "edit-playlist")];
    if !folder {
        items.push(item(
            if favorite { "Remove from favorites" } else { "Add to favorites" },
            "favorite-playlist",
        ));
        if manual {
            items.push(section(item("Sort tracks…", "sort-playlist")));
        }
        let compare = item("Compare or merge…", "compare");
        items.push(if manual { compare } else { section(compare) });
        items.push(item("Create set…", "set-from-playlist"));
        items.push(item("Energy, BPM and key…", "playlist-timeline"));
        items.push(without_shortcut(item("Export…", "workflow:export")));
    }
    items.push(section(item(
        if folder { "Delete folder…" } else { "Delete playlist…" },
        "delete-playlist",
    )));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actions(items: &[MenuOption]) -> Vec<&str> {
        items.iter().map(|item| item.action.as_str()).collect()
    }

    fn find<'a>(items: &'a [MenuOption], action: &str) -> &'a MenuOption {
        items.iter().find(|item| item.action == action).expect(action)
    }

    #[test]
    fn one_track_gets_the_whole_menu() {
        let (items, files) = track_menu(TrackMenu { count: 1, view: "library", ..Default::default() });
        assert_eq!(items.len(), 16);
        assert_eq!(items[0].label, "Play");
        assert_eq!(items.iter().filter(|item| item.section).count(), 3);
        assert!(items.iter().chain(&files).all(|item| !item.icon.is_empty() && !item.disabled));
        assert!(["analyze-menu", "rating-menu", "energy-menu", "file-menu"].iter().all(|action| find(&items, action).opens));
        assert!(find(&items, "delete-tracks").danger);
        assert!(!actions(&files).contains(&"relink"));
        assert!(!actions(&items).contains(&"add-to-set"));
        let (items, _) = track_menu(TrackMenu { count: 1, set_open: true, ..Default::default() });
        for (action, key) in [
            ("queue", "U"), ("add-to-playlist", "P"), ("add-to-set", "A"), ("find-matches", "S"),
            ("rating-menu", "R"), ("energy-menu", "E"),
        ] {
            assert_eq!(find(&items, action).shortcut, key);
        }

        let (items, _) = track_menu(TrackMenu { count: 1, playing: true, ..Default::default() });
        assert_eq!(items[0].action, "pause");
    }

    #[test]
    fn several_tracks_leave_out_what_needs_one() {
        let (items, files) = track_menu(TrackMenu { count: 3, manual: true, ..Default::default() });
        for action in ["play", "inspect", "spectrogram", "find-matches", "find-similar"] {
            assert!(!actions(&items).contains(&action), "{action}");
        }
        for action in ["reveal", "copy-track-path", "load-deck", "relink"] {
            assert!(!actions(&files).contains(&action), "{action}");
        }
        // Track details is about one track.
        assert!(find(&items, "rating-menu").shortcut.is_empty() && find(&items, "energy-menu").shortcut.is_empty());
        assert_eq!(find(&items, "playlist-remove").shortcut, "⌫");
        assert_eq!(find(&items, "delete-tracks").shortcut, "⌘⌫");
        assert_eq!(find(&files, "copy-titles").label, "Copy titles");

        let (bar, _) = track_menu(TrackMenu { count: 3, bar: true, ..Default::default() });
        assert!(actions(&bar).contains(&"workflow:export"));
        assert_eq!(actions(&bar).last(), Some(&"clear-selection"));
    }

    #[test]
    fn the_loaded_track_has_a_short_menu() {
        let items = deck_menu(false, false);
        assert_eq!(
            actions(&items),
            [
                "find-matches", "find-similar", "queue", "add-to-playlist", "rating-menu", "energy-menu",
                "tag-selection", "analyze-menu", "show", "reveal",
            ]
        );
        assert_eq!(items.iter().filter(|item| item.section).count(), 3);
        // The keys of the table would act on the table.
        let keys: Vec<_> = items.iter().map(|item| item.shortcut.as_str()).filter(|key| !key.is_empty()).collect();
        assert_eq!(keys, ["⌘J"]);
        assert!(items.iter().all(|item| !item.icon.is_empty() && !item.disabled));
        let items = deck_menu(true, true);
        assert!(actions(&items).contains(&"add-to-set"));
        assert!(find(&items, "queue").disabled && find(&items, "reveal").disabled);
    }

    #[test]
    fn a_missing_file_can_only_be_found_again() {
        let (items, files) = track_menu(TrackMenu { count: 1, missing: true, ..Default::default() });
        for action in ["play", "play-next", "queue", "spectrogram"] {
            assert!(find(&items, action).disabled, "{action}");
        }
        assert!(!find(&items, "add-to-playlist").disabled);
        assert!(find(&files, "reveal").disabled && !find(&files, "relink").disabled);
    }

    #[test]
    fn everything_that_analyzes_is_in_one_submenu() {
        let one = analyze_menu(1, false);
        assert_eq!(actions(&one), ["analyze", "analyze-vibe", "workflow:phrases"]);
        assert!(one.iter().all(|item| !item.icon.is_empty() && !item.disabled));
        assert_eq!(actions(&analyze_menu(3, false)), ["analyze", "analyze-vibe"]);
        // Phrases of a missing file can still be read.
        let missing: Vec<_> = analyze_menu(1, true).iter().map(|item| item.disabled).collect();
        assert_eq!(missing, [true, true, false]);
    }

    #[test]
    fn the_archive_offers_the_way_back() {
        let label = |view| {
            let (items, _) = track_menu(TrackMenu { count: 1, view, ..Default::default() });
            find(&items, "archive").label.clone()
        };
        assert_eq!(label("archive"), "Restore to library");
        assert_eq!(label("library"), "Archive");
    }

    #[test]
    fn the_keyboard_skips_disabled_rows_and_wraps() {
        let disabled = [true, false, true, false];
        assert_eq!(step(&disabled, -1, 1), 1);
        assert_eq!(step(&disabled, 1, 1), 3);
        assert_eq!(step(&disabled, 3, 1), 1);
        assert_eq!(step(&disabled, -1, -1), 3);
        assert_eq!(step(&[true, true], -1, 1), -1);
        assert_eq!(step(&[], -1, 1), -1);
    }
}
