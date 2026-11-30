use super::{
    Documents, arr, cue, id, local_path, members, n, parse, playlist, string, text, track, uri,
    windows,
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, NaiveDate, NaiveDateTime};
use plist::{Dictionary, Value as Plist};
use roxmltree::{Document, Node, ParsingOptions};
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor},
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    io::Cursor,
    path::Path,
};

const RB: &[(&str, &str)] = &[
    ("title", "Name"),
    ("artist", "Artist"),
    ("album", "Album"),
    ("genre", "Genre"),
    ("bpm", "AverageBpm"),
    ("key", "Tonality"),
    ("duration", "TotalTime"),
    ("year", "Year"),
    ("comment", "Comments"),
    ("rating", "Rating"),
    ("composer", "Composer"),
    ("grouping", "Grouping"),
    ("trackNumber", "TrackNumber"),
    ("remixer", "Remixer"),
    ("label", "Label"),
    ("mix", "Mix"),
    ("sampleRate", "SampleRate"),
    ("bitrate", "BitRate"),
    ("addedAt", "DateAdded"),
    ("color", "Colour"),
];
const VDJ: &[(&str, &str)] = &[
    ("artist", "Author"),
    ("title", "Title"),
    ("album", "Album"),
    ("genre", "Genre"),
    ("year", "Year"),
    ("comment", "Comment"),
];
const ITUNES: &[(&str, &str)] = &[
    ("title", "Name"),
    ("artist", "Artist"),
    ("album", "Album"),
    ("genre", "Genre"),
    ("bpm", "BPM"),
    ("duration", "Total Time"),
    ("year", "Year"),
    ("comment", "Comments"),
    ("rating", "Rating"),
];
const PREFIX: &str = "OpenLib metadata v1: ";

type Element<'a, 'input> = Node<'a, 'input>;

fn child<'a, 'input>(node: Element<'a, 'input>, tag: &str) -> Option<Element<'a, 'input>> {
    node.children().find(|node| node.has_tag_name(tag))
}
fn children<'a, 'input>(
    node: Element<'a, 'input>,
    tag: &'static str,
) -> impl Iterator<Item = Element<'a, 'input>> {
    node.children().filter(move |node| node.has_tag_name(tag))
}
fn attr<'a>(node: Element<'a, '_>, attribute: &str) -> &'a str {
    node.attribute(attribute).unwrap_or_default()
}
fn attrs(node: Element<'_, '_>, map: &[(&str, &str)]) -> Map<String, Value> {
    map.iter()
        .filter_map(|(field, attribute)| {
            Some(((*field).into(), json!(node.attribute(*attribute)?)))
        })
        .collect()
}
fn decimal(node: Element<'_, '_>, name: &str) -> f64 {
    parse(node.attribute(name)).unwrap_or_default()
}

fn day(value: &str) -> Option<&str> {
    let date = value.get(..10)?;
    NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    if value != date
        && (!value[10..].starts_with('T')
            || DateTime::parse_from_rfc3339(value).is_err()
                && value.parse::<NaiveDateTime>().is_err())
    {
        return None;
    }
    Some(date)
}

fn color(value: &str) -> Option<String> {
    let data = value
        .strip_prefix('#')
        .or_else(|| value.strip_prefix("0x"))
        .or_else(|| value.strip_prefix("0X"))?;
    (data.len() == 6 && data.bytes().all(|value| value.is_ascii_hexdigit()))
        .then(|| format!("#{}", data.to_ascii_lowercase()))
}

fn allowed(key: &str, value: &Value) -> bool {
    match key {
        "duration" | "bitrate" | "rating" => value.as_f64().is_some_and(|value| {
            value.is_finite() && value >= 0.0 && (key != "rating" || value <= 5.0)
        }),
        // Accept old trailers so their notes and other fields still round-trip.
        "energy" => value
            .as_f64()
            .is_some_and(|value| value.is_finite() && value >= 0.0),
        "albumArtist" | "color" => !text(value).trim().is_empty(),
        "addedAt" => day(text(value)).is_some(),
        "tags" => value
            .as_array()
            .is_some_and(|tags| tags.iter().all(|tag| !text(tag).trim().is_empty())),
        _ => false,
    }
}

struct Metadata(Map<String, Value>);

impl<'de> Deserialize<'de> for Metadata {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct Object;
        impl<'de> Visitor<'de> for Object {
            type Value = Metadata;
            fn expecting(&self, result: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                result.write_str("an OpenLib metadata object")
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Metadata, A::Error> {
                let mut result = Map::new();
                while let Some((key, value)) = map.next_entry::<String, Value>()? {
                    if !allowed(&key, &value) || result.insert(key, value).is_some() {
                        return Err(serde::de::Error::custom(
                            "invalid or repeated metadata field",
                        ));
                    }
                }
                Ok(Metadata(result))
            }
        }
        deserializer.deserialize_map(Object)
    }
}

fn split_comments(value: &str) -> (&str, Map<String, Value>) {
    let (notes, trailer) = value
        .rsplit_once("\n\n")
        .or_else(|| value.rsplit_once("\r\n\r\n"))
        .unwrap_or(("", value));
    if let Some(payload) = trailer.strip_prefix(PREFIX).filter(|payload| {
        payload.starts_with('{') && payload.ends_with('}') && !payload.contains(['\r', '\n'])
    }) && let Ok(Metadata(mut metadata)) = serde_json::from_str(payload)
        && !metadata.is_empty()
    {
        metadata.remove("energy");
        return (notes, metadata);
    }
    (value, Map::new())
}

pub(super) fn rekordbox_metadata(track: &Value) -> Map<String, Value> {
    let mut metadata = Map::new();
    for key in [
        "albumArtist",
        "tags",
        "addedAt",
        "color",
        "duration",
        "bitrate",
        "rating",
    ] {
        let value = &track[key];
        if !allowed(key, value) {
            continue;
        }
        let keep = match key {
            "tags" => !arr(value).is_empty(),
            "addedAt" => day(text(value)).is_some_and(|day| day != text(value)),
            "color" => color(text(value)).is_none(),
            "duration" | "rating" => n(value).fract() != 0.0,
            "bitrate" => n(value) % 1000.0 != 0.0,
            _ => true,
        };
        if keep {
            let value = match value.as_f64() {
                Some(value) if value.fract() == 0.0 && value < i64::MAX as f64 => {
                    json!(value as i64)
                }
                _ => value.clone(),
            };
            metadata.insert(key.into(), value);
        }
    }
    metadata
}

fn rekordbox_track(node: Element<'_, '_>, base: &Path) -> Option<Value> {
    let mut fields = attrs(node, &RB[..10]);
    for (field, attribute) in [
        ("rating", "Rating"),
        ("duration", "TotalTime"),
        ("bpm", "AverageBpm"),
        ("year", "Year"),
    ] {
        fields.remove(field);
        if let Some(value) = parse(node.attribute(attribute)) {
            fields.insert(
                field.into(),
                json!(if field == "rating" {
                    value / 51.0
                } else {
                    value
                }),
            );
        }
    }
    let (notes, metadata) = split_comments(attr(node, "Comments"));
    fields.insert("comment".into(), json!(notes));
    let mut item = track(attr(node, "Location"), base, fields)?;
    let data = item.as_object_mut()?;
    for (field, attribute) in RB.iter().copied().skip(10) {
        let value = attr(node, attribute);
        let result = match field {
            "trackNumber" | "sampleRate" | "bitrate" => parse(Some(value))
                .filter(|number| *number >= 0.0)
                .map(|number| {
                    json!(if field == "bitrate" {
                        number * 1000.0
                    } else {
                        number
                    })
                }),
            "addedAt" => day(value).filter(|day| *day == value).map(|day| json!(day)),
            "color" => color(value).map(|color| json!(color)),
            _ => (!value.is_empty()).then(|| json!(value)),
        };
        if let Some(result) = result {
            data.insert(field.into(), result);
        }
    }
    if !metadata.is_empty() {
        data.extend(metadata);
        data.insert("comment".into(), json!(notes));
    }
    item["grid"] = json!(
        children(node, "TEMPO")
            .map(|mark| {
                let mut grid =
                    json!({"time": decimal(mark, "Inizio"), "bpm": decimal(mark, "Bpm")});
                if let Some(beat) = mark.attribute("Battito") {
                    grid["beat"] = json!(parse(Some(beat)).unwrap_or(1.0) as i64);
                }
                grid
            })
            .collect::<Vec<_>>()
    );
    item["cues"] = json!(
        children(node, "POSITION_MARK")
            .filter_map(|mark| {
                let kind = attr(mark, "Type");
                if !matches!(kind, "" | "0" | "4") {
                    return None;
                }
                let mut item = cue(
                    decimal(mark, "Start"),
                    attr(mark, "Name"),
                    kind == "4",
                    mark.attribute("End").map(|_| decimal(mark, "End")),
                    parse(mark.attribute("Num")),
                );
                let rgb = ["Red", "Green", "Blue"].map(|key| {
                    parse(mark.attribute(key)).filter(|value| (0.0..=255.0).contains(value))
                });
                if let [Some(red), Some(green), Some(blue)] = rgb {
                    item["color"] = json!(format!(
                        "#{:02x}{:02x}{:02x}",
                        red as u8, green as u8, blue as u8
                    ));
                }
                Some(item)
            })
            .collect::<Vec<_>>()
    );
    Some(item)
}

fn rekordbox_lists(
    node: Element<'_, '_>,
    base: &Path,
    ids: &HashMap<String, Value>,
    parent: Option<&str>,
    depth: usize,
    output: &mut Vec<Value>,
) -> Result<()> {
    ensure!(depth < 128, "Playlist nesting exceeds 128 levels.");
    for node in children(node, "NODE") {
        let name = attr(node, "Name");
        let folder = attr(node, "Type") == "0";
        if folder && name == "ROOT" && parent.is_none() {
            rekordbox_lists(node, base, ids, None, depth + 1, output)?;
            continue;
        }
        let paths = children(node, "TRACK")
            .filter_map(|mark| {
                let key = attr(mark, "Key");
                if attr(node, "KeyType") == "1" {
                    local_path(key, base).map(|path| json!(path))
                } else {
                    ids.get(key).cloned()
                }
            })
            .collect();
        let item = playlist(name, paths, parent, folder, None);
        let id = string(&item["id"]);
        output.push(item);
        if folder {
            rekordbox_lists(node, base, ids, Some(&id), depth + 1, output)?;
        }
    }
    Ok(())
}

fn read_rekordbox(root: Element<'_, '_>, base: &Path) -> Result<Documents> {
    let mut ids = HashMap::new();
    let tracks = child(root, "COLLECTION")
        .into_iter()
        .flat_map(|node| children(node, "TRACK"))
        .filter_map(|node| {
            let item = rekordbox_track(node, base)?;
            ids.insert(attr(node, "TrackID").to_owned(), item["path"].clone());
            Some(item)
        })
        .collect();
    let mut playlists = Vec::new();
    if let Some(node) = child(root, "PLAYLISTS") {
        rekordbox_lists(node, base, &ids, None, 0, &mut playlists)?;
    }
    Ok((tracks, playlists))
}

fn traktor_path(node: Element<'_, '_>) -> Option<String> {
    let directory = attr(node, "DIR").replace("/:", "/");
    let mut directory = directory.trim_matches('/').to_owned();
    let volume = attr(node, "VOLUME");
    let filename = attr(node, "FILE");
    if filename.is_empty() {
        return None;
    }
    if matches!(volume.as_bytes(), [drive, b':'] if drive.is_ascii_alphabetic()) || windows(volume)
    {
        return Some(format!("{volume}/{directory}/{filename}"));
    }
    if !volume.is_empty()
        && !["macintosh hd", "macintosh hd - data", "/"]
            .contains(&volume.to_ascii_lowercase().as_str())
        && !directory.starts_with("Volumes/")
    {
        directory = format!("Volumes/{volume}/{directory}")
            .trim_end_matches('/')
            .into();
    }
    Some(if directory.is_empty() {
        format!("/{filename}")
    } else {
        format!("/{directory}/{filename}")
    })
}

fn traktor_lists(
    node: Element<'_, '_>,
    ids: &HashMap<String, Value>,
    parent: Option<&str>,
    depth: usize,
    output: &mut Vec<Value>,
) -> Result<()> {
    ensure!(depth < 128, "Playlist nesting exceeds 128 levels.");
    for node in children(node, "NODE") {
        let name = attr(node, "NAME");
        if let Some(subnodes) = child(node, "SUBNODES") {
            if name == "$ROOT" && parent.is_none() {
                traktor_lists(subnodes, ids, None, depth + 1, output)?;
                continue;
            }
            let item = playlist(name, Vec::new(), parent, true, None);
            let id = string(&item["id"]);
            output.push(item);
            traktor_lists(subnodes, ids, Some(&id), depth + 1, output)?;
        } else {
            let source = child(node, "PLAYLIST");
            let paths = source
                .into_iter()
                .flat_map(|node| children(node, "ENTRY"))
                .filter_map(|node| ids.get(attr(child(node, "PRIMARYKEY")?, "KEY")).cloned())
                .collect();
            let mut item = playlist(name, paths, parent, false, None);
            item["sourceId"] = json!(source.and_then(|list| list.attribute("UUID")));
            output.push(item);
        }
    }
    Ok(())
}

fn read_traktor(root: Element<'_, '_>, base: &Path) -> Result<Documents> {
    let mut ids = HashMap::new();
    let tracks = child(root, "COLLECTION")
        .into_iter()
        .flat_map(|node| children(node, "ENTRY"))
        .filter_map(|node| {
            let location = child(node, "LOCATION")?;
            let path = traktor_path(location)?;
            let mut fields = attrs(node, &[("title", "TITLE"), ("artist", "ARTIST")]);
            if let Some(album) = child(node, "ALBUM") {
                fields.extend(attrs(album, &[("album", "TITLE")]));
            }
            if let Some(info) = child(node, "INFO") {
                fields.extend(attrs(
                    info,
                    &[("genre", "GENRE"), ("key", "KEY"), ("comment", "COMMENT")],
                ));
                if let Some(duration) = info
                    .attribute("PLAYTIME_FLOAT")
                    .or_else(|| info.attribute("PLAYTIME"))
                {
                    fields.insert("duration".into(), json!(duration));
                }
                if let Some(year) = attr(info, "RELEASE_DATE").get(..4) {
                    fields.insert("year".into(), json!(year));
                }
                fields.insert("rating".into(), json!(decimal(info, "RANKING") / 51.0));
            } else {
                fields.insert("rating".into(), json!(0));
            }
            if fields.get("key").is_none_or(|key| text(key).is_empty())
                && let Some(key) = child(node, "MUSICAL_KEY")
            {
                fields.extend(attrs(key, &[("key", "VALUE")]));
            }
            if let Some(tempo) = child(node, "TEMPO") {
                fields.extend(attrs(tempo, &[("bpm", "BPM")]));
            }
            let mut item = track(&path, base, fields)?;
            let bpm = n(&item["bpm"]);
            let mut cues = Vec::new();
            let mut grid = Vec::new();
            for mark in children(node, "CUE_V2") {
                let time = decimal(mark, "START") / 1000.0;
                let kind = attr(mark, "TYPE");
                if kind == "4" {
                    grid.push(json!({"time": time, "bpm": bpm}));
                } else {
                    cues.push(cue(
                        time,
                        attr(mark, "NAME"),
                        kind == "5",
                        Some(time + decimal(mark, "LEN") / 1000.0),
                        parse(mark.attribute("HOTCUE")),
                    ));
                }
            }
            item["cues"] = json!(cues);
            item["grid"] = json!(grid);
            let key = format!(
                "{}{}{}",
                attr(location, "VOLUME"),
                attr(location, "DIR"),
                attr(location, "FILE")
            );
            ids.insert(key.replace("/:", "/"), item["path"].clone());
            ids.insert(key, item["path"].clone());
            Some(item)
        })
        .collect();
    let mut playlists = Vec::new();
    if let Some(node) = child(root, "PLAYLISTS") {
        traktor_lists(node, &ids, None, 0, &mut playlists)?;
    }
    Ok((tracks, playlists))
}

fn read_virtualdj(root: Element<'_, '_>, base: &Path) -> Documents {
    let tracks = children(root, "Song")
        .filter_map(|node| {
            let mut fields = child(node, "Tags").map_or_else(Map::new, |tag| attrs(tag, VDJ));
            if let Some(info) = child(node, "Infos") {
                fields.extend(attrs(info, &[("duration", "SongLength")]));
            }
            let mut period = 0.0;
            if let Some(scan) = child(node, "Scan") {
                fields.extend(attrs(scan, &[("key", "Key")]));
                period = decimal(scan, "Bpm");
                if period > 0.0 {
                    fields.insert(
                        "bpm".into(),
                        json!((60_000_000.0 / period).round() / 1_000_000.0),
                    );
                }
            }
            let mut item = track(attr(node, "FilePath"), base, fields)?;
            let mut grid = Vec::new();
            let mut cues = Vec::new();
            for mark in children(node, "Poi") {
                let kind = attr(mark, "Type").to_ascii_lowercase();
                let time = decimal(mark, "Pos");
                match kind.as_str() {
                    "beatgrid" => {
                        let period = parse(mark.attribute("Bpm")).unwrap_or(period);
                        if period > 0.0 {
                            grid.push(json!({"time": time, "bpm": 60.0 / period}));
                        }
                    }
                    "cue" | "loop" => {
                        let beats = decimal(mark, "Size");
                        let end = (period != 0.0 && beats != 0.0).then_some(time + beats * period);
                        cues.push(cue(
                            time,
                            attr(mark, "Name"),
                            kind == "loop",
                            end,
                            Some(decimal(mark, "Num") - 1.0),
                        ));
                    }
                    _ => (),
                }
            }
            item["grid"] = json!(grid);
            item["cues"] = json!(cues);
            Some(item)
        })
        .collect();
    (tracks, Vec::new())
}

fn plist_text<'a>(object: &'a Dictionary, key: &str) -> &'a str {
    object
        .get(key)
        .and_then(Plist::as_string)
        .unwrap_or_default()
}
fn plist_id(value: Option<&Plist>) -> Option<String> {
    let value = value?;
    value
        .as_string()
        .map(str::to_owned)
        .or_else(|| value.as_signed_integer().map(|value| value.to_string()))
        .or_else(|| value.as_unsigned_integer().map(|value| value.to_string()))
}
fn plist_num(value: Option<&Plist>) -> f64 {
    let Some(value) = value else {
        return 0.0;
    };
    value
        .as_real()
        .or_else(|| value.as_signed_integer().map(|value| value as f64))
        .or_else(|| value.as_unsigned_integer().map(|value| value as f64))
        .or_else(|| parse(value.as_string()))
        .unwrap_or_default()
}
fn plist_truth(value: Option<&Plist>) -> bool {
    value.is_some_and(|value| {
        value.as_boolean().unwrap_or_else(|| {
            !value.as_string().unwrap_or_default().is_empty() || plist_num(Some(value)) != 0.0
        })
    })
}
fn read_itunes(data: &[u8], base: &Path) -> Result<Documents> {
    let data = Plist::from_reader(Cursor::new(data))?;
    let data = data
        .as_dictionary()
        .context("Expected an Apple Music library dictionary.")?;
    let mut ids = HashMap::new();
    let tracks = data
        .get("Tracks")
        .and_then(Plist::as_dictionary)
        .into_iter()
        .flatten()
        .filter_map(|(key, item)| {
            let item = item.as_dictionary()?;
            let fields = ITUNES
                .iter()
                .filter_map(|&(field, attribute)| {
                    let value = match field {
                        "duration" => json!(plist_num(item.get(attribute)) / 1000.0),
                        "rating" => json!(plist_num(item.get(attribute)) / 20.0),
                        "year" | "bpm" => json!(plist_num(Some(item.get(attribute)?))),
                        _ => json!(plist_text(item, attribute)),
                    };
                    Some((field.into(), value))
                })
                .collect();
            let track = track(plist_text(item, "Location"), base, fields)?;
            ids.insert(
                plist_id(item.get("Track ID")).unwrap_or_else(|| key.clone()),
                track["path"].clone(),
            );
            Some(track)
        })
        .collect();
    let playlists = data
        .get("Playlists")
        .and_then(Plist::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let item = item.as_dictionary()?;
            if ["Master", "Distinguished Kind", "Music"]
                .iter()
                .any(|field| plist_truth(item.get(field)))
            {
                return None;
            }
            let paths = item
                .get("Playlist Items")
                .and_then(Plist::as_array)
                .into_iter()
                .flatten()
                .filter_map(|entry| {
                    ids.get(&plist_id(entry.as_dictionary()?.get("Track ID"))?)
                        .cloned()
                })
                .collect();
            Some(playlist(
                plist_text(item, "Name"),
                paths,
                item.get("Parent Persistent ID").and_then(Plist::as_string),
                plist_truth(item.get("Folder")),
                item.get("Playlist Persistent ID")
                    .and_then(Plist::as_string),
            ))
        })
        .collect();
    Ok((tracks, playlists))
}

pub(super) fn read(
    data: &[u8],
    base: &Path,
    expected: Option<&str>,
) -> Result<(&'static str, Documents)> {
    if data.starts_with(b"bplist") || expected == Some("itunes") {
        ensure!(
            expected.is_none_or(|format| format == "itunes"),
            "File does not match {}.",
            expected.unwrap_or_default()
        );
        return Ok(("itunes", read_itunes(data, base)?));
    }
    let source = xml_text(data)?;
    let root = Document::parse_with_options(
        &source,
        ParsingOptions {
            allow_dtd: true,
            nodes_limit: 20_000_000,
            ..Default::default()
        },
    )?;
    let root = root.root_element();
    let actual = match root.tag_name().name() {
        "DJ_PLAYLISTS" => "rekordbox",
        "NML" => "traktor",
        "VirtualDJ_Database" => "virtualdj",
        "plist" => "itunes",
        _ => "",
    };
    ensure!(
        !actual.is_empty() && expected.is_none_or(|format| actual == format),
        "File does not match {}.",
        expected.unwrap_or("a supported DJ format")
    );
    let documents = match actual {
        "rekordbox" => read_rekordbox(root, base),
        "traktor" => read_traktor(root, base),
        "virtualdj" => Ok(read_virtualdj(root, base)),
        "itunes" => read_itunes(data, base),
        _ => unreachable!(),
    }?;
    Ok((actual, documents))
}

fn xml_text(data: &[u8]) -> Result<std::borrow::Cow<'_, str>> {
    if data.starts_with(b"\xff\xfe") || data.starts_with(b"\xfe\xff") {
        let little = data.starts_with(b"\xff\xfe");
        let (pairs, remainder) = data[2..].as_chunks::<2>();
        ensure!(remainder.is_empty(), "Invalid UTF-16 in an XML library.");
        let data: Vec<_> = pairs
            .iter()
            .copied()
            .map(|pair| {
                if little {
                    u16::from_le_bytes(pair)
                } else {
                    u16::from_be_bytes(pair)
                }
            })
            .collect();
        return Ok(String::from_utf16(&data)?.into());
    }
    Ok(std::str::from_utf8(data)?
        .trim_start_matches('\u{feff}')
        .into())
}

struct Xml {
    output: String,
    depth: usize,
}

impl Xml {
    fn new() -> Self {
        Self {
            output: "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n".into(),
            depth: 0,
        }
    }
    fn indent(&mut self) {
        for _ in 0..self.depth {
            self.output.push_str("  ");
        }
    }
    fn tag(&mut self, name: &str, fields: &[(&str, String)], closed: bool) {
        self.indent();
        self.output.push('<');
        self.output.push_str(name);
        for (key, value) in fields {
            self.output.push(' ');
            self.output.push_str(key);
            self.output.push_str("=\"");
            for character in value.chars() {
                let escaped = match character {
                    '&' => "&amp;",
                    '<' => "&lt;",
                    '>' => "&gt;",
                    '"' => "&quot;",
                    '\r' => "&#13;",
                    '\n' => "&#10;",
                    '\t' => "&#9;",
                    '\u{0}'..='\u{08}'
                    | '\u{0B}'..='\u{0C}'
                    | '\u{0E}'..='\u{1F}'
                    | '\u{FFFE}'
                    | '\u{FFFF}' => "\u{fffd}",
                    _ => {
                        self.output.push(character);
                        continue;
                    }
                };
                self.output.push_str(escaped);
            }
            self.output.push('"');
        }
        self.output.push_str(if closed { "/>\n" } else { ">\n" });
    }
    fn begin(&mut self, name: &str, fields: &[(&str, String)]) {
        self.tag(name, fields, false);
        self.depth += 1;
    }
    fn end(&mut self, name: &str) {
        self.depth -= 1;
        self.indent();
        self.output.push_str("</");
        self.output.push_str(name);
        self.output.push_str(">\n");
    }
    fn item(&mut self, name: &str, fields: &[(&str, String)]) {
        self.tag(name, fields, true);
    }
}

fn groups(playlists: &[Value]) -> HashMap<&str, Vec<&Value>> {
    let folders: HashSet<_> = playlists
        .iter()
        .filter(|item| item["isFolder"] == true)
        .map(|item| text(&item["id"]))
        .collect();
    let mut groups: HashMap<&str, Vec<&Value>> = HashMap::new();
    for item in playlists {
        let parent = text(&item["parentId"]);
        let parent = if folders.contains(parent) { parent } else { "" };
        groups.entry(parent).or_default().push(item);
    }
    groups
}

fn write_rekordbox(tracks: &[Value], playlists: &[Value]) -> Result<Vec<u8>> {
    let mut xml = Xml::new();
    xml.begin("DJ_PLAYLISTS", &[("Version", "1.0.0".into())]);
    xml.item(
        "PRODUCT",
        &[
            ("Name", "OpenLib".into()),
            ("Version", "1.0".into()),
            ("Company", "OpenLib".into()),
        ],
    );
    xml.begin("COLLECTION", &[("Entries", tracks.len().to_string())]);
    let mut ids = HashMap::new();
    for (index, track) in tracks.iter().enumerate() {
        let ident = index + 1;
        ids.insert(text(&track["id"]), ident);
        let mut fields = vec![
            ("TrackID", ident.to_string()),
            ("Location", uri(text(&track["path"]), true)),
        ];
        for &(name, attribute) in RB {
            let value = &track[name];
            if value.is_null() || value == "" {
                continue;
            }
            let value = match name {
                "duration" | "year" | "trackNumber" => (n(value) as i64).to_string(),
                "rating" => (n(value).clamp(0.0, 5.0).round_ties_even() as u32 * 51).to_string(),
                "bitrate" => ((n(value) / 1000.0).round_ties_even() as i64).to_string(),
                "addedAt" => {
                    let Some(day) = day(text(value)) else {
                        continue;
                    };
                    day.into()
                }
                "color" => {
                    let Some(color) = color(text(value)) else {
                        continue;
                    };
                    format!("0x{}", color[1..].to_ascii_uppercase())
                }
                _ => string(value),
            };
            fields.push((attribute, value));
        }
        let metadata = rekordbox_metadata(track);
        if !metadata.is_empty() {
            let suffix = format!("{PREFIX}{}", serde_json::to_string(&metadata)?);
            if let Some((_, notes)) = fields.iter_mut().find(|(field, _)| *field == "Comments") {
                notes.push_str("\n\n");
                notes.push_str(&suffix);
            } else {
                fields.push(("Comments", suffix));
            }
        }
        xml.begin("TRACK", &fields);
        for mark in arr(&track["grid"]) {
            xml.item(
                "TEMPO",
                &[
                    ("Inizio", string(&mark["time"])),
                    ("Bpm", string(&mark["bpm"])),
                    ("Metro", "4/4".into()),
                    (
                        "Battito",
                        if mark["beat"].is_null() {
                            "1".into()
                        } else {
                            string(&mark["beat"])
                        },
                    ),
                ],
            );
        }
        for cue in arr(&track["cues"]) {
            let is_loop = cue["type"] == "loop" && !cue["end"].is_null();
            let mut fields = vec![
                ("Name", string(&cue["name"])),
                ("Type", if is_loop { "4" } else { "0" }.into()),
                ("Start", string(&cue["time"])),
                ("Num", cue["slot"].as_i64().unwrap_or(-1).to_string()),
            ];
            if is_loop {
                fields.push(("End", string(&cue["end"])));
            }
            if let Some(color) = color(text(&cue["color"])) {
                for (channel, offset) in [("Red", 1), ("Green", 3), ("Blue", 5)] {
                    fields.push((
                        channel,
                        u8::from_str_radix(&color[offset..offset + 2], 16)?.to_string(),
                    ));
                }
            }
            xml.item("POSITION_MARK", &fields);
        }
        xml.end("TRACK");
    }
    xml.end("COLLECTION");
    let groups = groups(playlists);
    xml.begin("PLAYLISTS", &[]);
    write_rekordbox_list(&mut xml, &groups, &ids, "", "ROOT", 0)?;
    xml.end("PLAYLISTS");
    xml.end("DJ_PLAYLISTS");
    Ok(xml.output.into_bytes())
}

fn write_rekordbox_list(
    xml: &mut Xml,
    groups: &HashMap<&str, Vec<&Value>>,
    ids: &HashMap<&str, usize>,
    key: &str,
    name: &str,
    depth: usize,
) -> Result<()> {
    ensure!(depth < 128, "Playlist nesting exceeds 128 levels.");
    let children = groups.get(key).map_or(&[][..], Vec::as_slice);
    xml.begin(
        "NODE",
        &[
            ("Type", "0".into()),
            ("Name", name.into()),
            ("Count", children.len().to_string()),
        ],
    );
    for item in children {
        let name = text(&item["name"]);
        if item["isFolder"] == true {
            write_rekordbox_list(xml, groups, ids, text(&item["id"]), name, depth + 1)?;
        } else {
            let members = members(item, ids);
            xml.begin(
                "NODE",
                &[
                    ("Type", "1".into()),
                    ("Name", name.into()),
                    ("KeyType", "0".into()),
                    ("Entries", members.len().to_string()),
                ],
            );
            for member in members {
                xml.item("TRACK", &[("Key", member.to_string())]);
            }
            xml.end("NODE");
        }
    }
    xml.end("NODE");
    Ok(())
}

fn traktor_location(path: &str) -> (String, String, String) {
    let windows = windows(path);
    let mut parts: Vec<_> = path
        .split(if windows { ['/', '\\'] } else { ['/', '/'] })
        .filter(|part| !part.is_empty())
        .collect();
    let filename = parts.pop().unwrap_or_default();
    let volume = if windows && path.starts_with("\\\\") && parts.len() >= 2 {
        format!("\\\\{}\\{}", parts.remove(0), parts.remove(0))
    } else if windows && !parts.is_empty() {
        parts.remove(0).into()
    } else if parts.len() > 1 && parts[0] == "Volumes" {
        parts.remove(0);
        parts.remove(0).into()
    } else {
        "Macintosh HD".into()
    };
    let directory = if parts.is_empty() {
        "/:".into()
    } else {
        format!("/:{}/:", parts.join("/:"))
    };
    (volume, directory, filename.into())
}

fn write_traktor(tracks: &[Value], playlists: &[Value]) -> Result<Vec<u8>> {
    let mut xml = Xml::new();
    let mut ids = HashMap::new();
    xml.begin("NML", &[("VERSION", "19".into())]);
    xml.item(
        "HEAD",
        &[("COMPANY", "OpenLib".into()), ("PROGRAM", "OpenLib".into())],
    );
    xml.begin("COLLECTION", &[("ENTRIES", tracks.len().to_string())]);
    for track in tracks {
        xml.begin(
            "ENTRY",
            &[
                ("TITLE", string(&track["title"])),
                ("ARTIST", string(&track["artist"])),
            ],
        );
        let (volume, directory, filename) = traktor_location(text(&track["path"]));
        ids.insert(text(&track["id"]), format!("{volume}{directory}{filename}"));
        xml.item(
            "LOCATION",
            &[("DIR", directory), ("FILE", filename), ("VOLUME", volume)],
        );
        xml.item("ALBUM", &[("TITLE", string(&track["album"]))]);
        let duration = n(&track["duration"]);
        let mut fields = vec![
            ("GENRE", string(&track["genre"])),
            ("COMMENT", string(&track["comment"])),
            ("PLAYTIME", (duration as i64).to_string()),
            ("PLAYTIME_FLOAT", duration.to_string()),
            ("RANKING", ((n(&track["rating"]) * 51.0) as i64).to_string()),
        ];
        if !text(&track["key"]).is_empty() {
            fields.push(("KEY", string(&track["key"])));
        }
        if n(&track["year"]) != 0.0 {
            fields.push(("RELEASE_DATE", format!("{}/1/1", n(&track["year"]) as i64)));
        }
        xml.item("INFO", &fields);
        let grid = arr(&track["grid"]);
        let mut bpm = n(&track["bpm"]);
        if bpm == 0.0 {
            bpm = grid
                .iter()
                .map(|mark| n(&mark["bpm"]))
                .find(|bpm| *bpm != 0.0)
                .unwrap_or_default();
        }
        if bpm != 0.0 {
            xml.item(
                "TEMPO",
                &[
                    ("BPM", bpm.to_string()),
                    ("BPM_QUALITY", "100.000000".into()),
                ],
            );
        }
        for mark in grid {
            traktor_mark(&mut xml, "Grid", "4", n(&mark["time"]), 0.0, -1);
        }
        for cue in arr(&track["cues"]) {
            let time = n(&cue["time"]);
            let is_loop = cue["type"] == "loop" && !cue["end"].is_null();
            traktor_mark(
                &mut xml,
                text(&cue["name"]),
                if is_loop { "5" } else { "0" },
                time,
                if is_loop { n(&cue["end"]) - time } else { 0.0 },
                cue["slot"].as_i64().unwrap_or(-1),
            );
        }
        xml.end("ENTRY");
    }
    xml.end("COLLECTION");
    xml.begin("PLAYLISTS", &[]);
    let groups = groups(playlists);
    let ids = ids.iter().map(|(&id, key)| (id, key.as_str())).collect();
    write_traktor_list(&mut xml, &groups, &ids, "", "$ROOT", 0)?;
    xml.end("PLAYLISTS");
    xml.end("NML");
    Ok(xml.output.into_bytes())
}

fn traktor_mark(xml: &mut Xml, name: &str, kind: &str, time: f64, length: f64, slot: i64) {
    xml.item(
        "CUE_V2",
        &[
            ("NAME", name.into()),
            ("TYPE", kind.into()),
            ("START", (time * 1000.0).to_string()),
            ("LEN", (length * 1000.0).to_string()),
            ("HOTCUE", slot.to_string()),
            ("DISPL_ORDER", "0".into()),
            ("REPEATS", "-1".into()),
        ],
    );
}

fn write_traktor_list(
    xml: &mut Xml,
    groups: &HashMap<&str, Vec<&Value>>,
    ids: &HashMap<&str, &str>,
    key: &str,
    name: &str,
    depth: usize,
) -> Result<()> {
    ensure!(depth < 128, "Playlist nesting exceeds 128 levels.");
    let children = groups.get(key).map_or(&[][..], Vec::as_slice);
    xml.begin("NODE", &[("TYPE", "FOLDER".into()), ("NAME", name.into())]);
    xml.begin("SUBNODES", &[("COUNT", children.len().to_string())]);
    for item in children {
        let name = text(&item["name"]);
        if item["isFolder"] == true {
            write_traktor_list(xml, groups, ids, text(&item["id"]), name, depth + 1)?;
        } else {
            let members = members(item, ids);
            xml.begin(
                "NODE",
                &[("TYPE", "PLAYLIST".into()), ("NAME", name.into())],
            );
            xml.begin(
                "PLAYLIST",
                &[
                    ("ENTRIES", members.len().to_string()),
                    ("TYPE", "LIST".into()),
                    ("UUID", playlist_export_id(text(&item["id"]))[..32].into()),
                ],
            );
            for member in members {
                xml.begin("ENTRY", &[]);
                xml.item(
                    "PRIMARYKEY",
                    &[("TYPE", "TRACK".into()), ("KEY", member.into())],
                );
                xml.end("ENTRY");
            }
            xml.end("PLAYLIST");
            xml.end("NODE");
        }
    }
    xml.end("SUBNODES");
    xml.end("NODE");
    Ok(())
}

fn write_virtualdj(tracks: &[Value]) -> Vec<u8> {
    let mut xml = Xml::new();
    xml.begin("VirtualDJ_Database", &[("Version", "8.5".into())]);
    for track in tracks {
        xml.begin("Song", &[("FilePath", string(&track["path"]))]);
        let tags: Vec<_> = VDJ
            .iter()
            .filter_map(|&(key, field)| {
                let value = string(&track[key]);
                (!value.is_empty()).then_some((field, value))
            })
            .collect();
        xml.item("Tags", &tags);
        xml.item(
            "Infos",
            &[("SongLength", n(&track["duration"]).to_string())],
        );
        let bpm = n(&track["bpm"]);
        let key = text(&track["key"]);
        if bpm != 0.0 || !key.is_empty() {
            let mut scan = Vec::new();
            if !key.is_empty() {
                scan.push(("Key", key.into()));
            }
            if bpm != 0.0 {
                scan.push(("Bpm", (60.0 / bpm).to_string()));
            }
            xml.item("Scan", &scan);
        }
        for mark in arr(&track["grid"]) {
            let bpm = n(&mark["bpm"]);
            if bpm != 0.0 {
                xml.item(
                    "Poi",
                    &[
                        ("Type", "beatgrid".into()),
                        ("Pos", string(&mark["time"])),
                        ("Bpm", (60.0 / bpm).to_string()),
                    ],
                );
            }
        }
        for cue in arr(&track["cues"]) {
            let is_loop = cue["type"] == "loop" && !cue["end"].is_null() && bpm != 0.0;
            let mut fields = vec![
                ("Type", if is_loop { "loop" } else { "cue" }.into()),
                ("Name", string(&cue["name"])),
                ("Pos", string(&cue["time"])),
            ];
            if let Some(slot) = cue["slot"].as_u64() {
                fields.push(("Num", slot.saturating_add(1).to_string()));
            } else if is_loop {
                fields.push(("Num", "-1".into()));
            }
            if is_loop {
                fields.push((
                    "Size",
                    ((n(&cue["end"]) - n(&cue["time"])) * bpm / 60.0).to_string(),
                ));
            }
            xml.item("Poi", &fields);
        }
        xml.end("Song");
    }
    xml.end("VirtualDJ_Database");
    xml.output.into_bytes()
}

fn dictionary(keys: &[(&str, Plist)]) -> Dictionary {
    keys.iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect()
}
fn permanent_id() -> String {
    id()[..16].to_ascii_uppercase()
}

fn playlist_export_id(id: &str) -> String {
    format!("{:x}", Sha256::digest(id))
}

fn write_itunes(tracks: &[Value], playlists: &[Value]) -> Result<Vec<u8>> {
    let mut ids = HashMap::new();
    let mut entries = Dictionary::new();
    for (index, track) in tracks.iter().enumerate() {
        let index = index as u64 + 1;
        ids.insert(text(&track["id"]), index);
        let mut item = dictionary(&[
            ("Track ID", index.into()),
            ("Track Type", "File".into()),
            ("Location", uri(text(&track["path"]), true).into()),
        ]);
        for &(field, attribute) in ITUNES {
            let value = &track[field];
            if value.is_null() || value == "" {
                continue;
            }
            let factor = match field {
                "duration" => Some(1000.0),
                "rating" => Some(20.0),
                "year" | "bpm" => Some(1.0),
                _ => None,
            };
            item.insert(
                attribute.into(),
                factor.map_or_else(
                    || string(value).into(),
                    |factor| ((n(value) * factor).round_ties_even() as i64).into(),
                ),
            );
        }
        entries.insert(index.to_string(), item.into());
    }
    let playlist_ids: HashMap<_, _> = playlists
        .iter()
        .map(|item| {
            let id = text(&item["id"]);
            (id, playlist_export_id(id)[..16].to_ascii_uppercase())
        })
        .collect();
    let mut lists = Vec::new();
    for (index, playlist) in playlists.iter().enumerate() {
        let mut item = dictionary(&[
            ("Name", string(&playlist["name"]).into()),
            ("Playlist ID", (index as u64 + 1).into()),
            (
                "Playlist Persistent ID",
                playlist_ids[text(&playlist["id"])].clone().into(),
            ),
        ]);
        if let Some(parent) = playlist_ids.get(text(&playlist["parentId"])) {
            item.insert("Parent Persistent ID".into(), parent.clone().into());
        }
        if playlist["isFolder"] == true {
            item.insert("Folder".into(), true.into());
        } else {
            let items = members(playlist, &ids)
                .into_iter()
                .map(|id| dictionary(&[("Track ID", id.into())]).into())
                .collect();
            item.insert("Playlist Items".into(), Plist::Array(items));
        }
        lists.push(item.into());
    }
    let value = Plist::Dictionary(dictionary(&[
        ("Major Version", 1u64.into()),
        ("Minor Version", 1u64.into()),
        ("Application Version", "12.0".into()),
        ("Library Persistent ID", permanent_id().into()),
        ("Tracks", entries.into()),
        ("Playlists", Plist::Array(lists)),
    ]));
    let mut output = Vec::new();
    value.to_writer_xml(&mut output)?;
    Ok(output)
}

pub(super) fn exports_field(format: &str, field: &str) -> bool {
    match format {
        "rekordbox" => {
            RB.iter().any(|(key, _)| *key == field)
                || matches!(field, "albumArtist" | "tags" | "cues" | "grid")
        }
        "traktor" => matches!(
            field,
            "title"
                | "artist"
                | "album"
                | "genre"
                | "comment"
                | "duration"
                | "rating"
                | "key"
                | "year"
                | "bpm"
                | "cues"
                | "grid"
        ),
        "virtualdj" => {
            VDJ.iter().any(|(key, _)| *key == field)
                || matches!(field, "duration" | "bpm" | "key" | "cues" | "grid")
        }
        "itunes" => ITUNES.iter().any(|(key, _)| *key == field),
        _ => false,
    }
}

pub(super) fn write(format: &str, tracks: &[Value], playlists: &[Value]) -> Result<Vec<u8>> {
    match format {
        "rekordbox" => write_rekordbox(tracks, playlists),
        "traktor" => write_traktor(tracks, playlists),
        "virtualdj" => Ok(write_virtualdj(tracks)),
        "itunes" => write_itunes(tracks, playlists),
        _ => bail!("Unsupported format: {format}"),
    }
}
