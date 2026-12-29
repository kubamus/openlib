use super::{BarGuess, LABEL_COUNT, Settings};

/// The longest section in bars.
pub(crate) const MAX_BARS: usize = 40;

/// A single bar is a fill, not a section.
const MIN_BARS: usize = 2;

/// How usual lengths and orders of sections are, as logarithms of their shares.
pub(crate) struct Prior {
    /// By length in bars.
    pub(crate) lengths: Vec<f32>,
    pub(crate) following: [[f32; LABEL_COUNT]; LABEL_COUNT],
    pub(crate) first: [f32; LABEL_COUNT],
    pub(crate) last: [f32; LABEL_COUNT],
}

impl Prior {
    pub(crate) const VALUES: usize = MAX_BARS + 1 + LABEL_COUNT * (LABEL_COUNT + 2);

    #[allow(dead_code)] // for the trainer
    pub(crate) fn values(&self) -> impl Iterator<Item = &f32> {
        self.lengths
            .iter()
            .chain(self.following.iter().flatten())
            .chain(&self.first)
            .chain(&self.last)
    }

    /// `values` has `VALUES` numbers in the order of `Self::values`.
    pub(crate) fn from_values(values: &[f32]) -> Self {
        let (lengths, labels) = values.split_at(MAX_BARS + 1);
        let row = |index: usize| std::array::from_fn(|label| labels[index * LABEL_COUNT + label]);
        Self {
            lengths: lengths.to_vec(),
            following: std::array::from_fn(row),
            first: row(LABEL_COUNT),
            last: row(LABEL_COUNT + 1),
        }
    }
}

/// The bars `first..end` with one label.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Span {
    pub(crate) first: usize,
    pub(crate) end: usize,
    pub(crate) label: usize,
}

/// The best way for the first bars of a song to end with a section of some label.
#[derive(Clone, Copy)]
struct Best {
    score: f32,
    /// Where that section starts, and the label of the one before it.
    start: usize,
    previous: usize,
}

/// The row of sections that fits all bars best, found by trying every length of every section.
pub(crate) fn decode(bars: &[BarGuess], prior: &Prior, settings: &Settings) -> Vec<Span> {
    let count = bars.len();
    if count == 0 {
        return Vec::new();
    }
    let shortest = MIN_BARS.min(count);
    // The label scores of the first bars, summed up, so that those of any span are a difference.
    let mut sums = vec![[0f32; LABEL_COUNT]; count + 1];
    for (index, bar) in bars.iter().enumerate() {
        let before = sums[index];
        sums[index + 1] =
            std::array::from_fn(|label| before[label] + bar.labels[label].max(1e-3).ln());
    }
    let unknown = Best {
        score: f32::MIN,
        start: 0,
        previous: 0,
    };
    let mut best = vec![[unknown; LABEL_COUNT]; count + 1];
    for end in 1..=count {
        for start in end.saturating_sub(MAX_BARS)..(end + 1).saturating_sub(shortest) {
            let length = prior.lengths[end - start] * settings.length;
            let boundary = if start == 0 {
                0.0
            } else {
                settings.boundary * (bars[start].start + settings.offset)
            };
            for label in 0..LABEL_COUNT {
                let fit = settings.label * (sums[end][label] - sums[start][label])
                    + length
                    + boundary;
                let mut top = best[end][label];
                let mut offer = |score: f32, previous: usize| {
                    if score > top.score {
                        top = Best { score, start, previous };
                    }
                };
                if start == 0 {
                    offer(fit + settings.order * prior.first[label], 0);
                } else {
                    for (previous, before) in best[start].iter().enumerate() {
                        let order = settings.order * prior.following[previous][label];
                        offer(before.score + order + fit, previous);
                    }
                }
                best[end][label] = top;
            }
        }
    }
    let total = |label: usize| best[count][label].score + settings.order * prior.last[label];
    let mut label = (0..LABEL_COUNT)
        .max_by(|&a, &b| total(a).total_cmp(&total(b)))
        .unwrap_or(0);
    let mut end = count;
    let mut spans = Vec::new();
    while end > 0 {
        let Best { start, previous, .. } = best[end][label];
        spans.push(Span { first: start, end, label });
        (end, label) = (start, previous);
    }
    spans.reverse();
    spans
}
