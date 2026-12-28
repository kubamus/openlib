//! A rough estimate of how hard a track drives a dance floor, from its sound alone.
//!
//! Every constant here is provisional. They were chosen by reasoning and synthetic audio;
//! nobody has compared the result with what DJs hear.

use super::{DecodePurpose, MAX_ANALYSIS_SECONDS, decode_while, round};
use anyhow::{Context, Result, ensure};
use rustfft::{Fft, num_complex::Complex32};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

/// Goes up whenever the raw score of the same audio changes. How raw scores become levels is
/// the library's business and needs no new version.
pub(crate) const EXTRACTOR: i64 = 1;

/// Hz. Twice the highest rate audio files are made with.
pub(super) const MAX_RATE: u32 = 768_000;
/// Seconds. The window fits 2048 points at 48 kHz.
const WINDOW: f64 = 2048.0 / 48_000.0;
const HOP: f64 = 0.02;
const FRAMES_PER_SECOND: usize = 50;
const BLOCK: usize = 8 * FRAMES_PER_SECOND;
const MIN_ACTIVE: usize = 24 * FRAMES_PER_SECOND;
/// Hz. The first two bands are the low ones, the last four the upper ones.
const EDGES: [f64; BANDS + 1] = [
    40.0, 80.0, 160.0, 250.0, 350.0, 500.0, 700.0, 1000.0, 1400.0, 2000.0, 2800.0, 4000.0, 5600.0,
    8000.0,
];
const BANDS: usize = 13;
const LOW_BANDS: usize = 2;
const UPPER_BANDS: usize = 4;
/// Mean square below which a frame is silence, about -70 dBFS.
const SILENCE: f32 = 1e-7;
/// Below the loud parts of the track, in power: quieter than -30 dB is a fade or a gap.
const ACTIVE: f32 = 1e-3;
/// Changes quieter than -60 dB do not count as onsets.
const MASKED: f32 = 1e-6;
const ONSET_GAP: usize = 4;
/// Onset density, pulse, upper share, sustained density.
const WEIGHTS: [f64; 4] = [0.40, 0.30, 0.15, 0.15];

pub(crate) struct Estimate {
    /// 0 to 1, or none with the reason.
    pub(crate) raw: Option<f64>,
    pub(crate) reason: Option<&'static str>,
    pub(crate) features: Value,
    /// Seconds that counted.
    pub(crate) coverage: f64,
}

/// Decodes the whole file. `Ok(None)` if `wanted` turned false on the way.
pub(crate) fn estimate(path: &Path, wanted: &dyn Fn() -> bool) -> Result<Option<Estimate>> {
    match decode_while(path, DecodePurpose::Energy, wanted) {
        Ok(audio) => {
            let builder = audio.energy.context("The decoder returned no audio.")?;
            Ok(wanted().then(|| builder.finish()))
        }
        Err(_) if !wanted() => Ok(None),
        Err(error) => Err(error),
    }
}

type Bands = [f32; BANDS];

/// Reads audio at its own rate, so that nothing folds down into the bands. Keeps only the
/// band powers of each frame: about 10 MB an hour.
pub(super) struct EnergyBuilder {
    rate: f64,
    channels: usize,
    window: Vec<f32>,
    /// The band of each FFT bin.
    bins: Vec<Option<usize>>,
    fft: Arc<dyn Fft<f32>>,
    spectrum: Vec<Complex32>,
    scratch: Vec<Complex32>,
    /// Turns summed bins into mean square.
    scale: f32,
    /// Interleaved audio from sample `start` on.
    pending: Vec<f32>,
    start: usize,
    frames: Vec<Bands>,
    samples: usize,
    damaged: usize,
}

impl EnergyBuilder {
    pub(super) fn new(rate: f64, channels: usize) -> Self {
        let length = ((rate * WINDOW).round() as usize).max(16);
        let size = length.next_power_of_two();
        let window: Vec<f32> = (0..length)
            .map(|index| 0.5 - 0.5 * (std::f32::consts::TAU * index as f32 / length as f32).cos())
            .collect();
        let fft = openlib_dsp::forward_fft(size);
        let bins = (0..size / 2)
            .map(|index| {
                let hz = index as f64 * rate / size as f64;
                (EDGES[0]..EDGES[BANDS])
                    .contains(&hz)
                    .then(|| EDGES.partition_point(|edge| hz >= *edge) - 1)
            })
            .collect();
        let gain: f32 = window.iter().map(|value| value * value).sum();
        Self {
            rate,
            channels,
            bins,
            spectrum: vec![Complex32::default(); size],
            scratch: vec![Complex32::default(); fft.get_inplace_scratch_len()],
            fft,
            scale: 1.0 / (gain * size as f32 * channels as f32),
            window,
            pending: Vec::new(),
            start: 0,
            frames: Vec::new(),
            samples: 0,
            damaged: 0,
        }
    }

    pub(super) fn push(&mut self, interleaved: &[f32], channels: usize) -> Result<()> {
        ensure!(
            channels == self.channels,
            "The number of audio channels changed during decoding."
        );
        self.samples += interleaved.len();
        for &sample in interleaved {
            if sample.is_finite() && sample.abs() < 1000.0 {
                self.pending.push(sample);
            } else {
                self.damaged += 1;
                self.pending.push(0.0);
            }
        }
        loop {
            // Frames start at fixed times, whatever the sample rate.
            let next = (self.frames.len() as f64 * HOP * self.rate).round() as usize;
            let offset = (next - self.start) * self.channels;
            if offset + self.window.len() * self.channels > self.pending.len() {
                let used = offset.min(self.pending.len());
                self.pending.drain(..used);
                self.start += used / self.channels;
                return Ok(());
            }
            let bands = self.analyze(offset);
            self.frames.push(bands);
        }
    }

    /// Adds up the power of the channels, so opposite phases do not cancel. Two real channels
    /// share one transform: the power at a bin and its mirror is the power of both.
    fn analyze(&mut self, offset: usize) -> Bands {
        let mut bands = [0.0; BANDS];
        for first in (0..self.channels).step_by(2) {
            let paired = first + 1 < self.channels;
            self.spectrum.fill(Complex32::default());
            let audio = self.pending[offset..].chunks_exact(self.channels);
            for ((bin, frame), window) in self.spectrum.iter_mut().zip(audio).zip(&self.window) {
                let second = if paired { frame[first + 1] } else { 0.0 };
                *bin = Complex32::new(frame[first], second) * *window;
            }
            self.fft
                .process_with_scratch(&mut self.spectrum, &mut self.scratch);
            let size = self.spectrum.len();
            for (index, band) in self.bins.iter().enumerate().skip(1) {
                if let Some(band) = band {
                    bands[*band] +=
                        self.spectrum[index].norm_sqr() + self.spectrum[size - index].norm_sqr();
                }
            }
        }
        bands.map(|power| power * self.scale)
    }

    pub(super) fn finish(self) -> Estimate {
        let seconds = self.samples as f64 / self.channels as f64 / self.rate;
        let unknown = |reason, active: usize| Estimate {
            raw: None,
            reason: Some(reason),
            features: json!({}),
            coverage: round(active as f64 * HOP, 100.0),
        };
        if self.damaged * 1000 > self.samples {
            return unknown("The audio is damaged.", 0);
        }
        let frames = &self.frames;
        let power: Vec<f32> = frames.iter().map(|bands| bands.iter().sum()).collect();
        let audible: Vec<f64> = power
            .iter()
            .filter(|power| **power > SILENCE)
            .map(|power| f64::from(*power))
            .collect();
        if audible.is_empty() {
            return unknown("The track is silent.", 0);
        }
        let reference = quantile(audible, 0.9) as f32;
        let active = active(&power, (reference * ACTIVE).max(SILENCE));
        let count = active.iter().filter(|active| **active).count();
        // The last window ends after the last hop.
        if count + 3 < MIN_ACTIVE {
            return unknown("Less than 24 seconds of sound.", count);
        }
        let floor = reference * MASKED;
        let decibels: Vec<Bands> = frames
            .iter()
            .map(|bands| bands.map(|power| db(power + floor)))
            .collect();
        let onsets = onsets(&decibels);
        let low: Vec<f32> = frames
            .iter()
            .map(|bands| bands[..LOW_BANDS].iter().sum())
            .collect();

        let first = active.iter().position(|active| *active).unwrap_or(0);
        let mut blocks: Vec<[f64; 4]> = Vec::new();
        let mut covered = 0;
        for start in (first..frames.len()).step_by(BLOCK) {
            let range = start..(start + BLOCK).min(frames.len());
            let sounding = active[range.clone()].iter().filter(|a| **a).count();
            if sounding * 4 < BLOCK * 3 {
                continue;
            }
            covered += sounding;
            let total: f64 = power[range.clone()].iter().map(|p| f64::from(*p)).sum();
            let upper: f64 = frames[range.clone()]
                .iter()
                .flat_map(|bands| &bands[BANDS - UPPER_BANDS..])
                .map(|power| f64::from(*power))
                .sum();
            let levels: Vec<f64> = power[range.clone()].iter().map(|p| f64::from(*p)).collect();
            let loud = quantile(levels.clone(), 0.95).max(f64::from(floor));
            blocks.push([
                onsets[range.clone()].iter().filter(|onset| **onset).count() as f64
                    / (range.len() as f64 * HOP),
                pulse(&low[range], floor, total),
                10.0 * (upper / total).max(1e-9).log10(),
                quantile(levels, 0.5) / loud,
            ]);
        }
        if blocks.is_empty() {
            return unknown("Too little steady sound.", count);
        }

        // Half of the score is the usual block, the rest its busier ones.
        let typical =
            |values: Vec<f64>| 0.6 * quantile(values.clone(), 0.5) + 0.4 * quantile(values, 0.8);
        let scores = blocks.iter().map(score).collect();
        let feature = |index: usize| {
            round(
                typical(blocks.iter().map(|block| block[index]).collect()),
                1000.0,
            )
        };
        let mut features = json!({
            "onsetsPerSecond": feature(0), "pulse": feature(1),
            "upperShareDb": feature(2), "sustained": feature(3), "blocks": blocks.len(),
        });
        if seconds >= f64::from(MAX_ANALYSIS_SECONDS) {
            features["truncated"] = json!(true);
        }
        Estimate {
            raw: Some(round(typical(scores).clamp(0.0, 1.0), 10_000.0)),
            reason: None,
            features,
            coverage: round(covered as f64 * HOP, 100.0),
        }
    }
}

fn db(power: f32) -> f32 {
    10.0 * power.max(1e-30).log10()
}

/// `value` as a share of the way from `low` to `high`.
fn share(value: f64, low: f64, high: f64) -> f64 {
    ((value - low) / (high - low)).clamp(0.0, 1.0)
}

fn score(&[onsets, pulse, upper, sustained]: &[f64; 4]) -> f64 {
    let parts = [
        share(onsets, 0.5, 8.0),
        pulse,
        share(upper, -30.0, -8.0),
        share(sustained, 0.02, 0.5),
    ];
    parts
        .iter()
        .zip(WEIGHTS)
        .map(|(part, weight)| part * weight)
        .sum()
}

/// Interpolates between the two nearest values.
fn quantile(mut values: Vec<f64>, fraction: f64) -> f64 {
    values.sort_unstable_by(f64::total_cmp);
    let position = (values.len() - 1) as f64 * fraction;
    let below = values[position.floor() as usize];
    let above = values[position.ceil() as usize];
    below + (above - below) * position.fract()
}

/// Frames within half a second of sound, so the gaps between beats count as part of them.
fn active(power: &[f32], threshold: f32) -> Vec<bool> {
    let reach = FRAMES_PER_SECOND / 2;
    let mut active = vec![false; power.len()];
    let mut filled = 0;
    for (index, _) in power.iter().enumerate().filter(|(_, p)| **p > threshold) {
        // Reaching over gaps only, not out into the silence around the track.
        if index > 0 && index - filled <= 2 * reach && filled > 0 {
            active[filled..index].fill(true);
        }
        active[index] = true;
        filled = index + 1;
    }
    active
}

/// Marks the frames where the spectrum jumps up more than it usually does around them.
fn onsets(decibels: &[Bands]) -> Vec<bool> {
    let flux: Vec<f32> = (0..decibels.len())
        .map(|index| {
            let Some(before) = index.checked_sub(2).map(|index| &decibels[index]) else {
                return 0.0;
            };
            let rise = decibels[index].iter().zip(before);
            rise.map(|(now, before)| (now - before).max(0.0))
                .sum::<f32>()
                / BANDS as f32
        })
        .collect();
    let reach = FRAMES_PER_SECOND / 2;
    let mut nearby = Vec::new();
    let mut middle = |values: &mut dyn Iterator<Item = f32>| {
        nearby.clear();
        nearby.extend(values);
        let middle = nearby.len() / 2;
        *nearby.select_nth_unstable_by(middle, f32::total_cmp).1
    };
    let mut result = vec![false; flux.len()];
    let mut last = None;
    for (index, &value) in flux.iter().enumerate() {
        let near = &flux[index.saturating_sub(2)..(index + 3).min(flux.len())];
        if value < 1.5
            || near.iter().any(|other| *other > value)
            || last.is_some_and(|last| index - last < ONSET_GAP)
        {
            continue;
        }
        let around = &flux[index.saturating_sub(reach)..(index + reach + 1).min(flux.len())];
        let median = middle(&mut around.iter().copied());
        let spread = middle(&mut around.iter().map(|value| (value - median).abs()));
        if value > median + (4.0 * spread).max(1.5) {
            result[index] = true;
            last = Some(index);
        }
    }
    result
}

/// How regularly the low end strikes, 0 to 1. Any period from 0.3 to 1 second will do.
fn pulse(low: &[f32], floor: f32, total: f64) -> f64 {
    let levels: Vec<f64> = low
        .iter()
        .map(|power| f64::from(db(power + floor)))
        .collect();
    let depth = quantile(levels.clone(), 0.95) - quantile(levels.clone(), 0.2);
    let presence = low.iter().map(|power| f64::from(*power)).sum::<f64>() / total;
    let presence = share(10.0 * presence.max(1e-9).log10(), -25.0, -10.0);
    let rises: Vec<f64> = levels
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).max(0.0))
        .collect();
    // Beats rarely fall on whole frames, so spread each one over its neighbours.
    let mut strikes: Vec<f64> = (0..rises.len())
        .map(|index| {
            [1.0, 2.0, 3.0, 2.0, 1.0]
                .iter()
                .enumerate()
                .filter_map(|(at, weight)| Some(weight * rises.get((index + at).checked_sub(2)?)?))
                .sum()
        })
        .collect();
    let mean = strikes.iter().sum::<f64>() / strikes.len() as f64;
    strikes.iter_mut().for_each(|value| *value -= mean);
    let squares = |values: &[f64]| values.iter().map(|value| value * value).sum::<f64>();
    let regular = (FRAMES_PER_SECOND * 3 / 10..=FRAMES_PER_SECOND)
        .map(|lag| {
            let (early, late) = (&strikes[..strikes.len() - lag], &strikes[lag..]);
            let scale = (squares(early) * squares(late)).sqrt();
            if scale < 1e-6 {
                return 0.0;
            }
            early.iter().zip(late).map(|(a, b)| a * b).sum::<f64>() / scale
        })
        .fold(0.0, f64::max);
    share(regular, 0.2, 0.8) * share(depth, 1.0, 12.0) * presence
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, f64::consts::TAU, fs, sync::LazyLock, time::Instant};

    const RATE: u32 = 44_100;

    /// The same noise at the same time, whatever the sample rate.
    fn noise(time: f64) -> f64 {
        let mut bits = (time * 48_000.0).round() as u64;
        bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (bits ^ (bits >> 31)) as f64 / u64::MAX as f64 * 2.0 - 1.0
    }

    fn pad(time: f64) -> f64 {
        0.1 * [220.0, 277.2, 329.6]
            .map(|hz| (TAU * hz * time).sin())
            .iter()
            .sum::<f64>()
    }

    fn kick(time: f64) -> f64 {
        let beat = time % 0.5;
        0.4 * (-beat * 18.0).exp()
            * (TAU * (50.0 * beat + 3.0 * (1.0 - (-beat * 30.0).exp()))).sin()
    }

    fn sparse(time: f64) -> f64 {
        kick(time)
    }

    fn dense(time: f64) -> f64 {
        let (hat, clap, off) = (time % 0.125, (time + 0.5) % 1.0, (time + 0.25) % 0.5);
        let treble = [2300.0, 3100.0, 4700.0, 6900.0].map(|hz| (TAU * hz * time).sin());
        kick(time)
            + 0.07 * (-hat * 60.0).exp() * treble.iter().sum::<f64>()
            + 0.05 * (-clap * 25.0).exp() * treble.iter().sum::<f64>()
            + 0.12 * (-off * 8.0).exp() * (TAU * 110.0 * time).sin()
    }

    fn samples(rate: u32, seconds: f64, sound: impl Fn(f64) -> f64) -> Vec<f32> {
        (0..(f64::from(rate) * seconds) as usize)
            .map(|index| sound(index as f64 / f64::from(rate)) as f32)
            .collect()
    }

    fn measure(rate: u32, channels: usize, interleaved: &[f32]) -> Estimate {
        let mut builder = EnergyBuilder::new(f64::from(rate), channels);
        // Uneven packets, like a decoder's.
        for packet in interleaved.chunks(1153 * channels) {
            builder.push(packet, channels).unwrap();
        }
        builder.finish()
    }

    fn raw(sound: impl Fn(f64) -> f64) -> f64 {
        measure(RATE, 1, &samples(RATE, 26.0, sound)).raw.unwrap()
    }

    fn write_wave(path: &Path, rate: u32, channels: u16, interleaved: &[f32]) {
        let size = interleaved.len() as u32 * 2;
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((size + 36).to_le_bytes());
        bytes.extend(b"WAVEfmt \x10\0\0\0\x01\0");
        bytes.extend(channels.to_le_bytes());
        bytes.extend(rate.to_le_bytes());
        bytes.extend(rate.wrapping_mul(u32::from(channels) * 2).to_le_bytes());
        bytes.extend((channels * 2).to_le_bytes());
        bytes.extend(b"\x10\0data");
        bytes.extend(size.to_le_bytes());
        for sample in interleaved {
            bytes.extend(((sample * 32_767.0).round() as i16).to_le_bytes());
        }
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn denser_rhythm_scores_higher_than_sparse_and_sustained_sound() {
        let (pad, noise, sparse, dense) = (
            raw(pad),
            raw(|time| 0.2 * noise(time)),
            raw(sparse),
            raw(dense),
        );
        println!("pad {pad}, noise {noise}, sparse {sparse}, dense {dense}");
        assert!(pad < 0.2, "{pad}");
        assert!(pad < noise && noise < sparse, "{noise} {sparse}");
        assert!(sparse + 0.15 < dense, "{sparse} {dense}");
    }

    #[test]
    fn finds_the_beats_that_are_there() {
        let sparse = measure(RATE, 1, &samples(RATE, 26.0, sparse)).features;
        let onsets = sparse["onsetsPerSecond"].as_f64().unwrap();
        assert!((onsets - 2.0).abs() < 0.2, "{sparse}");
        assert!(sparse["pulse"].as_f64().unwrap() > 0.8, "{sparse}");
        let dense = measure(RATE, 1, &samples(RATE, 26.0, dense)).features;
        assert!(
            (dense["onsetsPerSecond"].as_f64().unwrap() - 8.0).abs() < 0.8,
            "{dense}"
        );
        let pad = measure(RATE, 1, &samples(RATE, 26.0, pad)).features;
        assert!(pad["onsetsPerSecond"].as_f64().unwrap() < 0.2, "{pad}");
        assert!(pad["pulse"].as_f64().unwrap() < 0.05, "{pad}");
    }

    #[test]
    fn loudness_does_not_decide() -> Result<()> {
        let directory = tempfile::tempdir()?;
        for sound in [pad, sparse, dense] {
            // Through 16-bit files, so the rounding of real audio counts as well.
            let scores = [0.5, 1.0, 2.0].map(|gain| {
                let path = directory.path().join(format!("{gain}.wav"));
                write_wave(
                    &path,
                    RATE,
                    1,
                    &samples(RATE, 25.0, |time| 0.45 * gain * sound(time)),
                );
                estimate(&path, &|| true).unwrap().unwrap().raw.unwrap()
            });
            println!("gain -6, 0, +6 dB: {scores:?}");
            for score in scores {
                assert!((score - scores[1]).abs() < 0.01, "{scores:?}");
            }
        }
        Ok(())
    }

    #[test]
    fn silence_around_the_track_does_not_count() {
        let plain = measure(RATE, 1, &samples(RATE, 26.0, dense));
        let padded = measure(
            RATE,
            1,
            &samples(RATE, 40.0, |time| {
                if (6.0..32.0).contains(&time) {
                    dense(time - 6.0)
                } else {
                    0.0
                }
            }),
        );
        assert!((plain.raw.unwrap() - padded.raw.unwrap()).abs() < 0.03);
        assert!((plain.coverage - padded.coverage).abs() < 1.0);
    }

    fn same_at(rate: u32) {
        // The same for every rate, so measured once.
        static EXPECTED: LazyLock<[f64; 3]> = LazyLock::new(|| [pad, sparse, dense].map(raw));
        for (sound, expected) in [pad, sparse, dense].into_iter().zip(*EXPECTED) {
            let other = measure(rate, 1, &samples(rate, 26.0, sound)).raw.unwrap();
            println!("{rate} Hz {other}, {RATE} Hz {expected}");
            assert!(
                (other - expected).abs() < 0.04,
                "{rate}: {other} {expected}"
            );
        }
    }

    #[test]
    fn sounds_the_same_at_48_khz() {
        same_at(48_000);
    }

    #[test]
    fn sounds_the_same_at_96_khz() {
        same_at(96_000);
    }

    #[test]
    fn sounds_the_same_at_22_khz() {
        same_at(22_050);
    }

    #[test]
    fn opposite_channels_do_not_cancel() {
        for sound in [pad, dense] {
            let mono = samples(RATE, 26.0, sound);
            let expected = measure(RATE, 1, &mono).raw.unwrap();
            for phase in [1.0, -1.0] {
                let stereo: Vec<f32> = mono.iter().flat_map(|s| [*s, phase * s]).collect();
                let stereo = measure(RATE, 2, &stereo).raw.unwrap();
                assert!(
                    (stereo - expected).abs() < 0.002,
                    "{phase}: {stereo} {expected}"
                );
            }
        }
    }

    #[test]
    fn audio_without_an_answer_says_why() {
        let reason = |samples: &[f32]| {
            let estimate = measure(RATE, 1, samples);
            assert!(estimate.raw.is_none());
            estimate.reason.unwrap()
        };
        assert_eq!(reason(&[]), "The track is silent.");
        assert_eq!(
            reason(&samples(RATE, 26.0, |_| 0.0)),
            "The track is silent."
        );
        assert_eq!(
            reason(&samples(RATE, 12.0, dense)),
            "Less than 24 seconds of sound."
        );
        assert_eq!(
            reason(&samples(RATE, 26.0, |_| f64::NAN)),
            "The audio is damaged."
        );
        assert!(measure(RATE, 1, &samples(RATE, 24.0, dense)).raw.is_some());
    }

    #[test]
    fn takes_unusual_formats() -> Result<()> {
        for (rate, channels) in [(8_000, 1), (22_050, 6), (192_000, 2)] {
            let mono = samples(rate, 25.0, dense);
            let all: Vec<f32> = mono
                .iter()
                .flat_map(|&sample| std::iter::repeat_n(sample, channels))
                .collect();
            let raw = measure(rate, channels, &all).raw;
            assert!(raw.is_some_and(|raw| raw > 0.3), "{rate} Hz: {raw:?}");
        }
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("Damaged.wav");
        write_wave(&path, 1_000_000_000, 1, &[0.1; 4096]);
        let error = estimate(&path, &|| true)
            .err()
            .context("It was accepted.")?;
        assert!(format!("{error:#}").contains("impossible sample rate"));
        Ok(())
    }

    #[test]
    fn repeats_exactly_and_stops_when_nobody_waits() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("Track.wav");
        write_wave(&path, RATE, 1, &samples(RATE, 30.0, dense));
        let first = estimate(&path, &|| true)?.unwrap();
        let second = estimate(&path, &|| true)?.unwrap();
        assert_eq!((first.raw, first.features), (second.raw, second.features));

        let packets = Cell::new(0);
        let stopped = estimate(&path, &|| {
            packets.set(packets.get() + 1);
            packets.get() < 5
        })?;
        assert!(stopped.is_none() && packets.get() < 10);

        fs::write(&path, b"not audio")?;
        assert!(estimate(&path, &|| true).is_err());
        Ok(())
    }

    /// `cargo test --release --lib energy::tests::decode_cost -- --ignored --nocapture`
    #[test]
    #[ignore = "timing"]
    fn decode_cost() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("Long.wav");
        let minute: Vec<f32> = samples(RATE, 60.0, dense)
            .iter()
            .flat_map(|s| [*s, *s])
            .collect();
        write_wave(&path, RATE, 2, &minute.repeat(10));
        let mut names = vec![path.clone()];
        // Made by hand from the WAV where FFmpeg is there. Real music is mostly compressed.
        for name in ["Long.mp3", "Long.flac", "Long.wma"] {
            let target = directory.path().join(name);
            let made = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-nostdin", "-i"])
                .arg(&path)
                .arg(&target)
                .status();
            if made.is_ok_and(|status| status.success()) {
                names.push(target);
            }
        }
        for path in names {
            let start = Instant::now();
            let score = estimate(&path, &|| true)?.unwrap().raw;
            let spent = start.elapsed().as_secs_f64() * 100.0;
            println!(
                "{:?}: {spent:.1} ms per minute of audio, {score:?}",
                path.extension()
            );
        }
        Ok(())
    }
}
