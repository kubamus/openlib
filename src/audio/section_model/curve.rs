//! Loudness curves like the ones that come with the Harmonix Set (`loudness.py` there), which the
//! model was trained on.

use super::{BANDS, features::level};
use std::f64::consts::TAU;

/// Rows per second.
pub(crate) const CURVE_RATE: f64 = 50.0;
const WINDOW: f64 = 0.03;
/// The lower and upper limit of each band in Hz.
const LIMITS: [(Option<f64>, Option<f64>); BANDS] = [
    (None, None),
    (None, Some(200.0)),
    (Some(200.0), Some(800.0)),
    (Some(800.0), Some(3000.0)),
    (Some(3000.0), None),
];

#[derive(Clone, Copy)]
enum Pass {
    Low,
    High,
}

/// A 4th order Butterworth filter, run forward and back so that it does not shift the sound.
fn filter(samples: &mut [f64], rate: f64, pass: Pass, limit: f64) {
    // A recording with a very low rate has nothing above half of it.
    let (sin, cos) = (TAU * limit.min(rate * 0.45) / rate).sin_cos();
    for q in [0.541196100146197, 1.306562964876377] {
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha;
        let (b0, b1) = match pass {
            Pass::Low => ((1.0 - cos) / 2.0 / a0, (1.0 - cos) / a0),
            Pass::High => ((1.0 + cos) / 2.0 / a0, -(1.0 + cos) / a0),
        };
        let (a1, a2) = (-2.0 * cos / a0, (1.0 - alpha) / a0);
        let section = |state: &mut [f64; 4], sample: &mut f64| {
            let [x1, x2, y1, y2] = *state;
            let y = b0 * *sample + b1 * x1 + b0 * x2 - a1 * y1 - a2 * y2;
            *state = [*sample, x1, y, y1];
            *sample = y;
        };
        let mut state = [0.0; 4];
        samples.iter_mut().for_each(|sample| section(&mut state, sample));
        let mut state = [0.0; 4];
        samples.iter_mut().rev().for_each(|sample| section(&mut state, sample));
    }
}

/// One row of `BANDS` levels every 20 ms, each `(dB + 100) * 2` in a byte.
pub(crate) fn loudness_curve(samples: &[f32], rate: f64) -> Vec<u8> {
    let rows = (samples.len() as f64 / rate * CURVE_RATE) as usize;
    let mut curve = vec![0; rows * BANDS];
    for (band, (low, high)) in LIMITS.into_iter().enumerate() {
        let mut part: Vec<f64> = samples.iter().map(|&sample| f64::from(sample)).collect();
        if let Some(low) = low {
            filter(&mut part, rate, Pass::High, low);
        }
        if let Some(high) = high {
            filter(&mut part, rate, Pass::Low, high);
        }
        for row in 0..rows {
            let middle = (row as f64 + 0.5) / CURVE_RATE * rate;
            let from = ((middle - WINDOW / 2.0 * rate).round().max(0.0) as usize).min(part.len());
            let to = ((middle + WINDOW / 2.0 * rate).round() as usize).min(part.len());
            let energy: f64 = part[from..to].iter().map(|sample| sample * sample).sum();
            let power = energy / (to - from).max(1) as f64;
            curve[row * BANDS + band] =
                ((10.0 * power.max(1e-10).log10() + 100.0) * 2.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    curve
}

/// The level in dB that a band stays below for nine tenths of the time.
pub(crate) fn typical_level(curve: &[u8], band: usize) -> f32 {
    let mut levels: Vec<u8> = curve.iter().skip(band).step_by(BANDS).copied().collect();
    levels.sort_unstable();
    let index = (levels.len() as f32 * 0.9) as usize;
    levels.get(index).map_or(-100.0, |&stored| level(stored))
}
