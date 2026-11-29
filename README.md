<img src="assets/icon.svg" width="64" height="64" alt="">

# OpenLib

OpenLib is a local desktop workstation for preparing a DJ library. Import your music, organize tracks into playlists, edit cue points and beatgrids, and export a portable library for another DJ application. The catalog lives in SQLite on your computer. Opening OpenLib requires no account.

## Run from source

Install Rust 1.92 or later and the Xcode Command Line Tools on macOS 14 or later. The Rust application uses the system WebKit view and native file dialogs. SQLite is bundled, and common audio formats are read directly in Rust. For analysis of legacy formats such as WMA, install FFmpeg and ffprobe. Playback format support depends on the installed macOS WebKit.

```sh
cargo run --locked --release
```

Use **Import music** to add local audio, or load the demo library to try the workstation with generated, playable tracks. Edits are saved in the OpenLib catalog. Export to a separate file to exchange data with a DJ application. A database backup saves your library metadata and playlist membership. Keep a separate copy of the audio files.

## Desktop data

OpenLib opens `library.sqlite` under `~/Library/Application Support/OpenLib` by default, including catalogs created by the earlier desktop app. It also recognizes the legacy lowercase `openlib` folder. Set `OPENLIB_DATA_DIR` before launching to use another folder. Close the earlier app before opening the same catalog in Rust. WebKit stores its interface preferences separately. Catalog metadata, playlists, waveform details and undo history continue to use the existing SQLite schema.

The catalog, audio analysis and folder watcher run on separate threads. Playback streams local audio with seek support through a loopback server.

## Tests

```sh
cargo test --locked
cargo run --locked -- --smoke-test
```

The smoke test exercises the macOS window with a disposable library and generated audio.

## Supported interchange

OpenLib reads and writes Rekordbox XML, Traktor NML, VirtualDJ database XML, Apple Music/iTunes XML, M3U/M3U8, CSV and legacy Serato crate files. Serato crates carry ordered file references. VirtualDJ XML carries track data, and M3U carries playlist order. Review the track count, unavailable audio paths and format limitations before saving an export. The import preview shows changes and conflicting fields. Existing field values are kept by default, and importing the same source file updates previously imported playlists.

Rekordbox XML carries supported track fields, cues and beatgrids in their standard XML fields. OpenLib adds custom tags and other extended metadata after your existing text in the Rekordbox **Comments** column. Keep the `OpenLib metadata v1` line intact if you plan to import that XML back into OpenLib.

For tracks already in Rekordbox, use **Playlist tools → Write tags and ratings for Rekordbox** in OpenLib. Preview and apply the playlist's Comment updates, then select the tracks together in Rekordbox and choose **Reload Tag**. OpenLib preserves the existing file comments and backs up each changed MP3, FLAC, or M4A. Rekordbox displays these labels and scores as text in **Comment**.

To set native Rating stars in Rekordbox 6 or 7 on macOS, choose **Playlist tools → Sync star ratings to Rekordbox**. Preview the matches, quit Rekordbox, and apply. OpenLib matches existing Collection entries by full audio path, skips unrated and ambiguous tracks, and saves an encrypted database backup in its data folder under `Rekordbox Rating Backups`. This is a local database edit. Reopen Rekordbox to see the ratings.

## Build the Mac application

Run `./scripts/package-macos.sh` on macOS to create `dist/OpenLib.app` for the host architecture. The script signs the app ad hoc by default. Set `OPENLIB_SIGN_IDENTITY` to use a specific signing identity or `OPENLIB_ICON` to use a custom `.icns` file.

## Library workflows

- Browse, search, filter and bulk-edit tracks. Build manual or rule-based playlists, organize folders and favorites, compare playlists and save a revised order.
- Click **Next** in the deck or press **⌘⌥↓** to play the next track and open its details. Press **⌘⌥↑** for the previous track. OpenLib saves changed metadata when you close details, switch tracks or quit.
- Choose **Import → Import tags and ratings from JSON** to update tracks already in your library. Use entries like `[{"filename":"Artist - Track.flac","tags":["Peak","Singalong"],"rating":4}]`. OpenLib matches the full filename, merges tags, and updates ratings with whole-star values from 1 to 5. Missing or null ratings keep the existing stars. Use **Undo** to revert the track changes in one step.
- Load a track to see its waveform across the deck. Click **Edit cues & grid** for the precision editor. Use **Full track** to seek and **Detail** to scrub under the playhead. Amber marks bars and blue-gray marks beats. Use the arrow keys for 10 ms steps or hold Shift for 1 ms steps. Select a hot cue pad to preview where it will be set or moved. Turn on **Snap to beat** to use the grid.
- OpenLib analyzes local files in the background to estimate BPM and key and draw waveforms. Open **Options** to choose an RGB, 3-band, or single-color waveform. The same palette applies to the deck overview. Use **Set beat 1** to align the grid or **Edit grid** to edit tempo markers.
- Use preparation tools to preview metadata fixes and cue templates, find harmonically compatible tracks, and match a requested set list against your music. Cue templates can start at the first grid marker, the end of the track, or a named cue. Right-click a track to re-analyze existing BPM, key or beatgrid values.
- Monitor a folder for new tracks, review incoming files, and scan duplicate candidates by tags, file content or audio signature. In **Missing files**, choose **Relink from folder** to review and apply several path changes together. File tools also offer a preview before renaming, moving, or writing supported tags.

File interchange support is tested with synthetic fixtures. Compatibility with destination applications and hardware varies by format.

The optional **Local API** panel under Library tools enables a loopback HTTP service for scripts on this computer. The panel shows the base URL and token controls.
