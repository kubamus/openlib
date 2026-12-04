use std::path::Path;

use anyhow::{Result, ensure};
use rustfft::{FftPlanner, num_complex::Complex32};
use serde_json::{Value, json};

use super::{DecodePurpose, decode, number};

const FFT: usize = 2048;
const HOP: f64 = 0.125;
const MIN_SECTION: f64 = 2.0;
const MIN_EDGE: f64 = 1.0;
const BANDS: usize = 5;
const PITCH_CLASSES: usize = 12;
pub(crate) const ALGORITHM: &str = "openlib-hybrid-dsp-v4";

#[derive(Clone, Copy, Default)]
struct Frame {
    power: f32,
    bands: [f32; BANDS],
    chroma: [f32; PITCH_CLASSES],
}

#[derive(Clone, Copy)]
struct Boundary {
    time: f64,
    acoustic: f32,
    anchor: Option<f64>,
    drop_confidence: Option<f32>,
}

#[derive(Clone, Copy)]
struct GridPoint {
    time: f64,
    period: f64,
    beat: Option<f64>,
}

fn grid_points(track: &Value) -> Vec<GridPoint> {
    let mut grid: Vec<_> = track["grid"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let time = number(&row["time"])?;
            let bpm = number(&row["bpm"]).or_else(|| number(&track["bpm"]))?;
            if !(35.0..=300.0).contains(&bpm) || time < 0.0 {
                return None;
            }
            let beat = number(&row["beat"])
                .filter(|n| *n >= 1.0 && n.fract() == 0.0 && row["phaseSource"] != "estimated");
            Some(GridPoint {
                time,
                period: 60.0 / bpm,
                beat,
            })
        })
        .collect();
    grid.sort_by(|a, b| a.time.total_cmp(&b.time));
    grid.dedup_by(|a, b| a.time == b.time);
    grid
}

fn first_downbeat(point: &GridPoint) -> Option<f64> {
    Some(point.time + (1.0 - point.beat?).rem_euclid(4.0) * point.period)
}

fn nearby_downbeat(grid: &[GridPoint], time: f64) -> Option<f64> {
    let index = grid.partition_point(|entry| entry.time <= time);
    [index.checked_sub(1), Some(index)]
        .into_iter()
        .flatten()
        .filter_map(|index| {
            let point = grid.get(index)?;
            let first = first_downbeat(point)?;
            let bar = point.period * 4.0;
            let candidate = first + ((time - first) / bar).round().max(0.0) * bar;
            (grid.get(index + 1).is_none_or(|next| candidate < next.time)
                && (candidate - time).abs() <= 0.16)
                .then_some(candidate)
        })
        .min_by(|a, b| (a - time).abs().total_cmp(&(b - time).abs()))
}

fn frames(audio: &[f32], rate: f64) -> Vec<Frame> {
    let step = (rate * HOP).round().max(1.0) as usize;
    let fft = FftPlanner::new().plan_fft_forward(FFT);
    let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
    let mut spectrum = vec![Complex32::default(); FFT];
    let hann: Vec<_> = (0..FFT)
        .map(|index| 0.5 - 0.5 * (std::f32::consts::TAU * index as f32 / FFT as f32).cos())
        .collect();
    let bins: Vec<_> = (1..FFT / 2)
        .map(|index| {
            [140.0, 400.0, 1200.0, 3200.0]
                .partition_point(|hz| index as f64 * rate / FFT as f64 >= *hz)
        })
        .collect();
    audio
        .chunks(step)
        .enumerate()
        .map(|(index, samples)| {
            let start = index * step;
            let fft_start = (start + samples.len() / 2) as isize - (FFT / 2) as isize;
            let mut frame = Frame {
                power: samples.iter().map(|sample| sample * sample).sum::<f32>()
                    / samples.len() as f32,
                ..Frame::default()
            };
            for (index, item) in spectrum.iter_mut().enumerate() {
                let sample = audio
                    .get((fft_start + index as isize) as usize)
                    .copied()
                    .unwrap_or(0.0);
                *item = Complex32::new(sample * hann[index], 0.0);
            }
            fft.process_with_scratch(&mut spectrum, &mut scratch);
            for (&part, bin) in bins.iter().zip(&spectrum[1..FFT / 2]) {
                frame.bands[part] += bin.norm_sqr() / (FFT * FFT) as f32;
            }
            frame.chroma = pitch_classes(&spectrum, rate);
            frame
        })
        .collect()
}

fn pitch_classes(spectrum: &[Complex32], rate: f64) -> [f32; PITCH_CLASSES] {
    let hz_per_bin = rate / FFT as f64;
    let low = (150.0 / hz_per_bin).ceil() as usize;
    let high = ((2_400.0 / hz_per_bin).floor() as usize).min(FFT / 2 - 1);
    let mut chroma = [0.0; PITCH_CLASSES];
    if low > high {
        return chroma;
    }
    let power = |index: usize| spectrum[index].norm_sqr();
    let strongest = (low..=high).map(power).fold(0.0, f32::max);
    if strongest < 1e-8 {
        return chroma;
    }
    for index in low..=high {
        let (left, center, right) = (power(index - 1), power(index), power(index + 1));
        if center < strongest * 0.025 || center <= left || center <= right {
            continue;
        }
        let offset = 0.5 * (left - right) / (left - 2.0 * center + right);
        let frequency = (index as f64 + f64::from(offset)) * hz_per_bin;
        let note = 69.0 + 12.0 * (frequency / 440.0).log2();
        let pitch = (note.round() as i32).rem_euclid(PITCH_CLASSES as i32) as usize;
        chroma[pitch] += center / (FFT * FFT) as f32;
    }
    chroma
}

fn mean(frames: &[Frame]) -> Frame {
    mean_with_cap(frames, f32::INFINITY)
}

fn typical_mean(frames: &[Frame]) -> Frame {
    let cap = 1.4 * quantile(frames.iter().map(|frame| frame.power).collect(), 0.65);
    mean_with_cap(frames, cap.max(1e-10))
}

fn mean_with_cap(frames: &[Frame], cap: f32) -> Frame {
    if frames.is_empty() {
        return Frame::default();
    }
    let mut result = Frame::default();
    for frame in frames {
        let weight = if frame.power > cap {
            (cap / frame.power).powi(2)
        } else {
            1.0
        };
        result.power += weight * frame.power;
        for (sum, &band) in result.bands.iter_mut().zip(&frame.bands) {
            *sum += weight * band;
        }
        for (sum, &pitch) in result.chroma.iter_mut().zip(&frame.chroma) {
            *sum += weight * pitch;
        }
    }
    result.power /= frames.len() as f32;
    for band in &mut result.bands {
        *band /= frames.len() as f32;
    }
    for pitch in &mut result.chroma {
        *pitch /= frames.len() as f32;
    }
    result
}

fn db(power: f32) -> f32 {
    10.0 * power.max(1e-10).log10()
}

fn shape(frame: Frame, reference_power: f32) -> [f32; BANDS] {
    let sum = frame.bands.iter().sum::<f32>();
    frame
        .bands
        .map(|power| (power / (sum + reference_power * 0.00005 + 1e-10)).sqrt())
}

fn texture_difference(left: Frame, right: Frame, reference: f32) -> f32 {
    let a = shape(left, reference);
    let b = shape(right, reference);
    a.iter()
        .zip(b)
        .map(|(x, y)| (x - y).powi(2))
        .sum::<f32>()
        .sqrt()
        .min(1.0)
}

fn novelty(left: Frame, right: Frame, reference: f32) -> f32 {
    let floor = reference * 0.0003 + 1e-10;
    let loudness = ((db(left.power + floor) - db(right.power + floor)).abs() / 15.0).min(1.0);
    let presence =
        ((db(left.power.max(right.power) + floor) - db(reference) + 35.0) / 20.0).clamp(0.0, 1.0);
    (0.53 * loudness + 0.47 * texture_difference(left, right, reference)) * presence
}

fn harmonic_novelty(left: Frame, right: Frame, reference: f32) -> f32 {
    let left_sum = left.chroma.iter().sum::<f32>();
    let right_sum = right.chroma.iter().sum::<f32>();
    let tonal_floor = (reference * 0.012).max(1e-9);
    if left_sum.min(right_sum) < tonal_floor {
        return 0.0;
    }
    // Both sides must have concentrated pitch evidence. Broadband material
    // already contributes through the energy and timbre detector.
    let concentration = |frame: Frame, sum: f32| {
        let strongest = frame.chroma.iter().copied().fold(0.0, f32::max);
        ((strongest / sum - 0.12) / 0.2).clamp(0.0, 1.0)
    };
    let contrast = left
        .chroma
        .iter()
        .zip(right.chroma)
        .map(|(a, b)| (a / left_sum - b / right_sum).abs())
        .sum::<f32>()
        * 0.5;
    contrast * concentration(left, left_sum).min(concentration(right, right_sum))
}

fn quantile(mut data: Vec<f32>, fraction: f32) -> f32 {
    if data.is_empty() {
        return 0.0;
    }
    let index = ((data.len() - 1) as f32 * fraction) as usize;
    *data.select_nth_unstable_by(index, f32::total_cmp).1
}

fn boundaries(
    features: &[Frame],
    reference: f32,
    grid: &[GridPoint],
    hop: f64,
    drops: Vec<Boundary>,
) -> Vec<Boundary> {
    const FLANK: usize = 6;
    const PERSISTENCE_GAP: usize = 4;
    const PERSISTENCE_WINDOW: usize = 16;
    const HARMONIC_CONTEXT: usize = 32;
    let min_gap = (MIN_SECTION / hop).ceil() as usize;
    let edge = (MIN_EDGE / hop).ceil() as usize;
    if features.len() <= edge * 2 || reference < 1e-9 {
        return drops;
    }
    let novelties: Vec<_> = (edge..=features.len() - edge)
        .map(|i| {
            let left = mean(&features[i - FLANK..i]);
            let right = mean(&features[i..i + FLANK]);
            let local = novelty(left, right, reference);
            let persistent = novelty(
                typical_mean(&features[i.saturating_sub(PERSISTENCE_WINDOW)..i - PERSISTENCE_GAP]),
                typical_mean(
                    &features[i + PERSISTENCE_GAP..(i + PERSISTENCE_WINDOW).min(features.len())],
                ),
                reference,
            );
            // A loud kick or fill can dominate the window at the cut, so
            // also compare audio beyond the immediate transition.
            let texture = if persistent >= (0.53 * local).clamp(0.13, 0.38) {
                0.7 * local + 0.3 * persistent
            } else {
                0.0
            };
            // Test the chord context over several beats. Comparing two
            // nearby chords alone flags ordinary progressions as sections.
            let harmonic = harmonic_novelty(left, right, reference);
            let harmonic_context = harmonic_novelty(
                typical_mean(&features[i.saturating_sub(HARMONIC_CONTEXT)..i]),
                typical_mean(&features[i..(i + HARMONIC_CONTEXT).min(features.len())]),
                reference,
            );
            let harmonic = if harmonic_context >= 0.54 {
                (0.73 * harmonic.min(harmonic_context) + 0.27 * texture).min(0.86)
            } else {
                0.0
            };
            texture.max(harmonic)
        })
        .collect();
    let median = quantile(novelties.clone(), 0.5);
    let mad = quantile(
        novelties
            .iter()
            .map(|value| (value - median).abs())
            .collect(),
        0.5,
    );
    let threshold = (median + 4.0 * mad).max(0.25);
    let mut candidates: Vec<_> = novelties
        .iter()
        .enumerate()
        .filter_map(|(offset, &score)| {
            let index = offset + edge;
            if score < threshold
                || score
                    < novelties[offset.saturating_sub(3)..(offset + 4).min(novelties.len())]
                        .iter()
                        .copied()
                        .fold(0.0, f32::max)
            {
                return None;
            }
            let time = index as f64 * hop;
            Some((
                index,
                Boundary {
                    time,
                    acoustic: score,
                    anchor: nearby_downbeat(grid, time),
                    drop_confidence: None,
                },
            ))
        })
        .collect();
    candidates.extend(drops.into_iter().map(|boundary| {
        let index = ((boundary.time / hop).round() as usize).min(features.len() - 1);
        (index, boundary)
    }));
    candidates.sort_by(|a, b| {
        b.1.drop_confidence
            .is_some()
            .cmp(&a.1.drop_confidence.is_some())
            .then_with(|| b.1.acoustic.total_cmp(&a.1.acoustic))
            .then(a.0.cmp(&b.0))
    });
    let mut chosen = Vec::new();
    let mut occupied = vec![false; features.len()];
    for (index, boundary) in candidates {
        if occupied[index] {
            continue;
        }
        chosen.push(boundary);
        occupied[index.saturating_sub(min_gap - 1)..(index + min_gap).min(features.len())]
            .fill(true);
    }
    chosen.sort_by(|a, b| a.time.total_cmp(&b.time));
    chosen
}

#[derive(Clone, Copy)]
struct DropFrame {
    bass: f32,
    full: f32,
}

fn drop_envelopes(samples: &[f32], rate: f64, step: usize) -> Vec<DropFrame> {
    let coefficient = |hz: f64| (1.0 - (-std::f64::consts::TAU * hz / rate).exp()) as f32;
    let low_pass = coefficient(95.0);
    let dc_pass = coefficient(22.0);
    let (mut low, mut band, mut dc) = (0.0, 0.0, 0.0);
    samples
        .chunks(step)
        .map(|chunk| {
            let (mut bass, mut full) = (0.0, 0.0);
            for &sample in chunk {
                low += low_pass * (sample - low);
                band += low_pass * (low - band);
                dc += dc_pass * (band - dc);
                bass += (band - dc).powi(2);
                full += sample * sample;
            }
            DropFrame {
                bass: bass / chunk.len() as f32,
                full: full / chunk.len() as f32,
            }
        })
        .collect()
}

fn drop_boundaries(
    samples: &[f32],
    rate: f64,
    grid: &[GridPoint],
    reference: f32,
) -> Vec<Boundary> {
    const MIN_BASS_SHARE: f32 = 0.095;
    let step = (rate * 0.025).round().max(1.0) as usize;
    let seconds = step as f64 / rate;
    let frames_in = |duration: f64| (duration / seconds).round() as usize;
    let short = frames_in(0.10).max(1);
    let envelopes = drop_envelopes(samples, rate, step);
    let typical_bass = quantile(envelopes.iter().map(|frame| frame.bass).collect(), 0.85);
    let floor = (typical_bass * 0.4).max(reference * 0.035).max(1e-9);

    // Keep the first edge of each kick-sized rise. Using absolute band energy
    // as well as a local rise rejects leakage from high-pitched transients.
    let mut pulses = Vec::new();
    for (index, frame) in envelopes.iter().enumerate().skip(short) {
        let trailing = &envelopes[index - short..index];
        let before = trailing.iter().map(|frame| frame.bass).sum::<f32>() / short as f32;
        if frame.bass >= floor.max(frame.full * MIN_BASS_SHARE)
            && frame.bass >= 2.4 * before.max(floor * 0.16)
            && pulses
                .last()
                .is_none_or(|&previous| index - previous >= short)
        {
            pulses.push(index);
        }
    }

    let mut sums = vec![0.0_f64];
    for frame in &envelopes {
        sums.push(sums.last().unwrap() + f64::from(frame.bass));
    }
    let average_bass =
        |start: usize, end: usize| ((sums[end] - sums[start]) / (end - start) as f64) as f32;
    let mut result = Vec::new();
    for (pulse_index, &index) in pulses.iter().enumerate() {
        let time = index as f64 * seconds;
        if time < MIN_EDGE {
            continue;
        }
        let period = grid
            .partition_point(|point| point.time <= time)
            .checked_sub(1)
            .map_or(0.5, |grid_index| grid[grid_index].period);
        let half = frames_in((3.5 * period).clamp(1.4, 2.1));
        if index + 2 * half > envelopes.len() {
            break;
        }
        let previous = index.saturating_sub(2 * half);
        let left = pulses.partition_point(|&pulse| pulse < previous);
        let middle = pulses.partition_point(|&pulse| pulse < index + half);
        let right = pulses.partition_point(|&pulse| pulse < index + 2 * half);
        let persistent_pulses = (middle - pulse_index).min(right - middle) as f32;
        let prior_pulses = (pulse_index - left) as f32 * half as f32 / (index - previous) as f32;
        if persistent_pulses < 1.0 {
            continue;
        }

        let prior_bass = average_bass(previous, index).max(floor * 0.12);
        let continuing_bass =
            average_bass(index, index + half).min(average_bass(index + half, index + 2 * half));
        let rise = continuing_bass / prior_bass;
        let immediate_change = average_bass(index, index + short)
            / average_bass(index - short, index).max(floor * 0.12);
        if rise < 1.85 || immediate_change < 2.0 {
            continue;
        }
        let rhythmic_entry =
            persistent_pulses >= 2.0 && persistent_pulses >= 1.65 * prior_pulses + 0.75;
        // A compressed or sustained sub can mask individual kick attacks.
        // Still require a subsequent pulse and a real new bass register in
        // both windows rather than promoting one loud transient or a fill.
        let occupied = |window: &[DropFrame]| {
            let present = window
                .iter()
                .filter(|frame| {
                    frame.bass >= 2.0 * prior_bass && frame.bass >= MIN_BASS_SHARE * frame.full
                })
                .count();
            5 * present >= 2 * window.len()
        };
        let bass_entry = prior_pulses < 0.75
            && rise >= 2.1
            && immediate_change >= 3.2
            && occupied(&envelopes[index..index + half])
            && occupied(&envelopes[index + half..index + 2 * half]);
        if !rhythmic_entry && !bass_entry {
            continue;
        }
        // A drop follows audible music. Include the whole preceding context
        // so an intentional pause before the attack is not treated as silence
        // at the start of the file.
        let lead_in = &envelopes[previous..index];
        let audible = lead_in
            .iter()
            .filter(|frame| frame.full >= 0.035 * reference.max(1e-9))
            .count();
        if 5 * audible < 2 * lead_in.len() {
            continue;
        }
        // The detectable energy peak can lag the beginning of the bass
        // attack. Refine within 50 ms without chasing a lead-in drum hit.
        let onset_floor = (0.25 * average_bass(index, index + short)).max(1.15 * prior_bass);
        let mut onset = index;
        while onset > index.saturating_sub(frames_in(0.05)) {
            let prior = envelopes[onset - 1];
            if prior.bass < onset_floor || prior.bass < MIN_BASS_SHARE * prior.full {
                break;
            }
            onset -= 1;
        }
        let time = onset as f64 * seconds;
        let strength = ((rise - 1.85) / 5.0).clamp(0.0, 1.0);
        result.push(Boundary {
            time,
            acoustic: 0.72 + 0.13 * strength,
            anchor: nearby_downbeat(grid, time),
            drop_confidence: Some(0.73 + 0.13 * strength),
        });
    }
    result
}

#[derive(Clone, Copy)]
struct Segment {
    start: Boundary,
    end: f64,
    mean: Frame,
    ramp: f32,
}

fn segment_features(features: &[Frame], starts: &[Boundary], end: f64, hop: f64) -> Vec<Segment> {
    starts
        .iter()
        .enumerate()
        .map(|(index, &start)| {
            let end = starts
                .get(index + 1)
                .map_or(end, |following| following.time);
            let from = ((start.time / hop).round() as usize).min(features.len());
            let to = ((end / hop).round() as usize).clamp(from, features.len());
            let chunk = &features[from..to];
            let third = chunk.len() / 3;
            let ramp = if third == 0 {
                0.0
            } else {
                db(mean(&chunk[chunk.len() - third..]).power) - db(mean(&chunk[..third]).power)
            };
            Segment {
                start,
                end,
                mean: mean(chunk),
                ramp,
            }
        })
        .collect()
}

fn guess(sections: &[Segment], index: usize, reference: f32) -> (&'static str, f32) {
    let current = sections[index];
    let level = db(current.mean.power);
    if sections.len() == 1 || level < -65.0 {
        return ("unknown", 0.0);
    }
    let previous = index.checked_sub(1).map(|i| sections[i]);
    let next = sections.get(index + 1);
    if let Some(confidence) = current.start.drop_confidence {
        return ("drop", confidence);
    }
    if previous.is_none() && next.is_some_and(|section| section.start.drop_confidence.is_some()) {
        return ("intro", 0.66);
    }
    let prev_db = previous.map_or(level, |section| db(section.mean.power));
    let next_db = next.map_or(level, |section| db(section.mean.power));
    let ref_db = db(reference);
    let bass = db(current.mean.bands[0]);
    let old_bass = previous.map_or(bass, |section| db(section.mean.bands[0]));
    let next_bass = next.map_or(bass, |section| db(section.mean.bands[0]));
    // Repeated loud sections increase confidence in a musically meaningful
    // change, but repetition alone cannot tell a verse from a chorus.
    let repeat = sections.iter().enumerate().any(|(i, other)| {
        i.abs_diff(index) >= 2
            && (db(other.mean.power) - level).abs() < 3.5
            && texture_difference(current.mean, other.mean, reference) < 0.16
    });
    let bump = if repeat { 0.06 } else { 0.0 };
    if previous.is_none() && next_db - level >= 4.5 {
        ("intro", 0.57)
    } else if next.is_none() && prev_db - level >= 5.0 {
        ("outro", 0.58)
    } else if current.ramp >= 6.0 && next_db - level >= 2.5 {
        ("build", 0.56)
    } else if previous.is_some()
        && level - prev_db >= 4.0
        && bass - old_bass >= 5.0
        && level >= ref_db - 5.0
    {
        ("drop", 0.63 + bump)
    } else if previous.is_some()
        && next.is_some()
        && prev_db - level >= 4.0
        && next_db - level >= 4.0
        && old_bass - bass >= 4.0
        && next_bass - bass >= 4.0
    {
        ("breakdown", 0.62 + bump)
    } else {
        ("unknown", 0.0)
    }
}

#[derive(Clone, Copy)]
struct Phrase {
    start: f64,
    end: f64,
    confidence: f32,
}

/// Look for recurring accents in the same position of a four- or eight-bar
/// cycle, then fill gaps with strongly supported pairs of measured changes.
fn metric_phrases(
    features: &[Frame],
    boundaries: &[Boundary],
    reference: f32,
    grid: &[GridPoint],
    hop: f64,
    analyzed: f64,
) -> Vec<Phrase> {
    const FLANK: usize = 6;
    let mut result = Vec::new();
    if reference < 1e-9 || features.len() < 2 * FLANK {
        return result;
    }
    for (segment, point) in grid.iter().enumerate() {
        let Some(mut t) = first_downbeat(point) else {
            continue;
        };
        let end = grid
            .get(segment + 1)
            .map_or(analyzed, |next| next.time.min(analyzed));
        let mut bars = Vec::new();
        // Ignore uncatalogued phase before the first explicit grid marker.
        while t < end {
            let frame = (t / hop).round() as usize;
            let score = if frame > FLANK && frame + FLANK + 1 < features.len() {
                (frame - 1..=frame + 1)
                    .filter(|i| (*i as f64 * hop - t).abs() <= 0.16)
                    .map(|index| {
                        novelty(
                            mean(&features[index - FLANK..index]),
                            mean(&features[index..index + FLANK]),
                            reference,
                        )
                    })
                    .fold(0.0, f32::max)
            } else {
                0.0
            };
            // Evidence is sampled near the downbeat. The metrical layer
            // keeps the grid time while the section layer keeps the acoustic time.
            bars.push((t, score));
            t += point.period * 4.0;
        }
        let baseline = quantile(bars.iter().map(|(_, score)| *score).collect(), 0.5);
        let threshold = (baseline + 0.11).max(0.20);
        let mut best: Option<(f32, usize, usize)> = None;
        for len in [4usize, 8] {
            for phase in 0..len {
                let votes: Vec<_> = bars
                    .iter()
                    .skip(phase)
                    .step_by(len)
                    .map(|(_, score)| *score)
                    .collect();
                let support = votes.iter().filter(|&&score| score >= threshold).count();
                if support < 3 || 4 * support < 3 * votes.len() || votes.is_empty() {
                    continue;
                }
                let score = votes.iter().sum::<f32>() / votes.len() as f32;
                // Identical evidence favors the shorter and more useful cycle.
                if best.is_none_or(|(old, _, _)| score > old + 0.015) {
                    best = Some((score, len, phase));
                }
            }
        }
        if let Some((score, len, phase)) = best {
            for left in (phase..bars.len().saturating_sub(len)).step_by(len) {
                let (start, a) = bars[left];
                let (end, b) = bars[left + len];
                if a >= threshold && b >= threshold {
                    result.push(Phrase {
                        start,
                        end,
                        confidence: (0.44 + 0.28 * score + 0.14 * a.min(b)).min(0.82),
                    });
                }
            }
        }
    }
    for pair in boundaries.windows(2) {
        let [left, right] = [pair[0], pair[1]];
        let evidence = left.acoustic.min(right.acoustic);
        if evidence < 0.42 {
            continue;
        }
        let segment = grid.partition_point(|entry| entry.time <= left.time + 0.16);
        let Some(point) = segment.checked_sub(1).and_then(|index| grid.get(index)) else {
            continue;
        };
        let aligned = left.anchor.zip(right.anchor);
        let (start, end, phase_bonus) = if let Some((start, end)) = aligned {
            (start, end, 0.07)
        } else {
            // Tempo can support group length without corroborating phase.
            // Keep measured times for consistent off-grid intervals.
            (left.time, right.time, 0.0)
        };
        let next_grid = grid.get(segment).map_or(analyzed, |next| next.time);
        let bar = point.period * 4.0;
        if end > analyzed
            || end >= next_grid
            || ![4.0, 8.0]
                .iter()
                .any(|length| ((end - start) - length * bar).abs() <= 0.18)
            || result
                .iter()
                .any(|phrase| start < phrase.end && end > phrase.start)
        {
            continue;
        }
        result.push(Phrase {
            start,
            end,
            confidence: (0.44 + 0.29 * evidence + phase_bonus).min(0.82),
        });
    }
    result.sort_by(|a, b| a.start.total_cmp(&b.start));
    result
}

fn detect(samples: &[f32], rate: f64, duration: f64, track: &Value) -> Value {
    let hop = (rate * HOP).round().max(1.0) / rate;
    let features = frames(samples, rate);
    let analyzed = (samples.len() as f64 / rate).min(duration);
    let analyzed = if duration - analyzed < hop {
        duration
    } else {
        analyzed
    };
    let reference = quantile(features.iter().map(|frame| frame.power).collect(), 0.8);
    let grid = grid_points(track);
    let mut starts = vec![Boundary {
        time: 0.0,
        acoustic: 0.0,
        anchor: None,
        drop_confidence: None,
    }];
    let drops = drop_boundaries(samples, rate, &grid, reference);
    starts.extend(boundaries(&features, reference, &grid, hop, drops));
    starts.retain(|start| start.time < analyzed);
    let segments = segment_features(&features, &starts, analyzed, hop);
    let mut sections: Vec<_> = segments
        .iter()
        .enumerate()
        .map(|(index, segment)| {
            let (label, semantic) = guess(&segments, index, reference);
            let mut section = json!({
                "start": segment.start.time, "end": segment.end, "label": label,
                "confidence": semantic, "boundaryConfidence": segment.start.acoustic,
            });
            if let Some(beat) = segment
                .start
                .anchor
                .filter(|beat| *beat >= segment.start.time && *beat + 0.25 < segment.end)
                .filter(|_| label == "drop" && segment.start.acoustic >= 0.42)
            {
                section["mixAnchor"] = json!(beat);
            }
            section
        })
        .collect();
    if duration - analyzed > 0.001 {
        sections
            .push(json!({"start": analyzed,"end": duration,"label": "unknown","confidence": 0.0}));
    }
    // A mono mix lets us find timbral changes, not attribute them to speech.
    // Instrumental and vocal-like spectra overlap heavily, so this detector
    // never emits unverified vocals. An independent evidence source can do so.
    let phrases: Vec<_> = metric_phrases(&features, &starts, reference, &grid, hop, analyzed)
        .into_iter()
        .map(|phrase| json!({"start":phrase.start,"end":phrase.end,"confidence":phrase.confidence}))
        .collect();
    json!({"duration": duration,"sections": sections,"phrases": phrases,"vocalEvents": [],"algorithm": ALGORITHM})
}

pub(crate) fn analyze(path: &Path, track: &Value) -> Result<Value> {
    let audio = decode(path, DecodePurpose::Phrase)?;
    Ok(detect(&audio.samples, audio.rate, audio.duration, track))
}

const VOCAL_ALIGNMENT_TOLERANCE: f64 = 0.125;
const MAX_VOCAL_SECONDS: f64 = 15.0 * 60.0;

/// Runs a simple activity detector on an explicitly selected, isolated vocal
/// stem. Duration is a compatibility check, not proof it is the right stem
/// or that it starts at the same position; the user supplies that alignment.
/// This deliberately never runs on the full mix or guesses voice identity.
pub(crate) fn vocal_events(path: &Path, expected_duration: f64) -> Result<Vec<Value>> {
    ensure!(
        expected_duration.is_finite()
            && expected_duration > 0.0
            && expected_duration <= MAX_VOCAL_SECONDS,
        "Vocal timing requires a matching track of at most 15 minutes."
    );
    let audio = decode(path, DecodePurpose::Phrase)?;
    ensure!(
        (audio.duration - expected_duration).abs() <= VOCAL_ALIGNMENT_TOLERANCE,
        "Vocal stem length ({:.3} s) does not match the track ({expected_duration:.3} s). Export the full-length stem without trimming or padding.",
        audio.duration
    );
    Ok(vocal_activity(
        &audio.samples,
        audio.rate,
        expected_duration,
    ))
}

fn vocal_activity(samples: &[f32], rate: f64, expected_duration: f64) -> Vec<Value> {
    let frame_samples = (rate * 0.025).round().max(1.0) as usize;
    let frame_seconds = frame_samples as f64 / rate;
    let levels: Vec<_> = samples
        .chunks(frame_samples)
        .map(|chunk| {
            db(chunk.iter().map(|sample| sample * sample).sum::<f32>() / chunk.len() as f32)
        })
        .collect();
    if levels.is_empty() {
        return Vec::new();
    }
    let noise = quantile(levels.clone(), 0.20);
    let lively = quantile(levels.clone(), 0.98);
    // The absolute floor rejects silence and very low bleed. If there's no
    // level separation we cannot responsibly identify any changes.
    if lively < -55.0 || lively - noise < 10.0 {
        return Vec::new();
    }
    let on = (noise + 9.0).max(lively - 28.0).max(-55.0);
    let off = on - 5.0;
    let max_gap = (0.18 / frame_seconds).round() as usize;
    let min_run = (0.23 / frame_seconds).ceil() as usize;
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut active = None;
    for (index, &level) in levels.iter().enumerate() {
        if let Some(start) = active {
            if level < off {
                runs.push((start, index));
                active = None;
            }
        } else if level >= on {
            active = Some(index);
        }
    }
    if let Some(start) = active {
        runs.push((start, levels.len()));
    }
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in runs {
        if let Some(last) = merged.last_mut().filter(|last| start - last.1 <= max_gap) {
            last.1 = end;
        } else {
            merged.push((start, end));
        }
    }
    let duration = (samples.len() as f64 / rate).min(expected_duration);
    merged
        .into_iter()
        .flat_map(|(start, end)| {
            let sustained = levels[start..end]
                .iter()
                .filter(|&&level| level >= off)
                .count();
            let from = (start as f64 * frame_seconds).min(duration);
            let to = (end as f64 * frame_seconds).min(duration);
            if sustained < min_run || to - from < 0.20 {
                return Vec::new();
            }
            let median = quantile(levels[start..end].to_vec(), 0.5);
            let confidence = (0.50 + (median - on).max(0.0) / 55.0).min(0.90);
            vec![
                json!({"time":from,"kind":"start","confidence":confidence}),
                json!({"time":to,"kind":"end","confidence":confidence}),
            ]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{f64::consts::TAU, fs};

    fn signal(seconds: usize, profile: impl Fn(f64) -> (f64, f64)) -> Vec<f32> {
        (0..seconds * 8_000)
            .map(|i| {
                let time = i as f64 / 8_000.0;
                let (level, frequency) = profile(time);
                (level * (time * TAU * frequency).sin()) as f32
            })
            .collect()
    }

    fn chord_groove(seconds: usize, chord: impl Fn(f64) -> [f64; 3]) -> Vec<f32> {
        (0..seconds * 8_000)
            .map(|index| {
                let time = index as f64 / 8_000.0;
                let beat = time % 0.5;
                let kick = 0.22 * (-23.0 * beat).exp() * (TAU * beat * 72.0).sin();
                let harmony = chord(time)
                    .into_iter()
                    .map(|hz| (TAU * time * hz).sin())
                    .sum::<f64>();
                (kick + 0.12 * harmony) as f32
            })
            .collect()
    }

    fn drum_entry(seconds: usize, active: std::ops::Range<f64>) -> Vec<f32> {
        (0..seconds * 8_000)
            .map(|index| {
                let time = index as f64 / 8_000.0;
                let harmony = [261.63, 329.63, 391.995]
                    .into_iter()
                    .map(|hz| (TAU * time * hz).sin())
                    .sum::<f64>();
                let active_drums = active.contains(&time);
                let beat = if active_drums {
                    time - active.start
                } else {
                    time
                } % 0.455;
                let kick_frequency_sweep =
                    TAU * (52.0 * beat + 0.52 * (1.0 - (-40.0 * beat).exp()));
                let kick = if active_drums { 0.38 } else { 0.035 }
                    * (-19.0 * beat).exp()
                    * kick_frequency_sweep.sin();
                let sub = if active_drums {
                    0.10 * (TAU * time * 65.41).sin()
                } else {
                    0.0
                };
                (0.25 * harmony + kick + sub) as f32
            })
            .collect()
    }

    fn result_rows<'a>(result: &'a Value, key: &str) -> &'a [Value] {
        result[key].as_array().unwrap()
    }

    fn write_wave(path: &Path, samples: &[f32]) -> Result<()> {
        let data_len = (samples.len() * 2) as u32;
        let mut data = b"RIFF".to_vec();
        data.extend((data_len + 36).to_le_bytes());
        data.extend(b"WAVEfmt ");
        data.extend(16u32.to_le_bytes());
        data.extend([1, 0, 1, 0]);
        data.extend(8_000u32.to_le_bytes());
        data.extend(16_000u32.to_le_bytes());
        data.extend([2, 0, 16, 0]);
        data.extend(b"data");
        data.extend(data_len.to_le_bytes());
        for sample in samples {
            data.extend(((sample * f32::from(i16::MAX)).round() as i16).to_le_bytes());
        }
        fs::write(path, data)?;
        Ok(())
    }

    #[test]
    fn decoder_keeps_an_off_grid_change_and_does_not_infer_vocals() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("off-grid.wav");
        let samples = signal(16, |t| {
            if t < 7.23 {
                (0.10, 680.0)
            } else {
                (0.55, 85.0)
            }
        });
        write_wave(&path, &samples)?;
        let result = analyze(&path, &json!({"grid":[{"time":0,"bpm":120,"beat":1}]}))?;
        let sections = result_rows(&result, "sections");
        assert_eq!(sections.len(), 2, "{result}");
        assert_eq!(sections[0]["label"], "intro");
        assert_eq!(sections[1]["label"], "drop");
        assert!(
            (sections[1]["start"].as_f64().unwrap() - 7.23).abs() <= 0.2,
            "{result}"
        );
        assert!(
            (sections[1]["start"].as_f64().unwrap() - 7.5).abs() >= 0.18,
            "{result}"
        );
        assert_eq!(sections[0]["end"], sections[1]["start"]);
        assert_eq!(sections[1]["end"], 16.0);
        assert!(result_rows(&result, "vocalEvents").is_empty());
        assert!(result_rows(&result, "phrases").is_empty());
        Ok(())
    }

    #[test]
    fn supported_downbeat_is_a_separate_mix_anchor() {
        let samples = signal(18, |t| if t < 8.0 { (0.10, 680.0) } else { (0.55, 85.0) });
        let result = detect(
            &samples,
            8_000.0,
            18.0,
            &json!({"grid":[{"time":0,"bpm":120,"beat":1}]}),
        );
        assert_eq!(result["sections"][1]["mixAnchor"], 8.0, "{result}");
    }

    #[test]
    fn sustained_kick_and_sub_entry_splits_a_same_key_intro_at_an_observed_time() {
        let entry = 7.23;
        let samples = drum_entry(20, entry..20.0);
        let average = |range: std::ops::Range<usize>| {
            samples[range.clone()]
                .iter()
                .map(|sample| sample * sample)
                .sum::<f32>()
                / range.len() as f32
        };
        assert!((db(average(8_000..48_000)) - db(average(64_000..104_000))).abs() < 0.5);
        let result = detect(
            &samples,
            8_000.0,
            20.0,
            &json!({"grid":[{"time":0,"bpm":120,"beat":1}]}),
        );
        let sections = result_rows(&result, "sections");
        assert_eq!(sections.len(), 2, "{result}");
        assert_eq!(sections[0]["label"], "intro");
        assert_eq!(sections[1]["label"], "drop");
        let start = sections[1]["start"].as_f64().unwrap();
        assert!((start - entry).abs() <= 0.075, "{result}");
        assert_eq!(sections[0]["end"], sections[1]["start"]);
        assert!(sections[1]["mixAnchor"].is_null(), "{result}");
    }

    #[test]
    fn a_short_low_end_fill_does_not_count_as_a_sustained_drop() {
        let samples = drum_entry(20, 7.23..8.4);
        let result = detect(&samples, 8_000.0, 20.0, &json!({}));
        let sections = result_rows(&result, "sections");
        assert!(
            sections.iter().all(|section| section["label"] != "drop"),
            "{result}"
        );
    }

    #[test]
    fn a_sustained_sub_drop_needs_only_one_clear_attack_in_each_window() {
        let entry = 6.43;
        let samples: Vec<_> = (0..20 * 8_000)
            .map(|index| {
                let time = index as f64 / 8_000.0;
                let harmony = [261.63, 329.63, 391.995]
                    .into_iter()
                    .map(|hz| (TAU * time * hz).sin())
                    .sum::<f64>();
                let sub = if time >= entry && (time - entry) % 1.82 < 1.65 {
                    0.29 * (TAU * time * 65.41).sin()
                } else {
                    0.0
                };
                let chord_level = if time < entry {
                    0.26
                } else if time < entry + 1.75 {
                    0.20
                } else {
                    // This broader layer masks some bass attacks in a mix
                    // even though the sub remains present.
                    0.28
                };
                (chord_level * harmony + sub) as f32
            })
            .collect();
        let result = detect(&samples, 8_000.0, 20.0, &json!({}));
        let sections = result_rows(&result, "sections");
        assert_eq!(sections.len(), 2, "{result}");
        assert_eq!(sections[1]["label"], "drop", "{result}");
        assert!(
            (sections[1]["start"].as_f64().unwrap() - entry).abs() <= 0.075,
            "{result}"
        );
    }

    #[test]
    fn detects_a_short_intro_with_the_same_level_and_beat_as_the_next_section() {
        let samples = chord_groove(16, |t| {
            if t < 2.625 {
                [261.63, 329.63, 391.995]
            } else {
                [207.65, 246.94, 311.13]
            }
        });
        let result = detect(&samples, 8_000.0, 16.0, &json!({}));
        let sections = result_rows(&result, "sections");
        assert_eq!(sections.len(), 2, "{result}");
        assert!(
            (sections[1]["start"].as_f64().unwrap() - 2.625).abs() <= 0.25,
            "{result}"
        );
        assert!(
            sections[1]["boundaryConfidence"].as_f64().unwrap() >= 0.48,
            "{result}"
        );
        assert_eq!(sections[1]["label"], "unknown");
    }

    #[test]
    fn ignores_a_single_beat_fill_and_an_ordinary_repeating_chord_progression() {
        let fill = signal(18, |t| {
            if (8.0..8.5).contains(&t) {
                (0.8, 820.0)
            } else {
                (0.32, 215.0)
            }
        });
        let progression = chord_groove(24, |t| {
            if t % 4.0 < 2.0 {
                [261.63, 329.63, 391.995]
            } else {
                [207.65, 246.94, 311.13]
            }
        });
        for samples in [fill, progression] {
            let duration = samples.len() as f64 / 8_000.0;
            let result = detect(
                &samples,
                8_000.0,
                duration,
                &json!({"grid":[{"time":0,"bpm":120,"beat":1}]}),
            );
            assert_eq!(result_rows(&result, "sections").len(), 1, "{result}");
            assert!(result_rows(&result, "phrases").is_empty(), "{result}");
        }
    }

    #[test]
    fn two_strong_off_grid_changes_can_form_a_phrase_at_measured_times() {
        let samples = chord_groove(26, |t| {
            if (8.25..16.25).contains(&t) {
                [207.65, 246.94, 311.13]
            } else {
                [261.63, 329.63, 391.995]
            }
        });
        for marker in [
            json!({"time":0,"bpm":120,"beat":1,"phaseSource":"estimated"}),
            json!({"time":0,"bpm":120,"beat":1}),
        ] {
            let result = detect(&samples, 8_000.0, 26.0, &json!({"grid":[marker]}));
            let sections = result_rows(&result, "sections");
            let phrases = result_rows(&result, "phrases");
            assert_eq!(sections.len(), 3, "{result}");
            assert_eq!(phrases.len(), 1, "{result}");
            assert_eq!(phrases[0]["start"], sections[1]["start"]);
            assert_eq!(phrases[0]["end"], sections[2]["start"]);
            assert!(
                (phrases[0]["start"].as_f64().unwrap() - 8.25).abs() <= 0.15,
                "{result}"
            );
            assert!(
                (phrases[0]["end"].as_f64().unwrap() - 16.25).abs() <= 0.15,
                "{result}"
            );
            assert!(
                sections
                    .iter()
                    .all(|section| section["mixAnchor"].is_null())
            );
        }
    }

    #[test]
    fn estimated_or_ordinary_beat_phase_does_not_create_mix_anchor() {
        let samples = signal(18, |t| if t < 8.0 { (0.10, 680.0) } else { (0.55, 85.0) });
        for marker in [
            json!({"time":0,"bpm":120,"beat":2}),
            json!({"time":0,"bpm":120,"beat":1,"phaseSource":"estimated"}),
            json!({"time":0,"bpm":120}),
        ] {
            let result = detect(&samples, 8_000.0, 18.0, &json!({"grid":[marker]}));
            let section = &result["sections"][1];
            assert_eq!(section["label"], "drop", "{result}");
            assert!(
                section["boundaryConfidence"].as_f64().unwrap() > 0.42,
                "{result}"
            );
            assert!(section["mixAnchor"].is_null(), "{result}");
            assert!(result_rows(&result, "phrases").is_empty(), "{result}");
        }
    }

    #[test]
    fn grid_alone_does_not_generate_sections_phrases_or_mix_cues() {
        let samples = signal(48, |_| (0.32, 215.0));
        let result = detect(
            &samples,
            8_000.0,
            48.0,
            &json!({"grid":[{"time":0,"bpm":120,"beat":1}]}),
        );
        assert_eq!(result_rows(&result, "sections").len(), 1);
        assert_eq!(result["sections"][0]["label"], "unknown");
        assert!(result["sections"][0]["mixAnchor"].is_null());
        assert!(result_rows(&result, "phrases").is_empty());
        assert!(result_rows(&result, "vocalEvents").is_empty());
    }

    #[test]
    fn recurring_acoustic_accents_support_a_metric_phrase_layer() {
        let samples = signal(40, |t| {
            if (t / 8.0).floor() as usize % 2 == 0 {
                (0.25, 830.0)
            } else {
                (0.45, 80.0)
            }
        });
        let result = detect(
            &samples,
            8_000.0,
            40.0,
            &json!({"grid":[{"time":0.04,"bpm":120,"beat":1}, {"time":1e20,"bpm":120,"beat":1}]}),
        );
        let phrases = result_rows(&result, "phrases");
        assert!(phrases.len() >= 2, "{result}");
        assert!(phrases[0]["start"].as_f64().unwrap() > 0.0);
        for phrase in phrases {
            let start = phrase["start"].as_f64().unwrap();
            let end = phrase["end"].as_f64().unwrap();
            let grid_position = (start - 0.04) / 2.0;
            assert!(
                (grid_position - grid_position.round()).abs() < 1e-8,
                "{result}"
            );
            assert!((end - start - 8.0).abs() < 1e-8, "{result}");
            assert!(end < 40.0, "{result}");
        }
    }

    #[test]
    fn vocal_stem_activity_merges_short_gap_and_keeps_real_timing() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("isolated-vocals.wav");
        // Quiet adapter bleed, a very short click, two syllables split by a
        // breath, and an independent sustained phrase later in the track.
        let samples = signal(8, |time| {
            let active = (0.37..0.42).contains(&time)
                || (1.37..2.2).contains(&time)
                || (2.31..3.49).contains(&time)
                || (5.07..6.3).contains(&time);
            if active {
                (0.24, 305.0)
            } else {
                (0.0007, 620.0)
            }
        });
        write_wave(&path, &samples)?;
        let events = vocal_events(&path, 8.0)?;
        assert_eq!(events.len(), 4, "{events:?}");
        for (index, expected) in [(0, 1.37), (1, 3.49), (2, 5.07), (3, 6.3)] {
            let time = events[index]["time"].as_f64().unwrap();
            assert!((time - expected).abs() <= 0.05, "{events:?}");
            assert_eq!(
                events[index]["kind"],
                if index % 2 == 0 { "start" } else { "end" }
            );
        }
        assert!(vocal_events(&path, 8.25).is_err());
        Ok(())
    }

    #[test]
    fn silent_or_stationary_stems_do_not_produce_events() {
        for level in [0.0, 0.01, 0.4] {
            let samples = signal(4, |_| (level, 312.0));
            assert!(vocal_activity(&samples, 8_000.0, 4.0).is_empty());
        }
    }
}
