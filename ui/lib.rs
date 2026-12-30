//! The compiled Slint interface. It is a crate of its own because the generated code is about
//! half a million lines: a change to the Rust code of the app then does not compile it again.
#![cfg(any(target_os = "macos", windows))]

slint::include_modules!();
