//! What the user asks of suggestions, and the rules a whole set keeps to.

use super::Similar;
use crate::library::fold;
use crate::sound::Vibe;
use crate::tools::KeyRule;
use anyhow::{Context, Result, bail, ensure};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::ops::RangeInclusive;

const VERSION: u32 = 1;
const MAX_NAMES: usize = 100;
const MAX_STEER: usize = 4;

/// The source playlist of the options was deleted. The search is never widened instead.
#[derive(Debug)]
pub struct PlaylistGone {
    pub id: String,
}

impl PlaylistGone {
    pub const CODE: &str = "playlistGone";
}

impl std::fmt::Display for PlaylistGone {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(
            "The playlist to suggest from no longer exists. Choose another one or clear that filter.",
        )
    }
}

impl std::error::Error for PlaylistGone {}

/// Rules that hold for every slot of a set. They are part of the set.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Rules {
    pub no_repeats: bool,
    /// How many other slots must be between two by the same artist.
    pub artist_spacing: u32,
    /// How many of the last recorded sessions a track must not be from.
    pub skip_sessions: u32,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            no_repeats: true,
            artist_spacing: 0,
            skip_sessions: 0,
        }
    }
}

const MAX_SPACING: u32 = 20;
const MAX_SESSIONS: u32 = 50;
const SPACING: &str = "Artist spacing is a whole number from 0 to 20.";
const SESSIONS: &str = "Recent sessions to skip is a whole number from 0 to 50.";

impl Rules {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// What rules read from storage must hold, too.
    pub fn check(&self) -> Result<()> {
        ensure!(self.artist_spacing <= MAX_SPACING, SPACING);
        ensure!(self.skip_sessions <= MAX_SESSIONS, SESSIONS);
        Ok(())
    }

    /// These rules with the given fields changed. Null puts the defaults back.
    pub fn changed(mut self, value: &Value) -> Result<Self> {
        if value.is_null() {
            return Ok(Self::default());
        }
        for (field, value) in value.as_object().context("Set rules must be an object.")? {
            match field.as_str() {
                "noRepeats" => {
                    self.no_repeats = value.as_bool().context("No repeats must be on or off.")?;
                }
                "artistSpacing" => {
                    self.artist_spacing = whole(value, 0..=MAX_SPACING).context(SPACING)?;
                }
                "skipSessions" => {
                    self.skip_sessions = whole(value, 0..=MAX_SESSIONS).context(SESSIONS)?;
                }
                _ => bail!("Unknown set rule: {field}."),
            }
        }
        Ok(self)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// The largest difference in BPM. None for any.
    pub bpm: Option<f64>,
    pub half_double: bool,
    pub key: KeyRule,
    pub prefer: Prefer,
    pub filters: Filters,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Prefer {
    pub energy: bool,
    pub genres: Vec<String>,
    pub tags: Vec<String>,
    pub rating: bool,
    /// Vibes to steer towards.
    pub vibes: Vec<String>,
    pub similar: Similar,
}

/// Lowest and highest, at least one of them.
type Range = (Option<f64>, Option<f64>);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filters {
    pub genres: Vec<String>,
    pub tags: Vec<String>,
    pub bpm: Option<Range>,
    pub energy: Option<Range>,
    pub playlist: Option<String>,
    pub added_from: Option<NaiveDate>,
    pub added_to: Option<NaiveDate>,
    /// All of them.
    pub vibes: Vec<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            bpm: Some(3.),
            half_double: true,
            key: KeyRule::Loose,
            prefer: Prefer {
                energy: true,
                genres: Vec::new(),
                tags: Vec::new(),
                rating: false,
                vibes: Vec::new(),
                similar: Similar::Off,
            },
            filters: Filters::default(),
        }
    }
}

pub fn whole(value: &Value, range: RangeInclusive<u32>) -> Option<u32> {
    let value = value.as_f64().filter(|value| value.fract() == 0.)?;
    (value >= f64::from(*range.start()) && value <= f64::from(*range.end())).then_some(value as u32)
}

/// A date as `YYYY-MM-DD`.
pub fn day(value: &Value) -> Result<NaiveDate> {
    value
        .as_str()
        .filter(|text| text.len() == 10)
        .and_then(|text| {
            let day = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
            (day.to_string() == text).then_some(day)
        })
        .context("Enter the date as YYYY-MM-DD.")
}

/// The fields of an object that may be left out. Null is the same as leaving it out.
fn fields(value: &Value) -> Result<Option<&Map<String, Value>>> {
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_object()
        .map(Some)
        .context("Suggestion options must be an object.")
}

fn switch(value: &Value, label: &str) -> Result<bool> {
    value
        .as_bool()
        .with_context(|| format!("{label} must be on or off."))
}

fn names(value: &Value, label: &str) -> Result<Vec<String>> {
    let wrong = || format!("{label} must be a list of names.");
    let items = value.as_array().with_context(wrong)?;
    ensure!(
        items.len() <= MAX_NAMES,
        "Choose at most {MAX_NAMES} {}.",
        label.to_lowercase()
    );
    let mut seen = HashSet::new();
    let mut names = Vec::new();
    for item in items {
        let name = item.as_str().with_context(wrong)?;
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if !name.is_empty() && seen.insert(fold(&name)) {
            names.push(name);
        }
    }
    Ok(names)
}

/// Vibes by id. One that was deleted is still an id: no track has it.
fn vibes(value: &Value) -> Result<Vec<String>> {
    let vibes = names(value, "Vibes")?;
    for id in &vibes {
        ensure!(Vibe::parse(id).is_some(), "Unknown vibe: {id}.");
    }
    Ok(vibes)
}

fn range(
    value: &Value,
    noun: &str,
    wrong: &'static str,
    valid: impl Fn(f64) -> bool,
) -> Result<Option<Range>> {
    if value.is_null() {
        return Ok(None);
    }
    let value = value.as_object().context(wrong)?;
    ensure!(
        value
            .keys()
            .all(|key| matches!(key.as_str(), "min" | "max")),
        wrong
    );
    let end = |field: &str| match value.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(end) => end
            .as_f64()
            .filter(|&end| valid(end))
            .map(Some)
            .context(wrong),
    };
    let (min, max) = (end("min")?, end("max")?);
    if let (Some(min), Some(max)) = (min, max) {
        ensure!(min <= max, "The lowest {noun} cannot be above the highest.");
    }
    Ok((min.is_some() || max.is_some()).then_some((min, max)))
}

fn optional_day(value: &Value) -> Result<Option<NaiveDate>> {
    if value.is_null() {
        return Ok(None);
    }
    day(value).map(Some)
}

fn unknown<T>(field: &str) -> Result<T> {
    bail!("Unknown suggestion option: {field}.")
}

/// Whole numbers without a fraction, so that what is stored reads as it was typed.
fn number(value: f64) -> Value {
    if value.fract() == 0. {
        json!(value as i64)
    } else {
        json!(value)
    }
}

impl Options {
    pub fn parse(value: &Value) -> Result<Self> {
        let mut options = Self::default();
        let Some(given) = fields(value)? else {
            return Ok(options);
        };
        if let Some(version) = given.get("version") {
            ensure!(
                whole(version, 1..=VERSION).is_some(),
                "These suggestion options need a newer version of OpenLib."
            );
        }
        for (field, value) in given {
            match field.as_str() {
                "version" => {}
                "bpm" if value == "any" => options.bpm = None,
                "bpm" => {
                    let limit = value
                        .as_f64()
                        .filter(|limit| (0. ..=50.).contains(limit))
                        .map(|limit| (limit, (limit * 10.).round() / 10.))
                        .filter(|(given, rounded)| (given - rounded).abs() < 1e-9)
                        .context(
                            "Enter a BPM difference from 0 to 50 with at most one decimal, or any.",
                        )?;
                    options.bpm = Some(limit.1);
                }
                "halfDouble" => options.half_double = switch(value, "Half and double time")?,
                "key" => {
                    options.key = match value.as_str() {
                        Some("strict") => KeyRule::Strict,
                        Some("loose") => KeyRule::Loose,
                        Some("off") => KeyRule::Off,
                        _ => bail!("Choose strict, loose or off for the key."),
                    }
                }
                "prefer" => options.prefer.read(value)?,
                "filters" => options.filters.read(value)?,
                _ => return unknown(field),
            }
        }
        Ok(options)
    }

    /// Whether nothing but sounding alike is asked for.
    pub fn only_similar(&self) -> bool {
        let prefer = &self.prefer;
        prefer.similar != Similar::Off
            && self.bpm.is_none()
            && self.key == KeyRule::Off
            && !(prefer.energy || prefer.rating)
            && prefer.genres.is_empty()
            && prefer.tags.is_empty()
            && prefer.vibes.is_empty()
    }

    pub fn show(&self) -> Value {
        let range = |range: Option<Range>| {
            range.map(|(min, max)| json!({"min": min.map(number), "max": max.map(number)}))
        };
        let (prefer, filters) = (&self.prefer, &self.filters);
        let mut shown = json!({
            "version": VERSION,
            "bpm": self.bpm.map_or(json!("any"), number),
            "halfDouble": self.half_double,
            "key": match self.key {
                KeyRule::Strict => "strict",
                KeyRule::Loose => "loose",
                KeyRule::Off => "off",
            },
            "prefer": {
                "energy": prefer.energy, "genres": prefer.genres, "tags": prefer.tags,
                "rating": prefer.rating,
            },
            "filters": {
                "genres": filters.genres, "tags": filters.tags,
                "bpm": range(filters.bpm), "energy": range(filters.energy),
                "playlistId": filters.playlist,
                "addedFrom": filters.added_from.map(|day| day.to_string()),
                "addedTo": filters.added_to.map(|day| day.to_string()),
            },
        });
        // Only where they are used, so that options without them stay readable for an OpenLib
        // from before vibes.
        if !prefer.vibes.is_empty() {
            shown["prefer"]["vibes"] = json!(prefer.vibes);
        }
        if prefer.similar != Similar::Off {
            let name = Similar::NAMES
                .iter()
                .find(|(similar, _)| *similar == prefer.similar);
            shown["prefer"]["similar"] = json!(name.map(|(_, name)| name));
        }
        if !filters.vibes.is_empty() {
            shown["filters"]["vibes"] = json!(filters.vibes);
        }
        shown
    }
}

impl Prefer {
    fn read(&mut self, value: &Value) -> Result<()> {
        for (field, value) in fields(value)?.into_iter().flatten() {
            match field.as_str() {
                "energy" => self.energy = switch(value, "Prefer energy")?,
                "genres" => self.genres = names(value, "Genres")?,
                "tags" => self.tags = names(value, "Tags")?,
                "rating" => self.rating = switch(value, "Prefer rating")?,
                "vibes" => {
                    let ids = vibes(value)?;
                    ensure!(
                        ids.len() <= MAX_STEER,
                        "Steer towards at most {MAX_STEER} vibes."
                    );
                    let parsed: Vec<_> = ids.iter().filter_map(|id| Vibe::parse(id)).collect();
                    for (index, one) in parsed.iter().enumerate() {
                        if let Some(other) = parsed[index + 1..]
                            .iter()
                            .position(|other| one.opposite(*other))
                        {
                            bail!(
                                "Choose either {} or {}, not both.",
                                ids[index],
                                ids[index + 1 + other]
                            );
                        }
                    }
                    self.vibes = ids;
                }
                "similar" => {
                    self.similar = Similar::NAMES
                        .iter()
                        .find_map(|(similar, name)| (value == name).then_some(*similar))
                        .context("Choose off, close or very for similar.")?;
                }
                _ => return unknown(&format!("prefer.{field}")),
            }
        }
        Ok(())
    }
}

impl Filters {
    fn read(&mut self, value: &Value) -> Result<()> {
        for (field, value) in fields(value)?.into_iter().flatten() {
            match field.as_str() {
                "genres" => self.genres = names(value, "Genres")?,
                "tags" => self.tags = names(value, "Tags")?,
                "bpm" => {
                    let wrong = "Enter a BPM range from 1 to 999.";
                    self.bpm = range(value, "BPM", wrong, |bpm| (1. ..=999.).contains(&bpm))?;
                }
                "energy" => {
                    let wrong = "Enter an energy range from 1 to 10 in whole numbers.";
                    self.energy = range(value, "energy", wrong, |level| {
                        level.fract() == 0. && (1. ..=10.).contains(&level)
                    })?;
                }
                "playlistId" => {
                    self.playlist = match value {
                        Value::Null => None,
                        Value::String(id) if !id.trim().is_empty() => Some(id.clone()),
                        _ => bail!("Choose a playlist to suggest from."),
                    }
                }
                "addedFrom" => self.added_from = optional_day(value)?,
                "addedTo" => self.added_to = optional_day(value)?,
                "vibes" => self.vibes = vibes(value)?,
                _ => return unknown(&format!("filters.{field}")),
            }
        }
        if let (Some(from), Some(to)) = (self.added_from, self.added_to) {
            ensure!(from <= to, "The first date cannot be after the last.");
        }
        Ok(())
    }
}
