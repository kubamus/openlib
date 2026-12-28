//! How one track goes into the next: the plan of a transition preview, and the loops a DJ
//! saves from it.
//!
//! The outgoing track leads. The preview's clock `t` runs in its seconds: a lead-in of the
//! outgoing track alone, the overlap, then a tail of the incoming track alone. Both anchors
//! lie at `t = lead`.

use crate::library::Library;
use crate::mix_phrase::{self, Endpoint, GridPoint, PHASE_TOLERANCE, PlanSide};
use crate::tools::{KeyRule, key_relation, tempo_match, wheel_position};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const ACTIONS: &[&str] = &["planTransition", "saveTransitionLoop"];
/// The colour a hot cue gets in each of the eight slots.
pub const HOT_CUE_COLORS: [&str; 8] = [
    "#22d3ee", "#818cf8", "#f472b6", "#fb923c", "#facc15", "#34d399", "#f87171", "#a3e635",
];

const DEFAULT_OVERLAP_BARS: u64 = 8;
const MAX_BARS: u64 = 16;
/// Bars of one track alone before and after the overlap.
const EDGE_BARS: f64 = 2.0;
/// The bar of a track without a BPM, in seconds.
const UNKNOWN_BAR: f64 = 2.0;
/// How far a track may be sped up or slowed down to hold the other's tempo.
const RATES: std::ops::RangeInclusive<f64> = 0.9..=1.1;
/// Beats this far apart inside a synced overlap are heard as two.
const DRIFT_SECONDS: f64 = 0.02;
/// Audio decoded before the incoming anchor and after each end, for the nudge.
const MARGIN_SECONDS: f64 = 1.0;
/// Bounds what is decoded of one side, however slow the track.
const MAX_OVERLAP_SECONDS: f64 = 80.0;
const MAX_LOOP_SECONDS: f64 = 96.0;
const MAX_KEY_SHIFT: i64 = 6;
const MAX_SUGGESTED_SHIFT: i32 = 3;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanTrack {
    pub track_id: String,
    /// The mix point, in this track's own seconds.
    pub anchor: f64,
    /// The part to decode, in source seconds.
    pub start: f64,
    pub end: f64,
    pub label: String,
    pub confidence: f64,
    pub bpm: Option<f64>,
    /// One bar in source seconds, the mean over the overlap.
    pub bar_seconds: f64,
    pub downbeat_known: bool,
    /// Whole bars from the anchor that a loop may use.
    pub bars_after: u32,
    /// Where loops of 1, 2, 3… bars end on the grid, in source seconds: `bars_after` of them.
    /// What is drawn, heard and saved goes by these.
    pub loop_ends: Vec<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VocalOverlap {
    pub risk: String,
    pub seconds: Option<f64>,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub from: PlanTrack,
    pub to: PlanTrack,
    pub lead: f64,
    pub overlap: f64,
    pub tail: f64,
    pub total: f64,
    /// Bars of the outgoing track that are really played; not whole when the audio ran out.
    pub overlap_bars: f64,
    /// Incoming source seconds per second of the preview.
    pub rate: f64,
    pub synced: bool,
    pub sync_note: String,
    pub semitones: i32,
    /// Wheel codes, empty when the key is unknown.
    pub key_from: String,
    pub key_to: String,
    pub key_after: String,
    pub key_fits: bool,
    pub suggested_shift: Option<i32>,
    pub vocal_overlap: VocalOverlap,
    pub grid_aligned: bool,
    pub warnings: Vec<String>,
}

/// Where the beats of a track fall: beat numbers against time, straight between the grid's
/// markers, so that each marker is a beat and tempo changes are followed.
struct Beats {
    /// Time, beat number and seconds per beat from there on.
    knots: Vec<(f64, f64, f64)>,
    /// Time and beat number (mod 4) of each marker that says where a bar starts.
    downbeats: Vec<(f64, f64)>,
}

impl Beats {
    fn new(grid: &[GridPoint], bpm: Option<f64>) -> Self {
        let mut markers: Vec<(&GridPoint, f64)> = Vec::new();
        for point in grid {
            let mut number = 0.0;
            while let Some(&(last, at)) = markers.last() {
                let beats = ((point.time - last.time) * last.bpm / 60.0).round();
                if beats >= 1.0 {
                    number = at + beats;
                    break;
                }
                // Less than half a beat apart: the later marker replaces the earlier one.
                markers.pop();
            }
            markers.push((point, number));
        }
        let mut knots: Vec<_> = markers
            .iter()
            .enumerate()
            .map(|(index, &(point, number))| {
                let period = markers.get(index + 1).map_or(60.0 / point.bpm, |next| {
                    (next.0.time - point.time) / (next.1 - number)
                });
                (point.time, number, period)
            })
            .collect();
        if knots.is_empty() {
            knots.push((0.0, 0.0, bpm.map_or(UNKNOWN_BAR / 4.0, |bpm| 60.0 / bpm)));
        }
        let downbeats = markers
            .iter()
            .filter_map(|&(point, number)| {
                let beat = f64::from(point.beat?);
                Some((point.time, (number - (beat - 1.0)).rem_euclid(4.0)))
            })
            .collect();
        Self { knots, downbeats }
    }

    /// The beat number at a time.
    fn at(&self, time: f64) -> f64 {
        let index = self.knots.partition_point(|knot| knot.0 <= time);
        let (start, number, period) = self.knots[index.saturating_sub(1)];
        if index == 0 {
            // Before the first marker its own tempo runs backwards.
            return number + (time - start) / self.knots[0].2;
        }
        number + (time - start) / period
    }

    /// The time of a beat number.
    fn time(&self, beat: f64) -> f64 {
        let index = self.knots.partition_point(|knot| knot.1 <= beat);
        let (start, number, period) = self.knots[index.saturating_sub(1)];
        start + (beat - number) * period
    }

    /// Where bars start around a time, as a beat number mod 4.
    fn phase(&self, time: f64) -> Option<f64> {
        self.downbeats
            .iter()
            .rev()
            .find(|marker| marker.0 <= time + PHASE_TOLERANCE)
            .or(self.downbeats.first())
            .map(|marker| marker.1)
    }

    /// Where a loop of whole bars from `start` ends, if the track is that long. Grids are
    /// written to the millisecond, so that much may be missing.
    fn loop_end(&self, start: f64, bars: u64, duration: f64) -> Option<f64> {
        let end = self.time(self.at(start) + bars as f64 * 4.0);
        (end <= duration + 0.001).then_some(end)
    }

    fn on_downbeat(&self, time: f64) -> bool {
        self.phase(time).is_some_and(|phase| {
            let nearest = phase + ((self.at(time) - phase) / 4.0).round() * 4.0;
            (self.time(nearest) - time).abs() <= PHASE_TOLERANCE
        })
    }

    fn first_downbeat(&self) -> Option<f64> {
        let phase = self.phase(0.0)?;
        // A grid written to the millisecond may put its first beat just before the audio.
        let beat = phase + ((self.at(-0.001) - phase) / 4.0).ceil() * 4.0;
        Some(self.time(beat).max(0.0))
    }

    /// The last bar start, or else beat, with `beats` more beats before `end`.
    fn last_with_room(&self, end: f64, beats: f64) -> f64 {
        let latest = self.at(end) - beats + 1e-6;
        let beat = match self.phase(self.time(latest)) {
            Some(phase) => phase + ((latest - phase) / 4.0).floor() * 4.0,
            None => latest.floor(),
        };
        let time = self.time(beat);
        if time >= 0.0 {
            time
        } else {
            self.first_downbeat().unwrap_or(0.0)
        }
    }
}

/// One side of the plan: the anchor and what is known around it.
struct Mix<'a> {
    side: PlanSide<'a>,
    beats: Beats,
    point: Endpoint,
    anchor: f64,
    label: String,
}

impl<'a> Mix<'a> {
    fn new(
        side: PlanSide<'a>,
        given: &Value,
        outgoing: bool,
        bars: u64,
        warnings: &mut Vec<String>,
    ) -> Result<Self> {
        let mut point = side.endpoint(given, outgoing)?;
        let beats = Beats::new(&side.grid, point.bpm);
        let mut anchor = given.as_f64().unwrap_or(point.anchor);
        let mut label = point.label.clone();
        let phrased = point.detected_anchor.is_some() && side.duration - anchor >= 1.0;
        if given.is_null() && !phrased {
            let name = if outgoing { "outgoing" } else { "incoming" };
            let known = !beats.downbeats.is_empty();
            let (at, words, sentence) = if outgoing {
                let seconds = (bars as f64 + EDGE_BARS) * UNKNOWN_BAR;
                let at = if side.grid.is_empty() && point.bpm.is_none() {
                    (side.duration - seconds).max(0.0)
                } else {
                    beats.last_with_room(side.duration, (bars as f64 + EDGE_BARS) * 4.0)
                };
                if known {
                    (
                        at,
                        "Last downbeat with room",
                        "at the last downbeat that leaves room",
                    )
                } else {
                    (at, "Near the end", "near the end, leaving room")
                }
            } else {
                match beats.first_downbeat() {
                    Some(at) => (at, "First downbeat", "at the first downbeat"),
                    None => (0.0, "Start of the track", "at the start of the track"),
                }
            };
            anchor = at;
            label = words.into();
            warnings.push(format!(
                "No phrase point to use in the {name} track: mixing {} {sentence}.",
                if outgoing { "out" } else { "in" }
            ));
            // Tempo and confidence are read again where the anchor now is.
            point = side.endpoint(&json!(anchor), outgoing)?;
            point.confidence = 0.0;
        }
        // A grid that starts after the anchor still tells the tempo.
        point.bpm = point.bpm.or(side.grid.first().map(|point| point.bpm));
        Ok(Self {
            side,
            beats,
            point,
            anchor,
            label,
        })
    }

    fn beat(&self) -> f64 {
        self.beats.at(self.anchor)
    }

    /// Seconds from the anchor to `beats` further on.
    fn seconds(&self, beats: f64) -> f64 {
        self.beats.time(self.beat() + beats) - self.anchor
    }

    fn beats_left(&self) -> f64 {
        self.beats.at(self.side.duration) - self.beat()
    }

    fn result(&self, overlap_beats: f64, start: f64, reach: f64) -> PlanTrack {
        let bar_seconds = self.seconds(overlap_beats) / overlap_beats * 4.0;
        let loop_ends: Vec<f64> = (1..=MAX_BARS)
            .map_while(|bars| {
                self.beats
                    .loop_end(self.anchor, bars, self.side.duration)
                    .filter(|end| end - self.anchor <= MAX_LOOP_SECONDS)
            })
            .collect();
        let last = loop_ends.last().map_or(0.0, |end| end - self.anchor);
        let end = (self.anchor + reach.max(last) + MARGIN_SECONDS).min(self.side.duration);
        PlanTrack {
            track_id: self.side.id.to_owned(),
            anchor: self.anchor,
            start,
            end,
            label: self.label.clone(),
            confidence: self.point.confidence,
            bpm: self.point.bpm,
            bar_seconds,
            downbeat_known: self.beats.on_downbeat(self.anchor),
            bars_after: loop_ends.len() as u32,
            loop_ends,
        }
    }
}

/// A wheel code a number of semitones up: a semitone is seven steps round the wheel.
fn shifted(key: (i32, bool), semitones: i32) -> (i32, bool) {
    ((key.0 - 1 + 7 * semitones).rem_euclid(12) + 1, key.1)
}

fn fits(reference: (i32, bool), key: (i32, bool)) -> bool {
    KeyRule::Loose.accepts(key_relation(reference, key))
}

/// The smallest shift of the incoming key that no longer clashes. Of two as small, the one
/// that lands nearer the outgoing key, then the downward one.
fn suggested_shift(reference: (i32, bool), key: (i32, bool)) -> Option<i32> {
    let distance = |shift: i32| {
        let after = shifted(key, shift);
        let steps = (after.0 - reference.0).rem_euclid(12);
        (steps.min(12 - steps), after.1 != reference.1)
    };
    (0..=MAX_SUGGESTED_SHIFT).find_map(|size| {
        [-size, size]
            .into_iter()
            .filter(|&shift| fits(reference, shifted(key, shift)))
            .min_by_key(|&shift| distance(shift))
    })
}

fn code(key: Option<(i32, bool)>) -> String {
    key.map_or_else(String::new, |(number, minor)| {
        format!("{number}{}", if minor { 'A' } else { 'B' })
    })
}

fn integer(payload: &Value, name: &str, default: i64) -> Option<i64> {
    match &payload[name] {
        Value::Null => Some(default),
        value => value.as_i64(),
    }
}

fn flag(payload: &Value, name: &str, default: bool) -> Result<bool> {
    match &payload[name] {
        Value::Null => Ok(default),
        value => value
            .as_bool()
            .with_context(|| format!("{name} must be true or false.")),
    }
}

/// Plans a transition from the two tracks, their `getPhraseMap` replies and the payload of
/// `planTransition`. Changes nothing.
pub fn plan(
    from: &Value,
    to: &Value,
    from_map: &Value,
    to_map: &Value,
    payload: &Value,
) -> Result<Plan> {
    let bars = integer(payload, "overlapBars", DEFAULT_OVERLAP_BARS as i64)
        .and_then(|bars| u64::try_from(bars).ok())
        .filter(|bars| (1..=MAX_BARS).contains(bars))
        .context("Choose an overlap of 1 to 16 bars.")?;
    let semitones = integer(payload, "semitones", 0)
        .filter(|shift| (-MAX_KEY_SHIFT..=MAX_KEY_SHIFT).contains(shift))
        .context("Choose a key shift of −6 to +6 semitones.")? as i32;
    let sync = flag(payload, "sync", true)?;
    let same_track = flag(payload, "sameTrack", false)?;

    let mut warnings = Vec::new();
    let a = PlanSide::new(from, from_map)?;
    let b = PlanSide::new(to, to_map)?;
    ensure!(a.id != b.id || same_track, "Choose two different tracks.");
    let a = Mix::new(a, &payload["fromAnchor"], true, bars, &mut warnings)?;
    let b = Mix::new(b, &payload["toAnchor"], false, bars, &mut warnings)?;

    let wanted = bars as f64 * 4.0;
    let b_left = b.side.duration - b.anchor;
    // How many beats of the incoming track go by for one of the outgoing: 0.5 or 2 when
    // one of them counts in half time.
    let fold = a.point.bpm.zip(b.point.bpm).and_then(|(from, to)| {
        tempo_match(from, to, f64::INFINITY)
            .map(|(effective, _)| (to / effective, from / effective))
    });
    // The overlap in outgoing beats, cut to the audio there is.
    let available = |incoming: f64| wanted.min(a.beats_left()).min(incoming);
    let mut synced_beats = None;
    let mut sync_note = String::new();
    let mut rate = 1.0;
    if !sync {
        sync_note = "Tempo sync is off. Each track plays at its own speed.".into();
    } else if let Some((fold, ratio)) = fold {
        let beats = available(b.beats_left() / fold);
        let seconds = a.seconds(beats);
        let needed = if seconds > 0.0 {
            b.seconds(beats * fold) / seconds
        } else {
            ratio
        };
        if (RATES.start() - 1e-9..=RATES.end() + 1e-9).contains(&needed) {
            synced_beats = Some((beats, fold));
            rate = needed;
        } else {
            sync_note = format!(
                "The tempos are too far apart to sync (the incoming track would play at {:.0}%). \
                 Each plays at its own speed.",
                needed * 100.0
            );
        }
    } else {
        sync_note =
            "A BPM is unknown, so the tracks cannot be synced. Each plays at its own speed.".into();
    }
    let mut beats = match synced_beats {
        Some((beats, _)) => beats,
        None => available(a.beats.at(a.anchor + b_left) - a.beat()),
    };
    if a.seconds(beats) > MAX_OVERLAP_SECONDS {
        beats = a.beats.at(a.anchor + MAX_OVERLAP_SECONDS) - a.beat();
        warnings.push("The overlap is shortened: a preview plays at most 80 s of it.".into());
    }
    let overlap = a.seconds(beats);
    // Grids are written to the millisecond.
    ensure!(
        overlap >= 1.0 - 0.001,
        "Less than one second of audio is left after the mix points. Choose an earlier point."
    );

    let edge = EDGE_BARS * 4.0;
    let lead = (a.anchor - a.beats.time(a.beat() - edge)).clamp(0.0, a.anchor);
    let tail = (a.seconds(beats + edge) - overlap)
        .min(b_left / rate - overlap)
        .max(0.0);

    if a.point.bpm.is_none() {
        warnings.push("The outgoing BPM is unknown: one bar counts as 2 s.".into());
    }
    if b.point.bpm.is_none() {
        warnings.push("The incoming BPM is unknown: its bar counts as 2 s.".into());
    }
    if beats + 0.01 < wanted && a.seconds(wanted) > overlap + 0.02 {
        warnings.push("There is less audio than the overlap you asked for.".into());
    }
    let from_track = a.result(beats, a.anchor - lead, overlap + tail);
    let incoming_beats = synced_beats.map_or_else(
        || b.beats.at(b.anchor + overlap) - b.beat(),
        |(_, fold)| beats * fold,
    );
    let start = (b.anchor - MARGIN_SECONDS).max(0.0);
    let to_track = b.result(incoming_beats, start, (overlap + tail) * rate);
    let grid_aligned = from_track.downbeat_known && to_track.downbeat_known;
    if !grid_aligned {
        warnings.push("The mix points are not both on a known downbeat. Check them by ear.".into());
    }
    if let Some((_, fold)) = synced_beats {
        // Both are straight between markers, so the widest gap is at one of them.
        let outgoing = a.beats.knots.iter().map(|knot| knot.1 - a.beat());
        let incoming = b.beats.knots.iter().map(|knot| (knot.1 - b.beat()) / fold);
        let drifts = outgoing
            .chain(incoming)
            .filter(|&beat| beat > 0.0 && beat < beats)
            .any(|beat| (a.seconds(beat) - b.seconds(beat * fold) / rate).abs() > DRIFT_SECONDS);
        if drifts {
            warnings.push(
                "The tempo moves inside the overlap: some beats drift apart by more than 20 ms."
                    .into(),
            );
        }
    }
    if from_map["stale"] == true || to_map["stale"] == true {
        warnings.push("A phrase analysis is out of date. Check the mix points.".into());
    }

    let key = |track: &Value| track["key"].as_str().and_then(wheel_position);
    let (key_from, key_to) = (key(a.side.track), key(b.side.track));
    let key_after = key_to.map(|key| shifted(key, semitones));
    let vocal_overlap = serde_json::from_value(mix_phrase::overlap(
        &a.side, &b.side, a.anchor, b.anchor, overlap, rate,
    ))?;

    Ok(Plan {
        from: from_track,
        to: to_track,
        lead,
        overlap,
        tail,
        total: lead + overlap + tail,
        overlap_bars: beats / 4.0,
        rate,
        synced: synced_beats.is_some(),
        sync_note,
        semitones,
        key_from: code(key_from),
        key_to: code(key_to),
        key_after: code(key_after),
        key_fits: key_from.zip(key_after).is_some_and(|(a, b)| fits(a, b)),
        suggested_shift: key_from
            .zip(key_to)
            .and_then(|(a, b)| suggested_shift(a, b)),
        vocal_overlap,
        grid_aligned,
        warnings,
    })
}

/// Saves a loop of whole bars on the track's grid as a hot cue, as one undo step.
fn save_loop(library: &Library, payload: &Value) -> Result<Value> {
    let id = payload["trackId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .context("Choose a track.")?;
    let track = library.dispatch("getTrack", &json!({ "id": id }))?;
    let duration = track["duration"]
        .as_f64()
        .filter(|duration| duration.is_finite() && *duration > 0.0)
        .context("Analyze the track before saving a loop.")?;
    let start = payload["start"]
        .as_f64()
        .filter(|start| (0.0..duration).contains(start))
        .context("The loop must start inside the track.")?;
    let bars = payload["bars"]
        .as_u64()
        .filter(|bars| (1..=MAX_BARS).contains(bars))
        .context("Choose a loop of 1 to 16 bars.")?;
    let given = match &payload["slot"] {
        Value::Null => None,
        slot => Some(
            slot.as_u64()
                .filter(|slot| *slot < HOT_CUE_COLORS.len() as u64)
                .context("Choose a hot cue slot between 1 and 8.")?,
        ),
    };
    let replace = flag(payload, "replace", false)?;
    let name = match &payload["name"] {
        Value::Null => "",
        value => value
            .as_str()
            .map(str::trim)
            .filter(|name| name.chars().count() <= 100)
            .context("Choose a cue name of at most 100 characters.")?,
    };

    let grid = mix_phrase::grid(&track, duration);
    let bpm = track["bpm"]
        .as_f64()
        .filter(|bpm| (30.0..=400.0).contains(bpm));
    ensure!(
        !grid.is_empty() || bpm.is_some(),
        "Set a BPM or a beatgrid before saving a loop of bars."
    );
    let beats = Beats::new(&grid, bpm);
    let end = beats
        .loop_end(start, bars, duration)
        .context("This loop runs past the end of the track. Choose fewer bars.")?;
    let millis = |time: f64| (time * 1000.0).round().min((duration * 1000.0).floor()) / 1000.0;
    let (start, end) = (millis(start), millis(end));

    let before = track["cues"].as_array().cloned().unwrap_or_default();
    let same = |value: &Value, time: f64| {
        value
            .as_f64()
            .is_some_and(|value| (value - time).abs() < 0.0015)
    };
    if let Some(slot) = before.iter().find_map(|cue| {
        (cue["type"] == "loop" && same(&cue["time"], start) && same(&cue["end"], end))
            .then(|| cue["slot"].as_u64())?
    }) {
        return Ok(json!({"exists": true, "slot": slot}));
    }
    let taken = |slot: u64| before.iter().any(|cue| cue["slot"].as_u64() == Some(slot));
    let slot = match given {
        Some(slot) => {
            if taken(slot) && !replace {
                bail!("Hot cue {} is already used.", slot + 1);
            }
            slot
        }
        None => (0..HOT_CUE_COLORS.len() as u64)
            .find(|&slot| !taken(slot))
            .context("All 8 hot cues are used. Clear one under Cues & grid first.")?,
    };
    let name = if name.is_empty() {
        format!("Loop {}", slot + 1)
    } else {
        name.to_owned()
    };
    let cue = json!({"slot": slot, "type": "loop", "time": start, "end": end, "name": name,
        "color": HOT_CUE_COLORS[slot as usize]});
    let mut cues = before.clone();
    cues.retain(|cue| cue["slot"].as_u64() != Some(slot));
    cues.push(cue.clone());
    cues.sort_by(|a, b| {
        let time = |cue: &Value| cue["time"].as_f64().unwrap_or_default();
        time(a).total_cmp(&time(b))
    });
    let mut update = json!({"id": id, "changes": {"cues": cues}});
    // Refuses the edit if the cues changed since they were read.
    if !track["cues"].is_null() {
        update["before"] = json!({ "cues": track["cues"] });
    }
    library.dispatch("updateTrackChanges", &json!({ "updates": [update] }))?;
    Ok(json!({"exists": false, "slot": slot, "cue": cue, "undo": "Save mix loop"}))
}

pub(crate) fn dispatch(library: &Library, action: &str, payload: &Value) -> Result<Value> {
    match action {
        "planTransition" => {
            let id = |name: &str, missing: &'static str| {
                payload[name]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .map(|id| json!({ "id": id }))
                    .context(missing)
            };
            let from = id("fromId", "Choose the outgoing track.")?;
            let to = id("toId", "Choose the incoming track.")?;
            Ok(serde_json::to_value(plan(
                &library.dispatch("getTrack", &from)?,
                &library.dispatch("getTrack", &to)?,
                &library.dispatch("getPhraseMap", &from)?,
                &library.dispatch("getPhraseMap", &to)?,
                payload,
            )?)?)
        }
        "saveTransitionLoop" => save_loop(library, payload),
        _ => bail!("Unknown transition action: {action}"),
    }
}
