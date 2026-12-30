//! The innermost audio loops. They are a crate of their own because it is compiled with
//! optimisations in debug builds too (see `Cargo.toml`), where they took most of the time of
//! the tests and of opening a transition. Nothing here may be generic or `#[inline]`: such code
//! is compiled in the crate that calls it, without the optimisations.

mod pitch;

pub use pitch::shift_pitch;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

/// A forward transform of `length` values.
pub fn forward_fft(length: usize) -> Arc<dyn Fft<f32>> {
    FftPlanner::new().plan_fft_forward(length)
}

/// The sum of `samples`, each times its weight `share` of the way from `left` to `right`.
pub fn interpolated(samples: &[f32], left: &[f32], right: &[f32], share: f32) -> f32 {
    samples
        .iter()
        .zip(left.iter().zip(right))
        .map(|(sample, (a, b))| sample * (a + (b - a) * share))
        .sum()
}

/// Adds to `output` one side of every frame, which has as many values as there are `gains`.
/// What is not a number becomes silence.
pub fn mix_down(frames: &[f32], gains: &[[f32; 2]], side: usize, output: &mut Vec<f32>) {
    output.extend(frames.chunks_exact(gains.len()).map(|frame| {
        let sum: f32 = frame.iter().zip(gains).map(|(x, g)| x * g[side]).sum();
        if sum.is_finite() { sum } else { 0.0 }
    }));
}
