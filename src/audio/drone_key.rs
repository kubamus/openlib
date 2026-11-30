//! CPU inference for the published Drone-v2 weights and its 24-key output schema.

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{borrow::Cow, collections::HashMap, f64::consts::PI, sync::OnceLock};

// MIT weights from https://github.com/lvndry/drone/tree/2c2481ca37fae2bbded615d2cf881e3774ce95e5/weights
const WEIGHTS: &[u8] = include_bytes!("../../assets/models/drone-v2.safetensors");
const RATE: u32 = 22_050;
const HOP: usize = 4_096;
const OCTAVES: usize = 8;
const BINS_PER_OCTAVE: usize = 24;
const BINS: usize = OCTAVES * BINS_PER_OCTAVE;
const CLASSES: usize = 24;
const CHANNELS: usize = 64;
const POOL_STRIDE: usize = 8;
const C1: f64 = 32.703_195_662_574_83;

pub(super) fn detect(samples: &[f32], sample_rate: f64) -> Result<Option<String>> {
    ensure!(
        sample_rate.is_finite() && sample_rate > 0.0,
        "Invalid audio sample rate."
    );
    if samples.len() < (sample_rate / 4.0) as usize
        || !samples.iter().any(|sample| sample.abs() > 1e-5)
    {
        return Ok(None);
    }

    static MODEL: OnceLock<Result<Model, String>> = OnceLock::new();
    let model = MODEL
        .get_or_init(|| Model::load().map_err(|error| error.to_string()))
        .as_ref()
        .map_err(|error| anyhow::anyhow!("Could not load Drone-v2: {error}"))?;
    let (features, frames) = constant_q(samples, sample_rate);
    let logits = model.infer(&features, frames);
    let class = (0..CLASSES)
        .max_by(|&left, &right| logits[left].total_cmp(&logits[right]))
        .context("Drone-v2 produced no keys.")?;
    const NOTES: [&str; 12] = [
        "C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
    ];
    let mode = if class % 2 == 0 { "major" } else { "minor" };
    Ok(Some(format!("{} {mode}", NOTES[class / 2])))
}

fn constant_q(samples: &[f32], source_rate: f64) -> (Vec<f32>, usize) {
    let mut samples = if source_rate == f64::from(RATE) {
        Cow::Borrowed(samples)
    } else {
        Cow::Owned(resample(samples, source_rate / f64::from(RATE)))
    };
    let frames = (samples.len() / HOP + 1).max(POOL_STRIDE);
    let mut output = vec![0.0; frames * BINS];

    // Every octave can use the same filter bank if the audio and hop are
    // both halved. Retain the original filter length when scaling amplitude.
    let kernels = cqt_kernels();
    for octave in (0..OCTAVES).rev() {
        let factor = 1 << (OCTAVES - 1 - octave);
        let step = HOP / factor;
        let scale = (factor as f32).sqrt();
        for (frame, bins) in output.chunks_exact_mut(BINS).enumerate() {
            let at = frame * step;
            for (bin, (real, imaginary)) in kernels.iter().enumerate() {
                let start = at as isize - (real.len() / 2) as isize;
                let first = (-start).max(0) as usize;
                let end = (samples.len() as isize - start).clamp(0, real.len() as isize) as usize;
                if first >= end {
                    continue;
                }
                let audio =
                    &samples[(start + first as isize) as usize..(start + end as isize) as usize];
                let re = dot(audio, &real[first..end]);
                let im = dot(audio, &imaginary[first..end]);
                bins[octave * BINS_PER_OCTAVE + bin] = (scale * re.hypot(im)).ln_1p();
            }
        }
        if octave > 0 {
            samples = Cow::Owned(resample(&samples, 2.0));
        }
    }
    (output, frames)
}

fn cqt_kernels() -> &'static [(Vec<f32>, Vec<f32>); BINS_PER_OCTAVE] {
    static KERNELS: OnceLock<[(Vec<f32>, Vec<f32>); BINS_PER_OCTAVE]> = OnceLock::new();
    KERNELS.get_or_init(|| {
        let ratio = 2.0f64.powf(1.0 / BINS_PER_OCTAVE as f64);
        let bandwidth = (ratio * ratio - 1.0) / (ratio * ratio + 1.0);
        std::array::from_fn(|bin| {
            let frequency =
                C1 * 2.0f64.powf((OCTAVES - 1) as f64 + bin as f64 / BINS_PER_OCTAVE as f64);
            let length = f64::from(RATE) / (bandwidth * frequency);
            let size = length.ceil() as usize;
            let angular = 2.0 * PI * frequency / f64::from(RATE);
            let scale = length.sqrt() / (size as f64 / 2.0);
            (0..size)
                .map(|index| {
                    let x = index as f64;
                    let hann = (0.5 - 0.5 * (2.0 * PI * x / size as f64).cos()) * scale;
                    let (sine, cosine) = (angular * x).sin_cos();
                    ((hann * cosine) as f32, (hann * sine) as f32)
                })
                .unzip()
        })
    })
}

fn resample(samples: &[f32], step: f64) -> Vec<f32> {
    const WIDTH: usize = 48;
    const PHASES: usize = 128;
    let cutoff = 0.93 / step.max(1.0);
    // Exact 2:1 decimation only uses one phase. A phase table also supports
    // the native rates passed by the decoder without recomputing each tap.
    let phases = if step.fract() == 0.0 { 1 } else { PHASES };
    let kernels: Vec<[f32; WIDTH]> = (0..phases)
        .map(|phase| {
            let sub_sample = phase as f64 / phases as f64;
            let mut kernel = std::array::from_fn(|tap| {
                let x = tap as f64 - (WIDTH / 2 - 1) as f64 - sub_sample;
                let argument = PI * x * cutoff;
                let sinc = if argument.abs() < f64::EPSILON {
                    cutoff
                } else {
                    cutoff * argument.sin() / argument
                };
                let blackman = 0.42
                    + 0.5 * (2.0 * PI * x / WIDTH as f64).cos()
                    + 0.08 * (4.0 * PI * x / WIDTH as f64).cos();
                (sinc * blackman) as f32
            });
            let gain: f32 = kernel.iter().sum();
            kernel.iter_mut().for_each(|tap| *tap /= gain);
            kernel
        })
        .collect();
    let size = (samples.len() as f64 / step).ceil() as usize;
    (0..size)
        .map(|index| {
            let position = index as f64 * step;
            let phase = (position.fract() * phases as f64) as usize;
            let start = position as isize - (WIDTH / 2 - 1) as isize;
            let first = (-start).max(0) as usize;
            let end = (samples.len() as isize - start).clamp(0, WIDTH as isize) as usize;
            if first >= end {
                0.0
            } else {
                dot(
                    &samples[(start + first as isize) as usize..(start + end as isize) as usize],
                    &kernels[phase][first..end],
                )
            }
        })
        .collect()
}

fn dot(left: &[f32], right: &[f32]) -> f32 {
    left.iter()
        .zip(right)
        .map(|(left, right)| left * right)
        .sum()
}

#[derive(Deserialize)]
struct Tensor {
    dtype: String,
    shape: Vec<usize>,
    data_offsets: [usize; 2],
}

struct Tensors {
    index: HashMap<String, Tensor>,
    bytes: &'static [u8],
}

impl Tensors {
    fn new() -> Result<Self> {
        let length = u64::from_le_bytes(WEIGHTS[..8].try_into()?) as usize;
        let (header, bytes) = WEIGHTS[8..]
            .split_at_checked(length)
            .context("Invalid tensor header.")?;
        let mut index: HashMap<String, serde_json::Value> = serde_json::from_slice(header)?;
        index.remove("__metadata__");
        let index = index
            .into_iter()
            .map(|(name, value)| Ok((name, serde_json::from_value(value)?)))
            .collect::<Result<_>>()?;
        Ok(Self { index, bytes })
    }

    fn get(&self, name: &str, dimensions: &[usize]) -> Result<Vec<f32>> {
        let tensor = self
            .index
            .get(name)
            .with_context(|| format!("Missing tensor {name}."))?;
        ensure!(
            tensor.dtype == "F32" && tensor.shape == dimensions,
            "Invalid tensor {name}."
        );
        let [first, end] = tensor.data_offsets;
        let data = self
            .bytes
            .get(first..end)
            .with_context(|| format!("Invalid tensor {name}."))?;
        ensure!(
            data.len() == dimensions.iter().product::<usize>() * 4,
            "Invalid tensor length."
        );
        Ok(data
            .chunks_exact(4)
            .map(|value| f32::from_le_bytes(value.try_into().unwrap()))
            .collect())
    }
}

struct Conv {
    input: usize,
    output: usize,
    weights: Vec<f32>,
    bias: Vec<f32>,
}

impl Conv {
    fn load(tensors: &Tensors, index: usize, input: usize, output: usize) -> Result<Self> {
        let prefix = format!("net.{index}");
        let mut weights = tensors.get(&format!("{prefix}.weight"), &[output, input, 3, 3])?;
        let mut bias = tensors.get(&format!("{prefix}.bias"), &[output])?;
        let norm = format!("net.{}", index + 1);
        let gain = tensors.get(&format!("{norm}.weight"), &[output])?;
        let offset = tensors.get(&format!("{norm}.bias"), &[output])?;
        let mean = tensors.get(&format!("{norm}.running_mean"), &[output])?;
        let variance = tensors.get(&format!("{norm}.running_var"), &[output])?;
        for channel in 0..output {
            let scale = gain[channel] / (variance[channel] + 1e-5).sqrt();
            bias[channel] = (bias[channel] - mean[channel]) * scale + offset[channel];
            for weight in &mut weights[channel * input * 9..(channel + 1) * input * 9] {
                *weight *= scale;
            }
        }
        Ok(Self {
            input,
            output,
            weights,
            bias,
        })
    }

    fn apply(&self, map: &FeatureMap) -> FeatureMap {
        const TILE: usize = 1024;
        let positions = map.time * map.bins;
        let features = self.input * 9;
        let mut output = vec![0.0; positions * self.output];
        let mut patches = vec![0.0; TILE.min(positions) * features];
        for start in (0..positions).step_by(TILE) {
            let count = TILE.min(positions - start);
            for (offset, patch) in patches[..count * features]
                .chunks_exact_mut(features)
                .enumerate()
            {
                let position = start + offset;
                let frame = position / map.bins;
                let bin = position % map.bins;
                for (filter_bin, delta_bin) in [-1, 0, 1].into_iter().enumerate() {
                    for (filter_time, delta_time) in [-1, 0, 1].into_iter().enumerate() {
                        let source = frame
                            .checked_add_signed(delta_time)
                            .zip(bin.checked_add_signed(delta_bin))
                            .filter(|&(t, f)| t < map.time && f < map.bins);
                        let tap = filter_bin * 3 + filter_time;
                        if let Some((t, f)) = source {
                            for (channel, &value) in map.cell(t, f).iter().enumerate() {
                                patch[channel * 9 + tap] = value;
                            }
                        } else {
                            for channel in 0..self.input {
                                patch[channel * 9 + tap] = 0.0;
                            }
                        }
                    }
                }
            }
            let tile = &mut output[start * self.output..(start + count) * self.output];
            multiply(
                &patches[..count * features],
                &self.weights,
                tile,
                count,
                features,
                self.output,
            );
            for cell in tile.chunks_exact_mut(self.output) {
                for (value, bias) in cell.iter_mut().zip(&self.bias) {
                    let activated = *value + bias;
                    *value = if activated < 0.0 {
                        activated.exp_m1()
                    } else {
                        activated
                    };
                }
            }
        }
        FeatureMap {
            values: output,
            time: map.time,
            bins: map.bins,
            channels: self.output,
        }
    }
}

#[cfg(target_os = "macos")]
fn multiply(
    left: &[f32],
    right: &[f32],
    output: &mut [f32],
    rows: usize,
    features: usize,
    columns: usize,
) {
    #[link(name = "Accelerate", kind = "framework")]
    unsafe extern "C" {
        fn cblas_sgemm(
            order: i32,
            trans_a: i32,
            trans_b: i32,
            m: i32,
            n: i32,
            k: i32,
            alpha: f32,
            a: *const f32,
            lda: i32,
            b: *const f32,
            ldb: i32,
            beta: f32,
            c: *mut f32,
            ldc: i32,
        );
    }
    // CBLAS row-major (101), no transpose for patches (111) and transpose for weights (112).
    // Both shared matrices and the disjoint output have the indicated dimensions.
    unsafe {
        cblas_sgemm(
            101,
            111,
            112,
            rows as i32,
            columns as i32,
            features as i32,
            1.0,
            left.as_ptr(),
            features as i32,
            right.as_ptr(),
            features as i32,
            0.0,
            output.as_mut_ptr(),
            columns as i32,
        );
    }
}

#[cfg(not(target_os = "macos"))]
fn multiply(
    left: &[f32],
    right: &[f32],
    output: &mut [f32],
    _: usize,
    features: usize,
    columns: usize,
) {
    for (row, cells) in left
        .chunks_exact(features)
        .zip(output.chunks_exact_mut(columns))
    {
        for (weights, cell) in right.chunks_exact(features).zip(cells) {
            *cell = dot(row, weights);
        }
    }
}

struct FeatureMap {
    values: Vec<f32>,
    time: usize,
    bins: usize,
    channels: usize,
}

impl FeatureMap {
    fn cell(&self, frame: usize, bin: usize) -> &[f32] {
        let index = (frame * self.bins + bin) * self.channels;
        &self.values[index..index + self.channels]
    }

    fn max_pool(&self) -> Self {
        let time = self.time / 2;
        let bins = self.bins / 2;
        let mut values = Vec::with_capacity(time * bins * self.channels);
        for frame in 0..time {
            for bin in 0..bins {
                let top_left = self.cell(frame * 2, bin * 2);
                let top_right = self.cell(frame * 2, bin * 2 + 1);
                let bottom_left = self.cell(frame * 2 + 1, bin * 2);
                let bottom_right = self.cell(frame * 2 + 1, bin * 2 + 1);
                values.extend((0..self.channels).map(|channel| {
                    top_left[channel]
                        .max(top_right[channel])
                        .max(bottom_left[channel])
                        .max(bottom_right[channel])
                }));
            }
        }
        Self {
            values,
            time,
            bins,
            channels: self.channels,
        }
    }
}

struct Model {
    convolution: [Conv; 6],
    weights: Vec<f32>,
    bias: Vec<f32>,
}

impl Model {
    fn load() -> Result<Self> {
        let tensors = Tensors::new()?;
        Ok(Self {
            convolution: [
                Conv::load(&tensors, 0, 1, 16)?,
                Conv::load(&tensors, 3, 16, 16)?,
                Conv::load(&tensors, 7, 16, 32)?,
                Conv::load(&tensors, 10, 32, 32)?,
                Conv::load(&tensors, 14, 32, CHANNELS)?,
                Conv::load(&tensors, 17, CHANNELS, CHANNELS)?,
            ],
            weights: tensors.get("head.weight", &[CLASSES, CHANNELS * BINS_PER_OCTAVE])?,
            bias: tensors.get("head.bias", &[CLASSES])?,
        })
    }

    fn infer(&self, features: &[f32], frames: usize) -> [f32; CLASSES] {
        const CHUNK: usize = 384;
        // Three blocks of two padded convolutions and a 2x2 pool see
        // 36 input frames. The overlap preserves the interior results.
        const OVERLAP: usize = 24;
        let mut pooled = [0.0; CHANNELS * BINS_PER_OCTAVE];
        let pooled_frames = frames / POOL_STRIDE;
        let whole_frames = pooled_frames * POOL_STRIDE;
        for start in (0..whole_frames).step_by(CHUNK) {
            let end = (start + CHUNK).min(whole_frames);
            let from = start.saturating_sub(OVERLAP);
            let to = (end + OVERLAP).min(frames);
            let mut map = FeatureMap {
                values: features[from * BINS..to * BINS].to_vec(),
                time: to - from,
                bins: BINS,
                channels: 1,
            };
            for block in self.convolution.chunks_exact(2) {
                map = block[1].apply(&block[0].apply(&map)).max_pool();
            }
            for frame in (start - from) / POOL_STRIDE..(end - from) / POOL_STRIDE {
                for bin in 0..map.bins {
                    for (channel, &value) in map.cell(frame, bin).iter().enumerate() {
                        pooled[channel * map.bins + bin] += value;
                    }
                }
            }
        }
        for value in &mut pooled {
            *value /= pooled_frames as f32;
        }
        std::array::from_fn(|class| {
            let weights = &self.weights[class * pooled.len()..(class + 1) * pooled.len()];
            dot(weights, &pooled) + self.bias[class]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predicts_key_with_bundled_weights_and_skips_silence() -> Result<()> {
        let rate = f64::from(RATE);
        let mut samples = vec![0.0; RATE as usize * 20];
        assert_eq!(detect(&samples, rate)?, None);

        for (index, sample) in samples.iter_mut().enumerate() {
            let time = index as f64 / rate;
            let chord = [[0, 3, 7], [5, 8, 12], [7, 10, 14], [0, 3, 7]][(time / 5.0) as usize];
            let volume = 0.1 * (1.0 - (time % 0.5) * 1.3);
            *sample = chord
                .into_iter()
                .flat_map(|note| [note + 36, note + 48])
                .map(|note| {
                    let frequency = 440.0 * 2.0_f64.powf(f64::from(note - 69) / 12.0);
                    (1..=7)
                        .map(|harmonic| {
                            (2.0 * PI * frequency * f64::from(harmonic) * time).sin() * volume
                                / f64::from(harmonic * harmonic)
                        })
                        .sum::<f64>()
                })
                .sum::<f64>() as f32;
        }

        assert_eq!(detect(&samples, rate)?.as_deref(), Some("C minor"));
        Ok(())
    }
}
