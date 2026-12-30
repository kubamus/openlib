use std::{
    io::{self, Write},
    path::Path,
    process, ptr,
};

use anyhow::{Context, Result, ensure};
use slint::winit_030::winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};
use windows::{
    Win32::{
        Foundation::{HWND, POINT},
        Graphics::Gdi::ScreenToClient,
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
            Threading::{GetCurrentProcess, TerminateProcess},
        },
        UI::{
            Shell::{SHOpenFolderAndSelectItems, SHParseDisplayName},
            WindowsAndMessaging::GetCursorPos,
        },
    },
    core::HSTRING,
};

pub(in crate::desktop) fn copy_text(value: &str) -> Result<()> {
    arboard::Clipboard::new()
        .and_then(|mut board| board.set_text(value))
        .context("Could not copy to the clipboard.")
}

/// Opens the folder in Explorer with the file selected. The path goes to Windows as it is,
/// so no character in it means anything special.
pub(in crate::desktop) fn reveal_file(path: &str) -> Result<()> {
    let location = Path::new(path);
    ensure!(
        location.is_absolute() && location.exists(),
        "This file is unavailable."
    );
    // The shell only knows backslashes.
    let name = HSTRING::from(std::path::absolute(location)?.as_path());
    // SAFETY: the item is made by the first call and freed after its last use, and COM is
    // left as often as it was entered.
    unsafe {
        let entered = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let mut item = ptr::null_mut();
        let shown = SHParseDisplayName(&name, None, &mut item, 0, None)
            .and_then(|()| SHOpenFolderAndSelectItems(item, None, 0));
        CoTaskMemFree(Some(item.cast()));
        if entered {
            CoUninitialize();
        }
        shown.context("File Explorer could not show this file.")
    }
}

/// Ends the app once its files are closed. On a normal exit Windows stops the other threads
/// first and then drops what the interface still holds, which waits for those threads and fails.
pub(in crate::desktop) fn end_process(failed: bool) -> ! {
    let _ = io::stdout().flush();
    // SAFETY: nothing runs in this process after it.
    let _ = unsafe { TerminateProcess(GetCurrentProcess(), failed.into()) };
    process::abort()
}

pub(in crate::desktop) fn window_handle(window: &Window) -> Option<HWND> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(raw) => Some(HWND(raw.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// Where the pointer is in the window, in the units of the interface. Also while files are
/// dragged over it, when no pointer events arrive.
pub(in crate::desktop) fn pointer(window: &Window) -> Option<(f32, f32)> {
    let handle = window_handle(window)?;
    let mut point = POINT::default();
    // SAFETY: the window lives as long as it is borrowed here.
    unsafe {
        GetCursorPos(&mut point).ok()?;
        ScreenToClient(handle, &mut point).ok().ok()?;
    }
    let scale = window.scale_factor();
    Some(((f64::from(point.x) / scale) as f32, (f64::from(point.y) / scale) as f32))
}
