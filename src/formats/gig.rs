use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Deserialize, Serialize)]
struct Snapshot {
    saved_at: String,
    path: String,
    name: String,
    tracks: Vec<TrackStamp>,
}

#[derive(Deserialize, Serialize)]
struct TrackStamp {
    id: String,
    title: String,
    artist: String,
    digest: String,
}

fn supports_field(format: &str, field: &str) -> bool {
    match format {
        "m3u" => matches!(field, "title" | "artist" | "duration"),
        "csv" => FIELDS.contains(&field),
        _ => structured::exports_field(format, field),
    }
}

fn stamp(track: &Value, format: &str) -> TrackStamp {
    let exported_fields = EXPORT_FIELDS
        .iter()
        .filter(|(field, _)| supports_field(format, field))
        .map(|(field, _)| (*field, &track[*field]));
    // Sort keys before hashing; map iteration order changes between runs.
    let basis: std::collections::BTreeMap<_, _> = [("path", &track["path"])]
        .into_iter()
        .chain(exported_fields)
        .collect();
    let digest = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&basis).expect("JSON values serialize"))
    );
    TrackStamp {
        id: text(&track["id"]).to_owned(),
        title: text(&track["title"]).to_owned(),
        artist: text(&track["artist"]).to_owned(),
        digest,
    }
}

fn snapshot_key(playlist_id: &str, format: &str) -> String {
    format!("gigExport.v1:{format}:{playlist_id}")
}

fn stamps_for_playlist(playlist: &Value, tracks: &[Value], format: &str) -> Vec<TrackStamp> {
    let by_id: HashMap<_, _> = tracks
        .iter()
        .map(|track| (text(&track["id"]), track))
        .collect();
    arr(&playlist["trackIds"])
        .iter()
        .filter_map(|member| by_id.get(text(member)))
        .map(|track| stamp(track, format))
        .collect()
}

fn compare(baseline: &Snapshot, playlist: &Value, current: &[TrackStamp], format: &str) -> Value {
    let before: HashMap<_, _> = baseline
        .tracks
        .iter()
        .map(|entry| (&entry.id, entry))
        .collect();
    let after: HashMap<_, _> = current.iter().map(|entry| (&entry.id, entry)).collect();
    let added: Vec<_> = current
        .iter()
        .filter(|entry| !before.contains_key(&entry.id))
        .collect();
    let removed: Vec<_> = baseline
        .tracks
        .iter()
        .filter(|entry| !after.contains_key(&entry.id))
        .collect();
    let edited: Vec<_> = current
        .iter()
        .filter(|entry| {
            before
                .get(&entry.id)
                .is_some_and(|old| old.digest != entry.digest)
        })
        .collect();
    let carries_order = format != "virtualdj";
    let common_before = baseline
        .tracks
        .iter()
        .filter(|entry| after.contains_key(&entry.id))
        .map(|entry| &entry.id);
    let common_after = current
        .iter()
        .filter(|entry| before.contains_key(&entry.id))
        .map(|entry| &entry.id);
    json!({
        "savedAt": baseline.saved_at,
        "path": baseline.path,
        "exportStillPresent": Path::new(&baseline.path).is_file(),
        "added": added,
        "removed": removed,
        "edited": edited,
        "reordered": carries_order && !common_before.eq(common_after),
        "renamed": matches!(format, "rekordbox" | "traktor" | "itunes" | "csv") && baseline.name != text(&playlist["name"]),
    })
}

pub(super) fn record_export(lib: &Library, plan: &ExportPlan<'_>, path: &Path) -> Result<()> {
    for playlist in plan
        .playlists
        .iter()
        .filter(|playlist| playlist["isFolder"] != true)
    {
        let saved = Snapshot {
            saved_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            path: path.to_string_lossy().into_owned(),
            name: text(&playlist["name"]).to_owned(),
            tracks: stamps_for_playlist(playlist, &plan.tracks, plan.format),
        };
        lib.set_setting(
            &snapshot_key(text(&playlist["id"]), plan.format),
            &serde_json::to_value(saved)?,
        )?;
    }
    Ok(())
}

fn track_summary(track: &Value) -> Value {
    json!({"id": track["id"], "title": track["title"], "artist": track["artist"], "path": track["path"]})
}

/// Version groups come from the same matcher that powers the Versions workflow.
fn issue_rows(members: &[Value], version_groups: &[Value]) -> Vec<Value> {
    let mut alternatives = HashMap::new();
    for group in version_groups {
        let versions = arr(&group["tracks"]);
        if versions.len() > 1 {
            for track in versions {
                alternatives.insert(text(&track["id"]), versions);
            }
        }
    }
    let mut issues = Vec::new();
    for track in members {
        let track_id = text(&track["id"]);
        if track["missing"] == true || !Path::new(text(&track["path"])).is_file() {
            issues.push(json!({"kind": "missing", "track": track_summary(track)}));
        }
        if arr(&track["cues"]).is_empty() {
            issues.push(json!({"kind": "cues", "track": track_summary(track)}));
        }
        if let Some(related) = alternatives.get(track_id) {
            let other: Vec<_> = related
                .iter()
                .filter(|other| text(&other["id"]) != track_id)
                .map(track_summary)
                .collect();
            issues
                .push(json!({"kind": "versions", "track": track_summary(track), "related": other}));
        }
    }
    issues.sort_by_key(|issue| match text(&issue["kind"]) {
        "missing" => 0,
        "cues" => 1,
        _ => 2,
    });
    issues
}

fn coverage(format: &str) -> Value {
    json!({
        "cues": supports_field(format, "cues"),
        "grid": supports_field(format, "grid"),
        "rating": supports_field(format, "rating"),
        "tags": supports_field(format, "tags"),
        "orderedPlaylist": format != "virtualdj",
    })
}

pub(super) fn readiness(lib: &Library, payload: &Value) -> Result<Value> {
    let playlist_id = payload["playlistId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .context("Choose a playlist to check.")?;
    let format = normalize_format(
        payload["format"]
            .as_str()
            .context("Choose an export format.")?,
    );
    ensure!(is_supported(format), "Unsupported format: {format}");
    let (all_tracks, playlists) = lib.export_catalog(&[])?;
    let playlist = playlists
        .iter()
        .find(|playlist| playlist["id"] == playlist_id && playlist["isFolder"] != true)
        .context("This playlist no longer exists.")?;
    let all: HashMap<_, _> = all_tracks
        .iter()
        .map(|track| (text(&track["id"]), track))
        .collect();
    let tracks: Vec<_> = arr(&playlist["trackIds"])
        .iter()
        .filter_map(|member| all.get(text(member)).copied().cloned())
        .collect();
    let groups = crate::versions::group_tracks(&all_tracks);
    let issues = issue_rows(&tracks, &groups);
    let missing = issues
        .iter()
        .filter(|issue| issue["kind"] == "missing")
        .count();
    let no_cues = issues
        .iter()
        .filter(|issue| issue["kind"] == "cues")
        .count();
    let versions = issues
        .iter()
        .filter(|issue| issue["kind"] == "versions")
        .count();
    let count = tracks.len();
    let carries_folders = matches!(format, "rekordbox" | "traktor" | "itunes" | "csv");
    let (selected_tracks, selected_playlists) =
        select_playlists(tracks, playlists.clone(), &[playlist_id], carries_folders)?;
    let plan = ExportPlan::new(format, selected_tracks, selected_playlists, true)?;
    let baseline: Option<Snapshot> = lib
        .get_setting(&snapshot_key(playlist_id, format))?
        .map(serde_json::from_value)
        .transpose()?;
    let delta = baseline.as_ref().map(|baseline| {
        compare(
            baseline,
            playlist,
            &stamps_for_playlist(playlist, &plan.tracks, format),
            format,
        )
    });
    Ok(json!({
        "playlist": playlist["name"],
        "count": count,
        "missing": missing,
        "noCues": no_cues,
        "versions": versions,
        "issues": issues,
        "export": plan.summary(),
        "coverage": coverage(format),
        "delta": delta,
        "ready": count > 0 && missing == 0,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Backend;

    #[test]
    fn report_marks_files_as_blockers_but_cues_and_versions_are_advisory() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let present = temp.path().join("Present.wav");
        fs::write(&present, [])?;
        let first = json!({"id":"one","title":"Present","path":present});
        let missing = json!({"id":"two","title":"Missing","path":temp.path().join("Missing.wav"),"cues":[{"time":0}]});
        let alternate = json!({"id":"three","title":"Present (Intro Edit)"});
        let groups = [json!({"tracks":[first.clone(), alternate]})];
        let issues = issue_rows(&[first, missing], &groups);
        assert_eq!(issues.len(), 3);
        assert_eq!(issues[0]["kind"], "missing");
        assert_eq!(issues[1]["kind"], "cues");
        assert_eq!(issues[2]["kind"], "versions");
        assert_eq!(issues[2]["related"][0]["id"], "three");
        Ok(())
    }

    #[test]
    fn preview_does_not_record_an_export_and_successful_export_records_order_and_changes()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let db_path = temp.path().join("catalog.sqlite");
        let backend = Backend::open(&db_path)?;
        let paths = ["A.wav", "B.wav", "C.wav", "D.wav"].map(|file| temp.path().join(file));
        for path in &paths[..3] {
            fs::write(path, [])?;
        }
        backend.run(
            "importLibraryData",
            json!({
                "tracks": paths.iter().enumerate().map(|(i, path)| json!({
                    "id": format!("source-{i}"),
                    "title": format!("Track {i}"),
                    "path": path,
                    "tags": ["Warm Up"]
                })).collect::<Vec<_>>(),
                "playlists":[{"name":"Gig", "trackIds": ["source-0", "source-1", "source-3"]}]
            }),
        )?;
        let state = backend.run("workspaceState", json!({}))?;
        let playlist = &state["playlists"][0];
        let playlist_id = &playlist["id"];
        let members = arr(&playlist["trackIds"]);
        let [a, b, d] = members else {
            panic!("three members expected: {members:?}");
        };
        let c = &arr(&state["tracks"])
            .iter()
            .find(|t| t["title"] == "Track 2")
            .unwrap()["id"];
        let report_request = json!({"playlistId": playlist_id, "format":"rekordbox"});
        let before = backend.run("gigReadiness", report_request.clone())?;
        assert_eq!(before["missing"], 1);
        assert_eq!(before["noCues"], 3);
        assert_eq!(before["ready"], false);
        assert_eq!(before["coverage"]["cues"], true);
        assert_eq!(before["coverage"]["tags"], true);
        assert!(before["delta"].is_null());
        let target = temp.path().join("Gig.xml");
        let mut export_request =
            json!({"playlistIds":[playlist_id],"format":"rekordbox","path":target});
        let preview = backend.run("previewLibraryExport", export_request.clone())?;
        assert_eq!(preview, before["export"]);
        assert!(backend.run("gigReadiness", report_request.clone())?["delta"].is_null());

        export_request["review"] = preview;
        backend.run("exportLibrary", export_request)?;
        assert!(target.is_file());
        let saved = Backend::open(&db_path)?.run("gigReadiness", report_request.clone())?;
        assert_eq!(saved["delta"]["reordered"], false);
        assert_eq!(saved["delta"]["edited"], json!([]));
        assert_eq!(saved["delta"]["exportStillPresent"], true);
        let another_format = backend.run(
            "gigReadiness",
            json!({"playlistId": playlist_id,"format":"m3u"}),
        )?;
        assert!(another_format["delta"].is_null());

        backend.run(
            "updateTrack",
            json!({"id": a, "changes": {"cues":[{"type":"cue","time":0}]}}),
        )?;
        backend.run(
            "updatePlaylist",
            json!({"id": playlist_id, "changes": {"name": "New gig name", "trackIds": [b, a, c]}}),
        )?;
        let after = backend.run("gigReadiness", report_request.clone())?;
        assert_eq!(after["ready"], true);
        assert_eq!(after["noCues"], 2);
        assert_eq!(after["delta"]["added"][0]["id"], *c);
        assert_eq!(after["delta"]["removed"][0]["id"], *d);
        assert_eq!(after["delta"]["edited"][0]["id"], *a);
        assert_eq!(after["delta"]["reordered"], true);
        assert_eq!(after["delta"]["renamed"], true);

        fs::remove_file(target)?;
        assert_eq!(
            backend.run("gigReadiness", report_request)?["delta"]["exportStillPresent"],
            false
        );
        Ok(())
    }

    #[test]
    fn paths_only_deltas_dont_report_unexported_cue_edits() {
        let a = json!({"id":"id","path":"/tmp/A.wav","title":"Start","cues":[]});
        let b =
            json!({"id":"id","path":"/tmp/A.wav","title":"Start","cues":[{"type":"cue","time":0}]});
        assert_eq!(stamp(&a, "serato").digest, stamp(&b, "serato").digest);
        assert_eq!(stamp(&a, "m3u").digest, stamp(&b, "m3u").digest);
        assert_ne!(stamp(&a, "rekordbox").digest, stamp(&b, "rekordbox").digest);
    }
}
