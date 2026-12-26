//! Pure judgements about a set: how well neighbouring tracks mix, and how long it runs.

use crate::tools::{KeyRelation, MIX_TOLERANCE, key_relation, tempo_match};
use serde_json::{Value, json};

/// A mix in a harmonic key within this tempo difference is smooth, in percent. A key
/// clash beyond it is weak. Anything beyond `MIX_TOLERANCE` is weak whatever the key.
pub const SMOOTH_TEMPO_PERCENT: f64 = 3.0;
/// Tempo differences smaller than this are not worth naming, in BPM.
pub const SAME_TEMPO_BPM: f64 = 0.5;

/// What is known about one side of a transition.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Side {
    pub bpm: Option<f64>,
    /// Position on the harmonic wheel, as returned by `wheel_position`.
    pub key: Option<(i32, bool)>,
}

/// The track in a slot, as far as mixing is concerned.
#[derive(Clone, Copy, Debug)]
pub enum Slot {
    Empty,
    Missing,
    Track(Side),
}

#[derive(Debug, PartialEq)]
pub struct Transition {
    pub rating: &'static str,
    /// Incoming minus outgoing tempo, after half or double time.
    pub tempo_delta: Option<f64>,
    pub tempo_percent: Option<f64>,
    pub tempo_mode: &'static str,
    pub key: &'static str,
    pub reason: String,
}

impl Transition {
    pub fn show(&self) -> Value {
        json!({
            "rating": self.rating, "tempoDelta": self.tempo_delta,
            "tempoPercent": self.tempo_percent, "tempoMode": self.tempo_mode,
            "key": self.key, "reason": self.reason,
        })
    }
}

fn round(value: f64) -> f64 {
    // Adding zero turns −0 into 0.
    (value * 100.).round_ties_even() / 100. + 0.
}

fn unknown(reason: &str) -> Transition {
    Transition {
        rating: "unknown",
        tempo_delta: None,
        tempo_percent: None,
        tempo_mode: "same",
        key: "unknown",
        reason: reason.into(),
    }
}

/// What a transition is rated on.
struct Facts {
    /// The signed difference in BPM, its size in percent and the tempo mode.
    tempo: Option<(f64, f64, &'static str)>,
    key: Option<&'static str>,
    rating: &'static str,
}

fn facts(from: Side, to: Side) -> Facts {
    // The effective incoming tempo, the signed difference and its size in percent.
    let tempo = from.bpm.zip(to.bpm).and_then(|(reference, bpm)| {
        let (effective, offset) = tempo_match(reference, bpm, f64::INFINITY)?;
        // Named after the incoming track: 62 after 124 plays in half time.
        let mode = if effective == bpm {
            "same"
        } else if effective > bpm {
            "half"
        } else {
            "double"
        };
        Some((effective - reference, offset, mode))
    });
    let key = from
        .key
        .zip(to.key)
        .map(|(from, to)| match key_relation(from, to) {
            KeyRelation::Same => "same",
            KeyRelation::Relative => "relative",
            KeyRelation::Up => "up",
            KeyRelation::Down => "down",
            KeyRelation::Other => "clash",
        });
    // Rounding keeps an exact 3 % or 6 % step on the near side of its threshold.
    let offset = tempo.map(|(_, offset, _)| round(offset));
    let rating = match (offset, key) {
        (None, None) => "unknown",
        (Some(offset), _) if offset > MIX_TOLERANCE => "weak",
        (Some(offset), Some("clash")) if offset > SMOOTH_TEMPO_PERCENT => "weak",
        (Some(offset), Some(key)) if key != "clash" && offset <= SMOOTH_TEMPO_PERCENT => "smooth",
        _ => "workable",
    };
    Facts { tempo, key, rating }
}

/// The rating `transition` gives, without the words.
pub fn rating(from: Slot, to: Slot) -> &'static str {
    match (from, to) {
        (Slot::Track(from), Slot::Track(to)) => facts(from, to).rating,
        _ => "unknown",
    }
}

pub fn transition(from: Slot, to: Slot) -> Transition {
    let (from, to) = match (from, to) {
        (Slot::Empty, _) | (_, Slot::Empty) => return unknown("empty slot"),
        (Slot::Missing, _) | (_, Slot::Missing) => return unknown("track not in library"),
        (Slot::Track(from), Slot::Track(to)) => (from, to),
    };
    let Facts { tempo, key, rating } = facts(from, to);
    if tempo.is_none() && key.is_none() {
        return unknown("BPM and key unknown");
    }
    let tempo_words = match tempo {
        None => "BPM unknown".to_owned(),
        Some((delta, _, mode)) => {
            let time = match mode {
                "half" => Some("half-time"),
                "double" => Some("double-time"),
                _ => None,
            };
            let change = (delta.abs() >= SAME_TEMPO_BPM).then(|| {
                let size = (delta.abs() * 10.).round() / 10.;
                let sign = if delta < 0. { '−' } else { '+' };
                format!("{sign}{size} BPM")
            });
            match (time, change) {
                (Some(time), Some(change)) => format!("{time} {change}"),
                (Some(time), None) => time.to_owned(),
                (None, Some(change)) => change,
                (None, None) => "same tempo".to_owned(),
            }
        }
    };
    let key_words = match key {
        Some("same") => "same key",
        Some("relative") => "relative key",
        Some("up") => "key up",
        Some("down") => "key down",
        Some("clash") => "key clash",
        _ => "key unknown",
    };
    Transition {
        rating,
        tempo_delta: tempo.map(|(delta, _, _)| round(delta)),
        tempo_percent: tempo.map(|(delta, offset, _)| round(offset.copysign(delta))),
        tempo_mode: tempo.map_or("same", |(_, _, mode)| mode),
        key: key.unwrap_or("unknown"),
        reason: format!("{tempo_words}, {key_words}"),
    }
}

/// Where a track, or a place for one, falls in the running order, in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub start: f64,
    pub end: f64,
    /// False when the duration is unknown: the span is only a place in the order.
    pub timed: bool,
}

/// One span per entry, each mix overlapping by `overlap` seconds but never by more than
/// half of the shorter track. An unknown duration takes no time: it is placed where the
/// next mix would begin, and the known tracks around it mix with each other.
pub fn spans(durations: &[Option<f64>], overlap: f64) -> impl Iterator<Item = Span> + '_ {
    let overlap = overlap.max(0.);
    // The end and length of the last track with a known duration.
    let mut last: Option<(f64, f64)> = None;
    durations.iter().map(move |duration| {
        let known = duration.filter(|duration| duration.is_finite() && *duration > 0.);
        let (end, length) = last.unwrap_or_default();
        let shortest = known.map_or(length, |next| length.min(next));
        let start = end - overlap.min(shortest / 2.);
        match known {
            Some(duration) => {
                last = Some((start + duration, duration));
                Span {
                    start,
                    end: start + duration,
                    timed: true,
                }
            }
            None => Span {
                start,
                end: start,
                timed: false,
            },
        }
    })
}

/// The middle of a span as a fraction of `length`. With no duration known at all, so a
/// `total` of nothing, spans count as evenly spaced.
pub fn middle(spans: &[Span], index: usize, total: f64, length: f64) -> f64 {
    if total > 0. {
        let span = spans[index];
        (span.start + span.end) / 2. / length
    } else {
        (index as f64 + 0.5) / spans.len() as f64
    }
}

/// The running time of tracks played in order: where the last of `spans` ends.
pub fn estimated_seconds(durations: &[Option<f64>], overlap: f64) -> f64 {
    spans(durations, overlap)
        .filter(|span| span.timed)
        .last()
        .map_or(0., |span| span.end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::wheel_position;

    fn track(bpm: impl Into<Option<f64>>, key: &str) -> Slot {
        Slot::Track(Side {
            bpm: bpm.into(),
            key: wheel_position(key),
        })
    }

    fn judge(from: Slot, to: Slot) -> (&'static str, String) {
        let result = transition(from, to);
        (result.rating, result.reason)
    }

    #[test]
    fn rates_tempo_and_key_together() {
        let from = track(124., "8A");
        for (to, rating, reason) in [
            (track(124., "8A"), "smooth", "same tempo, same key"),
            (track(124.4, "8B"), "smooth", "same tempo, relative key"),
            (track(127.72, "9A"), "smooth", "+3.7 BPM, key up"),
            (track(120.28, "7A"), "smooth", "−3.7 BPM, key down"),
            (track(128., "8A"), "workable", "+4 BPM, same key"),
            (track(124., "2A"), "workable", "same tempo, key clash"),
            (track(120., "2A"), "weak", "−4 BPM, key clash"),
            (track(131.44, "8A"), "workable", "+7.4 BPM, same key"),
            (track(132., "8A"), "weak", "+8 BPM, same key"),
            (track(None, "8A"), "workable", "BPM unknown, same key"),
            (track(None, "2A"), "workable", "BPM unknown, key clash"),
            (track(124., ""), "workable", "same tempo, key unknown"),
            (track(140., ""), "weak", "+16 BPM, key unknown"),
            (track(None, ""), "unknown", "BPM and key unknown"),
            (Slot::Empty, "unknown", "empty slot"),
            (Slot::Missing, "unknown", "track not in library"),
        ] {
            assert_eq!(judge(from, to), (rating, reason.to_owned()), "{to:?}");
        }
    }

    #[test]
    fn follows_half_and_double_time() {
        let half = transition(track(124., "8A"), track(62., "8A"));
        assert_eq!(
            (half.tempo_mode, half.tempo_delta, half.rating),
            ("half", Some(0.), "smooth")
        );
        assert_eq!(half.reason, "half-time, same key");

        let close = transition(track(124., "8A"), track(123.999, "8A"));
        assert!(
            close
                .tempo_delta
                .is_some_and(|delta| delta == 0. && delta.is_sign_positive())
        );

        let double = transition(track(87., "8A"), track(172., "9A"));
        assert_eq!(double.tempo_mode, "double");
        assert_eq!(double.tempo_delta, Some(-1.));
        assert_eq!(double.tempo_percent, Some(-1.15));
        assert_eq!(double.reason, "double-time −1 BPM, key up");
    }

    #[test]
    fn overlaps_shorten_the_estimate() {
        let estimate = |durations: &[f64], overlap| {
            let durations: Vec<_> = durations.iter().map(|&value| Some(value)).collect();
            estimated_seconds(&durations, overlap)
        };
        assert_eq!(estimate(&[], 32.), 0.);
        assert_eq!(estimate(&[300.], 32.), 300.);
        assert_eq!(estimate(&[300., 200., 100.], 32.), 536.);
        assert_eq!(estimate(&[300., 200.], 0.), 500.);
        // A short track is never overlapped by more than half on either side.
        assert_eq!(estimate(&[300., 20., 300.], 300.), 600.);
        assert_eq!(estimate(&[10., 10., 10.], 300.), 20.);
        assert_eq!(
            estimated_seconds(&[Some(100.), None, Some(-5.), Some(100.)], 10.),
            190.
        );
    }

    #[test]
    fn places_every_entry_in_order() {
        let durations = [None, Some(300.), None, Some(20.), Some(200.), None];
        let spans: Vec<_> = spans(&durations, 32.)
            .map(|span| (span.start, span.end, span.timed))
            .collect();
        assert_eq!(
            spans,
            [
                (0., 0., false),
                (0., 300., true),
                (268., 268., false),
                (290., 310., true),
                (300., 500., true),
                (468., 468., false),
            ]
        );
        assert_eq!(estimated_seconds(&durations, 32.), 500.);
    }
}
