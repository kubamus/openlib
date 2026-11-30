<img src="assets/icon.svg" width="64" height="64" alt="">

# OpenLib

OpenLib is a local desktop workstation for preparing a DJ library. Import your music, organize tracks into playlists, edit cue points and beatgrids, and export a portable library for another DJ application. The catalog lives in SQLite on your computer. Opening OpenLib requires no account.

## Run from source

Install Rust 1.92 or later and the Xcode Command Line Tools on macOS 14 or later. The Rust application uses the system WebKit view and native file dialogs. SQLite is bundled, and common audio formats are read directly in Rust. For analysis of legacy formats such as WMA, install FFmpeg and ffprobe. Playback format support depends on the installed macOS WebKit.

```sh
cargo run --locked --release
```

Use **Import Music** to choose audio files or use its dropdown to import a folder or an existing DJ library. Load the demo library to try the workstation with generated, playable tracks. Edits are saved in the OpenLib catalog. Export to a separate file to exchange data with a DJ application. A database backup saves your library metadata and playlist membership. Keep a separate copy of the audio files.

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

OpenLib reads and writes Rekordbox XML, Traktor NML, VirtualDJ database XML, Apple Music/iTunes XML, M3U/M3U8, CSV and legacy Serato crate files. Serato crates carry ordered file references. VirtualDJ XML carries track data, and M3U carries playlist order. Choose the active library, playlists, selected tracks, or the current table results when exporting. The preview shows track counts, unavailable paths, and format limitations. When you select a file to import, OpenLib detects its format and previews changes and conflicts. Existing values are kept by default, and reimporting the same file updates previously imported playlists.

Use **Export File** to save a portable file, then import it from your DJ app. Rekordbox XML carries supported track fields, cues and beatgrids in their standard XML fields. OpenLib adds custom tags and other extended metadata after your existing text in the Rekordbox **Comments** column. Keep the `OpenLib metadata v1` line intact if you plan to import that XML back into OpenLib.

Use **Update Rekordbox** to write comments, tags, and star ratings directly to existing tracks in the local Rekordbox 6 or 7 Collection. Preview the library, playlist, or selection and uncheck any changes you want to skip. Quit Rekordbox before applying. OpenLib matches existing Collection entries by full audio path and skips ambiguous matches. Tags appear in **Comments**, alongside any existing Rekordbox notes. Tracks without an OpenLib rating keep their Rekordbox stars. OpenLib saves an encrypted backup under `Rekordbox Sync Backups` in its data folder before updating the database. Reopen Rekordbox to see the changes.

## Key analysis

Open **Settings → Key analysis mode** to choose **Fast · Drone-v2** or **Performance · KeyMyna**. Drone-v2 is built in, selected by default, and analyzes up to the first five minutes. KeyMyna uses a separate local Python runtime and the official model weights. On Apple silicon, use **Copy setup command** in the app or run `sh scripts/setup-keymyna.sh` from the project. Setup requires Python 3.11 or 3.12 and downloads PyTorch and the model files. Analysis runs locally.

Use **Track → Analyze Missing Keys** to fill blank keys on existing tracks. To replace a particular key, choose **Re-analyze BPM, Key, or Grid** from the track menu and select Musical key.

## Build the Mac application

Run `./scripts/package-macos.sh` on macOS to create `dist/OpenLib.app` for the host architecture. The script signs the app ad hoc by default. Set `OPENLIB_SIGN_IDENTITY` to use a specific signing identity or `OPENLIB_ICON` to use a custom `.icns` file.

## Library workflows

- Browse, search, filter and bulk-edit tracks. Build manual or rule-based playlists, organize folders and favorites, compare playlists and save a revised order.
- Use **⌘click** to select individual tracks and **Shift-click** to select a range. Right-click a track or selected group to find actions such as **Add to Playlist**, **Play Next**, or **Reveal in Finder**. Press **⌘K** to find commands and playlists by name or category.
- Drop audio files from Finder onto a manual playlist to import and add them together. Drag tracks from the library onto a playlist to add existing tracks. Drag rows within an unfiltered playlist in playlist order to reorder it.
- OpenLib saves track details as you edit and recovers unfinished metadata drafts when you reopen the app. **Save now** lets you retry or review an edit that conflicts with a newer change. Track changes also flush on navigation and regular quit. OpenLib saves a copy of the current catalog before a library restore.
- Click **Next** in the deck or press **⌘⌥↓** to play the next track. Press **⌘⌥↑** for the previous track. Open **Queue** to reorder upcoming tracks, or right-click a track and choose **Play Next** to move it to the front of the queue.
- Choose **File → Import Tags and Ratings** to review updates to tracks already in your library. Use entries like `[{"filename":"Artist - Track.flac","tags":["Peak","Singalong"],"rating":4}]`. OpenLib matches the full filename, merges tags, and updates ratings with whole-star values from 1 to 5. Missing or null ratings keep the existing stars. Use **Undo** to revert the track changes in one step.
- Click **Prep** to show the hot cue pads and **Edit cues & grid** for the precision editor. Use **Full track** to seek and **Detail** to scrub under the playhead. Amber marks bars and blue-gray marks beats. Use the arrow keys for 10 ms steps or hold Shift for 1 ms steps. Select a hot cue pad to preview where it will be set or moved. Turn on **Snap to beat** to use the grid. Use **Set beat 1** to align the grid or **Edit grid** to edit tempo markers.
- OpenLib analyzes local files in the background to estimate BPM and key and draw waveforms. Open **View → Show Library Activity** to pause automatic analysis, view progress, or retry failed tracks. In the precision editor, **Options** lets you choose an RGB, 3-band, or single-color waveform. The same palette applies to the deck overview.
- Use preparation tools to preview metadata fixes and cue templates, find harmonically compatible tracks, and match a requested set list against your music. Cue templates can start at the first grid marker, the end of the track, or a named cue. Right-click a track to re-analyze existing BPM, key or beatgrid values.
- Monitor a folder for new tracks, review incoming files, and scan duplicate candidates by tags, file content or audio signature. In **Missing files**, choose **Relink from folder** to review and apply several path changes together. File tools also offer a preview before renaming, moving, or writing supported tags.

File interchange support is tested with synthetic fixtures. Compatibility with destination applications and hardware varies by format.

Open **Settings → Local API settings** to enable the optional loopback HTTP service. The panel shows the base URL and token controls.
