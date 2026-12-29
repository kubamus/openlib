use super::*;
use crate::mix_phrase::{self, GridPoint};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Read};

const MAX_IMPORT_BYTES: u64 = 2 * 1024 * 1024;
const MAX_REGIONS: usize = 4096;
const MAX_VOCAL_EVENTS: usize = 8192;
const HOT_CUE_SLOTS: u64 = 8;
const MAX_SUGGESTIONS: usize = 12;
/// Of these, at most this many that say no more than that something starts.
const MAX_UNNAMED: usize = 4;
/// Below this, a time is only a rough one.
const USABLE_TIME: f64 = 0.48;
const IMPORT_ALGORITHM: &str = "songformer-import-v1";

pub(super) const ACTIONS: &[&str] = &[
    "getPhraseMap",
    "savePhraseMap",
    "resetPhraseMap",
    "importPhraseMap",
    "applyPhraseCue",
];

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PhraseMap {
    duration: f64,
    sections: Vec<Section>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    phrases: Vec<Phrase>,
    vocal_events: Vec<VocalEvent>,
    algorithm: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provenance: Option<Provenance>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Provenance {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    vocal_sources: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native_algorithm: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    native_phrases: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    native_mix_anchors: usize,
}

fn is_zero(number: &usize) -> bool {
    *number == 0
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Section {
    start: f64,
    end: f64,
    label: String,
    confidence: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    boundary_confidence: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mix_anchor: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Phrase {
    start: f64,
    end: f64,
    confidence: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum VocalKind {
    Start,
    End,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct VocalEvent {
    time: f64,
    kind: VocalKind,
    confidence: f64,
}

#[derive(Serialize)]
struct CueSuggestion {
    time: f64,
    name: String,
    reason: &'static str,
    /// How sure the time is.
    confidence: f64,
    #[serde(skip)]
    vocal: bool,
    /// Says what happens there, and not only that something does.
    #[serde(skip)]
    named: bool,
}

fn non_blank(value: &str, max_chars: usize) -> bool {
    !value.trim().is_empty()
        && !value.chars().any(char::is_control)
        && value.chars().count() <= max_chars
}

fn valid_confidence(value: f64) -> bool {
    (0.0..=1.0).contains(&value)
}

fn validate_regions(
    regions: impl IntoIterator<Item = (f64, f64, f64)>,
    duration: f64,
    label: &str,
) -> Result<()> {
    let mut previous_end = 0.0;
    for (start, end, confidence) in regions {
        ensure!(
            start.is_finite()
                && end.is_finite()
                && start >= previous_end
                && end > start
                && end <= duration,
            "{label} must be ordered, non-overlapping, and inside the track."
        );
        ensure!(
            valid_confidence(confidence),
            "Confidence must be between 0 and 1."
        );
        previous_end = end;
    }
    Ok(())
}

impl PhraseMap {
    fn parse(value: Value) -> Result<Self> {
        let map: Self = serde_json::from_value(value).context("Invalid phrase-map schema.")?;
        map.validate()?;
        Ok(map)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.duration.is_finite() && self.duration > 0.0,
            "Invalid phrase-map duration."
        );
        ensure!(
            non_blank(&self.algorithm, 100),
            "Invalid phrase-map algorithm."
        );
        ensure!(
            self.sections.len() <= MAX_REGIONS
                && self.phrases.len() <= MAX_REGIONS
                && self.vocal_events.len() <= MAX_VOCAL_EVENTS,
            "The phrase map has too many markers."
        );
        validate_regions(
            self.sections.iter().map(|s| (s.start, s.end, s.confidence)),
            self.duration,
            "Sections",
        )?;
        validate_regions(
            self.phrases.iter().map(|p| (p.start, p.end, p.confidence)),
            self.duration,
            "Phrases",
        )?;
        for section in &self.sections {
            ensure!(
                non_blank(&section.label, 100),
                "Each section needs a valid label."
            );
            ensure!(
                section.boundary_confidence.is_none_or(valid_confidence),
                "Boundary confidence must be between 0 and 1."
            );
            if let Some(anchor) = section.mix_anchor {
                ensure!(
                    (section.start..section.end).contains(&anchor),
                    "A mix anchor must be within its section."
                );
            }
        }
        let mut previous = None;
        for (index, event) in self.vocal_events.iter().enumerate() {
            ensure!(
                (0.0..=self.duration).contains(&event.time)
                    && previous.is_none_or(|previous| event.time > previous)
                    && event.kind
                        == if index % 2 == 0 {
                            VocalKind::Start
                        } else {
                            VocalKind::End
                        },
                "Vocal markers must be ordered start/end pairs inside the track."
            );
            ensure!(
                valid_confidence(event.confidence),
                "Confidence must be between 0 and 1."
            );
            previous = Some(event.time);
        }
        ensure!(
            self.vocal_events.len() % 2 == 0,
            "Every vocal start must have an end."
        );
        Ok(())
    }

    fn contains_suggestion(&self, time: f64) -> bool {
        let nearby = |candidate: f64| (time - candidate).abs() <= 0.001;
        self.sections.iter().any(|section| {
            nearby(section.start) || nearby(section.end) || section.mix_anchor.is_some_and(nearby)
        }) || self
            .phrases
            .iter()
            .any(|phrase| nearby(phrase.start) || nearby(phrase.end))
            || self.vocal_events.iter().any(|event| nearby(event.time))
    }

    fn suggestions(&self) -> Vec<CueSuggestion> {
        let mut candidates = Vec::new();
        let mut add = |time, name: String, reason, confidence: f64, vocal, named| {
            if (0.0..self.duration).contains(&time) {
                candidates.push(CueSuggestion {
                    time,
                    name,
                    reason,
                    confidence,
                    vocal,
                    named,
                });
            }
        };
        for (index, section) in self.sections.iter().enumerate() {
            let label = section.label.trim().to_ascii_lowercase();
            // Of a row of sections with one label, the first one is where it begins.
            let continued = index > 0
                && self.sections[index - 1].label.trim().eq_ignore_ascii_case(&label);
            let boundary = section.boundary_confidence.unwrap_or(section.confidence);
            let named = match label.as_str() {
                "intro" if section.end - section.start >= 3.0 && section.confidence >= 0.5 => {
                    Some((
                        "Mix in",
                        "Intro with room to blend. Check the lead-in and vocals.",
                    ))
                }
                "outro" if section.end - section.start >= 3.0 && section.confidence >= 0.5 => {
                    Some(("Mix out", "Outro with room to blend. Check for vocals."))
                }
                "chorus" | "hook" | "refrain" if section.confidence >= 0.5 => {
                    Some(("Hook", "Start of the labeled chorus or hook."))
                }
                "drop" if section.confidence >= 0.5 => Some(("Drop", "Start of the labeled drop.")),
                "breakdown" if section.confidence >= 0.55 => {
                    Some(("Breakdown", "Start of the labeled breakdown."))
                }
                _ => None,
            }
            .filter(|_| !continued);
            if let Some(anchor) = section.mix_anchor {
                let name = named.map_or("Mix anchor", |(name, _)| name);
                add(
                    anchor,
                    name.into(),
                    "Mix anchor from the current phrase map.",
                    // Older and imported maps only say how sure the label is.
                    section.boundary_confidence.unwrap_or((0.18 + section.confidence).min(0.9)),
                    false,
                    named.is_some(),
                );
            } else if let Some((name, reason)) = named {
                add(
                    section.start,
                    name.into(),
                    reason,
                    boundary,
                    false,
                    true,
                );
            } else if index > 0 && boundary >= USABLE_TIME {
                let name = if label == "unknown" {
                    "Arrangement change".into()
                } else {
                    section.label.clone()
                };
                add(
                    section.start,
                    name,
                    "Measured arrangement change at the source time.",
                    boundary.min(0.7),
                    false,
                    false,
                );
            }
        }
        for phrase in &self.phrases {
            if phrase.confidence >= 0.56 {
                add(
                    phrase.start,
                    "Phrase start".into(),
                    "Start of a supported phrase in the current map.",
                    phrase.confidence,
                    false,
                    false,
                );
            }
        }
        let mut last_vocal_end = None;
        for pair in self.vocal_events.chunks_exact(2) {
            let [entry, exit] = pair else {
                continue;
            };
            if entry.confidence >= 0.6 && last_vocal_end.is_none_or(|end| entry.time - end >= 3.0) {
                let name = if last_vocal_end.is_none() {
                    "First vocal"
                } else {
                    "Vocal entry"
                };
                add(
                    entry.time,
                    name.into(),
                    "Vocal evidence at the original timing.",
                    entry.confidence,
                    true,
                    true,
                );
            }
            last_vocal_end = Some(exit.time);
        }
        let useful = |cue: &CueSuggestion| cue.named && cue.confidence >= USABLE_TIME;
        candidates.sort_by(|a, b| {
            useful(b)
                .cmp(&useful(a))
                .then_with(|| b.confidence.total_cmp(&a.confidence))
                .then_with(|| b.vocal.cmp(&a.vocal))
                .then_with(|| a.time.total_cmp(&b.time))
        });
        let mut suggestions: Vec<CueSuggestion> = Vec::new();
        let mut unnamed = 0;
        for candidate in candidates {
            if suggestions.iter().any(|other| {
                // Preserve distinct pickups even when they are close to a launch anchor.
                let tolerance = if candidate.vocal || other.vocal {
                    0.015
                } else {
                    0.25
                };
                (other.time - candidate.time).abs() < tolerance
            }) {
                continue;
            }
            if !candidate.named {
                if unnamed == MAX_UNNAMED {
                    continue;
                }
                unnamed += 1;
            }
            suggestions.push(candidate);
            if suggestions.len() == MAX_SUGGESTIONS {
                break;
            }
        }
        suggestions
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Stored {
    file: String,
    grid: String,
    map: PhraseMap,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inherited_grid: Option<InheritedGrid>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct InheritedGrid {
    algorithm: String,
    anchors: Vec<f64>,
    phrases: Vec<Phrase>,
}

impl InheritedGrid {
    fn remove_from(&self, map: &mut PhraseMap) {
        for section in &mut map.sections {
            if section
                .mix_anchor
                .is_some_and(|time| self.anchors.contains(&time))
            {
                section.mix_anchor = None;
            }
        }
        map.phrases.retain(|phrase| !self.phrases.contains(phrase));
    }
}

#[derive(Default)]
struct StoredMaps {
    generated: Option<Stored>,
    curated: Option<Stored>,
}

impl StoredMaps {
    fn load(db: &Connection, track_id: &str) -> Result<Self> {
        let row: Option<(Option<String>, Option<String>)> = db
            .query_row(
                "SELECT generated, curated FROM phrase_maps WHERE track_id = ?",
                [track_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let parse = |raw: Option<String>| -> Result<Option<Stored>> {
            raw.map(|raw| {
                let stored: Stored =
                    serde_json::from_str(&raw).context("The saved phrase map is unreadable.")?;
                stored.map.validate()?;
                Ok(stored)
            })
            .transpose()
        };
        match row {
            Some((generated, curated)) => Ok(Self {
                generated: parse(generated)?,
                curated: parse(curated)?,
            }),
            None => Ok(Self::default()),
        }
    }

    fn duration(&self, input: &Input, track: &Value) -> Option<f64> {
        self.generated
            .as_ref()
            .filter(|stored| stored.file == input.file)
            .or_else(|| {
                self.curated
                    .as_ref()
                    .filter(|stored| stored.file == input.file)
            })
            .map(|stored| stored.map.duration)
            .or_else(|| known_duration(track))
    }

    fn usable_generated(&self, input: &Input, algorithm: &str) -> Option<&PhraseMap> {
        self.generated
            .as_ref()
            .filter(|stored| {
                // The grid may be another one by now: the map comes from the sound alone.
                stored.file == input.file && stored.map.algorithm == algorithm
            })
            .map(|stored| &stored.map)
    }

    fn usable_curated(&self, input: &Input) -> Option<&Stored> {
        self.curated
            .as_ref()
            .filter(|stored| stored.file == input.file)
    }

    fn effective_curated(&self, input: &Input, algorithm: &str) -> Option<PhraseMap> {
        let authored = self.usable_curated(input)?;
        let mut result = authored.map.clone();
        if let Some(inherited) = &authored.inherited_grid
            && inherited.algorithm != algorithm
        {
            inherited.remove_from(&mut result);
        }
        if result.algorithm == IMPORT_ALGORITHM
            && let Some(native) = self.usable_generated(input, algorithm)
        {
            merge_native(&mut result, native);
        }
        Some(result)
    }

    fn inherited_grid(
        &self,
        input: &Input,
        algorithm: &str,
        map: &PhraseMap,
    ) -> Option<InheritedGrid> {
        let mut inherited = if let Some(authored) = self.usable_curated(input) {
            authored
                .inherited_grid
                .clone()
                .filter(|inherited| inherited.algorithm == algorithm)?
        } else {
            // On the first edit of a live estimate, mark only its untouched
            // grid landmarks as derived data. A moved or new point is authored.
            let native = self.usable_generated(input, algorithm)?;
            if map.algorithm != native.algorithm {
                return None;
            }
            InheritedGrid {
                algorithm: algorithm.to_owned(),
                anchors: native
                    .sections
                    .iter()
                    .filter_map(|s| s.mix_anchor)
                    .collect(),
                phrases: native.phrases.clone(),
            }
        };
        inherited
            .anchors
            .retain(|time| map.sections.iter().any(|s| s.mix_anchor == Some(*time)));
        inherited
            .phrases
            .retain(|phrase| map.phrases.contains(phrase));
        (!inherited.anchors.is_empty() || !inherited.phrases.is_empty()).then_some(inherited)
    }

    fn effective_map(&self, input: &Input, algorithm: &str) -> Option<PhraseMap> {
        self.effective_curated(input, algorithm)
            .or_else(|| self.usable_generated(input, algorithm).cloned())
    }

    fn response(&self, current: Option<&Input>, algorithm: &str) -> Value {
        let generated = current.and_then(|input| self.usable_generated(input, algorithm));
        let curated = current.and_then(|input| self.effective_curated(input, algorithm));
        let stale = self.generated.is_some() && generated.is_none()
            || self.curated.is_some() && curated.is_none();
        let source = if curated.is_some() {
            "curated"
        } else if generated.is_some() {
            "generated"
        } else {
            "none"
        };
        let effective = curated.as_ref().or(generated);
        let map = json!(effective);
        // About the map that is shown, with the bars of the sound if they are known.
        let grid_mismatch = current.zip(effective).is_some_and(|(input, map)| {
            let anchors: Vec<_> = map.sections.iter().filter_map(|s| s.mix_anchor).collect();
            // The longest phrases have eight bars.
            let phrases = generated.unwrap_or(map).phrases.iter();
            let bar = phrases.map(|phrase| (phrase.end - phrase.start) / 8.0).max_by(f64::total_cmp);
            mix_phrase::grid_misses(&input.grid_points, &anchors, bar)
        });
        json!({
            "mapRevision": effective.map(|_| map_revision(&map)),
            "map": map,
            "curated": curated,
            "generated": generated,
            "suggestions": effective.map(PhraseMap::suggestions).unwrap_or_default(),
            "source": source,
            "stale": stale,
            "hasGrid": current.is_some_and(|input| input.has_grid),
            "fileRevision": current.map(|input| &input.file),
            "gridMismatch": grid_mismatch,
            "gridRevision": current.map(|input| &input.grid),
        })
    }

    fn store(
        &mut self,
        db: &Connection,
        track_id: &str,
        generated: bool,
        stored: Stored,
    ) -> Result<()> {
        let encoded = serde_json::to_string(&stored)?;
        if generated {
            db.execute(
                "INSERT INTO phrase_maps(track_id, generated) VALUES (?, ?)
                        ON CONFLICT(track_id) DO UPDATE SET generated = excluded.generated",
                params![track_id, encoded],
            )?;
            self.generated = Some(stored);
        } else {
            db.execute(
                "INSERT INTO phrase_maps(track_id, curated) VALUES (?, ?)
                        ON CONFLICT(track_id) DO UPDATE SET curated = excluded.curated",
                params![track_id, encoded],
            )?;
            self.curated = Some(stored);
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Input {
    path: PathBuf,
    file: String,
    signature: FileSignature,
    grid: String,
    has_grid: bool,
    grid_points: Vec<GridPoint>,
}

fn grid_key(track: &Value) -> Result<String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&json!({
            "grid": track["grid"], "bpm": track["bpm"],
        }))?)
    ))
}

fn map_revision(map: &Value) -> String {
    format!("{:x}", Sha256::digest(map.to_string().as_bytes()))
}

impl Input {
    fn capture(track: &Value) -> Result<Option<Self>> {
        let path = PathBuf::from(
            track["path"]
                .as_str()
                .context("The track has no file path.")?,
        );
        let info = match fs::metadata(&path) {
            Ok(info) if info.is_file() => info,
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("The audio file is unavailable."),
        };
        let signature =
            signature_from_metadata(&info).context("Unable to identify this audio file.")?;
        let mut file = File::open(&path).context("Could not read the audio file.")?;
        let mut digest = Sha256::new();
        io::copy(&mut file, &mut digest)?;
        ensure!(
            signature_from_metadata(&file.metadata()?) == Some(signature)
                && fs::metadata(&path)
                    .ok()
                    .and_then(|info| signature_from_metadata(&info))
                    == Some(signature),
            "The audio file changed while it was being read. Try again."
        );
        Ok(Some(Self {
            path,
            file: format!("{:x}", digest.finalize()),
            signature,
            grid: grid_key(track)?,
            has_grid: has_grid(track),
            grid_points: mix_phrase::grid(track, f64::MAX),
        }))
    }

    /// Checks the file and takes over the grid, which may have changed since `capture`.
    fn refresh(&mut self, track: &Value) -> Result<()> {
        self.verify(track, false)?;
        self.grid = grid_key(track)?;
        self.has_grid = has_grid(track);
        self.grid_points = mix_phrase::grid(track, f64::MAX);
        Ok(())
    }

    fn verify(&self, track: &Value, check_grid: bool) -> Result<()> {
        ensure!(
            track["path"].as_str().map(Path::new) == Some(self.path.as_path())
                && fs::metadata(&self.path)
                    .ok()
                    .and_then(|info| signature_from_metadata(&info))
                    == Some(self.signature)
                && (!check_grid || grid_key(track)? == self.grid),
            "The file or beatgrid changed. Review the current phrase map first."
        );
        Ok(())
    }
}

fn existing_track(lib: &Library, track_id: &str) -> Result<Value> {
    lib.transaction(false, |db| require(db, Tracks, track_id))
}

fn has_grid(track: &Value) -> bool {
    track["grid"].as_array().is_some_and(|markers| {
        markers.iter().any(|marker| {
            marker["time"].as_f64().is_some_and(|time| time >= 0.0)
                && (marker["bpm"].as_f64().is_some_and(|bpm| bpm > 0.0)
                    || track["bpm"].as_f64().is_some_and(|bpm| bpm > 0.0))
        })
    })
}

fn known_duration(track: &Value) -> Option<f64> {
    track["duration"]
        .as_f64()
        .filter(|value| value.is_finite() && *value > 0.0)
}

fn import_json(argument: &Value) -> Result<Value> {
    let source = path(argument)?;
    ensure!(source.is_file(), "Choose a local JSON file.");
    let mut input = Vec::new();
    File::open(source)?
        .take(MAX_IMPORT_BYTES + 1)
        .read_to_end(&mut input)?;
    ensure!(
        input.len() as u64 <= MAX_IMPORT_BYTES,
        "The phrase JSON file is too large."
    );
    serde_json::from_slice(&input).context("Invalid phrase JSON file.")
}

fn add_default_confidences(rows: &mut Value) {
    if let Some(rows) = rows.as_array_mut() {
        for row in rows.iter_mut().filter_map(Value::as_object_mut) {
            row.entry("confidence").or_insert(json!(0.5));
        }
    }
}

const AGREEMENT_SECS: f64 = 0.5;

fn merge_native(imported: &mut PhraseMap, native: &PhraseMap) {
    // All derived entries remain an overlay. A grid or algorithm edit removes
    // them until native evidence is fresh again; imported/manual regions stay.
    let mut anchors = 0;
    for section in &mut imported.sections {
        if section.mix_anchor.is_some() {
            continue;
        }
        let matched = native
            .sections
            .iter()
            .filter(|candidate| (candidate.start - section.start).abs() <= AGREEMENT_SECS)
            .filter_map(|candidate| Some((candidate.start, candidate.mix_anchor?, candidate.boundary_confidence)))
            .filter(|(_, anchor, _)| (section.start..section.end).contains(anchor))
            .min_by(|a, b| {
                (a.0 - section.start)
                    .abs()
                    .total_cmp(&(b.0 - section.start).abs())
            });
        if let Some((_, anchor, sure)) = matched {
            section.mix_anchor = Some(anchor);
            // How sure the label is says nothing about the time of the anchor.
            section.boundary_confidence = section.boundary_confidence.or(sure);
            anchors += 1;
        }
    }
    let mut phrases = 0;
    for phrase in &native.phrases {
        if imported.phrases.len() >= MAX_REGIONS {
            break;
        }
        if phrase.end > imported.duration {
            continue;
        }
        // Never bend measured times. Keep subdivisions only when compatible
        // with one semantic section and with any user/import-authored phrases.
        let compatible = imported.sections.iter().any(|section| {
            phrase.start >= section.start - AGREEMENT_SECS
                && phrase.end <= section.end + AGREEMENT_SECS
        }) && imported
            .phrases
            .iter()
            .all(|other| other.end <= phrase.start || other.start >= phrase.end);
        if compatible {
            imported.phrases.push(phrase.clone());
            phrases += 1;
        }
    }
    if anchors > 0 || phrases > 0 {
        imported.phrases.sort_by(|a, b| a.start.total_cmp(&b.start));
        let provenance = imported.provenance.get_or_insert_with(Default::default);
        provenance.native_algorithm = Some(native.algorithm.clone());
        provenance.native_phrases = phrases;
        provenance.native_mix_anchors = anchors;
    }
}

fn strip_unchanged_overlay(submitted: &mut PhraseMap, authored: &PhraseMap, effective: &PhraseMap) {
    submitted
        .phrases
        .retain(|phrase| authored.phrases.contains(phrase) || !effective.phrases.contains(phrase));
    for section in &mut submitted.sections {
        // A borrowed anchor tells which section this was, also after both edges moved.
        let mut pairs = authored.sections.iter().zip(&effective.sections);
        let same_anchor = pairs.clone().find(|(_, visible)| {
            visible.mix_anchor.is_some() && visible.mix_anchor == section.mix_anchor
        });
        let before = same_anchor.or_else(|| {
            pairs.find(|(old, _)| old.start == section.start || old.end == section.end)
        });
        if let Some((original, visible)) = before {
            if section.mix_anchor == visible.mix_anchor {
                section.mix_anchor = original.mix_anchor;
            }
            if section.boundary_confidence == visible.boundary_confidence {
                section.boundary_confidence = original.boundary_confidence;
            }
        }
    }
    if let Some(provenance) = &mut submitted.provenance {
        provenance.native_algorithm = None;
        provenance.native_phrases = 0;
        provenance.native_mix_anchors = 0;
    }
}

fn combine_vocals(
    base: Value,
    sidecar: Option<Value>,
    duration: f64,
) -> Result<(Vec<VocalEvent>, Vec<String>, usize)> {
    let parse = |mut rows: Value| -> Result<Vec<VocalEvent>> {
        add_default_confidences(&mut rows);
        let vocal_events = serde_json::from_value(rows).context("Invalid vocal events.")?;
        let map = PhraseMap {
            duration,
            sections: Vec::new(),
            phrases: Vec::new(),
            vocal_events,
            algorithm: IMPORT_ALGORITHM.into(),
            provenance: None,
        };
        map.validate()?;
        Ok(map.vocal_events)
    };
    let mut events = parse(base)?;
    let mut sources = Vec::new();
    if !events.is_empty() {
        sources.push("phrase JSON".to_owned());
    }
    let mut conflicts = 0;
    if let Some(sidecar) = sidecar {
        let sidecar = parse(sidecar)?;
        let mut accepted = false;
        for pair in sidecar.chunks_exact(2) {
            let start = pair[0].time;
            let end = pair[1].time;
            if events.chunks_exact(2).any(|original| {
                (original[0].time - start).abs() <= 0.02 && (original[1].time - end).abs() <= 0.02
            }) {
                continue;
            }
            if events
                .chunks_exact(2)
                .any(|original| original[0].time <= end && original[1].time >= start)
            {
                conflicts += 1;
                continue;
            }
            events.extend_from_slice(pair);
            accepted = true;
        }
        if accepted {
            sources.push("vocal sidecar".to_owned());
            events.sort_by(|a, b| a.time.total_cmp(&b.time));
        }
    }
    Ok((events, sources, conflicts))
}

fn imported_map(payload: &Value, track_duration: Option<f64>) -> Result<(PhraseMap, usize)> {
    let source = import_json(&payload["path"])?;
    let (mut sections, mut phrases, vocals, declared_duration) = match source {
        Value::Array(_) => (source, json!([]), json!([]), Value::Null),
        Value::Object(mut object) => {
            let sections = object
                .remove("sections")
                .context("The JSON needs a sections array.")?;
            (
                sections,
                object.remove("phrases").unwrap_or_else(|| json!([])),
                object.remove("vocalEvents").unwrap_or_else(|| json!([])),
                object.remove("duration").unwrap_or(Value::Null),
            )
        }
        _ => bail!("Choose a phrase JSON array or a phrase map object."),
    };
    let mut sidecar = None;
    if let Some(vocal_source) = payload.get("vocalFile").filter(|value| !value.is_null()) {
        let source = import_json(vocal_source)?;
        sidecar = Some(match source {
            Value::Array(_) => source,
            Value::Object(mut object) => object
                .remove("vocalEvents")
                .context("The JSON needs a vocalEvents array.")?,
            _ => bail!("Choose a vocal JSON array or an object containing vocalEvents."),
        });
    }
    add_default_confidences(&mut sections);
    add_default_confidences(&mut phrases);
    let extent = |rows: &Value, key: &str| {
        rows.as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| row[key].as_f64())
            .fold(0.0, f64::max)
    };
    let edge = extent(&sections, "end")
        .max(extent(&phrases, "end"))
        .max(extent(&vocals, "time"))
        .max(
            sidecar
                .as_ref()
                .map_or(0.0, |sidecar| extent(sidecar, "time")),
        );
    let duration = if let Some(duration) = track_duration {
        if let Some(declared) = declared_duration.as_f64() {
            ensure!(
                (declared - duration).abs() <= 0.25,
                "The imported map has a different duration from this track."
            );
        }
        // Catalog durations may be rounded. A valid import can retain the
        // small difference at the endpoint without making this another track.
        ensure!(
            edge <= duration + 0.25,
            "The imported map extends beyond this track."
        );
        duration.max(edge)
    } else if declared_duration.is_null() {
        edge
    } else {
        declared_duration
            .as_f64()
            .context("Invalid imported track duration.")?
    };
    if !declared_duration.is_null() {
        ensure!(
            declared_duration
                .as_f64()
                .is_some_and(|value| value.is_finite() && value > 0.0),
            "Invalid imported track duration."
        );
    }
    let (vocals, vocal_sources, conflicts) = combine_vocals(vocals, sidecar, duration)?;
    let map = PhraseMap::parse(json!({
        "duration": duration,
        "sections": sections,
        "phrases": phrases,
        "vocalEvents": vocals,
        "algorithm": IMPORT_ALGORITHM,
        "provenance": (!vocal_sources.is_empty()).then_some(Provenance {
            vocal_sources, ..Provenance::default()
        }),
    }))?;
    Ok((map, conflicts))
}

fn ensure_duration(map: &PhraseMap, duration: Option<f64>) -> Result<()> {
    ensure!(
        duration.is_none_or(|duration| (duration - map.duration).abs() <= 0.25),
        "The phrase map has a different duration from this track."
    );
    Ok(())
}

pub(super) fn analyze(
    lib: &Library,
    payload: &Value,
    algorithm: &str,
    detector: impl FnOnce(&Path, &Value) -> Result<Value>,
) -> Result<Value> {
    let track_id = id(&payload["id"])?;
    let generation = lib.analysis_generation();
    let track = existing_track(lib, track_id)?;
    let mut input = Input::capture(&track)?.context("Relink the audio file before analyzing it.")?;
    let cached = lib.transaction(false, |db| {
        input.refresh(&require(db, Tracks, track_id)?)?;
        let stored = StoredMaps::load(db, track_id)?;
        Ok(stored
            .usable_generated(&input, algorithm)
            .map(|_| stored.response(Some(&input), algorithm)))
    })?;
    if let Some(response) = cached {
        if payload["force"] != true {
            return Ok(response);
        }
    }

    let map = PhraseMap::parse(detector(&input.path, &track)?)?;
    ensure!(
        map.algorithm == algorithm,
        "The phrase analyzer returned an unexpected algorithm version."
    );
    // Verify both the catalog data and the exact bytes after decoding. Do not
    // hold SQLite's writer lock during decoding or large-file hashing.
    let mut verified = Input::capture(&existing_track(lib, track_id)?)?
        .context("The audio file was removed during analysis.")?;
    ensure!(
        input.file == verified.file && input.path == verified.path,
        "The audio file changed during analysis. Try again."
    );
    lib.transaction(true, |db| {
        // A restored library has its own maps.
        ensure!(
            generation == lib.analysis_generation(),
            "The library was restored during analysis. Try again."
        );
        verified.refresh(&require(db, Tracks, track_id)?)?;
        let mut stored = StoredMaps::load(db, track_id)?;
        stored.store(
            db,
            track_id,
            true,
            Stored {
                file: verified.file.clone(),
                grid: verified.grid.clone(),
                map,
                inherited_grid: None,
            },
        )?;
        Ok(stored.response(Some(&verified), algorithm))
    })
}

pub(super) fn dispatch(
    lib: &Library,
    action: &str,
    payload: &Value,
    algorithm: &str,
) -> Result<Value> {
    let track_id = id(&payload["id"])?;
    let track = existing_track(lib, track_id)?;
    // Empty catalogs and unprepared tracks shouldn't make us read an entire
    // audio file merely to render "no phrase map".
    if action == "getPhraseMap" {
        let has_map = lib.transaction(false, |db| {
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM phrase_maps WHERE track_id = ? AND (generated IS NOT NULL OR curated IS NOT NULL))",
                [track_id], |row| row.get::<_, bool>(0),
            )?)
        })?;
        if !has_map {
            let mut response = StoredMaps::default().response(None, algorithm);
            response["hasGrid"] = json!(has_grid(&track));
            return Ok(response);
        }
    }
    let mut input = Input::capture(&track)?;
    if let Some(revision) = payload
        .get("expectedFileRevision")
        .filter(|revision| !revision.is_null())
    {
        ensure!(
            revision
                .as_str()
                .zip(input.as_ref())
                .is_some_and(|(revision, input)| revision == input.file),
            "The audio file changed since opening this phrase map. Reload it before saving."
        );
    }

    match action {
        "getPhraseMap" | "resetPhraseMap" => lib.transaction(action == "resetPhraseMap", |db| {
            if let Some(input) = &mut input {
                input.refresh(&require(db, Tracks, track_id)?)?;
            }
            if action == "resetPhraseMap" {
                db.execute("UPDATE phrase_maps SET curated = NULL WHERE track_id = ?", [track_id])?;
                db.execute("DELETE FROM phrase_maps WHERE track_id = ? AND generated IS NULL AND curated IS NULL", [track_id])?;
            }
            Ok(StoredMaps::load(db, track_id)?.response(input.as_ref(), algorithm))
        }),
        "savePhraseMap" | "importPhraseMap" => {
            let mut input = input.context("Relink the audio file before saving its phrase map.")?;
            let (mut map, conflicts) = if action == "importPhraseMap" {
                let duration = lib.transaction(false, |db| {
                    Ok(StoredMaps::load(db, track_id)?.duration(&input, &track))
                })?;
                imported_map(payload, duration)?
            } else {
                (PhraseMap::parse(
                    payload.get("map").or_else(|| payload.get("analysis")).cloned()
                        .context("Choose a phrase map to save.")?,
                )?, 0)
            };
            if action == "importPhraseMap" && !input.has_grid {
                for section in &mut map.sections {
                    section.mix_anchor = None;
                }
            }
            lib.transaction(true, |db| {
                let current = require(db, Tracks, track_id)?;
                input.refresh(&current)?;
                let mut stored = StoredMaps::load(db, track_id)?;
                ensure_duration(&map, stored.duration(&input, &current))?;
                if let Some(expected) = payload.get("expected") {
                    let actual = stored.effective_map(&input, algorithm);
                    ensure!(
                        *expected == serde_json::to_value(actual)?,
                        "The phrase map changed since editing began. Reload it before saving."
                    );
                }
                if action == "savePhraseMap"
                    && let (Some(authored), Some(effective)) = (stored.usable_curated(&input), stored.effective_curated(&input, algorithm))
                    && authored.map.algorithm == IMPORT_ALGORITHM
                {
                    strip_unchanged_overlay(&mut map, &authored.map, &effective);
                }
                let inherited_grid = if action == "savePhraseMap" {
                    stored.inherited_grid(&input, algorithm, &map)
                } else {
                    None
                };
                stored.store(db, track_id, false, Stored {
                    file: input.file.clone(),
                    grid: input.grid.clone(),
                    map,
                    inherited_grid,
                })?;
                let mut response = stored.response(Some(&input), algorithm);
                if conflicts > 0 {
                    response["importWarnings"] = json!([format!(
                        "{conflicts} overlapping vocal sidecar ranges were skipped; existing phrase JSON markers were kept."
                    )]);
                }
                Ok(response)
            })
        }
        "applyPhraseCue" => {
            let input = input.context("Relink the audio file before applying a phrase cue.")?;
            lib.transaction(true, |db| {
                let current = require(db, Tracks, track_id)?;
                input.verify(&current, true)?;
                let stored = StoredMaps::load(db, track_id)?;
                let map = stored.effective_map(&input, algorithm)
                    .context("Prepare a current phrase map before applying a cue.")?;
                if let Some(expected) = payload.get("expectedGridRevision").filter(|revision| !revision.is_null()) {
                    ensure!(expected.as_str() == Some(input.grid.as_str()), "The beatgrid changed. Review the current cue suggestions.");
                }
                if let Some(expected) = payload.get("expectedMapRevision").filter(|revision| !revision.is_null()) {
                    ensure!(expected.as_str() == Some(map_revision(&json!(map)).as_str()), "The phrase map changed. Review the current cue suggestions.");
                }
                let time = payload["time"].as_f64().filter(|time| {
                    time.is_finite() && *time >= 0.0 && *time < map.duration
                }).context("Choose a cue position inside the track.")?;
                ensure!(map.contains_suggestion(time), "Choose a boundary, vocal marker, or mix anchor from the current phrase map.");
                let name = match payload.get("name") {
                    None => "Phrase cue",
                    Some(Value::String(name)) if non_blank(name, 100) => name.trim(),
                    _ => bail!("Choose a valid cue name."),
                };
                let mut cues = current["cues"].as_array().cloned().unwrap_or_default();
                ensure!(
                    !cues.iter().any(|cue| cue["time"].as_f64().is_some_and(|position| (position - time).abs() < 0.015)),
                    "A cue already exists at this position."
                );
                let available = |slot: u64| !cues.iter().any(|cue| cue["slot"].as_u64() == Some(slot));
                let slot = if let Some(slot) = payload.get("slot").filter(|slot| !slot.is_null()) {
                    let slot = slot.as_u64().filter(|slot| *slot < HOT_CUE_SLOTS)
                        .context("Choose a hot cue slot between 1 and 8.")?;
                    ensure!(available(slot), "This hot cue slot is already occupied.");
                    slot
                } else {
                    (0..HOT_CUE_SLOTS).find(|slot| available(*slot))
                        .context("All eight hot cue slots are occupied.")?
                };
                cues.push(json!({"type": "cue", "time": time, "name": name, "slot": slot}));
                edits::edit_tracks(db, "updateTrack", &json!({
                    "id": track_id,
                    "changes": {"cues": cues},
                }))
            })
        }
        _ => bail!("Unknown phrase action: {action}"),
    }
}

pub(super) fn copy_snapshot(source: &Connection, target: &Connection) -> Result<()> {
    let mut query = source.prepare(
        "SELECT track_id, generated, curated FROM phrase_maps
         WHERE EXISTS(SELECT 1 FROM tracks WHERE id = phrase_maps.track_id)",
    )?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let track_id: String = row.get(0)?;
        let generated: Option<String> = row.get(1)?;
        let curated: Option<String> = row.get(2)?;
        for raw in [generated.as_deref(), curated.as_deref()]
            .into_iter()
            .flatten()
        {
            let stored: Stored =
                serde_json::from_str(raw).context("The backup contains an invalid phrase map.")?;
            stored.map.validate()?;
        }
        target.execute(
            "INSERT INTO phrase_maps(track_id, generated, curated) VALUES (?, ?, ?)",
            params![track_id, generated, curated],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    use crate::audio::phrases::ALGORITHM;

    fn catalog() -> Result<(tempfile::TempDir, Library, Value, PathBuf)> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("Sample.wav");
        fs::write(&file, b"fixture-audio-bytes-A")?;
        let file = file.canonicalize()?;
        let lib = Library::open(&temp.path().join("library.sqlite"))?;
        lib.dispatch(
            "importLibraryData",
            &json!({
                "tracks": [{
                    "path": file, "title": "Sample", "duration": 32.0, "bpm": 120,
                    "cues": [
                        {"time": 0.5, "slot": 0, "name": "Manual", "type": "cue"},
                        {"time": 5.0, "name": "Memory", "type": "cue"}
                    ]
                }]
            }),
        )?;
        let id = lib.dispatch("workspaceState", &json!({}))?["tracks"][0]["id"].clone();
        assert!(id.is_string());
        Ok((temp, lib, id, file))
    }

    fn demo(algorithm: &str) -> Value {
        json!({
            "duration": 32.0,
            "sections": [{ "start":0.0,"end":16.0,"label":"intro","confidence":0.6,"mixAnchor":4.0 },
                         { "start":16.0,"end":32.0,"label":"chorus","confidence":0.8 }],
            "phrases": [{ "start":8.0, "end":16.0, "confidence":0.7 }],
            "vocalEvents":[{"time":16.0,"kind":"start","confidence":0.8},{"time":31.0,"kind":"end","confidence":0.9}],
            "algorithm": algorithm,
        })
    }

    #[test]
    fn audio_and_algorithm_invalidate_a_generated_map_and_a_changed_grid_does_not()
    -> Result<()> {
        let (_temp, lib, id, file) = catalog()?;
        let request = json!({"id": id});
        assert_eq!(lib.dispatch("getPhraseMap", &request)?["source"], "none");
        let starts = Cell::new(0);
        let analyze = |path: &Path, _: &Value| {
            assert_eq!(path, file.as_path());
            starts.set(starts.get() + 1);
            Ok(demo(ALGORITHM))
        };
        let initial = lib.analyze_phrase_map(&request, ALGORITHM, analyze)?;
        assert_eq!(initial["source"], "generated");
        assert_eq!(initial["map"]["phrases"][0]["start"], 8.0);
        assert!(initial["fileRevision"].is_string());
        lib.analyze_phrase_map(&request, ALGORITHM, analyze)?;
        assert_eq!(starts.get(), 1);
        lib.analyze_phrase_map(&json!({"id":id,"force":true}), ALGORITHM, analyze)?;
        assert_eq!(starts.get(), 2);

        let mut edited = initial["map"].clone();
        edited["sections"][0]["label"] = json!("manual edit");
        edited["sections"][1]["mixAnchor"] = json!(21.0);
        let saved = lib.dispatch("savePhraseMap", &json!({
            "id": id, "map": edited, "expected": initial["map"], "expectedFileRevision": initial["fileRevision"]
        }))?;
        assert_eq!(saved["source"], "curated");
        assert_eq!(saved["map"]["sections"][0]["label"], "manual edit");
        assert_eq!(saved["map"]["sections"][0]["mixAnchor"], 4.0);
        assert!(
            lib.dispatch(
                "savePhraseMap",
                &json!({
                    "id": id, "map": edited, "expected": initial["map"]
                })
            )
            .is_err()
        );
        lib.dispatch(
            "updateTrack",
            &json!({"id": id,"changes":{"grid":[{"time":0.2,"bpm":120.0,"beat":1}]}}),
        )?;
        let kept = lib.dispatch("getPhraseMap", &request)?;
        assert_eq!((&kept["source"], &kept["stale"]), (&json!("curated"), &json!(false)));
        assert_eq!(kept["map"], saved["map"]);
        assert_eq!(kept["generated"], initial["map"]);
        lib.analyze_phrase_map(&request, ALGORITHM, analyze)?;
        assert_eq!(starts.get(), 2);
        // Another edit after the change keeps what the first one took from the estimate.
        let mut again = kept["map"].clone();
        again["sections"][0]["label"] = json!("second edit");
        lib.dispatch("savePhraseMap", &json!({"id": id, "map": again, "expected": kept["map"]}))?;

        let next = lib.analyze_phrase_map(&request, "hybrid-v2", |_, _| Ok(demo("hybrid-v2")))?;
        assert_eq!(next["generated"]["algorithm"], "hybrid-v2");
        assert_eq!(next["source"], "curated");
        // What came from another algorithm goes with it, and what the user set stays.
        assert_eq!(next["map"]["sections"][0]["mixAnchor"], Value::Null);
        assert_eq!(next["map"]["sections"][1]["mixAnchor"], 21.0);
        assert_eq!(next["map"]["phrases"], Value::Null);

        // Same byte length and restored mtime still cannot reuse old DSP/edits.
        let old_mtime = fs::metadata(&file)?.modified()?;
        fs::write(&file, b"fixture-audio-bytes-B")?;
        std::fs::OpenOptions::new()
            .write(true)
            .open(&file)?
            .set_times(std::fs::FileTimes::new().set_modified(old_mtime))?;
        let changed = lib.dispatch("getPhraseMap", &request)?;
        assert_eq!(changed["source"], "none");
        assert_eq!(changed["stale"], true);
        assert!(
            lib.dispatch(
                "savePhraseMap",
                &json!({
                    "id":id,"map":edited,"expectedFileRevision":initial["fileRevision"]
                })
            )
            .is_err()
        );
        assert_eq!(
            lib.analyze_phrase_map(&request, ALGORITHM, analyze)?["source"],
            "generated"
        );
        assert_eq!(starts.get(), 3);
        Ok(())
    }

    #[test]
    fn a_map_of_the_old_detector_is_renewed_and_a_grid_that_misses_the_anchors_is_named() -> Result<()> {
        let (_temp, lib, id, _) = catalog()?;
        let request = json!({"id": id});
        const OLD: &str = "openlib-hybrid-dsp-v4";
        lib.analyze_phrase_map(&request, OLD, |_, _| Ok(demo(OLD)))?;
        let old = lib.dispatch("getPhraseMap", &request)?;
        assert_eq!((&old["source"], &old["stale"]), (&json!("none"), &json!(true)));

        let mut map = demo(ALGORITHM);
        map["sections"] = (0..4)
            .map(|index| {
                let start = f64::from(index) * 8.0;
                json!({"start": start, "end": start + 8.0, "label": "verse", "confidence": 0.8,
                    "boundaryConfidence": 0.7, "mixAnchor": start})
            })
            .collect();
        let renewed = lib.analyze_phrase_map(&request, ALGORITHM, |_, _| Ok(map.clone()))?;
        assert_eq!((&renewed["source"], &renewed["stale"]), (&json!("generated"), &json!(false)));
        assert_eq!(renewed["gridMismatch"], false, "there is no grid");
        // Correcting the grid makes the hint go away, and the map stays.
        for (time, mismatch) in [(0.5, true), (0.0, false)] {
            let grid = json!([{"time": time, "bpm": 120.0, "beat": 1}]);
            lib.dispatch("updateTrack", &json!({"id": id, "changes": {"grid": grid}}))?;
            let result = lib.dispatch("getPhraseMap", &request)?;
            assert_eq!((&result["gridMismatch"], &result["map"]), (&json!(mismatch), &renewed["map"]));
        }
        // The hint is about the map that is shown.
        let mut own = renewed["map"].clone();
        for section in own["sections"].as_array_mut().unwrap() {
            section["mixAnchor"] = json!(section["start"].as_f64().unwrap() + 0.5);
        }
        let shown = lib.dispatch("savePhraseMap", &json!({"id": id, "map": own}))?;
        assert_eq!(shown["gridMismatch"], true);
        Ok(())
    }

    #[test]
    fn imports_external_sections_without_grid_and_validates_vocal_edits() -> Result<()> {
        let (temp, lib, id, _) = catalog()?;
        let path = temp.path().join("songformer.json");
        let vocals = temp.path().join("vocals.json");
        fs::write(
            &path,
            serde_json::to_vec(&json!([
                {"start": 0.0, "end": 16.0, "label": "intro", "mixAnchor": 4.0},
                {"start": 16.0, "end": 32.0, "label": "chorus"}
            ]))?,
        )?;
        fs::write(
            &vocals,
            serde_json::to_vec(&json!({
                "vocalEvents":[{"time":16.0,"kind":"start"},{"time":30.0,"kind":"end"}]
            }))?,
        )?;
        let response = lib.dispatch(
            "importPhraseMap",
            &json!({"id": id,"path":path,"vocalFile":vocals}),
        )?;
        let map = &response["map"];
        assert_eq!(map["algorithm"], IMPORT_ALGORITHM);
        assert_eq!(map["sections"][0]["confidence"], 0.5);
        assert_eq!(map["sections"][0]["mixAnchor"], Value::Null);
        assert_eq!(map["vocalEvents"][1]["time"], 30.0);
        assert_eq!(response["hasGrid"], false);
        assert_eq!(response["source"], "curated");
        assert_eq!(response["generated"], Value::Null);

        let mut malformed = map.clone();
        malformed["vocalEvents"][1]["kind"] = json!("start");
        assert!(
            lib.dispatch("savePhraseMap", &json!({"id":id,"map":malformed}))
                .is_err()
        );
        malformed = map.clone();
        malformed["sections"][1]["start"] = json!(12.0);
        assert!(
            lib.dispatch("savePhraseMap", &json!({"id":id,"map":malformed}))
                .is_err()
        );
        malformed = map.clone();
        malformed["phrases"] = json!([{"start":0,"end":8,"confidence":2.0}]);
        assert!(
            lib.dispatch("savePhraseMap", &json!({"id":id,"map":malformed}))
                .is_err()
        );
        assert_eq!(
            lib.dispatch("getPhraseMap", &json!({"id":id}))?["map"],
            *map
        );
        assert_eq!(
            lib.dispatch("resetPhraseMap", &json!({"id":id}))?["map"],
            Value::Null
        );
        Ok(())
    }

    #[test]
    fn preview_is_read_only_and_applying_a_new_cue_is_explicit_non_destructive_and_undoable()
    -> Result<()> {
        let (_temp, lib, id, _) = catalog()?;
        let old = lib.dispatch("getTrack", &json!({"id":id}))?["cues"].clone();
        let response = lib.dispatch("savePhraseMap", &json!({"id":id,"map":demo("manual")}))?;
        lib.dispatch("getPhraseMap", &json!({"id":id}))?;
        assert_eq!(lib.dispatch("getTrack", &json!({"id":id}))?["cues"], old);
        for rejected in [
            json!({"id":id, "time":4.0, "slot":0}),
            json!({"id":id, "time":4.0, "expectedMapRevision":"stale"}),
            json!({"id":id, "time":4.0, "expectedGridRevision":"stale"}),
            json!({"id":id, "time":5.0}),
            json!({"id":id, "time":9.0}),
            json!({"id":id, "time":32.0}),
        ] {
            assert!(lib.dispatch("applyPhraseCue", &rejected).is_err());
            assert_eq!(lib.dispatch("getTrack", &json!({"id":id}))?["cues"], old);
        }
        let result = lib.dispatch("applyPhraseCue", &json!({
            "id":id,"time":4.0,"name":"Intro anchor","expectedFileRevision":response["fileRevision"],
            "expectedMapRevision":response["mapRevision"],"expectedGridRevision":response["gridRevision"]
        }))?;
        let cues = result["cues"].as_array().expect("updated track cues");
        assert_eq!(cues.len(), 3);
        assert!(cues.contains(&old[0]) && cues.contains(&old[1]));
        assert!(
            cues.iter()
                .any(|cue| cue["slot"] == 1 && cue["time"] == 4.0)
        );
        assert!(
            lib.dispatch("applyPhraseCue", &json!({"id":id,"time":4.0}))
                .is_err()
        );
        lib.dispatch("undo", &json!({}))?;
        assert_eq!(lib.dispatch("getTrack", &json!({"id":id}))?["cues"], old);
        Ok(())
    }

    #[test]
    fn smart_suggestions_keep_pickups_separate_and_skip_unsupported_markers() -> Result<()> {
        let map = PhraseMap::parse(json!({
            "duration": 32.0,
            "sections": [
                {"start":0.0,"end":10.0,"label":"unknown","confidence":0.0},
                {"start":10.0,"end":26.0,"label":"drop","confidence":0.64,
                    "boundaryConfidence":0.8,"mixAnchor":10.1},
                {"start":26.0,"end":32.0,"label":"outro","confidence":0.58}
            ],
            "phrases": [
                {"start":10.0,"end":18.0,"confidence":0.72},
                {"start":20.0,"end":25.0,"confidence":0.2}
            ],
            "vocalEvents":[{"time":9.85,"kind":"start","confidence":0.85},
                {"time":14.0,"kind":"end","confidence":0.9}],
            "algorithm": ALGORITHM,
        }))?;
        let suggestions = map.suggestions();
        let points: Vec<_> = suggestions
            .iter()
            .map(|cue| (cue.name.as_str(), cue.time))
            .collect();
        assert_eq!(
            points,
            [("First vocal", 9.85), ("Drop", 10.1), ("Mix out", 26.0)]
        );
        Ok(())
    }

    #[test]
    fn native_only_overlays_agreeing_external_sections_without_moving_measured_times() -> Result<()>
    {
        let (temp, lib, id, _) = catalog()?;
        lib.dispatch(
            "updateTrack",
            &json!({
                "id": id, "changes": {"grid": [{"time": 0.0, "bpm": 120.0, "beat": 1}]}
            }),
        )?;
        lib.analyze_phrase_map(&json!({"id": id}), ALGORITHM, |_, _| Ok(demo(ALGORITHM)))?;
        let path = temp.path().join("semantic.json");
        fs::write(
            &path,
            serde_json::to_vec(&json!({
                "sections": [
                    {"start": 0.2, "end": 16.25, "label": "intro"},
                    {"start": 16.25, "end": 32.0, "label": "outro"}
                ],
                "vocalEvents": [{"time": 2.0, "kind": "start"},{"time": 8.0, "kind": "end"}]
            }))?,
        )?;
        let vocals = temp.path().join("vocal-sidecar.json");
        fs::write(
            &vocals,
            serde_json::to_vec(&json!([
                {"time": 7.0,"kind":"start"},{"time":13.0,"kind":"end"},
                {"time":24.0,"kind":"start"},{"time":27.0,"kind":"end"}
            ]))?,
        )?;
        let imported = lib.dispatch(
            "importPhraseMap",
            &json!({"id":id,"path":path,"vocalFile":vocals}),
        )?;
        let expected = &imported["map"];
        assert_eq!(expected["sections"][0]["start"], 0.2);
        assert_eq!(expected["sections"][0]["mixAnchor"], 4.0);
        assert_eq!(expected["sections"][1]["label"], "outro");
        assert_eq!(expected["phrases"][0]["start"], 8.0);
        assert_eq!(expected["phrases"][0]["end"], 16.0);
        assert_eq!(expected["vocalEvents"][0]["time"], 2.0);
        assert_eq!(expected["vocalEvents"][2]["time"], 24.0);
        assert_eq!(expected["provenance"]["nativeAlgorithm"], ALGORITHM);
        assert_eq!(
            expected["provenance"]["vocalSources"],
            json!(["phrase JSON", "vocal sidecar"])
        );
        assert_eq!(imported["importWarnings"].as_array().unwrap().len(), 1);

        let mut edited = expected.clone();
        edited["sections"][0]["label"] = json!("dj intro");
        lib.dispatch(
            "savePhraseMap",
            &json!({"id":id,"map":edited,"expected":expected}),
        )?;
        lib.dispatch(
            "updateTrack",
            &json!({
                "id": id, "changes": {"grid": [{"time": 0.33, "bpm": 120.0, "beat": 1}]}
            }),
        )?;
        let kept = lib.dispatch("getPhraseMap", &json!({"id":id}))?;
        assert_eq!(kept["map"], edited, "another grid changes nothing");
        assert_eq!(kept["stale"], false);
        lib.dispatch("applyPhraseCue", &json!({"id":id,"time":4.0}))?;
        Ok(())
    }

    #[test]
    fn an_overlaid_anchor_brings_its_own_timing_confidence_and_leaves_with_it() -> Result<()> {
        let (temp, lib, id, _) = catalog()?;
        let request = json!({"id": id});
        let mut native = demo(ALGORITHM);
        for section in native["sections"].as_array_mut().unwrap() {
            section["mixAnchor"] = section["start"].clone();
            section["boundaryConfidence"] = json!(0.4);
        }
        lib.analyze_phrase_map(&request, ALGORITHM, |_, _| Ok(native))?;
        let path = temp.path().join("import.json");
        let sections = json!([
            {"start": 0.0, "end": 15.8, "label": "intro", "confidence": 0.95},
            {"start": 15.8, "end": 32.0, "label": "chorus", "confidence": 0.95, "boundaryConfidence": 0.7}
        ]);
        fs::write(&path, json!({"sections": sections, "duration": 32.0}).to_string())?;
        let shown = lib.dispatch("importPhraseMap", &json!({"id": id, "path": path}))?["map"].clone();
        assert_eq!(shown["sections"][0]["mixAnchor"], 0.0);
        assert_eq!(shown["sections"][0]["boundaryConfidence"], 0.4);
        assert_eq!(shown["sections"][1]["mixAnchor"], 16.0);
        assert_eq!(shown["sections"][1]["boundaryConfidence"], 0.7);
        // Also when the edit moves one edge, or both.
        let mut edited = shown.clone();
        edited["sections"][0]["end"] = json!(15.0);
        edited["sections"][1]["start"] = json!(15.0);
        edited["sections"][1]["end"] = json!(31.0);
        lib.dispatch("savePhraseMap", &json!({"id": id, "map": edited, "expected": shown}))?;
        let raw: String = lib.transaction(false, |db| {
            Ok(db.query_row("SELECT curated FROM phrase_maps", [], |row| row.get(0))?)
        })?;
        let stored: Value = serde_json::from_str(&raw)?;
        assert_eq!(stored["map"]["sections"][0]["mixAnchor"], Value::Null);
        assert_eq!(stored["map"]["sections"][0]["boundaryConfidence"], Value::Null);
        assert_eq!(stored["map"]["sections"][1]["mixAnchor"], Value::Null);
        assert_eq!(stored["map"]["sections"][1]["boundaryConfidence"], 0.7);
        Ok(())
    }

    #[test]
    fn an_analysis_does_not_write_into_a_restored_library() -> Result<()> {
        let (temp, lib, id, _) = catalog()?;
        let request = json!({"id": id, "force": true});
        lib.analyze_phrase_map(&request, ALGORITHM, |_, _| Ok(demo(ALGORITHM)))?;
        let backup = temp.path().join("copy.sqlite");
        lib.dispatch("backup", &json!({"path": backup}))?;
        let mut other = demo(ALGORITHM);
        other["sections"][0]["label"] = json!("verse");
        let late = lib.analyze_phrase_map(&request, ALGORITHM, |_, _| {
            lib.dispatch("restore", &json!({"path": backup}))?;
            Ok(other)
        });
        assert!(late.is_err());
        let map = lib.dispatch("getPhraseMap", &json!({"id": id}))?;
        assert_eq!(map["map"]["sections"][0]["label"], "intro");
        Ok(())
    }

    #[test]
    fn a_grid_that_changes_during_the_analysis_does_not_fail_it() -> Result<()> {
        let (_temp, lib, id, _) = catalog()?;
        let grid = json!([{"time": 0.25, "bpm": 120.0, "beat": 1}]);
        let result = lib.analyze_phrase_map(&json!({"id": id}), ALGORITHM, |_, _| {
            lib.dispatch("updateTrack", &json!({"id": id, "changes": {"grid": grid}}))?;
            Ok(demo(ALGORITHM))
        })?;
        assert_eq!((&result["source"], &result["stale"]), (&json!("generated"), &json!(false)));
        assert_eq!(result["hasGrid"], true);
        Ok(())
    }

    #[test]
    fn cue_suggestions_name_the_useful_points_first_and_trust_the_time() -> Result<()> {
        let labels = ["intro", "intro", "verse", "chorus", "verse", "chorus", "chorus", "bridge", "outro"];
        let map = |sure: f64, anchored: bool| {
            let sections: Vec<_> = labels
                .iter()
                .enumerate()
                .map(|(index, label)| {
                    let start = index as f64 * 32.0;
                    let mut section = json!({"start": start, "end": start + 32.0, "label": label,
                        "confidence": 0.95, "boundaryConfidence": sure});
                    if anchored {
                        section["mixAnchor"] = json!(start);
                    }
                    section
                })
                .collect();
            let phrases: Vec<_> = (0..18)
                .map(|index| f64::from(index) * 16.0)
                .map(|start| json!({"start": start, "end": start + 16.0, "confidence": 0.6}))
                .collect();
            PhraseMap::parse(json!({"duration": 288.0, "sections": sections, "phrases": phrases,
                "vocalEvents": [], "algorithm": ALGORITHM}))
        };
        let cues = map(0.75, true)?.suggestions();
        let names: Vec<_> = cues.iter().map(|cue| (cue.name.as_str(), cue.time)).collect();
        assert_eq!(names[..4], [("Mix in", 0.0), ("Hook", 96.0), ("Hook", 160.0), ("Mix out", 256.0)]);
        assert!(names[4..].iter().all(|cue| cue.0 == "Mix anchor"));
        assert_eq!(names.len(), 4 + MAX_UNNAMED);
        assert!(cues.iter().all(|cue| cue.confidence == 0.75));

        // A sure label does not make a rough time sure, and does not come before a good time.
        let mut rough = map(0.4, false)?;
        assert!(rough.suggestions().iter().all(|cue| cue.name == "Phrase start" || cue.confidence == 0.4));
        rough.sections[2].boundary_confidence = Some(0.7);
        assert_eq!(rough.suggestions()[0].time, 64.0);
        Ok(())
    }

    #[test]
    fn refuses_analysis_if_the_file_changes_during_decode() -> Result<()> {
        let (_temp, lib, id, file) = catalog()?;
        let request = json!({"id":id});
        assert!(
            lib.analyze_phrase_map(&request, ALGORITHM, |_, _| {
                fs::write(&file, b"fixture-audio-bytes-B")?;
                Ok(demo(ALGORITHM))
            })
            .is_err()
        );
        assert_eq!(lib.dispatch("getPhraseMap", &request)?["source"], "none");
        Ok(())
    }

    #[test]
    fn backup_restore_keeps_phrase_maps_with_their_track_ids() -> Result<()> {
        let (temp, lib, id, _) = catalog()?;
        let backup = temp.path().join("backup.sqlite");
        lib.dispatch("savePhraseMap", &json!({"id":id,"map":demo("manual")}))?;
        lib.dispatch("backup", &json!({"path":backup}))?;
        lib.dispatch("deleteTracks", &json!({"ids":[id]}))?;
        assert!(lib.dispatch("getPhraseMap", &json!({"id":id})).is_err());
        lib.dispatch("restore", &json!({"path":backup}))?;
        assert_eq!(
            lib.dispatch("getPhraseMap", &json!({"id":id}))?["source"],
            "curated"
        );
        Ok(())
    }
}
