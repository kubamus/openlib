# Find your way

- `src/library.rs` and `src/library/` hold the SQLite library. The app reaches it through `Backend::run` in `src/lib.rs`, by the name of an action.
- `src/audio.rs`, `src/audio/` and `dsp/` read and analyze sound. `src/formats.rs` and `src/formats/` read and write the files of other DJ apps.
- `src/desktop/` is the app for macOS and Windows, and `ui/` has its Slint files, in a crate of their own.
- How the interface looks and behaves, and the Slint traps we have met, are in `DESIGN.md`. How each feature works is in `docs/guide.md`. Skills are in `.agents/skills`.

# Rules that always hold

- Never block the UI thread. Library work goes through `src/desktop/jobs.rs`.
- Before OpenLib changes a user's file, show a preview and keep a backup.
- Take sizes, weights and colours from `Theme` in `ui/tokens.slint`.
- Every edit to the library is one step to undo.

# On Linux

The app, the smoke test and packaging work on macOS and Windows only. On Linux run `cargo test --locked`, and say in your answer that the app was not built.

# Build OpenLib after each task

Before handing back any completed task that has changed the code, run `./scripts/package-macos.sh` from the repository root. This builds and packages the current version as `dist/OpenLib.app` so the user can open it directly. On Windows run `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package-windows.ps1` instead, which makes `dist/OpenLib/OpenLib.exe`. If you have done that, confirm the packaging command succeeds and link to the app in your final response. If packaging fails, report the error so the user knows the app bundle was not updated.

# Keep GUI tests to the new feature

When a GUI testing agent (such as Haiku) checks a change, have it test only the new or changed feature, not the whole app. Testing everything takes too long. Say in its brief what to check, and leave the rest to the scripted smoke test.

Have it use `scripts/gui`, which keeps one app open and says after every command what changed in the window. Build once with `cargo build --locked`, run `scripts/gui start`, and pass several commands in one call. Do not write a driver, relaunch the app between checks, or add sleeps: `wait NAME` returns as soon as the control is there. Take a screenshot only to judge how something looks. Run `scripts/gui` alone for the commands. On Windows run it and `scripts/smoke` in Git Bash.

# Run the part of the smoke test you changed

While working, run `cargo run --locked -- --smoke-test=matches` with the parts that the change touches. Before handing back, run `scripts/smoke` and `scripts/smoke 820` once, one after the other.

# Start a new worktree warm

In a new git worktree, run `./scripts/warm-worktree.sh` before the first build. It takes the beatgrid models and the compiled dependencies from the main checkout, so that only OpenLib itself is compiled. The script works on macOS only.

# Wait for commands, not for the clock

Run a build, a test or a script in the foreground, or in the background with a notification when it ends. Do not wait for one with `sleep` or a polling loop.
