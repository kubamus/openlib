//! Gives the Windows program its icon and its name. Does nothing for other systems.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("assets/icon.ico")
            .set("ProductName", "OpenLib")
            .set("FileDescription", "OpenLib");
        resource.compile().expect("Could not add the icon to the program");
    }
}
