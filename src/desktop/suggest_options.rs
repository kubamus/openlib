//! What the user asks of suggestions, between the library's JSON and the controls that show it.
//! Shared by the Matches tab and the preview that fills a set.

use openlib::{KeyRule, key_relation, wheel_position};
use serde_json::{Value, json};

use super::{
    suggest::vibes::{self, Own, SIMILAR},
    tint::key_code,
    workspace::{array, string},
};

/// Lowest and highest.
type Range = [Option<f64>; 2];

/// The library's options, field by field. See `Options` in `src/suggest/options.rs`.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct SuggestOptions {
    /// The largest difference in BPM. None for any.
    pub bpm: Option<f64>,
    pub half_double: bool,
    pub key: KeyRule,
    pub prefer_energy: bool,
    pub prefer_rating: bool,
    pub prefer_genres: Vec<String>,
    pub prefer_tags: Vec<String>,
    /// Vibes to go towards, by id.
    pub prefer_vibes: Vec<String>,
    /// How much it counts to sound alike: a place in `SIMILAR`.
    pub similar: usize,
    /// Any of them.
    pub genres: Vec<String>,
    /// All of them.
    pub tags: Vec<String>,
    /// All of them, by id.
    pub vibes: Vec<String>,
    pub bpm_range: Range,
    pub energy_range: Range,
    pub playlist: Option<String>,
    /// From and to, as `2026-01-31`.
    pub added: [Option<String>; 2],
}

impl Default for SuggestOptions {
    fn default() -> Self {
        Self {
            bpm: Some(3.0),
            half_double: true,
            key: KeyRule::Loose,
            prefer_energy: true,
            prefer_rating: false,
            prefer_genres: Vec::new(),
            prefer_tags: Vec::new(),
            prefer_vibes: Vec::new(),
            similar: 0,
            genres: Vec::new(),
            tags: Vec::new(),
            vibes: Vec::new(),
            bpm_range: [None; 2],
            energy_range: [None; 2],
            playlist: None,
            added: [None, None],
        }
    }
}

/// Which choice of the BPM rule is the typed one. `ui/suggest.slint` lists them.
pub(super) const CUSTOM: usize = 2;
pub(super) const KEYS: [KeyRule; 3] = [KeyRule::Strict, KeyRule::Loose, KeyRule::Off];

/// Something that is switched on or off by its name.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum List {
    PreferGenres,
    PreferTags,
    Genres,
    Tags,
}

/// The fields a number or a date is typed into.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Typed {
    /// Only read when the BPM rule is Custom.
    pub bpm: Option<String>,
    pub bpm_range: [String; 2],
    pub energy_range: [String; 2],
    pub added: [String; 2],
}

/// Where something typed cannot be used.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Wrong {
    Bpm = 1,
    BpmRange,
    EnergyRange,
    Added,
}

fn names(value: &Value) -> Vec<String> {
    let names = array(value).iter().filter_map(Value::as_str);
    names.map(str::to_owned).collect()
}

fn range(value: &Value) -> Range {
    ["min", "max"].map(|end| value[end].as_f64())
}

fn number(value: f64) -> Value {
    if value.fract() == 0.0 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

fn shown_number(value: Option<f64>) -> String {
    value.map_or(String::new(), |value| format!("{value}"))
}

fn show_range(range: Range) -> Value {
    if range == [None; 2] {
        return Value::Null;
    }
    json!({"min": range[0].map(number), "max": range[1].map(number)})
}

/// What was typed as a range, or why it is none.
fn read_range(
    typed: &[String; 2],
    noun: &str,
    limits: std::ops::RangeInclusive<f64>,
    whole: bool,
) -> Result<Range, String> {
    let mut range = [None; 2];
    for (end, text) in range.iter_mut().zip(typed) {
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        *end =
            text.replace(',', ".").parse().ok().filter(|number: &f64| {
                limits.contains(number) && (!whole || number.fract() == 0.0)
            });
        if end.is_none() {
            let (low, high) = (limits.start(), limits.end());
            let whole = if whole { ", in whole numbers" } else { "" };
            return Err(format!("Enter {noun} from {low} to {high}{whole}."));
        }
    }
    match range {
        [Some(low), Some(high)] if low > high => Err("The first number is the lower one.".into()),
        range => Ok(range),
    }
}

fn read_days(typed: &[String; 2]) -> Result<[Option<String>; 2], String> {
    let mut days = [None, None];
    for (day, text) in days.iter_mut().zip(typed) {
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let date = chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d");
        // The year in full, or "26" would be nearly two thousand years ago.
        let date = date.ok().filter(|_| text.find('-') == Some(4));
        *day = date.map(|date| date.format("%Y-%m-%d").to_string());
        if day.is_none() {
            return Err("Enter a date as 2026-01-31.".into());
        }
    }
    match &days {
        [Some(from), Some(to)] if from > to => Err("The first date is the earlier one.".into()),
        _ => Ok(days),
    }
}

/// Objects field by field, anything else as a whole.
fn merge(into: &mut Value, change: &Value) {
    match (into, change) {
        (Value::Object(into), Value::Object(change)) => {
            for (field, value) in change {
                merge(into.entry(field.clone()).or_insert(Value::Null), value);
            }
        }
        (into, change) => *into = change.clone(),
    }
}

impl SuggestOptions {
    /// What is missing or cannot be read is as it is by default.
    pub fn from_json(value: &Value) -> Self {
        let usual = Self::default();
        let (prefer, filters) = (&value["prefer"], &value["filters"]);
        let day = |field: &str| filters[field].as_str().map(str::to_owned);
        Self {
            bpm: if value["bpm"] == "any" {
                None
            } else {
                value["bpm"].as_f64().or(usual.bpm)
            },
            half_double: value["halfDouble"].as_bool().unwrap_or(usual.half_double),
            key: match string(value, "key") {
                "strict" => KeyRule::Strict,
                "off" => KeyRule::Off,
                _ => KeyRule::Loose,
            },
            prefer_energy: prefer["energy"].as_bool().unwrap_or(usual.prefer_energy),
            prefer_rating: prefer["rating"] == true,
            prefer_genres: names(&prefer["genres"]),
            prefer_tags: names(&prefer["tags"]),
            prefer_vibes: names(&prefer["vibes"]),
            similar: SIMILAR
                .iter()
                .position(|similar| prefer["similar"] == *similar)
                .unwrap_or(usual.similar),
            genres: names(&filters["genres"]),
            tags: names(&filters["tags"]),
            vibes: names(&filters["vibes"]),
            bpm_range: range(&filters["bpm"]),
            energy_range: range(&filters["energy"]),
            playlist: filters["playlistId"].as_str().map(str::to_owned),
            added: [day("addedFrom"), day("addedTo")],
        }
    }

    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "version": 1,
            "bpm": self.bpm.map_or(json!("any"), number),
            "halfDouble": self.half_double,
            "key": match self.key {
                KeyRule::Strict => "strict",
                KeyRule::Loose => "loose",
                KeyRule::Off => "off",
            },
            "prefer": {
                "energy": self.prefer_energy, "rating": self.prefer_rating,
                "genres": self.prefer_genres, "tags": self.prefer_tags,
            },
            "filters": {
                "genres": self.genres, "tags": self.tags,
                "bpm": show_range(self.bpm_range), "energy": show_range(self.energy_range),
                "playlistId": self.playlist,
                "addedFrom": self.added[0], "addedTo": self.added[1],
            },
        });
        // The library writes these only where they are used, and saved options are compared.
        if !self.prefer_vibes.is_empty() {
            value["prefer"]["vibes"] = json!(self.prefer_vibes);
        }
        if self.similar > 0 {
            value["prefer"]["similar"] = json!(SIMILAR[self.similar]);
        }
        if !self.vibes.is_empty() {
            value["filters"]["vibes"] = json!(self.vibes);
        }
        value
    }

    /// In one line: "±3 BPM, loose keys, near the energy plan, darker, Deep House". `own` names
    /// the user's vibes.
    pub fn summary(&self, own: &Own) -> String {
        let mut parts = vec![
            match self.bpm {
                None => "any BPM".to_owned(),
                Some(0.0) => "same BPM".to_owned(),
                Some(limit) => format!("±{limit} BPM"),
            },
            match self.key {
                KeyRule::Strict => "strict keys",
                KeyRule::Loose => "loose keys",
                KeyRule::Off => "any key",
            }
            .to_owned(),
        ];
        if self.prefer_energy {
            parts.push("near the energy plan".into());
        }
        if self.prefer_rating {
            parts.push("higher ratings".into());
        }
        parts.extend(vibes::steering(&self.prefer_vibes, self.similar, own));
        parts.extend(self.prefer_genres.iter().chain(&self.prefer_tags).cloned());
        let must = self.vibes.iter().map(|id| vibes::name(id, own));
        let only = self.genres.iter().chain(&self.tags).map(String::as_str);
        let only: Vec<_> = only.chain(must).collect();
        if !only.is_empty() {
            parts.push(format!("only {}", only.join(", ")));
        }
        let span = |range: Range, before: &str, after: &str| match range {
            [Some(low), Some(high)] => Some(format!("{before}{low}–{high}{after}")),
            [Some(low), None] => Some(format!("{before}{low}{after} and up")),
            [None, Some(high)] => Some(format!("{before}{high}{after} and below")),
            [None, None] => None,
        };
        parts.extend(span(self.bpm_range, "", " BPM"));
        parts.extend(span(self.energy_range, "energy ", ""));
        if self.playlist.is_some() {
            parts.push("one playlist".into());
        }
        if self.added != [None, None] {
            parts.push("by date added".into());
        }
        parts.join(", ")
    }

    /// Merges a change the library proposed.
    pub fn changed(&self, change: &Value) -> Self {
        let mut value = self.to_json();
        merge(&mut value, change);
        Self::from_json(&value)
    }

    /// The BPM choice that says this rule. Any other number is a custom one.
    pub fn bpm_mode(&self) -> usize {
        match self.bpm {
            Some(0.0) => 0,
            Some(3.0) => 1,
            Some(_) => CUSTOM,
            None => 3,
        }
    }

    pub fn set_bpm_mode(&mut self, mode: usize) {
        self.bpm = match mode {
            0 => Some(0.0),
            1 => Some(3.0),
            // It starts from what the rule was.
            CUSTOM => self.bpm.or(Some(3.0)),
            _ => None,
        };
    }

    pub fn list(&self, list: List) -> &Vec<String> {
        match list {
            List::PreferGenres => &self.prefer_genres,
            List::PreferTags => &self.prefer_tags,
            List::Genres => &self.genres,
            List::Tags => &self.tags,
        }
    }

    pub fn flip(&mut self, list: List, name: &str) {
        let list = match list {
            List::PreferGenres => &mut self.prefer_genres,
            List::PreferTags => &mut self.prefer_tags,
            List::Genres => &mut self.genres,
            List::Tags => &mut self.tags,
        };
        let before = list.len();
        list.retain(|chosen| super::workspace::fold(chosen) != super::workspace::fold(name));
        if list.len() == before {
            list.push(name.to_owned());
        }
    }

    /// How many of the filters are set.
    fn filter_count(&self) -> usize {
        [
            !self.genres.is_empty(),
            !self.tags.is_empty(),
            !self.vibes.is_empty(),
            self.bpm_range != [None; 2],
            self.energy_range != [None; 2],
            self.playlist.is_some(),
            self.added != [None, None],
        ]
        .into_iter()
        .filter(|set| *set)
        .count()
    }

    /// How many choices under "More options" are not the usual ones. The energy plan is only one
    /// of them for a slot.
    pub fn more_count(&self, for_slot: bool) -> usize {
        let usual = Self::default();
        let changed = [
            self.half_double != usual.half_double,
            for_slot && self.prefer_energy != usual.prefer_energy,
            self.prefer_rating,
            !self.prefer_genres.is_empty(),
            !self.prefer_tags.is_empty(),
        ];
        changed.into_iter().filter(|changed| *changed).count() + self.filter_count()
    }

    pub fn typed(&self) -> Typed {
        Typed {
            bpm: Some(shown_number(self.bpm)),
            bpm_range: self.bpm_range.map(shown_number),
            energy_range: self.energy_range.map(shown_number),
            added: self.added.clone().map(Option::unwrap_or_default),
        }
    }

    /// Takes in what was typed. A field that cannot be read keeps the value it had, and the
    /// first of them is returned with what to enter instead.
    pub fn read(&mut self, typed: &Typed) -> Option<(Wrong, String)> {
        let mut wrong = None;
        if let Some(text) = &typed.bpm {
            let limit = text.trim().replace(',', ".").parse::<f64>().ok();
            let limit = limit.filter(|limit| {
                (0.0..=50.0).contains(limit) && (limit * 10.0 - (limit * 10.0).round()).abs() < 1e-6
            });
            match limit {
                Some(limit) => self.bpm = Some(limit),
                None => {
                    wrong = Some((
                        Wrong::Bpm,
                        "Enter a difference from 0 to 50 BPM, such as 4.5.".to_owned(),
                    ));
                }
            }
        }
        match read_range(&typed.bpm_range, "a BPM", 1.0..=999.0, false) {
            Ok(range) => self.bpm_range = range,
            Err(error) => wrong = wrong.or(Some((Wrong::BpmRange, error))),
        }
        match read_range(&typed.energy_range, "an energy", 1.0..=10.0, true) {
            Ok(range) => self.energy_range = range,
            Err(error) => wrong = wrong.or(Some((Wrong::EnergyRange, error))),
        }
        match read_days(&typed.added) {
            Ok(days) => self.added = days,
            Err(error) => wrong = wrong.or(Some((Wrong::Added, error))),
        }
        wrong
    }
}

/// What the key rule lets in beside these neighbours, in words. The closest keys come first.
pub(super) fn accepted_keys(rule: KeyRule, before: &str, after: &str, in_set: bool) -> String {
    if rule == KeyRule::Off {
        return "The key plays no part.".into();
    }
    let sides = [wheel_position(before), wheel_position(after)];
    let Some(nearest) = sides.into_iter().flatten().next() else {
        let beside = if in_set { " beside this slot" } else { "" };
        return format!("No key{beside} to compare with.");
    };
    let [before, after] = sides;
    let mut fitting: Vec<_> = (1..=12)
        .flat_map(|number| [(number, true), (number, false)])
        .filter(|&key| {
            before.is_none_or(|before| rule.accepts(key_relation(before, key)))
                && after.is_none_or(|after| rule.accepts(key_relation(key, after)))
        })
        .collect();
    fitting.sort_by_key(|&key| {
        use openlib::KeyRelation::*;
        match key_relation(nearest, key) {
            Same => 0,
            Relative => 1,
            Down => 2,
            Up => 3,
            Other => 4,
        }
    });
    if fitting.is_empty() {
        return "No key goes with both neighbors.".into();
    }
    let codes = fitting
        .into_iter()
        .map(|(number, minor)| key_code(&format!("{number}{}", if minor { 'A' } else { 'B' })));
    format!("Accepts {}", codes.collect::<Vec<_>>().join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own() -> Own {
        vec![("custom:1".into(), "Warehouse".into())]
    }

    fn full() -> Value {
        json!({
            "version": 1, "bpm": 4.5, "halfDouble": false, "key": "strict",
            "prefer": {"energy": false, "rating": true, "genres": ["Deep House"], "tags": ["Late"],
                "vibes": ["dark", "custom:1"], "similar": "very"},
            "filters": {
                "genres": ["House", "Disco"], "tags": ["Vocal"], "vibes": ["hypnotic"],
                "bpm": {"min": 120, "max": 128.5}, "energy": {"min": 5, "max": null},
                "playlistId": "p1", "addedFrom": "2026-01-01", "addedTo": null,
            },
        })
    }

    #[test]
    fn options_come_back_as_they_were() {
        assert_eq!(SuggestOptions::from_json(&full()).to_json(), full());
        let usual = SuggestOptions::default();
        assert_eq!(SuggestOptions::from_json(&json!({})), usual);
        assert_eq!(SuggestOptions::from_json(&Value::Null), usual);
        assert_eq!(SuggestOptions::from_json(&usual.to_json()), usual);
        let any = SuggestOptions::from_json(&json!({"bpm": "any"}));
        assert_eq!(
            (any.bpm, any.to_json()["bpm"].clone()),
            (None, json!("any"))
        );
    }

    #[test]
    fn the_library_understands_them() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let backend = openlib::Backend::open(&directory.path().join("library.sqlite"))?;
        for options in [
            SuggestOptions::default(),
            SuggestOptions::from_json(&full()),
        ] {
            let options = options.to_json();
            let kept = backend.run("rememberSuggestOptions", json!({"options": options}))?;
            assert_eq!(kept["last"], options);
        }
        Ok(())
    }

    #[test]
    fn a_summary_in_one_line() {
        let mut options = SuggestOptions::default();
        assert_eq!(
            options.summary(&own()),
            "±3 BPM, loose keys, near the energy plan"
        );
        options.prefer_genres = vec!["Deep House".into()];
        assert_eq!(
            options.summary(&own()),
            "±3 BPM, loose keys, near the energy plan, Deep House"
        );
        assert_eq!(
            SuggestOptions::from_json(&full()).summary(&own()),
            "±4.5 BPM, strict keys, higher ratings, darker, more Warehouse, \
             very close in sound, Deep House, Late, only House, Disco, Vocal, hypnotic, 120–128.5 BPM, energy 5 and up, one playlist, by date added"
        );
        options =
            options.changed(&json!({"bpm": "any", "key": "off", "prefer": {"energy": false}}));
        assert_eq!(options.summary(&own()), "any BPM, any key, Deep House");
    }

    #[test]
    fn a_proposed_change_leaves_the_rest() {
        let options = SuggestOptions::from_json(&full());
        let changed = options.changed(&json!({"filters": {"genres": [], "bpm": null}}));
        let any = options.changed(&json!({"filters": {"vibes": []}}));
        assert!(any.vibes.is_empty() && any.to_json()["filters"].get("vibes").is_none());
        assert_eq!(changed.vibes, ["hypnotic"]);
        assert!(changed.genres.is_empty() && changed.bpm_range == [None; 2]);
        assert_eq!(changed.tags, ["Vocal"]);
        assert_eq!(changed.bpm, Some(4.5));
        assert_eq!((options.filter_count(), changed.filter_count()), (7, 5));
    }

    #[test]
    fn bpm_choices() {
        let mut options = SuggestOptions::default();
        assert_eq!(options.bpm_mode(), 1);
        for mode in [0, 3, 1] {
            options.set_bpm_mode(mode);
            assert_eq!(options.bpm_mode(), mode);
        }
        options.set_bpm_mode(CUSTOM);
        assert_eq!(options.bpm, Some(3.0));
        options.bpm = Some(4.5);
        assert_eq!(options.bpm_mode(), CUSTOM);
    }

    #[test]
    fn typed_values() {
        let mut options = SuggestOptions::default();
        let read = |options: &mut SuggestOptions, edit: fn(&mut Typed)| {
            let mut typed = options.typed();
            edit(&mut typed);
            options.read(&typed).map(|(wrong, _)| wrong)
        };
        assert_eq!(
            read(&mut options, |typed| typed.bpm = Some(" 4,5 ".into())),
            None
        );
        assert_eq!(options.bpm, Some(4.5));
        for text in ["", "fast", "-1", "50.1", "1.25", "NaN", "inf"] {
            let mut typed = options.typed();
            typed.bpm = Some(text.into());
            typed.energy_range[0] = "6".into();
            let wrong = options.read(&typed).map(|(wrong, _)| wrong);
            assert_eq!(wrong, Some(Wrong::Bpm), "{text}");
            // The value stays, and the other fields are read.
            assert_eq!(
                (options.bpm, options.energy_range[0]),
                (Some(4.5), Some(6.0))
            );
        }
        let range = |typed: &mut Typed, low: &str, high: &str| {
            typed.bpm_range = [low.into(), high.into()];
        };
        let mut typed = options.typed();
        range(&mut typed, "120", "");
        assert_eq!(options.read(&typed), None);
        assert_eq!(options.bpm_range, [Some(120.0), None]);
        range(&mut typed, "128", "120");
        assert!(matches!(options.read(&typed), Some((Wrong::BpmRange, _))));
        assert_eq!(options.bpm_range, [Some(120.0), None]);
        let energy = |typed: &mut Typed| typed.energy_range[1] = "7.5".into();
        assert_eq!(read(&mut options, energy), Some(Wrong::EnergyRange));
        let day = |typed: &mut Typed| typed.added[0] = "26-01-01".into();
        assert_eq!(read(&mut options, day), Some(Wrong::Added));
        let days = |typed: &mut Typed| typed.added = ["2026-2-1".into(), "2026-03-01".into()];
        assert_eq!(read(&mut options, days), None);
        assert_eq!(options.added[0].as_deref(), Some("2026-02-01"));
        // Nothing typed clears them.
        assert_eq!(options.read(&Typed::default()), None);
        assert_eq!(options.filter_count(), 0);
    }

    #[test]
    fn names_switch_on_and_off() {
        let mut options = SuggestOptions::default();
        options.flip(List::Genres, "House");
        options.flip(List::Genres, "Disco");
        options.flip(List::Genres, "HOUSE");
        assert_eq!(options.list(List::Genres), &["Disco"]);
        assert!(options.list(List::PreferGenres).is_empty());
    }

    #[test]
    fn keys_that_go_with_the_neighbors() {
        let loose = |before, after| accepted_keys(KeyRule::Loose, before, after, true);
        assert_eq!(loose("8A", ""), "Accepts 8A, 8B, 7A, 9A");
        assert_eq!(loose("Am", ""), "Accepts 8A, 8B, 7A, 9A");
        assert_eq!(loose("8A", "9A"), "Accepts 8A, 9A");
        assert_eq!(loose("", "12B"), "Accepts 12B, 12A, 11B, 1B");
        assert_eq!(loose("8A", "2A"), "No key goes with both neighbors.");
        assert_eq!(
            loose("", "unknown"),
            "No key beside this slot to compare with."
        );
        assert_eq!(
            accepted_keys(KeyRule::Strict, "8A", "", false),
            "Accepts 8A, 8B"
        );
        assert_eq!(
            accepted_keys(KeyRule::Off, "8A", "", true),
            "The key plays no part."
        );
    }
}
