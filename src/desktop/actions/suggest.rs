//! The menu and the forms for presets of the Matches tab, which is in `desktop/suggest.rs`.

use anyhow::{Result, ensure};
use serde_json::{Value, json};

use super::{
    Controller, Form, FormKind, MenuOption,
    menus::{MenuTarget, item, section},
    string, text_field,
};

/// What a preset's form does.
#[derive(Clone)]
pub(super) enum PresetForm {
    Save,
    Rename(String),
    Delete(String),
}

const USE: &str = "preset:";

fn preset_menu(presets: &[Value], used: Option<&str>, options: &Value) -> Vec<MenuOption> {
    let mut items: Vec<_> = presets
        .iter()
        .map(|preset| {
            let on = used == Some(string(preset, "id"));
            MenuOption {
                checkable: true,
                checked: on,
                icon: if on { "check" } else { "" }.into(),
                ..item(
                    string(preset, "name"),
                    &format!("{USE}{}", string(preset, "id")),
                )
            }
        })
        .collect();
    let used = presets
        .iter()
        .find(|preset| used == Some(string(preset, "id")));
    let mut actions = Vec::new();
    if let Some(preset) = used.filter(|preset| preset["options"] != *options) {
        let label = format!("Save changes to “{}”", string(preset, "name"));
        actions.push(item(&label, "preset-update"));
    }
    actions.push(item("Save as…", "preset-save"));
    if used.is_some() {
        actions.push(item("Rename…", "preset-rename"));
        actions.push(MenuOption {
            danger: true,
            ..item("Delete…", "preset-delete")
        });
    }
    if !items.is_empty() {
        actions[0] = section(actions[0].clone());
    }
    items.extend(actions);
    items
}

impl Controller {
    pub(in crate::desktop) fn preset_menu(&self) {
        if let Some((presets, used, options)) = self.suggest_presets() {
            let items = preset_menu(&presets, used.as_deref(), &options);
            self.show_menu("Presets", (items, Vec::new()), MenuTarget::Presets, None);
        }
    }

    pub(super) fn preset_command(&self, action: &str) {
        if let Some(id) = action.strip_prefix(USE) {
            return self.use_preset(id);
        }
        let Some((presets, used, options)) = self.suggest_presets() else {
            return;
        };
        let used = presets.iter().find(|preset| preset["id"] == json!(used));
        let form = |kind, title: &str, description: &str, submit: &str| {
            Form::new(FormKind::Preset(kind), title, description, submit)
        };
        let mut form = match (action, used) {
            ("preset-save", _) => form(
                PresetForm::Save,
                "Save preset",
                "Keeps the rules and preferences as they are now, to use for any track or slot.",
                "Save",
            ),
            ("preset-update", Some(preset)) => {
                let payload = json!({
                    "id": preset["id"], "name": preset["name"], "options": options,
                });
                self.change_presets("saveSuggestPreset", payload, |this, result| {
                    if let Err(error) = result {
                        this.notice(&format!("{error:#}"), true);
                    }
                });
                return;
            }
            ("preset-rename", Some(preset)) => form(
                PresetForm::Rename(string(preset, "id").into()),
                "Rename preset",
                "",
                "Rename",
            ),
            ("preset-delete", Some(preset)) => form(
                PresetForm::Delete(string(preset, "id").into()),
                "Delete preset?",
                &format!(
                    "“{}” will be removed. The rules stay as they are now.",
                    string(preset, "name")
                ),
                "Delete preset",
            ),
            _ => return,
        };
        match action {
            "preset-delete" => form.danger = true,
            _ => {
                let name = used.filter(|_| action == "preset-rename");
                let name = name.map_or("", |preset| string(preset, "name"));
                form.fields = vec![text_field("Name", name, "Such as Warm-up")];
            }
        }
        self.show_form(form);
    }

    pub(super) fn submit_preset(&self, form: &Form, kind: &PresetForm) -> Result<()> {
        let name = form.value(0);
        ensure!(
            matches!(kind, PresetForm::Delete(_)) || !name.is_empty(),
            "Enter a preset name."
        );
        let (action, payload) = match kind {
            PresetForm::Save => {
                let options = self.suggest_presets().map(|(_, _, options)| options);
                let payload = json!({"name": name, "options": options});
                ("saveSuggestPreset", payload)
            }
            PresetForm::Rename(id) => ("renameSuggestPreset", json!({"id": id, "name": name})),
            PresetForm::Delete(id) => ("deleteSuggestPreset", json!({"id": id})),
        };
        self.change_presets(action, payload, |this, result| match result {
            Ok(()) => this.dismiss_form(),
            Err(error) => this.form_error(&format!("{error:#}")),
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_marks_the_preset_in_use() {
        let presets = [
            json!({"id": "a", "name": "Peak", "options": {"bpm": 3}}),
            json!({"id": "b", "name": "Warm-up", "options": {"bpm": 6}}),
        ];
        let menu = |used, bpm| {
            preset_menu(&presets, used, &json!({"bpm": bpm}))
                .into_iter()
                .map(|item| (item.label.to_string(), item.checked, item.section))
                .collect::<Vec<_>>()
        };
        let plain = |label: &str| (label.to_owned(), false, false);
        assert_eq!(
            menu(Some("b"), 6),
            [
                plain("Peak"),
                ("Warm-up".to_owned(), true, false),
                ("Save as…".to_owned(), false, true),
                plain("Rename…"),
                plain("Delete…"),
            ]
        );
        assert_eq!(menu(Some("b"), 7)[2].0, "Save changes to “Warm-up”");
        assert_eq!(menu(None, 7).len(), 3);
        assert_eq!(preset_menu(&[], None, &json!({})).len(), 1);
    }
}
