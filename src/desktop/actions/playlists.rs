use std::collections::HashSet;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use slint::Model;

use super::{
    Controller, EditorField, Filters, Form, FormKind, OwnVibe, array, choice_field, fold, manual,
    number, options, shown, string, text_field, vibe_words,
};

impl Controller {
    pub(super) fn playlist_form(
        &self,
        command: &str,
        current: Option<&Value>,
        ids: Option<&[String]>,
    ) {
        let state = self.state().borrow();
        // Smart rules cannot say "this track, or these keys at these tempos", and
        // leaving the filter out would save a different list without saying so.
        if command == "smart-from-filter" && state.filters.mix.is_some() {
            drop(state);
            self.notice(
                "Smart playlists can’t express the “Mixes with” filter. Turn it off first, or add the tracks to a regular playlist.",
                true,
            );
            return;
        }
        let old = if command == "edit-playlist" {
            current.cloned()
        } else {
            None
        };
        let empty = Value::Null;
        let item = old.as_ref().unwrap_or(&empty);
        let mut rules = array(&item["smartRules"]).to_vec();
        if command == "smart-from-filter" {
            rules = rules_from_filters(&state.filters, &state.query, &state.view);
        }
        let kind = if item["isFolder"] == true {
            "Folder"
        } else if rules.is_empty() && command != "smart-from-filter" {
            "Manual playlist"
        } else {
            "Smart playlist"
        };
        let folders: Vec<_> = state
            .catalog
            .playlists
            .iter()
            .filter(|folder| folder["isFolder"] == true && folder["id"] != item["id"])
            .map(|folder| playlist_label(&state.catalog.playlists, folder))
            .collect();
        let parent = item["parentId"].as_str().or_else(|| {
            if old.is_none() {
                current
                    .filter(|p| p["isFolder"] == true)
                    .and_then(|p| p["id"].as_str())
            } else {
                None
            }
        });
        let parent = parent
            .and_then(|id| state.catalog.playlist(id))
            .map(|folder| playlist_label(&state.catalog.playlists, folder))
            .unwrap_or_else(|| "Top level".into());
        let mut form = Form::new(
            FormKind::Playlist(old.clone(), ids.map(<[_]>::to_vec)),
            if old.is_some() {
                "Edit playlist"
            } else {
                "New playlist"
            },
            &match ids {
                Some([_]) => "A manual playlist starts with this track.".to_owned(),
                Some(ids) => format!("A manual playlist starts with these {} tracks.", ids.len()),
                None => String::new(),
            },
            if old.is_some() {
                "Save playlist"
            } else {
                "Create playlist"
            },
        );
        form.fields = vec![
            text_field("Name", string(item, "name"), "Playlist name"),
            choice_field(
                "Type",
                kind,
                options(&["Manual playlist", "Smart playlist", "Folder"]),
            ),
            choice_field(
                "Folder",
                &parent,
                std::iter::once("Top level".into()).chain(folders).collect(),
            ),
            choice_field(
                "Favorite",
                if item["favorite"] == true {
                    "Yes"
                } else {
                    "No"
                },
                options(&["No", "Yes"]),
            ),
            choice_field(
                "Smart playlist match",
                if item["match"] == "any" {
                    "Any rule"
                } else {
                    "All rules"
                },
                options(&["All rules", "Any rule"]),
            ),
        ];
        for rule in rules {
            append_rule(&mut form, &rule, &state.catalog.vibes);
        }
        form.actions = options(&["Add smart rule", "Remove last rule"]);
        drop(state);
        self.show_form(form);
    }

    pub(in super::super) fn add_to_playlist_form(&self, ids: &[String]) -> Result<()> {
        ensure!(!ids.is_empty(), "Select tracks first.");
        let playlists = self.playlist_choices(true);
        if playlists.is_empty() {
            self.playlist_form("new-playlist", None, Some(ids));
            return Ok(());
        }
        let mut form = Form::new(
            FormKind::AddTo(playlists.clone(), ids.to_vec()),
            "Add to playlist",
            &format!("{} selected tracks", ids.len()),
            "Add tracks",
        );
        form.fields.push(choice_field(
            "Playlist",
            "",
            playlists.into_iter().map(|(label, _)| label).collect(),
        ));
        self.show_form(form);
        Ok(())
    }

    fn playlist_choices(&self, manual_only: bool) -> Vec<(String, String)> {
        let state = self.state().borrow();
        state
            .catalog
            .playlists
            .iter()
            .filter(|item| item["isFolder"] != true && (!manual_only || manual(item)))
            .map(|item| {
                (
                    playlist_label(&state.catalog.playlists, item),
                    string(item, "id").to_owned(),
                )
            })
            .collect()
    }

    pub(super) fn compare_form(&self, selected: Option<&Value>) -> Result<()> {
        let choices = self.playlist_choices(false);
        ensure!(
            choices.len() >= 2,
            "Create at least two playlists to compare."
        );
        let names = choices
            .iter()
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>();
        let first = selected
            .and_then(|list| choices.iter().find(|(_, id)| list["id"] == id.as_str()))
            .map_or(names[0].as_str(), |(name, _)| name.as_str())
            .to_owned();
        let second = names
            .iter()
            .find(|name| name.as_str() != first)
            .map_or("", String::as_str);
        let mut form = Form::new(
            FormKind::Compare(choices),
            "Compare or merge playlists",
            "Create a playlist from the tracks the two lists share or from the tracks unique to either list.",
            "Create playlist",
        );
        form.fields
            .push(choice_field("First playlist", &first, names.clone()));
        form.fields
            .push(choice_field("Second playlist", second, names.clone()));
        form.fields.push(choice_field(
            "Include tracks",
            "",
            options(&[
                "All tracks",
                "In both playlists",
                "Only in the first",
                "Only in the second",
            ]),
        ));
        form.fields.push(text_field(
            "New playlist name",
            &format!("{first} selection"),
            "Playlist name",
        ));
        self.show_form(form);
        Ok(())
    }

    pub(super) fn submit_comparison(
        &self,
        form: &Form,
        choices: &[(String, String)],
    ) -> Result<()> {
        ensure!(
            form.value(0) != form.value(1),
            "Choose two different playlists."
        );
        ensure!(!form.value(3).is_empty(), "Enter a playlist name.");
        let state = self.state().borrow();
        let find = |index| {
            choices
                .iter()
                .find(|(name, _)| name == form.value(index))
                .and_then(|(_, id)| state.catalog.playlist(id))
                .context("Playlist no longer exists.")
        };
        let first = find(0)?;
        let second = find(1)?;
        let first_ids = ids_from_playlist(first);
        let second_ids = ids_from_playlist(second);
        let first_set = first_ids.iter().copied().collect::<HashSet<_>>();
        let second_set = second_ids.iter().copied().collect::<HashSet<_>>();
        let ids = match form.value(2) {
            "In both playlists" => first_ids
                .into_iter()
                .filter(|id| second_set.contains(id))
                .collect::<Vec<_>>(),
            "Only in the first" => first_ids
                .into_iter()
                .filter(|id| !second_set.contains(id))
                .collect(),
            "Only in the second" => second_ids
                .into_iter()
                .filter(|id| !first_set.contains(id))
                .collect(),
            _ => first_ids
                .into_iter()
                .chain(second_ids.into_iter().filter(|id| !first_set.contains(id)))
                .collect(),
        };
        let payload = json!({"name":form.value(3),"trackIds":ids,"parentId":first["parentId"]});
        drop(state);
        self.create_playback_or_comparison(payload, false, "Playlist created");
        Ok(())
    }

    pub(super) fn stored_playlist_order(
        &self,
        playlist: Option<Value>,
        command: &str,
    ) -> Result<()> {
        let playlist = playlist
            .filter(manual)
            .context("Choose a manual playlist.")?;
        ensure!(
            array(&playlist["trackIds"]).len() > 1,
            "This playlist needs at least two tracks."
        );
        if command == "sort-playlist" {
            let mut form = Form::new(
                FormKind::PlaylistOrder(playlist),
                "Sort playlist tracks",
                "This updates the saved order for the entire playlist.",
                "Replace order",
            );
            form.fields = vec![
                choice_field(
                    "Sort by",
                    "",
                    options(&[
                        "Title",
                        "Artist",
                        "Album",
                        "Genre",
                        "BPM",
                        "Musical key",
                        "Duration",
                        "Rating",
                    ]),
                ),
                choice_field("Direction", "", options(&["Ascending", "Descending"])),
            ];
            self.show_form(form);
        } else {
            let (order, title, description, submit) = if command == "save-order" {
                let state = self.state().borrow();
                ensure!(!state.sort.is_empty(), "Sort the table by a column first.");
                let (field, descending) = (state.sort.clone(), state.descending);
                drop(state);
                (
                    self.sorted_playlist_ids(&playlist, &field, descending),
                    "Save current column order",
                    "Apply the current sort to every track, including any hidden by filters.",
                    "Replace order",
                )
            } else {
                let mut ids = ids_from_playlist(&playlist)
                    .into_iter()
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                let mut random = vec![0_u8; ids.len().saturating_sub(1) * 8];
                getrandom::fill(&mut random)
                    .map_err(|error| anyhow::anyhow!("Could not shuffle playlist. {error}"))?;
                for (i, bytes) in (1..ids.len()).rev().zip(random.chunks_exact(8)) {
                    let chosen = u64::from_ne_bytes(bytes.try_into().expect("eight random bytes"))
                        % (i as u64 + 1);
                    ids.swap(i, chosen as usize);
                }
                (
                    ids,
                    "Shuffle playlist tracks",
                    "Replace the saved order with a new random order.",
                    "Shuffle tracks",
                )
            };
            self.show_form(Form::new(
                FormKind::PlaylistOrderReady { playlist, order },
                title,
                description,
                submit,
            ));
        }
        Ok(())
    }

    pub(super) fn apply_playlist_sort(&self, playlist: &Value, label: &str, descending: bool) {
        let field = match label {
            "Musical key" => "key".into(),
            _ => label.to_ascii_lowercase(),
        };
        let ids = self.sorted_playlist_ids(playlist, &field, descending);
        self.write_playlist_order(playlist, ids);
    }

    pub(super) fn write_playlist_order(&self, playlist: &Value, order: Vec<String>) {
        let this = self.clone();
        let payload =
            json!({"id":playlist["id"], "expectedOrder":playlist["trackIds"], "trackIds":order});
        self.run_action(
            "updateRegularPlaylist",
            payload,
            move |result| match result {
                Ok(_) => {
                    let mut state = this.state().borrow_mut();
                    state.sort.clear();
                    state.descending = false;
                    drop(state);
                    this.dismiss_form();
                    this.notice("Playlist order saved", false);
                    this.refresh();
                }
                Err(error) => this.form_error(&format!("{error:#}")),
            },
        );
    }

    pub(super) fn playback_playlist(&self, session: bool) -> Result<()> {
        let mut state = self.state().borrow_mut();
        if session && state.session.is_none() {
            state.session = Some(Vec::new());
            drop(state);
            self.publish_session();
            self.notice(
                "Set session started. Tracks you play are added in first-play order.",
                false,
            );
            return Ok(());
        }
        let ids = if session {
            state.session.clone().unwrap_or_default()
        } else {
            state
                .catalog
                .history
                .iter()
                .map(|row| string(row, "id").into())
                .collect::<Vec<_>>()
        };
        let ids = ids
            .into_iter()
            .filter(|id| state.catalog.track(id).is_some())
            .collect::<Vec<_>>();
        drop(state);
        ensure!(
            session || !ids.is_empty(),
            "Play a track before saving playback history."
        );
        let description = format!(
            "{} tracks in {} order.",
            ids.len(),
            if session {
                "first-play"
            } else {
                "most-recently-played"
            }
        );
        let name = format!(
            "{} · {}",
            if session { "Set" } else { "Previews" },
            chrono::Local::now().format("%b %e, %Y")
        );
        let mut form = Form::new(
            FormKind::SavePlayback { ids, session },
            if session {
                "Save set session"
            } else {
                "Save previews to playlist"
            },
            &description,
            "Create playlist",
        );
        form.fields
            .push(text_field("Playlist name", &name, "Playlist name"));
        if session {
            form.actions.push("End without saving".into());
        }
        self.show_form(form);
        Ok(())
    }

    pub(super) fn submit_playback_list(
        &self,
        name: &str,
        ids: Vec<String>,
        session: bool,
    ) -> Result<()> {
        ensure!(!name.is_empty(), "Enter a playlist name.");
        ensure!(!ids.is_empty(), "Play a track to add it to this session.");
        self.create_playback_or_comparison(
            json!({"name":name, "trackIds":ids}),
            session,
            if session {
                "Set session saved"
            } else {
                "Playback history saved"
            },
        );
        Ok(())
    }

    fn create_playback_or_comparison(&self, payload: Value, session: bool, success: &'static str) {
        let this = self.clone();
        self.run_action("createPlaylist", payload, move |result| match result {
            Ok(playlist) => {
                if session {
                    this.state().borrow_mut().session = None;
                    this.publish_session();
                }
                this.dismiss_form();
                this.navigate(&format!("playlist:{}", string(&playlist, "id")));
                this.notice(success, false);
                this.refresh();
            }
            Err(error) => this.form_error(&format!("{error:#}")),
        });
    }

    pub(super) fn reorder(&self, playlist: Option<Value>, ids: &[String], up: bool) -> Result<()> {
        ensure!(!ids.is_empty(), "Select tracks first.");
        let list = playlist
            .filter(manual)
            .context("Choose a manual playlist.")?;
        let state = self.state().borrow();
        ensure!(
            state.sort.is_empty()
                && state.query.is_empty()
                && state.visible.len() == array(&list["trackIds"]).len(),
            "Clear sorting and filters to change playlist order."
        );
        drop(state);
        let mut order = array(&list["trackIds"]).to_vec();
        if up {
            for i in 1..order.len() {
                if in_selection(&order[i], ids) && !in_selection(&order[i - 1], ids) {
                    order.swap(i, i - 1);
                }
            }
        } else {
            for i in (0..order.len().saturating_sub(1)).rev() {
                if in_selection(&order[i], ids) && !in_selection(&order[i + 1], ids) {
                    order.swap(i, i + 1);
                }
            }
        }
        self.change(
            "updateRegularPlaylist",
            json!({"id":list["id"], "trackIds":order, "expectedOrder":list["trackIds"]}),
            "Playlist order saved",
        );
        Ok(())
    }

    pub(super) fn save_playlist(
        &self,
        form: &Form,
        old: Option<&Value>,
        ids: Option<&[String]>,
    ) -> Result<()> {
        ensure!(!form.value(0).is_empty(), "Enter a playlist name.");
        let state = self.state().borrow();
        let kind = form.value(1);
        let parent = state.catalog.playlists.iter().find(|folder| {
            folder["isFolder"] == true
                && playlist_label(&state.catalog.playlists, folder) == form.value(2)
        });
        let rules = (5..form.fields.len())
            .step_by(3)
            .map(|index| parse_rule(form, index, &state.catalog.vibes))
            .collect::<Result<Vec<_>>>();
        let rules = if kind == "Smart playlist" {
            let rules = rules?;
            ensure!(!rules.is_empty(), "Add a smart rule.");
            json!(rules)
        } else {
            Value::Null
        };
        let is_folder = kind == "Folder";
        let mut payload = json!({
            "name":form.value(0), "parentId": parent.map(|folder| &folder["id"]), "isFolder":is_folder,
            "favorite":form.value(3) == "Yes", "match": if form.value(4) == "Any rule" {"any"} else {"all"},
            "smartRules":rules,
        });
        if let Some(old) = old {
            payload["id"] = old["id"].clone();
            if is_folder || (kind == "Smart playlist" && old["smartRules"].is_null()) {
                payload["trackIds"] = json!([]);
            }
            if kind == "Manual playlist" && old["smartRules"].is_array() {
                payload["trackIds"] = old["trackIds"].clone();
            }
        } else if kind == "Manual playlist" {
            payload["trackIds"] = match ids {
                Some(ids) => json!(ids),
                None => json!(state.selected_ids()),
            };
        }
        drop(state);
        let this = self.clone();
        self.run_action(
            if old.is_some() {
                "updatePlaylist"
            } else {
                "createPlaylist"
            },
            payload,
            move |result| match result {
                Ok(value) => {
                    let id = string(&value, "id").to_owned();
                    this.dismiss_form();
                    if !id.is_empty() {
                        this.navigate(&format!("playlist:{id}"));
                    }
                    this.notice("Playlist saved", false);
                    this.refresh();
                }
                Err(error) => this.form_error(&format!("{error:#}")),
            },
        );
        Ok(())
    }
}

pub(super) fn ids_from_playlist(playlist: &Value) -> Vec<&str> {
    array(&playlist["trackIds"])
        .iter()
        .filter_map(Value::as_str)
        .collect()
}

fn in_selection(value: &Value, ids: &[String]) -> bool {
    value
        .as_str()
        .is_some_and(|id| ids.iter().any(|selected| selected == id))
}

fn playlist_label(playlists: &[Value], playlist: &Value) -> String {
    let mut parts = vec![string(playlist, "name")];
    let mut parent = string(playlist, "parentId");
    for _ in 0..64 {
        let Some(folder) = playlists.iter().find(|item| item["id"] == parent) else {
            break;
        };
        parts.push(string(folder, "name"));
        parent = string(folder, "parentId");
    }
    parts.reverse();
    let label = parts.join(" / ");
    if playlists.iter().any(|other| {
        other["id"] != playlist["id"]
            && other["parentId"] == playlist["parentId"]
            && fold(string(other, "name")) == fold(string(playlist, "name"))
    }) {
        let id = string(playlist, "id");
        format!("{label} ({})", id.chars().take(6).collect::<String>())
    } else {
        label
    }
}

const RULE_FIELDS: &[(&str, &str)] = &[
    ("Title", "title"),
    ("Artist", "artist"),
    ("Album", "album"),
    ("Genre", "genre"),
    ("Tags", "tags"),
    ("Musical key", "key"),
    ("BPM", "bpm"),
    ("Rating", "rating"),
    ("Energy", "energyLevel"),
    ("Vibe", "vibes"),
    ("Track search", "trackSearch"),
    ("Preparation", "prepStatus"),
    ("Collection", "collection"),
];

const RULE_OPERATORS: &[(&str, &str)] = &[
    ("Contains", "contains"),
    ("Equals", "is"),
    ("Exactly matches", "exact"),
    ("Does not equal", "isNot"),
    ("Starts with", "startsWith"),
    ("Ends with", "endsWith"),
    ("Less than", "lt"),
    ("At most", "lte"),
    ("Greater than", "gt"),
    ("At least", "gte"),
    ("Between", "between"),
    ("Is empty", "empty"),
    ("Has a value", "notEmpty"),
];

/// A track has a vibe or it does not.
const VIBE_OPERATORS: &[(&str, &str)] = &[
    ("Is", "is"),
    ("Is not", "isNot"),
    ("Is empty", "empty"),
    ("Has a value", "notEmpty"),
];

fn operators_of(field: &str) -> &'static [(&'static str, &'static str)] {
    if field == "Vibe" { VIBE_OPERATORS } else { RULE_OPERATORS }
}

/// Energy is compared as a number only.
fn operators(field: &str) -> Vec<String> {
    if field == "Vibe" {
        return VIBE_OPERATORS.iter().map(|(name, _)| (*name).to_owned()).collect();
    }
    RULE_OPERATORS
        .iter()
        .filter(|(_, id)| {
            field != "Energy"
                || !matches!(*id, "contains" | "exact" | "startsWith" | "endsWith")
        })
        .map(|(name, _)| (*name).to_owned())
        .collect()
}

/// What a rule compares with. A vibe is chosen by its name, everything else is typed.
fn value_field(field: &str, value: &str, own: &[OwnVibe]) -> EditorField {
    if field != "Vibe" {
        return text_field(
            "Value",
            value,
            "For ranges, enter two numbers separated by a comma",
        );
    }
    let mut choices = vibe_words::choices(own);
    if !value.is_empty() && !choices.iter().any(|choice| choice.0 == value) {
        choices.push((value.to_owned(), vibe_words::DELETED.to_owned()));
    }
    let chosen = choices.iter().find(|choice| choice.0 == value).unwrap_or(&choices[0]);
    let name = chosen.1.clone();
    choice_field("Value", &name, choices.into_iter().map(|choice| choice.1).collect())
}

/// After another field is chosen for a rule, offers what it can be compared with. The two fields
/// after it changed if this is true.
pub(super) fn offer_operators(form: &mut Form, index: usize, own: &[OwnVibe]) -> bool {
    let Some(chosen) = index.checked_sub(5).filter(|rule| rule % 3 == 0) else {
        return false;
    };
    let field = form.value(chosen + 5).to_owned();
    let choices = operators(&field);
    let (Some(old), Some(value)) = (form.fields.get(index + 1), form.fields.get(index + 2)) else {
        return false;
    };
    let by_name = field == "Vibe";
    if old.options.row_count() == choices.len() && by_name == (value.options.row_count() > 0) {
        return false;
    }
    let kept = choices.iter().find(|choice| old.value == **choice);
    let first = if field == "Energy" { "At least" } else { choices[0].as_str() };
    let choice = kept.map_or(first, String::as_str).to_owned();
    if by_name != (value.options.row_count() > 0) {
        form.fields[index + 2] = value_field(&field, "", own);
    }
    form.fields[index + 1] = choice_field("Operator", &choice, choices);
    true
}

pub(super) fn append_rule(form: &mut Form, rule: &Value, own: &[OwnVibe]) {
    let field = RULE_FIELDS
        .iter()
        .find(|(_, id)| rule["field"] == *id)
        .map_or("Artist", |(name, _)| *name);
    // For a vibe the library takes "contains" and "is" alike.
    let first = operators_of(field)[0].0;
    let operator = operators_of(field)
        .iter()
        .find(|(_, id)| rule["operator"] == *id)
        .map_or(first, |(name, _)| *name);
    let mut fields = RULE_FIELDS
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect::<Vec<_>>();
    let field = if RULE_FIELDS.iter().any(|(_, id)| rule["field"] == *id) {
        field
    } else {
        let id = string(rule, "field");
        if !id.is_empty() {
            fields.push(id.to_owned());
            id
        } else {
            field
        }
    };
    let value = rule["value"].as_array().map_or_else(
        || shown(&rule["value"]),
        |values| values.iter().map(shown).collect::<Vec<_>>().join(", "),
    );
    let ordinal = (form.fields.len().saturating_sub(5) / 3) + 1;
    form.fields.extend([
        choice_field(&format!("Rule {ordinal} field"), field, fields),
        choice_field(
            "Operator",
            operator,
            operators(field),
        ),
        value_field(field, &value, own),
    ]);
}

fn parse_rule(form: &Form, index: usize, own: &[OwnVibe]) -> Result<Value> {
    let field = RULE_FIELDS
        .iter()
        .find(|(name, _)| *name == form.value(index))
        .map_or(form.value(index), |(_, id)| *id);
    let operator = operators_of(form.value(index))
        .iter()
        .find(|(name, _)| *name == form.value(index + 1))
        .map_or("contains", |(_, id)| *id);
    let value = form.value(index + 2);
    let value = match operator {
        "empty" | "notEmpty" => json!(""),
        "between" => {
            let Some((low, high)) = value.split_once(',') else {
                bail!("Enter two comma-separated bounds for a range.");
            };
            let (low, high) = (
                number(low.trim(), "lower bound")?,
                number(high.trim(), "upper bound")?,
            );
            ensure!(low <= high, "Enter the lower range bound first.");
            json!([low, high])
        }
        _ if field == "vibes" => {
            let choices = vibe_words::choices(own);
            let chosen = choices.iter().find(|choice| choice.1 == value);
            json!(chosen.context("Choose a vibe for each smart rule. One of them was deleted.")?.0)
        }
        _ => {
            ensure!(!value.is_empty(), "Enter a value for each smart rule.");
            json!(value)
        }
    };
    Ok(json!({"field":field, "operator":operator, "value":value}))
}

fn rules_from_filters(filters: &Filters, query: &str, view: &str) -> Vec<Value> {
    let mut rules = Vec::new();
    if view != "library" && view != "history" && view != "last-import" {
        rules.push(json!({"field":"collection", "operator":"is", "value":view}));
    }
    if let Some(min) = filters.bpm_min {
        rules.push(json!({"field":"bpm", "operator":"gte", "value":min}));
    }
    if let Some(max) = filters.bpm_max {
        rules.push(json!({"field":"bpm", "operator":"lte", "value":max}));
    }
    if let Some(rating) = filters.rating {
        rules.push(json!({"field":"rating", "operator":"gte", "value":rating}));
    }
    if let Some(rating) = filters.rating_max {
        // In a rule 0 stars are a number. The table takes them for no rating.
        if filters.rating.is_none_or(|least| least < 1) {
            rules.push(json!({"field":"rating", "operator":"gt", "value":0}));
        }
        rules.push(json!({"field":"rating", "operator":"lte", "value":rating}));
    }
    if let Some(min) = filters.energy_min {
        rules.push(json!({"field":"energyLevel", "operator":"gte", "value":min}));
    }
    if let Some(max) = filters.energy_max {
        rules.push(json!({"field":"energyLevel", "operator":"lte", "value":max}));
    }
    if !filters.key.is_empty() {
        rules.push(json!({"field":"key", "operator":"is", "value":filters.key}));
    }
    if !filters.genre.is_empty() {
        rules.push(json!({"field":"genre", "operator":"exact", "value":filters.genre}));
    }
    for tag in filters
        .tag
        .split(',')
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
    {
        rules.push(json!({"field":"tags", "operator":"is", "value":tag}));
    }
    for vibe in &filters.vibes {
        rules.push(json!({"field":"vibes", "operator":"is", "value":vibe}));
    }
    if !filters.missing.is_empty() {
        rules.push(json!({"field":filters.missing, "operator":"empty", "value":""}));
    }
    if !query.trim().is_empty() {
        rules.push(json!({"field":"trackSearch", "operator":"contains", "value":query.trim()}));
    }
    let status = match filters.prep.as_str() {
        "Needs analysis" => "unanalyzed",
        "Has cues" => "cues",
        "No cues" => "nocues",
        _ => "",
    };
    if !status.is_empty() {
        rules.push(json!({"field":"prepStatus", "operator":"is", "value":status}));
    }
    rules
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_energy_filter_becomes_rules() {
        let filters = Filters {
            energy_min: Some(4),
            energy_max: Some(6),
            ..Default::default()
        };
        assert_eq!(
            rules_from_filters(&filters, "", "library"),
            [
                json!({"field": "energyLevel", "operator": "gte", "value": 4}),
                json!({"field": "energyLevel", "operator": "lte", "value": 6}),
            ]
        );
        let missing = Filters {
            missing: "energyLevel".into(),
            ..Default::default()
        };
        assert_eq!(
            rules_from_filters(&missing, "", "library"),
            [json!({"field": "energyLevel", "operator": "empty", "value": ""})]
        );
    }

    #[test]
    fn a_saved_filter_has_the_tracks_the_table_showed() {
        let folder = tempfile::tempdir().unwrap();
        let backend = openlib::Backend::open(&folder.path().join("catalog.sqlite")).unwrap();
        let track = |(name, rating, energy): (&str, Value, Value)| {
            let path = folder.path().join(format!("{name}.wav"));
            std::fs::write(&path, name).unwrap();
            json!({"path": path, "title": name, "rating": rating, "energyManual": energy})
        };
        let tracks: Vec<_> = [
            ("zero", json!(0), json!(2)),
            ("none", Value::Null, Value::Null),
            ("two", json!(2), json!(5)),
            ("five", json!(5), json!(10)),
        ].into_iter().map(track).collect();
        backend.run("importLibraryData", json!({"tracks": tracks})).unwrap();
        let state = |action| backend.run(action, json!({})).unwrap();
        let tracks = state("workspaceState")["tracks"].take();
        for track in array(&tracks) {
            let energy = match string(track, "title") { "zero" => 2, "two" => 5, "five" => 10, _ => continue };
            let changes = json!({"energyManual": energy});
            backend.run("updateTrack", json!({"id": track["id"], "changes": changes})).unwrap();
        }
        let tracks = state("workspaceState")["tracks"].take();
        assert!(array(&tracks).iter().any(|track| track["rating"].as_f64() == Some(0.0)));
        for (filters, count) in [
            (Filters { rating_max: Some(3), ..Default::default() }, 1),
            (Filters { rating: Some(1), rating_max: Some(3), ..Default::default() }, 1),
            (Filters { rating: Some(2), ..Default::default() }, 2),
            (Filters { energy_max: Some(5), ..Default::default() }, 2),
            (Filters { energy_min: Some(1), energy_max: Some(4), ..Default::default() }, 1),
        ] {
            let rules = rules_from_filters(&filters, "", "library");
            let made = backend.run("createPlaylist", json!({"name": "Saved", "smartRules": rules})).unwrap();
            let state = state("workspaceState");
            let list = array(&state["playlists"]).iter().find(|list| list["id"] == made["id"]).unwrap();
            let shown: Vec<_> = array(&tracks).iter().filter(|track| filters.includes(track)).map(|track| track["id"].clone()).collect();
            assert_eq!(shown.len(), count, "{rules:?}");
            assert_eq!(list["trackIds"], json!(shown), "{rules:?}");
        }
    }

    fn form() -> Form {
        let mut form = Form::new(FormKind::Report, "", "", "");
        form.fields = vec![EditorField::default(); 5];
        form
    }

    #[test]
    fn a_vibe_rule_is_chosen_by_name_and_keeps_its_id() {
        let own = [("custom:1".to_owned(), "Warehouse".to_owned())];
        for rule in [
            json!({"field": "vibes", "operator": "is", "value": "driving"}),
            json!({"field": "vibes", "operator": "isNot", "value": "custom:1"}),
            json!({"field": "vibes", "operator": "empty", "value": ""}),
        ] {
            let mut form = form();
            append_rule(&mut form, &rule, &own);
            assert_eq!(form.fields[7].options.row_count(), 15);
            assert_eq!(parse_rule(&form, 5, &own).unwrap(), rule);
        }
        let filters = Filters { vibes: vec!["custom:1".into()], ..Default::default() };
        let rules = rules_from_filters(&filters, "", "library");
        assert_eq!(rules, [json!({"field": "vibes", "operator": "is", "value": "custom:1"})]);
        // The vibe is gone: the rule says so, and cannot be saved like that.
        let mut form = form();
        append_rule(&mut form, &rules[0], &[]);
        assert_eq!(form.value(7), vibe_words::DELETED);
        assert!(parse_rule(&form, 5, &[]).is_err());
    }

    #[test]
    fn choosing_the_field_changes_what_it_is_compared_with() {
        let mut form = form();
        append_rule(&mut form, &json!({"field": "artist", "operator": "contains", "value": "Mere"}), &[]);
        let mut choose = |field: &str| {
            super::super::set_choice(&mut form.fields[5], field);
            let changed = offer_operators(&mut form, 5, &[]);
            (changed, form.value(6).to_owned(), form.value(7).to_owned())
        };
        assert_eq!(choose("Title"), (false, "Contains".into(), "Mere".into()));
        assert_eq!(choose("Vibe"), (true, "Is".into(), "Dark".into()));
        assert_eq!(choose("Energy"), (true, "At least".into(), "".into()));
        assert_eq!(choose("Vibe"), (true, "Is".into(), "Dark".into()));
        assert_eq!(choose("Genre"), (true, "Contains".into(), "".into()));
    }
}
