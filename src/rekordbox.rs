use crate::library::Library;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, backup::Backup, params};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, hash_map::Entry},
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use unicode_normalization::UnicodeNormalization;

// The public interoperability key for the Rekordbox 6/7 SQLCipher format.
const DATABASE_KEY: &str = "402fd482c38817c35ffa8ffb8c7d93143b749e7d315df7a81732a1ff43608497";

#[derive(Serialize)]
struct RatingChange {
    id: String,
    title: String,
    path: String,
    before: Option<i64>,
    rating: i64,
}

#[derive(Default, Serialize)]
struct RatingPreview {
    changes: Vec<RatingChange>,
    unchanged: usize,
    unrated: usize,
    unmatched: Vec<String>,
    ambiguous: Vec<String>,
}

type RatingMatches = HashMap<String, Option<(String, Option<i64>)>>;

fn database_path(value: &Value) -> Result<PathBuf> {
    let path = if value.is_null() {
        PathBuf::from(std::env::var_os("HOME").context("Choose the Rekordbox master.db file.")?)
            .join("Library/Pioneer/rekordbox/master.db")
    } else {
        crate::library::path(value)?
    };
    let path = path
        .canonicalize()
        .context("Choose an existing Rekordbox master.db file.")?;
    ensure!(
        path.file_name().is_some_and(|name| name == "master.db") && path.is_file(),
        "Choose an existing Rekordbox 6 or 7 master.db file."
    );
    Ok(path)
}

fn open_database(path: &Path, flags: OpenFlags) -> Result<Connection> {
    let db = Connection::open_with_flags(path, flags)?;
    db.busy_timeout(Duration::from_secs(3))?;
    db.pragma_update(None, "key", DATABASE_KEY)?;
    db.pragma_update(None, "cipher_compatibility", 4)?;
    Ok(db)
}

fn audio_path_key(path: &Path) -> Option<String> {
    path.is_absolute().then(|| {
        let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        resolved.to_string_lossy().nfc().collect()
    })
}

fn rekordbox_audio_path(path: &str, filename: &str) -> PathBuf {
    let path = Path::new(path);
    if !filename.is_empty()
        && Path::new(filename)
            .file_name()
            .is_some_and(|name| name == filename)
        && fs::metadata(path).map_or_else(
            |_| !crate::library::is_audio(path),
            |metadata| metadata.is_dir() || !metadata.is_file() && !crate::library::is_audio(path),
        )
    {
        return path.join(filename);
    }
    path.to_path_buf()
}

fn selection(ids: &Value) -> Result<Vec<&str>> {
    let ids = ids
        .as_array()
        .filter(|ids| !ids.is_empty())
        .context("Choose one or more OpenLib tracks.")?;
    crate::library::unique_track_ids(ids)
}

fn matching_paths(db: &Connection, selected: &HashMap<String, usize>) -> Result<RatingMatches> {
    let mut matches = HashMap::new();
    let mut query = db
        .prepare(
            "SELECT CAST(ID AS TEXT), FolderPath, FileNameL, Rating FROM djmdContent
         WHERE FolderPath IS NOT NULL AND COALESCE(rb_local_deleted, 0) = 0",
        )
        .context("Could not read the local Rekordbox 6 or 7 track database.")?;
    if selected.is_empty() {
        return Ok(matches);
    }
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let path: String = row.get(1)?;
        let filename: Option<String> = row.get(2)?;
        let path = rekordbox_audio_path(&path, filename.as_deref().unwrap_or_default());
        if let Some(key) = audio_path_key(&path)
            && selected.contains_key(&key)
        {
            match matches.entry(key) {
                Entry::Vacant(entry) => {
                    entry.insert(Some((row.get(0)?, row.get(3)?)));
                }
                Entry::Occupied(mut entry) => {
                    entry.insert(None);
                }
            }
        }
    }
    Ok(matches)
}

fn preview(db: &Connection, tracks: &[Value]) -> Result<RatingPreview> {
    let mut result = RatingPreview::default();
    let mut rated = Vec::new();
    let mut source_counts = HashMap::new();
    for track in tracks {
        let Some(rating) = track["rating"].as_f64().filter(|rating| *rating > 0.0) else {
            result.unrated += 1;
            continue;
        };
        let title = track["title"].as_str().unwrap_or("Untitled").to_owned();
        let path = track["path"].as_str().unwrap_or_default();
        let Some(key) = audio_path_key(Path::new(path)) else {
            result.unmatched.push(title);
            continue;
        };
        *source_counts.entry(key.clone()).or_insert(0) += 1;
        rated.push((key, title, path, rating.round().clamp(1.0, 5.0) as i64));
    }
    let db_paths = matching_paths(db, &source_counts)?;
    for (key, title, path, rating) in rated {
        let Some(matched) = db_paths.get(&key) else {
            result.unmatched.push(title);
            continue;
        };
        let Some((id, before)) = matched.as_ref().filter(|_| source_counts[&key] == 1) else {
            result.ambiguous.push(title);
            continue;
        };
        ensure!(
            before.is_none_or(|value| (0..=5).contains(&value)),
            "This Rekordbox database uses an unsupported rating format."
        );
        if *before == Some(rating) {
            result.unchanged += 1;
        } else {
            result.changes.push(RatingChange {
                id: id.clone(),
                title,
                path: path.into(),
                before: *before,
                rating,
            });
        }
    }
    Ok(result)
}

fn require_rekordbox_closed() -> Result<()> {
    let processes = Command::new("/bin/ps")
        .args(["-ax", "-o", "comm="])
        .output()?;
    ensure!(
        processes.status.success(),
        "Could not check if Rekordbox is running."
    );
    ensure!(
        !String::from_utf8_lossy(&processes.stdout)
            .lines()
            .any(|line| {
                Path::new(line.trim())
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case("rekordbox"))
            }),
        "Quit Rekordbox before applying ratings, then try again."
    );
    Ok(())
}

fn backup(source: &Path, directory: &Path) -> Result<PathBuf> {
    fs::create_dir_all(directory)?;
    let file = tempfile::NamedTempFile::new_in(directory)?;
    let reader = open_database(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut snapshot = open_database(file.path(), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    Backup::new(&reader, &mut snapshot)?.run_to_completion(128, Duration::from_millis(5), None)?;
    let check: String = snapshot.pragma_query_value(None, "quick_check", |row| row.get(0))?;
    ensure!(
        check == "ok",
        "The Rekordbox backup did not pass validation."
    );
    snapshot.close().map_err(|(_, error)| error)?;
    file.as_file().sync_all()?;
    let name = format!(
        "master-before-ratings-{}-{}.db",
        chrono::Local::now().format("%Y%m%d-%H%M%S"),
        uuid::Uuid::new_v4().simple()
    );
    let target = directory.join(name);
    file.persist_noclobber(&target)?;
    Ok(target)
}

fn apply(
    path: &Path,
    directory: &Path,
    tracks: &[Value],
    payload: &Value,
    check_closed: impl Fn() -> Result<()>,
) -> Result<Value> {
    ensure!(
        payload["confirmed"] == true,
        "Confirm the Rekordbox rating preview first."
    );
    check_closed()?;
    let mut db = open_database(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let plan = preview(&tx, tracks)?;
    ensure!(
        !plan.changes.is_empty() && payload["changes"] == serde_json::to_value(&plan.changes)?,
        "The ratings or matched tracks have changed. Refresh the preview."
    );
    let backup_path =
        backup(path, directory).context("Could not back up the Rekordbox database.")?;
    check_closed()?;
    for change in &plan.changes {
        ensure!(
            tx.execute(
                "UPDATE djmdContent SET Rating = ? WHERE ID = ? AND Rating IS ?",
                params![change.rating, change.id, change.before],
            )? == 1,
            "A Rekordbox track changed during sync. No ratings were applied."
        );
    }
    tx.commit()?;
    Ok(json!({"updated": plan.changes.len(), "backup": backup_path}))
}

pub(crate) fn dispatch(lib: &Library, action: &str, payload: &Value) -> Result<Value> {
    let path = database_path(&payload["path"])?;
    let ids = selection(&payload["ids"])?;
    let tracks = lib.tracks_by_id(&ids)?;
    ensure!(
        tracks.len() == ids.len(),
        "A selected OpenLib track no longer exists."
    );
    if action == "previewRekordboxRatings" {
        let db = open_database(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut result = serde_json::to_value(preview(&db, &tracks)?)?;
        result["path"] = json!(path);
        return Ok(result);
    }

    let directory = lib
        .db_path()
        .parent()
        .context("Could not locate the OpenLib data folder.")?;
    apply(
        &path,
        &directory.join("Rekordbox Rating Backups"),
        &tracks,
        payload,
        require_rekordbox_closed,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rating_sync_revalidates_and_backs_up_before_updating() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let directory = directory.path().canonicalize()?;
        let path = directory.join("master.db");
        let db = open_database(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE djmdContent (
                 ID TEXT PRIMARY KEY, FolderPath TEXT, FileNameL TEXT,
                 Rating INTEGER, Commnt TEXT, rb_local_deleted INTEGER
             );
             CREATE TABLE djmdCue (ID TEXT, ContentID TEXT, InMsec INTEGER);
             INSERT INTO djmdCue VALUES ('cue', '1', 1000);",
        )?;
        let file = directory.join("Track.flac");
        let duplicate = directory.join("Duplicate.flac");
        let same = directory.join("Same.flac");
        for (id, path, rating) in [
            ("1", &file, 2),
            ("2", &duplicate, 1),
            ("3", &duplicate, 3),
            ("4", &same, 3),
            ("retired", &file, 1),
        ] {
            db.execute(
                "INSERT INTO djmdContent VALUES (?, ?, '', ?, 'Keep this', ?)",
                params![id, path.to_str(), rating, i64::from(id == "retired")],
            )?;
        }
        let tracks = [
            json!({"id": "one", "title": "Track", "path": file, "rating": 4}),
            json!({"id": "two", "title": "Duplicate", "path": duplicate, "rating": 5}),
            json!({"id": "three", "title": "Other", "path": directory.join("elsewhere/Track.flac"), "rating": 5}),
            json!({"id": "four", "title": "Unrated", "path": directory.join("Unrated.flac")}),
            json!({"id": "five", "title": "Same", "path": same, "rating": 3}),
        ];
        let ids = json!(["one", "two", "three", "four", "five"]);
        let plan = preview(&db, &tracks)?;
        assert_eq!(plan.changes.len(), 1);
        assert_eq!(plan.ambiguous, ["Duplicate"]);
        assert_eq!(plan.unmatched, ["Other"]);
        assert_eq!(plan.unrated, 1);
        assert_eq!(plan.unchanged, 1);
        let payload = json!({"ids": ids, "changes": plan.changes, "confirmed": true});
        let backups = directory.join("backups");
        assert!(apply(&path, &backups, &tracks, &payload, || anyhow::bail!("Open")).is_err());
        db.execute("UPDATE djmdContent SET Rating = 3 WHERE ID = '1'", [])?;
        assert!(apply(&path, &backups, &tracks, &payload, || Ok(())).is_err());
        assert!(!backups.exists());
        db.execute("UPDATE djmdContent SET Rating = 2 WHERE ID = '1'", [])?;

        let result = apply(&path, &backups, &tracks, &payload, || Ok(()))?;
        assert_eq!(result["updated"], 1);
        let backup = PathBuf::from(result["backup"].as_str().context("Backup path missing")?);
        assert!(!fs::read(&backup)?.starts_with(b"SQLite format 3"));
        let saved = open_database(&backup, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let read = |db: &Connection| -> rusqlite::Result<(i64, String, i64)> {
            db.query_row(
                "SELECT Rating, Commnt, InMsec FROM djmdContent JOIN djmdCue
                 ON ContentID = djmdContent.ID WHERE djmdContent.ID = '1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
        };
        assert_eq!(read(&saved)?, (2, "Keep this".into(), 1000));
        assert_eq!(read(&db)?, (4, "Keep this".into(), 1000));
        assert_eq!(preview(&db, &tracks)?.unchanged, 2);
        Ok(())
    }
}
