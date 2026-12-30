//! Keeps the paths true that the instructions for coding agents name.

use std::{fs, path::Path};

use regex::Regex;

#[test]
fn paths_in_the_agent_files_exist() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let quoted = Regex::new(r"`([^`\n]+)`").unwrap();
    let path = Regex::new(r"^(?:\./)?((?:src|ui|dsp|docs|scripts|tests|assets|\.agents|\.claude)/[\w./-]*|[A-Z]+\.md)$").unwrap();
    let mut checked = 0;
    let mut missing = Vec::new();
    for file in ["AGENTS.md", "DESIGN.md"] {
        for quote in quoted.captures_iter(&fs::read_to_string(root.join(file)).unwrap()) {
            // Also in the middle of a command, as in `powershell -File scripts/package-windows.ps1`.
            for word in quote[1].split_whitespace() {
                if let Some(found) = path.captures(word) {
                    checked += 1;
                    if !root.join(&found[1]).exists() {
                        missing.push(format!("{file}: {word}"));
                    }
                }
            }
        }
    }
    assert!(checked > 10, "Only {checked} paths were found.");
    assert!(missing.is_empty(), "These are not there:\n{}", missing.join("\n"));
}

#[test]
fn claude_code_finds_every_skill() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let names = |folder: &str| {
        let mut names: Vec<_> = fs::read_dir(root.join(folder))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| !name.to_string_lossy().starts_with('.'))
            .collect();
        names.sort();
        names
    };
    assert_eq!(names(".agents/skills"), names(".claude/skills"));
}
