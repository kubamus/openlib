use super::*;
use serde::{Deserialize, Serialize};

pub(super) const KEY: &str = "savedTransitions.v1";

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Point {
    time: f64,
    #[serde(default)]
    cue_name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct SavedTransition {
    from_id: String,
    to_id: String,
    from_name: String,
    to_name: String,
    exit: Option<Point>,
    entry: Option<Point>,
    note: String,
    updated_at: i64,
}

fn load(db: &Connection) -> Result<Vec<SavedTransition>> {
    get_setting(db, KEY)?
        .map(serde_json::from_value)
        .transpose()
        .context("The saved transitions could not be read.")
        .map(Option::unwrap_or_default)
}

fn save_all(db: &Connection, transitions: &[SavedTransition]) -> Result<()> {
    set_setting(db, KEY, &serde_json::to_value(transitions)?)
}

fn display_name(track: &Value) -> String {
    let title = track["title"]
        .as_str()
        .filter(|title| !title.is_empty())
        .or_else(|| Path::new(track["path"].as_str()?).file_name()?.to_str())
        .unwrap_or("Untitled track");
    let artist = track["artist"].as_str().unwrap_or_default();
    if artist.is_empty() {
        title.into()
    } else {
        format!("{artist} · {title}")
    }
}

fn pair(payload: &Value) -> Result<(&str, &str)> {
    let from = id(&payload["fromId"])?;
    let to = id(&payload["toId"])?;
    ensure!(from != to, "Choose two different tracks.");
    Ok((from, to))
}

fn checked_point(payload: &Value, track: &Value, side: &str) -> Result<Option<Point>> {
    if payload.is_null() {
        return Ok(None);
    }
    let mut point: Point = serde_json::from_value(payload.clone())
        .with_context(|| format!("Enter a valid {side} time."))?;
    let duration = track["duration"]
        .as_f64()
        .filter(|duration| *duration > 0.0);
    ensure!(
        point.time.is_finite()
            && point.time >= 0.0
            && point.time <= 86400.0
            && duration.is_none_or(|duration| point.time <= duration + 0.0005),
        "The {side} time must be within its track."
    );
    point.time = (point.time * 1000.0).round() / 1000.0;
    point.cue_name = point.cue_name.trim().chars().take(200).collect();
    Ok(Some(point))
}

pub(super) fn dispatch(db: &Connection, action: &str, payload: &Value) -> Result<Value> {
    let mut transitions = load(db)?;
    match action {
        "listTransitions" => {
            let from = payload["fromId"].as_str();
            let track = payload["trackId"].as_str();
            transitions.retain(|pair| {
                from.is_none_or(|from| pair.from_id == from)
                    && track.is_none_or(|track| pair.from_id == track || pair.to_id == track)
            });
            transitions.sort_by(|a, b| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then_with(|| a.from_id.cmp(&b.from_id))
                    .then_with(|| a.to_id.cmp(&b.to_id))
            });
            let ids: HashSet<_> = transitions
                .iter()
                .flat_map(|pair| [pair.from_id.as_str(), pair.to_id.as_str()])
                .collect();
            let ids: Vec<_> = ids.into_iter().collect();
            let tracks = load_tracks_by_id(db, &ids)?;
            let current: HashMap<_, _> = tracks
                .iter()
                .filter_map(|track| track["id"].as_str().map(|id| (id, track)))
                .collect();
            let rows = transitions
                .into_iter()
                .map(|pair| {
                    let from = current.get(pair.from_id.as_str()).copied();
                    let to = current.get(pair.to_id.as_str()).copied();
                    let mut value = serde_json::to_value(pair)?;
                    for (prefix, track) in [("from", from), ("to", to)] {
                        value[format!("{prefix}Exists")] = json!(track.is_some());
                        if let Some(track) = track {
                            value[format!("{prefix}Name")] = json!(display_name(track));
                            let missing = track["path"]
                                .as_str()
                                .is_none_or(|path| !Path::new(path).is_file());
                            value[format!("{prefix}Missing")] = json!(missing);
                        }
                    }
                    Ok(value)
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(Value::Array(rows))
        }
        "saveTransition" => {
            let (from_id, to_id) = pair(payload)?;
            let from = require(db, Tracks, from_id)?;
            let to = require(db, Tracks, to_id)?;
            let note = payload["note"].as_str().unwrap_or_default().trim();
            ensure!(
                note.chars().count() <= 2000,
                "Keep transition notes to 2,000 characters."
            );
            let transition = SavedTransition {
                from_id: from_id.into(),
                to_id: to_id.into(),
                from_name: display_name(&from),
                to_name: display_name(&to),
                exit: checked_point(&payload["exit"], &from, "exit")?,
                entry: checked_point(&payload["entry"], &to, "entry")?,
                note: note.into(),
                updated_at: chrono::Utc::now().timestamp_millis(),
            };
            transitions.retain(|pair| !(pair.from_id == from_id && pair.to_id == to_id));
            let result = serde_json::to_value(&transition)?;
            transitions.push(transition);
            save_all(db, &transitions)?;
            Ok(result)
        }
        "deleteTransition" => {
            let (from, to) = pair(payload)?;
            let count = transitions.len();
            transitions.retain(|pair| !(pair.from_id == from && pair.to_id == to));
            let deleted = count != transitions.len();
            if deleted {
                save_all(db, &transitions)?;
            }
            Ok(json!({"deleted": deleted}))
        }
        _ => bail!("Unknown transition action."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Library, Value, Value) {
        let dir = tempfile::tempdir().unwrap();
        let library = Library::open(&dir.path().join("library.sqlite")).unwrap();
        let mut ids = Vec::new();
        library.transaction(true, |db| {
            for title in ["Exit track", "Entry track"] {
                let id = uuid::Uuid::new_v4().simple().to_string();
                let file = dir.path().join(format!("{title}.wav"));
                save(db, Tracks, &json!({
                    "id": id, "title": title, "artist": "DJ", "path": file, "duration": 120.0,
                    "cues": [{"time": 30.0, "name": "Break", "type": "cue"}]
                }))?;
                ids.push(json!(id));
            }
            Ok(())
        }).unwrap();
        (dir, library, ids.remove(0), ids.remove(0))
    }

    #[test]
    fn directed_transition_updates_and_deletes_without_changing_cues() {
        let (_dir, library, a, b) = fixture();
        let call = |action, payload| library.dispatch(action, &payload).unwrap();
        call(
            "saveTransition",
            json!({
                "fromId":a,"toId":b, "exit":{"time":30.0,"cueName":"Break"},
                "entry":{"time":3.125},"note":"  Echo out  "
            }),
        );
        call(
            "saveTransition",
            json!({"fromId":b,"toId":a,"note":"Different transition"}),
        );
        let list = call("listTransitions", json!({"fromId":a}));
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["note"], "Echo out");
        assert_eq!(list[0]["entry"]["time"], 3.125);
        assert_eq!(list[0]["exit"]["cueName"], "Break");
        assert_eq!(list[0]["fromName"], "DJ · Exit track");
        let reopened = Library::open(library.db_path()).unwrap();
        assert_eq!(
            reopened
                .dispatch("listTransitions", &json!({"fromId":a}))
                .unwrap(),
            list
        );
        call(
            "saveTransition",
            json!({"fromId":a,"toId":b,"note":"Changed"}),
        );
        assert_eq!(
            call("listTransitions", json!({"trackId":a}))
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            call("listTransitions", json!({"fromId":a}))[0]["note"],
            "Changed"
        );
        assert_eq!(
            call("deleteTransition", json!({"fromId":a,"toId":b}))["deleted"],
            true
        );
        assert_eq!(
            call("deleteTransition", json!({"fromId":a,"toId":b}))["deleted"],
            false
        );
        assert_eq!(
            call("listTransitions", json!({})).as_array().unwrap().len(),
            1
        );
        assert_eq!(call("getTrack", json!({"id":a}))["cues"][0]["time"], 30.0);
    }

    #[test]
    fn invalid_transition_requests_do_not_replace_a_saved_pair() {
        let (_dir, library, a, b) = fixture();
        library
            .dispatch(
                "saveTransition",
                &json!({"fromId":a,"toId":b,"note":"Keep me"}),
            )
            .unwrap();
        let saved = library.dispatch("listTransitions", &json!({})).unwrap();
        for bad in [
            json!({"fromId":a,"toId":a}),
            json!({"fromId":a,"toId":"missing"}),
            json!({"fromId":a,"toId":b,"entry":{"time":-1.0}}),
            json!({"fromId":a,"toId":b,"exit":{"time":120.5}}),
            json!({"fromId":a,"toId":b,"entry":"not a point"}),
        ] {
            assert!(library.dispatch("saveTransition", &bad).is_err());
        }
        assert_eq!(
            library.dispatch("listTransitions", &json!({})).unwrap(),
            saved
        );
    }

    #[test]
    fn transitions_are_restored_from_catalog_backups() {
        let (dir, library, a, b) = fixture();
        library
            .dispatch(
                "saveTransition",
                &json!({"fromId":a,"toId":b,"note":"Keep me"}),
            )
            .unwrap();
        let saved = library.dispatch("listTransitions", &json!({})).unwrap();
        let backup = dir.path().join("backup.sqlite");
        library.backup(&json!(backup)).unwrap();
        library
            .dispatch("deleteTransition", &json!({"fromId":a,"toId":b}))
            .unwrap();
        library.restore(&json!(backup)).unwrap();
        assert_eq!(
            library.dispatch("listTransitions", &json!({})).unwrap(),
            saved
        );
    }
}
