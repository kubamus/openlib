//! Sets: ordered slots with a "Maybe" shelf, their own named undo, and the figures shown
//! beside them. A set only refers to tracks, so library edits never change it.

use super::*;
use crate::set_curve::{self, Curve};
use crate::set_mix;
use crate::suggest::{self, Rules};
use crate::tools::wheel_position;
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

pub(super) const ACTIONS: &[&str] = &[
    "listSets",
    "getSet",
    "createSet",
    "createSetFromMatches",
    "updateSet",
    "duplicateSet",
    "deleteSet",
    "restoreDeletedSet",
    "editSet",
    "undoSet",
    "redoSet",
    "saveSetAsPlaylist",
    "libraryStep",
    "previewSetCurve",
    "energyTimeline",
    "listSessions",
];

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sets (id TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS set_history (
    id INTEGER PRIMARY KEY, set_id TEXT NOT NULL, name TEXT NOT NULL,
    before TEXT NOT NULL, after TEXT NOT NULL, undone INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS set_history_by_set ON set_history (set_id, id);
";

pub const MAX_SLOTS: usize = 1000;
const DEFAULT_OVERLAP: u32 = 32;
const MAX_OVERLAP: u32 = 300;
const MAX_TARGET: u32 = 7 * 24 * 60 * 60;
const UNDO_STEPS: i64 = 100;
/// Deleted sets kept for `restoreDeletedSet`; older ones are removed for good.
const DELETED_KEPT: usize = 20;
/// Far more edits than anyone makes, and exact in every JSON reader.
const MAX_REVISION: u64 = 1 << 53;
/// History stores only when plays started. A longer wait than this between two starts
/// begins another session.
pub(super) const SESSION_GAP_MS: i64 = 30 * 60 * 1000;

/// The part of a set that edits change and undo puts back.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Contents {
    name: String,
    date: Option<String>,
    pub(super) target_seconds: Option<u32>,
    pub(super) overlap_seconds: u32,
    pub(super) slots: Vec<Slot>,
    pub(super) shelf: Vec<Shelved>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) curve: Option<Curve>,
    /// What suggestions must keep to anywhere in this set.
    #[serde(default, skip_serializing_if = "Rules::is_default")]
    pub(super) rules: Rules,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Set {
    pub(super) id: String,
    #[serde(flatten)]
    pub(super) contents: Contents,
    pub(super) created_at: String,
    updated_at: String,
    pub(super) revision: u64,
    /// Set while the set waits to be restored; later deletions count higher.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) deleted: Option<u64>,
}

impl Set {
    /// One track and nothing else, never saved: for what goes after a track outside of sets.
    /// It has no rules, because there is no set to keep them.
    pub(super) fn of_one(track: &str) -> Self {
        let mut slot = Slot::empty("");
        slot.track_id = Some(track.to_owned());
        Self {
            id: String::new(),
            contents: Contents {
                name: String::new(),
                date: None,
                target_seconds: None,
                overlap_seconds: 0,
                slots: vec![slot],
                shelf: Vec::new(),
                curve: None,
                rules: Rules {
                    no_repeats: false,
                    artist_spacing: 0,
                    skip_sessions: 0,
                },
            },
            created_at: String::new(),
            updated_at: String::new(),
            revision: 0,
            deleted: None,
        }
    }
}

/// `title` and `artist` are what the track was called when it was added, so a slot stays
/// readable after the track leaves the library.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Slot {
    pub(super) id: String,
    pub(super) track_id: Option<String>,
    pub(super) title: String,
    pub(super) artist: String,
    /// Keeps the slot out of automatic changes. Belongs to the track: it goes with it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) pinned: bool,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Shelved {
    pub(super) track_id: String,
    title: String,
    artist: String,
}

struct Track {
    title: String,
    artist: String,
    side: set_mix::Side,
    /// The key as the library writes it.
    key: String,
    duration: Option<f64>,
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

impl Slot {
    pub(super) fn empty(title: &str) -> Self {
        Self {
            id: new_id(),
            track_id: None,
            title: title.into(),
            artist: String::new(),
            pinned: false,
        }
    }

    fn fill(&mut self, entry: Shelved) {
        self.pinned = false;
        self.track_id = Some(entry.track_id);
        self.title = entry.title;
        self.artist = entry.artist;
    }

    fn filled(entry: Shelved) -> Self {
        let mut slot = Self::empty("");
        slot.fill(entry);
        slot
    }
}

/// A number above zero, also one written as text.
pub(super) fn positive(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .filter(|number| number.is_finite() && *number > 0.0)
}

/// Reads only the fields sets need, for just the tracks asked about.
fn load<'a>(
    db: &Connection,
    ids: impl IntoIterator<Item = &'a str>,
) -> Result<HashMap<String, Track>> {
    let mut query = db.prepare(
        "SELECT json_object(
            'title', json_extract(data, '$.title'), 'artist', json_extract(data, '$.artist'),
            'bpm', json_extract(data, '$.bpm'), 'key', json_extract(data, '$.key'),
            'duration', json_extract(data, '$.duration')
         ) FROM tracks WHERE id = ?",
    )?;
    let mut tracks = HashMap::new();
    for id in ids {
        if tracks.contains_key(id) {
            continue;
        }
        let Some(data) = query
            .query_row([id], |row| row.get::<_, String>(0))
            .optional()?
        else {
            continue;
        };
        let data: Value = serde_json::from_str(&data)?;
        tracks.insert(
            id.to_owned(),
            Track {
                title: text(&data["title"]),
                artist: text(&data["artist"]),
                side: set_mix::Side {
                    bpm: positive(&data["bpm"]),
                    key: data["key"].as_str().and_then(wheel_position),
                },
                key: text(&data["key"]),
                duration: positive(&data["duration"]),
            },
        );
    }
    Ok(tracks)
}

/// Snapshots of library tracks, in the order asked for. Repeats are kept.
fn entries(db: &Connection, ids: &[&str]) -> Result<Vec<Shelved>> {
    let tracks = load(db, ids.iter().copied())?;
    ids.iter()
        .map(|&id| {
            let track = tracks.get(id).context("Track no longer exists.")?;
            Ok(Shelved {
                track_id: id.to_owned(),
                title: track.title.clone(),
                artist: track.artist.clone(),
            })
        })
        .collect()
}

fn id_list<'a>(value: &'a Value, label: &str) -> Result<Vec<&'a str>> {
    list(value, label)?.iter().map(id).collect()
}

fn stored(db: &Connection, set_id: &str) -> Result<Option<Set>> {
    let data: Option<String> = db
        .query_row("SELECT data FROM sets WHERE id = ?", [set_id], |row| {
            row.get(0)
        })
        .optional()?;
    data.map(|data| serde_json::from_str(&data).context("This set could not be read."))
        .transpose()
}

pub(super) fn require_set(db: &Connection, value: &Value) -> Result<Set> {
    stored(db, id(value)?)?
        .filter(|set| set.deleted.is_none())
        .context("Set no longer exists.")
}

pub(super) fn all_sets(db: &Connection) -> Result<Vec<Set>> {
    let mut query = db.prepare("SELECT data FROM sets ORDER BY rowid")?;
    let rows = query.query_map([], |row| row.get::<_, String>(0))?;
    rows.map(|data| serde_json::from_str(&data?).context("A set could not be read."))
        .collect()
}

fn write(db: &Connection, set: &Set) -> Result<()> {
    db.execute(
        "INSERT INTO sets (id, data) VALUES (?, ?)
         ON CONFLICT(id) DO UPDATE SET data = excluded.data",
        params![set.id, serde_json::to_string(set)?],
    )?;
    Ok(())
}

impl Set {
    /// What every edit makes sure of, for a set that was written by something else.
    fn check(&self, key: &str) -> Result<()> {
        let contents = &self.contents;
        ensure!(!key.is_empty(), "A set has no id.");
        ensure!(self.id == key, "A set is filed under another id.");
        ensure!(
            (1..=MAX_REVISION).contains(&self.revision),
            "A set has an impossible revision."
        );
        check_limits(contents)?;
        set_name(&json!(contents.name))?;
        set_date(&json!(contents.date))?;
        set_target(&json!(contents.target_seconds))?;
        set_overlap(&json!(contents.overlap_seconds))?;
        if let Some(curve) = &contents.curve {
            curve.check()?;
        }
        contents.rules.check()?;
        ensure!(
            contents
                .slots
                .iter()
                .all(|slot| slot.track_id.is_some() || !slot.pinned),
            "An empty slot of a set is pinned."
        );
        let mut slots = HashSet::new();
        ensure!(
            contents
                .slots
                .iter()
                .all(|slot| !slot.id.is_empty() && slots.insert(&slot.id)),
            "Two slots of a set have the same id."
        );
        let mut shelf = HashSet::new();
        ensure!(
            contents
                .shelf
                .iter()
                .all(|entry| shelf.insert(&entry.track_id)),
            "A track is on the Maybe shelf twice."
        );
        Ok(())
    }
}

pub(super) fn check_revision(set: &Set, payload: &Value) -> Result<()> {
    let Some(expected) = payload
        .get("expectedRevision")
        .filter(|value| !value.is_null())
    else {
        return Ok(());
    };
    let expected = expected
        .as_u64()
        .context("The expected revision must be a whole number.")?;
    ensure!(
        expected == set.revision,
        "This set changed since it was opened. Try again on the current set."
    );
    Ok(())
}

fn check_limits(contents: &Contents) -> Result<()> {
    ensure!(
        contents.slots.len() <= MAX_SLOTS,
        "A set can hold at most 1,000 slots."
    );
    ensure!(
        contents.shelf.len() <= MAX_SLOTS,
        "The Maybe shelf can hold at most 1,000 tracks."
    );
    Ok(())
}

fn set_name(value: &Value) -> Result<String> {
    let name = value.as_str().map(str::trim).unwrap_or_default();
    ensure!(!name.is_empty(), "Enter a set name.");
    Ok(name.to_owned())
}

fn set_date(value: &Value) -> Result<Option<String>> {
    if value.is_null() {
        return Ok(None);
    }
    Ok(Some(suggest::day(value)?.to_string()))
}

fn seconds(value: &Value, range: std::ops::RangeInclusive<u32>) -> Option<u32> {
    let value = value.as_f64()?.round();
    (value >= f64::from(*range.start()) && value <= f64::from(*range.end())).then_some(value as u32)
}

fn set_target(value: &Value) -> Result<Option<u32>> {
    if value.is_null() {
        return Ok(None);
    }
    seconds(value, 1..=MAX_TARGET)
        .map(Some)
        .context("Enter a target length in seconds, up to seven days.")
}

fn set_overlap(value: &Value) -> Result<u32> {
    seconds(value, 0..=MAX_OVERLAP).context("Enter an overlap from 0 to 300 seconds.")
}

fn set_curve(value: &Value) -> Result<Option<Curve>> {
    if value.is_null() {
        return Ok(None);
    }
    Curve::parse(value).map(Some)
}

/// One row of a timeline, before it is placed in time.
struct Item<'a> {
    slot_id: Option<&'a str>,
    track_id: Option<&'a str>,
    title: &'a str,
    artist: &'a str,
}

struct Timeline {
    spans: Vec<set_mix::Span>,
    /// The end of the last track whose duration is known.
    total: f64,
    /// What a curve is stretched over.
    length: f64,
}

impl Timeline {
    /// Tracks mixed in order, as `estimated_seconds` counts them.
    fn mixed(durations: &[Option<f64>], overlap: f64, target: Option<u32>) -> Self {
        let total = set_mix::estimated_seconds(durations, overlap);
        Self {
            spans: set_mix::spans(durations, overlap).collect(),
            total,
            length: target.map_or(total, f64::from),
        }
    }

    /// The middle of a row as a fraction of the length. With no duration known at all,
    /// rows are spaced evenly.
    fn middle(&self, index: usize) -> f64 {
        set_mix::middle(&self.spans, index, self.total, self.length)
    }

    fn show(
        &self,
        items: &[Item],
        tracks: &HashMap<String, Track>,
        levels: &HashMap<String, energy::Level>,
        curve: Option<&Curve>,
    ) -> Value {
        let rows: Vec<_> = items
            .iter()
            .zip(&self.spans)
            .enumerate()
            .map(|(index, (item, span))| {
                let track = item.track_id.and_then(|id| tracks.get(id));
                let level = item.track_id.and_then(|id| levels.get(id));
                let middle = self.middle(index);
                json!({
                    "slotId": item.slot_id, "trackId": item.track_id,
                    "title": track.map_or(item.title, |track| &track.title),
                    "artist": track.map_or(item.artist, |track| &track.artist),
                    "inLibrary": track.is_some(),
                    "start": span.start, "end": span.end, "timed": span.timed,
                    "middle": middle,
                    "energyLevel": level.map(|level| level.value),
                    "energySource": level.map(|level| level.source),
                    "target": curve.map(|curve| set_curve::target_at(curve, middle)),
                    "bpm": track.and_then(|track| track.side.bpm),
                    "key": track.map(|track| &track.key).filter(|key| !key.is_empty()),
                })
            })
            .collect();
        json!({"totalSeconds": self.total, "lengthSeconds": self.length, "rows": rows})
    }
}

fn set_items(contents: &Contents) -> Vec<Item<'_>> {
    contents
        .slots
        .iter()
        .map(|slot| Item {
            slot_id: Some(&slot.id),
            track_id: slot.track_id.as_deref(),
            title: &slot.title,
            artist: &slot.artist,
        })
        .collect()
}

fn set_timeline(contents: &Contents, tracks: &HashMap<String, Track>) -> Timeline {
    let durations: Vec<_> = contents
        .slots
        .iter()
        .map(|slot| tracks.get(slot.track_id.as_ref()?)?.duration)
        .collect();
    Timeline::mixed(
        &durations,
        contents.overlap_seconds.into(),
        contents.target_seconds,
    )
}

/// The full set with what the library currently says about its tracks.
fn view(db: &Connection, set: &Set) -> Result<Value> {
    let contents = &set.contents;
    let tracks = load(
        db,
        contents
            .slots
            .iter()
            .filter_map(|slot| slot.track_id.as_deref())
            .chain(contents.shelf.iter().map(|entry| entry.track_id.as_str())),
    )?;
    let find = |slot: &Slot| slot.track_id.as_ref().and_then(|id| tracks.get(id));
    let mix_slot = |slot: &Slot| match (&slot.track_id, find(slot)) {
        (None, _) => set_mix::Slot::Empty,
        (Some(_), None) => set_mix::Slot::Missing,
        (Some(_), Some(track)) => set_mix::Slot::Track(track.side),
    };
    let timeline = set_timeline(contents, &tracks);
    let unknown = contents
        .slots
        .iter()
        .zip(&timeline.spans)
        .filter(|(slot, span)| slot.track_id.is_some() && !span.timed)
        .count();
    let transitions: Vec<_> = contents
        .slots
        .windows(2)
        .map(|pair| {
            let mix = set_mix::transition(mix_slot(&pair[0]), mix_slot(&pair[1]));
            let mut shown = mix.show();
            shown["from"] = json!(pair[0].id);
            shown["to"] = json!(pair[1].id);
            shown
        })
        .collect();

    let mut result = serde_json::to_value(set)?;
    for (index, slot) in contents.slots.iter().enumerate() {
        let shown = &mut result["slots"][index];
        shown["inLibrary"] = json!(find(slot).is_some());
        shown["pinned"] = json!(slot.pinned);
        if let Some(track) = find(slot) {
            shown["title"] = json!(track.title);
            shown["artist"] = json!(track.artist);
        }
    }
    for (index, entry) in contents.shelf.iter().enumerate() {
        let shown = &mut result["shelf"][index];
        let track = tracks.get(&entry.track_id);
        shown["inLibrary"] = json!(track.is_some());
        if let Some(track) = track {
            shown["title"] = json!(track.title);
            shown["artist"] = json!(track.artist);
        }
    }
    let step = |query: &str| -> Result<Option<String>> {
        Ok(db
            .query_row(query, [&set.id], |row| row.get(0))
            .optional()?)
    };
    let levels = energy::levels(
        db,
        contents
            .slots
            .iter()
            .filter_map(|slot| slot.track_id.as_deref()),
    )?;
    result["curve"] = json!(contents.curve);
    result["rules"] = json!(contents.rules);
    result["timeline"] = timeline.show(
        &set_items(contents),
        &tracks,
        &levels,
        contents.curve.as_ref(),
    );
    result["estimatedSeconds"] = json!(timeline.total.round() as u64);
    result["unknownDurations"] = json!(unknown);
    result["transitions"] = json!(transitions);
    result["undo"] = json!(step(
        "SELECT name FROM set_history WHERE set_id = ? AND undone = 0 ORDER BY id DESC LIMIT 1"
    )?);
    result["redo"] = json!(step(
        "SELECT name FROM set_history WHERE set_id = ? AND undone = 1 ORDER BY id LIMIT 1"
    )?);
    Ok(result)
}

fn summaries(db: &Connection) -> Result<Value> {
    let mut sets = all_sets(db)?;
    sets.retain(|set| set.deleted.is_none());
    // Dated sets first, newest date first; then undated sets, last changed first.
    sets.sort_by(|a, b| {
        (&b.contents.date, &b.updated_at, &a.id).cmp(&(&a.contents.date, &a.updated_at, &b.id))
    });
    let tracks = load(
        db,
        sets.iter()
            .flat_map(|set| &set.contents.slots)
            .filter_map(|slot| slot.track_id.as_deref()),
    )?;
    Ok(sets
        .iter()
        .map(|set| {
            let contents = &set.contents;
            let durations: Vec<_> = contents
                .slots
                .iter()
                .map(|slot| tracks.get(slot.track_id.as_ref()?)?.duration)
                .collect();
            let filled = contents.slots.iter().filter(|slot| slot.track_id.is_some());
            let known = durations.iter().flatten().count();
            let track_count = filled.count();
            json!({
                "id": set.id, "name": contents.name, "date": contents.date,
                "trackCount": track_count, "unknownDurations": track_count - known,
                "slotCount": contents.slots.len(),
                "estimatedSeconds": set_mix::estimated_seconds(
                    &durations, contents.overlap_seconds.into()).round() as u64,
                "targetSeconds": contents.target_seconds, "updatedAt": set.updated_at,
            })
        })
        .collect())
}

fn blank(payload: &Value) -> Result<Set> {
    let time = now();
    Ok(Set {
        id: new_id(),
        contents: Contents {
            name: set_name(&payload["name"])?,
            date: set_date(&payload["date"])?,
            target_seconds: set_target(&payload["targetSeconds"])?,
            overlap_seconds: match &payload["overlapSeconds"] {
                Value::Null => DEFAULT_OVERLAP,
                value => set_overlap(value)?,
            },
            slots: Vec::new(),
            shelf: Vec::new(),
            curve: set_curve(&payload["curve"])?,
            rules: Rules::default(),
        },
        created_at: time.clone(),
        updated_at: time,
        revision: 1,
        deleted: None,
    })
}

fn create(db: &Connection, payload: &Value) -> Result<Value> {
    let mut set = blank(payload)?;
    if let Some(ids) = payload.get("trackIds").filter(|ids| !ids.is_null()) {
        let ids = id_list(ids, "Track IDs")?;
        ensure!(
            ids.len() <= MAX_SLOTS,
            "A set can hold at most 1,000 slots."
        );
        set.contents.slots = entries(db, &ids)?.into_iter().map(Slot::filled).collect();
    }
    write(db, &set)?;
    view(db, &set)
}

fn create_from_matches(db: &Connection, payload: &Value) -> Result<Value> {
    let mut set = blank(payload)?;
    let items = list(&payload["items"], "Items")?;
    ensure!(
        items.len() <= MAX_SLOTS,
        "A set can hold at most 1,000 slots."
    );
    for item in items {
        ensure!(item.is_object(), "Each item must be an object.");
        let query = item["query"]
            .as_str()
            .context("Each item needs the text it was matched from.")?;
        set.contents.slots.push(match &item["trackId"] {
            Value::Null => Slot::empty(query.trim()),
            track_id => Slot::filled(entries(db, &[id(track_id)?])?.remove(0)),
        });
    }
    write(db, &set)?;
    view(db, &set)
}

/// Saves changed contents together with the step that undoes them. No change, no step.
fn commit(db: &Connection, mut set: Set, contents: Contents, name: &str) -> Result<Value> {
    if contents == set.contents {
        return view(db, &set);
    }
    check_limits(&contents)?;
    db.execute(
        "DELETE FROM set_history WHERE set_id = ? AND undone = 1",
        [&set.id],
    )?;
    db.execute(
        "INSERT INTO set_history (set_id, name, before, after) VALUES (?, ?, ?, ?)",
        params![
            set.id,
            name,
            serde_json::to_string(&set.contents)?,
            serde_json::to_string(&contents)?
        ],
    )?;
    db.execute(
        "DELETE FROM set_history WHERE set_id = ?1 AND id NOT IN
         (SELECT id FROM set_history WHERE set_id = ?1 ORDER BY id DESC LIMIT ?2)",
        params![set.id, UNDO_STEPS],
    )?;
    set.contents = contents;
    touch(&mut set);
    write(db, &set)?;
    view(db, &set)
}

fn touch(set: &mut Set) {
    set.updated_at = now();
    set.revision += 1;
}

fn update(db: &Connection, payload: &Value) -> Result<Value> {
    let set = require_set(db, &payload["id"])?;
    check_revision(&set, payload)?;
    let changes = payload["changes"]
        .as_object()
        .context("Set changes must be an object.")?;
    let mut contents = set.contents.clone();
    for (field, value) in changes {
        match field.as_str() {
            "name" => contents.name = set_name(value)?,
            "date" => contents.date = set_date(value)?,
            "targetSeconds" => contents.target_seconds = set_target(value)?,
            "overlapSeconds" => contents.overlap_seconds = set_overlap(value)?,
            "curve" => contents.curve = set_curve(value)?,
            "rules" => contents.rules = contents.rules.changed(value)?,
            _ => bail!("Unknown set field: {field}."),
        }
    }
    let changed: Vec<_> = [
        (contents.name != set.contents.name, "Rename set"),
        (contents.date != set.contents.date, "Change date"),
        (
            contents.target_seconds != set.contents.target_seconds,
            "Change target length",
        ),
        (
            contents.overlap_seconds != set.contents.overlap_seconds,
            "Change overlap",
        ),
        (
            contents.curve != set.contents.curve,
            if contents.curve.is_some() {
                "Set energy curve"
            } else {
                "Clear energy curve"
            },
        ),
        (contents.rules != set.contents.rules, "Change set rules"),
    ]
    .into_iter()
    .filter_map(|(changed, name)| changed.then_some(name))
    .collect();
    let name = match changed[..] {
        [name] => name,
        _ => "Edit set details",
    };
    commit(db, set, contents, name)
}

/// "Night Driver" for one titled slot, otherwise "3 slots".
fn describe<'a>(mut titles: impl ExactSizeIterator<Item = &'a str>, noun: &str) -> String {
    let count = titles.len();
    match titles.next() {
        Some(title) if count == 1 && !title.is_empty() => title.to_owned(),
        _ if count == 1 => format!("1 {noun}"),
        _ => format!("{count} {noun}s"),
    }
}

/// Current titles for step names, falling back to the snapshot.
fn titles(db: &Connection, contents: &Contents) -> Result<HashMap<String, String>> {
    let snapshots = contents
        .slots
        .iter()
        .filter_map(|slot| Some((slot.track_id.as_deref()?, slot.title.as_str())))
        .chain(
            contents
                .shelf
                .iter()
                .map(|entry| (entry.track_id.as_str(), entry.title.as_str())),
        );
    let mut titles: HashMap<String, String> = snapshots
        .map(|(id, title)| (id.to_owned(), title.to_owned()))
        .collect();
    let current = load(db, titles.keys().map(String::as_str))?;
    titles.extend(current.into_iter().map(|(id, track)| (id, track.title)));
    Ok(titles)
}

/// Indexes of the named slots in set order.
pub(super) fn positions(contents: &Contents, value: &Value) -> Result<Vec<usize>> {
    let mut wanted: HashSet<&str> = id_list(value, "Slot IDs")?.into_iter().collect();
    let found = contents
        .slots
        .iter()
        .enumerate()
        .filter_map(|(index, slot)| wanted.remove(slot.id.as_str()).then_some(index))
        .collect();
    ensure!(wanted.is_empty(), "That slot is no longer in the set.");
    Ok(found)
}

pub(super) fn position(contents: &Contents, value: &Value) -> Result<usize> {
    let slot_id = id(value)?;
    contents
        .slots
        .iter()
        .position(|slot| slot.id == slot_id)
        .context("That slot is no longer in the set.")
}

pub(super) fn insert_at(contents: &Contents, value: &Value) -> Result<usize> {
    if value.is_null() {
        return Ok(contents.slots.len());
    }
    value
        .as_u64()
        .and_then(|at| usize::try_from(at).ok())
        .filter(|&at| at <= contents.slots.len())
        .context("Choose a position inside the set.")
}

/// Puts `track` in a slot and names the step.
fn fill(slot: &mut Slot, track: Shelved, titles: &HashMap<String, String>) -> String {
    let title = |id: &str, fallback: &str| {
        let title = titles.get(id).map_or(fallback, String::as_str);
        if title.is_empty() { "a track" } else { title }.to_owned()
    };
    let new = title(&track.track_id, &track.title);
    let name = match &slot.track_id {
        Some(old) if *old != track.track_id => {
            format!("Replace {} with {new}", title(old, &slot.title))
        }
        _ => format!("Add {new}"),
    };
    // The same track again is not a change, even if it has been renamed since.
    if slot.track_id.as_ref() != Some(&track.track_id) {
        slot.fill(track);
    }
    name
}

fn edit(db: &Connection, payload: &Value) -> Result<Value> {
    let set = require_set(db, &payload["id"])?;
    check_revision(&set, payload)?;
    let mut contents = set.contents.clone();
    let mut titles = titles(db, &contents)?;
    let title_of = |slot: &Slot, titles: &HashMap<String, String>| {
        slot.track_id
            .as_ref()
            .and_then(|id| titles.get(id))
            .unwrap_or(&slot.title)
            .clone()
    };
    let op = payload["op"].as_str().context("Choose a set edit.")?;
    let name = match op {
        "insert" => {
            let at = insert_at(&contents, &payload["at"])?;
            let given = |field: &str| payload.get(field).filter(|value| !value.is_null());
            let (track_ids, empty) = (given("trackIds"), given("empty"));
            ensure!(
                track_ids.is_some() != empty.is_some(),
                "Add either tracks or empty slots."
            );
            let (slots, name) = if let Some(ids) = track_ids {
                let ids = id_list(ids, "Track IDs")?;
                ensure!(
                    ids.len() <= MAX_SLOTS,
                    "A set can hold at most 1,000 slots."
                );
                let added = entries(db, &ids)?;
                let name = describe(added.iter().map(|entry| entry.title.as_str()), "track");
                let slots: Vec<_> = added.into_iter().map(Slot::filled).collect();
                (slots, format!("Add {name}"))
            } else {
                let count = empty
                    .and_then(Value::as_u64)
                    .context("The number of empty slots must be a whole number.")?;
                let count = usize::try_from(count)
                    .ok()
                    .filter(|&count| count <= MAX_SLOTS)
                    .context("A set can hold at most 1,000 slots.")?;
                let name = match count {
                    1 => "Add an empty slot".to_owned(),
                    _ => format!("Add {count} empty slots"),
                };
                ((0..count).map(|_| Slot::empty("")).collect(), name)
            };
            contents.slots.splice(at..at, slots);
            name
        }
        "fill" => {
            let index = position(&contents, &payload["slotId"])?;
            // Several tracks fill the slot and go on in new slots after it, as one step.
            let ids = match &payload["trackIds"] {
                Value::Null => vec![id(&payload["trackId"])?],
                ids => id_list(ids, "Track IDs")?,
            };
            ensure!(!ids.is_empty(), "Choose a track for this slot.");
            ensure!(
                ids.len() <= MAX_SLOTS,
                "A set can hold at most 1,000 slots."
            );
            let mut rest = entries(db, &ids)?;
            let track = rest.remove(0);
            titles.insert(track.track_id.clone(), track.title.clone());
            let slot = &contents.slots[index];
            let replaced = slot
                .track_id
                .as_ref()
                .is_some_and(|old| *old != track.track_id)
                .then(|| title_of(slot, &titles));
            let name = fill(&mut contents.slots[index], track, &titles);
            if rest.is_empty() {
                name
            } else {
                contents
                    .slots
                    .splice(index + 1..index + 1, rest.into_iter().map(Slot::filled));
                match replaced {
                    Some(old) if !old.is_empty() => {
                        format!("Replace {old} with {} tracks", ids.len())
                    }
                    _ => format!("Add {} tracks", ids.len()),
                }
            }
        }
        "clear" => {
            let index = position(&contents, &payload["slotId"])?;
            let slot = &mut contents.slots[index];
            let title = title_of(slot, &titles);
            slot.track_id = None;
            slot.title.clear();
            slot.artist.clear();
            slot.pinned = false;
            if title.is_empty() {
                "Clear a slot".to_owned()
            } else {
                format!("Clear {title}")
            }
        }
        "remove" | "shelve" => {
            let indexes = positions(&contents, &payload["slotIds"])?;
            let names: Vec<_> = indexes
                .iter()
                .map(|&index| title_of(&contents.slots[index], &titles))
                .collect();
            let name = describe(names.iter().map(String::as_str), "slot");
            let mut shelved: HashSet<_> = contents
                .shelf
                .iter()
                .map(|entry| entry.track_id.clone())
                .collect();
            if op == "shelve" {
                for &index in &indexes {
                    let slot = &contents.slots[index];
                    if let Some(track_id) = &slot.track_id
                        && shelved.insert(track_id.clone())
                    {
                        contents.shelf.push(Shelved {
                            track_id: track_id.clone(),
                            title: slot.title.clone(),
                            artist: slot.artist.clone(),
                        });
                    }
                }
            }
            for &index in indexes.iter().rev() {
                contents.slots.remove(index);
            }
            if op == "shelve" {
                format!("Move {name} to Maybe")
            } else {
                format!("Remove {name}")
            }
        }
        "move" => {
            let indexes = positions(&contents, &payload["slotIds"])?;
            ensure!(
                !payload["to"].is_null(),
                "Choose a position inside the set."
            );
            // `to` counts in the list as it is now: the block goes before that slot.
            let to = insert_at(&contents, &payload["to"])?;
            let at = to - indexes.iter().filter(|&&index| index < to).count();
            let mut block: Vec<_> = indexes
                .iter()
                .rev()
                .map(|&index| contents.slots.remove(index))
                .collect();
            block.reverse();
            let names: Vec<_> = block.iter().map(|slot| title_of(slot, &titles)).collect();
            contents.slots.splice(at..at, block);
            format!(
                "Move {}",
                describe(names.iter().map(String::as_str), "slot")
            )
        }
        "pin" => {
            let pinned = payload["pinned"]
                .as_bool()
                .context("Choose whether to pin or unpin.")?;
            let indexes = positions(&contents, &payload["slotIds"])?;
            ensure!(
                indexes
                    .iter()
                    .all(|&index| contents.slots[index].track_id.is_some()),
                "Only a slot with a track can be pinned."
            );
            let names: Vec<_> = indexes
                .iter()
                .map(|&index| title_of(&contents.slots[index], &titles))
                .collect();
            for index in indexes {
                contents.slots[index].pinned = pinned;
            }
            format!(
                "{} {}",
                if pinned { "Pin" } else { "Unpin" },
                describe(names.iter().map(String::as_str), "slot")
            )
        }
        // Exactly what a preview showed: nothing is planned again here.
        "fillEmpty" => {
            let assignments = list(&payload["assignments"], "Assignments")?;
            ensure!(
                assignments.len() <= contents.slots.len(),
                "Fill each slot once."
            );
            let mut track_ids = Vec::new();
            let mut indexes = Vec::new();
            let places: HashMap<_, _> = contents
                .slots
                .iter()
                .enumerate()
                .map(|(index, slot)| (slot.id.as_str(), index))
                .collect();
            let mut taken = HashSet::new();
            for assignment in assignments {
                let index = *places
                    .get(id(&assignment["slotId"])?)
                    .context("That slot is no longer in the set.")?;
                ensure!(
                    contents.slots[index].track_id.is_none(),
                    "That slot already has a track."
                );
                ensure!(taken.insert(index), "Fill each slot once.");
                indexes.push(index);
                track_ids.push(id(&assignment["trackId"])?);
            }
            for (index, entry) in indexes.into_iter().zip(entries(db, &track_ids)?) {
                contents.slots[index].fill(entry);
            }
            match track_ids.len() {
                1 => "Fill an empty slot".to_owned(),
                count => format!("Fill {count} empty slots"),
            }
        }
        "reorder" => {
            let order = id_list(&payload["order"], "The new order")?;
            let mut slots: HashMap<_, _> = contents
                .slots
                .iter()
                .map(|slot| (slot.id.as_str(), slot))
                .collect();
            let reordered: Vec<_> = order.iter().filter_map(|&id| slots.remove(id)).collect();
            ensure!(
                order.len() == contents.slots.len() && reordered.len() == order.len(),
                "The new order must name every slot of the set once."
            );
            let present = load(
                db,
                contents
                    .slots
                    .iter()
                    .filter_map(|slot| slot.track_id.as_deref()),
            )?;
            ensure!(
                contents.slots.iter().zip(&reordered).all(|(old, new)| {
                    let free = |slot: &Slot| {
                        !slot.pinned
                            && slot
                                .track_id
                                .as_ref()
                                .is_some_and(|id| present.contains_key(id))
                    };
                    old.id == new.id || free(old)
                }),
                "Pinned, empty and missing slots must keep their place."
            );
            contents.slots = reordered.into_iter().cloned().collect();
            "Reorder set".to_owned()
        }
        "shelfAdd" => {
            let ids = unique_ids(list(&payload["trackIds"], "Track IDs")?)?;
            let present: HashSet<_> = contents
                .shelf
                .iter()
                .map(|entry| entry.track_id.as_str())
                .collect();
            let new: Vec<_> = ids.into_iter().filter(|id| !present.contains(id)).collect();
            ensure!(
                new.len() <= MAX_SLOTS,
                "The Maybe shelf can hold at most 1,000 tracks."
            );
            let added = entries(db, &new)?;
            let name = describe(added.iter().map(|entry| entry.title.as_str()), "track");
            contents.shelf.extend(added);
            format!("Add {name} to Maybe")
        }
        "shelfRemove" => {
            let ids: HashSet<_> = id_list(&payload["trackIds"], "Track IDs")?
                .into_iter()
                .collect();
            let names: Vec<_> = contents
                .shelf
                .iter()
                .filter(|entry| ids.contains(entry.track_id.as_str()))
                .map(|entry| titles[&entry.track_id].clone())
                .collect();
            contents
                .shelf
                .retain(|entry| !ids.contains(entry.track_id.as_str()));
            let name = describe(names.iter().map(String::as_str), "track");
            format!("Remove {name} from Maybe")
        }
        "unshelve" => {
            let track_id = id(&payload["trackId"])?;
            let index = contents
                .shelf
                .iter()
                .position(|entry| entry.track_id == track_id)
                .context("That track is no longer on the Maybe shelf.")?;
            let entry = contents.shelf.remove(index);
            if payload["slotId"].is_null() {
                let at = insert_at(&contents, &payload["at"])?;
                let title = describe(std::iter::once(titles[track_id].as_str()), "track");
                contents.slots.insert(at, Slot::filled(entry));
                format!("Add {title} from Maybe")
            } else {
                ensure!(
                    payload["at"].is_null(),
                    "Choose either a position or a slot."
                );
                let index = position(&contents, &payload["slotId"])?;
                fill(&mut contents.slots[index], entry, &titles)
            }
        }
        _ => bail!("Unknown set edit: {op}."),
    };
    commit(db, set, contents, &name)
}

fn step(db: &Connection, payload: &Value, redo: bool) -> Result<Value> {
    let mut set = require_set(db, &payload["id"])?;
    check_revision(&set, payload)?;
    let query = if redo {
        "SELECT id, after FROM set_history WHERE set_id = ? AND undone = 1 ORDER BY id LIMIT 1"
    } else {
        "SELECT id, before FROM set_history WHERE set_id = ? AND undone = 0 ORDER BY id DESC LIMIT 1"
    };
    let entry: Option<(i64, String)> = db
        .query_row(query, [&set.id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    if let Some((entry_id, contents)) = entry {
        set.contents =
            serde_json::from_str(&contents).context("This undo step could not be read.")?;
        touch(&mut set);
        write(db, &set)?;
        db.execute(
            "UPDATE set_history SET undone = ? WHERE id = ?",
            params![!redo, entry_id],
        )?;
    }
    view(db, &set)
}

fn duplicate(db: &Connection, payload: &Value) -> Result<Value> {
    let source = require_set(db, &payload["id"])?;
    let mut contents = source.contents.clone();
    contents.name = match &payload["name"] {
        Value::Null => format!("{} copy", contents.name),
        name => set_name(name)?,
    };
    for slot in &mut contents.slots {
        slot.id = new_id();
    }
    let time = now();
    let set = Set {
        id: new_id(),
        contents,
        created_at: time.clone(),
        updated_at: time,
        revision: 1,
        deleted: None,
    };
    write(db, &set)?;
    view(db, &set)
}

fn delete(db: &Connection, payload: &Value) -> Result<Value> {
    let mut set = require_set(db, &payload["id"])?;
    check_revision(&set, payload)?;
    let mut deleted: Vec<_> = all_sets(db)?
        .into_iter()
        .filter_map(|other| Some((other.deleted?, other.id)))
        .collect();
    deleted.sort_unstable_by(|a, b| b.cmp(a));
    set.deleted = Some(deleted.first().map_or(1, |(order, _)| order + 1));
    write(db, &set)?;
    for (_, old) in deleted.iter().skip(DELETED_KEPT - 1) {
        db.execute("DELETE FROM sets WHERE id = ?", [old])?;
        db.execute("DELETE FROM set_history WHERE set_id = ?", [old])?;
    }
    Ok(json!({"id": set.id, "name": set.contents.name}))
}

fn restore_deleted(db: &Connection, payload: &Value) -> Result<Value> {
    let mut set = stored(db, id(&payload["id"])?)?
        .filter(|set| set.deleted.is_some())
        .context("This deleted set can no longer be restored.")?;
    set.deleted = None;
    touch(&mut set);
    write(db, &set)?;
    view(db, &set)
}

fn save_as_playlist(db: &Connection, payload: &Value) -> Result<Value> {
    let set = require_set(db, &payload["id"])?;
    let name = match &payload["name"] {
        Value::Null => &set.contents.name,
        name => name.as_str().context("Enter a playlist name.")?,
    };
    let tracks = load(
        db,
        set.contents
            .slots
            .iter()
            .filter_map(|slot| slot.track_id.as_deref()),
    )?;
    let (mut ids, mut present) = (Vec::new(), HashSet::new());
    let (mut empty, mut missing, mut repeats) = (0, 0, 0);
    for slot in &set.contents.slots {
        match slot.track_id.as_deref() {
            None => empty += 1,
            Some(id) if !tracks.contains_key(id) => missing += 1,
            Some(id) if !present.insert(id) => repeats += 1,
            Some(id) => ids.push(id),
        }
    }
    ensure!(
        !ids.is_empty(),
        "This set has no tracks from your library to save."
    );
    let playlist = edits::edit_playlist(
        db,
        "createPlaylist",
        &json!({"name": name, "trackIds": ids}),
    )?;
    Ok(json!({
        "playlist": playlist, "added": ids.len(), "skippedEmpty": empty,
        "skippedMissing": missing, "skippedRepeats": repeats,
    }))
}

/// A curve from anchor slots and the levels of their tracks. A level given in the request
/// wins over the track's, and is needed where there is none.
fn anchor_curve(db: &Connection, payload: &Value) -> Result<Curve> {
    let set = require_set(db, &payload["id"])?;
    check_revision(&set, payload)?;
    let contents = &set.contents;
    let (low, high) = set_curve::range(payload)?;
    let anchors = &payload["anchors"];
    let opener = position(contents, &anchors["opener"])?;
    let closer = position(contents, &anchors["closer"])?;
    let mut peaks = id_list(&anchors["peaks"], "Peaks")?
        .into_iter()
        .map(|peak| position(contents, &json!(peak)))
        .collect::<Result<Vec<_>>>()?;
    ensure!((1..=3).contains(&peaks.len()), "Choose one to three peaks.");
    ensure!(opener < closer, "The opener must come before the closer.");
    peaks.sort_unstable();
    ensure!(
        peaks.iter().all(|&peak| peak > opener && peak < closer),
        "Each peak must come between the opener and the closer."
    );
    ensure!(
        peaks.windows(2).all(|pair| pair[0] != pair[1]),
        "Choose each peak once."
    );

    let ids = contents
        .slots
        .iter()
        .filter_map(|slot| slot.track_id.as_deref());
    let tracks = load(db, ids)?;
    let timeline = set_timeline(contents, &tracks);
    let anchors: Vec<_> = std::iter::once(opener)
        .chain(peaks)
        .chain([closer])
        .collect();
    let known = energy::levels(
        db,
        anchors
            .iter()
            .filter_map(|&index| contents.slots[index].track_id.as_deref()),
    )?;
    let (mut points, mut unknown) = (Vec::new(), Vec::new());
    for index in anchors {
        let slot = &contents.slots[index];
        let level = match &payload["levels"][&slot.id] {
            Value::Null => slot
                .track_id
                .as_ref()
                .and_then(|id| known.get(id))
                .map(|level| level.value),
            given => Some(
                given
                    .as_f64()
                    .filter(|level| level.fract() == 0. && (1. ..=10.).contains(level))
                    .context("Energy levels are whole numbers from 1 to 10.")?
                    as u8,
            ),
        };
        match level {
            Some(level) => points.push((timeline.middle(index), level)),
            None => {
                let title = slot
                    .track_id
                    .as_ref()
                    .and_then(|id| tracks.get(id))
                    .map_or(&slot.title, |track| &track.title);
                unknown.push(match title.as_str() {
                    "" => format!("slot {}", index + 1),
                    title => title.to_owned(),
                });
            }
        }
    }
    ensure!(
        unknown.is_empty(),
        "Give an energy level for: {}.",
        unknown.join(", ")
    );
    set_curve::anchored(&points, low, high)
}

/// A curve to look at before saving it.
fn preview_curve(db: &Connection, payload: &Value) -> Result<Value> {
    let curve = if !payload["anchors"].is_null() {
        anchor_curve(db, payload)?
    } else {
        let (low, high) = set_curve::range(payload)?;
        if payload["raw"].is_null() {
            let shape = set_curve::Shape::deserialize(&payload["shape"])
                .ok()
                .context("Choose a curve shape.")?;
            set_curve::template(shape, low, high)?
        } else {
            set_curve::freehand(list(&payload["raw"], "Raw points")?, low, high)?
        }
    };
    Ok(serde_json::to_value(curve)?)
}

/// Tracks played one after another, without overlap or curve.
fn track_timeline(db: &Connection, ids: &[&str]) -> Result<Value> {
    let tracks = load(db, ids.iter().copied())?;
    let levels = energy::levels(db, ids.iter().copied())?;
    let items: Vec<_> = ids
        .iter()
        .map(|&id| Item {
            slot_id: None,
            track_id: Some(id),
            title: "",
            artist: "",
        })
        .collect();
    let durations: Vec<_> = ids.iter().map(|&id| tracks.get(id)?.duration).collect();
    Ok(Timeline::mixed(&durations, 0., None).show(&items, &tracks, &levels, None))
}

pub(super) struct Play {
    id: i64,
    pub(super) track_id: String,
    pub(super) started_at: i64,
}

/// The history cut into sessions, oldest first.
pub(super) fn sessions(db: &Connection) -> Result<Vec<Vec<Play>>> {
    let mut query = db.prepare("SELECT id, track_id, started_at FROM play_events ORDER BY id")?;
    let plays = query.query_map([], |row| {
        Ok(Play {
            id: row.get(0)?,
            track_id: row.get(1)?,
            started_at: row.get(2)?,
        })
    })?;
    let mut sessions: Vec<Vec<Play>> = Vec::new();
    for play in plays {
        let play = play?;
        match sessions.last_mut() {
            Some(session)
                if session.last().is_some_and(|last| {
                    play.started_at.saturating_sub(last.started_at) <= SESSION_GAP_MS
                }) =>
            {
                session.push(play)
            }
            _ => sessions.push(vec![play]),
        }
    }
    Ok(sessions)
}

/// Past sessions, newest first. A session is named after its first play.
fn session_list(db: &Connection) -> Result<Value> {
    Ok(sessions(db)?
        .iter()
        .rev()
        .map(|plays| {
            json!({
                "sessionId": plays[0].id.to_string(), "startedAt": plays[0].started_at,
                "lastStartedAt": plays[plays.len() - 1].started_at, "trackCount": plays.len(),
            })
        })
        .collect())
}

/// A session at its recorded start times. History has no end times, so a play ends after
/// its duration or when the next one starts, whichever is first.
fn session_timeline(db: &Connection, session_id: &str) -> Result<Value> {
    let plays = sessions(db)?
        .into_iter()
        .find(|plays| plays[0].id.to_string() == session_id)
        .context("That session is no longer in the history.")?;
    let ids = plays.iter().map(|play| play.track_id.as_str());
    let tracks = load(db, ids.clone())?;
    let levels = energy::levels(db, ids)?;
    let first = plays[0].started_at;
    // A clock set back must not put a play before the one it followed.
    let mut latest = 0.0_f64;
    let starts: Vec<_> = plays
        .iter()
        .map(|play| {
            latest = latest.max(play.started_at.saturating_sub(first) as f64 / 1000.);
            latest
        })
        .collect();
    let spans: Vec<_> = plays
        .iter()
        .enumerate()
        .map(|(index, play)| {
            let start = starts[index];
            let next = starts.get(index + 1).copied();
            let duration = tracks.get(&play.track_id).and_then(|track| track.duration);
            let end = match duration {
                Some(duration) => next.map_or(start + duration, |next| next.min(start + duration)),
                None => next.unwrap_or(start),
            };
            set_mix::Span {
                start,
                end,
                timed: duration.is_some(),
            }
        })
        .collect();
    let total = spans.iter().map(|span| span.end).fold(0., f64::max);
    let timeline = Timeline {
        spans,
        total,
        length: total,
    };
    let items: Vec<_> = plays
        .iter()
        .map(|play| Item {
            slot_id: None,
            track_id: Some(&play.track_id),
            title: "",
            artist: "",
        })
        .collect();
    let mut result = timeline.show(&items, &tracks, &levels, None);
    for (index, play) in plays.iter().enumerate() {
        result["rows"][index]["playedAt"] = json!(play.started_at);
    }
    Ok(result)
}

fn energy_timeline(db: &Connection, payload: &Value) -> Result<Value> {
    let given: Vec<_> = ["playlistId", "setId", "trackIds", "sessionId"]
        .into_iter()
        .filter(|&field| !payload[field].is_null())
        .collect();
    match given[..] {
        ["setId"] => {
            let mut set = view(db, &require_set(db, &payload["setId"])?)?;
            Ok(set["timeline"].take())
        }
        ["playlistId"] => {
            let mut playlist = require(db, Playlists, id(&payload["playlistId"])?)?;
            resolve_playlist_members(db, std::slice::from_mut(&mut playlist))?;
            track_timeline(db, &id_list(&playlist["trackIds"], "Track IDs")?)
        }
        ["trackIds"] => track_timeline(db, &id_list(&payload["trackIds"], "Track IDs")?),
        ["sessionId"] => session_timeline(db, id(&payload["sessionId"])?),
        _ => bail!("Choose one playlist, set, list of tracks or session."),
    }
}

/// The sets in a backup, leaving out deleted ones. Older backups have none.
pub(super) fn read_backup(db: &Connection) -> Result<Vec<Set>> {
    let present: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'sets')",
        [],
        |row| row.get(0),
    )?;
    if !present {
        return Ok(Vec::new());
    }
    let read = || -> Result<Vec<Set>> {
        let mut query = db.prepare("SELECT id, data FROM sets ORDER BY rowid")?;
        let rows = query.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let (mut sets, mut ids) = (Vec::new(), HashSet::new());
        for row in rows {
            let (key, data) = row?;
            let set: Set = serde_json::from_str(&data).context("A set could not be read.")?;
            set.check(&key)?;
            ensure!(ids.insert(key), "Two sets have the same id.");
            if set.deleted.is_none() {
                sets.push(set);
            }
        }
        Ok(sets)
    };
    read().context("The backup contains invalid sets.")
}

/// Replaces every set, and drops undo steps that belonged to the replaced catalog.
pub(super) fn replace(db: &Connection, sets: &[Set]) -> Result<()> {
    db.execute_batch("DELETE FROM sets; DELETE FROM set_history;")?;
    for set in sets {
        db.execute(
            "INSERT INTO sets (id, data) VALUES (?, ?)",
            params![set.id, serde_json::to_string(set)?],
        )?;
    }
    Ok(())
}

pub(super) fn dispatch(library: &Library, action: &str, payload: &Value) -> Result<Value> {
    let writes = !matches!(
        action,
        "listSets"
            | "getSet"
            | "libraryStep"
            | "previewSetCurve"
            | "energyTimeline"
            | "listSessions"
    );
    library.transaction(writes, |db| match action {
        "listSets" => summaries(db),
        "getSet" => view(db, &require_set(db, &payload["id"])?),
        "createSet" => create(db, payload),
        "createSetFromMatches" => create_from_matches(db, payload),
        "updateSet" => update(db, payload),
        "duplicateSet" => duplicate(db, payload),
        "deleteSet" => delete(db, payload),
        "restoreDeletedSet" => restore_deleted(db, payload),
        "editSet" => edit(db, payload),
        "undoSet" => step(db, payload, false),
        "redoSet" => step(db, payload, true),
        "saveSetAsPlaylist" => save_as_playlist(db, payload),
        // Tells a caller which library edits came before now.
        "libraryStep" => Ok(json!(undo_step(db)?)),
        "previewSetCurve" => preview_curve(db, payload),
        "energyTimeline" => energy_timeline(db, payload),
        "listSessions" => session_list(db),
        _ => bail!("Unknown set action: {action}"),
    })
}
