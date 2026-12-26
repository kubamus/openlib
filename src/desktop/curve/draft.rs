//! A curve while it is being edited. Nothing here reaches the library before Apply.

use anyhow::{Context, Result, ensure};
use openlib::set_curve::{Curve, END, Point, Shape, freehand, target_at, template};
use serde_json::json;

/// What a curve can hold, as in `openlib::set_curve`.
const MOST_POINTS: usize = 64;
const LOWEST: u8 = 10;
const HIGHEST: u8 = 100;
/// ↑ and ↓ change a point by half a level.
const ENERGY_STEP: i32 = 5;

/// The shapes in the order they are offered, each with the levels it usually goes between.
pub(in crate::desktop) const SHAPES: [(Shape, &str, u8, u8); 5] = [
    (Shape::SlowBuild, "Slow build", 3, 9),
    (Shape::PeaksAndValleys, "Peaks and valleys", 4, 9),
    (Shape::DipAndClimb, "Dip and climb", 3, 9),
    (Shape::Opening, "Opening set", 2, 6),
    (Shape::Closing, "Closing set", 3, 9),
];

pub(in crate::desktop) fn shaped(shape: Shape) -> Result<Curve> {
    let usual = SHAPES.iter().find(|entry| entry.0 == shape);
    let (_, _, low, high) = usual.context("Choose a curve shape.")?;
    template(shape, low * 10, high * 10)
}

pub(super) struct Draft {
    pub curve: Option<Curve>,
    /// The point the keys and the fields work on.
    pub chosen: usize,
    saved: Option<Curve>,
}

impl Draft {
    pub fn new(saved: Option<Curve>) -> Self {
        Self {
            curve: saved.clone(),
            chosen: 0,
            saved,
        }
    }

    pub fn changed(&self) -> bool {
        self.curve != self.saved
    }

    pub fn points(&self) -> &[Point] {
        self.curve.as_ref().map_or(&[], |curve| &curve.points)
    }

    pub fn point(&self) -> Option<Point> {
        self.points().get(self.chosen).copied()
    }

    /// Takes in what the library has by now. A curve that was not edited follows it.
    pub fn rebase(&mut self, saved: Option<Curve>) {
        if !self.changed() {
            self.replace(saved.clone());
        }
        self.saved = saved;
    }

    /// The first and last point keep their place in time.
    pub fn is_end(&self, index: usize) -> bool {
        index == 0 || index + 1 >= self.points().len()
    }

    pub fn replace(&mut self, curve: Option<Curve>) {
        self.curve = curve;
        self.chosen = self.chosen.min(self.points().len().saturating_sub(1));
    }

    pub fn set_shape(&mut self, shape: Shape) -> Result<()> {
        self.replace(Some(shaped(shape)?));
        Ok(())
    }

    /// Puts edited points in, which makes the curve a custom one.
    fn take(&mut self, points: Vec<Point>) -> bool {
        let Some(curve) = &mut self.curve else {
            return false;
        };
        if curve.points == points {
            return false;
        }
        for point in &points {
            curve.low = curve.low.min(point.energy / 10 * 10);
            curve.high = curve.high.max(point.energy.div_ceil(10) * 10);
        }
        curve.points = points;
        curve.shape = Shape::Custom;
        true
    }

    /// Where a point may go in time: between its neighbours.
    pub fn room(&self, index: usize) -> (u16, u16) {
        let points = self.points();
        if self.is_end(index) {
            let at = points.get(index).map_or(0, |point| point.at);
            return (at, at);
        }
        (points[index - 1].at + 1, points[index + 1].at - 1)
    }

    /// Moves a point as far as its neighbours allow. False when it stays where it was.
    pub fn move_to(&mut self, index: usize, at: f64, energy: f64) -> bool {
        if !at.is_finite() || !energy.is_finite() {
            return false;
        }
        let mut points = self.points().to_vec();
        let (first, last) = self.room(index);
        let Some(point) = points.get_mut(index) else {
            return false;
        };
        point.at = at.round().clamp(f64::from(first), f64::from(last)) as u16;
        point.energy = energy.round().clamp(f64::from(LOWEST), f64::from(HIGHEST)) as u8;
        self.take(points)
    }

    pub fn raise(&mut self, up: bool) -> bool {
        let Some(point) = self.point() else {
            return false;
        };
        let step = if up { ENERGY_STEP } else { -ENERGY_STEP };
        let energy = i32::from(point.energy) + step;
        self.move_to(self.chosen, f64::from(point.at), f64::from(energy))
    }

    /// Moves the chosen point in time by a part of the set.
    pub fn shift(&mut self, by: f64) -> bool {
        let Some(point) = self.point() else {
            return false;
        };
        let at = f64::from(point.at) + by * f64::from(END);
        self.move_to(self.chosen, at, f64::from(point.energy))
    }

    /// Adds a point on the curve and chooses it. Without a curve this starts a level one.
    pub fn add_at(&mut self, at: f64, energy: Option<f64>) -> Result<()> {
        let at = at.round().clamp(0.0, f64::from(END)) as u16;
        let Some(curve) = &self.curve else {
            let energy = energy.unwrap_or(50.0).round().clamp(10.0, 100.0) as u8;
            self.curve = Some(Curve {
                shape: Shape::Custom,
                low: energy / 10 * 10,
                high: energy.div_ceil(10) * 10,
                points: [0, at, END]
                    .into_iter()
                    .enumerate()
                    .filter(|&(index, at)| index != 1 || (at > 0 && at < END))
                    .map(|(_, at)| Point { at, energy })
                    .collect(),
            });
            self.chosen = usize::from(at > 0 && at < END);
            return Ok(());
        };
        ensure!(
            curve.points.len() < MOST_POINTS,
            "A curve can hold at most 64 points."
        );
        let index = curve.points.partition_point(|point| point.at < at);
        if curve.points[index.min(curve.points.len() - 1)].at == at {
            self.chosen = index.min(curve.points.len() - 1);
            return Ok(());
        }
        let on_line = target_at(curve, f64::from(at) / f64::from(END));
        let mut points = curve.points.clone();
        let energy = on_line.round() as u8;
        points.insert(index, Point { at, energy });
        self.take(points);
        self.chosen = index;
        Ok(())
    }

    /// For the button and the key: half-way to the next point, or from the last one back.
    pub fn add_beside(&mut self) -> Result<()> {
        let points = self.points();
        if points.is_empty() {
            return self.add_at(f64::from(END) / 2.0, None);
        }
        let from = self.chosen.min(points.len() - 2);
        let (left, right) = (points[from].at, points[from + 1].at);
        ensure!(right - left > 1, "There is no room for another point here.");
        self.add_at(f64::from(left + (right - left) / 2), None)
    }

    /// The ends stay.
    pub fn remove(&mut self) -> bool {
        if self.is_end(self.chosen) {
            return false;
        }
        let mut points = self.points().to_vec();
        points.remove(self.chosen);
        self.chosen -= 1;
        self.take(points)
    }

    /// Takes in a stroke. It replaces the part of the curve it was drawn over.
    pub fn draw(&mut self, stroke: &[(f64, f64)]) -> Result<()> {
        let raw = |points: &mut dyn Iterator<Item = (f64, f64)>| {
            points
                .map(|(at, energy)| json!({"at": at, "energy": energy}))
                .collect::<Vec<_>>()
        };
        let whole = |at: f64| at.round().clamp(0.0, f64::from(END)) as u16;
        let first = stroke.iter().map(|point| whole(point.0)).min();
        let last = stroke.iter().map(|point| whole(point.0)).max();
        // A click draws nothing.
        let Some((first, last)) = first.zip(last).filter(|(first, last)| first < last) else {
            return Ok(());
        };
        let mut drawn = freehand(&raw(&mut stroke.iter().copied()), LOWEST, HIGHEST)?;
        if let Some(curve) = &self.curve {
            // A straight stroke has no points of its own where it starts and stops.
            let end = |at: u16| Point {
                at,
                energy: target_at(&drawn, f64::from(at) / f64::from(END)).round() as u8,
            };
            let ends = [end(first), end(last)];
            let between = drawn
                .points
                .iter()
                .filter(|point| first < point.at && point.at < last);
            let before = curve.points.iter().filter(|point| point.at < first);
            let after = curve.points.iter().filter(|point| point.at > last);
            let mut joined = before
                .chain(&ends[..1])
                .chain(between)
                .chain(&ends[1..])
                .chain(after)
                .map(|point| (f64::from(point.at), f64::from(point.energy)));
            drawn = freehand(&raw(&mut joined), LOWEST, HIGHEST)?;
        }
        self.replace(Some(snug(drawn)));
        Ok(())
    }
}

/// Sets the range to the whole levels around the points.
pub(super) fn snug(mut curve: Curve) -> Curve {
    let energies = || curve.points.iter().map(|point| point.energy);
    let low = energies().min().unwrap_or(LOWEST);
    let high = energies().max().unwrap_or(HIGHEST);
    (curve.low, curve.high) = (low / 10 * 10, high.div_ceil(10) * 10);
    curve
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(points: &[(u16, u8)]) -> Draft {
        Draft::new(Some(snug(Curve {
            shape: Shape::Custom,
            low: 10,
            high: 100,
            points: points
                .iter()
                .map(|&(at, energy)| Point { at, energy })
                .collect(),
        })))
    }

    fn pairs(draft: &Draft) -> Vec<(u16, u8)> {
        let curve = draft.curve.as_ref().unwrap();
        curve.check().unwrap();
        curve.points.iter().map(|p| (p.at, p.energy)).collect()
    }

    #[test]
    fn a_shape_keeps_its_name_until_a_point_changes() {
        let range = |draft: &Draft| draft.curve.as_ref().map(|curve| (curve.low, curve.high));
        let mut draft = Draft::new(None);
        assert!(!draft.changed());
        draft.set_shape(Shape::Opening).unwrap();
        assert!(draft.changed());
        assert_eq!(range(&draft), Some((20, 60)));
        draft.set_shape(Shape::SlowBuild).unwrap();
        assert_eq!(draft.curve.as_ref().unwrap().shape, Shape::SlowBuild);
        assert_eq!(range(&draft), Some((30, 90)));
        // Down from the lowest energy takes the range along.
        assert!(draft.raise(false));
        assert_eq!(draft.curve.as_ref().unwrap().shape, Shape::Custom);
        assert_eq!(
            (draft.points()[0].energy, range(&draft)),
            (25, Some((20, 90)))
        );
        assert!(draft.set_shape(Shape::Custom).is_err());
        draft.replace(None);
        assert!(!draft.changed());
    }

    #[test]
    fn points_stay_between_their_neighbours_and_ends_in_place() {
        let mut draft = draft(&[(0, 20), (3000, 60), (6000, 40), (END, 40)]);
        assert!(draft.move_to(1, 9000.0, 500.0));
        assert_eq!(pairs(&draft)[1], (5999, 100));
        assert!(draft.move_to(0, 4000.0, 30.0));
        assert_eq!(pairs(&draft)[0], (0, 30));
        assert!(!draft.move_to(0, 9000.0, 30.0));
        for (at, energy) in [(f64::NAN, 50.0), (4000.0, f64::NAN), (f64::INFINITY, 50.0)] {
            assert!(!draft.move_to(1, at, energy));
        }
        assert_eq!(pairs(&draft)[1], (5999, 100));
        draft.chosen = 2;
        assert!(draft.shift(0.1));
        assert_eq!(pairs(&draft)[2], (7000, 40));
        assert!(draft.remove());
        assert_eq!((draft.chosen, draft.points().len()), (1, 3));
        draft.chosen = 2;
        assert!(!draft.remove());
        draft.chosen = 0;
        assert!(!draft.remove());
    }

    #[test]
    fn a_new_point_lies_on_the_curve() {
        let mut draft = draft(&[(0, 20), (END, 60)]);
        draft.add_beside().unwrap();
        assert_eq!(pairs(&draft), [(0, 20), (5000, 40), (END, 60)]);
        assert_eq!(draft.chosen, 1);
        draft.chosen = 2;
        draft.add_beside().unwrap();
        assert_eq!((pairs(&draft)[2], draft.chosen), ((7500, 50), 2));
        // On a point that is there already it only chooses.
        draft.add_at(5000.0, None).unwrap();
        assert_eq!((draft.points().len(), draft.chosen), (4, 1));
        for _ in 0..200 {
            let _ = draft.add_beside();
        }
        pairs(&draft);
        assert!(draft.points().len() <= MOST_POINTS);

        let mut empty = Draft::new(None);
        empty.add_beside().unwrap();
        assert_eq!(pairs(&empty), [(0, 50), (5000, 50), (END, 50)]);
        let mut empty = Draft::new(None);
        empty.add_at(0.0, Some(72.0)).unwrap();
        assert_eq!((pairs(&empty), empty.chosen), (vec![(0, 72), (END, 72)], 0));
    }

    #[test]
    fn a_newer_saved_curve_replaces_only_one_that_was_not_edited() {
        let newer = Some(shaped(Shape::Closing).unwrap());
        let mut untouched = draft(&[(0, 20), (END, 60)]);
        untouched.rebase(newer.clone());
        assert!(untouched.curve == newer && !untouched.changed());
        let mut edited = draft(&[(0, 20), (END, 60)]);
        assert!(edited.raise(true));
        edited.rebase(newer);
        assert_eq!(pairs(&edited), [(0, 25), (END, 60)]);
        assert!(edited.changed());
    }

    #[test]
    fn a_stroke_replaces_what_is_under_it() {
        let mut draft = draft(&[(0, 20), (3000, 60), (6000, 40), (END, 40)]);
        draft.draw(&[(2000.0, 90.0)]).unwrap();
        assert!(!draft.changed());
        // Drawn from right to left.
        draft.draw(&[(4000.0, 80.0), (2000.0, 80.0)]).unwrap();
        assert_eq!(
            pairs(&draft),
            [(0, 20), (2000, 80), (4000, 80), (6000, 40), (END, 40)]
        );
        let drawn = draft.curve.as_ref().unwrap();
        assert_eq!((drawn.low, drawn.high), (20, 80));
        let mut empty = Draft::new(None);
        empty.draw(&[(2000.0, 30.0), (8000.0, 70.0)]).unwrap();
        assert_eq!(pairs(&empty), [(0, 30), (2000, 30), (8000, 70), (END, 70)]);
    }
}
