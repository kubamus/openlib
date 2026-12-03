use std::path::Path;

use anyhow::{Result, ensure};
use rustfft::{FftPlanner, num_complex::Complex32};
use serde_json::{Value, json};

use super::{DecodePurpose, decode, number};

const FFT: usize = 1024;
const HOP: f64 = 0.125;
const MIN_SECTION: f64 = 3.75;
const BANDS: usize = 5;
pub(crate) const ALGORITHM: &str = "openlib-hybrid-dsp-v1";

#[derive(Clone, Copy, Default)]
struct Frame {
    power: f32,
    bands: [f32; BANDS],
}

#[derive(Clone, Copy)]
struct Boundary {
    time: f64,
    acoustic: f32,
    anchor: Option<f64>,
}

#[derive(Clone, Copy)]
struct GridPoint {
    time: f64,
    period: f64,
    numbered: bool,
    beat: f64,
}

fn grid_points(track: &Value) -> Vec<GridPoint> {
    let mut grid: Vec<_> = track["grid"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let time = number(&row["time"])?;
            let bpm = number(&row["bpm"])?;
            if !(35.0..=300.0).contains(&bpm) || time < 0.0 {
                return None;
            }
            let beat = number(&row["beat"]).filter(|n| *n >= 1.0 && n.fract() == 0.0);
            Some(GridPoint {
                time,
                period: 60.0 / bpm,
                numbered: beat.is_some(),
                beat: beat.unwrap_or(1.0),
            })
        })
        .collect();
    grid.sort_by(|a, b| a.time.total_cmp(&b.time));
    grid.dedup_by(|a, b| a.time == b.time);
    grid
}

fn nearby_beat(grid: &[GridPoint], time: f64) -> Option<(f64, bool)> {
    let index = grid.partition_point(|entry| entry.time <= time);
    let point = grid.get(index.saturating_sub(1))?;
    let offset = ((time - point.time) / point.period).round();
    let mut candidate = point.time + offset * point.period;
    let mut downbeat = point.numbered && (point.beat + offset - 1.0).rem_euclid(4.0) < 0.01;
    if let Some(next) = grid
        .get(index)
        .filter(|next| next.time >= time && next.time < candidate + point.period)
    {
        if (next.time - time).abs() < (candidate - time).abs() {
            candidate = next.time;
            downbeat = next.numbered && (next.beat - 1.0).rem_euclid(4.0) < 0.01;
        }
    }
    ((candidate - time).abs() <= 0.16 && candidate > 0.0).then_some((candidate, downbeat))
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
            let fft_start = (start + samples.len() / 2).saturating_sub(FFT / 2);
            let mut frame = Frame::default();
            for (index, item) in spectrum.iter_mut().enumerate() {
                let sample = audio.get(fft_start + index).copied().unwrap_or(0.0);
                frame.power += sample * sample;
                *item = Complex32::new(sample * hann[index], 0.0);
            }
            frame.power /= FFT as f32;
            fft.process_with_scratch(&mut spectrum, &mut scratch);
            for (&part, bin) in bins.iter().zip(&spectrum[1..FFT / 2]) {
                frame.bands[part] += bin.norm_sqr() / (FFT * FFT) as f32;
            }
            frame
        })
        .collect()
}

fn mean(frames: &[Frame]) -> Frame {
    if frames.is_empty() {
        return Frame::default();
    }
    let mut result = Frame::default();
    for frame in frames {
        result.power += frame.power;
        for (sum, &band) in result.bands.iter_mut().zip(&frame.bands) {
            *sum += band;
        }
    }
    result.power /= frames.len() as f32;
    for band in &mut result.bands {
        *band /= frames.len() as f32;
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

fn quantile(mut data: Vec<f32>, fraction: f32) -> f32 {
    if data.is_empty() {
        return 0.0;
    }
    let index = ((data.len() - 1) as f32 * fraction) as usize;
    *data.select_nth_unstable_by(index, f32::total_cmp).1
}

fn boundaries(features: &[Frame], reference: f32, grid: &[GridPoint], hop: f64) -> Vec<Boundary> {
    const FLANK: usize = 8;
    let min_gap = (MIN_SECTION / hop).ceil() as usize;
    if features.len() < min_gap * 2 || reference < 1e-9 {
        return Vec::new();
    }
    let novelties: Vec<_> = (FLANK..features.len() - FLANK)
        .map(|i| {
            novelty(
                mean(&features[i - FLANK..i]),
                mean(&features[i..i + FLANK]),
                reference,
            )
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
            let index = offset + FLANK;
            if score < threshold
                || index < min_gap
                || index > features.len() - min_gap
                || score
                    < novelties[offset.saturating_sub(3)..(offset + 4).min(novelties.len())]
                        .iter()
                        .copied()
                        .fold(0.0, f32::max)
            {
                return None;
            }
            let time = index as f64 * hop;
            let grid_match = nearby_beat(grid, time);
            // Grid evidence breaks close ties only. Never invent a boundary at
            // a bar or replace the actual acoustic change time with the grid.
            let adjusted = score
                + if grid_match.is_some_and(|(_, down)| down) {
                    0.025
                } else {
                    0.0
                };
            Some((
                index,
                adjusted,
                Boundary {
                    time,
                    acoustic: score,
                    anchor: grid_match.map(|(beat, _)| beat),
                },
            ))
        })
        .collect();
    candidates.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut chosen = Vec::new();
    let mut occupied = vec![false; features.len()];
    for (index, _, boundary) in candidates {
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

/// Independent metrical evidence: look for recurring acoustic accents in
/// the same position of a four- or eight-bar cycle. A reliable grid is a
/// prerequisite, not enough to create phrase intervals on its own.
fn metric_phrases(features: &[Frame], reference: f32, grid: &[GridPoint], hop: f64) -> Vec<Value> {
    const FLANK: usize = 6;
    let mut result = Vec::new();
    if reference < 1e-9 || features.len() < 2 * FLANK {
        return result;
    }
    for (segment, point) in grid.iter().enumerate().filter(|(_, point)| point.numbered) {
        let start = point.time;
        let end = grid
            .get(segment + 1)
            .map_or(features.len() as f64 * hop, |next| next.time);
        let mut bars = Vec::new();
        // Ignore uncatalogued phase before the first explicit grid marker.
        let first = (1.0 - point.beat).rem_euclid(4.0);
        let mut t = start + first * point.period;
        while t < end {
            let frame = (t / hop).round() as usize;
            if frame >= FLANK + 1 && frame + FLANK + 1 < features.len() {
                let (index, score) = (frame - 1..=frame + 1)
                    .map(|index| {
                        (
                            index,
                            novelty(
                                mean(&features[index - FLANK..index]),
                                mean(&features[index..index + FLANK]),
                                reference,
                            ),
                        )
                    })
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .expect("three nearby frames");
                let acoustic_time = index as f64 * hop;
                if acoustic_time >= start && acoustic_time < end {
                    bars.push((acoustic_time, score));
                }
            }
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
                    result.push(json!({"start":start,"end":end,"confidence":(0.44 + 0.28 * score + 0.14 * a.min(b)).min(0.82)}));
                }
            }
        }
    }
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
    }];
    starts.extend(boundaries(&features, reference, &grid, hop));
    starts.retain(|start| start.time < analyzed);
    let segments = segment_features(&features, &starts, analyzed, hop);
    let mut sections: Vec<_> = segments.iter().enumerate().map(|(index, segment)| {
        let (label, semantic) = guess(&segments, index, reference);
        let confidence = if semantic > 0.0 {
            (semantic + 0.14 * segment.start.acoustic).min(0.87)
        } else {
            (segment.start.acoustic * 0.65).min(0.65)
        };
        let mut section = json!({"start": segment.start.time,"end": segment.end, "label": label,"confidence": confidence});
        if let Some(beat) = segment.start.anchor
            .filter(|beat| *beat >= segment.start.time && *beat + 0.25 < segment.end)
            .filter(|_| label == "drop" && segment.start.acoustic >= 0.42) {
            section["mixAnchor"] = json!(beat);
        }
        section
    }).collect();
    if duration - analyzed > 0.001 {
        sections
            .push(json!({"start": analyzed,"end": duration,"label": "unknown","confidence": 0.0}));
    }
    // A mono mix lets us find timbral changes, not attribute them to speech.
    // Instrumental and vocal-like spectra overlap heavily, so this detector
    // never emits unverified vocals. An independent evidence source can do so.
    json!({"duration": duration,"sections": sections,"phrases": metric_phrases(&features, reference, &grid, hop),"vocalEvents": [],"algorithm": ALGORITHM})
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
            &json!({"grid":[{"time":0,"bpm":120,"beat":1}]}),
        );
        let phrases = result_rows(&result, "phrases");
        assert!(phrases.len() >= 2, "{result}");
        assert!(phrases[0]["start"].as_f64().unwrap() > 0.0);
        for phrase in phrases {
            let length = phrase["end"].as_f64().unwrap() - phrase["start"].as_f64().unwrap();
            assert!((length - 8.0).abs() < 0.35, "{result}");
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
