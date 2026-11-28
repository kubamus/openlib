#[cfg(target_os = "macos")]
mod desktop;

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    desktop::launch()
}

#[cfg(not(target_os = "macos"))]
fn main() -> std::process::ExitCode {
    eprintln!("The OpenLib desktop application requires macOS.");
    std::process::ExitCode::FAILURE
}
