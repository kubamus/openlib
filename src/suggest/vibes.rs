//! How sound enters suggestions: vibes to steer towards, vibes a track must have, and staying
//! close to what is there already. None of it depends on the slot, so it is worked out once.

use super::{Search, VIBES};
use crate::sound::{self, Custom, Heard, Vibe};
use serde_json::{Value, json};
use std::collections::HashSet;

/// What the vibes asked for are worth together, at most.
const STEER: f64 = 20.;
/// Two tracks this long apart in seconds are not the same recording.
const SAME_LENGTH: f64 = 2.;
const SAME_SOUND: f64 = 0.995;

/// How much it counts that a track sounds like the rest.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Similar {
    #[default]
    Off,
    Close,
    Very,
}

impl Similar {
    pub const NAMES: [(Self, &str); 3] = [
        (Self::Off, "off"),
        (Self::Close, "close"),
        (Self::Very, "very"),
    ];

    fn points(self) -> f64 {
        match self {
            Self::Off => 0.,
            Self::Close => 12.,
            Self::Very => 30.,
        }
    }
}

/// A vibe that was asked for.
pub(super) enum Wish<'a> {
    Pole(&'a str, usize, i8),
    Custom(usize, &'a Custom),
    /// A vibe that was deleted. No track has it.
    Gone,
}

impl<'a> Wish<'a> {
    fn read(id: &'a str, customs: &'a [Custom]) -> Self {
        match Vibe::parse(id) {
            Some(Vibe::Pole(axis, way)) => Self::Pole(id, axis, way),
            _ => customs
                .iter()
                .position(|custom| custom.id == id)
                .map_or(Self::Gone, |index| Self::Custom(index, &customs[index])),
        }
    }

    fn had_by(&self, heard: &Heard) -> bool {
        match *self {
            Self::Pole(_, axis, way) => sound::has_pole(heard.positions[axis], way),
            Self::Custom(index, _) => heard.has_custom(index),
            Self::Gone => false,
        }
    }

    /// From 0 for the opposite to 1.
    fn fit(&self, heard: &Heard) -> f64 {
        match self {
            Self::Pole(_, axis, way) => f64::from(heard.positions[*axis] * way + 5) / 10.,
            Self::Custom(_, custom) => custom.centre.as_ref().map_or(0., |centre| {
                ((sound::dot(&heard.unit, centre) - 0.3) / 0.6).clamp(0., 1.)
            }),
            Self::Gone => 0.,
        }
    }

    fn name(&self) -> &'a str {
        match self {
            Self::Pole(name, ..) => name,
            Self::Custom(_, custom) => &custom.name,
            Self::Gone => "",
        }
    }
}

/// What tracks are compared with, and how alike each of them is.
pub(super) struct Anchor {
    pub count: usize,
    /// The one track it is, if it is one.
    only: Option<usize>,
    /// The mean cosine of each track to the anchors. None for one that was not analysed.
    cosines: Vec<Option<f64>>,
}

impl<'a> Search<'a> {
    /// Takes the sound of tracks into account as the options ask. `customs` are the vibes the
    /// user has, `anchors` the tracks that others should sound like, each once.
    pub fn hear(mut self, customs: &'a [Custom], anchors: impl IntoIterator<Item = usize>) -> Self {
        let options = self.options;
        let read = |ids: &'a [String]| -> Vec<_> {
            ids.iter().map(|id| Wish::read(id, customs)).collect()
        };
        self.wishes = read(&options.prefer.vibes);
        let musts = read(&options.filters.vibes);
        let facts = self.facts;
        if options.prefer.similar != Similar::Off {
            let anchors: HashSet<_> = anchors.into_iter().collect();
            let mut anchors: Vec<_> = anchors
                .into_iter()
                .filter(|&track| facts[track].sound.is_some())
                .collect();
            // Sums of fractions depend on the order.
            anchors.sort_unstable();
            let units = anchors
                .iter()
                .filter_map(|&track| Some(facts[track].sound.as_ref()?.unit.as_slice()));
            self.anchor = sound::mean(units).map(|mean| Anchor {
                count: anchors.len(),
                only: (anchors.len() == 1).then(|| anchors[0]),
                cosines: facts
                    .iter()
                    .map(|fact| Some(sound::dot(&fact.sound.as_ref()?.unit, &mean)))
                    .collect(),
            });
        }
        if self.wishes.is_empty() && musts.is_empty() && self.anchor.is_none() {
            return self;
        }
        for (track, (failed, unknown, points)) in self.base.iter_mut().enumerate() {
            let heard = facts[track].sound.as_deref();
            if !musts.is_empty()
                && !heard.is_some_and(|heard| musts.iter().all(|must| must.had_by(heard)))
            {
                *failed |= VIBES;
                if heard.is_none() {
                    *unknown |= VIBES;
                }
            }
            let Some(heard) = heard else {
                continue;
            };
            if !self.wishes.is_empty() {
                let fit: f64 = self.wishes.iter().map(|wish| wish.fit(heard)).sum();
                *points += STEER * fit / self.wishes.len() as f64;
            }
            if let Some(cosine) = self
                .anchor
                .as_ref()
                .and_then(|anchor| anchor.cosines[track])
            {
                let alike = ((cosine - 0.2) / 0.7).clamp(0., 1.);
                *points += options.prefer.similar.points() * alike;
            }
        }
        self
    }

    /// How many analysed tracks others are compared with.
    pub fn compared(&self) -> usize {
        self.anchor.as_ref().map_or(0, |anchor| anchor.count)
    }

    /// Tells tracks apart that get the same points. One that was not analysed comes last.
    pub(super) fn alike(&self, track: usize) -> f64 {
        let anchor = self.anchor.as_ref();
        anchor.map_or(0., |anchor| anchor.cosines[track].unwrap_or(-2.))
    }

    pub(super) fn vibe_reasons(&self, track: usize) -> impl Iterator<Item = Value> {
        let heard = self.facts[track].sound.as_deref();
        let had: Vec<_> = self
            .wishes
            .iter()
            .filter(|wish| heard.is_some_and(|heard| wish.had_by(heard)))
            .map(Wish::name)
            .collect();
        let vibe = (!had.is_empty()).then(|| {
            json!({
                "kind": "vibe", "text": format!("sounds {}", had.join(", ")), "matched": had,
                "wanted": self.wishes.len(),
            })
        });
        let similar = match self.closeness(track) {
            Some(level @ "close") => Some((level, "sounds very similar")),
            Some(level @ "some") => Some((level, "sounds similar")),
            _ => None,
        }
        .map(|(level, text)| json!({"kind": "similar", "text": text, "level": level}));
        vibe.into_iter().chain(similar)
    }

    fn closeness(&self, track: usize) -> Option<&'static str> {
        self.anchor.as_ref()?.cosines[track].map(sound::closeness)
    }

    /// Adds how alike a track is, in words: "close", "some" or "far", null where it is unknown.
    pub(super) fn show_similar(&self, track: usize, row: &mut Value) {
        if self.options.prefer.similar == Similar::Off {
            return;
        }
        let length = |track: usize| self.facts[track].duration;
        let same = self.anchor.as_ref().is_some_and(|anchor| {
            anchor.cosines[track].is_some_and(|cosine| cosine > SAME_SOUND)
                && anchor
                    .only
                    .and_then(length)
                    .zip(length(track))
                    .is_some_and(|(one, other)| (one - other).abs() <= SAME_LENGTH)
        });
        row["similar"] = json!(self.closeness(track));
        row["sameRecording"] = json!(same);
    }
}
