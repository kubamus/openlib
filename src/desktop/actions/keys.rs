//! The keyboard half of the smoke test: real key events, checked against what VoiceOver would
//! read next. One step per tick, because Slint moves the keyboard between events.

use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use slint::{
    ComponentHandle, Model, SharedString,
    platform::{Key, WindowEvent},
};

use super::super::{
    Focus, TableLayout,
    focus::{Voice, voice},
};
use super::{Deck, MainWindow, SpectrogramState, Workspace};

type Check = fn(&MainWindow, &Voice) -> bool;

enum Step {
    Do(fn(&MainWindow)),
    /// Modifiers, then the key.
    Press(&'static [Key], SharedString),
    /// Tab, or ⇧Tab, all the way around the open dialog. Every stop has to be inside it, and
    /// both ways have to have as many stops.
    Around(bool),
    /// F6, or ⇧F6, from the table until it is back there, past every one of these areas.
    Regions(bool, &'static [&'static str]),
    /// Tab until the check holds.
    Tab,
}

pub(super) struct Keys {
    steps: Vec<(&'static str, Step, Check)>,
    at: usize,
    since: Instant,
    /// Where the keyboard has been in this step.
    been: Vec<Voice>,
    around: usize,
}

fn key(key: Key) -> SharedString {
    key.into()
}

fn anything(_: &MainWindow, _: &Voice) -> bool {
    true
}

/// The keyboard is on the table, and VoiceOver on the row at the cursor.
fn on_row(ui: &MainWindow, voice: &Voice) -> bool {
    let view = ui.global::<Workspace>();
    voice.role == "list-item"
        && view
            .get_tracks()
            .row_data(view.get_cursor_index() as usize)
            .is_some_and(|track| voice.label.starts_with(track.title.as_str()))
}

fn chosen(ui: &MainWindow) -> Vec<usize> {
    let tracks = ui.global::<Workspace>().get_tracks();
    tracks.iter().enumerate().filter(|(_, track)| track.selected).map(|(row, _)| row).collect()
}

fn on_row_with(ui: &MainWindow, voice: &Voice, cursor: i32, rows: &[usize]) -> bool {
    on_row(ui, voice) && ui.global::<Workspace>().get_cursor_index() == cursor && chosen(ui) == rows
}

/// VoiceOver is on this choice of the open menu.
fn on_choice(ui: &MainWindow, voice: &Voice, last: bool) -> bool {
    let view = ui.global::<Workspace>();
    let options = view.get_menu_items();
    let mut usable = options.iter().filter(|option| !option.disabled);
    let option = if last { usable.last() } else { usable.next() };
    view.get_menu_open() && option.is_some_and(|option| voice.label.starts_with(option.label.as_str()))
}

fn command(ui: &MainWindow, name: &str) {
    ui.global::<Workspace>().invoke_command(name.into());
}

/// Not on the dialog itself, which it only passes on the way to the first control.
fn on_control(voice: &Voice, dialog: &str) -> bool {
    voice.role != "groupbox" && voice.inside(dialog)
}

fn in_form(ui: &MainWindow, voice: &Voice) -> bool {
    let title = ui.global::<Workspace>().get_form_title();
    !title.is_empty() && on_control(voice, &title)
}

fn on_queue_row(ui: &MainWindow, voice: &Voice, row: usize) -> bool {
    voice.role == "list-item"
        && voice.inside("Queue")
        && ui.global::<Deck>().get_queue().row_data(row).is_some_and(|track| voice.label.starts_with(track.title.as_str()))
}

fn widths(ui: &MainWindow) -> f32 {
    ui.global::<TableLayout>().get_columns().iter().map(|column| column.width).sum()
}

const ALL_REGIONS: &[&str] = &["Sidebar", "Loaded track", "Search and filters", "Side panel"];

impl Keys {
    pub(super) fn new() -> Self {
        use Step::{Around, Do, Press, Regions, Tab};
        let press = |code: Key| Press(&[], key(code));
        let letter = |text: &str| Press(&[], text.into());
        // Slint calls ⌘ Control and ⌃ Meta on macOS.
        const COMMAND: &[Key] = &[Key::Control];
        // The other way to a menu. Windows keyboards have a key for it.
        #[cfg(target_os = "macos")]
        const MENU: (&[Key], Key) = (&[Key::Meta], Key::Return);
        #[cfg(windows)]
        const MENU: (&[Key], Key) = (&[], Key::Menu);
        const SHIFT: &[Key] = &[Key::Shift];
        const OPTION: &[Key] = &[Key::Alt];
        let steps: Vec<(&'static str, Step, Check)> = vec![
            ("the whole library", Do(|ui| {
                command(ui, "clear-filters");
                ui.global::<Workspace>().invoke_navigate("library".into());
                command(ui, "panel:matches");
            }), |ui, _| ui.global::<Workspace>().get_tracks().row_count() >= 10),
            // The table.
            ("the table takes the keyboard", Do(|ui| {
                ui.invoke_focus_table();
                ui.global::<Workspace>().invoke_select(4, false, false);
            }), |ui, voice| on_row_with(ui, voice, 4, &[4])),
            ("Home", press(Key::Home), |ui, voice| on_row_with(ui, voice, 0, &[0]) && ui.global::<Focus>().get_by_keys()),
            ("⌘↓ keeps the selection", Press(COMMAND, key(Key::DownArrow)), |ui, voice| on_row_with(ui, voice, 1, &[0])),
            ("⌘↓ again", Press(COMMAND, key(Key::DownArrow)), |ui, voice| on_row_with(ui, voice, 2, &[0])),
            ("⌘Return adds the row", Press(COMMAND, key(Key::Return)), |ui, voice| on_row_with(ui, voice, 2, &[0, 2])),
            ("↓ selects one row", press(Key::DownArrow), |ui, voice| on_row_with(ui, voice, 3, &[3])),
            ("⇧↓ selects a range", Press(SHIFT, key(Key::DownArrow)), |ui, voice| on_row_with(ui, voice, 4, &[3, 4])),
            ("End", press(Key::End), |ui, voice| {
                let last = ui.global::<Workspace>().get_tracks().row_count() - 1;
                on_row_with(ui, voice, last as i32, &[last])
            }),
            ("Home again", press(Key::Home), |ui, voice| on_row_with(ui, voice, 0, &[0])),
            ("⇧Tab goes to the columns", Press(SHIFT, key(Key::Backtab)), |ui, voice| {
                voice.inside("Columns") && { WIDTH.set(widths(ui)); true }
            }),
            ("→ makes a column wider", press(Key::RightArrow), |ui, voice| voice.inside("Columns") && widths(ui) > WIDTH.get()),
            ("Home puts it back", press(Key::Home), |ui, voice| voice.inside("Columns") && widths(ui) == WIDTH.get()),
            ("↓ on a heading goes into the table", press(Key::DownArrow), |ui, voice| on_row_with(ui, voice, 1, &[1])),
            ("Home once more", press(Key::Home), |ui, voice| on_row_with(ui, voice, 0, &[0])),
            // The menu of a row.
            ("⇧F10 opens the menu on its first choice", Press(SHIFT, key(Key::F10)), |ui, voice| on_choice(ui, voice, false)),
            ("End goes to the last choice", press(Key::End), |ui, voice| on_choice(ui, voice, true)),
            ("Home goes to the first choice", press(Key::Home), |ui, voice| on_choice(ui, voice, false)),
            ("Escape closes the menu", press(Key::Escape), |ui, voice| !ui.global::<Workspace>().get_menu_open() && on_row(ui, voice)),
            ("⌃Return opens the menu", Press(MENU.0, key(MENU.1)), |ui, voice| on_choice(ui, voice, false)),
            ("Escape closes it again", press(Key::Escape), |ui, voice| !ui.global::<Workspace>().get_menu_open() && on_row(ui, voice)),
            ("T edits the tags", letter("t"), in_form),
            ("Escape goes back to the row", press(Key::Escape), on_row),
            // Dialogs keep the keyboard, and give it back.
            ("the playlist form", Do(|ui| command(ui, "new-playlist")), in_form),
            ("Tab stays in the form", Around(true), in_form),
            ("⇧Tab stays in the form", Around(false), in_form),
            ("F6 does not leave the form", press(Key::F6), in_form),
            ("the form gives the keyboard back", press(Key::Escape), on_row),
            ("a low window", Do(|ui| {
                SIZE.set(ui.window().size().to_logical(ui.window().scale_factor()));
                ui.window().set_size(slint::LogicalSize::new(SIZE.get().width, 620.0));
            }), |ui, _| ui.window().size().to_logical(ui.window().scale_factor()).height < 625.0),
            ("the shortcuts, which no longer fit", Do(|ui| command(ui, "shortcuts")), |_, voice| voice.label == "Shortcuts"),
            ("End scrolls them", press(Key::End), |_, voice| voice.label == "Shortcuts"),
            ("Tab goes on to Close", press(Key::Tab), |_, voice| voice.role == "button"),
            ("the shortcuts give the keyboard back", press(Key::Escape), on_row),
            ("the window as it was", Do(|ui| ui.window().set_size(SIZE.get())), on_row),
            ("the columns", Do(|ui| command(ui, "track-columns")), |_, voice| on_control(voice, "Track columns")),
            ("Tab stays in the columns", Around(true), |_, voice| on_control(voice, "Track columns")),
            ("⇧Tab stays in the columns", Around(false), |_, voice| on_control(voice, "Track columns")),
            ("Tab to a column that can move down once", Tab, |ui, voice| {
                let options = ui.global::<TableLayout>().get_options();
                options.row_data(options.row_count() - 2).is_some_and(|option| voice.label == format!("Move {} down", option.label))
                    && { TITLES.set(vec![options.row_data(options.row_count() - 2).unwrap().label]); true }
            }),
            ("at the end the keyboard stays on its row", press(Key::Return), |_, voice| {
                let name = TITLES.take();
                let done = voice.label == format!("Move {} up", name[0]);
                TITLES.set(name);
                done
            }),
            ("the columns give the keyboard back", press(Key::Escape), on_row),
            ("the spectrogram", Do(|ui| command(ui, "spectrogram")), |ui, voice| {
                !ui.global::<SpectrogramState>().get_loading() && voice.role != "groupbox" && voice.path.iter().any(|name| name.starts_with("Spectrogram for"))
            }),
            ("Tab stays in the spectrogram", Around(true), anything),
            ("⇧Tab stays in the spectrogram", Around(false), anything),
            ("the spectrogram gives the keyboard back", press(Key::Escape), on_row),
            ("the waveform look", Do(|ui| command(ui, "waveform-look")), |_, voice| on_control(voice, "Waveform look")),
            ("the look gives the keyboard back", press(Key::Escape), on_row),
            // What the keyboard has left gives nothing back later.
            ("⇧F6 to the search field", Press(SHIFT, key(Key::F6)), |_, voice| voice.role == "text-input"),
            ("the look over it", Do(|ui| command(ui, "waveform-look")), |_, voice| on_control(voice, "Waveform look")),
            ("back to the table past it", Do(|ui| ui.invoke_focus_table()), on_row),
            ("Escape closes the look", press(Key::Escape), |ui, voice| !ui.global::<Deck>().get_look_open() && on_row(ui, voice)),
            ("⇧F6 three times to the sidebar, 1", Press(SHIFT, key(Key::F6)), |_, voice| voice.inside("Search and filters")),
            ("⇧F6 three times to the sidebar, 2", Press(SHIFT, key(Key::F6)), |_, voice| voice.inside("Loaded track")),
            ("⇧F6 three times to the sidebar, 3", Press(SHIFT, key(Key::F6)), |_, voice| voice.inside("Sidebar")),
            ("hiding the sidebar moves the keyboard to the table", Do(|ui| {
                ui.global::<Workspace>().set_sidebar_hidden(true);
                ui.global::<Focus>().invoke_settle();
            }), on_row),
            ("the sidebar again", Do(|ui| ui.global::<Workspace>().set_sidebar_hidden(false)), on_row),
            ("library activity", Do(|ui| ui.global::<Workspace>().set_activity_open(true)), |_, voice| on_control(voice, "Library activity")),
            ("activity gives the keyboard back", press(Key::Escape), on_row),
            // A tool page has the keyboard itself, and the table behind it gets no keys.
            ("a tool page", Do(|ui| ui.global::<Workspace>().invoke_open_shelf("prepare".into())), |_, voice| voice.role == "region"),
            ("⌘K over it", Do(|ui| command(ui, "commands")), |_, voice| on_control(voice, "Commands & playlists")),
            ("Tab stays in ⌘K", press(Key::Tab), |_, voice| on_control(voice, "Commands & playlists")),
            ("⌘K gives the keyboard back to the page", press(Key::Escape), |ui, voice| {
                ui.global::<Workspace>().get_form_title().is_empty() && voice.role == "region"
            }),
            ("Delete does nothing there", press(Key::Delete), |ui, voice| {
                ui.global::<Workspace>().get_form_title().is_empty() && voice.role == "region" && chosen(ui) == [0]
            }),
            ("nor does Backspace", press(Key::Backspace), |ui, voice| {
                ui.global::<Workspace>().get_form_title().is_empty() && voice.role == "region" && chosen(ui) == [0]
            }),
            ("Escape goes back to the library", press(Key::Escape), on_row),
            // From area to area.
            ("F6 goes around", Regions(true, ALL_REGIONS), on_row),
            ("⇧F6 goes around", Regions(false, ALL_REGIONS), on_row),
            // In a narrow window it lies over the table, and Escape closes it first.
            ("no side panel in front", Do(|ui| command(ui, "panel:dismiss")), on_row),
            ("⇧F6 to the filters", Press(SHIFT, key(Key::F6)), |_, voice| voice.role == "text-input" && voice.inside("Search and filters")),
            ("typing is not a shortcut", letter("t"), |ui, voice| {
                let view = ui.global::<Workspace>();
                view.get_query() == "t" && view.get_form_title().is_empty() && voice.role == "text-input"
            }),
            ("Escape clears the search", press(Key::Escape), |ui, voice| ui.global::<Workspace>().get_query().is_empty() && on_row(ui, voice)),
            ("⇧F6 to the filters again", Press(SHIFT, key(Key::F6)), |_, voice| voice.inside("Search and filters")),
            ("⇧F6 to the deck", Press(SHIFT, key(Key::F6)), |_, voice| voice.inside("Loaded track")),
            ("⇧F6 to the current place", Press(SHIFT, key(Key::F6)), |_, voice| voice.inside("Sidebar") && voice.label.ends_with(", current")),
            ("↓ in the sidebar", press(Key::DownArrow), |_, voice| voice.inside("Sidebar") && !voice.label.ends_with(", current")),
            ("↑ in the sidebar", press(Key::UpArrow), |_, voice| voice.inside("Sidebar") && voice.label.ends_with(", current")),
            ("↓ towards the playlists, 1", press(Key::DownArrow), |_, voice| voice.inside("Sidebar")),
            ("↓ towards the playlists, 2", press(Key::DownArrow), |_, voice| voice.inside("Sidebar")),
            ("↓ towards the playlists, 3", press(Key::DownArrow), |_, voice| voice.inside("Sidebar")),
            ("↓ towards the playlists, 4", press(Key::DownArrow), |_, voice| voice.inside("Sidebar")),
            ("↓ to a playlist", press(Key::DownArrow), |_, voice| voice.inside("Sidebar") && voice.label.starts_with("Low Light")),
            ("⇧F10 opens its menu", Press(SHIFT, key(Key::F10)), |ui, voice| on_choice(ui, voice, false)),
            ("Escape goes back to the playlist", press(Key::Escape), |_, voice| voice.label.starts_with("Low Light")),
            // Sections of the loaded track.
            ("from the start", Do(|ui| {
                ui.invoke_focus_table();
                ui.global::<Deck>().invoke_seek_to(0.0);
            }), |ui, voice| on_row(ui, voice) && ui.global::<Deck>().get_position() < 0.1),
            (". goes to the next section", letter("."), |ui, _| (ui.global::<Deck>().get_position() - 2.123).abs() < 0.1),
            (", goes back", letter(","), |ui, _| ui.global::<Deck>().get_position() < 0.1),
            // The queue.
            ("three queued tracks", Do(|ui| {
                ui.global::<Deck>().invoke_clear_queue();
                let view = ui.global::<Workspace>();
                view.invoke_select(2, false, false);
                view.invoke_select(4, true, false);
                command(ui, "queue");
                command(ui, "panel:queue");
            }), |ui, _| ui.global::<Deck>().get_queue().row_count() == 3 && ui.global::<Deck>().get_queue_open()),
            ("F6 to the panel", press(Key::F6), |_, voice| voice.inside("Side panel")),
            ("Tab to the queue", Tab, |ui, voice| {
                on_queue_row(ui, voice, 0) && { TITLES.set(titles(ui)); true }
            }),
            ("⌥↓ moves a queued track", Press(OPTION, key(Key::DownArrow)), |ui, voice| {
                let before = TITLES.take();
                let now = titles(ui);
                let moved = now.len() == 3 && now[1] == before[0] && now[0] == before[1];
                TITLES.set(before);
                moved && on_queue_row(ui, voice, 1)
            }),
            ("Home in the queue", press(Key::Home), |ui, voice| on_queue_row(ui, voice, 0)),
            ("End in the queue", press(Key::End), |ui, voice| on_queue_row(ui, voice, 2)),
            ("⇧F10 opens the menu of a queued track", Press(SHIFT, key(Key::F10)), |ui, voice| on_choice(ui, voice, false)),
            ("Escape goes back to the queue", press(Key::Escape), |ui, voice| on_queue_row(ui, voice, 2)),
            ("⌫ takes the last one out", press(Key::Backspace), |ui, voice| titles(ui).len() == 2 && on_queue_row(ui, voice, 1)),
            ("⌫ takes the next one out", press(Key::Backspace), |ui, voice| titles(ui).len() == 1 && on_queue_row(ui, voice, 0)),
            // The list has gone, with the keyboard on it.
            ("an empty queue leaves the keyboard on the table", press(Key::Backspace), |ui, voice| titles(ui).is_empty() && on_row(ui, voice)),
            ("a view with no tracks says so", Do(|ui| {
                let view = ui.global::<Workspace>();
                view.set_query("zzqq".into());
                view.invoke_search("zzqq".into());
            }), |_, voice| voice.label == "No matching tracks"),
            ("the table takes the keyboard back", Do(|ui| {
                let view = ui.global::<Workspace>();
                view.set_query("".into());
                view.invoke_search("".into());
            }), |_, voice| voice.role == "list-item" || voice.role == "list"),
        ];
        Self { steps, at: 0, since: Instant::now(), been: Vec::new(), around: 0 }
    }

    /// Whether every step has passed.
    pub(super) fn tick(&mut self, ui: &MainWindow) -> Result<bool> {
        let Some((name, step, check)) = self.steps.get(self.at) else { return Ok(true) };
        let now = voice(ui);
        let first = self.been.is_empty();
        let mut done = false;
        if first {
            self.since = Instant::now();
        }
        match step {
            Step::Do(act) if first => act(ui),
            Step::Press(modifiers, text) if first => send(ui, modifiers, text)?,
            Step::Do(_) | Step::Press(..) => done = check(ui, &now),
            Step::Tab => {
                done = check(ui, &now);
                if !done {
                    send(ui, &[], &key(Key::Tab))?;
                }
            }
            Step::Around(forward) => {
                let dialog = |voice: &Voice| voice.path.iter().find(|name| DIALOGS.iter().any(|dialog| name.starts_with(dialog))).cloned();
                ensure!(dialog(&now).is_some(), "Keyboard: {name}: left the dialog for {now:?}.");
                done = !first && now.item == self.been[0].item;
                if done {
                    let stops = self.been.len();
                    ensure!(stops > 1, "Keyboard: {name}: only one stop, {now:?}.");
                    ensure!(*forward || stops == self.around, "Keyboard: {name}: {stops} stops, {} the other way.", self.around);
                    self.around = stops;
                } else {
                    ensure!(!self.been.iter().any(|been| been.item == now.item), "Keyboard: {name}: went around past the first stop to {now:?}.");
                    if *forward { send(ui, &[], &key(Key::Tab))? } else { send(ui, &[Key::Shift], &key(Key::Backtab))? }
                }
            }
            Step::Regions(forward, areas) => {
                done = !first && check(ui, &now);
                if done {
                    for area in *areas {
                        ensure!(self.been.iter().any(|been| been.inside(area)), "Keyboard: {name}: never came to {area}: {:?}.", self.been);
                    }
                    ensure!(self.been.len() == areas.len() + 1, "Keyboard: {name}: stopped twice in an area: {:?}.", self.been);
                } else {
                    send(ui, if *forward { &[] } else { &[Key::Shift] }, &key(Key::F6))?;
                }
            }
        }
        if done {
            self.at += 1;
            self.been.clear();
            return Ok(false);
        }
        self.been.push(now);
        ensure!(
            self.since.elapsed() < Duration::from_secs(8),
            "Keyboard: {name}: the keyboard is on {:?}, with {} tracks in {}.",
            self.been.last(),
            ui.global::<Workspace>().get_tracks().row_count(),
            ui.global::<Workspace>().get_heading()
        );
        Ok(false)
    }
}

const DIALOGS: &[&str] = &["Create playlist", "New playlist", "Track columns", "Spectrogram for"];

thread_local! {
    static SIZE: std::cell::Cell<slint::LogicalSize> = const { std::cell::Cell::new(slint::LogicalSize::new(0.0, 0.0)) };
    static WIDTH: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
    static TITLES: std::cell::Cell<Vec<SharedString>> = const { std::cell::Cell::new(Vec::new()) };
}

fn titles(ui: &MainWindow) -> Vec<SharedString> {
    ui.global::<Deck>().get_queue().iter().map(|track| track.title).collect()
}

pub(in crate::desktop) fn send(ui: &MainWindow, modifiers: &[Key], text: &SharedString) -> Result<()> {
    let window = ui.window();
    for &modifier in modifiers {
        window.dispatch_event_with_result(WindowEvent::KeyPressed { text: modifier.into() })?;
    }
    window.dispatch_event_with_result(WindowEvent::KeyPressed { text: text.clone() })?;
    window.dispatch_event_with_result(WindowEvent::KeyReleased { text: text.clone() })?;
    for &modifier in modifiers {
        window.dispatch_event_with_result(WindowEvent::KeyReleased { text: modifier.into() })?;
    }
    Ok(())
}
