// Without this Windows would open a console window next to the app. Debug builds print into it.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(any(target_os = "macos", windows))]
mod desktop;

#[cfg(any(target_os = "macos", windows))]
fn main() -> std::process::ExitCode {
    desktop::launch()
}

#[cfg(not(any(target_os = "macos", windows)))]
fn main() -> std::process::ExitCode {
    eprintln!("The OpenLib desktop application requires macOS or Windows.");
    std::process::ExitCode::FAILURE
}
