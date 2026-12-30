//! What differs between macOS and Windows for the person at the keyboard: how keys and places
//! are called, the clipboard, and the file manager. The app writes its texts as for a Mac.

use std::borrow::Cow;

use slint::ComponentHandle;

use super::{MainWindow, Platform};

#[cfg_attr(windows, path = "system/native_windows.rs")]
mod native;

#[cfg(windows)]
pub(super) use native::{end_process, pointer, window_handle};
pub(super) use native::{copy_text, reveal_file};

/// Lets the interface name things as this system does.
pub(super) fn bind(ui: &MainWindow) {
    let platform = ui.global::<Platform>();
    platform.set_windows(cfg!(windows));
    platform.on_words(|text| words(&text).as_ref().into());
}

/// A text of the app as this system would say it.
pub(super) fn words(text: &str) -> Cow<'_, str> {
    if cfg!(windows) { windows_words(text) } else { text.into() }
}

/// Whole phrases, before the single signs.
const PHRASES: [(&str, &str); 8] = [
    // Ctrl+Alt with a letter types a letter on many keyboards.
    ("⌃⌘S", "Ctrl+B"),
    // Ctrl+Enter chooses the row here. Windows keyboards have a menu key.
    ("⇧F10  ⌃Return", "Shift+F10  Menu"),
    ("⌘ scroll", "Ctrl+scroll"),
    ("in Finder", "in File Explorer"),
    ("your Mac", "your computer"),
    ("this Mac", "this computer"),
    ("recent Mac", "recent computer"),
    ("in Terminal", "in PowerShell"),
];

fn windows_words(text: &str) -> Cow<'_, str> {
    let mut text = Cow::Borrowed(text);
    for (mac, windows) in PHRASES {
        if text.contains(mac) {
            text = text.replace(mac, windows).into();
        }
    }
    if text.contains(['⌘', '⌥', '⇧', '⌃', '⌫']) { windows_keys(&text).into() } else { text }
}

/// `⇧⌘Z` is `Ctrl+Shift+Z`, and a key named alone, as in "with ⇧ 1 ms", has no plus.
fn windows_keys(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    while let Some(sign) = rest.chars().next() {
        let modifiers = rest.trim_start_matches(['⌘', '⌥', '⇧', '⌃']);
        let held = &rest[..rest.len() - modifiers.len()];
        if held.is_empty() {
            match sign {
                '⌫' => out.push_str("Del"),
                other => out.push(other),
            }
            rest = &rest[sign.len_utf8()..];
            continue;
        }
        let names = [("Ctrl", ['⌘', '⌃']), ("Alt", ['⌥'; 2]), ("Shift", ['⇧'; 2])];
        let names: Vec<_> =
            names.iter().filter(|(_, signs)| held.contains(*signs)).map(|(name, _)| *name).collect();
        out.push_str(&names.join("+"));
        if modifiers.chars().next().is_some_and(|next| !next.is_whitespace()) {
            out.push('+');
        }
        rest = modifiers;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_places_have_their_windows_names() {
        for (mac, windows) in [
            ("⌘Z", "Ctrl+Z"),
            ("⇧⌘Z", "Ctrl+Shift+Z"),
            ("Previous track  ⌘⌥↑", "Previous track  Ctrl+Alt+↑"),
            ("⇧F10  ⌃Return", "Shift+F10  Menu"),
            ("Hide sidebar  ⌃⌘S", "Hide sidebar  Ctrl+B"),
            ("⌘[  ⌘]", "Ctrl+[  Ctrl+]"),
            ("⌘⌫", "Ctrl+Del"),
            ("⌫", "Del"),
            ("Pinch  ⌘ scroll", "Pinch  Ctrl+scroll"),
            ("⇧ with ←  →", "Shift with ←  →"),
            ("Drag, or ← → by a bar, ⇧ by a beat", "Drag, or ← → by a bar, Shift by a beat"),
            ("⌘Z in the set takes it back.", "Ctrl+Z in the set takes it back."),
            ("Reveal in Finder", "Reveal in File Explorer"),
            ("Your DJ library, on your Mac.", "Your DJ library, on your computer."),
            ("Machine Mac 10 ✓", "Machine Mac 10 ✓"),
            ("", ""),
        ] {
            assert_eq!(windows_words(mac), windows);
        }
    }
}
