use super::*;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use unicode_normalization::UnicodeNormalization;

type WatchSignatures = HashMap<String, FileSignature>;

#[derive(Deserialize)]
struct TrackTags {
    filename: String,
    #[serde(default)]
    tags: Vec<String>,
    rating: Option<serde_json::Number>,
}

impl Library {
    pub fn watch_paths(&self) -> Result<(HashSet<String>, WatchSignatures)> {
        self.watch_paths_between("", None)
    }

    pub(crate) fn watch_paths_in(&self, root: &Path) -> Result<(HashSet<String>, WatchSignatures)> {
        let mut lower = path_string(root)?;
        let separator = std::path::MAIN_SEPARATOR;
        if !lower.ends_with(separator) {
            lower.push(separator);
        }
        // Under SQLite's binary collation, incrementing the trailing separator
        // gives an exclusive upper bound for paths with this folder prefix.
        let upper = format!(
            "{}{}",
            &lower[..lower.len() - 1],
            char::from(separator as u8 + 1)
        );
        self.watch_paths_between(&lower, Some(&upper))
    }

    fn watch_paths_between(
        &self,
        lower: &str,
        upper: Option<&str>,
    ) -> Result<(HashSet<String>, WatchSignatures)> {
        self.transaction(false, |db| {
            let (tracks, watched) = if upper.is_some() {
                (
                    "SELECT path FROM tracks WHERE path >= ?1 AND path < ?2",
                    "SELECT path, signature FROM watch_ingested WHERE path >= ?1 AND path < ?2",
                )
            } else {
                (
                    "SELECT path FROM tracks",
                    "SELECT path, signature FROM watch_ingested",
                )
            };
            let bounds = [lower, upper.unwrap_or_default()];
            let bounds = if upper.is_some() { &bounds[..] } else { &[] };
            let mut statement = db.prepare(tracks)?;
            let known = statement
                .query_map(rusqlite::params_from_iter(bounds), |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let mut statement = db.prepare(watched)?;
            let mut rows = statement.query(rusqlite::params_from_iter(bounds))?;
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
        let (sources, mut skipped_files, errors) = file_sources(list(&payload["paths"], "Paths")?);
        let playlist_id = if payload["playlistId"].is_null() {
            None
        } else {
            Some(id(&payload["playlistId"])?)
        };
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
            let playlist = playlist_id.map(|identifier| {
                one(db, Playlists, identifier)?
                    .filter(|playlist| playlist["isFolder"] != true && !playlist["smartRules"].is_array())
                    .context("Choose an existing manual playlist.")
            }).transpose()?;
            let mut imported = Vec::with_capacity(pending.len());
            let mut changes = Vec::with_capacity(pending.len());
            let mut vocab = if pending.iter().any(|(_, metadata)| metadata.get("tags").is_some()) {
                vocabulary(db)?
            } else {
                Vocabulary::new()
            };
            let initial_size = vocab.len();
            let mut existing = db.prepare("SELECT id, json_type(data, '$.archived') IS 'true' FROM tracks WHERE path = ?")?;
            let mut ingest = db.prepare("INSERT INTO watch_ingested (path, signature) VALUES (?, ?)
                ON CONFLICT(path) DO UPDATE SET signature = excluded.signature")?;
            let pending: HashMap<_, _> = pending.into_iter().collect();
            let mut playlist_tracks = playlist.as_ref()
                .and_then(|playlist| playlist["trackIds"].as_array())
                .cloned()
                .unwrap_or_default();
            let original_count = playlist_tracks.len();
            let mut playlist_members: HashSet<_> = playlist_tracks.iter().map(|id| text(id).to_owned()).collect();
            for source in &sources {
                if !unchanged(source) {
                    skipped_files.push(json!({"path": source, "reason": "File changed before import."}));
                    continue;
                }
                if let Some((id, archived)) = existing.query_row([source], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
                }).optional()? {
                    if playlist.is_some() && !archived && playlist_members.insert(id.clone()) {
                        playlist_tracks.push(json!(id));
                    } else {
                        let reason = if archived { "Track is archived." } else if playlist.is_some() {
                            "Already in this playlist."
                        } else { "Already in the library." };
                        skipped_files.push(json!({"path": source, "reason": reason}));
                    }
                    continue;
                }
                let Some(metadata) = pending.get(source) else {
                    skipped_files.push(json!({"path": source, "reason": "Library changed during import. Try the file again."}));
                    continue;
                };
                let track = new_track(source, metadata, &mut vocab)?;
                record(db, &mut changes, Tracks, None, Some(&track))?;
                if playlist.is_some() && playlist_members.insert(text(&track["id"]).to_owned()) {
                    playlist_tracks.push(track["id"].clone());
                }
                if let Some((signatures, _)) = watch {
                    ingest.execute(params![source, serde_json::to_string(&signatures[source])?])?;
                }
                imported.push(public_track(track));
            }
            if vocab.len() != initial_size {
                save_vocabulary(db, &vocab)?;
            }
            let playlist_added = playlist_tracks.len() - original_count;
            if let Some(playlist) = playlist.filter(|_| playlist_added > 0) {
                let mut updated = playlist.clone();
                updated["trackIds"] = json!(playlist_tracks);
                record(db, &mut changes, Playlists, Some(&playlist), Some(&updated))?;
            }
            history(db, &changes)?;
            Ok(json!({"imported": imported.len(), "skipped": skipped_files.len(), "tracks": imported,
                "errors": errors, "skippedFiles": skipped_files, "playlistAdded": playlist_added}))
        })
    }

    pub(super) fn import_library(&self, payload: &Value) -> Result<Value> {
        let imported_tracks = optional_list(payload.get("tracks"), "Tracks")?;
        let playlists = optional_list(payload.get("playlists"), "Playlists")?;
        let import_source = payload["importSource"]
            .as_str()
            .filter(|source| !source.is_empty());
        let preview = import_source.is_some() && payload["preview"] == true;
        let preserve_conflicts = import_source.is_some() && payload["overwriteConflicts"] != true;
        let tracks = imported_tracks
            .iter()
            .map(|item| Ok((catalog_path(&item["path"])?, item)))
            .collect::<Result<Vec<_>>>()?;
        self.transaction(true, |db| {
            // Resolve and validate the same rows as a real import. Undo
            // every catalog change before committing a preview.
            if preview {
                db.execute_batch("SAVEPOINT preview_import")?;
            }
            let mut changes = Vec::new();
            let mut vocab = if tracks.iter().any(|(_, item)| item.get("tags").is_some()) {
                vocabulary(db)?
            } else {
                Vocabulary::new()
            };
            let initial_size = vocab.len();
            let (mut inserted, mut updated) = (0, 0);
            let mut track_ids = HashMap::new();
            let mut conflict_count = 0;
            let mut conflicts = Vec::new();
            for (path, values) in tracks {
                let old = by_path(db, &path)?;
                let mut track = if let Some(old) = &old {
                    let (updates, fields) = if import_source.is_some() {
                        interchange_track_changes(old, values, &mut vocab, preserve_conflicts)?
                    } else {
                        (track_changes(values, &mut vocab)?, Vec::new())
                    };
                    if !fields.is_empty() {
                        conflict_count += 1;
                        if conflicts.len() < 25 {
                            conflicts.push(json!({"path": path, "fields": fields}));
                        }
                    }
                    merge(old, updates)
                } else {
                    new_track(&path, values, &mut vocab)?
                };
                // A reference needs an estimate, which files do not carry.
                if old.as_ref().is_none_or(|old| old["energyReference"] != true)
                    && let Some(track) = track.as_object_mut()
                {
                    track.remove("energyReference");
                }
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
            let playlists =
                import_playlists(db, playlists, &track_ids, import_source, &mut changes)?;
            if preview {
                db.execute_batch("ROLLBACK TO preview_import; RELEASE preview_import")?;
            } else {
                history(db, &changes)?;
            }
            Ok(
                json!({"imported": inserted, "updated": updated, "playlists": playlists.added,
                "playlistsUpdated": playlists.updated, "warnings": playlists.warnings,
                "conflictCount": conflict_count, "conflicts": conflicts}),
            )
        })
    }

    pub(super) fn import_tags_json(&self, payload: &Value, preview: bool) -> Result<Value> {
        let source = path(&payload["path"])?;
        let data = fs::read_to_string(&source)
            .with_context(|| format!("Could not read {}", source.display()))?;
        let entries: Vec<TrackTags> = serde_json::from_str(data.trim_start_matches('\u{feff}'))
            .context("The JSON must be a list of objects with a filename, optional tags, and an optional 1–5 star rating.")?;
        let count = entries.len();
        let mut by_filename = BTreeMap::new();
        for (index, item) in entries.into_iter().enumerate() {
            ensure!(
                !item.filename.trim().is_empty()
                    && !item.filename.contains(['/', '\\', '\0'])
                    && !matches!(item.filename.as_str(), "." | ".."),
                "Entry {} must use a filename without a folder path.",
                index + 1
            );
            if let Some(rating) = &item.rating {
                ensure!(
                    rating
                        .as_f64()
                        .is_some_and(|value| (1.0..=5.0).contains(&value) && value.fract() == 0.0),
                    "Entry {} must use a whole-star rating from 1 to 5.",
                    index + 1
                );
            }
            let merged = by_filename
                .entry(filename_key(&item.filename))
                .or_insert_with(|| TrackTags {
                    filename: item.filename,
                    tags: Vec::new(),
                    rating: None,
                });
            merged.tags.extend(item.tags);
            if item.rating.is_some() {
                merged.rating = item.rating;
            }
        }

        self.transaction(true, |db| {
            if preview {
                db.execute_batch("SAVEPOINT preview_tags_json")?;
            }
            let mut candidates = HashMap::new();
            let mut query = db.prepare("SELECT id, path FROM tracks")?;
            let mut tracks = query.query([])?;
            while let Some(row) = tracks.next()? {
                let path: String = row.get(1)?;
                let filename = path.rsplit(['/', '\\']).next().unwrap_or_default();
                let key = filename_key(filename);
                if by_filename.contains_key(&key) {
                    candidates
                        .entry(key)
                        .and_modify(|candidate| *candidate = None)
                        .or_insert(Some(row.get::<_, String>(0)?));
                }
            }
            let mut matched = 0;
            let mut rating_matched = 0;
            let mut rating_updated = 0;
            let mut unmatched = Vec::new();
            let mut ambiguous = Vec::new();
            let mut changes = Vec::new();
            let mut reviewed = Vec::new();
            let mut vocab = vocabulary(db)?;
            let initial_size = vocab.len();
            for (key, imported) in by_filename {
                let track_id = match candidates.get(&key) {
                    Some(Some(id)) => id,
                    Some(None) => {
                        ambiguous.push(imported.filename);
                        continue;
                    }
                    None => {
                        unmatched.push(imported.filename);
                        continue;
                    }
                };
                matched += 1;
                if imported.tags.is_empty() && imported.rating.is_none() {
                    continue;
                }
                let old = require(db, Tracks, track_id)?;
                let mut updated = old.clone();
                if !imported.tags.is_empty() {
                    let mut combined = old["tags"].as_array().cloned().unwrap_or_default();
                    combined.extend(imported.tags.into_iter().map(Value::String));
                    updated["tags"] = json!(tags(&Value::Array(combined), &mut vocab)?);
                }
                if let Some(rating) = imported.rating {
                    rating_matched += 1;
                    let rating = Value::Number(rating);
                    if !equal(&old["rating"], &rating) {
                        updated["rating"] = rating;
                        rating_updated += 1;
                    }
                }
                if record(db, &mut changes, Tracks, Some(&old), Some(&updated))? {
                    reviewed.push(json!([
                        track_id,
                        old["tags"],
                        old["rating"],
                        updated["tags"],
                        updated["rating"]
                    ]));
                }
            }
            if vocab.len() != initial_size {
                save_vocabulary(db, &vocab)?;
            }
            let mut report = json!({
                "entries": count, "matched": matched, "updated": changes.len(),
                "ratingMatched": rating_matched, "ratingUpdated": rating_updated,
                "unmatched": unmatched, "ambiguous": ambiguous,
            });
            let token = import_digest(json!([report, data, reviewed]));
            if preview {
                db.execute_batch("ROLLBACK TO preview_tags_json; RELEASE preview_tags_json")?;
                report["previewToken"] = json!(token);
            } else {
                ensure!(
                    payload
                        .get("previewToken")
                        .is_none_or(|value| value == &token),
                    "The file or matched tracks changed. Preview the import again."
                );
                history(db, &changes)?;
            }
            Ok(report)
        })
    }
}

fn interchange_track_changes(
    old: &Value,
    incoming: &Value,
    vocabulary: &mut Vocabulary,
    preserve_conflicts: bool,
) -> Result<(Object, Vec<String>)> {
    let mut changes =
        if preserve_conflicts && !empty(&old["tags"]) && incoming.get("tags").is_some() {
            // Validate conflicting tags without adding them to the global vocabulary.
            let mut metadata = incoming.clone();
            let source_tags = metadata["tags"].take();
            let mut changes = track_changes(&metadata, vocabulary)?;
            let mut existing_tags = Vocabulary::new();
            tags(&old["tags"], &mut existing_tags)?;
            changes.insert(
                "tags".into(),
                json!(tags(&source_tags, &mut existing_tags)?),
            );
            changes
        } else {
            track_changes(incoming, vocabulary)?
        };
    changes.retain(|_, value| !empty(value));
    let mut conflicts = Vec::new();
    changes.retain(|field, value| {
        // Another spelling of the same key, as a CSV export writes it, is no conflict.
        if preserve_conflicts
            && field == "key"
            && crate::tools::same_key(&text(&old[field]), &text(value))
        {
            return false;
        }
        if empty(&old[field]) || equal(&old[field], value) {
            return true;
        }
        conflicts.push(field.clone());
        !preserve_conflicts
    });
    Ok((changes, conflicts))
}

fn filename_key(name: &str) -> String {
    fold(&name.nfc().collect::<String>())
}

fn file_sources(inputs: &[Value]) -> (BTreeSet<String>, Vec<Value>, Vec<Value>) {
    let mut seen = BTreeSet::new();
    let mut skipped = Vec::new();
    let mut errors = Vec::new();
    let mut add = |file: &Path| -> Result<()> {
        let normalized = file.canonicalize()?;
        if !seen.insert(path_string(&normalized)?) {
            skipped.push(json!({"path": file, "reason": "Included more than once."}));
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
                    Ok(entry)
                        if is_audio(entry.path())
                            && (entry.file_type().is_file()
                                || entry.file_type().is_symlink() && entry.path().is_file()) =>
                    {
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

#[derive(Default)]
struct PlaylistImportResult {
    added: usize,
    updated: usize,
    warnings: Vec<String>,
}

fn import_digest(value: Value) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(value.to_string()))
}

fn import_playlists(
    db: &Connection,
    playlists: &[Value],
    track_ids: &HashMap<String, String>,
    source: Option<&str>,
    changes: &mut Vec<Value>,
) -> Result<PlaylistImportResult> {
    let mut remaining: Vec<_> = playlists.iter().collect();
    let mut imported = HashMap::<String, (Value, Value)>::new();
    let mut occurrences = HashMap::<String, usize>::new();
    let mut path_ids = HashMap::<&str, Option<String>>::new();
    let mut lookup = db.prepare("SELECT id FROM tracks WHERE path = ?")?;
    let mut result = PlaylistImportResult::default();
    let existing: HashMap<_, _> = if let Some(source) = source.filter(|_| !playlists.is_empty()) {
        rows(db, Playlists)?
            .into_iter()
            .filter(|item| item["playlistImport"]["source"] == source)
            .filter_map(|item| Some((item["playlistImport"]["key"].as_str()?.to_owned(), item)))
            .collect()
    } else {
        HashMap::new()
    };
    let mut ignore_parents = false;
    while !remaining.is_empty() {
        let pending = remaining.len();
        let mut next = Vec::new();
        for values in remaining {
            ensure!(values.is_object(), "Playlist changes must be an object.");
            let reference = &values["parentId"];
            let reference = text(reference);
            let (parent, parent_key) = if let Some(parent) = imported.get(&reference) {
                parent.clone()
            } else if ignore_parents || reference.is_empty() {
                (Value::Null, Value::Null)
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
                let reference = path.as_str().context("Choose a local file or folder.")?;
                let track = match path_ids.entry(reference) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => entry.insert(
                        lookup
                            .query_row([catalog_path(path)?], |row| row.get(0))
                            .optional()?,
                    ),
                };
                if let Some(track_id) = track {
                    members.push(track_id.clone());
                } else {
                    result.warnings.push(format!(
                        "Playlist reference is missing from the catalog: {}",
                        text(path)
                    ));
                }
            }
            let mut entry = values.clone();
            entry["trackIds"] = json!(members);
            entry["parentId"] = parent;
            let item = if let Some(source) = source {
                // Interchange files without persistent IDs are matched by folder and
                // name. An occurrence distinguishes same-named siblings.
                let identity = match values["sourceId"].as_str().filter(|id| !id.is_empty()) {
                    Some(id) => json!(["id", id]),
                    None => json!(["name", parent_key, values["isFolder"], values["name"]]),
                };
                let occurrence = occurrences.entry(identity.to_string()).or_default();
                let key = import_digest(json!([identity, *occurrence]));
                *occurrence += 1;
                let signature = import_digest(json!([
                    entry["name"],
                    entry["isFolder"],
                    entry["parentId"],
                    entry["trackIds"]
                ]));
                let old = existing.get(&key);
                if let Some(old) = old.filter(|old| old["playlistImport"]["signature"] == signature)
                {
                    // An unchanged source should also leave any local edits alone.
                    old.clone()
                } else {
                    let mut item = edits::playlist(db, &entry, old)?;
                    item["playlistImport"] =
                        json!({"source": source, "key": key, "signature": signature});
                    record(db, changes, Playlists, old, Some(&item))?;
                    result.added += usize::from(old.is_none());
                    result.updated += usize::from(old.is_some());
                    item
                }
            } else {
                let item = edits::playlist(db, &entry, None)?;
                record(db, changes, Playlists, None, Some(&item))?;
                result.added += 1;
                item
            };
            if !values["id"].is_null() {
                imported.insert(
                    text(&values["id"]),
                    (item["id"].clone(), item["playlistImport"]["key"].clone()),
                );
            }
        }
        if next.len() == pending {
            result.warnings.push(
                "Some playlist folders have missing or circular parent references.".to_owned(),
            );
            ignore_parents = true;
        }
        remaining = next;
    }
    Ok(result)
}
