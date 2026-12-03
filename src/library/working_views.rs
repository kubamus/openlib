use anyhow::{Context, Result, bail, ensure};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use unicode_casefold::UnicodeCaseFold;
use unicode_normalization::UnicodeNormalization;

use super::{get_setting, set_setting, values::table_preferences};

const SETTING: &str = "workingViewsV1";
const MAX_VIEWS: usize = 100;

fn fold(text: &str) -> String {
    text.nfkc().case_fold().collect()
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Filters {
    pub bpm_min: Option<f64>,
    pub bpm_max: Option<f64>,
    pub key: String,
    pub genre: String,
    pub tag: String,
    pub rating: Option<i64>,
    pub prep: String,
    pub missing: String,
}

impl Filters {
    pub fn active(&self) -> bool {
        self.count() > 0
    }

    pub fn count(&self) -> i32 {
        i32::from(self.bpm_min.is_some())
            + i32::from(self.bpm_max.is_some())
            + i32::from(!self.key.is_empty())
            + i32::from(!self.genre.is_empty())
            + i32::from(!self.tag.is_empty())
            + i32::from(self.rating.is_some())
            + i32::from(!self.prep.is_empty())
            + i32::from(!self.missing.is_empty())
    }

    pub fn includes(&self, track: &Value) -> bool {
        let bpm = track["bpm"].as_f64();
        self.bpm_min
            .is_none_or(|min| bpm.is_some_and(|bpm| bpm >= min))
            && self
                .bpm_max
                .is_none_or(|max| bpm.is_some_and(|bpm| bpm <= max))
            && self.rating.is_none_or(|min| {
                track["rating"]
                    .as_f64()
                    .is_some_and(|rating| rating >= min as f64)
            })
            && (self.key.is_empty()
                || fold(track["key"].as_str().unwrap_or_default()) == fold(&self.key))
            && (self.genre.is_empty()
                || fold(track["genre"].as_str().unwrap_or_default()) == fold(&self.genre))
            && self
                .tag
                .split(',')
                .map(str::trim)
                .filter(|tag| !tag.is_empty())
                .all(|wanted| {
                    array(&track["tags"])
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|tag| fold(tag) == fold(wanted))
                })
            && (self.missing.is_empty() || {
                let field = &track[&self.missing];
                field.is_null()
                    || field.as_str().is_some_and(|value| value.trim().is_empty())
                    || field.as_array().is_some_and(Vec::is_empty)
            })
            && match self.prep.as_str() {
                "Needs analysis" => track["hasPeaks"] != true,
                "Has cues" => !array(&track["cues"]).is_empty(),
                "No cues" => array(&track["cues"]).is_empty(),
                _ => true,
            }
    }
}

/// A reusable view of the current collection, never a copy of its tracks.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct WorkingView {
    pub id: String,
    pub name: String,
    pub snapshot: ViewSnapshot,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct ViewSnapshot {
    pub query: String,
    pub filters: Filters,
    pub sort: String,
    pub descending: bool,
    pub table: Value,
}

impl ViewSnapshot {
    fn normalized(mut self) -> Result<Self> {
        ensure!(
            self.query.len() <= 16_384,
            "The search query is too long to save."
        );
        let filters = &self.filters;
        ensure!(
            [filters.bpm_min, filters.bpm_max]
                .into_iter()
                .flatten()
                .all(|n| n.is_finite() && n > 0.0)
                && !matches!((filters.bpm_min, filters.bpm_max), (Some(min), Some(max)) if min > max),
            "Check the saved BPM range."
        );
        ensure!(
            filters
                .rating
                .is_none_or(|rating| (1..=5).contains(&rating)),
            "The saved minimum rating must be from 1 to 5."
        );
        ensure!(
            matches!(
                filters.prep.as_str(),
                "" | "Needs analysis" | "Has cues" | "No cues"
            ),
            "The saved preparation filter is not recognized."
        );
        ensure!(
            matches!(
                filters.missing.as_str(),
                "" | "artist"
                    | "title"
                    | "genre"
                    | "bpm"
                    | "key"
                    | "rating"
                    | "tags"
                    | "comment"
                    | "album"
            ),
            "The saved missing-metadata filter is not recognized."
        );
        ensure!(
            [
                filters.key.as_str(),
                filters.genre.as_str(),
                filters.tag.as_str()
            ]
            .into_iter()
            .all(|value| value.len() <= 16_384),
            "A filter value is too long to save."
        );
        self.table = table_preferences(&self.table);
        ensure!(
            self.sort.is_empty()
                || self.sort == "title"
                || self.table["order"]
                    .as_array()
                    .is_some_and(|columns| columns.iter().any(|column| column == &self.sort)),
            "The saved sort column is not recognized."
        );
        Ok(self)
    }
}

pub(super) fn list(db: &Connection) -> Result<Vec<WorkingView>> {
    let mut views = match get_setting(db, SETTING)? {
        Some(value) => serde_json::from_value::<Vec<WorkingView>>(value)
            .context("Could not read the saved working views.")?,
        None => Vec::new(),
    };
    views.sort_by_cached_key(|view| fold(&view.name));
    Ok(views)
}

pub(super) fn edit(db: &Connection, action: &str, payload: &Value) -> Result<Value> {
    let mut views = list(db)?;
    let id = payload["id"].as_str().unwrap_or_default();
    if action == "deleteWorkingView" {
        let index = views
            .iter()
            .position(|view| view.id == id)
            .context("That saved view no longer exists.")?;
        views.remove(index);
    } else {
        let name = || -> Result<String> {
            let name = payload["name"].as_str().unwrap_or_default().trim();
            ensure!(
                !name.is_empty()
                    && name.chars().count() <= 80
                    && !name.chars().any(char::is_control),
                "Enter a view name of 1–80 characters."
            );
            ensure!(
                !views
                    .iter()
                    .any(|view| view.id != id && fold(&view.name) == fold(name)),
                "A saved view with that name already exists."
            );
            Ok(name.to_owned())
        };
        let snapshot = || -> Result<ViewSnapshot> {
            serde_json::from_value::<ViewSnapshot>(payload["snapshot"].clone())
                .context("Could not read the working view options.")?
                .normalized()
        };
        match action {
            "createWorkingView" => {
                ensure!(
                    id.is_empty(),
                    "A new working view cannot select an existing ID."
                );
                ensure!(
                    views.len() < MAX_VIEWS,
                    "Remove an existing view before saving another."
                );
                views.push(WorkingView {
                    id: uuid::Uuid::new_v4().simple().to_string(),
                    name: name()?,
                    snapshot: snapshot()?,
                });
            }
            "renameWorkingView" => {
                let name = name()?;
                views
                    .iter_mut()
                    .find(|view| view.id == id)
                    .context("That saved view no longer exists.")?
                    .name = name;
            }
            "updateWorkingView" => {
                views
                    .iter_mut()
                    .find(|view| view.id == id)
                    .context("That saved view no longer exists.")?
                    .snapshot = snapshot()?;
            }
            _ => bail!("Unknown working view action."),
        }
    }
    views.sort_by_cached_key(|view| fold(&view.name));
    let value = json!(views);
    set_setting(db, SETTING, &value)?;
    Ok(value)
}
