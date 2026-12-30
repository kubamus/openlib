//! Moves the pitch of a finished stretch of audio and leaves its timing alone.
//!
//! Resampling moves the pitch, which also changes the length. A phase vocoder then puts the
//! length back: it lays overlapping windows of the resampled audio on the output, closer together
//! or further apart, and turns their phases so that every tone goes on where it was. Each window
//! gets its place from the start of the audio, not from the window before, so nothing drifts.

use rustfft::{Fft, FftPlanner, num_complex::Complex};
use std::{f64::consts::PI, ops::Range, sync::Arc};

type Value = Complex<f32>;

/// Frames of output from one window to the next.
const HOP: usize = 512;
/// The windows. The long one keeps bass notes apart, the short one keeps hats short.
const LONG: usize = 4096;
const SHORT: usize = 2048;
/// Where the short window takes over, in its own bins: about 1.2 kHz.
const CROSSOVER: Range<usize> = 52..60;
/// Tones below this bin of the short window reach into the crossover, where both windows must
/// agree. They follow the long one.
const SHARED: usize = CROSSOVER.end + 5;
/// This far around an attack nothing is stretched, so that it stays whole.
const HOLD: f64 = 1024.0;

/// Zero crossings of the resampling filter on each side, and its steps between two frames.
const ZEROS: f64 = 32.0;
const PHASES: usize = 256;

/// Simple work on every sample asks this often whether it is still wanted.
const PART: usize = 1 << 18;

/// Frames in which the loudness is measured to find attacks.
const BLOCK: usize = 64;

/// `input` (44.1 kHz stereo) with its pitch moved by `cents`, at most two octaves. Frame `n` of
/// the result is frame `n` of the input. What is not a number becomes silence.
/// `None` if `wanted` says no meanwhile.
pub fn shift_pitch(
    input: [&[f32]; 2],
    cents: f64,
    wanted: &(dyn Fn() -> bool + Sync),
) -> Option<[Vec<f32>; 2]> {
    if !wanted() {
        return None;
    }
    let count = input[0].len().max(input[1].len());
    let mut peak = 0.0_f32;
    for part in input.iter().flat_map(|side| side.chunks(PART)) {
        if !wanted() {
            return None;
        }
        let finite = part.iter().filter(|x| x.is_finite());
        peak = finite.fold(peak, |peak, x| peak.max(x.abs()));
    }
    if peak == 0.0 {
        return Some(input.map(|side| vec![0.0; side.len()]));
    }
    // At a known level no input is so loud or so quiet that its power cannot be told.
    let level = f64::from(peak);
    let mut clean = [Vec::with_capacity(count), Vec::with_capacity(count)];
    for (clean, side) in clean.iter_mut().zip(input) {
        for part in side.chunks(PART) {
            if !wanted() {
                return None;
            }
            clean.extend(part.iter().map(|x| {
                let level = f64::from(*x) / level;
                if level.is_finite() { level as f32 } else { 0.0 }
            }));
        }
        clean.resize(count, 0.0);
    }
    let cents = if cents.is_finite() {
        cents.clamp(-2400.0, 2400.0)
    } else {
        0.0
    };
    let ratio = (cents / 1200.0).exp2();
    let mut output = if cents == 0.0 {
        clean
    } else {
        let attacks = attacks(&clean, wanted)?;
        let source = resample(&clean, ratio, wanted)?;
        stretch(&source, count, ratio, &attacks, wanted)?
    };
    for (output, side) in output.iter_mut().zip(input) {
        output.truncate(side.len());
        for part in output.chunks_mut(PART) {
            if !wanted() {
                return None;
            }
            for sample in part {
                let loud = f64::from(*sample) * level;
                *sample = loud.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32;
            }
        }
    }
    Some(output)
}

/// Every `step`-th frame of `input`, the left side as the real part and the right as the other.
fn resample(
    input: &[Vec<f32>; 2],
    step: f64,
    wanted: &(dyn Fn() -> bool + Sync),
) -> Option<Vec<Value>> {
    // What would end up above the highest frequency has to go first.
    let scale = step.max(1.0);
    let reach = (ZEROS * scale).ceil() as usize;
    let width = 2 * reach;
    let cutoff = 0.92 / scale;
    let filter: Vec<f32> = (0..=PHASES)
        .flat_map(|phase| (0..width).map(move |tap| (phase, tap)))
        .map(|(phase, tap)| {
            let x = tap as f64 + 1.0 - reach as f64 - phase as f64 / PHASES as f64;
            let turn = PI * x / reach as f64;
            let window = 0.42 + 0.5 * turn.cos() + 0.08 * (2.0 * turn).cos();
            let wave = if x == 0.0 {
                1.0
            } else {
                (PI * cutoff * x).sin() / (PI * cutoff * x)
            };
            (cutoff * window * wave) as f32
        })
        .collect();

    let count = (input[0].len() as f64 / step).ceil() as usize;
    // Before the first and behind the last frame there is silence.
    let mut edges = [vec![0.0; width], vec![0.0; width]];
    let mut output = Vec::with_capacity(count);
    for index in 0..count {
        if index % 4096 == 0 && !wanted() {
            return None;
        }
        let place = index as f64 * step;
        let phase = place.fract() * PHASES as f64;
        let row = phase as usize * width;
        let share = phase.fract() as f32;
        let first = place as usize + 1;
        let whole = first
            .checked_sub(reach)
            .map(|begin| begin..begin + width)
            .filter(|range| range.end <= input[0].len());
        let sides = if let Some(range) = whole {
            [&input[0][range.clone()], &input[1][range]]
        } else {
            for (edge, side) in edges.iter_mut().zip(input) {
                for (tap, sample) in edge.iter_mut().enumerate() {
                    let at = (first + tap).checked_sub(reach);
                    *sample = at.and_then(|at| side.get(at)).copied().unwrap_or(0.0);
                }
            }
            [&edges[0][..], &edges[1][..]]
        };
        output.push(weighted(
            sides,
            &filter[row..row + width],
            &filter[row + width..row + 2 * width],
            share,
        ));
    }
    Some(output)
}

/// Both sides, each sample times its weight `share` of the way from `near` to `far`.
/// In lanes, because a plain sum has to be added up one by one.
fn weighted(sides: [&[f32]; 2], near: &[f32], far: &[f32], share: f32) -> Value {
    const LANES: usize = 8;
    let mut sums = [[0.0_f32; LANES]; 2];
    let weights = near.chunks(LANES).zip(far.chunks(LANES));
    let samples = sides[0].chunks(LANES).zip(sides[1].chunks(LANES));
    for ((near, far), (left, right)) in weights.zip(samples) {
        for (lane, (((a, b), l), r)) in near.iter().zip(far).zip(left).zip(right).enumerate() {
            let weight = a + (b - a) * share;
            sums[0][lane] += l * weight;
            sums[1][lane] += r * weight;
        }
    }
    Value::new(sums[0].iter().sum(), sums[1].iter().sum())
}

/// The frames where something starts, with the first and the last frame of the audio.
fn attacks(input: &[Vec<f32>; 2], wanted: &(dyn Fn() -> bool + Sync)) -> Option<Vec<f64>> {
    const AFTER: usize = 8;
    const BEFORE: usize = 16;
    const LONG_BEFORE: usize = 64;
    /// Quieter than this, nothing counts as an attack.
    const FLOOR: f64 = 1e-7;
    let count = input[0].len();
    // The power up to each block of the slope and of the slope's slope. The first finds drums
    // over a bass, the second finds hats over everything else.
    let mut sums = vec![[0.0_f64; 2]];
    let mut last = [[0.0_f32; 2]; 2];
    let mut total = [0.0_f64; 2];
    for begin in (0..count).step_by(BLOCK) {
        if begin % (BLOCK * 256) == 0 && !wanted() {
            return None;
        }
        for (side, last) in input.iter().zip(&mut last) {
            for sample in &side[begin..(begin + BLOCK).min(count)] {
                let slope = sample - last[0];
                let bend = slope - last[1];
                *last = [*sample, slope];
                total[0] += f64::from(slope * slope);
                total[1] += f64::from(bend * bend);
            }
        }
        sums.push(total);
    }
    let blocks = sums.len() - 1;
    let score = |block: usize| -> f64 {
        let mean = |kind: usize, length: usize| {
            let before = sums[block][kind] - sums[block.saturating_sub(length)][kind];
            before / (length * BLOCK) as f64
        };
        (0..2)
            .map(|kind| {
                // The first block counts most, so that the score is highest right at the attack.
                let after: f64 = (0..AFTER.min(blocks - block))
                    .map(|index| {
                        let power = sums[block + index + 1][kind] - sums[block + index][kind];
                        power * (AFTER - index) as f64
                    })
                    .sum();
                let after = after / (BLOCK * AFTER * (AFTER + 1) / 2) as f64;
                // Two tones that beat get louder quickly too, but not louder than they were.
                let before = mean(kind, BEFORE).max(mean(kind, LONG_BEFORE) / 2.0);
                after / (before + FLOOR)
            })
            .fold(0.0, f64::max)
    };
    let mut scores = Vec::with_capacity(blocks);
    for block in 0..blocks {
        if block % 4096 == 0 && !wanted() {
            return None;
        }
        scores.push(score(block));
    }
    let mut attacks = vec![0.0];
    for (block, score) in scores.iter().enumerate() {
        let near = &scores[block.saturating_sub(BEFORE)..(block + BEFORE).min(blocks)];
        let place = (block * BLOCK + BLOCK / 2) as f64;
        if *score > 4.0
            && near.iter().all(|other| other <= score)
            && place - attacks[attacks.len() - 1] >= HOP as f64
            && place + HOP as f64 <= count as f64
        {
            attacks.push(place);
        }
    }
    attacks.push(count as f64);
    Some(attacks)
}

/// Frames of the output and the frames of the resampled audio that belong there. Around an
/// attack both run equally fast. What that puts off is made up for right after and before.
fn timeline(attacks: &[f64], ratio: f64) -> Vec<[f64; 2]> {
    let mut points = Vec::new();
    for pair in attacks.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let hold = HOLD.min((to - from) / 3.0);
        points.push([from, from / ratio]);
        points.push([from + hold, from / ratio + hold]);
        if to - from > 8.0 * hold {
            for place in [from + 4.0 * hold, to - 4.0 * hold] {
                points.push([place, place / ratio]);
            }
        }
        points.push([to - hold, to / ratio - hold]);
        points.push([to, to / ratio]);
    }
    points
}

/// The windows of one length, which make one part of the spectrum.
struct Band {
    size: usize,
    forward: Arc<dyn Fft<f32>>,
    backward: Arc<dyn Fft<f32>>,
    scratch: Vec<Value>,
    window: Vec<f32>,
    /// How much of each bin goes to the output.
    gains: Vec<f32>,
    /// This window, and what is one hop before it in the resampled audio.
    now: Vec<Value>,
    earlier: Vec<Value>,
    /// The window that was laid down before.
    last: Vec<Value>,
    /// How far each bin is turned.
    turns: Vec<Value>,
    powers: Vec<f32>,
    /// The powers before the next attack came into the window.
    calm: Vec<f32>,
    /// The sum of the windows where more of them are to come, and the power that each hop of it
    /// would have if they all agreed.
    sum: Vec<Value>,
    expected: Vec<f32>,
    /// The recent power, expected and real, and the gain that makes up for the difference.
    recent: [f32; 2],
    gain: f32,
}

impl Band {
    fn new(size: usize, gains: Vec<f32>) -> Self {
        let mut planner = FftPlanner::new();
        let (forward, backward) = (
            planner.plan_fft_forward(size),
            planner.plan_fft_inverse(size),
        );
        let scratch = forward
            .get_inplace_scratch_len()
            .max(backward.get_inplace_scratch_len());
        let silence = vec![Value::default(); size];
        let window = (0..size)
            .map(|index| (0.5 - 0.5 * (2.0 * PI * index as f64 / size as f64).cos()) as f32)
            .collect();
        Self {
            size,
            forward,
            backward,
            scratch: vec![Value::default(); scratch],
            window,
            now: silence.clone(),
            earlier: silence.clone(),
            sum: silence.clone(),
            expected: vec![0.0; size / HOP],
            recent: [0.0; 2],
            gain: 1.0,
            last: silence,
            turns: vec![Value::new(1.0, 0.0); gains.len()],
            powers: vec![0.0; gains.len()],
            calm: vec![0.0; gains.len()],
            gains,
        }
    }

    /// Adds the window around `center` of `source` to `output`, around the frame `place`.
    /// `attack` is how far ahead the next attack is. The turns of the lowest tones come from
    /// `guide`, whose windows are twice as long.
    fn lay(
        &mut self,
        source: &[Value],
        center: i64,
        output: &mut [Vec<f32>; 2],
        place: i64,
        attack: f64,
        guide: Option<&[Value]>,
    ) {
        let half = (self.size / 2) as i64;
        std::mem::swap(&mut self.now, &mut self.last);
        for (spectrum, center) in [
            (&mut self.now, center),
            (&mut self.earlier, center - HOP as i64),
        ] {
            for ((index, value), weight) in (center - half..).zip(&mut *spectrum).zip(&self.window)
            {
                let sample = usize::try_from(index).ok().and_then(|at| source.get(at));
                *value = sample.copied().unwrap_or_default() * weight;
            }
            self.forward
                .process_with_scratch(spectrum, &mut self.scratch);
        }
        // The two sides share one transform. Their powers together are those of a bin and of its
        // mirror image, and turning those two in opposite ways turns both sides by the same angle.
        let mirror = |bin: usize| (self.size - bin) % self.size;
        for (bin, power) in self.powers.iter_mut().enumerate() {
            *power = self.now[bin].norm_sqr() + self.now[mirror(bin)].norm_sqr();
        }
        let coming = attack < half as f64;
        if !coming {
            self.calm.copy_from_slice(&self.powers);
        }

        // Each peak is a tone. The bins around it turn with it, up to the quietest on the way to
        // the next peak.
        let bins = self.powers.len();
        let powers = &self.powers;
        let is_peak = |bin: usize| {
            (bin == 0 || powers[bin - 1] < powers[bin])
                && (bin + 1 == bins || powers[bin + 1] <= powers[bin])
        };
        let mut begin = 0;
        let mut peak = (0..bins).find(|bin| is_peak(*bin));
        while let Some(bin) = peak {
            let next = (bin + 1..bins).find(|bin| is_peak(*bin));
            let end = next.map_or(bins, |next| {
                (bin + 1..next)
                    .min_by(|a, b| powers[*a].total_cmp(&powers[*b]))
                    .unwrap_or(next)
            });
            let region = begin..end;
            let sum = |powers: &[f32]| powers[region.clone()].iter().sum::<f32>();
            let turn = if let Some(guide) = guide.filter(|_| bin < SHARED) {
                guide[2 * bin]
            } else if coming && sum(powers) > 4.0 * sum(&self.calm) {
                // Mostly the attack. Unturned, all its tones start together as they did.
                Value::new(1.0, 0.0)
            } else {
                // How the tone went on in the source, against how far it got in the last window.
                let step: Value = (bin.saturating_sub(1)..(bin + 2).min(bins))
                    .map(|bin| {
                        let mirror = mirror(bin);
                        self.last[bin] * self.earlier[bin].conj()
                            + self.last[mirror].conj() * self.earlier[mirror]
                    })
                    .sum();
                let turn = self.turns[bin] * step;
                let length = turn.norm();
                if length > 1e-30 {
                    turn / length
                } else {
                    self.turns[bin]
                }
            };
            self.turns[region].fill(turn);
            begin = end;
            peak = next;
        }

        // `earlier` is not needed any more and takes the result.
        self.earlier.fill(Value::default());
        for (bin, (turn, gain)) in self.turns.iter().zip(&self.gains).enumerate() {
            let mirror = mirror(bin);
            if mirror == bin {
                self.earlier[bin] = self.now[bin] * turn.re * gain;
            } else {
                self.earlier[bin] = self.now[bin] * turn * gain;
                self.earlier[mirror] = self.now[mirror] * turn.conj() * gain;
            }
        }
        self.backward
            .process_with_scratch(&mut self.earlier, &mut self.scratch);
        // The squares of the overlapping windows add up to 3/8 of a window for every hop.
        let scale = HOP as f32 / (0.375 * (self.size * self.size) as f32);
        for ((sum, value), weight) in self.sum.iter_mut().zip(&self.earlier).zip(&self.window) {
            *sum += value * (weight * scale);
        }
        for (expected, values) in self.expected.iter_mut().zip(self.earlier.chunks(HOP)) {
            let power: f32 = values.iter().map(Value::norm_sqr).sum();
            *expected += power * scale / self.size as f32;
        }
        self.finish_hop(output, place - half);
    }

    /// Adds the first hop of the sum, which gets no more windows, to `output` from `place` on.
    fn finish_hop(&mut self, output: &mut [Vec<f32>; 2], place: i64) {
        // Tones add up in full, but noise cannot fit in every window and gets quieter.
        let real: f32 = self.sum[..HOP].iter().map(Value::norm_sqr).sum();
        for (recent, power) in self.recent.iter_mut().zip([self.expected[0], real]) {
            *recent += (power - *recent) * 0.05;
        }
        let [expected, real] = self.recent;
        let before = self.gain;
        if real > 1e-12 {
            self.gain = (expected / real).sqrt().clamp(1.0, 1.25);
        }
        let step = (self.gain - before) / HOP as f32;
        let mut gain = before;
        for (index, value) in (place..).zip(&self.sum[..HOP]) {
            gain += step;
            if let Ok(index) = usize::try_from(index)
                && index < output[0].len()
            {
                output[0][index] += value.re * gain;
                output[1][index] += value.im * gain;
            }
        }
        self.sum.copy_within(HOP.., 0);
        self.sum[self.size - HOP..].fill(Value::default());
        self.expected.rotate_left(1);
        if let Some(last) = self.expected.last_mut() {
            *last = 0.0;
        }
    }
}

/// `source`, which was resampled by `ratio`, at its old length of `count` frames.
fn stretch(
    source: &[Value],
    count: usize,
    ratio: f64,
    attacks: &[f64],
    wanted: &(dyn Fn() -> bool + Sync),
) -> Option<[Vec<f32>; 2]> {
    let low = |bin: f64| {
        let width = CROSSOVER.len() as f64;
        ((CROSSOVER.end as f64 - bin) / width).clamp(0.0, 1.0) as f32
    };
    // The long windows go a little further than they are heard, for the short ones to follow.
    let bins = 2 * (SHARED + 5);
    let mut long = Band::new(LONG, (0..bins).map(|bin| low(bin as f64 / 2.0)).collect());
    let mut short = Band::new(
        SHORT,
        (0..=SHORT / 2).map(|bin| 1.0 - low(bin as f64)).collect(),
    );

    let points = timeline(attacks, ratio);
    let mut point = 0;
    let mut attack = 0;
    let mut output = [vec![0.0; count], vec![0.0; count]];
    let margin = (LONG / 2) as i64;
    for place in (-margin..count as i64 + margin).step_by(HOP) {
        if !wanted() {
            return None;
        }
        let at = place as f64;
        while point + 1 < points.len() && points[point + 1][0] <= at {
            point += 1;
        }
        let [from, begin] = points[point];
        let speed = match points.get(point + 1) {
            Some([to, end]) if at >= from => (end - begin) / (to - from),
            _ => 1.0,
        };
        let center = (begin + (at - from) * speed).round() as i64;
        // The first window behind an attack still belongs to it.
        while attack < attacks.len() && attacks[attack] + (HOP / 2) as f64 <= at {
            attack += 1;
        }
        let ahead = attacks.get(attack).map_or(f64::INFINITY, |next| next - at);
        long.lay(source, center, &mut output, place, ahead, None);
        short.lay(source, center, &mut output, place, ahead, Some(&long.turns));
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const RATE: f64 = 44_100.0;

    fn yes() -> bool {
        true
    }

    /// As OpenLib does it: the tempo by resampling, then the pitch where it belongs.
    fn at(input: [&[f32]; 2], rate: f64, semitones: i32) -> [Vec<f32>; 2] {
        let cents = f64::from(semitones) * 100.0 - rate.log2() * 1200.0;
        let mixed = resample(&input.map(<[f32]>::to_vec), rate, &yes).unwrap();
        let sides = [
            mixed.iter().map(|x| x.re).collect::<Vec<_>>(),
            mixed.iter().map(|x| x.im).collect(),
        ];
        shift_pitch([&sides[0], &sides[1]], cents, &yes).unwrap()
    }

    fn tones(seconds: f64, tones: &[(f64, f64)]) -> Vec<f32> {
        (0..(seconds * RATE) as usize)
            .map(|index| {
                let time = index as f64 / RATE;
                let sum = tones
                    .iter()
                    .map(|(f, level)| level * (time * f * 2.0 * PI).sin());
                sum.sum::<f64>() as f32
            })
            .collect()
    }

    fn noise(count: usize, mut seed: u32) -> Vec<f32> {
        (0..count)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (f64::from(seed) / f64::from(u32::MAX) - 0.5) as f32
            })
            .collect()
    }

    fn power(side: &[f32]) -> f64 {
        side.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / side.len() as f64
    }

    fn decibels(ratio: f64) -> f64 {
        10.0 * ratio.log10()
    }

    /// How strong `frequency` is in `side`: the amplitude of a tone.
    fn strength(side: &[f32], frequency: f64) -> f64 {
        let (mut sum, mut weights) = (Complex::new(0.0, 0.0), 0.0);
        for (index, sample) in side.iter().enumerate() {
            let weight = 0.5 - 0.5 * (2.0 * PI * index as f64 / side.len() as f64).cos();
            let turn = 2.0 * PI * frequency * index as f64 / RATE;
            sum += Complex::from_polar(weight * f64::from(*sample), turn);
            weights += weight;
        }
        2.0 * sum.norm() / weights
    }

    /// The power of `side` without its best fit of a tone of `frequency`.
    fn rest(side: &[f32], frequency: f64) -> f64 {
        let wave = |index: usize| (2.0 * PI * frequency * index as f64 / RATE).sin_cos();
        let (mut ss, mut cc, mut sc, mut xs, mut xc) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for (index, sample) in side.iter().enumerate() {
            let ((s, c), x) = (wave(index), f64::from(*sample));
            ss += s * s;
            cc += c * c;
            sc += s * c;
            xs += x * s;
            xc += x * c;
        }
        let area = ss * cc - sc * sc;
        let (a, b) = ((xs * cc - xc * sc) / area, (xc * ss - xs * sc) / area);
        let rest = side.iter().enumerate().map(|(index, sample)| {
            let (s, c) = wave(index);
            (f64::from(*sample) - a * s - b * c).powi(2)
        });
        rest.sum::<f64>() / side.len() as f64
    }

    #[test]
    fn clicks_stay_within_two_milliseconds_at_every_speed_and_key() {
        let clicks = |seconds: usize| {
            let mut side = vec![0.0; seconds * 44_100];
            let places: Vec<usize> = (0..seconds * 2 - 2)
                .map(|index| 22_050 * (index + 1) + index * 37 % 900)
                .collect();
            for place in &places {
                side[*place] = 0.9;
            }
            (side, places)
        };
        // A long one for each speed, to find any drift, and a short one for each key.
        let (long, short) = (clicks(90), clicks(5));
        let mut cases: Vec<_> = [(0.9, -6), (1.0, 5), (1.0123, 0), (1.1, 6)]
            .map(|case| (&long, case))
            .into();
        for rate in [0.9, 0.95, 1.0, 1.05, 1.1] {
            cases.extend((-6..=6).map(|semitones| (&short, (rate, semitones))));
        }
        let check = |(side, places): &(Vec<f32>, Vec<usize>), rate: f64, semitones: i32| {
            let output = at([side, side], rate, semitones);
            let (mut worst, mut widest) = (0.0_f64, 0.0_f64);
            for place in places {
                let wanted = *place as f64 / rate;
                let begin = (wanted as usize).saturating_sub(5000);
                let near = &output[0][begin..(wanted as usize + 5000).min(output[0].len())];
                let (mut sum, mut moment, mut spread) = (0.0, 0.0, 0.0);
                for (index, sample) in (begin..).zip(near) {
                    let power = f64::from(*sample).powi(2);
                    let late = index as f64 - wanted;
                    sum += power;
                    moment += power * late;
                    spread += power * late * late;
                }
                let late = moment / sum;
                assert!(
                    late.abs() < 88.0,
                    "{rate} {semitones:+}: {late:.0} frames at {place}"
                );
                worst = worst.max(late.abs());
                widest = widest.max((spread / sum).sqrt());
            }
            (worst, widest)
        };
        let results: Vec<_> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..4)
                .map(|thread| {
                    let cases = cases.iter().skip(thread).step_by(4);
                    let check = &check;
                    scope.spawn(move || {
                        cases
                            .map(|(clicks, (rate, semitones))| check(clicks, *rate, *semitones))
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            threads
                .into_iter()
                .flat_map(|thread| thread.join().unwrap())
                .collect()
        });
        let worst = results.iter().fold(0.0_f64, |most, x| most.max(x.0));
        let widest = results.iter().fold(0.0_f64, |most, x| most.max(x.1));
        println!("clicks: at most {worst:.1} frames off, {widest:.1} frames wide");
        assert!(widest < 100.0, "{widest}");
    }

    #[test]
    fn the_pitch_is_kept_or_moved_as_asked() {
        let sides = [tones(4.0, &[(440.0, 0.5)]), tones(4.0, &[(660.0, 0.5)])];
        for (rate, semitones) in [(1.08, 0), (0.92, 3), (1.0, -5), (0.9, 6), (1.1, -6)] {
            let output = at([&sides[0], &sides[1]], rate, semitones);
            let factor = (f64::from(semitones) / 12.0).exp2();
            for (side, frequency) in output.iter().zip([440.0, 660.0]) {
                let middle = &side[44_100..88_200];
                let turns = middle
                    .windows(2)
                    .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
                    .count() as f64;
                assert!((turns - frequency * factor).abs() < 3.0, "{turns}");
                let loudest = middle.iter().fold(0.0_f32, |peak, x| peak.max(x.abs()));
                println!("{rate} {semitones:+}: {turns} turns, peak {loudest:.4}");
                assert!((0.4..0.6).contains(&loudest), "{loudest}");
            }
        }
    }

    #[test]
    fn a_tone_is_steady_at_every_frequency_and_nothing_else_is_heard() {
        let (mut unsteady, mut dirt) = (0.0_f64, -200.0_f64);
        // Many around the crossover, where both windows make the tone.
        let around = (0..24).map(|index| 1050.0 + 17.3 * f64::from(index));
        for heard in [45.0, 60.0, 110.0, 3000.0, 9000.0]
            .into_iter()
            .chain(around)
        {
            for cents in [-900.0, -150.0, 80.0, 600.0, 900.0] {
                let source = heard / (cents / 1200.0_f64).exp2();
                let side = tones(2.0, &[(source, 0.5)]);
                let output = shift_pitch([&side, &side], cents, &yes).unwrap();
                for part in output[0][17_640..70_560].as_chunks::<8820>().0 {
                    let level = strength(part, heard);
                    unsteady = unsteady.max(decibels((level / 0.5).powi(2)).abs());
                }
                let middle = &output[0][22_050..66_150];
                dirt = dirt.max(decibels(rest(middle, heard) / power(middle)));
            }
        }
        println!("tones: {unsteady:.2} dB off at most, the rest at {dirt:.1} dB");
        assert!(unsteady < 0.5, "{unsteady}");
        assert!(dirt < -40.0, "{dirt}");
    }

    #[test]
    fn a_chord_keeps_the_level_of_every_note() {
        let notes = [110.0, 220.0, 261.63, 329.63, 440.0, 1318.5, 2637.0];
        let chord = tones(6.0, &notes.map(|note| (note, 0.1)));
        for cents in [-900.0, -600.0, -450.0, -100.0, 100.0, 300.0, 900.0] {
            let output = shift_pitch([&chord, &chord], cents, &yes).unwrap();
            // Lowest of all, two of the bass notes come too close to tell them apart: they beat
            // at another speed, and neither has a level of its own.
            let notes = notes
                .iter()
                .filter(|note| cents > -900.0 || ![220.0, 261.63].contains(*note));
            let mut worst = 0.0_f64;
            for part in output[0][22_050..242_550].as_chunks::<22_050>().0 {
                for note in notes.clone() {
                    let level = strength(part, note * (cents / 1200.0_f64).exp2()) / 0.1;
                    worst = worst.max(decibels(level * level).abs());
                }
            }
            println!("chord at {cents:+} cents: notes at most {worst:.2} dB off");
            assert!(worst < 1.0, "{cents}: {worst}");
        }
    }

    #[test]
    fn noise_keeps_its_level_and_its_place_between_the_sides() {
        let (a, b) = (noise(44_100 * 6, 1), noise(44_100 * 6, 2));
        // Without the highest frequencies, which a higher key moves out of hearing.
        let smooth = |side: Vec<f32>| -> Vec<f32> {
            let mixed = resample(&[side.clone(), side], 2.0, &yes).unwrap();
            let half = mixed.iter().map(|x| x.re).collect::<Vec<_>>();
            let back = resample(&[half.clone(), half], 0.5, &yes).unwrap();
            back.iter().map(|x| x.re).collect()
        };
        let (a, b) = (smooth(a), smooth(b));
        let right: Vec<f32> = a.iter().zip(&b).map(|(a, b)| 0.5 * a - 0.3 * b).collect();
        let likeness = |left: &[f32], right: &[f32]| {
            let both: f64 = left.iter().zip(right).map(|(l, r)| f64::from(l * r)).sum();
            both / left.len() as f64 / (power(left) * power(right)).sqrt()
        };
        for cents in [-900.0, -600.0, -300.0, -100.0, 100.0, 300.0, 900.0] {
            let output = shift_pitch([&a, &right], cents, &yes).unwrap();
            let change = decibels(power(&output[0]) / power(&a));
            let balance = decibels(power(&output[1]) / power(&right)) - change;
            let (before, after) = (likeness(&a, &right), likeness(&output[0], &output[1]));
            println!(
                "noise at {cents:+} cents: {change:+.2} dB, balance {balance:+.2} dB, \
                 likeness {before:.3} to {after:.3}"
            );
            assert!(change.abs() < 1.0, "{cents}: {change}");
            assert!(balance.abs() < 0.3, "{cents}: {balance}");
            assert!((before - after).abs() < 0.05, "{cents}: {before} {after}");
        }
        // The same on both sides, and the opposite, stay so.
        let opposite: Vec<f32> = a.iter().map(|x| -x).collect();
        let same = shift_pitch([&a, &a], 300.0, &yes).unwrap();
        let other = shift_pitch([&a, &opposite], 300.0, &yes).unwrap();
        for index in 0..a.len() {
            assert!((same[0][index] - same[1][index]).abs() < 1e-4);
            assert!((other[0][index] + other[1][index]).abs() < 1e-4);
        }
    }

    /// Kicks and hats over a chord, as loud as in a song.
    fn beat(seconds: usize) -> Vec<f32> {
        let mut side = tones(
            seconds as f64,
            &[(110.0, 0.1), (277.18, 0.05), (329.63, 0.05)],
        );
        let hiss = noise(2000, 3);
        for (index, begin) in (4000..side.len() - 9000).step_by(5168).enumerate() {
            for (at, hiss) in hiss.iter().enumerate() {
                side[begin + at] += 0.3 * hiss * (-(at as f32) / 400.0).exp();
            }
            if index % 4 == 0 {
                for at in 0..9000 {
                    let time = at as f64 / RATE;
                    let phase = 2.0 * PI * (50.0 * time + 4.0 * (1.0 - (-time * 40.0).exp()));
                    side[begin + at] += (0.7 * phase.cos() * (-time * 15.0).exp()) as f32;
                }
            }
        }
        side
    }

    #[test]
    fn drums_over_a_chord_stay_sharp() {
        let side = beat(6);
        for cents in [-900.0, -300.0, -100.0, 100.0, 300.0, 900.0] {
            let output = shift_pitch([&side, &side], cents, &yes).unwrap();
            // The power of the slope, just before each attack against just after it.
            let slope = |side: &[f32], range: Range<usize>| {
                let slopes: Vec<f32> = side[range].windows(2).map(|x| x[1] - x[0]).collect();
                power(&slopes)
            };
            let echo = |side: &[f32]| {
                let (mut before, mut after) = (0.0, 0.0);
                for begin in (4000..side.len() - 9000).step_by(5168) {
                    before += slope(side, begin - 700..begin - 100);
                    after += slope(side, begin - 100..begin + 500);
                }
                decibels(before / after)
            };
            let (dry, wet) = (echo(&side), echo(&output[0]));
            println!("drums at {cents:+} cents: before the attack {dry:.1} dB, now {wet:.1} dB");
            assert!(wet < -15.0, "{cents}: {wet}");
        }
    }

    #[test]
    fn odd_input_gives_finite_output_of_the_same_length() {
        for count in [0, 1, 2, 63, 64, 500, 5000] {
            for side in [vec![0.0; count], vec![1.0; count], noise(count, 5)] {
                for cents in [-900.0, 0.0, 700.0, f64::NAN, 1e9] {
                    let output = shift_pitch([&side, &side], cents, &yes).unwrap();
                    for output in output {
                        assert_eq!(output.len(), count);
                        assert!(output.iter().all(|x| x.is_finite() && x.abs() < 2.0));
                    }
                }
            }
        }
        for level in [f32::MAX, 1e-40] {
            let mut side: Vec<f32> = noise(9000, 6).iter().map(|x| x * 2.0 * level).collect();
            side[4000] = f32::NAN;
            side[5000] = f32::INFINITY;
            let output = shift_pitch([&side, &side[..8000]], 300.0, &yes).unwrap();
            assert_eq!([output[0].len(), output[1].len()], [9000, 8000]);
            assert!(output.iter().flatten().all(|x| x.is_finite()));
            assert!(output[0].iter().any(|x| *x != 0.0));
        }
    }

    #[test]
    fn it_stops_when_it_is_not_wanted_any_more() {
        let side = noise(44_100, 7);
        assert!(shift_pitch([&side, &side], 100.0, &|| false).is_none());
        let asked = AtomicUsize::new(0);
        let count = || asked.fetch_add(1, Ordering::Relaxed) + 1;
        shift_pitch([&side, &side], 100.0, &|| count() > 0).unwrap();
        let all = asked.swap(0, Ordering::Relaxed);
        for stop in 1..=all {
            asked.store(0, Ordering::Relaxed);
            assert!(shift_pitch([&side, &side], 100.0, &|| count() < stop).is_none());
        }
    }

    /// `cargo test -p openlib-dsp -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement"]
    fn speed() {
        use std::{sync::Mutex, time::Instant};
        for (seconds, cents) in [
            (60, -900.0),
            (60, -100.0),
            (60, 100.0),
            (60, 900.0),
            (600, 300.0),
        ] {
            let side = beat(seconds);
            let begin = Instant::now();
            let last = Mutex::new((begin, 0.0_f64));
            shift_pitch([&side, &side], cents, &|| {
                let mut last = last.lock().unwrap();
                last.1 = last.1.max(last.0.elapsed().as_secs_f64());
                last.0 = Instant::now();
                true
            })
            .unwrap();
            let (taken, gap) = (begin.elapsed().as_secs_f64(), last.lock().unwrap().1);
            println!(
                "{seconds} s at {cents:+} cents: {taken:.2} s, asked every {:.1} ms",
                gap * 1e3
            );
        }
    }
}
