//! What can be said about how tracks sound, from one vector each. Pure maths: the library
//! stores the vectors, `crate::audio::vibe` makes them.
//!
//! A vector is the plain mean of unit vectors of a few windows, so its product with an axis is
//! the mean score of those windows. Tracks are compared by the angle between their vectors.

use crate::audio::vibe::DIMENSIONS;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

pub(crate) const AXES: usize = 7;
/// A position this far from the middle is what makes a track have the vibe of that pole.
const HAS: i8 = 2;
const FURTHEST: f64 = 5.;
/// Tracks less alike than this never share a custom vibe.
pub(crate) const LOWEST_CUT: f64 = 0.6;
pub(crate) const CUSTOM: &str = "custom:";

pub(crate) struct Axis {
    pub id: &'static str,
    pub low: &'static str,
    pub high: &'static str,
    median: f64,
    spread: f64,
}

const fn axis(
    id: &'static str,
    low: &'static str,
    high: &'static str,
    median: f64,
    spread: f64,
) -> Axis {
    Axis {
        id,
        low,
        high,
        median,
        spread,
    }
}

/// In the order of the rows in vibe-axes.bin. The medians and spreads are provisional: they
/// come from one real library of 373 tracks.
pub(crate) const SCALE: [Axis; AXES] = [
    axis("bright", "dark", "bright", 0.0043, 0.1704),
    axis("driving", "chilled", "driving", 0.1651, 0.1394),
    axis("hard", "smooth", "hard", 0.0967, 0.1054),
    axis("vocal", "instrumental", "vocal", -0.0331, 0.0590),
    axis("organic", "electronic", "organic", -0.2035, 0.0626),
    axis("percussive", "melodic", "percussive", -0.2137, 0.0693),
    axis("hypnotic", "varied", "hypnotic", -0.0175, 0.0597),
];

/// One direction for each axis, little-endian.
static DIRECTIONS: LazyLock<Vec<f32>> = LazyLock::new(|| {
    let floats = floats(include_bytes!("../assets/models/vibe-axes.bin"));
    assert_eq!(floats.len(), AXES * DIMENSIONS);
    floats
});

pub(crate) type Scores = [f64; AXES];
pub(crate) type Positions = [i8; AXES];

fn floats(bytes: &[u8]) -> Vec<f32> {
    let (floats, _) = bytes.as_chunks::<4>();
    floats.iter().copied().map(f32::from_le_bytes).collect()
}

pub(crate) fn to_bytes(vector: &[f32]) -> Vec<u8> {
    vector.iter().copied().flat_map(f32::to_le_bytes).collect()
}

/// A stored vector, or None where no analysis can have made it.
pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Vec<f32>> {
    (bytes.len() == DIMENSIONS * 4)
        .then(|| floats(bytes))
        .filter(|vector| valid(vector))
}

pub(crate) fn valid(vector: &[f32]) -> bool {
    vector.len() == DIMENSIONS
        && vector.iter().all(|value| value.is_finite())
        && (0.05..=1.001).contains(&norm(vector))
}

pub(crate) fn is_unit(vector: &[f32]) -> bool {
    valid(vector) && (norm(vector) - 1.).abs() < 1e-3
}

/// Summed in lanes, which the compiler turns into vector instructions.
pub(crate) fn dot(one: &[f32], other: &[f32]) -> f64 {
    let ((ones, one_rest), (others, other_rest)) = (one.as_chunks::<16>(), other.as_chunks::<16>());
    let mut lanes = [0_f32; 16];
    for (one, other) in ones.iter().zip(others) {
        for lane in 0..16 {
            lanes[lane] += one[lane] * other[lane];
        }
    }
    let rest: f32 = one_rest.iter().zip(other_rest).map(|(a, b)| a * b).sum();
    f64::from(lanes.iter().sum::<f32>() + rest)
}

fn norm(vector: &[f32]) -> f64 {
    dot(vector, vector).sqrt()
}

/// The same direction at length one. Nothing at all stays nothing.
pub(crate) fn unit(vector: &[f32]) -> Vec<f32> {
    let norm = norm(vector);
    if norm < 1e-6 {
        return vec![0.; vector.len()];
    }
    vector
        .iter()
        .map(|value| (f64::from(*value) / norm) as f32)
        .collect()
}

/// The plain mean. Its product with a unit vector is the mean cosine to all of them.
pub(crate) fn mean<'a>(vectors: impl IntoIterator<Item = &'a [f32]>) -> Option<Vec<f32>> {
    let (mut sum, mut count) = (Vec::new(), 0_u32);
    for vector in vectors {
        sum.resize(vector.len(), 0_f64);
        for (sum, value) in sum.iter_mut().zip(vector) {
            *sum += f64::from(*value);
        }
        count += 1;
    }
    let mean = |sum: f64| (sum / f64::from(count)) as f32;
    (count > 0).then(|| sum.into_iter().map(mean).collect())
}

pub(crate) fn scores(vector: &[f32]) -> Scores {
    std::array::from_fn(|axis| dot(vector, &DIRECTIONS[axis * DIMENSIONS..][..DIMENSIONS]))
}

/// A vector that the standard scale puts at these positions, for tests of the window. Going to
/// each target in turn comes to all of them, because the directions are independent.
#[cfg(debug_assertions)]
pub(crate) fn made_up(positions: &Positions) -> Vec<f32> {
    let mut vector = vec![0_f32; DIMENSIONS];
    for turn in 0..200 * AXES {
        let axis = turn % AXES;
        let direction = &DIRECTIONS[axis * DIMENSIONS..][..DIMENSIONS];
        let target = SCALE[axis].median + f64::from(positions[axis]) / 2. * SCALE[axis].spread;
        let step = (target - dot(&vector, direction)) / dot(direction, direction);
        for (value, direction) in vector.iter_mut().zip(direction) {
            *value += step as f32 * direction;
        }
    }
    // Some extremes do not go together. Those end nearer to the middle.
    let shrink = norm(&vector).max(1.) as f32;
    vector.iter().map(|value| value / shrink).collect()
}

/// How two tracks compare, in words that can be shown.
pub(crate) fn closeness(cosine: f64) -> &'static str {
    match cosine {
        0.80.. => "close",
        0.65.. => "some",
        _ => "far",
    }
}

/// Turns scores into positions from -5 to 5.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Scale {
    pub median: Scores,
    pub spread: Scores,
}

impl Scale {
    pub fn standard() -> Self {
        Self {
            median: SCALE.map(|axis| axis.median),
            spread: SCALE.map(|axis| axis.spread),
        }
    }

    /// The middle and the usual width of the tracks given. Tracks that are all alike on an axis
    /// must not be pulled apart by it, so half the built-in width is the least.
    pub fn fit(tracks: &[Scores]) -> Self {
        let mut scale = Self::standard();
        if tracks.is_empty() {
            return scale;
        }
        for axis in 0..AXES {
            let mut values: Vec<_> = tracks.iter().map(|scores| scores[axis]).collect();
            values.sort_by(f64::total_cmp);
            let at = |part: f64| {
                let place = part * (values.len() - 1) as f64;
                let (low, high) = (
                    values[place.floor() as usize],
                    values[place.ceil() as usize],
                );
                low + (high - low) * place.fract()
            };
            scale.median[axis] = at(0.5);
            // For a normal distribution this is the standard deviation, without its weakness
            // for a few extreme tracks.
            scale.spread[axis] = ((at(0.75) - at(0.25)) / 1.349).max(SCALE[axis].spread / 2.);
        }
        scale
    }

    pub fn valid(&self) -> bool {
        (0..AXES).all(|axis| {
            // No score is further from zero than this, as no sound is longer than one.
            let furthest = norm(&DIRECTIONS[axis * DIMENSIONS..][..DIMENSIONS]) * 1.01;
            // No fit goes below half of the built-in width.
            let widths = SCALE[axis].spread * 0.499..=2. * furthest;
            self.median[axis].abs() <= furthest && widths.contains(&self.spread[axis])
        })
    }

    pub fn positions(&self, scores: &Scores) -> Positions {
        std::array::from_fn(|axis| {
            let steps = 2. * (scores[axis] - self.median[axis]) / self.spread[axis];
            steps.round().clamp(-FURTHEST, FURTHEST) as i8
        })
    }
}

/// What a vibe id means.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Vibe<'a> {
    /// An axis and which way along it, -1 or 1.
    Pole(usize, i8),
    Custom(&'a str),
}

impl<'a> Vibe<'a> {
    pub fn parse(id: &'a str) -> Option<Self> {
        if id
            .strip_prefix(CUSTOM)
            .is_some_and(|rest| !rest.trim().is_empty())
        {
            return Some(Self::Custom(id));
        }
        SCALE.iter().enumerate().find_map(|(index, axis)| {
            [(axis.low, -1), (axis.high, 1)]
                .into_iter()
                .find_map(|(name, way)| (name == id).then_some(Self::Pole(index, way)))
        })
    }

    pub fn opposite(self, other: Self) -> bool {
        matches!((self, other), (Self::Pole(one, up), Self::Pole(two, down)) if one == two && up != down)
    }
}

/// Whether a track at `position` has the vibe that lies `way` along the axis.
pub(crate) fn has_pole(position: i8, way: i8) -> bool {
    position * way >= HAS
}

/// The vibes a track has by its positions, in axis order.
pub(crate) fn poles(positions: &Positions) -> impl Iterator<Item = &'static str> {
    SCALE.iter().zip(*positions).filter_map(|(axis, position)| {
        if has_pole(position, 1) {
            Some(axis.high)
        } else {
            has_pole(position, -1).then_some(axis.low)
        }
    })
}

/// A vibe learned from examples, as it is compared with tracks.
#[derive(Clone, Debug)]
pub(crate) struct Custom {
    pub id: String,
    pub name: String,
    /// None where it was learned from vectors of another extractor. No track has it then.
    pub centre: Option<Vec<f32>>,
    pub cut: f64,
    pub examples: HashSet<String>,
}

impl Custom {
    fn has(&self, id: &str, unit: &[f32]) -> bool {
        self.centre
            .as_ref()
            .is_some_and(|centre| self.examples.contains(id) || dot(unit, centre) >= self.cut)
    }
}

/// What is known of an analysed track.
#[derive(Clone, Debug)]
pub(crate) struct Heard {
    pub unit: Vec<f32>,
    pub scores: Scores,
    pub positions: Positions,
    /// Which custom vibes it has, as bits by their place in the list.
    customs: u64,
}

impl Heard {
    pub fn new(id: &str, vector: &[f32], scale: &Scale, customs: &[Custom]) -> Self {
        let (unit, scores) = (unit(vector), scores(vector));
        Self {
            positions: scale.positions(&scores),
            customs: customs
                .iter()
                .take(64)
                .enumerate()
                .filter(|(_, custom)| custom.has(id, &unit))
                .fold(0, |bits, (index, _)| bits | 1 << index),
            unit,
            scores,
        }
    }

    pub fn has_custom(&self, index: usize) -> bool {
        self.customs >> index & 1 == 1
    }
}

/// What examples have in common.
pub(crate) struct Learned {
    pub centre: Vec<f32>,
    pub cut: f64,
    /// For each example, its cosine to the centre of the others.
    pub alone: Vec<f64>,
}

impl Learned {
    pub fn from(examples: &[&[f32]]) -> Self {
        let alone: Vec<_> = (0..examples.len())
            .map(|left_out| {
                let others = examples.iter().enumerate();
                let others = others.filter(|(index, _)| *index != left_out);
                mean(others.map(|(_, unit)| *unit))
                    .map_or(0., |mean| dot(examples[left_out], &unit(&mean)))
            })
            .collect();
        let (mean_cosine, deviation) = spread(&alone);
        Self {
            centre: unit(&mean(examples.iter().copied()).unwrap_or_default()),
            cut: (mean_cosine - deviation).max(LOWEST_CUT),
            alone,
        }
    }

    /// How alike the examples are.
    pub fn agreement(&self) -> f64 {
        spread(&self.alone).0
    }

    /// The examples that sound unlike the others: far below the rest, or too far from them to
    /// be found by any vibe.
    pub fn unlike(&self) -> impl Iterator<Item = usize> {
        let (mean, deviation) = spread(&self.alone);
        let limit = (mean - 2. * deviation).max(LOWEST_CUT);
        let alone = self.alone.iter().enumerate();
        // The slack keeps examples that are all the same from being called odd by rounding.
        alone.filter_map(move |(index, cosine)| (cosine + 1e-6 < limit).then_some(index))
    }
}

/// Mean and standard deviation.
fn spread(values: &[f64]) -> (f64, f64) {
    let count = values.len().max(1) as f64;
    let mean = values.iter().sum::<f64>() / count;
    let square = values
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f64>()
        / count;
    (mean, square.sqrt())
}

pub(crate) const NEIGHBOURS: usize = 10;
const AGREE: usize = 7;
const ARTISTS: usize = 3;

/// A track with a genre. The same number is the same genre, and the same artist.
pub(crate) struct Labelled<'a> {
    pub unit: &'a [f32],
    pub genre: usize,
    pub artist: Option<usize>,
}

pub(crate) struct Verdict {
    pub genre: usize,
    /// The neighbours that agree, nearest first.
    pub support: Vec<usize>,
}

/// The genre most of the nearest tracks have, if enough of them and enough artists agree.
pub(crate) fn genre(unit: &[f32], labelled: &[Labelled<'_>]) -> Option<Verdict> {
    let mut near: Vec<_> = labelled
        .iter()
        .enumerate()
        .map(|(index, track)| (dot(unit, track.unit), index))
        .collect();
    let order = |a: &(f64, usize), b: &(f64, usize)| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1));
    if near.len() > NEIGHBOURS {
        near.select_nth_unstable_by(NEIGHBOURS - 1, order);
        near.truncate(NEIGHBOURS);
    }
    near.sort_unstable_by(order);
    let mut votes: HashMap<usize, Vec<usize>> = HashMap::new();
    for (_, index) in near {
        votes.entry(labelled[index].genre).or_default().push(index);
    }
    // More than half agree, so there is at most one.
    let (genre, support) = votes
        .into_iter()
        .find(|(_, tracks)| tracks.len() >= AGREE)?;
    let artists: HashSet<_> = support
        .iter()
        .filter_map(|&index| labelled[index].artist)
        .collect();
    (artists.len() >= ARTISTS).then_some(Verdict { genre, support })
}

#[cfg(test)]
mod tests;
