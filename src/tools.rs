use crate::library::Library;
use anyhow::{Context, Result, bail, ensure};
use rayon::prelude::*;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use unicode_casefold::UnicodeCaseFold;
use unicode_normalization::{UnicodeNormalization, char::canonical_combining_class};

pub const ACTIONS: &[&str] = &[
    "previewRecipe",
    "applyRecipe",
    "mixableTracks",
    "matchSetList",
    "saveMatchedPlaylist",
    "matchTracklist",
];
const RECIPE_FIELDS: &[&str] = &[
    "title", "artist", "album", "genre", "comment", "label", "remixer",
];
const SUMMARY_FIELDS: &[&str] = &["id", "title", "artist", "bpm", "key", "missing", "archived"];

static TRACK_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*\d{1,3}(?:\s*[-._)]\s*|\s+)").unwrap());
static URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:https?://|www\.)\S+").unwrap());
static WHEEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(1[012]|[1-9])\s*([AB])$").unwrap());
static NOTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^([A-G])\s*(#|b|♯|♭|flat|sharp)?\s*(m|min|minor|maj|major)?$").unwrap());
static REQUEST_NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*\d+[.)]\s*").unwrap());
/// What pasted tracklists put before a track: "1.", cue times, "w/" and separators.
static TRACKLIST_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)^(?:\s+|\d{1,3}\s*[.)](?:\s+|$)",
        r"|[\[(]?(?:\d{1,2}:)?\d{1,3}:\d{2}(?:[\])]|\b)|w/\s+|[-–—|•*]\s+)",
    ))
    .unwrap()
});
/// A number without a dot, as in "03 Artist - Title" or "7 - Artist - Title". Names start
/// this way too ("03 Greedo", "311 - Amber"), so it only counts in a numbered list.
static BARE_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:0\d\s+|\d{1,3}\s+[-–—]\s+)(.*\s[-–—]\s.*)$").unwrap());
const MAX_REQUESTS: usize = 300;

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn field<'a>(value: &'a Value, name: &str) -> &'a str {
    text(&value[name])
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|number| number != 0.),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

fn input_text(payload: &Value, key: &str) -> String {
    match payload.get(key) {
        None => String::new(),
        Some(Value::String(value)) => value.clone(),
        Some(Value::Null) => "None".into(),
        Some(Value::Bool(true)) => "True".into(),
        Some(Value::Bool(false)) => "False".into(),
        Some(value) => value.to_string(),
    }
}

fn title_case(value: &str) -> String {
    let mut previous_cased = false;
    let mut result = String::with_capacity(value.len());
    for ch in value.chars() {
        if previous_cased {
            result.extend(ch.to_lowercase());
        } else {
            let mut uppercase = ch.to_uppercase();
            result.extend(uppercase.next());
            result.extend(uppercase.flat_map(char::to_lowercase));
        }
        previous_cased = ch.is_lowercase() || ch.is_uppercase();
    }
    result
}

fn recipe_preview(tracks: &[Value], payload: &Value) -> Result<Value> {
    let field_name = payload.get("field").map_or("title", text);
    ensure!(
        RECIPE_FIELDS.contains(&field_name),
        "Choose a text field to edit."
    );
    let operation = field(payload, "operation");
    ensure!(
        matches!(
            operation,
            "clean"
                | "removeNumbers"
                | "titleCase"
                | "uppercase"
                | "lowercase"
                | "removeUrls"
                | "replace"
                | "prefix"
                | "suffix"
                | "splitArtist"
        ),
        "Choose a recipe."
    );
    let find = input_text(payload, "find");
    let value = input_text(payload, "value");
    ensure!(
        operation != "replace" || !find.is_empty(),
        "Enter the text to replace."
    );
    let requested: HashSet<&str> = match payload.get("ids") {
        Some(ids) => ids
            .as_array()
            .context("Track IDs must be a list.")?
            .iter()
            .map(|id| id.as_str().context("A track ID must be text."))
            .collect::<Result<_>>()?,
        None => HashSet::new(),
    };
    let mut updates = Vec::new();
    for track in tracks {
        let id = field(track, "id");
        if truthy(&track["archived"]) || (!requested.is_empty() && !requested.contains(id)) {
            continue;
        }
        let before = field(track, field_name);
        let title = field(track, "title");
        let mut changes = Map::new();
        if operation == "splitArtist" {
            if let Some((artist, title)) = title.split_once(" - ") {
                let (artist, title) = (artist.trim(), title.trim());
                if field(track, "artist").is_empty() && !artist.is_empty() && !title.is_empty() {
                    changes.insert("artist".into(), json!(artist));
                    changes.insert("title".into(), json!(title));
                }
            }
        } else {
            let after = match operation {
                "clean" => URL
                    .replace_all(&TRACK_NUMBER.replace(before, ""), "")
                    .replace('_', " ")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .trim_matches([' ', '-'])
                    .to_owned(),
                "removeNumbers" => TRACK_NUMBER.replace(before, "").into_owned(),
                "removeUrls" => URL.replace_all(before, "").into_owned(),
                "titleCase" => title_case(before),
                "uppercase" => before.to_uppercase(),
                "lowercase" => before.to_lowercase(),
                "replace" => before.replace(&find, &value),
                "prefix" => format!("{value}{before}"),
                "suffix" => format!("{before}{value}"),
                _ => unreachable!(),
            };
            if after.trim() != before {
                changes.insert(field_name.into(), json!(after.trim()));
            }
        }
        if !changes.is_empty() {
            let before: Map<String, Value> = changes
                .keys()
                .map(|key| (key.clone(), track[key].clone()))
                .collect();
            updates.push(json!({"id": id, "title": if title.is_empty() { field(track, "path") } else { title }, "before": before, "changes": changes}));
        }
    }
    Ok(json!(updates))
}

/// Position on the harmonic (Camelot) wheel as `(1..=12, is_minor)`.
pub fn wheel_position(value: &str) -> Option<(i32, bool)> {
    camelot(value).filter(|(number, _)| (1..=12).contains(number))
}

/// The wheel code of a key in any notation: "Bm" is "10A".
pub fn wheel_code(value: &str) -> Option<String> {
    wheel_position(value).map(|(number, minor)| format!("{number}{}", if minor { 'A' } else { 'B' }))
}

/// Whether two spellings name the same key.
pub fn same_key(left: &str, right: &str) -> bool {
    wheel_position(left).is_some_and(|key| wheel_position(right) == Some(key))
}

/// Whether every word of a lowercase query is in `haystack` or belongs to a name of `key`,
/// such as "bm", "10a" or "a flat minor". A lone letter is only ever text.
pub fn matches_words(haystack: &str, key: &str, words: &[&str]) -> bool {
    let Some(word) = words.first() else {
        return true;
    };
    (haystack.contains(word) && matches_words(haystack, key, &words[1..]))
        || (1..=words.len().min(3)).any(|count| {
            let name = words[..count].join(" ");
            name.chars().count() > 1
                && same_key(key, &name)
                && matches_words(haystack, key, &words[count..])
        })
}

fn camelot(value: &str) -> Option<(i32, bool)> {
    const MAJOR: [i32; 12] = [8, 3, 10, 5, 12, 7, 2, 9, 4, 11, 6, 1];
    const MINOR: [i32; 12] = [5, 12, 7, 2, 9, 4, 11, 6, 1, 8, 3, 10];
    let value = value.trim();
    if let Some(parsed) = WHEEL.captures(value) {
        return Some((parsed[1].parse().ok()?, parsed[2].eq_ignore_ascii_case("a")));
    }
    let parsed = NOTE.captures(value)?;
    let mut note: i32 = match parsed[1].as_bytes()[0].to_ascii_uppercase() {
        b'C' => 0,
        b'D' => 2,
        b'E' => 4,
        b'F' => 5,
        b'G' => 7,
        b'A' => 9,
        b'B' => 11,
        _ => return None,
    };
    let accidental = parsed.get(2).map_or(String::new(), |part| part.as_str().to_lowercase());
    note += match accidental.as_str() {
        "#" | "♯" | "sharp" => 1,
        "b" | "♭" | "flat" => -1,
        _ => 0,
    };
    let minor = parsed.get(3).is_some_and(|value| {
        matches!(
            value.as_str().to_ascii_lowercase().as_str(),
            "m" | "min" | "minor"
        )
    });
    Some((
        (if minor { MINOR } else { MAJOR })[note.rem_euclid(12) as usize],
        minor,
    ))
}

/// How far apart two tracks may drift in tempo and still count as mixable, in percent.
pub const MIX_TOLERANCE: f64 = 6.0;

/// Where a candidate key sits on the harmonic wheel relative to a reference key.
/// Everything but `Other` is a harmonic match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyRelation {
    Same,
    Relative,
    Up,
    Down,
    Other,
}

pub fn key_relation(reference: (i32, bool), candidate: (i32, bool)) -> KeyRelation {
    let step = (candidate.0 - reference.0).rem_euclid(12);
    if reference == candidate {
        KeyRelation::Same
    } else if reference.0 == candidate.0 {
        KeyRelation::Relative
    } else if reference.1 == candidate.1 && step == 1 {
        KeyRelation::Up
    } else if reference.1 == candidate.1 && step == 11 {
        KeyRelation::Down
    } else {
        KeyRelation::Other
    }
}

/// How close two keys must be. The one definition for sets, suggestions and previews.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyRule {
    /// The same wheel number: the same key or its relative.
    Strict,
    /// Strict, or one step up or down in the same mode: anything but a key clash.
    Loose,
    /// The key plays no part.
    Off,
}

impl KeyRule {
    pub fn accepts(self, relation: KeyRelation) -> bool {
        match self {
            Self::Strict => matches!(relation, KeyRelation::Same | KeyRelation::Relative),
            Self::Loose => relation != KeyRelation::Other,
            Self::Off => true,
        }
    }
}

/// The candidate's tempo as it is or, with `half_double`, at double or half time if that is
/// closer to the reference.
pub fn fold_tempo(reference: f64, bpm: f64, half_double: bool) -> Option<f64> {
    if !(reference.is_finite() && reference > 0. && bpm.is_finite() && bpm > 0.) {
        return None;
    }
    if !half_double {
        return Some(bpm);
    }
    [bpm, bpm * 2., bpm / 2.]
        .into_iter()
        .min_by(|a, b| (a - reference).abs().total_cmp(&(b - reference).abs()))
}

/// The candidate's tempo at half, same or double time, whichever is closest to the
/// reference, and how far off that is in percent. `None` outside the tolerance.
pub fn tempo_match(reference: f64, bpm: f64, tolerance: f64) -> Option<(f64, f64)> {
    let effective = fold_tempo(reference, bpm, true)?;
    let offset = (effective - reference).abs() / reference * 100.;
    (offset <= tolerance).then_some((effective, offset))
}

fn key_compatibility(
    first: Option<(i32, bool)>,
    second: Option<(i32, bool)>,
) -> (&'static str, u8) {
    let (Some(first), Some(second)) = (first, second) else {
        return ("Key unavailable", 3);
    };
    match key_relation(first, second) {
        KeyRelation::Same => ("Same key", 0),
        KeyRelation::Relative => ("Relative key", 1),
        KeyRelation::Up | KeyRelation::Down => ("Adjacent key", 1),
        KeyRelation::Other => ("Different key", 4),
    }
}

fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
}

fn round(value: f64) -> f64 {
    (value * 100.).round_ties_even() / 100.
}

fn mixable_tracks(tracks: &[Value], payload: &Value) -> Result<Value> {
    let seed = tracks
        .iter()
        .find(|item| item["id"] == payload["id"])
        .context("Choose a reference track with a BPM.")?;
    let tempo = number(&seed["bpm"])
        .filter(|tempo| *tempo != 0.)
        .context("Choose a reference track with a BPM.")?;
    let threshold = payload
        .get("tolerance")
        .map_or(Some(MIX_TOLERANCE), number)
        .filter(|value| *value > 0. && *value <= 100.)
        .context("Enter a BPM tolerance between 0 and 100%.")?;
    ensure!(
        tempo.is_finite() && tempo > 0.,
        "Enter a BPM tolerance between 0 and 100%."
    );
    let seed_key = camelot(field(seed, "key"));
    let harmonic = payload.get("harmonicOnly").is_none_or(truthy);
    let mut candidates = Vec::new();
    for track in tracks {
        if track["id"] == seed["id"] || truthy(&track["archived"]) || truthy(&track["missing"]) {
            continue;
        }
        let Some((effective, offset)) =
            number(&track["bpm"]).and_then(|bpm| tempo_match(tempo, bpm, threshold))
        else {
            continue;
        };
        let (reason, rank) = key_compatibility(seed_key, camelot(field(track, "key")));
        if harmonic && rank > 1 {
            continue;
        }
        let title: String = field(track, "title").case_fold().collect();
        candidates.push((rank, offset, title, json!({"track": track, "keyMatch": reason, "tempoDifference": round(offset), "effectiveBpm": round(effective)})));
    }
    candidates.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.total_cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    Ok(Value::Array(
        candidates
            .into_iter()
            .take(100)
            .map(|(_, _, _, item)| item)
            .collect(),
    ))
}

fn normalize(value: &str) -> String {
    let mut normalized = String::new();
    let mut space = false;
    for ch in value
        .case_fold()
        .nfkd()
        .filter(|ch| canonical_combining_class(*ch) == 0)
    {
        if ch.is_alphanumeric() {
            if space {
                normalized.push(' ');
                space = false;
            }
            normalized.push(ch);
        } else if !normalized.is_empty() {
            space = true;
        }
    }
    normalized
}

fn grams(value: &[char]) -> HashSet<(char, Option<char>)> {
    if value.len() == 1 {
        return HashSet::from([(value[0], None)]);
    }
    value
        .windows(2)
        .map(|pair| (pair[0], Some(pair[1])))
        .collect()
}

struct SearchText {
    chars: Vec<char>,
    positions: HashMap<char, Vec<usize>>,
    words: HashSet<String>,
}

impl SearchText {
    fn new(text: String) -> Self {
        let chars: Vec<_> = text.chars().collect();
        let mut positions: HashMap<char, Vec<usize>> = HashMap::new();
        for (index, &ch) in chars.iter().enumerate() {
            positions.entry(ch).or_default().push(index);
        }
        let words = text.split_whitespace().map(str::to_owned).collect();
        Self {
            chars,
            positions,
            words,
        }
    }

    fn score(&self, candidate: &Self) -> f64 {
        if self.chars == candidate.chars {
            return 1.;
        }
        let lexical = self.words.intersection(&candidate.words).count() as f64
            / self.words.len() as f64
            * 0.3;
        let quick_matches = self
            .positions
            .iter()
            .map(|(ch, indices)| {
                indices
                    .len()
                    .min(candidate.positions.get(ch).map_or(0, Vec::len))
            })
            .sum::<usize>();
        let scale = 1.4 / (self.chars.len() + candidate.chars.len()) as f64;
        if quick_matches as f64 * scale + lexical < 0.66 {
            return 0.;
        }
        self.matching_chars(candidate) as f64 * scale + lexical
    }

    // Match the longest contiguous block, then compare the portions on either side.
    fn matching_chars(&self, candidate: &Self) -> usize {
        let mut matches = 0;
        let mut ranges = vec![(0, self.chars.len(), 0, candidate.chars.len())];
        let mut previous = vec![0usize; candidate.chars.len() + 1];
        let mut current = previous.clone();
        while let Some((left, left_end, right, right_end)) = ranges.pop() {
            let (mut best_left, mut best_right, mut best_len) = (left, right, 0);
            for i in left..left_end {
                if let Some(positions) = candidate.positions.get(&self.chars[i]) {
                    let start = positions.partition_point(|&pos| pos < right);
                    for &j in positions[start..]
                        .iter()
                        .take_while(|&&pos| pos < right_end)
                    {
                        let len = previous[j] + 1;
                        current[j + 1] = len;
                        if len > best_len {
                            (best_left, best_right, best_len) = (i + 1 - len, j + 1 - len, len);
                        }
                    }
                }
                if i > left
                    && let Some(positions) = candidate.positions.get(&self.chars[i - 1])
                {
                    let start = positions.partition_point(|&pos| pos < right);
                    for &j in positions[start..]
                        .iter()
                        .take_while(|&&pos| pos < right_end)
                    {
                        previous[j + 1] = 0;
                    }
                }
                std::mem::swap(&mut previous, &mut current);
            }
            previous.fill(0);
            if best_len == 0 {
                continue;
            }
            matches += best_len;
            if left < best_left && right < best_right {
                ranges.push((left, best_left, right, best_right));
            }
            let (after_left, after_right) = (best_left + best_len, best_right + best_len);
            if after_left < left_end && after_right < right_end {
                ranges.push((after_left, left_end, after_right, right_end));
            }
        }
        matches
    }
}

/// The requests, and whether they came from the columns of a CSV.
fn request_lines(text: &str) -> Result<(Vec<String>, bool)> {
    let plain_lines = || {
        let lines: Vec<_> = text
            .split([
                '\n', '\r', '\u{0b}', '\u{0c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}',
                '\u{2029}',
            ])
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .take(MAX_REQUESTS + 1)
            .map(|line| line.trim_start_matches('\u{feff}').to_owned())
            .collect();
        ensure!(
            lines.len() <= MAX_REQUESTS,
            "Match up to 300 requests at a time."
        );
        Ok((lines, false))
    };
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .trim(csv::Trim::All)
        .from_reader(text.trim_start().as_bytes());
    let Ok(header) = reader.headers() else {
        return plain_lines();
    };
    let artist = header
        .iter()
        .position(|column| normalize(column) == "artist");
    let title = header
        .iter()
        .position(|column| normalize(column) == "title");
    let (Some(artist), Some(title)) = (artist, title) else {
        return plain_lines();
    };
    let mut requests = Vec::new();
    for record in reader.records() {
        let Ok(record) = record else {
            return plain_lines();
        };
        if let (Some(artist), Some(title)) = (record.get(artist), record.get(title))
            && !title.trim().is_empty()
        {
            requests.push(format!("{artist} - {title}"));
            ensure!(
                requests.len() <= MAX_REQUESTS,
                "Match up to 300 requests at a time."
            );
        }
    }
    Ok((requests, true))
}

fn match_set_list(tracks: &[Value], payload: &Value) -> Result<Value> {
    let text = input_text(payload, "text");
    ensure!(
        text.chars().count() <= 100_000,
        "The set list is too large."
    );
    Ok(match_lines(tracks, request_lines(&text)?.0))
}

/// The entry names of an M3U playlist: the EXTINF title, or else the file name.
fn m3u_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut named = false;
    for line in text.lines().map(str::trim) {
        if let Some(info) = line.strip_prefix("#EXTINF:") {
            if let Some((_, name)) = info.split_once(',') {
                named = !name.trim().is_empty();
                if named {
                    lines.push(name.trim());
                }
            }
        } else if !line.is_empty() && !line.starts_with('#') {
            if !named {
                let file = line.rsplit(['/', '\\']).next().unwrap_or(line);
                lines.push(file.rsplit_once('.').map_or(file, |(stem, _)| stem));
            }
            named = false;
        }
    }
    lines
}

/// Like `matchSetList`, for a whole tracklist in playing order. Each result also keeps the
/// `line` as given; `query` is what is left after the tracklist decoration.
fn match_tracklist(tracks: &[Value], payload: &Value) -> Result<Value> {
    let text = payload["text"].as_str().context("Paste a tracklist.")?;
    ensure!(
        text.chars().count() <= 100_000,
        "The set list is too large."
    );
    let text = text.trim_start_matches('\u{feff}').trim_start();
    if text.starts_with("#EXTM3U") || text.starts_with("#EXTINF:") {
        let lines = m3u_lines(text);
        ensure!(
            lines.len() <= MAX_REQUESTS,
            "Match up to 300 requests at a time."
        );
        let lines: Vec<_> = lines.into_iter().map(str::to_owned).collect();
        return Ok(with_lines(match_lines(tracks, lines.clone()), lines));
    }
    let (lines, structured) = request_lines(text)?;
    if structured {
        return Ok(with_lines(match_lines(tracks, lines.clone()), lines));
    }
    let strip = |line: &str| {
        let mut query = line;
        while let Some(prefix) = TRACKLIST_PREFIX.find(query) {
            query = &query[prefix.end()..];
        }
        query.trim().to_owned()
    };
    let (lines, mut queries): (Vec<_>, Vec<_>) = lines
        .into_iter()
        .filter_map(|line| {
            let query = strip(&line);
            (!query.is_empty()).then_some((line, query))
        })
        .unzip();
    let numbered = queries
        .iter()
        .filter(|query| BARE_NUMBER.is_match(query))
        .count();
    if numbered > 1 && numbered * 2 >= queries.len() {
        for query in &mut queries {
            if let Some(parts) = BARE_NUMBER.captures(query) {
                *query = strip(&parts[1]);
            }
        }
    }
    Ok(with_lines(match_lines(tracks, queries), lines))
}

fn with_lines(mut results: Value, lines: Vec<String>) -> Value {
    for (result, line) in results.as_array_mut().into_iter().flatten().zip(lines) {
        result["line"] = json!(line);
    }
    results
}

fn match_lines(tracks: &[Value], lines: Vec<String>) -> Value {
    if lines.is_empty() {
        return json!([]);
    }
    let mut catalog = Vec::new();
    let mut index: HashMap<_, Vec<usize>> = HashMap::new();
    for item in tracks {
        if truthy(&item["archived"]) {
            continue;
        }
        let title = normalize(field(item, "title"));
        if title.is_empty() {
            continue;
        }
        let artist = normalize(field(item, "artist"));
        let full = SearchText::new(format!("{artist} {title}").trim().to_owned());
        let reverse = SearchText::new(format!("{title} {artist}").trim().to_owned());
        for gram in grams(&full.chars) {
            index.entry(gram).or_default().push(catalog.len());
        }
        catalog.push((item, SearchText::new(title), full, reverse));
    }
    let results: Vec<_> = lines.into_par_iter().map(|line| {
        let query = SearchText::new(normalize(&REQUEST_NUMBER.replace(&line, "")));
        let mut shared: HashMap<usize, usize> = HashMap::new();
        for gram in grams(&query.chars) {
            if let Some(candidates) = index.get(&gram) {
                for &candidate in candidates {
                    *shared.entry(candidate).or_default() += 1;
                }
            }
        }
        let mut candidates: Vec<_> = shared.into_iter().collect();
        let rank = |&(index, count): &(usize, usize)| (std::cmp::Reverse(count), index);
        if candidates.len() > 2000 {
            candidates.select_nth_unstable_by_key(2000, rank);
            candidates.truncate(2000);
        }
        candidates.sort_unstable_by_key(rank);
        let mut options: Vec<_> = candidates.into_iter().filter_map(|(n, _)| {
            let (item, title, full, reverse) = &catalog[n];
            let score = query.score(title).max(query.score(full)).max(query.score(reverse));
            (score >= 0.66).then_some((item, score))
        }).collect();
        options.sort_by(|(a, a_score), (b, b_score)| {
            b_score.total_cmp(a_score)
                .then_with(|| truthy(&a["missing"]).cmp(&truthy(&b["missing"])))
                .then_with(|| field(a, "title").cmp(field(b, "title")))
        });
        let alternatives: Vec<_> = options.iter().skip(1).take(3).map(|(track, score)| json!({"track": track, "confidence": round(*score)})).collect();
        json!({"query": line, "track": options.first().map(|&(track, _)| track), "confidence": options.first().map(|&(_, score)| round(score)), "alternatives": alternatives})
    }).collect();
    Value::Array(results)
}

pub fn dispatch(library: &Library, action: &str, payload: &Value) -> Result<Value> {
    match action {
        "applyRecipe" => {
            let tracks = library.dispatch(
                "updateTrackChanges",
                &json!({"updates": payload["updates"]}),
            )?;
            Ok(
                json!({"updated": tracks.as_array().context("Invalid track update response.")?.len()}),
            )
        }
        "saveMatchedPlaylist" => library.dispatch(
            "createPlaylist",
            &json!({"name": payload["name"], "trackIds": payload["trackIds"]}),
        ),
        "previewRecipe" | "mixableTracks" | "matchSetList" | "matchTracklist" => {
            let tracks = library.lightweight_tracks()?;
            if action == "previewRecipe" {
                return recipe_preview(&tracks, payload);
            }
            let summary: Vec<_> = tracks
                .iter()
                .map(|track| {
                    Value::Object(
                        SUMMARY_FIELDS
                            .iter()
                            .map(|&key| (key.to_owned(), track[key].clone()))
                            .collect(),
                    )
                })
                .collect();
            match action {
                "mixableTracks" => mixable_tracks(&summary, payload),
                "matchTracklist" => match_tracklist(&summary, payload),
                _ => match_set_list(&summary, payload),
            }
        }
        _ => bail!("Unknown library tool: {action}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracks() -> Vec<Value> {
        vec![
            json!({"id":"first","title": "01 - Slow_Dance https://example.test", "artist": "Dusk Hárbor", "bpm": 124, "key":"Amin"}),
            json!({"id":"second","title":"River Glow","artist":"Coastal Signal","bpm":61,"key":"8B"}),
            json!({"id":"third","title":"Second Light","artist":"Tape Relay","bpm":125,"key":"11A"}),
        ]
    }

    #[test]
    fn cleans_metadata_and_matches_csv_requests() -> Result<()> {
        let mut tracks = tracks();
        let changes = recipe_preview(&tracks, &json!({"operation":"clean"}))?;
        assert_eq!(changes[0]["before"]["title"], tracks[0]["title"]);
        assert_eq!(changes[0]["changes"]["title"], "Slow Dance");
        tracks[0]["title"] = changes[0]["changes"]["title"].clone();

        let matches = match_set_list(
            &tracks,
            &json!({"text": "Artist,Title\nCoastal Signal,Rivr Glow\nDusk Harbor,Slow Dance\nUnknown,Missing request"}),
        )?;
        assert_eq!(matches[0]["track"]["id"], "second");
        assert_eq!(matches[1]["track"]["id"], "first");
        assert_eq!(matches[1]["confidence"].as_f64(), Some(1.));
        assert!(matches[2]["track"].is_null());
        assert_eq!(
            request_lines("Artist,Title\r\n\"Dusk, Harbor\",\"Slow\r\nDance\"\r\n")?.0,
            vec!["Dusk, Harbor - Slow\r\nDance"]
        );
        assert_eq!(
            request_lines(&format!("Artist,Title\n{}", "A,B\n".repeat(300)))?
                .0
                .len(),
            300
        );
        assert!(request_lines(&format!("Artist,Title\n{}", "A,B\n".repeat(301))).is_err());
        Ok(())
    }

    #[test]
    fn strips_tracklist_decoration() -> Result<()> {
        let queries = |text: &str| -> Result<Vec<String>> {
            Ok(match_tracklist(&[], &json!({ "text": text }))?
                .as_array()
                .unwrap()
                .iter()
                .map(|item| item["query"].as_str().unwrap().to_owned())
                .collect())
        };
        assert_eq!(
            queries(
                "1. Dusk - One\n02) [00:05:10] Dusk - Two\n12:34 Dusk - Three\n\
                 [01:02:33] w/ Dusk - Four\n  w/ Dusk - Five\n(1:02) - Dusk - Six\n\n04.\n12:34\n"
            )?,
            ["One", "Two", "Three", "Four", "Five", "Six"]
            .map(|title| format!("Dusk - {title}"))
        );
        assert_eq!(
            queries("01 Dusk - One\n02 [05:10] Dusk - Two\n3 - Dusk - Three\nw/ Dusk - Four")?,
            ["One", "Two", "Three", "Four"].map(|title| format!("Dusk - {title}"))
        );
        // Files with fields of their own are taken as they are.
        assert_eq!(
            queries("Artist,Title\n03 Greedo,Substance\n04 Limited,W/O You")?,
            ["03 Greedo - Substance", "04 Limited - W/O You"]
        );
        assert_eq!(
            queries("#EXTM3U\n#EXTINF:1,12:51 - The Strokes\na.mp3")?,
            ["12:51 - The Strokes"]
        );
        // Numbers that are part of a name stay.
        for name in [
            "69 - Desire",
            "311 - Amber",
            "03 Greedo - Substance",
            "w/o You - Live",
            "12:51pm - Dusk",
        ] {
            assert_eq!(queries(name)?, [name]);
            assert_eq!(queries(&format!("{name}\nDusk - One\nDusk - Two"))?[0], name);
        }
        assert_eq!(
            queries("2 Unlimited - Get Ready\n808 State - Pacific\n1.5 Step - Go")?,
            [
                "2 Unlimited - Get Ready",
                "808 State - Pacific",
                "1.5 Step - Go"
            ]
        );
        assert_eq!(
            queries(
                "\u{feff}#EXTM3U\r\n#EXTINF:301,Dusk - One\r\n/music/a.mp3\r\n\
                 C:\\Music\\Dusk - Two.flac\r\n"
            )?,
            ["Dusk - One", "Dusk - Two"]
        );
        assert!(match_tracklist(&[], &json!({"text": 5})).is_err());
        assert!(match_tracklist(&[], &json!({"text": "a\n".repeat(301)})).is_err());
        Ok(())
    }

    #[test]
    fn finds_relative_keys_at_double_time() -> Result<()> {
        let matches = mixable_tracks(&tracks(), &json!({"id":"first","tolerance":4}))?;
        assert_eq!(matches.as_array().unwrap().len(), 1);
        assert_eq!(matches[0]["track"]["id"], "second");
        assert_eq!(matches[0]["keyMatch"], "Relative key");
        assert_eq!(matches[0]["effectiveBpm"].as_f64(), Some(122.));
        Ok(())
    }
}
