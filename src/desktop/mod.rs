mod actions;
mod drag;
mod jobs;
mod legacy_storage;
mod mixes;
mod panes;
mod playback;
mod table;
mod tint;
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
use rfd::{MessageDialog, MessageLevel};
use slint::{CloseRequestResponse, ComponentHandle};

slint::include_modules!();

pub fn launch() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let details = format!("{error:#}");
            eprintln!("OpenLib could not start. {details}");
            if !env::args_os().any(|arg| arg == "--smoke-test") {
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

fn run() -> Result<()> {
    #[cfg(debug_assertions)]
    let smoke = env::args_os().any(|arg| arg == "--smoke-test");
    #[cfg(not(debug_assertions))]
    let smoke = false;
    let temporary = smoke.then(tempfile::tempdir).transpose()?;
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
    let backend = Backend::open(&directory.join("library.sqlite"))?;
    let ui = MainWindow::new()?;

    let workspace = workspace::Controller::install(&ui, backend.clone(), &directory)?;
    let migrate_legacy = env::var_os("OPENLIB_DATA_DIR").is_none() && !smoke;
    panes::bind(&ui, &directory, migrate_legacy);
    let playback = playback::Playback::install(
        &ui,
        backend.clone(),
        workspace.refresh_callback(),
        &directory,
        migrate_legacy,
        !smoke,
    );
    playback.on_track_recorded(workspace.playback_recorded());
    workspace.set_playback(playback);
    if let Err(error) = workflows::migrate_legacy_duplicate_review(&backend, &directory) {
        eprintln!("Could not migrate reviewed duplicate groups. {error:#}");
    }
    let _workflows = workflows::install(
        &ui,
        backend,
        workspace.tool_refresh_callback(),
        workspace.context_callback(),
        workspace.prepare_backup_callback(),
    );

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
    if smoke {
        return workspace.run_smoke(&ui);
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
