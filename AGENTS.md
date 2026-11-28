# Build OpenLib after each task

Before handing back any completed task, run `./scripts/package-macos.sh` from the repository root. This builds and packages the current version as `dist/OpenLib.app` so the user can open it directly.

Confirm the packaging command succeeds and link to the app in your final response. If packaging fails, report the error so the user knows the app bundle was not updated.
