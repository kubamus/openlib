use std::{cell::RefCell, path::Path};

use anyhow::{Context, Result, ensure};
use block2::RcBlock;
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{NSModalResponseCancel, NSModalResponseOK, NSOpenPanel, NSSavePanel, NSWindow};
use objc2_foundation::{NSArray, NSString, NSURL};
use objc2_uniform_type_identifiers::UTType;
use tao::{platform::macos::WindowExtMacOS, window::Window};

use super::PickOptions;

pub(super) fn show(
    window: &Window,
    options: PickOptions,
    complete: impl Fn(Result<Vec<String>>) + 'static,
) -> Result<()> {
    let main_thread =
        MainThreadMarker::new().context("The file picker requires the main thread.")?;
    // Tao owns this AppKit window for the lifetime of the borrowed Window.
    let window = unsafe { window.ns_window().cast::<NSWindow>().as_ref() }
        .context("The OpenLib window is unavailable.")?;
    ensure!(
        window.attachedSheet().is_none(),
        "Close the open file dialog first."
    );

    let folder = options.mode == "folder";
    let panel = if options.mode == "save" {
        NSSavePanel::savePanel(main_thread)
    } else {
        let panel = NSOpenPanel::openPanel(main_thread);
        panel.setCanChooseDirectories(folder);
        panel.setCanChooseFiles(!folder);
        panel.setAllowsMultipleSelection(options.mode == "files");
        Retained::into_super(panel)
    };
    panel.setMessage(Some(&NSString::from_str(&options.title)));
    if folder {
        panel.setCanCreateDirectories(true);
    } else {
        let types: Vec<_> = options
            .extensions
            .iter()
            .filter(|ext| !ext.is_empty() && ext.bytes().all(|byte| byte.is_ascii_alphanumeric()))
            .filter_map(|ext| UTType::typeWithFilenameExtension(&NSString::from_str(ext)))
            .collect();
        if !types.is_empty() {
            panel.setAllowedContentTypes(&NSArray::from_retained_slice(&types));
        }
    }

    let default_path = Path::new(&options.default_path);
    let directory = if default_path.is_dir() {
        Some(default_path)
    } else {
        if let Some(filename) = default_path.file_name().and_then(|name| name.to_str()) {
            panel.setNameFieldStringValue(&NSString::from_str(filename));
        }
        default_path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
    };
    if let Some(path) = directory.and_then(Path::to_str) {
        let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(path), true);
        panel.setDirectoryURL(Some(&url));
    }

    // Keep the panel alive until AppKit reports the result, then release it.
    let active_panel = RefCell::new(Some(panel.clone()));
    let handler = RcBlock::new(move |response: isize| {
        if let Some(panel) = active_panel.take() {
            complete(selection(&panel, response));
        }
    });
    panel.beginSheetModalForWindow_completionHandler(window, &handler);
    Ok(())
}

fn selection(panel: &NSSavePanel, response: isize) -> Result<Vec<String>> {
    if response == NSModalResponseCancel {
        return Ok(Vec::new());
    }
    ensure!(
        response == NSModalResponseOK,
        "macOS could not open the file dialog. Quit and reopen OpenLib, then try again."
    );
    let paths: Vec<_> = if let Some(panel) = panel.downcast_ref::<NSOpenPanel>() {
        panel.URLs().iter().filter_map(|url| url.path()).collect()
    } else {
        panel.URL().and_then(|url| url.path()).into_iter().collect()
    };
    ensure!(
        !paths.is_empty(),
        "macOS did not return a selected file or folder."
    );
    Ok(paths.into_iter().map(|path| path.to_string()).collect())
}
