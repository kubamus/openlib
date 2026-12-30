//! Changes the tempo and the key of a finished stretch of audio, away from the device.
//!
//! Apple's time and pitch unit rounds the tempo it is given: over 100 seconds it ends up to
//! 50 ms away. At its normal tempo it is exact. So the tempo is changed by resampling, which
//! moves the pitch, and the unit only puts the pitch where it belongs.

use anyhow::Result;
use openlib::Region;
use pitch::shift;

#[cfg_attr(windows, path = "stretch/pitch_windows.rs")]
pub(super) mod pitch;

/// `rate` times as fast and `semitones` higher. Frame `n` of the result is the input's
/// frame `n * rate`. `None` if there is nothing to change.
pub(super) fn stretch(
    region: &Region,
    rate: f64,
    semitones: i32,
    wanted: &(dyn Fn() -> bool + Sync),
) -> Result<Option<Region>> {
    if rate == 1.0 && semitones == 0 {
        return Ok(None);
    }
    let resampled = (rate != 1.0)
        .then(|| region.at_speed(rate, wanted))
        .transpose()?;
    let input = resampled.as_ref().unwrap_or(region);
    let cents = f64::from(semitones) * 100.0 - rate.log2() * 1200.0;
    if cents.abs() < 0.5 {
        return Ok(resampled);
    }
    let [left, right] = shift([&input.left, &input.right], cents, wanted)?;
    Ok(Some(Region {
        start: region.start,
        left,
        right,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;

    fn clicks(seconds: usize) -> (Region, Vec<usize>) {
        let mut side = vec![0.0; seconds * 44_100];
        let places: Vec<usize> = (0..seconds * 2 - 2)
            .map(|index| 22_050 * (index + 1) + index * 37 % 900)
            .collect();
        for place in &places {
            side[*place] = 0.9;
        }
        let region = Region {
            start: 0.0,
            left: side.clone(),
            right: side,
        };
        (region, places)
    }

    /// The middle of the energy around `near`.
    fn heard_at(side: &[f32], near: usize) -> f64 {
        let (mut sum, mut moment) = (0.0, 0.0);
        let near = near.saturating_sub(5000)..(near + 5000).min(side.len());
        for (index, sample) in near.clone().zip(&side[near]) {
            let power = f64::from(*sample).powi(2);
            sum += power;
            moment += power * index as f64;
        }
        moment / sum
    }

    #[test]
    fn clicks_stay_within_two_milliseconds_at_every_speed_and_key() -> Result<()> {
        // A long one for each speed, to find any drift, and a short one for each key.
        let (long, short) = (clicks(90), clicks(5));
        let cases: Vec<_> = [(0.9, -6), (1.0, 5), (1.0123, 0), (1.1, 6)]
            .map(|case| (&long, case))
            .into_iter()
            .chain([0.9, 0.95, 1.0, 1.05, 1.1].into_iter().flat_map(|rate| {
                let short = &short;
                (-6..=6).map(move |semitones| (short, (rate, semitones)))
            }))
            .collect();
        std::thread::scope(|scope| {
            for thread in 0..4 {
                let cases = cases.iter().skip(thread).step_by(4);
                scope.spawn(move || {
                    for ((region, places), (rate, semitones)) in cases {
                        let result = stretch(region, *rate, *semitones, &|| true).unwrap();
                        let output = result.as_ref().unwrap_or(region);
                        for place in places {
                            let wanted = *place as f64 / rate;
                            let late = heard_at(&output.left, wanted as usize) - wanted;
                            assert!(
                                late.abs() < 88.0,
                                "{rate} {semitones:+}: {late:.0} frames at {place}"
                            );
                        }
                    }
                });
            }
        });
        Ok(())
    }

    #[test]
    fn the_pitch_is_kept_or_moved_as_asked() -> Result<()> {
        let tone = |frequency: f64| -> Vec<f32> {
            (0..44_100 * 4)
                .map(|index| {
                    (f64::from(index) / 44_100.0 * frequency * std::f64::consts::TAU).sin() as f32
                        * 0.5
                })
                .collect()
        };
        let region = Region {
            start: 0.0,
            left: tone(440.0),
            right: tone(660.0),
        };
        for (rate, semitones) in [(1.08, 0), (0.92, 3), (1.0, -5)] {
            let output = stretch(&region, rate, semitones, &|| true)?.context("no change")?;
            let factor = (f64::from(semitones) / 12.0).exp2();
            for (side, frequency) in [(&output.left, 440.0), (&output.right, 660.0)] {
                let middle = &side[44_100..88_200];
                let turns = middle
                    .windows(2)
                    .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
                    .count() as f64;
                assert!((turns - frequency * factor).abs() < 3.0, "{turns}");
                let loudest = middle.iter().fold(0.0_f32, |peak, x| peak.max(x.abs()));
                assert!((0.4..0.6).contains(&loudest), "{loudest}");
            }
        }
        assert!(stretch(&region, 1.0, 0, &|| true)?.is_none());
        assert!(stretch(&region, 1.0, 1, &|| false).is_err());
        Ok(())
    }
}
