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

OpenLib reads and writes Rekordbox XML, Traktor NML, VirtualDJ database XML, Apple Music/iTunes XML, M3U/M3U8, CSV and legacy Serato crate files. Serato crates carry ordered file references. VirtualDJ XML carries track data, and M3U carries playlist order. The export result describes fields a target format cannot carry. For direct device use, validate the exported file with a copy of your destination library first.

Rekordbox XML carries supported track fields, cues and beatgrids in their standard XML fields. OpenLib adds custom tags and other extended metadata after your existing text in the Rekordbox **Comments** column. Keep the `OpenLib metadata v1` line intact if you plan to import that XML back into OpenLib.

## Build the Mac application

Run `./scripts/package-macos.sh` on macOS to create `dist/OpenLib.app` for the host architecture. The script signs the app ad hoc by default. Set `OPENLIB_SIGN_IDENTITY` to use a specific signing identity or `OPENLIB_ICON` to use a custom `.icns` file.

## Library workflows

- Browse, search, filter and bulk-edit tracks. Build manual or rule-based playlists, organize folders and favorites, compare playlists and save a revised order.
- Click **Next** in the deck or press **⌘⌥↓** to play the next track and open its details. Press **⌘⌥↑** for the previous track. OpenLib saves changed metadata when you close details or switch tracks.
- Choose **Import → Import tags from JSON** to add tags to tracks already in your library. The file must contain an array of entries like `[{"filename":"Artist - Track.flac","tags":["Peak","Singalong"]}]`. OpenLib matches the full filename, merges the tags, and lists filenames with zero or multiple matches. Use **Undo** to revert the track changes in one step.
- Click **Show waveform** below the deck timeline. Use **Full track** to seek and **Detail** to scrub under the playhead. Amber marks bars and blue-gray marks beats. Use the arrow keys for 10 ms steps or hold Shift for 1 ms steps. Select a hot cue pad to preview where it will be set or moved. Turn on **Snap to beat** to use the grid.
- OpenLib analyzes local files in the background to estimate BPM and key and draw waveforms. Open **Options** to choose an RGB, 3-band, or single-color waveform. The same palette applies to the deck overview. Use **Set beat 1** to align the grid or **Edit grid** to edit tempo markers.
- Use preparation tools to preview metadata fixes, generate cue templates, find harmonically compatible tracks, and match a requested set list against your music.
- Monitor a folder for new tracks, review incoming files, locate duplicate and missing entries, and relink moved audio. File tools offer a preview before renaming, moving, or writing supported tags.

File interchange support is tested with synthetic fixtures. Compatibility with destination applications and hardware varies by format.

The optional **Local API** panel under Library tools enables a loopback HTTP service for scripts on this computer. The panel shows the base URL and token controls.
