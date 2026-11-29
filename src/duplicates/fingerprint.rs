use crate::{
    audio::{fingerprint_samples, media_file_signature},
    library::FileSignature,
};
use rayon::prelude::*;
use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use serde_json::Value;
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
};

const FFT_SIZE: usize = 1024;
const HOP_SIZE: usize = FFT_SIZE / 2;
const SAMPLE_RATE: f64 = 4096.0;
const FRAMES_PER_SECOND: f64 = SAMPLE_RATE / HOP_SIZE as f64;
const MAX_WINDOW_FRAMES: usize = 96;
const ALIGNMENT_FRAMES: usize = 4;
const BANDS: [usize; 13] = [8, 14, 22, 32, 46, 66, 92, 130, 178, 232, 292, 354, 442];
const MAX_CACHED_SIGNATURES: usize = 4096;
type Frame = [u8; BANDS.len() - 1];

static FFT: LazyLock<Arc<dyn Fft<f32>>> =
    LazyLock::new(|| FftPlanner::new().plan_fft_forward(FFT_SIZE));
static WEIGHTS: LazyLock<[f32; FFT_SIZE]> = LazyLock::new(|| {
    std::array::from_fn(|index| {
        (std::f32::consts::PI * index as f32 / FFT_SIZE as f32)
            .sin()
            .powi(2)
    })
});
// Decoding takes more memory than signatures. Bound concurrency across all scans.
static POOL: LazyLock<Option<rayon::ThreadPool>> =
    LazyLock::new(|| rayon::ThreadPoolBuilder::new().num_threads(3).build().ok());

struct Signature {
    duration: f64,
    windows: [Vec<Frame>; 3],
}

fn spectrum(samples: &[f32], rate: f64, frame: usize, scratch: &mut [Complex32]) -> Frame {
    let samples_per_point = rate / SAMPLE_RATE;
    let start = frame * HOP_SIZE;
    let mut buffer = std::array::from_fn::<_, FFT_SIZE, _>(|index| {
        let from = ((start + index) as f64 * samples_per_point) as usize;
        let to = (((start + index + 1) as f64 * samples_per_point) as usize)
            .max(from + 1)
            .min(samples.len());
        let sample = samples.get(from..to).unwrap_or_default();
        let mean = sample.iter().sum::<f32>() / sample.len().max(1) as f32;
        Complex32::new(mean * WEIGHTS[index], 0.0)
    });
    FFT.process_with_scratch(&mut buffer, scratch);
    let mut bands = [0.; BANDS.len() - 1];
    for (index, bins) in BANDS.windows(2).enumerate() {
        let power = buffer[bins[0]..bins[1]]
            .iter()
            .map(Complex32::norm_sqr)
            .sum::<f32>();
        bands[index] = power.sqrt();
    }
    let total: f32 = bands.iter().sum();
    if total < 0.05 {
        return [0; BANDS.len() - 1];
    }
    bands.map(|value| (255.0 * value / total).round() as u8)
}

fn distance(left: &Frame, right: &Frame) -> u32 {
    left.iter()
        .zip(right)
        .map(|(left, right)| u32::from(left.abs_diff(*right)))
        .sum()
}

impl Signature {
    fn new(samples: &[f32], rate: f64, duration: f64) -> Option<Self> {
        let total = ((samples.len() as f64 / rate * FRAMES_PER_SECOND) as usize).saturating_sub(1);
        if total < 96 || !duration.is_finite() {
            return None;
        }
        let count = MAX_WINDOW_FRAMES.min(total / 3);
        let mut scratch = vec![Complex32::default(); FFT.get_inplace_scratch_len()];
        let windows = [0, (total - count) / 2, total - count].map(|start| {
            (start..start + count)
                .map(|frame| spectrum(samples, rate, frame, &mut scratch))
                .collect::<Vec<_>>()
        });
        // Silence and near-stationary signals lack enough evidence to identify a recording.
        let informative = windows
            .iter()
            .filter(|window| {
                let sounding = window
                    .iter()
                    .filter(|frame| frame.iter().any(|value| *value > 0))
                    .count();
                let varying = window
                    .windows(2)
                    .filter(|frames| distance(&frames[0], &frames[1]) > 32)
                    .count();
                sounding * 2 > count && varying * 10 > count
            })
            .count();
        (informative >= 2).then_some(Self { duration, windows })
    }

    fn matches(&self, other: &Self) -> bool {
        let tolerance = (self.duration.min(other.duration) * 0.003).clamp(1.0, 2.5);
        if (self.duration - other.duration).abs() > tolerance {
            return false;
        }
        let mut average = 0.;
        for (left, right) in self.windows.iter().zip(&other.windows) {
            let width = left.len().min(right.len());
            let range = ALIGNMENT_FRAMES..width - ALIGNMENT_FRAMES;
            let mut best = f64::INFINITY;
            for shift in -(ALIGNMENT_FRAMES as isize)..=ALIGNMENT_FRAMES as isize {
                let compare = |step| {
                    let mut sum = 0;
                    let mut count = 0;
                    for index in range.clone().step_by(step) {
                        sum += distance(&left[index], &right[index.wrapping_add_signed(shift)]);
                        count += 1;
                    }
                    f64::from(sum) / (255.0 * f64::from(count))
                };
                if compare(4) < 0.38 {
                    best = best.min(compare(1));
                }
            }
            if best >= 0.31 {
                return false;
            }
            average += best / 3.;
        }
        average < 0.24
    }
}

type CacheKey = (PathBuf, FileSignature);

#[derive(Default)]
struct SignatureCache {
    entries: HashMap<CacheKey, Option<Arc<Signature>>>,
    order: VecDeque<CacheKey>,
}

fn signature(path: &Path) -> Option<Arc<Signature>> {
    static CACHE: LazyLock<Mutex<SignatureCache>> =
        LazyLock::new(|| Mutex::new(SignatureCache::default()));

    let stamp = media_file_signature(path)?;
    let key = (path.to_path_buf(), stamp);
    if let Ok(cache) = CACHE.lock()
        && let Some(existing) = cache.entries.get(&key)
    {
        return existing.clone();
    }
    let (samples, rate, duration) = fingerprint_samples(path).ok()?;
    let signature = Signature::new(&samples, rate, duration).map(Arc::new);
    if media_file_signature(path) != Some(stamp) {
        return None;
    }
    if let Ok(mut cache) = CACHE.lock()
        && !cache.entries.contains_key(&key)
    {
        if cache.order.len() == MAX_CACHED_SIGNATURES
            && let Some(oldest) = cache.order.pop_front()
        {
            cache.entries.remove(&oldest);
        }
        cache.order.push_back(key.clone());
        cache.entries.insert(key, signature.clone());
    }
    signature
}

pub(crate) fn groups(tracks: &[Value]) -> Vec<Vec<usize>> {
    let compute = |(index, track): (usize, &Value)| {
        if track["archived"] == true {
            return None;
        }
        let path = Path::new(track["path"].as_str()?);
        if !path.is_absolute() {
            return None;
        }
        Some((index, signature(path)?))
    };
    let mut signatures: Vec<_> = match POOL.as_ref() {
        Some(pool) => pool.install(|| tracks.par_iter().enumerate().filter_map(compute).collect()),
        None => tracks.iter().enumerate().filter_map(compute).collect(),
    };
    signatures.sort_unstable_by(|left, right| {
        left.1
            .duration
            .total_cmp(&right.1.duration)
            .then_with(|| left.0.cmp(&right.0))
    });
    let mut grouped = vec![false; signatures.len()];
    let mut groups = Vec::new();
    for (index, (_, signature)) in signatures.iter().enumerate() {
        if grouped[index] {
            continue;
        }
        let mut matches = vec![index];
        for (offset, (_, candidate)) in signatures[index + 1..].iter().enumerate() {
            let position = index + 1 + offset;
            if candidate.duration - signature.duration > 2.5 {
                break;
            }
            if !grouped[position]
                && matches
                    .iter()
                    .all(|&member| signatures[member].1.matches(candidate))
            {
                matches.push(position);
                grouped[position] = true;
            }
        }
        if matches.len() > 1 {
            let mut ids: Vec<_> = matches
                .into_iter()
                .map(|matched| signatures[matched].0)
                .collect();
            ids.sort_unstable();
            groups.push(ids);
        }
    }
    groups.sort_unstable_by_key(|group| group[0]);
    groups
}
