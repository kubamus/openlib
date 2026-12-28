//! What the transition preview needs from the main deck: that it is quiet, and how its waves look.

use std::sync::Arc;

use anyhow::Result;
use openlib::{Backend, DetailWave, Region};
use serde_json::Value;
use slint::Color;

use super::{Playback, WaveBin, Waveform, cues, waveform_render};
use crate::desktop::{BeatSegment, tint::Tint, wave_image};

/// The saved waveform of a track, or that of a part of it.
pub(in crate::desktop) struct Wave {
    /// The time in the track of the first bin.
    pub start: f64,
    pub bins: Arc<[WaveBin]>,
    pub per_second: f64,
    /// Of the loudest bin.
    pub peak: f32,
}

impl Wave {
    /// Like a saved one, from the audio itself.
    pub fn of(region: &Region) -> Self {
        const PER_SECOND: u32 = 100;
        let sides = region.left.iter().zip(&region.right);
        let mono = sides.map(|(left, right)| (left + right) / 2.0);
        let wave = DetailWave::from_samples(mono, Region::RATE);
        let fine = (DetailWave::BANDS_PER_SECOND / PER_SECOND) as usize;
        let finest = (DetailWave::EXTREMES_PER_SECOND / PER_SECOND) as usize;
        let bins: Vec<_> = wave
            .extremes()
            .chunks(finest)
            .enumerate()
            .map(|(index, spans)| {
                let loudest = spans.iter().flatten().map(|value| value.unsigned_abs());
                let own = (index * fine).min(wave.band_count());
                let own = own..(own + fine).min(wave.band_count());
                let [low, mid, high] = own.fold([0.0_f32; 3], |top, index| {
                    let bands = wave.bands(index);
                    std::array::from_fn(|band| top[band].max(bands[band]))
                });
                WaveBin {
                    peak: f32::from(loudest.max().unwrap_or(0)) / f32::from(i16::MAX),
                    low,
                    mid,
                    high,
                }
            })
            .collect();
        Self {
            start: region.start,
            per_second: PER_SECOND.into(),
            peak: bins.iter().fold(0.0, |top, bin| top.max(bin.peak)),
            bins: bins.into(),
        }
    }
}

/// `Ok(None)` if the track has none.
pub(in crate::desktop) fn read_wave(backend: &Backend, id: &str) -> Result<Option<Wave>> {
    Ok(Waveform::read(backend, id)?.map(|wave| Wave {
        start: 0.0,
        per_second: wave.resolution.into(),
        peak: wave.bins.iter().fold(0.0, |top, bin| top.max(bin.peak)),
        bins: wave.bins,
    }))
}

pub(in crate::desktop) fn beat_segments(track: &Value, duration: f64) -> Vec<BeatSegment> {
    cues::segments(track, duration)
}

pub(in crate::desktop) fn cue_color(cue: &Value, index: usize) -> Color {
    cues::marker_color(cue, index)
}

pub(in crate::desktop) fn section_look(section: &Value) -> (String, Color) {
    let (label, (r, g, b)) = super::phrases::section_look(section);
    (label, Color::from_rgb_u8(r, g, b))
}

pub(in crate::desktop) fn clock_text(seconds: f64) -> String {
    super::clock(seconds)
}

impl Playback {
    /// Ends auditions and pauses the deck, which stays where it is. Whatever asks it to play
    /// asks in vain until `come_back`.
    pub(in crate::desktop) fn make_way(&self) {
        self.stop_audition();
        if self.0.state.borrow().playing {
            self.toggle();
        }
        self.0.away.set(true);
    }

    /// The deck can be used again. It does not go on by itself.
    pub(in crate::desktop) fn come_back(&self) {
        self.0.away.set(false);
    }

    pub(in crate::desktop) fn volume(&self) -> f32 {
        self.0.state.borrow().preferences.volume
    }

    /// The user's waveform colours for a track in this key, and their style.
    pub(in crate::desktop) fn wave_paint(
        &self,
        key: &str,
    ) -> (wave_image::Layers, wave_image::Look) {
        let preferences = self.0.state.borrow().preferences;
        let tint = Tint::for_key(key);
        let palette = waveform_render::palette(preferences.palette, &tint);
        (palette.layers(), preferences.look())
    }

    /// Tells the system what the preview plays, or without words what the deck holds.
    pub(in crate::desktop) fn show_preview(&self, preview: Option<(&str, &str, f64, f64, bool)>) {
        match preview {
            Some((title, artist, length, at, playing)) => {
                let keys = &self.0.media_keys;
                keys.update_now_playing(title, artist, length, at, playing);
            }
            None => self.sync_now_playing(),
        }
    }
}
