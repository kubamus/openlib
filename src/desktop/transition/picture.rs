//! The two waves on one time axis. Everything is placed by the preview's clock `t`, in seconds.

use openlib::transition::{Plan, PlanTrack};
use slint::{Rgba8Pixel, SharedPixelBuffer};

use crate::desktop::{
    playback::Wave,
    wave_image::{self, Layers, Look},
};

/// Where a track lies on the axis: its mix point is at `lead`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Lane {
    pub anchor: f64,
    pub lead: f64,
    /// Seconds of the track in one second of the preview.
    pub rate: f64,
}

impl Lane {
    pub fn of(plan: &Plan, incoming: bool) -> Self {
        let (track, rate): (&PlanTrack, f64) = if incoming {
            (&plan.to, plan.rate)
        } else {
            (&plan.from, 1.0)
        };
        Self {
            anchor: track.anchor,
            lead: plan.lead,
            rate,
        }
    }

    pub fn t(self, source: f64) -> f64 {
        self.lead + (source - self.anchor) / self.rate
    }

    /// Where it is heard with the incoming track moved, later if positive.
    pub fn nudged(self, millis: i32) -> Self {
        Self {
            lead: self.lead + f64::from(millis) / 1000.0,
            ..self
        }
    }

    pub fn source(self, t: f64) -> f64 {
        self.anchor + (t - self.lead) * self.rate
    }
}

pub(super) struct Picture {
    pub pixels: SharedPixelBuffer<Rgba8Pixel>,
    /// The stretch of `t` it covers.
    pub at: f64,
    pub span: f64,
}

/// The stretch that is painted: the view and as much on either side for dragging, as far as
/// there is audio. In seconds of the track.
fn stretch(lane: Lane, total: f64, duration: f64) -> Option<(f64, f64)> {
    let start = lane.source(-total).max(0.0);
    let end = lane.source(2.0 * total).min(duration);
    (end > start).then_some((start, end))
}

/// The columns between two times of the track, and no others: the whole track at the zoom of
/// a short mix could be gigabytes. Scaled to its loudest bin, so that a quiet part stays small.
fn levels(wave: &Wave, start: f64, end: f64, columns: u32) -> Vec<[f32; 4]> {
    let bin_at = |column: u32| {
        let time = start + (end - start) * f64::from(column) / f64::from(columns);
        ((time - wave.start) * wave.per_second).floor() as i64
    };
    // A wave of a part has nothing before and after it.
    let inside = |bin: i64| bin.clamp(0, wave.bins.len() as i64) as usize;
    let scale = if wave.peak > 0.0 { wave.peak } else { 1.0 };
    (0..columns)
        .map(|column| {
            let first = bin_at(column);
            let last = bin_at(column + 1).max(first + 1);
            let level = openlib::blend(inside(first)..inside(last), |index| {
                let bin = &wave.bins[index];
                [bin.peak, bin.low, bin.mid, bin.high]
            });
            level.map(|level| (level / scale).clamp(0.0, 1.0))
        })
        .collect()
}

/// `size` is that of the view, in physical pixels.
pub(super) fn paint(
    lane: Lane,
    total: f64,
    duration: f64,
    wave: Option<&Wave>,
    beats: &[(f64, bool)],
    (width, height): (u32, u32),
    (colors, look): (Layers, Look),
) -> Option<Picture> {
    if width == 0 || height == 0 || total <= 0.0 {
        return None;
    }
    let (start, end) = stretch(lane, total, duration)?;
    let span = (end - start) / lane.rate;
    let per_second = f64::from(width) / total;
    let columns = (span * per_second).round().max(1.0) as u32;
    let levels = wave.map_or_else(Vec::new, |wave| levels(wave, start, end, columns));
    let mut pixels = wave_image::render(&levels, columns, height, colors, look);
    let from = beats.partition_point(|beat| beat.0 < start);
    let beats = &beats[from..];
    let beats = &beats[..beats.partition_point(|beat| beat.0 < end)];
    let close = beats_apart(beats).is_some_and(|beat| beat / lane.rate * per_second < 12.0);
    let buffer = pixels.make_mut_slice();
    for &(time, downbeat) in beats {
        if close && !downbeat {
            continue;
        }
        let x = ((time - start) / lane.rate * per_second).round() as usize;
        // A bar goes all the way, a beat is a tick at the bottom.
        let (top, alpha) = if downbeat {
            (0, 82)
        } else {
            (height - height / 9, 110)
        };
        for column in [x, x + 1].into_iter().filter(|x| *x < columns as usize) {
            for y in top..height {
                lighten(&mut buffer[y as usize * columns as usize + column], alpha);
            }
        }
    }
    Some(Picture {
        pixels,
        at: lane.t(start),
        span,
    })
}

fn beats_apart(beats: &[(f64, bool)]) -> Option<f64> {
    let gaps = beats.len().checked_sub(1).filter(|gaps| *gaps > 0)?;
    Some((beats[gaps].0 - beats[0].0) / gaps as f64)
}

/// White over what is there.
fn lighten(pixel: &mut Rgba8Pixel, alpha: u8) {
    let over = f32::from(alpha) / 255.0;
    let below = f32::from(pixel.a) / 255.0 * (1.0 - over);
    let all = over + below;
    let mix = |under: u8| ((255.0 * over + f32::from(under) * below) / all).round() as u8;
    *pixel = Rgba8Pixel::new(
        mix(pixel.r),
        mix(pixel.g),
        mix(pixel.b),
        (all * 255.0).round() as u8,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::WaveBin;

    const LANE: Lane = Lane {
        anchor: 100.0,
        lead: 4.0,
        rate: 1.05,
    };

    #[test]
    fn time_goes_to_the_axis_and_back() {
        assert_eq!(LANE.t(100.0), 4.0);
        assert!((LANE.t(110.5) - 14.0).abs() < 1e-9);
        for source in [0.0, 99.0, 123.4] {
            assert!((LANE.source(LANE.t(source)) - source).abs() < 1e-9);
        }
    }

    #[test]
    fn as_much_is_painted_on_either_side_as_the_view_shows() {
        let lane = Lane { rate: 1.0, ..LANE };
        assert_eq!(stretch(lane, 24.0, 600.0), Some((72.0, 144.0)));
        // Never more than there is of the track.
        assert_eq!(stretch(lane, 100.0, 120.0), Some((0.0, 120.0)));
        assert_eq!(
            stretch(
                Lane {
                    anchor: 900.0,
                    ..lane
                },
                24.0,
                600.0
            ),
            None
        );
    }

    #[test]
    fn a_picture_lies_where_its_audio_is() {
        let lane = Lane {
            anchor: 2.0,
            lead: 1.0,
            rate: 1.0,
        };
        // Silence, and one loud second from 3 to 4.
        let bins: Vec<WaveBin> = (0..1000)
            .map(|index| {
                let peak = if (300..400).contains(&index) {
                    1.0
                } else {
                    0.0
                };
                WaveBin {
                    peak,
                    low: peak,
                    mid: 0.0,
                    high: 0.0,
                }
            })
            .collect();
        let wave = Wave {
            start: 0.0,
            bins: bins.into(),
            per_second: 100.0,
            peak: 1.0,
        };
        let colors = [[200, 0, 0]; 3];
        let look = Look::default();
        let picture = paint(
            lane,
            4.0,
            10.0,
            Some(&wave),
            &[(5.0, true)],
            (400, 20),
            (colors, look),
        );
        let picture = picture.unwrap();
        // From the start of the track to t = 8, which is its second 9.
        assert_eq!((picture.at, picture.span), (-1.0, 9.0));
        assert_eq!(picture.pixels.width(), 900);
        let top = |x: usize| picture.pixels.as_slice()[2 * 900 + x].a;
        assert_eq!((top(250), top(350), top(450)), (0, 255, 0));
        // The bar line.
        assert!(top(500) > 0 && top(501) > 0 && top(503) == 0);
        assert!(paint(lane, 4.0, 10.0, None, &[], (0, 20), (colors, look)).is_none());

        // The wave of a part lies in the same place, with nothing around it.
        let part = Wave {
            start: 3.0,
            bins: wave.bins[300..400].to_vec().into(),
            ..wave
        };
        let picture = paint(lane, 4.0, 10.0, Some(&part), &[], (400, 20), (colors, look));
        let picture = picture.unwrap();
        let top = |x: usize| picture.pixels.as_slice()[2 * 900 + x].a;
        assert_eq!((top(298), top(302), top(398), top(402)), (0, 255, 255, 0));
    }

    #[test]
    fn only_what_is_shown_is_worked_out_and_it_keeps_the_scale_of_the_track() {
        // Twenty minutes, half as loud after twelve: more bins than 16 bits count.
        let bin = |index: usize| {
            let level = if index < 72_000 { 0.8 } else { 0.4 };
            WaveBin {
                peak: level,
                low: level,
                mid: 0.0,
                high: 0.0,
            }
        };
        let wave = Wave {
            start: 0.0,
            bins: (0..120_000).map(bin).collect(),
            per_second: 100.0,
            peak: 0.8,
        };
        let shown = levels(&wave, 900.0, 903.0, 6_000);
        assert_eq!(shown.len(), 6_000);
        assert!(shown.iter().all(|level| (level[0] - 0.5).abs() < 1e-6));
        let edge = levels(&wave, 719.0, 721.0, 100);
        assert!((edge[49][0] - 1.0).abs() < 1e-6 && (edge[50][0] - 0.5).abs() < 1e-6);
        // Nothing beyond the end.
        assert_eq!(levels(&wave, 1_199.5, 1_201.5, 4)[1], [0.0; 4]);
    }

    #[test]
    fn a_nudged_track_lies_where_it_is_heard() {
        for millis in [500, -500, 0] {
            let lane = LANE.nudged(millis);
            assert!((lane.t(100.0) - 4.0 - f64::from(millis) / 1000.0).abs() < 1e-9);
        }
    }
}
