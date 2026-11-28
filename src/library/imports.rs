use super::*;
use std::collections::BTreeSet;

type WatchSignatures = HashMap<String, FileSignature>;

impl Library {
    pub fn watch_paths(&self) -> Result<(HashSet<String>, WatchSignatures)> {
        self.transaction(false, |db| {
            let known = known_paths(db)?;
            let mut statement = db.prepare("SELECT path, signature FROM watch_ingested")?;
            let mut rows = statement.query([])?;
            let mut ingested = HashMap::new();
            while let Some(row) = rows.next()? {
                let encoded: String = row.get(1)?;
                ingested.insert(row.get(0)?, serde_json::from_str(&encoded)?);
            }
            Ok((known, ingested))
        })
    }

    pub fn import_watched(
        &self,
        signatures: &[(String, FileSignature)],
        config: &Value,
    ) -> Result<Value> {
        let paths = signatures.iter().map(|(path, _)| path).collect::<Vec<_>>();
        let stable = signatures.iter().cloned().collect();
        self.import_files(
            &json!({"paths": paths, "incoming": true}),
            Some((&stable, config)),
        )
    }

    pub(super) fn import_files(
        &self,
        payload: &Value,
        watch: Option<(&WatchSignatures, &Value)>,
    ) -> Result<Value> {
        let (sources, mut skipped, errors) = file_sources(list(&payload["paths"], "Paths")?);
        let unchanged = |path: &str| {
            watch.is_none_or(|(signatures, _)| {
                signatures
                    .get(path)
                    .is_some_and(|signature| file_signature(path).as_ref() == Some(signature))
            })
        };
        let candidates = self.transaction(false, |db| {
            let mut candidates = Vec::new();
            let mut exists = db.prepare("SELECT EXISTS(SELECT 1 FROM tracks WHERE path = ?)")?;
            for source in &sources {
                if !exists.query_row([source], |row| row.get::<_, bool>(0))? && unchanged(source) {
                    candidates.push(source);
                }
            }
            Ok(candidates)
        })?;
        skipped += sources.len() - candidates.len();

        // Probe files before taking the writer lock. Indexed parallel collection
        // preserves the catalog ordering after concurrent metadata reads.
        let pending = candidates
            .into_par_iter()
            .map(|source| {
                let mut metadata = crate::audio::metadata(Path::new(source));
                metadata["incoming"] = json!(truthy(&payload["incoming"]));
                (source, metadata)
            })
            .collect::<Vec<_>>();

        self.transaction(true, |db| {
            if let Some((_, config)) = watch
                && get_setting(db, "watchFolder")?.as_ref() != Some(config)
            {
                return Ok(json!({"imported": 0, "skipped": sources.len(), "tracks": [], "errors": errors}));
            }
            let mut imported = Vec::with_capacity(pending.len());
            let mut changes = Vec::with_capacity(pending.len());
            let mut vocab = if pending.iter().any(|(_, metadata)| metadata.get("tags").is_some()) {
                vocabulary(db)?
            } else {
                Vocabulary::new()
            };
            let initial_size = vocab.len();
            let mut exists = db.prepare("SELECT EXISTS(SELECT 1 FROM tracks WHERE path = ?)")?;
            let mut ingest = db.prepare("INSERT INTO watch_ingested (path, signature) VALUES (?, ?)
                ON CONFLICT(path) DO UPDATE SET signature = excluded.signature")?;
            for (source, metadata) in &pending {
                if !unchanged(source) || exists.query_row([source], |row| row.get::<_, bool>(0))? {
                    skipped += 1;
                    continue;
                }
                let track = new_track(source, metadata, &mut vocab)?;
                record(db, &mut changes, Tracks, None, Some(&track))?;
                if let Some((signatures, _)) = watch {
                    ingest.execute(params![source, serde_json::to_string(&signatures[*source])?])?;
                }
                imported.push(public_track(track));
            }
            if vocab.len() != initial_size {
                save_vocabulary(db, &vocab)?;
            }
            history(db, &changes)?;
            Ok(json!({"imported": imported.len(), "skipped": skipped, "tracks": imported, "errors": errors}))
        })
    }

    pub(super) fn import_library(&self, payload: &Value) -> Result<Value> {
        let imported_tracks = optional_list(payload.get("tracks"), "Tracks")?;
        let playlists = optional_list(payload.get("playlists"), "Playlists")?;
        let tracks = imported_tracks
            .iter()
            .map(|item| Ok((catalog_path(&item["path"])?, item)))
            .collect::<Result<Vec<_>>>()?;
        self.transaction(true, |db| {
            let mut changes = Vec::new();
            let mut vocab = if tracks.iter().any(|(_, item)| item.get("tags").is_some()) {
                vocabulary(db)?
            } else {
                Vocabulary::new()
            };
            let initial_size = vocab.len();
            let (mut inserted, mut updated) = (0, 0);
            let mut track_ids = HashMap::new();
            for (path, values) in tracks {
                let old = by_path(db, &path)?;
                let track = if let Some(old) = &old {
                    merge(old, track_changes(values, &mut vocab)?)
                } else {
                    new_track(&path, values, &mut vocab)?
                };
                let recorded = record(db, &mut changes, Tracks, old.as_ref(), Some(&track))?;
                inserted += usize::from(old.is_none());
                updated += usize::from(old.is_some() && recorded);
                if !values["id"].is_null() {
                    track_ids.insert(text(&values["id"]), id(&track["id"])?.to_owned());
                }
            }
            if vocab.len() != initial_size {
                save_vocabulary(db, &vocab)?;
            }
            let (playlist_count, warnings) = import_playlists(db, playlists, &track_ids, &mut changes)?;
            history(db, &changes)?;
            Ok(json!({"imported": inserted, "updated": updated, "playlists": playlist_count, "warnings": warnings}))
        })
    }
}

fn known_paths(db: &Connection) -> Result<HashSet<String>> {
    let mut statement = db.prepare("SELECT path FROM tracks")?;
    let rows = statement.query_map([], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn file_sources(inputs: &[Value]) -> (BTreeSet<String>, usize, Vec<Value>) {
    let mut seen = BTreeSet::new();
    let mut skipped = 0;
    let mut errors = Vec::new();
    let mut add = |file: &Path| -> Result<()> {
        let normalized = file.canonicalize()?;
        if !seen.insert(path_string(&normalized)?) {
            skipped += 1;
        }
        Ok(())
    };
    for input in inputs {
        let file = match path(input) {
            Ok(file) => file,
            Err(error) => {
                errors.push(json!({"path": text(input), "error": error.to_string()}));
                continue;
            }
        };
        if file.is_dir() {
            for entry in walkdir::WalkDir::new(&file).min_depth(1) {
                match entry {
                    Ok(entry) if is_audio(entry.path()) && entry.path().is_file() => {
                        if let Err(error) = add(entry.path()) {
                            errors.push(json!({"path": entry.path(), "error": error.to_string()}));
                        }
                    }
                    Ok(_) => {}
                    Err(error) => errors.push(
                        json!({"path": error.path().unwrap_or(&file), "error": error.to_string()}),
                    ),
                }
            }
        } else if file.is_file() {
            if !is_audio(&file) {
                errors.push(json!({"path": file, "error": "Unsupported audio extension."}));
            } else if let Err(error) = add(&file) {
                errors.push(json!({"path": file, "error": error.to_string()}));
            }
        } else {
            errors.push(json!({"path": text(input), "error": "File or folder is missing."}));
        }
    }
    (seen, skipped, errors)
}

fn import_playlists(
    db: &Connection,
    playlists: &[Value],
    track_ids: &HashMap<String, String>,
    changes: &mut Vec<Value>,
) -> Result<(usize, Vec<String>)> {
    let mut remaining: Vec<_> = playlists.iter().collect();
    let mut imported = HashMap::<String, Value>::new();
    let mut warnings = Vec::new();
    let mut count = 0;
    let mut ignore_parents = false;
    while !remaining.is_empty() {
        let pending = remaining.len();
        let mut next = Vec::new();
        for values in remaining {
            ensure!(values.is_object(), "Playlist changes must be an object.");
            let reference = &values["parentId"];
            let parent = if ignore_parents || reference.is_null() {
                Value::Null
            } else if let Some(parent) = imported.get(&text(reference)) {
                parent.clone()
            } else {
                next.push(values);
                continue;
            };
            let mut members: Vec<_> = optional_list(values.get("trackIds"), "Track IDs")?
                .iter()
                .filter_map(|value| track_ids.get(&text(value)))
                .cloned()
                .collect();
            for path in optional_list(values.get("paths"), "Paths")? {
                if let Some(track) = by_path(db, &catalog_path(path)?)? {
                    members.push(id(&track["id"])?.to_owned());
                } else {
                    warnings.push(format!(
                        "Playlist reference is missing from the catalog: {}",
                        text(path)
                    ));
                }
            }
            let mut entry = values.clone();
            entry["trackIds"] = json!(members);
            entry["parentId"] = parent;
            let item = edits::playlist(db, &entry, None)?;
            record(db, changes, Playlists, None, Some(&item))?;
            if !values["id"].is_null() {
                imported.insert(text(&values["id"]), item["id"].clone());
            }
            count += 1;
        }
        if next.len() == pending {
            warnings.push(
                "Some playlist folders have missing or circular parent references.".to_owned(),
            );
            ignore_parents = true;
        }
        remaining = next;
    }
    Ok((count, warnings))
}
