use crate::library::Library;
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

mod structured;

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
    path
}

fn absolute(value: &Path) -> Result<PathBuf> {
    let value = if let Ok(rest) = value.strip_prefix("~") {
        std::env::var_os("HOME")
            .map_or_else(|| value.to_owned(), |home| PathBuf::from(home).join(rest))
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
    let filename = if windows(&path) {
        path.rsplit('\\').next().unwrap_or(&path)
    } else {
        &path
    };
    let derived = Path::new(filename).file_stem()?.to_string_lossy();
    let mut item = json!({"path": path, "title": derived, "cues": [], "grid": []});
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
    json!({"id": ident.filter(|id| !id.is_empty()).map_or_else(id, str::to_owned),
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

fn single_list<'a>(tracks: &'a [Value], playlists: &[Value]) -> Vec<&'a Value> {
    if playlists.len() != 1 || playlists[0]["isFolder"] == true {
        return tracks.iter().collect();
    }
    let ids = tracks
        .iter()
        .map(|track| (text(&track["id"]), track))
        .collect();
    members(&playlists[0], &ids)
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
    let headers: Vec<_> = reader
        .headers()?
        .iter()
        .map(|column| column.trim().to_lowercase())
        .collect();
    let mut tracks = Vec::new();
    let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
    let mut indices = HashMap::new();
    for row in reader.records() {
        let row = row?;
        let row: HashMap<_, _> = headers.iter().map(String::as_str).zip(row.iter()).collect();
        let value = |key| row.get(key).copied().unwrap_or_default();
        let path = value("path");
        let path = if path.is_empty() {
            value("location")
        } else {
            path
        };
        if let Some(item) = track(
            path,
            base,
            FIELDS
                .iter()
                .map(|&key| (key.into(), json!(value(key))))
                .collect(),
        ) {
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

fn write_csv(tracks: &[Value], playlists: &[Value]) -> Result<Vec<u8>> {
    let mut writer = csv::WriterBuilder::new()
        .terminator(csv::Terminator::CRLF)
        .from_writer(Vec::new());
    writer.write_record(
        std::iter::once("path")
            .chain(FIELDS.iter().copied())
            .chain(std::iter::once("playlist")),
    )?;
    let ids = tracks
        .iter()
        .map(|track| (text(&track["id"]), track))
        .collect();
    let mut included = HashSet::new();
    let mut write_track = |track: &Value, playlist: &str| -> Result<()> {
        writer.write_record(
            std::iter::once(string(&track["path"]))
                .chain(FIELDS.iter().map(|field| string(&track[*field])))
                .chain(std::iter::once(playlist.into())),
        )?;
        Ok(())
    };
    for item in playlists.iter().filter(|item| item["isFolder"] != true) {
        for track in members(item, &ids) {
            write_track(track, text(&item["name"]))?;
            included.insert(text(&track["id"]));
        }
    }
    for track in tracks
        .iter()
        .filter(|track| !included.contains(text(&track["id"])))
    {
        write_track(track, "")?;
    }
    writer
        .into_inner()
        .map_err(|error| error.into_error().into())
}

fn write_m3u(tracks: &[Value], playlists: &[Value]) -> Vec<u8> {
    let mut output = "#EXTM3U\n".to_owned();
    for track in single_list(tracks, playlists) {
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

fn crate_root(path: &Path) -> &Path {
    let mut parts = path.components();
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

fn write_serato(path: &Path, tracks: &[Value], playlists: &[Value]) -> Result<Vec<u8>> {
    let playlists: Vec<_> = playlists
        .iter()
        .filter(|item| item["isFolder"] != true)
        .cloned()
        .collect();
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
    for track in single_list(tracks, &playlists) {
        let source = text(&track["path"]);
        let message = "Save the Serato crate on the same drive as its audio files.";
        ensure!(
            !windows(source) && crate_root(Path::new(source)) == root,
            "{message}"
        );
        let reference = Path::new(source).strip_prefix(root).context(message)?;
        let mut nested = Vec::new();
        serato_record(&mut nested, b"ptrk", &encode(&reference.to_string_lossy()))?;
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
    let (tracks, playlists) = match requested.or(inferred) {
        Some("serato") => read_serato(&path, &data)?,
        Some("m3u") => read_m3u(
            std::str::from_utf8(&data)?.trim_start_matches('\u{feff}'),
            base,
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or_default(),
        ),
        Some("csv") => read_csv(
            std::str::from_utf8(&data)?.trim_start_matches('\u{feff}'),
            base,
        )?,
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
    Ok(json!({"tracks": unique, "playlists": playlists, "warnings": warnings}))
}

pub fn write_library(
    path: &Path,
    format: &str,
    tracks: &[Value],
    playlists: &[Value],
) -> Result<Value> {
    let format = normalize_format(format);
    let path = absolute(path)?;
    let base = path.parent().context("Choose an export file.")?;
    let mut warnings = Vec::new();
    let normalized: Vec<_> = tracks
        .iter()
        .filter_map(|original| {
            let mut track = original.clone();
            track["path"] = json!(local_path(text(&track["path"]), base)?);
            Some(track)
        })
        .collect();
    if tracks.len() != normalized.len() {
        warnings.push("Streaming or virtual tracks without local paths were skipped.");
    }
    let tracks = normalized.as_slice();
    if playlists.iter().any(|item| !item["smartRules"].is_null()) {
        warnings.push("Smart playlists were exported as their current track lists.");
    }
    if matches!(format, "itunes" | "csv" | "m3u" | "serato")
        && tracks
            .iter()
            .any(|track| !arr(&track["cues"]).is_empty() || !arr(&track["grid"]).is_empty())
    {
        warnings.push("Cue points and beatgrids are unavailable in this format.");
    }
    if matches!(format, "traktor" | "virtualdj")
        && tracks.iter().any(|track| {
            arr(&track["cues"])
                .iter()
                .any(|cue| !text(&cue["color"]).is_empty())
        })
    {
        warnings.push("Cue colors were omitted.");
    }
    if format == "traktor"
        && tracks.iter().any(|track| {
            let grid = arr(&track["grid"]);
            grid.first()
                .is_some_and(|first| grid.iter().any(|mark| n(&mark["bpm"]) != n(&first["bpm"])))
        })
    {
        warnings.push(
            "Traktor NML exports the track tempo with grid anchors. Tempo changes were flattened.",
        );
    }
    if format == "virtualdj" && !playlists.is_empty() {
        warnings.push(
            "VirtualDJ database XML contains tracks only. Export playlists separately as M3U.",
        );
    }
    if format == "m3u" && playlists.len() > 1 {
        warnings.push(
            "M3U holds one flat track list. Export playlists separately to retain each order.",
        );
    }
    if format == "csv" && playlists.iter().any(|item| item["isFolder"] == true) {
        warnings.push("CSV represents playlist names without folders.");
    }
    if format == "serato" {
        warnings.push("Legacy Serato crate files contain only ordered track paths. Use a separate export for each crate.");
    }
    if format == "rekordbox"
        && tracks
            .iter()
            .any(|track| !structured::rekordbox_metadata(track).is_empty())
    {
        warnings.push("OpenLib stores custom tags and other extended values in Rekordbox Comments. Rekordbox XML does not create My Tag assignments.");
    }
    let data = match format {
        "m3u" => write_m3u(tracks, playlists),
        "csv" => write_csv(tracks, playlists)?,
        "serato" => write_serato(&path, tracks, playlists)?,
        "rekordbox" | "traktor" | "virtualdj" | "itunes" => {
            structured::write(format, tracks, playlists)?
        }
        _ => bail!("Unsupported format: {format}"),
    };
    let mut target = NamedTempFile::new_in(base)
        .with_context(|| format!("Could not write {}", path.display()))?;
    target.write_all(&data)?;
    target.as_file().sync_all()?;
    target.persist(&path)?;
    Ok(json!({"path": path, "format": format, "tracks": tracks.len(), "warnings": warnings}))
}

pub fn dispatch(lib: &Library, action: &str, payload: &Value) -> Result<Value> {
    let path = Path::new(
        payload["path"]
            .as_str()
            .filter(|path| !path.trim().is_empty())
            .context("Choose a library file.")?,
    );
    match action {
        "importLibrary" => {
            let mut data = read_library(path, payload["format"].as_str())?;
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
            Ok(result)
        }
        "exportLibrary" => {
            let state = lib.dispatch("state", &json!({}))?;
            let mut tracks = arr(&state["tracks"]).to_vec();
            let mut playlists = arr(&state["playlists"]).to_vec();
            if let Some(id) = payload["playlistId"].as_str().filter(|id| !id.is_empty()) {
                playlists.retain(|item| item["id"] == id);
                ensure!(
                    playlists
                        .first()
                        .is_some_and(|item| item["isFolder"] != true),
                    "Select a playlist to export."
                );
                let members: HashSet<_> = arr(&playlists[0]["trackIds"])
                    .iter()
                    .filter_map(Value::as_str)
                    .collect();
                tracks.retain(|track| members.contains(text(&track["id"])));
            } else {
                tracks.retain(|track| track["archived"] != true);
            }
            write_library(
                path,
                payload["format"]
                    .as_str()
                    .context("Choose an export format.")?,
                &tracks,
                &playlists,
            )
        }
        _ => bail!("Unsupported format action: {action}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            let result = write_library(&path, format, &tracks, lists)?;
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
        let location = directory.path().canonicalize()?.join("original.wav");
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
