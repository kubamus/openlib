<img src="assets/icon.svg" width="64" height="64" alt="">

# OpenLib

Prepare your DJ library and plan your sets on your Mac or Windows PC. OpenLib keeps everything on your computer and needs no account.

![The track library, with tracks that mix well beside it](docs/images/library.png)

## What it does

- **Organize:** search, filter, tag and rate tracks, build playlists, and find duplicates and missing files.
- **Prepare:** find BPM, key, beatgrids and phrases, and set cue points and loops.
- **Plan sets:** draw an energy curve, see weak transitions, and find matches in your own library.
- **Hear transitions:** play how one track goes into the next before you put it in a set.
- **Exchange:** work with Rekordbox, Traktor, VirtualDJ, Serato, Apple Music, M3U and CSV files.

### Plan a set

Each slot shows how one track goes into the next, and the curve shows which tracks fit your plan.

![A set with its energy curve beside the library](docs/images/set.png)

### Find the next track

The Matches tab lists your tracks that go well after the selected one, or fit a slot of a set, and says why.

![Matches for a slot of a set](docs/images/suggest.png)

### Smooth out the order

See a better order before you use it. One undo takes it back.

![A preview of a new order with fewer weak transitions](docs/images/reorder.png)

## Get started

### macOS

You need macOS 14 or later, Rust 1.92 or later and the Xcode Command Line Tools.

```sh
./scripts/setup-beat-this.sh   # fetches the beatgrid models
cargo run --locked --release
```

To build `dist/OpenLib.app`, run `./scripts/package-macos.sh`. The script signs the app ad hoc by default. Set `OPENLIB_SIGN_IDENTITY` to use your own signing identity, or `OPENLIB_ICON` to use a custom `.icns` file.

### Windows

You need 64-bit Windows 11, Rust 1.92 or later and the Visual Studio Build Tools with **Desktop development with C++**. In PowerShell:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\setup-beat-this.ps1   # fetches the beatgrid models
cargo run --locked --release
```

To build the folder `dist\OpenLib` with `OpenLib.exe`, run `powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1`. Keep the files of that folder together. The app is not signed, so Windows may ask before it opens it for the first time.

Updating the Rekordbox database directly works on macOS only. On Windows, use Rekordbox XML.

### First steps

Load the demo library to try it with generated tracks, or choose **Add music**.

## Good to know

- Edits stay in OpenLib's catalog. Your audio files change only when you ask, for example to write tags or rename files.
- A database backup does not include your audio files, so keep a separate copy of those.
- Preview an export before you rely on it. Compatibility with other DJ apps and hardware varies by format.

## More

- [Guide](docs/guide.md): every feature, file formats, data folder and tests
- [Roadmap](ROADMAP.md): what is done and what comes next
- [Design](DESIGN.md): how the interface works
