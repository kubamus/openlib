use crate::tools::tempo_match;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};

const ALIGN_CONFIDENCE: f64 = 0.65;
const VOCAL_CONFIDENCE: f64 = 0.55;
pub(crate) const PHASE_TOLERANCE: f64 = 0.075;
const MAX_TRACK_SECONDS: f64 = 86400.0;

#[derive(Clone, Copy, Debug)]
pub(crate) struct GridPoint {
    pub(crate) time: f64,
    pub(crate) bpm: f64,
    pub(crate) beat: Option<u8>,
}

pub(crate) fn grid(track: &Value, duration: f64) -> Vec<GridPoint> {
    let mut points = track["grid"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|marker| {
            let time = time_in(&marker["time"], duration)?;
            let bpm = marker["bpm"]
                .as_f64()
                .filter(|bpm| (30.0..=400.0).contains(bpm))?;
            let beat = marker["beat"]
                .as_u64()
                .filter(|beat| (1..=4).contains(beat) && marker["phaseSource"] != "estimated")
                .map(|beat| beat as u8);
            Some(GridPoint { time, bpm, beat })
        })
        .collect::<Vec<_>>();
    points.sort_by(|a, b| a.time.total_cmp(&b.time));
    points.dedup_by(|a, b| a.time == b.time);
    points
}

fn tempo_at(grid: &[GridPoint], time: f64) -> Option<GridPoint> {
    grid.iter()
        .rev()
        .find(|point| point.time <= time + PHASE_TOLERANCE)
        .copied()
}

fn closest_downbeat(point: GridPoint, time: f64) -> Option<f64> {
    // A BPM alone does not establish a downbeat. Use the actual track grid only.
    let period = 60.0 / point.bpm;
    let downbeat = point.time - f64::from(point.beat? - 1) * period;
    let bar = 4.0 * period;
    Some(downbeat + ((time - downbeat) / bar).round() * bar)
}

/// Whether the grid's downbeats are elsewhere than most of the mix anchors. Only anchors with a
/// known downbeat of the grid near them can tell, and a few of them prove nothing. `bar` is the
/// length of a bar in the sound: a grid at half its tempo has every other downbeat, and is right.
pub(crate) fn grid_misses(grid: &[GridPoint], anchors: &[f64], bar: Option<f64>) -> bool {
    let offsets: Vec<f64> = anchors
        .iter()
        .filter_map(|&time| {
            let point = tempo_at(grid, time).or_else(|| {
                // The first marker also holds for the bar before it.
                grid.first().copied().filter(|first| first.time - time <= 240.0 / first.bpm)
            })?;
            let offset = (closest_downbeat(point, time)? - time).abs();
            let own_bar = 240.0 / point.bpm;
            let half_time = bar.is_some_and(|bar| (1.8..=2.2).contains(&(own_bar / bar)));
            Some(if half_time { offset.min((own_bar / 2.0 - offset).abs()) } else { offset })
        })
        .collect();
    let near = offsets.iter().filter(|&&offset| offset <= PHASE_TOLERANCE).count();
    offsets.len() >= 4 && 2 * near < offsets.len()
}

fn time_in(value: &Value, duration: f64) -> Option<f64> {
    value.as_f64().filter(|t| (0.0..=duration).contains(t))
}

fn confidence(value: &Value) -> f64 {
    value.as_f64().unwrap_or(0.5).clamp(0.0, 1.0)
}

#[derive(Clone, Copy)]
struct Boundary<'a> {
    time: f64,
    label: &'a str,
    /// How sure the time is, not the label.
    confidence: f64,
    nomination: bool,
}

fn boundaries(map: &Value, duration: f64, outgoing: bool) -> Vec<Boundary<'_>> {
    let mut result = Vec::new();
    for section in map["sections"].as_array().into_iter().flatten() {
        let Some(start) = time_in(&section["start"], duration) else {
            continue;
        };
        let Some(end) = time_in(&section["end"], duration).filter(|end| *end > start) else {
            continue;
        };
        let anchor = time_in(&section["mixAnchor"], duration).filter(|t| (start..end).contains(t));
        let label = section["label"].as_str().unwrap_or("Section");
        result.push(Boundary {
            time: anchor.unwrap_or(start),
            label,
            confidence: section["boundaryConfidence"]
                .as_f64()
                .map_or_else(|| confidence(&section["confidence"]), |sure| sure.clamp(0.0, 1.0)),
            nomination: anchor.is_some(),
        });
    }
    for phrase in map["phrases"].as_array().into_iter().flatten() {
        let Some(time) = time_in(&phrase["start"], duration) else {
            continue;
        };
        result.push(Boundary {
            time,
            label: "Phrase",
            confidence: confidence(&phrase["confidence"]),
            nomination: false,
        });
    }
    let desirability = |candidate: &Boundary<'_>| {
        let label = candidate.label.to_ascii_lowercase();
        let style = if outgoing {
            if label.contains("outro") || label.contains("ending") {
                4.0
            } else if label.contains("break") || label.contains("bridge") {
                2.0
            } else {
                0.0
            }
        } else if label.contains("intro") {
            4.0
        } else if label.contains("build") || label.contains("instru") {
            2.0
        } else {
            0.0
        };
        let progress = candidate.time / duration;
        let position = if outgoing { progress } else { 1.0 - progress };
        2.0 * candidate.confidence + position + style + if candidate.nomination { 0.7 } else { 0.0 }
    };
    result.retain(|candidate| candidate.time + 0.1 < duration);
    result.sort_by(|a, b| desirability(b).total_cmp(&desirability(a)));
    result
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Endpoint {
    track_id: String,
    pub(crate) anchor: f64,
    pub(crate) detected_anchor: Option<f64>,
    offset_seconds: Option<f64>,
    pub(crate) confidence: f64,
    pub(crate) label: String,
    pub(crate) bpm: Option<f64>,
    downbeat_known: bool,
    grid_used: bool,
}

pub(crate) struct PlanSide<'a> {
    pub(crate) id: &'a str,
    pub(crate) track: &'a Value,
    pub(crate) map: &'a Value,
    pub(crate) duration: f64,
    pub(crate) grid: Vec<GridPoint>,
}

impl<'a> PlanSide<'a> {
    pub(crate) fn new(track: &'a Value, reply: &'a Value) -> Result<Self> {
        let id = track["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .context("Track identification is missing.")?;
        let map = if reply["stale"] == true && reply["source"] != "curated" {
            &Value::Null
        } else {
            &reply["map"]
        };
        let duration = map["duration"]
            .as_f64()
            .filter(|duration| (0.1..=MAX_TRACK_SECONDS).contains(duration))
            .or_else(|| {
                track["duration"]
                    .as_f64()
                    .filter(|duration| (0.1..=MAX_TRACK_SECONDS).contains(duration))
            })
            .context("Analyze the track or provide its audio duration first.")?;
        Ok(Self {
            id,
            track,
            map,
            duration,
            grid: grid(track, duration),
        })
    }

    pub(crate) fn endpoint(&self, explicit: &Value, outgoing: bool) -> Result<Endpoint> {
        let boundaries = boundaries(self.map, self.duration, outgoing);
        let explicit = if explicit.is_null() {
            None
        } else {
            Some(
                time_in(explicit, self.duration)
                    .filter(|time| *time < self.duration)
                    .context("The transition anchor must be before the end of its track.")?,
            )
        };
        let boundary = if let Some(time) = explicit {
            boundaries
                .iter()
                .copied()
                .filter(|boundary| (boundary.time - time).abs() <= PHASE_TOLERANCE)
                .min_by(|a, b| (a.time - time).abs().total_cmp(&(b.time - time).abs()))
        } else {
            boundaries.first().copied()
        };
        let candidate = explicit
            .or(boundary.map(|boundary| boundary.time))
            .unwrap_or_else(|| {
                if outgoing {
                    (self.duration - 8.0).max(0.0)
                } else {
                    0.0
                }
            });
        let tempo = tempo_at(&self.grid, candidate);
        let nearest = tempo
            .and_then(|grid| closest_downbeat(grid, candidate))
            .filter(|time| (0.0..self.duration).contains(time));
        let offset = nearest.map(|nearest| candidate - nearest);
        let boundary_confidence = boundary.map_or(0.0, |boundary| boundary.confidence);
        let downbeat_known = boundary_confidence >= ALIGN_CONFIDENCE
            && offset.is_some_and(|offset| offset.abs() <= PHASE_TOLERANCE);
        // Only a confident nominated phrase anchor may move automatically.
        let anchor = if explicit.is_none()
            && boundary.is_some_and(|boundary| boundary.nomination)
            && downbeat_known
        {
            nearest.unwrap_or(candidate)
        } else {
            candidate
        };
        let label = boundary
            .map(|boundary| boundary.label)
            .unwrap_or(if explicit.is_some() {
                "Manual"
            } else {
                "Unverified timing"
            });
        let bpm = tempo.map(|tempo| tempo.bpm).or_else(|| {
            self.track["bpm"]
                .as_f64()
                .filter(|bpm| (30.0..=400.0).contains(bpm))
        });
        Ok(Endpoint {
            track_id: self.id.to_owned(),
            anchor: round_time(anchor),
            detected_anchor: boundary.map(|boundary| round_time(boundary.time)),
            offset_seconds: offset.map(round_time),
            confidence: boundary_confidence,
            label: label.to_owned(),
            bpm,
            downbeat_known,
            grid_used: tempo.is_some(),
        })
    }
}

fn round_time(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

struct VocalEvidence {
    coverage: bool,
    intervals: Vec<(f64, f64)>,
}

fn vocal_intervals(map: &Value, duration: f64) -> VocalEvidence {
    let mut events = map["vocalEvents"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|event| {
            let time = time_in(&event["time"], duration)?;
            let kind = match event["kind"].as_str()? {
                "start" => true,
                "end" => false,
                _ => return None,
            };
            (confidence(&event["confidence"]) >= VOCAL_CONFIDENCE).then_some((time, kind))
        })
        .collect::<Vec<_>>();
    events.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut intervals = Vec::new();
    let mut start = None;
    for (time, open) in events {
        if open {
            start.get_or_insert(time);
        } else if let Some(from) = start.take() {
            if time > from {
                intervals.push((from, time));
            }
        }
    }
    // A trailing start is not closed evidence. Do not imply that it proves duration.
    VocalEvidence {
        coverage: !intervals.is_empty(),
        intervals,
    }
}

pub(crate) fn overlap(
    a: &PlanSide<'_>,
    b: &PlanSide<'_>,
    out: f64,
    enter: f64,
    window: f64,
    rate: f64,
) -> Value {
    let outgoing = vocal_intervals(a.map, a.duration);
    let incoming = vocal_intervals(b.map, b.duration);
    if !outgoing.coverage || !incoming.coverage || window <= 0.0 {
        return json!({"risk":"unknown","seconds":null,
            "description":"Not enough confident vocal intervals to compare. Audition both sections."});
    }
    let mut seconds = 0.0;
    for &(a_start, a_end) in &outgoing.intervals {
        let min = (a_start - out).max(0.0);
        let max = (a_end - out).min(window);
        for &(b_start, b_end) in &incoming.intervals {
            let start = min.max((b_start - enter) / rate);
            let end = max.min((b_end - enter) / rate);
            seconds += (end - start).max(0.0);
        }
    }
    let (risk, description) = if seconds >= 0.7 {
        (
            "likely",
            "Detected vocal intervals overlap. Check the transition or shorten the fade.",
        )
    } else if seconds > 0.0 {
        (
            "possible",
            "A brief detected vocal overlap is possible. Check by ear.",
        )
    } else {
        (
            "none_detected",
            "No overlap detected in the available vocal evidence; this is not a guarantee.",
        )
    };
    json!({"risk":risk,"seconds":round_time(seconds),"description":description})
}

/// Draft one transition without changing any track, cue, grid, tempo, or deck state.
pub(crate) fn plan(
    from: &Value,
    to: &Value,
    from_map: &Value,
    to_map: &Value,
    payload: &Value,
) -> Result<Value> {
    let a = PlanSide::new(from, from_map)?;
    let b = PlanSide::new(to, to_map)?;
    ensure!(a.id != b.id, "Choose two different tracks.");
    let requested = match payload["overlapBars"].as_u64() {
        Some(1 | 2 | 4 | 8 | 16) => payload["overlapBars"].as_u64().unwrap(),
        _ if payload["overlapBars"].is_null() => 4,
        _ => anyhow::bail!("Choose 1, 2, 4, 8, or 16 bars."),
    };
    let from = a.endpoint(&payload["fromAnchor"], true)?;
    let to = b.endpoint(&payload["toAnchor"], false)?;
    // Half and double time are folded: 62 after 124 plays at its own speed.
    let ratio = from.bpm.zip(to.bpm).and_then(|(from, to)| {
        tempo_match(from, to, f64::INFINITY).map(|(effective, _)| from / effective)
    });
    let rate = ratio.unwrap_or(1.0);
    let desired = from.bpm.map_or(8.0, |bpm| requested as f64 * 240.0 / bpm);
    let overlap_seconds = desired
        .min(a.duration - from.anchor)
        .min((b.duration - to.anchor) / rate)
        .max(0.0);
    let grid_aligned = from.downbeat_known
        && to.downbeat_known
        && (0.0..a.duration).contains(&from.anchor)
        && (0.0..b.duration).contains(&to.anchor)
        && from
            .offset_seconds
            .is_some_and(|offset| offset.abs() <= PHASE_TOLERANCE)
        && to
            .offset_seconds
            .is_some_and(|offset| offset.abs() <= PHASE_TOLERANCE);
    let tempo_change = |side: &PlanSide<'_>, time: f64, seconds: f64| {
        side.grid
            .iter()
            .any(|point| point.time > time + PHASE_TOLERANCE && point.time < time + seconds)
    };
    let mut warnings = Vec::new();
    if !grid_aligned {
        warnings.push(
            "Downbeat alignment is not confirmed. These are preparation points, not snapped cues.",
        );
    }
    if ratio.is_none() {
        warnings.push("One BPM is missing. The overlap uses unadjusted track speed.");
    } else if ratio.is_some_and(|ratio| !(0.9..=1.1).contains(&ratio)) {
        warnings.push(
            "Tempo difference is over 10%. Consider an edit, cut, or adjusted beat interpretation.",
        );
    }
    if tempo_change(&a, from.anchor, overlap_seconds)
        || tempo_change(&b, to.anchor, overlap_seconds * rate)
    {
        warnings.push(
            "A grid change falls inside the overlap; tempo ratio and vocal overlap are estimates.",
        );
    }
    if overlap_seconds + 0.001 < desired {
        warnings.push("Available audio is shorter than the requested overlap.");
    }
    if from_map["stale"] == true || to_map["stale"] == true {
        warnings.push("A phrase analysis is stale. Review the current map before relying on it.");
    }
    let vocal_overlap = overlap(&a, &b, from.anchor, to.anchor, overlap_seconds, rate);
    Ok(json!({
        "from":from,"to":to, "tempoRatio":ratio.map(|ratio| (ratio*10000.0).round()/10000.0),
        // Static preview length; the Deck separately computes time remaining from its real playhead.
        "countdownSeconds":round_time(overlap_seconds),
        "overlapSeconds":round_time(overlap_seconds), "overlapBars":requested,
        "vocalOverlap":vocal_overlap, "gridAligned":grid_aligned, "warnings":warnings
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, bpm: f64, grid_time: Option<f64>) -> Value {
        let grid = grid_time.map_or_else(
            || json!([]),
            |time| json!([{"time":time,"bpm":bpm,"beat":1}]),
        );
        json!({"id":id,"bpm":bpm,"duration":100.0,"grid":grid})
    }

    fn map(label: &str, anchor: f64, confidence: f64, vocal: (f64, f64)) -> Value {
        json!({"map":{"duration":100.0,"algorithm":"fixture","sections":[
            {"start":anchor-0.01,"end":anchor+8.0,"label":label,"mixAnchor":anchor,"confidence":confidence}
        ],"vocalEvents":[{"time":vocal.0,"kind":"start","confidence":0.95},{"time":vocal.1,"kind":"end","confidence":0.95}]}})
    }

    #[test]
    fn suggests_aligned_anchors_tempo_ratio_and_vocal_overlap() {
        let a = track("a", 120.0, Some(0.0));
        let b = track("b", 100.0, Some(0.0));
        let from = map("outro", 40.04, 0.9, (41.0, 44.0));
        let to = map("intro", 2.4, 0.85, (3.6, 6.0));
        let plan = plan(&a, &b, &from, &to, &json!({})).unwrap();
        assert_eq!(plan["from"]["anchor"], 40.0);
        assert_eq!(plan["from"]["detectedAnchor"], 40.04);
        assert_eq!(plan["from"]["offsetSeconds"], 0.04);
        assert_eq!(plan["to"]["anchor"], 2.4);
        assert_eq!(plan["tempoRatio"], 1.2);
        assert_eq!(plan["gridAligned"], true);
        assert_eq!(plan["overlapSeconds"], 8.0);
        assert_eq!(plan["vocalOverlap"]["risk"], "likely");
        assert_eq!(plan["vocalOverlap"]["seconds"], 2.0);
    }

    #[test]
    fn timing_follows_the_boundary_confidence_and_not_the_label() {
        let track = track("a", 120.0, Some(0.0));
        let known = |label: f64, boundary: Value| {
            let mut reply = map("outro", 40.04, label, (41.0, 44.0));
            reply["map"]["sections"][0]["boundaryConfidence"] = boundary;
            let side = PlanSide::new(&track, &reply).unwrap();
            let endpoint = side.endpoint(&Value::Null, true).unwrap();
            (endpoint.downbeat_known, endpoint.confidence)
        };
        assert_eq!(known(0.95, json!(0.4)), (false, 0.4));
        assert_eq!(known(0.3, json!(0.8)), (true, 0.8));
        // Imported and older maps have one confidence for both.
        assert_eq!(known(0.9, Value::Null), (true, 0.9));
    }

    #[test]
    fn a_grid_that_misses_most_anchors_is_noticed() {
        let steady = grid(&track("a", 120.0, Some(0.0)), 100.0);
        let misses = |grid: &[GridPoint], anchors: &[f64]| grid_misses(grid, anchors, Some(2.0));
        assert!(!misses(&steady, &[2.0, 10.05, 18.0, 26.0]));
        assert!(!misses(&steady, &[2.0, 10.0, 19.0, 27.0]));
        assert!(misses(&steady, &[2.0, 11.0, 19.0, 27.0]));
        assert!(!misses(&steady, &[3.0, 11.0, 19.0]), "too few to tell");
        assert!(!misses(&[], &[3.0, 11.0, 19.0, 27.0]), "no grid to blame");
    }

    #[test]
    fn only_anchors_with_a_known_downbeat_can_blame_the_grid() {
        let grid = |markers: Value| grid(&json!({"grid": markers}), 100.0);
        let estimated = grid(json!([
            {"time": 0.0, "bpm": 120.0, "beat": 1},
            {"time": 16.0, "bpm": 120.0, "beat": 1, "phaseSource": "estimated"}
        ]));
        assert!(!grid_misses(&estimated, &[9.0, 24.0, 40.0, 56.0, 72.0], None));
        let late = grid(json!([{"time": 61.0, "bpm": 120.0, "beat": 1}]));
        assert!(!grid_misses(&late, &[8.0, 24.0, 40.0, 56.0, 61.0], None));
        assert!(grid_misses(&late, &[60.0, 66.0, 72.0, 80.0], None), "one bar before still counts");
    }

    #[test]
    fn a_grid_in_half_or_double_time_fits() {
        let anchors = [2.0, 10.0, 18.0, 26.0, 34.0];
        let at = |bpm: f64| grid(&track("a", bpm, Some(0.0)), 100.0);
        assert!(!grid_misses(&at(60.0), &anchors, Some(2.0)));
        assert!(!grid_misses(&at(240.0), &anchors, Some(2.0)));
        assert!(grid_misses(&at(60.0), &anchors, Some(4.0)), "really on the third beat");
        assert!(grid_misses(&at(60.0), &anchors.map(|time| time + 1.0), Some(2.0)));
    }

    #[test]
    fn folds_half_and_double_time() {
        let a = track("a", 124.0, None);
        let b = track("b", 62.0, None);
        for (from, to) in [(&a, &b), (&b, &a)] {
            let plan = plan(from, to, &Value::Null, &Value::Null, &json!({})).unwrap();
            assert_eq!(plan["tempoRatio"], 1.0);
        }
    }

    #[test]
    fn low_confidence_missing_grid_and_manual_anchors_are_not_snapped() {
        let a = track("a", 120.0, Some(0.0));
        let b = track("b", 120.0, None);
        let from = map("outro", 40.04, 0.45, (41.0, 44.0));
        let to = map("intro", 2.04, 0.99, (3.6, 6.0));
        let plan = plan(&a, &b, &from, &to, &json!({"fromAnchor":40.03})).unwrap();
        assert_eq!(plan["from"]["anchor"], 40.03);
        assert_eq!(plan["to"]["anchor"], 2.04);
        assert_eq!(plan["from"]["downbeatKnown"], false);
        assert_eq!(plan["to"]["offsetSeconds"], Value::Null);
        assert_eq!(plan["gridAligned"], false);
    }

    #[test]
    fn understates_missing_vocal_evidence_and_respects_available_audio() {
        let a = track("a", 120.0, None);
        let b = track("b", 120.0, None);
        let from = map("outro", 90.0, 0.7, (91.0, 93.0));
        let result = plan(&a, &b, &from, &json!({}), &json!({"fromAnchor":99.0})).unwrap();
        assert_eq!(result["overlapSeconds"], 1.0);
        assert_eq!(result["vocalOverlap"]["risk"], "unknown");
        assert_eq!(result["gridAligned"], false);
        assert!(
            result["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry.as_str().unwrap().contains("shorter"))
        );
    }

    #[test]
    fn rejects_same_track_invalid_anchor_and_invalid_bar_count() {
        let a = track("a", 120.0, None);
        let b = track("b", 120.0, None);
        assert!(plan(&a, &a, &Value::Null, &Value::Null, &json!({})).is_err());
        assert!(
            plan(
                &a,
                &b,
                &Value::Null,
                &Value::Null,
                &json!({"fromAnchor":101.0})
            )
            .is_err()
        );
        assert!(
            plan(
                &a,
                &b,
                &Value::Null,
                &Value::Null,
                &json!({"overlapBars":7})
            )
            .is_err()
        );
    }
}
