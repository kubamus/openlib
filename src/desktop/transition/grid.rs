//! The beats of a track, for moving a mix point from bar to bar.

use serde_json::Value;

use crate::desktop::playback::beat_segments;

/// A point this near to a beat is on it, in seconds.
const ON: f64 = 0.01;

pub(super) struct Grid {
    /// Time, and whether a bar starts there.
    pub beats: Vec<(f64, bool)>,
}

impl Grid {
    pub fn new(track: &Value, duration: f64) -> Self {
        let mut beats: Vec<(f64, bool)> = Vec::new();
        // Without markers there is a tempo at most, and nothing says where the beats are.
        let marked = track["grid"]
            .as_array()
            .is_some_and(|grid| !grid.is_empty());
        let segments = if marked {
            beat_segments(track, duration)
        } else {
            Vec::new()
        };
        for segment in segments {
            let [start, end, anchor, period] =
                [segment.start, segment.end, segment.anchor, segment.period].map(f64::from);
            if period <= 0.001 {
                continue;
            }
            let first = ((start - anchor) / period - 1e-4).ceil() as i64;
            let last = ((end - anchor) / period + 1e-4).floor() as i64;
            for index in first..=last {
                let time = (anchor + index as f64 * period).max(0.0);
                // The last beat of one segment is the first of the next.
                if beats.last().is_none_or(|last| time > last.0 + period / 2.0) {
                    let beat = index + i64::from(segment.beat) - 1;
                    beats.push((time, beat.rem_euclid(4) == 0));
                }
            }
        }
        Self { beats }
    }

    /// The next bar or beat, or the one before. Without a grid it is `length` further on.
    pub fn step(&self, from: f64, forward: bool, bars: bool, length: f64) -> f64 {
        if self.beats.is_empty() {
            return if forward {
                from + length
            } else {
                from - length
            };
        }
        let mut stops = self
            .beats
            .iter()
            .filter(|(_, downbeat)| *downbeat || !bars)
            .map(|(time, _)| *time);
        let next = if forward {
            stops.find(|time| *time > from + ON)
        } else {
            stops.take_while(|time| *time < from - ON).last()
        };
        next.unwrap_or(from)
    }

    /// The nearest start of a bar. Without a grid any point is as good.
    pub fn snap(&self, at: f64) -> f64 {
        let bars = self.beats.iter().filter(|beat| beat.1).map(|beat| beat.0);
        bars.min_by(|a, b| (a - at).abs().total_cmp(&(b - at).abs()))
            .unwrap_or(at)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_mix_point_goes_from_bar_to_bar_and_from_beat_to_beat() {
        // 120 BPM: a bar is two seconds, the first at 0.5.
        let track = json!({"bpm": 120, "grid": [{"time": 0.5, "bpm": 120, "beat": 1}]});
        let grid = Grid::new(&track, 60.0);
        let step = |from, forward, bars| grid.step(from, forward, bars, 9.0);
        assert_eq!(step(8.5, true, true), 10.5);
        assert_eq!(step(8.5, false, true), 6.5);
        assert_eq!(step(8.5, true, false), 9.0);
        // From between two bars it goes to the next one.
        assert_eq!((step(9.1, true, true), step(9.1, false, true)), (10.5, 8.5));
        // There is no bar before the first one.
        assert_eq!(step(0.5, false, true), 0.5);
        assert_eq!((grid.snap(9.4), grid.snap(9.6)), (8.5, 10.5));
    }

    #[test]
    fn a_changed_tempo_is_followed() {
        let track = json!({"grid": [
            {"time": 0.0, "bpm": 120, "beat": 1}, {"time": 8.0, "bpm": 60, "beat": 1},
        ]});
        let grid = Grid::new(&track, 40.0);
        assert_eq!(grid.step(6.0, true, true, 9.0), 8.0);
        assert_eq!(grid.step(8.0, true, true, 9.0), 12.0);
    }

    #[test]
    fn without_a_grid_a_step_has_a_length_and_nothing_snaps() {
        let grid = Grid::new(&json!({"bpm": 120}), 60.0);
        assert_eq!(grid.step(10.3, true, true, 2.0), 12.3);
        assert_eq!(grid.snap(10.3), 10.3);
    }
}
