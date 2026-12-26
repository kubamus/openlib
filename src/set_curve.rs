//! Pure target energy curves: positions are ten-thousandths of a set, energy is in tenths.

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// The end of a set, in the unit of `Point::at`.
pub const END: u16 = 10_000;
const MIN_ENERGY: u8 = 10;
const MAX_ENERGY: u8 = 100;
const MAX_POINTS: usize = 64;
const MAX_RAW: usize = 10_000;
/// How far a simplified freehand curve may stray from the drawn one, in tenths.
const TOLERANCE: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Shape {
    SlowBuild,
    PeaksAndValleys,
    DipAndClimb,
    Opening,
    Closing,
    /// Drawn, edited or generated from anchors.
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub at: u16,
    pub energy: u8,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Curve {
    pub shape: Shape,
    pub low: u8,
    pub high: u8,
    pub points: Vec<Point>,
}

/// A whole number inside `range`, however it is written.
fn whole(value: &Value, range: std::ops::RangeInclusive<u16>) -> Option<u16> {
    let value = value.as_f64().filter(|value| value.fract() == 0.)?;
    (value >= f64::from(*range.start()) && value <= f64::from(*range.end())).then_some(value as u16)
}

const RANGE: &str = "Energy range values are tenths from 10 to 100.";

fn ordered(low: u8, high: u8) -> Result<()> {
    ensure!(low >= MIN_ENERGY && high <= MAX_ENERGY, RANGE);
    ensure!(
        low <= high,
        "The lowest energy cannot be above the highest."
    );
    Ok(())
}

/// The `low` and `high` of a request.
pub fn range(value: &Value) -> Result<(u8, u8)> {
    let tenths = |value: &Value| {
        whole(value, u16::from(MIN_ENERGY)..=u16::from(MAX_ENERGY))
            .map(|value| value as u8)
            .context(RANGE)
    };
    let (low, high) = (tenths(&value["low"])?, tenths(&value["high"])?);
    ordered(low, high)?;
    Ok((low, high))
}

impl Curve {
    pub fn parse(value: &Value) -> Result<Self> {
        ensure!(
            value.is_object(),
            "A curve needs a shape, a range and points."
        );
        let shape = Shape::deserialize(&value["shape"])
            .ok()
            .context("Choose a curve shape.")?;
        let (low, high) = range(value)?;
        let points = value["points"]
            .as_array()
            .context("A curve needs 2 to 64 points.")?;
        ensure!(points.len() <= MAX_POINTS, "A curve needs 2 to 64 points.");
        let points = points
            .iter()
            .map(|point| {
                Ok(Point {
                    at: whole(&point["at"], 0..=END)
                        .context("Each point needs a position from 0 to 10000.")?,
                    energy: whole(&point["energy"], u16::from(low)..=u16::from(high))
                        .context("Each point needs an energy inside the curve's range.")?
                        as u8,
                })
            })
            .collect::<Result<_>>()?;
        let curve = Self {
            shape,
            low,
            high,
            points,
        };
        curve.check()?;
        Ok(curve)
    }

    /// What a curve read from storage must hold, too.
    pub fn check(&self) -> Result<()> {
        ordered(self.low, self.high)?;
        ensure!(
            (2..=MAX_POINTS).contains(&self.points.len()),
            "A curve needs 2 to 64 points."
        );
        ensure!(
            self.points.windows(2).all(|pair| pair[0].at < pair[1].at),
            "Curve points must be in order, each at its own position."
        );
        ensure!(
            self.points[0].at == 0 && self.points[self.points.len() - 1].at == END,
            "A curve needs a point at the start and at the end."
        );
        ensure!(
            self.points
                .iter()
                .all(|point| (self.low..=self.high).contains(&point.energy)),
            "Each point needs an energy inside the curve's range."
        );
        Ok(())
    }
}

/// The value between two points at `at`.
fn between(from: Point, to: Point, at: f64) -> f64 {
    let along = (at - f64::from(from.at)) / f64::from(to.at - from.at);
    f64::from(from.energy) + along * (f64::from(to.energy) - f64::from(from.energy))
}

/// The target in tenths at `fraction` of the set. Before the start and past the end the
/// first and last values hold.
pub fn target_at(curve: &Curve, fraction: f64) -> f64 {
    let at = (fraction * f64::from(END)).clamp(0., f64::from(END));
    let points = &curve.points;
    let next = points.partition_point(|point| f64::from(point.at) <= at);
    match (next.checked_sub(1), points.get(next)) {
        (Some(last), Some(&next)) => between(points[last], next, at),
        (Some(last), None) => f64::from(points[last].energy),
        (None, _) => points.first().map_or(0., |point| f64::from(point.energy)),
    }
}

/// A named shape, scaled so that its lowest point is `low` and its highest `high`.
pub fn template(shape: Shape, low: u8, high: u8) -> Result<Curve> {
    // Position in the set, and height as a percentage of the range.
    let outline: &[(u16, u16)] = match shape {
        Shape::SlowBuild => &[(0, 0), (4000, 35), (9000, 100), (END, 100)],
        Shape::PeaksAndValleys => &[
            (0, 0),
            (2000, 70),
            (3500, 35),
            (5500, 85),
            (7000, 45),
            (8800, 100),
            (END, 60),
        ],
        Shape::DipAndClimb => &[(0, 60), (3500, 0), (END, 100)],
        Shape::Opening => &[(0, 0), (2500, 10), (6000, 50), (8500, 100), (END, 80)],
        Shape::Closing => &[(0, 75), (2000, 100), (6000, 80), (END, 0)],
        Shape::Custom => anyhow::bail!("Choose a curve shape."),
    };
    let span = u16::from(high - low);
    let points = outline
        .iter()
        .map(|&(at, height)| Point {
            at,
            energy: low + ((span * height + 50) / 100) as u8,
        })
        .collect();
    Ok(Curve {
        shape,
        low,
        high,
        points,
    })
}

/// A curve from a drawn line, given as `{at, energy}` in the order drawn. Where the line
/// doubles back, what was drawn last wins. Entries without two numbers are dropped.
pub fn freehand(raw: &[Value], low: u8, high: u8) -> Result<Curve> {
    ensure!(
        raw.len() <= MAX_RAW,
        "A freehand curve can hold at most 10,000 raw points."
    );
    let mut drawn = BTreeMap::new();
    let mut previous: Option<u16> = None;
    for point in raw {
        let Some((at, energy)) = point["at"].as_f64().zip(point["energy"].as_f64()) else {
            continue;
        };
        let at = at.round().clamp(0., f64::from(END)) as u16;
        let energy = energy.round().clamp(f64::from(low), f64::from(high)) as u8;
        // The stroke from the last point to this one replaces what was under it.
        if let Some(from) = previous.filter(|&from| from != at) {
            let swept = if from < at {
                from + 1..=at
            } else {
                at..=from - 1
            };
            let old: Vec<_> = drawn.range(swept).map(|(&at, _)| at).collect();
            for at in old {
                drawn.remove(&at);
            }
        }
        drawn.insert(at, energy);
        previous = Some(at);
    }
    let (&first, &last) = drawn
        .values()
        .next()
        .zip(drawn.values().next_back())
        .context("Draw a curve first.")?;
    drawn.entry(0).or_insert(first);
    drawn.entry(END).or_insert(last);
    let drawn: Vec<_> = drawn
        .into_iter()
        .map(|(at, energy)| Point { at, energy })
        .collect();
    Ok(Curve {
        shape: Shape::Custom,
        low,
        high,
        points: simplify(&drawn),
    })
}

/// Keeps the ends, then adds the point furthest off the line so far, until close enough.
fn simplify(drawn: &[Point]) -> Vec<Point> {
    let mut kept = vec![0, drawn.len() - 1];
    while kept.len() < MAX_POINTS {
        let worst = kept
            .windows(2)
            .enumerate()
            .flat_map(|(slot, pair)| {
                (pair[0] + 1..pair[1]).map(move |index| {
                    let line = between(drawn[pair[0]], drawn[pair[1]], f64::from(drawn[index].at));
                    (
                        (f64::from(drawn[index].energy) - line).abs(),
                        slot + 1,
                        index,
                    )
                })
            })
            .max_by(|a, b| a.0.total_cmp(&b.0));
        match worst {
            Some((error, slot, index)) if error > TOLERANCE => kept.insert(slot, index),
            _ => break,
        }
    }
    kept.into_iter().map(|index| drawn[index]).collect()
}

/// The curve through anchors in the order they are played, each a fraction of the set and
/// a level from 1 to 10. The first and last levels hold to the ends.
pub fn anchored(anchors: &[(f64, u8)], low: u8, high: u8) -> Result<Curve> {
    let mut points: Vec<Point> = anchors
        .iter()
        .map(|&(fraction, level)| Point {
            at: (fraction * f64::from(END))
                .round()
                .clamp(0., f64::from(END)) as u16,
            energy: level.saturating_mul(10).clamp(low, high),
        })
        .collect();
    ensure!(
        !points.is_empty() && points.windows(2).all(|pair| pair[0].at < pair[1].at),
        "Two anchors fall at the same time, or both after the target length."
    );
    if points[0].at > 0 {
        points.insert(0, Point { at: 0, ..points[0] });
    }
    let last = points[points.len() - 1];
    if last.at < END {
        points.push(Point { at: END, ..last });
    }
    Ok(Curve {
        shape: Shape::Custom,
        low,
        high,
        points,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SHAPES: [Shape; 5] = [
        Shape::SlowBuild,
        Shape::PeaksAndValleys,
        Shape::DipAndClimb,
        Shape::Opening,
        Shape::Closing,
    ];

    fn pairs(curve: &Curve) -> Vec<(u16, u8)> {
        curve.points.iter().map(|p| (p.at, p.energy)).collect()
    }

    fn drawn(points: &[(f64, f64)], low: u8, high: u8) -> Curve {
        let raw: Vec<_> = points
            .iter()
            .map(|(at, energy)| json!({"at": at, "energy": energy}))
            .collect();
        freehand(&raw, low, high).unwrap()
    }

    #[test]
    fn shapes_fill_their_range() {
        for shape in SHAPES {
            for (low, high) in [(10, 100), (33, 71), (55, 55), (10, 10), (100, 100)] {
                let curve = template(shape, low, high).unwrap();
                curve.check().unwrap();
                let energies = curve.points.iter().map(|point| point.energy);
                assert_eq!(energies.clone().min(), Some(low), "{shape:?}");
                assert_eq!(energies.max(), Some(high), "{shape:?}");
                assert_eq!((curve.points[0].at, curve.shape), (0, shape));
                assert_eq!(curve.points.last().unwrap().at, END);
            }
        }
        let ends = |shape| {
            let curve = template(shape, 20, 80).unwrap();
            (curve.points[0].energy, curve.points.last().unwrap().energy)
        };
        assert_eq!(ends(Shape::SlowBuild), (20, 80));
        assert_eq!(ends(Shape::PeaksAndValleys), (20, 56));
        assert_eq!(ends(Shape::DipAndClimb), (56, 80));
        assert_eq!(ends(Shape::Opening), (20, 68));
        assert_eq!(ends(Shape::Closing), (65, 20));
        assert!(template(Shape::Custom, 10, 100).is_err());
    }

    #[test]
    fn reads_targets_at_and_between_points() {
        let curve = template(Shape::DipAndClimb, 10, 100).unwrap();
        for (fraction, target) in [
            (-1., 64.),
            (0., 64.),
            (0.175, 37.),
            (0.35, 10.),
            (0.675, 55.),
            (1., 100.),
            (3., 100.),
        ] {
            assert!(
                (target_at(&curve, fraction) - target).abs() < 1e-9,
                "{fraction}: {}",
                target_at(&curve, fraction)
            );
        }
    }

    #[test]
    fn cleans_freehand_input() {
        // Clamped, rounded, and held out to both ends.
        let curve = drawn(&[(2000.4, 5.), (5000., 500.), (7000., 62.6)], 20, 90);
        assert_eq!(
            pairs(&curve),
            [(0, 20), (2000, 20), (5000, 90), (7000, 63), (END, 63)]
        );
        // A straight line keeps only its ends.
        let line: Vec<_> = (0..=1000)
            .map(|i| (f64::from(i) * 10., 10. + f64::from(i) * 0.09))
            .collect();
        assert_eq!(pairs(&drawn(&line, 10, 100)), [(0, 10), (END, 100)]);
        // Drawing back over a stretch replaces it.
        let redrawn = drawn(
            &[(0., 20.), (6000., 80.), (10000., 80.), (4000., 30.)],
            10,
            100,
        );
        assert_eq!(pairs(&redrawn), [(0, 20), (4000, 30), (END, 80)]);
        // Noise is cut to the limit, ends kept.
        let noise: Vec<_> = (0..=5000)
            .map(|i| (f64::from(i) * 2., if i % 2 == 0 { 10. } else { 100. }))
            .collect();
        let curve = drawn(&noise, 10, 100);
        curve.check().unwrap();
        assert_eq!(curve.points.len(), MAX_POINTS);
        assert_eq!(
            pairs(&drawn(&[(5000., 40.)], 10, 100)),
            [(0, 40), (END, 40)]
        );
        let junk = [json!(null), json!({"at": 1}), json!({"energy": "5"})];
        assert_eq!(
            freehand(&junk, 10, 100).unwrap_err().to_string(),
            "Draw a curve first."
        );
        assert!(freehand(&vec![json!(null); MAX_RAW + 1], 10, 100).is_err());
    }

    #[test]
    fn draws_through_anchors() {
        let curve = anchored(&[(0.1, 2), (0.5, 9), (0.9, 4)], 30, 80).unwrap();
        assert_eq!(
            pairs(&curve),
            [(0, 30), (1000, 30), (5000, 80), (9000, 40), (END, 40)]
        );
        assert!(anchored(&[(1.2, 5), (1.4, 5)], 10, 100).is_err());
    }
}
