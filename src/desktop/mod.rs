mod actions;
mod curve;
mod drag;
#[cfg(debug_assertions)]
mod drive;
mod filter_row;
mod focus;
mod jobs;
mod legacy_storage;
mod mixes;
mod panes;
mod playback;
mod scale_words;
mod set_plan;
mod sets;
mod suggest;
mod suggest_options;
mod system;
mod table;
mod tags;
mod tint;
mod transition;
mod wave_image;
mod workflows;
mod workspace;

#[cfg(debug_assertions)]
use std::ffi::OsString;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::{
    env,
    fs::{self, File, OpenOptions, TryLockError},
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context, Result};
use openlib::{Backend, platform::Canonical};
use openlib_ui::*;
use rfd::{MessageDialog, MessageLevel};
use slint::{CloseRequestResponse, ComponentHandle};

pub fn launch() -> ExitCode {
    let code = launched();
    #[cfg(windows)]
    system::end_process(code != ExitCode::SUCCESS);
    #[cfg(not(windows))]
    code
}

fn launched() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let details = format!("{error:#}");
            if test_flag() {
                eprintln!("{details}");
            } else {
                eprintln!("OpenLib could not start. {details}");
                MessageDialog::new()
                    .set_level(MessageLevel::Error)
                    .set_title("OpenLib could not start")
                    .set_description(details)
                    .show();
            }
            ExitCode::FAILURE
        }
    }
}

/// Whether a native check was asked for on the command line. OpenLib has no other options, so a
/// misspelled one counts too: it must not open the user's own library.
fn test_flag() -> bool {
    env::args_os().skip(1).any(|arg| is_option(arg.as_encoded_bytes()))
}

/// macOS has options of its own, as in `-NSDocumentRevisionsDebugMode YES`.
fn is_option(arg: &[u8]) -> bool {
    let system: [&[u8]; 3] = [b"-NS", b"-Apple", b"-psn_"];
    arg.starts_with(b"-") && !system.iter().any(|start| arg.starts_with(start))
}

/// What a debug build can do in place of opening the user's library.
#[cfg(debug_assertions)]
enum Check {
    Smoke(actions::Parts),
    Scale,
    Playback,
    Drive { socket: PathBuf, seed: Option<PathBuf> },
}

#[cfg(debug_assertions)]
impl Check {
    fn parse(args: impl Iterator<Item = OsString>) -> Result<Self> {
        let args = args
            .map(|arg| arg.into_string().map_err(|arg| anyhow::anyhow!("{arg:?} is not readable.")))
            .collect::<Result<Vec<_>>>()?;
        let args: Vec<_> = args
            .iter()
            .map(|arg| arg.split_once('=').map_or((arg.as_str(), None), |(name, value)| (name, Some(value))))
            .collect();
        Ok(match args[..] {
            [("--smoke-test", None)] => Self::Smoke(actions::Parts::parse("all")?),
            [("--smoke-test", Some(parts))] => Self::Smoke(actions::Parts::parse(parts)?),
            [("--scale-test", None)] => Self::Scale,
            [("--playback-test", None)] => Self::Playback,
            [("--drive", Some(socket))] if !socket.is_empty() => {
                Self::Drive { socket: std::path::absolute(socket)?, seed: None }
            }
            [("--drive", Some(socket)), ("--seed", Some(seed))] if !socket.is_empty() && !seed.is_empty() => {
                Self::Drive { socket: std::path::absolute(socket)?, seed: Some(Path::new(seed).canonical()?) }
            }
            _ => anyhow::bail!(
                "Use one of --smoke-test, --smoke-test=<parts>, --scale-test, --playback-test and \
                 --drive=<socket> [--seed=<folder>]."
            ),
        })
    }
}

#[cfg(all(test, debug_assertions))]
#[test]
fn a_misspelled_check_is_refused() {
    let parse = |args: &str| Check::parse(args.split_whitespace().map(OsString::from));
    assert!(matches!(parse("--smoke-test"), Ok(Check::Smoke(_))));
    assert!(matches!(parse("--smoke-test=sets"), Ok(Check::Smoke(_))));
    assert!(matches!(parse("--drive=/tmp/a"), Ok(Check::Drive { seed: None, .. })));
    for args in [
        "--smoke-test=", "--smoke-test=nope", "--smoke-test sets", "--smoke-test --smoke-test=sets",
        "--smoke-tests", "-smoke-test", "-drive=/tmp/a", "--scale-test=1", "--drive", "--drive=", "--drive /tmp/a", "--seed=/tmp",
        "--drive=/tmp/a --seed", "--drive=/tmp/a --scale-test",
    ] {
        assert!(parse(args).is_err() && is_option(args.as_bytes()), "{args} was taken");
    }
}

/// Native checks run on a throwaway library. Release builds do not have them.
pub(crate) fn isolated_run() -> bool {
    cfg!(debug_assertions) && test_flag()
}

fn run() -> Result<()> {
    let isolated = isolated_run();
    // Without this a release build would run on the user's own library.
    anyhow::ensure!(
        isolated || !test_flag(),
        "This build has no native checks. Use a debug build or `--profile scale`."
    );
    #[cfg(debug_assertions)]
    let check = isolated.then(|| Check::parse(env::args_os().skip(1))).transpose()?;
    let temporary = isolated.then(tempfile::tempdir).transpose()?;
    let directory = temporary
        .as_ref()
        .map_or_else(data_directory, |dir| Ok(dir.path().into()))?;
    // On Windows only this user can open the folder of local data anyway.
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    builder
        .recursive(true)
        .create(&directory)
        .with_context(|| format!("Could not create {}", directory.display()))?;
    let directory = directory.canonical()?;
    let _instance_lock = lock_catalog(&directory)?;
    #[cfg(debug_assertions)]
    if let Some(Check::Drive { socket, seed }) = &check {
        drive::write_nowhere_else(&directory, socket, seed.as_deref())?;
        if let Some(seed) = seed {
            anyhow::ensure!(!directory.starts_with(seed), "The seed holds the temporary folders.");
            drive::copy_library(seed, &directory)?;
        }
    }
    let backend = Backend::open(&directory.join("library.sqlite"))?;
    #[cfg(debug_assertions)]
    if matches!(check, Some(Check::Scale)) {
        actions::generate_scale_library(&directory)?;
    }
    #[cfg(debug_assertions)]
    if matches!(check, Some(Check::Playback)) {
        actions::generate_playback_library(&directory)?;
    }
    let ui = MainWindow::new()?;
    system::bind(&ui);

    let workspace = workspace::Controller::install(&ui, backend.clone(), &directory)?;
    let migrate_legacy = env::var_os("OPENLIB_DATA_DIR").is_none() && !isolated;
    panes::bind(&ui, &directory, migrate_legacy);
    let playback = playback::Playback::install(
        &ui,
        backend.clone(),
        workspace.refresh_callback(),
        &directory,
        migrate_legacy,
        !isolated,
    );
    playback.on_track_recorded(workspace.playback_recorded());
    workspace.set_playback(playback);
    if !isolated
        && let Err(error) = workflows::migrate_legacy_duplicate_review(&backend, &directory)
    {
        eprintln!("Could not migrate reviewed duplicate groups. {error:#}");
    }
    let _workflows = workflows::install(
        &ui,
        backend,
        workspace.tool_refresh_callback(),
        workspace.context_callback(),
        workspace.prepare_backup_callback(),
    );

    focus::bind(&ui);
    let _file_drag = drag::install_file_drop(&ui, &workspace);

    let controller = workspace.clone();
    let weak = ui.as_weak();
    ui.window().on_close_requested(move || {
        if weak.upgrade().is_some_and(|ui| {
            ui.global::<Workflows>().get_busy() || ui.global::<Workspace>().get_busy()
        }) {
            controller.notice("Finish the current library tool before closing.", false);
            return CloseRequestResponse::KeepWindowShown;
        }
        controller.finish();
        CloseRequestResponse::HideWindow
    });
    workspace.refresh();

    #[cfg(debug_assertions)]
    if let Some(check) = check {
        return match check {
            Check::Smoke(parts) => workspace.run_smoke(&ui, parts),
            Check::Scale => workspace.run_scale(&ui, &directory),
            Check::Playback => workspace.run_playback(&ui, &directory),
            Check::Drive { socket, .. } => drive::run(&ui, &socket),
        };
    }

    ui.run()?;
    workspace.finish();
    Ok(())
}

fn lock_catalog(directory: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    options.mode(0o600);
    let lock = options
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(".openlib-instance"))
        .context("Could not open the OpenLib instance lock.")?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => anyhow::bail!("This OpenLib library is already open."),
        Err(TryLockError::Error(error)) => {
            Err(error).context("Could not lock the OpenLib library.")
        }
    }
}

#[cfg(test)]
#[test]
fn only_one_desktop_can_open_each_catalog() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let other = tempfile::tempdir()?;
    let lock = lock_catalog(directory.path())?;
    assert!(lock_catalog(directory.path()).is_err());
    let _other_lock = lock_catalog(other.path())?;
    drop(lock);
    let _reopened = lock_catalog(directory.path())?;
    Ok(())
}

fn data_directory() -> Result<PathBuf> {
    if let Some(path) = env::var_os("OPENLIB_DATA_DIR").filter(|value| !value.is_empty()) {
        return Ok(std::path::absolute(path)?);
    }
    #[cfg(windows)]
    return openlib::platform::data_folder()
        .map(|folder| folder.join("OpenLib"))
        .context("The folder for local data is unavailable");
    #[cfg(not(windows))]
    mac_data_directory()
}

#[cfg(not(windows))]
fn mac_data_directory() -> Result<PathBuf> {
    let home = env::var_os("HOME").context("The home directory is unavailable")?;
    let support = PathBuf::from(home).join("Library/Application Support");
    let directory = support.join("OpenLib");
    let legacy = support.join("openlib");
    if !directory.join("library.sqlite").exists() && legacy.join("library.sqlite").is_file() {
        return Ok(legacy);
    }
    Ok(directory)
}
