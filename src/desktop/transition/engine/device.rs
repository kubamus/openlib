//! The sound device, on a thread of its own, because starting one takes a while.

use std::{
    cell::{RefCell, UnsafeCell},
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, ensure};
use block2::RcBlock;
use objc2::{
    AnyThread,
    rc::{Retained, autoreleasepool},
    runtime::{Bool, NSObjectProtocol, ProtocolObject},
};
use objc2_avf_audio::{
    AVAudioEngine, AVAudioEngineConfigurationChangeNotification, AVAudioSourceNode,
};
use objc2_core_audio_types::{AudioBufferList, AudioTimeStamp, AudioTimeStampFlags};
use objc2_foundation::{NSNotification, NSNotificationCenter};

use super::{
    super::super::playback::timing::output_latency,
    Event,
    mixer::{Controls, Mixer},
    stretch::{format, stereo},
};

/// How often the thread looks after a running device.
const TICK: Duration = Duration::from_millis(20);
/// A paused preview keeps the device this long, to start again at once.
const IDLE: Duration = Duration::from_secs(5);
/// The system may need a moment after a device went away.
const RETRY: Duration = Duration::from_millis(250);
/// More restarts than this within `RESTART_SPAN` are a device that does not work.
const RESTARTS: usize = 5;
const RESTART_SPAN: Duration = Duration::from_secs(10);

/// The mixer and whoever may use it: the callback, or this thread while there is none.
struct Stage {
    mixer: UnsafeCell<Mixer>,
    taken: AtomicBool,
}

// SAFETY: `with` lets one thread at a time reach the mixer, which is `Send`.
unsafe impl Sync for Stage {}

impl Stage {
    /// Does nothing if somebody else is at it. Never waits.
    fn with<T>(&self, work: impl FnOnce(&mut Mixer) -> T) -> Option<T> {
        if self.taken.swap(true, Ordering::Acquire) {
            return None;
        }
        // SAFETY: `taken` was free and is ours now.
        let result = work(unsafe { &mut *self.mixer.get() });
        self.taken.store(false, Ordering::Release);
        Some(result)
    }
}

pub(super) enum Message {
    /// In this session, see `Engine::session`.
    Play(u64),
    /// Something changed that a mixer without a device has to be told.
    Settle,
    /// The device with this number stopped, because its settings changed.
    Changed(u64),
    /// Gives up what was there before the cue with this serial.
    Close(u64),
    Quit,
    #[cfg(test)]
    Break,
}

pub(super) struct Device {
    messages: RefCell<Sender<Message>>,
    /// Seconds, as bits.
    latency: Arc<AtomicU64>,
    thread: RefCell<Option<JoinHandle<()>>>,
    controls: Arc<Controls>,
    notify: Arc<dyn Fn(Event) + Send + Sync>,
}

impl Device {
    pub(super) fn start(controls: Arc<Controls>, notify: Arc<dyn Fn(Event) + Send + Sync>) -> Self {
        let device = Self {
            messages: RefCell::new(mpsc::channel().0),
            latency: Arc::default(),
            thread: RefCell::default(),
            controls,
            notify,
        };
        // If this fails, playing tries once more and then says so.
        let _ = device.revive();
        device
    }

    /// False if the thread could not be started, or broke down.
    pub(super) fn works(&self) -> bool {
        let thread = self.thread.borrow();
        thread.as_ref().is_some_and(|thread| !thread.is_finished())
    }

    /// Starts the thread, with nothing in its mixer.
    pub(super) fn revive(&self) -> std::io::Result<()> {
        let (messages, inbox) = mpsc::channel();
        let thread = {
            let (messages, latency) = (messages.clone(), Arc::clone(&self.latency));
            let (controls, notify) = (Arc::clone(&self.controls), Arc::clone(&self.notify));
            // The engine may not leave the thread, so it is all made there.
            let work = move || {
                let stage = Stage {
                    mixer: UnsafeCell::new(Mixer::new(Arc::clone(&controls))),
                    taken: AtomicBool::new(false),
                };
                Keeper {
                    controls,
                    stage: Arc::new(stage),
                    notify,
                    messages,
                    latency,
                    output: None,
                    number: 0,
                    session: 0,
                    restarts: Vec::new(),
                }
                .run(&inbox);
            };
            let (controls, notify) = (Arc::clone(&self.controls), Arc::clone(&self.notify));
            let run = move || {
                if catch_unwind(AssertUnwindSafe(work)).is_err() {
                    let session = controls.play.swap(0, Ordering::AcqRel);
                    if session != 0 {
                        let message = "The sound output stopped unexpectedly.".into();
                        notify(Event::DeviceFailed { session, message });
                    }
                }
            };
            thread::Builder::new()
                .name("openlib-transition-output".into())
                .spawn(run)?
        };
        self.messages.replace(messages);
        self.thread.replace(Some(thread));
        Ok(())
    }

    pub(super) fn send(&self, message: Message) {
        let _ = self.messages.borrow().send(message);
    }

    /// Seconds between the device's time for a frame and its sound.
    pub(super) fn latency(&self) -> f64 {
        f64::from_bits(self.latency.load(Ordering::Relaxed))
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.send(Message::Quit);
        if let Some(thread) = self.thread.get_mut().take() {
            let _ = thread.join();
        }
    }
}

struct Keeper {
    controls: Arc<Controls>,
    stage: Arc<Stage>,
    notify: Arc<dyn Fn(Event) + Send + Sync>,
    messages: Sender<Message>,
    latency: Arc<AtomicU64>,
    output: Option<Output>,
    number: u64,
    /// The one that asked for the output. `play` may already hold a newer one.
    session: u64,
    restarts: Vec<Instant>,
}

impl Keeper {
    fn run(&mut self, inbox: &Receiver<Message>) {
        let mut busy = Instant::now();
        loop {
            let message = if self.output.is_some() {
                inbox.recv_timeout(TICK)
            } else {
                inbox.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            match message {
                Ok(Message::Play(session)) => {
                    busy = Instant::now();
                    self.session = session;
                    self.play();
                }
                Ok(Message::Settle) | Err(RecvTimeoutError::Timeout) => {}
                Ok(Message::Changed(number)) => {
                    let current = self.output.as_ref().map(|output| output.number);
                    if current == Some(number) {
                        self.restart();
                    }
                }
                Ok(Message::Close(serial)) => {
                    self.output = None;
                    self.stage.with(|mixer| mixer.clear(serial));
                    // Nothing of a closed preview is news for the next one.
                    self.restarts.clear();
                    self.controls.ended.store(false, Ordering::Release);
                }
                #[cfg(test)]
                Ok(Message::Break) => panic!("as asked"),
                Ok(Message::Quit) | Err(RecvTimeoutError::Disconnected) => {
                    self.output = None;
                    return;
                }
            }
            let playing = self.controls.play.load(Ordering::Acquire) != 0;
            if playing {
                busy = Instant::now();
                if self.output.as_ref().is_some_and(|output| !output.running()) {
                    self.restart();
                }
            } else if busy.elapsed() > IDLE {
                self.output = None;
            }
            if self.controls.ended.swap(false, Ordering::AcqRel) {
                (self.notify)(Event::Ended);
            }
            if self.output.is_none() {
                self.stage.with(|mixer| mixer.settle(host_seconds()));
            }
            self.controls.sweep();
        }
    }

    fn play(&mut self) {
        if self.output.is_some() {
            return;
        }
        let (controls, session) = (Arc::clone(&self.controls), self.session);
        if let Some(message) = start(&controls, session, || self.open()) {
            (self.notify)(Event::DeviceFailed { session, message });
        }
    }

    /// Goes on from the same place on the device that is there now.
    fn restart(&mut self) {
        self.output = None;
        self.restarts.retain(|then| then.elapsed() < RESTART_SPAN);
        self.restarts.push(Instant::now());
        if self.restarts.len() > RESTARTS {
            self.restarts.clear();
            let session = self.session;
            if self.controls.stop(session) {
                let message = "The sound output keeps changing.".into();
                (self.notify)(Event::DeviceFailed { session, message });
            }
        } else {
            self.play();
        }
    }

    fn open(&mut self) -> Result<()> {
        self.number += 1;
        self.latency
            .store(output_latency().to_bits(), Ordering::Relaxed);
        self.output = Some(Output::open(
            self.number,
            Arc::clone(&self.stage),
            self.messages.clone(),
        )?);
        Ok(())
    }
}

/// Opens the output for this session, if need be at the second try. What went wrong, unless
/// the session was closed or paused meanwhile: a newer one asks for itself.
pub(super) fn start(
    controls: &Controls,
    session: u64,
    mut open: impl FnMut() -> Result<()>,
) -> Option<String> {
    if controls.play.load(Ordering::Acquire) != session || open().is_ok() {
        return None;
    }
    thread::sleep(RETRY);
    if controls.play.load(Ordering::Acquire) != session {
        return None;
    }
    let error = open().err()?;
    controls.stop(session).then(|| format!("{error:#}"))
}

/// One source of sound, connected to the default device.
struct Output {
    number: u64,
    engine: Retained<AVAudioEngine>,
    observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

impl Output {
    fn open(number: u64, stage: Arc<Stage>, messages: Sender<Message>) -> Result<Self> {
        autoreleasepool(|_| {
            let format = format()?;
            // SAFETY: only this thread uses the engine. The callback reaches nothing but the
            // stage, which it owns a share of.
            unsafe {
                let engine = AVAudioEngine::new();
                // Connecting to a missing device would end the whole program.
                ensure!(
                    engine.outputNode().outputFormatForBus(0).sampleRate() > 0.0,
                    "There is no sound output."
                );
                let block = RcBlock::new(
                    move |silent: NonNull<Bool>,
                          time: NonNull<AudioTimeStamp>,
                          frames: u32,
                          list: NonNull<AudioBufferList>| {
                        render(&stage, silent, time, frames, list)
                    },
                );
                let source = AVAudioSourceNode::initWithFormat_renderBlock(
                    AVAudioSourceNode::alloc(),
                    &format,
                    RcBlock::as_ptr(&block),
                );
                engine.attachNode(&source);
                engine.connect_to_format(&source, &engine.mainMixerNode(), Some(&format));
                // The engine must not be touched in here, so this only passes the news on.
                let changed = RcBlock::new(move |_: NonNull<NSNotification>| {
                    let _ = messages.send(Message::Changed(number));
                });
                let observer = NSNotificationCenter::defaultCenter()
                    .addObserverForName_object_queue_usingBlock(
                        Some(AVAudioEngineConfigurationChangeNotification),
                        Some(&engine),
                        None,
                        &changed,
                    );
                let output = Self {
                    number,
                    engine,
                    observer,
                };
                output
                    .engine
                    .startAndReturnError()
                    .map_err(|error| anyhow!("{}", error.localizedDescription()))?;
                Ok(output)
            }
        })
    }

    fn running(&self) -> bool {
        unsafe { self.engine.isRunning() }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        unsafe {
            NSNotificationCenter::defaultCenter().removeObserver((*self.observer).as_ref());
            self.engine.stop();
        }
    }
}

/// The audio callback.
///
/// # Safety
/// The pointers must be those of a running render call.
unsafe fn render(
    stage: &Stage,
    silent: NonNull<Bool>,
    time: NonNull<AudioTimeStamp>,
    frames: u32,
    list: NonNull<AudioBufferList>,
) -> i32 {
    let (Some([left, right]), time) = (unsafe { (stereo(list, frames), time.as_ref()) }) else {
        return -1;
    };
    let host = if time.mFlags.contains(AudioTimeStampFlags::HostTimeValid) {
        seconds(time.mHostTime)
    } else {
        host_seconds()
    };
    if stage
        .with(|mixer| mixer.render(left, right, host))
        .is_none()
    {
        left.fill(0.0);
        right.fill(0.0);
        unsafe { silent.write(Bool::YES) };
    }
    0
}

#[repr(C)]
struct Timebase {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    fn mach_absolute_time() -> u64;
    fn mach_timebase_info(info: *mut Timebase) -> i32;
}

/// The clock that the device stamps its frames with.
pub(super) fn host_seconds() -> f64 {
    seconds(unsafe { mach_absolute_time() })
}

fn seconds(ticks: u64) -> f64 {
    let mut base = Timebase { numer: 1, denom: 1 };
    // The system answers from a constant, so this is safe in the callback.
    unsafe { mach_timebase_info(&mut base) };
    ticks as f64 * f64::from(base.numer) / f64::from(base.denom.max(1)) / 1e9
}
