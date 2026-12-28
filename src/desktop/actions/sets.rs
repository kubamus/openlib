//! The set builder's forms, commands and menus. The sets themselves are in `desktop/sets.rs`.

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::{
    Controller, Form, FormKind, choice_field,
    menus::{MenuTarget, enabled, item, section},
    string, text_field,
};
use crate::desktop::{
    MenuOption,
    curve::{SHAPES, shaped},
    sets::{REPEATS, changed_details, minutes, read_details, read_rules},
};

fn details(name: &str, date: &str, target: Option<f64>, overlap: f64) -> Vec<super::EditorField> {
    vec![
        text_field("Name", name, "Set name"),
        text_field("Date", date, "Optional, such as 2026-06-12"),
        text_field(
            "Target length in minutes",
            &minutes(target),
            "Optional, such as 60",
        ),
        text_field(
            "Overlap of each mix in seconds",
            &format!("{overlap}"),
            "32",
        ),
    ]
}

/// Where the rules start in the form of a set that exists.
const RULES: usize = 4;

/// The rules of the set, as fields after its details.
fn rule_fields(rules: &Value) -> [super::EditorField; 3] {
    let number = |key: &str| rules[key].as_u64().unwrap_or_default().to_string();
    [
        choice_field(
            "Same track twice",
            REPEATS[usize::from(rules["noRepeats"] == false)],
            REPEATS.map(str::to_owned).to_vec(),
        ),
        text_field(
            "Tracks between two by the same artist",
            &number("artistSpacing"),
            "0 to 20",
        ),
        text_field(
            "Leave out tracks from the last sessions",
            &number("skipSessions"),
            "0 to 50 sessions",
        ),
    ]
}

/// Where the choice of an energy curve is in the form of a new set.
const ENERGY: usize = 3;

fn energy_field() -> super::EditorField {
    let shapes = ["None"]
        .into_iter()
        .chain(SHAPES.iter().map(|shape| shape.1));
    choice_field("Energy curve", "None", shapes.map(str::to_owned).collect())
}

impl Controller {
    /// The commands of the set builder. False when this is not one of them.
    pub(super) fn set_builder_command(
        &self,
        command: &str,
        selected: &[String],
        playlist: Option<&Value>,
    ) -> Result<bool> {
        match command {
            "sets" => self.open_shelf("sets"),
            "new-set" => {
                self.new_set_form("", "Slots can stay empty until you know what fits.", None)
            }
            "create-set" => {
                ensure!(!selected.is_empty(), "Select tracks first.");
                let count = crate::desktop::sets::count(selected.len(), "track");
                self.new_set_form(
                    "",
                    &format!("Starts with {count}, in the order of the table."),
                    Some(selected.to_vec()),
                );
            }
            "set-from-playlist" => {
                let list = playlist.filter(|list| list["isFolder"] != true);
                ensure!(list.is_some(), "Choose a playlist.");
                let list = list.unwrap_or(&Value::Null);
                let ids = super::playlists::ids_from_playlist(list);
                ensure!(!ids.is_empty(), "This playlist has no tracks yet.");
                self.new_set_form(
                    string(list, "name"),
                    &format!(
                        "Starts with {} from this playlist.",
                        crate::desktop::sets::count(ids.len(), "track")
                    ),
                    Some(ids.into_iter().map(str::to_owned).collect()),
                );
            }
            "set-from-history" => self.history_for_set(),
            "set-curve" | "set-timeline" => {
                self.open_set_curve(&self.require_open_set()?, command == "set-timeline");
            }
            "slot-transition" => {
                self.require_open_set()?;
                let slot = self.sets().slot_at_hand(self.ui());
                self.preview_slot(&slot.context("This set has no slots yet.")?);
            }
            "suggest-tracks" => {
                self.require_open_set()?;
                self.open_suggestions(None);
            }
            "set-fill" | "set-reorder" | "set-play-transitions" => {
                self.set_command(&self.require_open_set()?, &command["set-".len()..]);
            }
            "playlist-timeline" => {
                let list = playlist
                    .filter(|list| list["isFolder"] != true)
                    .context("Choose a playlist.")?;
                self.open_playlist_timeline(string(list, "id"), string(list, "name"));
            }
            "session-timeline" => self.open_session_timeline(None),
            "add-to-set" => {
                // The keyboard can be on a track without selecting it.
                let cursor = self.state().borrow().cursor.clone();
                let ids = if selected.is_empty() {
                    cursor.into_iter().collect()
                } else {
                    selected.to_vec()
                };
                ensure!(!ids.is_empty(), "Select tracks first.");
                self.require_open_set()?;
                self.add_to_set(ids);
            }
            action if action.starts_with("set:") => self.open_set(&action["set:".len()..]),
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn new_set_form(&self, name: &str, description: &str, ids: Option<Vec<String>>) {
        let mut form = Form::new(FormKind::NewSet(ids), "New set", description, "Create set");
        form.fields = details(name, "", None, 32.0);
        form.fields.insert(ENERGY, energy_field());
        self.show_form(form);
    }

    pub(in crate::desktop) fn set_from_history_form(&self, description: &str, ids: Vec<String>) {
        let name = format!("Played {}", chrono::Local::now().format("%-d %b %Y"));
        self.new_set_form(&name, description, Some(ids));
    }

    pub(in crate::desktop) fn set_details_form(&self, set: &Value) {
        let mut fields = details(
            string(set, "name"),
            string(set, "date"),
            set["targetSeconds"].as_f64(),
            set["overlapSeconds"].as_f64().unwrap_or(32.0),
        );
        let [name, date, target, overlap] = [0, 1, 2, 3].map(|index| fields[index].value.as_str());
        let mut opened = read_details([name, date, target, overlap]).unwrap_or_default();
        opened["rules"] = set["rules"].clone();
        fields.extend(rule_fields(&set["rules"]));
        let kind = FormKind::SetDetails(string(set, "id").into(), opened);
        let note = "The last three are rules for matches and for filling empty slots. \
             What you add by hand is up to you.";
        let mut form = Form::new(kind, "Set details", note, "Save");
        form.fields = fields;
        self.show_form(form);
    }

    pub(super) fn submit_set_form(&self, form: &Form) -> Result<()> {
        let new = matches!(form.kind, FormKind::NewSet(_));
        let overlap = form.value(if new { ENERGY + 1 } else { 3 });
        let mut fields = read_details([form.value(0), form.value(1), form.value(2), overlap])?;
        let this = self.clone();
        match &form.kind {
            FormKind::NewSet(ids) => {
                fields["trackIds"] = json!(ids);
                if let Some(shape) = SHAPES.iter().find(|shape| shape.1 == form.value(ENERGY)) {
                    fields["curve"] = json!(shaped(shape.0)?);
                }
                self.run_action("createSet", fields, move |result| match result {
                    Ok(set) => {
                        this.dismiss_form();
                        this.show_set(set);
                    }
                    Err(error) => this.form_error(&format!("{error:#}")),
                });
            }
            // Only what was changed here, so nothing older comes back. No revision: an edit still
            // on its way must not cost what was typed.
            FormKind::SetDetails(id, opened) => {
                let rules = [0, 1, 2].map(|index| form.value(RULES + index));
                let rules = changed_details(&opened["rules"], &read_rules(rules)?);
                let mut changes = changed_details(opened, &fields);
                if rules != json!({}) {
                    changes["rules"] = rules;
                }
                if changes == json!({}) {
                    self.dismiss_form();
                    return Ok(());
                }
                self.save_set_details(id, changes, Value::Null, |this, result| match result {
                    Ok(set) => {
                        this.dismiss_form();
                        this.set_details_saved(&set);
                    }
                    Err(error) => this.form_error(&format!("{error:#}")),
                });
            }
            _ => {}
        }
        Ok(())
    }

    /// The menu of a set, a slot, or a track on the Maybe shelf.
    pub(super) fn set_menu(
        &self,
        kind: &str,
        id: &str,
    ) -> Option<(String, Vec<MenuOption>, MenuTarget)> {
        let sets = self.sets();
        match kind {
            "set" => {
                let list = sets.list();
                let set = list.iter().find(|set| set["id"] == id)?;
                Some((
                    string(set, "name").into(),
                    {
                        let number = |key: &str| set[key].as_u64().unwrap_or_default() as usize;
                        let filled = number("trackCount");
                        row_menu(filled, number("slotCount").saturating_sub(filled))
                    },
                    MenuTarget::Set(id.into()),
                ))
            }
            "open-set" => {
                let id = sets.open_id()?;
                let (filled, empty) = sets.filled_and_empty();
                let items = open_menu(filled, empty);
                Some((sets.open_name()?, items, MenuTarget::Set(id)))
            }
            "slot" => {
                let (index, slot) = sets.slot(id)?;
                let title = if string(&slot, "title").is_empty() {
                    format!("Slot {}", index + 1)
                } else {
                    string(&slot, "title").to_owned()
                };
                let items = slot_menu(SlotMenu {
                    filled: !slot["trackId"].is_null(),
                    in_library: slot["inLibrary"] == true,
                    pinned: slot["pinned"] == true,
                    first: index == 0,
                    last: index + 1 == sets.slot_count(),
                    target: sets.is_target(id),
                    blocked: crate::desktop::transition::blocked(
                        &sets.open_set().unwrap_or_default(),
                        index,
                        |track| self.playable(track),
                    ),
                    replacement: self.cursor_title(),
                });
                Some((title, items, MenuTarget::Slot(id.into())))
            }
            "maybe" => {
                let (title, in_library) = sets.shelved(id)?;
                let items = vec![
                    section(item("Put back in the set", "back")),
                    enabled(item("Play", "play"), in_library),
                    enabled(item("Show in library", "show"), in_library),
                    section(item("Remove from Maybe", "remove")),
                ];
                Some((title, items, MenuTarget::Maybe(id.into())))
            }
            _ => None,
        }
    }
}

fn with_keys(option: MenuOption, keys: &str) -> MenuOption {
    MenuOption {
        shortcut: keys.into(),
        ..option
    }
}

fn delete() -> MenuOption {
    section(MenuOption {
        danger: true,
        ..item("Delete", "delete")
    })
}

/// What proposes changes to a whole set, by how many slots hold a track and how many are empty.
fn plan_items(filled: usize, empty: usize) -> [MenuOption; 3] {
    [
        section(enabled(item("Fill empty slots…", "fill"), empty > 0)),
        enabled(
            item("Reorder for smoother mixes…", "reorder"),
            filled > 2,
        ),
        enabled(item("Play transitions", "play-transitions"), filled > 1),
    ]
}

fn row_menu(filled: usize, empty: usize) -> Vec<MenuOption> {
    let [fill, reorder, play] = plan_items(filled, empty);
    vec![
        item("Open", "open"),
        item("Rename and details…", "details"),
        fill,
        reorder,
        play,
        section(item("Energy curve…", "curve")),
        item("Energy, BPM and key…", "timeline"),
        section(item("Duplicate", "duplicate")),
        item("Save as playlist", "playlist"),
        delete(),
    ]
}

fn open_menu(filled: usize, empty: usize) -> Vec<MenuOption> {
    let [fill, reorder, play] = plan_items(filled, empty);
    vec![
        item("Rename and details…", "details"),
        item("Add an empty slot", "add-empty"),
        fill,
        reorder,
        play,
        item("Find a match…", "suggest"),
        section(item("Energy curve…", "curve")),
        item("Energy, BPM and key…", "timeline"),
        section(item("Duplicate", "duplicate")),
        item("Save as playlist", "playlist"),
        section(item("Close set", "close")),
        delete(),
    ]
}

struct SlotMenu {
    filled: bool,
    in_library: bool,
    pinned: bool,
    first: bool,
    last: bool,
    target: bool,
    /// Why the way in cannot be played.
    blocked: Option<&'static str>,
    /// The track the table's cursor is on.
    replacement: Option<String>,
}

fn slot_menu(slot: SlotMenu) -> Vec<MenuOption> {
    let replace = match &slot.replacement {
        Some(title) if slot.filled => format!("Replace with “{title}”"),
        Some(title) => format!("Fill with “{title}”"),
        None => "Replace with the selected track".into(),
    };
    let target = if slot.target {
        "Stop adding here"
    } else {
        "Add the next track here"
    };
    let mut items = vec![with_keys(item(target, "target"), "Return")];
    if slot.filled {
        items.push(enabled(item("Play", "play"), slot.in_library));
        items.push(enabled(item("Show in library", "show"), slot.in_library));
    }
    items.push(section(with_keys(item("Find a match…", "suggest"), "S")));
    items.push(match slot.blocked {
        None => with_keys(item("Preview transition…", "transition"), "T"),
        Some(why) => enabled(
            item(&format!("Preview transition ({why})"), "transition"),
            false,
        ),
    });
    items.push(enabled(
        item(&replace, "replace"),
        slot.replacement.is_some(),
    ));
    items.push(item("Add an empty slot below", "add-empty"));
    items.push(section(with_keys(
        enabled(item("Move up", "up"), !slot.first),
        "⌥↑",
    )));
    items.push(with_keys(
        enabled(item("Move down", "down"), !slot.last),
        "⌥↓",
    ));
    if slot.filled {
        let pin = if slot.pinned {
            item("Unpin", "unpin")
        } else {
            item("Pin", "pin")
        };
        items.push(with_keys(pin, "P"));
        items.push(with_keys(item("Move to Maybe", "maybe"), "M"));
        items.push(section(item("Empty this slot", "clear")));
    }
    let remove = with_keys(item("Remove slot", "remove"), "⌫");
    items.push(if slot.filled { remove } else { section(remove) });
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(items: &[MenuOption]) -> Vec<&str> {
        items.iter().map(|item| item.label.as_str()).collect()
    }

    #[test]
    fn a_slot_offers_what_fits_what_is_in_it() {
        let menu = |filled, replacement: Option<&str>| {
            slot_menu(SlotMenu {
                filled,
                in_library: filled,
                pinned: false,
                first: true,
                last: false,
                target: false,
                blocked: (!filled).then_some("empty slot"),
                replacement: replacement.map(str::to_owned),
            })
        };
        let full = menu(true, Some("River Glow"));
        assert!(labels(&full).contains(&"Replace with “River Glow”"));
        assert!(labels(&full).contains(&"Move to Maybe"));
        let up = full.iter().find(|item| item.action == "up").unwrap();
        assert!(
            up.disabled
                && !full
                    .iter()
                    .any(|item| item.action == "down" && item.disabled)
        );
        let empty = menu(false, None);
        assert!(labels(&full).contains(&"Pin") && !labels(&empty).contains(&"Pin"));
        assert!(!labels(&empty).contains(&"Move to Maybe") && !labels(&empty).contains(&"Play"));
        let way_in = |menu: &[MenuOption]| {
            let item = menu.iter().find(|item| item.action == "transition").unwrap();
            (item.label.to_string(), item.disabled)
        };
        assert_eq!(way_in(&full), ("Preview transition…".into(), false));
        assert_eq!(
            way_in(&empty),
            ("Preview transition (empty slot)".into(), true)
        );
        assert!(
            empty
                .iter()
                .any(|item| item.action == "replace" && item.disabled)
        );
        for item in full.iter().chain(&empty) {
            assert!(!item.icon.is_empty(), "{} has no icon", item.label);
        }
    }

    #[test]
    fn every_set_choice_has_an_icon_and_only_delete_is_dangerous() {
        for item in row_menu(3, 1).iter().chain(&open_menu(3, 1)) {
            assert!(!item.icon.is_empty(), "{} has no icon", item.label);
            assert_eq!(item.danger, item.action == "delete");
            assert!(!item.disabled);
        }
        for (filled, empty, fill, reorder) in [(2, 1, true, false), (3, 0, false, true)] {
            for menu in [row_menu(filled, empty), open_menu(filled, empty)] {
                let can = |action| {
                    menu.iter()
                        .any(|item| item.action == action && !item.disabled)
                };
                assert_eq!((can("fill"), can("reorder")), (fill, reorder));
            }
        }
    }
}
