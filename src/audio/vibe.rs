//! What a track sounds like, as one vector from the CLAP audio model. Up to six windows of
//! ten seconds are heard, spread over the track. See `crate::vibe_model` for the model file.
//!
//! The numbers the model is fed have to match what it was trained on (transformers'
//! `ClapFeatureExtractor`), so none of the constants here are free to change.

use super::{DecodePurpose, decode_while, mono, region::Kernel};
use crate::vibe_model;
use anyhow::{Context, Result, bail, ensure};
use rten::{Model, ValueView};
use rten_tensor::{AsView, Layout};
use rustfft::num_complex::Complex32;
use sha2::{Digest, Sha256};
use std::{
    f64::consts::TAU,
    fs,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, PoisonError},
};

/// Goes up when the vector of the same audio changes.
pub(crate) const EXTRACTOR: i64 = 1;
pub(crate) const DIMENSIONS: usize = 512;

pub(crate) struct Sound {
    /// The plain mean of the unit-length embeddings of the windows.
    pub(crate) vector: Vec<f32>,
    /// Seconds listened to.
    pub(crate) coverage: f64,
}

const RATE: u32 = 48_000;
const WINDOW_SECONDS: u32 = 10;
const WINDOW: usize = (RATE * WINDOW_SECONDS) as usize;
const MAX_WINDOWS: u64 = 6;
/// Mean square below which a window is silence, about -70 dBFS.
const SILENCE: f64 = 1e-7;

const FFT: usize = 1024;
const HOP: usize = 480;
const FRAMES: usize = WINDOW / HOP + 1;
const BANDS: usize = 64;
const LOWEST_HZ: f64 = 50.0;
const HIGHEST_HZ: f64 = 14_000.0;
const MODEL_FRAMES: usize = 1024;

const NOT_INSTALLED: &str = "The vibe model is not installed. Download it first.";
const DAMAGED: &str = "The vibe model file is damaged. Remove it and download it again.";

// One model for all tracks; holding the lock also serialises loading and inference.
static MODEL: Mutex<Option<(PathBuf, Model)>> = Mutex::new(None);

/// Ok(None) if `wanted` turned false. Err where the audio cannot be read, is silent or
/// shorter than 10 s, or the model is not installed.
pub(crate) fn listen(
    path: &Path,
    model: &Path,
    wanted: &dyn Fn() -> bool,
) -> Result<Option<Sound>> {
    ensure!(model.is_file(), NOT_INSTALLED);
    let Some(windows) = windows(path, wanted)? else {
        return Ok(None);
    };
    let mut loaded = MODEL
        .lock()
        .map_err(|_| anyhow::anyhow!("The vibe analysis worker stopped."))?;
    let mut sum = vec![0.0_f32; DIMENSIONS];
    for window in &windows {
        if !wanted() {
            return Ok(None);
        }
        let embedding = embed(load(&mut loaded, model)?, model_input(window))?;
        for (total, value) in sum.iter_mut().zip(embedding) {
            *total += value;
        }
    }
    let count = windows.len() as f32;
    Ok(wanted().then(|| Sound {
        vector: sum.into_iter().map(|total| total / count).collect(),
        coverage: f64::from(count) * f64::from(WINDOW_SECONDS),
    }))
}

/// Drops the loaded model, 300 MB, once a batch is over.
pub(crate) fn release() {
    *MODEL.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

/// The windows with sound in them, mono at 48 kHz. `None` if no longer wanted.
fn windows(path: &Path, wanted: &dyn Fn() -> bool) -> Result<Option<Vec<Vec<f32>>>> {
    let Some(mut heard) = collect(path, None, wanted)? else {
        return Ok(None);
    };
    // The windows were placed by the length in the header. Where that was missing or wrong,
    // the length is now known and a second decode puts them right.
    if !heard.placed_well() {
        let Some(again) = collect(path, Some(heard.count), wanted)? else {
            return Ok(None);
        };
        heard = again;
    }
    heard.finish(wanted)
}

fn collect(
    path: &Path,
    frames: Option<u64>,
    wanted: &dyn Fn() -> bool,
) -> Result<Option<Collector>> {
    match decode_while(path, DecodePurpose::Vibe { frames }, wanted) {
        Ok(audio) => {
            let heard = audio.vibe.context("The decoder returned no audio.")?;
            Ok(wanted().then_some(heard))
        }
        Err(_) if !wanted() => Ok(None),
        Err(error) => Err(error.context("Could not read the audio of this track.")),
    }
}

/// Where the windows start, in frames at 48 kHz, in a track of `frames` frames at `rate`.
fn starts(frames: u64, rate: u32) -> Vec<i64> {
    let length = frames as f64 * f64::from(RATE) / f64::from(rate);
    // A short track takes fewer windows, so that they do not overlap.
    let count = ((length / WINDOW as f64) as u64).clamp(1, MAX_WINDOWS);
    (0..count)
        .map(|index| {
            let centre = (index as f64 + 0.5) * length / count as f64;
            let latest = (length - WINDOW as f64).max(0.0);
            (centre - WINDOW as f64 / 2.0).clamp(0.0, latest).round() as i64
        })
        .collect()
}

struct Part {
    /// Its first frame at 48 kHz.
    first: i64,
    /// The source frames it is made from.
    from: u64,
    to: u64,
    samples: Vec<f32>,
}

/// Keeps only what the windows are made from, so a two-hour track costs no more than a short
/// one.
pub(super) struct Collector {
    rate: u32,
    expected: Option<u64>,
    /// Source frames heard so far.
    count: u64,
    kernel: Option<Kernel>,
    parts: Vec<Part>,
}

impl Collector {
    /// `expected` is the length in source frames, if anyone knows it.
    pub(super) fn new(rate: u32, expected: Option<u64>) -> Self {
        let kernel = (rate != RATE).then(|| Kernel::new(rate));
        // Frames the resampler looks at on each side.
        let reach = kernel.as_ref().map_or(0, Kernel::reach) as u64;
        let source = |frame: i64| frame as u64 * u64::from(rate) / u64::from(RATE);
        // Longer tracks are cut off by the decoder.
        let limit = u64::from(rate) * u64::from(super::MAX_ANALYSIS_SECONDS);
        let parts = expected
            .map(|frames| starts(frames.min(limit), rate))
            .unwrap_or_default()
            .into_iter()
            .map(|first| Part {
                first,
                from: source(first).saturating_sub(reach),
                to: source(first + WINDOW as i64) + reach + 2,
                samples: Vec::new(),
            })
            .collect();
        Self {
            rate,
            expected: expected.map(|frames| frames.min(limit)),
            count: 0,
            kernel,
            parts,
        }
    }

    pub(super) fn push(&mut self, interleaved: &[f32], channels: usize) {
        let start = self.count;
        let end = start + (interleaved.len() / channels) as u64;
        for part in &mut self.parts {
            let (from, to) = (part.from.max(start), part.to.min(end));
            if from < to {
                let range = (from - start) as usize * channels..(to - start) as usize * channels;
                part.samples
                    .extend(interleaved[range].chunks_exact(channels).map(mono));
            }
        }
        self.count = end;
    }

    /// Whether the windows are within half a second of where the real length puts them.
    fn placed_well(&self) -> bool {
        let Some(expected) = self.expected else {
            return false;
        };
        let (planned, real) = (starts(expected, self.rate), starts(self.count, self.rate));
        planned.len() == real.len()
            && planned
                .iter()
                .zip(&real)
                .all(|(a, b)| a.abs_diff(*b) <= u64::from(RATE / 2))
    }

    fn finish(self, wanted: &dyn Fn() -> bool) -> Result<Option<Vec<Vec<f32>>>> {
        ensure!(
            self.count >= u64::from(self.rate) * u64::from(WINDOW_SECONDS),
            "The track is shorter than 10 seconds."
        );
        let mut windows = Vec::new();
        for part in self.parts {
            if !wanted() {
                return Ok(None);
            }
            let window: Vec<f32> = match &self.kernel {
                None => {
                    let mut samples = part.samples;
                    samples.drain(..(part.first as u64 - part.from) as usize);
                    samples.resize(WINDOW, 0.0);
                    samples
                }
                Some(kernel) => (part.first..part.first + WINDOW as i64)
                    .map(|frame| {
                        // Whole numbers, so that the position never drifts.
                        let position = frame * i64::from(self.rate);
                        let fraction = (position % i64::from(RATE)) as f64 / f64::from(RATE);
                        let index = position / i64::from(RATE) - part.from as i64;
                        kernel.at(&part.samples, index, fraction)
                    })
                    .collect(),
            };
            let power: f64 = window.iter().map(|x| f64::from(*x).powi(2)).sum();
            if power / WINDOW as f64 > SILENCE {
                windows.push(window);
            }
        }
        if windows.is_empty() {
            bail!("The track is silent.");
        }
        Ok(Some(windows))
    }
}

/// The weights of one mel band, over the bins from `first` on.
struct Filter {
    first: usize,
    weights: Vec<f64>,
}

/// Slaney's mel scale with its area normalisation, as librosa and transformers have it.
static FILTERS: LazyLock<Vec<Filter>> = LazyLock::new(|| {
    // Linear to 1000 Hz, logarithmic from there.
    let step = 6.4_f64.ln() / 27.0;
    let mel = |hz: f64| {
        if hz < 1000.0 {
            3.0 * hz / 200.0
        } else {
            15.0 + (hz / 1000.0).ln() / step
        }
    };
    let hz = |mel: f64| {
        if mel < 15.0 {
            200.0 * mel / 3.0
        } else {
            1000.0 * (step * (mel - 15.0)).exp()
        }
    };
    let (low, high) = (mel(LOWEST_HZ), mel(HIGHEST_HZ));
    let edges: Vec<f64> = (0..BANDS + 2)
        .map(|index| hz(low + (high - low) * index as f64 / (BANDS + 1) as f64))
        .collect();
    edges
        .windows(3)
        .map(|edge| {
            let (left, centre, right) = (edge[0], edge[1], edge[2]);
            let weights: Vec<(usize, f64)> = (0..=FFT / 2)
                .filter_map(|bin| {
                    let at = bin as f64 * f64::from(RATE) / FFT as f64;
                    let weight =
                        ((at - left) / (centre - left)).min((right - at) / (right - centre));
                    (weight > 0.0).then(|| (bin, weight * 2.0 / (right - left)))
                })
                .collect();
            Filter {
                first: weights.first().map_or(0, |(bin, _)| *bin),
                weights: weights.into_iter().map(|(_, weight)| weight).collect(),
            }
        })
        .collect()
});

/// The log-mel spectrogram of one window: `FRAMES` rows of `BANDS`, in decibels.
fn log_mel(samples: &[f32]) -> Vec<f32> {
    assert_eq!(samples.len(), WINDOW);
    let hann: Vec<f32> = (0..FFT)
        .map(|index| (0.5 - 0.5 * (TAU * index as f64 / FFT as f64).cos()) as f32)
        .collect();
    let fft = openlib_dsp::forward_fft(FFT);
    let mut spectrum = vec![Complex32::default(); FFT];
    let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
    let mut power = [0.0_f64; FFT / 2 + 1];
    let mut output = Vec::with_capacity(FRAMES * BANDS);
    let last = WINDOW as isize - 1;
    for frame in 0..FRAMES {
        // Frames are centred on their hop, and the ends of the window are mirrored.
        let start = (frame * HOP) as isize - (FFT / 2) as isize;
        for ((bin, weight), at) in spectrum.iter_mut().zip(&hann).zip(start..) {
            let at = at.abs();
            let at = if at > last { 2 * last - at } else { at };
            *bin = Complex32::new(samples[at as usize] * weight, 0.0);
        }
        fft.process_with_scratch(&mut spectrum, &mut scratch);
        for (power, bin) in power.iter_mut().zip(&spectrum) {
            *power = f64::from(bin.re).powi(2) + f64::from(bin.im).powi(2);
        }
        output.extend(FILTERS.iter().map(|filter| {
            let sum: f64 = filter
                .weights
                .iter()
                .zip(&power[filter.first..])
                .map(|(weight, power)| weight * power)
                .sum();
            (10.0 * sum.max(1e-10).log10()) as f32
        }));
    }
    output
}

/// The spectrogram stretched in time from 1001 to 1024 frames, bicubic as PyTorch does it
/// with `align_corners`.
///
/// The model begins with that very resize, but rten silently does a linear one where the
/// model asks for a cubic one (cosine 0.96 against the reference). Given 1024 frames the
/// resize inside the model changes nothing, and the result is exact (cosine 1.00000).
fn stretch(spectrogram: &[f32]) -> Vec<f32> {
    const A: f64 = -0.75;
    let near = |x: f64| ((A + 2.0) * x - (A + 3.0)) * x * x + 1.0;
    let far = |x: f64| (((x - 5.0) * x + 8.0) * x - 4.0) * A;
    let rows = spectrogram.len() / BANDS;
    let mut output = Vec::with_capacity(MODEL_FRAMES * BANDS);
    for frame in 0..MODEL_FRAMES {
        let position = frame as f64 * (rows - 1) as f64 / (MODEL_FRAMES - 1) as f64;
        let below = position as usize;
        let t = position - below as f64;
        let weights = [far(t + 1.0), near(t), near(1.0 - t), far(2.0 - t)];
        let around = [
            below.saturating_sub(1),
            below,
            (below + 1).min(rows - 1),
            (below + 2).min(rows - 1),
        ];
        output.extend((0..BANDS).map(|band| {
            around
                .iter()
                .zip(weights)
                .map(|(row, weight)| f64::from(spectrogram[row * BANDS + band]) * weight)
                .sum::<f64>() as f32
        }));
    }
    output
}

fn model_input(window: &[f32]) -> Vec<f32> {
    stretch(&log_mel(window))
}

/// The model, loaded if it is not yet. The bytes that are parsed are the bytes that were
/// checked, so a file changed on disk is never run.
fn load<'a>(cached: &'a mut Option<(PathBuf, Model)>, path: &Path) -> Result<&'a Model> {
    if cached.as_ref().is_none_or(|(loaded, _)| loaded != path) {
        // Never two models in memory.
        *cached = None;
        let size = fs::metadata(path).context(NOT_INSTALLED)?.len();
        ensure!(size == vibe_model::SIZE, DAMAGED);
        let bytes = fs::read(path).context(DAMAGED)?;
        ensure!(
            format!("{:x}", Sha256::digest(&bytes)) == vibe_model::SHA256,
            DAMAGED
        );
        let model = Model::load(bytes).context("Could not load the vibe model.")?;
        *cached = Some((path.to_path_buf(), model));
    }
    Ok(&cached.as_ref().expect("loaded vibe model").1)
}

/// The unit-length embedding of one window.
fn embed(model: &Model, input: Vec<f32>) -> Result<Vec<f32>> {
    let failed = "The vibe model could not listen to this track.";
    let input_id = model.node_id("input_features").context(failed)?;
    let &output_id = model.output_ids().first().context(failed)?;
    let shape = [1, 1, MODEL_FRAMES, BANDS];
    let view = ValueView::from_shape(shape, input.as_slice()).context(failed)?;
    let [output] = model
        .run_n(vec![(input_id, view.into())], [output_id], None)
        .context(failed)?;
    let output = output.into_tensor::<f32>().context(failed)?;
    ensure!(output.shape() == [1, DIMENSIONS], failed);
    let mut vector = output.to_vec();
    let length = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
    ensure!(length.is_finite() && length > 0.0, failed);
    vector.iter_mut().for_each(|value| *value /= length);
    Ok(vector)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, io::Write, time::Instant};

    /// The signal the reference features and embedding were made from.
    fn synthetic(time: f64) -> f32 {
        let gate = ((4.0 * time).floor() as i64 % 2) as f64;
        (0.3 * (TAU * 220.0 * time).sin()
            + 0.2 * (TAU * 3000.0 * time).sin() * gate
            + 0.1 * (TAU * (100.0 * time + 400.0 * time * time)).sin()) as f32
    }

    fn samples(rate: u32, seconds: f64, sound: impl Fn(f64) -> f32) -> Vec<f32> {
        (0..(f64::from(rate) * seconds).round() as usize)
            .map(|index| sound(index as f64 / f64::from(rate)))
            .collect()
    }

    /// 32-bit float PCM, so that nothing is rounded on the way.
    fn write_wave(path: &Path, rate: u32, channels: u16, interleaved: &[f32]) -> Result<()> {
        let size = interleaved.len() as u32 * 4;
        let mut file = std::io::BufWriter::new(fs::File::create(path)?);
        file.write_all(b"RIFF")?;
        file.write_all(&(size + 36).to_le_bytes())?;
        file.write_all(b"WAVEfmt \x10\0\0\0\x03\0")?;
        file.write_all(&channels.to_le_bytes())?;
        file.write_all(&rate.to_le_bytes())?;
        file.write_all(&(rate * u32::from(channels) * 4).to_le_bytes())?;
        file.write_all(&(channels * 4).to_le_bytes())?;
        file.write_all(b"\x20\0data")?;
        file.write_all(&size.to_le_bytes())?;
        for sample in interleaved {
            file.write_all(&sample.to_le_bytes())?;
        }
        file.flush()?;
        Ok(())
    }

    fn floats(bytes: &[u8]) -> Vec<f32> {
        bytes
            .chunks_exact(4)
            .map(|four| f32::from_le_bytes(four.try_into().unwrap()))
            .collect()
    }

    fn cosine(a: &[f32], b: &[f32]) -> f64 {
        let dot = |a: &[f32], b: &[f32]| {
            a.iter()
                .zip(b)
                .map(|(a, b)| f64::from(*a) * f64::from(*b))
                .sum::<f64>()
        };
        dot(a, b) / (dot(a, a) * dot(b, b)).sqrt()
    }

    /// The model file for the tests that need it.
    fn model() -> Option<PathBuf> {
        let model = std::env::var_os("OPENLIB_VIBE_MODEL").map(PathBuf::from);
        if model.is_none() {
            println!("Skipped: OPENLIB_VIBE_MODEL names no model file.");
        }
        model
    }

    #[test]
    fn features_match_the_reference() {
        // Frames 0, 100, ... 1000 of transformers' features of the same signal.
        let reference = floats(include_bytes!("fixtures/vibe-logmel.f32"));
        let features = log_mel(&samples(RATE, 10.0, synthetic));
        assert_eq!(features.len(), FRAMES * BANDS);
        assert_eq!(reference.len(), 11 * BANDS);
        let worst = features
            .chunks_exact(BANDS)
            .step_by(100)
            .flatten()
            .zip(&reference)
            .filter(|(_, reference)| **reference > -60.0)
            .map(|(ours, reference)| (ours - reference).abs())
            .fold(0.0, f32::max);
        println!("largest difference {worst} dB");
        assert!(worst < 0.05, "{worst}");
    }

    #[test]
    fn stretching_keeps_the_ends_and_a_steady_slope() {
        let ramp: Vec<f32> = (0..FRAMES)
            .flat_map(|frame| [frame as f32; BANDS])
            .collect();
        let stretched = stretch(&ramp);
        assert_eq!(stretched.len(), MODEL_FRAMES * BANDS);
        assert_eq!(stretched[0], 0.0);
        assert_eq!(stretched[(MODEL_FRAMES - 1) * BANDS], 1000.0);
        // With a = -0.75 a ramp bends a little between frames, never by a tenth of one.
        for (frame, row) in stretched
            .chunks_exact(BANDS)
            .enumerate()
            .take(1000)
            .skip(10)
        {
            let expected = frame as f32 * 1000.0 / 1023.0;
            assert!((row[0] - expected).abs() < 0.1, "{frame}: {}", row[0]);
        }
    }

    #[test]
    fn windows_are_spread_over_the_track() {
        let seconds = |length: u64| -> Vec<f64> {
            starts(length * 48_000, 48_000)
                .iter()
                .map(|start| *start as f64 / 48_000.0)
                .collect()
        };
        assert_eq!(seconds(10), [0.0]);
        assert_eq!(seconds(19), [4.5]);
        assert_eq!(seconds(30), [0.0, 10.0, 20.0]);
        assert_eq!(seconds(60), [0.0, 10.0, 20.0, 30.0, 40.0, 50.0]);
        assert_eq!(seconds(240), [15.0, 55.0, 95.0, 135.0, 175.0, 215.0]);
    }

    #[test]
    fn reads_the_windows_from_a_file() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("Track.wav");
        // Each second has its own level, and the two sides differ.
        let level = |time: f64| (time.floor() as f32 + 1.0) / 100.0;
        let frames: Vec<f32> = samples(48_000, 90.0, level)
            .into_iter()
            .flat_map(|sample| [sample * 1.5, sample * 0.5])
            .collect();
        write_wave(&path, 48_000, 2, &frames)?;
        let windows = windows(&path, &|| true)?.context("cancelled")?;
        assert_eq!(windows.len(), 6);
        for (index, window) in windows.iter().enumerate() {
            // Centred at (i + 0.5) / 6 of 90 s: from 2.5 s, 17.5 s and so on.
            assert_eq!(window.len(), WINDOW);
            assert_eq!(window[0], level(2.5 + 15.0 * index as f64));
            assert_eq!(window[WINDOW - 1], level(12.4 + 15.0 * index as f64));
        }
        Ok(())
    }

    #[test]
    fn a_wrong_length_in_the_header_still_places_the_windows() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let (whole, cut) = (folder.path().join("a.wav"), folder.path().join("b.wav"));
        let ramp = |time: f64| (time / 100.0) as f32;
        write_wave(&whole, 48_000, 1, &samples(48_000, 30.0, ramp))?;
        write_wave(&cut, 48_000, 1, &samples(48_000, 90.0, ramp))?;
        // The header still says 90 seconds.
        fs::File::options()
            .write(true)
            .open(&cut)?
            .set_len(fs::metadata(&whole)?.len())?;
        let expected = windows(&whole, &|| true)?.context("cancelled")?;
        let found = windows(&cut, &|| true)?.context("cancelled")?;
        assert_eq!(found.len(), 3);
        assert!(found == expected);
        // Nothing to go by at all.
        let mut unknown = Collector::new(48_000, None);
        unknown.push(&[0.5; 1000], 1);
        assert!(!unknown.placed_well());
        Ok(())
    }

    #[test]
    fn resampling_keeps_the_treble() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("Track.wav");
        for rate in [44_100, 96_000, 32_000] {
            let tone = |time: f64| (0.5 * (TAU * 14_000.0 * time).sin()) as f32;
            write_wave(&path, rate, 1, &samples(rate, 12.0, tone))?;
            let windows = windows(&path, &|| true)?.context("cancelled")?;
            // The window starts at 1 s.
            let worst = windows[0]
                .iter()
                .enumerate()
                .map(|(index, sample)| (sample - tone(1.0 + index as f64 / 48_000.0)).abs())
                .fold(0.0, f32::max);
            println!("{rate} Hz: largest error at 14 kHz {worst}");
            assert!(worst < 0.005, "{rate}: {worst}");
        }
        Ok(())
    }

    #[test]
    fn hears_what_needs_ffmpeg() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let (wave, opus) = (folder.path().join("a.wav"), folder.path().join("a.opus"));
        write_wave(&wave, 48_000, 1, &samples(48_000, 12.0, synthetic))?;
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin", "-i"])
            .arg(&wave)
            .arg(&opus)
            .status();
        if !made.is_ok_and(|status| status.success()) {
            println!("Skipped: no FFmpeg to make an Opus file with.");
            return Ok(());
        }
        let windows = windows(&opus, &|| true)?.context("cancelled")?;
        assert_eq!(windows.len(), 1);
        Ok(())
    }

    #[test]
    fn audio_that_cannot_be_heard_says_why() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("Track.wav");
        let reason = |path: &Path| format!("{:#}", windows(path, &|| true).unwrap_err());
        write_wave(&path, 44_100, 1, &samples(44_100, 9.9, synthetic))?;
        assert_eq!(reason(&path), "The track is shorter than 10 seconds.");
        write_wave(&path, 44_100, 1, &samples(44_100, 30.0, |_| 0.0))?;
        assert_eq!(reason(&path), "The track is silent.");
        // Silent windows are left out.
        let late = |time: f64| if time < 20.0 { 0.0 } else { synthetic(time) };
        write_wave(&path, 44_100, 1, &samples(44_100, 30.0, late))?;
        assert_eq!(windows(&path, &|| true)?.context("cancelled")?.len(), 1);
        fs::write(&path, b"not audio")?;
        assert!(reason(&path).starts_with("Could not read the audio of this track."));
        let missing = listen(&path, &folder.path().join("none.onnx"), &|| true);
        assert_eq!(
            missing.err().context("accepted")?.to_string(),
            NOT_INSTALLED
        );
        Ok(())
    }

    #[test]
    fn stops_when_nobody_waits() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("Track.wav");
        write_wave(&path, 44_100, 1, &samples(44_100, 30.0, synthetic))?;
        let asked = Cell::new(0);
        let stopped = windows(&path, &|| {
            asked.set(asked.get() + 1);
            asked.get() < 5
        })?;
        assert!(stopped.is_none() && asked.get() < 10);
        Ok(())
    }

    #[test]
    fn refuses_a_model_that_is_not_the_one() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("model.onnx");
        // The right size, so that only the hash can tell.
        fs::File::create(&path)?.set_len(vibe_model::SIZE)?;
        let error = load(&mut None, &path).err().context("accepted")?;
        assert_eq!(error.to_string(), DAMAGED);
        Ok(())
    }

    #[test]
    fn the_model_hears_what_the_reference_heard() -> Result<()> {
        let Some(path) = model() else {
            return Ok(());
        };
        let reference = floats(include_bytes!("fixtures/vibe-embedding.f32"));
        let signal = samples(RATE, 10.0, synthetic);
        let mut loaded = None;
        let ours = embed(load(&mut loaded, &path)?, model_input(&signal))?;
        let similarity = cosine(&ours, &reference);
        println!("cosine against the reference {similarity:.6}");
        assert!(similarity > 0.9995, "{similarity}");

        // Through files and the whole path, at both rates.
        let folder = tempfile::tempdir()?;
        let (high, low) = (folder.path().join("48.wav"), folder.path().join("44.wav"));
        write_wave(&high, RATE, 1, &signal)?;
        let stereo: Vec<f32> = samples(44_100, 10.0, synthetic)
            .into_iter()
            .flat_map(|sample| [sample, sample])
            .collect();
        write_wave(&low, 44_100, 2, &stereo)?;
        let listen = |file: &Path| listen(file, &path, &|| true);
        let high = listen(&high)?.context("cancelled")?;
        let low = listen(&low)?.context("cancelled")?;
        assert_eq!(high.coverage, 10.0);
        println!(
            "cosine of the 48 kHz file against the reference {:.6}, of the 44.1 kHz stereo file \
             against the 48 kHz one {:.6}",
            cosine(&high.vector, &reference),
            cosine(&low.vector, &high.vector)
        );
        assert!(cosine(&high.vector, &reference) > 0.9995);
        assert!(cosine(&low.vector, &high.vector) > 0.999);
        release();
        Ok(())
    }

    /// `OPENLIB_VIBE_MODEL=... cargo test --release --lib vibe::tests::listening_cost --
    /// --ignored --nocapture`
    #[test]
    #[ignore = "timing"]
    fn listening_cost() -> Result<()> {
        let Some(model) = model() else {
            return Ok(());
        };
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("Four minutes.wav");
        let stereo: Vec<f32> = samples(44_100, 240.0, |time| synthetic(time % 10.0))
            .into_iter()
            .flat_map(|sample| [sample, sample])
            .collect();
        write_wave(&path, 44_100, 2, &stereo)?;
        drop(stereo);
        for run in ["first, with loading", "second"] {
            let started = Instant::now();
            windows(&path, &|| true)?;
            let decoded = started.elapsed().as_secs_f64();
            let started = Instant::now();
            let sound = listen(&path, &model, &|| true)?.context("cancelled")?;
            println!(
                "{run}: {:.2} s for the track, of which decoding {decoded:.2} s, {} s heard",
                started.elapsed().as_secs_f64(),
                sound.coverage
            );
        }
        release();
        Ok(())
    }
}
