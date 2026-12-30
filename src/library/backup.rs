use super::*;
use rusqlite::OpenFlags;

impl Library {
    pub(super) fn backup(&self, target: &Value) -> Result<Value> {
        let destination = path(target)?;
        self.ensure_output_path(&destination)?;
        self.write_snapshot(&destination, true)?;
        Ok(json!({"path": destination}))
    }

    pub(super) fn write_snapshot(&self, destination: &Path, replace: bool) -> Result<()> {
        let parent = destination.parent().context("Choose a backup file path.")?;
        fs::create_dir_all(parent)?;
        let temporary = tempfile::NamedTempFile::new_in(parent)?;
        {
            let db = self.connect()?;
            let mut snapshot = Connection::open(temporary.path())?;
            rusqlite::backup::Backup::new(&db, &mut snapshot)?.run_to_completion(
                256,
                Duration::from_millis(10),
                None,
            )?;
            snapshot.pragma_update(None, "journal_mode", "DELETE")?;
            let integrity: String =
                snapshot.pragma_query_value(None, "quick_check", |row| row.get(0))?;
            ensure!(integrity == "ok", "The backup did not pass validation.");
            snapshot.close().map_err(|(_, error)| error)?;
        }
        temporary.as_file().sync_all()?;
        if replace {
            temporary.persist(destination)?;
        } else {
            temporary.persist_noclobber(destination)?;
        }
        Ok(())
    }

    pub(crate) fn ensure_output_path(&self, destination: &Path) -> Result<()> {
        let destination = path(&json!(path_string(destination)?))?;
        ensure!(
            !same_file(&destination, &self.db_path),
            "Choose a destination outside the active database."
        );
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut sidecar = self.db_path.as_os_str().to_os_string();
            sidecar.push(suffix);
            ensure!(
                !same_file(&destination, Path::new(&sidecar)),
                "Choose a destination outside the active database."
            );
        }
        ensure!(
            !destination.is_file() || !is_audio(&destination),
            "Choose a destination that will leave the existing audio file intact."
        );
        Ok(())
    }

    pub(super) fn restore(&self, source: &Value) -> Result<Value> {
        let path = path(source)?;
        ensure!(
            !same_file(&path, &self.db_path) && path.is_file(),
            "Choose an existing OpenLib backup."
        );
        let mut snapshot = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let snapshot = snapshot.transaction()?;
        let version = schema::version(&snapshot)?;
        let integrity: String =
            snapshot.pragma_query_value(None, "quick_check", |row| row.get(0))?;
        ensure!(
            (1..=self.current_version()).contains(&version) && integrity == "ok",
            "This file is not a supported OpenLib backup."
        );
        // Asked before an update adds these: it would make an empty library of any other file.
        ensure!(
            has_table(&snapshot, "tracks")? && has_table(&snapshot, "playlists")?,
            "This file is not a supported OpenLib backup."
        );
        // The rest reads only the current format.
        let mut updated;
        let snapshot = if version < self.current_version() {
            updated = self.updated_copy(&snapshot, version)?;
            updated.transaction()?
        } else {
            snapshot
        };

        let mut tracks = rows(&snapshot, Tracks)?;
        let mut playlists = rows(&snapshot, Playlists)?;
        for track in &mut tracks {
            ensure!(
                track["path"].as_str().is_some_and(valid_catalog_path),
                "The backup contains invalid track paths."
            );
            remove_energy(Tracks, track);
            energy::clean(track);
        }
        for playlist in &mut playlists {
            remove_energy(Playlists, playlist);
        }
        let has_settings = has_table(&snapshot, "settings")?;
        let has_waveform = has_table(&snapshot, "waveform_details")?;
        let has_plays = has_table(&snapshot, "play_events")?;
        let has_phrases = has_table(&snapshot, "phrase_maps")?;
        let has_energy = has_table(&snapshot, "energy_estimates")?;
        let has_vibes = has_table(&snapshot, "track_vibes")?;
        let has_custom_vibes = has_table(&snapshot, "custom_vibes")?;
        let sets = sets::read_backup(&snapshot)?;

        let previous_backup = self
            .db_path
            .parent()
            .context("The catalog folder is unavailable.")?
            .join("OpenLib Restore Backups")
            .join(format!(
                "catalog-before-restore-{}-{}.sqlite",
                chrono::Local::now().format("%Y%m%d-%H%M%S"),
                uuid::Uuid::new_v4().simple()
            ));
        self.transaction(true, |db| {
            // The writer lock keeps the backup and the restore at the same catalog revision.
            self.write_snapshot(&previous_backup, false)
                .context("Could not back up the current library before restoring.")?;
            db.execute_batch("DELETE FROM tracks; DELETE FROM playlists; DELETE FROM waveform_details; DELETE FROM play_events;")?;
            for track in &tracks {
                save(db, Tracks, track)?;
            }
            for playlist in &playlists {
                save(db, Playlists, playlist)?;
            }
            if has_waveform {
                copy_waveforms(&snapshot, db)?;
            }
            if has_plays {
                copy_plays(&snapshot, db)?;
            }
            if has_phrases {
                super::phrases::copy_snapshot(&snapshot, db)?;
            }
            let vocab = if has_settings { get_setting(&snapshot, TAG_VOCABULARY)? } else { None };
            if let Some(vocab) = vocab.filter(Value::is_array) {
                set_setting(db, TAG_VOCABULARY, &vocab)?;
            } else {
                db.execute("DELETE FROM settings WHERE key = ?", [TAG_VOCABULARY])?;
            }
            if has_settings && let Some(prefs) = optional_setting(&snapshot, TABLE_PREFERENCES)?.filter(Value::is_object) {
                set_setting(db, TABLE_PREFERENCES, &table_preferences(&prefs))?;
            }
            // A backup from before there were any goes back to the standard ones.
            for key in [EXPORT_PREFERENCES, FILTER_ROW, SCALE_WORDS] {
                db.execute("DELETE FROM settings WHERE key = ?", [key])?;
            }
            if has_settings && let Some(prefs) = optional_setting(&snapshot, EXPORT_PREFERENCES)?.filter(Value::is_object) {
                set_setting(db, EXPORT_PREFERENCES, &crate::formats::export_preferences(&prefs))?;
            }
            if has_settings && let Some(row) = optional_setting(&snapshot, FILTER_ROW)?.filter(Value::is_object) {
                set_setting(db, FILTER_ROW, &filter_row(&row))?;
            }
            if has_settings && let Some(words) = optional_setting(&snapshot, SCALE_WORDS)?.filter(Value::is_object) {
                set_setting(db, SCALE_WORDS, &scale_words(&words))?;
            }
            if has_energy {
                energy::copy_snapshot(&snapshot, db)?;
            }
            energy::copy_scale(has_settings.then_some(&*snapshot), db)?;
            vibe::copy_snapshot(&snapshot, has_vibes, has_custom_vibes, db)?;
            vibe::copy_scale(has_settings.then_some(&*snapshot), db)?;
            sets::replace(db, &sets)?;
            suggest::copy_presets(has_settings.then_some(&*snapshot), db)?;
            db.execute("DELETE FROM history", [])?;
            self.analysis_generation.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })?;
        Ok(
            json!({"path": path, "tracks": tracks.len(), "playlists": playlists.len(), "sets": sets.len(), "previousBackup": previous_backup}),
        )
    }
}

fn has_table(db: &Connection, name: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?)",
        [name],
        |row| row.get(0),
    )?)
}

fn copy_waveforms(source: &Connection, target: &Connection) -> Result<()> {
    let mut query = source.prepare(
        "SELECT track_id, source_path, version, duration, resolution, samples
        FROM waveform_details JOIN tracks ON tracks.id = waveform_details.track_id
        AND tracks.path = waveform_details.source_path WHERE version = ?",
    )?;
    let mut rows = query.query([WAVEFORM_VERSION])?;
    let mut insert = target.prepare("INSERT INTO waveform_details VALUES (?, ?, ?, ?, ?, ?)")?;
    while let Some(row) = rows.next()? {
        insert.execute(params![
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, f64>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, Vec<u8>>(5)?,
        ])?;
    }
    Ok(())
}

fn copy_plays(source: &Connection, target: &Connection) -> Result<()> {
    let mut query = source.prepare("SELECT id, track_id, started_at FROM play_events")?;
    let mut rows = query.query([])?;
    let mut insert =
        target.prepare("INSERT INTO play_events (id, track_id, started_at) VALUES (?, ?, ?)")?;
    while let Some(row) = rows.next()? {
        insert.execute(params![
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?
        ])?;
    }
    Ok(())
}

fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    if let (Some(a), Some(b)) = (file_signature(a), file_signature(b)) {
        return a[..2] == b[..2];
    }
    false
}
