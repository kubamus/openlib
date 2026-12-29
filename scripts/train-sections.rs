//! Trains `assets/models/sections.bin`. `scripts/train-sections.py` prepares the songs, compiles
//! this with plain `rustc` and starts it: `train-sections SONGS OUTPUT`.
//!
//! SONGS has two files for each song: NAME.raw, the loudness curve, and NAME.txt with a line `D`
//! of downbeats and a line `S time label` for each section start. A label is a place in
//! `LABELS`, a higher number for a section that has none of them, or -1 for the end of the song.
//!
//! The songs are split five ways, and each of the five networks learns without one part. How well
//! they do on the part they have not seen is printed. The same songs always give the same file.

#[path = "../src/audio/section_model.rs"]
#[allow(dead_code, unused_imports)]
mod section_model;

use section_model::{
    BANDS, BarGuess, CURVE_RATE, LABEL_COUNT, MAX_BARS, Model, Network, Prior, Settings, Span,
    bars, decode, features, guess_bars, sigmoid,
};
use std::{array, env, fs, path::Path, thread};

const FOLDS: u64 = 5;
const EPOCHS: usize = 12;
const HIDDEN: [usize; 2] = [48, 24];
const DROPOUT: f32 = 0.2;
const BATCH: usize = 64;
const OUTPUTS: usize = 1 + LABEL_COUNT;
/// From an earlier search by cross-validation on these songs.
const SETTINGS: Settings = Settings {
    boundary: 1.6875,
    length: 0.9,
    label: 0.375,
    order: 0.015625,
    offset: 2.0,
};

struct Song {
    name: String,
    bars: Vec<f64>,
    features: Vec<Vec<f32>>,
    starts: Vec<bool>,
    /// The label of each bar, if it has one of ours.
    labels: Vec<Option<usize>>,
    sections: Vec<(f64, i32)>,
}

impl Song {
    fn load(folder: &Path, name: &str) -> Self {
        let curve = fs::read(folder.join(format!("{name}.raw"))).expect("a loudness curve");
        let text = fs::read_to_string(folder.join(format!("{name}.txt"))).expect("annotations");
        let number = |word: &str| word.parse::<f64>().expect("a number");
        let (mut downbeats, mut sections) = (Vec::new(), Vec::new());
        for line in text.lines() {
            let words: Vec<&str> = line.split(' ').collect();
            match words[0] {
                "D" => downbeats = words[1..].iter().copied().map(number).collect(),
                "S" => sections.push((number(words[1]), number(words[2]) as i32)),
                _ => {}
            }
        }
        let duration = curve.len() as f64 / (BANDS as f64 * CURVE_RATE);
        let bars = bars(&downbeats, duration);
        let features = features(&curve, &bars);
        let count = features.len();
        let mut starts = vec![false; count];
        let mut labels = vec![None; count];
        for (index, &(time, label)) in sections.iter().enumerate() {
            let distance = |bar: usize| (bars[bar] - time).abs();
            let nearest = (0..count)
                .min_by(|&a, &b| distance(a).total_cmp(&distance(b)))
                .expect("a song has bars");
            if label >= 0 && distance(nearest) < 1.5 {
                starts[nearest] = true;
            }
            let end = sections.get(index + 1).map_or(duration, |next| next.0);
            for bar in 0..count {
                let middle = (bars[bar] + bars[bar + 1]) / 2.0;
                if (time..end).contains(&middle) && (0..LABEL_COUNT as i32).contains(&label) {
                    labels[bar] = Some(label as usize);
                }
            }
        }
        Self {
            name: name.to_owned(),
            bars,
            features,
            starts,
            labels,
            sections,
        }
    }

    /// Versions of one title stay together: they share the first letters after the number.
    fn fold(&self) -> u64 {
        let title: String = self.name[5..].chars().take(8).collect();
        title
            .bytes()
            .fold(7u64, |hash, byte| hash.wrapping_mul(131).wrapping_add(u64::from(byte)))
            % FOLDS
    }
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// From 0 up to 1.
    fn share(&mut self) -> f32 {
        (self.next() >> 40) as f32 / 16_777_216.0
    }

    /// Nearly a normal distribution.
    fn normal(&mut self) -> f32 {
        (0..12).map(|_| self.share()).sum::<f32>() - 6.0
    }
}

/// `Network::run` with dropout, keeping the values of every layer.
fn run_with_dropout(
    network: &Network,
    input: &[f32],
    values: &mut [Vec<f32>; 4],
    random: &mut Random,
) {
    values[0].clear();
    for value in network.normalize(input) {
        let dropped = random.share() < DROPOUT * 0.3;
        values[0].push(if dropped { 0.0 } else { value });
    }
    let mut offset = 0;
    for layer in 0..3 {
        let (inputs, outputs) = (network.sizes[layer], network.sizes[layer + 1]);
        let (before, after) = values.split_at_mut(layer + 1);
        let (before, after) = (&before[layer], &mut after[0]);
        after.clear();
        for weights in
            network.weights[offset..offset + (inputs + 1) * outputs].chunks_exact(inputs + 1)
        {
            let mut sum = weights[inputs];
            for (weight, value) in weights.iter().zip(before) {
                sum += weight * value;
            }
            after.push(if layer == 2 {
                sum
            } else if random.share() < DROPOUT {
                0.0
            } else {
                sum.max(0.05 * sum) / (1.0 - DROPOUT)
            });
        }
        offset += (inputs + 1) * outputs;
    }
}

/// How far the outputs are from what they should be, times the weight of each error.
fn output_errors(output: &[f32], song: &Song, bar: usize, label_weights: &[f32]) -> Vec<f32> {
    let mut errors = vec![0.0; OUTPUTS];
    let beside = bar > 0 && song.starts[bar - 1] || song.starts.get(bar + 1) == Some(&true);
    // A neighbouring bar is nearly right.
    let wanted = if song.starts[bar] {
        1.0
    } else if beside {
        0.04
    } else {
        0.01
    };
    errors[0] = (sigmoid(output[0]) - wanted) * 1.5;
    if let Some(right) = song.labels[bar] {
        let highest = output[1..].iter().copied().fold(f32::MIN, f32::max);
        let powers: Vec<f32> = output[1..].iter().map(|score| (score - highest).exp()).collect();
        let sum: f32 = powers.iter().sum();
        for label in 0..LABEL_COUNT {
            let wanted = if label == right {
                1.0 - 0.02 * (LABEL_COUNT as f32 - 1.0)
            } else {
                0.02
            };
            errors[1 + label] = 0.6 * label_weights[right] * (powers[label] / sum - wanted);
        }
    }
    errors
}

/// Adds what each weight did to the errors to `gradient`.
fn trace_back(
    network: &Network,
    values: &[Vec<f32>; 4],
    mut errors: Vec<f32>,
    gradient: &mut [f32],
) {
    let mut offset = gradient.len();
    for layer in (0..3).rev() {
        let (inputs, outputs) = (network.sizes[layer], network.sizes[layer + 1]);
        offset -= (inputs + 1) * outputs;
        let mut before = vec![0.0; inputs];
        for (output, &error) in errors.iter().enumerate() {
            if error == 0.0 {
                continue;
            }
            let from = offset + output * (inputs + 1);
            let weights = &network.weights[from..from + inputs + 1];
            let gradient = &mut gradient[from..from + inputs + 1];
            for input in 0..inputs {
                gradient[input] += error * values[layer][input];
                before[input] += error * weights[input];
            }
            gradient[inputs] += error;
        }
        if layer > 0 {
            for (error, &value) in before.iter_mut().zip(&values[layer]) {
                *error *= if value > 0.0 {
                    1.0
                } else if value == 0.0 {
                    0.0
                } else {
                    0.05
                };
            }
        }
        errors = before;
    }
}

fn mean_and_spread(songs: &[&Song]) -> (Vec<f32>, Vec<f32>) {
    let inputs = songs[0].features[0].len();
    let rows = || songs.iter().flat_map(|song| &song.features);
    let count = rows().count() as f32;
    let (mut mean, mut spread) = (vec![0f32; inputs], vec![0f32; inputs]);
    for row in rows() {
        for (mean, value) in mean.iter_mut().zip(row) {
            *mean += value / count;
        }
    }
    for row in rows() {
        for ((spread, value), mean) in spread.iter_mut().zip(row).zip(&mean) {
            *spread += (value - mean).powi(2) / count;
        }
    }
    let spread = spread.iter().map(|spread| spread.sqrt().max(0.05)).collect();
    (mean, spread)
}

/// Rare labels count for more.
fn label_weights(songs: &[&Song]) -> [f32; LABEL_COUNT] {
    let mut counts = [0f32; LABEL_COUNT];
    for label in songs.iter().flat_map(|song| &song.labels).flatten() {
        counts[*label] += 1.0;
    }
    let sum: f32 = counts.iter().sum();
    counts.map(|count| (sum / (LABEL_COUNT as f32 * count)).sqrt())
}

/// Adam with weight decay and a falling rate. The result is the mean of the last epochs.
fn train(songs: &[&Song], seed: u64) -> Network {
    let mut random = Random(seed * 7919 + 13);
    let (mean, spread) = mean_and_spread(songs);
    let label_weights = label_weights(songs);
    let sizes = [mean.len(), HIDDEN[0], HIDDEN[1], OUTPUTS];
    let mut weights = Vec::new();
    for layer in 0..3 {
        for _ in 0..sizes[layer + 1] {
            let scale = if layer == 2 { 0.3 } else { 1.0 };
            for _ in 0..sizes[layer] {
                weights.push(random.normal() * (1.6 / sizes[layer] as f32).sqrt() * scale);
            }
            weights.push(0.0);
        }
    }
    let mut network = Network {
        sizes,
        weights,
        mean,
        spread,
    };
    let count = network.weights.len();
    let (mut slope, mut square) = (vec![0f32; count], vec![0f32; count]);
    let mut gradient = vec![0f32; count];
    let mut average = vec![0f32; count];
    let mut averaged = 0.0;
    let mut examples: Vec<(usize, usize)> = songs
        .iter()
        .enumerate()
        .flat_map(|(song, content)| (0..content.features.len()).map(move |bar| (song, bar)))
        .collect();
    let steps = EPOCHS * examples.len() / BATCH;
    let mut step = 0;
    let mut values: [Vec<f32>; 4] = Default::default();
    for epoch in 0..EPOCHS {
        for index in (1..examples.len()).rev() {
            examples.swap(index, (random.next() % (index as u64 + 1)) as usize);
        }
        for batch in examples.chunks_exact(BATCH) {
            gradient.fill(0.0);
            for &(song, bar) in batch {
                let song = songs[song];
                run_with_dropout(&network, &song.features[bar], &mut values, &mut random);
                let errors = output_errors(&values[3], song, bar, &label_weights);
                trace_back(&network, &values, errors, &mut gradient);
            }
            step += 1;
            let progress = step as f32 / steps as f32;
            let fall = (0.5 * (1.0 + (std::f32::consts::PI * progress).cos())).max(0.02);
            let rate = 0.0015 * fall * (step as f32 / 300.0).min(1.0);
            let slope_start = 1.0 - 0.9f32.powi(step);
            let square_start = 1.0 - 0.999f32.powi(step.min(20_000));
            for index in 0..count {
                let change = gradient[index] / BATCH as f32;
                slope[index] = 0.9 * slope[index] + 0.1 * change;
                square[index] = 0.999 * square[index] + 0.001 * change * change;
                let step = slope[index] / slope_start
                    / ((square[index] / square_start).sqrt() + 1e-8);
                network.weights[index] -= rate * (step + 0.01 * network.weights[index]);
            }
        }
        if epoch * 4 >= EPOCHS * 3 {
            for (sum, weight) in average.iter_mut().zip(&network.weights) {
                *sum += weight;
            }
            averaged += 1.0;
        }
    }
    network.weights = average.iter().map(|sum| sum / averaged).collect();
    network
}

/// Counts lengths and orders of sections. Every count starts above zero: nothing is impossible.
fn prior(songs: &[&Song]) -> Prior {
    let mut lengths = vec![2f32; MAX_BARS + 1];
    let mut following = [[1f32; LABEL_COUNT]; LABEL_COUNT];
    let (mut first, mut last) = ([1f32; LABEL_COUNT], [1f32; LABEL_COUNT]);
    for song in songs {
        let count = song.features.len();
        let starts: Vec<usize> = (0..count)
            .filter(|&bar| song.starts[bar] || bar == 0)
            .chain([count])
            .collect();
        let mut previous: Option<usize> = None;
        for pair in starts.windows(2) {
            if let Some(number) = lengths.get_mut(pair[1] - pair[0]) {
                *number += 1.0;
            }
            if let Some(label) = song.labels[(pair[0] + pair[1]) / 2] {
                match previous {
                    Some(previous) => following[previous][label] += 1.0,
                    None => first[label] += 1.0,
                }
                previous = Some(label);
            }
        }
        if let Some(label) = previous {
            last[label] += 1.0;
        }
    }
    let shares = |counts: [f32; LABEL_COUNT]| {
        let sum: f32 = counts.iter().sum();
        counts.map(|count| (count / sum).ln())
    };
    let sum: f32 = lengths.iter().sum();
    Prior {
        lengths: lengths.iter().map(|count| (count / sum).ln()).collect(),
        following: following.map(shares),
        first: shares(first),
        last: shares(last),
    }
}

/// The balance of found and right starts, for starts at most `reach` seconds off.
fn match_score(right: &[f64], found: &[f64], reach: f64) -> f64 {
    let (mut i, mut j, mut matched) = (0, 0, 0.0);
    while i < right.len() && j < found.len() {
        let distance = found[j] - right[i];
        if distance.abs() <= reach {
            matched += 1.0;
            i += 1;
            j += 1;
        } else if distance < 0.0 {
            j += 1;
        } else {
            i += 1;
        }
    }
    if matched == 0.0 {
        0.0
    } else {
        2.0 * matched / (right.len() + found.len()) as f64
    }
}

/// Starts within 0.5 s, the right bar, starts within 3 s, and the share of right labels.
fn score(song: &Song, guesses: &[BarGuess], prior: &Prior) -> [f64; 4] {
    let spans = decode(guesses, prior, &SETTINGS);
    let late = |times: Vec<f64>| times.into_iter().filter(|time| *time > 1.0).collect::<Vec<_>>();
    let found = late(spans.iter().map(|span| song.bars[span.first]).collect());
    let right = late(
        song.sections
            .iter()
            .filter(|(_, label)| *label >= 0)
            .map(|(time, _)| *time)
            .collect(),
    );
    let right_bars = late(
        (0..song.starts.len())
            .filter(|&bar| song.starts[bar])
            .map(|bar| song.bars[bar])
            .collect(),
    );
    let (mut correct, mut labeled) = (0.0, 0.0);
    for Span { first, end, label } in spans {
        for right in song.labels[first..end].iter().flatten() {
            labeled += 1.0;
            if *right == label {
                correct += 1.0;
            }
        }
    }
    [
        match_score(&right, &found, 0.5),
        match_score(&right_bars, &found, 0.5),
        match_score(&right, &found, 3.0),
        correct / f64::max(labeled, 1.0),
    ]
}

fn main() {
    let arguments: Vec<String> = env::args().collect();
    let [_, folder, output] = arguments.as_slice() else {
        panic!("Usage: train-sections SONGS OUTPUT");
    };
    let folder = Path::new(folder);
    let mut names: Vec<String> = fs::read_dir(folder)
        .expect("the folder with the songs")
        .filter_map(|entry| Some(entry.ok()?.file_name().to_str()?.strip_suffix(".txt")?.to_owned()))
        .collect();
    names.sort();
    let songs: Vec<Song> = thread::scope(|scope| {
        let parts: Vec<_> = names
            .chunks(names.len().div_ceil(6))
            .map(|part| {
                scope.spawn(|| part.iter().map(|name| Song::load(folder, name)).collect::<Vec<_>>())
            })
            .collect();
        parts.into_iter().flat_map(|part| part.join().expect("songs")).collect()
    });
    println!("{} songs", songs.len());

    let results: Vec<(Network, [f64; 4])> = thread::scope(|scope| {
        let songs = &songs;
        let folds: Vec<_> = (0..FOLDS)
            .map(|fold| {
                scope.spawn(move || {
                    let (unseen, seen): (Vec<&Song>, Vec<&Song>) =
                        songs.iter().partition(|song| song.fold() == fold);
                    let networks = [train(&seen, fold + 1)];
                    let prior = prior(&seen);
                    let mut mean = [0.0; 4];
                    for song in &unseen {
                        let scores = score(song, &guess_bars(&networks, &song.features), &prior);
                        mean = array::from_fn(|i| mean[i] + scores[i] / unseen.len() as f64);
                    }
                    let [network] = networks;
                    (network, mean)
                })
            })
            .collect();
        folds.into_iter().map(|fold| fold.join().expect("a trained network")).collect()
    });
    let [near, bar, wide, labels]: [f64; 4] =
        array::from_fn(|i| results.iter().map(|(_, scores)| scores[i]).sum::<f64>() / FOLDS as f64);
    println!(
        "On unseen songs: starts within 0.5 s {near:.3}, right bar {bar:.3}, within 3 s \
         {wide:.3}, labels {labels:.3}"
    );

    let model = Model {
        settings: SETTINGS,
        prior: prior(&songs.iter().collect::<Vec<_>>()),
        networks: results.into_iter().map(|(network, _)| network).collect(),
    };
    let bytes = model.to_bytes();
    Model::parse(&bytes).expect("the written model can be read");
    fs::write(output, bytes).expect("the model can be written");
}
