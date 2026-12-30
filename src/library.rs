mod backup;
mod beat_cache;
mod edits;
mod energy;
mod imports;
mod phrases;
mod sets;
mod suggest;
mod values;
mod vibe;

use crate::platform::{Canonical, is_local, local_file};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
pub(crate) use beat_cache::{BeatCacheKey, CachedBeatEvents};
pub use sets::MAX_SLOTS;
pub(crate) use values::fold;
pub(crate) use values::public_track;
pub(crate) use values::{is_posix_path, open_signature, target_signature};
pub(crate) use values::unique_ids as unique_track_ids;
use values::*;
pub use vibe::VibeModelMissing;
pub use values::{AUDIO_EXTENSIONS, ENERGY_WORDS, FileSignature, MAX_WORD_NAME, MAX_WORD_SENTENCE, RATING_WORDS, file_signature, is_audio, path};

const TAG_VOCABULARY: &str = "tagVocabulary";
const TABLE_PREFERENCES: &str = "tablePreferences";
const EXPORT_PREFERENCES: &str = "exportPreferences.v1";
const FILTER_ROW: &str = "filterRow";
const SCALE_WORDS: &str = "scaleWords";
const ENERGY_REMOVED: &str = "energyRemoved";
const WAVEFORM_VERSION: i64 = 1;
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS tracks (
    id TEXT PRIMARY KEY, path TEXT NOT NULL UNIQUE, data TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS waveform_details (
    track_id TEXT PRIMARY KEY, source_path TEXT NOT NULL,
    version INTEGER NOT NULL, duration REAL NOT NULL, resolution INTEGER NOT NULL,
    samples BLOB NOT NULL
);
CREATE TRIGGER IF NOT EXISTS delete_waveform AFTER DELETE ON tracks
BEGIN
    DELETE FROM waveform_details WHERE track_id = OLD.id;
END;
CREATE TABLE IF NOT EXISTS beat_events (
    track_id TEXT NOT NULL, detector TEXT NOT NULL,
    source_path TEXT NOT NULL, signature BLOB NOT NULL,
    duration REAL NOT NULL, beats BLOB NOT NULL, downbeats BLOB NOT NULL,
    PRIMARY KEY (track_id, detector)
);
CREATE TRIGGER IF NOT EXISTS delete_beat_events AFTER DELETE ON tracks
BEGIN
    DELETE FROM beat_events WHERE track_id = OLD.id;
END;
CREATE TRIGGER IF NOT EXISTS relink_beat_events AFTER UPDATE OF path ON tracks
WHEN OLD.path != NEW.path
BEGIN
    DELETE FROM beat_events WHERE track_id = OLD.id;
END;
CREATE TABLE IF NOT EXISTS phrase_maps (
    track_id TEXT PRIMARY KEY, generated TEXT, curated TEXT
);
CREATE TRIGGER IF NOT EXISTS delete_phrase_map AFTER DELETE ON tracks
BEGIN
    DELETE FROM phrase_maps WHERE track_id = OLD.id;
END;
CREATE TABLE IF NOT EXISTS playlists (id TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS history (id INTEGER PRIMARY KEY AUTOINCREMENT, changes TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS watch_ingested (path TEXT PRIMARY KEY, signature TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS play_events (
    id INTEGER PRIMARY KEY, track_id TEXT NOT NULL, started_at INTEGER NOT NULL
);
PRAGMA user_version = 1;
";

#[derive(Clone)]
pub struct Library {
    pub db_path: PathBuf,
    analysis_generation: Arc<AtomicU64>,
    energy_cancelled: Arc<AtomicU64>,
    vibes_cancelled: Arc<AtomicU64>,
    /// What tracks sound like, decoded.
    vibes: Arc<vibe::Memory>,
}

#[derive(Clone, Copy)]
enum Table {
    Tracks,
    Playlists,
    CustomVibes,
}

impl Table {
    fn name(self) -> &'static str {
        match self {
            Self::Tracks => "tracks",
            Self::Playlists => "playlists",
            Self::CustomVibes => "custom_vibes",
        }
    }

    fn parse(value: &Value) -> Result<Self> {
        match value.as_str() {
            Some("tracks") => Ok(Self::Tracks),
            Some("playlists") => Ok(Self::Playlists),
            Some("custom_vibes") => Ok(Self::CustomVibes),
            _ => bail!("Invalid table in undo history."),
        }
    }
}

use Table::{CustomVibes, Playlists, Tracks};

impl Library {
    pub fn open(db_path: &Path) -> Result<Self> {
        let db_path = path(&json!(path_string(db_path)?))?;
        fs::create_dir_all(db_path.parent().context("Invalid catalog path.")?)?;
        let mut library = Self {
            db_path,
            analysis_generation: Arc::default(),
            energy_cancelled: Arc::default(),
            vibes_cancelled: Arc::default(),
            vibes: Arc::default(),
        };
        let db = library.connect()?;
        let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        ensure!(
            version <= 1,
            "This library requires a newer version of OpenLib."
        );
        db.pragma_update(None, "journal_mode", "WAL")?;
        library.transaction(true, |db| {
            db.execute_batch(SCHEMA)?;
            db.execute_batch(sets::SCHEMA)?;
            db.execute_batch(energy::SCHEMA)?;
            db.execute_batch(vibe::SCHEMA)?;
            migrate_energy(db)?;
            Ok(())
        })?;
        library.vibes = vibe::Memory::of(&db);
        Ok(library)
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub(crate) fn connect(&self) -> Result<Connection> {
        let db = Connection::open(&self.db_path)?;
        db.busy_timeout(Duration::from_secs(15))?;
        Ok(db)
    }

    pub(crate) fn transaction<T>(
        &self,
        write: bool,
        f: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        let mut db = self.connect()?;
        let behavior = if write {
            TransactionBehavior::Immediate
        } else {
            TransactionBehavior::Deferred
        };
        let transaction = db.transaction_with_behavior(behavior)?;
        let result = f(&transaction)?;
        transaction.commit()?;
        Ok(result)
    }

    pub fn analysis_generation(&self) -> u64 {
        self.analysis_generation.load(Ordering::Relaxed)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn save_analysis(
        &self,
        track_id: &str,
        path: &str,
        signature: Option<FileSignature>,
        generation: u64,
        suggested: &Value,
        duration: f64,
        bins_per_second: u32,
        samples: &[u8],
        background: bool,
    ) -> Result<(Value, Value)> {
        self.save_analysis_with_replacements(
            track_id,
            path,
            signature,
            generation,
            suggested,
            duration,
            bins_per_second,
            samples,
            background,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn save_analysis_with_replacements(
        &self,
        track_id: &str,
        path: &str,
        signature: Option<FileSignature>,
        generation: u64,
        suggested: &Value,
        duration: f64,
        bins_per_second: u32,
        samples: &[u8],
        background: bool,
        replacements: Option<(&[&str], &Value)>,
    ) -> Result<(Value, Value)> {
        let suggested = suggested.as_object().context("Invalid analysis data.")?;
        self.transaction(true, |db| {
            let current = require(db, Tracks, track_id)?;
            ensure!(
                generation == self.analysis_generation()
                    && current["path"] == path
                    && signature.is_some()
                    && crate::audio::media_file_signature(Path::new(path)) == signature,
                "Track source changed during analysis. Try again."
            );
            let mut updates = Object::new();
            if let Some((_, before)) = replacements {
                ensure!(
                    ["bpm", "key", "grid"]
                        .into_iter()
                        .all(|field| equal(&current[field], &before[field])),
                    "Track timing or key changed during analysis. Try again."
                );
            }
            for (key, value) in suggested {
                if !matches!(key.as_str(), "peaks" | "bpm" | "grid" | "duration" | "key") {
                    continue;
                }
                let allowed = key == "peaks"
                    || replacements.map_or_else(
                        || empty(&current[key]),
                        |(fields, _)| fields.contains(&key.as_str()),
                    );
                if allowed && !equal(value, &current[key]) {
                    updates.insert(key.clone(), value.clone());
                }
            }
            if let Some(tempo) = updates
                .get("bpm")
                .cloned()
                .or_else(|| current.get("bpm").cloned())
                .filter(truthy)
                && let Some(grid) = updates.get_mut("grid")
                && let Some(marker) = grid.get_mut(0).and_then(Value::as_object_mut)
                && !marker.contains_key("gridModel")
            {
                marker.insert("bpm".into(), tempo);
            }
            let updated = merge(&current, updates.clone());
            if !updates.is_empty() {
                if background {
                    save(db, Tracks, &updated)?;
                } else {
                    let mut changes = Vec::new();
                    record(db, &mut changes, Tracks, Some(&current), Some(&updated))?;
                    history(db, &changes)?;
                }
            }
            if !samples.is_empty() {
                ensure!(
                    duration.is_finite() && duration > 0.0 && bins_per_second > 0,
                    "Invalid waveform data."
                );
                db.execute(
                    "INSERT INTO waveform_details VALUES (?, ?, ?, ?, ?, ?)
                     ON CONFLICT(track_id) DO UPDATE SET source_path = excluded.source_path,
                     version = excluded.version, duration = excluded.duration,
                     resolution = excluded.resolution, samples = excluded.samples",
                    params![
                        track_id,
                        path,
                        WAVEFORM_VERSION,
                        duration,
                        bins_per_second,
                        samples
                    ],
                )?;
                updates.insert("waveformVersion".into(), json!(WAVEFORM_VERSION));
            }
            Ok((updated, Value::Object(updates)))
        })
    }

    fn waveform(&self, track_id: &str) -> Result<Value> {
        let db = self.connect()?;
        let result = db.query_row(
            "SELECT version, duration, resolution, samples FROM waveform_details
             JOIN tracks ON tracks.id = waveform_details.track_id AND tracks.path = waveform_details.source_path
             WHERE waveform_details.track_id = ? AND version = ?",
            params![track_id, WAVEFORM_VERSION],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, f64>(1)?, row.get::<_, u32>(2)?, row.get::<_, Vec<u8>>(3)?)),
        ).optional()?;
        Ok(result.map_or(Value::Null, |(version, duration, resolution, samples)| {
            json!({"version": version, "duration": duration, "binsPerSecond": resolution, "samples": STANDARD.encode(samples)})
        }))
    }

    pub fn get_setting(&self, key: &str) -> Result<Option<Value>> {
        get_setting(&self.connect()?, key)
    }

    pub fn set_setting(&self, key: &str, value: &Value) -> Result<()> {
        set_setting(&self.connect()?, key, value)
    }

    pub fn track_path(&self, track_id: &str) -> Result<PathBuf> {
        let db = self.connect()?;
        let track: String = db
            .query_row("SELECT path FROM tracks WHERE id = ?", [track_id], |row| {
                row.get(0)
            })
            .optional()?
            .context("Track no longer exists.")?;
        let path = PathBuf::from(track);
        ensure!(local_file(&path), "The track file is unavailable.");
        Ok(path)
    }

    pub(crate) fn track_paths<'a>(
        &self,
        ids: impl IntoIterator<Item = &'a str>,
    ) -> Result<HashMap<&'a str, String>> {
        let db = self.connect()?;
        let mut query = db.prepare("SELECT path FROM tracks WHERE id = ?")?;
        let mut paths = HashMap::new();
        for id in ids {
            if let Some(path) = query.query_row([id], |row| row.get(0)).optional()? {
                paths.insert(id, path);
            }
        }
        Ok(paths)
    }

    pub(crate) fn tracks_by_id(&self, ids: &[&str]) -> Result<Vec<Value>> {
        self.transaction(false, |db| load_tracks_by_id(db, ids))
    }

    /// The tracks with energy and vibes, and the names of the user's own vibes by id.
    pub(crate) fn listened(
        &self,
        tracks: Vec<Value>,
    ) -> Result<(Vec<Value>, HashMap<String, String>)> {
        self.transaction(false, |db| {
            Ok((energy::publish(db, tracks)?, vibe::custom_names(db)?))
        })
    }

    pub(crate) fn incoming_tracks(&self) -> Result<Value> {
        let db = self.connect()?;
        let tracks = read_rows(
            &db,
            "SELECT json_object(
                'id', id, 'path', path, 'artist', json_extract(data, '$.artist'),
                'title', json_extract(data, '$.title'), 'addedAt', json_extract(data, '$.addedAt')
             ) FROM tracks
             WHERE json_type(data, '$.incoming') = 'true'
               AND json_type(data, '$.archived') IS NOT 'true'
             ORDER BY rowid",
            [],
        )?;
        Ok(Value::Array(tracks.into_iter().map(public_track).collect()))
    }

    pub(crate) fn lightweight_tracks(&self) -> Result<Vec<Value>> {
        load_tracks(&self.connect()?, None, false)
    }

    pub(crate) fn tracks_page(&self, offset: i64, limit: i64) -> Result<(Vec<Value>, i64)> {
        self.transaction(false, |db| {
            let total = db.query_row("SELECT COUNT(*) FROM tracks", [], |row| row.get(0))?;
            if offset >= total {
                return Ok((Vec::new(), total));
            }
            let tracks = read_rows(
                db,
                "SELECT json_remove(data, '$.peaks', '$.waveform')
                 FROM tracks ORDER BY rowid LIMIT ? OFFSET ?",
                params![limit, offset],
            )?;
            Ok((tracks.into_iter().map(public_track).collect(), total))
        })
    }

    pub(crate) fn playlists_page(&self, offset: i64, limit: i64) -> Result<(Vec<Value>, i64)> {
        self.transaction(false, |db| {
            let total = db.query_row("SELECT COUNT(*) FROM playlists", [], |row| row.get(0))?;
            if offset >= total {
                return Ok((Vec::new(), total));
            }
            let mut playlists = read_rows(
                db,
                "SELECT data FROM playlists ORDER BY rowid LIMIT ? OFFSET ?",
                params![limit, offset],
            )?;
            resolve_playlist_members(db, &mut playlists)?;
            Ok((playlists, total))
        })
    }

    pub(crate) fn playlist_by_id(&self, id: &str) -> Result<Option<Value>> {
        self.transaction(false, |db| {
            let mut playlist = one(db, Playlists, id)?;
            if let Some(playlist) = &mut playlist {
                resolve_playlist_members(db, std::slice::from_mut(playlist))?;
            }
            Ok(playlist)
        })
    }

    pub(crate) fn export_catalog(&self, playlist_ids: &[&str]) -> Result<(Vec<Value>, Vec<Value>)> {
        self.transaction(false, |db| {
            let mut playlists = rows(db, Playlists)?;
            if playlist_ids.is_empty() {
                let tracks = load_tracks(db, None, false)?;
                populate_playlist_members(&tracks, &mut playlists);
                return Ok((tracks, playlists));
            }

            let selected: HashSet<_> = playlist_ids.iter().copied().collect();
            if playlists.iter().any(|playlist| {
                selected.contains(playlist["id"].as_str().unwrap_or_default())
                    && playlist["smartRules"].is_array()
            }) {
                let tracks = load_tracks(db, None, false)?;
                populate_playlist_members(&tracks, &mut playlists);
                return Ok((tracks, playlists));
            }

            let track_ids: HashSet<_> = playlists
                .iter()
                .filter(|playlist| selected.contains(playlist["id"].as_str().unwrap_or_default()))
                .filter_map(|playlist| playlist["trackIds"].as_array())
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let tracks = load_tracks_by_id(db, &track_ids.into_iter().collect::<Vec<_>>())?;
            Ok((tracks.into_iter().map(public_track).collect(), playlists))
        })
    }

    pub(crate) fn analyze_phrase_map(
        &self,
        payload: &Value,
        algorithm: &str,
        detector: impl FnOnce(&Path, &Value) -> Result<Value>,
    ) -> Result<Value> {
        phrases::analyze(self, payload, algorithm, detector)
    }

    pub fn dispatch(&self, action: &str, payload: &Value) -> Result<Value> {
        ensure!(payload.is_object(), "A payload object is required.");
        match action {
            "analyzePhraseMap" => self.analyze_phrase_map(
                payload,
                crate::audio::phrases::ALGORITHM,
                |path, track| crate::audio::phrases::analyze(self, path, track),
            ),
            action if phrases::ACTIONS.contains(&action) => {
                phrases::dispatch(self, action, payload, crate::audio::phrases::ALGORITHM)
            }
            action if sets::ACTIONS.contains(&action) => sets::dispatch(self, action, payload),
            action if suggest::ACTIONS.contains(&action) => {
                suggest::dispatch(self, action, payload)
            }
            action if energy::ACTIONS.contains(&action) => energy::dispatch(self, action, payload),
            action if vibe::ACTIONS.contains(&action) => vibe::dispatch(self, action, payload),
            "importFiles" => self.import_files(payload, None),
            "importLibraryData" => self.import_library(payload),
            "importTagsJson" | "previewTagsJson" => {
                self.import_tags_json(payload, action == "previewTagsJson")
            }
            "backup" => self.backup(&payload["path"]),
            "restore" => self.restore(&payload["path"]),
            "getWaveform" => self.waveform(id(&payload["id"])?),
            "state" | "workspaceState" => {
                self.transaction(false, |db| state(db, action == "state"))
            }
            "getTrackOverviews" => track_overviews(&self.connect()?, payload),
            "getTrackBands" => track_bands(&self.connect()?, payload),
            "getTrack" => public_tracks(&self.connect()?, Some(id(&payload["id"])?))?
                .pop()
                .context("Track no longer exists."),
            "listTracks" | "search" | "missingTracks" | "duplicateGroups" => {
                let mut tracks = public_tracks(&self.connect()?, None)?;
                match action {
                    "duplicateGroups" => {
                        return Ok(json!(duplicate_groups(&tracks, payload["audio"] == true)));
                    }
                    "missingTracks" => {
                        tracks.retain(|item| truthy(&item["missing"]) && !truthy(&item["archived"]))
                    }
                    "search" => {
                        let query = fold(&text(&payload["query"]));
                        let terms: Vec<_> = query.split_whitespace().collect();
                        let include_archived = truthy(&payload["includeArchived"]);
                        let fields = [
                            "title", "artist", "album", "genre", "tags", "key", "path", "comment",
                        ];
                        tracks.retain(|track| {
                            if !include_archived && truthy(&track["archived"]) {
                                return false;
                            }
                            if terms.is_empty() {
                                return true;
                            }
                            let searchable = fields.map(|field| text(&track[field])).join(" ");
                            let searchable = fold(&searchable);
                            terms.iter().all(|term| searchable.contains(term))
                        });
                    }
                    _ => {}
                }
                Ok(Value::Array(tracks))
            }
            "getTablePreferences" => {
                let stored = optional_setting(&self.connect()?, TABLE_PREFERENCES)?;
                let mut preferences = table_preferences(stored.as_ref().unwrap_or(&Value::Null));
                preferences["configured"] = json!(stored.is_some());
                Ok(preferences)
            }
            "setTablePreferences" => {
                let prefs = table_preferences(payload);
                self.set_setting(TABLE_PREFERENCES, &prefs)?;
                Ok(prefs)
            }
            "resetTablePreferences" => {
                self.connect()?
                    .execute("DELETE FROM settings WHERE key = ?", [TABLE_PREFERENCES])?;
                Ok(table_preferences(&Value::Null))
            }
            "getExportPreferences" => {
                let stored = optional_setting(&self.connect()?, EXPORT_PREFERENCES)?.unwrap_or_default();
                Ok(crate::formats::export_choices(&stored))
            }
            // What the payload leaves out stays as it was: another format says nothing of the
            // CSV columns.
            "setExportPreferences" => self.transaction(true, |db| {
                let mut stored = optional_setting(db, EXPORT_PREFERENCES)?.unwrap_or_default();
                if !stored.is_object() {
                    stored = json!({});
                }
                for key in ["format", "columns", "keyNotation"] {
                    if !payload[key].is_null() {
                        stored[key] = payload[key].clone();
                    }
                }
                let prefs = crate::formats::export_preferences(&stored);
                set_setting(db, EXPORT_PREFERENCES, &prefs)?;
                Ok(prefs)
            }),
            "getFilterRow" => Ok(filter_row(
                &optional_setting(&self.connect()?, FILTER_ROW)?.unwrap_or_default(),
            )),
            "setFilterRow" => {
                let row = filter_row(payload);
                self.set_setting(FILTER_ROW, &row)?;
                Ok(row)
            }
            "getScaleWords" => Ok(scale_words(
                &optional_setting(&self.connect()?, SCALE_WORDS)?.unwrap_or_default(),
            )),
            "setScaleWords" => {
                let words = checked_scale_words(payload)?;
                self.set_setting(SCALE_WORDS, &words)?;
                Ok(words)
            }
            "listTags" | "createTag" | "addTag" | "renameTag" | "deleteTag" | "setTrackTag" => {
                self.transaction(true, |db| edits::edit_tags(db, action, payload))
            }
            "commitFileMove" => self.transaction(true, |db| edits::commit_file_move(db, payload)),
            "reviewIncoming" => self.transaction(true, |db| edits::review_incoming(db, payload)),
            "undo" => self.transaction(true, |db| edits::undo(db, payload)),
            "createPlaylist" | "updatePlaylist" | "updateRegularPlaylist" | "deletePlaylist" => {
                self.transaction(true, |db| edits::edit_playlist(db, action, payload))
            }
            "updateTrackChanges" | "updateTrack" | "updateTracks" | "archiveTrack"
            | "archiveTracks" | "deleteTracks" | "relinkTrack" => {
                self.transaction(true, |db| edits::edit_tracks(db, action, payload))
            }
            _ => bail!("Unknown action: {action}"),
        }
    }
}

fn remove_energy(table: Table, item: &mut Value) -> bool {
    match table {
        Tracks => item
            .as_object_mut()
            .is_some_and(|fields| fields.remove("energy").is_some()),
        Playlists => {
            let Some(rules) = item.get_mut("smartRules").and_then(Value::as_array_mut) else {
                return false;
            };
            let before = rules.len();
            rules.retain(|rule| rule["field"] != "energy");
            if rules.len() == before {
                return false;
            }
            if rules.is_empty() {
                item["smartRules"] = Value::Null;
            }
            true
        }
        CustomVibes => false,
    }
}

fn migrate_energy(db: &Connection) -> Result<()> {
    if get_setting(db, ENERGY_REMOVED)? == Some(Value::Bool(true)) {
        return Ok(());
    }
    db.execute(
        "UPDATE tracks SET data = json_remove(data, '$.energy')
         WHERE json_type(data, '$.energy') IS NOT NULL",
        [],
    )?;
    for mut playlist in rows(db, Playlists)? {
        if remove_energy(Playlists, &mut playlist) {
            save(db, Playlists, &playlist)?;
        }
    }
    let mut query =
        db.prepare(r#"SELECT id, changes FROM history WHERE instr(changes, '"energy"') > 0"#)?;
    let entries = query
        .query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (entry_id, encoded) in entries {
        let Ok(mut changes) = serde_json::from_str::<Vec<[Value; 3]>>(&encoded) else {
            continue;
        };
        let mut changed = false;
        for [table, _, item] in &mut changes {
            if let Ok(table) = Table::parse(table) {
                changed |= remove_energy(table, item);
            }
        }
        if changed {
            db.execute(
                "UPDATE history SET changes = ? WHERE id = ?",
                params![serde_json::to_string(&changes)?, entry_id],
            )?;
        }
    }
    if let Some(mut prefs) = optional_setting(db, TABLE_PREFERENCES)? {
        let mut changed = prefs
            .get_mut("widths")
            .and_then(Value::as_object_mut)
            .is_some_and(|widths| widths.remove("energy").is_some());
        for field in ["order", "visible"] {
            if let Some(columns) = prefs.get_mut(field).and_then(Value::as_array_mut) {
                let before = columns.len();
                columns.retain(|column| column != "energy");
                changed |= before != columns.len();
            }
        }
        if changed {
            set_setting(db, TABLE_PREFERENCES, &prefs)?;
        }
    }
    set_setting(db, ENERGY_REMOVED, &Value::Bool(true))
}

fn rows(db: &Connection, table: Table) -> Result<Vec<Value>> {
    read_rows(
        db,
        &format!("SELECT data FROM {} ORDER BY rowid", table.name()),
        [],
    )
}

fn read_rows(db: &Connection, query: &str, params: impl rusqlite::Params) -> Result<Vec<Value>> {
    let mut statement = db.prepare(query)?;
    let mut result = Vec::new();
    let mut rows = statement.query(params)?;
    while let Some(row) = rows.next()? {
        let data: String = row.get(0)?;
        result.push(serde_json::from_str(&data)?);
    }
    Ok(result)
}

fn one(db: &Connection, table: Table, id: &str) -> Result<Option<Value>> {
    let row: Option<String> = db
        .prepare_cached(&format!("SELECT data FROM {} WHERE id = ?", table.name()))?
        .query_row([id], |row| row.get(0))
        .optional()?;
    row.map(|value| Ok(serde_json::from_str(&value)?))
        .transpose()
}

fn require(db: &Connection, table: Table, id: &str) -> Result<Value> {
    one(db, table, id)?.context(match table {
        Tracks => "Track no longer exists.",
        Playlists => "Playlist no longer exists.",
        CustomVibes => "That vibe no longer exists.",
    })
}

fn by_path(db: &Connection, path: &str) -> Result<Option<Value>> {
    let row: Option<String> = db
        .prepare_cached("SELECT data FROM tracks WHERE path = ?")?
        .query_row([path], |row| row.get(0))
        .optional()?;
    row.map(|value| Ok(serde_json::from_str(&value)?))
        .transpose()
}

fn save(db: &Connection, table: Table, item: &Value) -> Result<()> {
    let identifier = id(&item["id"])?;
    let data = serde_json::to_string(item)?;
    match table {
        Tracks => db
            .prepare_cached(
                "INSERT INTO tracks (id, path, data) VALUES (?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET path = excluded.path, data = excluded.data",
            )?
            .execute(params![
                identifier,
                item["path"].as_str().context("Invalid track path.")?,
                data
            ])?,
        Playlists | CustomVibes => db
            .prepare_cached(&format!(
                "INSERT INTO {} (id, data) VALUES (?, ?)
             ON CONFLICT(id) DO UPDATE SET data = excluded.data",
                table.name()
            ))?
            .execute(params![identifier, data])?,
    };
    Ok(())
}

fn record(
    db: &Connection,
    changes: &mut Vec<Value>,
    table: Table,
    old: Option<&Value>,
    new: Option<&Value>,
) -> Result<bool> {
    if matches!((old, new), (Some(old), Some(new)) if equal(old, new)) {
        return Ok(false);
    }
    let item = new.or(old).context("Missing edit data.")?;
    let identifier = id(&item["id"])?;
    changes.push(json!([table.name(), identifier, old]));
    if let Some(item) = new {
        save(db, table, item)?;
    } else {
        remove(db, table, identifier)?;
    }
    Ok(true)
}

fn remove(db: &Connection, table: Table, id: &str) -> Result<()> {
    db.execute(&format!("DELETE FROM {} WHERE id = ?", table.name()), [id])?;
    Ok(())
}

fn history(db: &Connection, changes: &[Value]) -> Result<()> {
    if !changes.is_empty() {
        history_step(db, changes)?;
    }
    Ok(())
}

thread_local! {
    /// The undo step this thread made last. An edit runs on one thread, so what it finds here
    /// is its own, whoever else writes at the same time.
    static MADE_STEP: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
}

/// Runs an edit and gives the undo step it made, or none when it changed nothing.
pub(crate) fn with_step<T>(edit: impl FnOnce() -> Result<T>) -> Result<(T, Option<i64>)> {
    MADE_STEP.set(None);
    let result = edit()?;
    Ok((result, MADE_STEP.take()))
}

/// A step to undo, also one whose changes are all elsewhere. Gives its number.
fn history_step(db: &Connection, changes: &[Value]) -> Result<i64> {
    db.execute(
        "INSERT INTO history (changes) VALUES (?)",
        [serde_json::to_string(changes)?],
    )?;
    let step = db.last_insert_rowid();
    MADE_STEP.set(Some(step));
    db.execute(
        "DELETE FROM history WHERE id <= (SELECT MAX(id) - 100 FROM history)",
        [],
    )?;
    Ok(step)
}

fn get_setting(db: &Connection, key: &str) -> Result<Option<Value>> {
    let encoded: Option<String> = db
        .query_row("SELECT value FROM settings WHERE key = ?", [key], |row| {
            row.get(0)
        })
        .optional()?;
    encoded
        .map(|value| Ok(serde_json::from_str(&value)?))
        .transpose()
}

/// One that has a default to fall back on, also when what is stored is broken. An error of the
/// database is still one.
fn optional_setting(db: &Connection, key: &str) -> Result<Option<Value>> {
    match get_setting(db, key) {
        Err(error) if error.is::<serde_json::Error>() => Ok(None),
        result => result,
    }
}

fn set_setting(db: &Connection, key: &str, value: &Value) -> Result<()> {
    db.execute(
        "INSERT INTO settings (key, value) VALUES (?, ?)
                ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, serde_json::to_string(value)?],
    )?;
    Ok(())
}

fn vocabulary(db: &Connection) -> Result<Vocabulary> {
    let mut vocab = Vocabulary::new();
    if let Some(Value::Array(stored)) = get_setting(db, TAG_VOCABULARY)? {
        for item in &stored {
            let tag = tag_name(item);
            if !tag.is_empty() {
                vocab.entry(fold(&tag)).or_insert(tag);
            }
        }
    }
    // Use SQLite's JSON reader to avoid decoding waveforms when gathering tags.
    let mut statement = db.prepare(
        "SELECT tags.value FROM tracks, json_each(tracks.data, '$.tags') AS tags
         WHERE tags.type = 'text' ORDER BY tracks.rowid, tags.key",
    )?;
    for row in statement.query_map([], |row| row.get::<_, String>(0))? {
        let tag = tag_name(&json!(row?));
        if !tag.is_empty() {
            vocab.entry(fold(&tag)).or_insert(tag);
        }
    }
    Ok(vocab)
}

fn save_vocabulary(db: &Connection, vocabulary: &Vocabulary) -> Result<Value> {
    let ordered = json!(vocabulary.values().collect::<Vec<_>>());
    set_setting(db, TAG_VOCABULARY, &ordered)?;
    Ok(ordered)
}

fn public_tracks(db: &Connection, track_id: Option<&str>) -> Result<Vec<Value>> {
    load_tracks(db, track_id, true)
}

fn load_tracks_by_id(db: &Connection, ids: &[&str]) -> Result<Vec<Value>> {
    let mut query =
        db.prepare("SELECT json_remove(data, '$.peaks', '$.waveform') FROM tracks WHERE id = ?")?;
    let mut tracks = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(track) = query
            .query_row([id], |row| row.get::<_, String>(0))
            .optional()?
        {
            tracks.push(serde_json::from_str(&track)?);
        }
    }
    Ok(tracks)
}

fn load_tracks(
    db: &Connection,
    track_id: Option<&str>,
    include_overview: bool,
) -> Result<Vec<Value>> {
    let columns = if include_overview {
        "tracks.data, waveform_details.version, NULL"
    } else {
        "json_remove(tracks.data, '$.peaks', '$.waveform'), waveform_details.version,
         COALESCE(json_array_length(tracks.data, '$.peaks'), 0) > 0"
    };
    let query = format!(
        "SELECT {columns} FROM tracks
        LEFT JOIN waveform_details ON waveform_details.track_id = tracks.id
        AND waveform_details.source_path = tracks.path AND waveform_details.version = ?1"
    );
    let query = if track_id.is_some() {
        format!("{query} WHERE tracks.id = ?2")
    } else {
        format!("{query} ORDER BY tracks.rowid")
    };
    let mut statement = db.prepare(&query)?;
    let mut rows = match track_id {
        Some(id) => statement.query(params![WAVEFORM_VERSION, id])?,
        None => statement.query([WAVEFORM_VERSION])?,
    };
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        let data: String = row.get(0)?;
        let version: Option<i64> = row.get(1)?;
        let mut track: Value = serde_json::from_str(&data)?;
        ensure!(track.is_object(), "Invalid track record.");
        let has_peaks = if include_overview {
            !empty(&track["peaks"])
        } else {
            let present: bool = row.get(2)?;
            track["hasPeaks"] = json!(present);
            present
        };
        if let Some(version) = version.filter(|_| has_peaks) {
            track["waveformVersion"] = json!(version);
        }
        result.push(track);
    }
    energy::publish(db, result)
}

fn track_overviews(db: &Connection, payload: &Value) -> Result<Value> {
    let ids = list(&payload["ids"], "Track IDs")?;
    ensure!(ids.len() <= 40, "Request at most 40 track overviews.");
    let mut query = db.prepare("SELECT json_extract(data, '$.peaks') FROM tracks WHERE id = ?")?;
    let mut result = serde_json::Map::new();
    for value in ids {
        let identifier = id(value)?;
        let peaks: Option<String> = query
            .query_row([identifier], |row| row.get(0))
            .optional()?
            .flatten();
        if let Some(peaks) = peaks {
            result.insert(identifier.to_owned(), serde_json::from_str(&peaks)?);
        }
    }
    Ok(Value::Object(result))
}

/// Columns in the table's row waveforms.
const BAND_COLUMNS: usize = 320;

/// Per track, `BAND_COLUMNS` groups of `[peak, low, mid, high]` bytes, base64 encoded.
/// Tracks without a stored detail waveform fall back to their peaks as a single band.
fn track_bands(db: &Connection, payload: &Value) -> Result<Value> {
    let ids = list(&payload["ids"], "Track IDs")?;
    ensure!(ids.len() <= 40, "Request at most 40 track waveforms.");
    let mut query = db.prepare(
        "SELECT json_extract(tracks.data, '$.peaks'), waveform_details.samples FROM tracks
         LEFT JOIN waveform_details ON waveform_details.track_id = tracks.id
         AND waveform_details.source_path = tracks.path AND waveform_details.version = ?2
         WHERE tracks.id = ?1",
    )?;
    let mut result = serde_json::Map::new();
    for value in ids {
        let identifier = id(value)?;
        let Some((peaks, samples)) = query
            .query_row(params![identifier, WAVEFORM_VERSION], |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<Vec<u8>>>(1)?,
                ))
            })
            .optional()?
        else {
            continue;
        };
        let level = |byte: u8| f32::from(byte) / 255.0;
        let columns = if let Some(samples) = samples.filter(|samples| samples.len() >= 4) {
            crate::envelope::envelope(samples.len() / 4, BAND_COLUMNS, |index| {
                std::array::from_fn(|band| level(samples[index * 4 + band]))
            })
        } else {
            let peaks: Vec<f32> = peaks
                .and_then(|peaks| serde_json::from_str(&peaks).ok())
                .unwrap_or_default();
            crate::envelope::envelope(peaks.len(), BAND_COLUMNS, |index| {
                [peaks[index], peaks[index], 0.0, 0.0]
            })
        };
        if columns.is_empty() {
            continue;
        }
        let bytes: Vec<u8> = columns
            .iter()
            .flatten()
            .map(|level| (level * 255.0).round() as u8)
            .collect();
        result.insert(identifier.to_owned(), json!(STANDARD.encode(bytes)));
    }
    Ok(Value::Object(result))
}

/// Grows with every edit that can be undone, so a caller can tell that there was one.
fn undo_step(db: &Connection) -> Result<i64> {
    Ok(db.query_row("SELECT COALESCE(MAX(id), 0) FROM history", [], |row| row.get(0))?)
}

fn state(db: &Connection, include_overview: bool) -> Result<Value> {
    let tracks = load_tracks(db, None, include_overview)?;
    let mut playlists = rows(db, Playlists)?;
    populate_playlist_members(&tracks, &mut playlists);
    let can_undo: bool =
        db.query_row("SELECT EXISTS(SELECT 1 FROM history)", [], |row| row.get(0))?;
    Ok(Value::Object(Object::from_iter([
        ("tracks".into(), Value::Array(tracks)),
        ("playlists".into(), Value::Array(playlists)),
        ("canUndo".into(), Value::Bool(can_undo)),
        ("undoStep".into(), json!(undo_step(db)?)),
    ])))
}

fn resolve_playlist_members(db: &Connection, playlists: &mut [Value]) -> Result<()> {
    if !playlists
        .iter()
        .any(|playlist| playlist["smartRules"].is_array())
    {
        return Ok(());
    }
    let mut all = rows(db, Playlists)?;
    let needs_overview = all
        .iter()
        .filter_map(|playlist| playlist["smartRules"].as_array())
        .flatten()
        .any(|rule| {
            matches!(
                rule["field"].as_str(),
                Some("peaks" | "waveform" | "waveformVersion")
            )
        });
    let tracks = load_tracks(db, None, needs_overview)?;
    populate_playlist_members(&tracks, &mut all);
    let by_id: HashMap<_, _> = all
        .into_iter()
        .filter_map(|playlist| Some((playlist["id"].as_str()?.to_owned(), playlist)))
        .collect();
    for playlist in playlists {
        if let Some(resolved) = by_id.get(playlist["id"].as_str().unwrap_or_default()) {
            playlist["trackIds"] = resolved["trackIds"].clone();
        }
    }
    Ok(())
}

fn populate_playlist_members(tracks: &[Value], playlists: &mut [Value]) {
    if !playlists
        .iter()
        .any(|playlist| playlist["smartRules"].is_array())
    {
        return;
    }
    let mut resolved = HashMap::new();
    {
        let by_id: HashMap<_, _> = playlists
            .iter()
            .filter_map(|playlist| Some((playlist["id"].as_str()?, playlist)))
            .collect();
        let tracks_by_id = tracks
            .iter()
            .filter_map(|track| Some((track["id"].as_str()?, track)))
            .collect();
        for (&identifier, playlist) in &by_id {
            if playlist["smartRules"].is_array() {
                resolve_smart_members(
                    identifier,
                    tracks,
                    &tracks_by_id,
                    &by_id,
                    &mut resolved,
                    &mut HashSet::new(),
                );
            }
        }
    }
    for playlist in playlists {
        if let Some(members) = resolved.remove(playlist["id"].as_str().unwrap_or_default()) {
            playlist["trackIds"] = json!(members);
        }
    }
}

fn resolve_smart_members<'a>(
    identifier: &'a str,
    tracks: &[Value],
    tracks_by_id: &HashMap<&str, &Value>,
    playlists: &HashMap<&'a str, &'a Value>,
    resolved: &mut HashMap<String, Vec<String>>,
    visiting: &mut HashSet<&'a str>,
) {
    if resolved.contains_key(identifier) {
        return;
    }
    let Some(playlist) = playlists.get(identifier) else {
        return;
    };
    let Some(rules) = playlist["smartRules"].as_array() else {
        return;
    };
    if visiting.len() >= 64 || !visiting.insert(identifier) {
        return;
    }
    let scope = rules
        .iter()
        .find(|rule| rule["field"] == "collection")
        .and_then(|rule| rule["value"].as_str())
        .unwrap_or("tracks");
    let source = scope.strip_prefix("playlist:");
    if let Some(source) = source {
        resolve_smart_members(source, tracks, tracks_by_id, playlists, resolved, visiting);
    }
    let candidates: Vec<_> = if let Some(source) = source {
        let saved = playlists
            .get(source)
            .filter(|playlist| playlist["smartRules"].is_null());
        let source_members = saved.and_then(|playlist| playlist["trackIds"].as_array());
        if let Some(source_members) = source_members {
            source_members
                .iter()
                .filter_map(|id| tracks_by_id.get(id.as_str()?).copied())
                .collect()
        } else {
            resolved
                .get(source)
                .into_iter()
                .flatten()
                .filter_map(|id| tracks_by_id.get(id.as_str()).copied())
                .collect()
        }
    } else {
        tracks
            .iter()
            .filter(|track| {
                let archived = truthy(&track["archived"]);
                match scope {
                    "tracks" => !archived,
                    "archive" => archived,
                    "incoming" => !archived && truthy(&track["incoming"]),
                    "missing" => !archived && truthy(&track["missing"]),
                    _ => false,
                }
            })
            .collect()
    };
    let members = candidates
        .into_iter()
        .filter(|track| {
            let mut filters = rules
                .iter()
                .filter(|rule| rule["field"] != "collection")
                .peekable();
            if playlist["match"] == "any" && filters.peek().is_some() {
                filters.any(|rule| matches_rule(track, rule))
            } else {
                filters.all(|rule| matches_rule(track, rule))
            }
        })
        .filter_map(|track| track["id"].as_str().map(str::to_owned))
        .collect();
    visiting.remove(identifier);
    resolved.insert(identifier.to_owned(), members);
}

fn file_hash(path: &str, size: u64, bytes: u64) -> Option<[u8; 32]> {
    use sha2::{Digest, Sha256};
    use std::io::Read;

    let file = File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() != size {
        return None;
    }
    let stamp = open_signature(&file)?;
    let mut hasher = Sha256::new();
    let mut reader = file.take(bytes);
    if std::io::copy(&mut reader, &mut hasher).ok()? != bytes
        || open_signature(reader.get_ref())? != stamp
    {
        return None;
    }
    Some(hasher.finalize().into())
}

// Preserve first-seen group order. Confirm any prefix matches with a full hash.
fn duplicate_groups(tracks: &[Value], audio: bool) -> Vec<Value> {
    const SAMPLE_BYTES: u64 = 64 * 1024;
    let mut fields = HashMap::<_, Vec<_>>::new();
    let mut sizes = HashMap::<_, Vec<_>>::new();
    for (index, track) in tracks.iter().enumerate() {
        if truthy(&track["archived"]) {
            continue;
        }
        let (artist, title) = (fold(&text(&track["artist"])), fold(&text(&track["title"])));
        if !artist.is_empty() && !title.is_empty() {
            fields.entry((artist, title)).or_default().push(index);
        }
        if let Some(path) = track["path"].as_str()
            && is_local(Path::new(path))
            && let Ok(info) = fs::metadata(path)
            && info.is_file()
            && info.len() > 0
        {
            sizes.entry(info.len()).or_default().push(index);
        }
    }
    let hash_groups = |indices: Vec<usize>, size, bytes| {
        let mut hashes = HashMap::<_, Vec<_>>::new();
        for index in indices {
            if let Some(path) = tracks[index]["path"].as_str()
                && let Some(hash) = file_hash(path, size, bytes)
            {
                hashes.entry(hash).or_default().push(index);
            }
        }
        hashes.into_values().filter(|bucket| bucket.len() > 1)
    };
    let buckets: Vec<_> = sizes
        .into_iter()
        .filter(|(_, bucket)| bucket.len() > 1)
        .collect();
    let mut exact: Vec<_> = buckets
        .into_par_iter()
        .flat_map_iter(|(size, bucket)| {
            let prefixes = hash_groups(bucket, size, size.min(SAMPLE_BYTES));
            if size <= SAMPLE_BYTES {
                return prefixes.collect::<Vec<_>>();
            }
            prefixes
                .flat_map(|candidates| hash_groups(candidates, size, size))
                .collect()
        })
        .collect();
    exact.sort_unstable_by_key(|group| group[0]);
    let exact_sets: HashSet<_> = exact.iter().collect();
    let mut approximate: Vec<_> = fields
        .into_values()
        .filter(|group| group.len() > 1 && !exact_sets.contains(group))
        .collect();
    approximate.sort_unstable_by_key(|group| group[0]);
    let mut audio_groups = if audio {
        crate::duplicates::fingerprint_groups(tracks)
    } else {
        Vec::new()
    };
    audio_groups.retain(|group| !exact_sets.contains(group));
    let audio_sets: HashSet<_> = audio_groups.iter().collect();
    approximate.retain(|group| !audio_sets.contains(group));
    let groups = |bucket: &Vec<usize>, reason, method| {
        json!({"reason": reason, "method": method,
        "tracks": bucket.iter().map(|&i| &tracks[i]).collect::<Vec<_>>()})
    };
    exact
        .iter()
        .map(|bucket| groups(bucket, "Identical file", "file"))
        .chain(
            audio_groups
                .iter()
                .map(|bucket| groups(bucket, "Matching audio signature", "audio")),
        )
        .chain(
            approximate
                .iter()
                .map(|bucket| groups(bucket, "Same artist and title", "tags")),
        )
        .collect()
}

#[cfg(test)]
mod band_tests {
    use super::*;

    #[test]
    fn row_bands_prefer_the_detail_waveform_and_fall_back_to_peaks() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let library = Library::open(&temp.path().join("library.sqlite"))?;
        let db = library.connect()?;
        for (id, path, data) in [
            ("detailed", "/a.wav", r#"{"peaks":[0.1]}"#),
            ("peaks", "/b.wav", r#"{"peaks":[0.25,0.5]}"#),
            ("moved", "/c.wav", r#"{"peaks":[1.0]}"#),
            ("empty", "/d.wav", "{}"),
        ] {
            db.execute("INSERT INTO tracks VALUES (?, ?, ?)", params![id, path, data])?;
        }
        for (id, source) in [("detailed", "/a.wav"), ("moved", "/elsewhere.wav")] {
            db.execute(
                "INSERT INTO waveform_details VALUES (?, ?, ?, 1.0, 100, ?)",
                params![id, source, WAVEFORM_VERSION, vec![200_u8, 100, 50, 0]],
            )?;
        }
        let ids = json!({"ids": ["detailed", "peaks", "moved", "empty", "unknown"]});
        let bands = library.dispatch("getTrackBands", &ids)?;
        let read = |id: &str| STANDARD.decode(bands[id].as_str().unwrap()).unwrap();
        assert_eq!(read("detailed"), [255, 128, 64, 0].repeat(BAND_COLUMNS));
        let peaks = read("peaks");
        assert_eq!(peaks.len(), BAND_COLUMNS * 4);
        assert_eq!(peaks[..4], [128, 128, 0, 0]);
        assert_eq!(peaks[peaks.len() - 4..], [255, 255, 0, 0]);
        // A waveform of another file is not this track's.
        assert_eq!(read("moved")[..4], [255, 255, 0, 0]);
        assert!(bands.get("empty").is_none() && bands.get("unknown").is_none());
        assert!(
            library
                .dispatch("getTrackBands", &json!({"ids": vec!["a"; 41]}))
                .is_err()
        );
        Ok(())
    }
}
