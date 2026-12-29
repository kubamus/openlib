# OpenLib roadmap

The goal: prepare a DJ library and build a good set quickly, on your own computer, with free and open-source software.

The feature list comes from a comparison of OpenLib with [DaJent](https://www.dajent.co/) and [Lexicon](https://www.lexicondj.com/) in December 2026. We borrow ideas for workflows. We do not copy their branding, artwork, text or code.

## Ground rules

- **Local first.** Analysis, sets and suggestions work offline. No account is needed.
- **No hosted services.** The project does not run servers or AI models for users. Anything that needs one must run locally, use a service the user connects, or be left out.
- **The DJ decides.** OpenLib suggests and explains. It never replaces a chosen track on its own.
- **Safe writes.** Preview first, back up before changing files or another app's library, then report exactly what changed. Library edits can be undone.
- **No limits.** No quotas on tracks, sets or tags.

## Order of work

| Phase | Focus | Priority |
|---|---|---|
| 1 | UI redesign | **Now** |
| 2 | Set builder | Next |
| 3 | Energy and set curves | Next |
| 4 | Suggestions for each slot | Next |
| 5 | Transition preview | Next |
| 6 | Vibe, similarity and groups | Next |
| 7 | Cues, beatgrids and library tools | Later |
| 8 | Rekordbox and USB export | Later |
| 9 | Local AI assistant | Exploring |
| 10 | Other DJ software | Not a priority |
| 11 | Streaming, stores and discovery | Not a priority |
| 12 | More platforms and extensions | Not a priority |

Each phase should be usable on its own. Items within a phase are listed roughly in build order.

---

## Phase 1: UI redesign

A complete redesign, before the new features. The design language is in [DESIGN.md](DESIGN.md).

- [x] Write the design direction: principles, layout, colour, type, spacing, icons and motion
- [x] The loaded track as the stage: cover, waveform, cues and sections in the colour of its key
- [x] Tracks that fit the selected or loaded one by key and tempo, beside the library (now the Matches tab)
- [x] Design tokens and shared components
- [x] App shell: navigation, one side panel (Matches, Details, Queue, Set), resizing and window sizes
- [x] Library: track table with cover art and row waveforms, search, filters, selection and bulk actions
- [x] Track details and editing
- [x] Deck, waveform, queue and playback
- [x] Track preparation: cues, beatgrid, phrases, timeline and spectrogram
- [x] Playlists, folders and smart playlists
- [x] Workflows: import, export, duplicates, missing files, file tools and settings
- [x] Command palette, menus and keyboard shortcuts
- [x] Empty, loading, progress, error and confirmation states
- [x] Readable contrast and visible focus
- [x] Cover art and row waveforms checked on a library of 10,000 tracks
- [x] Full keyboard and VoiceOver pass
- [ ] Reduced motion
- [ ] Light theme

Leave room for these later screens, so they do not force a second redesign:

- [ ] Sets list and set builder: curve, ordered tracks, suggestions and transition preview
- [ ] Energy and vibe in the table, filters and track details
- [ ] Similar-tracks and library map views
- [ ] Library health dashboard
- [ ] Optional assistant panel

**Done when** every existing feature works in the new UI and the smoke test passes.

## Phase 2: Set builder

Sets become their own object, separate from playlists. This phase needs no new audio analysis.

- [x] Sets list with name, date, track count, estimated length and search
- [x] Start an empty set, or create one from a playlist, a selection or playback history
- [x] Numbered slots that can be empty; add, insert, remove and drag to reorder
- [x] Fill a slot with one click, or by dragging a track in
- [x] Estimated length that allows for overlapping mixes, shown against the target length
- [x] Transition rating between neighbouring tracks, with the reason in words, such as "−4 BPM, key clash"
- [x] Half-time and double-time tempo handling
- [x] "Maybe" shelf for tracks that were cut
- [x] Named undo and redo for every set edit
- [x] Duplicate, rename and delete a set
- [x] Save a set as a playlist and use the existing exports
- [x] Improve a set: match a pasted or imported tracklist to the library, keep its order and flag weak transitions

## Phase 3: Energy and set curves

Energy is a separate field from star ratings. An earlier version of OpenLib had an energy score that was later removed, so check its accuracy before turning it on by default.

- [x] Local energy analysis on a 1–10 scale, only when asked for
- [ ] Compare the estimates with what DJs hear, before any of it runs by default
- [x] Manual correction that later analysis never overwrites
- [x] Reference tracks to tune the scale to each library
- [x] Energy column, filter, sort, bulk edit and smart playlist rule
- [x] Optional export of energy as stars (two points per star) or as a comment such as `E07`
- [x] New set setup: length and energy curve
- [x] Shapes: slow build, peaks and valleys, dip and climb, opening set, closing set and freehand
- [x] Editable target curve
- [x] Target curve shown against the energy of the chosen tracks
- [x] Anchor sets: choose an opener, a closer and one to three peaks, then generate the curve between them
- [x] Timeline of energy, BPM and key for any playlist, set or past session

## Phase 4: Suggestions for each slot

This is the **Matches** tab.

- [x] Rank library tracks for the selected slot, using the tracks on both sides
- [x] **Must match** rules: BPM ±0, ±3, custom or any; half and double time; key strict, loose or off
- [x] **Prefer** options: closeness to the target energy, genre, tags and rating
- [x] Short reasons beside each suggestion
- [x] Filters for genre, tags, BPM, energy, source playlist and date added
- [x] When nothing fits, show which rule to loosen and how many tracks each change adds
- [x] Set-wide rules: artist spacing, no repeats and skip tracks from recent sessions
- [x] Mark tracks as pinned so automatic changes leave them alone
- [x] Fill empty slots automatically, as one undoable edit
- [x] Reorder a set to reduce weak transitions, with a preview first
- [x] Surprise pick
- [x] Saved suggestion presets
- [x] Optional ranking learned locally from kept, cut and played tracks, with a clear reset
- [ ] Compare the order of suggestions with what DJs would pick, and tune the points

## Phase 5: Transition preview

This extends the existing phrase pre-alignment and hard-cut preview.

- [x] Play two tracks together, aligned to their beatgrids
- [x] Two stacked waveforms with phrase, cue and vocal markers
- [x] Loops of 1 to 16 bars on each side
- [x] Crossfader and millisecond nudge
- [x] Tempo sync, then key shift without changing tempo
- [x] Try another track without changing the set
- [x] Save mix-out and mix-in loops as hot cues
- [x] Play set highlights: only the transitions, in order
- [ ] Local stem separation into drums, bass, vocals and other, with mute and solo in the preview. Left out for now: the best model has no clear licence for its weights (see Audio models below)
- [ ] Listen to previews of real tracks, and check the timing by ear

## Phase 6: Vibe, similarity and groups

- [x] Choose a local audio model with a suitable licence, download size and speed
- [x] Vibe scores: dark/bright, driving/chilled, hard/smooth, vocal/instrumental, organic/electronic, percussive/melodic and hypnotic
- [ ] Optional danceability, popularity and happiness fields; popularity needs outside data
- [x] Vibe filters that can be combined
- [x] Custom vibes learned from example tracks
- [x] Vibe steering in suggestions, such as "more vocal" or "darker", with presets
- [x] Cohesion control that keeps suggestions close to the rest of the set
- [x] Similar tracks list
- [x] Genre suggestions to review
- [ ] Group sets: unordered pools such as warm-up, mid and closing, each with its own rules
- [ ] Library map where nearby tracks sound alike, with preview and area selection
- [ ] Check the vibes by ear on more than one library, above all vocal/instrumental and hypnotic/varied, which are marked as less reliable

## Phase 7: Cues, beatgrids and library tools

### Cues and beatgrids

- [ ] Batch automatic cues from phrase analysis: start, build, drop, break and mix-out
- [ ] Fixed pad and colour for each cue role
- [ ] Saved cue templates that can use detected sections
- [ ] Bulk cue edits: recolour, rename, find and replace, shift, snap, sort and delete
- [ ] Tap tempo, half BPM and double BPM
- [ ] Shift, round and bulk-edit beatgrids
- [ ] MP3 beatgrid offset correction between DJ apps
- [ ] Metronome volume and pitch

### Metadata

- [ ] Tag categories with colours and shortcuts
- [ ] Tag search that supports all, any and none
- [ ] Merge and rename genres
- [ ] Merge and rename artists
- [ ] More recipes: copy, move, swap, merge and split fields; extract remixer; remove promotional text; fix encoding; sentence case; numbers
- [ ] Regex find and replace
- [ ] Edit, replace and remove artwork
- [ ] Key display as Camelot, Open Key or musical notation
- [ ] Reload chosen fields from file tags
- [ ] Import tags from CSV
- [ ] Optional tag and artwork lookup through a public database

### Library health and files

- [ ] Dashboard: missing files, unanalysed tracks, missing cues, empty playlists and overdue backups, each with a direct fix
- [ ] Find corrupt or cut-off audio files
- [ ] Find audio files that are not in the library
- [ ] Choose the best duplicate automatically, with review
- [ ] Custom folder and filename patterns
- [ ] Remove empty folders after a move
- [ ] Scheduled local backups
- [ ] Several libraries, with copying between them
- [ ] Path mapping for libraries shared between computers

### Playlists and browsing

- [ ] More smart rules: dates, every track field, in playlist, cue count, regex and nested groups
- [ ] Generate many smart playlists at once
- [ ] Find tracks by how many playlists contain them
- [ ] Merge or compare more than two playlists
- [ ] Bulk rename, prefix and sort playlists
- [ ] Per-column filters and multi-column sort
- [ ] Second track panel
- [ ] Harmonic key highlighting in the table
- [ ] Printable HTML or PDF tracklist
- [ ] Full session history with notes
- [ ] Custom and global keyboard shortcuts
- [ ] Optional play scrobbling

## Phase 8: Rekordbox and USB export

Rekordbox comes before other DJ software because OpenLib can already update its Collection.

- [ ] Read the Rekordbox 6 and 7 library directly
- [ ] Create playlists from OpenLib sets
- [ ] Add missing tracks
- [ ] Write hot cues, memory cues and loops, keeping existing pads unless told otherwise
- [ ] Write beatgrids, key, BPM and genre
- [ ] Map OpenLib tags to My Tag
- [ ] Show certain, uncertain and missing matches before writing
- [ ] Import play history from Rekordbox
- [ ] Sync only what changed
- [ ] Pioneer USB export for older and newer players, tested on real hardware
- [ ] Check files for player compatibility and convert copies when needed
- [ ] Import cues, ratings and history from a USB stick
- [ ] Browse and load tracks on networked CDJs

## Phase 9: Local AI assistant

**Exploring, not promised.** OpenLib cannot host a model for its users. This would be an optional download that runs on the user's computer, or a connection to a local model they already run. Every feature must also work without it.

- [ ] Test which local models are accurate and fast enough on ordinary computers
- [ ] Define a small set of allowed actions based on existing OpenLib features
- [ ] Ask in plain language: "Build a two-hour melodic set with a late peak"
- [ ] Find tracks, fill slots, check transitions and explain suggestions
- [ ] Standing rules that can be seen and removed
- [ ] Tag tracks and draft custom vibes
- [ ] Preview proposed changes, and undo each reply in one step
- [ ] Always ask before exporting, deleting or changing files

Phases 2 to 6 come first. The assistant should use the same tools as the UI.

---

## Phase 10: Other DJ software

**Not a priority for now.** File import and export for these formats stays supported where it already exists.

| Software | Today | Planned |
|---|---|---|
| Serato DJ | Crate files | Direct library, cues, loops, beatgrids, smart crates and history |
| Traktor | NML file | Direct sync, flexible beatgrids and history |
| Engine DJ | None | Desktop library and USB export |
| VirtualDJ | Database XML | Direct sync, playlists and filter folders |
| djay Pro | None | Library import and export where its format allows |
| Apple Music / iTunes | XML file | Direct reading on macOS |

- [ ] Two-way sync with conflict review
- [ ] Convert a library between any two supported apps
- [ ] Custom field mapping for each app
- [ ] Clear list of what each app cannot store
- [ ] Live strip: a small floating window that follows the DJ app and suggests the next track

## Phase 11: Streaming, stores and discovery

**Not a priority.** These depend on outside services, their terms and the user's own accounts. OpenLib will not run a shared backend for them.

- [ ] Import playlists from Spotify, Tidal, Beatport and SoundCloud
- [ ] Match streaming playlists to local tracks
- [ ] Replace streaming tracks with local files, keeping cues and grids
- [ ] Send playlists to streaming services
- [ ] Store search links for missing tracks
- [ ] Store price comparison, only where a permitted API exists
- [ ] Discover tracks outside the library for a set slot
- [ ] Charts and new releases from followed artists or labels

## Phase 12: More platforms and extensions

**Not a priority.**

- [ ] Windows version
- [ ] Linux version
- [ ] Translations
- [ ] Larger local API: sets, search, playback and queue
- [ ] Plugins with clear permissions
- [ ] Stream Deck support through the local API
- [ ] Sync between devices through a folder or storage the user controls
- [ ] Mobile companion that syncs over the local network

---

## Not planned

- A hosted AI model, cloud library or OpenLib account
- Shared usage data, or trends collected from users
- Subscriptions, quotas or paid tiers
- A web version that needs a hosted backend

## Open decisions

- [ ] **Design direction** for Phase 1.
- [ ] **Project licence.** The repository has no licence file yet. Choose one that works with Slint, the bundled models and future dependencies.
- [ ] **Energy method.** Decide how to measure accuracy and what result is good enough to enable it by default.
- [x] **Audio models.** Vibes use LAION's CLAP for music and speech (Apache-2.0), downloaded once when the user asks: 282 MB, about 300 MB of memory while it runs. Models for non-commercial use only, such as MuQ, MERT and MAEST, were left out.
- [x] **Key matching.** One definition, used in sets and suggestions, and later in transition previews. Strict is the same key or its relative major or minor. Loose adds one step up or down the wheel in the same mode.
