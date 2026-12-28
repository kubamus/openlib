//! Loads and processes pairs on a worker, one at a time, and keeps the finished ones.

use std::{
    cell::RefCell,
    fs,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::SystemTime,
};

use anyhow::{Context, Result, anyhow, ensure};
use openlib::{
    Region, read_region,
    transition::{Plan, PlanTrack},
};

use super::{
    Event, Request,
    mixer::{Deck, Prepared, RATE},
    stretch::stretch,
};

const MAX_REGION: f64 = 200.0;
/// Synced loops this close to the same length, or half or twice it, are meant to be equal.
const SAME_LOOP: f64 = 0.005 * RATE;

/// A decoded region and what it was decoded from.
struct Loaded {
    path: PathBuf,
    version: Option<(SystemTime, u64)>,
    /// The seconds that were asked for. The track may have ended before.
    asked: (f64, f64),
    region: Arc<Region>,
}

impl Loaded {
    fn read(path: &Path, side: &PlanTrack, wanted: &(dyn Fn() -> bool + Sync)) -> Result<Self> {
        Ok(Self {
            path: path.to_owned(),
            version: version(path),
            asked: (side.start, side.end),
            region: Arc::new(read_region(path, side.start, side.end, wanted)?),
        })
    }

    fn covers(&self, path: &Path, side: &PlanTrack) -> bool {
        self.path == path
            && self.asked.0 <= side.start
            && self.asked.1 >= side.end
            && self.version == version(path)
    }
}

fn version(path: &Path) -> Option<(SystemTime, u64)> {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

/// The incoming track at one speed and key.
struct Stretched {
    from: Arc<Region>,
    rate: f64,
    semitones: i32,
    region: Option<Arc<Region>>,
}

pub(super) struct Pair {
    sides: [Arc<Loaded>; 2],
    stretched: Arc<Stretched>,
    pub(super) prepared: Arc<Prepared>,
}

/// Loads what no pair in `known` has already.
pub(super) fn build(
    request: &Request,
    known: &[Arc<Pair>],
    wanted: &(dyn Fn() -> bool + Sync),
) -> Result<Pair> {
    let plan = &request.plan;
    check(plan)?;
    let load = |path: &Path, side: &PlanTrack| {
        let held = known
            .iter()
            .flat_map(|pair| &pair.sides)
            .find(|loaded| loaded.covers(path, side));
        match held {
            Some(loaded) => Ok(Arc::clone(loaded)),
            None => Loaded::read(path, side, wanted).map(Arc::new),
        }
    };
    let (from, to) = thread::scope(|scope| {
        let from = scope.spawn(|| load(&request.from, &plan.from));
        let to = load(&request.to, &plan.to);
        let from = from
            .join()
            .unwrap_or_else(|_| Err(anyhow!("The decoder stopped unexpectedly.")));
        (from, to)
    });
    let from = from.context("Could not load the outgoing track.")?;
    let to = to.context("Could not load the incoming track.")?;

    let held = known.iter().map(|pair| &pair.stretched).find(|held| {
        Arc::ptr_eq(&held.from, &to.region)
            && held.rate == plan.rate
            && held.semitones == plan.semitones
    });
    let stretched = match held {
        Some(stretched) => Arc::clone(stretched),
        None => Arc::new(Stretched {
            from: Arc::clone(&to.region),
            rate: plan.rate,
            semitones: plan.semitones,
            region: stretch(&to.region, plan.rate, plan.semitones, wanted)
                .context("Could not change the tempo or key.")?
                .map(Arc::new),
        }),
    };
    let prepared = Arc::new(arrange(plan, &from.region, &stretched)?);
    Ok(Pair {
        sides: [from, to],
        stretched,
        prepared,
    })
}

fn check(plan: &Plan) -> Result<()> {
    let side = |side: &PlanTrack| {
        side.start.is_finite()
            && side.end > side.start
            && side.end - side.start <= MAX_REGION
            && (side.start..side.end).contains(&side.anchor)
            && side.loop_ends.len() <= 16
            && side.loop_ends.iter().all(|end| end.is_finite())
            && side
                .loop_ends
                .first()
                .is_none_or(|end| end - side.anchor > 0.1)
            && side.loop_ends.is_sorted()
    };
    let span = |seconds: f64| (0.0..=MAX_REGION).contains(&seconds);
    ensure!(
        side(&plan.from)
            && side(&plan.to)
            && span(plan.lead)
            && span(plan.overlap)
            && span(plan.tail)
            && plan.overlap > 0.0
            && (0.5..=2.0).contains(&plan.rate)
            && (-12..=12).contains(&plan.semitones),
        "This transition cannot be played."
    );
    Ok(())
}

fn frames(seconds: f64) -> i64 {
    (seconds * RATE).round() as i64
}

/// Turns the plan's seconds into frames of the finished audio.
fn arrange(plan: &Plan, from: &Arc<Region>, stretched: &Stretched) -> Result<Prepared> {
    let deck = |side: &PlanTrack, original: &Arc<Region>, changed: Option<Arc<Region>>, rate| {
        let anchor = frames((side.anchor - original.start) / rate);
        let audio = changed.as_ref().unwrap_or(original);
        let after = audio.left.len() as i64 - anchor;
        ensure!(after > 0, "The track ends before the transition.");
        let loops = side.loop_ends.iter();
        Ok(Deck {
            original: Arc::clone(original),
            rate,
            anchor,
            loops: loops.map(|end| (end - side.anchor) * RATE / rate).collect(),
            changed,
        })
    };
    let outgoing = deck(&plan.from, from, None, 1.0)?;
    let mut incoming = deck(
        &plan.to,
        &stretched.from,
        stretched.region.clone(),
        plan.rate,
    )?;
    if plan.synced {
        // Two loops that differ by a hair would drift apart, turn after turn. A larger
        // difference is a tempo that moves, and the loop stays the one that would be saved.
        for (index, period) in incoming.loops.iter_mut().enumerate() {
            let Some(longest) = outgoing.loops.len().checked_sub(1) else {
                break;
            };
            let same = index.min(longest);
            let other = outgoing.loops[same] * (index + 1) as f64 / (same + 1) as f64;
            let equal = [0.5, 1.0, 2.0].map(|multiple| other * multiple);
            if let Some(equal) = equal.iter().find(|it| (*it - *period).abs() < SAME_LOOP) {
                *period = *equal;
            }
        }
    }
    Ok(Prepared {
        decks: [outgoing, incoming],
        lead: frames(plan.lead),
        overlap: frames(plan.overlap),
        tail: frames(plan.tail),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Now,
    Later,
}

struct Job {
    id: u64,
    purpose: Purpose,
    cancelled: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    /// What waits: at most one job of each kind.
    now: Option<(u64, Request)>,
    later: Option<(u64, Request)>,
    running: Option<Job>,
    /// The prefetch that was cancelled only had to make way.
    resume: bool,
    /// The pair in use, the last one prepared, and the last one prefetched. The last two are
    /// moved when they come into use. One that is no longer wanted goes before another is
    /// loaded, so there are two and the one being prepared at the most.
    current: Option<(u64, Arc<Pair>)>,
    ready: Option<(u64, Arc<Pair>)>,
    next: Option<(u64, Arc<Pair>)>,
    quit: bool,
}

impl State {
    fn pairs(&self) -> impl Iterator<Item = &(u64, Arc<Pair>)> {
        [&self.current, &self.ready, &self.next]
            .into_iter()
            .flatten()
    }

    fn cancel_running(&mut self) {
        if let Some(job) = self.running.take() {
            job.cancelled.store(true, Ordering::Relaxed);
        }
    }

    /// Drops what `prepare` asked for before.
    fn forget_now(&mut self) {
        self.now = None;
        self.ready = None;
        if (self.running.as_ref()).is_some_and(|job| job.purpose == Purpose::Now) {
            self.cancel_running();
        }
    }

    /// Drops what `prefetch` asked for before.
    fn forget_later(&mut self) {
        self.later = None;
        self.next = None;
        self.resume = false;
        if (self.running.as_ref()).is_some_and(|job| job.purpose == Purpose::Later) {
            self.cancel_running();
        }
    }

    fn holds(&self, id: u64) -> bool {
        self.pairs().any(|(held, _)| *held == id)
    }
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `build`, or something else in tests.
type Build =
    dyn Fn(&Request, &[Arc<Pair>], &(dyn Fn() -> bool + Sync)) -> Result<Pair> + Send + Sync;

pub(super) struct Preparer {
    shared: Arc<Shared>,
    notify: Arc<dyn Fn(Event) + Send + Sync>,
    build: Arc<Build>,
    worker: RefCell<Option<JoinHandle<()>>>,
}

impl Preparer {
    pub(super) fn start(notify: Arc<dyn Fn(Event) + Send + Sync>) -> Self {
        Self::building(notify, Arc::new(build))
    }

    pub(super) fn building(notify: Arc<dyn Fn(Event) + Send + Sync>, build: Arc<Build>) -> Self {
        Self {
            shared: Arc::default(),
            notify,
            build,
            worker: RefCell::default(),
        }
    }

    /// Starts the worker for the first time, or again if it broke down. Without one the
    /// request fails at once.
    fn has_worker(&self, id: u64) -> bool {
        let mut worker = self.worker.borrow_mut();
        if worker.as_ref().is_some_and(|worker| !worker.is_finished()) {
            return true;
        }
        self.shared.lock().running = None;
        let (shared, notify) = (Arc::clone(&self.shared), Arc::clone(&self.notify));
        let build = Arc::clone(&self.build);
        let started = thread::Builder::new()
            .name("openlib-transition".into())
            .spawn(move || work(&shared, &*notify, &*build));
        match started {
            Ok(started) => {
                *worker = Some(started);
                true
            }
            Err(error) => {
                let message = format!("Could not prepare the audio. {error}");
                (self.notify)(Event::Failed { id, message });
                false
            }
        }
    }

    /// Prepares a pair before anything else.
    pub(super) fn prepare(&self, id: u64, request: Request) {
        if !self.has_worker(id) {
            return;
        }
        let mut state = self.shared.lock();
        state.now = None;
        state.ready.take_if(|(ready, _)| *ready != id);
        if state.holds(id) {
            if (state.running.as_ref()).is_some_and(|job| job.purpose == Purpose::Now) {
                state.cancel_running();
            }
            drop(state);
            (self.notify)(Event::Ready { id });
            return;
        }
        if let Some(job) = state.running.as_mut().filter(|job| job.id == id) {
            // It was being prefetched.
            job.purpose = Purpose::Now;
            return;
        }
        if state.later.as_ref().is_some_and(|(later, _)| *later == id) {
            state.later = None;
        }
        let later = |job: &Job| job.purpose == Purpose::Later;
        state.resume = state.running.as_ref().is_some_and(later);
        state.cancel_running();
        state.now = Some((id, request));
        self.shared.changed.notify_one();
    }

    /// Prepares a pair when there is nothing more urgent.
    pub(super) fn prefetch(&self, id: u64, request: Request) {
        if !self.has_worker(id) {
            return;
        }
        let mut state = self.shared.lock();
        let known = state.holds(id)
            || state.now.as_ref().is_some_and(|(now, _)| *now == id)
            || state.running.as_ref().is_some_and(|job| job.id == id);
        if known {
            return;
        }
        state.forget_later();
        state.later = Some((id, request));
        self.shared.changed.notify_one();
    }

    pub(super) fn forget_prepared(&self) {
        self.shared.lock().forget_now();
    }

    pub(super) fn forget_prefetched(&self) {
        self.shared.lock().forget_later();
    }

    /// Makes a finished pair the current one.
    pub(super) fn take(&self, id: u64) -> Option<Arc<Prepared>> {
        let mut state = self.shared.lock();
        let is = |slot: &Option<(u64, _)>| slot.as_ref().is_some_and(|(held, _)| *held == id);
        if is(&state.ready) {
            state.current = state.ready.take();
        } else if is(&state.next) {
            // What was asked for before is about the pair that this one follows.
            state.forget_now();
            state.current = state.next.take();
        }
        let (held, pair) = state.current.as_ref()?;
        (*held == id).then(|| Arc::clone(&pair.prepared))
    }

    /// Stops all work and forgets all pairs.
    pub(super) fn clear(&self) {
        let mut state = self.shared.lock();
        state.cancel_running();
        *state = State {
            quit: state.quit,
            ..State::default()
        };
    }
}

impl Drop for Preparer {
    fn drop(&mut self) {
        self.shared.lock().quit = true;
        self.clear();
        self.shared.changed.notify_one();
        if let Some(worker) = self.worker.get_mut().take() {
            let _ = worker.join();
        }
    }
}

fn work(shared: &Shared, notify: &(dyn Fn(Event) + Send + Sync), build: &Build) {
    let mut state = shared.lock();
    loop {
        if state.quit {
            return;
        }
        let (purpose, (id, request)) = if let Some(job) = state.now.take() {
            (Purpose::Now, job)
        } else if let Some(job) = state.later.take() {
            (Purpose::Later, job)
        } else {
            state = shared
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
            continue;
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        state.running = Some(Job {
            id,
            purpose,
            cancelled: Arc::clone(&cancelled),
        });
        let known: Vec<_> = state.pairs().map(|(_, pair)| Arc::clone(pair)).collect();
        drop(state);

        let wanted = || !cancelled.load(Ordering::Relaxed);
        let result = catch_unwind(AssertUnwindSafe(|| build(&request, &known, &wanted)))
            .unwrap_or_else(|_| Err(anyhow!("Preparing the audio stopped unexpectedly.")));
        drop(known);

        state = shared.lock();
        if cancelled.load(Ordering::Relaxed) {
            // Something more urgent came. A prefetch goes on after it, unless it was given up.
            if purpose == Purpose::Later && std::mem::take(&mut state.resume) {
                state.later = Some((id, request));
            }
            continue;
        }
        // It may have become urgent on the way.
        let purpose = state.running.take().map_or(purpose, |job| job.purpose);
        let event = match result {
            Ok(pair) => {
                let slot = match purpose {
                    Purpose::Now => &mut state.ready,
                    Purpose::Later => &mut state.next,
                };
                *slot = Some((id, Arc::new(pair)));
                Event::Ready { id }
            }
            Err(error) => Event::Failed {
                id,
                message: format!("{error:#}"),
            },
        };
        drop(state);
        notify(event);
        state = shared.lock();
    }
}

#[cfg(test)]
pub(super) fn prepare_now(request: &Request) -> Result<Arc<Prepared>> {
    build(request, &[], &|| true).map(|pair| pair.prepared)
}
