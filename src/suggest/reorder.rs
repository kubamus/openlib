//! Finds an order of a set with fewer weak transitions. A bounded local search: it does not
//! promise the best order, but it always gives the same one and never a worse one.

use super::{Fact, Plan, Who, mix_slot};
use crate::set_mix;

/// Transitions by rating.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Joins {
    pub smooth: usize,
    pub workable: usize,
    pub weak: usize,
    pub unknown: usize,
}

impl Joins {
    pub fn add(&mut self, rating: &str) {
        *match rating {
            "smooth" => &mut self.smooth,
            "workable" => &mut self.workable,
            "weak" => &mut self.weak,
            _ => &mut self.unknown,
        } += 1;
    }
}

const SMOOTH: u8 = 0;
const WORKABLE: u8 = 1;
const WEAK: u8 = 2;
const UNKNOWN: u8 = 3;

/// Slots looked at before the search ends, about half a second at most.
const BUDGET: usize = 60_000_000;
/// How far a block moves, or a stretch turns around, in slots that can change.
const WINDOW: usize = 24;
/// Fresh starts from a disturbed best order that bring nothing before the search ends.
const KICKS: usize = 300;
/// Sets up to this size are searched in full after each disturbance.
const SMALL: usize = 64;

/// What an order adds up to, or a part of it.
#[derive(Clone, Copy, Default, PartialEq)]
struct Sums {
    unknown: i64,
    /// Pairs by one artist that are too close, and by how many slots together.
    clashes: i64,
    crowding: i64,
    weak: i64,
    workable: i64,
    /// Distance from the plan, in thousandths of a level.
    off: i64,
    moved: i64,
}

impl Sums {
    fn plus(self, other: Self, sign: i64) -> Self {
        Self {
            unknown: self.unknown + sign * other.unknown,
            clashes: self.clashes + sign * other.clashes,
            crowding: self.crowding + sign * other.crowding,
            weak: self.weak + sign * other.weak,
            workable: self.workable + sign * other.workable,
            off: self.off + sign * other.off,
            moved: self.moved + sign * other.moved,
        }
    }

    /// Smaller is better, the first difference deciding: nothing made worse that must not
    /// be, fewer weak transitions, not further from the plan, fewer workable ones, less moved.
    fn key(self, start: Self) -> [i64; 5] {
        let more = |now: i64, then: i64| (now - then).max(0);
        [
            more(self.unknown, start.unknown)
                + more(self.clashes, start.clashes)
                + more(self.crowding, start.crowding),
            self.weak,
            more(self.off, start.off),
            self.workable,
            self.moved,
        ]
    }
}

struct Search<'a> {
    facts: &'a [Fact],
    plan: Plan<'a>,
    spacing: usize,
    /// Ratings from one slot of the original order to another.
    ratings: Vec<u8>,
    levels: Vec<Option<f64>>,
    credits: Vec<Option<usize>>,
    /// Positions whose tracks may change places.
    free: Vec<usize>,
    /// For each position, the original slot that is in it now.
    order: Vec<usize>,
    /// The plan in the middle of each position, for the order last measured in full.
    targets: Option<Vec<f64>>,
    start: Sums,
    sums: Sums,
    left: usize,
}

/// The new order as indexes of the current one, or None if no order with fewer weak
/// transitions was found. Pinned, empty and missing slots stay where they are.
pub fn reorder(facts: &[Fact], plan: &Plan, spacing: u32) -> Option<Vec<usize>> {
    let mut search = Search::new(facts, plan, spacing);
    search.run(BUDGET);
    (search.sums.weak < search.start.weak).then_some(search.order)
}

/// Slots that can change places.
pub fn movable(plan: &Plan) -> usize {
    free(plan).count()
}

fn free(plan: &Plan) -> impl Iterator<Item = usize> {
    plan.cells
        .iter()
        .enumerate()
        .filter(|(_, cell)| matches!(cell.who, Who::Track(_)) && !cell.pinned)
        .map(|(index, _)| index)
}

impl<'a> Search<'a> {
    fn new(facts: &'a [Fact], plan: &Plan<'a>, spacing: u32) -> Self {
        let slots: Vec<_> = plan
            .cells
            .iter()
            .map(|&cell| mix_slot(facts, cell))
            .collect();
        let rate = |from, to| match set_mix::rating(from, to) {
            "smooth" => SMOOTH,
            "workable" => WORKABLE,
            "weak" => WEAK,
            _ => UNKNOWN,
        };
        let mut search = Self {
            facts,
            spacing: spacing as usize,
            ratings: slots
                .iter()
                .flat_map(|&from| slots.iter().map(move |&to| rate(from, to)))
                .collect(),
            levels: plan
                .cells
                .iter()
                .map(|cell| match cell.who {
                    Who::Track(track) => facts[track].energy.map(|(level, _)| level.into()),
                    _ => None,
                })
                .collect(),
            credits: plan.cells.iter().map(|cell| cell.credit).collect(),
            free: free(plan).collect(),
            order: (0..slots.len()).collect(),
            targets: None,
            start: Sums::default(),
            sums: Sums::default(),
            left: 0,
            plan: Plan {
                cells: plan.cells.clone(),
                curve: plan.curve,
                overlap: plan.overlap,
                length: plan.length,
            },
        };
        search.measure();
        search.start = search.sums;
        search
    }

    fn rating(&self, position: usize) -> u8 {
        self.ratings[self.order[position] * self.order.len() + self.order[position + 1]]
    }

    /// The part of the sums that depends on who is in `first..=last`.
    fn part(&self, first: usize, last: usize) -> Sums {
        let count = self.order.len();
        let mut sums = Sums::default();
        for position in first.saturating_sub(1)..(last + 1).min(count - 1) {
            match self.rating(position) {
                WORKABLE => sums.workable += 1,
                WEAK => sums.weak += 1,
                UNKNOWN => sums.unknown += 1,
                _ => {}
            }
        }
        for position in first..=last {
            let slot = self.order[position];
            sums.moved += i64::from(slot != position);
            if let (Some(targets), Some(level)) = (&self.targets, self.levels[slot]) {
                sums.off += ((level - targets[position]).abs() * 1000.).round() as i64;
            }
            if self.spacing == 0 {
                continue;
            }
            let Some(credit) = self.credits[slot] else {
                continue;
            };
            // Pairs inside the range count once, from their first slot.
            let back = position.saturating_sub(self.spacing)..first;
            let ahead = position + 1..(position + self.spacing + 1).min(count);
            for other in back.chain(ahead) {
                if self.credits[self.order[other]] == Some(credit) {
                    sums.clashes += 1;
                    sums.crowding += (self.spacing + 1 - position.abs_diff(other)) as i64;
                }
            }
        }
        sums
    }

    /// Measures the order in full. Moving tracks of different lengths moves the plan under
    /// all of them, which trials leave out.
    fn measure(&mut self) {
        if self.plan.curve.is_some() {
            let cells = self.plan.cells.clone();
            self.plan.cells = self.order.iter().map(|&slot| cells[slot]).collect();
            self.targets = self.plan.targets(&self.plan.durations(self.facts));
            self.plan.cells = cells;
        }
        self.sums = match self.order.len() {
            0 => Sums::default(),
            count => self.part(0, count - 1),
        };
    }

    fn key(&self) -> [i64; 5] {
        self.sums.key(self.start)
    }

    /// Changes the order inside `ranges`, which do not affect each other, and keeps it if
    /// that is better.
    fn attempt(
        &mut self,
        ranges: &[(usize, usize)],
        change: impl Fn(&mut Self),
        undo: impl Fn(&mut Self),
    ) -> bool {
        let sum = |search: &Self| {
            ranges.iter().fold(Sums::default(), |sums, &(first, last)| {
                sums.plus(search.part(first, last), 1)
            })
        };
        let cost: usize = ranges.iter().map(|(first, last)| last - first + 3).sum();
        self.left = self.left.saturating_sub(2 * cost + self.spacing);
        let before = sum(self);
        change(self);
        let sums = self.sums.plus(before, -1).plus(sum(self), 1);
        if sums.key(self.start) >= self.key() {
            undo(self);
            return false;
        }
        if self.targets.is_none() {
            self.sums = sums;
            return true;
        }
        let (old, targets) = (self.sums, self.targets.clone());
        self.left = self.left.saturating_sub(4 * self.order.len());
        self.measure();
        if self.key() >= old.key(self.start) {
            undo(self);
            (self.sums, self.targets) = (old, targets);
            return false;
        }
        true
    }

    fn swap(&mut self, a: usize, b: usize) -> bool {
        let (one, other) = (self.free[a.min(b)], self.free[a.max(b)]);
        let swap = |search: &mut Self| search.order.swap(one, other);
        if other - one <= self.spacing + 1 {
            self.attempt(&[(one, other)], swap, swap)
        } else {
            self.attempt(&[(one, one), (other, other)], swap, swap)
        }
    }

    /// Rewrites what is in the free positions `a..=b`.
    fn rewrite(&mut self, a: usize, b: usize, change: impl Fn(&mut [usize])) {
        let mut slots: Vec<_> = self.free[a..=b].iter().map(|&at| self.order[at]).collect();
        change(&mut slots);
        for (&at, slot) in self.free[a..=b].iter().zip(slots) {
            self.order[at] = slot;
        }
    }

    /// Moves up to three tracks from one end of `a..=b` to the other, or turns it around.
    fn shift(&mut self, a: usize, b: usize) -> bool {
        let range = [(self.free[a], self.free[b])];
        for block in 1..=3.min(b - a) {
            let left = |search: &mut Self| search.rewrite(a, b, |slots| slots.rotate_left(block));
            let right = |search: &mut Self| search.rewrite(a, b, |slots| slots.rotate_right(block));
            if self.attempt(&range, left, right) || self.attempt(&range, right, left) {
                return true;
            }
        }
        let turn = |search: &mut Self| search.rewrite(a, b, |slots| slots.reverse());
        self.attempt(&range, turn, turn)
    }

    fn beside_weak(&self, position: usize) -> bool {
        position > 0 && self.rating(position - 1) == WEAK
            || position + 1 < self.order.len() && self.rating(position) == WEAK
    }

    /// Takes every improvement until there is none, or only those for tracks beside a weak
    /// transition.
    fn descend(&mut self, weak_only: bool) {
        let count = self.free.len();
        let mut improved = true;
        while improved && self.left > 0 {
            improved = false;
            for a in 0..count {
                if weak_only && !self.beside_weak(self.free[a]) {
                    continue;
                }
                for b in 0..count {
                    if self.left == 0 {
                        return;
                    }
                    // Every pair once, from either side when only some tracks have a turn.
                    if a == b || !weak_only && b < a {
                        continue;
                    }
                    improved |= self.swap(a, b);
                    if a.abs_diff(b) <= WINDOW {
                        improved |= self.shift(a.min(b), a.max(b));
                    }
                }
            }
        }
    }

    fn run(&mut self, budget: usize) {
        let count = self.free.len();
        if count < 2 || self.start.weak == 0 {
            return;
        }
        self.left = budget;
        self.descend(true);
        self.descend(false);
        // A fixed seed: the same set always gets the same answer.
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut draw = move |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below as u64) as usize
        };
        let mut idle = 0;
        while idle < KICKS && self.left > 0 {
            let best = (self.order.clone(), self.sums, self.targets.clone());
            for _ in 0..2 + draw(3) {
                let (a, b) = (draw(count), draw(count));
                self.order.swap(self.free[a], self.free[b]);
            }
            self.left = self.left.saturating_sub(4 * self.order.len());
            self.measure();
            self.descend(count > SMALL);
            if self.key() < best.1.key(self.start) {
                idle = 0;
            } else {
                (self.order, self.sums, self.targets) = best;
                idle += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Random, random_facts, random_plan};
    use super::*;
    use rayon::prelude::*;

    /// The best key of any order, by trying them all.
    fn brute(search: &mut Search, at: usize, best: &mut [i64; 5]) {
        if at == search.free.len() {
            search.measure();
            *best = search.key().min(*best);
            return;
        }
        for other in at..search.free.len() {
            let (one, other) = (search.free[at], search.free[other]);
            search.order.swap(one, other);
            brute(search, at + 1, best);
            search.order.swap(one, other);
        }
    }

    /// How many of `count` random sets get as few weak transitions as possible, and how many
    /// the best order in every respect.
    fn compare(count: u64, slots: usize) -> (usize, usize, usize) {
        let results: Vec<_> = (0..count)
            .into_par_iter()
            .map(|seed| {
                let mut random = Random::new(seed);
                let facts = random_facts(&mut random, 12);
                let curve = crate::set_curve::template(crate::set_curve::Shape::SlowBuild, 20, 90);
                let curve = curve.unwrap();
                let size = 3 + random.below(slots - 2);
                let mut plan = random_plan(&mut random, &facts, size);
                plan.curve = random.chance(60).then_some(&curve);
                let spacing = random.below(3) as u32;
                let mut search = Search::new(&facts, &plan, spacing);
                let mut best = search.key();
                brute(&mut search, 0, &mut best);

                let start = search.start;
                let found = reorder(&facts, &plan, spacing);
                assert_eq!(found, reorder(&facts, &plan, spacing), "always the same");
                let Some(order) = found else {
                    return (best[1] == start.weak, best[1] == start.weak, false);
                };
                for (index, cell) in plan.cells.iter().enumerate() {
                    if cell.pinned || !matches!(cell.who, Who::Track(_)) {
                        assert_eq!(order[index], index, "{seed}");
                    }
                }
                let mut sorted = order.clone();
                sorted.sort_unstable();
                assert!(sorted.into_iter().eq(0..size), "{seed}");
                search.order = order;
                search.measure();
                let key = search.key();
                assert!(key[0] == 0 && key[1] < start.weak, "{seed}: {key:?}");
                assert!(best <= key, "{seed}");
                (key[1] == best[1], key == best, true)
            })
            .collect();
        let count = |of: fn(&(bool, bool, bool)) -> bool| results.iter().filter(|r| of(r)).count();
        (count(|r| r.0), count(|r| r.1), count(|r| r.2))
    }

    #[test]
    fn finds_nearly_every_best_order_of_small_sets() {
        let (weak, _, improved) = compare(60, 6);
        assert!(weak >= 58 && improved >= 15, "{weak} {improved}");
    }

    /// `cargo test --release --lib best_orders -- --ignored --nocapture`
    #[test]
    #[ignore = "tries every order of many sets"]
    fn counts_best_orders() {
        let (weak, all, improved) = compare(1000, 8);
        println!("of 1000 sets: fewest weak {weak}, best in all {all}, improved {improved}");
        assert!(weak >= 980);
    }
}
