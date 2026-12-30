//! Moves the pitch with a phase vocoder of our own, because Windows has no such unit.

use anyhow::{Context, Result};

/// Moves the pitch and nothing else.
pub(super) fn shift(
    input: [&[f32]; 2],
    cents: f64,
    wanted: &(dyn Fn() -> bool + Sync),
) -> Result<[Vec<f32>; 2]> {
    openlib_dsp::shift_pitch(input, cents, wanted).context("Preparing was cancelled.")
}
