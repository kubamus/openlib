use super::LABEL_COUNT;

/// Two hidden layers. The outputs are a score for a section start, then one for each label.
#[derive(Clone)]
pub(crate) struct Network {
    pub(crate) sizes: [usize; 4],
    /// For each layer and each of its outputs: one weight per input, then the bias.
    pub(crate) weights: Vec<f32>,
    pub(crate) mean: Vec<f32>,
    pub(crate) spread: Vec<f32>,
}

/// What the networks say about one bar.
pub(crate) struct BarGuess {
    /// Log odds that a section starts here.
    pub(crate) start: f32,
    pub(crate) labels: [f32; LABEL_COUNT],
}

impl Network {
    pub(crate) fn weight_count(sizes: &[usize; 4]) -> usize {
        sizes.windows(2).map(|pair| (pair[0] + 1) * pair[1]).sum()
    }

    /// The input as the network was trained on it, without extremes.
    pub(crate) fn normalize(&self, input: &[f32]) -> impl Iterator<Item = f32> {
        input
            .iter()
            .zip(&self.mean)
            .zip(&self.spread)
            .map(|((value, mean), spread)| ((value - mean) / spread).clamp(-5.0, 5.0))
    }

    pub(crate) fn run(&self, input: &[f32]) -> Vec<f32> {
        let mut values: Vec<f32> = self.normalize(input).collect();
        let mut offset = 0;
        for layer in 0..3 {
            let (inputs, outputs) = (self.sizes[layer], self.sizes[layer + 1]);
            values = self.weights[offset..offset + (inputs + 1) * outputs]
                .chunks_exact(inputs + 1)
                .map(|weights| {
                    let mut sum = weights[inputs];
                    for (weight, value) in weights.iter().zip(&values) {
                        sum += weight * value;
                    }
                    if layer < 2 { sum.max(0.05 * sum) } else { sum }
                })
                .collect();
            offset += (inputs + 1) * outputs;
        }
        values
    }
}

pub(crate) fn sigmoid(value: f32) -> f32 {
    1.0 / (1.0 + (-value).exp())
}

pub(crate) fn softmax(scores: &[f32]) -> [f32; LABEL_COUNT] {
    let highest = scores.iter().copied().fold(f32::MIN, f32::max);
    let powers: [f32; LABEL_COUNT] = std::array::from_fn(|label| (scores[label] - highest).exp());
    let sum: f32 = powers.iter().sum();
    powers.map(|power| power / sum)
}

/// The mean of what the networks say.
pub(crate) fn guess_bars(networks: &[Network], features: &[Vec<f32>]) -> Vec<BarGuess> {
    let share = networks.len() as f32;
    features
        .iter()
        .map(|input| {
            let mut guess = BarGuess {
                start: 0.0,
                labels: [0.0; LABEL_COUNT],
            };
            for network in networks {
                let output = network.run(input);
                guess.start += output[0] / share;
                for (sum, probability) in guess.labels.iter_mut().zip(softmax(&output[1..])) {
                    *sum += probability / share;
                }
            }
            guess
        })
        .collect()
}
