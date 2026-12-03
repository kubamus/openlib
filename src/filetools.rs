use crate::{
    audio,
    library::{Library, file_signature, public_track},
};
use anyhow::{Context, Result, bail, ensure};
use lofty::{
    config::WriteOptions,
    file::TaggedFileExt,
    id3::v2::{Frame, Id3v2Tag},
    tag::{Accessor, ItemKey, Tag, TagExt, TagType, items::Timestamp},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
};
use tempfile::{Builder, NamedTempFile};
use unicode_casefold::UnicodeCaseFold;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

const TAG_FIELDS: &[(&str, &str, ItemKey)] = &[
    ("title", "title", ItemKey::TrackTitle),
    ("artist", "artist", ItemKey::TrackArtist),
    ("album", "album", ItemKey::AlbumTitle),
    ("albumArtist", "album_artist", ItemKey::AlbumArtist),
    ("genre", "genre", ItemKey::Genre),
    ("comment", "comment", ItemKey::Comment),
    ("composer", "composer", ItemKey::Composer),
    ("key", "initialkey", ItemKey::InitialKey),
    ("year", "date", ItemKey::RecordingDate),
    ("trackNumber", "track", ItemKey::TrackNumber),
];
const LEGACY_REKORDBOX_COMMENT_PREFIX: &str = "OpenLib DJ: ";
// Invisible separators identify the generated line without a visible prefix.
const REKORDBOX_COMMENT_MARKER: &str = "\u{2063}\u{2063}";

fn string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        _ => value.to_string(),
    }
}

fn normalized(path: &Path) -> String {
    path.to_string_lossy().nfc().case_fold().collect()
}

fn catalog_paths(lib: &Library) -> Result<Vec<(String, String)>> {
    let db = lib.connect()?;
    let mut query = db.prepare("SELECT id, path FROM tracks ORDER BY rowid")?;
    let paths = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(paths.collect::<rusqlite::Result<_>>()?)
}

fn safe_component(value: &str, fallback: &str) -> String {
    let sanitized: String = value
        .nfc()
        .map(|character| {
            if character < ' ' || "<>:\"/\\|?*".contains(character) {
                '_'
            } else {
                character
            }
        })
        .collect();
    let safe = sanitized.trim_matches([' ', '.']);
    let safe = if safe.is_empty() { fallback } else { safe };
    let prefix = safe
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let reserved = matches!(prefix.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || prefix.len() == 4
            && (prefix.starts_with("COM") || prefix.starts_with("LPT"))
            && matches!(prefix.as_bytes()[3], b'1'..=b'9');
    let safe = if reserved {
        format!("_{safe}")
    } else {
        safe.to_owned()
    };
    let end = safe
        .char_indices()
        .map(|(index, _)| index)
        .rfind(|index| *index <= 95)
        .unwrap_or(0);
    let end = if safe.len() <= 95 { safe.len() } else { end };
    let safe = safe[..end].trim_end_matches([' ', '.']);
    if safe.is_empty() {
        fallback.into()
    } else {
        safe.into()
    }
}

fn supported(path: &Path) -> Option<TagType> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "mp3" => Some(TagType::Id3v2),
        "flac" => Some(TagType::VorbisComments),
        "m4a" => Some(TagType::Mp4Ilst),
        _ => None,
    }
}

fn tags(track: &Value, kind: TagType) -> Value {
    let mut values = serde_json::Map::new();
    for &(field, name, _) in TAG_FIELDS {
        let value = string(&track[field]);
        if !value.is_empty() {
            values.insert(name.into(), json!(value));
        }
    }
    let value = string(&track["bpm"]);
    if !value.is_empty() {
        let name = if kind == TagType::Id3v2 {
            "TBPM"
        } else {
            "BPM"
        };
        values.insert(name.into(), json!(value));
    }
    values.into()
}

fn existing_tags(path: &Path) -> Option<Value> {
    let audio = lofty::read_from_path(path).ok()?;
    let mut values = serde_json::Map::new();
    if let Some(tag) = audio.primary_tag() {
        for &(_, name, key) in TAG_FIELDS {
            if let Some(value) = tag.get_string(key) {
                values.insert(name.into(), json!(value));
            }
        }
        for (name, key) in [("BPM", ItemKey::Bpm), ("TBPM", ItemKey::IntegerBpm)] {
            if let Some(value) = tag.get_string(key) {
                values.insert(name.into(), json!(value));
            }
        }
    }
    Some(values.into())
}

pub(crate) fn rekordbox_comment_notes(existing: &str) -> &str {
    let (before, last_block) = existing.rsplit_once("\n\n").unwrap_or(("", existing));
    let managed = !last_block.contains(['\r', '\n'])
        && (last_block.ends_with(REKORDBOX_COMMENT_MARKER)
            || last_block
                .strip_prefix(LEGACY_REKORDBOX_COMMENT_PREFIX)
                .is_some_and(|line| line.starts_with("Tags: ") || line.starts_with("Rating: ")));
    if managed { before } else { existing }
}

pub(crate) fn rekordbox_tag_labels(track: &Value) -> Vec<String> {
    track["tags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|tag| tag.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|tag| !tag.is_empty())
        .collect()
}

fn rekordbox_comment(track: &Value, existing: &str) -> String {
    let notes = rekordbox_comment_notes(existing);
    let labels = rekordbox_tag_labels(track);
    let mut fields = Vec::new();
    if !labels.is_empty() {
        fields.push(labels.join(", "));
    }
    if let Some(rating) = track["rating"].as_f64().filter(|rating| *rating > 0.0) {
        fields.push(format!("Rating: {}/5", rating.round().clamp(1.0, 5.0)));
    }
    if fields.is_empty() {
        return notes.into();
    }
    let separator = if notes.is_empty() { "" } else { "\n\n" };
    format!(
        "{notes}{separator}{}{REKORDBOX_COMMENT_MARKER}",
        fields.join(" · ")
    )
}

/// FFmpeg and some taggers write a comment as user text rather than COMM.
fn id3_comment_aliases(tag: &Id3v2Tag) -> impl Iterator<Item = (&str, &str)> {
    tag.into_iter().filter_map(|frame| match frame {
        Frame::UserText(text) if text.description.eq_ignore_ascii_case("comment") => {
            Some((text.description.as_ref(), text.content.as_ref()))
        }
        _ => None,
    })
}

fn preview_rekordbox_comment(track: &Value, path: &Path, kind: TagType) -> Result<Value> {
    let audio = lofty::read_from_path(path).context("Could not read the audio tags.")?;
    ensure!(
        audio.primary_tag_type() == kind,
        "The audio content does not match its file extension."
    );
    let existing = audio
        .primary_tag()
        .map(|tag| {
            let comments = tag.get_strings(ItemKey::Comment);
            let key = if kind == TagType::VorbisComments && comments.clone().next().is_none() {
                // Some FLAC writers, including FFmpeg, use DESCRIPTION for comments.
                ItemKey::Description
            } else {
                ItemKey::Comment
            };
            let mut existing = tag.get_strings(key).collect::<Vec<_>>().join("\n");
            if kind == TagType::Id3v2 {
                let id3 = Id3v2Tag::from(tag.clone());
                let mut seen: HashSet<String> = tag.get_strings(key).map(str::to_owned).collect();
                for (_, value) in id3_comment_aliases(&id3) {
                    if !value.is_empty() && seen.insert(value.to_owned()) {
                        if !existing.is_empty() {
                            existing.push_str("\n\n");
                        }
                        existing.push_str(value);
                    }
                }
            }
            existing
        })
        .unwrap_or_default();
    let comment = rekordbox_comment(track, &existing);
    ensure!(
        comment != existing,
        "The file comment is already up to date."
    );
    Ok(json!({"comment": comment}))
}

pub(crate) fn stamp(path: &Path) -> Result<Value> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.file_type().is_file(),
        "The audio location is not a regular file."
    );
    let signature = file_signature(path).context("The audio file could not be inspected.")?;
    Ok(json!(
        signature[..4]
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    ))
}

fn organize_options(payload: &Value) -> Result<(PathBuf, &[&'static str])> {
    let root = crate::library::path(&payload["root"]).context("Choose the destination folder.")?;
    let root = root
        .canonicalize()
        .context("Choose the destination folder.")?;
    ensure!(root.is_dir(), "Choose the destination folder.");
    let fields: &[&str] = match payload["pattern"].as_str().unwrap_or("artistAlbum") {
        "artistAlbum" => &["artist", "album"],
        "artist" => &["artist"],
        "genre" => &["genre"],
        "flat" => &[],
        _ => bail!("Choose a supported folder pattern."),
    };
    Ok((root, fields))
}

fn require_inside(destination: &Path, root: &Path) -> Result<()> {
    ensure!(
        destination.starts_with(root),
        "A destination folder points outside the selected folder."
    );
    let parent = destination
        .parent()
        .context("The destination needs a parent folder.")?;
    for ancestor in parent.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(_) => {
                ensure!(
                    ancestor.canonicalize()?.starts_with(root),
                    "A destination folder points outside the selected folder."
                );
                break;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn preview(lib: &Library, payload: &Value, options: Option<(&Path, &[&str])>) -> Result<Value> {
    let ids = payload["ids"]
        .as_array()
        .filter(|ids| !ids.is_empty() && ids.iter().all(Value::is_string))
        .context("Select one or more tracks.")?;
    let mut seen = HashSet::new();
    let ids: Vec<_> = ids
        .iter()
        .filter_map(Value::as_str)
        .filter(|id| seen.insert(*id))
        .collect();
    let tracks = lib.tracks_by_id(&ids)?;
    ensure!(
        tracks.len() == ids.len(),
        "A selected track is no longer in the library."
    );
    let mut indexed: HashSet<_> = if options.is_some() {
        catalog_paths(lib)?
            .iter()
            .map(|(_, path)| normalized(Path::new(path)))
            .collect()
    } else {
        HashSet::new()
    };
    let mut entries = Vec::new();
    let mut skipped = Vec::new();
    for (id, track) in ids.into_iter().zip(&tracks) {
        let path = Path::new(track["path"].as_str().context("The track has no path.")?);
        let result = (|| -> Result<Value> {
            let mut entry =
                json!({"id": id, "path": path, "title": track["title"], "stamp": stamp(path)?});
            if let Some((root, fields)) = options {
                let mut folder = root.to_owned();
                for field in fields {
                    folder.push(safe_component(
                        &string(&track[*field]),
                        &format!("Unknown {field}"),
                    ));
                }
                let stem = path
                    .file_stem()
                    .and_then(|item| item.to_str())
                    .unwrap_or_default();
                let title = track["title"]
                    .as_str()
                    .filter(|title| !title.is_empty())
                    .unwrap_or(stem);
                let title = safe_component(title, "Untitled");
                let artist = string(&track["artist"]);
                let title = if artist.is_empty() {
                    title
                } else {
                    format!("{} - {title}", safe_component(&artist, "Unknown artist"))
                };
                let extension = path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| format!(".{ext}"))
                    .unwrap_or_default();
                let destination = folder.join(format!("{title}{extension}"));
                require_inside(&destination, root)?;
                let comparison = normalized(&destination);
                ensure!(
                    comparison != normalized(path),
                    "The track is already at the proposed location."
                );
                ensure!(
                    !indexed.contains(&comparison) && destination.symlink_metadata().is_err(),
                    "A file or track already uses {}.",
                    destination.display()
                );
                indexed.insert(comparison);
                entry["destination"] = json!(destination);
            } else {
                let kind = supported(path).context("Tag writing supports MP3, FLAC, and M4A.")?;
                let values = if payload["rekordboxComments"] == true {
                    preview_rekordbox_comment(track, path, kind)?
                } else {
                    tags(track, kind)
                };
                ensure!(
                    values.as_object().is_some_and(|values| !values.is_empty()),
                    "There is no metadata to write."
                );
                entry["tags"] = values;
                entry["previousTags"] = existing_tags(path).unwrap_or_default();
            }
            Ok(entry)
        })();
        match result {
            Ok(entry) => entries.push(entry),
            Err(error) => skipped
                .push(json!({"id": id, "title": track["title"], "reason": error.to_string()})),
        }
    }
    Ok(json!({"entries": entries, "skipped": skipped}))
}

fn write_tags(entry: &Value) -> Result<Value> {
    let path = Path::new(
        entry["path"]
            .as_str()
            .context("The audio path is missing.")?,
    );
    ensure!(
        stamp(path)? == entry["stamp"],
        "The audio file has changed. Refresh the preview."
    );
    let parent = path
        .parent()
        .context("The audio file needs a parent folder.")?;
    let kind = supported(path).context("Tag writing supports MP3, FLAC, and M4A.")?;
    audio::decode_first_audio(path).context("Could not safely read the original audio.")?;
    let suffix = format!(
        ".{}",
        path.extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
    );
    let staged = Builder::new()
        .prefix(".openlib-tags-")
        .suffix(&suffix)
        .tempfile_in(parent)?;
    fs::copy(path, staged.path())?;
    let audio = lofty::read_from_path(staged.path()).context("Could not read the audio tags.")?;
    ensure!(
        audio.primary_tag_type() == kind,
        "The audio content does not match its file extension."
    );
    let mut tag = audio
        .primary_tag()
        .cloned()
        .unwrap_or_else(|| Tag::new(kind));
    for &(_, name, key) in TAG_FIELDS {
        if let Some(value) = entry["tags"][name].as_str() {
            if key == ItemKey::Comment && value.is_empty() {
                tag.remove_key(key);
                continue;
            }
            if key == ItemKey::RecordingDate {
                let year = value.parse::<f64>().context("Invalid recording year.")?;
                ensure!((0.0..=9999.0).contains(&year), "Invalid recording year.");
                tag.set_date(Timestamp {
                    year: year as u16,
                    ..Default::default()
                });
                continue;
            }
            let value = numeric_tag(value, key);
            ensure!(
                tag.insert_text(key, value),
                "This audio container cannot store the {name} tag."
            );
        }
    }
    if let Some(value) = entry["tags"]["BPM"]
        .as_str()
        .or(entry["tags"]["TBPM"].as_str())
    {
        let key = if kind == TagType::Id3v2 {
            ItemKey::IntegerBpm
        } else {
            ItemKey::Bpm
        };
        ensure!(
            tag.insert_text(key, numeric_tag(value, key)),
            "This audio container cannot store the BPM tag."
        );
    }
    let mut options = WriteOptions::default();
    options.use_id3v23(kind == TagType::Id3v2);
    if kind == TagType::Id3v2 && entry["tags"]["comment"].is_string() {
        let mut id3 = Id3v2Tag::from(tag);
        let aliases: Vec<_> = id3_comment_aliases(&id3)
            .map(|(name, _)| name.to_owned())
            .collect();
        for alias in aliases {
            id3.remove_user_text(&alias);
        }
        id3.save_to_path(staged.path(), options)
    } else {
        tag.save_to_path(staged.path(), options)
    }
    .context("Could not safely write the audio tags.")?;
    audio::decode_first_audio(staged.path())
        .context("The tagged copy could not be decoded. The original was kept.")?;
    ensure!(
        stamp(path)? == entry["stamp"],
        "The audio file changed during tag preparation. Refresh the preview."
    );
    let directory = parent.join("OpenLib Tag Backups");
    if let Err(error) = fs::create_dir(&directory)
        && error.kind() != ErrorKind::AlreadyExists
    {
        return Err(error.into());
    }
    ensure!(
        fs::symlink_metadata(&directory)?.file_type().is_dir(),
        "The tag backup location must be a regular folder."
    );
    let stem: String = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("audio")
        .chars()
        .take(64)
        .collect();
    let backup = directory.join(format!(
        "{stem}-{}{suffix}",
        &Uuid::new_v4().simple().to_string()[..12]
    ));
    let original = NamedTempFile::new_in(&directory)?;
    fs::copy(path, original.path())?;
    preserve_times(path, original.as_file())?;
    original.as_file().sync_all()?;
    original.persist_noclobber(&backup)?;
    ensure!(
        stamp(path)? == entry["stamp"],
        "The audio file changed during backup. Backup kept at {}.",
        backup.display()
    );
    preserve_times(path, staged.as_file())?;
    staged.as_file().sync_all()?;
    ensure!(
        stamp(path)? == entry["stamp"],
        "The audio file changed during tag preparation. Backup kept at {}.",
        backup.display()
    );
    staged.persist(path)?;
    Ok(json!({"path": path, "backup": backup}))
}

fn numeric_tag(value: &str, key: ItemKey) -> String {
    if matches!(key, ItemKey::TrackNumber | ItemKey::IntegerBpm)
        && let Ok(number) = value.parse::<f64>()
        && (key == ItemKey::TrackNumber || number.fract() == 0.0)
    {
        return (number as u32).to_string();
    }
    value.to_owned()
}

fn preserve_times(source: &Path, destination: &File) -> Result<()> {
    let metadata = source.metadata()?;
    let mut times = fs::FileTimes::new();
    if let Ok(time) = metadata.accessed() {
        times = times.set_accessed(time);
    }
    if let Ok(time) = metadata.modified() {
        times = times.set_modified(time);
    }
    destination.set_times(times)?;
    Ok(())
}

fn move_file(lib: &Library, entry: &Value, root: &Path) -> Result<Value> {
    let source = Path::new(
        entry["path"]
            .as_str()
            .context("The audio path is missing.")?,
    );
    let destination = Path::new(
        entry["destination"]
            .as_str()
            .context("The destination is missing.")?,
    );
    ensure!(
        stamp(source)? == entry["stamp"],
        "The audio file has changed. Refresh the preview."
    );
    require_inside(destination, root)?;
    let parent = destination
        .parent()
        .context("The destination needs a parent folder.")?;
    fs::create_dir_all(parent)?;
    require_inside(destination, root)?;
    let staged = NamedTempFile::new_in(parent)?;
    fs::copy(source, staged.path())?;
    preserve_times(source, staged.as_file())?;
    staged.as_file().sync_all()?;
    ensure!(
        stamp(source)? == entry["stamp"],
        "The audio file changed while it was being copied."
    );
    require_inside(destination, root)?;
    staged.persist_noclobber(destination)?;
    let published = stamp(destination)?;
    if let Err(error) = lib.dispatch(
        "commitFileMove",
        &json!({"id": entry["id"], "from": source, "path": destination}),
    ) {
        if stamp(destination).is_ok_and(|current| current == published) {
            fs::remove_file(destination).with_context(|| {
                format!(
                    "Relinking failed. The source was kept and the copy remains at {}.",
                    destination.display()
                )
            })?;
        }
        return Err(error);
    }
    let warning = match stamp(source) {
        Ok(current) if current == entry["stamp"] => fs::remove_file(source)
            .err()
            .map(|_| "The library was relinked. The original copy could not be removed."),
        Ok(_) => Some("The source changed during relinking. Both copies were kept."),
        Err(_) => Some("The library was relinked. The original copy could not be removed."),
    };
    Ok(json!({"path": destination, "warning": warning}))
}

fn apply(lib: &Library, payload: &Value, options: Option<(&Path, &[&str])>) -> Result<Value> {
    ensure!(
        payload["confirmed"] == true,
        "Confirm the preview before changing any audio files."
    );
    let chosen = payload["entries"]
        .as_array()
        .filter(|items| !items.is_empty() && items.iter().all(Value::is_object))
        .context("Preview and select audio files before applying changes.")?;
    let ids: Vec<_> = chosen.iter().map(|entry| &entry["id"]).collect();
    let distinct: HashSet<_> = ids.iter().filter_map(|id| id.as_str()).collect();
    ensure!(distinct.len() == ids.len(), "Select each track only once.");
    let fresh = preview(
        lib,
        &json!({"ids": ids, "rekordboxComments": payload["rekordboxComments"]}),
        options,
    )?;
    let current: HashMap<_, _> = fresh["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| Some((entry["id"].as_str()?, entry)))
        .collect();
    ensure!(
        chosen.iter().all(|entry| entry["id"]
            .as_str()
            .and_then(|key| current.get(key))
            .is_some_and(|fresh| *fresh == entry)),
        "The audio files, metadata, or destination have changed. Refresh the preview."
    );
    let mut completed = Vec::new();
    let mut errors = Vec::new();
    for entry in chosen {
        let result = match options {
            Some((root, _)) => move_file(lib, entry, root),
            None => write_tags(entry),
        };
        match result {
            Ok(mut result) => {
                result["id"] = entry["id"].clone();
                result["title"] = entry["title"].clone();
                completed.push(result);
            }
            Err(error) => errors.push(
                json!({"id": entry["id"], "title": entry["title"], "reason": format!("{error:#}")}),
            ),
        }
    }
    Ok(json!({"completed": completed, "errors": errors}))
}

fn relink_root(payload: &Value) -> Result<PathBuf> {
    let root = crate::library::path(&payload["root"])?.canonicalize()?;
    ensure!(root.is_dir(), "Choose the new music folder.");
    Ok(root)
}

fn path_parts(path: &str, windows: bool) -> Vec<String> {
    path.split(|character| character == '/' || windows && character == '\\')
        .filter(|part| !part.is_empty())
        .map(|part| part.nfc().case_fold().collect())
        .collect()
}

fn catalog_parts(path: &str) -> Vec<String> {
    path_parts(path, !path.starts_with('/'))
}

fn preview_relink(lib: &Library, payload: &Value, root: &Path) -> Result<Value> {
    let ids = payload["ids"]
        .as_array()
        .filter(|ids| !ids.is_empty() && ids.iter().all(Value::is_string))
        .context("Select one or more missing tracks.")?;
    let ids: HashSet<_> = ids.iter().filter_map(Value::as_str).collect();
    let paths = catalog_paths(lib)?;
    let indexed: HashSet<_> = paths
        .iter()
        .map(|(_, path)| normalized(Path::new(path)))
        .collect();
    let ids: Vec<_> = paths
        .iter()
        .filter_map(|(id, _)| ids.contains(id.as_str()).then_some(id.as_str()))
        .collect();
    let sources: Vec<_> = lib
        .tracks_by_id(&ids)?
        .into_iter()
        .map(public_track)
        .collect();
    let mut entries = Vec::new();
    let mut skipped = Vec::new();
    let mut ambiguous = Vec::new();
    let old_root = payload["oldRoot"]
        .as_str()
        .filter(|root| !root.trim().is_empty())
        .map(catalog_parts);
    let missing_names: HashSet<_> = sources
        .iter()
        .filter(|track| track["missing"] == true)
        .filter_map(|track| catalog_parts(track["path"].as_str()?).pop())
        .collect();
    let mut files = HashMap::<_, Vec<_>>::new();
    if !missing_names.is_empty() {
        for entry in walkdir::WalkDir::new(root).min_depth(1) {
            let entry = entry.with_context(|| format!("Could not scan {}.", root.display()))?;
            if !entry.file_type().is_file() || !crate::library::is_audio(entry.path()) {
                continue;
            }
            let Some(file_name) = entry.file_name().to_str() else {
                continue;
            };
            let name: String = file_name.nfc().case_fold().collect();
            if missing_names.contains(&name)
                && let Some(path) = entry.path().to_str()
            {
                let relative = entry
                    .path()
                    .strip_prefix(root)?
                    .to_str()
                    .unwrap_or_default();
                files
                    .entry(name)
                    .or_default()
                    .push((path.to_owned(), path_parts(relative, cfg!(windows))));
            }
        }
    }
    for track in sources {
        let source = string(&track["path"]);
        let parts = catalog_parts(&source);
        let skip = |reason| json!({"id": track["id"], "title": track["title"], "reason": reason});
        let relative = match old_root.as_deref() {
            Some(root) => {
                let Some(relative) = parts.strip_prefix(root).filter(|parts| !parts.is_empty())
                else {
                    skipped.push(skip(
                        "The original file is outside the previous music folder.",
                    ));
                    continue;
                };
                Some(relative)
            }
            None => None,
        };
        if track["missing"] != true {
            skipped.push(skip("The current audio file is available."));
            continue;
        }
        let Some(candidates) = parts.last().and_then(|name| files.get(name)) else {
            skipped.push(skip("No matching filename in the selected folder."));
            continue;
        };
        let score = |candidate: &[String]| {
            if let Some(relative) = relative {
                return (candidate == relative).then_some(relative.len());
            }
            Some(
                parts
                    .iter()
                    .rev()
                    .zip(candidate.iter().rev())
                    .take_while(|(a, b)| a == b)
                    .count(),
            )
        };
        let best = candidates
            .iter()
            .filter_map(|(_, parts)| score(parts))
            .max();
        let Some(best) = best else {
            skipped.push(skip("No file at the same relative path in the new folder."));
            continue;
        };
        let mut blocked = false;
        let mut ties = 0;
        let mut choices = Vec::new();
        for (destination, parts) in candidates {
            if score(parts) != Some(best) {
                continue;
            }
            ties += 1;
            let path = Path::new(destination);
            if indexed.contains(&normalized(path)) {
                blocked = true;
                continue;
            }
            if let Ok(signature) = stamp(path) {
                choices.push(
                    json!({"id": track["id"], "title": track["title"], "path": source,
                    "destination": destination, "stamp": signature}),
                );
            }
        }
        match choices.len() {
            0 => skipped.push(skip(if blocked {
                "The replacement file already belongs to another track."
            } else {
                "The replacement file could not be inspected."
            })),
            1 if ties == 1 => entries.extend(choices),
            _ => {
                choices.sort_by(|a, b| a["destination"].as_str().cmp(&b["destination"].as_str()));
                ambiguous.push(json!({"id": track["id"], "title": track["title"], "path": source,
                    "reason": "Multiple files share this filename and folder layout.", "choices": choices}));
            }
        }
    }
    let mut destinations = HashMap::new();
    for entry in &entries {
        *destinations
            .entry(normalized(Path::new(
                entry["destination"].as_str().unwrap_or_default(),
            )))
            .or_insert(0) += 1;
    }
    entries.retain(|entry| {
        let destination = normalized(Path::new(entry["destination"].as_str().unwrap_or_default()));
        if destinations[&destination] == 1 {
            return true;
        }
        ambiguous.push(
            json!({"id": entry["id"], "title": entry["title"], "path": entry["path"],
            "reason": "Several missing tracks point to the same replacement.", "choices": [entry]}),
        );
        false
    });
    Ok(json!({"entries": entries, "ambiguous": ambiguous, "skipped": skipped}))
}

fn apply_relink(lib: &Library, payload: &Value, root: &Path) -> Result<Value> {
    ensure!(
        payload["confirmed"] == true,
        "Confirm the paths before relinking."
    );
    let chosen = payload["entries"]
        .as_array()
        .filter(|items| !items.is_empty())
        .context("Preview and select tracks before relinking.")?;
    let fresh = preview_relink(lib, payload, root)?;
    let mut current = HashMap::<_, Vec<_>>::new();
    let alternatives = fresh["ambiguous"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|group| group["choices"].as_array().into_iter().flatten());
    for entry in fresh["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(alternatives)
    {
        if let Some(id) = entry["id"].as_str() {
            current.entry(id).or_default().push(entry);
        }
    }
    let mut seen = HashSet::new();
    ensure!(
        chosen.iter().all(|entry| entry["id"].as_str().is_some_and(
            |id| seen.insert(id) && current.get(id).is_some_and(|fresh| fresh.contains(&entry))
        )),
        "The missing tracks or replacement files have changed. Refresh the preview."
    );
    let mut destinations = HashSet::new();
    ensure!(
        chosen.iter().all(|entry| entry["destination"]
            .as_str()
            .is_some_and(|path| destinations.insert(normalized(Path::new(path))))),
        "Each replacement file can be used by only one track."
    );
    lib.commit_relinks(chosen, root)
}

pub fn dispatch(lib: &Library, action: &str, payload: &Value) -> Result<Value> {
    match action {
        "previewTagWrite" => preview(lib, payload, None),
        "applyTagWrite" => apply(lib, payload, None),
        "previewOrganize" | "applyOrganize" => {
            let (root, fields) = organize_options(payload)?;
            let options = Some((root.as_path(), fields));
            if action == "previewOrganize" {
                preview(lib, payload, options)
            } else {
                apply(lib, payload, options)
            }
        }
        "previewRelink" => preview_relink(lib, payload, &relink_root(payload)?),
        "applyRelink" => apply_relink(lib, payload, &relink_root(payload)?),
        _ => bail!("Unknown file tool: {action}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(lib: &Library, source: &Path, fields: Value) -> Result<Value> {
        let mut item = fields;
        item["path"] = json!(source);
        lib.dispatch("importLibraryData", &json!({"tracks": [item]}))?;
        let tracks = lib.dispatch("listTracks", &json!({}))?;
        tracks
            .as_array()
            .into_iter()
            .flatten()
            .find(|track| track["path"] == json!(source))
            .cloned()
            .context("track missing")
    }

    #[test]
    fn file_moves_revalidate_the_preview_and_preserve_undo_history() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let lib = Library::open(&base.join("catalog.sqlite"))?;
        let original = base.join("original.wav");
        let root = base.join("Organized");
        fs::create_dir(&root)?;
        fs::write(&original, b"example track file bytes")?;
        let track = track(
            &lib,
            &original,
            json!({"title": "Cut / Three", "artist": "Copper", "album": "Spring"}),
        )?;
        lib.dispatch(
            "updateTrack",
            &json!({"id": track["id"], "changes": {"genre": "House"}}),
        )?;
        let list = lib.dispatch(
            "createPlaylist",
            &json!({"name": "Set", "trackIds": [track["id"]]}),
        )?;
        let preview = dispatch(
            &lib,
            "previewOrganize",
            &json!({"ids": [track["id"]], "root": root}),
        )?;
        let destination = root
            .join("Copper")
            .join("Spring")
            .join("Copper - Cut _ Three.wav");
        assert_eq!(preview["entries"][0]["destination"], json!(destination));
        let plan = json!({"confirmed": true, "entries": preview["entries"], "root": root});

        fs::create_dir_all(destination.parent().unwrap())?;
        fs::write(&destination, b"collision")?;
        assert!(dispatch(&lib, "applyOrganize", &plan).is_err());
        assert_eq!(fs::read(&destination)?, b"collision");
        assert_eq!(fs::read(&original)?, b"example track file bytes");
        fs::remove_file(&destination)?;

        let result = dispatch(&lib, "applyOrganize", &plan)?;
        assert_eq!(result["errors"], json!([]));
        assert!(!original.exists());
        assert_eq!(fs::read(&destination)?, b"example track file bytes");
        assert_eq!(
            lib.dispatch("state", &json!({}))?["playlists"][0]["trackIds"],
            list["trackIds"]
        );
        lib.dispatch("undo", &json!({}))?;
        lib.dispatch("undo", &json!({}))?;
        assert_eq!(
            lib.dispatch("getTrack", &json!({"id": track["id"]}))?["path"],
            json!(destination)
        );
        Ok(())
    }

    #[test]
    fn relink_supports_explicit_ties_and_a_relative_root_remap() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let lib = Library::open(&base.join("catalog.sqlite"))?;
        let old_root = base.join("Old Drive");
        let root = base.join("New Drive");
        let source = old_root.join("Set/Cut.wav");
        let exact = root.join("Set/Cut.wav");
        let alternate = root.join("Archive/Set/Cut.wav");
        for path in [&exact, &alternate] {
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, b"test audio")?;
        }
        let original = track(&lib, &source, json!({"title": "Cut"}))?;
        let ids = json!([original["id"]]);
        let preview = dispatch(&lib, "previewRelink", &json!({"ids": ids, "root": root}))?;
        assert_eq!(preview["entries"], json!([]));
        let choices = preview["ambiguous"][0]["choices"].as_array().unwrap();
        assert_eq!(choices.len(), 2);

        let remap = dispatch(
            &lib,
            "previewRelink",
            &json!({"ids": ids, "root": root, "oldRoot": old_root}),
        )?;
        assert_eq!(remap["ambiguous"], json!([]));
        assert_eq!(remap["entries"][0]["destination"], json!(exact));

        let chosen = choices
            .iter()
            .find(|entry| entry["destination"] == json!(alternate))
            .unwrap();
        let apply = |chosen: &Value| {
            dispatch(
                &lib,
                "applyRelink",
                &json!({"ids": ids, "root": root, "entries": [chosen], "confirmed": true}),
            )
        };
        fs::write(&alternate, b"changed after preview")?;
        assert!(apply(chosen).is_err());
        let fresh = dispatch(&lib, "previewRelink", &json!({"ids": ids, "root": root}))?;
        let chosen = fresh["ambiguous"][0]["choices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["destination"] == json!(alternate))
            .unwrap();
        let result = apply(chosen)?;
        assert_eq!(result["completed"][0]["path"], json!(alternate));
        Ok(())
    }

    #[test]
    fn tag_writes_keep_a_byte_exact_backup_and_reject_invalid_audio() -> Result<()> {
        use std::process::Command;
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let lib = Library::open(&base.join("catalog.sqlite"))?;
        for (fixture, extension) in [
            ("original", "mp3"),
            ("legacy-comment", "mp3"),
            ("original", "flac"),
            ("original", "m4a"),
        ] {
            let source = base.join(format!("{fixture}.{extension}"));
            let comment = if fixture == "legacy-comment" {
                "comment="
            } else {
                "comment=Keep these notes."
            };
            let generated = Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=440:duration=0.15",
                    "-metadata",
                    "title=Original",
                    "-metadata",
                    comment,
                ])
                .arg(&source)
                .output()?;
            assert!(
                generated.status.success(),
                "{}",
                String::from_utf8_lossy(&generated.stderr)
            );
            if fixture == "legacy-comment" {
                // Older FFmpeg versions wrote MP3 comments as TXXX frames.
                let audio = lofty::read_from_path(&source)?;
                let mut id3 =
                    Id3v2Tag::from(audio.primary_tag().context("missing MP3 tags")?.clone());
                id3.insert_user_text("comment".into(), "Keep these notes.".into());
                id3.save_to_path(&source, WriteOptions::default())?;
            }
            let bytes = fs::read(&source)?;
            let track = track(
                &lib,
                &source,
                json!({"title": "Edited É", "artist": "New Artist",
                "bpm": 126, "key": "8A", "year": 2024, "trackNumber": 12,
                "tags": ["Party Rap", "Singalong"], "rating": 4}),
            )?;
            let preview = dispatch(&lib, "previewTagWrite", &json!({"ids": [track["id"]]}))?;
            let result = dispatch(
                &lib,
                "applyTagWrite",
                &json!({"confirmed": true, "entries": preview["entries"]}),
            )?;
            assert_eq!(result["errors"], json!([]), "{extension}");
            let backup = result["completed"][0]["backup"]
                .as_str()
                .context("backup missing")?;
            assert_eq!(fs::read(backup)?, bytes);
            let fields = audio::metadata(&source);
            for (key, expected) in [
                ("title", json!("Edited É")),
                ("key", json!("8A")),
                ("year", json!(2024)),
            ] {
                assert_eq!(fields[key], expected, "{extension} {key}: {fields}");
            }
            assert_eq!(fields["trackNumber"].as_f64(), Some(12.0));
            assert_eq!(fields["bpm"].as_f64(), Some(126.0));

            let payload = json!({"ids": [track["id"]], "rekordboxComments": true});
            let preview = dispatch(&lib, "previewTagWrite", &payload)?;
            let comment = "Keep these notes.\n\nParty Rap, Singalong · Rating: 4/5\u{2063}\u{2063}";
            assert_eq!(
                preview["entries"][0]["tags"],
                json!({"comment": comment}),
                "{extension}"
            );
            let result = dispatch(
                &lib,
                "applyTagWrite",
                &json!({"confirmed": true, "rekordboxComments": true, "entries": preview["entries"]}),
            )?;
            assert_eq!(result["errors"], json!([]), "{extension}");
            let reread = lofty::read_from_path(&source)?;
            let tag = reread.primary_tag().context("missing file tags")?;
            assert_eq!(tag.comment().as_deref(), Some(comment), "{extension}");
            assert_eq!(tag.title().as_deref(), Some("Edited É"), "{extension}");
            let repeated = dispatch(&lib, "previewTagWrite", &payload)?;
            assert_eq!(repeated["entries"], json!([]), "{extension}");
        }

        let corrupt = base.join("bad.mp3");
        fs::write(&corrupt, b"corrupt audio file")?;
        let track = track(&lib, &corrupt, json!({"title": "Unusable"}))?;
        let preview = dispatch(&lib, "previewTagWrite", &json!({"ids": [track["id"]]}))?;
        let result = dispatch(
            &lib,
            "applyTagWrite",
            &json!({"confirmed": true, "entries": preview["entries"]}),
        )?;
        assert_eq!(result["completed"], json!([]));
        assert_eq!(result["errors"].as_array().unwrap().len(), 1);
        assert_eq!(fs::read(&corrupt)?, b"corrupt audio file");
        Ok(())
    }

    #[test]
    fn rekordbox_comment_replaces_only_the_openlib_annotation() {
        let initial = rekordbox_comment(
            &json!({"tags": ["Groove"]}),
            "Notes\n\nOpenLib DJ: Tags: Chill · Rating: 1/5",
        );
        assert_eq!(initial, "Notes\n\nGroove\u{2063}\u{2063}");
        let edited = rekordbox_comment(&json!({"rating": 5}), &initial);
        assert_eq!(edited, "Notes\n\nRating: 5/5\u{2063}\u{2063}");
        assert_eq!(rekordbox_comment(&json!({}), &edited), "Notes");
        assert_eq!(
            rekordbox_comment(&json!({}), "Personal notes\n\nGroove"),
            "Personal notes\n\nGroove"
        );
        assert!(rekordbox_comment(&json!({}), "OpenLib DJ: Rating: 5/5").is_empty());
    }
}
