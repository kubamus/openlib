use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use unicode_casefold::UnicodeCaseFold;
use unicode_normalization::UnicodeNormalization;

use crate::library::Library;

const PREFERENCE_NAMESPACE: &str = "trackVersionPreference.v1";

fn text<'a>(track: &'a Value, field: &str) -> &'a str {
    track[field].as_str().unwrap_or("").trim()
}

fn normalized(input: &str) -> String {
    input
        .nfkc()
        .case_fold()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// A conservative allow-list rather than generic suffix stripping: e.g. a
/// featured artist, a movement number, or a named remix remains part of title.
fn edition(input: &str) -> Option<BTreeSet<&'static str>> {
    let candidate = normalized(input).replace(['-', '–', '—', '/', ','], " ");
    let mut flags = BTreeSet::new();
    let mut generic = "Alternate edit";
    for word in candidate.split_whitespace() {
        let detail = match word {
            "original" => {
                generic = "Original";
                continue;
            }
            "clean" => "Clean",
            "dirty" | "explicit" => "Explicit",
            "intro" => "Intro",
            "outro" => "Outro",
            "extended" => "Extended",
            "radio" => "Radio",
            "instrumental" => "Instrumental",
            "acapella" | "acappella" => "Acapella",
            "edit" => continue,
            "mix" | "version" | "cut" => continue,
            _ => return None,
        };
        flags.insert(detail);
    }
    if flags.is_empty() {
        // "Mix", "Version", and "Cut" alone are too weak to imply an edition.
        if !candidate
            .split_whitespace()
            .any(|word| matches!(word, "original" | "edit"))
        {
            return None;
        }
        flags.insert(generic);
    }
    Some(flags)
}

fn title_suffix(title: &str) -> Option<(&str, &str)> {
    if let Some((opening, end)) = title
        .strip_suffix(')')
        .map(|s| ('(', s))
        .or_else(|| title.strip_suffix(']').map(|s| ('[', s)))
        && let Some(parts) = end.rsplit_once(opening)
    {
        return Some(parts);
    }
    [" - ", " – ", " — "]
        .into_iter()
        .filter_map(|separator| title.rsplit_once(separator))
        .max_by_key(|(base, _)| base.len())
}

fn identify(track: &Value) -> Option<(&str, &str, String)> {
    let artist = text(track, "artist");
    let mut title = text(track, "title");
    if artist.is_empty() || title.is_empty() || text(track, "id").is_empty() {
        return None;
    }
    let mut flags = edition(text(track, "mix")).unwrap_or_default();
    while let Some((base, suffix)) = title_suffix(title) {
        let Some(details) = edition(suffix) else {
            break;
        };
        let base = base.trim_end();
        if base.is_empty() {
            break;
        }
        flags.extend(details);
        title = base;
    }
    if flags.len() > 1 {
        flags.remove("Original");
        flags.remove("Alternate edit");
    }
    if flags.is_empty() {
        flags.insert("Original");
    }
    Some((
        artist,
        title,
        flags.into_iter().collect::<Vec<_>>().join(" · "),
    ))
}

struct Candidate<'a> {
    artist: &'a str,
    title: &'a str,
    version: String,
    track: &'a Value,
}

/// Returns active tracks from a matching recording family only when it has
/// more than one distinct edition. Identical titles or files without evidence
/// of a different edition belong in the separate duplicate review instead.
pub(crate) fn group_tracks(tracks: &[Value]) -> Vec<Value> {
    let mut groups = BTreeMap::<(String, String), Vec<Candidate<'_>>>::new();
    for track in tracks.iter().filter(|track| track["archived"] != true) {
        if let Some((artist, title, version)) = identify(track) {
            groups
                .entry((normalized(artist), normalized(title)))
                .or_default()
                .push(Candidate {
                    artist,
                    title,
                    version,
                    track,
                });
        }
    }

    groups
        .into_iter()
        .filter_map(|((artist, title), mut candidates)| {
            let editions = candidates
                .iter()
                .map(|candidate| candidate.version.as_str())
                .collect::<BTreeSet<_>>();
            if editions.len() < 2 {
                return None;
            }
            candidates.sort_by(|left, right| {
                (left.version != "Original")
                    .cmp(&(right.version != "Original"))
                    .then_with(|| left.version.cmp(&right.version))
                    .then_with(|| text(left.track, "id").cmp(text(right.track, "id")))
            });
            let first = candidates.first()?;
            // Hash a tuple rather than a concatenation so separate artist/title
            // pairs remain distinct, even if a field contains separators.
            let key = format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(&(artist, title)).ok()?)
            );
            let tracks: Vec<_> = candidates
                .iter()
                .map(|candidate| {
                    let mut track = candidate.track.clone();
                    track["versionLabel"] = json!(candidate.version);
                    track
                })
                .collect();
            Some(
                json!({"key": key, "artist": first.artist, "title": first.title, "tracks": tracks}),
            )
        })
        .collect()
}

fn list(lib: &Library, payload: &Value) -> Result<Value> {
    let mut groups = group_tracks(&lib.lightweight_tracks()?);
    if let Some(key) = payload["key"].as_str() {
        groups.retain(|group| group["key"] == key);
    }
    if groups.is_empty() {
        return Ok(json!(groups));
    }
    let prefix = format!("{PREFERENCE_NAMESPACE}.");
    let preferences: BTreeMap<String, Value> = lib.transaction(false, |db| {
        let mut query = db.prepare("SELECT key, value FROM settings WHERE key GLOB ?")?;
        let rows = query.query_map([format!("{prefix}*")], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut preferences = BTreeMap::new();
        for row in rows {
            let (key, value) = row?;
            if let Some(key) = key.strip_prefix(&prefix) {
                preferences.insert(key.to_owned(), serde_json::from_str(&value)?);
            }
        }
        Ok(preferences)
    })?;
    for group in &mut groups {
        group["preferredId"] = preferences
            .get(text(group, "key"))
            .filter(|id| {
                group["tracks"]
                    .as_array()
                    .is_some_and(|tracks| tracks.iter().any(|track| track["id"] == **id))
            })
            .cloned()
            .unwrap_or(Value::Null);
    }
    Ok(json!(groups))
}

fn set_preference(lib: &Library, payload: &Value) -> Result<Value> {
    let key = payload["key"].as_str().context("Choose a version group.")?;
    let groups = list(lib, payload)?;
    let group = groups
        .get(0)
        .context("This version group is no longer available.")?;
    let choice = payload
        .get("trackId")
        .context("Choose a track or clear the preference.")?;
    ensure!(
        choice.is_null()
            || (choice.is_string()
                && group["tracks"]
                    .as_array()
                    .is_some_and(|tracks| { tracks.iter().any(|track| track["id"] == *choice) })),
        "This track is not in the version group."
    );
    let setting = format!("{PREFERENCE_NAMESPACE}.{key}");
    if choice.is_null() {
        lib.transaction(true, |db| {
            db.execute("DELETE FROM settings WHERE key = ?", [setting])?;
            Ok(())
        })?;
    } else {
        lib.set_setting(&setting, choice)?;
    }
    Ok(choice.clone())
}

pub(crate) fn dispatch(lib: &Library, action: &str, payload: &Value) -> Result<Value> {
    match action {
        "listTrackVersions" => list(lib, payload),
        "setPreferredTrackVersion" => set_preference(lib, payload),
        _ => unreachable!("unsupported versions action"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Backend;

    #[test]
    fn requires_explicit_distinct_editions_and_preserves_qualifiers() {
        let input = [
            json!({"id":"1","artist":"Kombi","title":"Słodkiego, miłego życia"}),
            json!({"id":"2","artist":"KOMBI","title":"Słodkiego, miłego życia (Extended Mix) [Clean]"}),
            json!({"id":"3","artist":"Kombi","title":"Słodkiego, miłego życia (feat. X)"}),
            json!({"id":"4","artist":"Someone else","title":"Słodkiego, miłego życia - Radio Edit"}),
            json!({"id":"5","artist":"Kombi","title":"Słodkiego, miłego życia","mix":"Intro Edit"}),
            json!({"id":"6","artist":"Kombi","title":"Słodkiego, miłego życia (Instrumental)","archived":true}),
            json!({"id":"7","artist":"Kombi","title":"Other track"}),
            json!({"id":"8","artist":"Kombi","title":"Other track (Original Mix)"}),
        ];
        let groups = group_tracks(&input);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["tracks"].as_array().unwrap().len(), 3);
        assert_eq!(groups[0]["tracks"][0]["id"], "1");
        assert_eq!(groups[0]["tracks"][1]["versionLabel"], "Clean · Extended");
        assert_eq!(groups[0]["tracks"][2]["versionLabel"], "Intro");
    }

    #[test]
    fn preference_persists_without_touching_tracks_cues_or_playlists() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let db_path = directory.path().join("library.sqlite");
        let backend = Backend::open(&db_path)?;
        backend.run("importLibraryData", json!({"tracks": [
            {"artist":"Demo","title":"Night Drive","path":directory.path().join("original.wav")},
            {"artist":"Demo","title":"Night Drive (Intro Edit)","path":directory.path().join("intro.wav")},
            {"artist":"Demo","title":"Other","path":directory.path().join("other.wav")}
        ]}))?;
        let groups = backend.run("listTrackVersions", json!({}))?;
        let key = &groups[0]["key"];
        let original = &groups[0]["tracks"][0]["id"];
        let intro = &groups[0]["tracks"][1]["id"];
        backend.run(
            "createPlaylist",
            json!({"name":"Set","trackIds":[original]}),
        )?;
        backend.run(
            "updateTrack",
            json!({"id":original,"changes":{"cues":[{"type":"cue","time":0}]}}),
        )?;
        let before = backend.run("workspaceState", json!({}))?;
        let other = before["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["title"] == "Other")
            .unwrap();
        assert!(
            backend
                .run(
                    "setPreferredTrackVersion",
                    json!({"key":key,"trackId":other["id"]})
                )
                .is_err()
        );
        backend.run(
            "setPreferredTrackVersion",
            json!({"key":key,"trackId":intro}),
        )?;
        drop(backend);
        let reopened = Backend::open(&db_path)?;
        assert_eq!(
            reopened.run("listTrackVersions", json!({}))?[0]["preferredId"],
            *intro
        );
        let after = reopened.run("workspaceState", json!({}))?;
        assert_eq!(before["tracks"], after["tracks"]);
        assert_eq!(before["playlists"], after["playlists"]);
        reopened.run(
            "setPreferredTrackVersion",
            json!({"key":key,"trackId":null}),
        )?;
        assert!(reopened.run("listTrackVersions", json!({}))?[0]["preferredId"].is_null());
        Ok(())
    }
}
