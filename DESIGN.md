# OpenLib design language

**The loaded track is the stage.** Its cover, waveform and cues fill the top of the window, coloured by its musical key. The library, the tools and the side panel stay neutral underneath.

## Principles

1. **Colour means music.** The interface has one colour, the key of the loaded track. Other colours belong to music data: cues, key badges, stars, waveform bands and cover art.
2. **One sheet, no dividers.** Nothing is separated by a line. Light, space and shape do that work: the glow of the loaded track fades out over the library, a gap marks a new group, a rounded highlight marks a row, and content fades where it runs under something. Only things that float (menus, dialogs, the selection bar) have a border and a shadow.
3. **One place for each job.** The sidebar says where you are, the stage plays, the table is the library, and one side panel explains what goes with it.
4. **Quiet until needed.** Checkboxes and play buttons appear on the row you point at. Preparation opens under the stage on request.
5. **Nothing moves under the pointer.** Switching something changes how it looks, not where it or its neighbours are, so hands can learn the place.
6. **Plain words.** Name the job ("Find duplicates"), not the mechanism.

## Layout

| Area | Size | Rules |
|---|---|---|
| Sidebar | Resizable, at least 180 px | Words, not a menu of icons. Library views are headings, playlists are a list, tools are small text at the bottom. The current place is brighter, with its count beside it. It has no background of its own. Hidden with ⌃⌘S; a 36 px strip then holds the window buttons. |
| Stage | Full, short or a single line | The remaining height decides. **Add to playlist** stays in every size, except in a narrow window with the cue editor closed. The table keeps at least five rows in a normal window. |
| Preparation | Under the stage | Cues, Beatgrid, Phrases and Timeline. Opening it hides nothing: the side panel stays beside it, search and filters stay above the table, and its waveform gets shorter before the stage does. |
| Filter row | 30 px controls | Search, then filters, then the count, then adding music on the right. |
| Table | Rows 48 px, compact 29 px | Runs from edge to edge and fades at the right edge when more columns follow. Spare width goes to the waveform and the title. |
| Side panel | Resizable | A raised card, 8 px from the window edge. Matches, Details, Queue and, while a set is open, Set. At least 290 px wide, 330 px with a set. Docked when it fits, beside the table and the cue editor; over the table when it does not. The button beside **Add music** opens and closes it, and never moves. |
| Sets page | In place of the table | Opened from the "Sets" heading in the sidebar. Search, **From a tracklist…**, **New set**, then one row per set: name, date and tracks, and its length against the target. Opening a set goes back to the library with the set in the side panel. |

Everything in the content column starts and ends on `Theme.gutter` (24 px). The window works down to 820 × 620: labels shorten first, then secondary actions move into a menu. A control never disappears without another way to reach it.

Escape closes the front-most thing: a menu or dialog, then the waveform look or library activity, then the options in Matches or, from a slot's matches, back to the slot, then a side panel that lies over the table. After that it clears the search, leaves a tool page, closes preparation, then the side panel's Details, Queue or Set, back to Matches, and last the message at the bottom.

## Tokens

They live in [`ui/tokens.slint`](ui/tokens.slint). Do not write a new colour in a component.

| Token | Use |
|---|---|
| `base`, `well`, `panel`, `over` | Opaque surfaces. `base-clear` is `base` at zero opacity, for fades |
| `surface`, `press`, `hover`, `selection` | Control fills: white at a low opacity, so they work on any surface |
| `line`, `line-hi` | Outlines of floating things, marks and handles. Never a divider between areas or rows |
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
| `WaveLook` | `ui/wave-look.slint` | Waveform style, colours and shape, with live previews |
| `Sheet` | `ui/theme.slint` | The surface of every dialog and of ⌘K, lit from above in the key's colour |
| `CommandPalette` | `ui/command-palette.slint` | Groups until you type, then one ranked list. One line per command |
| `AnchoredMenu` | `ui/app-menu.slint` | Every menu in the window, built in `src/desktop/actions/menus.rs`. Icons, sections made of space, and rare file commands in a submenu. macOS draws only the menu bar, text-editing menus and the narrow editor's overflow |
| `TagGrid` | `ui/tag-grid.slint` | Every tag, always in the same place. Switching one changes its colour, never the layout |
| `EnergyControl` | `ui/energy.slint` | Ten steps under Rating in Track details. The logic is in `src/desktop/actions/energy.rs`, the page that tunes the scale in `src/desktop/workflows/energy.rs` |
| `Preparation` | `ui/preparation.slint` | |
| `SidePanel` | `ui/side-panel.slint` | |
| `SetsPage`, `SetPanel` | `ui/sets.slint` | The list of sets, and the Set tab. The logic is in `src/desktop/sets.rs`, its rules in `src/desktop/sets/plan.rs` |
| `CurveStrip`, `CurveSheet` | `ui/curve.slint` | The energy curve above the slots, its editor, and the timeline of energy, BPM and key. The logic is in `src/desktop/curve.rs`, the draft and the plot beside it in `src/desktop/curve/` |
| `SetPlanSheet` | `ui/set-plan.slint` | The preview of filling empty slots and of a new order. The logic is in `src/desktop/set_plan.rs`, its words in `src/desktop/set_plan/words.rs` |
| `MatchesPanel` | `ui/suggest.slint` | The Matches tab: tracks that go after a track or fit a slot. The logic is in `src/desktop/suggest.rs`, its words in `src/desktop/suggest/words.rs`, the rules in `src/desktop/suggest_options.rs` |

Waveforms are drawn in Rust by one painter, [`src/desktop/wave_image.rs`](src/desktop/wave_image.rs), so the overview, the detail view and the table rows always share a look. The styles are Layers (the whole envelope in the key colour, mids lighter, highs near white), Blend (one colour mixed from the bands), Bars and Outline. Each can be mirrored or stand on the bottom edge. The played part is at full strength, the rest is dimmed.

## Energy

- **An estimate never looks like a fact.** A value the DJ set is `7` and fills the steps. An estimate is `~7`, only outlines them, and VoiceOver says "estimated energy 7". Unknown is a dash, never 0 or 1.
- **What the DJ sets always wins.** Estimating again never changes it, and **Use estimate** goes back in one click.
- **The line under the steps says where the value is from** and offers the one thing to do about it. It keeps its height, so nothing below moves.
- **Estimating is always asked for.** It never runs at import or with Analyze. The form says that estimates can be wrong.
- **The steps are one stop.** Arrows change the value, Return agrees with the estimate, Delete clears. Space still plays.

## The Set tab

- **Slots are numbered rows, with the way in above each.** A smooth transition is faint, a workable one muted. A weak one is white, bold and has a mark, so it never depends on colour. The count at the top steps through the weak ones and keeps its line when there are none.
- **An empty slot is an outline** with its number and "Choose a track", or the tracklist line it came from.
- **One slot can be the target.** A click or Return marks it, and again takes the mark away. An added track fills it when it is empty and goes after it when it is not; without a target it goes to the end. After a fill the next empty slot is the target. The add button says which: "Add to slot 3".
- **A drop says where it lands:** a line between slots, a fill on a slot. Dragging over the Set tab opens it, because Matches is in the same panel.
- **Maybe stays at the bottom** and never moves, so there is always somewhere to drop a track. It opens when it holds any.
- **⌘Z has two histories.** It is the set's while the Set tab shows and the set was edited last, or the keyboard is in the panel. Otherwise it is the library's. An edit counts from the moment it is accepted, not when it is saved, and stops counting if it turns out to change nothing. An edit made outside the panel says so in a message with Undo, which only takes back that edit.
- **An accepted edit is never lost.** Edits wait in a queue that belongs to their set (`src/desktop/sets/queue.rs`), also after the set is closed or another one opened, and on quit. Each is worked out on the set as it is by then and carries its revision. Duplicate, Save as playlist, the details and Delete wait for the edits before them.
- **When the library refuses an edit,** the edits waiting behind it go too, with a waiting Duplicate or Save as playlist. The set is read again and the message says why.
- **The energy curve is a strip between the weak line and the slots.** It shows only when the set has a curve and five slots still fit under it. Without a curve nothing takes its place; the set's menu has "Energy curve…". The line is the plan, each dot a track at its middle in time. Below it one sentence says how they go together: "5 of 8 tracks fit your plan." The slot under the pointer or the keyboard is pointed out and named instead: "Slot 5: energy 7, plan 6". A click opens the editor.
- **The details form sends only what was changed in it,** and nothing when nothing was.
- **A pin is a small mark under the number,** so nothing shifts, and VoiceOver says "pinned". It only stops automatic changes: by hand a pinned track still moves, changes and goes.
- **The set's rules are in its details:** the same track twice, tracks between two by one artist, and tracks from the last sessions. They count for matches and filling, never for what is added by hand, and the form says so.
- **Fill and Reorder show the whole set first.** They share one sheet. What would change is clear, the rest is quiet, and the way in stands above each row as in the slots. A sentence says before and after, and what gets worse as plainly as what gets better. Nothing changes until the one white button, which counts what it does: "Fill 5 slots".
- **A proposed track has a checkbox.** Without it the slot stays empty and the others are planned again. A slot nothing fits says why, and what to loosen.
- **A new order says "from 7" beside each moved number.** Now and New order swap in the same place. When there is nothing better the sheet says none was found, never that there is none.
- **A plan is for the set it was made from.** If the set changed in the meantime the library refuses it, and the sheet stays open with a new plan and says so. After 300 ms a plan says it is being worked on, and one that comes late is dropped.
- **Each is one step to undo,** "Fill 5 empty slots" or "Reorder set", and the first changed slot comes into view.

## Energy curves and timelines

- **Both are the same sheet and the same plot.** The editor changes a curve. The timeline shows energy, BPM and key on one axis, to read only, for a set, a playlist or a past session.
- **A curve is a draft until Apply,** which is one step to undo, "Set energy curve" or "Clear energy curve". When the library refuses it, the sheet stays open with the draft. A click beside the sheet does not close it once something was changed.
- **Points are square and tracks are round.** An energy the DJ set is a white dot, an estimate a grey one, an unknown one a hollow mark on the bottom edge. The legend names them, and the words always say it: `7`, `~7`, "no energy". Dots never take a colour from the key.
- **A sentence comes first.** It says what the plan is for while there is none, then how many tracks fit it, which is furthest off, and how many have no energy. A timeline without a plan says its lowest and highest energy and BPM.
- **The band around the plan is where a track fits:** 1.5 levels either way, because energies are whole levels and many are estimates. From a track outside it a thin line goes to the plan, so how far off it is never depends on colour.
- **Anywhere over the plot the pointer reads it.** A line stands at the track, the point or the time under it, and the words above that line say the time, the plan and the track. Without the pointer it stands at the chosen point or the cursor, so the keyboard reads the same. The words have a row of their own and never cover the plot.
- **Shapes are chosen by their picture.** Each brings its usual levels. There is no range to set: drag the points for another one.
- **What is missing is a gap,** never a zero, and is counted in words. What lies past the target length has its own ground.
- **A shape keeps its name until a point changes.** Then it is Custom. "From my tracks…" reads a curve off an opener, a closer and one to three peaks. An energy given there is only used for the curve.
- **Plots are vector paths,** a few for any number of tracks, so 1,000 tracks stay fluid. Rust makes them in `src/desktop/curve/plot.rs` for the size the plot reports.

## Matches

- **One tab answers one question: what goes well here?** Without a set it is about the selected track, and follows the selection. With a set open, two segments choose between that and a slot. The slot's "Find match" button, S, the menus and ⌘K open it. It is the panel's first tab, and the one it rests on. While another track is loaded, "Match loaded track" goes to that one, until the selection changes.
- **It explains itself.** One line says what to do while there are matches. Without a track three short lines say how to begin, and a track with neither BPM nor key offers to be analyzed. The two rules are always in view, in full words.
- **What must match is on top, everything else is under "More options",** in place of the matches, with a number when something there is not as usual. A changed rule or another track asks again after a short pause. The old rows stay until the new ones come, and dim only when that takes longer than 0.3 s.
- **Every row says why it is there,** in words. For a slot that is the way in and the way out, with the energy beside the artist. It never shows a score or promises a perfect track. A weak mix has a sign and words.
- **What is left out is counted.** Tracks without a BPM or a key are named above the list, not hidden.
- **When five tracks or fewer fit, up to three buttons loosen a rule** and say how many tracks each adds. A rule of the set says "in the whole set" and is one step to undo.
- **Nothing is added by itself.** A click chooses, Space or a double click plays, "Surprise me" only chooses. Return, the row's plus or the one primary button adds the track to the queue or puts it in the slot, and the button says which. Then the tab goes to the next empty slot and says so. A replaced track keeps it where it is.
- **What shows is what is used.** Title, neighbours and button all belong to the answer on screen. When the set has changed since, nothing is put in: the tab asks again and says why. A question the library refuses leaves no rows behind, only the reason.
- **It is no dialog.** The table, playback and shortcuts work beside it, and it only works while it shows. A refresh never takes the keyboard or the chosen track away. For a slot ⌘Z is the set's, and goes back to the slot it empties.
- **A full set has no new slot.** At 1,000 slots › rests after the last one, and the note says that there is no room.
- **Learning is off until it is switched on,** under Settings → Matches. The page says what it looks at and what it knows, in numbers.

## Motion

Only the pointer gets motion: 110 ms for hover and press, 180 ms for menus and bars. ⌘K, selection, tabs and shortcuts change at once. Dragging follows the pointer with no easing. Reduced motion is not supported yet.

## Keyboard and VoiceOver

- **Everything works without a pointer.** Tab goes from control to control. A list, a set of tabs or a set of choices is one stop, and the arrows move inside it. What appears on the row you point at also has a key or a place in that row's menu.
- **F6 and ⇧F6 go from area to area:** sidebar, stage, preparation, filters, table or tool page, side panel.
- **The keyboard always has a visible place.** The ring shows while the keyboard is in use and goes with the next click. A dialog keeps the keyboard and gives it back to what opened it. When that has gone, the table takes it, or the open tool page.
- **Scrolling never moves the cursor.** The row at the cursor comes back into view when the list takes the keyboard, or when a key acts on it.
- **Typing is never a shortcut.** While the keyboard is in a text field, on any page, keys such as ⌘[ and ⌘Z belong to the field.
- **⇧F10 or ⌃Return is the right click.**
- **In a set:** A on a track adds it. In the slots, Return marks the target, ⌥↑ and ⌥↓ move, M moves to Maybe, P pins or unpins, ⌫ removes. In Maybe, Return or M puts a track back.
- **In the preview of a fill or a new order:** the list is one stop and has the keyboard first. ↑ and ↓ go from slot to slot, Space plays, Return ticks a proposed track. Escape leaves the set as it is.
- **In an energy curve:** the plot is one stop. ← and → choose a point, ↑ and ↓ change its energy by 0.5, ⌥← and ⌥→ move it in time, A adds one, ⌫ removes it. Its time and energy can also be typed below. In a timeline the arrows go from track to track. Every change is said.
- **In Matches:** S on a slot opens them, with the keyboard on the first. The tracks are one stop: Space plays, Return adds to the queue or puts in the slot, A adds to the open set, ⇧F10 opens the track's menu. ← and → go to the slot before and after. Escape leaves the options, then goes back to the slot.
- **VoiceOver reads names in plain words.** A row says its title first, then what helps to choose it. State is said as state (checked, selected, expanded), not only shown as a colour. Decoration and repeated text have no role.
- **Announce only what changes out of sight:** messages, progress, and the command that ⌘K would choose.

## Notes for contributors

- Side-panel changes go through one function, `show_panel` in `src/desktop/actions.rs`. Do not make two `changed` handlers update each other.
- Put a `FocusScope` **before** the `TouchArea` or `DragArea` in a control. Above it, it swallows the first click or drag. Test a drag with a real pointer, as in `src/desktop/actions/column_steps.rs`.
- Focus rings test `Focus.by-keys`. Put a dialog's content in a `FocusTrap`, call its `enter()` when it opens, and call `return-focus()` when it closes. Both are in [`ui/focus.slint`](ui/focus.slint).
- Give a list or group with one stop `accessible-delegate-focus`: the index of the current row among the rows that exist. A `ListView` only builds the rows in view, so use `Focus.row-in-view`, which gives -1 when the row is not among them.
- Before a window-wide shortcut acts, ask `Focus.typing()`. Bindings use `Focus.in-text`. Do not keep flags for single fields.
- Replacing a model builds its rows anew, and the keyboard goes with the row it was on. Use `refill` in `src/desktop/workspace.rs`.
- A new shortcut also goes in `SHORTCUTS` in `src/desktop/actions/commands.rs`. The smoke test presses real keys; its steps are in `src/desktop/actions/keys.rs`, those of energy in `src/desktop/actions/energy_steps.rs`, those of the set builder in `src/desktop/actions/set_steps.rs`, with pins, filling and reordering in `set_plan_steps.rs` beside it, and those of matches in `src/desktop/actions/suggest_steps.rs`.
- Animate `transform-scale-x` and `transform-scale-y`, not `transform-scale`. Otherwise the element disappears.
- Any "binding loop" message is a bug.
- Check visual changes in the native renderer. `OPENLIB_DATA_DIR=$(mktemp -d) OPENLIB_SMOKE_SCREENSHOT=/tmp/ui.png cargo run --locked -- --smoke-test` saves a screenshot without touching your library, and `OPENLIB_SMOKE_WIDTH=820` sets the width.
