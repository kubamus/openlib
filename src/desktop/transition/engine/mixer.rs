//! Mixes the two prepared sides, frame by frame. `render` runs in the audio callback: it
//! never allocates, frees, locks or waits. Everything here counts frames of 44.1 kHz.

use std::{
    f32::consts::FRAC_PI_2,
    mem, ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU32, AtomicU64, Ordering, fence},
    },
};

use openlib::Region;

pub(super) const RATE: f64 = Region::RATE as f64;
/// How long one place in a track takes to turn into another.
const BLEND: i64 = 220;
/// How long the sound takes to come and go.
const RAMP: i64 = 132;
/// How long the crossfader takes from one end to the other at the least.
const FADE_SWEEP: f32 = 1323.0;
const VOLUME_SWEEP: f32 = 882.0;
/// Two full tracks in the middle of the crossfade just reach the top.
const HEADROOM: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// Louder peaks are rounded off from here.
const KNEE: f32 = 0.9;
const NUDGE_LIMIT: i32 = 500;

/// One track, ready to be mixed.
pub(super) struct Deck {
    /// The audio and, if it was changed, the version to play.
    pub(super) original: Arc<Region>,
    pub(super) changed: Option<Arc<Region>>,
    /// Seconds of the track in one second of playing.
    pub(super) rate: f64,
    /// The frame of the anchor.
    pub(super) anchor: i64,
    /// How many frames loops of 1, 2, 3… bars last, and there are no longer ones. Where the
    /// file turns out shorter than its loop, the rest is silent.
    pub(super) loops: Vec<f64>,
}

impl Deck {
    pub(super) fn audio(&self) -> &Region {
        self.changed.as_ref().unwrap_or(&self.original)
    }

    fn length(&self) -> i64 {
        self.audio().left.len() as i64
    }

    /// The time in the track.
    fn seconds(&self, frame: i64) -> f64 {
        self.original.start + frame.clamp(0, self.length()) as f64 / RATE * self.rate
    }

    #[inline]
    fn sample(&self, frame: i64) -> [f32; 2] {
        let audio = self.audio();
        let Some(index) = usize::try_from(frame).ok() else {
            return [0.0; 2];
        };
        let (Some(left), Some(right)) = (audio.left.get(index), audio.right.get(index)) else {
            return [0.0; 2];
        };
        // The cut ends of the region, but not the beginning of the track itself.
        let mut edge = self.length() - frame;
        if audio.start > 0.0 {
            edge = edge.min(frame + 1);
        }
        let gain = if edge < RAMP {
            edge as f32 / RAMP as f32
        } else {
            1.0
        };
        [left * gain, right * gain]
    }

    fn turn(&self, bars: u32) -> Option<Loop> {
        let bars = self.fitting(bars);
        let period = *self.loops.get((bars as usize).checked_sub(1)?)?;
        Some(Loop {
            // The blend ends on the anchor, so that its first beat keeps its edge.
            start: self.anchor - BLEND,
            period,
            bars,
            turns: 0,
        })
    }

    fn fitting(&self, bars: u32) -> u32 {
        bars.min(self.loops.len() as u32)
    }
}

/// A transition, ready to be played.
pub(super) struct Prepared {
    /// Outgoing and incoming.
    pub(super) decks: [Deck; 2],
    pub(super) lead: i64,
    pub(super) overlap: i64,
    pub(super) tail: i64,
}

impl Prepared {
    pub(super) fn total(&self) -> i64 {
        self.lead + self.overlap + self.tail
    }

    /// The nearest moment that can be played. Loops have no end.
    fn within(&self, t: i64, bars: [u32; 2]) -> i64 {
        let endless = (0..2).any(|side| self.decks[side].fitting(bars[side]) > 0);
        t.clamp(0, if endless { i64::MAX } else { self.total() })
    }

    /// The crossfader's own way, at `t`.
    fn fade(&self, t: i64) -> f32 {
        let done = (t - self.lead) as f32 / self.overlap.max(1) as f32;
        done.clamp(0.0, 1.0)
    }

    /// Where a side is at `t` if nobody looped since the anchor, or looped all the time.
    fn head(&self, side: usize, t: i64, nudge: i64, bars: u32) -> (i64, Option<Loop>) {
        let deck = &self.decks[side];
        let mut elapsed = t - self.lead;
        if side == 1 {
            // The incoming track waits at its entry.
            elapsed = elapsed.max(-BLEND) - nudge;
        }
        let frame = deck.anchor + elapsed;
        match deck.turn(bars) {
            Some(turn) => {
                let (frame, turn) = turn.hold(frame, false);
                (frame, Some(turn))
            }
            None => (frame, None),
        }
    }
}

/// A loop whose turns may last a fraction of a frame more or less, so that hundreds of them
/// still end where the music does.
#[derive(Clone, Copy)]
struct Loop {
    start: i64,
    period: f64,
    bars: u32,
    turns: i64,
}

impl Loop {
    /// Frames in so many turns.
    fn edge(&self, turns: i64) -> i64 {
        (turns as f64 * self.period).round() as i64
    }

    fn end(&self) -> i64 {
        self.start + self.edge(self.turns + 1) - self.edge(self.turns)
    }

    /// Brings a frame past the end back in and, if it was `inside` before, also one that
    /// comes before the start.
    fn hold(mut self, frame: i64, inside: bool) -> (i64, Self) {
        if frame < self.end() && (frame >= self.start || !inside) {
            return (frame, self);
        }
        // Counted from the first turn, however many there were.
        let passed = frame - self.start + self.edge(self.turns);
        self.turns = (passed as f64 / self.period).floor() as i64;
        // The ends of the turns are rounded.
        if passed >= self.edge(self.turns + 1) {
            self.turns += 1;
        } else if passed < self.edge(self.turns) {
            self.turns -= 1;
        }
        (self.start + passed - self.edge(self.turns), self)
    }
}

/// A place in one track, and the places it just left, which are fading out.
#[derive(Clone, Copy, Default)]
struct Head {
    frame: i64,
    gain: f32,
    leaving: [(i64, f32); 3],
    turn: Option<Loop>,
}

impl Head {
    fn at((frame, turn): (i64, Option<Loop>), gain: f32) -> Self {
        Self {
            frame,
            gain,
            turn,
            ..Self::default()
        }
    }

    fn blending(&self) -> bool {
        self.leaving.iter().any(|(_, gain)| *gain > 0.0)
    }

    fn jump(&mut self, frame: i64) {
        if frame == self.frame {
            return;
        }
        // A nudge waits for the last blend and a loop is longer than one, so one is free.
        if let Some(free) = self.leaving.iter_mut().find(|(_, gain)| *gain <= 0.0) {
            *free = (self.frame, self.gain);
        }
        self.frame = frame;
        self.gain = 0.0;
    }

    fn next(&mut self, deck: &Deck) -> [f32; 2] {
        if let Some(turn) = self.turn
            && self.frame >= turn.end()
        {
            let (frame, turn) = turn.hold(self.frame, false);
            self.turn = Some(turn);
            self.jump(frame);
        }
        const STEP: f32 = 1.0 / BLEND as f32;
        self.gain = (self.gain + STEP).min(1.0);
        let mut sum = deck.sample(self.frame).map(|sample| sample * self.gain);
        self.frame += 1;
        for (frame, gain) in &mut self.leaving {
            if *gain > 0.0 {
                *gain = (*gain - STEP).max(0.0);
                let [left, right] = deck.sample(*frame);
                sum[0] += left * *gain;
                sum[1] += right * *gain;
                *frame += 1;
            }
        }
        sum
    }
}

/// A jump to `at`, in a new pair if there is one. The interface makes them, the mixer takes
/// them and leaves them, with the pair it no longer needs, to be freed elsewhere.
pub(super) struct Cue {
    pub(super) pair: Option<Arc<Prepared>>,
    pub(super) at: i64,
    pub(super) serial: u64,
    next: *mut Cue,
}

/// What the mixer was doing at one moment. Seconds, except for `frames`.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(super) struct Moment {
    pub(super) serial: u64,
    /// The device's time for the first frame.
    pub(super) host: f64,
    pub(super) frames: u32,
    pub(super) t: f64,
    /// Where the heads are, and how fast they move.
    pub(super) heads: [f64; 2],
    pub(super) rates: [f64; 2],
    pub(super) fade: f32,
}

/// `Moment` as plain numbers, with a counter that is odd while they are written.
#[derive(Default)]
struct Slot {
    version: AtomicU32,
    values: [AtomicU64; 9],
}

impl Slot {
    fn write(&self, moment: &Moment) {
        let values = [
            moment.serial,
            moment.host.to_bits(),
            u64::from(moment.frames),
            moment.t.to_bits(),
            moment.heads[0].to_bits(),
            moment.heads[1].to_bits(),
            moment.rates[0].to_bits(),
            moment.rates[1].to_bits(),
            u64::from(moment.fade.to_bits()),
        ];
        let version = self.version.load(Ordering::Relaxed);
        self.version
            .store(version.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        for (slot, value) in self.values.iter().zip(values) {
            slot.store(value, Ordering::Relaxed);
        }
        self.version
            .store(version.wrapping_add(2), Ordering::Release);
    }

    fn read(&self) -> Option<Moment> {
        let version = self.version.load(Ordering::Acquire);
        let values: [u64; 9] =
            std::array::from_fn(|index| self.values[index].load(Ordering::Relaxed));
        fence(Ordering::Acquire);
        (version != 0
            && version.is_multiple_of(2)
            && version == self.version.load(Ordering::Relaxed))
        .then(|| Moment {
            serial: values[0],
            host: f64::from_bits(values[1]),
            frames: values[2] as u32,
            t: f64::from_bits(values[3]),
            heads: [f64::from_bits(values[4]), f64::from_bits(values[5])],
            rates: [f64::from_bits(values[6]), f64::from_bits(values[7])],
            fade: f32::from_bits(values[8] as u32),
        })
    }
}

/// Long enough for the delay of wireless headphones.
const MOMENTS: usize = 256;

/// What the interface asks for, and what the mixer tells.
pub(super) struct Controls {
    /// The session of the engine that plays, 0 for none.
    pub(super) play: AtomicU64,
    /// The mixer reached the end: news to pass on, and what `play` has to know.
    pub(super) ended: AtomicBool,
    pub(super) finished: AtomicBool,
    loops: [AtomicU32; 2],
    /// Milliseconds.
    nudge: AtomicI32,
    /// Not a number while the crossfader moves by itself.
    by_hand: AtomicU32,
    volume: AtomicU32,
    incoming: AtomicPtr<Cue>,
    retired: AtomicPtr<Cue>,
    moments: [Slot; MOMENTS],
    written: AtomicU64,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            play: AtomicU64::new(0),
            ended: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            loops: Default::default(),
            nudge: AtomicI32::new(0),
            by_hand: AtomicU32::new(f32::NAN.to_bits()),
            volume: AtomicU32::new(1.0_f32.to_bits()),
            incoming: AtomicPtr::default(),
            retired: AtomicPtr::default(),
            moments: std::array::from_fn(|_| Slot::default()),
            written: AtomicU64::new(0),
        }
    }
}

impl Controls {
    /// Stops what plays, if it is still that session. False if it was not.
    pub(super) fn stop(&self, session: u64) -> bool {
        let play = &self.play;
        session != 0
            && play
                .compare_exchange(session, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
    }

    /// Only one thread may send cues.
    pub(super) fn cue(&self, pair: Option<Arc<Prepared>>, at: i64, serial: u64) {
        let mut cue = Box::new(Cue {
            pair,
            at,
            serial,
            next: ptr::null_mut(),
        });
        let missed = self.incoming.swap(ptr::null_mut(), Ordering::Acquire);
        if !missed.is_null() {
            // SAFETY: made by `Box::into_raw` below, and taken out of the only place it was.
            let missed = unsafe { Box::from_raw(missed) };
            cue.pair = cue.pair.take().or(missed.pair);
        }
        self.incoming.store(Box::into_raw(cue), Ordering::Release);
    }

    /// Forgets a cue that the mixer has not taken.
    pub(super) fn withdraw(&self) {
        let missed = self.incoming.swap(ptr::null_mut(), Ordering::Acquire);
        if !missed.is_null() {
            // SAFETY: as in `cue`.
            drop(unsafe { Box::from_raw(missed) });
        }
    }

    /// Frees what the mixer is done with. Never call this in the audio callback.
    pub(super) fn sweep(&self) {
        let mut next = self.retired.swap(ptr::null_mut(), Ordering::Acquire);
        while !next.is_null() {
            // SAFETY: the mixer put it here and forgot it, and the swap took the whole list.
            let cue = unsafe { Box::from_raw(next) };
            next = cue.next;
        }
    }

    pub(super) fn set_loop(&self, side: usize, bars: u32) {
        self.loops[side].store(bars, Ordering::Relaxed);
    }

    pub(super) fn set_nudge(&self, millis: i32) {
        let millis = millis.clamp(-NUDGE_LIMIT, NUDGE_LIMIT);
        self.nudge.store(millis, Ordering::Relaxed);
    }

    pub(super) fn set_fade(&self, by_hand: Option<f32>) {
        let fade = by_hand.map_or(f32::NAN, |fade| fade.clamp(0.0, 1.0));
        self.by_hand.store(fade.to_bits(), Ordering::Relaxed);
    }

    pub(super) fn set_volume(&self, volume: f32) {
        let volume = if volume.is_finite() { volume } else { 0.0 };
        self.volume
            .store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    fn loop_bars(&self, side: usize) -> u32 {
        self.loops[side].load(Ordering::Relaxed)
    }

    fn nudge_frames(&self) -> i64 {
        i64::from(self.nudge.load(Ordering::Relaxed)) * i64::from(Region::RATE) / 1000
    }

    fn fade_by_hand(&self) -> Option<f32> {
        Some(f32::from_bits(self.by_hand.load(Ordering::Relaxed))).filter(|fade| !fade.is_nan())
    }

    fn volume(&self) -> f32 {
        f32::from_bits(self.volume.load(Ordering::Relaxed))
    }

    fn publish(&self, moment: &Moment) {
        let count = self.written.load(Ordering::Relaxed);
        self.moments[count as usize % MOMENTS].write(moment);
        self.written.store(count + 1, Ordering::Release);
    }

    /// What is heard at `host`, by the newest account of it.
    pub(super) fn heard(&self, host: f64) -> Option<Moment> {
        let count = self.written.load(Ordering::Acquire);
        let mut oldest = None;
        for index in (count.saturating_sub(MOMENTS as u64 - 8)..count).rev() {
            let Some(mut moment) = self.moments[index as usize % MOMENTS].read() else {
                break;
            };
            if moment.host <= host {
                let elapsed = (host - moment.host).min(f64::from(moment.frames) / RATE);
                moment.t += elapsed;
                for (head, rate) in moment.heads.iter_mut().zip(moment.rates) {
                    *head += elapsed * rate;
                }
                return Some(moment);
            }
            oldest = Some(moment);
        }
        oldest
    }

    /// What will be heard at `t` of a pair that the mixer has not reached yet.
    pub(super) fn expected(&self, pair: &Prepared, t: i64) -> Moment {
        let bars = [0, 1].map(|side| self.loop_bars(side));
        let t = pair.within(t, bars);
        let heads = [0, 1].map(|side| {
            let (frame, _) = pair.head(side, t, self.nudge_frames(), bars[side]);
            pair.decks[side].seconds(frame)
        });
        Moment {
            t: t as f64 / RATE,
            heads,
            fade: self.fade_by_hand().unwrap_or_else(|| pair.fade(t)),
            ..Moment::default()
        }
    }
}

impl Drop for Controls {
    fn drop(&mut self) {
        self.withdraw();
        self.sweep();
    }
}

/// Owned by the audio callback while the device runs.
pub(super) struct Mixer {
    controls: Arc<Controls>,
    pair: Option<Arc<Prepared>>,
    /// The next cue, once the sound has faded out. A pointer, because the callback may not
    /// free it.
    waiting: *mut Cue,
    serial: u64,
    t: i64,
    /// Where it ends if nothing loops.
    stop: i64,
    heads: [Head; 2],
    nudge: i64,
    fade: f32,
    volume: f32,
    /// The master ramp, from 0 to `RAMP`.
    level: i64,
}

// SAFETY: `waiting` is owned like a box.
unsafe impl Send for Mixer {}

impl Mixer {
    pub(super) fn new(controls: Arc<Controls>) -> Self {
        Self {
            controls,
            pair: None,
            waiting: ptr::null_mut(),
            serial: 0,
            t: 0,
            stop: 0,
            heads: Default::default(),
            nudge: 0,
            fade: 0.0,
            volume: 0.0,
            level: 0,
        }
    }

    /// Fills both sides, of the same length, for the device time `host` in seconds.
    pub(super) fn render(&mut self, left: &mut [f32], right: &mut [f32], host: f64) {
        self.receive();
        let session = self.controls.play.load(Ordering::Acquire);
        let mut play = session != 0;
        let count = left.len().min(right.len());
        if self.level > 0 {
            self.follow();
        }
        let mut done = 0;
        let mut told = false;
        while done < count {
            let at = host + done as f64 / RATE;
            let wanted = play && self.waiting.is_null() && self.pair.is_some();
            if self.level == 0 {
                let before = self.serial;
                self.rest();
                if !play || self.pair.is_none() {
                    self.tell(at, (count - done) as u32, false);
                    break;
                }
                told &= before == self.serial;
            }
            if !told {
                self.tell(at, (count - done) as u32, true);
                told = true;
            }
            let Some(pair) = self.pair.take() else { break };
            let left_to_play = self.remaining(&pair);
            let rising = (wanted || self.level == 0) && left_to_play > RAMP;
            self.level = (self.level + if rising { 1 } else { -1 }).clamp(0, RAMP);
            let [l, r] = self.frame(&pair);
            left[done] = l;
            right[done] = r;
            self.pair = Some(pair);
            done += 1;
            if self.level == 0 && left_to_play <= RAMP && self.waiting.is_null() {
                self.t += (left_to_play - 1).max(0);
                play = false;
                // Only if it was not stopped or started over meanwhile.
                self.controls.finished.store(true, Ordering::Release);
                if self.controls.stop(session) {
                    self.controls.ended.store(true, Ordering::Release);
                }
            }
        }
        left[done..].fill(0.0);
        right[done..].fill(0.0);
    }

    /// Takes what was asked for while nothing plays and no device calls `render`.
    pub(super) fn settle(&mut self, host: f64) {
        self.receive();
        self.level = 0;
        self.rest();
        self.tell(host, 0, false);
    }

    /// Gives up the pair and any cue from before `serial`, but nothing newer. Not for the audio
    /// callback.
    pub(super) fn clear(&mut self, serial: u64) {
        self.receive();
        // SAFETY: a waiting cue belongs to the mixer.
        if !self.waiting.is_null() && unsafe { (*self.waiting).serial } < serial {
            self.discard();
        }
        if self.serial < serial {
            self.pair = None;
            self.level = 0;
            self.t = 0;
        }
    }

    fn receive(&mut self) {
        let cue = self
            .controls
            .incoming
            .swap(ptr::null_mut(), Ordering::Acquire);
        if cue.is_null() {
            return;
        }
        if !self.waiting.is_null() {
            // SAFETY: both were made by `Controls::cue` and belong to the mixer now.
            unsafe {
                if (*cue).pair.is_none() {
                    mem::swap(&mut (*cue).pair, &mut (*self.waiting).pair);
                }
            }
            self.discard();
        }
        self.waiting = cue;
    }

    /// Hands the waiting cue over to be freed.
    fn discard(&mut self) {
        let cue = mem::replace(&mut self.waiting, ptr::null_mut());
        if cue.is_null() {
            return;
        }
        let retired = &self.controls.retired;
        let mut next = retired.load(Ordering::Relaxed);
        loop {
            // SAFETY: the cue belongs to the mixer until the exchange succeeds.
            unsafe { (*cue).next = next }
            match retired.compare_exchange_weak(next, cue, Ordering::Release, Ordering::Relaxed) {
                Ok(_) => return,
                Err(found) => next = found,
            }
        }
    }

    /// In silence everything changes at once.
    fn rest(&mut self) {
        let nudge = self.controls.nudge_frames();
        let bars = [0, 1].map(|side| self.controls.loop_bars(side));
        if !self.waiting.is_null() {
            // SAFETY: it belongs to the mixer.
            let cue = unsafe { &mut *self.waiting };
            if cue.pair.is_some() {
                mem::swap(&mut self.pair, &mut cue.pair);
            }
            self.serial = cue.serial;
            self.t = cue.at;
            self.discard();
            if let Some(pair) = &self.pair {
                self.t = pair.within(self.t, bars);
                self.stop = pair.total();
                self.nudge = nudge;
                self.heads =
                    [0, 1].map(|side| Head::at(pair.head(side, self.t, nudge, bars[side]), 1.0));
            }
        }
        self.silence();
        self.follow();
        self.silence();
        self.volume = self.controls.volume();
        if let Some(pair) = &self.pair {
            self.fade = self
                .controls
                .fade_by_hand()
                .unwrap_or_else(|| pair.fade(self.t));
        }
    }

    /// Ends all blends.
    fn silence(&mut self) {
        for head in &mut self.heads {
            head.gain = 1.0;
            head.leaving = Default::default();
        }
    }

    /// Applies a new nudge and new loops to the moving heads.
    fn follow(&mut self) {
        let Some(pair) = &self.pair else { return };
        let entered = self.entered(pair);
        let was_looping = self.heads.iter().any(|head| head.turn.is_some());
        for (side, (head, deck)) in self.heads.iter_mut().zip(&pair.decks).enumerate() {
            if head.blending() {
                continue;
            }
            let bars = deck.fitting(self.controls.loop_bars(side));
            if head.turn.map_or(0, |turn| turn.bars) != bars {
                head.turn = deck.turn(bars);
                if let Some(turn) = head.turn {
                    let (frame, turn) = turn.hold(head.frame, false);
                    head.turn = Some(turn);
                    head.jump(frame);
                }
            }
        }
        let nudge = self.controls.nudge_frames();
        let head = &mut self.heads[1];
        if nudge != self.nudge && !head.blending() {
            let mut frame = head.frame + self.nudge - nudge;
            if let Some(turn) = head.turn {
                let (held, turn) = turn.hold(frame, entered && head.frame >= turn.start);
                frame = held;
                head.turn = Some(turn);
            }
            head.jump(frame);
            self.nudge = nudge;
        }
        if !entered {
            head.leaving = Default::default();
        }
        if was_looping && self.heads.iter().all(|head| head.turn.is_none()) {
            // After a long loop the incoming track still gets its time alone.
            self.stop = pair.total().max(self.t + pair.tail);
        }
    }

    /// Frames until the end, without end while something loops.
    fn remaining(&self, pair: &Prepared) -> i64 {
        if self.heads.iter().any(|head| head.turn.is_some()) {
            return i64::MAX;
        }
        let mut remaining = self.stop - self.t;
        if self.entered(pair) {
            remaining = remaining.min(pair.decks[1].length() - self.heads[1].frame);
        }
        remaining
    }

    /// The incoming track starts a blend early, to be there in full on its anchor.
    fn entered(&self, pair: &Prepared) -> bool {
        self.t >= pair.lead - BLEND
    }

    fn frame(&mut self, pair: &Prepared) -> [f32; 2] {
        let entered = self.entered(pair);
        if entered && self.t == pair.lead - BLEND {
            self.heads[1].gain = 0.0;
        }
        let target = self
            .controls
            .fade_by_hand()
            .unwrap_or_else(|| pair.fade(self.t));
        self.fade = towards(self.fade, target, 1.0 / FADE_SWEEP);
        self.volume = towards(self.volume, self.controls.volume(), 1.0 / VOLUME_SWEEP);
        // Equal power: the loudness holds while two different tracks change places.
        let (incoming, outgoing) = (self.fade * FRAC_PI_2).sin_cos();
        let a = self.heads[0].next(&pair.decks[0]);
        let b = if entered {
            self.heads[1].next(&pair.decks[1])
        } else {
            [0.0; 2]
        };
        self.t += 1;
        let gain = self.volume * self.level as f32 / RAMP as f32;
        [0, 1].map(|side| soften((a[side] * outgoing + b[side] * incoming) * HEADROOM) * gain)
    }

    fn tell(&self, host: f64, frames: u32, running: bool) {
        let Some(pair) = &self.pair else { return };
        let rate = |side: usize| {
            let moves = running && (side == 0 || self.entered(pair));
            let deck = &pair.decks[side];
            let inside = (0..deck.length()).contains(&self.heads[side].frame);
            if moves && inside { deck.rate } else { 0.0 }
        };
        self.controls.publish(&Moment {
            serial: self.serial,
            host,
            frames: if running { frames } else { 0 },
            t: self.t as f64 / RATE,
            heads: [0, 1].map(|side| pair.decks[side].seconds(self.heads[side].frame)),
            rates: [rate(0), rate(1)],
            fade: self.fade,
        });
    }
}

impl Drop for Mixer {
    fn drop(&mut self) {
        self.discard();
    }
}

fn towards(value: f32, target: f32, step: f32) -> f32 {
    value + (target - value).clamp(-step, step)
}

/// Leaves everything below the knee alone and never passes 1.
fn soften(sample: f32) -> f32 {
    let over = sample.abs() - KNEE;
    if over <= 0.0 {
        return sample;
    }
    (KNEE + (1.0 - KNEE) * (over / (1.0 - KNEE)).tanh()).copysign(sample)
}
