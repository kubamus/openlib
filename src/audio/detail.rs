//! An in-memory summary of one track, fine enough to draw the wave itself.

use super::{DecodePurpose, Waveform, decode_while};
use anyhow::{Context, Result};
use std::path::Path;

/// The lowest and highest sample of every quarter of a millisecond, and the loudness of
/// three bands every millisecond. It is never stored.
pub struct DetailWave {
    extremes: Vec<[i16; 2]>,
    /// `[peak, low, mid, high]` like the saved waveform, at `BANDS_PER_SECOND`.
    bands: Vec<u8>,
}

impl DetailWave {
    pub const EXTREMES_PER_SECOND: u32 = 4000;
    pub const BANDS_PER_SECOND: u32 = 1000;

    /// Decodes the whole file. `Ok(None)` if `wanted` turned false on the way.
    pub fn read(path: &Path, wanted: &dyn Fn() -> bool) -> Result<Option<Self>> {
        match decode_while(path, DecodePurpose::Detail, wanted) {
            Ok(audio) => Ok(Some(
                audio
                    .detail
                    .context("The decoder returned no waveform.")?
                    .finish(),
            )),
            Err(_) if !wanted() => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Summarises mono samples between -1 and 1.
    pub fn from_samples(samples: impl IntoIterator<Item = f32>, rate: u32) -> Self {
        let mut builder = DetailBuilder::new(f64::from(rate), 1);
        for sample in samples {
            builder.push(sample);
        }
        builder.finish()
    }

    pub fn extremes(&self) -> &[[i16; 2]] {
        &self.extremes
    }

    pub fn band_count(&self) -> usize {
        self.bands.len() / 4
    }

    /// The low, mid and high level of one millisecond.
    pub fn bands(&self, index: usize) -> [f32; 3] {
        std::array::from_fn(|band| f32::from(self.bands[index * 4 + 1 + band]) / 255.0)
    }
}

pub(super) struct DetailBuilder {
    rate: f64,
    /// Bands use every `step`th sample, like the saved waveform, so the colours match it.
    step: usize,
    bands: Waveform,
    extremes: Vec<[i16; 2]>,
    count: usize,
    end: usize,
    range: [f32; 2],
    last: f32,
}

impl DetailBuilder {
    pub(super) fn new(rate: f64, step: usize) -> Self {
        let mut builder = Self {
            rate,
            step,
            bands: Waveform::new(rate / step as f64, DetailWave::BANDS_PER_SECOND),
            extremes: Vec::new(),
            count: 0,
            end: 0,
            range: [0.0; 2],
            last: 0.0,
        };
        builder.end = builder.end_of(0);
        builder
    }

    fn end_of(&self, index: usize) -> usize {
        ((index + 1) as f64 * self.rate / f64::from(DetailWave::EXTREMES_PER_SECOND)).ceil()
            as usize
    }

    pub(super) fn push(&mut self, sample: f32) {
        // Below 4000 Hz some spans hold no sample of their own.
        while self.count >= self.end {
            self.flush();
        }
        if self.count.is_multiple_of(self.step) {
            self.bands.push(sample);
        }
        self.range = [self.range[0].min(sample), self.range[1].max(sample)];
        self.last = sample;
        self.count += 1;
    }

    /// The next span starts where this one stopped, so that the drawn wave has no gaps.
    fn flush(&mut self) {
        self.extremes.push(
            self.range
                .map(|value| (value * f32::from(i16::MAX)).round() as i16),
        );
        self.range = [self.last; 2];
        self.end = self.end_of(self.extremes.len());
    }

    fn finish(mut self) -> DetailWave {
        if self.count > 0 {
            self.flush();
        }
        self.bands.finish();
        self.extremes.shrink_to_fit();
        self.bands.bins.shrink_to_fit();
        DetailWave {
            extremes: self.extremes,
            bands: self.bands.bins,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extremes_are_signed_and_do_not_come_early() {
        // Silence, then a dip to -0.5 and a rise to 0.25 at exactly one second.
        let rate = 44_100;
        let wave = DetailWave::from_samples(
            (0..rate * 2).map(|index| match index {
                44_100 => -0.5,
                44_101..44_200 => 0.25,
                _ => 0.0,
            }),
            rate,
        );
        assert_eq!(wave.extremes().len(), 8000);
        assert_eq!(wave.band_count(), 2000);
        assert!(wave.extremes()[..4000].iter().all(|span| *span == [0, 0]));
        assert_eq!(wave.extremes()[4000], [-16384, 8192]);
    }

    #[test]
    fn a_decoder_nobody_waits_for_stops() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("demo.wav");
        super::super::write_demo(&path, 120, 45, 0)?;
        assert!(DetailWave::read(&path, &|| false)?.is_none());
        let wave = DetailWave::read(&path, &|| true)?.context("no waveform")?;
        assert!(
            wave.extremes()
                .iter()
                .any(|span| span[0] < 0 && span[1] > 0)
        );
        Ok(())
    }
}
