use std::path::Path;

use anyhow::{Result, ensure};
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString, NSWorkspace};
use objc2_foundation::{NSArray, NSString, NSURL};

pub(in crate::desktop) fn copy_text(value: &str) -> Result<()> {
    let board = NSPasteboard::generalPasteboard();
    board.clearContents();
    ensure!(
        board.setString_forType(&NSString::from_str(value), unsafe {
            NSPasteboardTypeString
        }),
        "Could not copy to the clipboard."
    );
    Ok(())
}

pub(in crate::desktop) fn reveal_file(path: &str) -> Result<()> {
    let location = Path::new(path);
    ensure!(
        location.is_absolute() && location.exists(),
        "This file is unavailable."
    );
    let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(path), location.is_dir());
    NSWorkspace::sharedWorkspace()
        .activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
    Ok(())
}
