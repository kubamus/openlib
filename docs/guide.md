# OpenLib guide

How each part of OpenLib works. For a short overview, see the [README](../README.md).

## Getting music in

Use **Import Music** to choose audio files. Open the adjacent **⋯** button to import a folder, a DJ library, or tags and ratings. Load the demo library to try the workstation with generated, playable tracks. Edits are saved in the OpenLib catalog. Export to a separate file to exchange data with a DJ application. A database backup saves your library metadata and playlist membership. Keep a separate copy of the audio files.

Common audio formats are read directly. To analyze older formats such as WMA, install FFmpeg and ffprobe. On a Mac the deck plays the formats that macOS supports. On Windows it plays the formats that OpenLib reads directly.

## Library workflows

- Browse, filter, rate, and bulk-edit tracks. **View → Track Columns** controls column visibility, order, width, and row density. Drag the sidebar and Track Details edges to resize them. Build manual or rule-based playlists, merge or compare them, and sort, shuffle, or save their track order.
- Use **⌘click** to select individual tracks and **Shift-click** to select a range. Right-click a track or selected group to find **Add to Playlist**, **Play Next**, or **Reveal in Finder**. Press **⌘K** to find a command or playlist, or **⌘F** to search the current collection. This guide names the keys of a Mac. On Windows use **Ctrl** for **⌘** and **Alt** for **⌥**, and **Ctrl+B** to hide the sidebar. The app shows the right keys.
- Point at a row for its two buttons at the right end: **Add to queue**, or to the open set, and **⋯** for the row's menu. With the keyboard in the table, **U** adds the selection to the queue, **P** adds it to a playlist, **S** finds matches, **T** edits tags, and **R** and **E** open Track Details on the rating and the energy. **Esc** goes back to the table.
- The deck rates the loaded track with its stars, whatever is selected in the table. **⋯** beside them, or a right-click on the title or the cover, has more for that track, such as **Find matches**, **Add to queue**, **Energy** and **Show in the library**. In a small window the stars are in that menu, under **Rating**.
- Drop files from Finder or File Explorer into the workspace or directly onto a manual playlist. Drag tracks to the deck to load them or to **Queue** to add them. Drag rows within an unfiltered manual playlist to reorder them.
- OpenLib saves track details as you edit and recovers unfinished metadata drafts when you reopen the app. **Save** lets you retry an edit. If another action changed the same value, review the stored value before editing again. Track changes also flush on navigation and regular quit. OpenLib saves a copy of the current catalog before a library restore.
- Click **Next** in the deck or press **⌘⌥↓** to play the next track. Press **⌘⌥↑** for the previous track. Open **Queue** to reorder upcoming tracks, or right-click a track and choose **Play Next**. Use **Playback → Start Set Session** to collect tracks in first-play order or **Save Playback History** to create a playlist from recent plays.
- Choose **File → Import Tags and Ratings** to review updates to tracks already in your library. Use entries like `[{"filename":"Artist - Track.flac","tags":["Peak","Singalong"],"rating":4}]`. OpenLib matches the full filename, merges tags, and updates ratings with whole-star values from 1 to 5. Missing or null ratings keep the existing stars. Use **Undo** to revert the track changes in one step.
- Open **Prepare** in the deck for a zoomable waveform and dedicated tabs. **Cues** contains hot cue pads, loops, beat jumps, and snap. Use **Beatgrid → Set beat 1 here** to align the grid at the playhead. **Timeline** contains exact seeking and millisecond nudges. Right-click a filled hot cue pad to edit or clear that cue.
- Choose **View → Waveform Look…** to pick a waveform style, its colors, and its shape. The same look applies to the deck, the zoomed-in view, and the table rows. You can also open it from **Settings**, **Prepare → Timeline**, or **⌘K**.
- Switch tags on and off in **Track Details**, where every tag keeps its place. Type to find a tag or create a new one. For several tracks, right-click and choose **Tags…**. An outlined tag is on some of them. **Manage** renames, deletes, and counts tags.
- OpenLib analyzes local files in the background to estimate BPM and key and draw waveforms. Open **View → Library Activity** to follow or stop a manual job, pause automatic analysis, or retry failed tracks.
- Use preparation tools to preview metadata fixes and cue templates, find harmonically compatible tracks, and match a requested set list against your music. Cue templates can start at the first grid marker, the end of the track, or a named cue. Right-click a track to re-analyze existing BPM, key or beatgrid values.
- Monitor a folder for new tracks, review incoming files with **Mark all reviewed** above the table, which you can undo, and scan duplicates by tags, file content, or audio signature. Compare track versions at the same playback position, keep both, or reconcile their playlist memberships. In **Missing files**, choose **Relink from folder** to review and apply several path changes together. File tools also offer a preview before renaming, moving, or writing supported tags.

## Matches

Select a track and open the **Matches** tab in the side panel, or right-click the track and choose **Find matches**. The tab lists your tracks that go well after it, best first, and says why.

- Choose how close BPM and key must be. **More** has the rest, such as genres, tags, energy and presets.
- **Any vibe** steers the list by sound. Stay close to the track's sound, or go more towards up to four vibes, such as **Dark** or **Driving**. This changes the order and leaves nothing out. To see only tracks with a vibe, choose it under **More → Must-have vibes**.
- **Find similar** lists what sounds most like the track, at any BPM and key. **Back to mixes** returns to your rules. You also find it in the track's menu and with **⌘K**.
- Vibes are estimates, and need **Analyze vibe…** first. Instrumental, vocal, varied and hypnotic are less reliable than the others.
- Press **Space**, double-click, or use the play button on the cover to hear a match. **Add to queue** lines it up.
- Select another track to match that one, or choose **Match loaded track** under **More**. With a set open, **Set slot** finds tracks for a slot instead.

## Sets

Plan a set under **Sets**.

- **Energy curve.** Your plan for how a set should rise and fall, from 1, calm, to 10, peak. Set it when you create a set, or later with **Energy curve…** in the set's menu: pick a shape, drag its points, draw it, or read it off your opener, peaks and closer. OpenLib shows which tracks fit the plan and how far off the others are. It never changes your tracks or their order.
- **Timeline.** **Energy, BPM and key…** shows a whole set or playlist on one time line. **Playback → Energy, BPM and Key of Past Sessions** does the same for what you played. An energy with a `~` is an estimate.
- **Matches for a slot.** **Find match** on a slot, or **S**, lists your tracks that fit there by BPM, key and energy plan, and says why each one does. You choose the rules, listen, and put one in.
- **Learning.** Matches can learn from the sets you make. That is off until you switch it on in **Settings → Matches**, and it stays on your computer.
- **Pins.** Press **P** to pin a track that must stay where it is when OpenLib fills or reorders the set.
- **Fill and reorder.** **Fill empty slots…** proposes tracks for the empty slots, and **Reorder for smoother mixes…** proposes an order with fewer weak transitions. Both show the whole set first, change nothing until you agree, and are one step to undo.
- **Set rules.** Whether a track may come twice, and how far apart one artist's tracks should be, is set in **Rename and details…** in the set's menu.

## Energy

Give a track an energy from 1 to 10 in **Track Details**, under the rating. For several tracks, right-click them and choose **Energy**. Turn on the column in **View → Track Columns** to see and sort by it, and open **More filters** to find the tracks that have none.

**Energy** and **Rating** beside the search field filter with one click on a step, and another click on it takes the filter off. For a range, choose **Add range** and then the other end, drag across the steps, or hold ⇧ with a click or the arrow keys. A range up to the last step reads **7+**. Point at a star or a level anywhere to see what it is good for. **Settings → Stars and energy** changes those words to yours.

Right-click a filter and choose **Customize filters…** to say which filters stand in the row, in which order, and which BPM ranges it offers. In a narrow window the last ones go behind **More filters**, which counts and names the ones that are on.

OpenLib can also estimate energy. Choose **Track → Estimate Energy…** for the selected tracks. Estimates come from rhythm, bass and brightness, are made locally, and never run by themselves. They have not been checked against what DJs hear, so listen before you rely on one. An estimate is shown as **~7** and never replaces a value you set. **Clear** removes both, so no energy is left, and Undo brings them back. **Use estimates** in the **Energy** menu drops only your own values where there is an estimate. Files that are silent, damaged, or have less than 24 seconds of sound get no estimate.

To fit the estimates to your own scale, set and estimate a few tracks you know well, and switch on **Use as a reference** in Track Details. Then open **Settings → Tune estimates to your library…** to see which tracks would change level, and apply it. **Copy to stars or comment…** in the **Energy** menu puts the value where other DJ apps can show it, as two points per star or a code such as `E07`. This changes the OpenLib catalog. Your files change only when you write tags.

## Vibes

OpenLib can listen to your tracks and describe how they sound: dark or bright, chilled or driving, smooth or hard, electronic or organic, melodic or percussive. Choose **Track → Analyze Vibe…**, or **Prepare → Analyze vibe** for every track without one. Nothing is analyzed by itself.

This needs a model of 282 MB, which OpenLib downloads once from Hugging Face after you agree. That download request is all that leaves your computer: your music, titles and results stay on it. **Settings → Vibes** can remove the download again. What was analyzed stays.

- **Track Details** shows each vibe as a line between two opposites. **Vibe** beside the search field filters by them, and **View → Track Columns** has a column. They also work as rules of a smart playlist.
- **Vibes of your own.** Choose at least 3 tracks that share a sound, then **Track → New Vibe from Selection…**. You see which other tracks would have it before you save.
- **Suggest genres**, under **Clean up**, finds genres for tracks without one from your tracks that sound most alike. It needs 30 analyzed tracks with a genre. You check the list first, and it is one step to undo.
- **Fit to your library**, in **Settings → Vibes**, makes the words compare your tracks with each other instead of with music in general. It needs 40 analyzed tracks and shows what would change first.

Vibes are estimates and can be wrong, so listen before you rely on one. Instrumental or vocal and varied or hypnotic are wrong more often than the others, which is why they are marked as less reliable.

## Key analysis

Open **Settings → Key analysis** to choose **Fast · Drone-v2** or **KeyMyna**. Drone-v2 is built in, selected by default, and analyzes up to the first five minutes. KeyMyna uses a separate local Python runtime and the official model weights. On Apple silicon and Windows, use **Copy setup command** in the app and run it in Terminal or PowerShell. From the project you can run `sh scripts/setup-keymyna.sh`, or on Windows `powershell -ExecutionPolicy Bypass -File scripts\setup-keymyna.ps1`. Setup requires Python 3.11 or 3.12, on Windows the 64-bit one from python.org, and downloads PyTorch and the model files. Analysis runs locally.

Use **Track → Analyze Missing Keys** to fill blank keys on existing tracks. To replace a particular key, choose **Track → Analyze Selected Tracks** and select **Musical key**.

## Beatgrid analysis

Open **Prepare → Beatgrid → Analyze grid** to detect beats and downbeats with Beat This! **Full** is the default. **Fast** uses a smaller model. OpenLib fits a steady grid when the track supports one and adds tempo sections for sustained changes. Use **Click** while the track plays to hear the grid against the music and review uncertain timing.

Choose **Auto** for steady-first fitting, **Fixed** to keep one tempo, or **Flexible** to follow supported bar-by-bar changes. After an analysis, choose another fitting mode and click **Refit grid**. OpenLib uses the saved beat detections for the same audio file and model.

Automatic and batch analysis preserve edited and imported grids. **Analyze grid** on a saved grid asks before replacing it, and Undo restores the previous timing. The packaged app contains the model files for offline use. For source runs, use `./scripts/setup-beat-this.sh`, or `scripts\setup-beat-this.ps1` on Windows, to fetch the pinned model assets.

## Transition preview

Hear how one track goes into the next before you play it. Press **T** on a slot or a match, or choose **Preview transition…** in its menu. **Preview mix** opens it from **Pre-align next track…** on the phrase screen, with those mix points.

- Press **Space** to play. Click a waveform to jump there, or drag it to move that track's mix point. You can also drag **Mix out** or **Mix in**, or move them with **←** and **→**. A dragged point goes to the nearest bar; hold **⌥** to place it freely.
- Set the fade, tempo sync, key and a small nudge, or move the crossfader by hand. **Automatic** gives the fade back.
- **Loop** repeats bars from the mix point. **Save loop as hot cue** keeps it on a free pad.
- **Try another…** lists other tracks that fit. Nothing changes until you choose **Put in slot** or **Add to queue**.
- **Play transitions** in a set's menu plays only the mixes, one after another.

The deck pauses while the preview is open.

## Phrase detection and smart cues

Load a track, then open **Prepare → Phrases → Analyze phrases**. Sections and phrases appear above the waveform. Click either to jump to its start. Choose **Cue suggestions** to preview ranked mix points and add a hot cue to the first free slot. **Edit phrases** opens the full map with editable boundaries and available vocal markers. Added cues can be undone in the library.

Sections are labeled intro, verse, chorus, bridge or outro. A bridge is any passage that stands apart, such as a break or a solo, and becomes a drop when the kick and bass come in at its start. The labels are estimates, so check them by ear. Sections and phrases start on the bars that Beat This! hears in the audio, not on the saved beatgrid, and OpenLib says so when the two do not fit together. Correcting the grid keeps them. Without a steady beat there are only rough sections, and no phrases. The first analysis of a track takes a few seconds longer, because it listens for the beats. Maps from an older version are renewed when you choose **Refresh phrases**, or **Analyze phrases** on the phrase screen. Your edits stay.

OpenLib analyzes the selected audio file locally. Choose **Import analysis JSON** to bring in external sections, or supply an isolated vocal stem synchronized to the same edit for vocal timing. **Track → Toggle Phrase Analysis for New Imports** enables background analysis for newly added tracks.

## Supported interchange

OpenLib reads and writes Rekordbox XML, Traktor NML, VirtualDJ database XML, Apple Music/iTunes XML, M3U/M3U8, CSV and legacy Serato crate files. Serato crates carry ordered file references. VirtualDJ XML carries track data, and M3U carries playlist order. Choose the active library, playlists, selected tracks, or the current table results when exporting. The preview shows track counts, unavailable paths, and format limitations. When you select a file to import, OpenLib detects its format and previews changes and conflicts. Existing values are kept by default, and reimporting the same file updates previously imported playlists.

For CSV you also choose the columns, among them energy, tags and vibes, and whether keys are written as musical names (A minor) or Camelot codes (10A), which spreadsheet apps can read as a time. A semicolon inside a tag is written `\;`, and a backslash `\\`, so that tags come back as they were. A file without the path column cannot be imported again. OpenLib remembers these choices and the format of your last export.

Use **Export File** to save a portable file, then import it from your DJ app. Rekordbox XML carries supported track fields, cues and beatgrids in their standard XML fields. OpenLib adds custom tags and other extended metadata after your existing text in the Rekordbox **Comments** column. Keep the `OpenLib metadata v1` line intact if you plan to import that XML back into OpenLib.

On macOS, use **Update Rekordbox** to write comments, tags, and star ratings directly to existing tracks in the local Rekordbox 6 or 7 Collection. Preview the library, playlist, or selection and uncheck any changes you want to skip. Quit Rekordbox before applying. OpenLib matches existing Collection entries by full audio path and skips ambiguous matches. Tags appear in **Comments**, alongside any existing Rekordbox notes. Tracks without an OpenLib rating keep their Rekordbox stars. OpenLib saves an encrypted backup under `Rekordbox Sync Backups` in its data folder before updating the database. Reopen Rekordbox to see the changes. On Windows this is not available: export Rekordbox XML instead.

File interchange support is tested with synthetic fixtures. Compatibility with destination applications and hardware varies by format.

## Local API

Open **Settings → Local API** to enable the optional loopback HTTP service. The panel shows the base URL and token controls.

## Desktop data

OpenLib opens `library.sqlite` under `~/Library/Application Support/OpenLib` by default, including catalogs created by the earlier desktop app. On Windows the folder is `%LOCALAPPDATA%\OpenLib`. It also recognizes the legacy lowercase `openlib` folder. Set `OPENLIB_DATA_DIR` before launching to use another folder. Debug builds, the `scale` profile among them, use a folder of their own beside it, `OpenLib Debug`, so that they leave your library alone. Settings of the earlier app are taken over only by a release build in its usual folder. Close any other OpenLib window using the same catalog. Catalog metadata, playlists, waveform details and undo history continue to use the existing SQLite schema.

Before an update changes the format of your library, or puts back a part that is missing from it, OpenLib saves a copy in the `OpenLib Migration Backups` folder beside the catalog, named after the format it came from and the time. If the copy cannot be made, nothing is changed. OpenLib never deletes these copies. **Restore a backup** reads them like any other backup.

OpenLib notes its own problems in `openlib.log` in the same folder, and the place of a crash in `panics.log`. An entry has a time, a fixed message and at most the kind of an error, so no path, title or token gets into it. A file holds up to 512 KB, and the one before it is kept as `openlib.old.log` or `panics.old.log`. **Settings → Export diagnostics** saves them as one text file, together with the version, the system and how many tracks, playlists and sets you have. Nothing is sent anywhere.

The catalog, audio analysis and folder watcher run on separate threads. The deck opens local audio directly and keeps playback and waveform rendering separate from library scans.

## Tests

```sh
cargo test --locked
cargo run --locked -- --smoke-test
```

The smoke test opens a real window and checks search, playback, seeking, metadata saves, playlist creation, and the export workflow against a disposable demo library. A debug build started by hand, as with `cargo run`, has a data folder of its own (see Desktop data).

After a change to one area, run only its part: `cargo run --locked -- --smoke-test=matches`, or several as in `--smoke-test=sets,curves`. The parts are `app`, `keys`, `energy`, `sets`, `curves`, `columns`, `plans`, `matches`, `transitions`, `vibes`, `filters` and `actions`. `scripts/smoke` runs them all, three windows at a time, and `scripts/smoke 820` does so in a narrow window. The plain `--smoke-test` runs them one after another in one window, which also shows whether they get in each other's way.

To use the app from a script, build it and run `scripts/gui start`. It opens on a throwaway library and stays open for commands such as `scripts/gui 'click Sets' 'click New set' 'type Friday' 'wait Create set'`. Each command says what it changed in the window. `scripts/gui` alone lists the commands, and `scripts/gui stop` closes the app. Only debug builds can be driven.

To time the library table on 10,000 generated tracks, run `cargo run --locked --profile scale -- --scale-test`. It opens a real window on a disposable library, prints each measurement against its budget, and exits with an error if one is missed.

To check that the zoomed waveform moves steadily and with the sound, run `cargo run --locked --profile scale -- --playback-test`. It plays a generated track in silence for about half a minute. Leave the window in view, and keep the computer otherwise idle.
