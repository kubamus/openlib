//! The columns of a CSV export, how it spells keys, the writer, and what is remembered of the
//! last export.

use super::{arr, is_supported, members, n, num, string, text};
use crate::tools::{wheel_code, wheel_position};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::HashSet;

/// Every column in the order of the file, with its name on the Export page. The ids are the
/// header of the file, and those of the first `DEFAULT` are what `read_csv` looks for.
const COLUMNS: &[(&str, &str)] = &[
    ("path", "Path"),
    ("title", "Title"),
    ("artist", "Artist"),
    ("album", "Album"),
    ("genre", "Genre"),
    ("bpm", "BPM"),
    ("key", "Key"),
    ("duration", "Duration"),
    ("year", "Year"),
    ("comment", "Comment"),
    ("rating", "Rating"),
    ("playlist", "Playlist"),
    ("energyLevel", "Energy"),
    ("energyEstimated", "Energy estimated"),
    ("tags", "Tags"),
    ("albumArtist", "Album artist"),
    ("label", "Label"),
    ("remixer", "Remixer"),
    ("composer", "Composer"),
    ("grouping", "Grouping"),
    ("mix", "Mix"),
    ("trackNumber", "Track number"),
    ("addedAt", "Date added"),
    ("bitrateKbps", "Bitrate (kbps)"),
    ("cueCount", "Cue count"),
    ("vibes", "Vibes"),
];
const DEFAULT: usize = 12;

/// How every key in the file is written.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Notation {
    Musical,
    Camelot,
}

impl Notation {
    /// The key in this notation. What cannot be read as a key stays as it is.
    fn write(self, stored: &str) -> String {
        match self {
            Self::Musical => musical(stored),
            Self::Camelot => wheel_code(stored),
        }
        .unwrap_or_else(|| stored.to_owned())
    }
}

/// Spelled as the key analysis in performance mode does, which most libraries hold.
fn musical(stored: &str) -> Option<String> {
    const MINOR: [&str; 12] = [
        "Ab", "Eb", "Bb", "F", "C", "G", "D", "A", "E", "B", "Gb", "Db",
    ];
    const MAJOR: [&str; 12] = [
        "B", "Gb", "Db", "Ab", "Eb", "Bb", "F", "C", "G", "D", "A", "E",
    ];
    let (number, minor) = wheel_position(stored)?;
    let (names, mode) = if minor {
        (MINOR, "minor")
    } else {
        (MAJOR, "major")
    };
    Some(format!("{} {mode}", names[(number - 1) as usize]))
}

/// What is stored of the last export, as it is used: a format that exists, and only known
/// columns in the order of the file. What cannot be read gives the default.
pub(crate) fn preferences(raw: &Value) -> Value {
    let stored = arr(&raw["columns"]);
    let mut columns: Vec<&str> = COLUMNS
        .iter()
        .map(|&(id, _)| id)
        .filter(|id| stored.iter().any(|value| value == id))
        .collect();
    if columns.is_empty() {
        columns = Csv::default().columns;
    }
    let notation = if raw["keyNotation"] == "camelot" {
        "camelot"
    } else {
        "musical"
    };
    let format = raw["format"]
        .as_str()
        .filter(|format| is_supported(format))
        .unwrap_or("rekordbox");
    json!({"format": format, "columns": columns, "keyNotation": notation})
}

/// The same with every column there is, for the Export page.
pub(crate) fn choices(raw: &Value) -> Value {
    let mut result = preferences(raw);
    result["available"] = COLUMNS
        .iter()
        .enumerate()
        .map(|(index, (id, label))| json!({"id": id, "label": label, "default": index < DEFAULT}))
        .collect();
    result
}

/// Between tags stands "; ". One inside a tag is written `\;`, and a backslash `\\`.
fn join_tags(tags: &[Value]) -> String {
    let escape = |tag: &Value| string(tag).replace('\\', "\\\\").replace(';', "\\;");
    tags.iter().map(escape).collect::<Vec<_>>().join("; ")
}

/// Reads what `join_tags` wrote. A backslash before anything else is only that, as in files
/// from other apps.
pub(super) fn split_tags(written: &str) -> Vec<String> {
    let mut tags = vec![String::new()];
    let mut rest = written.chars().peekable();
    while let Some(letter) = rest.next() {
        let escaped = if letter == '\\' { rest.next_if(|next| matches!(next, ';' | '\\')) } else { None };
        if escaped.is_none() && letter == ';' {
            tags.push(String::new());
        } else if let Some(tag) = tags.last_mut() {
            tag.push(escaped.unwrap_or(letter));
        }
    }
    tags.iter().map(|tag| tag.trim().to_owned()).filter(|tag| !tag.is_empty()).collect()
}

pub(super) struct Csv {
    columns: Vec<&'static str>,
    notation: Notation,
}

impl Default for Csv {
    fn default() -> Self {
        Self {
            columns: COLUMNS[..DEFAULT].iter().map(|&(id, _)| id).collect(),
            notation: Notation::Musical,
        }
    }
}

impl Csv {
    /// What an export asks for. Without `columns` it is the default.
    pub(super) fn from_payload(payload: &Value) -> Result<Self> {
        let mut csv = Self::default();
        if !payload["columns"].is_null() {
            let asked = payload["columns"]
                .as_array()
                .context("Choose the columns to export.")?;
            ensure!(!asked.is_empty(), "Choose at least one column.");
            ensure!(
                asked
                    .iter()
                    .all(|value| COLUMNS.iter().any(|(id, _)| value == id)),
                "Unknown CSV column."
            );
            csv.columns = COLUMNS
                .iter()
                .map(|&(id, _)| id)
                .filter(|id| asked.iter().any(|value| value == id))
                .collect();
        }
        csv.notation = match payload["keyNotation"].as_str() {
            None | Some("musical") => Notation::Musical,
            Some("camelot") => Notation::Camelot,
            Some(_) => anyhow::bail!("Choose how to write keys."),
        };
        Ok(csv)
    }

    pub(super) fn has(&self, column: &str) -> bool {
        self.columns.contains(&column)
    }

    fn value(&self, column: &str, track: &Value, playlist: &str) -> String {
        let value = &track[column];
        match column {
            "playlist" => playlist.into(),
            "key" => self.notation.write(&string(value)),
            "tags" => join_tags(arr(value)),
            "vibes" => arr(value).iter().map(string).collect::<Vec<_>>().join("; "),
            "energyEstimated" => match track["energySource"].as_str() {
                Some("estimate") => "yes".into(),
                Some("manual") => "no".into(),
                _ => String::new(),
            },
            "bitrateKbps" => num(&track["bitrate"])
                .filter(|_| n(&track["bitrate"]) > 0.0)
                .map(|rate| ((rate / 1000.0).round() as i64).to_string())
                .unwrap_or_default(),
            "cueCount" => arr(&track["cues"]).len().to_string(),
            _ => string(value),
        }
    }

    /// One row for every place in a playlist, or for every track without the playlist column.
    pub(super) fn write(&self, tracks: &[Value], playlists: &[Value]) -> Result<Vec<u8>> {
        let mut writer = ::csv::WriterBuilder::new()
            .terminator(::csv::Terminator::CRLF)
            .from_writer(Vec::new());
        writer.write_record(&self.columns)?;
        let ids = tracks
            .iter()
            .map(|track| (text(&track["id"]), track))
            .collect();
        let each_place = self.has("playlist");
        let mut included = HashSet::new();
        let mut write_track = |track: &Value, playlist: &str| {
            writer.write_record(
                self.columns
                    .iter()
                    .map(|column| self.value(column, track, playlist)),
            )
        };
        for item in playlists.iter().filter(|item| item["isFolder"] != true) {
            for track in members(item, &ids) {
                if included.insert(text(&track["id"])) || each_place {
                    write_track(track, text(&item["name"]))?;
                }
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(payload: Value, tracks: &[Value], playlists: &[Value]) -> String {
        let csv = Csv::from_payload(&payload).unwrap();
        String::from_utf8(csv.write(tracks, playlists).unwrap()).unwrap()
    }

    #[test]
    fn the_default_is_the_file_as_it_always_was() {
        let tracks = [
            json!({"id": "a", "path": "/a.flac", "title": "One, two", "bpm": 120.0,
                "key": "A minor", "rating": 4, "label": "Not asked"}),
            json!({"id": "b", "path": "/b.flac"}),
        ];
        let playlists = [json!({"name": "Set", "trackIds": ["a"]})];
        let expected = "path,title,artist,album,genre,bpm,key,duration,year,comment,rating,playlist\r\n\
            /a.flac,\"One, two\",,,,120.0,A minor,,,,4,Set\r\n/b.flac,,,,,,,,,,,\r\n";
        assert_eq!(file(json!({}), &tracks, &playlists), expected);
    }

    #[test]
    fn columns_keep_their_order_and_hold_what_was_asked() {
        let track = json!({"id": "a", "path": "/a.flac", "title": "=Title", "bitrate": 320_000,
            "energyLevel": 7, "energySource": "estimate", "tags": ["Warm", "Late, deep"],
            "vibes": ["Dark", "Mine"], "cues": [{}, {}], "trackNumber": 3});
        let payload = json!({"columns": ["cueCount", "vibes", "tags", "energyEstimated",
            "energyLevel", "bitrateKbps", "title", "trackNumber"]});
        assert_eq!(
            file(payload.clone(), std::slice::from_ref(&track), &[]),
            "title,energyLevel,energyEstimated,tags,trackNumber,bitrateKbps,cueCount,vibes\r\n\
             =Title,7,yes,\"Warm; Late, deep\",3,320,2,Dark; Mine\r\n"
        );
        // Without the playlist column a track is written once, however often it is in one.
        let playlists = [
            json!({"name": "One", "trackIds": ["a"]}),
            json!({"name": "Two", "trackIds": ["a"]}),
        ];
        let once = file(payload, &[track], &playlists);
        assert_eq!(once.lines().count(), 2);
        for refused in [json!([]), json!(["title", "nonsense"]), json!("title")] {
            assert!(Csv::from_payload(&json!({"columns": refused})).is_err());
        }
        assert!(Csv::from_payload(&json!({"keyNotation": "open"})).is_err());
    }

    #[test]
    fn tags_come_back_as_they_were() {
        for tags in [
            json!(["Late; deep", "Warm"]),
            json!(["AC\\DC", "ends\\", "\\; both", ";", "\\\\"]),
        ] {
            assert_eq!(json!(split_tags(&join_tags(arr(&tags)))), tags);
        }
        assert_eq!(join_tags(&[json!("Late; deep"), json!("Warm")]), "Late\\; deep; Warm");
        // Files without any of it.
        assert_eq!(split_tags(" Warm;Late, deep ;; AC\\DC"), ["Warm", "Late, deep", "AC\\DC"]);
        assert!(split_tags(" ; ").is_empty());
    }

    #[test]
    fn keys_are_written_in_one_notation() {
        for (stored, musical, camelot) in [
            ("10A", "B minor", "10A"),
            ("1B", "B major", "1B"),
            ("A# minor", "Bb minor", "3A"),
            ("C#", "Db major", "3B"),
            ("F#m", "Gb minor", "11A"),
            ("a flat minor", "Ab minor", "1A"),
            ("13A", "13A", "13A"),
            ("unknown", "unknown", "unknown"),
            ("", "", ""),
        ] {
            assert_eq!(Notation::Musical.write(stored), musical, "{stored}");
            assert_eq!(Notation::Camelot.write(stored), camelot, "{stored}");
        }
    }

    #[test]
    fn a_stored_choice_is_read_with_care() {
        let default = preferences(&Value::Null);
        assert_eq!(default["format"], "rekordbox");
        assert_eq!(default["columns"].as_array().unwrap().len(), DEFAULT);
        assert_eq!(default["keyNotation"], "musical");
        assert_eq!(
            preferences(&json!({"format": "doc", "columns": [3], "keyNotation": 1})),
            default
        );
        let kept = preferences(&json!({"format": "csv", "keyNotation": "camelot",
            "columns": ["vibes", "gone", "path", "path"]}));
        assert_eq!(
            kept,
            json!({"format": "csv", "columns": ["path", "vibes"], "keyNotation": "camelot"})
        );
    }
}
