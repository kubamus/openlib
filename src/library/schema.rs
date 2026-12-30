use super::*;

/// One step in the history of the catalog format.
pub(super) type Change = fn(&Connection) -> Result<()>;

/// Every change to the catalog format, in order. The number of a change is its place here,
/// from 1, and is what `user_version` says once it is done. Add new ones at the end, and never
/// edit one that was released: libraries that have it will not run it again.
pub(super) const CHANGES: &[Change] = &[first];

const BACKUP_FOLDER: &str = "OpenLib Migration Backups";

/// The format of every library up to now. It grew without new numbers, so a library that says 1
/// may lack a part of it. That is why every statement can run again.
fn first(db: &Connection) -> Result<()> {
    first_objects(db)?;
    migrate_energy(db)
}

fn first_objects(db: &Connection) -> Result<()> {
    for schema in [SCHEMA, sets::SCHEMA, energy::SCHEMA, vibe::SCHEMA] {
        db.execute_batch(schema)?;
    }
    Ok(())
}

/// The tables, indexes and triggers, without those that SQLite makes by itself.
fn objects(db: &Connection) -> Result<HashSet<(String, String)>> {
    let mut query =
        db.prepare("SELECT type, name FROM sqlite_master WHERE name NOT LIKE 'sqlite\\_%' ESCAPE '\\'")?;
    let found = query
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(found)
}

fn first_is_complete(db: &Connection) -> Result<bool> {
    // Asked of the schema itself, so that no second list can fall behind it.
    let expected = Connection::open_in_memory()?;
    first_objects(&expected)?;
    if !objects(&expected)?.is_subset(&objects(db)?) {
        return Ok(false);
    }
    let has_token: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM vibe_state WHERE id = 1)",
        [],
        |row| row.get(0),
    )?;
    Ok(has_token && get_setting(db, ENERGY_REMOVED)? == Some(Value::Bool(true)))
}

pub(super) fn version(db: &Connection) -> Result<u32> {
    Ok(db.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

/// The changes that a catalog of this version still needs.
fn pending(db: &Connection, version: u32, changes: &'static [Change]) -> Result<&'static [Change]> {
    let done = if version == 1 && !first_is_complete(db)? {
        0
    } else {
        version as usize
    };
    Ok(&changes[done..])
}

fn apply(db: &Connection, pending: &[Change], version: u32) -> Result<()> {
    for change in pending {
        change(db)?;
    }
    db.pragma_update(None, "user_version", version)?;
    Ok(())
}

impl Library {
    /// The version that this app reads and writes.
    pub(super) fn current_version(&self) -> u32 {
        self.changes.len() as u32
    }

    /// Brings the catalog to the current version, after a backup if there is anything to lose.
    pub(super) fn migrate(&self) -> Result<()> {
        // The writer lock comes first: another OpenLib may be opening the same library.
        self.transaction(true, |db| {
            let current = self.current_version();
            let version = version(db)?;
            ensure!(
                version <= current,
                "This library requires a newer version of OpenLib."
            );
            if version == 0 {
                // Every release wrote its version together with the first tables, so a file
                // with content and no version is from another program.
                let empty: bool =
                    db.query_row("SELECT NOT EXISTS(SELECT 1 FROM sqlite_master)", [], |row| {
                        row.get(0)
                    })?;
                ensure!(
                    empty,
                    "This file is a database of another program, not an OpenLib library. It was not changed."
                );
                return apply(db, self.changes, current);
            }
            let pending = pending(db, version, self.changes)?;
            if pending.is_empty() {
                return Ok(());
            }
            let folder = self
                .db_path
                .parent()
                .context("The catalog folder is unavailable.")?
                .join(BACKUP_FOLDER);
            let backup = folder.join(format!(
                "catalog-before-update-from-v{version}-{}-{}.sqlite",
                chrono::Local::now().format("%Y%m%d-%H%M%S"),
                uuid::Uuid::new_v4().simple()
            ));
            // Nothing is written before this, so the backup is the library as it was.
            self.write_snapshot(&backup, false).with_context(|| {
                format!(
                    "OpenLib could not back up your library before updating it, so nothing was changed. Check that the disk has free space and that OpenLib can write to {}.",
                    folder.display()
                )
            })?;
            apply(db, pending, current).with_context(|| {
                format!(
                    "OpenLib could not update your library, so it was left as it was. A backup is at {}.",
                    backup.display()
                )
            })
        })
    }

    /// Turns on the write-ahead log. This changes the file, so it waits until the library has
    /// been accepted and backed up.
    pub(super) fn use_wal(&self, db: &Connection) -> Result<()> {
        let started = std::time::Instant::now();
        loop {
            match db.pragma_update(None, "journal_mode", "WAL") {
                // SQLite does not wait here by itself when another connection is writing.
                Err(error)
                    if error.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                        && started.elapsed() < BUSY_TIMEOUT =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                result => return Ok(result?),
            }
        }
    }

    /// A temporary copy of an older backup, brought to the current version. The backup itself
    /// stays as it is.
    pub(super) fn updated_copy(&self, backup: &Connection, version: u32) -> Result<Connection> {
        // SQLite keeps a database without a name in a temporary file, and deletes it.
        let mut copy = Connection::open("")?;
        rusqlite::backup::Backup::new(backup, &mut copy)?.run_to_completion(
            256,
            Duration::ZERO,
            None,
        )?;
        let changes = pending(&copy, version, self.changes)?;
        apply(&copy, changes, self.current_version())
            .context("This backup could not be brought to the current version.")?;
        Ok(copy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "catalog.sqlite";

    fn second(db: &Connection) -> Result<()> {
        db.execute_batch(
            "CREATE TABLE notes (track_id TEXT PRIMARY KEY, note TEXT NOT NULL);
             INSERT INTO notes SELECT id, 'new' FROM tracks;",
        )?;
        Ok(())
    }

    fn failing(db: &Connection) -> Result<()> {
        second(db)?;
        db.execute("DELETE FROM tracks", [])?;
        bail!("Injected failure.")
    }

    /// A library with one track, closed again.
    fn library(folder: &Path) -> Result<PathBuf> {
        let path = folder.join(NAME);
        let library = Library::open(&path)?;
        insert(&library.connect()?, "one")?;
        Ok(path)
    }

    fn insert(db: &Connection, id: &str) -> Result<()> {
        let path = if cfg!(windows) {
            format!(r"C:\Music\{id}.wav")
        } else {
            format!("/Music/{id}.wav")
        };
        let data = json!({"id": id, "path": path, "title": id}).to_string();
        db.execute("INSERT INTO tracks VALUES (?, ?, ?)", params![id, path, data])?;
        Ok(())
    }

    fn change(path: &Path, sql: &str) -> Result<()> {
        Ok(Connection::open(path)?.execute_batch(sql)?)
    }

    fn backups(folder: &Path) -> Vec<PathBuf> {
        fs::read_dir(folder.join(BACKUP_FOLDER))
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().path())
            .collect()
    }

    fn count(db: &Connection, table: &str) -> Result<i64> {
        Ok(db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row.get(0))?)
    }

    fn message(result: Result<Library>) -> String {
        result.err().expect("the library must not open").to_string()
    }

    #[test]
    fn a_new_or_complete_library_needs_no_backup_and_no_write() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = library(folder.path())?;
        assert_eq!(version(&Connection::open(&path)?)?, 1);
        let before = fs::read(&path)?;
        drop(Library::open(&path)?);
        assert_eq!(fs::read(&path)?, before);
        assert!(!folder.path().join(BACKUP_FOLDER).exists());

        // A file that was made and never filled is new too.
        let empty = folder.path().join("empty.sqlite");
        File::create(&empty)?;
        Library::open(&empty)?;
        assert!(!folder.path().join(BACKUP_FOLDER).exists());
        Ok(())
    }

    #[test]
    fn whatever_is_missing_is_put_back_after_one_backup() -> Result<()> {
        for damage in [
            "DROP TRIGGER delete_waveform;",
            "DROP INDEX set_history_by_set;",
            "DROP TABLE phrase_maps;",
            "DELETE FROM vibe_state;",
        ] {
            let folder = tempfile::tempdir()?;
            let path = library(folder.path())?;
            change(&path, damage)?;
            let damaged = objects(&Connection::open(&path)?)?;
            let library = Library::open(&path)?;
            assert!(first_is_complete(&library.connect()?)?, "{damage}");
            let made = backups(folder.path());
            assert_eq!(made.len(), 1, "{damage}");
            let name = made[0].file_name().unwrap().to_string_lossy().into_owned();
            assert!(name.contains("from-v1-"), "{name}");
            let backup = Connection::open(&made[0])?;
            assert_eq!(objects(&backup)?, damaged, "{damage}");
            assert_eq!(count(&backup, "tracks")?, 1);
            Library::open(&path)?;
            assert_eq!(backups(folder.path()).len(), 1, "{damage}");
        }
        Ok(())
    }

    #[test]
    fn the_energy_cleanup_alone_is_backed_up_first() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = library(folder.path())?;
        change(
            &path,
            "DELETE FROM settings WHERE key = 'energyRemoved';
             UPDATE tracks SET data = json_set(data, '$.energy', 7);",
        )?;
        let library = Library::open(&path)?;
        let energy = |db: &Connection| -> Result<Option<i64>> {
            Ok(db.query_row("SELECT json_extract(data, '$.energy') FROM tracks", [], |row| {
                row.get(0)
            })?)
        };
        assert_eq!(energy(&library.connect()?)?, None);
        let made = backups(folder.path());
        assert_eq!(made.len(), 1);
        assert_eq!(energy(&Connection::open(&made[0])?)?, Some(7));
        Ok(())
    }

    #[test]
    fn the_backup_has_what_is_only_in_the_log() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = library(folder.path())?;
        // While this stays open, SQLite leaves its commits in the log.
        let writer = Connection::open(&path)?;
        writer.pragma_update(None, "wal_autocheckpoint", 0)?;
        insert(&writer, "two")?;
        writer.execute_batch("DROP TRIGGER delete_waveform;")?;
        let alone = folder.path().join("alone.sqlite");
        fs::copy(&path, &alone)?;
        assert_eq!(count(&Connection::open(&alone)?, "tracks")?, 1);

        Library::open(&path)?;
        let made = backups(folder.path());
        assert_eq!(made.len(), 1);
        assert_eq!(count(&Connection::open(&made[0])?, "tracks")?, 2);
        Ok(())
    }

    #[test]
    fn without_a_backup_nothing_changes() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = library(folder.path())?;
        // Also a library that has no log yet: turning it on would be a change.
        change(&path, "PRAGMA journal_mode = DELETE; DROP TRIGGER delete_waveform;")?;
        fs::write(folder.path().join(BACKUP_FOLDER), "in the way")?;
        let before = fs::read(&path)?;
        let message = message(Library::open(&path));
        assert!(message.contains("nothing was changed"), "{message}");
        assert_eq!(fs::read(&path)?, before);
        Ok(())
    }

    #[test]
    fn a_failing_change_is_taken_back_and_the_backup_stays() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = library(folder.path())?;
        let message = message(Library::open_with(&path, &[first, failing]));
        assert!(message.contains("left as it was"), "{message}");
        let db = Connection::open(&path)?;
        assert_eq!((version(&db)?, count(&db, "tracks")?), (1, 1));
        assert!(!objects(&db)?.contains(&("table".into(), "notes".into())));
        let made = backups(folder.path());
        assert_eq!(made.len(), 1);
        assert_eq!(count(&Connection::open(&made[0])?, "tracks")?, 1);
        // This app still opens it.
        Library::open(&path)?;
        Ok(())
    }

    #[test]
    fn a_second_change_runs_once_and_older_backups_still_restore() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = library(folder.path())?;
        let old = folder.path().join("old.sqlite");
        Library::open(&path)?.dispatch("backup", &json!({"path": old}))?;
        // From before a part of version 1 was there.
        let sparse = folder.path().join("sparse.sqlite");
        fs::copy(&old, &sparse)?;
        change(&sparse, "DROP TABLE sets; DROP TABLE settings;")?;

        let updated = Library::open_with(&path, &[first, second])?;
        let db = updated.connect()?;
        assert_eq!((version(&db)?, count(&db, "notes")?), (2, 1));
        let made = backups(folder.path());
        assert_eq!(made.len(), 1);
        assert_eq!(version(&Connection::open(&made[0])?)?, 1);
        Library::open_with(&path, &[first, second])?;
        assert_eq!(backups(folder.path()).len(), 1);

        for backup in [&old, &sparse, &made[0]] {
            db.execute("DELETE FROM tracks", [])?;
            let before = fs::read(backup)?;
            let restored = updated.dispatch("restore", &json!({"path": backup}))?;
            assert_eq!(restored["tracks"], 1);
            assert_eq!((version(&db)?, count(&db, "tracks")?), (2, 1));
            assert_eq!(fs::read(backup)?, before);
        }

        let foreign = folder.path().join("foreign.sqlite");
        change(&foreign, "CREATE TABLE other (id INTEGER); PRAGMA user_version = 1;")?;
        assert!(updated.dispatch("restore", &json!({"path": foreign})).is_err());
        assert_eq!(count(&db, "tracks")?, 1);

        let message = message(Library::open(&path));
        assert_eq!(message, "This library requires a newer version of OpenLib.");
        let newer = folder.path().join("newer.sqlite");
        updated.dispatch("backup", &json!({"path": newer}))?;
        let other = Library::open(&folder.path().join("other.sqlite"))?;
        assert!(other.dispatch("restore", &json!({"path": newer})).is_err());
        Ok(())
    }

    #[test]
    fn a_new_library_starts_at_the_last_version() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let library = Library::open_with(&folder.path().join(NAME), &[first, second])?;
        assert_eq!(version(&library.connect()?)?, 2);
        assert!(backups(folder.path()).is_empty());
        Ok(())
    }

    #[test]
    fn a_database_of_another_program_is_refused() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join(NAME);
        change(&path, "CREATE TABLE tracks (id INTEGER);")?;
        let before = fs::read(&path)?;
        let message = message(Library::open(&path));
        assert!(message.contains("another program"), "{message}");
        assert_eq!(fs::read(&path)?, before);
        assert!(!folder.path().join(BACKUP_FOLDER).exists());
        Ok(())
    }

    #[test]
    fn opening_twice_at_once_makes_one_backup() -> Result<()> {
        for mode in ["WAL", "DELETE"] {
            let folder = tempfile::tempdir()?;
            let path = library(folder.path())?;
            change(
                &path,
                &format!("PRAGMA journal_mode = {mode}; DROP TRIGGER delete_waveform;"),
            )?;
            let start = std::sync::Barrier::new(4);
            std::thread::scope(|scope| {
                let opened: Vec<_> = (0..4)
                    .map(|_| {
                        scope.spawn(|| {
                            start.wait();
                            Library::open(&path).map(drop)
                        })
                    })
                    .collect();
                opened.into_iter().try_for_each(|thread| thread.join().unwrap())
            })?;
            assert_eq!(backups(folder.path()).len(), 1, "{mode}");
        }
        Ok(())
    }
}
