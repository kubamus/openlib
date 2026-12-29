//! What the networks are told about each bar.

use super::{BANDS, CURVE_RATE, typical_level};

pub(crate) const COUNT: usize = 162;
/// A bar is cut into this many equal steps to see its rhythm.
const STEPS: usize = 16;
/// The bands of a pattern: all but the whole mix.
const PARTS: usize = BANDS - 1;
const PATTERN: usize = STEPS * PARTS;
/// The level of bars before the first and after the last one.
const OUTSIDE: f32 = -3.0;

/// The level in dB of a byte in the loudness curve.
pub(super) fn level(stored: u8) -> f32 {
    f32::from(stored) * 0.5 - 100.0
}

/// How loud the bars are, relative to the loud parts of the song, in tens of dB.
struct Sound {
    levels: Vec<[f32; BANDS]>,
    patterns: Vec<Vec<f32>>,
}

impl Sound {
    fn new(curve: &[u8], bars: &[f64]) -> Self {
        let rows = curve.len() / BANDS;
        let loud: Vec<f32> = (0..BANDS).map(|band| typical_level(curve, band)).collect();
        let powers: Vec<f32> = (0..=255).map(|stored| 10f32.powf(level(stored) / 10.0)).collect();
        let relative = |start: f64, end: f64, band: usize| {
            let from = ((start * CURVE_RATE) as usize).min(rows - 1);
            let to = ((end * CURVE_RATE).ceil() as usize).clamp(from + 1, rows);
            let mut sum = 0.0;
            for row in from..to {
                sum += powers[usize::from(curve[row * BANDS + band])];
            }
            let decibels = 10.0 * (sum / (to - from) as f32).max(1e-10).log10();
            (decibels - loud[band]).clamp(-40.0, 12.0) / 10.0
        };
        let mut sound = Self {
            levels: Vec::new(),
            patterns: Vec::new(),
        };
        for bar in bars.windows(2) {
            let (start, length) = (bar[0], bar[1] - bar[0]);
            sound
                .levels
                .push(std::array::from_fn(|band| relative(start, bar[1], band)));
            let mut pattern = Vec::with_capacity(PATTERN);
            for step in 0..STEPS {
                let from = start + length * step as f64 / STEPS as f64;
                let to = from + length / STEPS as f64;
                pattern.extend((1..BANDS).map(|band| relative(from, to, band)));
            }
            sound.patterns.push(pattern);
        }
        sound
    }

    /// The patterns without the level of each band in the bar, so that a repeated melody or rap
    /// line is recognised over another backing.
    fn shapes(&self) -> Vec<Vec<f32>> {
        let mut shapes = self.patterns.clone();
        for shape in &mut shapes {
            for part in 0..PARTS {
                let sum: f32 = (0..STEPS).map(|step| shape[step * PARTS + part]).sum();
                for step in 0..STEPS {
                    shape[step * PARTS + part] -= sum / STEPS as f32;
                }
            }
        }
        shapes
    }

    fn mean_level(&self, from: usize, to: usize) -> [f32; BANDS] {
        if to <= from {
            return [OUTSIDE; BANDS];
        }
        let mut mean = [0.0; BANDS];
        for levels in &self.levels[from..to] {
            for (sum, level) in mean.iter_mut().zip(levels) {
                *sum += level / (to - from) as f32;
            }
        }
        mean
    }

    /// The level of one band in a quarter of a bar.
    fn quarter(&self, bar: usize, quarter: usize, part: usize) -> f32 {
        let steps = STEPS / 4;
        (0..steps)
            .map(|step| self.patterns[bar][(quarter * steps + step) * PARTS + part])
            .sum::<f32>()
            / steps as f32
    }
}

/// How alike every two bars are, from -1 to 1.
struct Likeness {
    bars: usize,
    values: Vec<f32>,
}

impl Likeness {
    /// `least` keeps bars that hardly differ from the average one from looking distinct.
    fn new(patterns: &[Vec<f32>], least: f32) -> Self {
        let bars = patterns.len();
        let mut average = vec![0.0; PATTERN];
        for pattern in patterns {
            for (sum, value) in average.iter_mut().zip(pattern) {
                *sum += value / bars as f32;
            }
        }
        let distinct: Vec<Vec<f32>> = patterns
            .iter()
            .map(|pattern| {
                let mut own: Vec<f32> =
                    pattern.iter().zip(&average).map(|(value, mean)| value - mean).collect();
                let length = own.iter().map(|v| v * v).sum::<f32>().sqrt().max(least);
                own.iter_mut().for_each(|value| *value /= length);
                own
            })
            .collect();
        let mut values = vec![0.0; bars * bars];
        for a in 0..bars {
            for b in a..bars {
                let product = distinct[a].iter().zip(&distinct[b]).map(|(x, y)| x * y).sum();
                values[a * bars + b] = product;
                values[b * bars + a] = product;
            }
        }
        Self { bars, values }
    }

    fn at(&self, a: usize, b: usize) -> f32 {
        self.values[a * self.bars + b]
    }

    /// How much more the bars on each side of `bar` are like each other than like the other side.
    fn contrast(&self, bar: usize, reach: usize) -> f32 {
        let (from, to) = (bar.saturating_sub(reach), (bar + reach).min(self.bars));
        let (mut within, mut across) = (0.0, 0.0);
        let (mut within_count, mut across_count) = (0.0, 0.0);
        for a in from..to {
            for b in from..to {
                if a == b {
                    continue;
                }
                if (a < bar) == (b < bar) {
                    within += self.at(a, b);
                    within_count += 1.0;
                } else {
                    across += self.at(a, b);
                    across_count += 1.0;
                }
            }
        }
        if across_count > 0.0 {
            within / f32::max(within_count, 1.0) - across / across_count
        } else {
            0.0
        }
    }

    /// Whether a passage that is heard elsewhere starts or ends at `bar`, how well the bars after
    /// and before it are matched elsewhere, and how often the ones after it are.
    fn repeats(&self, bar: usize, length: usize) -> [f32; 5] {
        const UNKNOWN: f32 = -0.2;
        let (mut starts, mut ends, mut after, mut before) = (-1f32, -1f32, -1f32, -1f32);
        let mut count = 0.0;
        for other in 0..self.bars {
            if other.abs_diff(bar) < 4 {
                continue;
            }
            let forward = if bar + length <= self.bars && other + length <= self.bars {
                (0..length).map(|step| self.at(bar + step, other + step)).sum::<f32>()
                    / length as f32
            } else {
                UNKNOWN
            };
            let backward = if bar >= length && other >= length {
                (1..=length).map(|step| self.at(bar - step, other - step)).sum::<f32>()
                    / length as f32
            } else {
                UNKNOWN
            };
            starts = starts.max(forward - backward);
            ends = ends.max(backward - forward);
            after = after.max(forward);
            before = before.max(backward);
            if forward > 0.6 {
                count += 1.0;
            }
        }
        [starts, ends, after, before, f32::min(count, 8.0) / 4.0]
    }
}

/// `COUNT` numbers for every bar. The order is part of the trained model.
pub(crate) fn features(curve: &[u8], bars: &[f64]) -> Vec<Vec<f32>> {
    if curve.len() < BANDS || bars.len() < 2 {
        return Vec::new();
    }
    let count = bars.len() - 1;
    let sound = Sound::new(curve, bars);
    let alike = [
        Likeness::new(&sound.patterns, 0.3),
        Likeness::new(&sound.shapes(), 0.2),
    ];
    (0..count)
        .map(|bar| {
            let mut row = Vec::with_capacity(COUNT);
            for offset in -8..8 {
                let near = bar.checked_add_signed(offset).and_then(|near| sound.levels.get(near));
                row.extend(near.unwrap_or(&[OUTSIDE; BANDS]));
            }
            for reach in [4, 8, 16] {
                let before = sound.mean_level(bar.saturating_sub(reach), bar);
                let after = sound.mean_level(bar, (bar + reach).min(count));
                row.extend(after.iter().zip(before).map(|(after, before)| after - before));
            }
            // A fill in the bar before, and the attack of this one.
            for quarter in 0..4 {
                for part in 0..PARTS {
                    let level = |bar| sound.quarter(bar, quarter, part);
                    row.push(if bar >= 2 { level(bar - 1) - level(bar - 2) } else { 0.0 });
                    row.push(if bar >= 1 { level(bar) - level(bar - 1) } else { 0.0 });
                }
            }
            for alike in &alike {
                row.extend([2, 4, 8, 16].map(|reach| alike.contrast(bar, reach)));
                row.extend([4, 8].iter().flat_map(|&length| alike.repeats(bar, length)));
            }
            let own = sound.levels[bar][0];
            let quieter = sound.levels.iter().filter(|levels| levels[0] < own).count();
            let (position, left) = (bar as f32, (count - bar) as f32);
            row.extend([
                position / count as f32,
                (position / 16.0).min(1.0),
                (left / 16.0).min(1.0),
                (position / 4.0).min(1.0),
                (left / 4.0).min(1.0),
                quieter as f32 / count as f32,
                (bars[bar + 1] - bars[bar]) as f32 - 2.0,
            ]);
            row
        })
        .collect()
}
