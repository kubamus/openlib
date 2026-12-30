use std::{path::Path, sync::LazyLock};

use anyhow::{Result, ensure};
use serde_json::{Value, json};

use super::{
    DecodePurpose, PHRASE_SECONDS,
    beat_events::Source,
    beat_model::{self, BeatEvents, Mode},
    decode,
    section_model::{self, Model, Section},
};
use crate::library::Library;

pub(crate) const ALGORITHM: &str = "openlib-sections-v5";

/// Shorter recordings have no sections to speak of.
const MIN_SECONDS: f64 = 20.0;
/// In dB. A track that stays below it for nine tenths of the time counts as silent.
const SILENCE: f32 = -65.0;
/// What stands in for bars where no reliable beat was found.
const RASTER_SECONDS: f64 = 2.0;
const RASTER_CONFIDENCE: f64 = 0.4;
/// How far a downbeat may be from the start of the file to be there.
const START_TOLERANCE: f64 = 0.075;
const PHRASE_BARS: usize = 8;

static MODEL: LazyLock<Model> = LazyLock::new(|| {
    Model::parse(include_bytes!("../../assets/models/sections.bin"))
        .expect("the bundled section model is valid")
});

/// The beats and downbeats of a track in seconds.
struct Beats {
    beats: Vec<f64>,
    downbeats: Vec<f64>,
}

/// The bars of a track, with its end after the last one.
struct Bars {
    times: Vec<f64>,
    /// The usual length of a beat.
    beat: f64,
    /// Whether there is a real downbeat where the track starts.
    starts_on_downbeat: bool,
    /// False for the even raster that stands in for bars.
    reliable: bool,
}

impl Bars {
    fn new(found: &Beats, duration: f64) -> Self {
        let mut downbeats = found.downbeats.clone();
        downbeats.retain(|time| (0.0..duration).contains(time));
        if !steady(&downbeats, duration) {
            downbeats = whole_bars(&downbeats, duration);
        }
        if downbeats.is_empty() {
            let count = (duration / RASTER_SECONDS).ceil() as usize;
            let raster: Vec<_> = (0..count).map(|step| step as f64 * RASTER_SECONDS).collect();
            return Self {
                times: section_model::bars(&raster, duration),
                beat: 0.5,
                starts_on_downbeat: false,
                reliable: false,
            };
        }
        Self {
            times: section_model::bars(&downbeats, duration),
            beat: section_model::median(gaps(&found.beats)).unwrap_or(0.5),
            starts_on_downbeat: downbeats[0] <= START_TOLERANCE,
            reliable: true,
        }
    }
}

fn gaps(times: &[f64]) -> Vec<f64> {
    times.windows(2).map(|pair| pair[1] - pair[0]).collect()
}

/// Whether the downbeats are regular enough, and heard in enough of the track, to count bars.
fn steady(downbeats: &[f64], duration: f64) -> bool {
    if downbeats.len() < 16 {
        return false;
    }
    let lengths = gaps(downbeats);
    let Some(bar) = section_model::median(lengths.clone()) else {
        return false;
    };
    let deviation = section_model::median(lengths.iter().map(|gap| (gap - bar).abs()).collect());
    // Two missed downbeats in a row are not yet a passage without a beat.
    let covered: f64 = lengths.iter().filter(|&&gap| gap < 3.5 * bar).sum();
    deviation.is_some_and(|deviation| deviation <= 0.08 * bar) && 2.0 * covered >= duration
}

/// Leaves out the downbeats that the detector heard within bars, as it does in some songs with an
/// otherwise even beat: those with no other one a bar away, and those too soon after the last.
/// Empty if single bars of one length do not add up to two thirds of the track, which downbeats at
/// random do not come near.
fn whole_bars(downbeats: &[f64], duration: f64) -> Vec<f64> {
    // Extra downbeats make many short gaps, but these take little time. This is the gap in the
    // middle of the song's time.
    let mut lengths = gaps(downbeats);
    lengths.sort_by(f64::total_cmp);
    let half = lengths.iter().sum::<f64>() / 2.0;
    let mut passed = 0.0;
    let middle = lengths.iter().find(|&&gap| {
        passed += gap;
        passed >= half
    });
    let Some(&bar) = middle else {
        return Vec::new();
    };
    let near = |length: f64| (length - bar).abs() <= 0.08 * bar;
    let mut kept: Vec<f64> = Vec::new();
    for &time in downbeats {
        let paired = downbeats.iter().any(|other| near((other - time).abs()));
        if paired && kept.last().is_none_or(|last| time - last >= 0.75 * bar) {
            kept.push(time);
        }
    }
    let regular: f64 = gaps(&kept).into_iter().filter(|&gap| near(gap)).sum();
    if steady(&kept, duration) && 3.0 * regular >= 2.0 * duration { kept } else { Vec::new() }
}

/// The confidence of a section start. It fits how often such starts were right in songs that the
/// networks had not seen.
fn start_confidence(section: &Section) -> f64 {
    0.36 + 0.5 * f64::from(section_model::sigmoid(section.start_score))
}

/// Phrases of eight bars from each section start. A rest of at least four bars gives one of four,
/// and what is left after that stays open. No phrase goes on into the next section.
fn phrases(sections: &[Section], bars: &[f64]) -> Vec<Value> {
    // The file often ends within a bar.
    let count = bars.len() - 1;
    let whole = section_model::median(gaps(bars))
        .is_some_and(|bar| bars[count] - bars[count - 1] >= 0.9 * bar);
    let last = if whole { count } else { count - 1 };
    let mut result = Vec::new();
    for section in sections {
        let end = section.end.min(last);
        let mut first = section.first;
        let mut confidence = start_confidence(section);
        while first + PHRASE_BARS / 2 <= end {
            let length = if first + PHRASE_BARS <= end { PHRASE_BARS } else { PHRASE_BARS / 2 };
            result.push(json!({
                "start": bars[first], "end": bars[first + length], "confidence": confidence,
            }));
            if length < PHRASE_BARS {
                break;
            }
            first += length;
            confidence = 0.6;
        }
    }
    result
}

/// The label with its confidence. The model knows no drops, and calls them bridges when they do
/// not sound like a chorus.
fn label(section: &Section, start: f64, drops: &[Drop], beat: f64) -> (&'static str, f32) {
    drops
        .iter()
        .filter(|drop| section.label == "bridge" && (drop.time - start).abs() <= beat)
        .map(|drop| ("drop", drop.confidence))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap_or((section.label, section.label_probability))
}

/// `beats` is only asked when there is something to analyze.
fn detect(
    samples: &[f32],
    rate: f64,
    duration: f64,
    beats: impl FnOnce() -> Result<Beats>,
) -> Result<Value> {
    let map = |sections: Vec<Value>, phrases: Vec<Value>| {
        // A mono mix cannot tell voices from instruments, so vocals need another source.
        json!({"duration": duration, "sections": sections, "phrases": phrases,
            "vocalEvents": [], "algorithm": ALGORITHM})
    };
    let unknown = |start: f64| {
        json!({"start": start, "end": duration, "label": "unknown", "confidence": 0.0,
            "boundaryConfidence": 0.0})
    };
    let analyzed = (samples.len() as f64 / rate).min(duration);
    let analyzed = if duration - analyzed < 0.125 { duration } else { analyzed };
    if analyzed < MIN_SECONDS {
        return Ok(map(vec![unknown(0.0)], Vec::new()));
    }
    let curve = section_model::loudness_curve(samples, rate);
    if section_model::typical_level(&curve, 0) < SILENCE {
        return Ok(map(vec![unknown(0.0)], Vec::new()));
    }
    let heard = (curve.len() / section_model::BANDS) as f64 / section_model::CURVE_RATE;
    let bars = Bars::new(&beats()?, heard);
    let found = MODEL.sections(&curve, &bars.times);
    let drops = drop_boundaries(samples, rate, bars.beat, loud_power(samples, rate));
    let mut sections: Vec<_> = found
        .iter()
        .enumerate()
        .map(|(index, section)| {
            let start = if index == 0 { 0.0 } else { bars.times[section.first] };
            let end = found.get(index + 1).map_or(analyzed, |next| bars.times[next.first]);
            let (label, confidence) = label(section, start, &drops, bars.beat);
            let boundary = start_confidence(section);
            let mut result = json!({
                "start": start, "end": end, "label": label,
                "confidence": confidence.clamp(0.0, 1.0),
                "boundaryConfidence":
                    if bars.reliable { boundary } else { boundary.min(RASTER_CONFIDENCE) },
            });
            if bars.reliable && (index > 0 || bars.starts_on_downbeat) {
                result["mixAnchor"] = json!(start);
            }
            result
        })
        .collect();
    if analyzed < duration {
        sections.push(unknown(analyzed));
    }
    let phrases = if bars.reliable { phrases(&found, &bars.times) } else { Vec::new() };
    Ok(map(sections, phrases))
}

/// Takes the bars from what Beat This! hears, not from the saved beatgrid, which can be wrong.
pub(crate) fn analyze(lib: &Library, path: &Path, track: &Value) -> Result<Value> {
    analyze_with(lib, path, track, beat_model::detect)
}

fn analyze_with(
    lib: &Library,
    path: &Path,
    track: &Value,
    model: impl FnOnce(&Path, Mode, Option<u32>) -> Result<BeatEvents>,
) -> Result<Value> {
    let source = Source::of(lib, track)?;
    let audio = decode(path, DecodePurpose::Sections)?;
    detect(&audio.samples, audio.rate, audio.duration, || {
        let events = match source.cached(lib, Mode::Full)? {
            Some(events) => events,
            None => match source.cached(lib, Mode::Small)? {
                Some(events) => events,
                // Only the part that is analyzed needs beats. They are not those of the whole
                // track, so they are not stored.
                None if audio.duration > f64::from(PHRASE_SECONDS) => {
                    let BeatEvents { beats, downbeats } =
                        model(path, Mode::Full, Some(PHRASE_SECONDS))?;
                    return Ok(Beats { beats, downbeats });
                }
                None => source.detect(lib, Mode::Full, audio.duration, model)?,
            },
        };
        Ok(Beats {
            beats: events.beats,
            downbeats: events.downbeats,
        })
    })
}

/// The power that the track stays below for four fifths of the time.
fn loud_power(samples: &[f32], rate: f64) -> f32 {
    let step = (rate * 0.125).round().max(1.0) as usize;
    let powers = samples
        .chunks(step)
        .map(|chunk| chunk.iter().map(|sample| sample * sample).sum::<f32>() / chunk.len() as f32)
        .collect();
    quantile(powers, 0.8)
}

fn db(power: f32) -> f32 {
    10.0 * power.max(1e-10).log10()
}

fn quantile(mut data: Vec<f32>, fraction: f32) -> f32 {
    if data.is_empty() {
        return 0.0;
    }
    let index = ((data.len() - 1) as f32 * fraction) as usize;
    *data.select_nth_unstable_by(index, f32::total_cmp).1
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

/// A lasting entry of kick and bass. `reference` is the power of the loud parts of the track.
#[derive(Clone, Copy, Debug)]
struct Drop {
    time: f64,
    confidence: f32,
}

fn drop_boundaries(samples: &[f32], rate: f64, beat: f64, reference: f32) -> Vec<Drop> {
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
        if time < 1.0 {
            continue;
        }
        let half = frames_in((3.5 * beat).clamp(1.4, 2.1));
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
        let strength = ((rise - 1.85) / 5.0).clamp(0.0, 1.0);
        result.push(Drop {
            time: onset as f64 * seconds,
            confidence: 0.73 + 0.13 * strength,
        });
    }
    result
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
    use crate::platform::Canonical;
    use crate::library::Library;
    use std::{cell::Cell, f64::consts::TAU, fs};

    const RATE: usize = 8_000;
    /// Four beats at 120 BPM.
    const BAR: f64 = 2.0;

    fn signal(seconds: usize, profile: impl Fn(f64) -> (f64, f64)) -> Vec<f32> {
        (0..seconds * 8_000)
            .map(|i| {
                let time = i as f64 / 8_000.0;
                let (level, frequency) = profile(time);
                (level * (time * TAU * frequency).sin()) as f32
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
        let samples: Vec<_> =
            samples.iter().map(|sample| (sample * f32::from(i16::MAX)).round() as i16).collect();
        crate::audio::write_test_wave(path, RATE as u32, 1, &samples)
    }

    /// A band that plays `parts`, each with its number of bars, from `offset` on. Verses have
    /// drums, bass and a melody, choruses are louder and have chords and cymbals as well.
    fn song(offset: f64, parts: &[(&str, usize)]) -> Vec<f32> {
        let bars: usize = parts.iter().map(|part| part.1).sum();
        let kinds: Vec<_> = parts.iter().flat_map(|&(kind, bars)| vec![kind; bars]).collect();
        let mut noise = 1u32;
        (0..((offset + bars as f64 * BAR) * RATE as f64) as usize)
            .map(|index| {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let hiss = f64::from(noise >> 16) / 32_768.0 - 1.0;
                let time = index as f64 / RATE as f64 - offset;
                if time < 0.0 {
                    return 0.0;
                }
                let kind = kinds[((time / BAR) as usize).min(bars - 1)];
                let (beat, step) = (time % 0.5, time % 0.25);
                let tone = |hz: f64| (TAU * time * hz).sin();
                let kick = 0.45 * (-18.0 * beat).exp() * (TAU * 58.0 * beat).sin();
                let snare = if time % 1.0 >= 0.5 { 0.2 * (-20.0 * beat).exp() * hiss } else { 0.0 };
                let bass = 0.14 * tone([55.0, 65.4, 49.0, 73.4][(time / BAR) as usize % 4]);
                let note = [440.0, 523.3, 392.0, 587.3, 493.9, 440.0, 659.3, 523.3];
                let melody = 0.07 * tone(note[(time / 0.25) as usize % 8]);
                let chords = 0.09 * (tone(1046.5) + tone(1318.5) + tone(783.99));
                let cymbals = 0.16 * (-9.0 * step).exp() * hiss;
                let sound = match kind {
                    "verse" => kick + snare + bass + melody,
                    "chorus" => 1.4 * (kick + snare + bass) + chords + cymbals,
                    _ => 0.25 * chords,
                };
                sound as f32
            })
            .collect()
    }

    const PARTS: [(&str, usize); 6] = [
        ("intro", 8),
        ("verse", 16),
        ("chorus", 8),
        ("verse", 16),
        ("chorus", 8),
        ("outro", 8),
    ];

    /// What Beat This! hears in `song` when it makes no mistake.
    fn beats(offset: f64, duration: f64) -> Beats {
        let every = |step: f64| -> Vec<f64> {
            (0..((duration - offset) / step) as usize)
                .map(|index| offset + index as f64 * step)
                .collect()
        };
        Beats {
            beats: every(0.5),
            downbeats: every(BAR),
        }
    }

    fn analyzed(samples: &[f32], found: Beats) -> Value {
        let duration = samples.len() as f64 / RATE as f64;
        detect(samples, RATE as f64, duration, || Ok(found)).unwrap()
    }

    fn starts(rows: &[Value]) -> Vec<f64> {
        rows.iter().map(|row| row["start"].as_f64().unwrap()).collect()
    }

    /// Sections and phrases are in order, inside the track, and have proper numbers.
    fn assert_sound(result: &Value) {
        let duration = result["duration"].as_f64().unwrap();
        for key in ["sections", "phrases"] {
            let mut previous = 0.0;
            for row in result_rows(result, key) {
                let (start, end) = (row["start"].as_f64().unwrap(), row["end"].as_f64().unwrap());
                assert!(start >= previous && end > start && end <= duration, "{result}");
                assert!((0.0..=1.0).contains(&row["confidence"].as_f64().unwrap()), "{result}");
                previous = end;
            }
        }
        for row in result_rows(result, "sections") {
            assert!((0.0..=1.0).contains(&row["boundaryConfidence"].as_f64().unwrap()), "{result}");
        }
        assert_eq!(result["sections"][0]["start"], 0.0);
        assert_eq!(result_rows(result, "sections").last().unwrap()["end"], duration);
    }

    #[test]
    fn finds_the_parts_of_a_song_on_their_downbeats() {
        let samples = song(0.31, &PARTS);
        let result = analyzed(&samples, beats(0.31, samples.len() as f64 / RATE as f64));
        assert_sound(&result);
        let sections = result_rows(&result, "sections");
        let found = starts(sections);
        for bar in [8.0, 24.0, 32.0, 48.0, 56.0] {
            let start = 0.31 + bar * BAR;
            assert!(found.iter().any(|time| (time - start).abs() < 0.001), "{start}: {found:?}");
        }
        assert_eq!(sections[0]["label"], "intro");
        assert_eq!(sections.last().unwrap()["label"], "outro");
        // No downbeat where the file starts, so there is nothing to mix on.
        assert!(sections[0]["mixAnchor"].is_null());
        assert!(sections[1..].iter().all(|section| section["mixAnchor"] == section["start"]));
        for start in starts(result_rows(&result, "phrases")) {
            let bar = (start - 0.31) / BAR;
            assert!((bar - bar.round()).abs() < 0.001, "{result}");
        }
        assert!(result_rows(&result, "vocalEvents").is_empty());
    }

    #[test]
    fn without_a_reliable_beat_there_are_sections_but_no_anchors_or_phrases() {
        let samples = song(0.0, &PARTS);
        let duration = samples.len() as f64 / RATE as f64;
        let uneven = (0..80).scan(0.0, |time, bar| {
            *time += [1.0, 1.6, 2.3][bar % 3];
            Some(*time)
        });
        let few = Beats { beats: Vec::new(), downbeats: vec![4.0, 6.0, 8.0] };
        let short = Beats { downbeats: beats(0.0, 40.0).downbeats, beats: Vec::new() };
        let uneven = Beats { beats: Vec::new(), downbeats: uneven.take_while(|t| *t < duration).collect() };
        for found in [few, short, uneven] {
            let result = analyzed(&samples, found);
            assert_sound(&result);
            assert!(result_rows(&result, "sections").len() > 1, "{result}");
            assert!(result_rows(&result, "phrases").is_empty());
            for section in result_rows(&result, "sections") {
                assert!(section["mixAnchor"].is_null());
                assert!(section["boundaryConfidence"].as_f64().unwrap() <= RASTER_CONFIDENCE);
            }
        }
    }

    #[test]
    fn a_few_missed_downbeats_do_not_make_a_beat_unreliable() {
        let mut downbeats = beats(0.0, 100.0).downbeats;
        assert!(steady(&downbeats, 100.0));
        downbeats.retain(|time| time % 20.0 != 0.0);
        assert!(steady(&downbeats, 100.0));
        assert!(!steady(&downbeats, 250.0), "most of the track has no beat");
        assert!(!steady(&downbeats[..15], 30.0), "too few");
    }

    #[test]
    fn downbeats_within_bars_do_not_hide_an_even_beat() {
        // Bars of 1.7 s, but the detector halves 20 of them, and adds two stray downbeats to
        // another 25.
        let bars: Vec<f64> = (0..120).map(|bar| 0.2 + f64::from(bar) * 1.7).collect();
        let mut heard = bars.clone();
        heard.extend(bars[20..40].iter().map(|time| time + 0.85));
        heard.extend(bars[50..100].iter().step_by(2).flat_map(|time| [time + 0.3, time + 0.95]));
        heard.sort_by(f64::total_cmp);
        assert!(!steady(&heard, 204.0));
        assert_eq!(whole_bars(&heard, 204.0), bars);
        // Downbeats at random stay unusable.
        let mut noise = 7u32;
        let random: Vec<f64> = (0..150)
            .scan(0.0, |time, _| {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *time += 0.4 + f64::from(noise >> 16) / 65_536.0 * 2.4;
                Some(*time)
            })
            .collect();
        assert!(whole_bars(&random, random[149]).is_empty());
        assert!(whole_bars(&[], 100.0).is_empty());
    }

    #[test]
    fn of_a_long_recording_the_beat_model_hears_only_the_analyzed_part() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let file = directory.path().canonical()?.join("Set.wav");
        // Over two hours, at a rate that keeps the file small.
        let samples: Vec<i16> =
            (0..7_260_000).map(|index| if index / 100 % 5 == 0 { 9_000 } else { 90 }).collect();
        crate::audio::write_test_wave(&file, 1_000, 1, &samples)?;
        let lib = Library::open(&directory.path().join("library.sqlite"))?;
        lib.dispatch("importLibraryData", &json!({"tracks": [{"path": file}]}))?;
        let track = lib.dispatch("workspaceState", &json!({}))?["tracks"][0].clone();
        let map = analyze_with(&lib, &file, &track, |_, _, limit| {
            assert_eq!(limit, Some(900));
            let Beats { beats, downbeats } = beats(0.0, 900.0);
            Ok(BeatEvents { beats, downbeats })
        })?;
        assert_sound(&map);
        assert!(result_rows(&map, "sections").len() > 2);
        let rest = result_rows(&map, "sections").last().unwrap();
        assert_eq!((&rest["label"], &rest["start"]), (&json!("unknown"), &json!(900.0)));
        assert!(Source::of(&lib, &track)?.cached(&lib, Mode::Full)?.is_none());
        Ok(())
    }

    #[test]
    fn silence_and_short_files_are_one_unknown_section_and_need_no_beats() {
        for samples in [vec![0.0; 60 * RATE], song(0.0, &[("chorus", 9)]), vec![0.1; 10]] {
            let duration = samples.len() as f64 / RATE as f64;
            let result =
                detect(&samples, RATE as f64, duration, || panic!("the model is not needed")).unwrap();
            assert_sound(&result);
            assert_eq!(result_rows(&result, "sections").len(), 1);
            assert_eq!(result["sections"][0]["label"], "unknown");
            assert!(result_rows(&result, "phrases").is_empty());
        }
    }

    #[test]
    fn odd_sounds_and_rates_give_proper_numbers() {
        let constant = vec![1.0; 30 * RATE];
        let mut click = vec![0.0; 30 * RATE];
        click.iter_mut().step_by(37).for_each(|sample| *sample = 1.0);
        for samples in [constant, click] {
            assert_sound(&analyzed(&samples, beats(0.0, 30.0)));
            let odd = Beats { beats: vec![1.0], downbeats: vec![0.0, 0.0, 0.1, 29.9, 30.0, 99.0] };
            assert_sound(&analyzed(&samples, odd));
            // The same sound at a rate that has no treble at all.
            let result = detect(&samples, 1_000.0, 240.0, || Ok(beats(0.0, 240.0))).unwrap();
            assert_sound(&result);
        }
    }

    #[test]
    fn what_was_not_analyzed_stays_unknown() {
        let samples = song(0.0, &PARTS);
        let heard = samples.len() as f64 / RATE as f64;
        let result = detect(&samples, RATE as f64, 200.0, || Ok(beats(0.0, 200.0))).unwrap();
        assert_sound(&result);
        let last = result_rows(&result, "sections").last().unwrap();
        assert_eq!((&last["label"], &last["start"]), (&json!("unknown"), &json!(heard)));
        assert!(result_rows(&result, "phrases").iter().all(|phrase| phrase["end"].as_f64() <= Some(heard)));
    }

    #[test]
    fn phrases_fill_sections_with_eight_bars_and_never_cross_into_the_next() {
        let bars: Vec<f64> = (0..=43).map(|bar| f64::from(bar) * BAR).chain([86.5]).collect();
        let section = |first, end| Section {
            first,
            end,
            label: "verse",
            label_probability: 0.9,
            start_score: 0.0,
        };
        let sections = [section(0, 3), section(3, 19), section(19, 32), section(32, 44)];
        let rows = phrases(&sections, &bars);
        let spans: Vec<_> = rows
            .iter()
            .map(|row| {
                (row["start"].as_f64().unwrap() / BAR, row["end"].as_f64().unwrap() / BAR)
            })
            .collect();
        // Three bars are no phrase, five leave one bar over, and the last bar is cut off.
        let expected = [(3.0, 11.0), (11.0, 19.0), (19.0, 27.0), (27.0, 31.0), (32.0, 40.0)];
        assert_eq!(spans, expected);
        let confidence: Vec<_> = rows.iter().map(|row| row["confidence"].as_f64().unwrap()).collect();
        assert_eq!(confidence, [0.61, 0.6, 0.61, 0.6, 0.61]);
    }

    #[test]
    fn a_lasting_kick_and_sub_entry_is_a_drop_and_a_short_fill_is_not() {
        let found = |samples: &[f32]| {
            drop_boundaries(samples, RATE as f64, 0.5, loud_power(samples, RATE as f64))
        };
        let drops = found(&drum_entry(20, 7.23..20.0));
        assert_eq!(drops.len(), 1, "{drops:?}");
        assert!((drops[0].time - 7.23).abs() <= 0.075, "{drops:?}");
        assert!((0.73..=0.86).contains(&drops[0].confidence));
        assert!(found(&drum_entry(20, 7.23..8.4)).is_empty());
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
        let drops =
            drop_boundaries(&samples, RATE as f64, 0.5, loud_power(&samples, RATE as f64));
        assert_eq!(drops.len(), 1, "{drops:?}");
        assert!((drops[0].time - entry).abs() <= 0.075, "{drops:?}");
    }

    #[test]
    fn only_a_bridge_becomes_a_drop() {
        let section = |label| Section {
            first: 4,
            end: 12,
            label,
            label_probability: 0.5,
            start_score: 0.0,
        };
        let drops = [Drop { time: 8.3, confidence: 0.8 }, Drop { time: 8.1, confidence: 0.75 }];
        assert_eq!(label(&section("bridge"), 8.0, &drops, 0.5), ("drop", 0.8));
        assert_eq!(label(&section("bridge"), 7.0, &drops, 0.5), ("bridge", 0.5));
        assert_eq!(label(&section("chorus"), 8.0, &drops, 0.5), ("chorus", 0.5));
    }

    #[test]
    fn the_beat_model_runs_once_and_leaves_grid_and_edits_alone() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let file = directory.path().canonical()?.join("Song.wav");
        let samples = song(0.0, &[("intro", 8), ("verse", 8), ("chorus", 8)]);
        write_wave(&file, &samples)?;
        let duration = samples.len() as f64 / RATE as f64;
        let lib = Library::open(&directory.path().join("library.sqlite"))?;
        // A wrong grid on purpose.
        let grid = json!([{"time": 0.7, "bpm": 97.0, "beat": 1}]);
        lib.dispatch("importLibraryData", &json!({"tracks": [
            {"path": file, "title": "Song", "bpm": 97, "duration": duration, "grid": grid}
        ]}))?;
        let id = lib.dispatch("workspaceState", &json!({}))?["tracks"][0]["id"].clone();
        let before = lib.dispatch("getTrack", &json!({"id": id}))?;
        let runs = Cell::new(0);
        let analyze = || {
            lib.analyze_phrase_map(&json!({"id": id, "force": true}), ALGORITHM, |path, track| {
                analyze_with(&lib, path, track, |_, mode, limit| {
                    assert_eq!((mode, limit), (Mode::Full, None));
                    // The library is free while the model runs.
                    lib.dispatch("updateTrack", &json!({"id": id, "changes": {"rating": 3}}))?;
                    runs.set(runs.get() + 1);
                    let Beats { beats, downbeats } = beats(0.0, duration);
                    Ok(BeatEvents { beats, downbeats })
                })
            })
        };
        let first = analyze()?;
        assert_eq!(first["source"], "generated");
        let mut edited = first["map"].clone();
        edited["sections"][0]["label"] = json!("my intro");
        lib.dispatch("savePhraseMap", &json!({"id": id, "map": edited}))?;
        let second = analyze()?;
        assert_eq!(runs.get(), 1);
        assert_eq!(second["generated"]["sections"], first["map"]["sections"]);
        assert_eq!(second["source"], "curated");
        assert_eq!(second["map"]["sections"][0]["label"], "my intro");
        let after = lib.dispatch("getTrack", &json!({"id": id}))?;
        assert_eq!((&after["grid"], &after["bpm"]), (&before["grid"], &before["bpm"]));

        // Beats of the small model do as well when they are there already.
        let source = Source::of(&lib, &after)?;
        lib.transaction(true, |db| Ok(db.execute("DELETE FROM beat_events", [])?))?;
        source.detect(&lib, Mode::Small, duration, |_, _, _| {
            let Beats { beats, downbeats } = beats(0.0, duration);
            Ok(BeatEvents { beats, downbeats })
        })?;
        analyze()?;
        assert_eq!(runs.get(), 1);
        Ok(())
    }

    /// Reads a JSON list of `file` and `path` from OPENLIB_PHRASE_BENCH and writes the sections
    /// and phrases of each to OPENLIB_PHRASE_OUT. OPENLIB_PHRASE_BEATS can name a folder with
    /// ready `beats` and `downbeats` in FILE.json, and OPENLIB_PHRASE_CURVES one that gets the
    /// loudness curves.
    #[test]
    #[ignore = "needs songs of your own"]
    fn analyzes_a_benchmark() -> Result<()> {
        let variable = |name: &str| std::env::var_os(name).map(std::path::PathBuf::from);
        let list = variable("OPENLIB_PHRASE_BENCH").expect("OPENLIB_PHRASE_BENCH");
        let output = variable("OPENLIB_PHRASE_OUT").expect("OPENLIB_PHRASE_OUT");
        let (ready, curves) = (variable("OPENLIB_PHRASE_BEATS"), variable("OPENLIB_PHRASE_CURVES"));
        let songs: Vec<Value> = serde_json::from_slice(&fs::read(list)?)?;
        let analyze = |song: &Value| -> Result<(String, Value)> {
            let name = song["file"].as_str().expect("a file name");
            let path = Path::new(song["path"].as_str().expect("a path"));
            let started = std::time::Instant::now();
            let audio = decode(path, DecodePurpose::Sections)?;
            let mut waited = 0.0;
            let mut result = detect(&audio.samples, audio.rate, audio.duration, || {
                let asked = std::time::Instant::now();
                let beats = if let Some(folder) = &ready {
                    let saved: Value =
                        serde_json::from_slice(&fs::read(folder.join(format!("{name}.json")))?)?;
                    Beats {
                        beats: serde_json::from_value(saved["beats"].clone())?,
                        downbeats: serde_json::from_value(saved["downbeats"].clone())?,
                    }
                } else {
                    let BeatEvents { beats, downbeats } = beat_model::detect(path, Mode::Full, None)?;
                    Beats { beats, downbeats }
                };
                waited = asked.elapsed().as_secs_f64();
                Ok(beats)
            })?;
            result["seconds"] = json!(started.elapsed().as_secs_f64() - waited);
            if let Some(folder) = &curves {
                let curve = section_model::loudness_curve(&audio.samples, audio.rate);
                fs::write(folder.join(format!("{name}.raw")), curve)?;
            }
            Ok((name.to_owned(), result))
        };
        let results: serde_json::Map<_, _> = std::thread::scope(|scope| {
            let parts: Vec<_> = songs
                .chunks(songs.len().div_ceil(6).max(1))
                .map(|part| scope.spawn(|| part.iter().map(&analyze).collect::<Result<Vec<_>>>()))
                .collect();
            let joined = parts.into_iter().map(|part| part.join().expect("a finished part"));
            joined.collect::<Result<Vec<_>>>().map(|parts| parts.into_iter().flatten().collect())
        })?;
        fs::write(output, serde_json::to_vec(&results)?)?;
        Ok(())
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
