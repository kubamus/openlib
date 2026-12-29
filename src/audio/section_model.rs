//! Finds the sections of a song from the loudness of its bars, with a small trained model.
//!
//! The model looks at how loud five frequency bands are in every bar, and at which bars sound
//! alike. Five networks say for each bar how likely a section starts there and what kind it is.
//! A search then picks the most plausible row of whole sections.
//!
//! `scripts/train-sections.rs` compiles these files as well, so that training and analysis see
//! the same numbers. They must therefore use nothing but the standard library.

#[path = "section_model/bars.rs"]
mod bars;
#[path = "section_model/curve.rs"]
mod curve;
#[path = "section_model/decode.rs"]
mod decode;
#[path = "section_model/features.rs"]
mod features;
#[path = "section_model/network.rs"]
mod network;

pub(crate) use bars::{bars, median};
pub(crate) use curve::{CURVE_RATE, loudness_curve, typical_level};
pub(crate) use decode::{MAX_BARS, Prior, Span, decode};
pub(crate) use features::features;
pub(crate) use network::{BarGuess, Network, guess_bars, sigmoid};

pub(crate) const LABELS: [&str; 5] = ["intro", "verse", "chorus", "bridge", "outro"];
pub(crate) const LABEL_COUNT: usize = LABELS.len();
/// The whole mix, then below 200 Hz, 200-800, 800-3000 and above 3000 Hz.
pub(crate) const BANDS: usize = 5;

const MAGIC: &[u8; 4] = b"OLSM";
const VERSION: u32 = 1;

/// How much each kind of evidence counts in the search. Chosen by cross-validation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Settings {
    pub(crate) boundary: f32,
    pub(crate) length: f32,
    pub(crate) label: f32,
    pub(crate) order: f32,
    /// Added to the score of every boundary: higher values give more sections.
    pub(crate) offset: f32,
}

pub(crate) struct Model {
    pub(crate) settings: Settings,
    pub(crate) prior: Prior,
    pub(crate) networks: Vec<Network>,
}

/// A section over the bars `first..end`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Section {
    pub(crate) first: usize,
    pub(crate) end: usize,
    pub(crate) label: &'static str,
    /// The mean probability of the label over the bars.
    pub(crate) label_probability: f32,
    /// The mean output of the networks for a section start at the first bar.
    pub(crate) start_score: f32,
}

impl Model {
    /// `curve` is from `loudness_curve`, `bars` from `bars`.
    pub(crate) fn sections(&self, curve: &[u8], bars: &[f64]) -> Vec<Section> {
        let guesses = guess_bars(&self.networks, &features(curve, bars));
        decode(&guesses, &self.prior, &self.settings)
            .into_iter()
            .map(|Span { first, end, label }| {
                let sum: f32 = guesses[first..end].iter().map(|bar| bar.labels[label]).sum();
                Section {
                    first,
                    end,
                    label: LABELS[label],
                    label_probability: sum / (end - first) as f32,
                    start_score: guesses[first].start,
                }
            })
            .collect()
    }

    /// The file is little-endian: `OLSM`, then as u32 the version, the four layer sizes, the
    /// number of networks and the longest section in bars, then f32 only: the settings, the
    /// prior, and for each network the mean and spread of its inputs and its weights.
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self, String> {
        let (words, rest) = bytes.as_chunks::<4>();
        if !rest.is_empty() || words.len() < 8 || &words[0] != MAGIC {
            return Err("This is not a section model.".into());
        }
        let header: Vec<usize> = words[1..8]
            .iter()
            .map(|word| u32::from_le_bytes(*word) as usize)
            .collect();
        let sizes = [header[1], header[2], header[3], header[4]];
        if header[0] != VERSION as usize
            || sizes[0] != features::COUNT
            || sizes[3] != 1 + LABEL_COUNT
            || sizes.iter().any(|&size| size > 1024)
            || header[6] != MAX_BARS
        {
            return Err("This section model has another version or shape.".into());
        }
        let count = header[5];
        let expected = 5
            + Prior::VALUES
            + count.saturating_mul(2 * sizes[0] + Network::weight_count(&sizes));
        let values: Vec<f32> = words[8..].iter().map(|word| f32::from_le_bytes(*word)).collect();
        if count == 0 || values.len() != expected || values.iter().any(|value| !value.is_finite()) {
            return Err("The section model is damaged.".into());
        }
        let mut values = values.into_iter();
        let mut take = |count: usize| values.by_ref().take(count).collect::<Vec<_>>();
        let settings = take(5);
        let prior = Prior::from_values(&take(Prior::VALUES));
        let networks = (0..count)
            .map(|_| Network {
                sizes,
                mean: take(sizes[0]),
                spread: take(sizes[0]),
                weights: take(Network::weight_count(&sizes)),
            })
            .collect();
        Ok(Self {
            settings: Settings {
                boundary: settings[0],
                length: settings[1],
                label: settings[2],
                order: settings[3],
                offset: settings[4],
            },
            prior,
            networks,
        })
    }

    /// What `parse` reads. Only the trainer writes it.
    #[allow(dead_code)]
    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        let sizes = self.networks[0].sizes;
        let mut bytes = MAGIC.to_vec();
        for value in [VERSION as usize]
            .into_iter()
            .chain(sizes)
            .chain([self.networks.len(), MAX_BARS])
        {
            bytes.extend((value as u32).to_le_bytes());
        }
        let Settings {
            boundary,
            length,
            label,
            order,
            offset,
        } = self.settings;
        let mut values = vec![boundary, length, label, order, offset];
        values.extend(self.prior.values());
        for network in &self.networks {
            values.extend(&network.mean);
            values.extend(&network.spread);
            values.extend(&network.weights);
        }
        bytes.extend(values.iter().flat_map(|value| value.to_le_bytes()));
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &[u8] = include_bytes!("../../assets/models/sections.bin");

    #[test]
    fn the_bundled_model_has_its_version_shape_and_settings() {
        assert_eq!(&FILE[..4], MAGIC);
        let words = FILE[4..32].as_chunks().0;
        let header: Vec<u32> = words.iter().map(|word| u32::from_le_bytes(*word)).collect();
        assert_eq!(header, [VERSION, 162, 48, 24, 6, 5, 40]);
        let model = Model::parse(FILE).unwrap();
        assert_eq!(model.networks.len(), 5);
        let Settings { boundary, length, label, order, offset } = model.settings;
        assert_eq!([boundary, length, label, order, offset], [1.6875, 0.9, 0.375, 0.015625, 2.0]);
        assert_eq!(model.to_bytes(), FILE);
    }

    #[test]
    fn damaged_models_are_refused() {
        let mut other_version = FILE.to_vec();
        other_version[4] = 2;
        let mut not_a_number = FILE.to_vec();
        not_a_number[40..44].copy_from_slice(&f32::NAN.to_le_bytes());
        for file in [&[][..], &FILE[..31], &FILE[..FILE.len() - 4], &other_version, &not_a_number] {
            assert!(Model::parse(file).is_err());
        }
    }

    #[test]
    fn bars_fill_what_the_beat_detector_missed() {
        let found = bars(&[3.0, 5.0, 7.0, 7.1, 13.0, 15.0], 20.1);
        assert_eq!(found, [1.0, 3.0, 5.0, 7.0, 9.0, 11.0, 13.0, 15.0, 17.0, 19.0, 20.1]);
        assert_eq!(bars(&[], 30.0), [0.0, 30.0]);
        assert_eq!(bars(&[4.0], 30.0), [0.0, 30.0]);
    }

    #[test]
    fn the_curve_has_the_level_of_each_band() {
        // 1.5 kHz at half of full scale has a power of -9 dB.
        let tone: Vec<f32> = (0..44_100)
            .map(|index| 0.5 * (std::f32::consts::TAU * 1500.0 * index as f32 / 22_050.0).sin())
            .collect();
        let curve = loudness_curve(&tone, 22_050.0);
        assert_eq!(curve.len(), 100 * BANDS);
        let middle = &curve[50 * BANDS..51 * BANDS];
        assert_eq!((middle[0], middle[3]), (182, 182), "{middle:?}");
        assert!([1, 2, 4].iter().all(|&band| middle[band] < 150), "{middle:?}");
        assert!(loudness_curve(&[], 22_050.0).is_empty());
    }

    #[test]
    fn the_search_finds_whole_sections_in_the_guesses() {
        let model = Model::parse(FILE).unwrap();
        let parts = [(0, 8), (1, 16), (2, 8), (1, 16), (4, 8)];
        let mut guesses = Vec::new();
        let mut expected = Vec::new();
        for (label, length) in parts {
            let first = guesses.len();
            expected.push(Span { first, end: first + length, label });
            for bar in 0..length {
                let mut labels = [0.05; LABEL_COUNT];
                labels[label] = 0.8;
                // One bar in each section sounds like something else.
                if bar == 3 {
                    labels = [0.2; LABEL_COUNT];
                }
                guesses.push(BarGuess { start: if bar == 0 { 3.0 } else { -4.0 }, labels });
            }
        }
        assert_eq!(decode(&guesses, &model.prior, &model.settings), expected);
        assert!(decode(&[], &model.prior, &model.settings).is_empty());

        // However sure the networks are of a start in every bar, no section has only one, unless
        // the song has only one.
        for count in 1..8 {
            let guesses: Vec<_> = (0..count)
                .map(|_| BarGuess { start: 9.0, labels: [0.2; LABEL_COUNT] })
                .collect();
            let spans = decode(&guesses, &model.prior, &model.settings);
            assert!(spans.iter().all(|span| span.end - span.first >= 2.min(count)), "{spans:?}");
            assert_eq!((spans[0].first, spans[spans.len() - 1].end), (0, count));
        }
    }
}
