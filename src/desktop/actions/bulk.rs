use std::collections::HashSet;

use anyhow::{Context, Result, ensure};
use serde_json::{Map, Value, json};

use super::{
    Controller, EditorField, Form, FormKind, array, choice_field, fold, metadata_change, options,
    string, text_field,
};

const TEXT_FIELDS: &[(&str, &str)] = &[
    ("title", "Title"),
    ("bpm", "BPM"),
    ("key", "Musical key"),
    ("artist", "Artist"),
    ("album", "Album"),
    ("genre", "Genre"),
    ("comment", "Comment"),
];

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
                .map(|track| string(track, name));
            let first = values.next().unwrap_or("");
            let shared = values.all(|v| v == first);
            let placeholder = if shared && !first.is_empty() {
                first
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
        }
        inputs.extend([
            text_field("Add tags", "", "Separate tags with commas"),
            text_field("Remove tags", "", "Separate tags with commas"),
        ]);
        let existing = state.catalog.tag_names.clone();
        let has_tags = !existing.is_empty();
        if has_tags {
            inputs.push(choice_field(
                "Existing tag",
                "",
                std::iter::once("Choose a tag".into())
                    .chain(existing)
                    .collect(),
            ));
        }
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
        if has_tags {
            form.actions = options(&["Add existing tag", "Remove existing tag"]);
        }
        self.show_form(form);
        Ok(())
    }

    pub(super) fn bulk_tag_choice(&self, mut form: Form, index: usize) -> Result<()> {
        let picker = form
            .fields
            .len()
            .checked_sub(1)
            .context("Choose an existing tag.")?;
        let tagged = form.value(picker).to_owned();
        ensure!(
            !tagged.is_empty() && form.fields[picker].option_index > 0,
            "Choose an existing tag."
        );
        let target = picker - if index == 0 { 2 } else { 1 };
        let other = picker - if index == 0 { 1 } else { 2 };
        let key = fold(&tagged);
        let mut names = tag_list(form.value(target));
        if !names.iter().any(|name| fold(name) == key) {
            names.push(&tagged);
        }
        form.fields[target].value = names.join(", ").into();
        let remaining = tag_list(form.value(other))
            .into_iter()
            .filter(|name| fold(name) != key)
            .collect::<Vec<_>>()
            .join(", ");
        form.fields[other].value = remaining.into();
        self.show_form(form);
        Ok(())
    }

    pub(super) fn submit_bulk(&self, form: &Form, bulk: &BulkEdit) -> Result<()> {
        let mut index = 0;
        let mut fields = Map::new();
        for &key in &bulk.fields {
            let value = form.value(index);
            index += 1;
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
        let added = tag_list(form.value(index));
        let removed = tag_list(form.value(index + 1))
            .into_iter()
            .map(fold)
            .collect::<HashSet<_>>();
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
                    let mut seen = HashSet::new();
                    let tags = array(&track["tags"])
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|tag| !removed.contains(&fold(tag)))
                        .chain(added.iter().copied())
                        .filter(|tag| seen.insert(fold(tag)))
                        .collect::<Vec<_>>();
                    changes.insert("tags".into(), json!(tags));
                }
                let before = changes
                    .keys()
                    .map(|key| (key.clone(), track[key].clone()))
                    .collect::<Map<_, _>>();
                Ok(json!({"id":id,"changes":changes,"before":before}))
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

fn tag_list(value: &str) -> Vec<&str> {
    value
        .split(',')
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .collect()
}
