use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path, PathBuf};
use unicode_casefold::UnicodeCaseFold;

use crate::platform::{Canonical, is_local, local_file};
use crate::tools::{matches_words, same_key, wheel_code};

pub(super) const STRING_FIELDS: &[&str] = &[
    "title",
    "artist",
    "album",
    "albumArtist",
    "genre",
    "key",
    "comment",
    "label",
    "remixer",
    "composer",
    "grouping",
    "color",
    "mix",
    "addedAt",
];
pub(super) const NUMBER_FIELDS: &[&str] = &[
    "bpm",
    "duration",
    "rating",
    "year",
    "trackNumber",
    "sampleRate",
    "bitrate",
];
const ARRAY_FIELDS: &[&str] = &["cues", "grid", "tags", "peaks", "waveform"];
const DEFAULT_COLUMNS: &[&str] = &["waveform", "bpm", "key", "rating", "genre", "duration"];
const COLUMNS: &[&str] = &[
    "waveform",
    "bpm",
    "key",
    "rating",
    "genre",
    "duration",
    "artist",
    "tags",
    "cueCount",
    "album",
    "albumArtist",
    "year",
    "comment",
    "label",
    "remixer",
    "composer",
    "grouping",
    "mix",
    "trackNumber",
    "addedAt",
    "audioSpecs",
    "energyLevel",
    "vibes",
];

pub(super) type Vocabulary = BTreeMap<String, String>;
pub(super) type Object = Map<String, Value>;

pub const AUDIO_EXTENSIONS: &[&str] = &[
    "aac", "aif", "aiff", "alac", "flac", "m4a", "mp3", "mp4", "ogg", "opus", "wav", "wave", "wma",
];

pub fn is_audio(path: impl AsRef<Path>) -> bool {
    path.as_ref()
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|ext| {
            AUDIO_EXTENSIONS
                .iter()
                .any(|allowed| ext.eq_ignore_ascii_case(allowed))
        })
}

pub fn path(value: &Value) -> Result<PathBuf> {
    let name = value
        .as_str()
        .filter(|name| !name.trim().is_empty())
        .context("Choose a local file or folder.")?;
    ensure!(!name.contains('\0'), "Choose a valid local file or folder.");
    let input = if name == "~" || name.starts_with("~/") {
        dirs_home()?.join(name.strip_prefix("~/").unwrap_or(""))
    } else {
        PathBuf::from(name)
    };
    let absolute = if input.is_absolute() {
        input
    } else {
        std::env::current_dir()?.join(input)
    };
    if let Ok(canonical) = absolute.canonical() {
        return Ok(canonical);
    }
    // Interchange entries can represent offline files. Resolve existing ancestors
    // and symlinks, then append the unresolved components.
    let mut resolved = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::ParentDir => {
                resolved.pop();
            }
            std::path::Component::CurDir => {}
            _ => {
                resolved.push(component);
                // On Windows a drive without its root is the current folder there.
                if resolved.has_root()
                    && let Ok(canonical) = resolved.canonical()
                {
                    resolved = canonical;
                }
            }
        }
    }
    Ok(resolved)
}

fn dirs_home() -> Result<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .context("The home folder is unavailable.")
}

/// On Windows, a path from a Mac or Linux. It names a file that is not here, and stays as it is,
/// as a Windows path does elsewhere.
pub(crate) fn is_posix_path(name: &str) -> bool {
    cfg!(windows) && name.starts_with('/') && !name.starts_with("//")
}

fn is_windows_path(name: &str) -> bool {
    let bytes = name.as_bytes();
    (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\'))
        || (name.starts_with("\\\\")
            && name[2..]
                .split(['/', '\\'])
                .filter(|p| !p.is_empty())
                .count()
                >= 2)
}

pub(super) fn valid_catalog_path(name: &str) -> bool {
    !name.contains('\0') && (Path::new(name).is_absolute() || is_windows_path(name) || is_posix_path(name))
}

pub(super) fn catalog_path(value: &Value) -> Result<String> {
    if let Some(name) = value.as_str()
        && !cfg!(windows)
        && is_windows_path(name)
        && !name.contains('\0')
    {
        return Ok(name.replace('/', "\\"));
    }
    if let Some(name) = value.as_str()
        && is_posix_path(name)
        && !name.contains('\0')
    {
        return Ok(name.to_owned());
    }
    if let Some(name) = value.as_str()
        && cfg!(windows)
    {
        // Such as `C:a.mp3` or `\a.mp3`. They mean another file whenever the folder changes.
        let name = Path::new(name);
        let partial = !name.is_absolute()
            && matches!(name.components().next(), Some(Component::Prefix(_) | Component::RootDir));
        ensure!(!partial, "Choose the full path of a file, with its drive and folders.");
    }
    path_string(&path(value)?)
}

pub(super) fn path_string(path: &Path) -> Result<String> {
    Ok(path
        .to_str()
        .context("OpenLib requires Unicode file paths.")?
        .to_owned())
}

pub type FileSignature = [i64; 5];

/// Of the file itself, also where it is a link.
#[cfg(unix)]
pub fn file_signature(path: impl AsRef<Path>) -> Option<FileSignature> {
    signature_from_metadata(&path.as_ref().symlink_metadata().ok()?)
}

/// Of what the path leads to.
#[cfg(unix)]
pub(crate) fn target_signature(path: &Path) -> Option<FileSignature> {
    if !is_local(path) {
        return None;
    }
    signature_from_metadata(&path.metadata().ok()?)
}

#[cfg(unix)]
pub(crate) fn open_signature(file: &std::fs::File) -> Option<FileSignature> {
    signature_from_metadata(&file.metadata().ok()?)
}

#[cfg(unix)]
fn signature_from_metadata(info: &std::fs::Metadata) -> Option<FileSignature> {
    use std::os::unix::fs::MetadataExt;
    Some([
        info.dev() as i64,
        info.ino() as i64,
        info.size() as i64,
        info.mtime() * 1_000_000_000 + info.mtime_nsec(),
        info.ctime() * 1_000_000_000 + info.ctime_nsec(),
    ])
}

#[cfg(windows)]
pub fn file_signature(path: impl AsRef<Path>) -> Option<FileSignature> {
    open_signature(&crate::platform::open_for_details(path.as_ref(), false).ok()?)
}

#[cfg(windows)]
pub(crate) fn target_signature(path: &Path) -> Option<FileSignature> {
    if !is_local(path) {
        return None;
    }
    open_signature(&crate::platform::open_for_details(path, true).ok()?)
}

/// Windows tells the volume and the file number only to who has the file open.
#[cfg(windows)]
pub(crate) fn open_signature(file: &std::fs::File) -> Option<FileSignature> {
    let info = file.metadata().ok()?;
    let details = crate::platform::details(file).ok()?;
    let modified = info.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some([
        details.volume.into(),
        details.index as i64,
        info.len() as i64,
        modified.as_nanos() as i64,
        details.changed,
    ])
}

pub(super) fn list<'a>(value: &'a Value, label: &str) -> Result<&'a [Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .with_context(|| format!("{label} must be a list."))
}

pub(super) fn optional_list<'a>(value: Option<&'a Value>, label: &str) -> Result<&'a [Value]> {
    value.map_or(Ok(&[]), |value| list(value, label))
}

pub(super) fn id(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|value| !value.is_empty())
        .context("A valid identifier is required.")
}

pub(crate) fn unique_ids(values: &[Value]) -> Result<Vec<&str>> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for entry in values {
        let entry = id(entry)?;
        if seen.insert(entry) {
            ids.push(entry);
        }
    }
    Ok(ids)
}

pub(super) fn text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(value) => value.trim().to_owned(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        _ => value.to_string(),
    }
}

pub(crate) fn fold(value: &str) -> String {
    value.case_fold().collect()
}

pub(super) fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Bool(value) => Some(u8::from(*value).into()),
        Value::String(value) => value.trim().parse().ok(),
        _ => value.as_f64(),
    }
    .filter(|value| value.is_finite())
}

pub(super) fn empty(value: &Value) -> bool {
    value.is_null() || value.as_str() == Some("") || value.as_array().is_some_and(Vec::is_empty)
}

pub(super) fn truthy(value: &Value) -> bool {
    match value {
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() != Some(0.0),
        Value::Object(value) => !value.is_empty(),
        _ => !empty(value),
    }
}

pub(super) fn equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => {
            a == b || ((a.is_f64() || b.is_f64()) && a.as_f64() == b.as_f64())
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| equal(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(k, a)| b.get(k).is_some_and(|b| equal(a, b)))
        }
        _ => left == right,
    }
}

pub(super) fn tag_name(value: &Value) -> String {
    text(value).split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn tags(value: &Value, vocabulary: &mut Vocabulary) -> Result<Vec<String>> {
    let items = match value {
        Value::Null => return Ok(Vec::new()),
        Value::String(value) => value.split(',').map(Value::from).collect::<Vec<_>>(),
        _ => list(value, "tags")?.to_vec(),
    };
    let mut seen = HashSet::new();
    let mut cleaned = Vec::new();
    for item in &items {
        let tag = tag_name(item);
        let key = fold(&tag);
        if !tag.is_empty() && seen.insert(key.clone()) {
            cleaned.push(vocabulary.entry(key).or_insert(tag).clone());
        }
    }
    Ok(cleaned)
}

pub(super) fn track_changes(values: &Value, vocabulary: &mut Vocabulary) -> Result<Object> {
    let values = values
        .as_object()
        .context("Track changes must be an object.")?;
    let mut result = Object::new();
    for (key, value) in values {
        let field = key.as_str();
        let cleaned = if STRING_FIELDS.contains(&field) {
            if field == "comment" && value.is_string() {
                value.clone()
            } else {
                json!(text(value))
            }
        } else if NUMBER_FIELDS.contains(&field) {
            match number(value) {
                Some(number) => json!(number),
                None if value.is_null() || value.as_str() == Some("") => Value::Null,
                None => bail!("{key} must be a finite number."),
            }
        } else if ARRAY_FIELDS.contains(&field) {
            if field == "tags" {
                json!(tags(value, vocabulary)?)
            } else if value.is_null() {
                json!([])
            } else {
                json!(list(value, key)?)
            }
        } else if field == "energyManual" {
            super::energy::manual_edit(value)?
        } else if matches!(field, "archived" | "incoming" | "energyReference") {
            json!(truthy(value))
        } else {
            continue;
        };
        result.insert(key.clone(), cleaned);
    }
    Ok(result)
}

pub(super) fn merge(value: &Value, updates: Object) -> Value {
    let mut result = value.as_object().cloned().unwrap_or_default();
    result.extend(updates);
    super::energy::tidy(&mut result);
    Value::Object(result)
}

pub(super) fn new_track(path: &str, values: &Value, vocabulary: &mut Vocabulary) -> Result<Value> {
    // Imported Windows paths may be offline on this operating system.
    let file_name = if is_windows_path(path) {
        path.rsplit(['/', '\\']).next().unwrap_or(path)
    } else {
        path
    };
    let title = Path::new(file_name)
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let base = json!({
        "id": uuid::Uuid::new_v4().simple().to_string(), "path": path, "title": title,
        "artist": "", "album": "", "genre": "", "bpm": null, "key": "", "duration": null,
        "rating": null, "cues": [], "grid": [], "tags": [], "archived": false, "comment": "",
        "year": null, "incoming": false, "addedAt": chrono::Utc::now().to_rfc3339()
    });
    Ok(merge(&base, track_changes(values, vocabulary)?))
}

pub(crate) fn public_track(mut track: Value) -> Value {
    let missing = track["path"].as_str().is_none_or(|name| !local_file(Path::new(name)));
    track["missing"] = json!(missing);
    track
}

pub(super) fn table_preferences(raw: &Value) -> Value {
    let mut order = Vec::new();
    if let Some(columns) = raw["order"].as_array() {
        for value in columns {
            let name = text(value);
            if let Some(&column) = COLUMNS.iter().find(|&&column| column == name)
                && !order.contains(&column)
            {
                order.push(column);
            }
        }
    }
    // A layout saved before the waveform column existed gets it once, in front,
    // taking over from the artist column (the artist then sits under the title).
    let adds_waveform = (raw["order"].is_array() || raw["visible"].is_array())
        && !order.contains(&"waveform");
    if adds_waveform {
        order.insert(0, "waveform");
    }
    for &column in COLUMNS {
        if !order.contains(&column) {
            order.push(column);
        }
    }
    let requested = raw["visible"]
        .as_array()
        .map(|items| items.iter().map(text).collect::<HashSet<_>>());
    let visible: Vec<_> = order
        .iter()
        .filter(|&&column| {
            if adds_waveform && matches!(column, "waveform" | "artist") {
                return column == "waveform";
            }
            requested.as_ref().map_or_else(
                || DEFAULT_COLUMNS.contains(&column),
                |set| set.contains(column),
            )
        })
        .copied()
        .collect();
    let density = if text(&raw["density"]).eq_ignore_ascii_case("compact") {
        "compact"
    } else {
        "default"
    };
    let widths = std::iter::once("title")
        .chain(COLUMNS.iter().copied())
        .filter_map(|column| {
            let width = raw["widths"][column].as_f64()?;
            let minimum = if column == "title" { 128.0 } else { 48.0 };
            Some((
                column.to_owned(),
                json!(width.round().clamp(minimum, 2400.0) as u16),
            ))
        })
        .collect::<Object>();
    json!({"visible": visible, "order": order, "density": density, "widths": widths})
}

/// What can stand in the filter row, in the standard order. The key filter waits to be pinned.
const FILTER_PINS: &[&str] = &[
    "energy", "rating", "bpm", "key", "genre", "tags", "vibe", "prep",
];
const MAX_BPM_RANGES: usize = 20;

/// The pinned filters in the user's order, and the BPM ranges to choose from as `[from, to]`
/// with null for an open end. No ranges means the standard ones.
pub(super) fn filter_row(raw: &Value) -> Value {
    let pins: Vec<&str> = match raw["pins"].as_array() {
        Some(wanted) => {
            let mut pins = Vec::new();
            for value in wanted {
                if let Some(&pin) = FILTER_PINS.iter().find(|&&pin| value == pin)
                    && !pins.contains(&pin)
                {
                    pins.push(pin);
                }
            }
            pins
        }
        None => FILTER_PINS.iter().copied().filter(|&pin| pin != "key").collect(),
    };
    let mut ranges: Vec<Value> = Vec::new();
    for range in raw["bpmRanges"].as_array().into_iter().flatten() {
        let end = |index: usize| {
            range[index]
                .as_f64()
                .filter(|bpm| (1.0..=999.0).contains(bpm))
        };
        let (from, to) = (end(0), end(1));
        let real = match (from, to) {
            (Some(from), Some(to)) => from < to,
            // An end that is there but means nothing would open the range by mistake.
            _ => from.or(to).is_some() && (from.is_some() || range[0].is_null()) && (to.is_some() || range[1].is_null()),
        };
        let range = json!([from, to]);
        if real && !ranges.contains(&range) && ranges.len() < MAX_BPM_RANGES {
            ranges.push(range);
        }
    }
    json!({"pins": pins, "bpmRanges": ranges})
}

pub const MAX_WORD_NAME: usize = 24;
pub const MAX_WORD_SENTENCE: usize = 100;

/// What the stars say, how well the crowd knows a track, from one star to five.
pub const RATING_WORDS: [(&str, &str); 5] = [
    ("Deep cut", "Few will recognize it."),
    ("Niche", "Fans of the style know it."),
    ("Familiar", "Part of the room knows the hook."),
    ("Hit", "Most recognize it quickly."),
    ("Anthem", "The whole room sings along."),
];
/// What a track does to the floor, two energy levels each, from 1–2 to 9–10.
pub const ENERGY_WORDS: [(&str, &str); 5] = [
    ("Chill", "Rest and conversation, little dancing."),
    ("Warm-up", "Swaying, the first people step onto the floor."),
    ("Groove", "Steady dancing at a moderate pace."),
    ("High energy", "Intense dancing, a busy floor."),
    ("Peak", "Jumping, shouting or a loud singalong."),
];

/// The words of both scales as `{"rating": [{"name", "sentence"}; 5], "energy": …}`. Whatever is
/// empty, too long or missing says the standard.
pub(super) fn scale_words(raw: &Value) -> Value {
    let scale = |id: &str, standard: &[(&str, &str)]| -> Vec<Value> {
        let word = |value: &Value, standard: &str, limit: usize| {
            Some(one_line(value))
                .filter(|word| !word.is_empty() && word.chars().count() <= limit)
                .unwrap_or_else(|| standard.to_owned())
        };
        standard
            .iter()
            .enumerate()
            .map(|(step, (name, sentence))| {
                let own = &raw[id][step];
                json!({
                    "name": word(&own["name"], name, MAX_WORD_NAME),
                    "sentence": word(&own["sentence"], sentence, MAX_WORD_SENTENCE),
                })
            })
            .collect()
    };
    json!({"rating": scale("rating", &RATING_WORDS), "energy": scale("energy", &ENERGY_WORDS)})
}

/// Refuses words that are too long, so that nothing the user typed is dropped in silence.
pub(super) fn checked_scale_words(raw: &Value) -> Result<Value> {
    for id in ["rating", "energy"] {
        for own in raw[id].as_array().into_iter().flatten() {
            for (field, what, limit) in [
                ("name", "name", MAX_WORD_NAME),
                ("sentence", "sentence", MAX_WORD_SENTENCE),
            ] {
                let word = one_line(&own[field]);
                ensure!(
                    word.chars().count() <= limit,
                    "The {what} “{word}” is too long. Use at most {limit} characters."
                );
            }
        }
    }
    Ok(scale_words(raw))
}

fn one_line(value: &Value) -> String {
    text(value).split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) const RULE_OPERATORS: &[&str] = &[
    "contains",
    "is",
    "exact",
    "isNot",
    "startsWith",
    "endsWith",
    "empty",
    "notEmpty",
    "lt",
    "lte",
    "gt",
    "gte",
    "between",
];

pub(super) fn matches_rule(track: &Value, rule: &Value) -> bool {
    let Some(field) = rule["field"].as_str() else {
        return false;
    };
    let (current, expected) = (&track[field], &rule["value"]);
    let op = rule["operator"].as_str().unwrap_or_default();
    if field == "trackSearch" {
        let fields = ["title", "artist", "album", "genre", "key", "comment"];
        let haystack = fields
            .into_iter()
            .map(|field| text(&track[field]))
            .chain(track["tags"].as_array().into_iter().flatten().map(text))
            .chain(track["key"].as_str().and_then(wheel_code))
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        let (key, query) = (text(&track["key"]), text(expected).to_lowercase());
        return op == "contains"
            && matches_words(&haystack, &key, &query.split_whitespace().collect::<Vec<_>>());
    }
    if field == "prepStatus" {
        return op == "is"
            && match expected.as_str() {
                Some("unanalyzed") => !truthy(&track["hasPeaks"]) && empty(&track["peaks"]),
                Some("cues") => !empty(&track["cues"]),
                Some("nocues") => empty(&track["cues"]),
                _ => false,
            };
    }
    if field == "vibes" {
        let has = current
            .as_array()
            .is_some_and(|vibes| vibes.contains(expected));
        return match op {
            "contains" | "is" => has,
            // Not knowing how a track sounds is not the same as it sounding different.
            "isNot" => !current.is_null() && !has,
            "empty" => empty(current),
            "notEmpty" => !empty(current),
            _ => false,
        };
    }
    // Not knowing the energy of a track is not the same as it being different.
    if field == "energyLevel" && op == "isNot" && current.is_null() {
        return false;
    }
    match op {
        "exact" => current
            .as_str()
            .zip(expected.as_str())
            .is_some_and(|(left, right)| left == right),
        "empty" => empty(current),
        "notEmpty" => !empty(current),
        "between" => {
            let (Some(value), Some([low, high])) =
                (number(current), expected.as_array().map(Vec::as_slice))
            else {
                return false;
            };
            matches!((number(low), number(high)), (Some(low), Some(high)) if low <= value && value <= high)
        }
        "lt" | "lte" | "gt" | "gte" => {
            let (Some(value), Some(target)) = (number(current), number(expected)) else {
                return false;
            };
            match op {
                "lt" => value < target,
                "lte" => value <= target,
                "gt" => value > target,
                _ => value >= target,
            }
        }
        "is" | "isNot" => {
            let right = fold(&text(expected));
            let same = if let Some(items) = current.as_array() {
                items.iter().any(|item| fold(&text(item)) == right)
            } else if (NUMBER_FIELDS.contains(&field) || field == "energyLevel")
                && number(current).is_some()
                && number(expected).is_some()
            {
                number(current) == number(expected)
            } else {
                fold(&text(current)) == right
                    || field == "key" && same_key(&text(current), &text(expected))
            };
            same == (op == "is")
        }
        "contains" | "startsWith" | "endsWith" => {
            let left = fold(&text(current));
            let right = fold(&text(expected));
            let matches = |left: &str| match op {
                "contains" => left.contains(&right),
                "startsWith" => left.starts_with(&right),
                _ => left.ends_with(&right),
            };
            // Keys also match as the wheel code the table shows. A lone letter stays
            // plain text: "A" is as likely to mean the inner wheel as A major.
            matches(&left)
                || field == "key"
                    && (wheel_code(&left).is_some_and(|code| matches(&fold(&code)))
                        || right.chars().count() > 1 && same_key(&left, &right))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_rules_accept_any_notation() {
        let track = json!({"title": "One", "key": "Bm"});
        let is = |value| json!({"field": "key", "operator": "is", "value": value});
        assert!(matches_rule(&track, &is("10A")));
        assert!(matches_rule(&track, &is("bm")));
        assert!(!matches_rule(&track, &is("10B")));
        assert!(!matches_rule(&track, &json!({"field": "key", "operator": "isNot", "value": "10a"})));
        assert!(matches_rule(
            &track,
            &json!({"field": "trackSearch", "operator": "contains", "value": "one 10a"}),
        ));
        assert!(!matches_rule(&json!({"key": ""}), &is("10A")));

        let rule = |field, operator, value| json!({"field": field, "operator": operator, "value": value});
        assert!(matches_rule(&track, &rule("key", "contains", "10A")));
        assert!(matches_rule(&track, &rule("key", "endsWith", "A")));
        assert!(!matches_rule(&track, &rule("key", "exact", "10A")));
        let coded = json!({"title": "Two", "key": "1A"});
        for name in ["Abm", "G#m", "A flat minor", "g sharp minor"] {
            assert!(matches_rule(&coded, &rule("key", "is", name)), "{name}");
            assert!(matches_rule(&coded, &rule("trackSearch", "contains", name)), "{name}");
        }
        assert!(matches_rule(&coded, &rule("trackSearch", "contains", "two abm")));
        assert!(!matches_rule(&coded, &rule("trackSearch", "contains", "two bm")));
        assert!(matches_rule(&coded, &rule("trackSearch", "contains", "two A flat minor")));
        let major = json!({"title": "Two", "key": "8B"});
        assert!(!matches_rule(&major, &rule("trackSearch", "contains", "two c")));
    }

    #[test]
    fn vibe_rules_match_whole_ids() {
        let track = json!({"vibes": ["dark", "custom:ab"]});
        let rule = |operator, value| json!({"field": "vibes", "operator": operator, "value": value});
        assert!(matches_rule(&track, &rule("contains", "custom:ab")));
        assert!(!matches_rule(&track, &rule("contains", "custom:a")));
        assert!(matches_rule(&track, &rule("isNot", "custom:a")));
        assert!(!matches_rule(&json!({"vibes": null}), &rule("isNot", "dark")));
        assert!(matches_rule(&json!({"vibes": null}), &rule("empty", "")));
    }

    #[test]
    fn saved_layouts_gain_the_waveform_column_once() {
        let migrated = table_preferences(&json!({
            "order": ["genre", "artist", "bpm", "tags"],
            "visible": ["artist", "genre", "tags"],
        }));
        assert_eq!(migrated["order"][0], "waveform");
        assert_eq!(migrated["order"][1], "genre");
        assert_eq!(migrated["visible"], json!(["waveform", "genre", "tags"]));

        // Once the column is known, the user's choices stand.
        let mut chosen = migrated.clone();
        chosen["visible"] = json!(["artist", "genre"]);
        let kept = table_preferences(&chosen);
        assert_eq!(kept["visible"], json!(["genre", "artist"]));
        assert_eq!(kept["order"], migrated["order"]);

        let fresh = table_preferences(&Value::Null);
        assert_eq!(fresh["visible"], json!(DEFAULT_COLUMNS));
    }
}
