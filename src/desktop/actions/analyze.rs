use anyhow::{Result, ensure};
use openlib::grid_is_protected;
use serde_json::Value;

use super::{Controller, EditorField, Form, FormKind, array, shown, string};

const FIELDS: [(&str, &str); 3] = [("bpm", "BPM"), ("key", "Key"), ("grid", "Beat grid")];

/// Whether the track has a value that analysis would replace.
pub(in crate::desktop) fn has_value(track: &Value, field: &str) -> bool {
    match field {
        "bpm" => track["bpm"].as_f64().is_some_and(|bpm| bpm > 0.0),
        "key" => !string(track, "key").trim().is_empty(),
        _ => !array(&track["grid"]).is_empty(),
    }
}

/// The fields to detect: those asked for again and those the track lacks. Empty lets the
/// library fill in what is missing on its own.
pub(in crate::desktop) fn fields_for(track: &Value, again: &[String]) -> Vec<&'static str> {
    if again.is_empty() {
        return Vec::new();
    }
    FIELDS
        .into_iter()
        .map(|(field, _)| field)
        .filter(|field| again.iter().any(|name| name == field) || !has_value(track, field))
        .collect()
}

fn note(tracks: &[&Value], field: &str) -> String {
    if let [track] = tracks {
        return if !has_value(track, field) {
            "None yet".into()
        } else {
            match field {
                "bpm" => format!("Now {}", shown(&track["bpm"])),
                "key" => format!("Now {}", string(track, "key")),
                _ if grid_is_protected(&track["grid"]) => "Set by you".into(),
                _ => "Detected".into(),
            }
        };
    }
    match tracks.iter().filter(|track| has_value(track, field)).count() {
        0 => "None have one".into(),
        count if count == tracks.len() => "All have one".into(),
        count => format!("{count} of {} have one", tracks.len()),
    }
}

impl Controller {
    /// Analyzes at once when there is nothing to replace, and asks otherwise.
    pub(in crate::desktop) fn ask_analysis(&self, ids: Vec<String>) -> Result<()> {
        ensure!(!ids.is_empty(), "Select tracks first.");
        let form = {
            let state = self.state().borrow();
            let tracks: Vec<&Value> = ids.iter().filter_map(|id| state.catalog.track(id)).collect();
            let replaceable = tracks
                .iter()
                .any(|track| FIELDS.iter().any(|(field, _)| has_value(track, field)));
            replaceable.then(|| {
                let mut description =
                    "Missing values and waveforms are filled in. Switch on what to analyze again."
                        .to_owned();
                if tracks
                    .iter()
                    .any(|track| has_value(track, "grid") && grid_is_protected(&track["grid"]))
                {
                    description += " Beat grids you set yourself are kept.";
                }
                let title = match tracks.len() {
                    1 => "Analyze track".to_owned(),
                    count => format!("Analyze {count} tracks"),
                };
                let mut form = Form::new(
                    FormKind::Analyze(ids.clone()),
                    &title,
                    &description,
                    "Analyze",
                );
                form.fields = FIELDS
                    .into_iter()
                    .map(|(field, label)| EditorField {
                        label: label.into(),
                        placeholder: note(&tracks, field).into(),
                        toggle: true,
                        ..Default::default()
                    })
                    .collect();
                form
            })
        };
        match form {
            Some(form) => self.show_form(form),
            None => self.analyze_selection(ids, Vec::new()),
        }
        Ok(())
    }

    pub(super) fn submit_analysis(&self, form: &Form, ids: &[String]) {
        let again = FIELDS
            .into_iter()
            .enumerate()
            .filter(|&(index, _)| form.value(index) == "true")
            .map(|(_, (field, _))| field.to_owned())
            .collect();
        self.analyze_selection(ids.to_vec(), again);
    }

    /// `again` lists the fields to replace. Whatever is missing is filled in as well.
    pub(in crate::desktop) fn analyze_selection(&self, ids: Vec<String>, again: Vec<String>) {
        self.dismiss_form();
        self.run_analysis(ids, again, false);
    }

    pub(in crate::desktop) fn analyze_missing_keys(&self, ids: Vec<String>) {
        self.dismiss_form();
        self.run_analysis(ids, Vec::new(), true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn analysis_replaces_what_was_asked_and_fills_what_is_missing() {
        let full = json!({"bpm": 124.0, "key": "8A", "grid": [{"time": 0.0}]});
        let bare = json!({"bpm": 0, "key": " ", "grid": []});
        let key = ["key".to_owned()];
        assert!(fields_for(&full, &[]).is_empty() && fields_for(&bare, &[]).is_empty());
        assert_eq!(fields_for(&full, &key), ["key"]);
        assert_eq!(fields_for(&bare, &key), ["bpm", "key", "grid"]);
        assert_eq!(
            fields_for(&json!({"bpm": 124.0, "grid": []}), &["bpm".to_owned()]),
            ["bpm", "key", "grid"]
        );
        assert_eq!(note(&[&full, &bare], "bpm"), "1 of 2 have one");
        assert_eq!(note(&[&full], "key"), "Now 8A");
    }
}
