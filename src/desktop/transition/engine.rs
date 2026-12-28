//! Plays a planned transition: loads both tracks around it, matches the second to the
//! first, and mixes them while the crossfader, loops and nudge move.
//!
//! - `prepare` decodes and stretches on a worker.
//! - `mixer` does the playing, in the audio callback.
//! - `device` owns the sound output.
//!
//! Loops, nudge, crossfader and volume are settings of the engine: they stay when another
//! pair comes into use, and `close` resets all but the volume.

mod device;
mod mixer;
mod prepare;
mod stretch;
#[cfg(test)]
mod tests;

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::Instant,
};

use anyhow::{Result, ensure};
use openlib::transition::Plan;

use super::super::playback::timing::SteadyClock;
use device::{Device, Message, host_seconds};
use mixer::{Controls, Prepared, RATE};
use prepare::Preparer;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    From,
    To,
}

#[derive(Clone)]
pub struct Request {
    pub from: PathBuf,
    pub to: PathBuf,
    pub plan: Plan,
}

/// Sent from the engine's own threads.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Ready { id: u64 },
    Failed { id: u64, message: String },
    Ended,
    DeviceFailed { session: u64, message: String },
}

/// What is heard now. `t` counts from the start of the lead-in, `from` and `to` are the
/// places in the two tracks, all in seconds.
#[derive(Clone, Copy, Default, Debug)]
pub struct Now {
    pub t: f64,
    pub from: f64,
    pub to: f64,
    pub fade: f32,
    pub playing: bool,
}

pub struct Engine {
    preparer: Preparer,
    device: Device,
    controls: Arc<Controls>,
    pair: RefCell<Option<Arc<Prepared>>>,
    /// The last jump that was asked for, and where it goes.
    serial: Cell<u64>,
    target: Cell<i64>,
    clock: RefCell<SteadyClock>,
    /// Another one after each `close`, never 0.
    session: Cell<u64>,
    notify: Arc<dyn Fn(Event) + Send + Sync>,
}

/// Longer than anything loops. Frames are still counted exactly there.
const MAX_T: f64 = 1e9;

impl Engine {
    /// Opens no device.
    pub fn new(notify: impl Fn(Event) + Send + Sync + 'static) -> Self {
        let notify: Arc<dyn Fn(Event) + Send + Sync> = Arc::new(notify);
        let controls = Arc::new(Controls::default());
        Self {
            preparer: Preparer::start(Arc::clone(&notify)),
            device: Device::start(Arc::clone(&controls), Arc::clone(&notify)),
            controls,
            pair: RefCell::default(),
            serial: Cell::new(0),
            target: Cell::new(0),
            clock: RefCell::default(),
            session: Cell::new(1),
            notify,
        }
    }

    /// Loads a pair, instead of any that is still being loaded. An `id` stands for one
    /// request: asking again for a finished one only sends `Ready` again.
    pub fn prepare(&self, id: u64, request: Request) {
        self.preparer.prepare(id, request);
    }

    /// Loads a pair for later, after what `prepare` asked for. Sends `Ready` too.
    pub fn prefetch(&self, id: u64, request: Request) {
        self.preparer.prefetch(id, request);
    }

    /// Drops what `prepare` asked for and `use_pair` has not taken.
    pub fn forget_prepared(&self) {
        self.preparer.forget_prepared();
    }

    pub fn forget_prefetched(&self) {
        self.preparer.forget_prefetched();
    }

    /// Goes on with another pair at `at` seconds. False when it is not ready.
    pub fn use_pair(&self, id: u64, at: f64) -> bool {
        let Some(pair) = self.preparer.take(id) else {
            return false;
        };
        *self.pair.borrow_mut() = Some(Arc::clone(&pair));
        self.cue(Some(pair), at);
        true
    }

    fn cue(&self, pair: Option<Arc<Prepared>>, at: f64) {
        let at = (at.clamp(0.0, MAX_T) * RATE).round() as i64;
        self.serial.set(self.serial.get() + 1);
        self.target.set(at);
        self.clock.borrow_mut().reset();
        self.controls.finished.store(false, Ordering::Release);
        self.controls.cue(pair, at, self.serial.get());
        self.device.send(Message::Settle);
    }

    /// Plays on, or from the start if it had ended. A device that cannot be opened is
    /// reported by `DeviceFailed`.
    pub fn play(&self) -> Result<()> {
        ensure!(
            self.pair.borrow().is_some(),
            "The transition is not ready yet."
        );
        let finished = self.controls.finished.load(Ordering::Acquire);
        if !self.device.works()
            && let Err(error) = self.revive()
        {
            let message = format!("Could not start the sound output. {error}");
            let session = self.session.get();
            (self.notify)(Event::DeviceFailed { session, message });
            return Ok(());
        }
        if finished {
            self.seek(0.0);
        }
        self.controls.ended.store(false, Ordering::Release);
        let session = self.session.get();
        self.controls.play.store(session, Ordering::Release);
        self.device.send(Message::Play(session));
        Ok(())
    }

    /// Starts the device's thread again, at the same place.
    fn revive(&self) -> std::io::Result<()> {
        let at = self.now().t;
        self.device.revive()?;
        // The new thread knows nothing of the pair.
        self.cue(self.pair.borrow().clone(), at);
        Ok(())
    }

    /// Whether news about the output is about what is open now, not something closed since.
    pub fn is_current(&self, session: u64) -> bool {
        self.session.get() == session
    }

    pub fn pause(&self) {
        self.controls.play.store(0, Ordering::Release);
    }

    /// Jumps to `t` seconds, with the heads where they would be without a loop so far.
    pub fn seek(&self, t: f64) {
        if t.is_finite() && self.pair.borrow().is_some() {
            self.cue(None, t);
        }
    }

    /// Loops the first bars after a side's anchor, no more than its audio has.
    pub fn set_loop(&self, side: Side, bars: Option<u32>) {
        self.controls
            .set_loop(side as usize, bars.unwrap_or(0).min(16));
        self.device.send(Message::Settle);
    }

    /// Moves the incoming track up to 500 ms, later if positive.
    pub fn nudge(&self, millis: i32) {
        self.controls.set_nudge(millis);
        self.device.send(Message::Settle);
    }

    /// 0 is the outgoing track and 1 the incoming one. `None` gives the fader back.
    pub fn crossfade(&self, by_hand: Option<f32>) {
        self.controls
            .set_fade(by_hand.filter(|fade| fade.is_finite()));
        self.device.send(Message::Settle);
    }

    pub fn volume(&self, volume: f32) {
        self.controls.set_volume(volume);
    }

    pub fn now(&self) -> Now {
        let pair = self.pair.borrow();
        let Some(pair) = pair.as_ref() else {
            return Now::default();
        };
        let playing = self.controls.play.load(Ordering::Acquire) != 0;
        let mut moment = self
            .controls
            .heard(host_seconds() - self.device.latency())
            // A jump shows at once, and moves on when it is heard.
            .filter(|moment| moment.serial == self.serial.get())
            .unwrap_or_else(|| self.controls.expected(pair, self.target.get()));
        if moment.frames > 0 {
            let steady = self.clock.borrow_mut().read(Instant::now(), moment.t);
            for (head, rate) in moment.heads.iter_mut().zip(moment.rates) {
                *head += (steady - moment.t) * rate;
            }
            moment.t = steady;
        } else {
            self.clock.borrow_mut().reset();
        }
        Now {
            t: moment.t,
            from: moment.heads[0],
            to: moment.heads[1],
            fade: moment.fade,
            playing,
        }
    }

    /// Stops, and gives back the audio and the device.
    pub fn close(&self) {
        self.pause();
        self.session.set(self.session.get() + 1);
        self.preparer.clear();
        self.controls.withdraw();
        self.controls.ended.store(false, Ordering::Release);
        self.controls.finished.store(false, Ordering::Release);
        self.controls.set_loop(0, 0);
        self.controls.set_loop(1, 0);
        self.controls.set_nudge(0);
        self.controls.set_fade(None);
        self.pair.take();
        self.serial.set(self.serial.get() + 1);
        self.target.set(0);
        self.clock.borrow_mut().reset();
        self.device.send(Message::Close(self.serial.get()));
    }
}
