use crate::library::Library;
use anyhow::{Context, Result, bail, ensure};
use rusqlite::params;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

pub const ACTIONS: &[&str] = &["recordPlayback", "playHistory", "recentPlays"];

/// As many plays as a set has room for.
const RECENT_PLAYS: u32 = 1000;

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
        // The plays themselves, first one first, with repeats.
        "recentPlays" => library.transaction(false, |db| {
            let mut query = db.prepare(
                "SELECT track_id, EXISTS(SELECT 1 FROM tracks WHERE id = track_id)
                 FROM play_events ORDER BY id DESC LIMIT ?",
            )?;
            let mut plays = query
                .query_map([RECENT_PLAYS + 1], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let limited = plays.len() > RECENT_PLAYS as usize;
            plays.truncate(RECENT_PLAYS as usize);
            plays.reverse();
            let (kept, gone): (Vec<_>, Vec<_>) =
                plays.into_iter().partition(|(_, in_library)| *in_library);
            let ids = |plays: Vec<(String, bool)>| plays.into_iter().map(|(id, _)| id);
            Ok(json!({
                "trackIds": ids(kept).collect::<Vec<_>>(),
                "goneTracks": ids(gone).collect::<HashSet<_>>().len(),
                "limited": limited,
            }))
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

        let recent = || dispatch(&library, "recentPlays", &json!({}));
        assert_eq!(
            recent()?,
            json!({"trackIds": [first, second, first], "goneTracks": 0, "limited": false})
        );
        library.transaction(true, |db| {
            db.execute("DELETE FROM tracks WHERE id = ?", [second.as_str()])?;
            Ok(())
        })?;
        assert_eq!(
            recent()?,
            json!({"trackIds": [first, first], "goneTracks": 1, "limited": false})
        );
        library.transaction(true, |db| {
            let mut play =
                db.prepare("INSERT INTO play_events (track_id, started_at) VALUES (?, 0)")?;
            for _ in 1..RECENT_PLAYS {
                play.execute([first.as_str()])?;
            }
            Ok(())
        })?;
        // The last one the usual way, which also drops plays that are too old.
        dispatch(&library, "recordPlayback", &json!({"id": first}))?;
        let latest = recent()?;
        assert_eq!(latest["trackIds"].as_array().unwrap().len(), 1000);
        assert_eq!(
            (&latest["goneTracks"], &latest["limited"]),
            (&json!(0), &json!(true))
        );
        Ok(())
    }
}
