# OpenLib design language

**The loaded track is the stage.** Its cover, waveform and cues fill the top of the window, coloured by its musical key. The library, the tools and the side panel stay neutral underneath.

## Principles

1. **Colour means music.** The interface has one colour, the key of the loaded track. Other colours belong to music data: cues, key badges, stars, waveform bands and cover art.
2. **One sheet, not boxes.** Areas are separated by 1 px lines and spacing. Only things that float (menus, dialogs, the selection bar) have a border and a shadow.
3. **One place for each job.** The sidebar says where you are, the stage plays, the table is the library, and one side panel explains what goes with it.
4. **Quiet until needed.** Checkboxes and play buttons appear on the row you point at. Preparation opens under the stage on request.
5. **Plain words.** Name the job ("Find duplicates"), not the mechanism.

## Layout

| Area | Size | Rules |
|---|---|---|
| Sidebar | Resizable, at least 180 px | Library, playlists, then tools fixed at the bottom. Hidden with ⌃⌘S; a 36 px strip then holds the window buttons. |
| Stage | Full, short or a single line | The remaining height decides. The table keeps at least five rows in a normal window. |
| Preparation | Under the stage | Cues, Beatgrid, Phrases and Timeline. Hides the filter row; ⌘F brings it back. |
| Filter row | 30 px controls | Search, then filters, then the count, then adding music on the right. |
| Table | Rows 48 px, compact 29 px | Runs from edge to edge. Spare width goes to the waveform and the title. |
| Side panel | Resizable | Mixes next, Details or Queue. Docked when it fits, over the table when it does not. |

Everything in the content column starts and ends on `Theme.gutter` (24 px). The window works down to 820 × 620: labels shorten first, then secondary actions move into a menu. A control never disappears without another way to reach it.

Escape closes the front-most thing: a menu or dialog, then preparation, then the side panel's Details or Queue.

## Tokens

They live in [`ui/tokens.slint`](ui/tokens.slint). Do not write a new colour in a component.

| Token | Use |
|---|---|
| `base`, `sidebar`, `well`, `panel`, `over` | Opaque surfaces |
| `surface`, `press`, `hover`, `selection` | Control fills: white at a low opacity, so they work on any surface |
| `line-row`, `line`, `line-hi` | Hairlines, from the quietest to the strongest |
| `fg`, `muted`, `faint` | Text. `faint` is the quietest tone that may carry words |
| `accent`, `ink` | The primary button and checked boxes. One primary button per view |
| `focus`, `field-focus` | Keyboard focus |
| `stage-*`, `key-*` | The loaded track's key, set by [`src/desktop/tint.rs`](src/desktop/tint.rs). Neutral when there is no key |
| `mark-*`, `art-scrim` | Marks on a waveform or over a cover |

Keys sit on a colour wheel in harmonic order, so keys that mix have neighbouring colours. The key is always written out as well; colour is never the only signal.

- **Type:** DM Sans, with Menlo only for times that change constantly. Use weight and tone before size.
- **Corners:** art 5, navigation 6, controls 7, cards 10, dialogs 14.
- **Controls:** 30 px high.

## Components

| Component | File | Notes |
|---|---|---|
| `ActionButton`, `IconButton`, `Segments`, `UnderlineTab` | `ui/theme.slint` | An icon without a label needs a `description` and a tooltip |
| `KeyBadge`, `CoverArt` | `ui/theme.slint` | The only way to show a key or a cover |
| `TextField`, `Select` | `ui/fields.slint` | |
| `Stage` | `ui/stage.slint` | One component in every size, so a drag survives a resize |
| `Waveform` | `ui/waveform.slint` | The overview and the detail view |
| `Preparation` | `ui/preparation.slint` | |
| `SidePanel` | `ui/side-panel.slint` | |

Waveforms are drawn in Rust as three nested layers: the whole envelope in the key colour, mids lighter, highs near white. The played part is at full strength, the rest is dimmed.

## Motion

Only the pointer gets motion: 110 ms for hover and press, 180 ms for menus and bars. ⌘K, selection, tabs and shortcuts change at once. Dragging follows the pointer with no easing. Reduced motion is not supported yet.

## Notes for contributors

- Side-panel changes go through one function, `show_panel` in `src/desktop/actions.rs`. Do not make two `changed` handlers update each other.
- Put a `FocusScope` **before** the `TouchArea` in a control. Above it, it swallows the first click.
- Animate `transform-scale-x` and `transform-scale-y`, not `transform-scale`. Otherwise the element disappears.
- Any "binding loop" message is a bug.
- Check visual changes in the native renderer. `OPENLIB_DATA_DIR=$(mktemp -d) OPENLIB_SMOKE_SCREENSHOT=/tmp/ui.png cargo run --locked -- --smoke-test` saves a screenshot without touching your library, and `OPENLIB_SMOKE_WIDTH=820` sets the width.
