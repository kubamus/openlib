use super::{Controller, Form, FormKind, manual, string};

#[derive(Clone)]
pub(super) struct CommandEntry {
    pub label: String,
    pub hint: String,
    pub category: String,
    pub keywords: String,
    pub action: String,
}

impl CommandEntry {
    pub(super) fn full(label: &str, hint: &str, category: &str, keywords: &str, action: &str) -> Self {
        Self {
            label: label.into(),
            hint: hint.into(),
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
        add("Update existing tracks in Rekordbox…", "Sync ratings & tags directly into your Rekordbox database", "Export & sync", "rekordbox database sync master.db metadata", "workflow:rekordbox");
        add("Back up library…", "Save a full catalog snapshot", "Export & sync", "backup snapshot sqlite save", "workflow:backup");
        add("Restore library backup…", "Replace the catalog from a saved backup", "Export & sync", "restore recover backup", "workflow:restore");

        // Library & Views
        add("New playlist…", "Create a manual playlist, smart playlist, or folder (⌘N)", "Library", "create folder smartlist", "new-playlist");
        add("Filter tracks…", "Filter by BPM range, musical key, rating, genre, tag, or missing metadata", "Library", "bpm key rating genre tag missing", "filters");
        if state.filters.active() || !state.query.trim().is_empty() {
            add("Save filters as smart playlist…", "Turn the current search and filters into a live smart playlist", "Library", "smartlist rules save filter", "smart-from-filter");
        }
        add("Track columns…", "Show, hide, reorder columns, or toggle compact row density", "Library", "table layout columns density compact", "track-columns");
        if state.catalog.can_undo {
            add("Undo last library edit", "Revert the most recent catalog change (⌘Z)", "Library", "revert undo", "undo");
        }
        add("Manage tags…", "Create, rename, or delete library vocabulary tags", "Library", "vocabulary tags rename delete", "manage-tags");
        add("Show track details", "Open or focus the Track details inspector (⌘I)", "Library", "inspector metadata info", "inspect");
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

        add("Save current view…", "Keep search, filters, sorting and table layout without a playlist", "Saved views", "working views preset layout save", "save-working-view");
        add("Manage saved views…", "Apply, rename, replace or delete view presets", "Saved views", "working views presets manage layout", "manage-working-views");

        // Track prep & Health
        add("Saved transitions…", "Open outgoing and incoming cue times for saved pairs", "Track prep", "transition pair blend exit entry notes", "workflow:transitions");
        add("Find mixable tracks…", "Discover harmonically and tempo-compatible tracks", "Track prep", "harmonic mixing camelot key bpm compatible", "workflow:mix");
        add("Generate cues from a template…", "Batch-create intro, drop, break, and outro cues or loops", "Track prep", "cue template loops batch markers", "workflow:cues");
        add("Match a set list…", "Paste a tracklist and match it against your library", "Track prep", "setlist tracklist match playlist", "workflow:setlist");
        add("Clean up metadata…", "Run batch text cleanup recipes on titles, artists, genres", "Track prep", "batch recipe cleanup titlecase regex split", "workflow:recipes");
        add("Analyze tracks with missing waveforms", "Compute waveforms, BPM, and keys for unanalyzed tracks", "Library health", "waveform bpm key analysis", "analyze-unanalyzed");
        add("Analyze missing musical keys", "Detect musical keys for tracks without a key", "Library health", "key detection drone myna", "missing-keys");
        add("Compare track versions…", "Compare alternate editions at the same playhead and mark a preferred version", "Track prep", "versions clean explicit intro extended favorite audition", "workflow:versions");
        add("Find duplicates", "Compare duplicate tracks by metadata, file content, or audio signature", "Library health", "duplicates fingerprint audio reconcile", "workflow:duplicates");
        add("Relink missing files…", "Locate moved audio files by filename or folder path", "Library health", "relink missing files path", "workflow:relink");
        add("Write audio file tags…", "Write catalog metadata into MP3, FLAC, and M4A ID3/Vorbis tags", "Library health", "id3 vorbis write file tags metadata", "workflow:write-tags");
        add("Organize and rename audio files…", "Move or rename audio files into structured folders", "Library health", "rename move organize folders files", "workflow:organize");
        add("Library activity", "Inspect background analysis progress and retry failed tracks", "Library health", "activity progress errors retry", "activity");

        // Settings & Help
        add("Library tools", "Open the full Library tools workspace", "Settings & help", "tools hub utilities", "workflow:tools");
        add("Settings…", "Configure Watch folder, Key analysis, Local API, and Backups (⌘,)", "Settings & help", "preferences settings config", "workflow:settings");
        add("Key analysis settings…", "Switch between Drone-v2 and KeyMyna key detection engines", "Settings & help", "drone keymyna key engine", "workflow:key");
        add("Local API settings…", "Enable and inspect the local HTTP API and bearer token", "Settings & help", "http api token curl automation", "workflow:api");
        add("Keyboard shortcuts", "View all keyboard shortcuts", "Settings & help", "hotkeys keybindings help", "shortcuts");

        if state.catalog.tracks.is_empty() {
            add("Load demo tracks", "Populate OpenLib with sample demo tracks to explore", "Import", "demo sample", "demo");
        }
        if state.view == "history" && !state.visible.is_empty() {
            add("Save history to playlist…", "Create a playlist from recently played tracks", "Library", "history playlist", "save-history");
        }
        if state.view == "incoming" && !state.visible.is_empty() {
            add("Quick review incoming tracks", "Audition, rate, tag, and file new tracks one at a time", "Library", "triage inbox incoming", "quick-review-incoming");
            add("Mark incoming tracks reviewed", "Clear the New badge on incoming tracks", "Library", "review incoming", "review-incoming");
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

        if let Some(id) = state.cursor.as_deref()
            && let Some(track) = state.catalog.track(id)
        {
            let missing = track["missing"] == true;
            if !missing {
                add("Load selected track without playing", "Cue the focused track onto the deck paused", "Selected tracks", "deck load cue", "load-deck");
                add("Show track spectrogram", "Inspect frequency spectrum and audio specs for the focused track", "Track prep", "spectrogram fft frequency shelf transcode", "spectrogram");
            }
            add("Copy the current track's file path", "Copy the audio file path on disk to clipboard", "Selected tracks", "path clipboard copy", "copy-track-path");
        }

        // Current playlist commands
        if let Some(playlist) = state.current_playlist() {
            add("Edit current playlist…", "Rename, change folder, or edit smart playlist rules", "Current playlist", "rename settings rules", "edit-playlist");
            if playlist["isFolder"] != true {
                add("Gig readiness check…", "Find missing audio, unprepared tracks and export changes", "Current playlist", "gig readiness check export missing cues versions set", "workflow:gig");
                add("Toggle current playlist favorite", "Pin or unpin this playlist in Favorites", "Current playlist", "favorite pin star", "favorite-playlist");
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

        commands.extend(state.working_views.iter().map(super::working_views::working_view_command));
        drop(state);
        self.show_form(Form::new(
            FormKind::Commands(commands),
            "Commands & playlists",
            "",
            "",
        ));
    }

    pub(super) fn keyboard_shortcuts(&self) {
        self.report(
            "Keyboard shortcuts",
            concat!(
                "WORKSPACE & COMMANDS\n",
                "⌘K   Open or close Commands & playlists\n",
                "⌘⇧K  Open a saved working view\n",
                "⌘F   Search the current collection (Esc to clear)\n",
                "⌘I   Toggle Track details inspector\n",
                "⌘J   Jump to and inspect playing track\n",
                "⌘[ / ⌘]   Navigate back / forward\n",
                "⌘O   Import audio files\n",
                "⌘E   Export DJ library\n",
                "⌘N   New playlist\n",
                "⌘,   Settings\n",
                "⌘Z   Undo last library edit\n",
                "⌘A   Select all visible tracks\n",
                "Esc  Clear search, close menu, modal, workflow, or Track details\n\n",
                "TRACK TABLE\n",
                "↑ / ↓   Move selection (hold Shift for range)\n",
                "Home / End / PgUp / PgDn   Jump through table\n",
                "Space   Play / pause deck\n",
                "Enter   Play focused track\n",
                "F2   Open Track details for focused track\n",
                "⌫   Remove from manual playlist (or library)\n",
                "⌥↑ / ⌥↓   Move selected tracks up/down in manual playlist\n\n",
                "DECK, CUES & PRECISION\n",
                "⌘⌥↑ / ⌘⌥↓   Previous / next track\n",
                "⌥← / ⌥→   Beat jump ±4 beats\n",
                "⌘← / ⌘→   Beat jump ±16 beats\n",
                "Pinch / ⌘+Scroll   Zoom detail waveform\n",
                "← / → / ↑ / ↓   Nudge ±10 ms in Precision (Shift: ±1 ms)\n",
                "1–8   Set or jump to hot cue\n",
                "Shift + 1–8   Move hot cue to playhead\n",
                "⌘ + 1–8   Clear hot cue\n",
                "Q   Toggle beat snapping"
            ),
        );
    }
}
