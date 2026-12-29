use std::collections::HashSet;

use anyhow::{Context, Result, ensure};
use serde_json::{Map, Value, json};
use slint::ComponentHandle;

use super::{
    energy::Change,
    Controller, EditorField, Form, FormKind, Workspace, array, choice_field, fold,
    metadata_change, shown, options, string, text_field,
};
use crate::desktop::{TagOption, tags};

const TEXT_FIELDS: &[(&str, &str)] = &[
    ("title", "Title"),
    ("bpm", "BPM"),
    ("key", "Musical key"),
    ("artist", "Artist"),
    ("album", "Album"),
    ("genre", "Genre"),
    ("comment", "Comment"),
];

/// One tag in a form for several tracks: how it was, and how it should be.
#[derive(Clone)]
pub(super) struct TagSwitch {
    name: String,
    before: i32,
    state: i32,
}

#[derive(Clone)]
pub(super) struct BulkEdit {
    targets: Vec<String>,
    fields: Vec<&'static str>,
}

impl Controller {
    pub(super) fn bulk_form(&self, targets: Vec<String>, tags_only: bool) -> Result<()> {
        ensure!(!targets.is_empty(), "Select tracks first.");
        let state = self.state().borrow();
        let fields = if tags_only {
            &[][..]
        } else if targets.len() == 1 {
            TEXT_FIELDS
        } else {
            &TEXT_FIELDS[3..]
        };
        let mut inputs = Vec::new();
        for &(name, label) in fields {
            let mut values = targets
                .iter()
                .filter_map(|id| state.catalog.track(id))
                .map(|track| shown(&track[name]));
            let first = values.next().unwrap_or_default();
            let shared = values.all(|v| v == first);
            let placeholder = if shared && !first.is_empty() {
                first.as_str()
            } else if shared {
                "Empty"
            } else {
                "Multiple values"
            };
            inputs.push(text_field(label, "", placeholder));
            if name != "title" {
                inputs.push(EditorField {
                    label: format!("Clear {label}").into(),
                    toggle: true,
                    ..Default::default()
                });
            }
        }
        let mut keys = fields.iter().map(|(key, _)| *key).collect::<Vec<_>>();
        if !tags_only {
            keys.push("rating");
            inputs.push(choice_field(
                "Rating",
                "",
                options(&[
                    "Keep ratings",
                    "Clear rating",
                    "★ (1)",
                    "★★ (2)",
                    "★★★ (3)",
                    "★★★★ (4)",
                    "★★★★★ (5)",
                ]),
            ));
            keys.push("energyManual");
            inputs.push(super::energy::bulk_field());
        }
        let held: Vec<Vec<String>> = targets
            .iter()
            .filter_map(|id| state.catalog.track(id))
            .map(tag_names)
            .collect();
        let tags = tags::options(&state.catalog.tag_names, &held)
            .into_iter()
            .map(|option| TagSwitch {
                name: option.name.into(),
                before: option.state,
                state: option.state,
            })
            .collect();
        let description = if targets.len() == 1 {
            format!(
                "Editing “{}”. Changes apply in one undoable edit.",
                state
                    .catalog
                    .track(&targets[0])
                    .map_or("1 selected track", |t| string(t, "title"))
            )
        } else {
            format!(
                "{} selected tracks. Each change applies in one undoable edit.",
                targets.len()
            )
        };
        drop(state);
        let mut form = Form::new(
            FormKind::Bulk(BulkEdit {
                targets,
                fields: keys,
            }),
            if tags_only {
                "Tag tracks"
            } else {
                "Edit track metadata"
            },
            &description,
            "Apply changes",
        );
        form.fields = inputs;
        form.tags = Some(tags);
        self.show_form(form);
        Ok(())
    }

    pub(super) fn toggle_form_tag(&self, name: &str) {
        let mut state = self.state().borrow_mut();
        let Some(switches) = state.form.as_mut().and_then(|form| form.tags.as_mut()) else {
            return;
        };
        for name in tags::split_names(name) {
            toggle(switches, &name);
        }
        drop(state);
        let query = self
            .ui()
            .map(|ui| ui.global::<Workspace>().get_form_tag_query())
            .unwrap_or_default();
        self.show_form_tags(&query);
    }

    pub(super) fn show_form_tags(&self, query: &str) {
        let Some(ui) = self.ui() else { return };
        let state = self.state().borrow();
        let rows: Vec<TagOption> = state
            .form
            .iter()
            .filter_map(|form| form.tags.as_ref())
            .flatten()
            .map(|tag| TagOption {
                name: tag.name.as_str().into(),
                state: tag.state,
            })
            .collect();
        drop(state);
        let (found, create) = tags::search(&rows, query);
        let view = ui.global::<Workspace>();
        view.set_form_tag_total(rows.len() as i32);
        view.set_form_tag_create(create.into());
        tags::show(self.form_tags(), found);
    }

    pub(super) fn submit_bulk(&self, form: &Form, bulk: &BulkEdit) -> Result<()> {
        let mut index = 0;
        let mut fields = Map::new();
        let mut clear_energy = false;
        for &key in &bulk.fields {
            let value = form.value(index);
            index += 1;
            if key == "energyManual" {
                match super::energy::bulk_change(value) {
                    // Also takes the estimate, which is not a field of the track.
                    Some(Value::Null) => clear_energy = true,
                    Some(change) => {
                        fields.insert(key.into(), change);
                    }
                    None => {}
                }
                continue;
            }
            let clear = if key == "rating" {
                value == "Clear rating"
            } else if key == "title" {
                false
            } else {
                let clear = form.value(index) == "true";
                index += 1;
                clear
            };
            if clear || !value.is_empty() && value != "Keep ratings" {
                let normalized = if clear {
                    ""
                } else if key == "rating" {
                    match value {
                        "★ (1)" => "1",
                        "★★ (2)" => "2",
                        "★★★ (3)" => "3",
                        "★★★★ (4)" => "4",
                        "★★★★★ (5)" => "5",
                        other => other,
                    }
                } else {
                    value
                };
                fields.insert(key.into(), metadata_change(key, normalized)?);
            }
        }
        let (added, removed) = tag_changes(form.tags.as_deref().unwrap_or_default());
        if clear_energy && fields.is_empty() && added.is_empty() && removed.is_empty() {
            self.change_energy(bulk.targets.clone(), Change::Clear);
            return Ok(());
        }
        ensure!(
            !fields.is_empty() || !added.is_empty() || !removed.is_empty(),
            "Enter at least one change."
        );
        let state = self.state().borrow();
        let updates = bulk
            .targets
            .iter()
            .map(|id| {
                let track = state
                    .catalog
                    .track(id)
                    .context("A selected track no longer exists.")?;
                let mut changes = fields.clone();
                if !added.is_empty() || !removed.is_empty() {
                    let tags = changed_tags(tag_names(track), &added, &removed);
                    changes.insert("tags".into(), json!(tags));
                }
                let before = changes
                    .keys()
                    .map(|key| (key.clone(), track[key].clone()))
                    .collect::<Map<_, _>>();
                let mut update = json!({"id":id,"changes":changes,"before":before});
                if clear_energy {
                    update["energy"] = json!("clear");
                }
                Ok(update)
            })
            .collect::<Result<Vec<_>>>()?;
        drop(state);
        self.change(
            "updateTrackChanges",
            json!({"updates":updates}),
            "Track metadata saved",
        );
        Ok(())
    }
}

fn tag_names(track: &Value) -> Vec<String> {
    array(&track["tags"])
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

/// A tag on some of the tracks goes to all of them, to none, and back to how it was.
fn toggle(switches: &mut Vec<TagSwitch>, name: &str) {
    let key = fold(name);
    if let Some(tag) = switches.iter_mut().find(|tag| fold(&tag.name) == key) {
        tag.state = match (tag.state, tag.before) {
            (tags::ON, _) => tags::OFF,
            (tags::OFF, tags::SOME) => tags::SOME,
            _ => tags::ON,
        };
        return;
    }
    let place = switches.partition_point(|tag| fold(&tag.name) < key);
    switches.insert(
        place,
        TagSwitch {
            name: name.into(),
            before: tags::OFF,
            state: tags::ON,
        },
    );
}

/// The tags to add everywhere and the folded names to remove. Untouched tags are in neither.
fn tag_changes(switches: &[TagSwitch]) -> (Vec<String>, HashSet<String>) {
    let changed = |state| {
        switches
            .iter()
            .filter(move |tag| tag.state == state && tag.before != state)
    };
    (
        changed(tags::ON).map(|tag| tag.name.clone()).collect(),
        changed(tags::OFF).map(|tag| fold(&tag.name)).collect(),
    )
}

fn changed_tags(held: Vec<String>, added: &[String], removed: &HashSet<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    held.into_iter()
        .filter(|tag| !removed.contains(&fold(tag)))
        .chain(added.iter().cloned())
        .filter(|tag| seen.insert(fold(tag)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_switched_tags_change_and_mixed_ones_go_through_three_states() {
        let mut switches: Vec<TagSwitch> = [
            ("Disco", tags::ON),
            ("Rap", tags::SOME),
            ("Summer", tags::SOME),
            ("Vixa", tags::OFF),
        ]
        .map(|(name, state)| TagSwitch { name: name.into(), before: state, state })
        .into();
        assert_eq!(tag_changes(&switches), (vec![], HashSet::new()));

        let mut states = Vec::new();
        for _ in 0..3 {
            toggle(&mut switches, "rap");
            states.push(switches[1].state);
        }
        assert_eq!(states, [tags::ON, tags::OFF, tags::SOME]);
        assert_eq!(tag_changes(&switches), (vec![], HashSet::new()));

        toggle(&mut switches, "Disco");
        toggle(&mut switches, "Rap");
        toggle(&mut switches, "Emotional");
        assert_eq!(switches[1].name, "Emotional");
        let (added, removed) = tag_changes(&switches);
        assert_eq!(added, ["Emotional", "Rap"]);
        assert_eq!(removed, HashSet::from(["disco".to_owned()]));
        assert_eq!(
            changed_tags(vec!["Disco".into(), "Summer".into(), "Rap".into()], &added, &removed),
            ["Summer", "Rap", "Emotional"]
        );
    }
}
