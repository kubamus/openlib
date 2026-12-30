# To do

Development and project work, from a comparison with 15 other Slint projects on 30 December 2026. Features are in [ROADMAP.md](ROADMAP.md).

Items marked **(Mac)** need a Mac to finish or check. Items marked **(decide)** need a decision first.

## 0. Windows

With the Windows port, the app builds, plays, passes its tests and packages on Windows 11.

- [ ] Commit the Windows port. It is finished on one PC but not in this repository yet
- [ ] Run the changed app once on a Mac: only its types were checked there **(Mac)**
- [ ] Try on real hardware: unplug the sound device while playing, Bluetooth, a PC without sound, display scaling above 100 %, a file drop from Explorer, and the media keys
- [ ] Listen to transitions with a changed key. The new pitch shifter was only tested with generated sounds
- [ ] Sync with the Rekordbox database. It is hidden on Windows for now; XML import and export work
- [ ] MP3 files without a length header
  - [ ] On macOS the analysis, the waveform and the transition preview stop at a guessed length. Windows has a fix, in `open_audio_container`
  - [ ] The track list shows the guessed length, on Windows too
  - [ ] A cue or loop saved before the real length is known can be stored past the end of the track
- [ ] Serato export: leave out tracks with a path of another system and say so. One such track makes the whole export fail
- [ ] Sign the app, so that Windows does not warn at the first start
- [ ] Make `scripts/warm-worktree.sh` work on Windows

## 1. Faster interface work

Measured on a copy of `ui/` on a Windows PC, so times on a Mac will differ:

| | Slint 1.18.1 | Slint 1.19.1 | Live preview (1.18.1) |
|---|---|---|---|
| Rebuild after a one-word edit | 182 s, 187 s | 62 s, 72 s | none, by Slint's documentation |
| Full compile of the UI crate | 255 s | 181 s | 12 s |
| Peak compiler memory | 10 to 11.5 GB | 7 to 7.5 GB | 0.4 GB |

- [ ] Upgrade Slint to 1.19.1 **(Mac)**
  - [ ] Change the exact pins of `slint` in `Cargo.toml` and `slint-build` in `ui/Cargo.toml`, and update `Cargo.lock`
  - [ ] Raise `rust-version` from 1.92 to 1.95 in all three crates, and in the README
  - [ ] Look at the 23 new layout hints. The `.slint` files compile without changes
  - [ ] Run `cargo test --locked`, `scripts/smoke` and `scripts/smoke 820`: 1.19 also changes some layout and input behaviour
- [ ] Add `scripts/ui-dev` for live preview: the `slint/live-preview` feature with `SLINT_LIVE_PREVIEW=1`, in a target folder of its own so that switching does not rebuild everything **(Mac)**
  - [ ] Check that saving a `.slint` file reloads the open window. This is not tested in OpenLib yet
  - [ ] Name it in `AGENTS.md` and the guide

## 2. Automatic checks

- [ ] Add CI on Linux for the code outside `src/desktop`, which has more than half of the tests. Check first that they pass there, and which need the beatgrid models
- [ ] Add a Windows job, once the port is committed
- [ ] Add a macOS job, after the Slint upgrade. A GitHub Mac runner has about 7 GB of memory, close to what the UI crate needs
- [ ] Add a shared `[workspace.lints]` table, and use it in every crate. Start with warnings, for example for `unwrap()` outside tests
- [ ] Test that every control in `ui/*.slint` has a role and a label for VoiceOver, beside `tests/design.rs`
- [ ] Measure processor time at rest in `--scale-test`, so that a forgotten timer is noticed **(Mac)**

## 3. Safety for users and their libraries

- [ ] Write panics to a file in the data folder, with the time, version, thread and place. An app opened from Finder shows them nowhere now
- [ ] Give debug builds a data folder of their own. A plain `cargo run` opens the real library now. `OPENLIB_DATA_DIR` still wins
- [ ] Back up the library before a schema change, and number the changes. `Library::open` changes the database without a backup, and `user_version` is still 1. Do this before the next schema change
- [ ] Write a log file with a size limit, in place of the 37 `eprintln!` calls. Never log tokens
- [ ] Add "Export diagnostics" for bug reports, without private paths or tokens

## 4. Agent files and skills

- [ ] Link `slint` in `.claude/skills`. It is the only one of the 9 skills without a link, so Claude Code does not find it
- [ ] Update the `slint` skill with the upgrade to 1.19.1
- [ ] Remove `write-swift`, also from `skills-lock.json`. There are no Swift files
- [ ] Keep `ui-research` and one design skill, with a note to translate web advice to Slint **(decide)**: `apple-design` or `emil-design-eng`, and whether any of the other animation and gesture skills are used
- [ ] Extend `AGENTS.md`
  - [ ] A short map of the code, with links to `DESIGN.md`, the guide and the skills
  - [ ] The rules that always hold: never block the UI thread, preview and back up before writing files, use theme tokens, keep edits undoable
  - [ ] What to run on Linux, where the app, the smoke test and packaging do not work
- [ ] Write an `openlib-ui` skill: tokens, focus and VoiceOver names, `scripts/gui`, smoke steps, and the Slint traps we have hit ourselves
- [ ] Write an `openlib-library-change` skill: backend action, undo, schema change, backup and tests
- [ ] Test that the paths named in `AGENTS.md` and our own skills exist
- [ ] Make the skill links work on Windows, where Git checks them out as text files with `core.symlinks=false`
- [ ] Add `actions` to the parts of the smoke test in `docs/guide.md`
- [ ] Package less often **(decide)**: `AGENTS.md` asks for a release build after every code change. It could skip changes to tests and scripts

## 5. Before a public release

- [ ] Choose a licence **(decide)**. Also open in the roadmap
- [ ] Sign with a Developer ID, the hardened runtime and entitlements, notarise, and make a DMG **(Mac)**. This needs an Apple Developer account
- [ ] Keep the debug symbols of each release, without those of the UI crate, to read crash reports
- [ ] Start a `CHANGELOG.md`
- [ ] Add an optional check for updates that only tells the user about a new version

## 6. Later

- [ ] Reduced motion. Also open in the roadmap. Most animations already use `Theme.quick` and `Theme.settle`; three have a duration of their own
- [ ] Light theme. Also open in the roadmap
- [ ] Replace the JSON values between the library and the interface with typed structs, a part at a time, starting with tracks and playlists
- [ ] Split the largest files, a part at a time, starting with `src/desktop/workspace.rs` (3,479 lines)

## Not planned

- Splitting the UI crate: Slint can only split by window, and OpenLib has one
- About 20 crates, patched versions of Slint, or translations: too much upkeep for now
