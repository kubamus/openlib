use crate::library::Library;
use anyhow::{Context, Result, bail, ensure};
use rusqlite::params;
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

pub const ACTIONS: &[&str] = &["recordPlayback", "playHistory"];

pub fn dispatch(library: &Library, action: &str, payload: &Value) -> Result<Value> {
    match action {
        "recordPlayback" => {
            let id = payload["id"].as_str().context("A track ID is required.")?;
            library.transaction(true, |db| {
                let exists = db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM tracks WHERE id = ?)",
                    [id],
                    |row| row.get::<_, bool>(0),
                )?;
                ensure!(exists, "Track no longer exists.");
                let started_at =
                    i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())?;
                db.execute(
                    "INSERT INTO play_events (track_id, started_at) VALUES (?, ?)",
                    params![id, started_at],
                )?;
                db.execute(
                    "DELETE FROM play_events WHERE id <= (SELECT MAX(id) - 10000 FROM play_events)",
                    [],
                )?;
                Ok(json!({"id": id, "playedAt": started_at}))
            })
        }
        "playHistory" => library.transaction(false, |db| {
            let mut query = db.prepare(
                "SELECT track_id, MAX(started_at), COUNT(*)
                 FROM play_events GROUP BY track_id ORDER BY MAX(id) DESC",
            )?;
            let rows = query.query_map([], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "playedAt": row.get::<_, i64>(1)?,
                    "plays": row.get::<_, i64>(2)?,
                }))
            })?;
            Ok(Value::Array(rows.collect::<rusqlite::Result<_>>()?))
        }),
        _ => bail!("Unknown playback action: {action}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_recent_plays_and_rejects_unknown_tracks() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let library = Library::open(&directory.path().join("catalog.sqlite"))?;
        library.dispatch(
            "importLibraryData",
            &json!({"tracks":[{"path":directory.path().join("First.wav")},{"path":directory.path().join("Second.wav")}]}),
        )?;
        let tracks = library.dispatch("listTracks", &json!({}))?;
        let first = &tracks[0]["id"];
        let second = &tracks[1]["id"];
        for id in [first, second, first] {
            let play = dispatch(&library, "recordPlayback", &json!({"id":id}))?;
            assert_eq!(play["id"], *id);
        }
        assert!(dispatch(&library, "recordPlayback", &json!({"id":"unknown"})).is_err());
        let history = dispatch(&library, "playHistory", &json!({}))?;
        assert_eq!(history[0]["id"], *first);
        assert_eq!(history[0]["plays"], 2);
        assert_eq!(history[1]["id"], *second);
        assert_eq!(history[1]["plays"], 1);
        Ok(())
    }
}
