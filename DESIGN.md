# OpenLib design language

**The loaded track is the stage.** Its cover, waveform and cues fill the top of the window, coloured by its musical key. The library, the tools and the side panel stay neutral underneath.

## Principles

1. **Colour means music.** The interface has one colour, the key of the loaded track. Other colours belong to music data: cues, key badges, stars, waveform bands and cover art.
2. **One sheet, no dividers.** Nothing is separated by a line. Light, space and shape do that work: the glow of the loaded track fades out over the library, a gap marks a new group, a rounded highlight marks a row, and content fades where it runs under something. Only things that float (menus, dialogs, the selection bar) have a border and a shadow.
3. **One place for each job.** The sidebar says where you are, the stage plays, the table is the library, and one side panel explains what goes with it.
4. **Quiet until needed.** Checkboxes and play buttons appear on the row you point at. Preparation opens under the stage on request.
5. **Nothing moves under the pointer.** Switching something changes how it looks, not where it or its neighbours are, so hands can learn the place.
6. **Plain words.** Name the job ("Find duplicates"), not the mechanism.
7. **One filled button in a view.** It is what the view is for: adding the chosen match, marking as reviewed, a new set. **Add music** is quiet, because it is not what a DJ does all day. Settings are rows, the name on the left and the value on the right, without boxes. A control stands beside what it acts on: a track's on its side, what concerns both between them. A warning shows only when there is one, on a line that always keeps its height.

## Layout

| Area | Size | Rules |
|---|---|---|
| Sidebar | Resizable, at least 180 px | Words, not a menu of icons. Library views are headings, playlists are a list, tools are small text at the bottom. The current place is brighter, with its count beside it. It has no background of its own. Hidden with ⌃⌘S; a 36 px strip then holds the window buttons. |
| Stage | Full, short or a single line | The remaining height decides. Full, it also has the stars of the loaded track. **Add to playlist** and the stars give way in a narrow window, and are then still in **⋯**, which stays in every size. The title, the cover and **⋯** open one menu, which is about the loaded track whatever the table shows. The table keeps at least five rows in a normal window. |
| Preparation | Under the stage | Cues, Beatgrid, Phrases and Timeline. Opening it hides nothing: the side panel stays beside it, search and filters stay above the table, and its waveform gets shorter before the stage does. |
| Filter row | 30 px controls | Search, then filters, then the count, then adding music on the right. The user says which filters and in which order. `src/desktop/filter_row.rs` alone works out what fits and where it stands; a button never gets wider with its value, so choosing moves nothing. **Add music** is quiet and always there. |
| Table | Rows 48 px, compact 29 px | Runs from edge to edge and fades at the right edge when more columns follow. Spare width goes to the waveform, up to 300 px, and the title. On the row under the pointer, **Add to queue** (or to the open set) and **⋯** lie over the last column, at the same place in every row. |
| Side panel | Resizable | A raised card, 8 px from the window edge. In every tab the words start and end on `Theme.inset` (16 px), and what lights up under a row stands 4 px from the edge. Matches, Details, Queue and, while a set is open, Set. At least 290 px wide, 330 px with a set. Docked when it fits, beside the table and the cue editor; over the table when it does not. The button beside **Add music** opens and closes it, and never moves. |
| Tool pages, Sets page | One column of at most 760 px, in the middle | The title (22 px) stands over the left edge of the column with one line below it, and the way back hangs beside it. In a narrow window it stands before the title. `Theme.page-margin` works out what is beside the column. |
| Sets page | In place of the table | Opened from the "Sets" heading in the sidebar. Search, **From a tracklist…**, **New set**, then one row per set: name, date and tracks, and its length against the target. Opening a set goes back to the library with the set in the side panel. |

Everything in the content column starts and ends on `Theme.gutter` (24 px). The window works down to 820 × 620: labels shorten first, then secondary actions move into a menu. A control never disappears without another way to reach it.

Escape closes the front-most thing: a menu or dialog, then the waveform look or library activity, then the options in Matches, or from what sounds alike back to the mixes, or from a slot's matches back to the slot, then a side panel that lies over the table. After that it clears the search, leaves a tool page, closes preparation, then the side panel's Details, Queue or Set, back to Matches, and last the message at the bottom.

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

- **Type:** DM Sans, with Menlo only for times that change constantly. Use weight and tone before size. Sizes are `text-mark` 11, `text-small` 12, `text-control` 12.5, `text-body` 13, `text-row` 13.5, `text-heading` 16, `text-title` 18 and `text-page` 22, and weights 450, 500, 600 and 650. Only the stage has larger ones. `tests/design.rs` fails for any other.
- **Space:** 24 around the content (`gutter`), 16 within a card (`inset`), 24 between groups, 8 between controls in a form, 6 between buttons in a row, 4 between two lines that belong together. Something that lights up under the pointer reaches 8 past its words, so that the words line up with what is above them: use `TextButton`.
- **Forms:** two fields that belong together, such as the lowest and the highest BPM, share a row (`half` in `EditorField`).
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
| `VibeGrid` | `ui/vibe-grid.slint` | Seven pairs of opposites and the user's own vibes, always in the same place. One stop, with arrows inside |
| `ScaleFilter`, `ScaleMenu`, `FilterRowEditor` | `ui/filters.slint` | The Energy and Rating buttons, their one chooser, and the sheet of the filter row. The chooser is one row of steps: a click is one level, **Add range** or a drag makes it a range, and it stays open while choices are tried |
| `Stars` | `ui/scales.slint` | A rating as five stars, in the table and on the stage. A click on the last lit one clears it |
| `StepTips` | `ui/scales.slint` | The one tip above a star or an energy level, which changes its words without going away. The words are from `src/desktop/scale_words.rs`, also for the chooser and VoiceOver |
| `VibeDetails`, `VibeFilter`, `VibeMenu`, `VibeSheets` | `ui/vibes.slint` | The lines in Track details, the filter, and the sheets for the model, a new vibe and genres. The logic is in `src/desktop/actions/vibes.rs`, `vibe_maker.rs` and `genres.rs`, the words in `vibe_words.rs`, the page in Settings in `src/desktop/workflows/vibes.rs` |
| `Preparation` | `ui/preparation.slint` | |
| `SidePanel` | `ui/side-panel.slint` | |
| `SetsPage`, `SetPanel` | `ui/sets.slint` | The list of sets, and the Set tab. The logic is in `src/desktop/sets.rs`, its rules in `src/desktop/sets/plan.rs` |
| `CurveStrip`, `CurveSheet` | `ui/curve.slint` | The energy curve above the slots, its editor, and the timeline of energy, BPM and key. The logic is in `src/desktop/curve.rs`, the draft and the plot beside it in `src/desktop/curve/` |
| `SetPlanSheet` | `ui/set-plan.slint` | The preview of filling empty slots and of a new order. The logic is in `src/desktop/set_plan.rs`, its words in `src/desktop/set_plan/words.rs` |
| `MatchesPanel` | `ui/suggest.slint` | The Matches tab: tracks that go after a track or fit a slot. The logic is in `src/desktop/suggest.rs`, its words in `src/desktop/suggest/words.rs`, the rules in `src/desktop/suggest_options.rs` |
| `TransitionSheet` | `ui/transition.slint` | The preview of how one track goes into the next. The logic is in `src/desktop/transition.rs`, its words, waves and pairs in `src/desktop/transition/`, the sound in `src/desktop/transition/engine.rs` |
| `MixLane`, `MixTrack`, `SideSettings` | `ui/transition.slint` | One side of that preview: its wave on the shared time axis with the lane of its words, its track, and its settings |
| `Stepper` | `ui/transition.slint` | A value between a quiet − and +. One stop, and arrows change it |
| `Switch`, `TextButton` | `ui/theme.slint` | On or off at the end of a row, and a quiet button whose words line up with what is above them |
| `VibePopover` | `ui/suggest.slint` | What the third menu in Matches opens: how close to stay in sound, and up to four vibes to go towards, in a `VibeGrid`. It lies beside the panel, so that the list it steers stays in view. Its words are in `src/desktop/suggest/vibes.rs` |
| `TrackLine` | `ui/suggest.slint` | A track on two lines, title and reason, in Matches and in "Try another…" |

Waveforms are drawn in Rust by one painter, [`src/desktop/wave_image.rs`](src/desktop/wave_image.rs), so the overview, the detail view and the table rows always share a look. The styles are Layers (the whole envelope in the key colour, mids lighter, highs near white), Blend (one colour mixed from the bands), Bars and Outline. Each can be mirrored or stand on the bottom edge. The played part is at full strength, the rest is dimmed.

## Energy

- **An estimate never looks like a fact.** A value the DJ set is `7` and fills the steps. An estimate is `~7`, only outlines them, and VoiceOver says "estimated energy 7". Unknown is a dash, never 0 or 1.
- **What the DJ sets always wins.** Estimating again never changes it, and **Use estimate** goes back in one click, **Use estimates** for several.
- **Clear leaves no energy,** neither a set value nor an estimate, and one step brings both back. Nothing estimates again by itself.
- **The line under the steps says where the value is from** and offers the one thing to do about it. It keeps its height, so nothing below moves.
- **Estimating is always asked for.** It never runs at import or with Analyze. The form says that estimates can be wrong.
- **The steps are one stop.** Arrows change the value, Return agrees with the estimate, Delete clears, the estimate too. Space still plays.

## Vibes

- **A vibe is a word, never a number.** It stands between two opposites, and the clear side is white. In between is a place too, and VoiceOver says "Dark and bright: in between".
- **It is an estimate and looks like one.** The heading says "estimated". Nothing here can be edited.
- **The two that are often wrong stand apart.** Instrumental and vocal, varied and hypnotic come under "Less reliable" and are never white. In a grid they are the last two rows. The table leaves them out.
- **Every word keeps its place.** In the filter all that is chosen must hold, and the other side of a pair goes off by itself. The button names two and counts the rest: "Dark + 2".
- **Nothing is fetched or analyzed by itself.** One sheet says what the model is, how large, and from where, before its one white button. It can be closed while the download runs, and Library activity shows it.
- **What changes is shown first.** A new vibe lists the tracks that would have it. Genres are a list to check off, each with the tracks it comes from.

## Export

- **The format of the last export is chosen again;** the scope never is.
- **CSV columns are a grid of checkboxes under "Columns",** below the playlists, so that choosing a format moves nothing above. The grid is one stop, with arrows inside. All, None and Default are one click, and no column at all is said in words.
- **Keys leave in one notation,** musical unless Camelot is chosen, with a note that spreadsheet apps can read 10A as a time.

## The Set tab

- **Slots are numbered rows, with the way in above each.** A smooth transition is faint, a workable one muted. A weak one is white, bold and has a mark, so it never depends on colour. The count at the top steps through the weak ones and keeps its line when there are none.
- **An empty slot is an outline** with its number and "Choose a track", or the tracklist line it came from.
- **One slot can be the target.** A click or Return marks it, and again takes the mark away. An added track fills it when it is empty and goes after it when it is not; without a target it goes to the end. After a fill the next empty slot is the target. The add button says which: "Add to slot 3".
- **A drop says where it lands:** a line between slots, a fill on a slot. Dragging over the Set tab opens it, because Matches is in the same panel.
- **Maybe stays at the bottom** and never moves, so there is always somewhere to drop a track. It opens when it holds any.
- **The selection bar never cuts a button.** In a narrow window labels give way to their icons with a tooltip, the most familiar ones first. It only acts on the selection, which loses what leaves the open view and keeps what a filter hides.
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

- **One tab answers one question: what goes well here?** Without a set it is about the selected track, and follows the selection. With a set open, two segments choose between that and a slot. The slot's "Find match" button, S, the menus and ⌘K open it. It is the panel's first tab, and the one it rests on. While another track is loaded, "Match loaded track" under More goes to that one, until the selection changes.
- **It explains itself.** A heading says what is matched, one quiet line what is known of it. The two rules and the vibe are always in view. In a narrow panel their words get shorter, and VoiceOver still says all of them. Without a track three short lines say how to begin, and a track with neither BPM nor key offers to be analyzed.
- **What must match is on top, everything else is under "More",** in place of the matches, with a number when something there is not as usual. A changed rule or another track asks again after a short pause. The old rows stay until the new ones come, and dim only when that takes longer than 0.3 s.
- **A vibe steers, it does not leave out.** The third menu, "Any vibe", changes the order: "Darker", "Close in sound", "Darker + 2". A fifth vibe is refused in words. It counts for a slot, a fill and a preset too. "Must-have vibes" under More does leave tracks out, and only then are tracks without an analysis counted. While nothing in the library is analyzed, the menu stays and offers the analysis.
- **"Find similar" sorts by sound alone,** at any BPM and key, in the same tab: "Sounds like North Pier". It has no rules and leaves those of the mixes as they were. It belongs to the selected track, also with a set open. "Back to mixes" or Escape goes back. Words, never numbers: "sounds close", "somewhat alike", "same recording".
- **Every row says why it is there,** in words under the title. For a slot between two tracks that is the way in and the way out. Artist and energy are in the tooltip and in what VoiceOver says. It never shows a score or promises a perfect track. A weak mix has a sign and words.
- **What is left out is counted,** each track once, on the line above the list: "17 tracks fit, 4 left out without BPM or key". "More" is on the same line.
- **When five tracks or fewer fit, up to three rows loosen a rule** and say how many tracks each adds. The whole row is the button. A rule of the set says "in the whole set" and is one step to undo.
- **Nothing is added by itself.** A click chooses, Space or a double click plays, "Surprise me" only chooses. Return, the row's plus or the one primary button adds the track to the queue or puts it in the slot, and the button says which. Then the tab goes to the next empty slot and says so. A replaced track keeps it where it is.
- **What shows is what is used.** Title, neighbours and button all belong to the answer on screen. When the set has changed since, nothing is put in: the tab asks again and says why. A question the library refuses leaves no rows behind, only the reason.
- **It is no dialog.** The table, playback and shortcuts work beside it, and it only works while it shows. A refresh never takes the keyboard or the chosen track away. For a slot ⌘Z is the set's, and goes back to the slot it empties.
- **A full set has no new slot.** At 1,000 slots › rests after the last one, and the note says that there is no room.
- **Learning is off until it is switched on,** under Settings → Matches. The page says what it looks at and what it knows, in numbers.

## Transition preview

- **One sheet, from everywhere:** T or a click on the way in above a slot, T in Matches, "Preview mix" beside the hard cut, and "Play transitions" for a whole set.
- **Both waves share one time axis.** What stands above each other sounds together. Their words stand in a lane beside each wave, never on it, and one that would overlap is hidden. The mix point always shows. One playhead crosses both, and a side that loops shows its own head as well. A nudge moves the wave, marks and loop of B with its sound. A and B stand above the two columns of settings.
- **A drag moves the mix point, not the view.** The wave and the words "Mix out 1:25" are both the handle. The wave follows the pointer 1:1 and goes to the nearest bar when let go, with ⌥ to where it is. A click moves the playhead there, and does not start or stop it.
- **It is painted once for each plan,** in the user's waveform look and each track's key colour. While it plays only the heads move. A closed sheet has no timer and no audio in memory. A track that was never analyzed is drawn from the audio of its part, or the lane says "No waveform".
- **What shows is what sounds.** After a change the old picture and sound stay until the new audio is ready, then both change at once. Only a wave that was moved stays where it was dropped, while the old sound goes on until the new audio is there. A late answer is dropped. "Preparing audio…" shows after 0.3 s. If it fails, the sound stops, the error stays, and Play tries again.
- **Two columns and a middle.** The settings of A are on the left, those of B on the right. Play, the crossfader, the fade and sync concern both and stand between them. The waves take the height a larger window has, the columns stay together.
- **"Try another…" takes the place of the columns.** Only the list, Play with the fader, and one white button stay. ✕ and Escape close the list first, then the sheet.
- **A loop is drawn, heard and saved with the same length,** on the track's own grid. "Save loop as hot cue" rests while a moved mix point is not planned yet.
- **It follows the set and the library.** When a slot, a neighbour or a track changes, the pair is read again. When it is gone, nothing plays, nothing can be put anywhere, and the sheet says why.
- **The title says which two, the words beside it how they go together.** The line at the bottom says what is wrong or not known: no BPM, a guessed downbeat, vocals over vocals. Unknown vocals are called unknown, never "no vocals".
- **It changes nothing by itself.** Only "Put in slot 5", "Add to queue" and "Save loop as hot cue" do. The first and the last are one step to undo; a queued track is taken out in Queue. Only the overlap and tempo sync are remembered, until the app quits.
- **It borrows the sound.** The main deck pauses when it opens, cannot be started or given another track from behind it, and is still paused where it was when it closes. Space, the media keys and the volume belong to the sheet until then.
- **Play transitions never bridges a gap.** It plays each pair of neighbours, stops after the last, and says which slots were left out and why. A transition whose audio cannot be loaded is skipped and counted; a track from Try another that fails is not, and its error stays. An error of the sound output stops it.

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
- **In Matches:** S on a slot opens them, with the keyboard on the first. The tracks are one stop: Space plays, Return adds to the queue or puts in the slot, A adds to the open set, ⇧F10 opens the track's menu. ← and → go to the slot before and after. Escape leaves the options, then goes back from what sounds alike to the mixes, or to the slot. In the vibe menu the grid is one stop: the arrows go from word to word, Space chooses, Escape closes.
- **In a transition preview:** Space plays wherever the keyboard is, and Return presses a button. On "Mix out" and "Mix in" ← and → move the point by a bar, with ⇧ by a beat. In "Try another…" ↑ and ↓ choose, Return puts the track into the preview. Escape leaves the list, then closes the sheet.
- **VoiceOver reads names in plain words.** A row says its title first, then what helps to choose it. State is said as state (checked, selected, expanded), not only shown as a colour. Decoration and repeated text have no role.
- **Announce only what changes out of sight:** messages, progress, and the command that ⌘K would choose.

## Notes for contributors

- Side-panel changes go through one function, `show_panel` in `src/desktop/actions.rs`. Do not make two `changed` handlers update each other.
- Put a `FocusScope` **before** the `TouchArea` or `DragArea` in a control. Above it, it swallows the first click or drag. Test a drag with a real pointer, as in `src/desktop/actions/column_steps.rs`.
- A list that is dragged within scrolls by itself near its ends with `EdgeScroll` (`ui/edge-scroll.slint`), under one `DropArea` over the whole list, so the drop line stays right while rows move under a resting pointer.
- A wrapped `Text` under an `if` inside a `ScrollView` needs an explicit width. Otherwise the content is measured too short and its end cannot be reached.
- Focus rings test `Focus.by-keys`. Put a dialog's content in a `FocusTrap`, call its `enter()` when it opens, and call `return-focus()` when it closes. Both are in [`ui/focus.slint`](ui/focus.slint).
- Give a list or group with one stop `accessible-delegate-focus`: the index of the current row among the rows that exist. A `ListView` only builds the rows in view, so use `Focus.row-in-view`, which gives -1 when the row is not among them.
- Before a window-wide shortcut acts, ask `Focus.typing()`. Bindings use `Focus.in-text`. Do not keep flags for single fields.
- Replacing a model builds its rows anew, and the keyboard goes with the row it was on. Use `refill` in `src/desktop/workspace.rs`.
- A new shortcut also goes in `SHORTCUTS` in `src/desktop/actions/commands.rs`. The smoke test presses real keys; its steps are in `src/desktop/actions/keys.rs`, those of energy in `src/desktop/actions/energy_steps.rs`, those of vibes in `src/desktop/actions/vibe_steps.rs`, those of the set builder in `src/desktop/actions/set_steps.rs`, with pins, filling and reordering in `set_plan_steps.rs` beside it, and those of matches in `src/desktop/actions/suggest_steps.rs`.
- Animate `transform-scale-x` and `transform-scale-y`, not `transform-scale`. Otherwise the element disappears.
- Any "binding loop" message is a bug.
- Check visual changes in the native renderer. `OPENLIB_DATA_DIR=$(mktemp -d) OPENLIB_SMOKE_SCREENSHOT=/tmp/ui.png cargo run --locked -- --smoke-test` saves a screenshot without touching your library, and `OPENLIB_SMOKE_WIDTH=820` sets the width. `--smoke-test=matches` runs one part.
