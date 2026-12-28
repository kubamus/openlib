mod actions;
mod curve;
mod drag;
#[cfg(debug_assertions)]
mod drive;
mod focus;
mod jobs;
mod legacy_storage;
mod mixes;
mod panes;
mod playback;
mod set_plan;
mod sets;
mod suggest;
mod suggest_options;
mod table;
mod tags;
mod tint;
mod transition;
mod wave_image;
mod workflows;
mod workspace;

use std::{
    env,
    fs::{self, File, OpenOptions, TryLockError},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context, Result};
use openlib::Backend;
use openlib_ui::*;
use rfd::{MessageDialog, MessageLevel};
use slint::{CloseRequestResponse, ComponentHandle};

pub fn launch() -> ExitCode {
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

fn has_arg(flag: &str) -> bool {
    env::args_os().any(|arg| arg == flag)
}

/// The parts of the smoke test that were asked for: `--smoke-test` is all of them, and
/// `--smoke-test=sets,matches` only those.
fn smoke_parts() -> Option<String> {
    env::args_os().find_map(|arg| {
        let arg = arg.to_string_lossy();
        let rest = arg.strip_prefix("--smoke-test")?;
        rest.strip_prefix('=')
            .or(rest.is_empty().then_some("all"))
            .map(str::to_owned)
    })
}

/// Whether a native check was asked for on the command line.
fn test_flag() -> bool {
    smoke_parts().is_some() || has_arg("--scale-test") || has_arg("--playback-test")
        || arg_value("--drive=").is_some()
        || arg_value("--seed=").is_some()
}

/// What follows this on the command line, as in `--drive=/tmp/openlib.sock`.
fn arg_value(start: &str) -> Option<String> {
    env::args_os().find_map(|arg| arg.to_str()?.strip_prefix(start).map(str::to_owned))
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
    let smoke = actions::Parts::parse(&smoke_parts().unwrap_or_default())?;
    #[cfg(debug_assertions)]
    let (driven, seed) = (arg_value("--drive="), arg_value("--seed="));
    #[cfg(debug_assertions)]
    anyhow::ensure!(seed.is_none() || driven.is_some(), "--seed is for --drive.");
    let temporary = isolated.then(tempfile::tempdir).transpose()?;
    let directory = temporary
        .as_ref()
        .map_or_else(data_directory, |dir| Ok(dir.path().into()))?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)
        .with_context(|| format!("Could not create {}", directory.display()))?;
    let directory = directory.canonicalize()?;
    let _instance_lock = lock_catalog(&directory)?;
    #[cfg(debug_assertions)]
    if let Some(seed) = seed {
        drive::copy_library(Path::new(&seed), &directory)?;
    }
    let backend = Backend::open(&directory.join("library.sqlite"))?;
    #[cfg(debug_assertions)]
    let scale = has_arg("--scale-test");
    #[cfg(debug_assertions)]
    if scale {
        actions::generate_scale_library(&directory)?;
    }
    #[cfg(debug_assertions)]
    let steady = has_arg("--playback-test");
    #[cfg(debug_assertions)]
    if steady {
        actions::generate_playback_library(&directory)?;
    }
    let ui = MainWindow::new()?;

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
    if isolated {
        return if let Some(socket) = driven {
            drive::run(&ui, Path::new(&socket))
        } else if scale {
            workspace.run_scale(&ui, &directory)
        } else if steady {
            workspace.run_playback(&ui, &directory)
        } else {
            workspace.run_smoke(&ui, smoke)
        };
    }

    ui.run()?;
    workspace.finish();
    Ok(())
}

fn lock_catalog(directory: &Path) -> Result<File> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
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
    let home = env::var_os("HOME").context("The home directory is unavailable")?;
    let support = PathBuf::from(home).join("Library/Application Support");
    let directory = support.join("OpenLib");
    let legacy = support.join("openlib");
    if !directory.join("library.sqlite").exists() && legacy.join("library.sqlite").is_file() {
        return Ok(legacy);
    }
    Ok(directory)
}
