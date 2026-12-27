# Build OpenLib after each task

Before handing back any completed task that has changed the code, run `./scripts/package-macos.sh` from the repository root. This builds and packages the current version as `dist/OpenLib.app` so the user can open it directly. If you have done that, confirm the packaging command succeeds and link to the app in your final response. If packaging fails, report the error so the user knows the app bundle was not updated.

# Keep GUI tests to the new feature

When a GUI testing agent (such as Haiku) checks a change, have it test only the new or changed feature, not the whole app. Testing everything takes too long. Say in its brief what to check, and leave the rest to the scripted smoke test.
