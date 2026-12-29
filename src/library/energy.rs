//! Track energy, 1 to 10: what the user set, else an estimate read off the library's scale.
//!
//! Estimates stay out of the track rows, so undo cannot bring back an old one and analysis
//! cannot touch what the user set.

use super::beat_cache::signature_bytes;
use super::*;
use crate::audio::{energy as estimator, media_file_signature};
use rusqlite::types::Value as Sql;

pub(super) const ACTIONS: &[&str] = &[
    "estimateEnergy",
    "cancelEnergy",
    "energyScale",
    "tuneEnergyScale",
    "resetEnergyScale",
    "energyExport",
];

/// `raw` is null, with a reason, where the audio gave no answer.
pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS energy_estimates (
    track_id TEXT PRIMARY KEY, source_path TEXT NOT NULL, signature BLOB NOT NULL,
    extractor INTEGER NOT NULL, raw REAL, reason TEXT,
    features TEXT NOT NULL, coverage REAL NOT NULL
);
CREATE TRIGGER IF NOT EXISTS delete_energy_estimate AFTER DELETE ON tracks
BEGIN
    DELETE FROM energy_estimates WHERE track_id = OLD.id;
END;
-- Estimates that Clear took away, kept for as long as the undo step that can bring them back.
-- Not in `history` itself, so that a version without them can still undo.
CREATE TABLE IF NOT EXISTS energy_cleared (
    step INTEGER NOT NULL,
    track_id TEXT NOT NULL, source_path TEXT NOT NULL, signature BLOB NOT NULL,
    extractor INTEGER NOT NULL, raw REAL, reason TEXT,
    features TEXT NOT NULL, coverage REAL NOT NULL,
    PRIMARY KEY (step, track_id)
);
CREATE TRIGGER IF NOT EXISTS delete_energy_cleared AFTER DELETE ON history
BEGIN
    DELETE FROM energy_cleared WHERE step = OLD.id;
END;
";

const SCALE: &str = "energyScale.v1";
/// Where an untuned library reaches levels 1 and 10. Provisional, like the estimator.
const LOWEST: f64 = 0.10;
const HIGHEST: f64 = 0.85;
/// Raw scores closer than this measure the same.
const SAME: f64 = 0.005;
const MAX_REFERENCES: usize = 200;
const MOVED_SHOWN: usize = 100;
/// Beyond this many tracks, reading every estimate beats looking each one up.
const LOOKUPS: usize = 500;

pub(super) struct Level {
    pub value: u8,
    pub source: &'static str,
}

struct Row {
    path: String,
    signature: Option<FileSignature>,
    extractor: i64,
    raw: Option<f64>,
}

/// Whether something measured for a track is of its file. Size and time decide: the other parts
/// of a signature change when a drive is mounted again, and the path when the track is relinked
/// to the file it had. A file that is away keeps what it has.
pub(super) fn same_file(
    (stored_path, stored): (&str, Option<FileSignature>),
    path: &str,
    signature: Option<FileSignature>,
) -> bool {
    stored.is_some_and(|stored| match signature {
        Some(current) => current[2..4] == stored[2..4],
        None => path == stored_path,
    })
}

impl Row {
    /// Whether the estimate is of this file.
    fn describes(&self, path: &str, signature: Option<FileSignature>) -> bool {
        self.extractor == estimator::EXTRACTOR
            && same_file((&self.path, self.signature), path, signature)
    }
}

const COLUMNS: &str = "track_id, source_path, signature, extractor, raw";

fn row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, Row)> {
    let signature: Vec<u8> = row.get(2)?;
    Ok((
        row.get(0)?,
        Row {
            path: row.get(1)?,
            signature: decode_signature(&signature),
            extractor: row.get(3)?,
            raw: row.get(4)?,
        },
    ))
}

pub(super) fn decode_signature(bytes: &[u8]) -> Option<FileSignature> {
    let (fields, []) = bytes.as_chunks::<8>() else {
        return None;
    };
    let fields: &[[u8; 8]; 5] = fields.try_into().ok()?;
    Some(fields.map(i64::from_le_bytes))
}

fn stored(db: &Connection, track_id: &str) -> Result<Option<Row>> {
    Ok(db
        .prepare_cached(&format!(
            "SELECT {COLUMNS} FROM energy_estimates WHERE track_id = ?"
        ))?
        .query_row([track_id], row)
        .optional()?
        .map(|(_, row)| row))
}

/// Whether the track has an estimate that counts, also behind a set value.
pub(super) fn has_estimate(db: &Connection, track: &Value) -> Result<bool> {
    let path = track["path"].as_str().unwrap_or_default();
    Ok(stored(db, id(&track["id"])?)?.is_some_and(|row| {
        row.raw.is_some() && row.describes(path, media_file_signature(Path::new(path)))
    }))
}

/// Takes the estimates of these tracks away, for the undo step `step`.
pub(super) fn clear(db: &Connection, step: i64, ids: &[String]) -> Result<()> {
    let mut keep = db.prepare(
        "INSERT INTO energy_cleared SELECT ?1, * FROM energy_estimates WHERE track_id = ?2",
    )?;
    let mut remove = db.prepare("DELETE FROM energy_estimates WHERE track_id = ?")?;
    for id in ids {
        keep.execute(params![step, id])?;
        remove.execute([id])?;
    }
    Ok(())
}

/// Brings back what the step `step` cleared. Not over a newer estimate, and not for a file that
/// is another one by now. The tracks have to be restored first.
pub(super) fn restore(db: &Connection, step: i64) -> Result<()> {
    let mut query = db.prepare(
        "SELECT c.track_id, c.source_path, c.signature, t.path FROM energy_cleared c
         JOIN tracks t ON t.id = c.track_id WHERE c.step = ?",
    )?;
    let mut insert = db.prepare(
        "INSERT OR IGNORE INTO energy_estimates
         SELECT track_id, source_path, signature, extractor, raw, reason, features, coverage
         FROM energy_cleared WHERE step = ?1 AND track_id = ?2",
    )?;
    let mut rows = query.query([step])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let source: String = row.get(1)?;
        let signature: Vec<u8> = row.get(2)?;
        let path: String = row.get(3)?;
        let current = media_file_signature(Path::new(&path));
        if same_file((&source, decode_signature(&signature)), &path, current) {
            insert.execute(params![step, id])?;
        }
    }
    Ok(())
}

pub(super) fn manual(track: &Value) -> Option<u8> {
    level_number(&track["energyManual"])
}

fn level_number(value: &Value) -> Option<u8> {
    let level = u8::try_from(value.as_i64()?).ok()?;
    (1..=10).contains(&level).then_some(level)
}

/// The value an edit asks for. Null clears it.
pub(super) fn manual_edit(value: &Value) -> Result<Value> {
    let number = match value {
        Value::Null => return Ok(Value::Null),
        Value::String(text) if text.trim().is_empty() => return Ok(Value::Null),
        Value::String(text) => text.trim().parse().ok(),
        _ => value.as_f64(),
    };
    let level = number
        .filter(|number| number.fract() == 0.0 && (1.0..=10.0).contains(number))
        .context("Energy must be a whole number from 1 to 10.")?;
    Ok(json!(level as u8))
}

/// Keeps cleared fields out of the track, and a reference only as long as it has a level.
pub(super) fn tidy(track: &mut Object) {
    if track.get("energyManual").is_some_and(Value::is_null) {
        track.remove("energyManual");
    }
    if track
        .get("energyReference")
        .is_some_and(|value| value != true || !track.contains_key("energyManual"))
    {
        track.remove("energyReference");
    }
}

/// Drops values from a backup that no edit would have stored.
pub(super) fn clean(track: &mut Value) {
    let known = manual(track).is_some();
    if let Some(track) = track.as_object_mut() {
        if !known {
            track.remove("energyManual");
        }
        tidy(track);
    }
}

pub(super) fn check_reference(
    db: &Connection,
    old: &Value,
    update: &Object,
    updated: &Value,
) -> Result<()> {
    if update.get("energyReference") != Some(&Value::Bool(true)) || old["energyReference"] == true {
        return Ok(());
    }
    let name = title(updated);
    ensure!(
        manual(updated).is_some(),
        "Set the energy of {name} yourself before using it as a reference."
    );
    let path = updated["path"].as_str().unwrap_or_default();
    ensure!(
        stored(db, id(&updated["id"])?)?.is_some_and(|row| {
            row.raw.is_some() && row.describes(path, media_file_signature(Path::new(path)))
        }),
        "Estimate the energy of {name} before using it as a reference."
    );
    Ok(())
}

/// Smart rules compare levels as numbers.
pub(super) fn check_rule(rule: &Value) -> Result<()> {
    let value = &rule["value"];
    let number = |value: &Value| number(value).filter(|_| !value.is_boolean());
    let valid = match rule["operator"].as_str() {
        Some("empty" | "notEmpty") => true,
        Some("between") => value
            .as_array()
            .is_some_and(|ends| ends.len() == 2 && ends.iter().all(|end| number(end).is_some())),
        Some("is" | "isNot" | "lt" | "lte" | "gt" | "gte") => number(value).is_some(),
        _ => bail!("Compare energy with a number, for example at least 7."),
    };
    ensure!(valid, "Enter a number for the energy rule.");
    Ok(())
}

fn title(track: &Value) -> String {
    match track["title"].as_str().map(str::trim) {
        Some(title) if !title.is_empty() => format!("“{title}”"),
        _ => "an untitled track".into(),
    }
}

/// Turns raw scores into levels: straight lines between knots, never downwards.
struct Scale {
    knots: Vec<(f64, f64)>,
    /// What the user tuned it with, or null.
    saved: Value,
}

impl Scale {
    fn standard() -> Self {
        Self {
            knots: vec![(LOWEST, 1.0), (HIGHEST, 10.0)],
            saved: Value::Null,
        }
    }

    fn load(db: &Connection) -> Result<Self> {
        Ok(Self::saved(db)?.unwrap_or_else(Self::standard))
    }

    /// The tuned scale. One that cannot be read counts as none: it must not keep the
    /// library, or a backup of it, from opening.
    fn saved(db: &Connection) -> Result<Option<Self>> {
        let text = db
            .query_row("SELECT value FROM settings WHERE key = ?", [SCALE], |row| {
                row.get::<_, Sql>(0)
            })
            .optional()?;
        Ok(match text {
            Some(Sql::Text(text)) => serde_json::from_str(&text).ok().and_then(Self::parse),
            _ => None,
        })
    }

    /// A scale for scores of another extractor means nothing here.
    fn parse(saved: Value) -> Option<Self> {
        let knots: Vec<(f64, f64)> = serde_json::from_value(saved["knots"].clone()).ok()?;
        let (first, last) = (knots.first()?, knots.last()?);
        (saved["extractor"] == estimator::EXTRACTOR
            && saved["references"].is_array()
            && knots.len() <= MAX_REFERENCES + 2
            && first.1 == 1.0
            && last.1 == 10.0
            && knots.iter().all(|(raw, _)| (0.0..=1.0).contains(raw))
            && knots
                .windows(2)
                .all(|pair| pair[0].0 < pair[1].0 && pair[0].1 <= pair[1].1))
        .then_some(Self { knots, saved })
    }

    fn level(&self, raw: f64) -> u8 {
        let after = self.knots.partition_point(|(knot, _)| *knot <= raw);
        let value = match (after.checked_sub(1), self.knots.get(after)) {
            (None, _) => 1.0,
            (_, None) => 10.0,
            (Some(before), Some((high, top))) => {
                let (low, bottom) = self.knots[before];
                bottom + (top - bottom) * (raw - low) / (high - low)
            }
        };
        value.round().clamp(1.0, 10.0) as u8
    }

    /// The ends stay at 1 and 10. They move out only to make room for a reference past them.
    fn through(references: &[Reference]) -> Self {
        let mut knots = Vec::<(f64, f64)>::new();
        for reference in references {
            // References that measure the same agree, or `contradictions` refused them.
            if knots.last().is_none_or(|(raw, _)| reference.raw > *raw) {
                knots.push((reference.raw, f64::from(reference.level)));
            }
        }
        let end = |knot: Option<&(f64, f64)>, normal: f64, limit: f64| {
            let beyond = knot.is_some_and(|(raw, _)| (raw - limit).abs() <= (normal - limit).abs());
            if beyond { limit } else { normal }
        };
        let low = end(knots.first(), LOWEST, 0.0);
        let high = end(knots.last(), HIGHEST, 1.0);
        if knots.first().is_none_or(|(raw, _)| *raw > low) {
            knots.insert(0, (low, 1.0));
        }
        if knots.last().is_none_or(|(raw, _)| *raw < high) {
            knots.push((high, 10.0));
        }
        Self {
            knots,
            saved: Value::Null,
        }
    }
}

/// Resolves energy and vibes for tracks read in bulk.
pub(super) struct Reader {
    scale: Scale,
    rows: HashMap<String, Row>,
    pub(super) vibes: Arc<vibe::Known>,
}

impl Reader {
    pub(super) fn all(db: &Connection) -> Result<Self> {
        let mut query = db.prepare(&format!("SELECT {COLUMNS} FROM energy_estimates"))?;
        Ok(Self {
            scale: Scale::load(db)?,
            rows: query.query_map([], row)?.collect::<rusqlite::Result<_>>()?,
            vibes: vibe::known(db)?,
        })
    }

    pub(super) fn only<'a>(
        db: &Connection,
        ids: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self> {
        let mut rows = HashMap::new();
        for id in ids {
            if let Some(row) = stored(db, id)? {
                rows.insert(id.to_owned(), row);
            }
        }
        Ok(Self {
            scale: Scale::load(db)?,
            rows,
            vibes: vibe::known(db)?,
        })
    }

    /// `public_track` with energy and vibes, for the one look at the file that `missing` takes
    /// anyway.
    pub(super) fn public(&self, mut track: Value) -> Value {
        let signature = track["path"]
            .as_str()
            .map(Path::new)
            .filter(|path| path.is_absolute())
            .and_then(media_file_signature);
        track["missing"] = json!(signature.is_none());
        self.vibes.publish(&mut track, signature);
        let row = track["id"].as_str().and_then(|id| self.rows.get(id));
        let current = row.is_some_and(|row| {
            row.describes(track["path"].as_str().unwrap_or_default(), signature)
        });
        let estimate = row
            .filter(|_| current)
            .and_then(|row| row.raw)
            .map(|raw| self.scale.level(raw));
        let manual = manual(&track);
        track["energyLevel"] = json!(manual.or(estimate));
        track["energySource"] = json!(match (manual, estimate) {
            (Some(_), _) => Some("manual"),
            (None, Some(_)) => Some("estimate"),
            (None, None) => None,
        });
        // What the audio says is there too when the user set a level.
        if let Some(level) = estimate {
            track["energyEstimate"] = json!(level);
        } else if current {
            track["energyUnclear"] = json!(true);
        } else if row.is_some() && manual.is_none() {
            track["energyStale"] = json!(true);
        }
        track
    }
}

/// Stored tracks as the app reads them.
pub(super) fn publish(db: &Connection, tracks: Vec<Value>) -> Result<Vec<Value>> {
    let reader = if tracks.len() > LOOKUPS {
        Reader::all(db)?
    } else {
        Reader::only(db, tracks.iter().filter_map(|track| track["id"].as_str()))?
    };
    Ok(if tracks.len() < 128 {
        tracks
            .into_iter()
            .map(|track| reader.public(track))
            .collect()
    } else {
        tracks
            .into_par_iter()
            .map(|track| reader.public(track))
            .collect()
    })
}

/// The energy of the tracks that have one.
pub(super) fn levels<'a>(
    db: &Connection,
    ids: impl IntoIterator<Item = &'a str>,
) -> Result<HashMap<String, Level>> {
    let scale = Scale::load(db)?;
    let mut query = db.prepare_cached(
        "SELECT path, json_extract(data, '$.energyManual') FROM tracks WHERE id = ?",
    )?;
    let mut levels = HashMap::new();
    for id in ids {
        if levels.contains_key(id) {
            continue;
        }
        let Some((path, manual)) = query
            .query_row([id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Sql>(1)?))
            })
            .optional()?
        else {
            continue;
        };
        let manual = match manual {
            Sql::Integer(level) => level_number(&json!(level)),
            _ => None,
        };
        let level = if let Some(value) = manual {
            Some(Level {
                value,
                source: "manual",
            })
        } else {
            stored(db, id)?
                .filter(|row| row.describes(&path, media_file_signature(Path::new(&path))))
                .and_then(|row| row.raw)
                .map(|raw| Level {
                    value: scale.level(raw),
                    source: "estimate",
                })
        };
        if let Some(level) = level {
            levels.insert(id.to_owned(), level);
        }
    }
    Ok(levels)
}

/// What is measured from the audio, and is still true when OpenLib moves or tags the file.
const MEASURED: [&str; 3] = ["energy_estimates", "energy_cleared", "track_vibes"];

/// Lets an estimate and an analysis follow a file that OpenLib itself moved.
pub(super) fn moved(db: &Connection, track_id: &str, from: &str, to: &str) -> Result<()> {
    for table in MEASURED {
        db.execute(
            &format!("UPDATE {table} SET source_path = ? WHERE track_id = ? AND source_path = ?"),
            params![to, track_id, from],
        )?;
    }
    Ok(())
}

struct Reference {
    id: String,
    title: String,
    level: u8,
    raw: f64,
}

struct References {
    /// In order of raw score.
    usable: Vec<Reference>,
    entries: Vec<Value>,
    problems: Vec<String>,
}

fn references(db: &Connection, scale: &Scale) -> Result<References> {
    let tracks = read_rows(
        db,
        "SELECT json_object('id', id, 'path', path, 'title', json_extract(data, '$.title'),
             'energyManual', json_extract(data, '$.energyManual'))
         FROM tracks WHERE json_type(data, '$.energyReference') = 'true' ORDER BY rowid",
        [],
    )?;
    let mut result = References {
        usable: Vec::new(),
        entries: Vec::new(),
        problems: Vec::new(),
    };
    for track in tracks {
        let track_id = id(&track["id"])?;
        let path = track["path"].as_str().unwrap_or_default();
        let name = title(&track);
        let level = manual(&track);
        let row = stored(db, track_id)?;
        let problem = match &row {
            _ if level.is_none() => Some(format!("{name} has no energy level set by you.")),
            None => Some(format!(
                "{name} has no estimate. Estimate its energy again."
            )),
            Some(row) if !row.describes(path, media_file_signature(Path::new(path))) => Some(
                format!("{name} changed since its estimate. Estimate its energy again."),
            ),
            Some(row) if row.raw.is_none() => {
                Some(format!("The energy of {name} cannot be estimated."))
            }
            Some(_) => None,
        };
        let raw = row.and_then(|row| row.raw).filter(|_| problem.is_none());
        result.entries.push(json!({
            "id": track_id, "title": track["title"], "level": level, "raw": raw,
            "scaleLevel": raw.map(|raw| scale.level(raw)), "usable": raw.is_some(),
        }));
        result.problems.extend(problem);
        if let (Some(level), Some(raw)) = (level, raw) {
            result.usable.push(Reference {
                id: track_id.to_owned(),
                title: name,
                level,
                raw,
            });
        }
    }
    result
        .usable
        .sort_by(|a, b| a.raw.total_cmp(&b.raw).then(a.level.cmp(&b.level)));
    Ok(result)
}

/// Why no rising scale can pass through these references, naming them. Empty if one can.
fn contradictions(references: &[Reference]) -> Vec<String> {
    let mut found = Vec::new();
    if references.len() > MAX_REFERENCES {
        return vec![format!("Use at most {MAX_REFERENCES} reference tracks.")];
    }
    for (index, quiet) in references.iter().enumerate() {
        for driving in &references[index + 1..] {
            let same = driving.raw - quiet.raw < SAME;
            if same && quiet.level != driving.level {
                found.push(format!(
                    "{} and {} measure the same, but you set them to {} and {}.",
                    quiet.title, driving.title, quiet.level, driving.level
                ));
            } else if quiet.level > driving.level {
                found.push(format!(
                    "{} measures lower than {}, but you set it higher ({} against {}).",
                    quiet.title, driving.title, quiet.level, driving.level
                ));
            }
        }
    }
    for reference in references {
        let end = if reference.raw <= 0.0 {
            1
        } else if reference.raw >= 1.0 {
            10
        } else {
            continue;
        };
        if reference.level != end {
            found.push(format!(
                "{} is at the end of what can be measured, so it can only be {end}.",
                reference.title
            ));
        }
    }
    found
}

struct Estimated {
    id: String,
    title: Value,
    raw: f64,
}

/// The tracks that show an estimate, and how many have one that no longer counts.
fn estimated(db: &Connection) -> Result<(Vec<Estimated>, usize)> {
    let mut query = db.prepare(&format!(
        "SELECT {COLUMNS}, path, json_extract(data, '$.title'), json_extract(data, '$.energyManual')
         FROM energy_estimates JOIN tracks ON tracks.id = track_id ORDER BY tracks.rowid"
    ))?;
    let mut rows = query.query([])?;
    let (mut found, mut stale) = (Vec::new(), 0);
    while let Some(entry) = rows.next()? {
        let (id, estimate) = row(entry)?;
        let path: String = entry.get(5)?;
        if let Sql::Integer(level) = entry.get(7)?
            && level_number(&json!(level)).is_some()
        {
            continue;
        }
        if !estimate.describes(&path, media_file_signature(Path::new(&path))) {
            stale += 1;
        } else if let Some(raw) = estimate.raw {
            let title = match entry.get(6)? {
                Sql::Text(title) => json!(title),
                _ => json!(""),
            };
            found.push(Estimated { id, title, raw });
        }
    }
    Ok((found, stale))
}

/// How many tracks are at each level, from 1 to 10.
fn counts(tracks: &[Estimated], scale: &Scale) -> [usize; 10] {
    let mut counts = [0; 10];
    for track in tracks {
        counts[usize::from(scale.level(track.raw)) - 1] += 1;
    }
    counts
}

fn describe_scale(db: &Connection) -> Result<Value> {
    let scale = Scale::load(db)?;
    let references = references(db, &scale)?;
    let mut problems = references.problems;
    problems.extend(contradictions(&references.usable));
    let (tracks, stale) = estimated(db)?;
    let changed = match scale.saved["references"].as_array() {
        Some(saved) => *saved != used(&references.usable),
        None => !references.usable.is_empty(),
    };
    Ok(json!({
        "tuned": !scale.saved.is_null(), "tunedAt": scale.saved["tunedAt"],
        "knots": scale.knots, "references": references.entries, "problems": problems,
        "referencesChanged": changed, "counts": counts(&tracks, &scale),
        "estimated": tracks.len(), "stale": stale,
    }))
}

fn used(references: &[Reference]) -> Vec<Value> {
    references
        .iter()
        .map(
            |reference| json!({"id": reference.id, "level": reference.level, "raw": reference.raw}),
        )
        .collect()
}

fn tune(db: &Connection, apply: bool) -> Result<Value> {
    let old = Scale::load(db)?;
    let references = references(db, &old)?;
    let mut blocking = contradictions(&references.usable);
    if references.usable.is_empty() {
        blocking.push(
            "Mark a track as a reference first. It needs an energy level set by you and an estimate."
                .into(),
        );
    }
    let possible = blocking.is_empty();
    ensure!(!apply || possible, "{}", blocking.join(" "));
    let new = if possible {
        Scale::through(&references.usable)
    } else {
        Scale::load(db)?
    };
    let (tracks, _) = estimated(db)?;
    let moved: Vec<Value> = tracks
        .iter()
        .filter_map(|track| {
            let (from, to) = (old.level(track.raw), new.level(track.raw));
            (from != to)
                .then(|| json!({"id": track.id, "title": track.title, "from": from, "to": to}))
        })
        .collect();
    if apply {
        set_setting(
            db,
            SCALE,
            &json!({
                "extractor": estimator::EXTRACTOR, "knots": new.knots,
                "references": used(&references.usable), "tunedAt": chrono::Utc::now().to_rfc3339(),
            }),
        )?;
    }
    let mut problems = blocking;
    problems.extend(references.problems);
    Ok(json!({
        "applied": apply, "possible": possible, "problems": problems,
        "references": references.entries, "oldKnots": old.knots, "newKnots": new.knots,
        "oldCounts": counts(&tracks, &old), "newCounts": counts(&tracks, &new),
        "moved": moved.len(), "movedTracks": &moved[..moved.len().min(MOVED_SHOWN)],
    }))
}

/// Puts `E07` at the start of the notes, in place of one that is already there. Anything
/// further on is the user's own words. The line that exports manage stays apart, at the end.
fn with_energy(comment: &str, level: u8) -> String {
    let notes = crate::filetools::rekordbox_comment_notes(comment);
    let managed = &comment[notes.len()..];
    let code = format!("E{level:02}");
    let end = notes.find(char::is_whitespace).unwrap_or(notes.len());
    let rest = match notes[..end].strip_prefix('E') {
        Some(digits)
            if digits.len() == 2
                && digits.bytes().all(|digit| digit.is_ascii_digit())
                && digits.parse().is_ok_and(|level| (1..=10).contains(&level)) =>
        {
            notes[end..].to_owned()
        }
        _ if notes.is_empty() => String::new(),
        _ => format!(" {notes}"),
    };
    let gap = if notes.is_empty() && !managed.is_empty() && !managed.starts_with("\n\n") {
        "\n\n"
    } else {
        ""
    };
    format!("{code}{rest}{gap}{managed}")
}

/// With `apply` and the `expected` entries of a preview, it does what that preview said or nothing.
fn export(db: &Connection, payload: &Value) -> Result<Value> {
    let ids = unique_ids(list(&payload["ids"], "Track IDs")?)?;
    let stars = match payload["as"].as_str() {
        Some("stars") => true,
        Some("comment") => false,
        _ => bail!("Export energy as stars or as a comment."),
    };
    let apply = payload["apply"] == true;
    let levels = levels(db, ids.iter().copied())?;
    let field = if stars { "rating" } else { "comment" };
    let (mut unknown, mut unchanged, mut replaced) = (0, 0, 0);
    let mut entries = Vec::new();
    let mut changes = Vec::new();
    for track_id in ids {
        let old = require(db, Tracks, track_id)?;
        let Some(level) = levels.get(track_id) else {
            unknown += 1;
            continue;
        };
        let before = &old[field];
        let after = if stars {
            json!(f64::from(level.value.div_ceil(2)))
        } else {
            json!(with_energy(
                before.as_str().unwrap_or_default(),
                level.value
            ))
        };
        if equal(before, &after) {
            unchanged += 1;
            continue;
        }
        if stars && before.as_f64().is_some_and(|rating| rating > 0.0) {
            replaced += 1;
        }
        entries.push(json!({
            "id": track_id, "title": old["title"], "energyLevel": level.value,
            "energySource": level.source, "before": before, "after": after,
        }));
        if apply {
            let updated = merge(&old, Object::from_iter([(field.into(), after)]));
            record(db, &mut changes, Tracks, Some(&old), Some(&updated))?;
        }
    }
    if apply && !payload["expected"].is_null() {
        let expected = list(&payload["expected"], "Expected changes")?;
        let same = |(entry, expected): (&Value, &Value)| {
            ["id", "before", "after"]
                .iter()
                .all(|field| equal(&entry[field], &expected[field]))
        };
        ensure!(
            entries.len() == expected.len() && entries.iter().zip(expected).all(same),
            "Something changed since this was opened. Check the new numbers and confirm again."
        );
    }
    history(db, &changes)?;
    Ok(json!({
        "as": payload["as"], "applied": apply, "changed": entries.len(), "unchanged": unchanged,
        "unknown": unknown, "ratingsReplaced": replaced, "entries": entries,
    }))
}

pub(super) fn copy_snapshot(source: &Connection, target: &Connection) -> Result<()> {
    let mut query = source.prepare(
        "SELECT track_id, source_path, signature, extractor, raw, reason, features, coverage
         FROM energy_estimates WHERE EXISTS(SELECT 1 FROM tracks WHERE id = track_id)",
    )?;
    let mut rows = query.query([])?;
    let mut insert =
        target.prepare("INSERT INTO energy_estimates VALUES (?, ?, ?, ?, ?, ?, ?, ?)")?;
    while let Some(row) = rows.next()? {
        let values = (0..8)
            .map(|index| row.get::<_, Sql>(index))
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // An estimate can be made again, so a broken one is left out.
        let valid = match values.as_slice() {
            [
                Sql::Text(_),
                Sql::Text(_),
                Sql::Blob(signature),
                Sql::Integer(_),
                raw,
                Sql::Text(_) | Sql::Null,
                Sql::Text(features),
                Sql::Real(coverage),
            ] => {
                let raw = match raw {
                    Sql::Null => true,
                    Sql::Real(raw) => (0.0..=1.0).contains(raw),
                    _ => false,
                };
                raw && decode_signature(signature).is_some()
                    && serde_json::from_str::<Object>(features).is_ok()
                    && coverage.is_finite()
            }
            _ => false,
        };
        if valid {
            insert.execute(rusqlite::params_from_iter(values))?;
        }
    }
    Ok(())
}

/// Takes over the scale of a backup, or the standard one if it has none.
pub(super) fn copy_scale(source: Option<&Connection>, target: &Connection) -> Result<()> {
    let saved = match source {
        Some(source) => Scale::saved(source)?,
        None => None,
    };
    match saved {
        Some(scale) => set_setting(target, SCALE, &scale.saved),
        None => reset_scale(target),
    }
}

fn reset_scale(db: &Connection) -> Result<()> {
    db.execute("DELETE FROM settings WHERE key = ?", [SCALE])?;
    Ok(())
}

pub(super) fn dispatch(library: &Library, action: &str, payload: &Value) -> Result<Value> {
    match action {
        "estimateEnergy" => library.estimate_energy(payload, &estimator::estimate),
        "cancelEnergy" => {
            library.energy_cancelled.fetch_add(1, Ordering::Relaxed);
            Ok(json!({"cancelled": true}))
        }
        "energyScale" => library.transaction(false, describe_scale),
        "tuneEnergyScale" => {
            let apply = payload["apply"] == true;
            library.transaction(apply, |db| tune(db, apply))
        }
        "resetEnergyScale" => library.transaction(true, |db| {
            reset_scale(db)?;
            describe_scale(db)
        }),
        "energyExport" => library.transaction(payload["apply"] == true, |db| export(db, payload)),
        _ => bail!("Unknown energy action: {action}"),
    }
}

/// `status`, or "unknown" where the audio gave no answer.
fn saved_estimate(db: &Connection, track_id: &str, status: &str) -> Result<Value> {
    let (raw, reason, features, coverage) = db
        .query_row(
            "SELECT raw, reason, features, coverage FROM energy_estimates WHERE track_id = ?",
            [track_id],
            |row| {
                Ok((
                    row.get::<_, Option<f64>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, f64>(3)?,
                ))
            },
        )
        .optional()?
        .context("Track no longer exists.")?;
    let status = if raw.is_some() { status } else { "unknown" };
    Ok(json!({
        "status": status, "raw": raw, "reason": reason, "coverageSeconds": coverage,
        "features": serde_json::from_str::<Value>(&features)?,
    }))
}

pub(super) fn location(db: &Connection, track_id: &str) -> Result<Option<String>> {
    Ok(db
        .query_row("SELECT path FROM tracks WHERE id = ?", [track_id], |row| {
            row.get(0)
        })
        .optional()?)
}

type Estimator<'a> = &'a dyn Fn(&Path, &dyn Fn() -> bool) -> Result<Option<estimator::Estimate>>;

impl Library {
    /// One result per track. Trouble with one does not stop the others.
    fn estimate_energy(&self, payload: &Value, estimator: Estimator<'_>) -> Result<Value> {
        let ids = unique_ids(list(&payload["ids"], "Track IDs")?)?;
        let again = payload["again"] == true;
        let generation = self.analysis_generation();
        let round = self.energy_cancelled.load(Ordering::Relaxed);
        let wanted = || {
            self.analysis_generation() == generation
                && self.energy_cancelled.load(Ordering::Relaxed) == round
        };
        let mut results = Vec::with_capacity(ids.len());
        for id in ids {
            let outcome = if wanted() {
                self.estimate_track(id, again, generation, &wanted, estimator)
            } else {
                Ok(json!({"status": "cancelled"}))
            };
            let mut result = outcome.unwrap_or_else(
                |error| json!({"status": "failed", "reason": format!("{error:#}")}),
            );
            result["id"] = json!(id);
            let levels = self.transaction(false, |db| levels(db, [id]))?;
            let level = levels.get(id);
            result["energyLevel"] = json!(level.map(|level| level.value));
            result["energySource"] = json!(level.map(|level| level.source));
            results.push(result);
        }
        Ok(json!({"results": results}))
    }

    fn estimate_track(
        &self,
        track_id: &str,
        again: bool,
        generation: u64,
        wanted: &dyn Fn() -> bool,
        estimator: Estimator<'_>,
    ) -> Result<Value> {
        let (location, saved) = self.transaction(false, |db| {
            Ok((
                location(db, track_id)?.context("Track no longer exists.")?,
                stored(db, track_id)?,
            ))
        })?;
        let path = Path::new(&location);
        let signature = media_file_signature(path)
            .filter(|_| path.is_absolute())
            .context("The track file is missing. Relink it before estimating its energy.")?;
        if !again && saved.is_some_and(|row| row.describes(&location, Some(signature))) {
            return saved_estimate(&self.connect()?, track_id, "fresh");
        }
        let Some(estimate) = estimator(path, wanted)
            .with_context(|| format!("Could not decode {}.", path.display()))?
        else {
            return Ok(json!({"status": "cancelled"}));
        };
        self.transaction(true, |db| {
            self.check_source(db, track_id, &location, signature, generation)?;
            // Stopped while this waited for its turn to write.
            if !wanted() {
                return Ok(json!({"status": "cancelled"}));
            }
            db.execute(
                "INSERT OR REPLACE INTO energy_estimates VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    track_id,
                    location,
                    &signature_bytes(signature)[..],
                    estimator::EXTRACTOR,
                    estimate.raw,
                    estimate.reason,
                    estimate.features.to_string(),
                    estimate.coverage,
                ],
            )?;
            saved_estimate(db, track_id, "estimated")
        })
    }

    /// Refuses a result that is no longer about the track it was measured for.
    pub(super) fn check_source(
        &self,
        db: &Connection,
        track_id: &str,
        path: &str,
        signature: FileSignature,
        generation: u64,
    ) -> Result<()> {
        ensure!(
            generation == self.analysis_generation()
                && location(db, track_id)?.as_deref() == Some(path)
                && media_file_signature(Path::new(path)) == Some(signature),
            "Track source changed during analysis. Try again."
        );
        Ok(())
    }

    /// Keeps the estimate and the vibes of a file whose tags OpenLib just wrote. `stamp` is from
    /// `filetools::stamp`, taken before, and `written` is the file it put there.
    pub(crate) fn keep_energy_estimate(
        &self,
        track_id: &str,
        path: &Path,
        stamp: &Value,
        written: FileSignature,
    ) -> Result<()> {
        let before = |field: usize| {
            stamp[field]
                .as_str()
                .and_then(|text| text.parse::<i64>().ok())
        };
        self.transaction(true, |db| {
            for table in MEASURED {
                // A cleared estimate can be there once for each step that cleared one.
                let rows: Vec<(String, Vec<u8>)> = db
                    .prepare(&format!(
                        "SELECT DISTINCT source_path, signature FROM {table} WHERE track_id = ?"
                    ))?
                    .query_map([track_id], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()?;
                for (source, old) in rows {
                    if let Some(signature) = decode_signature(&old)
                        && Path::new(&source) == path
                        && Some(signature[2]) == before(2)
                        && Some(signature[3]) == before(3)
                        && let Some(signature) = media_file_signature(path)
                        && signature[..4] == written[..4]
                    {
                        db.execute(
                            &format!(
                                "UPDATE {table} SET signature = ?1
                                 WHERE track_id = ?2 AND signature = ?3"
                            ),
                            params![&signature_bytes(signature)[..], track_id, old],
                        )?;
                    }
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests;
