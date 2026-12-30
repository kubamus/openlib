//! Lets a script or an agent use the running app: `--drive=<socket>`, for `scripts/gui`.
//!
//! The window works on a throwaway library and takes its commands one per line. They are the
//! same pointer and key events as in the smoke test, and controls go by the names VoiceOver
//! reads. Each answer says what changed, so there is no need to look again. Debug builds only.

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{RecvTimeoutError, channel},
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(windows)]
use std::net::{Ipv4Addr, TcpListener as Listener, TcpStream as Stream};
#[cfg(unix)]
use std::os::unix::net::{UnixListener as Listener, UnixStream as Stream};

use anyhow::{Context as _, Result, bail, ensure};
use slint::{
    ComponentHandle, LogicalPosition, LogicalSize, Model, SharedString, Timer, TimerMode, Weak,
    platform::{Key, PointerEventButton, WindowEvent},
};

use super::{
    Deck, MainWindow, Workspace,
    actions::send,
    focus::{Control, controls, voice},
};

/// An app that was left open closes by itself.
const IDLE: Duration = Duration::from_secs(15 * 60);
/// The most lines one answer has of a kind.
const LINES: usize = 60;
const NEW: usize = 16;
const GONE: usize = 5;

/// Copies a library with its folders. The original is only read.
pub fn copy_library(from: &Path, to: &Path) -> Result<()> {
    let entries = fs::read_dir(from).with_context(|| format!("No folder at {}.", from.display()))?;
    for entry in entries {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            fs::create_dir_all(&target)?;
            copy_library(&entry.path(), &target)?;
        } else if entry.file_type()?.is_file() {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Where the pictures go: beside the socket, under its name.
fn shots(socket: &Path) -> PathBuf {
    let mut name = socket.as_os_str().to_owned();
    name.push(".shots");
    name.into()
}

/// From here on this process can write in its library and its folder of pictures, and nowhere
/// else. The tracks of a copied library are still the original files, and the app can write tags
/// and move files.
#[cfg(target_os = "macos")]
pub fn write_nowhere_else(library: &Path, socket: &Path, seed: Option<&Path>) -> Result<()> {
    use openlib::platform::Canonical;
    use std::ffi::{CStr, CString, c_char, c_int};

    // In libSystem since Mac OS X 10.5. Deprecated, but what Apple's own tools go through.
    unsafe extern "C" {
        fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> c_int;
    }
    fs::create_dir_all(shots(socket))?;
    // The rules go by real paths, and both folders of temporary files are links.
    let folder = socket.parent().context("The socket needs a folder.")?.canonical()?;
    let socket = folder.join(socket.file_name().context("The socket needs a name.")?);
    let quoted = |path: &Path| {
        let path = path.to_str().filter(|path| !path.contains(['"', '\\']));
        path.map(|path| format!("\"{path}\"")).context("A folder has a quote in its name.")
    };
    let mut rules = format!(
        "(version 1)(allow default)(deny file-write*)\
         (allow file-write* (subpath {}) (subpath {}) (literal {}) (subpath \"/dev\"))",
        quoted(library)?, quoted(&shots(&socket))?, quoted(&socket)?,
    );
    if let Some(seed) = seed {
        // The last rule wins.
        rules += &format!("(deny file-write* (subpath {}))", quoted(seed)?);
    }
    let profile = CString::new(rules)?;
    let mut error = std::ptr::null_mut();
    // SAFETY: both strings end in a zero, and `error` is read only when there is one.
    let failed = unsafe { sandbox_init(profile.as_ptr(), 0, &mut error) } != 0;
    if failed {
        let why = if error.is_null() { "".into() } else { unsafe { CStr::from_ptr(error) }.to_string_lossy() };
        bail!("Could not keep the app from other files. {why}");
    }
    Ok(())
}

/// Windows cannot promise that, so there is no copied library here.
#[cfg(windows)]
pub fn write_nowhere_else(_: &Path, socket: &Path, seed: Option<&Path>) -> Result<()> {
    ensure!(
        seed.is_none(),
        "--seed works on macOS only. Windows cannot keep the app from changing the original files."
    );
    fs::create_dir_all(shots(socket))?;
    Ok(())
}

/// Listens where only the owner of `socket` finds it.
#[cfg(unix)]
fn listen(socket: &Path) -> Result<(Listener, String)> {
    Ok((Listener::bind(socket)?, String::new()))
}

/// Windows has no such sockets for Python. The file at `socket` tells the port and a secret
/// that has to be the first line, and appears only once both are true.
#[cfg(windows)]
fn listen(socket: &Path) -> Result<(Listener, String)> {
    let listener = Listener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let mut secret = [0_u8; 32];
    getrandom::fill(&mut secret).context("There is no random number.")?;
    let secret: String = secret.iter().map(|byte| format!("{byte:02x}")).collect();
    let mut file = tempfile::NamedTempFile::new_in(socket.parent().context("The socket needs a folder.")?)?;
    write!(file, "{}\n{secret}\n", listener.local_addr()?.port())?;
    file.persist_noclobber(socket)?;
    Ok((listener, secret))
}

pub fn run(ui: &MainWindow, socket: &Path) -> Result<()> {
    ui.global::<Deck>().invoke_adjust_volume(0.0);
    let used = Arc::new(Mutex::new(Instant::now()));
    let driver = Driver { ui: ui.as_weak(), used: used.clone(), shots: shots(socket) };
    let path = socket.to_owned();
    thread::spawn(move || {
        if let Err(error) = driver.serve(&path) {
            eprintln!("The driver stopped. {error:#}");
            let _ = slint::quit_event_loop();
        }
    });
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_secs(5), move || {
        if used.lock().is_ok_and(|used| used.elapsed() > IDLE) {
            let _ = slint::quit_event_loop();
        }
    });
    // `scripts/gui` clears the socket away. Here it could be a file of someone else's.
    ui.run()?;
    Ok(())
}

struct Driver {
    ui: Weak<MainWindow>,
    used: Arc<Mutex<Instant>>,
    shots: PathBuf,
}

/// What the window has to say at one moment.
#[derive(Clone, PartialEq)]
struct Look {
    controls: Vec<Control>,
    keyboard: String,
    notice: String,
}

impl Look {
    fn lines(&self) -> Vec<String> {
        self.controls.iter().filter(|one| !one.covered && !one.label.is_empty()).map(line).collect()
    }
}

fn line(control: &Control) -> String {
    let Control { role, label, state, .. } = control;
    if state.is_empty() { format!("{role} “{label}”") } else { format!("{role} “{label}” ({state})") }
}

impl Driver {
    fn serve(&self, socket: &Path) -> Result<()> {
        self.until(Duration::from_secs(30), "The library did not open.", |ui| {
            ui.global::<Workspace>().get_ready()
        })?;
        let empty = self.on_ui(|ui| {
            let view = ui.global::<Workspace>();
            let empty = view.get_tracks().row_count() == 0;
            if empty {
                view.invoke_command("demo".into());
            }
            empty
        })?;
        if empty {
            self.until(Duration::from_secs(30), "The demo library did not load.", |ui| {
                ui.global::<Workspace>().get_tracks().row_count() >= 10
            })?;
        }
        self.settle()?;
        // The script takes the socket as the sign that the app is ready.
        let (listener, secret) = listen(socket)
            .with_context(|| format!("Could not listen at {}.", socket.display()))?;
        for stream in listener.incoming() {
            // One that hangs up early is no reason to stop.
            let _ = self.answer(stream?, &secret);
        }
        Ok(())
    }

    /// Runs the lines in order up to the first that fails. The last line of the answer starts
    /// with `ok` or `failed`.
    fn answer(&self, mut stream: Stream, secret: &str) -> Result<()> {
        // One that neither writes nor reads would keep all others out.
        stream.set_read_timeout(Some(Duration::from_secs(60)))?;
        stream.set_write_timeout(Some(Duration::from_secs(60)))?;
        let started = Instant::now();
        let mut lines = BufReader::new(stream.try_clone()?).lines();
        if !secret.is_empty() {
            let said = lines.next().transpose()?.unwrap_or_default();
            ensure!(said.trim() == secret, "Someone else is asking.");
        }
        while let Some(command) = lines.next() {
            let command = command?;
            let command = command.trim();
            if command.is_empty() {
                continue;
            }
            self.touch();
            writeln!(stream, "> {command}")?;
            match self.command(command) {
                Ok(answer) => {
                    for line in answer {
                        writeln!(stream, "  {line}")?;
                    }
                }
                Err(error) => {
                    writeln!(stream, "failed: {error:#}")?;
                    // Closed with something unread, the answer could be lost.
                    lines.take_while(Result::is_ok).for_each(drop);
                    return Ok(());
                }
            }
            self.touch();
        }
        writeln!(stream, "ok, {:.1} s", started.elapsed().as_secs_f64())?;
        Ok(())
    }

    fn touch(&self) {
        if let Ok(mut used) = self.used.lock() {
            *used = Instant::now();
        }
    }

    fn command(&self, command: &str) -> Result<Vec<String>> {
        let (verb, rest) = command.split_once(' ').unwrap_or((command, ""));
        let (verb, limit) = verb.split_once(':').unwrap_or((verb, "10"));
        let rest = rest.trim();
        let named = || {
            ensure!(!rest.is_empty(), "{verb} needs a name.");
            name_and_place(rest).map(drop)
        };
        match verb {
            "see" => {
                let look = self.look()?;
                Ok(cut(tree(&look.controls, rest)?, if rest.is_empty() { LINES } else { 4 * LINES }))
            }
            "click" | "double" | "right" => {
                named()?;
                let button = if verb == "right" { PointerEventButton::Right } else { PointerEventButton::Left };
                let times = if verb == "double" { 2 } else { 1 };
                self.act(|look| {
                    let (control, note) = pick(&look.controls, rest)?;
                    let position = middle(control);
                    let mut events = vec![WindowEvent::PointerMoved { position }];
                    for _ in 0..times {
                        events.push(WindowEvent::PointerPressed { position, button });
                        events.push(WindowEvent::PointerReleased { position, button });
                    }
                    Ok((events, format!("{verb} on {}{note}", line(control))))
                })
            }
            "hover" => {
                named()?;
                self.act(|look| {
                    let (control, note) = pick(&look.controls, rest)?;
                    let events = vec![WindowEvent::PointerMoved { position: middle(control) }];
                    Ok((events, format!("over {}{note}", line(control))))
                })
            }
            "drag" => {
                let (from, to) = rest.split_once(" -> ").context("Write it as: drag this -> that")?;
                self.act(|look| {
                    let (from, _) = pick(&look.controls, from)?;
                    let (to, _) = pick(&look.controls, to)?;
                    let (start, end, button) = (middle(from), middle(to), PointerEventButton::Left);
                    let mut events = vec![
                        WindowEvent::PointerMoved { position: start },
                        WindowEvent::PointerPressed { position: start, button },
                    ];
                    for part in 1..=8 {
                        let part = part as f32 / 8.0;
                        events.push(WindowEvent::PointerMoved {
                            position: LogicalPosition::new(
                                start.x + (end.x - start.x) * part,
                                start.y + (end.y - start.y) * part,
                            ),
                        });
                    }
                    // Once more: what is under the pointer is only known after the first.
                    let position = LogicalPosition::new(end.x + 1.0, end.y);
                    events.push(WindowEvent::PointerMoved { position });
                    events.push(WindowEvent::PointerReleased { position, button });
                    Ok((events, format!("dragged {} to {}", line(from), line(to))))
                })
            }
            "scroll" => {
                let (name, by) = rest.rsplit_once(' ').context("Write it as: scroll Tracks 300")?;
                let by: f32 = by.parse().ok().filter(|by: &f32| by.is_finite())
                    .context("How far to scroll is a number, down is positive.")?;
                self.act(|look| {
                    let (control, _) = pick(&look.controls, name)?;
                    let position = middle(control);
                    let events = vec![
                        WindowEvent::PointerMoved { position },
                        WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: -by },
                    ];
                    Ok((events, format!("scrolled {}", line(control))))
                })
            }
            "key" => {
                let (modifiers, key) = chord(rest)?;
                self.keys(vec![(modifiers, key)])
            }
            "type" => {
                let keys = rest.chars().map(|letter| (vec![], SharedString::from(letter))).collect();
                self.keys(keys)
            }
            "wait" | "gone" => {
                named()?;
                let limit = Duration::from_secs_f32(
                    limit.parse().ok().filter(|limit| (0.0..=300.0).contains(limit))
                        .context("The limit is in seconds, at most 300, as in wait:30.")?,
                );
                let started = Instant::now();
                loop {
                    let mut look = self.look()?;
                    if verb == "gone" {
                        // What lies under a dialog is still there.
                        look.controls.retain(|control| control.area[2] * control.area[3] > 0.0);
                        look.controls.iter_mut().for_each(|control| control.covered = false);
                    }
                    let found = pick(&look.controls, rest);
                    if found.is_ok() == (verb == "wait") {
                        let what = found.map_or("it is gone".into(), |(control, _)| line(control));
                        return Ok(vec![format!("{what}, after {:.1} s", started.elapsed().as_secs_f64())]);
                    }
                    if started.elapsed() > limit {
                        let what = found.map(|(control, _)| format!("{} is still there", line(control)));
                        bail!("After {} s: {}", limit.as_secs_f32(), what.unwrap_or_else(|error| error.to_string()));
                    }
                    self.touch();
                    thread::sleep(Duration::from_millis(40));
                }
            }
            "size" => {
                let numbers: Vec<f32> = rest.split_whitespace().map(|part| part.parse().unwrap_or(0.0)).collect();
                let &[width, height] = numbers.as_slice() else { bail!("Write it as: size 820 720") };
                let sizes = 100.0..=5000.0;
                ensure!(sizes.contains(&width) && sizes.contains(&height), "Both are from 100 to 5000.");
                self.on_ui(move |ui| ui.window().set_size(LogicalSize::new(width, height)))?;
                self.settle()?;
                let size = self.on_ui(|ui| ui.window().size().to_logical(ui.window().scale_factor()))?;
                Ok(vec![format!("the window is {} by {}", size.width, size.height)])
            }
            "shot" => {
                let (name, part) = rest.split_once(" @ ").unwrap_or((rest, ""));
                let plain = |letter: char| letter.is_ascii_alphanumeric() || letter == '-';
                ensure!(!name.is_empty() && name.chars().all(plain), "shot needs a name of letters, digits and hyphens.");
                let area = if part.is_empty() { None } else { Some(largest(&self.look()?.controls, part)?) };
                let path = self.shots.join(format!("{name}.png"));
                let file = path.clone();
                let (width, height) = self.on_ui(move |ui| shot(ui, &file, area))??;
                Ok(vec![format!("{}, {width} by {height}", path.display())])
            }
            "quit" => {
                self.on_ui(|_| slint::quit_event_loop())??;
                Ok(vec![])
            }
            _ => bail!(
                "There is no “{verb}”. There are see, click, double, right, hover, drag, scroll, key, type, wait, gone, size, shot and quit."
            ),
        }
    }

    /// Sends the events that come of the present look, and says what changed.
    fn act(&self, plan: impl Fn(&Look) -> Result<(Vec<WindowEvent>, String)>) -> Result<Vec<String>> {
        let mut before = self.look()?;
        let mut planned = plan(&before);
        if planned.is_err() {
            // The tip of what the pointer rests on covers the window like an open list does. It
            // goes when the pointer leaves, as it would on the way to the next control.
            self.on_ui(|ui| ui.window().dispatch_event_with_result(WindowEvent::PointerExited).map(|_| ()))??;
            before = self.settle()?;
            planned = plan(&before);
        }
        let (events, said) = planned?;
        // Slint moves things between events, as it does for a hand.
        for event in events {
            self.on_ui(move |ui| ui.window().dispatch_event_with_result(event).map(|_| ()))??;
        }
        let mut answer = vec![said];
        answer.extend(changes(&before, &self.settle()?));
        Ok(answer)
    }

    fn keys(&self, keys: Vec<(Vec<Key>, SharedString)>) -> Result<Vec<String>> {
        let before = self.look()?;
        for (modifiers, key) in keys {
            self.on_ui(move |ui| send(ui, &modifiers, &key))??;
        }
        Ok(changes(&before, &self.settle()?))
    }

    fn look(&self) -> Result<Look> {
        self.on_ui(|ui| {
            let voice = voice(ui);
            Look {
                controls: controls(ui),
                keyboard: if voice.role.is_empty() {
                    "an open list, or on nothing".into()
                } else {
                    format!("{} “{}”", voice.role, voice.label)
                },
                notice: ui.global::<Workspace>().get_notice().into(),
            }
        })
    }

    /// The window once it has stopped changing, or after a second if it does not.
    fn settle(&self) -> Result<Look> {
        let started = Instant::now();
        let (mut last, mut same) = (self.look()?, 0);
        while same < 3 && started.elapsed() < Duration::from_secs(1) {
            thread::sleep(Duration::from_millis(30));
            let now = self.look()?;
            same = if now == last { same + 1 } else { 0 };
            last = now;
        }
        Ok(last)
    }

    fn until(&self, limit: Duration, or: &'static str, check: fn(&MainWindow) -> bool) -> Result<()> {
        let started = Instant::now();
        while !self.on_ui(check)? {
            ensure!(started.elapsed() < limit, or);
            thread::sleep(Duration::from_millis(30));
        }
        Ok(())
    }

    /// Runs this between the window's own events, and waits for what it returns.
    fn on_ui<T: Send + 'static>(&self, act: impl FnOnce(&MainWindow) -> T + Send + 'static) -> Result<T> {
        let (sender, answer) = channel();
        self.ui.upgrade_in_event_loop(move |ui| {
            let _ = sender.send(act(&ui));
        })?;
        answer.recv_timeout(Duration::from_secs(30)).map_err(|error| match error {
            RecvTimeoutError::Timeout => anyhow::anyhow!("The window has not answered for 30 s."),
            RecvTimeoutError::Disconnected => anyhow::anyhow!("The window has closed."),
        })
    }
}

fn middle(control: &Control) -> LogicalPosition {
    let (x, y) = control.middle();
    LogicalPosition::new(x, y)
}

fn cut(mut lines: Vec<String>, most: usize) -> Vec<String> {
    let more = lines.len().saturating_sub(most);
    if more > 0 {
        lines.truncate(most);
        lines.push(format!("… and {more} more"));
    }
    lines
}

/// Both sides of `Set @ Side panel`, the second empty when there is none.
fn name_and_place(text: &str) -> Result<(String, String)> {
    let text = text.trim();
    ensure!(
        !text.is_empty() && !text.starts_with("@ ") && !text.ends_with(" @") && text != "@",
        "It needs a name, or both as in: Set @ Side panel"
    );
    let (name, place) = text.split_once(" @ ").unwrap_or((text, ""));
    Ok((name.trim().to_lowercase(), place.trim().to_lowercase()))
}

/// The control with this name, or the first that starts with it, or has it in its name. After
/// ` @ ` comes the name of something it is in.
fn pick<'a>(all: &'a [Control], name: &str) -> Result<(&'a Control, String)> {
    let (name, place) = name_and_place(name)?;
    let inside = |control: &&Control| {
        place.is_empty() || control.path.iter().any(|part| part.to_lowercase().starts_with(&place))
    };
    let matches = |fits: &dyn Fn(&str) -> bool| -> Vec<&Control> {
        all.iter().filter(inside).filter(|control| fits(&control.label.to_lowercase())).collect()
    };
    let mut hidden = false;
    for found in [
        matches(&|label| label == name),
        matches(&|label| label.starts_with(&name)),
        matches(&|label| label.contains(&name)),
    ] {
        let open: Vec<_> = found.iter().filter(|control| !control.covered).collect();
        if let Some(first) = open.first() {
            let note = if open.len() > 1 { format!(", the first of {}", open.len()) } else { String::new() };
            return Ok((first, note));
        }
        hidden |= !found.is_empty();
    }
    ensure!(!hidden, "“{name}” is there, but a click would not reach it: something lies over it, or a list is open. Try key esc.");
    let mut near: Vec<_> = all
        .iter()
        .filter(|control| !control.covered)
        .filter(|control| {
            let label = control.label.to_lowercase();
            name.split_whitespace().any(|word| word.len() > 2 && label.contains(word))
        })
        .map(line)
        .collect();
    near.dedup();
    near.truncate(6);
    let near = if near.is_empty() { "Try see.".into() } else { format!("Close to it: {}.", near.join(", ")) };
    bail!("Nothing in view is called “{name}”. {near}")
}

/// The area of the largest control with this in its name. A panel can share it with its button.
fn largest(all: &[Control], name: &str) -> Result<[f32; 4]> {
    let name = name.trim().to_lowercase();
    all.iter()
        .filter(|control| control.label.to_lowercase().contains(&name))
        .map(|control| control.area)
        .max_by(|a, b| (a[2] * a[3]).total_cmp(&(b[2] * b[3])))
        .with_context(|| format!("Nothing in view is called “{name}”."))
}

/// What is in view, each control under the one it is in. With a name, only what has it or is in
/// something that has it.
fn tree(all: &[Control], name: &str) -> Result<Vec<String>> {
    let name = name.to_lowercase();
    let has = |label: &String| label.to_lowercase().contains(&name);
    let lines: Vec<_> = all
        .iter()
        .filter(|control| !control.covered && !control.label.is_empty())
        .filter(|control| has(&control.label) || control.path.iter().any(has))
        .map(|control| format!("{}{}", "  ".repeat(control.path.len().saturating_sub(1)), line(control)))
        .collect();
    ensure!(!lines.is_empty() || !name.is_empty(), "Nothing is in view. The window may be minimized.");
    ensure!(!lines.is_empty(), "Nothing in view has “{name}” in its name. To check that something is not there, use gone.");
    Ok(lines)
}

fn changes(before: &Look, after: &Look) -> Vec<String> {
    let (old, new) = (before.lines(), after.lines());
    let only = |these: &[String], those: &[String], sign: &str, most: usize| {
        let those: std::collections::HashSet<_> = those.iter().collect();
        let lines = these.iter().filter(|line| !those.contains(line)).map(|line| format!("{sign} {line}"));
        cut(lines.collect(), most)
    };
    let mut lines = only(&new, &old, "+", NEW);
    lines.extend(only(&old, &new, "-", GONE));
    let both = |these: &[String], those: &[String]| {
        these.iter().filter(|line| those.contains(line)).cloned().collect::<Vec<_>>()
    };
    let (stayed, now) = (both(&old, &new), both(&new, &old));
    if stayed.len() == now.len() && stayed != now {
        lines.push("the order changed".into());
    }
    if before.keyboard != after.keyboard {
        lines.push(format!("keyboard on {}", after.keyboard));
    }
    if before.notice != after.notice && !after.notice.is_empty() {
        lines.push(format!("message “{}”", after.notice));
    }
    if lines.is_empty() {
        lines.push("nothing changed".into());
    }
    lines
}

/// `cmd+shift+z`, `F6`, `down` or a letter.
fn chord(text: &str) -> Result<(Vec<Key>, SharedString)> {
    let mut parts: Vec<_> = text.split('+').map(str::trim).collect();
    let last = parts.pop().filter(|part| !part.is_empty()).context("key needs a key, as in cmd+z.")?;
    let modifiers = parts
        .iter()
        .map(|part| {
            Ok(match part.to_lowercase().as_str() {
                // Slint calls ⌘ Control on a Mac.
                "cmd" => Key::Control,
                "ctrl" => if cfg!(windows) { Key::Control } else { Key::Meta },
                "shift" => Key::Shift,
                "opt" | "alt" => Key::Alt,
                other => bail!("“{other}” is no modifier. There are cmd, ctrl, shift and opt."),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let shifted = modifiers.contains(&Key::Shift);
    let key = match last.to_lowercase().as_str() {
        "tab" if shifted => Key::Backtab.into(),
        "tab" => Key::Tab.into(),
        "return" | "enter" => Key::Return.into(),
        "esc" | "escape" => Key::Escape.into(),
        "space" => " ".into(),
        "backspace" => Key::Backspace.into(),
        "delete" => Key::Delete.into(),
        "up" => Key::UpArrow.into(),
        "down" => Key::DownArrow.into(),
        "left" => Key::LeftArrow.into(),
        "right" => Key::RightArrow.into(),
        "home" => Key::Home.into(),
        "end" => Key::End.into(),
        "pageup" => Key::PageUp.into(),
        "pagedown" => Key::PageDown.into(),
        "plus" => "+".into(),
        "f6" => Key::F6.into(),
        "f10" => Key::F10.into(),
        "menu" => Key::Menu.into(),
        _ if last.chars().count() == 1 => last.into(),
        other => bail!("There is no key “{other}”."),
    };
    Ok((modifiers, key))
}

/// The window at the size it is read in, or one part of it as sharp as it is on the screen.
fn shot(ui: &MainWindow, path: &Path, area: Option<[f32; 4]>) -> Result<(u32, u32)> {
    let pixels = ui.window().take_snapshot()?;
    let scale = ui.window().scale_factor();
    let (width, height) = (pixels.width(), pixels.height());
    let whole = image::RgbaImage::from_raw(width, height, pixels.as_bytes().to_vec())
        .context("The picture has no pixels.")?;
    let picture = if let Some([x, y, w, h]) = area {
        let at = |value: f32| (value.max(0.0) * scale) as u32;
        image::imageops::crop_imm(&whole, at(x), at(y), at(w), at(h)).to_image()
    } else {
        let small = |value: u32| (value as f32 / scale) as u32;
        image::imageops::thumbnail(&whole, small(width), small(height))
    };
    picture.save(path)?;
    Ok(picture.dimensions())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control(label: &str, path: &[&str], covered: bool) -> Control {
        Control {
            role: "button".into(),
            label: label.into(),
            state: String::new(),
            area: [0.0; 4],
            path: path.iter().map(|part| (*part).into()).collect(),
            covered,
        }
    }

    #[test]
    fn names_find_what_can_be_clicked() {
        let all = [
            control("Sets", &["Sidebar"], false),
            control("Add Blue Hour to the set", &["Tracks"], true),
            control("Add Blue Hour to the set", &["Side panel"], false),
            control("Set", &["Side panel"], false),
        ];
        let found = |name| pick(&all, name).map(|(found, _)| (found.path[0].as_str(), found.label.as_str()));
        // The whole name goes first, and what is covered last.
        assert_eq!(found("set").unwrap(), ("Side panel", "Set"));
        assert_eq!(found("add blue").unwrap().0, "Side panel");
        assert_eq!(found("Set @ sidebar").unwrap().1, "Sets");
        assert!(found("add blue @ tracks").unwrap_err().to_string().contains("lies over it"));
        assert!(found(" @ side panel").is_err() && found("@ side panel").is_err() && found("set @").is_err());
        assert!(found("Blue Monday").unwrap_err().to_string().contains("Add Blue Hour"));
    }

    #[test]
    fn an_answer_says_what_changed() {
        let look = |labels: &[&str]| Look {
            controls: labels.iter().map(|label| control(label, &[], false)).collect(),
            keyboard: String::new(),
            notice: String::new(),
        };
        let said = |old: &[&str], new: &[&str]| changes(&look(old), &look(new));
        assert_eq!(said(&["BPM", "Key"], &["BPM", "Key"]), ["nothing changed"]);
        assert_eq!(said(&["BPM", "Key"], &["Key", "BPM"]), ["the order changed"]);
        assert_eq!(said(&["BPM", "Key"], &["Key", "Time"]), ["+ button “Time”", "- button “BPM”"]);
    }

    #[test]
    fn keys_go_by_name() {
        assert_eq!(chord("cmd+shift+z").unwrap(), (vec![Key::Control, Key::Shift], "z".into()));
        assert_eq!(chord("shift+tab").unwrap().1, SharedString::from(Key::Backtab));
        assert!(chord("cmd+nope").is_err() && chord("hyper+a").is_err() && chord("").is_err());
    }
}
