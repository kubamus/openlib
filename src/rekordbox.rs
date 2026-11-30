use crate::{filetools, library::Library};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, backup::Backup, params};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use unicode_normalization::UnicodeNormalization;

// The public interoperability key for the Rekordbox 6/7 SQLCipher format.
const DATABASE_KEY: &str = "402fd482c38817c35ffa8ffb8c7d93143b749e7d315df7a81732a1ff43608497";

const COMMENT_START: &str = "\u{2063}\u{2064}";
const COMMENT_END: &str = "\u{2064}\u{2063}";

#[derive(Clone, PartialEq, Serialize)]
struct Metadata {
    rating: Option<i64>,
    comment: Option<String>,
}

#[derive(Serialize)]
struct TrackChange {
    id: String,
    title: String,
    path: String,
    before: Metadata,
    after: Metadata,
}

#[derive(Default, Serialize)]
struct SyncPreview {
    changes: Vec<TrackChange>,
    unchanged: usize,
    unmatched: Vec<String>,
    ambiguous: Vec<String>,
}

type TrackMatches = HashMap<String, Option<(String, Metadata)>>;

fn preview_token(changes: &[TrackChange]) -> Result<String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(changes)?)
    ))
}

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

fn matching_paths(db: &Connection, selected: &HashMap<String, usize>) -> Result<TrackMatches> {
    let mut matches = HashMap::new();
    let mut query = db
        .prepare(
            "SELECT CAST(ID AS TEXT), FolderPath, FileNameL, Rating, Commnt FROM djmdContent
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
                    entry.insert(Some((
                        row.get(0)?,
                        Metadata {
                            rating: row.get(3)?,
                            comment: row.get(4)?,
                        },
                    )));
                }
                Entry::Occupied(mut entry) => {
                    entry.insert(None);
                }
            }
        }
    }
    Ok(matches)
}

fn synced_comment(track: &Value, existing: Option<&str>) -> Option<String> {
    let current = existing.unwrap_or_default();
    let original = current
        .strip_suffix(COMMENT_END)
        .and_then(|value| value.rsplit_once(COMMENT_START))
        .map_or_else(
            || filetools::rekordbox_comment_notes(current),
            |(notes, _)| notes.strip_suffix("\n\n").unwrap_or(notes),
        );
    let comment = track["comment"].as_str().unwrap_or_default().trim();
    let labels = filetools::rekordbox_tag_labels(track);
    let mut additions = Vec::new();
    if !comment.is_empty() && comment != original.trim() {
        additions.push(comment.to_owned());
    }
    if !labels.is_empty() {
        additions.push(labels.join(", "));
    }
    if additions.is_empty() {
        return existing.map(|_| original.to_owned());
    }
    let separator = if original.is_empty() { "" } else { "\n\n" };
    Some(format!(
        "{original}{separator}{COMMENT_START}{}{COMMENT_END}",
        additions.join("\n\n")
    ))
}

fn preview(db: &Connection, tracks: &[Value]) -> Result<SyncPreview> {
    let mut result = SyncPreview::default();
    let mut selected = Vec::new();
    let mut source_counts = HashMap::new();
    for track in tracks {
        let title = track["title"].as_str().unwrap_or("Untitled").to_owned();
        let path = track["path"].as_str().unwrap_or_default();
        let Some(key) = audio_path_key(Path::new(path)) else {
            result.unmatched.push(title);
            continue;
        };
        *source_counts.entry(key.clone()).or_insert(0) += 1;
        selected.push((key, title, path, track));
    }
    let db_paths = matching_paths(db, &source_counts)?;
    for (key, title, path, track) in selected {
        let Some(matched) = db_paths.get(&key) else {
            result.unmatched.push(title);
            continue;
        };
        let Some((id, before)) = matched.as_ref().filter(|_| source_counts[&key] == 1) else {
            result.ambiguous.push(title);
            continue;
        };
        let rating = track["rating"].as_f64().filter(|rating| *rating > 0.0);
        if rating.is_some() {
            ensure!(
                before.rating.is_none_or(|value| (0..=5).contains(&value)),
                "This Rekordbox database uses an unsupported rating format."
            );
        }
        let after = Metadata {
            rating: rating
                .map(|value| value.round().clamp(1.0, 5.0) as i64)
                .or(before.rating),
            comment: synced_comment(track, before.comment.as_deref()),
        };
        if *before == after {
            result.unchanged += 1;
        } else {
            result.changes.push(TrackChange {
                id: id.clone(),
                title,
                path: path.into(),
                before: before.clone(),
                after,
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
        "Quit Rekordbox before syncing, then try again."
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
        "master-before-sync-{}-{}.db",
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
        "Review the Rekordbox sync preview first."
    );
    check_closed()?;
    let mut db = open_database(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let plan = preview(&tx, tracks)?;
    ensure!(
        !plan.changes.is_empty() && payload["previewToken"] == preview_token(&plan.changes)?,
        "The metadata or matched tracks have changed. Refresh the preview."
    );
    let excluded: HashSet<_> = match payload.get("excludeChangeIds") {
        None => HashSet::new(),
        Some(ids) => {
            let ids = ids
                .as_array()
                .context("Review the excluded Rekordbox tracks.")?;
            crate::library::unique_track_ids(ids)?.into_iter().collect()
        }
    };
    let changes: Vec<_> = plan
        .changes
        .iter()
        .filter(|change| !excluded.contains(change.id.as_str()))
        .collect();
    ensure!(
        changes.len() + excluded.len() == plan.changes.len(),
        "The excluded tracks have changed. Refresh the preview."
    );
    ensure!(
        !changes.is_empty(),
        "Choose at least one track change to sync."
    );
    let backup_path =
        backup(path, directory).context("Could not back up the Rekordbox database.")?;
    check_closed()?;
    for change in &changes {
        ensure!(
            tx.execute(
                "UPDATE djmdContent SET Rating = ?, Commnt = ? WHERE ID = ?",
                params![change.after.rating, change.after.comment, change.id],
            )? == 1,
            "A Rekordbox track changed during sync. No changes were applied."
        );
    }
    tx.commit()?;
    Ok(json!({"updated": changes.len(), "backup": backup_path}))
}

pub(crate) fn dispatch(lib: &Library, action: &str, payload: &Value) -> Result<Value> {
    let path = database_path(&payload["path"])?;
    let ids = selection(&payload["ids"])?;
    let tracks = lib.tracks_by_id(&ids)?;
    ensure!(
        tracks.len() == ids.len(),
        "A selected OpenLib track no longer exists."
    );
    if action == "previewRekordboxSync" {
        let db = open_database(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let preview = preview(&db, &tracks)?;
        let mut result = serde_json::to_value(&preview)?;
        result["previewToken"] = json!(preview_token(&preview.changes)?);
        result["path"] = json!(path);
        return Ok(result);
    }

    let directory = lib
        .db_path()
        .parent()
        .context("Could not locate the OpenLib data folder.")?;
    apply(
        &path,
        &directory.join("Rekordbox Sync Backups"),
        &tracks,
        payload,
        require_rekordbox_closed,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_revalidates_and_backs_up_ratings_comments_and_tags_together() -> Result<()> {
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
        let unrated = directory.join("Unrated.flac");
        for (id, path, rating) in [
            ("1", &file, 2),
            ("2", &duplicate, 1),
            ("3", &duplicate, 3),
            ("4", &same, 3),
            ("5", &unrated, 2),
            ("retired", &file, 1),
        ] {
            db.execute(
                "INSERT INTO djmdContent VALUES (?, ?, '', ?, 'Keep this', ?)",
                params![id, path.to_str(), rating, i64::from(id == "retired")],
            )?;
        }
        let tracks = [
            json!({"id": "one", "title": "Track", "path": file, "rating": 4,
                "comment": "Mix notes\nStart on bar two", "tags": ["Peak", "Warm up"]}),
            json!({"id": "two", "title": "Duplicate", "path": duplicate, "rating": 5}),
            json!({"id": "three", "title": "Other", "path": directory.join("elsewhere/Track.flac"), "rating": 5}),
            json!({"id": "four", "title": "Unrated", "path": unrated, "tags": ["Groove"]}),
            json!({"id": "five", "title": "Same", "path": same, "rating": 3}),
        ];
        let ids = json!(["one", "two", "three", "four", "five"]);
        let plan = preview(&db, &tracks)?;
        assert_eq!(plan.changes.len(), 2);
        assert_eq!(plan.ambiguous, ["Duplicate"]);
        assert_eq!(plan.unmatched, ["Other"]);
        assert_eq!(plan.unchanged, 1);
        let payload =
            json!({"ids": ids, "previewToken": preview_token(&plan.changes)?, "confirmed": true});
        let backups = directory.join("backups");
        assert!(apply(&path, &backups, &tracks, &payload, || anyhow::bail!("Open")).is_err());
        db.execute(
            "UPDATE djmdContent SET Commnt = 'New note' WHERE ID = '1'",
            [],
        )?;
        assert!(apply(&path, &backups, &tracks, &payload, || Ok(())).is_err());
        assert!(!backups.exists());
        db.execute(
            "UPDATE djmdContent SET Commnt = 'Keep this' WHERE ID = '1'",
            [],
        )?;

        let mut first_pass = payload.clone();
        first_pass["excludeChangeIds"] = json!(["5"]);
        let result = apply(&path, &backups, &tracks, &first_pass, || Ok(()))?;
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
        assert_eq!(
            read(&db)?,
            (
                4,
                format!(
                    "Keep this\n\n{COMMENT_START}Mix notes\nStart on bar two\n\nPeak, Warm up{COMMENT_END}"
                ),
                1000
            )
        );
        let plan = preview(&db, &tracks)?;
        assert_eq!(plan.changes.len(), 1);
        assert_eq!(plan.changes[0].id, "5");
        let mut second_pass = payload;
        second_pass["previewToken"] = json!(preview_token(&plan.changes)?);
        assert_eq!(
            apply(&path, &backups, &tracks, &second_pass, || Ok(()))?["updated"],
            1
        );
        let plan = preview(&db, &tracks)?;
        assert!(plan.changes.is_empty());
        assert_eq!(plan.unchanged, 3);
        let rating: i64 =
            db.query_row("SELECT Rating FROM djmdContent WHERE ID = '5'", [], |row| {
                row.get(0)
            })?;
        assert_eq!(rating, 2);
        let (_, comment, _) = read(&db)?;
        assert_eq!(
            synced_comment(&json!({}), Some(&comment)).as_deref(),
            Some("Keep this")
        );
        Ok(())
    }
}
