//! The transition preview: how one track goes into the next, to hear and to try.
//! See `ui/transition.slint`.
//!
//! What shows is always one plan of the library with its pictures, and what sounds is the audio
//! of that plan. A changed control asks for another. The old one stays, to see and to hear,
//! until the new audio is there, and then both change at once. Nothing here changes a set or a
//! track, except "Put in slot" and "Save loop".

mod answer;
mod engine;
mod follow;
mod grid;
mod pairs;
mod picture;
mod words;

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::Rc,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver},
    },
    time::Duration,
};

use anyhow::Result;
use serde_json::{Value, json};
use slint::{ComponentHandle, Image, Timer, TimerMode, VecModel};

use super::{
    Focus, MainWindow, MixMark, MixSide, SuggestRow, Transition as View,
    suggest_options::SuggestOptions,
    workspace::{Controller, array, refill, string, title},
};
use answer::{Answer, Facts, Question};
use engine::{Engine, Event, Request, Side};
use follow::{Audio, Follow};
use pairs::{Pair, Pairs};
use picture::Lane;

pub(super) use pairs::blocked;

/// Changes of a control that follow each other count as one.
const PAUSE: Duration = Duration::from_millis(150);
/// Anything quicker does not say that it is working.
const SLOW: Duration = Duration::from_millis(300);
/// After this the engine has surely taken in a control, also while it is paused.
const SETTLED: Duration = Duration::from_millis(80);
/// How many tracks "Try another" lists.
const TRIES: usize = 30;
const LOOP_BARS: u32 = 4;
const MAX_NUDGE: i32 = 500;
const MAX_SHIFT: i32 = 6;

#[derive(Default)]
pub(super) struct Previews {
    open: RefCell<Option<Sheet>>,
    /// How many sheets were opened, so an answer never lands in a later one.
    opened: Cell<u64>,
    /// The newest question or audio. Each has its own number.
    last_id: Cell<u64>,
    engine: RefCell<Option<Rc<Engine>>>,
    events: RefCell<Option<Receiver<Event>>>,
    /// Kept from one pair to the next, for as long as the app runs.
    kept: Cell<Kept>,
    /// Of a wave, in physical pixels.
    size: Cell<(u32, u32)>,
    rows: Rc<VecModel<SuggestRow>>,
    pause: Timer,
    slow: Timer,
    settled: Timer,
}

#[derive(Clone, Copy)]
struct Kept {
    overlap: u32,
    sync: bool,
}

impl Default for Kept {
    fn default() -> Self {
        Self {
            overlap: 8,
            sync: true,
        }
    }
}

/// What a track that is tried can be put into.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Goal {
    Slot {
        set: String,
        revision: Value,
        slot: String,
        number: usize,
    },
    /// A new slot at the end.
    New {
        set: String,
        revision: Value,
        at: Value,
    },
    Queue,
}

/// Two tracks to preview, and which of them can be another one.
pub(super) struct Opening {
    pub tracks: [String; 2],
    pub anchors: [Option<f64>; 2],
    /// The outgoing track is the one that varies.
    pub outgoing: bool,
    pub goal: Goal,
    /// What the goal holds already.
    pub placed: Option<String>,
}

struct Tour {
    pairs: Vec<Pair>,
    at: usize,
    left_out: String,
    /// The slots whose transition could not be played.
    skipped: HashSet<String>,
    /// The way it goes, forward or back.
    step: i32,
}

struct Sheet {
    ids: [String; 2],
    /// The two as the window's library lists them, to see when they change.
    listed: [Value; 2],
    outgoing: bool,
    goal: Goal,
    placed: Option<String>,
    /// The track that was there before another one was tried.
    original: String,
    tour: Option<Tour>,
    controls: Controls,
    known: [Option<Arc<Facts>>; 2],
    shown: Option<Shown>,
    /// The plan that shows once its audio is there. Only while another one is heard.
    pending: Option<Shown>,
    /// The newest question. An answer to an older one is dropped.
    asked: u64,
    planning: bool,
    sending: bool,
    /// The audio on its way or in use, 0 for none.
    audio: u64,
    /// The engine has the audio of what shows.
    heard: bool,
    /// The audio in use, and the length of its lead-in.
    used: (u64, f64),
    /// Play as soon as it can.
    wanted: bool,
    next: Option<Next>,
    /// The question about the transition after this one.
    fetching: Option<u64>,
    /// Counts the places in the set, so that an answer about one is not taken for another.
    place: u64,
    /// Why there is nothing to play any more.
    lost: Option<String>,
    /// It was lost with the track in the slot.
    emptied: bool,
    trying: bool,
    searching: bool,
    tries: Vec<Value>,
    list_note: String,
    saving: bool,
    /// A track is on its way into the set, which is read again after that.
    putting: bool,
    note: Option<(String, bool)>,
    said: String,
}

struct Shown {
    plan: Plan,
    /// The mix points that were asked for.
    anchors: [Option<f64>; 2],
    reason: String,
    pictures: [Option<(Image, f64, f64)>; 2],
    waves: [bool; 2],
    marks: [Vec<MixMark>; 2],
    vocals_known: [bool; 2],
}

/// The transition after this one, made ready while this one plays.
struct Next {
    at: usize,
    id: u64,
    answer: Answer,
    /// Both as the library listed them.
    listed: [Value; 2],
}

impl Next {
    fn is_of(&self, pair: &Pair) -> bool {
        let payload = &self.answer.payload;
        payload["fromId"] == pair.from.as_str() && payload["toId"] == pair.to.as_str()
    }
}

#[derive(Clone, Default)]
struct Controls {
    anchors: [Option<f64>; 2],
    semitones: i32,
    looping: [bool; 2],
    loop_bars: [Option<u32>; 2],
    nudge: i32,
    by_hand: Option<f32>,
}

impl Controls {
    fn bars(&self, side: usize, plan: &Plan) -> u32 {
        let most = [&plan.from, &plan.to][side].bars_after;
        words::fitting(self.loop_bars[side].unwrap_or(LOOP_BARS), most)
    }
}

type Plan = openlib::transition::Plan;

impl Sheet {
    fn new(opening: Opening, tour: Option<Tour>) -> Self {
        let varies = usize::from(!opening.outgoing);
        Self {
            original: opening.tracks[varies].clone(),
            ids: opening.tracks,
            listed: [Value::Null, Value::Null],
            outgoing: opening.outgoing,
            goal: opening.goal,
            placed: opening.placed,
            tour,
            controls: Controls {
                anchors: opening.anchors,
                ..Controls::default()
            },
            known: [None, None],
            shown: None,
            pending: None,
            asked: 0,
            planning: false,
            sending: false,
            audio: 0,
            heard: false,
            used: (0, 0.0),
            wanted: false,
            next: None,
            fetching: None,
            place: 0,
            lost: None,
            emptied: false,
            trying: false,
            searching: false,
            tries: Vec::new(),
            list_note: String::new(),
            saving: false,
            putting: false,
            note: None,
            said: String::new(),
        }
    }

    /// Which side can be another track.
    fn varies(&self) -> usize {
        usize::from(!self.outgoing)
    }

    fn payload(&self, kept: Kept) -> Value {
        payload(&self.ids, &self.controls, kept)
    }

    /// A track is in the place it was tried for.
    fn take_put(&mut self, track: &str, done: bool) {
        if done {
            self.original = track.into();
            self.placed = Some(track.into());
        }
    }

    fn title(&self) -> String {
        if let Some(tour) = &self.tour
            && !self.trying
        {
            return words::tour_title(tour.at, tour.pairs.len());
        }
        let [from, to] = [0, 1].map(|side| title(&self.listed[side]));
        // A track in a slot that is tried goes into the slot after it when it varies.
        let slots = |number: usize| {
            let into = number + usize::from(self.outgoing);
            format!("Slot {} into {into}", into.saturating_sub(1))
        };
        match (&self.goal, self.trying) {
            (Goal::Slot { number, .. }, true) => format!("Try another for slot {number}"),
            (Goal::New { .. }, true) => "Try another for a new slot".into(),
            (Goal::Queue, true) => format!("Try another after {from}"),
            (Goal::Slot { number, .. }, false) => slots(*number),
            (Goal::New { at, .. }, false) if at.is_u64() => {
                slots(at.as_u64().unwrap_or_default() as usize + 1)
            }
            _ => format!("{from} into {to}"),
        }
    }

    fn put_label(&self) -> String {
        if self.lost.is_some() || self.placed.as_ref() == Some(&self.ids[self.varies()]) {
            return String::new();
        }
        match &self.goal {
            Goal::Slot { number, .. } => format!("Put in slot {number}"),
            Goal::New { .. } => "Put in a new slot".into(),
            Goal::Queue => "Add to queue".into(),
        }
    }
}

impl Tour {
    /// What is said after the last transition.
    fn end(&self) -> String {
        let skipped = self.pairs.iter();
        let skipped = skipped.filter(|pair| self.skipped.contains(&pair.slot));
        words::tour_end(self.pairs.len(), skipped.count(), &self.left_out)
    }
}

fn payload(ids: &[String; 2], controls: &Controls, kept: Kept) -> Value {
    json!({
        "fromId": ids[0], "toId": ids[1], "sameTrack": ids[0] == ids[1],
        "fromAnchor": controls.anchors[0], "toAnchor": controls.anchors[1],
        "overlapBars": kept.overlap, "sync": kept.sync, "semitones": controls.semitones,
    })
}

fn side(incoming: bool) -> usize {
    usize::from(incoming)
}

pub(super) fn bind(ui: &MainWindow, controller: &Controller) {
    let view = ui.global::<View>();
    view.set_rows(controller.previews().rows.clone().into());
    let this = controller.clone();
    view.on_toggle(move || this.toggle_preview());
    let this = controller.clone();
    view.on_frame(move || this.preview_frame());
    let this = controller.clone();
    view.on_step(move |by| this.step_preview(by));
    let this = controller.clone();
    view.on_cancel(move || this.close_preview());
    let this = controller.clone();
    view.on_escape(move || {
        let trying = this
            .previews()
            .with(|open| std::mem::take(&mut open.trying));
        if trying == Some(true) {
            this.render_preview();
        } else {
            this.close_preview();
        }
    });
    let this = controller.clone();
    view.on_seek(move |t| {
        if let Some(engine) = this.preview_ready() {
            engine.seek(t.max(0.0).into());
            this.preview_frame();
        }
    });
    let this = controller.clone();
    view.on_move(move |incoming, forward, beat| {
        this.move_mix(side(incoming), |facts, from, bar| {
            let length = if beat { bar / 4.0 } else { bar };
            facts.grid.step(from, forward, !beat, length)
        });
    });
    let this = controller.clone();
    view.on_drop(move |incoming, by, free| {
        let rate = this
            .previews()
            .with(|open| open.shown.as_ref().map(|shown| shown.plan.rate))
            .flatten()
            .filter(|_| incoming)
            .unwrap_or(1.0);
        // The wave went to the right, so an earlier part is at the mix point now.
        this.move_mix(side(incoming), |facts, from, _| {
            let at = from - f64::from(by) * rate;
            if free { at } else { facts.grid.snap(at) }
        });
    });
    let this = controller.clone();
    view.on_set_loop(move |incoming, on| {
        this.change_controls(|controls| controls.looping[side(incoming)] = on);
    });
    let this = controller.clone();
    view.on_set_loop_bars(move |incoming, bars| {
        this.change_controls(|controls| {
            controls.loop_bars[side(incoming)] = Some(bars.clamp(1, 16) as u32);
        });
    });
    let this = controller.clone();
    view.on_save_loop(move |incoming| this.save_mix_loop(side(incoming)));
    let this = controller.clone();
    view.on_crossfade(move |at| {
        this.change_controls(|controls| controls.by_hand = Some(at.clamp(0.0, 1.0)));
    });
    let this = controller.clone();
    view.on_auto_fade(move || this.change_controls(|controls| controls.by_hand = None));
    let this = controller.clone();
    view.on_set_nudge(move |millis| {
        this.change_controls(|controls| controls.nudge = millis.clamp(-MAX_NUDGE, MAX_NUDGE));
    });
    let this = controller.clone();
    view.on_set_overlap(move |bars| {
        let kept = this.previews().kept.get();
        this.previews().kept.set(Kept {
            overlap: bars.clamp(1, 16) as u32,
            ..kept
        });
        this.plan_preview(PAUSE);
    });
    let this = controller.clone();
    view.on_set_sync(move |sync| {
        let kept = this.previews().kept.get();
        this.previews().kept.set(Kept { sync, ..kept });
        this.plan_preview(PAUSE);
    });
    let this = controller.clone();
    view.on_set_semitones(move |shift| this.shift_key(shift));
    let this = controller.clone();
    view.on_match_key(move || {
        let shift = this
            .previews()
            .with(|open| words::match_key(&open.shown.as_ref()?.plan).map(|(shift, _)| shift));
        if let Some(Some(shift)) = shift {
            this.shift_key(shift);
            this.button_goes();
        }
    });
    let this = controller.clone();
    view.on_try_another(move || this.try_another());
    let this = controller.clone();
    view.on_choose(move |index| this.try_row(index, false));
    let this = controller.clone();
    view.on_play_row(move |index| this.try_row(index, true));
    let this = controller.clone();
    view.on_back(move || {
        let original = this.previews().with(|open| open.original.clone());
        if let Some(original) = original {
            this.vary_preview(original, false);
            this.button_goes();
        }
    });
    let this = controller.clone();
    view.on_put(move || this.put_previewed());
    let this = controller.clone();
    view.on_sized(move |width, height| {
        let size = (width.max(0) as u32, height.max(0) as u32);
        if this.previews().size.replace(size) != size {
            this.plan_preview(PAUSE);
        }
    });
    let this = controller.clone();
    view.on_volume(move |volume| {
        if let Some(engine) = this.previews().engine.borrow().as_ref() {
            engine.volume(volume);
        }
    });
    let this = controller.clone();
    view.on_drain(move || this.take_engine_events());
    let this = controller.clone();
    view.on_open_pair(move |from, out, to, enter| {
        this.open_preview(Opening {
            tracks: [from.into(), to.to_string()],
            anchors: [Some(out.into()), Some(enter.into())],
            outgoing: false,
            goal: Goal::Queue,
            placed: Some(to.into()),
        });
    });
}

impl Previews {
    fn with<T>(&self, get: impl FnOnce(&mut Sheet) -> T) -> Option<T> {
        self.open.borrow_mut().as_mut().map(get)
    }

    fn next_id(&self) -> u64 {
        self.last_id.set(self.last_id.get() + 1);
        self.last_id.get()
    }

    /// None of them is about the next sheet.
    fn drop_events(&self) {
        if let Some(events) = self.events.borrow().as_ref() {
            while events.try_recv().is_ok() {}
        }
    }

    /// The two tracks, and those of the list, whose covers are wanted.
    pub fn cover_ids(&self) -> Vec<String> {
        let open = self.open.borrow();
        let Some(open) = open.as_ref() else {
            return Vec::new();
        };
        let tries = open.tries.iter().filter(|_| open.trying);
        let tries = tries.map(|row| string(row, "trackId").to_owned());
        open.ids.iter().cloned().chain(tries).collect()
    }
}

// Opening and closing

impl Controller {
    /// The keyboard may be on a button that is not there any more.
    fn button_goes(&self) {
        if let Some(ui) = self.ui() {
            ui.global::<Focus>()
                .set_seek(ui.global::<Focus>().get_seek() + 1);
        }
    }

    fn previews(&self) -> &Previews {
        &self.sets().previews
    }

    /// Whether the library has a track and its file.
    pub(super) fn playable(&self, id: &str) -> bool {
        let state = self.state().borrow();
        let track = state.catalog.track(id);
        track.is_some_and(|track| track["missing"] != true && track["archived"] != true)
    }

    /// From the track above a slot of the open set into the one in it.
    pub(super) fn preview_slot(&self, id: &str) {
        let Some((index, slot)) = self.sets().slot(id) else {
            return;
        };
        let set = self.sets().open_set().unwrap_or_default();
        if let Some(why) = blocked(&set, index, |id| self.playable(id)) {
            let slot = index + 1;
            self.notice(&format!("No transition into slot {slot}: {why}."), false);
            return;
        }
        let from = string(&set["slots"][index - 1], "trackId").to_owned();
        let to = string(&slot, "trackId").to_owned();
        self.open_preview(Opening {
            tracks: [from, to.clone()],
            anchors: [None, None],
            outgoing: false,
            goal: Goal::Slot {
                set: string(&set, "id").into(),
                revision: set["revision"].clone(),
                slot: id.into(),
                number: index + 1,
            },
            placed: Some(to),
        });
    }

    /// Plays every transition of a set.
    pub(super) fn play_transitions(&self, id: &str) {
        self.ask_set(id, "getSet", json!({}), |this, result| {
            let set = match result {
                Ok(set) => set,
                Err(error) => return this.notice(&format!("{error:#}"), true),
            };
            let found = Pairs::of(&set, |id| this.playable(id));
            let left_out = found.left_out();
            let Some(first) = found.pairs.first() else {
                let why = [
                    "No two slots that follow each other can be played.",
                    &left_out,
                ];
                return this.notice(why.join(" ").trim_end(), false);
            };
            let opening = Opening {
                tracks: [first.from.clone(), first.to.clone()],
                anchors: [None, None],
                outgoing: false,
                goal: tour_goal(&set, first),
                placed: Some(first.to.clone()),
            };
            let note = words::tour_start(&set, &left_out);
            let tour = Tour {
                pairs: found.pairs,
                at: 0,
                left_out,
                skipped: HashSet::new(),
                step: 1,
            };
            this.begin_preview(opening, Some(tour));
            this.previews().with(|open| {
                open.wanted = true;
                open.note = Some((note, false));
            });
            this.render_preview();
        });
    }

    pub(super) fn open_preview(&self, opening: Opening) {
        self.begin_preview(opening, None);
    }

    fn begin_preview(&self, opening: Opening, tour: Option<Tour>) {
        let Some(ui) = self.ui() else { return };
        if let Some(playback) = self.playback() {
            playback.make_way();
        }
        let previews = self.previews();
        previews.opened.set(previews.opened.get() + 1);
        previews.rows.set_vec(Vec::new());
        previews.drop_events();
        previews.open.replace(Some(Sheet::new(opening, tour)));
        self.start_engine(&ui);
        let view = ui.global::<View>();
        view.set_t(0.0);
        view.set_fade(0.0);
        view.set_playing(false);
        view.set_slow(false);
        view.set_in_list(false);
        self.name_pair();
        view.set_open(true);
        self.plan_preview(Duration::ZERO);
        self.schedule_table_covers();
    }

    fn start_engine(&self, ui: &MainWindow) {
        let mut engine = self.previews().engine.borrow_mut();
        let engine = engine.get_or_insert_with(|| {
            let (sender, events) = mpsc::channel();
            self.previews().events.replace(Some(events));
            let ui = ui.as_weak();
            Rc::new(Engine::new(move |event| {
                let ui = ui.clone();
                if sender.send(event).is_ok() {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = ui.upgrade() {
                            ui.global::<View>().invoke_drain();
                        }
                    });
                }
            }))
        });
        if let Some(playback) = self.playback() {
            engine.volume(playback.volume());
        }
    }

    pub(super) fn close_preview(&self) {
        let previews = self.previews();
        if previews.open.take().is_none() {
            return;
        }
        previews.pause.stop();
        previews.slow.stop();
        if let Some(engine) = previews.engine.borrow().as_ref() {
            engine.close();
        }
        previews.drop_events();
        previews.rows.set_vec(Vec::new());
        if let Some(playback) = self.playback() {
            playback.come_back();
            playback.show_preview(None);
        }
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        view.set_playing(false);
        view.set_open(false);
        // The pictures are large.
        view.set_from(MixSide::default());
        view.set_to(MixSide::default());
        view.set_ready(false);
        view.set_trying(false);
        ui.invoke_return_focus();
    }

    /// The set was drawn anew. Another copy of the app can have changed it.
    pub(super) fn preview_set_changed(&self) {
        // What is put into the set is taken in with the library's answer.
        if self.previews().with(|open| open.putting) == Some(false)
            && let Some(set) = self.sets().open_set()
        {
            self.follow_set(&set);
        }
    }

    pub(super) fn preview_set_gone(&self, id: &str) {
        let gone = self.previews().with(|open| {
            let this = open.goal.set() == Some(id);
            this.then(|| open.lose("This set no longer exists."))
        });
        if let Some(Some(gone)) = gone {
            self.take_change(gone);
        }
    }

    /// Reads the pair, and the highlights, from a set.
    fn follow_set(&self, set: &Value) {
        let change = self.previews().with(|open| {
            let this = open.goal.set().is_some_and(|id| set["id"] == id);
            this.then(|| {
                let fetched = open.next.is_some();
                let change = open.follow(set, |id| self.playable(id));
                (change, fetched && open.next.is_none())
            })
        });
        let Some(Some((change, dropped))) = change else {
            return;
        };
        if dropped && let Some(engine) = self.previews().engine.borrow().as_ref() {
            engine.forget_prefetched();
        }
        self.take_change(change);
    }

    fn take_change(&self, change: Follow) {
        let previews = self.previews();
        let engine = previews.engine.borrow().clone();
        match change {
            Follow::Same => {
                self.render_preview();
                if self.preview_ready().is_some() {
                    self.fetch_next();
                }
            }
            Follow::Pair => {
                if let Some(engine) = engine {
                    engine.forget_prepared();
                }
                self.silence();
                self.settle_waves();
                self.name_pair();
                self.render_tries();
                self.plan_preview(Duration::ZERO);
                self.schedule_table_covers();
            }
            Follow::Lost => {
                previews.pause.stop();
                self.stop_preparing();
                // It gives the audio back, so that nothing can play it.
                if let Some(engine) = engine {
                    engine.close();
                }
                self.show_playing(false);
                self.settle_waves();
                self.render_tries();
                self.render_preview();
            }
        }
    }

    /// Goes by the set of the preview again, which need not be the open one.
    fn read_preview_set(&self, anew: bool) {
        let set = self.previews().with(|open| {
            let set = open.goal.set().filter(|_| !open.putting);
            set.map(str::to_owned)
        });
        let Some(Some(id)) = set else { return };
        let known = self
            .sets()
            .open_set()
            .filter(|set| !anew && set["id"] == id);
        if let Some(set) = known {
            return self.follow_set(&set);
        }
        let opened = self.previews().opened.get();
        self.ask_set(&id.clone(), "getSet", json!({}), move |this, result| {
            if this.previews().opened.get() != opened {
                return;
            }
            match result {
                Ok(set) => this.follow_set(&set),
                // Any other error can pass.
                Err(_) if !this.sets().lists(&id) => this.preview_set_gone(&id),
                Err(_) => {}
            }
        });
    }

    fn listed(&self, ids: &[String; 2]) -> [Value; 2] {
        let state = self.state().borrow();
        [0, 1].map(|side| state.catalog.track(&ids[side]).cloned().unwrap_or_default())
    }

    /// A fresh snapshot of the library.
    pub(super) fn preview_library_changed(&self) {
        let ids = self.previews().with(|open| {
            let next = open.next.as_ref();
            let next = next.map(|next| {
                let payload = &next.answer.payload;
                ["fromId", "toId"].map(|side| string(payload, side).to_owned())
            });
            (open.ids.clone(), next)
        });
        let Some((ids, next)) = ids else { return };
        let listed = self.listed(&ids);
        let next = next.map(|ids| self.listed(&ids));
        let gone = [0, 1].map(|side| !self.playable(&ids[side]));
        let (changed, stale, change) = self
            .previews()
            .with(|open| {
                let changed = open.listed != listed;
                for (side, track) in listed.iter().enumerate() {
                    if open.listed[side] != *track {
                        open.known[side] = None;
                    }
                }
                let stale = changed || open.next.as_ref().map(|next| &next.listed) != next.as_ref();
                if stale {
                    open.next = None;
                    open.fetching = None;
                }
                if let Some(side) = gone.iter().position(|gone| *gone) {
                    let name = title(&open.listed[side]);
                    let why = if listed[side].is_null() {
                        format!("“{name}” is no longer in your library.")
                    } else if listed[side]["archived"] == true {
                        format!("“{name}” is archived.")
                    } else {
                        format!("The file of “{name}” is missing.")
                    };
                    return (changed, stale, open.lose(&why));
                }
                open.listed = listed;
                if open.lost.is_some() && open.goal == Goal::Queue {
                    open.go_to(ids);
                    return (changed, stale, Follow::Pair);
                }
                (changed, stale, Follow::Same)
            })
            .unwrap_or((false, false, Follow::Same));
        if stale && let Some(engine) = self.previews().engine.borrow().as_ref() {
            engine.forget_prefetched();
        }
        if change != Follow::Same {
            self.take_change(change);
        } else if changed {
            self.plan_preview(PAUSE);
        }
        // Its other tracks can be gone as well.
        self.read_preview_set(false);
    }

    /// Takes in the names of the two tracks before there is a plan.
    fn name_pair(&self) {
        let ids = self.previews().with(|open| open.ids.clone());
        let Some(ids) = ids else { return };
        let listed = self.listed(&ids);
        self.previews().with(|open| {
            let [from, to] = [0, 1].map(|side| title(&listed[side]).to_owned());
            open.said = match &open.tour {
                Some(tour) => format!(
                    "Transition {} of {}, {from} into {to}",
                    tour.at + 1,
                    tour.pairs.len()
                ),
                None => format!("{from} into {to}"),
            };
            open.listed = listed;
            open.shown = None;
        });
        self.render_preview();
    }
}

fn tour_goal(set: &Value, pair: &Pair) -> Goal {
    Goal::Slot {
        set: string(set, "id").into(),
        revision: set["revision"].clone(),
        slot: pair.slot.clone(),
        number: pair.number,
    }
}

// Planning

impl Controller {
    /// Asks for a plan with the controls as they are now.
    fn plan_preview(&self, pause: Duration) {
        let previews = self.previews();
        let id = previews.next_id();
        let asked = previews.with(|open| {
            if open.lost.is_none() {
                open.asked = id;
                open.planning = true;
            }
            open.planning
        });
        if asked != Some(true) {
            return;
        }
        self.start_preparing();
        self.render_preview();
        if pause.is_zero() {
            return self.send_question();
        }
        let this = self.clone();
        previews
            .pause
            .start(TimerMode::SingleShot, pause, move || this.send_question());
    }

    /// Says that it is working, if it still is in a while.
    fn start_preparing(&self) {
        let previews = self.previews();
        if previews.slow.running() {
            return;
        }
        let this = self.clone();
        previews.slow.start(TimerMode::SingleShot, SLOW, move || {
            // Slint still fires a timer that was stopped in the same round.
            let waiting = this
                .previews()
                .with(|open| open.planning || open.underway());
            if let Some(ui) = this.ui().filter(|_| waiting == Some(true)) {
                ui.global::<View>().set_slow(true);
            }
        });
    }

    fn stop_preparing(&self) {
        self.previews().slow.stop();
        if let Some(ui) = self.ui() {
            ui.global::<View>().set_slow(false);
        }
    }

    fn question(
        &self,
        ids: [String; 2],
        payload: Value,
        known: [Option<Arc<Facts>>; 2],
    ) -> Question {
        let state = self.state().borrow();
        let paint = |id: &String| {
            let key = state
                .catalog
                .track(id)
                .map_or("", |track| string(track, "key"));
            let paint = self.playback().map(|playback| playback.wave_paint(key));
            paint.unwrap_or_default()
        };
        Question {
            paint: [paint(&ids[0]), paint(&ids[1])],
            ids,
            payload,
            known,
            size: self.previews().size.get(),
        }
    }

    /// One question at a time. The newest is sent once the one before is answered.
    fn send_question(&self) {
        let previews = self.previews();
        let kept = previews.kept.get();
        let ask = previews.with(|open| {
            if open.sending || !open.planning {
                return None;
            }
            open.sending = true;
            Some((
                open.asked,
                open.ids.clone(),
                open.payload(kept),
                open.known.clone(),
            ))
        });
        let Some(Some((asked, ids, payload, known))) = ask else {
            return;
        };
        let question = self.question(ids, payload, known);
        self.answer_question(question, move |this, result| {
            let current = this.previews().with(|open| {
                open.sending = false;
                open.asked == asked
            });
            match (current, result) {
                (Some(true), Ok(answer)) => this.take_preview(asked, answer, false),
                (Some(true), Err(error)) => this.plan_refused(&format!("{error:#}")),
                (Some(false), _) if !this.previews().pause.running() => this.send_question(),
                _ => {}
            }
        });
    }

    /// Runs on the library's worker. Pictures and sound data do not fit into its answers.
    fn answer_question(
        &self,
        question: Question,
        done: impl FnOnce(&Controller, Result<Answer>) + 'static,
    ) {
        let opened = self.previews().opened.get();
        let slot = Arc::new(Mutex::new(None));
        let (this, worker_slot) = (self.clone(), slot.clone());
        let queued = self.jobs().submit(
            move |backend| {
                let answer = question.answer(backend)?;
                if let Ok(mut slot) = worker_slot.lock() {
                    *slot = Some(answer);
                }
                Ok(Value::Null)
            },
            move |result| {
                if this.previews().opened.get() != opened {
                    return;
                }
                let answer = slot.lock().ok().and_then(|mut slot| slot.take());
                match (result, answer) {
                    (Err(error), _) => done(&this, Err(error)),
                    (Ok(_), Some(answer)) => done(&this, Ok(answer)),
                    (Ok(_), None) => done(&this, Err(anyhow::anyhow!("The preview stopped."))),
                }
            },
        );
        if let Err(error) = queued {
            self.previews().with(|open| {
                open.sending = false;
                // The next one could not be asked for either.
                open.wanted = false;
            });
            self.plan_refused(&format!("{error:#}"));
        }
    }

    fn plan_refused(&self, error: &str) {
        self.preview_breaks(error, true);
    }

    /// There is no audio for what was asked. Playing asks again.
    fn preview_breaks(&self, error: &str, refused: bool) {
        let skip = self.previews().with(|open| {
            let skip = open.fail(error);
            if refused {
                open.restore_anchors();
            }
            skip
        });
        self.stop_preparing();
        if let Some(engine) = self.previews().engine.borrow().as_ref() {
            engine.forget_prepared();
        }
        self.silence();
        self.settle_waves();
        self.render_preview();
        if skip == Some(true) {
            self.skip_transition();
        }
    }

    /// A mix point that is not planned yet shows by how far its wave is moved.
    fn settle_waves(&self) {
        let shifts = self
            .previews()
            .with(|open| [0, 1].map(|side| open.shift(side)));
        if let Some(ui) = self.ui() {
            let [from, to] = shifts.unwrap_or_default();
            ui.global::<View>().set_from_shift(from as f32);
            ui.global::<View>().set_to_shift(to as f32);
        }
    }

    /// Takes in a plan and has its audio made ready, unless the engine has that already.
    fn take_preview(&self, id: u64, answer: Answer, fetched: bool) {
        let Some(engine) = self.previews().engine.borrow().clone() else {
            return;
        };
        let Answer {
            payload,
            facts,
            plan,
            pictures,
            waves,
            reason,
        } = answer;
        let request = Request {
            from: facts[0].path.clone(),
            to: facts[1].path.clone(),
            plan: plan.clone(),
        };
        let lanes = [Lane::of(&plan, false), Lane::of(&plan, true)];
        let audio = self.previews().with(|open| {
            open.planning = false;
            open.note.take_if(|note| note.1);
            let shown = Shown {
                anchors: ["fromAnchor", "toAnchor"].map(|name| payload[name].as_f64()),
                marks: [0, 1].map(|side| words::marks(&facts[side], lanes[side], plan.total)),
                vocals_known: [0, 1].map(|side| {
                    words::vocals(&facts[side].phrases["map"], facts[side].duration).is_some()
                }),
                pictures: pictures.map(|picture| {
                    picture.map(|picture| {
                        (Image::from_rgba8(picture.pixels), picture.at, picture.span)
                    })
                }),
                waves,
                reason,
                plan,
            };
            open.known = facts.map(Some);
            open.take_plan(id, shown)
        });
        self.settle_waves();
        self.render_preview();
        self.schedule_table_covers();
        match audio {
            Some(Audio::There) => {
                engine.forget_prepared();
                self.stop_preparing();
            }
            Some(Audio::Wanted) if !fetched || !self.start_audio(id) => {
                if self.preview_ready().is_none() {
                    // What still sounds is not what shows.
                    self.silence();
                }
                engine.prepare(id, request);
            }
            _ => {}
        }
    }
}

// Sound

impl Controller {
    fn take_engine_events(&self) {
        loop {
            let event = {
                let events = self.previews().events.borrow();
                events.as_ref().and_then(|events| events.try_recv().ok())
            };
            let Some(event) = event else { return };
            let about = |id: u64| self.previews().with(|open| open.audio == id) == Some(true);
            match event {
                Event::Ready { id } if about(id) => {
                    self.start_audio(id);
                }
                Event::Failed { id, message } if about(id) => {
                    // A newer plan is about to come instead.
                    let replaced = self.previews().with(|open| {
                        if open.planning {
                            open.pending = None;
                            open.audio = if open.heard { open.used.0 } else { 0 };
                        }
                        open.planning
                    });
                    if replaced != Some(true) {
                        self.preview_breaks(&message, false);
                    }
                }
                Event::Failed { id, .. } => {
                    self.previews()
                        .with(|open| open.next.take_if(|next| next.id == id));
                }
                Event::Ready { .. } => {}
                Event::Ended => self.preview_ended(),
                Event::DeviceFailed { session, message } => {
                    let engine = self.previews().engine.borrow().clone();
                    if engine.is_some_and(|engine| engine.is_current(session)) {
                        self.output_fails(&message);
                    }
                }
            }
        }
    }

    /// The audio is still there, and playing tries the output again.
    fn output_fails(&self, message: &str) {
        self.previews().with(|open| {
            open.wanted = false;
            open.note = Some((message.into(), true));
        });
        self.show_playing(false);
        self.render_preview();
    }

    /// Goes over to audio that is ready. False when it is not.
    fn start_audio(&self, id: u64) -> bool {
        let Some(engine) = self.previews().engine.borrow().clone() else {
            return false;
        };
        let now = engine.now();
        let at = self.previews().with(|open| {
            let plan = &open.newest()?.plan;
            // The same moment of the mix as before, also when the lead-in is another.
            let same = open.heard && now.t > 0.0;
            let at = if same {
                now.t - open.used.1 + plan.lead
            } else {
                0.0
            };
            // A loop goes on past the end.
            let ends = open.controls.looping == [false; 2];
            Some(if ends && at >= plan.total {
                0.0
            } else {
                at.max(0.0)
            })
        });
        let Some(Some(at)) = at else { return false };
        // First, or the new pair would begin with the loops and the nudge of the old one.
        self.send_controls(&engine, true);
        if !engine.use_pair(id, at) {
            self.send_controls(&engine, false);
            return false;
        }
        self.stop_preparing();
        let wanted = self.previews().with(|open| {
            open.take_audio(id);
            std::mem::take(&mut open.wanted)
        });
        self.settle_waves();
        self.render_preview();
        if wanted == Some(true) && !engine.now().playing {
            self.play_preview(&engine);
        } else if !engine.now().playing {
            self.show_playing(false);
        }
        self.preview_frame();
        self.fetch_next();
        true
    }

    /// For what is heard, or for the audio that comes into use now.
    fn send_controls(&self, engine: &Engine, coming: bool) {
        self.previews().with(|open| {
            let shown = if coming {
                open.newest()
            } else {
                open.shown.as_ref()
            };
            let Some(shown) = shown else { return };
            for (index, side) in [Side::From, Side::To].into_iter().enumerate() {
                let bars = open.controls.bars(index, &shown.plan);
                let on = open.controls.looping[index]
                    && [&shown.plan.from, &shown.plan.to][index].bars_after > 0;
                engine.set_loop(side, on.then_some(bars));
            }
            engine.nudge(open.controls.nudge);
            engine.crossfade(open.controls.by_hand);
        });
    }

    /// The engine, once it has the audio of what shows.
    fn preview_ready(&self) -> Option<Rc<Engine>> {
        let heard = self.previews().with(|open| open.heard);
        self.previews()
            .engine
            .borrow()
            .clone()
            .filter(|_| heard == Some(true))
    }

    fn toggle_preview(&self) {
        let playing = self
            .ui()
            .is_some_and(|ui| ui.global::<View>().get_playing());
        let Some(engine) = self.preview_ready() else {
            let again = self.previews().with(|open| {
                // It starts as soon as it can, or not after all.
                let coming = open.planning || open.underway();
                open.wanted = open.lost.is_none() && !(coming && open.wanted);
                open.wanted && !coming
            });
            if again == Some(true) {
                self.plan_preview(Duration::ZERO);
            }
            return;
        };
        if playing {
            engine.pause();
            self.previews().with(|open| open.wanted = false);
            self.show_playing(false);
            self.preview_frame();
        } else {
            self.play_preview(&engine);
        }
    }

    fn play_preview(&self, engine: &Engine) {
        match engine.play() {
            Ok(()) => {
                // Should it fail again, it is said again.
                self.previews()
                    .with(|open| open.note.take_if(|note| note.1));
                self.render_preview();
                self.show_playing(true);
            }
            Err(error) => self.output_fails(&format!("{error:#}")),
        }
    }

    fn silence(&self) {
        if let Some(engine) = self.previews().engine.borrow().as_ref() {
            engine.pause();
        }
        self.show_playing(false);
    }

    fn show_playing(&self, playing: bool) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        view.set_playing(playing);
        if let Some(playback) = self.playback() {
            let (from, to) = (view.get_from().title, view.get_to().title);
            let words = format!("{from} → {to}");
            let (total, t) = (view.get_total().into(), view.get_t().into());
            playback.show_preview(Some((&words, "Transition preview", total, t, playing)));
        }
    }

    /// Moves the heads. Nothing else changes with time.
    fn preview_frame(&self) {
        let (Some(engine), Some(ui)) = (self.preview_ready(), self.ui()) else {
            return;
        };
        let now = engine.now();
        let view = ui.global::<View>();
        self.previews().with(|open| {
            let Some(shown) = &open.shown else { return };
            view.set_t(now.t as f32);
            view.set_from_head(Lane::of(&shown.plan, false).t(now.from) as f32);
            let incoming = Lane::of(&shown.plan, true).nudged(open.controls.nudge);
            view.set_to_head(incoming.t(now.to) as f32);
            if open.controls.by_hand.is_none() {
                view.set_fade(now.fade);
            }
            let clock = super::playback::clock_text(now.t);
            if view.get_clock() != clock.as_str() {
                view.set_clock(clock.into());
            }
        });
    }

    fn preview_ended(&self) {
        // Said of a pair that is no longer the one.
        if self
            .preview_ready()
            .is_none_or(|engine| engine.now().playing)
        {
            return;
        }
        let more = self.previews().with(|open| {
            let tour = open.tour.as_ref()?;
            let more = tour.at + 1 < tour.pairs.len();
            if !more {
                open.note = Some((tour.end(), false));
            }
            Some(more && !open.trying)
        });
        if more == Some(Some(true)) {
            self.show_transition(1, true);
        } else {
            self.show_playing(false);
            self.render_preview();
        }
    }
}

// Highlights

impl Controller {
    fn step_preview(&self, by: i32) {
        let playing = self
            .ui()
            .is_some_and(|ui| ui.global::<View>().get_playing());
        let wanted = self.previews().with(|open| open.wanted) == Some(true);
        self.show_transition(by, playing || wanted);
    }

    fn show_transition(&self, by: i32, play: bool) {
        let kept = self.previews().kept.get();
        let next = self.previews().with(|open| {
            let at = open.beside(by)?;
            let tour = open.tour.as_mut()?;
            let pair = tour.pairs[at].clone();
            tour.at = at;
            tour.step = by;
            let next = open.next.take().filter(|next| next.at == at);
            open.enter(&pair);
            open.wanted = play;
            Some(next.filter(|next| next.answer.payload == open.payload(kept)))
        });
        let Some(Some(next)) = next else { return };
        self.settle_waves();
        self.name_pair();
        self.render_tries();
        match next {
            Some(next) => {
                // Answers to earlier questions are not about this pair.
                let id = self.previews().next_id();
                self.previews().with(|open| open.asked = id);
                self.take_preview(next.id, next.answer, true);
            }
            None => {
                self.silence();
                self.plan_preview(Duration::ZERO);
            }
        }
    }

    /// Goes on without a transition that cannot be played.
    fn skip_transition(&self) {
        let step = self.previews().with(|open| {
            let tour = open.tour.as_mut()?;
            let slot = tour.pairs.get(tour.at)?.slot.clone();
            tour.skipped.insert(slot);
            let at = tour.at.checked_add_signed(tour.step as isize);
            let more = at.is_some_and(|at| at < tour.pairs.len());
            if !more && tour.step > 0 {
                open.note = Some((tour.end(), false));
            }
            more.then_some(tour.step)
        });
        if let Some(Some(step)) = step {
            self.show_transition(step, true);
            self.previews().with(|open| {
                let skipped = open.tour.as_ref().map_or(0, |tour| tour.skipped.len());
                open.note = Some((words::skipped(skipped), false));
            });
        }
        self.render_preview();
    }

    /// Makes the next transition ready, so that little silence lies between them.
    fn fetch_next(&self) {
        let previews = self.previews();
        let kept = previews.kept.get();
        let ticket = previews.next_id();
        let ask = previews.with(|open| {
            let tour = open
                .tour
                .as_ref()
                .filter(|_| open.fetching.is_none() && !open.trying)?;
            let at = tour.at + 1;
            let pair = tour.pairs.get(at)?;
            let ids = [pair.from.clone(), pair.to.clone()];
            let payload = payload(&ids, &Controls::default(), kept);
            let next = open.next.as_ref();
            if next.is_some_and(|next| next.at == at && next.answer.payload == payload) {
                return None;
            }
            open.fetching = Some(ticket);
            // What comes in now goes out then.
            let known = open.known[1].clone().filter(|_| open.ids[1] == ids[0]);
            Some((at, ids, payload, [known, None]))
        });
        let Some(Some((at, ids, payload, known))) = ask else {
            return;
        };
        let listed = self.listed(&ids);
        let question = self.question(ids, payload, known);
        self.answer_question(question, move |this, result| {
            let id = this.previews().next_id();
            let engine = this.previews().engine.borrow().clone();
            this.previews().with(|open| {
                if open.fetching != Some(ticket) {
                    return;
                }
                open.fetching = None;
                // Why it cannot be played is said when it is its turn.
                let (Ok(answer), Some(engine)) = (result, engine) else {
                    return;
                };
                let next = Next {
                    at,
                    id,
                    answer,
                    listed,
                };
                let wanted = open.tour.as_ref().is_some_and(|tour| {
                    tour.at + 1 == at && tour.pairs.get(at).is_some_and(|pair| next.is_of(pair))
                });
                if !wanted {
                    return;
                }
                let answer = &next.answer;
                engine.prefetch(
                    id,
                    Request {
                        from: answer.facts[0].path.clone(),
                        to: answer.facts[1].path.clone(),
                        plan: answer.plan.clone(),
                    },
                );
                open.next = Some(next);
            });
        });
    }
}

// The controls

impl Controller {
    /// A control the engine follows at once.
    fn change_controls(&self, change: impl FnOnce(&mut Controls)) {
        self.previews().with(|open| change(&mut open.controls));
        if let Some(engine) = self.preview_ready() {
            self.send_controls(&engine, false);
        }
        self.render_preview();
        self.preview_frame();
        // Paused, there is no later frame that shows the heads where they went.
        let this = self.clone();
        self.previews()
            .settled
            .start(TimerMode::SingleShot, SETTLED, move || this.preview_frame());
    }

    fn shift_key(&self, shift: i32) {
        self.previews()
            .with(|open| open.controls.semitones = shift.clamp(-MAX_SHIFT, MAX_SHIFT));
        self.plan_preview(PAUSE);
    }

    /// Moves the mix point of a side. The wave is there at once, the plan follows.
    fn move_mix(&self, side: usize, to: impl FnOnce(&Facts, f64, f64) -> f64) {
        let moved = self.previews().with(|open| {
            let plan = &open.shown.as_ref()?.plan;
            let facts = open.known[side].as_ref()?;
            let planned = [&plan.from, &plan.to][side];
            let from = open.controls.anchors[side].unwrap_or(planned.anchor);
            // A second has to be left to hear.
            let last = (facts.duration - 1.0).max(0.0);
            let at = to(facts, from, planned.bar_seconds).clamp(0.0, last);
            open.controls.anchors[side] = Some(at);
            Some(())
        });
        if moved == Some(Some(())) {
            self.settle_waves();
            self.plan_preview(PAUSE);
        }
    }

    fn save_mix_loop(&self, side: usize) {
        let ask = self.previews().with(|open| {
            // A point that was moved is not what the plan and the loop go by yet.
            let ready = !open.saving && open.shift(side) == 0.0;
            let plan = &open.shown.as_ref().filter(|_| ready)?.plan;
            let bars = open.controls.bars(side, plan);
            let start = [&plan.from, &plan.to][side].anchor;
            let name = title(&open.listed[side]).to_owned();
            open.saving = true;
            Some((
                json!({"trackId": open.ids[side], "start": start, "bars": bars,
                    "name": if side == 0 { "Mix out" } else { "Mix in" }}),
                name,
            ))
        });
        let Some(Some((payload, name))) = ask else {
            return;
        };
        self.render_preview();
        let (this, opened) = (self.clone(), self.previews().opened.get());
        let queued = self.jobs().submit(
            move |backend| backend.run("saveTransitionLoop", payload),
            move |result| {
                if result.is_ok() {
                    // The table, the deck and the marks here take it in with the library.
                    this.refresh();
                }
                let note = match result {
                    Ok(reply) => (words::loop_saved(&reply, &name), false),
                    Err(error) => (format!("{error:#}"), true),
                };
                if this.previews().opened.get() == opened {
                    this.end_saving(note);
                } else {
                    this.notice(&note.0, note.1);
                }
            },
        );
        if let Err(error) = queued {
            self.end_saving((format!("{error:#}"), true));
        }
    }

    fn end_saving(&self, note: (String, bool)) {
        self.previews().with(|open| {
            open.saving = false;
            open.note = Some(note);
        });
        self.render_preview();
    }
}

// Another track in its place

impl Controller {
    fn try_another(&self) {
        let ask = self.previews().with(|open| {
            open.trying = true;
            let known = !open.tries.is_empty();
            open.searching = !known;
            (!known).then(|| (open.goal.clone(), open.ids[0].clone(), open.place))
        });
        if let Some(ui) = self.ui() {
            ui.global::<View>().set_cursor(0);
        }
        self.render_preview();
        let Some(Some((goal, from, place))) = ask else {
            return;
        };
        // Both the sheet and the place in it that this is about.
        let about = (self.previews().opened.get(), place);
        let this = self.clone();
        // The rules used last, then what fits by them.
        let queued = self.jobs().submit(
            |backend| backend.run("suggestPresets", json!({})),
            move |result| {
                let options = match result {
                    Ok(presets) => SuggestOptions::from_json(&presets["last"]).to_json(),
                    Err(error) => return this.take_tries(about, Err(error)),
                };
                let mut payload = json!({"options": options, "limit": TRIES});
                let set = match goal {
                    Goal::Slot { set, slot, .. } => {
                        payload["slotId"] = json!(slot);
                        set
                    }
                    Goal::New { set, .. } => {
                        payload["at"] = json!("end");
                        set
                    }
                    Goal::Queue => {
                        payload["afterTrackId"] = json!(from);
                        let done = this.clone();
                        let queued = this.jobs().submit(
                            move |backend| backend.run("suggestSlot", payload),
                            move |result| done.take_tries(about, result),
                        );
                        if let Err(error) = queued {
                            this.take_tries(about, Err(error));
                        }
                        return;
                    }
                };
                this.ask_set(&set, "suggestSlot", payload, move |this, result| {
                    this.take_tries(about, result);
                });
            },
        );
        if let Err(error) = queued {
            self.take_tries(about, Err(error));
        }
    }

    fn take_tries(&self, (opened, place): (u64, u64), result: Result<Value>) {
        let same = self.previews().with(|open| open.place == place) == Some(true);
        if !same || self.previews().opened.get() != opened {
            return;
        }
        self.previews().with(|open| {
            open.searching = false;
            match result {
                Ok(answer) => {
                    open.tries = array(&answer["rows"]).to_vec();
                    open.list_note =
                        "Nothing fits here by the rules in Matches. Loosen them there.".into();
                }
                Err(error) => open.list_note = format!("{error:#}"),
            }
        });
        self.render_tries();
        self.render_preview();
        self.schedule_table_covers();
    }

    /// Puts a track of the list into the preview, or plays it there.
    fn try_row(&self, index: i32, play: bool) {
        let row = self.previews().with(|open| {
            let row = open.tries.get(usize::try_from(index).ok()?)?;
            let id = string(row, "trackId").to_owned();
            Some((open.ids[open.varies()] == id, id))
        });
        match row {
            Some(Some((true, _))) if play => self.toggle_preview(),
            Some(Some((false, id))) => self.vary_preview(id, play),
            _ => {}
        }
    }

    fn vary_preview(&self, id: String, play: bool) {
        let playing = self
            .ui()
            .is_some_and(|ui| ui.global::<View>().get_playing());
        self.previews().with(|open| {
            let mut ids = open.ids.clone();
            ids[open.varies()] = id;
            // The other side stays as it was set.
            let other = usize::from(open.outgoing);
            let kept = open.controls.anchors[other];
            let wanted = play || playing || open.wanted;
            open.go_to(ids);
            open.controls.anchors[other] = kept;
            open.wanted = wanted;
        });
        self.silence();
        self.settle_waves();
        self.name_pair();
        self.plan_preview(Duration::ZERO);
        self.schedule_table_covers();
    }

    /// The only thing here that changes a set or the queue.
    fn put_previewed(&self) {
        let put = self.previews().with(|open| {
            let side = open.varies();
            if open.saving || open.put_label().is_empty() {
                return None;
            }
            open.saving = open.goal != Goal::Queue;
            open.putting = open.saving;
            let name = title(&open.listed[side]).to_owned();
            Some((open.goal.clone(), open.ids[side].clone(), name, open.place))
        });
        let Some(Some((goal, track, name, about))) = put else {
            return;
        };
        let opened = self.previews().opened.get();
        let asked = goal.clone();
        let (set, payload, place) = match goal {
            Goal::Queue => {
                let note = match self.mix_command(&track, "queue") {
                    Ok(()) => (format!("“{name}” is in the queue now."), false),
                    Err(error) => (format!("{error:#}"), true),
                };
                self.previews().with(|open| open.take_put(&track, !note.1));
                self.finish_put(note);
                return;
            }
            Goal::Slot {
                set,
                revision,
                slot,
                number,
            } => {
                let edit = json!({"op": "fill", "slotId": slot, "trackId": track,
                    "expectedRevision": revision});
                (set, edit, format!("slot {number}"))
            }
            Goal::New { set, revision, at } => {
                let edit = json!({"op": "insert", "at": at, "trackIds": [track],
                    "expectedRevision": revision});
                (set, edit, "a new slot".into())
            }
        };
        self.render_preview();
        self.change_shown_set(&set, "editSet", payload, move |this, result| {
            let note = match &result {
                Ok(_) => (
                    format!("“{name}” is in {place} now. {} in the set takes it back.", super::system::words("⌘Z")),
                    false,
                ),
                Err(error) => (format!("{error:#}"), true),
            };
            if this.previews().opened.get() != opened {
                return this.notice(&note.0, note.1);
            }
            let same = this.previews().with(|open| {
                open.saving = false;
                open.putting = false;
                let same = open.place == about;
                if let (true, Ok(set)) = (same, &result) {
                    if let Goal::New { at, .. } = &asked
                        && let Some(made) = Goal::made(set, at, &track)
                    {
                        // From now on it is a slot like any other.
                        open.goal = made;
                    }
                    open.take_put(&track, true);
                }
                same
            });
            match &result {
                Ok(set) => this.follow_set(set),
                // Perhaps it is another one by now.
                Err(_) => this.read_preview_set(true),
            }
            if same == Some(true) {
                this.finish_put(note);
            } else {
                // It was about a pair that has left the sheet.
                this.render_preview();
                this.notice(&note.0, note.1);
            }
        });
    }

    fn finish_put(&self, note: (String, bool)) {
        self.previews().with(|open| {
            if open.lost.is_none() {
                open.note = Some(note);
            }
        });
        self.render_preview();
        self.button_goes();
    }
}

// Showing

impl Controller {
    fn cover_of(&self, id: &str) -> Option<Image> {
        let state = self.state().borrow();
        self.table().cached_cover(state.catalog.track(id)?)
    }

    fn mix_side(&self, open: &Sheet, side: usize) -> MixSide {
        let incoming = side == 1;
        let cover = self.cover_of(&open.ids[side]);
        let mut shown = MixSide {
            has_cover: cover.is_some(),
            cover: cover.unwrap_or_default(),
            loop_bars: LOOP_BARS as i32,
            ..words::track(&open.listed[side], incoming)
        };
        let Some(plan) = &open.shown else {
            return shown;
        };
        let Shown {
            plan,
            pictures,
            waves,
            vocals_known,
            ..
        } = plan;
        let track = [&plan.from, &plan.to][side];
        shown.point = super::playback::clock_text(track.anchor).into();
        shown.label = words::label(&track.label).into();
        shown.wave_spoken = words::wave(plan, incoming, vocals_known[side], incoming).into();
        shown.note = if vocals_known[side] {
            ""
        } else {
            "Vocals not known"
        }
        .into();
        shown.no_wave = !waves[side];
        if let Some((image, at, span)) = &pictures[side] {
            shown.picture = image.clone();
            shown.picture_at = *at as f32;
            shown.picture_span = *span as f32;
        }
        let rate = if incoming { plan.rate } else { 1.0 };
        shown.bar = (track.bar_seconds / rate) as f32;
        shown.loop_most = track.bars_after as i32;
        shown.loop_bars = open.controls.bars(side, plan) as i32;
        shown.looping = open.controls.looping[side] && track.bars_after > 0;
        let end = track.loop_ends.get(shown.loop_bars as usize - 1);
        shown.loop_span = end.map_or(0.0, |end| (end - track.anchor) / rate) as f32;
        shown.moved = open.shift(side) != 0.0;
        if incoming {
            shown.offset = open.controls.nudge as f32 / 1000.0;
        }
        if incoming && plan.semitones != 0 && plan.semitones == open.controls.semitones {
            shown.key_after = plan.key_after.as_str().into();
        }
        shown
    }

    fn render_preview(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let kept = self.previews().kept.get();
        let open = self.previews().open.borrow();
        let Some(open) = open.as_ref() else { return };
        view.set_from(self.mix_side(open, 0));
        view.set_to(self.mix_side(open, 1));
        view.set_title(open.title().into());
        view.set_tour(open.tour.is_some());
        view.set_has_previous(open.beside(-1).is_some());
        view.set_has_next(open.beside(1).is_some());
        view.set_gone(open.lost.is_some());
        view.set_ready(open.shown.is_some() && open.lost.is_none());
        let mut warnings = String::new();
        if let Some(Shown {
            plan,
            reason,
            marks,
            ..
        }) = &open.shown
        {
            let slots = open.tour.as_ref().filter(|_| !open.trying);
            let slots = slots.map(|tour| tour.pairs[tour.at].number);
            view.set_sentence(words::sentence(reason, slots).into());
            view.set_clock_end(super::playback::clock_text(plan.total).into());
            view.set_sync_tip(words::sync(plan, kept.sync).into());
            let scale = f64::from(ui.window().scale_factor());
            let room = f64::from(self.previews().size.get().0) / scale;
            let labels = [0, 1].map(|side| {
                let shown = [view.get_from(), view.get_to()][side].clone();
                let point = format!("{} {}", ["Mix out", "Mix in"][side], shown.point);
                let (lead, total) = (plan.lead, plan.total);
                words::labels(&marks[side], lead, total, room, &point, &shown.note)
            });
            let [from, to] = labels;
            view.set_from_labels(refill(view.get_from_labels(), from));
            view.set_to_labels(refill(view.get_to_labels(), to));
            view.set_lead(plan.lead as f32);
            view.set_overlap(plan.overlap as f32);
            view.set_total(plan.total as f32);
            view.set_from_marks(refill(view.get_from_marks(), marks[0].clone()));
            view.set_to_marks(refill(view.get_to_marks(), marks[1].clone()));
            let match_key = words::match_key(plan).map(|(_, label)| label);
            view.set_match_key_label(match_key.unwrap_or_default().into());
            view.set_unsynced(kept.sync && !plan.synced);
            warnings = words::warnings(plan);
        } else {
            view.set_sentence("".into());
            view.set_sync_tip("".into());
            view.set_clock_end("".into());
            view.set_from_labels(refill(view.get_from_labels(), Vec::new()));
            view.set_to_labels(refill(view.get_to_labels(), Vec::new()));
            view.set_match_key_label("".into());
            view.set_unsynced(false);
            view.set_clock("0:00".into());
            view.set_t(0.0);
        }
        view.set_overlap_bars(kept.overlap as i32);
        view.set_sync(kept.sync);
        view.set_semitones(open.controls.semitones);
        let to = view.get_to();
        let key = words::shifted_key(&to.key, &to.key_after, open.controls.semitones);
        view.set_shifted_key(key.into());
        view.set_nudge(open.controls.nudge);
        view.set_by_hand(open.controls.by_hand.is_some());
        let (note, error) = open.note.clone().unwrap_or((warnings, false));
        view.set_note(note.into());
        view.set_note_is_error(error);
        view.set_said(open.said.as_str().into());

        let varied = &open.ids[open.varies()];
        view.set_can_try(open.lost.is_none());
        view.set_try_outgoing(open.outgoing);
        view.set_trying(open.trying);
        view.set_searching(open.searching);
        view.set_list_note(open.list_note.as_str().into());
        view.set_chosen(varied.as_str().into());
        view.set_put_label(open.put_label().into());
        let state = self.state().borrow();
        let back = state
            .catalog
            .track(&open.original)
            .filter(|_| open.original != *varied && open.lost.is_none())
            .map(|track| format!("Back to {}", title(track)));
        view.set_back_label(back.unwrap_or_default().into());
        view.set_saving(open.saving);
    }

    fn render_tries(&self) {
        let rows = self.previews().with(|open| {
            let in_set = open.goal != Goal::Queue;
            let rows = open.tries.iter().map(|row| {
                let cover = self.cover_of(string(row, "trackId"));
                SuggestRow {
                    has_cover: cover.is_some(),
                    cover: cover.unwrap_or_default(),
                    ..super::suggest::match_row(row, in_set)
                }
            });
            rows.collect()
        });
        if let Some(rows) = rows {
            refill(self.previews().rows.clone().into(), rows);
        }
    }

    /// Covers that were decoded, or let go of.
    pub(super) fn update_preview_covers(&self, tracks: &HashSet<String>) {
        let about = self.previews().cover_ids();
        if about.iter().any(|id| tracks.contains(id)) {
            self.render_tries();
            self.render_preview();
        }
    }

    /// A plan or audio is still to come. For the smoke test.
    #[cfg(debug_assertions)]
    pub(super) fn preview_waits(&self) -> bool {
        let waits = |open: &mut Sheet| open.planning || open.sending || open.underway();
        self.previews().with(waits) == Some(true)
    }

    /// Nothing is asked or about to be, and the audio is there. For the smoke test.
    #[cfg(debug_assertions)]
    pub(super) fn preview_idle(&self) -> bool {
        self.previews().with(|open| {
            let asking = open.planning || open.sending || open.searching;
            open.heard && !asking && !open.underway()
        }) == Some(true)
    }
}
