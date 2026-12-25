//! Tags as switches: the rows a tag grid shows, and edits that are still being saved.

use std::collections::{BTreeMap, HashSet};

use slint::{Model, VecModel};

use super::{TagOption, workspace::fold};

pub(super) const OFF: i32 = 0;
pub(super) const SOME: i32 = 1;
pub(super) const ON: i32 = 2;

pub(super) fn split_names(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    text.split(',')
        .map(|name| name.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|name| !name.is_empty() && seen.insert(fold(name)))
        .collect()
}

/// Every known tag in alphabetical order, with how many of the tracks carry it.
pub(super) fn options(known: &[String], tracks: &[Vec<String>]) -> Vec<TagOption> {
    let mut rows: BTreeMap<String, (String, usize)> = known
        .iter()
        .map(|name| (fold(name), (name.clone(), 0)))
        .collect();
    for tags in tracks {
        let mut seen = HashSet::new();
        for name in tags {
            let key = fold(name);
            if seen.insert(key.clone()) {
                rows.entry(key).or_insert_with(|| (name.clone(), 0)).1 += 1;
            }
        }
    }
    rows.into_values()
        .map(|(name, count)| TagOption {
            name: name.into(),
            state: match count {
                0 => OFF,
                count if count == tracks.len() => ON,
                _ => SOME,
            },
        })
        .collect()
}

/// The rows a search leaves, closest match first, and the name to offer as a new tag.
pub(super) fn search(rows: &[TagOption], query: &str) -> (Vec<TagOption>, String) {
    let wanted = split_names(query).join(", ");
    let folded = fold(&wanted);
    if folded.is_empty() {
        return (rows.to_vec(), String::new());
    }
    let mut found: Vec<(u8, &TagOption)> = rows
        .iter()
        .filter_map(|row| {
            let name = fold(&row.name);
            let rank = if name == folded {
                0
            } else if name.starts_with(&folded) {
                1
            } else if name.contains(&folded) {
                2
            } else {
                return None;
            };
            Some((rank, row))
        })
        .collect();
    found.sort_by_key(|&(rank, _)| rank);
    let exact = found.first().is_some_and(|&(rank, _)| rank == 0);
    (
        found.into_iter().map(|(_, row)| row.clone()).collect(),
        if exact { String::new() } else { wanted },
    )
}

/// Changes rows in place while the names stay the same, so nothing on screen is rebuilt.
pub(super) fn show(model: &VecModel<TagOption>, rows: Vec<TagOption>) {
    let same = model.row_count() == rows.len()
        && model.iter().zip(&rows).all(|(old, new)| old.name == new.name);
    if !same {
        model.set_vec(rows);
        return;
    }
    for (index, row) in rows.into_iter().enumerate() {
        if model.row_data(index).as_ref() != Some(&row) {
            model.set_row_data(index, row);
        }
    }
}

struct Edit {
    serial: u64,
    track: String,
    name: String,
    on: bool,
    saved: bool,
}

/// Switches the catalog snapshot does not know about yet.
#[derive(Default)]
pub(super) struct Edits {
    next: u64,
    pending: Vec<Edit>,
}

impl Edits {
    pub fn start(&mut self, track: &str, name: &str, on: bool) -> u64 {
        let key = fold(name);
        self.pending
            .retain(|edit| edit.track != track || fold(&edit.name) != key);
        self.next += 1;
        self.pending.push(Edit {
            serial: self.next,
            track: track.into(),
            name: name.into(),
            on,
            saved: false,
        });
        self.next
    }

    /// A failed edit stops showing at once. A saved one shows until the next snapshot, which
    /// is always read after it: one worker does both in order.
    pub fn finish(&mut self, serial: u64, saved: bool) {
        if saved {
            for edit in &mut self.pending {
                edit.saved |= edit.serial == serial;
            }
        } else {
            self.pending.retain(|edit| edit.serial != serial);
        }
    }

    pub fn snapshot(&mut self) {
        self.pending.retain(|edit| !edit.saved);
    }

    pub fn apply(&self, track: &str, tags: &mut Vec<String>) {
        for edit in self.pending.iter().filter(|edit| edit.track == track) {
            let key = fold(&edit.name);
            let held = tags.iter().any(|name| fold(name) == key);
            if edit.on && !held {
                tags.push(edit.name.clone());
            } else if !edit.on && held {
                tags.retain(|name| fold(name) != key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(rows: &[TagOption]) -> Vec<(&str, i32)> {
        rows.iter().map(|row| (row.name.as_str(), row.state)).collect()
    }

    fn list(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn tags_keep_their_place_when_switched() {
        let known = list(&["Vixa", "disco", "Summer"]);
        let off = options(&known, &[vec![]]);
        assert_eq!(names(&off), [("disco", OFF), ("Summer", OFF), ("Vixa", OFF)]);
        let some = options(&known, &[list(&["Summer", "DISCO"]), list(&["disco"])]);
        assert_eq!(names(&some), [("disco", ON), ("Summer", SOME), ("Vixa", OFF)]);
    }

    #[test]
    fn a_search_puts_the_closest_tag_first_and_offers_new_names() {
        let rows = options(&list(&["Party Rap", "Rap", "Rap Classics"]), &[]);
        let (found, create) = search(&rows, " rap ");
        assert_eq!(
            found.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
            ["Rap", "Rap Classics", "Party Rap"]
        );
        assert_eq!(create, "");
        let (found, create) = search(&rows, "clas");
        assert_eq!((found.len(), create.as_str()), (1, "clas"));
        assert_eq!(search(&rows, ""), (rows.clone(), String::new()));
    }

    #[test]
    fn rapid_switches_survive_snapshots_that_are_older() {
        let mut edits = Edits::default();
        let first = edits.start("a", "Rap", true);
        let second = edits.start("a", "Disco", true);
        edits.finish(first, true);
        edits.snapshot();
        // The snapshot has Rap now, and Disco is still being saved.
        let mut tags = list(&["Rap"]);
        edits.apply("a", &mut tags);
        assert_eq!(tags, ["Rap", "Disco"]);

        // Switched off again before the first save returned.
        let third = edits.start("a", "disco", false);
        edits.finish(second, true);
        edits.snapshot();
        let mut tags = list(&["Rap", "Disco"]);
        edits.apply("a", &mut tags);
        assert_eq!(tags, ["Rap"]);

        edits.finish(third, false);
        let mut tags = list(&["Rap", "Disco"]);
        edits.apply("a", &mut tags);
        assert_eq!(tags, ["Rap", "Disco"]);
    }
}
