//! What OpenLib writes down about its own problems, so that they can be looked into later.
//!
//! It is private by construction. An entry is a time, a level, one of the messages listed here
//! and at most the kind of an error. No path, title, token or formatted text can be passed in.
//! For the same reason the export copies only lines that it could have written itself.

use std::{
    cell::Cell,
    error::Error,
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    panic::Location,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, PoisonError},
};

use anyhow::{Context, Result};
use chrono::{NaiveDateTime, Utc};

const LOG_FILE: &str = "openlib.log";
const OLD_LOG_FILE: &str = "openlib.old.log";
const PANIC_FILE: &str = "panics.log";
const OLD_PANIC_FILE: &str = "panics.old.log";
/// The most that one file holds.
const LIMIT: u64 = 512 * 1024;
const TIME: &str = "%Y-%m-%dT%H:%M:%SZ";
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Something that can go wrong. Only those below exist.
#[derive(Clone, Copy)]
pub struct Event(&'static str);

macro_rules! events {
    ($($name:ident = $message:literal;)*) => {
        pub mod event {
            $(pub const $name: super::Event = super::Event($message);)*
        }
        const EVENTS: &[&str] = &[$($message),*];
    };
}

events! {
    STARTUP = "OpenLib could not start.";
    DUPLICATE_REVIEW = "Could not migrate reviewed duplicate groups.";
    LIBRARY_WORKER = "The OpenLib library worker stopped unexpectedly.";
    PANE_SIZES = "Could not save pane sizes.";
    TRACK_LENGTH = "The length of the track is not known.";
    DECK_READ = "The deck could not read its track.";
    PLAYBACK_SETTINGS_READ = "Could not read playback settings.";
    PLAYBACK_SETTINGS_SAVE = "Could not save playback settings.";
    SOUND_OUTPUT = "The sound output failed.";
    DETAIL_RENDERER = "Could not start detail waveform renderer.";
    DETAIL_WAVEFORM = "Could not read the detailed waveform.";
    WAVEFORM_DECODER = "Could not start the waveform decoder.";
    PLAY_HISTORY = "Could not record playback history.";
    PLAYBACK_SUPPORT = "Could not start playback support.";
    SET_EDITS = "Some set edits could not be saved before OpenLib closed.";
}

/// The kinds of file errors that are told apart. Any other one is “other”.
const IO_KINDS: &[(ErrorKind, &str)] = &[
    (ErrorKind::NotFound, "NotFound"),
    (ErrorKind::PermissionDenied, "PermissionDenied"),
    (ErrorKind::AlreadyExists, "AlreadyExists"),
    (ErrorKind::WouldBlock, "WouldBlock"),
    (ErrorKind::InvalidInput, "InvalidInput"),
    (ErrorKind::InvalidData, "InvalidData"),
    (ErrorKind::TimedOut, "TimedOut"),
    (ErrorKind::WriteZero, "WriteZero"),
    (ErrorKind::StorageFull, "StorageFull"),
    (ErrorKind::ReadOnlyFilesystem, "ReadOnlyFilesystem"),
    (ErrorKind::QuotaExceeded, "QuotaExceeded"),
    (ErrorKind::FileTooLarge, "FileTooLarge"),
    (ErrorKind::ResourceBusy, "ResourceBusy"),
    (ErrorKind::Interrupted, "Interrupted"),
    (ErrorKind::Unsupported, "Unsupported"),
    (ErrorKind::UnexpectedEof, "UnexpectedEof"),
    (ErrorKind::OutOfMemory, "OutOfMemory"),
    (ErrorKind::BrokenPipe, "BrokenPipe"),
];

struct Log {
    folder: PathBuf,
    /// One writer at a time, so that two do not rotate the file.
    writing: Mutex<()>,
}

static LOG: OnceLock<Log> = OnceLock::new();

/// From now on entries go to a file in this folder. Before that they go to stderr only.
pub fn init(folder: &Path) {
    let _ = LOG.set(Log {
        folder: folder.to_owned(),
        writing: Mutex::new(()),
    });
}

impl Log {
    /// A log that cannot be written is left alone: it must never stop the app.
    fn write(&self, level: &str, text: &str) {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let line = format!("{} {level} {text}\n", Utc::now().format(TIME));
        let path = self.folder.join(LOG_FILE);
        if size(&path) + line.len() as u64 > LIMIT {
            let _ = fs::rename(&path, self.folder.join(OLD_LOG_FILE));
            // If it could not be moved away, it does not grow either.
            if size(&path) + line.len() as u64 > LIMIT {
                return;
            }
        }
        let _ = append(&path, &line);
    }
}

fn size(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |file| file.len())
}

fn append(path: &Path, line: &str) -> io::Result<()> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(line.as_bytes())
}

/// Unlike `eprintln!`, this does not panic when there is nothing to print to.
fn print(text: std::fmt::Arguments) {
    let _ = writeln!(io::stderr(), "{text}");
}

fn start_text() -> String {
    format!(
        "OpenLib {VERSION} started on {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// Notes which version runs on what.
pub fn started() {
    if let Some(log) = LOG.get() {
        log.write("INFO", &start_text());
    }
}

/// A problem without an error to go with it.
pub fn error(event: Event) {
    print(format_args!("{}", event.0));
    if let Some(log) = LOG.get() {
        log.write("ERROR", event.0);
    }
}

/// A problem and its error. Only the kind of the error is written down.
pub fn failed(event: Event, error: &anyhow::Error) {
    if cfg!(debug_assertions) {
        print(format_args!("{} {error:#}", event.0));
    } else {
        print(format_args!("{}", event.0));
    }
    record(event, error);
}

/// Like `failed`, for a caller that tells the user itself.
pub fn record(event: Event, error: &anyhow::Error) {
    if let Some(log) = LOG.get() {
        log.write("ERROR", &format!("{} [{}]", event.0, kind(error.as_ref())));
    }
}

fn kind(error: &(dyn Error + 'static)) -> String {
    let mut next = Some(error);
    while let Some(error) = next {
        if let Some(error) = error.downcast_ref::<io::Error>() {
            let name = IO_KINDS.iter().find(|(kind, _)| *kind == error.kind());
            return name.map_or_else(|| "other".into(), |(_, name)| format!("io {name}"));
        }
        if let Some(rusqlite::Error::SqliteFailure(failure, _)) =
            error.downcast_ref::<rusqlite::Error>()
        {
            return format!("sqlite {}", failure.extended_code);
        }
        next = error.source();
    }
    "other".into()
}

/// Writes down where every panic happens, then does what happened before. The message of a panic
/// is left out, because it can hold private text.
pub fn record_panics(folder: &Path) {
    let path = folder.join(PANIC_FILE);
    // Moved away now, while nothing else can be writing to it. The hook itself only appends.
    if size(&path) > LIMIT / 2 {
        let _ = fs::rename(&path, folder.join(OLD_PANIC_FILE));
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        thread_local!(static RECORDING: Cell<bool> = const { Cell::new(false) });
        if RECORDING.try_with(|recording| recording.replace(true)) == Ok(false) {
            // No lock of the logger: the panic may come from a thread that holds it.
            let thread = std::thread::current();
            let line = panic_line(thread.name(), panic.location());
            if size(&path) + line.len() as u64 <= LIMIT {
                let _ = append(&path, &line);
            }
            let _ = RECORDING.try_with(|recording| recording.set(false));
        }
        previous(panic);
    }));
}

fn panic_line(thread: Option<&str>, location: Option<&Location>) -> String {
    let thread = thread_name(thread.unwrap_or("unnamed"));
    let location = location.map_or_else(
        || "unknown:0:0".into(),
        |at| format!("{}:{}:{}", source(at.file()), at.line(), at.column()),
    );
    format!("{} PANIC {VERSION} {thread} {location}\n", Utc::now().format(TIME))
}

/// The threads of OpenLib have fixed names. A library could put anything into its own.
fn thread_name(name: &str) -> String {
    if ["main", "unnamed"].contains(&name) || name.to_ascii_lowercase().starts_with("openlib") {
        plain(name, "_.-")
    } else {
        "other".into()
    }
}

/// Whether `source` could have made this: a Rust file of OpenLib or of a named version of a
/// crate, or only the name of one.
fn is_source(file: &str) -> bool {
    file == "unknown"
        || (file.ends_with(".rs")
            && plain(file, "_.-+/") == file
            && file.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
            && file.split_once('/').is_none_or(|(folder, _)| {
                ["src", "dsp", "ui"].contains(&folder)
                    || folder
                        .split('-')
                        .skip(1)
                        .any(|part| part.starts_with(|first: char| first.is_ascii_digit()))
            }))
}

fn plain(text: &str, also: &str) -> String {
    text.chars()
        .map(|c| if c.is_ascii_alphanumeric() || also.contains(c) { c } else { '_' })
        .collect()
}

/// The source file without the folders of the computer that built OpenLib.
fn source(file: &str) -> String {
    let file = file.replace('\\', "/");
    let inside = if let Some((_, registry)) = file.split_once("registry/src/") {
        registry.split_once('/').map_or(registry, |(_, inside)| inside)
    } else {
        &file
    };
    let inside = plain(inside, "_.-+/");
    if is_source(&inside) {
        return inside;
    }
    // From anywhere else only the name is kept.
    let name = inside.rsplit('/').next().unwrap_or_default();
    if is_source(name) { name.into() } else { "unknown".into() }
}

/// The numbers about a library that say something about a problem without saying what is in it.
pub(crate) struct Facts {
    pub schema: i64,
    pub tracks: i64,
    pub playlists: i64,
    pub sets: i64,
}

/// Writes one text file for whoever looks into a problem.
pub(crate) fn export(destination: &Path, facts: &Facts) -> Result<()> {
    let log = LOG.get().context("OpenLib has no log to export.")?;
    write_report(&log.folder, destination, facts)
}

fn write_report(folder: &Path, destination: &Path, facts: &Facts) -> Result<()> {
    let parent = destination.parent().context("Choose a file for the diagnostics.")?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(report(folder, facts).as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(destination)?;
    Ok(())
}

fn report(folder: &Path, facts: &Facts) -> String {
    let build = if cfg!(debug_assertions) { "debug" } else { "release" };
    let mut report = format!(
        "OpenLib diagnostics\nVersion: {VERSION}\nBuild: {build}\nSystem: {} {}\n\
         Library schema: {}\nTracks: {}\nPlaylists: {}\nSets: {}\n",
        std::env::consts::OS,
        std::env::consts::ARCH,
        facts.schema,
        facts.tracks,
        facts.playlists,
        facts.sets,
    );
    let sections: [(&str, [&str; 2], fn(&str) -> bool); 2] = [
        ("Panics", [OLD_PANIC_FILE, PANIC_FILE], is_panic),
        ("Log", [OLD_LOG_FILE, LOG_FILE], is_entry),
    ];
    for (title, files, is_ours) in sections {
        report.push_str(&format!("\n{title}\n"));
        for name in files {
            let mut bytes = Vec::new();
            if let Ok(file) = File::open(folder.join(name)) {
                let _ = file.take(LIMIT).read_to_end(&mut bytes);
            }
            for line in String::from_utf8_lossy(&bytes).lines().filter(|line| is_ours(line)) {
                report.push_str(line);
                report.push('\n');
            }
        }
    }
    report
}

/// What follows the time of a line, if it starts with one.
fn after_time(line: &str) -> Option<&str> {
    let (time, rest) = line.split_once(' ')?;
    (time.len() == 20 && NaiveDateTime::parse_from_str(time, TIME).is_ok()).then_some(rest)
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.len() <= 10 && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_version(text: &str) -> bool {
    text.split('.').count() == 3 && text.split('.').all(is_number)
}

fn is_entry(line: &str) -> bool {
    let Some(rest) = after_time(line) else {
        return false;
    };
    if let Some(start) = rest.strip_prefix("INFO OpenLib ") {
        // The version that wrote it may be another one.
        return start.split_once(" started on ").is_some_and(|(version, system)| {
            is_version(version)
                && system.split_once(' ').is_some_and(|(os, arch)| {
                    ["macos", "windows", "linux"].contains(&os)
                        && ["aarch64", "x86_64"].contains(&arch)
                })
        });
    }
    let Some(rest) = rest.strip_prefix("ERROR ") else {
        return false;
    };
    let (message, kind) = match rest.split_once(" [") {
        Some((message, kind)) => (message, kind.strip_suffix(']')),
        None => (rest, Some("other")),
    };
    EVENTS.contains(&message)
        && kind.is_some_and(|kind| {
            kind == "other"
                || kind.strip_prefix("sqlite ").is_some_and(is_number)
                || kind
                    .strip_prefix("io ")
                    .is_some_and(|io| IO_KINDS.iter().any(|(_, name)| *name == io))
        })
}

fn is_panic(line: &str) -> bool {
    let Some(rest) = after_time(line).and_then(|rest| rest.strip_prefix("PANIC ")) else {
        return false;
    };
    let fields: Vec<_> = rest.split(' ').collect();
    let &[version, thread, location] = fields.as_slice() else {
        return false;
    };
    let parts: Vec<_> = location.split(':').collect();
    let &[file, row, column] = parts.as_slice() else {
        return false;
    };
    is_version(version)
        && (thread == "other" || thread_name(thread) == thread)
        && is_source(file)
        && is_number(row)
        && is_number(column)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FACTS: Facts = Facts {
        schema: 1,
        tracks: 2,
        playlists: 3,
        sets: 4,
    };

    fn log(folder: &Path) -> Log {
        Log {
            folder: folder.to_owned(),
            writing: Mutex::new(()),
        }
    }

    fn read(folder: &Path, name: &str) -> String {
        fs::read_to_string(folder.join(name)).unwrap_or_default()
    }

    #[test]
    fn a_full_log_becomes_the_old_one() {
        let folder = tempfile::tempdir().unwrap();
        let log = log(folder.path());
        let text = "x".repeat(1000);
        for _ in 0..1500 {
            log.write("ERROR", &text);
        }
        let old = size(&folder.path().join(OLD_LOG_FILE));
        assert!(old > LIMIT - 2000 && old <= LIMIT, "{old}");
        let current = size(&folder.path().join(LOG_FILE));
        assert!(current > 0 && current <= LIMIT, "{current}");
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
    }

    #[test]
    fn nothing_of_an_error_but_its_kind_is_kept() {
        let folder = tempfile::tempdir().unwrap();
        let private = r"C:\Users\ada\Secret Song.mp3 token=hunter2";
        let file = anyhow::Error::from(io::Error::new(ErrorKind::PermissionDenied, private))
            .context("Could not read “Secret Song”");
        let busy = rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(5), Some(private.into()));
        let database = anyhow::Error::from(busy).context(private);
        let log = log(folder.path());
        for error in [&file, &database, &anyhow::anyhow!(private)] {
            log.write(
                "ERROR",
                &format!("{} [{}]", event::DECK_READ.0, kind(error.as_ref())),
            );
        }
        let written = read(folder.path(), LOG_FILE);
        let exported = report(folder.path(), &FACTS);
        for text in [&written, &exported] {
            for part in ["Secret", "ada", "hunter2", "token"] {
                assert!(!text.contains(part), "{text}");
            }
            for kind in ["[io PermissionDenied]", "[sqlite 5]", "[other]"] {
                assert!(text.contains(kind), "{text}");
            }
        }
    }

    #[test]
    fn only_lines_that_openlib_writes_are_exported() {
        let folder = tempfile::tempdir().unwrap();
        let log = log(folder.path());
        log.write("INFO", &start_text());
        log.write("ERROR", event::SET_EDITS.0);
        let foreign = [
            "/Users/ada/Secret.mp3",
            "2026-01-02T03:04:05Z ERROR Secret",
            "2026-01-02T03:04:05Z ERROR Could not save pane sizes. [Secret]",
            "2026-01-02T03:04:05Z ERROR Could not save pane sizes. [io Secret]",
            "2026-01-02T03:04:05Z INFO OpenLib 1.0.0 started on Secret",
        ];
        for line in foreign {
            append(&folder.path().join(LOG_FILE), &format!("{line}\n")).unwrap();
        }
        fs::write(
            folder.path().join(PANIC_FILE),
            "2026-01-02T03:04:05Z PANIC 0.1.0 main /Users/ada/Secret.rs:1:1\n\
             2026-01-02T03:04:05Z PANIC 0.1.0 main Users/ada/Secret.mp3:1:1\n\
             2026-01-02T03:04:05Z PANIC 0.1.0 Secret src/lib.rs:1:1\n\
             2026-01-02T03:04:05Z PANIC 0.1.0  :1:1\n\
             2026-01-02T03:04:05Z PANIC 0.1.0 main src/lib.rs:1:1\n",
        )
        .unwrap();
        let destination = folder.path().join("diagnostics.txt");
        write_report(folder.path(), &destination, &FACTS).unwrap();
        let exported = read(folder.path(), "diagnostics.txt");
        assert!(!exported.contains("Secret"), "{exported}");
        assert_eq!(exported.matches(" PANIC ").count(), 1, "{exported}");
        for part in ["started on", event::SET_EDITS.0, "src/lib.rs:1:1", "Sets: 4"] {
            assert!(exported.contains(part), "{exported}");
        }
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_no_problem() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("in the way");
        fs::write(&file, "").unwrap();
        log(&file).write("ERROR", event::SET_EDITS.0);
        assert!(report(&file, &FACTS).contains("Tracks: 2"));
    }

    #[test]
    fn a_source_path_loses_the_folders_of_the_builder() {
        assert_eq!(source(r"src\desktop\jobs.rs"), "src/desktop/jobs.rs");
        assert_eq!(
            source("/Users/ada/.cargo/registry/src/index.crates.io-1949/slint-1.0.0/lib.rs"),
            "slint-1.0.0/lib.rs"
        );
        assert_eq!(source(r"C:\Users\ada\target\out\main.rs"), "main.rs");
        assert_eq!(source("/rustc/abc/library/core/src/option.rs"), "option.rs");
        assert_eq!(source("../Users/ada/private.rs"), "private.rs");
        assert_eq!(source("src/../../Users/ada/private.rs"), "private.rs");
        assert_eq!(source("Users/ada/private.mp3"), "unknown");
        assert!(!is_source("src/../../Users/ada/private.rs"));
        for file in ["src/log.rs", "slint-1.0.0/lib.rs", "slint-1.0.0-beta/lib.rs", "main.rs", "unknown"] {
            assert!(is_source(file), "{file}");
        }
    }

    /// The hook is for the whole process, so it is tried in one of its own.
    #[test]
    fn a_panic_on_a_worker_is_written_without_its_message() {
        const CHILD: &str = "OPENLIB_TEST_PANIC_FOLDER";
        if let Some(folder) = std::env::var_os(CHILD) {
            init(Path::new(&folder));
            record_panics(Path::new(&folder));
            let worker = std::thread::Builder::new()
                .name("openlib-test".into())
                .spawn(|| {
                    // Also while this thread holds the lock of the logger.
                    let _writing = LOG.get().unwrap().writing.lock();
                    panic!("Secret Song");
                })
                .unwrap();
            assert!(worker.join().is_err());
            // The lock is poisoned now.
            error(event::SET_EDITS);
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "log::tests::a_panic_on_a_worker_is_written_without_its_message"])
            .arg("--nocapture")
            .env(CHILD, folder.path())
            .output()
            .unwrap();
        assert!(child.status.success(), "{child:?}");
        // The hook from before still says what it said.
        assert!(String::from_utf8_lossy(&child.stderr).contains("Secret Song"));
        let panics = read(folder.path(), PANIC_FILE);
        assert!(panics.lines().count() == 1 && panics.lines().all(is_panic), "{panics}");
        assert!(panics.contains("openlib-test src/log.rs:"), "{panics}");
        assert!(!panics.contains("Secret"), "{panics}");
        assert!(read(folder.path(), LOG_FILE).contains(event::SET_EDITS.0));
    }
}
