use crate::library::{Library, is_posix_path};
use crate::platform::{Canonical, local_file};
use anyhow::{Context, Result, bail, ensure};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;
use uuid::Uuid;

mod columns;
mod structured;

pub(crate) use columns::{choices as export_choices, preferences as export_preferences};
use columns::Csv;

const FIELDS: &[&str] = &[
    "title", "artist", "album", "genre", "bpm", "key", "duration", "year", "comment", "rating",
];
const URI_ESCAPE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'/')
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');
const WINDOWS_URI_ESCAPE: &AsciiSet = &URI_ESCAPE.remove(b':');
type Documents = (Vec<Value>, Vec<Value>);

pub(super) fn arr(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}
pub(super) fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}
pub(super) fn string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(value) => value.clone(),
        _ => value.to_string(),
    }
}
pub(super) fn num(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .filter(|value| value.is_finite())
}
pub(super) fn n(value: &Value) -> f64 {
    num(value).unwrap_or_default()
}
pub(super) fn parse(value: Option<&str>) -> Option<f64> {
    value?
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}
pub(super) fn id() -> String {
    Uuid::new_v4().simple().to_string()
}

fn normalize_format(format: &str) -> &str {
    match format {
        "rekordbox-xml" => "rekordbox",
        "nml" => "traktor",
        "vdj" => "virtualdj",
        "apple" => "itunes",
        "m3u8" => "m3u",
        other => other,
    }
}

fn is_supported(format: &str) -> bool {
    matches!(
        format,
        "rekordbox" | "traktor" | "virtualdj" | "itunes" | "m3u" | "csv" | "serato"
    )
}

pub(super) fn windows(value: &str) -> bool {
    value.starts_with("\\\\")
        || value.starts_with("//")
        || matches!(value.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic())
}

/// Whether a path names a file on a Mac when this is Windows, or the other way around.
fn of_another_system(value: &str) -> bool {
    if cfg!(windows) {
        is_posix_path(value)
    } else {
        windows(value)
    }
}

fn windows_path(value: &str) -> String {
    let unc = value.starts_with("//") || value.starts_with("\\\\");
    let mut parts = value
        .split(['/', '\\'])
        .filter(|part| !part.is_empty() && *part != ".");
    let mut path = if unc {
        String::from("\\\\")
    } else {
        String::new()
    };
    if let Some(first) = parts.next() {
        path.push_str(first);
        for part in parts {
            path.push('\\');
            path.push_str(part);
        }
    }
    if path.len() == 2 && path.ends_with(':') {
        path.push('\\');
    }
    if !unc && let Some(drive) = path.get_mut(..1) {
        drive.make_ascii_uppercase();
    }
    path
}

fn absolute(value: &Path) -> Result<PathBuf> {
    let value = if let Ok(rest) = value.strip_prefix("~") {
        std::env::home_dir().map_or_else(|| value.to_owned(), |home| home.join(rest))
    } else {
        value.to_owned()
    };
    let value = std::path::absolute(value)?;
    let mut normalized = PathBuf::new();
    for part in value.components() {
        match part {
            Component::ParentDir => {
                normalized.pop();
            }
            Component::CurDir => (),
            _ => normalized.push(part),
        }
    }
    Ok(normalized)
}

pub(super) fn local_path(raw: &str, base: &Path) -> Option<String> {
    let mut value = raw.trim().to_owned();
    if value.is_empty() {
        return None;
    }
    if windows(&value) {
        return Some(windows_path(&value));
    }
    if value
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"))
    {
        let path = &value[5..];
        let (host, path) = match path.strip_prefix("//") {
            Some(path) => path.split_once('/').map_or((path, ""), |(host, rest)| {
                (host, &path[path.len() - rest.len() - 1..])
            }),
            None => ("", path),
        };
        let path = path.split(['?', '#']).next()?;
        value = if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
            return Some(windows_path(&format!(
                "//{host}{}",
                percent_decode_str(path).decode_utf8_lossy()
            )));
        } else {
            percent_decode_str(path).decode_utf8_lossy().into_owned()
        };
        if value.starts_with('/') && windows(&value[1..]) {
            return Some(windows_path(&value[1..]));
        }
    } else if value.split_once(':').is_some_and(|(scheme, _)| {
        scheme
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
            && scheme
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"+.-".contains(&byte))
    }) {
        return None;
    }
    if value.is_empty() || value.contains('\0') {
        return None;
    }
    if cfg!(windows)
        && let path = Path::new(&value)
        && !path.is_absolute()
        && let Some(Component::Prefix(_)) = path.components().next()
    {
        // `C:Cut.mp3` depends on the folder that was last used on that drive.
        return None;
    }
    if is_posix_path(&value) {
        // From a Mac or Linux. On Windows there is no such file, and the path stays as it is.
        return Some(value);
    }
    let path = if value == "~" || value.starts_with("~/") {
        absolute(Path::new(&value))
    } else {
        absolute(&base.join(value))
    };
    path.ok().map(|path| path.to_string_lossy().into_owned())
}

pub(super) fn uri(value: &str, localhost: bool) -> String {
    let is_windows = windows(value);
    let value = if is_windows {
        value.replace('\\', "/")
    } else {
        value.to_owned()
    };
    let escaped = utf8_percent_encode(
        &value,
        if is_windows {
            WINDOWS_URI_ESCAPE
        } else {
            URI_ESCAPE
        },
    );
    if value.starts_with("//") {
        format!("file:{escaped}")
    } else {
        let host = if localhost { "localhost" } else { "" };
        let separator = if value.starts_with('/') { "" } else { "/" };
        format!("file://{host}{separator}{escaped}")
    }
}

pub(super) fn track(raw: &str, base: &Path, fields: Map<String, Value>) -> Option<Value> {
    let path = local_path(raw, base)?;
    let mut item = json!({"path": path, "cues": [], "grid": []});
    for (key, value) in fields {
        if value.is_null() || value == "" {
            continue;
        }
        let value = match key.as_str() {
            "bpm" | "duration" => json!(n(&value)),
            "year" => json!(n(&value) as i64),
            "rating" => json!((n(&value) as i64).clamp(0, 5)),
            _ => value,
        };
        item[&key] = value;
    }
    Some(item)
}

pub(super) fn playlist(
    name: &str,
    paths: Vec<Value>,
    parent: Option<&str>,
    folder: bool,
    ident: Option<&str>,
) -> Value {
    let ident = ident.filter(|id| !id.is_empty());
    json!({"id": ident.map_or_else(id, str::to_owned), "sourceId": ident,
        "name": if name.is_empty() { "Untitled" } else { name }, "paths": paths,
        "parentId": parent, "isFolder": folder})
}

pub(super) fn cue(
    time: f64,
    name: &str,
    is_loop: bool,
    end: Option<f64>,
    slot: Option<f64>,
) -> Value {
    let mut item =
        json!({"time": time, "name": name, "type": if is_loop { "loop" } else { "cue" }});
    if let Some(end) = end.filter(|_| is_loop) {
        item["end"] = json!(end);
    }
    if let Some(slot) = slot.filter(|slot| *slot >= 0.0) {
        item["slot"] = json!(slot as i64);
    }
    item
}

pub(super) fn members<'a, T>(item: &Value, index: &HashMap<&str, T>) -> Vec<T>
where
    T: Copy + 'a,
{
    arr(&item["trackIds"])
        .iter()
        .filter_map(|key| index.get(text(key)).copied())
        .collect()
}

fn read_m3u(source: &str, base: &Path, name: &str) -> Documents {
    let mut tracks = Vec::new();
    let mut fields = Map::new();
    for line in source.lines().map(str::trim) {
        if let Some(info) = line.strip_prefix("#EXTINF:") {
            let (duration, title) = info.split_once(',').unwrap_or((info, ""));
            let (artist, title) = title.split_once(" - ").unwrap_or(("", title));
            fields = [
                ("title".into(), json!(title)),
                ("artist".into(), json!(artist)),
                (
                    "duration".into(),
                    json!(parse(Some(duration)).filter(|duration| *duration > 0.0)),
                ),
            ]
            .into_iter()
            .collect();
        } else if !line.is_empty()
            && !line.starts_with('#')
            && let Some(item) = track(line, base, std::mem::take(&mut fields))
        {
            tracks.push(item);
        }
    }
    let paths = tracks.iter().map(|track| track["path"].clone()).collect();
    (tracks, vec![playlist(name, paths, None, false, None)])
}

fn read_csv(source: &str, base: &Path) -> Result<Documents> {
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .from_reader(source.as_bytes());
    let mut headers = HashMap::<String, Vec<usize>>::new();
    for (index, column) in reader.headers()?.iter().enumerate() {
        headers
            .entry(column.trim().to_lowercase())
            .or_default()
            .push(index);
    }
    let mut tracks = Vec::new();
    let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
    let mut indices = HashMap::new();
    let mut row = csv::StringRecord::new();
    while reader.read_record(&mut row)? {
        let value = |key: &str| {
            headers
                .get(key)
                .and_then(|indices| indices.iter().rev().find_map(|&index| row.get(index)))
                .unwrap_or_default()
        };
        let path = value("path");
        let path = if path.is_empty() {
            value("location")
        } else {
            path
        };
        let mut fields: Map<String, Value> = FIELDS
            .iter()
            .map(|&key| (key.into(), json!(value(key))))
            .collect();
        let tags = columns::split_tags(value("tags"));
        if !tags.is_empty() {
            fields.insert("tags".into(), json!(tags));
        }
        if let Some(item) = track(path, base, fields) {
            let name = value("playlist");
            if !name.is_empty() {
                let index = *indices.entry(name.to_owned()).or_insert_with(|| {
                    groups.push((name.into(), Vec::new()));
                    groups.len() - 1
                });
                groups[index].1.push(item["path"].clone());
            }
            tracks.push(item);
        }
    }
    Ok((
        tracks,
        groups
            .into_iter()
            .map(|(name, paths)| playlist(&name, paths, None, false, None))
            .collect(),
    ))
}

fn write_m3u(tracks: &[Value]) -> Vec<u8> {
    let mut output = "#EXTM3U\n".to_owned();
    for track in tracks {
        let label = [text(&track["artist"]), text(&track["title"])]
            .into_iter()
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>()
            .join(" - ");
        let label = label.lines().collect::<Vec<_>>().join(" ");
        let path = text(&track["path"]);
        let path = if path.contains(['\r', '\n']) || path.starts_with('#') || path.trim() != path {
            uri(path, false)
        } else {
            path.into()
        };
        output.push_str(&format!(
            "#EXTINF:{},{label}\n{path}\n",
            num(&track["duration"]).unwrap_or(-1.0) as i64
        ));
    }
    output.into_bytes()
}

/// What the paths in a crate start from: the drive it is on.
fn crate_root(path: &Path) -> &Path {
    let mut parts = path.components();
    if cfg!(windows) {
        return path.ancestors().last().unwrap_or(path);
    }
    if parts.next().is_some_and(|part| part == Component::RootDir)
        && parts
            .next()
            .is_some_and(|part| part.as_os_str() == "Volumes")
        && parts.next().is_some()
    {
        path.ancestors()
            .nth(path.components().count() - 3)
            .unwrap_or(Path::new("/"))
    } else {
        Path::new("/")
    }
}

fn utf16(value: &[u8]) -> Result<String> {
    let (pairs, remainder) = value.as_chunks::<2>();
    ensure!(remainder.is_empty(), "Invalid UTF-16 in a Serato crate.");
    let units: Vec<_> = pairs.iter().copied().map(u16::from_be_bytes).collect();
    Ok(String::from_utf16(&units)?)
}

fn record<'a>(data: &mut &'a [u8]) -> Result<Option<([u8; 4], &'a [u8])>> {
    if data.is_empty() {
        return Ok(None);
    }
    ensure!(
        data.len() >= 8,
        "Serato crate contains an incomplete record header."
    );
    let tag = data[..4].try_into()?;
    let length = u32::from_be_bytes(data[4..8].try_into()?) as usize;
    ensure!(
        length <= data.len() - 8,
        "Serato crate contains an incomplete record."
    );
    let (value, remainder) = data[8..].split_at(length);
    *data = remainder;
    Ok(Some((tag, value)))
}

fn read_serato(path: &Path, mut data: &[u8]) -> Result<Documents> {
    let (version, value) =
        record(&mut data)?.context("Expected a legacy Serato .crate playlist file.")?;
    ensure!(
        &version == b"vrsn" && utf16(value)?.contains("Crate"),
        "Expected a legacy Serato .crate playlist file."
    );
    let mut tracks = Vec::new();
    while let Some((tag, value)) = record(&mut data)? {
        if &tag != b"otrk" {
            continue;
        }
        let mut nested = value;
        while let Some((tag, value)) = record(&mut nested)? {
            if &tag != b"ptrk" {
                continue;
            }
            if let Some(item) = track(&utf16(value)?, crate_root(path), Map::new()) {
                tracks.push(item);
            }
            break;
        }
    }
    let mut playlists = Vec::new();
    let stem = path
        .file_stem()
        .and_then(|item| item.to_str())
        .unwrap_or_default();
    let mut names = stem.split("%%").peekable();
    let mut parent = None;
    while let Some(name) = names.next() {
        let folder = names.peek().is_some();
        let paths = if folder {
            Vec::new()
        } else {
            tracks.iter().map(|track| track["path"].clone()).collect()
        };
        let item = playlist(name, paths, parent.as_deref(), folder, None);
        parent = item["id"].as_str().map(str::to_owned);
        playlists.push(item);
    }
    Ok((tracks, playlists))
}

fn serato_record(output: &mut Vec<u8>, tag: &[u8; 4], value: &[u8]) -> Result<()> {
    output.extend(tag);
    output.extend(u32::try_from(value.len())?.to_be_bytes());
    output.extend(value);
    Ok(())
}

fn write_serato(path: &Path, tracks: &[Value]) -> Result<Vec<u8>> {
    let root = crate_root(path);
    let encode = |value: &str| {
        value
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect::<Vec<_>>()
    };
    let mut output = Vec::new();
    serato_record(
        &mut output,
        b"vrsn",
        &encode("1.0/Serato ScratchLive Crate"),
    )?;
    for track in tracks {
        let source = text(&track["path"]);
        let message = "Save the Serato crate on the same drive as its audio files.";
        ensure!(
            crate_root(Path::new(source)) == root,
            "{message}"
        );
        let reference = Path::new(source).strip_prefix(root).context(message)?;
        let mut nested = Vec::new();
        // Serato writes the same slashes on every system.
        let reference = reference.to_string_lossy();
        let reference = if cfg!(windows) {
            reference.replace('\\', "/").into()
        } else {
            reference
        };
        serato_record(&mut nested, b"ptrk", &encode(&reference))?;
        serato_record(&mut output, b"otrk", &nested)?;
    }
    Ok(output)
}

pub fn read_library(path: &Path, format: Option<&str>) -> Result<Value> {
    let path = absolute(path)?;
    let base = path.parent().context("Choose a library file.")?;
    let requested = format.map(normalize_format);
    if let Some(format) = requested {
        ensure!(is_supported(format), "Unsupported format: {format}");
    }
    let data = fs::read(&path).with_context(|| format!("Could not read {}", path.display()))?;
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let inferred = match extension.as_str() {
        "crate" => Some("serato"),
        "m3u" | "m3u8" => Some("m3u"),
        "csv" => Some("csv"),
        _ => None,
    };
    let (format, (tracks, playlists)) = match requested.or(inferred) {
        Some("serato") => ("serato", read_serato(&path, &data)?),
        Some("m3u") => (
            "m3u",
            read_m3u(
                std::str::from_utf8(&data)?.trim_start_matches('\u{feff}'),
                base,
                path.file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or_default(),
            ),
        ),
        Some("csv") => (
            "csv",
            read_csv(
                std::str::from_utf8(&data)?.trim_start_matches('\u{feff}'),
                base,
            )?,
        ),
        _ => structured::read(&data, base, requested)?,
    };
    let mut unique: Vec<Value> = Vec::new();
    let mut positions = HashMap::new();
    for track in tracks {
        let path = text(&track["path"]).to_owned();
        match positions.entry(path) {
            std::collections::hash_map::Entry::Occupied(index) => unique[*index.get()] = track,
            std::collections::hash_map::Entry::Vacant(index) => {
                index.insert(unique.len());
                unique.push(track);
            }
        }
    }
    let warnings: &[&str] = if unique.is_empty() {
        &["No local tracks were found."]
    } else {
        &[]
    };
    Ok(Value::Object(Map::from_iter([
        ("format".into(), json!(format)),
        ("tracks".into(), Value::Array(unique)),
        ("playlists".into(), Value::Array(playlists)),
        ("warnings".into(), json!(warnings)),
    ])))
}

const EXPORT_FIELDS: &[(&str, &str)] = &[
    ("title", "title"),
    ("artist", "artist"),
    ("album", "album"),
    ("albumArtist", "album artist"),
    ("genre", "genre"),
    ("bpm", "BPM"),
    ("key", "key"),
    ("duration", "duration"),
    ("year", "year"),
    ("comment", "comments"),
    ("rating", "rating"),
    ("composer", "composer"),
    ("grouping", "grouping"),
    ("trackNumber", "track number"),
    ("remixer", "remixer"),
    ("label", "label"),
    ("mix", "mix"),
    ("sampleRate", "sample rate"),
    ("bitrate", "bitrate"),
    ("addedAt", "date added"),
    ("color", "track color"),
    ("cues", "cue points and loops"),
    ("grid", "beatgrids"),
    ("tags", "custom tags"),
];

fn lost_fields(format: &str, csv: &Csv, tracks: &[Value]) -> Vec<&'static str> {
    EXPORT_FIELDS
        .iter()
        .filter(|(field, _)| match format {
            "m3u" => !matches!(*field, "title" | "artist" | "duration"),
            "csv" => !csv.has(if *field == "bitrate" { "bitrateKbps" } else { field }),
            _ => !structured::exports_field(format, field),
        })
        .filter(|(field, _)| {
            tracks.iter().any(|track| match &track[*field] {
                Value::Null => false,
                Value::String(value) => !value.is_empty(),
                Value::Array(value) => !value.is_empty(),
                _ => true,
            })
        })
        .map(|(_, label)| *label)
        .collect()
}

struct ExportPlan<'a> {
    format: &'a str,
    tracks: Vec<Value>,
    playlists: Vec<Value>,
    missing: usize,
    warnings: Vec<String>,
    csv: Csv,
}

impl<'a> ExportPlan<'a> {
    fn new(
        format: &'a str,
        mut tracks: Vec<Value>,
        playlists: Vec<Value>,
        playlist_only: bool,
        csv: Csv,
    ) -> Result<Self> {
        let format = normalize_format(format);
        ensure!(is_supported(format), "Unsupported format: {format}");
        let mut warnings = Vec::new();
        let count = tracks.len();
        tracks.retain(|track| {
            let source = text(&track["path"]);
            Path::new(source).is_absolute() || windows(source) || is_posix_path(source)
        });
        if tracks.len() != count {
            warnings
                .push("Streaming or virtual tracks without local paths will be skipped.".into());
        }
        if format == "serato" {
            // A crate names files on its own drive, and no drive here has these.
            let count = tracks.len();
            tracks.retain(|track| !of_another_system(text(&track["path"])));
            let left_out = count - tracks.len();
            ensure!(
                left_out == 0 || !tracks.is_empty(),
                "There is nothing to put in the Serato crate. All of these tracks have paths from another system."
            );
            if left_out != 0 {
                let tracks = if left_out == 1 { "track" } else { "tracks" };
                warnings.push(format!(
                    "{left_out} {tracks} will be left out of the Serato crate: the path is from another system."
                ));
            }
        }
        let missing = tracks
            .iter()
            .filter(|track| {
                track["missing"]
                    .as_bool()
                    .unwrap_or_else(|| !local_file(Path::new(text(&track["path"]))))
            })
            .count();
        if missing != 0 {
            warnings.push(format!(
                "{missing} audio files could not be found. Their paths will be exported."
            ));
        }
        let writes_playlists =
            format != "virtualdj" && (playlist_only || !matches!(format, "m3u" | "serato"));
        if writes_playlists && playlists.iter().any(|item| !item["smartRules"].is_null()) {
            warnings.push("Smart playlists will be exported as their current track lists.".into());
        }
        let lost = lost_fields(format, &csv, &tracks);
        if !lost.is_empty() {
            warnings.push(format!("This format omits: {}.", lost.join(", ")));
        }
        if matches!(format, "traktor" | "virtualdj")
            && tracks.iter().any(|track| {
                arr(&track["cues"])
                    .iter()
                    .any(|cue| !text(&cue["color"]).is_empty())
            })
        {
            warnings.push("Cue colors will be omitted.".into());
        }
        if format == "traktor"
            && tracks.iter().any(|track| {
                let grid = arr(&track["grid"]);
                grid.first().is_some_and(|first| {
                    grid.iter().any(|mark| n(&mark["bpm"]) != n(&first["bpm"]))
                })
            })
        {
            warnings.push(
            "Traktor NML exports the track tempo with grid anchors. Tempo changes will be flattened.".into(),
        );
        }
        if format == "virtualdj"
            && tracks.iter().any(|track| {
                n(&track["bpm"]) == 0.0
                    && arr(&track["cues"]).iter().any(|cue| cue["type"] == "loop")
            })
        {
            warnings.push(
                "VirtualDJ loops on tracks without BPM will be exported as cue points.".into(),
            );
        }
        if format == "virtualdj" && !playlists.is_empty() {
            warnings.push(
                "VirtualDJ database XML contains tracks only. Export playlists separately as M3U."
                    .into(),
            );
        }
        if matches!(format, "m3u" | "serato") && !playlist_only && !playlists.is_empty() {
            warnings.push(
            "Whole-library export makes one flat list. Export playlists separately to retain each order.".into(),
        );
        }
        if format == "csv" && !csv.has("path") {
            warnings.push(
                "Without the path column, OpenLib cannot import this file again.".into(),
            );
        }
        let names_playlists = format == "csv" && csv.has("playlist");
        if names_playlists && playlists.iter().any(|item| item["isFolder"] == true) {
            warnings.push("CSV represents playlist names without folders.".into());
        }
        if names_playlists {
            let mut names = HashSet::new();
            if playlists
                .iter()
                .any(|item| item["isFolder"] != true && !names.insert(text(&item["name"])))
            {
                warnings.push(
                    "Playlists with the same name will be combined when the CSV is imported."
                        .into(),
                );
            }
        }
        if format == "serato" {
            warnings.push("Legacy Serato crate files contain only ordered track paths. Save the crate on the same drive as its audio files.".into());
        }
        if format == "rekordbox"
            && tracks
                .iter()
                .any(|track| !structured::rekordbox_metadata(track).is_empty())
        {
            warnings.push("OpenLib stores custom tags and other extended values in Rekordbox Comments. Rekordbox XML does not create My Tag assignments.".into());
        }
        Ok(Self {
            format,
            tracks,
            playlists,
            missing,
            warnings,
            csv,
        })
    }

    fn summary(&self) -> Value {
        json!({"format": self.format, "tracks": self.tracks.len(), "missing": self.missing, "warnings": self.warnings})
    }

    fn write(&self, path: &Path) -> Result<Value> {
        let path = absolute(path)?;
        let base = path.parent().context("Choose an export file.")?;
        let data = match self.format {
            "m3u" => write_m3u(&self.tracks),
            "csv" => self.csv.write(&self.tracks, &self.playlists)?,
            "serato" => write_serato(&path, &self.tracks)?,
            _ => structured::write(self.format, &self.tracks, &self.playlists)?,
        };
        let mut target = NamedTempFile::new_in(base)
            .with_context(|| format!("Could not write {}", path.display()))?;
        target.write_all(&data)?;
        target.as_file().sync_all()?;
        target.persist(&path)?;
        let mut summary = self.summary();
        summary["path"] = json!(path);
        Ok(summary)
    }
}

fn export_plan<'a>(lib: &Library, payload: &'a Value) -> Result<ExportPlan<'a>> {
    let format = normalize_format(
        payload["format"]
            .as_str()
            .context("Choose an export format.")?,
    );
    ensure!(is_supported(format), "Unsupported format: {format}");
    let csv = if format == "csv" {
        Csv::from_payload(payload)?
    } else {
        Csv::default()
    };
    let mut playlist_ids = Vec::new();
    if !payload["playlistIds"].is_null() {
        let ids = payload["playlistIds"]
            .as_array()
            .context("Choose playlists to export.")?;
        ensure!(!ids.is_empty(), "Choose at least one playlist to export.");
        let mut seen = HashSet::new();
        for id in ids {
            let id = id
                .as_str()
                .filter(|id| !id.is_empty())
                .context("Choose a playlist to export.")?;
            ensure!(seen.insert(id), "Choose each playlist only once.");
            playlist_ids.push(id);
        }
    } else if let Some(id) = payload["playlistId"].as_str().filter(|id| !id.is_empty()) {
        playlist_ids.push(id);
    }
    if !payload["trackIds"].is_null() {
        ensure!(
            playlist_ids.is_empty(),
            "Choose either tracks or playlists to export."
        );
        let ids = payload["trackIds"]
            .as_array()
            .filter(|ids| !ids.is_empty())
            .context("Choose at least one track to export.")?;
        let ids = crate::library::unique_track_ids(ids)?;
        let tracks = lib.tracks_by_id(&ids)?;
        ensure!(
            tracks.len() == ids.len(),
            "An export track no longer exists. Review the export again."
        );
        let tracks = with_listening(lib, &csv, tracks)?;
        return ExportPlan::new(format, tracks, Vec::new(), false, csv);
    }
    let supports_multiple = matches!(format, "rekordbox" | "traktor" | "itunes" | "csv");
    ensure!(
        supports_multiple || playlist_ids.len() < 2,
        "This format supports exporting only one playlist per file."
    );
    let (mut tracks, mut playlists) = lib.export_catalog(&playlist_ids)?;
    if playlist_ids.is_empty() {
        tracks.retain(|track| track["archived"] != true);
    } else {
        (tracks, playlists) =
            select_playlists(tracks, playlists, &playlist_ids, supports_multiple)?;
    }
    let tracks = with_listening(lib, &csv, tracks)?;
    ExportPlan::new(format, tracks, playlists, !playlist_ids.is_empty(), csv)
}

/// Energy and vibes are not stored on a track, so they are worked out when a column asks, and
/// vibes are given their names.
fn with_listening(lib: &Library, csv: &Csv, tracks: Vec<Value>) -> Result<Vec<Value>> {
    if !["energyLevel", "energyEstimated", "vibes"]
        .iter()
        .any(|column| csv.has(column))
    {
        return Ok(tracks);
    }
    let (mut tracks, own) = lib.listened(tracks)?;
    if csv.has("vibes") {
        for track in &mut tracks {
            if let Some(vibes) = track["vibes"].as_array_mut() {
                for vibe in vibes {
                    let id = text(vibe);
                    let name = own.get(id).cloned().unwrap_or_else(|| {
                        let mut letters = id.chars();
                        letters.next().map_or_else(String::new, |first| {
                            first.to_uppercase().chain(letters).collect()
                        })
                    });
                    *vibe = json!(name);
                }
            }
        }
    }
    Ok(tracks)
}

fn select_playlists(
    tracks: Vec<Value>,
    playlists: Vec<Value>,
    playlist_ids: &[&str],
    include_folders: bool,
) -> Result<Documents> {
    let mut tracks_by_id: HashMap<_, _> = tracks
        .into_iter()
        .map(|track| (text(&track["id"]).to_owned(), track))
        .collect();
    let playlists_by_id: HashMap<_, _> = playlists
        .iter()
        .map(|playlist| (text(&playlist["id"]), playlist))
        .collect();
    let mut tracks = Vec::new();
    let mut playlists = Vec::new();
    let mut included = HashSet::new();
    for &id in playlist_ids {
        let playlist = playlists_by_id
            .get(id)
            .filter(|item| item["isFolder"] != true)
            .context("Select a playlist to export.")?;
        tracks.extend(
            arr(&playlist["trackIds"])
                .iter()
                .filter_map(|id| tracks_by_id.remove(text(id))),
        );
        if include_folders {
            let mut parents = Vec::new();
            let mut ancestry = HashSet::new();
            let mut parent_id = text(&playlist["parentId"]);
            while let Some(parent) = playlists_by_id
                .get(parent_id)
                .filter(|item| item["isFolder"] == true)
            {
                if included.contains(parent_id) {
                    break;
                }
                ensure!(
                    ancestry.insert(parent_id),
                    "Playlist folders cannot contain themselves."
                );
                parents.push(*parent);
                parent_id = text(&parent["parentId"]);
            }
            included.extend(ancestry);
            playlists.extend(parents.into_iter().rev().cloned());
        }
        playlists.push((*playlist).clone());
    }
    Ok((tracks, playlists))
}

fn library_path(payload: &Value) -> Result<&Path> {
    Ok(Path::new(
        payload["path"]
            .as_str()
            .filter(|path| !path.trim().is_empty())
            .context("Choose a library file.")?,
    ))
}

pub fn dispatch(lib: &Library, action: &str, payload: &Value) -> Result<Value> {
    match action {
        "importLibrary" | "previewLibraryImport" => {
            let path = library_path(payload)?;
            let mut data = read_library(path, payload["format"].as_str())?;
            use sha2::{Digest, Sha256};
            let canonical = absolute(path)?.canonical()?;
            data["importSource"] = json!(format!(
                "{:x}",
                Sha256::digest(canonical.as_os_str().as_encoded_bytes())
            ));
            data["preview"] = json!(action == "previewLibraryImport");
            data["overwriteConflicts"] = json!(payload["overwriteConflicts"] == true);
            for track in data["tracks"].as_array_mut().into_iter().flatten() {
                if let Some(track) = track.as_object_mut() {
                    for field in ["cues", "grid"] {
                        if track
                            .get(field)
                            .and_then(Value::as_array)
                            .is_some_and(Vec::is_empty)
                        {
                            track.remove(field);
                        }
                    }
                }
            }
            let mut result = lib.dispatch("importLibraryData", &data)?;
            let warnings: Vec<_> = arr(&data["warnings"])
                .iter()
                .chain(arr(&result["warnings"]))
                .cloned()
                .collect();
            result["warnings"] = json!(warnings);
            result["format"] = data["format"].clone();
            Ok(result)
        }
        "previewLibraryExport" => Ok(export_plan(lib, payload)?.summary()),
        "exportLibrary" => {
            let path = absolute(library_path(payload)?)?;
            lib.ensure_output_path(&path)?;
            let plan = export_plan(lib, payload)?;
            if let Some(review) = payload.get("review") {
                ensure!(
                    *review == plan.summary(),
                    "The export details changed after review. Review the export again."
                );
            }
            plan.write(&path)
        }
        _ => bail!("Unsupported format action: {action}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `\Music` means the drive of the playlist, `C:Cut` a folder that nobody knows.
    #[cfg(windows)]
    #[test]
    fn a_playlist_may_name_its_own_drive_but_no_unknown_folder() {
        let source = "\\Music\\Root.mp3\nC:Cut.mp3\nfile:C:Cut.mp3\nfile:C%3ACut.mp3\nfile://localhost/D:/Full.mp3\nfile:C:/Music/Cut.mp3\nfile:D%3A/Music/Other.mp3\nNear.mp3";
        let list = read_m3u(source, Path::new(r"E:\Lists"), "Set");
        let paths: Vec<_> = list.0.iter().map(|track| text(&track["path"])).collect();
        assert_eq!(
            paths,
            [
                r"E:\Music\Root.mp3",
                r"D:\Full.mp3",
                r"C:\Music\Cut.mp3",
                r"D:\Music\Other.mp3",
                r"E:\Lists\Near.mp3",
            ]
        );
    }

    #[test]
    fn a_csv_only_omits_what_no_column_holds() {
        let track = json!({"title": "One", "bitrate": 320_000, "label": "Own", "sampleRate": 44_100,
            "cues": [{"time": 1}], "tags": ["Warm"]});
        let omits = |columns: Value| {
            let csv = Csv::from_payload(&json!({"columns": columns})).unwrap();
            lost_fields("csv", &csv, std::slice::from_ref(&track))
        };
        assert_eq!(omits(json!(["title"])), ["label", "sample rate", "bitrate", "cue points and loops", "custom tags"]);
        // How many cues there are is not the cues.
        let every = json!(["title", "label", "tags", "bitrateKbps", "cueCount"]);
        assert_eq!(omits(every), ["sample rate", "cue points and loops"]);
    }

    #[test]
    fn a_tag_with_a_semicolon_survives_a_csv() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let (audio, file) = (folder.path().join("One.wav"), folder.path().join("one.csv"));
        let track = json!({"id": "a", "path": audio, "title": "One", "tags": ["Late; deep", "AC\\DC"]});
        let csv = Csv::from_payload(&json!({"columns": ["path", "title", "tags"]}))?;
        ExportPlan::new("csv", vec![track.clone()], Vec::new(), false, csv)?.write(&file)?;
        assert_eq!(read_library(&file, None)?["tracks"][0]["tags"], track["tags"]);
        Ok(())
    }

    #[test]
    fn portable_formats_preserve_order_and_supported_preparation() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let first = directory.path().join("Tést & 100%.wav");
        let second = directory.path().join("Second.wav");
        let notes = "  Notes & Unicode ✨\r\n\nSecond line\twith space  \n";
        let tracks = [
            json!({"id": "one", "path": first, "title": "Tést & 100%", "artist": "Deep", "duration": 20.375,
                "bitrate": 320123, "rating": 4.25, "bpm": 120, "year": 2020, "comment": notes,
                "composer": "Composer", "color": "#25fde9", "albumArtist": "Various", "tags": ["Warm Up", "A & B, \"late\" / Café"],
                "energy": 7.375, "addedAt": "2026-11-27T23:10:49.123+01:00",
                "cues": [{"time": 1.25, "name": "Start", "type": "cue", "slot": 0, "color": "#44bb99"},
                    {"time": 8, "name": "Outro", "type": "loop", "end": 10}],
                "grid": [{"time": 0.25, "bpm": 120, "beat": 1}]}),
            json!({"id": "two", "path": second, "title": "Second"}),
        ];
        let playlists = [
            json!({"id": "f", "name": "Set folder", "isFolder": true}),
            json!({"id": "p", "name": "Warm-up", "parentId": "f", "trackIds": ["two", "one"]}),
        ];

        for (format, filename) in [
            ("rekordbox", "rekordbox.xml"),
            ("traktor", "traktor.nml"),
            ("itunes", "itunes.xml"),
            ("virtualdj", "virtualdj.xml"),
            ("m3u", "playlist.m3u8"),
            ("csv", "playlist.csv"),
            ("serato", "Top%%Warmup.crate"),
        ] {
            let path = directory.path().join(filename);
            let lists = if matches!(format, "m3u" | "csv") {
                &playlists[1..]
            } else {
                &playlists[..]
            };
            let ordered = if matches!(format, "m3u" | "serato") {
                vec![tracks[1].clone(), tracks[0].clone()]
            } else {
                tracks.to_vec()
            };
            let result = ExportPlan::new(format, ordered, lists.to_vec(), true, Csv::default())?.write(&path)?;
            assert_eq!(result["tracks"], 2, "{format}");
            let data = read_library(&path, None)?;
            let playlist_items = arr(&data["playlists"]);
            let stored = arr(&data["tracks"]);
            assert_eq!(stored.len(), 2, "{format}");
            let first = stored
                .iter()
                .find(|track| track["path"] == tracks[0]["path"])
                .with_context(|| format!("missing first track in {format}: {data}"))?;
            if format != "virtualdj" {
                assert_eq!(
                    playlist_items.last().unwrap()["paths"],
                    json!([second, tracks[0]["path"]]),
                    "{format}"
                );
            } else {
                assert!(playlist_items.is_empty());
            }
            if matches!(format, "rekordbox" | "traktor" | "itunes" | "serato") {
                assert_eq!(playlist_items[0]["isFolder"], true, "{format}");
                assert_eq!(
                    playlist_items[1]["parentId"], playlist_items[0]["id"],
                    "{format}"
                );
            }
            if matches!(format, "rekordbox" | "traktor" | "virtualdj") {
                assert_eq!(first["grid"][0]["time"].as_f64(), Some(0.25), "{format}");
                assert_eq!(first["cues"][1]["end"].as_f64(), Some(10.0), "{format}");
            }
            if format == "rekordbox" {
                for field in [
                    "comment",
                    "albumArtist",
                    "tags",
                    "addedAt",
                    "color",
                    "composer",
                ] {
                    assert_eq!(first[field], tracks[0][field], "{field}");
                }
                for field in ["duration", "bitrate", "rating"] {
                    assert_eq!(first[field].as_f64(), tracks[0][field].as_f64(), "{field}");
                }
                assert_eq!(first["cues"][0]["color"], "#44bb99");
            }
            assert!(first.get("energy").is_none(), "{format}");
            assert!(
                !fs::read(&path)?
                    .windows(b"energy".len())
                    .any(|chunk| chunk == b"energy"),
                "{format}"
            );
            if format == "serato" {
                let bytes = fs::read(&path)?;
                fs::write(&path, &bytes[..bytes.len() - 1])?;
                assert!(read_library(&path, None).is_err());
            }
        }
        Ok(())
    }

    #[test]
    fn exports_the_whole_library_and_previews_actual_track_counts() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let lib = Library::open(&directory.path().join("catalog.sqlite"))?;
        let first = directory.path().join("First.wav");
        let second = directory.path().join("Second.wav");
        fs::write(&first, [])?;
        lib.dispatch(
            "importLibraryData",
            &json!({
                "tracks": [{"path": first, "id": "one", "tags": ["Warmup"]}, {"path": second, "id": "two"}],
                "playlists": [{"name": "Set", "trackIds": ["one"]}],
            }),
        )?;
        let state = lib.dispatch("state", &json!({}))?;
        let playlist = &state["playlists"][0]["id"];
        for (format, extension) in [("m3u", "m3u8"), ("serato", "crate")] {
            let path = directory.path().join(format!("library.{extension}"));
            let mut request = json!({"path": path, "format": format});
            let preview = dispatch(&lib, "previewLibraryExport", &request)?;
            assert!(!path.exists());
            assert_eq!(preview["tracks"], 2);
            assert_eq!(preview["missing"], 1);
            assert!(
                arr(&preview["warnings"])
                    .iter()
                    .any(|warning| text(warning).contains("custom tags"))
            );
            request["review"] = preview.clone();
            request["review"]["tracks"] = json!(1);
            assert!(dispatch(&lib, "exportLibrary", &request).is_err());
            assert!(!path.exists());
            request["review"] = preview.clone();
            let mut written = dispatch(&lib, "exportLibrary", &request)?;
            written.as_object_mut().unwrap().remove("path");
            assert_eq!(written, preview);
            assert_eq!(arr(&read_library(&path, None)?["tracks"]).len(), 2);

            let request = json!({"path": path, "format": format, "playlistId": playlist});
            let preview = dispatch(&lib, "previewLibraryExport", &request)?;
            assert_eq!(preview["tracks"], 1);
            assert_eq!(preview["missing"], 0);
            dispatch(&lib, "exportLibrary", &request)?;
            assert_eq!(arr(&read_library(&path, None)?["tracks"]).len(), 1);
        }
        Ok(())
    }

    #[test]
    fn exports_explicit_tracks_in_the_requested_order() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonical()?;
        let lib = Library::open(&root.join("catalog.sqlite"))?;
        let first = root.join("First.wav");
        let second = root.join("Second.wav");
        let omitted = root.join("Omitted.wav");
        lib.dispatch(
            "importLibraryData",
            &json!({
                "tracks": [{"path": first}, {"path": second}, {"path": omitted}],
            }),
        )?;
        let state = lib.dispatch("state", &json!({}))?;
        let track_id = |path: &Path| {
            &arr(&state["tracks"])
                .iter()
                .find(|track| track["path"] == json!(path))
                .unwrap()["id"]
        };
        let path = root.join("Selection.m3u8");
        let mut request = json!({
            "path": path, "format": "m3u", "trackIds": [track_id(&second), track_id(&first)],
        });
        request["review"] = dispatch(&lib, "previewLibraryExport", &request)?;
        assert_eq!(request["review"]["tracks"], 2);
        dispatch(&lib, "exportLibrary", &request)?;
        let imported = read_library(&path, None)?;
        assert_eq!(imported["format"], "m3u");
        assert_eq!(imported["tracks"][0]["path"], json!(second));
        assert_eq!(imported["tracks"][1]["path"], json!(first));
        assert_eq!(arr(&imported["tracks"]).len(), 2);
        Ok(())
    }

    #[test]
    fn exporting_cannot_replace_the_active_catalog_or_audio_files() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let catalog = directory.path().join("catalog.sqlite");
        let lib = Library::open(&catalog)?;
        let audio = directory.path().join("Track.wav");
        fs::write(&audio, b"audio contents")?;
        lib.dispatch("importLibraryData", &json!({"tracks": [{"path": audio}]}))?;
        let before = lib.dispatch("state", &json!({}))?;
        for destination in [catalog, audio.clone()] {
            assert!(
                dispatch(
                    &lib,
                    "exportLibrary",
                    &json!({"path": destination, "format": "m3u"}),
                )
                .is_err()
            );
        }
        assert_eq!(fs::read(audio)?, b"audio contents");
        assert_eq!(lib.dispatch("state", &json!({}))?, before);
        Ok(())
    }

    #[test]
    fn playlist_reimport_preserves_curated_titles_and_reuses_playlist() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let lib = Library::open(&directory.path().join("catalog.sqlite"))?;
        let path = directory.path().join("Set.m3u8");
        let track = directory.path().join("Filename.wav");
        lib.dispatch(
            "importLibraryData",
            &json!({"tracks": [{"path": track, "title": "Curated title", "tags": ["Warmup"]}]}),
        )?;
        fs::write(&path, "Filename.wav\n")?;
        let request = json!({"path": path});
        let first = dispatch(&lib, "importLibrary", &request)?;
        assert_eq!(first["updated"], 0);
        assert_eq!(first["playlists"], 1);
        let state = lib.dispatch("state", &json!({}))?;
        assert_eq!(state["tracks"][0]["title"], "Curated title");
        assert_eq!(state["tracks"][0]["tags"], json!(["Warmup"]));
        let playlist_id = state["playlists"][0]["id"].clone();

        let repeated = dispatch(&lib, "importLibrary", &request)?;
        assert_eq!(repeated["playlists"], 0);
        assert_eq!(repeated["playlistsUpdated"], 0);
        assert_eq!(lib.dispatch("state", &json!({}))?, state);

        fs::write(&path, "Second.wav\nFilename.wav\n")?;
        let changed = dispatch(&lib, "importLibrary", &request)?;
        assert_eq!(changed["playlists"], 0);
        assert_eq!(changed["playlistsUpdated"], 1);
        let state = lib.dispatch("state", &json!({}))?;
        assert_eq!(arr(&state["playlists"]).len(), 1);
        assert_eq!(state["playlists"][0]["id"], playlist_id);
        let second = arr(&state["tracks"])
            .iter()
            .find(|item| item["title"] == "Second")
            .unwrap();
        assert_eq!(state["playlists"][0]["trackIds"][0], second["id"]);
        lib.dispatch("undo", &json!({}))?;
        let state = lib.dispatch("state", &json!({}))?;
        assert_eq!(arr(&state["playlists"][0]["trackIds"]).len(), 1);
        assert_eq!(state["playlists"][0]["id"], playlist_id);
        Ok(())
    }

    #[test]
    fn rekordbox_selected_playlist_preserves_preparation_and_order() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let lib = Library::open(&directory.path().join("catalog.sqlite"))?;
        let hot =
            json!({"time": 1.25, "name": "Mix in", "type": "cue", "slot": 2, "color": "#44bb99"});
        let memory = json!({"time": 7.5, "name": "Break", "type": "cue"});
        let saved_loop = json!({"time": 12.0, "name": "Mix out", "type": "loop", "end": 13.5});
        let grid = json!([{"time": 0.25, "bpm": 120.0, "beat": 1},
            {"time": 8.25, "bpm": 130.0, "beat": 2}]);
        let first = directory.path().canonical()?.join("Chorus.wav");
        let second = directory.path().canonical()?.join("Intro.wav");
        lib.dispatch("importLibraryData", &json!({
            "tracks": [
                {"path": first, "id": "one", "title": "Chorus", "cues": [hot, memory, saved_loop],
                    "grid": grid, "tags": ["Warmup"]},
                {"path": second, "id": "two", "title": "Intro"},
                {"path": directory.path().join("Unselected.wav")},
            ],
            "playlists": [
                {"id": "sets", "name": "Sets", "isFolder": true},
                {"name": "Set", "parentId": "sets", "trackIds": ["two", "one"]},
                {"name": "Other", "parentId": "sets", "trackIds": ["one"]},
            ],
        }))?;
        let state = lib.dispatch("state", &json!({}))?;
        let playlist = &arr(&state["playlists"])
            .iter()
            .find(|item| item["name"] == "Set")
            .unwrap()["id"];
        let path = directory.path().join("Set.xml");
        dispatch(
            &lib,
            "exportLibrary",
            &json!({"path": path, "format": "rekordbox", "playlistId": playlist}),
        )?;
        let data = read_library(&path, Some("rekordbox"))?;
        assert_eq!(arr(&data["playlists"]).len(), 2);
        assert_eq!(data["playlists"][0]["name"], "Sets");
        assert_eq!(data["playlists"][1]["parentId"], data["playlists"][0]["id"]);
        assert_eq!(data["playlists"][1]["paths"], json!([second, first]));
        assert_eq!(arr(&data["tracks"]).len(), 2);
        assert_eq!(data["tracks"][1]["cues"], json!([hot, memory, saved_loop]));
        assert_eq!(data["tracks"][1]["grid"], grid);
        assert_eq!(data["tracks"][1]["tags"], json!(["Warmup"]));
        Ok(())
    }

    #[test]
    fn import_preview_rolls_back_and_reports_conflicts() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let lib = Library::open(&directory.path().join("catalog.sqlite"))?;
        lib.dispatch(
            "importLibraryData",
            &json!({"tracks": [{"path": directory.path().join("Track.wav"), "title": "Curated",
                "tags": ["Local"]}]}),
        )?;
        let source = directory.path().join("Set.xml");
        fs::write(
            &source,
            concat!(
                "<DJ_PLAYLISTS><COLLECTION>",
                "<TRACK TrackID=\"1\" Location=\"Track.wav\" Name=\"External\" Artist=\"Performer\" ",
                "Comments=\"OpenLib metadata v1: {&quot;tags&quot;:[&quot;External tag&quot;]}\"/>",
                "<TRACK TrackID=\"2\" Location=\"New.wav\" Name=\"New\"/>",
                "</COLLECTION><PLAYLISTS><NODE Type=\"1\" Name=\"Set\" KeyType=\"0\">",
                "<TRACK Key=\"1\"/><TRACK Key=\"2\"/>",
                "</NODE></PLAYLISTS></DJ_PLAYLISTS>",
            ),
        )?;
        let request = json!({"path": source, "format": "rekordbox"});
        let original = lib.dispatch("state", &json!({}))?;
        let vocabulary = lib.dispatch("listTags", &json!({}))?;
        let preview = dispatch(&lib, "previewLibraryImport", &request)?;
        assert_eq!(preview["imported"], 1);
        assert_eq!(preview["updated"], 1);
        assert_eq!(preview["playlists"], 1);
        assert_eq!(preview["conflictCount"], 1);
        assert_eq!(preview["conflicts"][0]["fields"], json!(["tags", "title"]));
        assert_eq!(lib.dispatch("state", &json!({}))?, original);
        assert_eq!(lib.dispatch("listTags", &json!({}))?, vocabulary);

        let imported = dispatch(&lib, "importLibrary", &request)?;
        assert_eq!(preview, imported);
        let state = lib.dispatch("state", &json!({}))?;
        let local = arr(&state["tracks"])
            .iter()
            .find(|track| track["title"] == "Curated")
            .unwrap();
        assert_eq!(local["artist"], "Performer");
        assert_eq!(local["tags"], json!(["Local"]));
        assert_eq!(lib.dispatch("listTags", &json!({}))?, vocabulary);

        let imported = dispatch(
            &lib,
            "importLibrary",
            &json!({"path": source, "overwriteConflicts": true}),
        )?;
        assert_eq!(imported["conflictCount"], 1);
        assert_eq!(imported["updated"], 1);
        assert_eq!(imported["playlists"], 0);
        let state = lib.dispatch("state", &json!({}))?;
        let overwritten = arr(&state["tracks"])
            .iter()
            .find(|track| track["title"] == "External")
            .unwrap();
        assert_eq!(overwritten["tags"], json!(["External tag"]));
        Ok(())
    }

    #[test]
    fn exports_multiple_selected_playlists_with_their_own_track_order() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonical()?;
        let lib = Library::open(&base.join("test.sqlite"))?;
        let first = base.join("First.wav");
        let second = base.join("Second.wav");
        lib.dispatch(
            "importLibraryData",
            &json!({
                "tracks": [{"path": first, "id": "one"}, {"path": second, "id": "two"},
                    {"path": base.join("Unselected.wav")}],
                "playlists": [
                    {"id": "sets", "name": "Sets", "isFolder": true},
                    {"name": "Opener", "parentId": "sets", "trackIds": ["one", "two"]},
                    {"name": "Closer", "parentId": "sets", "trackIds": ["two", "one"]},
                ],
            }),
        )?;
        let state = lib.dispatch("state", &json!({}))?;
        let playlists = arr(&state["playlists"]);
        let selected = ["Closer", "Opener"].map(|name| {
            &playlists
                .iter()
                .find(|playlist| playlist["name"] == name)
                .unwrap()["id"]
        });
        for format in ["rekordbox", "traktor", "itunes", "csv"] {
            let path = base.join("output");
            let request = json!({"format": format, "path": path, "playlistIds": selected});
            dispatch(&lib, "exportLibrary", &request)?;
            let parsed = read_library(&path, Some(format))?;
            assert_eq!(arr(&parsed["tracks"]).len(), 2, "{format}");
            let playlists = arr(&parsed["playlists"]);
            let start = usize::from(format != "csv");
            assert_eq!(playlists.len(), 2 + start, "{format}");
            if format != "csv" {
                assert_eq!(playlists[0]["name"], "Sets");
                assert_eq!(playlists[1]["parentId"], playlists[0]["id"]);
                assert_eq!(playlists[2]["parentId"], playlists[0]["id"]);
            }
            assert_eq!(playlists[start]["name"], "Closer");
            assert_eq!(playlists[start]["paths"], json!([second, first]));
            assert_eq!(playlists[start + 1]["name"], "Opener");
            assert_eq!(playlists[start + 1]["paths"], json!([first, second]));
        }
        for format in ["m3u", "serato", "virtualdj"] {
            let request = json!({"format": format, "playlistIds": selected});
            assert!(dispatch(&lib, "previewLibraryExport", &request).is_err());
        }
        Ok(())
    }

    #[test]
    fn a_csv_with_chosen_columns_reads_back_and_is_remembered() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let audio = directory.path().join("First.wav");
        let path = directory.path().join("out.csv");
        let library = Library::open(&directory.path().join("library.sqlite"))?;
        library.dispatch(
            "importLibraryData",
            &json!({"tracks": [{"path": audio, "key": "10A", "tags": ["Warm Up", "A, b"],
                "energyManual": 7}]}),
        )?;
        let id = library.dispatch("state", &json!({}))?["tracks"][0]["id"].clone();
        // Selected tracks are read without energy, which the columns have to fetch.
        let request = json!({"format": "csv", "path": path, "trackIds": [id],
            "columns": ["path", "key", "tags", "energyLevel", "energyEstimated"]});
        dispatch(&library, "exportLibrary", &request)?;
        let written = fs::read_to_string(&path)?;
        assert!(written.ends_with(",B minor,7,no,\"Warm Up; A, b\"\r\n"), "{written}");

        let other = Library::open(&directory.path().join("other.sqlite"))?;
        dispatch(&other, "importLibrary", &json!({"path": path}))?;
        let track = &other.dispatch("state", &json!({}))?["tracks"][0];
        assert_eq!(track["tags"], json!(["Warm Up", "A, b"]));
        assert_eq!(track["key"], "B minor");
        // Its own file does not differ from the library in how a key is spelled.
        let again = dispatch(&library, "previewLibraryImport", &json!({"path": path}))?;
        assert_eq!(again["conflictCount"], 0, "{again}");

        let unreadable = dispatch(
            &library,
            "previewLibraryExport",
            &json!({"format": "csv", "columns": ["title"]}),
        )?;
        assert!(
            unreadable["warnings"]
                .to_string()
                .contains("cannot import this file again"),
            "{unreadable}"
        );

        library.dispatch(
            "setExportPreferences",
            &json!({"format": "csv", "columns": ["path", "title"], "keyNotation": "camelot"}),
        )?;
        library.dispatch("setExportPreferences", &json!({"format": "m3u"}))?;
        let backup = directory.path().join("backup.sqlite");
        library.dispatch("backup", &json!({"path": backup}))?;
        other.dispatch("restore", &json!({"path": backup}))?;
        let restored = other.dispatch("getExportPreferences", &json!({}))?;
        assert_eq!(restored["format"], "m3u");
        assert_eq!(restored["columns"], json!(["path", "title"]));
        assert_eq!(restored["keyNotation"], "camelot");
        Ok(())
    }

    #[test]
    fn structured_reexports_reuse_playlist_folders_and_membership() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let first = directory.path().join("First.wav");
        let second = directory.path().join("Second.wav");
        let producer = Library::open(&directory.path().join("producer.sqlite"))?;
        producer.dispatch(
            "importLibraryData",
            &json!({
                "tracks": [{"path": first, "id": "one"}, {"path": second, "id": "two"}],
                "playlists": [
                    {"id": "sets", "name": "Sets", "isFolder": true},
                    {"name": "Set", "parentId": "sets", "trackIds": ["one"]},
                ],
            }),
        )?;
        let state = producer.dispatch("state", &json!({}))?;
        let second = arr(&state["tracks"])
            .iter()
            .find(|track| track["title"] == "Second")
            .unwrap()["id"]
            .clone();
        let set = arr(&state["playlists"])
            .iter()
            .find(|playlist| playlist["name"] == "Set")
            .unwrap();
        let initial_members = &set["trackIds"];
        for (format, extension) in [("rekordbox", "xml"), ("traktor", "nml"), ("itunes", "xml")] {
            let path = directory.path().join(format!("{format}.{extension}"));
            let request = json!({"path": path, "format": format});
            let library = Library::open(&directory.path().join(format!("{format}.sqlite")))?;

            producer.dispatch(
                "updatePlaylist",
                &json!({"id": set["id"], "trackIds": initial_members}),
            )?;
            dispatch(&producer, "exportLibrary", &request)?;
            let first = dispatch(&library, "importLibrary", &request)?;
            assert_eq!(first["playlists"], 2, "{format}");
            let original = library.dispatch("state", &json!({}))?;

            producer.dispatch(
                "updatePlaylist",
                &json!({"id": set["id"], "trackIds": [second, initial_members[0]]}),
            )?;
            dispatch(&producer, "exportLibrary", &request)?;
            let repeated = dispatch(&library, "importLibrary", &request)?;
            assert_eq!(repeated["playlists"], 0, "{format}");
            assert_eq!(repeated["playlistsUpdated"], 1, "{format}");
            let updated = library.dispatch("state", &json!({}))?;
            assert_eq!(arr(&updated["playlists"]).len(), 2, "{format}");
            assert_eq!(
                updated["playlists"][0], original["playlists"][0],
                "{format}"
            );
            assert_eq!(
                updated["playlists"][1]["id"], original["playlists"][1]["id"],
                "{format}"
            );
            assert_eq!(
                arr(&updated["playlists"][1]["trackIds"]).len(),
                2,
                "{format}"
            );
        }
        Ok(())
    }

    #[test]
    fn rekordbox_discards_legacy_energy_without_losing_notes_or_tags() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("library.xml");
        fs::write(
            &path,
            concat!(
                "<DJ_PLAYLISTS><COLLECTION>",
                "<TRACK Location=\"first.wav\" Comments=\"Notes&#10;&#10;OpenLib metadata v1: ",
                "{&quot;energy&quot;:7.375,&quot;tags&quot;:[&quot;Warm-up&quot;],&quot;rating&quot;:4.25}\"/>",
                "<TRACK Location=\"second.wav\" Comments=\"OpenLib metadata v1: {&quot;energy&quot;:3}\"/>",
                "</COLLECTION></DJ_PLAYLISTS>"
            ),
        )?;
        let data = read_library(&path, Some("rekordbox"))?;
        let tracks = arr(&data["tracks"]);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0]["comment"], "Notes");
        assert_eq!(tracks[0]["tags"], json!(["Warm-up"]));
        assert_eq!(tracks[0]["rating"], 4.25);
        assert!(tracks[0].get("energy").is_none());
        assert!(text(&tracks[1]["comment"]).is_empty());
        assert!(tracks[1].get("energy").is_none());
        Ok(())
    }

    #[test]
    fn rekordbox_rejects_malformed_metadata_without_overwriting_existing_cues_or_tags() -> Result<()>
    {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("library.xml");
        let lib = Library::open(&directory.path().join("catalog.sqlite"))?;
        let location = directory.path().canonical()?.join("original.wav");
        let notes = [
            "Notes&#10;&#10;OpenLib metadata v1: {&quot;energy&quot;:7,&quot;energy&quot;:8}",
            "Notes&#10;&#10;OpenLib metadata v1: {&quot;tags&quot;:[&quot;Valid&quot;],&quot;path&quot;:&quot;x&quot;}",
            "Notes&#10;&#10;OpenLib metadata v1: {&quot;tags&quot;:[&quot;\\ud800&quot;]}",
            "Notes&#10;&#10;OpenLib metadata v1: {&quot;energy&quot;:false}",
        ];
        let cues = json!([{"time": 1, "name": "Start", "type": "cue"}]);
        let tags = json!(["Original"]);
        lib.dispatch(
            "importLibraryData",
            &json!({"tracks": [{"path": location, "tags": tags, "cues": cues}]}),
        )?;
        for comment in notes {
            let location = uri(&location.to_string_lossy(), true);
            fs::write(
                &path,
                format!(
                    "<DJ_PLAYLISTS><COLLECTION><TRACK Location=\"{location}\" Comments=\"{comment}\"/></COLLECTION></DJ_PLAYLISTS>"
                ),
            )?;
            dispatch(&lib, "importLibrary", &json!({"path": path}))?;
            let state = lib.dispatch("state", &json!({}))?;
            let track = &state["tracks"][0];
            assert_eq!(track["tags"], tags);
            assert_eq!(track["cues"], cues);
            assert!(text(&track["comment"]).starts_with("Notes\n\nOpenLib metadata v1: "));
        }
        Ok(())
    }

    /// A path of another system: one from Windows elsewhere, and one from a Mac on Windows.
    #[test]
    fn exports_keep_tracks_of_another_system() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let lib = Library::open(&directory.path().join("catalog.sqlite"))?;
        let (first, second) = if cfg!(windows) {
            ("/Users/dj/Music/Łódź & 50 % #1.mp3", "/Volumes/USB/Sets/b c.mp3")
        } else {
            (r"C:\Music\Łódź & 50 % #1.mp3", r"D:\Sets\b c.mp3")
        };
        let tracks = json!([{"path": first, "title": "First"}, {"path": second, "title": "Second"}]);
        lib.dispatch("importLibraryData", &json!({"tracks": tracks}))?;
        for (format, name) in [
            ("rekordbox", "a.xml"),
            ("traktor", "a.nml"),
            ("itunes", "b.xml"),
            ("virtualdj", "c.xml"),
            ("m3u", "a.m3u8"),
            ("csv", "a.csv"),
        ] {
            let path = directory.path().join(name);
            let result = dispatch(&lib, "exportLibrary", &json!({"path": path, "format": format}))?;
            assert_eq!((&result["tracks"], &result["missing"]), (&json!(2), &json!(2)), "{format}");
            let read = read_library(&path, Some(format))?;
            let paths: Vec<_> = arr(&read["tracks"]).iter().map(|track| text(&track["path"])).collect();
            assert_eq!(paths, [first, second], "{format}");
            let written = fs::read_to_string(&path)?;
            match format {
                "rekordbox" | "itunes" if cfg!(windows) => assert!(
                    written.contains("file://localhost/Users/dj/Music/%C5%81%C3%B3d%C5%BA%20%26%2050%20%25%20%231.mp3"),
                    "{written}"
                ),
                "traktor" if cfg!(windows) => {
                    assert!(written.contains("VOLUME=\"Macintosh HD\"") && written.contains("VOLUME=\"USB\""));
                }
                _ => {}
            }
        }
        Ok(())
    }

    #[test]
    fn a_serato_crate_leaves_out_tracks_of_another_system() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonical()?;
        let lib = Library::open(&root.join("catalog.sqlite"))?;
        let (foreign, second, other_drive) = if cfg!(windows) {
            // A drive that the temporary folder is not on.
            let drive = if root.starts_with(r"Q:\") { "R" } else { "Q" };
            ("/Users/dj/a.mp3", "/Volumes/USB/b.mp3", format!(r"{drive}:\c.mp3"))
        } else {
            (r"C:\Music\a.mp3", r"\\nas\Music\b.mp3", "/Volumes/Elsewhere/c.mp3".into())
        };
        let local = root.join("Local.wav");
        fs::write(&local, [])?;
        lib.dispatch(
            "importLibraryData",
            &json!({"tracks": [{"path": foreign, "tags": ["Lost"]}, {"path": local}, {"path": second}, {"path": other_drive}]}),
        )?;
        let state = lib.dispatch("state", &json!({}))?;
        let request = |paths: &[&str]| {
            let ids: Vec<_> = paths
                .iter()
                .map(|path| {
                    let mut tracks = arr(&state["tracks"]).iter();
                    &tracks.find(|track| track["path"] == *path).unwrap()["id"]
                })
                .collect();
            json!({"path": root.join("Set.crate"), "format": "serato", "trackIds": ids})
        };
        let local = local.to_str().unwrap();

        for (paths, warning) in [
            (&[foreign, local][..], "1 track will be left out"),
            (&[foreign, local, second], "2 tracks will be left out"),
        ] {
            let mut request = request(paths);
            let preview = dispatch(&lib, "previewLibraryExport", &request)?;
            assert_eq!((&preview["tracks"], &preview["missing"]), (&json!(1), &json!(0)));
            let warnings = arr(&preview["warnings"]);
            assert!(warnings.iter().any(|item| text(item).starts_with(warning)), "{preview}");
            assert!(!warnings.iter().any(|item| text(item).contains("custom tags")));
            request["review"] = preview;
            assert_eq!(dispatch(&lib, "exportLibrary", &request)?["tracks"], 1);
            let read = read_library(&root.join("Set.crate"), None)?;
            assert_eq!(arr(&read["tracks"]).len(), 1);
            assert_eq!(read["tracks"][0]["path"], local);
        }

        let before = fs::read(root.join("Set.crate"))?;
        let error = |paths: &[&str]| {
            dispatch(&lib, "exportLibrary", &request(paths)).unwrap_err().to_string()
        };
        assert!(error(&[foreign, second]).contains("nothing to put in the Serato crate"));
        assert!(error(&[local, &other_drive]).contains("same drive"));
        assert_eq!(fs::read(root.join("Set.crate"))?, before);
        Ok(())
    }

    #[test]
    fn independent_rekordbox_and_traktor_windows_references_import() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("foreign.xml");
        fs::write(
            &path,
            r#"
            <DJ_PLAYLISTS Version="1.0.0">
              <COLLECTION Entries="2">
               <TRACK TrackID="24" Name="Tokyo" Artist="Kaori" Location="file://localhost/C:/Music/hi%20there.wav"
                      AverageBpm="127.5" TotalTime="270" Rating="204">
                <TEMPO Inizio="0.5" Bpm="127.5" Metro="4/4" Battito="1"/>
                <POSITION_MARK Name="Loop" Type="4" Start="12" End="13.5" Num="3" Red="0" Green="255" Blue="100"/>
               </TRACK>
               <TRACK TrackID="25" Name="Streaming" Location="spotify:track:abc"/>
              </COLLECTION>
              <PLAYLISTS><NODE Type="0" Name="ROOT"><NODE Type="1" Name="Zero" KeyType="0">
               <TRACK Key="24"/><TRACK Key="25"/>
              </NODE></NODE></PLAYLISTS>
            </DJ_PLAYLISTS>"#,
        )?;
        let parsed = read_library(&path, Some("rekordbox-xml"))?;
        let track = &parsed["tracks"][0];
        assert_eq!(track["path"], r"C:\Music\hi there.wav");
        assert_eq!(track["rating"], 4);
        assert_eq!(track["cues"][0]["color"], "#00ff64");
        assert_eq!(parsed["playlists"][0]["paths"], json!([track["path"]]));

        fs::write(
            &path,
            r#"<NML VERSION="19">
        <COLLECTION ENTRIES="1">
         <ENTRY TITLE="Crate Import" ARTIST="River">
          <LOCATION DIR="/:Sample Music/:" FILE="cue.wav" VOLUME="D:"/>
          <INFO PLAYTIME="23" RANKING="255" RELEASE_DATE="2024/4/2"/>
          <TEMPO BPM="136.0"/>
          <CUE_V2 NAME="Grid" TYPE="4" START="230.0" LEN="0" HOTCUE="-1"/>
          <CUE_V2 NAME="Hot Loop" TYPE="5" START="1000" LEN="1765" HOTCUE="2"/>
         </ENTRY>
        </COLLECTION>
        <PLAYLISTS><NODE TYPE="FOLDER" NAME="$ROOT"><SUBNODES COUNT="1">
         <NODE TYPE="PLAYLIST" NAME="Fixture"><PLAYLIST ENTRIES="1" TYPE="LIST">
          <ENTRY><PRIMARYKEY TYPE="TRACK" KEY="D:/:Sample Music/:cue.wav"/></ENTRY>
         </PLAYLIST></NODE>
        </SUBNODES></NODE></PLAYLISTS>
        </NML>"#,
        )?;
        let parsed = read_library(&path, Some("nml"))?;
        let track = &parsed["tracks"][0];
        assert_eq!(track["path"], r"D:\Sample Music\cue.wav");
        assert_eq!(track["year"], 2024);
        assert_eq!(track["grid"][0]["time"].as_f64(), Some(0.23));
        assert!((track["cues"][0]["end"].as_f64().unwrap() - 2.765).abs() < 1e-9);
        assert_eq!(parsed["playlists"][0]["paths"], json!([track["path"]]));
        Ok(())
    }
}
