use std::f64::consts::TAU;

use serde_json::{Value, json};

const MIN_PERIOD: f64 = 0.25;
const MAX_PERIOD: f64 = 1.5;
const WINDOW_BEATS: usize = 16;
const MIN_SECTION_BEATS: usize = 2 * WINDOW_BEATS;
const MAX_SECTIONS: usize = 8;
const FLEXIBLE_TOLERANCE: f64 = 0.015;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Auto,
    Fixed,
    Flexible,
}

pub(super) struct Fit {
    pub(super) bpm: f64,
    pub(super) grid: Value,
    pub(super) needs_review: bool,
}

#[derive(Clone, Copy, Debug)]
struct Line {
    origin: f64,
    period: f64,
    inliers: f64,
    coverage: f64,
    median_error: f64,
    downbeat: Option<i64>,
}

impl Line {
    fn index(self, time: f64) -> i64 {
        ((time - self.origin) / self.period).round() as i64
    }

    fn time(self, index: i64) -> f64 {
        self.origin + index as f64 * self.period
    }

    fn score(self) -> f64 {
        let harmonic_mean = 2.0 * self.inliers * self.coverage / (self.inliers + self.coverage);
        0.83 * harmonic_mean
            + 0.11 * (1.0 - self.median_error / tolerance(self.period)).max(0.0)
            + if self.downbeat.is_some() { 0.06 } else { 0.0 }
    }

    fn needs_review(self) -> bool {
        self.downbeat.is_none()
            || self.inliers < 0.82
            || self.coverage < 0.62
            || self.median_error > 0.028
    }
}

struct Section {
    first: usize,
    line: Line,
}

#[cfg(test)]
fn fit(beats: &[f64], downbeats: &[f64], duration: f64) -> Option<Fit> {
    fit_mode(beats, downbeats, duration, Mode::Auto)
}

pub(super) fn fit_mode(beats: &[f64], downbeats: &[f64], duration: f64, mode: Mode) -> Option<Fit> {
    if !duration.is_finite() || duration <= 0.0 {
        return None;
    }
    let beats = timestamps(beats, duration);
    let downbeats = timestamps(downbeats, duration);
    let straight = fit_line(&beats, &downbeats);
    if mode == Mode::Flexible
        && !straight.is_some_and(|line| steady(line, &downbeats))
        && let Some(fit) = flexible(&beats, &downbeats)
    {
        return Some(fit);
    }
    let straight = straight.or_else(|| {
        if mode != Mode::Fixed {
            return None;
        }
        // A severely drifting track can lack one defensible fit across its
        // whole duration. Fixed still offers a steady reference tempo, with
        // an explicit review status for that extrapolated grid.
        let length = beats.len().min(64);
        [0, (beats.len() - length) / 2, beats.len() - length]
            .into_iter()
            .filter_map(|start| fit_line(&beats[start..start + length], &downbeats))
            .max_by(|a, b| a.score().total_cmp(&b.score()))
            .map(|line| Line {
                coverage: 0.0,
                ..line
            })
    })?;
    let mut sections = vec![Section {
        first: 0,
        line: straight,
    }];
    let mut section = 0;
    while mode != Mode::Fixed && section < sections.len() && sections.len() < MAX_SECTIONS {
        let start = sections[section].first;
        let end = sections
            .get(section + 1)
            .map_or(beats.len(), |next| next.first);
        let line = sections[section].line;
        if let Some((cut, left, right)) = tempo_change(&beats[start..end], &downbeats, line) {
            sections[section].line = left;
            sections.insert(
                section + 1,
                Section {
                    first: start + cut,
                    line: right,
                },
            );
        } else {
            section += 1;
        }
    }

    let initial = sections[0].line;
    let first_observed = initial.index(beats[0]);
    let first_beat = initial.downbeat.map_or(first_observed, |bar_phase| {
        let nearest = first_observed - (first_observed - bar_phase).rem_euclid(4);
        if initial.time(nearest) < -0.000_001 {
            nearest + 4
        } else {
            nearest
        }
    });
    let position = initial.time(first_beat).max(0.0);
    if position >= duration {
        return None;
    }
    let mut grid = vec![marker(initial, position, 1, initial.downbeat.is_some())];
    let mut previous = initial;
    let mut previous_anchor = position;
    let mut bar_phase = initial.downbeat;
    let mut needs_review = mode == Mode::Flexible && !steady(straight, &downbeats)
        || sections.iter().any(|entry| entry.line.needs_review());
    for section in &sections[1..] {
        let right = section.line;
        let index = right.index(beats[section.first]);
        let time = right.time(index);
        if time <= previous_anchor || time >= duration {
            return None;
        }
        // Keep bar numbering continuous when a tempo marker begins on a non-downbeat.
        let left_index = previous.index(time);
        let continued = bar_phase.map(|phase| (left_index - phase).rem_euclid(4));
        let detected = right.downbeat.map(|phase| (index - phase).rem_euclid(4));
        let trusted = detected.is_some() && (continued.is_none() || continued == detected);
        let number = continued.or(detected).unwrap_or(0);
        if !trusted {
            needs_review = true;
        }
        // Make the last beat of the old line and the new marker coincide.
        // A fitting residual at the join can otherwise produce two grid
        // ticks close together or a short loop when crossing the boundary.
        let span = time - previous_anchor;
        let count = (span / previous.period).round();
        let period = span / count;
        if !(MIN_PERIOD..=MAX_PERIOD).contains(&period) {
            return None;
        }
        grid.last_mut()?["bpm"] = json!(60.0 / period);
        grid.push(marker(right, time, number + 1, trusted));
        previous = right;
        previous_anchor = time;
        bar_phase = (continued.is_some() || detected.is_some()).then_some(index - number);
    }

    Some(Fit {
        bpm: grid.first()?.get("bpm")?.as_f64()?,
        grid: Value::Array(grid),
        needs_review,
    })
}

fn steady(line: Line, downbeats: &[f64]) -> bool {
    line.inliers >= 0.94
        && line.coverage >= 0.85
        && line.median_error <= 0.012
        && line.downbeat.is_some_and(|phase| {
            let mut offsets: Vec<_> = downbeats
                .iter()
                .map(|&time| {
                    let index = line.index(time);
                    let bar = index - (index - phase + 2).rem_euclid(4) + 2;
                    (time - line.time(bar)).abs()
                })
                .collect();
            median(&mut offsets).is_some_and(|error| error <= FLEXIBLE_TOLERANCE)
        })
}

#[derive(Clone, Copy, Default)]
struct BarPath {
    score: f64,
    previous: Option<(usize, usize)>,
}

fn flexible(beats: &[f64], downbeats: &[f64]) -> Option<Fit> {
    let &typical = seed_periods(beats, downbeats).first()?;
    let mut paths = vec![BarPath::default(); downbeats.len()];
    for (end, &time) in downbeats.iter().enumerate() {
        // A path may skip stray downbeat predictions and bridge a short gap.
        // Beats between the candidate downbeats must support its bar count.
        for start in end.saturating_sub(5)..end {
            let previous = downbeats[start];
            let Some((bars, agreement)) = bar_span(beats, previous, time, typical) else {
                continue;
            };
            let score = paths[start].score + bars as f64 * agreement + 0.03;
            if score > paths[end].score {
                paths[end] = BarPath {
                    score,
                    previous: Some((start, bars)),
                };
            }
        }
    }

    let mut end = (0..paths.len()).max_by(|&a, &b| paths[a].score.total_cmp(&paths[b].score))?;
    let mut anchors = vec![(downbeats[end], 0)];
    let mut count = 0;
    while let Some((previous, bars)) = paths[end].previous {
        count += bars * 4;
        end = previous;
        anchors.push((downbeats[end], count));
    }
    if anchors.len() < 4 {
        return None;
    }
    anchors.reverse();
    for (_, number) in &mut anchors {
        *number = count - *number;
    }

    let first = anchors.first()?.0;
    let last = anchors.last()?.0;
    let same_phase = |time| (first - 0.04..=last + 0.04).contains(time);
    let observed = downbeats.iter().filter(|time| same_phase(time)).count();
    let covered = beats.iter().filter(|time| same_phase(time)).count();
    let trusted = anchors.len() * 5 >= observed * 3;
    let needs_review = !trusted || covered * 5 < beats.len() * 4;
    let grid = flexible_markers(&anchors, trusted);
    Some(Fit {
        bpm: grid.first()?.get("bpm")?.as_f64()?,
        grid: Value::Array(grid),
        needs_review,
    })
}

fn bar_span(beats: &[f64], start: f64, end: f64, typical: f64) -> Option<(usize, f64)> {
    let observed = &beats[beats.partition_point(|&time| time < start - 0.075)
        ..beats.partition_point(|&time| time < end - 0.075)];
    let mut best = None::<(usize, f64)>;
    for bars in 1..=4 {
        let count = bars * 4;
        let period = (end - start) / count as f64;
        if !(MIN_PERIOD..=MAX_PERIOD).contains(&period)
            || !(0.64..=1.56).contains(&(period / typical))
        {
            continue;
        }
        let mut occupied = 0u16;
        for &time in observed {
            let index = ((time - start) / period).round() as usize;
            if index < count && (start + index as f64 * period - time).abs() <= tolerance(period) {
                occupied |= 1 << index;
            }
        }
        let hits = occupied.count_ones() as usize;
        if hits * 3 < count * 2 || hits * 3 < observed.len() * 2 {
            continue;
        }
        let agreement = 2.0 * hits as f64 / (count + observed.len()) as f64;
        if best.is_none_or(|(_, previous)| agreement > previous) {
            best = Some((bars, agreement));
        }
    }
    best
}

fn flexible_markers(anchors: &[(f64, usize)], trusted: bool) -> Vec<Value> {
    let mut grid = Vec::new();
    let mut start = 0;
    while start + 1 < anchors.len() {
        let (origin, first) = anchors[start];
        let mut lower = MIN_PERIOD;
        let mut upper = MAX_PERIOD;
        let mut last = start + 1;
        for (index, &(time, beat)) in anchors.iter().enumerate().skip(start + 1) {
            let beats = (beat - first) as f64;
            let seconds = time - origin;
            if !(lower..=upper).contains(&(seconds / beats)) {
                break;
            }
            last = index;
            // Future segments must stay close to the downbeats they absorb.
            lower = lower.max((seconds - FLEXIBLE_TOLERANCE) / beats);
            upper = upper.min((seconds + FLEXIBLE_TOLERANCE) / beats);
        }
        let (end, beat) = anchors[last];
        grid.push(json!({
            "time": origin,
            "bpm": 60.0 * (beat - first) as f64 / (end - origin),
            "beat": 1,
            "phaseSource": if trusted { "neural" } else { "estimated" },
        }));
        start = last;
    }
    grid
}

fn marker(line: Line, time: f64, beat: i64, trusted: bool) -> Value {
    json!({
        "time": time,
        "bpm": 60.0 / line.period,
        "beat": beat,
        "phaseSource": if trusted { "neural" } else { "estimated" },
    })
}

fn timestamps(times: &[f64], duration: f64) -> Vec<f64> {
    let mut clean: Vec<_> = times
        .iter()
        .copied()
        .filter(|t| t.is_finite() && (0.0..duration).contains(t))
        .collect();
    clean.sort_unstable_by(f64::total_cmp);
    clean.dedup_by(|a, b| *a - *b < 0.07);
    clean
}

fn tolerance(period: f64) -> f64 {
    (0.16 * period).clamp(0.042, 0.075)
}

fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let length = values.len();
    let (left, current, _) = values.select_nth_unstable_by(length / 2, f64::total_cmp);
    Some(if length.is_multiple_of(2) {
        (left
            .iter()
            .copied()
            .max_by(f64::total_cmp)
            .unwrap_or(*current)
            + *current)
            / 2.0
    } else {
        *current
    })
}

fn fit_line(beats: &[f64], downbeats: &[f64]) -> Option<Line> {
    if beats.len() < 8 {
        return None;
    }
    let start = beats[0];
    let span = beats[beats.len() - 1] - start;
    if span < 2.0 {
        return None;
    }
    let downbeats = &downbeats[downbeats.partition_point(|t| *t < start - 0.08)
        ..downbeats.partition_point(|t| *t <= start + span + 0.08)];
    let sample_step = beats.len().div_ceil(480);

    seed_periods(beats, downbeats)
        .into_iter()
        .filter_map(|seed| {
            let radius = seed * 0.022;
            let steps =
                ((2.0 * radius * span * 14.0 / seed.powi(2)).ceil() as usize).clamp(10, 400);
            let mut best = (0.0_f64, seed, start);
            for step in 0..=steps {
                let period = seed + radius * (2.0 * step as f64 / steps as f64 - 1.0);
                if !(MIN_PERIOD..=MAX_PERIOD).contains(&period) {
                    continue;
                }
                let (sine, cosine) =
                    beats
                        .iter()
                        .step_by(sample_step)
                        .fold((0.0, 0.0), |(sine, cosine), time| {
                            let (s, c) = (TAU * (time - start) / period).sin_cos();
                            (sine + s, cosine + c)
                        });
                let strength = sine.hypot(cosine);
                if strength > best.0 {
                    best = (strength, period, start + sine.atan2(cosine) * period / TAU);
                }
            }
            regress(beats, downbeats, best.1, best.2)
        })
        .max_by(|a, b| a.score().total_cmp(&b.score()))
        .map(|line| round_bpm(line, beats, downbeats))
}

fn seed_periods(beats: &[f64], downbeats: &[f64]) -> Vec<f64> {
    // At most a few hypotheses from the beat and bar intervals, including
    // plausible half and double time. Adjacent buckets are combined so that
    // neural timestamp quantization doesn't split the strongest tempo.
    const BUCKETS: usize = 160;
    const WIDTH: f64 = 0.008;
    let mut counts = [0.0_f64; BUCKETS];
    let mut totals = [0.0_f64; BUCKETS];
    let mut add = |period: f64, weight: f64| {
        if (MIN_PERIOD..=MAX_PERIOD).contains(&period) {
            let index = (((period - MIN_PERIOD) / WIDTH).round() as usize).min(BUCKETS - 1);
            counts[index] += weight;
            totals[index] += period * weight;
        }
    };
    for pair in beats.windows(2) {
        let gap = pair[1] - pair[0];
        add(gap, 1.0);
        add(gap / 2.0, 0.28);
        add(gap * 2.0, 0.28);
    }
    for pair in downbeats.windows(2) {
        let period = (pair[1] - pair[0]) / 4.0;
        add(period, 0.65);
    }
    let mut peaks: Vec<_> = (0..BUCKETS)
        .filter_map(|at| {
            let from = at.saturating_sub(2);
            let to = (at + 3).min(BUCKETS);
            let count = counts[from..to].iter().sum::<f64>();
            (count > 0.0).then(|| (count, totals[from..to].iter().sum::<f64>() / count))
        })
        .collect();
    peaks.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    let mut result: Vec<f64> = Vec::new();
    for (_, period) in peaks {
        if result
            .iter()
            .all(|other| ((other - period) / period).abs() > 0.034)
        {
            result.push(period);
            if result.len() == 5 {
                break;
            }
        }
    }
    result
}

fn regress(beats: &[f64], downbeats: &[f64], period: f64, origin: f64) -> Option<Line> {
    let mut line = Line {
        origin,
        period,
        inliers: 0.0,
        coverage: 0.0,
        median_error: f64::INFINITY,
        downbeat: None,
    };
    for _ in 0..3 {
        let (mut n, mut x, mut y, mut xx, mut xy) = (0.0, 0.0, 0.0, 0.0, 0.0);
        let limit = tolerance(line.period);
        for &time in beats {
            let index = line.index(time);
            let error = (line.time(index) - time).abs();
            if error <= limit {
                let weight = (1.0 - (error / limit).powi(2)).powi(2);
                let idx = index as f64;
                let seconds = time - origin;
                n += weight;
                x += weight * idx;
                y += weight * seconds;
                xx += weight * idx * idx;
                xy += weight * idx * seconds;
            }
        }
        let denominator = n * xx - x * x;
        if n < 3.0 || denominator <= 0.0 {
            return None;
        }
        let period = (n * xy - x * y) / denominator;
        if !(MIN_PERIOD..=MAX_PERIOD).contains(&period) {
            return None;
        }
        line.period = period;
        line.origin = origin + (y - period * x) / n;
    }

    measure(line, beats, downbeats)
}

fn measure(mut line: Line, beats: &[f64], downbeats: &[f64]) -> Option<Line> {
    let mut errors = Vec::new();
    let mut first = None::<i64>;
    let mut last = None::<i64>;
    for &time in beats {
        let index = line.index(time);
        let error = (line.time(index) - time).abs();
        if error <= tolerance(line.period) {
            if last == Some(index) {
                if let Some(prior) = errors.last_mut() {
                    *prior = f64::min(*prior, error);
                }
                continue;
            }
            first.get_or_insert(index);
            last = Some(index);
            errors.push(error);
        }
    }
    line.inliers = errors.len() as f64 / beats.len() as f64;
    line.coverage = errors.len() as f64 / (last? - first? + 1) as f64;
    line.median_error = median(&mut errors)?;
    if line.inliers < 0.42 || line.coverage < 0.38 {
        return None;
    }

    let mut votes = [0; 4];
    let mut last = None;
    for &time in downbeats {
        let index = line.index(time);
        if (line.time(index) - time).abs() <= tolerance(line.period) && last != Some(index) {
            votes[index.rem_euclid(4) as usize] += 1;
            last = Some(index);
        }
    }
    let (phase, count) = votes
        .iter()
        .copied()
        .enumerate()
        .max_by_key(|&(_, count)| count)?;
    let total = votes.iter().sum::<usize>();
    line.downbeat = (count >= 3 && count * 4 >= total * 3 && count * 5 >= downbeats.len() * 3)
        .then_some(phase as i64);
    Some(line)
}

fn round_bpm(line: Line, beats: &[f64], downbeats: &[f64]) -> Line {
    let bpm = 60.0 / line.period;
    for step in [1.0, 0.5] {
        let rounded = (bpm / step).round() * step;
        if (bpm - rounded).abs() > 0.10 {
            continue;
        }
        let period = 60.0 / rounded;
        if !(MIN_PERIOD..=MAX_PERIOD).contains(&period) {
            continue;
        }
        let mut offsets: Vec<_> = beats
            .iter()
            .filter_map(|&time| {
                let beat = line.index(time);
                ((time - line.time(beat)).abs() <= tolerance(line.period))
                    .then_some(time - beat as f64 * period)
            })
            .collect();
        let Some(origin) = median(&mut offsets) else {
            continue;
        };
        let rounded_line = Line {
            period,
            origin,
            ..line
        };
        // Even a small BPM difference can accumulate over an extended edit.
        // Guard both edges as well as overall fit so the grid cannot drift.
        let edge_ok = |time| {
            let index = line.index(time);
            (rounded_line.time(index) - line.time(index)).abs() <= 0.012
        };
        if !edge_ok(beats[0]) || !edge_ok(beats[beats.len() - 1]) {
            continue;
        }
        if let Some(candidate) = measure(rounded_line, beats, downbeats)
            && candidate.inliers + 0.015 >= line.inliers
            && candidate.median_error <= line.median_error + 0.002
            && (line.downbeat.is_none() || candidate.downbeat == line.downbeat)
        {
            return candidate;
        }
    }
    line
}

fn tempo_change(beats: &[f64], downbeats: &[f64], straight: Line) -> Option<(usize, Line, Line)> {
    if beats.len() < 2 * MIN_SECTION_BEATS
        || straight.inliers >= 0.96 && straight.median_error <= 0.016
    {
        return None;
    }
    let windows: Vec<_> = beats
        .chunks_exact(WINDOW_BEATS)
        .map(|events| {
            let mut gaps: Vec<_> = events.windows(2).map(|pair| pair[1] - pair[0]).collect();
            let period = median(&mut gaps)?;
            let mut deviations: Vec<_> = gaps.iter().map(|gap| (gap - period).abs()).collect();
            (median(&mut deviations)? <= 0.075 * period).then_some(period)
        })
        .collect();
    let mut candidates: Vec<_> = windows
        .windows(4)
        .enumerate()
        .filter_map(|(index, run)| {
            let [Some(a), Some(b), Some(c), Some(d)] = *run else {
                return None;
            };
            let left = (a + b) / 2.0;
            let right = (c + d) / 2.0;
            let contrast = (left / right).ln().abs();
            let stable = (a / b).ln().abs().max((c / d).ln().abs());
            (contrast >= 0.017 && stable <= (contrast * 0.6).clamp(0.025, 0.07))
                .then_some((contrast, (index + 2) * WINDOW_BEATS))
        })
        .collect();
    candidates.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));

    let mut best = None::<(f64, usize, Line, Line)>;
    for (_, cut) in candidates.into_iter().take(6) {
        let Some(left) = fit_line(&beats[..cut], downbeats) else {
            continue;
        };
        let Some(right) = fit_line(&beats[cut..], downbeats) else {
            continue;
        };
        let tempo_ratio = left.period / right.period;
        if tempo_ratio.ln().abs() < 0.015
            || (tempo_ratio - 2.0).abs() < 0.06
            || (tempo_ratio - 0.5).abs() < 0.02
        {
            continue;
        }
        // The rough tempo transition is localized to the point where both
        // fitted grids meet. Prefer matching predictions over an arbitrary
        // chunk edge, while retaining support on each side.
        let from = cut.saturating_sub(WINDOW_BEATS).max(MIN_SECTION_BEATS);
        let to = (cut + WINDOW_BEATS).min(beats.len() - MIN_SECTION_BEATS);
        for boundary in from..=to {
            let observed = beats[boundary];
            let right_edge = right.time(right.index(observed));
            let left_edge = left.time(left.index(right_edge));
            let gap = (right_edge - left_edge).abs();
            let join = (right_edge - observed).abs();
            if gap > 0.09 || join > 0.07 || right_edge < beats[boundary - 1] {
                continue;
            }
            let support_left = beat_support(&beats[..boundary], left);
            let support_right = beat_support(&beats[boundary..], right);
            if support_left < 0.72 || support_right < 0.72 {
                continue;
            }
            let support = (support_left * boundary as f64
                + support_right * (beats.len() - boundary) as f64)
                / beats.len() as f64;
            if support < straight.inliers + 0.075 {
                continue;
            }
            let score = support - 0.45 * gap - 0.25 * join;
            if best.is_none_or(|(old, _, _, _)| score > old) {
                best = Some((score, boundary, left, right));
            }
        }
    }
    let (_, cut, left, right) = best?;
    Some((cut, left, right))
}

fn beat_support(beats: &[f64], line: Line) -> f64 {
    let limit = tolerance(line.period);
    let mut last = None;
    let mut supported = 0;
    for &time in beats {
        let index = line.index(time);
        if last != Some(index) && (time - line.time(index)).abs() <= limit {
            supported += 1;
            last = Some(index);
        }
    }
    supported as f64 / beats.len() as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_steady_grid_despite_an_irregular_intro_missed_beats_and_jitter() {
        let start = 0.213;
        let period = 60.0 / 103.0;
        let actual: Vec<_> = (0..288).map(|i| start + i as f64 * period).collect();
        let mut beats: Vec<_> = actual
            .iter()
            .enumerate()
            .filter(|&(i, _)| i % 23 != 17 && i >= 4)
            .map(|(i, time)| time + (i % 5) as f64 * 0.004 - 0.008)
            .collect();
        beats.extend([0.031, 0.38, 0.61, 1.42, 2.19, 10.77]);
        let mut downbeats: Vec<_> = actual.iter().skip(8).step_by(4).copied().collect();
        downbeats.extend([1.42, 2.19]);
        let fit = fit(&beats, &downbeats, 170.0).unwrap();
        assert!((fit.bpm - 103.0).abs() < 0.01, "{}", fit.bpm);
        assert_eq!(fit.grid.as_array().unwrap().len(), 1);
        assert_eq!(fit.grid[0]["phaseSource"], "neural");
        let anchor = fit.grid[0]["time"].as_f64().unwrap();
        assert!((anchor - start).abs() < 0.013, "{anchor}");
        assert!(!fit.needs_review);
    }

    #[test]
    fn segments_a_sustained_tempo_change_and_preserves_bar_phase() {
        let mut beats: Vec<_> = (0..80).map(|i| 0.2 + i as f64 * 0.5).collect();
        beats.extend((0..80).map(|i| 40.2 + i as f64 * 0.6));
        let downbeats: Vec<_> = beats.iter().step_by(4).copied().collect();
        let fit = fit(&beats, &downbeats, 90.0).unwrap();
        assert_eq!(fit.grid.as_array().unwrap().len(), 2, "{:?}", fit.grid);
        assert!((fit.bpm - 120.0).abs() < 0.01);
        assert!((fit.grid[1]["bpm"].as_f64().unwrap() - 100.0).abs() < 0.01);
        assert!((fit.grid[1]["time"].as_f64().unwrap() - 40.2).abs() < 0.03);
        assert_eq!(fit.grid[1]["beat"], 1);
        assert_eq!(fit.grid[1]["phaseSource"], "neural");
        assert!(!fit.needs_review);
    }

    #[test]
    fn adjacent_grid_markers_join_on_a_whole_beat_with_timestamp_jitter() {
        let mut beats: Vec<_> = (0..80).map(|i| 0.2 + i as f64 * 0.5).collect();
        beats.extend((0..80).map(|i| 40.225 + i as f64 * 0.6));
        let downbeats: Vec<_> = beats.iter().step_by(4).copied().collect();
        let fit = fit(&beats, &downbeats, 90.0).unwrap();
        let grid = fit.grid.as_array().unwrap();
        assert_eq!(grid.len(), 2);
        let first = grid[0]["time"].as_f64().unwrap();
        let change = grid[1]["time"].as_f64().unwrap();
        let beats_to_change = (change - first) * grid[0]["bpm"].as_f64().unwrap() / 60.0;
        assert!((beats_to_change - beats_to_change.round()).abs() < 1e-8);
        assert!((change - 40.225).abs() < 0.03);
    }

    #[test]
    fn uncertain_bar_phase_does_not_authorize_phrase_anchors() {
        let beats: Vec<_> = (0..160).map(|i| 0.18 + i as f64 * 0.5).collect();
        let downbeats: Vec<_> = beats.iter().step_by(3).copied().collect();
        let fit = fit(&beats, &downbeats, 82.0).unwrap();
        assert!((fit.bpm - 120.0).abs() < 0.01);
        assert_eq!(fit.grid[0]["phaseSource"], "estimated");
        assert!(fit.needs_review);
        assert!(super::fit(&beats[..4], &[], 2.0).is_none());
    }

    #[test]
    fn flexible_follows_gradual_drift_without_resetting_bar_one() {
        let beats: Vec<_> = (0..160)
            .map(|index| {
                let i = f64::from(index);
                0.25 + 0.48 * i + 0.00012 * i * i
            })
            .collect();
        let mut downbeats: Vec<_> = beats.iter().step_by(4).copied().collect();
        downbeats.remove(19);
        downbeats.push(beats[89]); // misplaced classifier prediction
        let duration = beats.last().unwrap() + 0.3;
        let fixed = fit_mode(&beats, &downbeats, duration, Mode::Fixed).unwrap();
        let flexible = fit_mode(&beats, &downbeats, duration, Mode::Flexible).unwrap();
        let fixed = fixed.grid.as_array().unwrap();
        let grid = flexible.grid.as_array().unwrap();
        assert_eq!(fixed.len(), 1);
        assert!(grid.len() > 5 && grid.len() < 30, "{grid:?}");
        assert!(!flexible.needs_review);
        for pair in grid.windows(2) {
            let span = pair[1]["time"].as_f64().unwrap() - pair[0]["time"].as_f64().unwrap();
            let bars = span * pair[0]["bpm"].as_f64().unwrap() / 240.0;
            assert!((bars - bars.round()).abs() < 1e-8);
            assert_eq!(pair[0]["beat"], 1);
            assert_eq!(pair[0]["phaseSource"], "neural");
        }
        let mean_error = |markers: &[Value]| {
            beats
                .iter()
                .map(|&time| {
                    let index = markers.partition_point(|m| m["time"].as_f64().unwrap() <= time);
                    let marker = &markers[index.saturating_sub(1)];
                    let origin = marker["time"].as_f64().unwrap();
                    let period = 60.0 / marker["bpm"].as_f64().unwrap();
                    let nearest = ((time - origin) / period).round() * period + origin;
                    (time - nearest).abs()
                })
                .sum::<f64>()
                / beats.len() as f64
        };
        assert!(mean_error(grid) < 0.02);
        assert!(mean_error(grid) * 2.0 < mean_error(fixed));
    }

    #[test]
    fn flexible_keeps_steady_tracks_steady() {
        let beats: Vec<_> = (0..240)
            .map(|i| 0.3 + i as f64 * 60.0 / 127.5 + f64::from(i % 7 - 3) * 0.003)
            .collect();
        let downbeats: Vec<_> = beats.iter().step_by(4).copied().collect();
        let fit = fit_mode(&beats, &downbeats, 114.0, Mode::Flexible).unwrap();
        assert_eq!(fit.grid.as_array().unwrap().len(), 1);
        assert_eq!(fit.bpm, 127.5);
        assert!(!fit.needs_review);
    }

    #[test]
    fn rounding_is_rejected_when_it_would_create_drift() {
        let beats: Vec<_> = (0..480).map(|i| 0.4 + i as f64 * 60.0 / 103.08).collect();
        let downbeats: Vec<_> = beats.iter().step_by(4).copied().collect();
        let fit = fit_mode(&beats, &downbeats, 280.0, Mode::Fixed).unwrap();
        assert!((fit.bpm - 103.08).abs() < 1e-8, "{}", fit.bpm);
    }
}
