#[cfg(target_os = "macos")]
use objc2::{AnyThread, rc::Retained};
#[cfg(target_os = "macos")]
use objc2_avf_audio::AVAudioPlayer;
#[cfg(target_os = "macos")]
use objc2_foundation::NSData;
use serde_json::Value;

use super::BeatSegment;
#[cfg(windows)]
use super::native::Clicks;

const LOOKAHEAD: f64 = 0.060;
const LATE_TOLERANCE: f64 = 0.020;
const CLICK_VOLUME: f32 = 0.55;
/// Of a beat, and of a downbeat.
pub(super) const CLICK_TONES: [f32; 2] = [1350.0, 2200.0];
const CLICK_RATE: u32 = 44_100;
const CLICK_SAMPLES: u32 = 1_323;

#[derive(Clone, Copy, PartialEq)]
struct GridClick {
    time: f64,
    anchor: f32,
    downbeat: bool,
}

fn next_click(
    segments: &[BeatSegment],
    position: f64,
    playback_range: (f64, f64),
) -> Option<GridClick> {
    let (begin, end) = playback_range;
    let earliest = (position - LATE_TOLERANCE).max(begin);
    let latest = position + LOOKAHEAD;
    let first = segments.partition_point(|segment| f64::from(segment.end) <= earliest);
    segments[first..]
        .iter()
        .take_while(|segment| f64::from(segment.start) <= latest)
        .find_map(|segment| {
            let period = f64::from(segment.period);
            if !period.is_finite() || period < 0.075 {
                return None;
            }
            let anchor = f64::from(segment.anchor);
            let start = earliest.max(f64::from(segment.start));
            let beat_offset = ((start - anchor) / period - 1e-8).ceil();
            let time = (anchor + beat_offset * period).max(0.0);
            (time <= latest && time < end.min(f64::from(segment.end))).then_some(GridClick {
                time,
                anchor: segment.anchor,
                downbeat: (beat_offset as i64 + i64::from(segment.beat) - 1).rem_euclid(4) == 0,
            })
        })
}

fn has_numbered_anchor(track: &Value, anchor: f32) -> bool {
    track["grid"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|marker| {
            marker["time"].as_f64().map(|time| time as f32) == Some(anchor)
                && marker["beat"]
                    .as_i64()
                    .is_some_and(|beat| (1..=4).contains(&beat))
                && marker["phaseSource"] != "estimated"
        })
}

#[derive(Default)]
pub(super) struct Metronome {
    sounds: Option<Clicks>,
    scheduled: Option<GridClick>,
    last_position: Option<f64>,
    unavailable: bool,
}

impl Metronome {
    pub(super) fn reset(&mut self) {
        self.last_position = None;
        if self.scheduled.take().is_some()
            && let Some(sounds) = &self.sounds
        {
            sounds.stop();
        }
    }

    pub(super) fn set_volume(&self, volume: f32) {
        if let Some(sounds) = &self.sounds {
            sounds.set_volume(volume.clamp(0.0, 1.0) * CLICK_VOLUME);
        }
    }

    pub(super) fn schedule(
        &mut self,
        segments: &[BeatSegment],
        track: &Value,
        position: f64,
        playback_range: (f64, f64),
        volume: f32,
    ) -> bool {
        if self.unavailable {
            return false;
        }
        if self
            .last_position
            .is_some_and(|last| position < last || position - last > 0.10)
            || self.scheduled.is_some_and(|click| {
                click.time < playback_range.0 || click.time >= playback_range.1
            })
        {
            self.reset();
        }
        self.last_position = Some(position);
        let Some(click) = next_click(segments, position, playback_range) else {
            return true;
        };
        if self.scheduled == Some(click) {
            return true;
        }
        if self.sounds.is_none() {
            self.sounds = Clicks::new();
        }
        let Some(sounds) = &self.sounds else {
            self.unavailable = true;
            return false;
        };
        sounds.set_volume(volume.clamp(0.0, 1.0) * CLICK_VOLUME);
        if sounds.play(
            click.downbeat && has_numbered_anchor(track, click.anchor),
            click.time - position,
        ) {
            self.scheduled = Some(click);
        }
        true
    }
}

#[cfg(target_os = "macos")]
struct Clicks {
    beat: Retained<AVAudioPlayer>,
    downbeat: Retained<AVAudioPlayer>,
}

#[cfg(target_os = "macos")]
impl Clicks {
    fn new() -> Option<Self> {
        Some(Self {
            beat: click_player(CLICK_TONES[0])?,
            downbeat: click_player(CLICK_TONES[1])?,
        })
    }

    fn stop(&self) {
        // The players are owned and accessed on the Slint event thread.
        unsafe {
            self.beat.stop();
            self.downbeat.stop();
        }
    }

    fn set_volume(&self, volume: f32) {
        unsafe {
            self.beat.setVolume(volume);
            self.downbeat.setVolume(volume);
        }
    }

    fn play(&self, downbeat: bool, delay: f64) -> bool {
        let player = if downbeat { &self.downbeat } else { &self.beat };
        unsafe {
            player.setCurrentTime(0.0);
            if delay >= 0.006 {
                let clock = player.deviceCurrentTime();
                return clock > 0.0 && player.playAtTime(clock + delay);
            }
            player.play()
        }
    }
}

/// A short tone that starts softly and dies away.
pub(super) fn click_samples(frequency: f32) -> impl Iterator<Item = f32> {
    (0..CLICK_SAMPLES).map(move |frame| {
        let time = frame as f32 / CLICK_RATE as f32;
        let attack = (time * 1200.0).min(1.0);
        let decay = (-time * 185.0).exp();
        (std::f32::consts::TAU * frequency * time).sin() * attack * decay
    })
}

#[cfg(target_os = "macos")]
fn click_player(frequency: f32) -> Option<Retained<AVAudioPlayer>> {
    let bytes = CLICK_SAMPLES * 2;
    let mut wav = Vec::with_capacity((44 + bytes) as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&CLICK_RATE.to_le_bytes());
    wav.extend_from_slice(&(CLICK_RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&bytes.to_le_bytes());
    for sample in click_samples(frequency) {
        wav.extend_from_slice(&((sample * f32::from(i16::MAX)) as i16).to_le_bytes());
    }
    let data = NSData::from_vec(wav);
    // The sample is complete, in-memory PCM WAV data and is prepared once.
    unsafe {
        let player = AVAudioPlayer::initWithData_error(AVAudioPlayer::alloc(), &data).ok()?;
        player.prepareToPlay();
        Some(player)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_obeys_grid_anchors_and_loop_end() {
        let segments = [
            BeatSegment {
                anchor: 0.0,
                start: 0.0,
                end: 2.0,
                period: 0.5,
                beat: 1,
            },
            BeatSegment {
                anchor: 2.0,
                start: 2.0,
                end: 4.0,
                period: 0.4,
                beat: 1,
            },
        ];
        let click = next_click(&segments, 1.96, (0.0, 4.0)).unwrap();
        assert_eq!(click.time, 2.0);
        assert!(click.downbeat);
        assert!(next_click(&segments, 1.96, (0.0, 2.0)).is_none());
        assert!(!next_click(&segments, 2.36, (0.0, 4.0)).unwrap().downbeat);
        assert!(next_click(&segments, 2.1, (0.0, 4.0)).is_none());
        assert!(next_click(&segments, 2.01, (2.01, 4.0)).is_none());
    }

    #[test]
    fn unverified_phase_is_not_accented() {
        let track = serde_json::json!({"grid": [
            {"time": 0.0, "beat": 1, "phaseSource":"estimated"},
            {"time": 2.0, "beat": 1, "phaseSource":"neural"},
            {"time": 4.0}
        ]});
        assert!(!has_numbered_anchor(&track, 0.0));
        assert!(has_numbered_anchor(&track, 2.0));
        assert!(!has_numbered_anchor(&track, 4.0));
    }

    #[cfg(windows)]
    #[test]
    fn click_samples_are_short_and_audible() {
        for tone in CLICK_TONES {
            let samples: Vec<f32> = click_samples(tone).collect();
            assert_eq!(samples.len(), 1_323);
            let loudest = samples.iter().fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
            assert!((0.5..1.0).contains(&loudest) && samples[1_322].abs() < 0.01);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn click_samples_decode_as_short_audio() {
        let sounds = Clicks::new().expect("native PCM click players");
        // The two in-memory WAVs must both be playable as a 30 ms click.
        for player in [sounds.beat, sounds.downbeat] {
            let duration = unsafe { player.duration() };
            assert!((duration - 0.03).abs() < 0.001);
        }
    }
}
