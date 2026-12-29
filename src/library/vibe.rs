//! Vibes: what tracks sound like, the scale that turns it into words, vibes the user teaches by
//! example, and genres the library itself suggests.
//!
//! As with energy, what was heard stays out of the track rows: undo cannot bring back an old
//! analysis, and analysis cannot touch what the user set.

use super::beat_cache::signature_bytes;
use super::energy::{decode_signature, location, same_file};
use super::*;
use crate::audio::{media_file_signature, vibe as listener};
use crate::sound::{self, Custom, Heard, Labelled, Learned, Scale, Scores, Vibe};
use crate::suggest::credit;
use crate::vibe_model::VibeModel;
use rusqlite::types::Value as Sql;
use serde::{Deserialize, Serialize};
use std::sync::{LazyLock, Mutex, PoisonError, Weak};

pub(super) const ACTIONS: &[&str] = &[
    "analyzeVibes",
    "cancelVibes",
    "vibeScale",
    "fitVibeScale",
    "resetVibeScale",
    "customVibes",
    "saveCustomVibe",
    "renameCustomVibe",
    "deleteCustomVibe",
    "previewCustomVibe",
    "suggestGenres",
    "vibeModel",
    #[cfg(debug_assertions)]
    "rehearseVibes",
];

/// `vibe_state` holds a token that every write to what vibes depend on replaces, so that
/// `Memory` is never older than the database, whichever connection wrote and whether or not a
/// write was taken back.
pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS track_vibes (
    track_id TEXT PRIMARY KEY, source_path TEXT NOT NULL, signature BLOB NOT NULL,
    extractor INTEGER NOT NULL, vector BLOB NOT NULL, coverage REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS custom_vibes (id TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS vibe_state (id INTEGER PRIMARY KEY CHECK (id = 1), token BLOB NOT NULL);
INSERT OR IGNORE INTO vibe_state VALUES (1, randomblob(16));
CREATE TRIGGER IF NOT EXISTS delete_track_vibes AFTER DELETE ON tracks
BEGIN DELETE FROM track_vibes WHERE track_id = OLD.id; END;
CREATE TRIGGER IF NOT EXISTS added_track_vibes AFTER INSERT ON track_vibes
BEGIN UPDATE vibe_state SET token = randomblob(16); END;
CREATE TRIGGER IF NOT EXISTS changed_track_vibes AFTER UPDATE ON track_vibes
BEGIN UPDATE vibe_state SET token = randomblob(16); END;
CREATE TRIGGER IF NOT EXISTS deleted_track_vibes AFTER DELETE ON track_vibes
BEGIN UPDATE vibe_state SET token = randomblob(16); END;
CREATE TRIGGER IF NOT EXISTS added_custom_vibe AFTER INSERT ON custom_vibes
BEGIN UPDATE vibe_state SET token = randomblob(16); END;
CREATE TRIGGER IF NOT EXISTS changed_custom_vibe AFTER UPDATE ON custom_vibes
BEGIN UPDATE vibe_state SET token = randomblob(16); END;
CREATE TRIGGER IF NOT EXISTS deleted_custom_vibe AFTER DELETE ON custom_vibes
BEGIN UPDATE vibe_state SET token = randomblob(16); END;
";

const SCALE: &str = "vibeScale.v1";
/// Fewer tracks than this say little about a library.
const FIT_FROM: usize = 40;
const MODEL: &str = "Models/clap-music-1.onnx";
const EXAMPLES: std::ops::RangeInclusive<usize> = 3..=50;
/// `Heard` keeps them as bits of one number.
const MAX_CUSTOM: usize = 50;
const MAX_NAME: usize = 100;
const SHOWN: usize = 20;
/// Genre suggestions need a library that has genres.
const LABELLED: usize = 30;
const SUPPORT: usize = 3;
const NOTHING_IN_COMMON: &str = "These tracks have nothing in common to learn from.";

/// The model was not downloaded yet, so nothing can be analysed.
#[derive(Debug)]
pub struct VibeModelMissing;

impl VibeModelMissing {
    pub const CODE: &str = "vibeModelMissing";
}

impl std::fmt::Display for VibeModelMissing {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Download the vibe model first. Without it OpenLib cannot listen.")
    }
}

impl std::error::Error for VibeModelMissing {}

struct Row {
    path: String,
    signature: Option<FileSignature>,
    heard: Arc<Heard>,
}

/// Everything about vibes that is stored, decoded.
pub(super) struct Known {
    token: Vec<u8>,
    scale: Scale,
    rows: HashMap<String, Row>,
    /// By name.
    pub(super) customs: Vec<Custom>,
}

/// Keeps what was last decoded. It belongs to a `Library` and its clones.
#[derive(Default)]
pub(super) struct Memory(Mutex<Option<Arc<Known>>>);

/// The memories of the open libraries by catalog, for the many functions that only get a
/// connection.
static OPEN: LazyLock<Mutex<HashMap<String, Weak<Memory>>>> = LazyLock::new(Mutex::default);

impl Memory {
    /// The memory for the catalog of this connection, new if no library has it open.
    pub(super) fn of(db: &Connection) -> Arc<Self> {
        let mut open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
        open.retain(|_, memory| memory.strong_count() > 0);
        let Some(path) = db.path() else {
            return Arc::default();
        };
        if let Some(memory) = open.get(path).and_then(Weak::upgrade) {
            return memory;
        }
        let memory = Arc::default();
        open.insert(path.to_owned(), Arc::downgrade(&memory));
        memory
    }
}

pub(super) fn known(db: &Connection) -> Result<Arc<Known>> {
    let token: Vec<u8> = db.query_row("SELECT token FROM vibe_state", [], |row| row.get(0))?;
    let memory = Memory::of(db);
    let kept = || memory.0.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = kept().as_ref().filter(|known| known.token == token) {
        return Ok(Arc::clone(known));
    }
    let known = Arc::new(Known::load(db, token)?);
    *kept() = Some(Arc::clone(&known));
    Ok(known)
}

impl Known {
    fn load(db: &Connection, token: Vec<u8>) -> Result<Self> {
        let scale = saved_scale(db)?.map_or_else(Scale::standard, |(scale, _)| scale);
        let customs: Vec<_> = custom_vibes(db)?.iter().map(CustomVibe::compared).collect();
        let mut query = db.prepare(
            "SELECT track_id, source_path, signature, vector FROM track_vibes WHERE extractor = ?",
        )?;
        let rows = query
            .query_map([listener::EXTRACTOR], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                    row.get::<_, Vec<u8>>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let rows = rows
            .into_par_iter()
            .filter_map(|(id, path, signature, vector)| {
                let vector = sound::from_bytes(&vector)?;
                let heard = Arc::new(Heard::new(&id, &vector, &scale, &customs));
                let signature = decode_signature(&signature);
                Some((
                    id,
                    Row {
                        path,
                        signature,
                        heard,
                    },
                ))
            })
            .collect();
        Ok(Self {
            token,
            scale,
            rows,
            customs,
        })
    }

    /// What was heard in this file, if it is still the same.
    fn heard(&self, id: &str, path: &str, signature: Option<FileSignature>) -> Option<&Arc<Heard>> {
        let row = self.rows.get(id)?;
        same_file((&row.path, row.signature), path, signature).then_some(&row.heard)
    }

    /// The ids of the vibes a track has: by axis, then the user's own by name.
    fn vibes<'a>(&'a self, heard: &'a Heard) -> impl Iterator<Item = &'a str> {
        let customs = self.customs.iter().enumerate();
        let customs = customs.filter(|(index, _)| heard.has_custom(*index));
        let poles = sound::poles(&heard.positions).map(|pole| -> &'a str { pole });
        poles.chain(customs.map(|(_, custom)| custom.id.as_str()))
    }

    /// Adds what is known to a track as the app reads it, null where that is nothing.
    pub(super) fn publish(&self, track: &mut Value, signature: Option<FileSignature>) {
        let heard = track["id"]
            .as_str()
            .and_then(|id| self.heard(id, track["path"].as_str().unwrap_or_default(), signature));
        let (vibes, positions) = match heard {
            Some(heard) => (
                Value::Array(self.vibes(heard).map(Value::from).collect()),
                json!(heard.positions),
            ),
            None => (Value::Null, Value::Null),
        };
        track["vibes"] = vibes;
        track["vibePositions"] = positions;
    }

    /// What was heard in a track that `publish` gave positions.
    pub(super) fn published(&self, track: &Value) -> Option<Arc<Heard>> {
        if track["vibePositions"].is_null() {
            return None;
        }
        Some(Arc::clone(&self.rows.get(track["id"].as_str()?)?.heard))
    }
}

/// Smart rules ask whether a track has a vibe. One that was deleted is had by none.
pub(super) fn check_rule(rule: &Value) -> Result<()> {
    match rule["operator"].as_str() {
        Some("empty" | "notEmpty") => Ok(()),
        Some("contains" | "is" | "isNot") => {
            ensure!(
                rule["value"].as_str().and_then(Vibe::parse).is_some(),
                "Choose a vibe for the rule."
            );
            Ok(())
        }
        _ => bail!("A vibe rule says that a track has a vibe or does not have it."),
    }
}

/// The fields of a stored track that are needed here.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Fields {
    title: Value,
    artist: Value,
    genre: Value,
    archived: Value,
    incoming: Value,
}

struct Track {
    id: String,
    fields: Fields,
    /// Still to be reviewed.
    incoming: bool,
    /// Not incoming, and the file is there.
    available: bool,
    heard: Option<Arc<Heard>>,
}

/// Every track that is not archived. An archived copy must not count, or vote, twice.
fn tracks(db: &Connection, known: &Known) -> Result<Vec<Track>> {
    let mut query = db.prepare("SELECT id, path, data FROM tracks ORDER BY rowid")?;
    let rows = query
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<Vec<(String, String, String)>>>()?;
    rows.into_par_iter()
        .map(|(id, path, data)| {
            let fields: Fields =
                serde_json::from_str(&data).context("A track could not be read.")?;
            if truthy(&fields.archived) {
                return Ok(None);
            }
            let signature = media_file_signature(Path::new(&path));
            let incoming = truthy(&fields.incoming);
            Ok(Some(Track {
                incoming,
                available: signature.is_some() && !incoming,
                heard: known.heard(&id, &path, signature).cloned(),
                id,
                fields,
            }))
        })
        .filter_map(Result::transpose)
        .collect()
}

/// The scale fitted to this library and what was stored with it. One that cannot be read, or
/// is for another extractor, counts as none.
fn saved_scale(db: &Connection) -> Result<Option<(Scale, Value)>> {
    let text = db
        .query_row("SELECT value FROM settings WHERE key = ?", [SCALE], |row| {
            row.get::<_, Sql>(0)
        })
        .optional()?;
    let Some(Sql::Text(text)) = text else {
        return Ok(None);
    };
    let read = |saved: Value| {
        let scale = Scale {
            median: serde_json::from_value(saved["median"].clone()).ok()?,
            spread: serde_json::from_value(saved["spread"].clone()).ok()?,
        };
        (saved["extractor"] == listener::EXTRACTOR && scale.valid()).then_some((scale, saved))
    };
    Ok(serde_json::from_str(&text).ok().and_then(read))
}

fn save_scale(db: &Connection, saved: Option<&Value>) -> Result<()> {
    match saved {
        Some(saved) => set_setting(db, SCALE, saved)?,
        None => {
            db.execute("DELETE FROM settings WHERE key = ?", [SCALE])?;
        }
    }
    // Settings have no trigger of their own.
    db.execute("UPDATE vibe_state SET token = randomblob(16)", [])?;
    Ok(())
}

/// How many tracks have each pole, as `[low, high]` by axis.
fn pole_counts(tracks: &[Scores], scale: &Scale) -> [[usize; 2]; sound::AXES] {
    let mut counts = [[0; 2]; sound::AXES];
    for scores in tracks {
        for (count, position) in counts.iter_mut().zip(scale.positions(scores)) {
            count[0] += usize::from(sound::has_pole(position, -1));
            count[1] += usize::from(sound::has_pole(position, 1));
        }
    }
    counts
}

fn analysed(db: &Connection, known: &Known) -> Result<Vec<Scores>> {
    let tracks = tracks(db, known)?.into_iter();
    Ok(tracks
        .filter_map(|track| Some(track.heard?.scores))
        .collect())
}

fn describe_scale(db: &Connection) -> Result<Value> {
    let known = known(db)?;
    let tracks = analysed(db, &known)?;
    let saved = saved_scale(db)?.map(|(_, saved)| saved).unwrap_or_default();
    let counts = pole_counts(&tracks, &known.scale);
    let axes = sound::SCALE.iter().enumerate().map(|(index, axis)| {
        json!({
            "id": axis.id, "low": axis.low, "high": axis.high, "counts": counts[index],
            "median": known.scale.median[index], "spread": known.scale.spread[index],
        })
    });
    Ok(json!({
        "fitted": !saved.is_null(), "fittedAt": saved["fittedAt"], "fittedTo": saved["tracks"],
        "analyzed": tracks.len(), "needed": FIT_FROM, "axes": axes.collect::<Vec<_>>(),
    }))
}

fn fit_scale(db: &Connection, apply: bool) -> Result<Value> {
    let known = known(db)?;
    let tracks = analysed(db, &known)?;
    let possible = tracks.len() >= FIT_FROM;
    let problem = format!(
        "Analyze at least {FIT_FROM} tracks first. This library has {}.",
        tracks.len()
    );
    ensure!(!apply || possible, "{problem}");
    let new = if possible {
        Scale::fit(&tracks)
    } else {
        known.scale.clone()
    };
    if apply {
        let saved = json!({
            "extractor": listener::EXTRACTOR, "median": new.median, "spread": new.spread,
            "tracks": tracks.len(), "fittedAt": chrono::Utc::now().to_rfc3339(),
        });
        save_scale(db, Some(&saved))?;
    }
    let (before, after) = (
        pole_counts(&tracks, &known.scale),
        pole_counts(&tracks, &new),
    );
    let axes = sound::SCALE.iter().enumerate().map(|(index, axis)| {
        json!({
            "id": axis.id, "low": axis.low, "high": axis.high,
            "before": before[index], "after": after[index],
        })
    });
    Ok(json!({
        "applied": apply, "possible": possible, "problem": (!possible).then_some(problem),
        "analyzed": tracks.len(), "needed": FIT_FROM, "axes": axes.collect::<Vec<_>>(),
    }))
}

#[derive(Clone, Serialize, Deserialize)]
struct Example {
    id: String,
    /// What the track was called when the vibe was saved.
    title: String,
    /// Kept, so that the vibe can be saved again after the track left the library.
    #[serde(with = "encoded")]
    unit: Vec<f32>,
}

/// A vibe as it is stored. Centre and cut are only worked out when it is saved: it must not
/// drift while its examples are deleted, moved or analysed again.
#[derive(Clone, Serialize, Deserialize)]
struct CustomVibe {
    id: String,
    name: String,
    extractor: i64,
    #[serde(with = "encoded")]
    centre: Vec<f32>,
    cut: f64,
    agreement: f64,
    examples: Vec<Example>,
}

/// Unit vectors in JSON.
mod encoded {
    use super::{Engine, STANDARD, sound};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(vector: &[f32], to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&STANDARD.encode(sound::to_bytes(vector)))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<f32>, D::Error> {
        let bytes = STANDARD
            .decode(String::deserialize(from)?)
            .map_err(D::Error::custom)?;
        sound::from_bytes(&bytes).ok_or_else(|| D::Error::custom("not a vector"))
    }
}

fn custom_name(value: &Value) -> Result<String> {
    let name = value.as_str().map(tidy_name).unwrap_or_default();
    ensure!(!name.is_empty(), "Enter a name for the vibe.");
    ensure!(
        name.chars().count() <= MAX_NAME,
        "A vibe name can hold at most {MAX_NAME} characters."
    );
    // The filter takes several names with commas between them.
    ensure!(!name.contains(','), "A vibe name cannot have a comma.");
    Ok(name)
}

fn tidy_name(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl CustomVibe {
    /// None for one that no save would have written.
    fn read(id: &str, data: &str) -> Option<Self> {
        let vibe: Self = serde_json::from_str(data).ok()?;
        (vibe.id == id
            && matches!(Vibe::parse(id), Some(Vibe::Custom(_)))
            && custom_name(&json!(vibe.name)).is_ok_and(|name| name == vibe.name)
            && (sound::LOWEST_CUT..=1.001).contains(&vibe.cut)
            && (-1.001..=1.001).contains(&vibe.agreement)
            && EXAMPLES.contains(&vibe.examples.len())
            && sound::is_unit(&vibe.centre)
            && vibe
                .examples
                .iter()
                .all(|example| sound::is_unit(&example.unit))
            && HashSet::<_>::from_iter(vibe.examples.iter().map(|example| &example.id)).len()
                == vibe.examples.len())
        .then_some(vibe)
    }

    fn current(&self) -> bool {
        self.extractor == listener::EXTRACTOR
    }

    fn compared(&self) -> Custom {
        Custom {
            id: self.id.clone(),
            name: self.name.clone(),
            centre: self.current().then(|| self.centre.clone()),
            cut: self.cut,
            examples: self
                .examples
                .iter()
                .map(|example| example.id.clone())
                .collect(),
        }
    }
}

/// The names of the user's own vibes by id.
pub(super) fn custom_names(db: &Connection) -> Result<HashMap<String, String>> {
    Ok(custom_vibes(db)?
        .into_iter()
        .map(|vibe| (vibe.id, vibe.name))
        .collect())
}

/// By name.
fn custom_vibes(db: &Connection) -> Result<Vec<CustomVibe>> {
    let mut query = db.prepare("SELECT id, data FROM custom_vibes ORDER BY rowid LIMIT ?")?;
    let rows = query.query_map([MAX_CUSTOM as i64], |row| {
        Ok((row.get::<_, Sql>(0)?, row.get::<_, Sql>(1)?))
    })?;
    let mut vibes = Vec::new();
    for row in rows {
        // One that cannot be read must not keep the library from opening.
        if let (Sql::Text(id), Sql::Text(data)) = row? {
            vibes.extend(CustomVibe::read(&id, &data));
        }
    }
    vibes.sort_by_cached_key(|vibe| (fold(&vibe.name), vibe.id.clone()));
    Ok(vibes)
}

fn check_name(vibes: &[CustomVibe], name: &str, but: Option<&str>) -> Result<()> {
    let taken = vibes
        .iter()
        .find(|vibe| but != Some(&vibe.id) && fold(&vibe.name) == fold(name));
    match taken {
        Some(vibe) => bail!("There is already a vibe called “{}”.", vibe.name),
        None => Ok(()),
    }
}

fn show_customs(db: &Connection) -> Result<Value> {
    let known = known(db)?;
    let vibes = custom_vibes(db)?;
    if vibes.is_empty() {
        return Ok(json!({"vibes": []}));
    }
    let tracks = tracks(db, &known)?;
    let count = |id: &str| {
        let index = known.customs.iter().position(|custom| custom.id == id);
        let heard = tracks.iter().filter_map(|track| track.heard.as_ref());
        index.map_or(0, |index| {
            heard.filter(|heard| heard.has_custom(index)).count()
        })
    };
    let mut query =
        db.prepare("SELECT path, json_extract(data, '$.title') FROM tracks WHERE id = ?")?;
    let mut shown = Vec::new();
    for vibe in &vibes {
        let mut examples = Vec::new();
        for example in &vibe.examples {
            let stored: Option<(String, Sql)> = query
                .query_row([&example.id], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()?;
            let heard = stored.as_ref().is_some_and(|(path, _)| {
                known
                    .heard(&example.id, path, media_file_signature(Path::new(path)))
                    .is_some()
            });
            let in_library = stored.is_some();
            let title = match stored {
                Some((_, Sql::Text(title))) => title,
                _ => example.title.clone(),
            };
            examples.push(json!({
                "id": example.id, "title": title, "inLibrary": in_library,
                // Its sound is kept with the vibe, so only a new extractor makes it useless.
                "counts": vibe.current() || heard,
            }));
        }
        shown.push(json!({
            "id": vibe.id, "name": vibe.name, "examples": examples, "tracks": count(&vibe.id),
            "agreement": vibe.agreement, "outdated": !vibe.current(),
        }));
    }
    Ok(json!({"vibes": shown}))
}

/// The examples a vibe would be learned from. `old` lends the sound of those that left.
fn examples(
    db: &Connection,
    known: &Known,
    ids: &Value,
    old: Option<&CustomVibe>,
) -> Result<Vec<Example>> {
    let ids = unique_ids(list(ids, "Track IDs")?)?;
    ensure!(
        EXAMPLES.contains(&ids.len()),
        "Choose {} to {} example tracks.",
        EXAMPLES.start(),
        EXAMPLES.end()
    );
    let mut query =
        db.prepare("SELECT path, json_extract(data, '$.title') FROM tracks WHERE id = ?")?;
    let (mut found, mut unheard) = (Vec::new(), Vec::new());
    for id in ids {
        let track: Option<(String, Sql)> = query
            .query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let kept = old
            .filter(|old| old.current())
            .and_then(|old| old.examples.iter().find(|example| example.id == id));
        let Some((path, title)) = track else {
            found.push(kept.context("Track no longer exists.")?.clone());
            continue;
        };
        let title = match title {
            Sql::Text(title) => title.trim().to_owned(),
            _ => String::new(),
        };
        let unit = known
            .heard(id, &path, media_file_signature(Path::new(&path)))
            .map(|heard| &heard.unit)
            .or(kept.map(|kept| &kept.unit));
        match unit {
            Some(unit) => found.push(Example {
                id: id.to_owned(),
                title,
                unit: unit.clone(),
            }),
            None if title.is_empty() => unheard.push("an untitled track".to_owned()),
            None => unheard.push(format!("“{title}”")),
        }
    }
    if let Some(first) = unheard.first() {
        let more = match unheard.len() - 1 {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        bail!("Analyze {first}{more} first. A vibe is learned from how its examples sound.");
    }
    Ok(found)
}

fn learn(examples: &[Example]) -> Learned {
    let units: Vec<_> = examples
        .iter()
        .map(|example| example.unit.as_slice())
        .collect();
    Learned::from(&units)
}

/// With an `id`, for a vibe that is being changed.
fn preview_custom(db: &Connection, payload: &Value) -> Result<Value> {
    let known = known(db)?;
    let vibes = custom_vibes(db)?;
    let old = match &payload["id"] {
        Value::Null => None,
        value => Some(find(&vibes, value)?),
    };
    let examples = examples(db, &known, &payload["trackIds"], old)?;
    let learned = learn(&examples);
    ensure!(sound::valid(&learned.centre), NOTHING_IN_COMMON);
    let chosen: HashSet<_> = examples.iter().map(|example| &example.id).collect();
    let mut having: Vec<_> = tracks(db, &known)?
        .into_iter()
        .filter_map(|track| {
            let cosine = sound::dot(&track.heard.as_ref()?.unit, &learned.centre);
            let example = chosen.contains(&track.id);
            (example || cosine >= learned.cut).then_some((cosine, example, track))
        })
        .collect();
    having.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.2.id.cmp(&b.2.id)));
    // With `others` the examples are counted, but not listed.
    let listed = having.iter().filter(|having| payload["others"] != true || !having.1);
    let first = listed.take(SHOWN).map(|(_, example, track)| {
        json!({
            "id": track.id, "title": text(&track.fields.title),
            "artist": text(&track.fields.artist), "example": example,
        })
    });
    let unlike = learned.unlike().map(|index| &examples[index]);
    Ok(json!({
        "tracks": first.collect::<Vec<_>>(), "count": having.len(),
        "agreement": learned.agreement(),
        "unlike": unlike
            .map(|example| json!({"id": example.id, "title": example.title}))
            .collect::<Vec<_>>(),
    }))
}

fn find<'a>(vibes: &'a [CustomVibe], value: &Value) -> Result<&'a CustomVibe> {
    let id = id(value)?;
    vibes
        .iter()
        .find(|vibe| vibe.id == id)
        .context("That vibe no longer exists.")
}

/// Every change is one step in the history of the library, like an edit of a playlist.
fn edit_custom(db: &Connection, action: &str, payload: &Value) -> Result<Value> {
    let vibes = custom_vibes(db)?;
    let old = match (action, &payload["id"]) {
        ("saveCustomVibe", Value::Null) => None,
        (_, value) => Some(find(&vibes, value)?),
    };
    let old_id = old.map(|old| old.id.as_str());
    let new = match action {
        "deleteCustomVibe" => None,
        "renameCustomVibe" => {
            let mut vibe = find(&vibes, &payload["id"])?.clone();
            vibe.name = custom_name(&payload["name"])?;
            Some(vibe)
        }
        _ => {
            let name = custom_name(&payload["name"])?;
            ensure!(
                old.is_some() || vibes.len() < MAX_CUSTOM,
                "You can save at most {MAX_CUSTOM} vibes."
            );
            let examples = examples(db, &*known(db)?, &payload["trackIds"], old)?;
            let learned = learn(&examples);
            ensure!(sound::valid(&learned.centre), NOTHING_IN_COMMON);
            Some(CustomVibe {
                id: old_id.map_or_else(
                    || format!("{}{}", sound::CUSTOM, uuid::Uuid::new_v4().simple()),
                    str::to_owned,
                ),
                name,
                extractor: listener::EXTRACTOR,
                agreement: learned.agreement(),
                centre: learned.centre,
                cut: learned.cut,
                examples,
            })
        }
    };
    if let Some(new) = &new {
        check_name(&vibes, &new.name, old_id)?;
    }
    let mut changes = Vec::new();
    let before = old_id.map(|id| require(db, CustomVibes, id)).transpose()?;
    let after = new.as_ref().map(serde_json::to_value).transpose()?;
    record(
        db,
        &mut changes,
        CustomVibes,
        before.as_ref(),
        after.as_ref(),
    )?;
    history(db, &changes)?;
    let mut shown = show_customs(db)?;
    match (&new, old) {
        (Some(new), _) => shown["savedId"] = json!(new.id),
        (None, Some(old)) => {
            shown["deletedId"] = json!(old.id);
            shown["usedBy"] = json!(uses(db, &old.id)?);
        }
        (None, None) => {}
    }
    Ok(shown)
}

/// What still asks for a vibe: smart playlists, presets and the remembered options.
fn uses(db: &Connection, vibe: &str) -> Result<Vec<Value>> {
    let mut found = Vec::new();
    for playlist in rows(db, Playlists)? {
        let rules = playlist["smartRules"].as_array().into_iter().flatten();
        if rules
            .into_iter()
            .any(|rule| rule["field"] == "vibes" && rule["value"] == vibe)
        {
            found.push(json!({"kind": "playlist", "id": playlist["id"], "name": playlist["name"]}));
        }
    }
    found.extend(suggest::vibe_uses(db, vibe));
    Ok(found)
}

/// Genres for tracks without one, from tracks that sound alike and have one. Changes nothing:
/// `update` is what `updateTrackChanges` takes to apply a suggestion.
fn suggest_genres(db: &Connection) -> Result<Value> {
    let known = known(db)?;
    let tracks = tracks(db, &known)?;
    let mut genres = HashMap::<String, usize>::new();
    let mut spellings = Vec::<HashMap<String, usize>>::new();
    let mut artists = HashMap::<String, usize>::new();
    let (mut labelled, mut names) = (Vec::new(), Vec::new());
    let (mut open, mut unheard) = (Vec::new(), 0);
    for track in &tracks {
        let genre = tidy_name(&text(&track.fields.genre));
        if genre.is_empty() {
            match &track.heard {
                _ if !track.available => {}
                Some(heard) => open.push((track, heard)),
                None => unheard += 1,
            }
            continue;
        }
        // The genre of an incoming track is whatever its file said: nobody has agreed to it.
        let Some(heard) = track.heard.as_ref().filter(|_| !track.incoming) else {
            continue;
        };
        let next = genres.len();
        let number = *genres.entry(credit(&genre)).or_insert(next);
        if number == spellings.len() {
            spellings.push(HashMap::new());
        }
        *spellings[number].entry(genre).or_default() += 1;
        let artist = credit(&text(&track.fields.artist));
        let next = artists.len();
        labelled.push(Labelled {
            unit: &heard.unit,
            genre: number,
            artist: (!artist.is_empty()).then(|| *artists.entry(artist).or_insert(next)),
        });
        names.push(text(&track.fields.title));
    }
    let enough = labelled.len() >= LABELLED;
    let verdicts: Vec<_> = open
        .par_iter()
        .map(|(_, heard)| {
            enough
                .then(|| sound::genre(&heard.unit, &labelled))
                .flatten()
        })
        .collect();
    let spelling = |genre: usize| {
        let most = spellings[genre]
            .iter()
            .max_by(|(one, a), (other, b)| a.cmp(b).then_with(|| other.cmp(one)));
        most.map_or("", |(spelling, _)| spelling)
    };
    let suggestions: Vec<_> = open
        .iter()
        .zip(verdicts)
        .filter_map(|((track, _), verdict)| {
            let verdict = verdict?;
            let genre = spelling(verdict.genre);
            let support = verdict.support.iter().take(SUPPORT);
            Some(json!({
                "trackId": track.id, "title": text(&track.fields.title),
                "artist": text(&track.fields.artist), "genre": genre,
                "agree": verdict.support.len(), "of": sound::NEIGHBOURS,
                "support": support.map(|&index| &names[index]).collect::<Vec<_>>(),
                "update": {
                    "id": track.id, "before": {"genre": track.fields.genre},
                    "changes": {"genre": genre},
                },
            }))
        })
        .collect();
    Ok(json!({
        "unsure": open.len() - suggestions.len(), "notAnalyzed": unheard,
        "labelled": labelled.len(), "needed": LABELLED, "suggestions": suggestions,
    }))
}

/// Takes over what a backup says about its tracks and the user's own vibes. What is broken or
/// could not have been saved is left out: it can be made again.
pub(super) fn copy_snapshot(
    source: &Connection,
    has_vibes: bool,
    has_customs: bool,
    target: &Connection,
) -> Result<()> {
    target.execute("DELETE FROM track_vibes", [])?;
    if has_vibes {
        let mut query = source.prepare(
            "SELECT track_id, source_path, signature, extractor, vector, coverage
             FROM track_vibes WHERE EXISTS(SELECT 1 FROM tracks WHERE id = track_id)",
        )?;
        let mut rows = query.query([])?;
        let mut insert = target.prepare("INSERT INTO track_vibes VALUES (?, ?, ?, ?, ?, ?)")?;
        while let Some(row) = rows.next()? {
            let values = (0..6)
                .map(|index| row.get::<_, Sql>(index))
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if let [
                Sql::Text(_),
                Sql::Text(_),
                Sql::Blob(signature),
                Sql::Integer(_),
                Sql::Blob(vector),
                Sql::Real(coverage),
            ] = values.as_slice()
                && decode_signature(signature).is_some()
                && sound::from_bytes(vector).is_some()
                && coverage.is_finite()
            {
                insert.execute(rusqlite::params_from_iter(values))?;
            }
        }
    }
    target.execute("DELETE FROM custom_vibes", [])?;
    if has_customs {
        let mut taken = Vec::new();
        for vibe in custom_vibes(source)? {
            if check_name(&taken, &vibe.name, None).is_ok() {
                save(target, CustomVibes, &serde_json::to_value(&vibe)?)?;
                taken.push(vibe);
            }
        }
    }
    Ok(())
}

/// Takes over the scale of a backup, or the built-in one if it has none.
pub(super) fn copy_scale(source: Option<&Connection>, target: &Connection) -> Result<()> {
    let saved = match source {
        Some(source) => saved_scale(source)?,
        None => None,
    };
    save_scale(target, saved.as_ref().map(|(_, saved)| saved))
}

pub(super) fn dispatch(library: &Library, action: &str, payload: &Value) -> Result<Value> {
    match action {
        "analyzeVibes" => library.analyze_with_model(payload),
        "cancelVibes" => {
            // The batch lets the model go, never this: by then it could be the next one's.
            library.vibes_cancelled.fetch_add(1, Ordering::Relaxed);
            Ok(json!({"cancelled": true}))
        }
        "vibeScale" => library.transaction(false, describe_scale),
        "fitVibeScale" => {
            let apply = payload["apply"] == true;
            library.transaction(apply, |db| fit_scale(db, apply))
        }
        "resetVibeScale" => library.transaction(true, |db| {
            save_scale(db, None)?;
            describe_scale(db)
        }),
        "customVibes" => library.transaction(false, show_customs),
        "previewCustomVibe" => library.transaction(false, |db| preview_custom(db, payload)),
        // What still asks for it, before it is gone.
        "deleteCustomVibe" if payload["check"] == true => library.transaction(false, |db| {
            Ok(json!({"usedBy": uses(db, id(&payload["id"])?)?}))
        }),
        "saveCustomVibe" | "renameCustomVibe" | "deleteCustomVibe" => {
            library.transaction(true, |db| edit_custom(db, action, payload))
        }
        "suggestGenres" => library.transaction(false, suggest_genres),
        "vibeModel" => {
            let folder = library.db_path.parent();
            let folder = folder.context("The catalog folder is unavailable.")?;
            Ok(json!({"installed": VibeModel::new(folder).installed()}))
        }
        #[cfg(debug_assertions)]
        "rehearseVibes" => library.rehearse_vibes(payload),
        _ => bail!("Unknown vibe action: {action}"),
    }
}

type Listener<'a> = &'a dyn Fn(&Path, &dyn Fn() -> bool) -> Result<Option<listener::Sound>>;

impl Library {
    /// With `more`, the model stays loaded: another call for the same batch follows, and the
    /// last has no ids. Such calls say how it went, not which vibes the tracks have now.
    fn analyze_with_model(&self, payload: &Value) -> Result<Value> {
        let folder = self.db_path.parent();
        let model = folder
            .context("The catalog folder is unavailable.")?
            .join(MODEL);
        if !model.is_file() {
            listener::release();
            return Err(VibeModelMissing.into());
        }
        let (generation, round) = self.vibe_batch();
        let result = self.analyze_vibes(payload, (generation, round), &|path, wanted| {
            listener::listen(path, &model, wanted)
        });
        if payload["more"] != true || self.vibe_batch() != (generation, round) {
            listener::release();
        }
        result
    }

    /// What a batch started with. It stops when either changes: the catalog was replaced, or the
    /// user cancelled.
    fn vibe_batch(&self) -> (u64, u64) {
        (
            self.analysis_generation(),
            self.vibes_cancelled.load(Ordering::Relaxed),
        )
    }

    /// As `analyzeVibes`, with made-up sounds, for tests of the window: they have neither the
    /// model nor music. `sounds` has positions by track id, the others get some by their path.
    #[cfg(debug_assertions)]
    fn rehearse_vibes(&self, payload: &Value) -> Result<Value> {
        let pause = std::time::Duration::from_millis(payload["pause"].as_u64().unwrap_or(0));
        let mut sounds = HashMap::new();
        for (id, positions) in payload["sounds"].as_object().into_iter().flatten() {
            let positions: sound::Positions = serde_json::from_value(positions.clone())?;
            sounds.insert(self.track_path(id)?, positions);
        }
        self.analyze_vibes(payload, self.vibe_batch(), &|path, wanted| {
            std::thread::sleep(pause);
            let positions = sounds.get(path).copied().unwrap_or_else(|| {
                let sum = |seed: u32| {
                    let bytes = path.as_os_str().as_encoded_bytes().iter();
                    bytes.fold(seed, |sum, &byte| {
                        sum.wrapping_mul(31).wrapping_add(u32::from(byte))
                    })
                };
                std::array::from_fn(|axis| (sum(axis as u32 + 7) / 97 % 11) as i8 - 5)
            });
            Ok(wanted().then(|| listener::Sound {
                vector: sound::made_up(&positions),
                coverage: 60.,
            }))
        })
    }

    /// One result per track. Trouble with one does not stop the others.
    fn analyze_vibes(
        &self,
        payload: &Value,
        batch: (u64, u64),
        listen: Listener<'_>,
    ) -> Result<Value> {
        let ids = unique_ids(list(&payload["ids"], "Track IDs")?)?;
        let again = payload["again"] == true;
        let wanted = || self.vibe_batch() == batch;
        let mut results = Vec::with_capacity(ids.len());
        for id in ids {
            let outcome = if wanted() {
                self.listen_to(id, again, batch.0, &wanted, listen)
            } else {
                Ok("cancelled")
            };
            results.push(match outcome {
                Ok(status) => json!({"id": id, "status": status}),
                Err(error) => {
                    json!({"id": id, "status": "failed", "reason": format!("{error:#}")})
                }
            });
        }
        if payload["more"] == true {
            return Ok(json!({"results": results}));
        }
        // Once for all of them: every new analysis makes `Known` be read again.
        self.transaction(false, |db| {
            let known = known(db)?;
            for result in &mut results {
                let path = location(db, id(&result["id"])?)?;
                let signature = path
                    .as_deref()
                    .and_then(|path| media_file_signature(Path::new(path)));
                let mut track = json!({"id": result["id"], "path": path});
                known.publish(&mut track, signature);
                result["vibes"] = track["vibes"].take();
                result["vibePositions"] = track["vibePositions"].take();
            }
            Ok(())
        })?;
        Ok(json!({"results": results}))
    }

    fn listen_to(
        &self,
        track_id: &str,
        again: bool,
        generation: u64,
        wanted: &dyn Fn() -> bool,
        listen: Listener<'_>,
    ) -> Result<&'static str> {
        let (location, fresh) = self.transaction(false, |db| {
            let location = location(db, track_id)?.context("Track no longer exists.")?;
            Ok((
                location.clone(),
                !again && self.is_fresh(db, track_id, &location)?,
            ))
        })?;
        let path = Path::new(&location);
        let signature = media_file_signature(path)
            .filter(|_| path.is_absolute())
            .context("The track file is missing. Relink it before analyzing its vibes.")?;
        if fresh {
            return Ok("fresh");
        }
        let Some(heard) = listen(path, wanted)? else {
            return Ok("cancelled");
        };
        ensure!(
            sound::valid(&heard.vector) && heard.coverage.is_finite(),
            "The vibe model gave no usable answer for this track."
        );
        self.transaction(true, |db| {
            self.check_source(db, track_id, &location, signature, generation)?;
            // Stopped while this waited for its turn to write.
            if !wanted() {
                return Ok("cancelled");
            }
            db.execute(
                "INSERT OR REPLACE INTO track_vibes VALUES (?, ?, ?, ?, ?, ?)",
                params![
                    track_id,
                    location,
                    &signature_bytes(signature)[..],
                    listener::EXTRACTOR,
                    sound::to_bytes(&heard.vector),
                    heard.coverage,
                ],
            )?;
            Ok("analyzed")
        })
    }

    /// Looks at one row only: in a batch `Known` is out of date after every track.
    fn is_fresh(&self, db: &Connection, track_id: &str, path: &str) -> Result<bool> {
        let row: Option<(String, Vec<u8>, Vec<u8>)> = db
            .query_row(
                "SELECT source_path, signature, vector FROM track_vibes
                 WHERE track_id = ? AND extractor = ?",
                params![track_id, listener::EXTRACTOR],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        Ok(row.is_some_and(|(source, signature, vector)| {
            let current = media_file_signature(Path::new(path));
            same_file((&source, decode_signature(&signature)), path, current)
                && sound::from_bytes(&vector).is_some()
        }))
    }
}

#[cfg(test)]
mod tests;
