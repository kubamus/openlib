//! Suggestions for the slots of a set: what must match, how the rest is ranked, why, and what
//! to loosen when little is left. Pure: the library loads the facts and applies the answers.

mod options;
mod reorder;
mod vibes;

pub use options::{Options, PlaylistGone, Rules, day, whole};
pub use reorder::{movable, reorder};
pub use vibes::Similar;

use crate::library::fold;
use crate::set_curve::{self, Curve};
use crate::set_mix::{self, Side};
use crate::sound::Heard;
use crate::tools::{KeyRelation, KeyRule, fold_tempo, key_relation};
use chrono::NaiveDate;
use reorder::Joins;
use serde_json::{Value, json};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::Arc;
use vibes::{Anchor, Wish};

/// How far a track may be from the plan and still fit it, in levels.
const ROOM: f64 = 1.5;
/// Keeps a difference of exactly the limit inside it, whatever the binary fractions say.
const HAIR: f64 = 1e-9;

/// What suggestions need to know about a library track.
#[derive(Clone, Debug, Default)]
pub struct Fact {
    pub id: String,
    pub title: String,
    pub artist: String,
    /// The same number for the same artist credit. None where there is no artist.
    pub credit: Option<usize>,
    pub genre: String,
    pub tags: Vec<String>,
    pub key: String,
    pub side: Side,
    /// A level and whether the user set it or it is an estimate.
    pub energy: Option<(u8, &'static str)>,
    pub rating: Option<f64>,
    pub duration: Option<f64>,
    pub added: Option<NaiveDate>,
    /// None while it was not analysed for vibes.
    pub sound: Option<Arc<Heard>>,
    /// Neither archived nor incoming, and the file is there.
    pub available: bool,
    pub folded_title: String,
    pub folded_genre: String,
    pub folded_tags: Vec<String>,
}

/// Text as names are compared: whole, whatever its case and spacing.
pub fn credit(text: &str) -> String {
    fold(&text.split_whitespace().collect::<Vec<_>>().join(" "))
}

impl Fact {
    /// Prepares what is compared. Call it once the text is in place.
    pub fn folded(mut self) -> Self {
        self.folded_title = fold(self.title.trim());
        self.folded_genre = credit(&self.genre);
        self.folded_tags = self.tags.iter().map(|tag| fold(tag)).collect();
        self
    }
}

/// What the library already says about a track, for the optional learned ranking.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Past {
    /// Sets that hold it in a slot, sets that hold it only under Maybe, and sessions.
    pub kept: u32,
    pub cut: u32,
    pub played: u32,
}

impl Past {
    /// At most three points of a hundred, either way.
    fn points(self) -> f64 {
        let kept = f64::from(self.kept) - f64::from(self.cut);
        (kept + f64::from(self.played.min(2)) / 2.).clamp(-3., 3.)
    }

    fn reason(self) -> Option<Value> {
        let part = |count: u32, words: &str, one: &str, many: &str| {
            let noun = if count == 1 { one } else { many };
            (count > 0).then(|| format!("{words} {count} {noun}"))
        };
        let parts: Vec<_> = [
            part(self.kept, "kept in", "set", "sets"),
            part(self.cut, "cut from", "set", "sets"),
            part(self.played, "played in", "session", "sessions"),
        ]
        .into_iter()
        .flatten()
        .collect();
        let effect = match self.points().total_cmp(&0.) {
            Ordering::Greater => "up",
            Ordering::Less => "down",
            Ordering::Equal => "none",
        };
        (!parts.is_empty()).then(|| {
            json!({
                "kind": "history", "text": parts.join(", "), "kept": self.kept,
                "cut": self.cut, "played": self.played, "effect": effect,
            })
        })
    }
}

/// Who is in a slot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Who {
    Empty,
    /// A track that left the library.
    Gone,
    /// An index into the facts.
    Track(usize),
}

#[derive(Clone, Copy, Debug)]
pub struct Cell {
    pub who: Who,
    pub credit: Option<usize>,
    pub pinned: bool,
}

impl Cell {
    pub const EMPTY: Self = Self {
        who: Who::Empty,
        credit: None,
        pinned: false,
    };
}

/// A set as suggestions see it.
pub struct Plan<'a> {
    pub cells: Vec<Cell>,
    pub curve: Option<&'a Curve>,
    pub overlap: f64,
    pub length: Option<f64>,
}

pub fn mix_slot(facts: &[Fact], cell: Cell) -> set_mix::Slot {
    match cell.who {
        Who::Empty => set_mix::Slot::Empty,
        Who::Gone => set_mix::Slot::Missing,
        Who::Track(index) => set_mix::Slot::Track(facts[index].side),
    }
}

/// Whether a level is as planned.
pub fn fits(level: u8, target: f64) -> bool {
    (f64::from(level) - target).abs() <= ROOM + HAIR
}

impl Plan<'_> {
    fn durations(&self, facts: &[Fact]) -> Vec<Option<f64>> {
        self.cells
            .iter()
            .map(|cell| match cell.who {
                Who::Track(index) => facts[index].duration,
                _ => None,
            })
            .collect()
    }

    /// The tracks others can be compared with, each once, but for the one in slot `but`.
    pub fn anchors(&self, but: Option<usize>) -> HashSet<usize> {
        let track = |cell: &Cell| match cell.who {
            Who::Track(track) => Some(track),
            _ => None,
        };
        let mut tracks: HashSet<_> = self.cells.iter().filter_map(track).collect();
        if let Some(own) = but.and_then(|index| track(&self.cells[index])) {
            tracks.remove(&own);
        }
        tracks
    }

    /// The planned level in the middle of each slot, for slots as long as `durations` says.
    fn targets(&self, durations: &[Option<f64>]) -> Option<Vec<f64>> {
        let curve = self.curve?;
        let spans: Vec<_> = set_mix::spans(durations, self.overlap).collect();
        let total = set_mix::estimated_seconds(durations, self.overlap);
        let length = self.length.unwrap_or(total);
        Some(
            (0..spans.len())
                .map(|index| {
                    let middle = set_mix::middle(&spans, index, total, length);
                    set_curve::target_at(curve, middle) / 10.
                })
                .collect(),
        )
    }

    /// The plan at one slot. A filled slot is where the set shows it. For an empty one,
    /// every empty slot counts as long as the median track of the set: with no length for
    /// the ones still to fill, the first tracks would be planned for the end of the curve.
    pub fn target(&self, facts: &[Fact], index: usize) -> Option<f64> {
        self.curve?;
        let mut durations = self.durations(facts);
        if self.cells[index].who == Who::Empty {
            let mut known: Vec<_> = durations.iter().flatten().copied().collect();
            known.sort_by(f64::total_cmp);
            let median = known.get(known.len() / 2).copied();
            for (duration, cell) in durations.iter_mut().zip(&self.cells) {
                if cell.who == Who::Empty {
                    *duration = median;
                }
            }
        }
        Some(self.targets(&durations)?[index])
    }

    /// What a preview compares before and after.
    pub fn summary(&self, facts: &[Fact]) -> Value {
        let mut joins = Joins::default();
        for pair in self.cells.windows(2) {
            joins.add(set_mix::rating(
                mix_slot(facts, pair[0]),
                mix_slot(facts, pair[1]),
            ));
        }
        let durations = self.durations(facts);
        let (mut planned, mut fitting) = (0, 0);
        for (cell, target) in self
            .cells
            .iter()
            .zip(self.targets(&durations).unwrap_or_default())
        {
            if let Who::Track(index) = cell.who
                && let Some((level, _)) = facts[index].energy
            {
                planned += 1;
                fitting += usize::from(fits(level, target));
            }
        }
        let unknown = self
            .cells
            .iter()
            .zip(&durations)
            .filter(|(cell, duration)| cell.who != Who::Empty && duration.is_none())
            .count();
        let seconds = set_mix::estimated_seconds(&durations, self.overlap);
        json!({
            "smooth": joins.smooth, "workable": joins.workable, "weak": joins.weak,
            "unknown": joins.unknown, "fitting": fitting, "planned": planned,
            "estimatedSeconds": seconds.round() as u64, "unknownDurations": unknown,
        })
    }
}

/// Rules and filters, as bits: a track is told by every one it fails.
type Mask = u16;
const TEMPO: Mask = 1;
const KEY: Mask = 1 << 1;
const GENRES: Mask = 1 << 2;
const TAGS: Mask = 1 << 3;
const BPM_RANGE: Mask = 1 << 4;
const ENERGY_RANGE: Mask = 1 << 5;
const PLAYLIST: Mask = 1 << 6;
const ADDED: Mask = 1 << 7;
const REPEATS: Mask = 1 << 8;
const SPACING: Mask = 1 << 9;
const SESSIONS: Mask = 1 << 10;
const VIBES: Mask = 1 << 11;

/// The other side of a mix.
#[derive(Clone, Copy, PartialEq)]
enum Near {
    /// The end of the set or an empty slot: nothing to compare with.
    Nobody,
    Gone,
    Track(Side),
}

impl Near {
    fn side(self) -> Side {
        match self {
            Self::Track(side) => side,
            _ => Side::default(),
        }
    }
}

/// A slot to find a track for.
pub struct Place {
    index: usize,
    before: Near,
    after: Near,
    current: Option<usize>,
    /// For the artists nearby, how many slots are between them and this one.
    gaps: Vec<(usize, u32)>,
    pub target: Option<f64>,
}

#[derive(Clone, Copy, PartialEq)]
enum Check {
    Pass,
    Fail,
    /// The track does not say.
    Unknown,
}

/// A track that may go in a slot, and how well.
#[derive(Clone, Copy, Debug)]
struct Ranked {
    /// In thousandths, so that equal means equal.
    points: i64,
    worse_side: i64,
    /// The mean cosine to what is compared with, 0 for all where that plays no part.
    alike: f64,
    track: usize,
}

#[derive(Default)]
pub struct Unknown {
    /// Each track once. One without a BPM and a key counts in both below.
    pub tracks: usize,
    pub bpm: usize,
    pub key: usize,
    pub energy: usize,
    pub vibe: usize,
}

pub struct Found {
    /// Indexes into the facts, best first.
    pub tracks: Vec<usize>,
    pub loosen: Loosen,
    /// Tracks left out only for something unknown.
    pub unknown: Unknown,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Loosen {
    pub single: Vec<Value>,
    pub pair: Option<Value>,
}

impl Loosen {
    /// Why a slot stays empty.
    pub fn sentence(&self) -> String {
        let most = self
            .single
            .iter()
            .rev()
            .max_by_key(|step| step["adds"].as_u64());
        let label = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        match (most, &self.pair) {
            (Some(step), _) => format!(
                "No track fits here. “{}” would let in {}.",
                label(&step["label"]),
                step["adds"]
            ),
            (None, Some(pair)) => format!(
                "No track fits here. “{}” and “{}” together would let in {}.",
                label(&pair["labels"][0]),
                label(&pair["labels"][1]),
                pair["adds"]
            ),
            (None, None) => "No track fits here.".into(),
        }
    }
}

/// One way to make one rule or filter less strict.
struct Step {
    bit: Mask,
    rule: &'static str,
    label: String,
    change: Value,
    test: Test,
}

enum Test {
    Tempo(Option<f64>, bool),
    Key(KeyRule),
    Spacing(u32),
    Sessions(u32),
    Off,
}

/// Everything that stays the same while slots are looked at.
pub struct Search<'a> {
    pub facts: &'a [Fact],
    pub options: &'a Options,
    pub rules: Rules,
    /// How many sessions ago each track was last played, the latest being 0.
    pub sessions_ago: &'a [Option<u32>],
    /// Which tracks are in the source playlist.
    pub members: Option<&'a [bool]>,
    /// Empty while learning is off.
    pub past: &'a [Past],
    /// Per track: failed filters, those failed for want of a value, and preference points.
    base: Vec<(Mask, Mask, f64)>,
    genres: HashSet<String>,
    tags: Vec<String>,
    /// The preferred vibes, and what tracks should sound like. See `hear`.
    wishes: Vec<Wish<'a>>,
    anchor: Option<Anchor>,
}

impl<'a> Search<'a> {
    pub fn new(
        facts: &'a [Fact],
        options: &'a Options,
        rules: Rules,
        sessions_ago: &'a [Option<u32>],
        members: Option<&'a [bool]>,
        past: &'a [Past],
    ) -> Self {
        let mut search = Self {
            facts,
            options,
            rules,
            sessions_ago,
            members,
            past,
            base: Vec::new(),
            genres: options
                .prefer
                .genres
                .iter()
                .map(|name| fold(name))
                .collect(),
            tags: options.prefer.tags.iter().map(|name| fold(name)).collect(),
            wishes: Vec::new(),
            anchor: None,
        };
        let filters = &options.filters;
        let genres: HashSet<_> = filters.genres.iter().map(|name| fold(name)).collect();
        let tags: Vec<_> = filters.tags.iter().map(|name| fold(name)).collect();
        search.base = (0..facts.len())
            .map(|track| search.judge_alone(track, &genres, &tags))
            .collect();
        search
    }

    fn judge_alone(
        &self,
        track: usize,
        genres: &HashSet<String>,
        tags: &[String],
    ) -> (Mask, Mask, f64) {
        let fact = &self.facts[track];
        let filters = &self.options.filters;
        let (mut failed, mut unknown) = (0, 0);
        let mut check = |bit: Mask, check: Check| {
            if check != Check::Pass {
                failed |= bit;
            }
            if check == Check::Unknown {
                unknown |= bit;
            }
        };
        let pass = |passes: bool| if passes { Check::Pass } else { Check::Fail };
        let within = |range: Option<(Option<f64>, Option<f64>)>, value: Option<f64>| {
            let Some((min, max)) = range else {
                return Check::Pass;
            };
            value.map_or(Check::Unknown, |value| {
                pass(min.is_none_or(|min| value >= min) && max.is_none_or(|max| value <= max))
            })
        };
        check(
            GENRES,
            pass(genres.is_empty() || genres.contains(&fact.folded_genre)),
        );
        check(
            TAGS,
            pass(tags.iter().all(|tag| fact.folded_tags.contains(tag))),
        );
        check(BPM_RANGE, within(filters.bpm, fact.side.bpm));
        check(
            ENERGY_RANGE,
            within(filters.energy, fact.energy.map(|(level, _)| level.into())),
        );
        check(
            PLAYLIST,
            pass(self.members.is_none_or(|members| members[track])),
        );
        check(
            ADDED,
            pass(
                (filters.added_from.is_none() && filters.added_to.is_none())
                    || fact.added.is_some_and(|day| {
                        filters.added_from.is_none_or(|from| day >= from)
                            && filters.added_to.is_none_or(|to| day <= to)
                    }),
            ),
        );
        check(SESSIONS, pass(self.rested(track, self.rules.skip_sessions)));

        let prefer = &self.options.prefer;
        let mut points = 0.;
        if self.genres.contains(&fact.folded_genre) {
            points += 10.;
        }
        if !self.tags.is_empty() {
            let matched = self
                .tags
                .iter()
                .filter(|tag| fact.folded_tags.contains(tag));
            points += 10. * matched.count() as f64 / self.tags.len() as f64;
        }
        if prefer.rating {
            points += fact.rating.unwrap_or(0.).clamp(0., 5.);
        }
        if let Some(past) = self.past.get(track) {
            points += past.points();
        }
        (failed, unknown, points)
    }

    /// Whether a track was not played in the last `sessions`.
    fn rested(&self, track: usize, sessions: u32) -> bool {
        self.sessions_ago[track].is_none_or(|ago| ago >= sessions)
    }

    pub fn place(&self, plan: &Plan, index: usize) -> Place {
        let near = |index: Option<usize>| match index.and_then(|index| plan.cells.get(index)) {
            Some(cell) => match cell.who {
                Who::Empty => Near::Nobody,
                Who::Gone => Near::Gone,
                Who::Track(track) => Near::Track(self.facts[track].side),
            },
            None => Near::Nobody,
        };
        let reach = self.rules.artist_spacing as usize;
        let from = index.saturating_sub(reach);
        let to = (index + reach + 1).min(plan.cells.len());
        Place {
            index,
            before: near(index.checked_sub(1)),
            after: near(Some(index + 1)),
            current: match plan.cells[index].who {
                Who::Track(track) => Some(track),
                _ => None,
            },
            gaps: (from..to)
                .filter(|&other| other != index)
                .filter_map(|other| {
                    let gap = other.abs_diff(index) as u32 - 1;
                    Some((plan.cells[other].credit?, gap))
                })
                .collect(),
            target: plan.target(self.facts, index),
        }
    }

    fn tempo(&self, place: &Place, track: usize, limit: Option<f64>, half_double: bool) -> Check {
        let Some(limit) = limit else {
            return Check::Pass;
        };
        let own = self.facts[track].side.bpm;
        for (from, to) in [
            (place.before.side().bpm, own),
            (own, place.after.side().bpm),
        ] {
            match (from, to) {
                (Some(from), Some(to)) => {
                    let close = fold_tempo(from, to, half_double)
                        .is_some_and(|bpm| (bpm - from).abs() <= limit + HAIR);
                    if !close {
                        return Check::Fail;
                    }
                }
                _ if own.is_none() && (from.is_some() || to.is_some()) => return Check::Unknown,
                _ => {}
            }
        }
        Check::Pass
    }

    fn key(&self, place: &Place, track: usize, rule: KeyRule) -> Check {
        if rule == KeyRule::Off {
            return Check::Pass;
        }
        let own = self.facts[track].side.key;
        for other in [place.before.side().key, place.after.side().key] {
            match (other, own) {
                // Every relation accepted one way is accepted the other way.
                (Some(other), Some(own)) if !rule.accepts(key_relation(other, own)) => {
                    return Check::Fail;
                }
                (Some(_), None) => return Check::Unknown,
                _ => {}
            }
        }
        Check::Pass
    }

    fn spaced(&self, place: &Place, track: usize, spacing: u32) -> bool {
        let credit = self.facts[track].credit;
        credit.is_none()
            || !place
                .gaps
                .iter()
                .any(|&(other, gap)| Some(other) == credit && gap < spacing)
    }

    /// The rules a track fails in a slot, and those failed for want of a value.
    fn judge(&self, place: &Place, uses: &[u32], track: usize) -> (Mask, Mask) {
        let (mut failed, mut unknown, _) = self.base[track];
        for (bit, check) in [
            (
                TEMPO,
                self.tempo(place, track, self.options.bpm, self.options.half_double),
            ),
            (KEY, self.key(place, track, self.options.key)),
        ] {
            if check != Check::Pass {
                failed |= bit;
            }
            if check == Check::Unknown {
                unknown |= bit;
            }
        }
        if self.rules.no_repeats && uses[track] > 0 {
            failed |= REPEATS;
        }
        if !self.spaced(place, track, self.rules.artist_spacing) {
            failed |= SPACING;
        }
        (failed, unknown)
    }

    fn rank(&self, place: &Place, track: usize) -> Ranked {
        let fact = &self.facts[track];
        let side = |from: Side, to: Side| {
            let tempo = self
                .options
                .bpm
                .and(from.bpm.zip(to.bpm))
                .map(|(from, to)| {
                    let bpm = fold_tempo(from, to, self.options.half_double).unwrap_or(to);
                    (1. - (bpm - from).abs() / 6.).max(0.)
                });
            let key = (self.options.key != KeyRule::Off)
                .then_some(from.key.zip(to.key))
                .flatten()
                .map(|(from, to)| match key_relation(from, to) {
                    KeyRelation::Same => 1.,
                    KeyRelation::Relative => 0.9,
                    KeyRelation::Up | KeyRelation::Down => 0.8,
                    KeyRelation::Other => 0.,
                });
            match (tempo, key) {
                (Some(tempo), Some(key)) => Some((tempo + key) / 2.),
                (one, other) => one.or(other),
            }
        };
        let sides = (
            side(place.before.side(), fact.side),
            side(fact.side, place.after.side()),
        );
        let (worse, mix) = match sides {
            (Some(one), Some(other)) => {
                let worse = one.min(other);
                (worse, (worse + (one + other) / 2.) / 2.)
            }
            (one, other) => {
                let only = one.or(other).unwrap_or(0.);
                (only, only)
            }
        };
        let mut points = 50. * mix + self.base[track].2;
        if self.options.prefer.energy
            && let (Some(target), Some((level, _))) = (place.target, fact.energy)
        {
            points += 25. * (1. - (f64::from(level) - target).abs() / 5.).max(0.);
        }
        Ranked {
            points: (points * 1000.).round() as i64,
            worse_side: (worse * 1000.).round() as i64,
            alike: self.alike(track),
            track,
        }
    }

    /// Whether nothing asked for tells tracks apart here, so that ratings have to.
    fn undecided(&self, place: &Place) -> bool {
        let known = |has: fn(Side) -> bool| has(place.before.side()) || has(place.after.side());
        let prefer = &self.options.prefer;
        !(self.options.bpm.is_some() && known(|side| side.bpm.is_some())
            || self.options.key != KeyRule::Off && known(|side| side.key.is_some())
            || prefer.energy && place.target.is_some()
            || prefer.rating
            || !prefer.genres.is_empty()
            || !prefer.tags.is_empty()
            || !prefer.vibes.is_empty()
            || self.anchor.is_some())
    }

    fn order(&self, undecided: bool, a: &Ranked, b: &Ranked) -> Ordering {
        let (one, other) = (&self.facts[a.track], &self.facts[b.track]);
        (b.points, b.worse_side)
            .cmp(&(a.points, a.worse_side))
            .then_with(|| b.alike.total_cmp(&a.alike))
            .then_with(|| match undecided {
                true => other
                    .rating
                    .unwrap_or(0.)
                    .total_cmp(&one.rating.unwrap_or(0.)),
                false => Ordering::Equal,
            })
            .then_with(|| one.folded_title.cmp(&other.folded_title))
            .then_with(|| one.id.cmp(&other.id))
    }

    fn candidates(&self, place: &Place) -> impl Iterator<Item = usize> {
        let current = place.current;
        (0..self.facts.len())
            .filter(move |&track| self.facts[track].available && current != Some(track))
    }

    /// Every track for a slot in order, what was left out for not being known, and what to
    /// loosen. `uses` counts the slots each track is in.
    pub fn find(&self, place: &Place, uses: &[u32]) -> Found {
        let mut ranked = Vec::new();
        let mut rejected = Vec::new();
        let mut unknown = Unknown::default();
        for track in self.candidates(place) {
            match self.judge(place, uses, track) {
                (0, _) => ranked.push(self.rank(place, track)),
                (failed, missing) => {
                    if failed == missing {
                        unknown.tracks += 1;
                        unknown.bpm += usize::from(missing & (TEMPO | BPM_RANGE) != 0);
                        unknown.key += usize::from(missing & KEY != 0);
                        unknown.energy += usize::from(missing & ENERGY_RANGE != 0);
                        unknown.vibe += usize::from(missing & VIBES != 0);
                    }
                    if failed.count_ones() <= 2 {
                        rejected.push((track, failed));
                    }
                }
            }
        }
        let undecided = self.undecided(place);
        ranked.sort_unstable_by(|a, b| self.order(undecided, a, b));
        Found {
            tracks: ranked.into_iter().map(|ranked| ranked.track).collect(),
            loosen: self.loosen(place, &rejected),
            unknown,
        }
    }

    /// The first of `find`, without the rest.
    fn best(&self, place: &Place, uses: &[u32]) -> Option<usize> {
        let undecided = self.undecided(place);
        self.candidates(place)
            .filter(|&track| self.base[track].0 == 0 && self.judge(place, uses, track).0 == 0)
            .map(|track| self.rank(place, track))
            .min_by(|a, b| self.order(undecided, a, b))
            .map(|ranked| ranked.track)
    }

    /// Each next looser step of what is in use, the smallest step first.
    fn steps(&self) -> Vec<Step> {
        let options = self.options;
        let filters = &options.filters;
        let mut steps = Vec::new();
        let mut add = |bit, rule, label: &str, change: Value, test| {
            let scope = if bit & (REPEATS | SPACING | SESSIONS) == 0 {
                "options"
            } else {
                "rules"
            };
            steps.push(Step {
                bit,
                rule,
                label: label.into(),
                change: json!({ scope: change }),
                test,
            });
        };
        if let Some(limit) = options.bpm {
            let (half, bpm) = (options.half_double, "bpm");
            if limit < 3. {
                let test = Test::Tempo(Some(3.), half);
                add(TEMPO, bpm, "BPM within 3", json!({"bpm": 3}), test);
            }
            if !half {
                let (change, test) = (json!({"halfDouble": true}), Test::Tempo(Some(limit), true));
                add(TEMPO, bpm, "Half and double time", change, test);
            }
            add(TEMPO, bpm, "Any BPM", json!({"bpm": "any"}), Test::Off);
        }
        if options.key == KeyRule::Strict {
            let test = Test::Key(KeyRule::Loose);
            add(KEY, "key", "Loose key match", json!({"key": "loose"}), test);
        }
        if options.key != KeyRule::Off {
            add(KEY, "key", "Any key", json!({"key": "off"}), Test::Off);
        }
        for (used, bit, rule, label, cleared) in [
            (
                !filters.genres.is_empty(),
                GENRES,
                "genres",
                "Any genre",
                json!({"genres": []}),
            ),
            (
                !filters.tags.is_empty(),
                TAGS,
                "tags",
                "Any tags",
                json!({"tags": []}),
            ),
            (
                filters.bpm.is_some(),
                BPM_RANGE,
                "bpmRange",
                "Any BPM range",
                json!({"bpm": null}),
            ),
            (
                filters.energy.is_some(),
                ENERGY_RANGE,
                "energyRange",
                "Any energy",
                json!({"energy": null}),
            ),
            (
                filters.playlist.is_some(),
                PLAYLIST,
                "playlist",
                "Whole library",
                json!({"playlistId": null}),
            ),
            (
                filters.added_from.is_some() || filters.added_to.is_some(),
                ADDED,
                "added",
                "Any date added",
                json!({"addedFrom": null, "addedTo": null}),
            ),
            (
                !filters.vibes.is_empty(),
                VIBES,
                "vibes",
                "Any vibe",
                json!({"vibes": []}),
            ),
        ] {
            if used {
                add(bit, rule, label, json!({"filters": cleared}), Test::Off);
            }
        }
        if self.rules.no_repeats {
            let change = json!({"noRepeats": false});
            add(REPEATS, "noRepeats", "Allow repeats", change, Test::Off);
        }
        let spacing = self.rules.artist_spacing;
        if spacing > 1 {
            let less = spacing - 1;
            let label = match less {
                1 => "1 slot between artists".into(),
                _ => format!("{less} slots between artists"),
            };
            let change = json!({"artistSpacing": less});
            add(
                SPACING,
                "artistSpacing",
                &label,
                change,
                Test::Spacing(less),
            );
        }
        if spacing > 0 {
            let (label, change) = ("No artist spacing", json!({"artistSpacing": 0}));
            add(SPACING, "artistSpacing", label, change, Test::Off);
        }
        let sessions = self.rules.skip_sessions;
        if sessions > 1 {
            let less = sessions - 1;
            let label = match less {
                1 => "Skip only the last session".into(),
                _ => format!("Skip only the last {less} sessions"),
            };
            let change = json!({"skipSessions": less});
            add(
                SESSIONS,
                "skipSessions",
                &label,
                change,
                Test::Sessions(less),
            );
        }
        if sessions > 0 {
            let (label, change) = ("Include recent sessions", json!({"skipSessions": 0}));
            add(SESSIONS, "skipSessions", label, change, Test::Off);
        }
        steps
    }

    /// Whether a track that failed the rule of a step passes with it.
    fn passes(&self, step: &Step, place: &Place, track: usize) -> bool {
        match step.test {
            Test::Off => true,
            Test::Tempo(limit, half) => self.tempo(place, track, limit, half) == Check::Pass,
            Test::Key(rule) => self.key(place, track, rule) == Check::Pass,
            Test::Spacing(spacing) => self.spaced(place, track, spacing),
            Test::Sessions(sessions) => self.rested(track, sessions),
        }
    }

    /// `rejected` holds the tracks that fail one or two rules. A step changes one rule, so
    /// alone it only lets in tracks that fail nothing else.
    fn loosen(&self, place: &Place, rejected: &[(usize, Mask)]) -> Loosen {
        let steps = self.steps();
        let count = |mask: Mask, steps: &[&Step]| {
            rejected
                .iter()
                .filter(|&&(track, failed)| {
                    failed == mask && steps.iter().all(|step| self.passes(step, place, track))
                })
                .count()
        };
        let single: Vec<_> = steps
            .iter()
            .filter_map(|step| {
                let adds = count(step.bit, &[step]);
                (adds > 0).then(|| {
                    json!({"rule": step.rule, "label": step.label, "adds": adds, "change": step.change})
                })
            })
            .collect();
        if !single.is_empty() {
            return Loosen { single, pair: None };
        }
        let mut best: Option<(usize, &Step, &Step)> = None;
        for (index, one) in steps.iter().enumerate() {
            for other in steps[index + 1..].iter().filter(|step| step.bit != one.bit) {
                let adds = count(one.bit | other.bit, &[one, other]);
                if adds > best.map_or(0, |(most, _, _)| most) {
                    best = Some((adds, one, other));
                }
            }
        }
        let pair = best.map(|(adds, one, other)| {
            json!({
                "labels": [one.label, other.label], "adds": adds,
                "changes": [one.change, other.change],
            })
        });
        Loosen { single, pair }
    }

    /// Says which neighbours cannot be compared, by the numbers their slots have.
    pub fn notes(&self, place: &Place) -> Vec<String> {
        let mut notes = Vec::new();
        for (near, slot) in [(place.before, place.index), (place.after, place.index + 2)] {
            let (bpm, key) = (self.options.bpm.is_some(), self.options.key != KeyRule::Off);
            let missing = match near {
                Near::Nobody => continue,
                Near::Gone if bpm || key => "is not in your library, so it is not compared",
                Near::Gone => continue,
                Near::Track(side) => match (bpm && side.bpm.is_none(), key && side.key.is_none()) {
                    (true, true) => "has no BPM and no key, so neither is compared",
                    (true, false) => "has no BPM, so it is not compared",
                    (false, true) => "has no key, so it is not compared",
                    (false, false) => continue,
                },
            };
            notes.push(format!("Slot {slot} {missing}."));
        }
        notes
    }

    pub fn is_lonely(&self, place: &Place) -> bool {
        (self.options.bpm.is_some() || self.options.key != KeyRule::Off)
            && place.before == Near::Nobody
            && place.after == Near::Nobody
    }

    /// A track as the answer to `place`, with the reasons in words.
    pub fn row(&self, plan: &Plan, place: &Place, track: usize) -> Value {
        let fact = &self.facts[track];
        let own = set_mix::Slot::Track(fact.side);
        let mix = |near: Near, incoming: bool| match near {
            Near::Track(side) if incoming => {
                Some(set_mix::transition(set_mix::Slot::Track(side), own))
            }
            Near::Track(side) => Some(set_mix::transition(own, set_mix::Slot::Track(side))),
            _ => None,
        };
        let (into, out) = (mix(place.before, true), mix(place.after, false));
        let mut reasons = Vec::new();
        let words: Vec<_> = [("In", &into), ("Out", &out)]
            .into_iter()
            .filter_map(|(side, mix)| Some(format!("{side} {}", mix.as_ref()?.reason)))
            .collect();
        if !words.is_empty() {
            reasons.push(json!({
                "kind": "mix", "text": words.join(" · "),
                "in": into.as_ref().map(set_mix::Transition::show),
                "out": out.as_ref().map(set_mix::Transition::show),
            }));
        }
        let prefer = &self.options.prefer;
        if let (Some(target), Some((level, source))) = (place.target, fact.energy) {
            let estimated = source == "estimate";
            let mark = if estimated { "~" } else { "" };
            reasons.push(json!({
                "kind": "energy",
                "text": format!("energy {mark}{level}, plan {}", tenth(target)),
                "level": level, "estimated": estimated, "target": tenth(target),
                "fits": fits(level, target),
            }));
        }
        if self.genres.contains(&fact.folded_genre) {
            reasons.push(json!({"kind": "genre", "text": fact.genre.trim()}));
        }
        let matched: Vec<_> = fact
            .tags
            .iter()
            .zip(&fact.folded_tags)
            .filter(|(_, folded)| self.tags.contains(folded))
            .map(|(tag, _)| tag.as_str())
            .collect();
        if !matched.is_empty() {
            reasons.push(json!({
                "kind": "tags", "text": matched.join(", "), "matched": matched,
                "wanted": self.tags.len(),
            }));
        }
        reasons.extend(self.vibe_reasons(track));
        if let Some(rating) = fact.rating.filter(|&rating| rating > 0.)
            && (prefer.rating || self.undecided(place))
        {
            let stars = if tenth(rating) == 1 { "star" } else { "stars" };
            let text = format!("{} {stars}", tenth(rating));
            reasons.push(json!({"kind": "rating", "text": text, "rating": rating}));
        }
        reasons.extend(self.past.get(track).and_then(|past| past.reason()));

        let mut warnings = Vec::new();
        for (mix, kind, text) in [
            (&into, "weakIn", "Weak mix in"),
            (&out, "weakOut", "Weak mix out"),
        ] {
            if mix.as_ref().is_some_and(|mix| mix.rating == "weak") {
                warnings.push(json!({"kind": kind, "text": text}));
            }
        }
        let twin = plan
            .cells
            .iter()
            .enumerate()
            .position(|(index, cell)| index != place.index && cell.who == Who::Track(track));
        if let Some(twin) = twin {
            let text = format!("Already in slot {}", twin + 1);
            warnings.push(json!({"kind": "repeat", "text": text}));
        }
        if prefer.energy && place.target.is_some() && fact.energy.is_none() {
            let text = "No energy level to compare with the plan";
            warnings.push(json!({"kind": "noEnergy", "text": text}));
        }
        let mut row = json!({
            "trackId": fact.id, "title": fact.title, "artist": fact.artist,
            "bpm": fact.side.bpm, "key": Some(&fact.key).filter(|key| !key.is_empty()),
            "energyLevel": fact.energy.map(|(level, _)| level),
            "energySource": fact.energy.map(|(_, source)| source),
            "rating": fact.rating, "genre": fact.genre, "duration": fact.duration,
            "reasons": reasons, "warnings": warnings,
        });
        self.show_similar(track, &mut row);
        row
    }

    /// The slots each track is in.
    pub fn uses(&self, plan: &Plan) -> Vec<u32> {
        let mut uses = vec![0; self.facts.len()];
        for cell in &plan.cells {
            if let Who::Track(track) = cell.who {
                uses[track] += 1;
            }
        }
        uses
    }

    /// Puts the best track in each of `slots`, in that order. Every choice sees the ones
    /// before it. What to loosen comes back for a slot that nothing fits.
    pub fn fill(&self, plan: &mut Plan, slots: &[usize]) -> Vec<Option<usize>> {
        let mut uses = self.uses(plan);
        slots
            .iter()
            .map(|&index| {
                let place = self.place(plan, index);
                let track = self.best(&place, &uses)?;
                plan.cells[index] = Cell {
                    who: Who::Track(track),
                    credit: self.facts[track].credit,
                    pinned: false,
                };
                uses[track] += 1;
                Some(track)
            })
            .collect()
    }
}

/// One decimal is as much as the words show.
pub fn tenth(value: f64) -> Value {
    let value = (value * 10.).round() / 10.;
    if value.fract() == 0. {
        json!(value as i64)
    } else {
        json!(value)
    }
}

#[cfg(test)]
mod tests;
