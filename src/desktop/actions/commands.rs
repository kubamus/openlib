use anyhow::Result;
use serde_json::json;
use slint::ComponentHandle;

use super::super::{CommandItem, ShortcutRow, ShortcutSection, Workspace, system::words};
use super::{Controller, Form, FormKind, fold, icons, manual, model, string};

/// The heights in `ui/command-palette.slint`.
const ROW: f32 = 34.0;
const HEADING: f32 = 30.0;
/// Playlists, and sets, listed before anything is typed. The sidebar shows them all, and typing finds the rest.
const PLAYLISTS_AT_REST: usize = 8;
const MOST_MATCHES: usize = 100;
/// The groups in the order they appear. What is selected or open comes first.
const GROUPS: [&str; 11] = [
    "Selected tracks",
    "Current playlist",
    "Library",
    "Sets",
    "Playlists",
    "Track prep",
    "Library health",
    "Tools",
    "Import",
    "Export & sync",
    "Settings & help",
];

#[derive(Clone)]
pub(super) struct CommandEntry {
    pub label: String,
    pub hint: String,
    pub shortcut: String,
    pub category: String,
    pub keywords: String,
    pub action: String,
}

impl CommandEntry {
    fn full(label: &str, hint: &str, category: &str, keywords: &str, action: &str) -> Self {
        let (hint, shortcut) = split_shortcut(hint);
        Self {
            label: label.into(),
            hint: hint.into(),
            shortcut: shortcut.into(),
            category: category.into(),
            keywords: keywords.into(),
            action: action.into(),
        }
    }
}

impl Controller {
    pub(super) fn command_palette(&self) {
        let state = self.state().borrow();
        let mut commands = Vec::new();
        let busy = self.ui().is_some_and(|ui| ui.global::<Workspace>().get_busy());
        let mut add = |label: &str, hint: &str, cat: &str, kw: &str, action: &str| {
            commands.push(CommandEntry::full(label, hint, cat, kw, action));
        };

        // Import
        add("Import music…", "Add audio files to your library (⌘O)", "Import", "audio add files open", "import");
        add("Import a folder…", "Scan a folder recursively for audio files", "Import", "directory scan recursive", "import-folder");
        add("Import a DJ library…", "Rekordbox XML, Traktor NML, VirtualDJ, iTunes, Serato, M3U, CSV", "Import", "rekordbox traktor serato vdj xml nml crate m3u csv", "workflow:import");
        add("Import tags and ratings…", "Match metadata from a JSON tags export", "Import", "json ratings metadata", "workflow:tags");
        add("Watch a folder…", "Auto-import new audio files dropped into a folder", "Import", "monitor auto incoming folder", "workflow:watch");

        // Export & sync
        add("Export DJ library…", "Export tracks & playlists to Rekordbox, Traktor, Serato, M3U, CSV (⌘E)", "Export & sync", "rekordbox traktor serato vdj m3u csv xml nml", "workflow:export");
        #[cfg(target_os = "macos")]
        add("Update existing tracks in Rekordbox…", "Sync ratings & tags directly into your Rekordbox database", "Export & sync", "rekordbox database sync master.db metadata", "workflow:rekordbox");
        add("Back up library…", "Save a full catalog snapshot", "Export & sync", "backup snapshot sqlite save", "workflow:backup");
        add("Restore library backup…", "Replace the catalog from a saved backup", "Export & sync", "restore recover backup", "workflow:restore");

        // Library & Views
        add("New playlist…", "Create a manual playlist, smart playlist, or folder (⌘N)", "Library", "create folder smartlist", "new-playlist");
        add("Filter tracks…", "Filter by BPM range, musical key, rating, genre, tag, or missing metadata", "Library", "bpm key rating genre tag missing", "filters");
        add("Filter by energy…", "One level, or a range", "Library", "energy level floor chill groove peak", "filter:energy");
        add("Filter by rating…", "One number of stars, or a range", "Library", "stars popularity hits popular known", "filter:rating");
        add("Customize filters…", "Which filters the row above the table has, and the BPM ranges", "Library", "pin unpin filter row toolbar order bpm ranges presets", "customize-filters");
        if state.filters.active() || !state.query.trim().is_empty() {
            add("Save filters as smart playlist…", "Turn the current search and filters into a live smart playlist", "Library", "smartlist rules save filter", "smart-from-filter");
        }
        add("Track columns…", "Show, hide, reorder columns, or toggle compact row density", "Library", "table layout columns density compact", "track-columns");
        add("Filter by vibe…", "Tracks that sound dark, driving, or like a vibe of yours", "Library", "vibe mood sound dark bright chilled driving hard smooth", "vibe-filter");
        add("New vibe from examples…", "Teach OpenLib a sound with a few tracks that have it", "Library", "vibe custom own examples similar", "new-vibe");
        if state.catalog.can_undo {
            add("Undo last library edit", "Revert the most recent catalog change (⌘Z)", "Library", "revert undo", "undo");
        }
        add("Manage tags…", "Create, rename, or delete library vocabulary tags", "Library", "vocabulary tags rename delete", "manage-tags");
        add("Show track details", "Open or focus the Track details inspector (⌘I)", "Library", "inspector metadata info", "inspect");
        add("Show matches", "Your tracks that fit, best first", "Library", "mixes next harmonic compatible mixable suggest suggestions panel", "panel:matches");
        add("Show playback queue", "Tracks lined up to play", "Library", "queue up next panel", "panel:queue");
        add("Search all tracks", "Jump to All tracks collection", "Library", "all tracks library", "library");
        add("Show incoming tracks", "Review newly watched or imported tracks", "Library", "incoming watch review", "incoming");
        add("Show missing audio files", "Inspect tracks whose files cannot be found on disk", "Library", "missing broken offline", "missing");
        add("Show archived tracks", "Browse archived tracks outside the active collection", "Library", "archive hidden", "archive-view");
        add("Show playback history", "Browse recently played tracks", "Library", "history played recent", "history");
        add(
            if state.session.is_some() { "Save set session…" } else { "Start set session" },
            if state.session.is_some() { "Save played tracks from the active set session as a playlist" } else { "Record tracks you play into a live set session" },
            "Library",
            "set session record playlist live",
            "set-session",
        );

        // Sets
        add("Sets", "Every set you are planning", "Sets", "set builder plan list", "sets");
        add("New set…", "Plan a set with slots to fill from the library", "Sets", "create plan setlist", "new-set");
        add("New set from a tracklist…", "Paste a tracklist or choose a file, and match it to your library", "Sets", "import match paste m3u csv txt setlist", "workflow:tracklist");
        if self.sets().open_id().is_some() {
            add("Show the open set", "Back to the set in the side panel", "Sets", "panel plan", "panel:set");
            add("Find a match for a slot…", "Tracks of yours that fit the marked or the next empty slot", "Sets", "suggest tracks suggestions mixable fit find fill mix recommend", "suggest-tracks");
            add("Energy curve…", "Plan how the energy of the open set rises and falls", "Sets", "shape target draw build peak", "set-curve");
            add("Energy, BPM and key of the open set…", "The whole set on one time line", "Sets", "timeline chart graph", "set-timeline");
            let (filled, empty) = self.sets().filled_and_empty();
            if empty > 0 {
                add("Fill empty slots…", "See which tracks would go in before anything changes", "Sets", "auto suggest gaps plan preview", "set-fill");
            }
            if filled > 1 {
                add("Play transitions", "Hear every mix of the open set, one after the other", "Sets", "highlights preview transition mix through listen", "set-play-transitions");
                add("Preview transition…", "Into the marked slot, or the one the keyboard was on", "Sets", "crossfade mix overlap hear try transition blend", "slot-transition");
            }
            if filled > 2 {
                add("Reorder for smoother mixes…", "See an order with fewer weak transitions first", "Sets", "sort arrange order weak transitions preview", "set-reorder");
            }
        }
        if !state.selected.is_empty() {
            add("Create set from the selected tracks…", "Start a set with the selection", "Sets", "selection new", "create-set");
            if self.sets().open_id().is_some() {
                add("Add selected tracks to the open set", "Goes in the marked slot, after it, or at the end (A)", "Sets", "selection fill slot", "add-to-set");
            }
        }
        if state.current_playlist().is_some_and(|list| list["isFolder"] != true) {
            add("Create set from this playlist…", "Start a set with the playlist’s tracks", "Sets", "playlist new", "set-from-playlist");
        }
        if !state.catalog.history.is_empty() {
            add("Create set from play history…", "Start a set with what you played, in order", "Sets", "history played new", "set-from-history");
            add("Energy, BPM and key of past sessions…", "What you played on one time line", "Library", "timeline chart graph history session", "session-timeline");
        }
        for set in self.sets().list() {
            add(string(&set, "name"), "Open set", "Sets", "set open", &format!("set:{}", string(&set, "id")));
        }

        // Track prep & Health
        add("Find matches", "Tracks that go well after the selected one", "Track prep", "mixable tracks suggest suggestions harmonic mixing camelot key bpm compatible", "find-matches");
        add("Find similar", "Tracks that sound like the selected one, at any BPM and key", "Track prep", "similar sound alike vibe close resembles", "find-similar");
        add("Generate cues from a template…", "Batch-create intro, drop, break, and outro cues or loops", "Track prep", "cue template loops batch markers", "workflow:cues");
        add("Match a set list…", "Paste a tracklist and match it against your library", "Track prep", "setlist tracklist match playlist", "workflow:setlist");
        add("Clean up metadata…", "Run batch text cleanup recipes on titles, artists, genres", "Track prep", "batch recipe cleanup titlecase regex split", "workflow:recipes");
        add("Analyze tracks with missing waveforms", "Compute waveforms, BPM, and keys for unanalyzed tracks", "Library health", "waveform bpm key analysis", "analyze-unanalyzed");
        add("Analyze missing musical keys", "Detect musical keys for tracks without a key", "Library health", "key detection drone myna", "missing-keys");
        add("Analyze every track without a vibe…", "How your tracks sound: dark or bright, chilled or driving", "Library health", "vibe mood sound listen analysis", "analyze-vibe-all");
        add("Suggest genres…", "For tracks without one, from tracks of yours that sound alike", "Library health", "genre missing vibe sound similar", "suggest-genres");
        add("Find duplicates", "Compare duplicate tracks by metadata, file content, or audio signature", "Library health", "duplicates fingerprint audio reconcile", "workflow:duplicates");
        add("Relink missing files…", "Locate moved audio files by filename or folder path", "Library health", "relink missing files path", "workflow:relink");
        add("Write audio file tags…", "Write catalog metadata into MP3, FLAC, and M4A ID3/Vorbis tags", "Library health", "id3 vorbis write file tags metadata", "workflow:write-tags");
        add("Organize and rename audio files…", "Move or rename audio files into structured folders", "Library health", "rename move organize folders files", "workflow:organize");
        add("Library activity", "Inspect background analysis progress and retry failed tracks", "Library health", "activity progress errors retry", "activity");

        // Settings & Help
        add("Prepare", "Mixing, sets, and analysis tools", "Tools", "library tools hub utilities mix set analysis", "shelf:prepare");
        add("Clean up", "File and metadata tools", "Tools", "library tools hub utilities missing duplicates health", "shelf:cleanup");
        add("Import & export", "Bring music in, send libraries out, and back up", "Tools", "library tools hub utilities transfer", "shelf:transfer");
        add("Settings…", "Configure Watch folder, Key analysis, Local API, and Backups (⌘,)", "Settings & help", "preferences settings config", "workflow:settings");
        add("Waveform look…", "Style, shape, and colors of every waveform", "Settings & help", "waveform style colors theme bars outline appearance", "waveform-look");
        add("Key analysis settings…", "Switch between Drone-v2 and KeyMyna key detection engines", "Settings & help", "drone keymyna key engine", "workflow:key");
        add("Tune energy estimates…", "Fit the estimates to tracks you know", "Settings & help", "energy scale reference calibrate", "workflow:energy");
        add("Vibe settings…", "The model, how it fits your library, and vibes of your own", "Settings & help", "vibe model download scale fit custom", "workflow:vibes");
        add("Stars and energy…", "What each star and energy level means, in your words", "Settings & help", "rating popularity words meaning names tooltip", "workflow:scale-words");
        add("Match settings…", "Learn from your sets, or start over", "Settings & help", "matches suggestions suggestion learning learn reset", "workflow:suggestions");
        add("Export diagnostics…", "A text file that helps to find a problem, without names or paths", "Settings & help", "log crash error bug report support", "workflow:diagnostics");
        add("Local API settings…", "Enable and inspect the local HTTP API and bearer token", "Settings & help", "http api token curl automation", "workflow:api");
        add("Keyboard shortcuts", "View all keyboard shortcuts", "Settings & help", "hotkeys keybindings help", "shortcuts");

        if state.catalog.tracks.is_empty() {
            add("Load demo tracks", "Populate OpenLib with sample demo tracks to explore", "Import", "demo sample", "demo");
        }
        if state.view == "history" && !state.visible.is_empty() {
            add("Save history to playlist…", "Create a playlist from recently played tracks", "Library", "history playlist", "save-history");
        }
        let review = state.review();
        if !review.ids.is_empty() && !busy {
            // The tracks its words are about, also when the selection changes under the open palette.
            let action = format!("review:{}", json!(review.ids));
            add(&review.label(), "Clear the New badge on incoming tracks", "Library", "review incoming", &action);
        }

        // Selected tracks commands
        if !state.selected.is_empty() {
            let hidden = state.selected.len().saturating_sub(
                state.visible.iter().filter(|id| state.selected.contains(*id)).count(),
            );
            add("Add selected tracks to playlist…", "Append selected tracks to a manual playlist", "Selected tracks", "playlist add", "add-to-playlist");
            add("Edit selected track metadata…", "Bulk edit artist, album, genre, rating, tags, or comment", "Selected tracks", "bulk edit metadata", "bulk-edit");
            add("Add or remove tags for selected tracks…", "Quickly tag or untag the current selection", "Selected tracks", "tag selection", "tag-selection");
            add("Export selected tracks…", "Export only the selected tracks to a DJ file", "Selected tracks", "export selection", "workflow:export");
            add("Analyze selected tracks…", "Analyze or re-analyze BPM, key, beatgrid, or waveform", "Selected tracks", "analyze reanalyze bpm key", "analyze");
            add("New vibe from selection…", "Teach OpenLib the sound the selected tracks share", "Selected tracks", "vibe custom own examples similar", "new-vibe-selection");
            add("Play selected tracks next", "Insert selected tracks at the front of Up Next", "Selected tracks", "queue play next", "play-next");
            add("Add selected tracks to playback queue", "Append selected tracks to the Up Next queue", "Selected tracks", "queue append", "queue");
            add("Copy selected track titles", "Copy artist – title list to clipboard", "Selected tracks", "copy clipboard titles", "copy-titles");
            if state.current_playlist().is_some_and(manual) {
                add("Remove selected tracks from playlist", "Remove selection from this manual playlist", "Selected tracks", "remove playlist", "playlist-remove");
            }
            add(
                if state.view == "archive" { "Restore selected tracks to library" } else { "Archive selected tracks" },
                if state.view == "archive" { "Return archived tracks to your active library" } else { "Move selected tracks out of the active library into Archive" },
                "Selected tracks",
                "archive restore",
                "archive",
            );
            add("Remove selected tracks from the library…", "Delete tracks from OpenLib catalog (audio files stay on disk)", "Selected tracks", "delete remove library", "delete-tracks");
            add("Clear track selection", "Deselect all selected tracks", "Selected tracks", "deselect clear", "clear-selection");
            if hidden > 0 {
                add("Clear hidden track selection", "Keep only tracks visible in the current filter", "Selected tracks", "hidden selection clear", "clear-hidden-selection");
            }
        }

        // On the selection, or else on the track at the cursor.
        if !state.selected.is_empty() || state.cursor.is_some() {
            add("Estimate energy…", "From rhythm, bass and brightness. Your own values are kept", "Selected tracks", "energy analyze level", "energy-estimate");
            add("Analyze vibe…", "How they sound: dark or bright, chilled or driving", "Selected tracks", "vibe mood sound listen analysis", "analyze-vibe");
            add("Copy energy to stars or comment…", "So other DJ apps can show it", "Selected tracks", "energy rating export E07", "energy-copy");
            for level in 1..=10 {
                add(&format!("Set energy to {level}"), "", "Selected tracks", "energy level", &format!("energy:{level}"));
            }
            let (clear, estimates) = self.energy_offers(&state);
            if clear {
                add("Clear energy", "Removes set values and estimates", "Selected tracks", "energy level remove", "energy:clear");
            }
            if estimates {
                add("Use estimates", "Goes back from the energy you set to the estimate", "Selected tracks", "energy level estimate reset", "energy:estimates");
            }
        }

        if let Some(id) = state.cursor.as_deref()
            && let Some(track) = state.catalog.track(id)
        {
            let missing = track["missing"] == true;
            if !missing {
                add("Load selected track without playing", "Cue the focused track onto the deck paused", "Selected tracks", "deck load cue", "load-deck");
                add("Show track spectrogram", "Inspect frequency spectrum and audio specs for the focused track", "Track prep", "spectrogram fft frequency shelf transcode", "spectrogram");
            }
            add("Open phrase prep…", "Analyze song sections, phrases, vocal timing and mix anchors", "Track prep", "song structure vocal phrase mix section", "workflow:phrases");
            add("Copy the current track's file path", "Copy the audio file path on disk to clipboard", "Selected tracks", "path clipboard copy", "copy-track-path");
        }

        // Current playlist commands
        if let Some(playlist) = state.current_playlist() {
            add("Edit current playlist…", "Rename, change folder, or edit smart playlist rules", "Current playlist", "rename settings rules", "edit-playlist");
            if playlist["isFolder"] != true {
                add("Toggle current playlist favorite", "Pin or unpin this playlist in Favorites", "Current playlist", "favorite pin star", "favorite-playlist");
                add("Energy, BPM and key of this playlist…", "The whole playlist on one time line", "Current playlist", "timeline chart graph", "playlist-timeline");
                add("Compare or merge playlists…", "Find shared, unique, or combined tracks across playlists", "Current playlist", "compare merge diff union intersection", "compare");
            }
            if manual(playlist) {
                add("Sort current playlist…", "Save a permanent track order by title, artist, BPM, key, or rating", "Current playlist", "sort order reorder", "sort-playlist");
                add("Shuffle current playlist…", "Randomize the track order of this playlist", "Current playlist", "shuffle random", "shuffle-playlist");
                if !state.sort.is_empty() {
                    add("Save current sort to playlist…", "Persist the current table sort order into this playlist", "Current playlist", "save sort order", "save-order");
                }
            }
        }

        // Playlists navigation
        for playlist in &state.catalog.playlists {
            let name = string(playlist, "name");
            let kind = if playlist["isFolder"] == true {
                "Folder"
            } else if manual(playlist) {
                "Manual playlist"
            } else {
                "Smart playlist"
            };
            add(
                name,
                &format!("Open {kind}"),
                "Playlists",
                &format!("playlist open {kind}"),
                &format!("playlist:{}", string(playlist, "id")),
            );
        }

        drop(state);
        self.show_form(Form::new(
            FormKind::Commands(commands),
            "Commands & playlists",
            "",
            "",
        ));
    }

    pub(super) fn filter_commands(&self, query: &str) {
        let Some(ui) = self.ui() else { return };
        let state = self.state().borrow();
        let Some(Form { kind: FormKind::Commands(entries), .. }) = &state.form else {
            return;
        };
        ui.global::<Workspace>()
            .set_command_items(model(palette_rows(entries, query)));
    }

    pub(super) fn choose_command(&self, index: usize) -> Result<()> {
        let Some(ui) = self.ui() else { return Ok(()) };
        let query = ui.global::<Workspace>().get_command_query();
        let command = {
            let state = self.state().borrow();
            let Some(Form { kind: FormKind::Commands(entries), .. }) = &state.form else {
                return Ok(());
            };
            listed_commands(entries, &query)
                .get(index)
                .map(|entry| entry.action.clone())
        };
        if let Some(command) = command {
            self.dismiss_form();
            self.command(&command)?;
        }
        Ok(())
    }

    pub(super) fn keyboard_shortcuts(&self) {
        self.show_form(Form::new(FormKind::Shortcuts, "Keyboard shortcuts", "", ""));
    }
}

/// "Add audio files (⌘O)" is the hint "Add audio files" and the shortcut "⌘O".
fn split_shortcut(hint: &str) -> (&str, &str) {
    hint.strip_suffix(')')
        .and_then(|rest| rest.rsplit_once(" ("))
        .filter(|(_, keys)| keys.contains(['⌘', '⌥', '⇧', '⌃']))
        .unwrap_or((hint, ""))
}

/// What ⌘K lists, in order. Both the rows and the choice come from here.
fn listed_commands<'a>(entries: &'a [CommandEntry], query: &str) -> Vec<&'a CommandEntry> {
    let query = fold(query.trim());
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        let group = |entry: &CommandEntry| {
            GROUPS
                .iter()
                .position(|name| *name == entry.category)
                .unwrap_or(GROUPS.len())
        };
        let (mut playlists, mut sets) = (0, 0);
        let mut listed: Vec<_> = entries
            .iter()
            .filter(|entry| {
                let seen = if entry.category == "Playlists" {
                    &mut playlists
                } else if entry.action.starts_with("set:") {
                    &mut sets
                } else if entry.action.starts_with("energy:") {
                    // Eleven more rows. Typing "energy" finds them.
                    return false;
                } else {
                    return true;
                };
                *seen += 1;
                *seen <= PLAYLISTS_AT_REST
            })
            .collect();
        listed.sort_by_key(|entry| group(entry));
        return listed;
    }
    let mut ranked: Vec<(u8, &CommandEntry)> = entries
        .iter()
        .filter_map(|entry| {
            let label = fold(&entry.label);
            let rest = [&entry.hint, &entry.keywords, &entry.category].map(|text| fold(text));
            if !words
                .iter()
                .all(|word| label.contains(word) || rest.iter().any(|text| text.contains(word)))
            {
                return None;
            }
            let rank = if label == query {
                0
            } else if label.starts_with(&query) {
                1
            } else if words.iter().all(|word| label.contains(word)) {
                2
            } else {
                3
            };
            Some((rank, entry))
        })
        .collect();
    ranked.sort_by_key(|&(rank, _)| rank);
    ranked.truncate(MOST_MATCHES);
    ranked.into_iter().map(|(_, entry)| entry).collect()
}

/// Groups have headings until something is typed. Then each row names its own group.
fn palette_rows(entries: &[CommandEntry], query: &str) -> Vec<CommandItem> {
    let grouped = query.trim().is_empty();
    let mut group = "";
    let mut top = 0.0;
    listed_commands(entries, query)
        .into_iter()
        .map(|entry| {
            let starts = grouped && entry.category != group;
            group = &entry.category;
            let item = CommandItem {
                label: entry.label.as_str().into(),
                hint: entry.hint.as_str().into(),
                shortcut: words(&entry.shortcut).as_ref().into(),
                icon: icons::icon(&entry.action).into(),
                category: if grouped { "" } else { group }.into(),
                heading: if starts { group } else { "" }.into(),
                top,
            };
            top += ROW + if starts { HEADING } else { 0.0 };
            item
        })
        .collect()
}

pub(super) fn shortcut_sections() -> Vec<ShortcutSection> {
    SHORTCUTS
        .iter()
        .map(|(title, column, rows)| ShortcutSection {
            title: (*title).into(),
            column: *column,
            rows: model(
                rows.iter()
                    .map(|(keys, label)| ShortcutRow {
                        label: words(label).as_ref().into(),
                        keys: words(keys).as_ref().into(),
                    })
                    .collect(),
            ),
        })
        .collect()
}

type ShortcutGroup = (&'static str, i32, &'static [(&'static str, &'static str)]);

/// Title, column, and the keys with what they do.
const SHORTCUTS: &[ShortcutGroup] = &[
    ("Anywhere", 0, &[
        ("⌘K", "Go to anything"),
        ("⌘F", "Search this list"),
        ("⌘I", "Show or hide Track details"),
        ("⌘J", "Show the playing track"),
        ("⌃⌘S", "Show or hide the sidebar"),
        ("⌘[  ⌘]", "Back and forward"),
        ("⌘O", "Import audio files"),
        ("⌘E", "Export DJ library"),
        ("⌘N", "New playlist"),
        ("⌘,", "Settings"),
        ("⌘Z", "Undo the last library edit, or set edit"),
        ("⇧⌘Z", "Redo a set edit"),
        ("⌘A", "Select every visible track"),
        ("F6  ⇧F6", "Go to the next or previous area"),
        ("⇧F10  ⌃Return", "Open the item’s menu"),
        ("Esc", "Close what is in front"),
    ]),
    ("Track table", 1, &[
        ("↑  ↓", "Move, with ⇧ to select a range"),
        ("Home  End  PgUp  PgDn", "Jump through the table"),
        ("⌘↑  ⌘↓", "Move without selecting"),
        ("⌘Return", "Add or remove from the selection"),
        ("Space", "Play or pause"),
        ("Return", "Play the focused track"),
        ("F2", "Open Track details"),
        ("T", "Edit tags"),
        ("U", "Add to the queue"),
        ("P", "Add to a playlist"),
        ("S", "Find matches"),
        ("R", "Rate in Track details"),
        ("E", "Set the energy in Track details"),
        ("A", "Add to the open set"),
        ("⌫", "Remove from playlist or library"),
        ("⌥↑  ⌥↓", "Move tracks in a playlist or queue"),
        ("←  →", "Column width, on a heading"),
    ]),
    ("Energy in Track details", 0, &[
        ("←  →", "Lower or higher"),
        ("Return", "Agree with the estimate"),
        ("⌫", "Clear"),
    ]),
    ("Set", 0, &[
        ("Return", "Add the next track at this slot"),
        ("⌥↑  ⌥↓", "Move the slot"),
        ("S", "Find a match for the slot"),
        ("T", "Preview the transition into the slot"),
        ("M", "Move to Maybe, or put back"),
        ("P", "Pin, so automatic changes leave it alone"),
        ("⌫", "Remove"),
    ]),
    ("Matches", 0, &[
        ("Space", "Play the chosen track"),
        ("Return", "Add it to the queue, or put it in the slot"),
        ("←  →", "Slot before and after"),
        ("T", "Preview the transition"),
        ("A", "Add to the open set"),
    ]),
    ("Transition preview", 0, &[
        ("Space", "Play or pause, or play the chosen track"),
        ("←  →", "On a wave: mix point by a bar"),
        ("⇧←  ⇧→", "On a wave: mix point by a beat"),
        ("⇧ with ←  →", "On the nudge: by 10 ms"),
        ("Return", "In the list: put the track into the preview"),
    ]),
    ("Fill and reorder", 0, &[
        ("Space", "Play the track"),
        ("Return", "Fill the slot, or leave it empty"),
    ]),
    ("Energy curve", 0, &[
        ("←  →", "Choose a point, or a track in a timeline"),
        ("↑  ↓", "Energy up or down by 0.5"),
        ("⌥←  ⌥→", "Move the point in time"),
        ("A", "Add a point"),
        ("⌫", "Remove the point"),
    ]),
    ("Deck and cues", 1, &[
        ("⌘⌥↑  ⌘⌥↓", "Previous and next track"),
        ("⌥←  ⌥→", "Jump 4 beats"),
        ("⌘←  ⌘→", "Jump 16 beats"),
        (",  .", "Previous and next section"),
        ("Pinch  ⌘ scroll", "Zoom the detail waveform"),
        ("←  →  ↑  ↓", "Nudge 10 ms in cues, with ⇧ 1 ms"),
        ("1–8", "Set or jump to a hot cue"),
        ("⇧1–8", "Move a hot cue to the playhead"),
        ("⌘1–8", "Clear a hot cue"),
        ("Q", "Snap to beats"),
    ]),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn entries() -> Vec<CommandEntry> {
        let mut all = vec![
            CommandEntry::full("Import music…", "Add audio files (⌘O)", "Import", "open", "import"),
            CommandEntry::full("New playlist…", "Create one (⌘N)", "Library", "smartlist", "new-playlist"),
            CommandEntry::full("Track columns…", "Show or hide (table only)", "Library", "layout", "track-columns"),
            CommandEntry::full("Analyze selected tracks…", "BPM and key", "Selected tracks", "", "analyze"),
        ];
        all.extend((0..12).map(|n| {
            CommandEntry::full(&format!("Set {n}"), "Open Manual playlist", "Playlists", "", &format!("playlist:{n}"))
        }));
        all
    }

    #[test]
    fn shortcuts_leave_the_hint_and_other_brackets_stay() {
        let all = entries();
        assert_eq!((all[0].hint.as_str(), all[0].shortcut.as_str()), ("Add audio files", "⌘O"));
        assert_eq!((all[2].hint.as_str(), all[2].shortcut.as_str()), ("Show or hide (table only)", ""));
    }

    #[test]
    fn at_rest_groups_follow_their_order_and_rows_stack() {
        let rows = palette_rows(&entries(), " ");
        let headings: Vec<_> = rows
            .iter()
            .filter(|row| !row.heading.is_empty())
            .map(|row| row.heading.as_str())
            .collect();
        assert_eq!(headings, ["Selected tracks", "Library", "Playlists", "Import"]);
        assert_eq!(rows.len(), 4 + PLAYLISTS_AT_REST);
        assert_eq!(rows[1].top, ROW + HEADING);
        assert_eq!(rows[2].top, 2.0 * (ROW + HEADING));
        assert!(rows.iter().all(|row| row.category.is_empty()));
    }

    #[test]
    fn typing_ranks_labels_first_and_the_choice_matches_the_rows() {
        let all = entries();
        let rows = palette_rows(&all, "playlist");
        assert_eq!(rows[0].label, "New playlist…");
        assert_eq!(rows.len(), 13);
        assert!(rows.iter().all(|row| row.heading.is_empty() && !row.category.is_empty()));
        for (row, entry) in rows.iter().zip(listed_commands(&all, "playlist")) {
            assert_eq!(row.label.as_str(), entry.label);
        }
        assert_eq!(listed_commands(&all, "NEW playlist").len(), 1);
        assert!(listed_commands(&all, "nothing like this").is_empty());
    }
}
