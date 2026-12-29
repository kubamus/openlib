//! Keeps the interface on its own scales. See "Tokens" in DESIGN.md.

use std::{fs, path::Path};

use regex::Regex;

/// The stage has a few larger sizes, and focus.slint a text that nobody sees.
const OWN_SIZES: [(&str, &str); 4] = [
    ("stage.slint", "27px"),
    ("stage.slint", "30px"),
    ("focus.slint", "1px"),
    ("tokens.slint", ""),
];
const WEIGHTS: [&str; 5] = ["400", "450", "500", "600", "650"];

#[test]
fn text_has_the_sizes_and_weights_of_the_theme() {
    // Numbers that are compared with, as in `root.width < 720px`, are no sizes.
    let sizes = Regex::new(r"\b(?:font|text|title|artist)-size: ([^;{}]*);").unwrap();
    let size = Regex::new(r"(?:^|[?:] )(\d+(?:\.\d+)?px)").unwrap();
    let weights = Regex::new(r"\b(?:font|text)-weight: ([^;{}]*);").unwrap();
    let weight = Regex::new(r"\b\d{3}\b").unwrap();
    let mut wrong = Vec::new();
    for entry in fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("ui")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|kind| kind != "slint") {
            continue;
        }
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        for (index, line) in fs::read_to_string(&path).unwrap().lines().enumerate() {
            let mut check = |found: &str, fine: bool| {
                if !fine {
                    wrong.push(format!("ui/{file}:{}: {found}", index + 1));
                }
            };
            for value in sizes.captures_iter(line) {
                for found in size.captures_iter(&value[1]) {
                    check(&found[1], OWN_SIZES.iter().any(|&(own, at)| own == file && (at.is_empty() || at == &found[1])));
                }
            }
            for value in weights.captures_iter(line) {
                for found in weight.find_iter(&value[1]) {
                    check(found.as_str(), WEIGHTS.contains(&found.as_str()));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "Use Theme.text-… and a weight of the scale:\n{}", wrong.join("\n"));
}
