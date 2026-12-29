use super::*;

pub(super) fn playlist(db: &Connection, value: &Value, old: Option<&Value>) -> Result<Value> {
    let values = value
        .as_object()
        .context("Playlist changes must be an object.")?;
    let mut playlist = old.cloned().unwrap_or_else(|| json!({
        "id": uuid::Uuid::new_v4().simple().to_string(), "name": "", "trackIds": [],
        "smartRules": null, "match": "all", "parentId": null, "isFolder": false, "favorite": false,
    }));
    for field in [
        "name",
        "trackIds",
        "smartRules",
        "match",
        "parentId",
        "isFolder",
        "favorite",
    ] {
        if let Some(value) = values.get(field) {
            playlist[field] = value.clone();
        }
    }
    let name = text(&playlist["name"]);
    ensure!(!name.is_empty(), "Enter a playlist name.");
    playlist["name"] = json!(name);
    let ids = unique_ids(list(&playlist["trackIds"], "Track IDs")?)?;
    if !ids.is_empty() {
        let mut statement = db.prepare("SELECT EXISTS(SELECT 1 FROM tracks WHERE id = ?1)")?;
        for track_id in &ids {
            ensure!(
                statement.query_row([track_id], |row| row.get::<_, bool>(0))?,
                "Track no longer exists."
            );
        }
    }
    let is_folder = truthy(&playlist["isFolder"]);
    ensure!(
        !is_folder || (ids.is_empty() && playlist["smartRules"].is_null()),
        "A folder can contain playlists only."
    );
    playlist["trackIds"] = json!(ids);
    if !playlist["smartRules"].is_null() {
        let rules = list(&playlist["smartRules"], "Smart rules")?;
        for rule in rules {
            ensure!(
                rule["field"]
                    .as_str()
                    .is_some_and(|field| !field.is_empty() && field != "energy")
                    && rule["operator"]
                        .as_str()
                        .is_some_and(|op| RULE_OPERATORS.contains(&op)),
                "Invalid smartlist rule."
            );
            if rule["field"] == "energyLevel" {
                energy::check_rule(rule)?;
            }
            if rule["field"] == "vibes" {
                vibe::check_rule(rule)?;
            }
        }
        if rules.is_empty() {
            playlist["smartRules"] = Value::Null;
        }
    }
    ensure!(
        matches!(playlist["match"].as_str(), Some("any" | "all")),
        "Smartlist match must be all or any."
    );
    playlist["favorite"] = json!(truthy(&playlist["favorite"]));
    playlist["isFolder"] = json!(is_folder);
    if !truthy(&playlist["parentId"]) {
        playlist["parentId"] = Value::Null;
    }
    let mut ancestors = HashSet::from([id(&playlist["id"])?.to_owned()]);
    let mut parent = playlist["parentId"].clone();
    let mut first = true;
    while !parent.is_null() {
        let parent_id = id(&parent)?;
        ensure!(
            ancestors.insert(parent_id.to_owned()),
            "Playlist folders cannot contain themselves."
        );
        let folder = require(db, Playlists, parent_id)?;
        ensure!(
            !first || truthy(&folder["isFolder"]),
            "Choose a playlist folder."
        );
        first = false;
        parent = folder["parentId"].clone();
    }
    Ok(playlist)
}

pub(super) fn edit_playlist(db: &Connection, action: &str, payload: &Value) -> Result<Value> {
    let mut changes = Vec::new();
    let result = match action {
        "createPlaylist" => {
            let item = playlist(db, payload, None)?;
            record(db, &mut changes, Playlists, None, Some(&item))?;
            item
        }
        "deletePlaylist" => {
            let identifier = id(&payload["id"])?;
            let old = require(db, Playlists, identifier)?;
            for child in rows(db, Playlists)? {
                if child["parentId"] == identifier {
                    let mut updated = child.clone();
                    updated["parentId"] = old["parentId"].clone();
                    record(db, &mut changes, Playlists, Some(&child), Some(&updated))?;
                }
            }
            record(db, &mut changes, Playlists, Some(&old), None)?;
            old
        }
        _ => {
            let identifier = id(&payload["id"])?;
            let old = require(db, Playlists, identifier)?;
            if action == "updateRegularPlaylist" {
                ensure!(
                    !truthy(&old["isFolder"]) && !truthy(&old["smartRules"]),
                    "This endpoint edits regular playlists."
                );
            }
            let mut values = payload.get("changes").unwrap_or(payload).clone();
            if let Some(expected) = values.get("expectedOrder") {
                ensure!(
                    expected == &old["trackIds"],
                    "Playlist order changed. Try again on the current order."
                );
            }
            if values.get("addTrackIds").is_some() || values.get("removeTrackIds").is_some() {
                ensure!(
                    !truthy(&old["isFolder"]) && old["smartRules"].is_null(),
                    "Choose a manual playlist."
                );
                let remove = unique_ids(optional_list(
                    values.get("removeTrackIds"),
                    "Tracks to remove",
                )?)?;
                let add = unique_ids(optional_list(values.get("addTrackIds"), "Tracks to add")?)?;
                let mut ids = unique_ids(list(&old["trackIds"], "Track IDs")?)?;
                let remove: HashSet<_> = remove.into_iter().collect();
                ids.retain(|id| !remove.contains(id));
                let mut present: HashSet<_> = ids.iter().copied().collect();
                ids.extend(add.into_iter().filter(|id| present.insert(id)));
                values["trackIds"] = json!(ids);
            }
            let updated = playlist(db, &values, Some(&old))?;
            if truthy(&old["isFolder"]) && !truthy(&updated["isFolder"]) {
                ensure!(
                    !rows(db, Playlists)?
                        .iter()
                        .any(|item| item["parentId"] == identifier),
                    "Move the playlists out of this folder first."
                );
            }
            record(db, &mut changes, Playlists, Some(&old), Some(&updated))?;
            updated
        }
    };
    history(db, &changes)?;
    Ok(result)
}

pub(super) fn edit_tracks(db: &Connection, action: &str, payload: &Value) -> Result<Value> {
    let mut changes = Vec::new();
    // Tracks whose estimate goes with this edit.
    let mut cleared = Vec::new();
    if action == "updateTrackChanges" {
        let updates = list(&payload["updates"], "Updates")?;
        let tracks = apply_track_previews(db, &mut changes, &mut cleared, updates)?;
        if cleared.is_empty() {
            history(db, &changes)?;
        } else {
            let step = history_step(db, &changes)?;
            energy::clear(db, step, &cleared)?;
        }
        // Only now, without the estimates that just went.
        return Ok(json!(energy::publish(db, tracks)?));
    }
    let result = {
        let single = payload.get("id");
        let ids = match single {
            Some(value) => vec![id(value)?],
            None => unique_ids(optional_list(payload.get("ids"), "Track IDs")?)?,
        };
        let mut result = Vec::with_capacity(ids.len());
        let changes_value = &payload["changes"];
        let expected = match (action, payload.get("expected")) {
            ("updateTrack", Some(value)) => {
                ensure!(
                    single.is_some(),
                    "Choose one track to check before updating."
                );
                Some(
                    value
                        .as_object()
                        .context("Expected track values must be an object.")?,
                )
            }
            _ => None,
        };
        let update = match action {
            "updateTrack" | "updateTracks" => {
                let mut vocab = if changes_value.get("tags").is_some() {
                    vocabulary(db)?
                } else {
                    Vocabulary::new()
                };
                let initial_size = vocab.len();
                let update = track_changes(changes_value, &mut vocab)?;
                if vocab.len() != initial_size && !ids.is_empty() {
                    save_vocabulary(db, &vocab)?;
                }
                update
            }
            "archiveTrack" | "archiveTracks" => Object::from_iter([(
                "archived".into(),
                json!(payload.get("archived").is_none_or(truthy)),
            )]),
            _ => Object::new(),
        };
        for &identifier in &ids {
            let old = require(db, Tracks, identifier)?;
            if let Some(expected) = expected {
                for (field, previous) in expected {
                    let desired = update
                        .get(field)
                        .context("Expected values must correspond to updated track fields.")?;
                    ensure!(
                        equal(&old[field], previous) || equal(&old[field], desired),
                        "The track's {field} changed since editing began. Review the current track before saving."
                    );
                }
            }
            if action == "deleteTracks" {
                record(db, &mut changes, Tracks, Some(&old), None)?;
                result.push(old);
                continue;
            }
            let updated = if action == "relinkTrack" {
                let new_path = path(&payload["path"])?;
                ensure!(new_path.is_file(), "Choose an existing audio file.");
                ensure!(is_audio(&new_path), "Choose a supported audio file.");
                let new_path = path_string(&new_path)?;
                ensure!(
                    by_path(db, &new_path)?.is_none_or(|item| item["id"] == identifier),
                    "This file already belongs to another track."
                );
                merge(&old, Object::from_iter([("path".into(), json!(new_path))]))
            } else {
                merge(&old, update.clone())
            };
            energy::check_reference(db, &old, &update, &updated)?;
            record(db, &mut changes, Tracks, Some(&old), Some(&updated))?;
            result.push(updated);
        }
        if action != "deleteTracks" {
            result = energy::publish(db, result)?;
        }
        if action == "deleteTracks" && !ids.is_empty() {
            let deleted: HashSet<_> = ids.into_iter().collect();
            for item in rows(db, Playlists)? {
                if let Some(members) = item["trackIds"].as_array() {
                    let remaining: Vec<_> = members
                        .iter()
                        .filter(|value| {
                            value
                                .as_str()
                                .is_none_or(|identifier| !deleted.contains(identifier))
                        })
                        .collect();
                    if remaining.len() != members.len() {
                        let mut updated = item.clone();
                        updated["trackIds"] = json!(remaining);
                        record(db, &mut changes, Playlists, Some(&item), Some(&updated))?;
                    }
                }
            }
        }
        if single.is_some() {
            result.pop().context("No track was changed.")?
        } else {
            json!(result)
        }
    };
    history(db, &changes)?;
    Ok(result)
}

fn apply_track_previews(
    db: &Connection,
    changes: &mut Vec<Value>,
    cleared: &mut Vec<String>,
    updates: &[Value],
) -> Result<Vec<Value>> {
    let mut vocab = if updates
        .iter()
        .any(|item| item["changes"].get("tags").is_some())
    {
        vocabulary(db)?
    } else {
        Vocabulary::new()
    };
    let initial_size = vocab.len();
    let mut result = Vec::new();
    // Asked once for all of them: every look reads the scale.
    let shown = energy::levels(
        db,
        updates
            .iter()
            .filter(|value| value["energy"] == "clear")
            .filter_map(|value| value["id"].as_str()),
    )?;
    for value in updates {
        let old = require(db, Tracks, id(&value["id"])?)?;
        if let Some(before) = value.get("before") {
            let before = before
                .as_object()
                .context("Preview values must be an object.")?;
            ensure!(
                !before
                    .iter()
                    .any(|(field, previous)| !equal(&old[field], previous)),
                "A track changed since this preview. Refresh the preview and try again."
            );
        }
        let mut update = track_changes(&value["changes"], &mut vocab)?;
        // "clear" leaves no energy at all, "estimate" drops a set value that has an estimate.
        let mut lost = false;
        match value["energy"].as_str() {
            None => {}
            Some("clear") => {
                let identifier = id(&old["id"])?;
                lost = shown.contains_key(identifier);
                if lost {
                    cleared.push(identifier.to_owned());
                }
                update.insert("energyManual".into(), Value::Null);
            }
            Some("estimate") => {
                if energy::has_estimate(db, &old)? {
                    update.insert("energyManual".into(), Value::Null);
                }
            }
            Some(_) => bail!("Unknown energy change."),
        }
        let updated = merge(&old, update.clone());
        energy::check_reference(db, &old, &update, &updated)?;
        if record(db, changes, Tracks, Some(&old), Some(&updated))? || lost {
            result.push(updated);
        }
    }
    if vocab.len() != initial_size {
        save_vocabulary(db, &vocab)?;
    }
    Ok(result)
}

pub(super) fn edit_tags(db: &Connection, action: &str, payload: &Value) -> Result<Value> {
    if action == "setTrackTag" {
        return set_track_tag(db, payload);
    }
    if action == "renameTag" {
        return rename_tag(db, payload);
    }
    if action == "deleteTag" {
        return delete_tag(db, payload);
    }
    let mut vocab = vocabulary(db)?;
    if action == "listTags" {
        let ordered = json!(vocab.values().collect::<Vec<_>>());
        if get_setting(db, TAG_VOCABULARY)?.as_ref() != Some(&ordered) {
            set_setting(db, TAG_VOCABULARY, &ordered)?;
        }
        return Ok(ordered);
    }
    let single = &payload["name"];
    let names = if payload["names"].is_null() {
        if single.is_string() {
            single.clone()
        } else {
            json!([single])
        }
    } else {
        payload["names"].clone()
    };
    let original_size = vocab.len();
    let added = tags(&names, &mut vocab)?;
    ensure!(!added.is_empty(), "Enter a tag name.");
    let mut ids = Vec::new();
    if truthy(&payload["trackId"]) {
        ids.push(payload["trackId"].clone());
    }
    if truthy(&payload["trackIds"]) {
        ids.extend_from_slice(list(&payload["trackIds"], "Track IDs")?);
    }
    let mut changes = Vec::new();
    if ids.is_empty() && vocab.len() != original_size {
        record_tag_vocabulary(db, &mut changes)?;
    }
    let ordered = save_vocabulary(db, &vocab)?;
    let mut updated_tracks = Vec::new();
    for identifier in unique_ids(&ids)? {
        let old = require(db, Tracks, identifier)?;
        let mut merged = old["tags"].as_array().cloned().unwrap_or_default();
        merged.extend(added.iter().map(|tag| json!(tag)));
        let mut updated = old.clone();
        updated["tags"] = json!(tags(&json!(merged), &mut vocab)?);
        record(db, &mut changes, Tracks, Some(&old), Some(&updated))?;
        updated_tracks.push(updated);
    }
    let updated_tracks = energy::publish(db, updated_tracks)?;
    history(db, &changes)?;
    Ok(json!({"tag": added[0], "added": added, "tags": ordered, "tracks": updated_tracks}))
}

fn set_track_tag(db: &Connection, payload: &Value) -> Result<Value> {
    let assigned = payload["assigned"]
        .as_bool()
        .context("Choose whether to assign or remove the tag.")?;
    ensure!(payload["tag"].is_string(), "Choose a tag name.");
    let name = tag_name(&payload["tag"]);
    ensure!(!name.is_empty(), "Enter a tag name.");
    let key = fold(&name);
    let old = require(db, Tracks, id(&payload["id"])?)?;
    let mut updated = old.clone();
    let mut current = old["tags"].as_array().cloned().unwrap_or_default();
    let mut changes = Vec::new();
    let mut vocab = vocabulary(db)?;
    let exists = current.iter().any(|item| fold(&tag_name(item)) == key);
    if assigned && !exists {
        let original_size = vocab.len();
        let canonical = vocab.entry(key.clone()).or_insert_with(|| name.clone());
        current.push(json!(canonical));
        if vocab.len() != original_size {
            record_tag_vocabulary(db, &mut changes)?;
            save_vocabulary(db, &vocab)?;
        }
    } else if !assigned {
        current.retain(|item| fold(&tag_name(item)) != key);
    }
    updated["tags"] = Value::Array(current);
    record(db, &mut changes, Tracks, Some(&old), Some(&updated))?;
    history(db, &changes)?;
    Ok(json!({"tag": vocab.get(&key).unwrap_or(&name), "assigned": assigned}))
}

fn delete_tag(db: &Connection, payload: &Value) -> Result<Value> {
    let target = tag_name(&payload["name"]);
    ensure!(!target.is_empty(), "Choose a tag to remove.");
    let target = fold(&target);
    let mut vocab = vocabulary(db)?;
    let mut changes = Vec::new();
    if vocab.remove(&target).is_some() {
        record_tag_vocabulary(db, &mut changes)?;
        if truthy(&payload["removeFromTracks"]) {
            rewrite_track_tag(db, &mut changes, &target, None)?;
        }
    }
    let ordered = save_vocabulary(db, &vocab)?;
    history(db, &changes)?;
    Ok(json!({"tags": ordered}))
}

fn rename_tag(db: &Connection, payload: &Value) -> Result<Value> {
    let target = fold(&tag_name(&payload["name"]));
    let name = tag_name(&payload["newName"]);
    ensure!(!target.is_empty(), "Choose a tag to rename.");
    ensure!(!name.is_empty(), "Enter a tag name.");
    let mut vocab = vocabulary(db)?;
    let original = vocab.get(&target).context("That tag no longer exists.")?;
    if original == &name {
        return Ok(json!({"tag": name, "tags": vocab.values().collect::<Vec<_>>()}));
    }
    let key = fold(&name);
    ensure!(
        key == target || !vocab.contains_key(&key),
        "A tag with that name already exists."
    );

    let mut changes = Vec::new();
    record_tag_vocabulary(db, &mut changes)?;
    rewrite_track_tag(db, &mut changes, &target, Some(&name))?;
    for old in rows(db, Playlists)? {
        let mut updated = old.clone();
        if let Some(rules) = updated["smartRules"].as_array_mut() {
            for rule in rules {
                if rule["field"] == "tags"
                    && matches!(rule["operator"].as_str(), Some("is" | "isNot"))
                    && fold(&text(&rule["value"])) == target
                {
                    rule["value"] = json!(name);
                }
            }
            record(db, &mut changes, Playlists, Some(&old), Some(&updated))?;
        }
    }
    vocab.remove(&target);
    vocab.insert(key, name.clone());
    let ordered = save_vocabulary(db, &vocab)?;
    history(db, &changes)?;
    Ok(json!({"tag": name, "tags": ordered}))
}

fn record_tag_vocabulary(db: &Connection, changes: &mut Vec<Value>) -> Result<()> {
    changes.push(json!([
        "settings",
        TAG_VOCABULARY,
        get_setting(db, TAG_VOCABULARY)?
    ]));
    Ok(())
}

fn rewrite_track_tag(
    db: &Connection,
    changes: &mut Vec<Value>,
    target: &str,
    replacement: Option<&str>,
) -> Result<()> {
    let is_target = |item: &Value| fold(&tag_name(item)) == target;
    let mut statement = db.prepare(
        "SELECT id, json_extract(data, '$.tags') FROM tracks
         WHERE json_type(data, '$.tags') = 'array'",
    )?;
    let mut matching = Vec::new();
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let stored: String = row.get(1)?;
        let mut found = false;
        let mut tags: Vec<Value> = serde_json::from_str(&stored)?;
        tags.retain_mut(|item| {
            if !is_target(item) {
                return true;
            }
            let replacement = replacement.filter(|_| !found);
            found = true;
            if let Some(name) = replacement {
                *item = json!(name);
                return true;
            }
            false
        });
        if found {
            matching.push((row.get::<_, String>(0)?, tags));
        }
    }
    for (identifier, tags) in matching {
        let old = require(db, Tracks, &identifier)?;
        let mut updated = old.clone();
        updated["tags"] = json!(tags);
        record(db, changes, Tracks, Some(&old), Some(&updated))?;
    }
    Ok(())
}

pub(super) fn review_incoming(db: &Connection, payload: &Value) -> Result<Value> {
    let ids = unique_ids(optional_list(payload.get("ids"), "Track IDs")?)?;
    let mut changes = Vec::new();
    for identifier in ids {
        if let Some(track) = one(db, Tracks, identifier)?
            && truthy(&track["incoming"])
        {
            let mut updated = track.clone();
            updated["incoming"] = json!(false);
            record(db, &mut changes, Tracks, Some(&track), Some(&updated))?;
        }
    }
    history(db, &changes)?;
    Ok(json!({"reviewed": changes.len()}))
}

/// Takes back the last step. With a `step`, only if that is still the last one.
pub(super) fn undo(db: &Connection, payload: &Value) -> Result<Value> {
    let latest: Option<(i64, String)> = db
        .query_row(
            "SELECT id, changes FROM history ORDER BY id DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    ensure!(
        payload["step"].is_null()
            || payload["step"].as_i64() == latest.as_ref().map(|(step, _)| *step),
        "The library has changed since. Undo in the library goes back step by step."
    );
    let Some((entry_id, encoded)) = latest else {
        return Ok(json!({"undone": false}));
    };
    let changes: Vec<[Value; 3]> = serde_json::from_str(&encoded)?;
    for [table, identifier, item] in changes.iter().rev() {
        if *table == "settings" && *identifier == TAG_VOCABULARY {
            if item.is_null() {
                db.execute("DELETE FROM settings WHERE key = ?", [TAG_VOCABULARY])?;
            } else {
                set_setting(db, TAG_VOCABULARY, item)?;
            }
            continue;
        }
        let table = Table::parse(table)?;
        if item.is_null() {
            remove(db, table, id(identifier)?)?;
        } else {
            save(db, table, item)?;
        }
    }
    energy::restore(db, entry_id)?;
    db.execute("DELETE FROM history WHERE id = ?", [entry_id])?;
    Ok(json!({"undone": true}))
}

pub(super) fn commit_file_move(db: &Connection, payload: &Value) -> Result<Value> {
    let track = require(db, Tracks, id(&payload["id"])?)?;
    let source = path_string(&path(&payload["from"])?)?;
    let target = path(&payload["path"])?;
    ensure!(
        track["path"] == source,
        "This track location changed during the move."
    );
    ensure!(
        target.is_file() && is_audio(&target),
        "The new track file is unavailable."
    );
    let target = path_string(&target)?;
    ensure!(
        by_path(db, &target)?.is_none_or(|item| item["id"] == track["id"]),
        "The new location already belongs to another track."
    );
    let mut updated = track.clone();
    updated["path"] = json!(target);
    save(db, Tracks, &updated)?;
    energy::moved(db, id(&track["id"])?, &source, &target)?;
    let mut statement = db.prepare("SELECT id, changes FROM history")?;
    let changes = statement
        .query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (entry_id, encoded) in changes {
        let mut changes: Vec<[Value; 3]> = serde_json::from_str(&encoded)?;
        let mut rebased = false;
        for [table, identifier, before] in &mut changes {
            if *table == "tracks" && *identifier == track["id"] && before["path"] == source {
                before["path"] = updated["path"].clone();
                rebased = true;
            }
        }
        if rebased {
            db.execute(
                "UPDATE history SET changes = ? WHERE id = ?",
                params![serde_json::to_string(&changes)?, entry_id],
            )?;
        }
    }
    energy::publish(db, vec![updated])?
        .pop()
        .context("Track no longer exists.")
}

impl Library {
    pub(crate) fn commit_relinks(&self, entries: &[Value], root: &Path) -> Result<Value> {
        self.transaction(true, |db| {
            let mut changes = Vec::new();
            let mut completed = Vec::new();
            for entry in entries {
                let identifier = id(&entry["id"])?;
                let old = require(db, Tracks, identifier)?;
                let source = Path::new(
                    old["path"]
                        .as_str()
                        .context("The audio location is missing.")?,
                );
                let destination = Path::new(
                    entry["destination"]
                        .as_str()
                        .context("The replacement location is missing.")?,
                );
                ensure!(
                    old["path"] == entry["path"]
                        && !source.is_file()
                        && destination.starts_with(root)
                        && destination
                            .canonicalize()
                            .as_deref()
                            .is_ok_and(|path| path == destination)
                        && crate::filetools::stamp(destination)
                            .is_ok_and(|stamp| stamp == entry["stamp"]),
                    "A source or replacement has changed. Refresh the preview."
                );
                let new_path = path_string(destination)?;
                ensure!(
                    by_path(db, &new_path)?.is_none(),
                    "A replacement file already belongs to another track. Refresh the preview."
                );
                let updated = merge(&old, Object::from_iter([("path".into(), json!(new_path))]));
                record(db, &mut changes, Tracks, Some(&old), Some(&updated))?;
                completed.push(json!({"id": identifier, "title": old["title"], "path": new_path}));
            }
            history(db, &changes)?;
            Ok(json!({"completed": completed, "errors": []}))
        })
    }

    pub fn reconcile_duplicates(
        &self,
        keeper: &str,
        duplicates: &[&str],
        copy_metadata: bool,
    ) -> Result<Value> {
        self.reconcile_duplicate_review(keeper, duplicates, copy_metadata, false, true)
    }

    pub(crate) fn reconcile_duplicate_review(
        &self,
        keeper: &str,
        duplicates: &[&str],
        copy_metadata: bool,
        match_audio: bool,
        copy_timing: bool,
    ) -> Result<Value> {
        let selected = self.transaction(false, |db| {
            std::iter::once(keeper)
                .chain(duplicates.iter().copied())
                .map(|identifier| require(db, Tracks, identifier))
                .collect::<Result<Vec<_>>>()
        })?;
        ensure!(
            !selected.iter().any(|track| truthy(&track["archived"])),
            "An entry has already been archived. Scan for duplicates again."
        );
        let signature = |track: &Value| {
            track["path"]
                .as_str()
                .map(Path::new)
                .and_then(crate::audio::media_file_signature)
        };
        let signatures: Vec<_> = selected.iter().map(signature).collect();
        let matches = duplicate_groups(&selected, match_audio);
        let matched = matches
            .iter()
            .find(|group| {
                group["tracks"]
                    .as_array()
                    .is_some_and(|tracks| tracks.len() == selected.len())
            })
            .context("The chosen tracks are no longer in the same duplicate group.")?;
        let copy_timing = copy_timing && matched["method"] == "file";

        self.transaction(true, |db| {
            for (old, original) in selected.iter().zip(signatures) {
                let current = require(db, Tracks, id(&old["id"])?)?;
                ensure!(
                    equal(old, &current) && signature(&current) == original,
                    "The tracks changed during review. Scan for duplicates again."
                );
            }
            let mut changes = Vec::new();
            let archived = &selected[1..];
            if copy_metadata {
                let merged = crate::duplicates::merge_metadata(&selected[0], archived, copy_timing);
                record(db, &mut changes, Tracks, Some(&selected[0]), Some(&merged))?;
            }
            for track in archived {
                let mut updated = track.clone();
                updated["archived"] = json!(true);
                record(db, &mut changes, Tracks, Some(track), Some(&updated))?;
            }
            let mut playlist_count = 0;
            let discarded: HashSet<_> = duplicates.iter().copied().collect();
            for playlist in rows(db, Playlists)? {
                if truthy(&playlist["isFolder"]) || !playlist["smartRules"].is_null() {
                    continue;
                }
                let members = playlist["trackIds"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                let updated_members =
                    crate::duplicates::merge_membership(members, keeper, &discarded);
                if members != updated_members {
                    let mut updated = playlist.clone();
                    updated["trackIds"] = json!(updated_members);
                    record(db, &mut changes, Playlists, Some(&playlist), Some(&updated))?;
                    playlist_count += 1;
                }
            }
            history(db, &changes)?;
            Ok(json!({"keeperId": keeper, "archived": archived.len(), "playlists": playlist_count}))
        })
    }
}
