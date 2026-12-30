//! The one sound output that the deck and the beatgrid click share, looked after by a thread
//! of its own, because opening a device takes a while.

use std::{
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU32, AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use openlib::log;

use super::{
    output::{Output, host_seconds},
    voice::{Ending, RATE, Reader, Voice},
};

const TICK: Duration = Duration::from_millis(20);
/// A silent output is kept this long, to start again at once.
const IDLE: Duration = Duration::from_secs(5);
/// Windows may need a moment after a device went away.
const RETRY: Duration = Duration::from_millis(250);
/// This many failures in a row are a computer without sound.
const TRIES: usize = 4;
/// More devices than this within `CHANGE_SPAN` are one that does not work.
const CHANGES: usize = 8;
const CHANGE_SPAN: Duration = Duration::from_secs(10);
const VOICES: usize = 16;
const NO_CLICK: f64 = f64::INFINITY;

enum Message {
    /// Opens the output, if there is none.
    Open,
    Changed(u64),
}

#[derive(Default)]
struct Voices {
    playing: Vec<Arc<Voice>>,
    /// The callback may still hold these, and may not free them.
    retired: Vec<Arc<Voice>>,
}

#[derive(Default)]
struct Shared {
    voices: Mutex<Voices>,
    /// Another number whenever `voices` changes.
    version: AtomicU64,
    /// Seconds between the callback and the sound, as bits.
    latency: AtomicU64,
    /// Why the output was given up last.
    failure: Mutex<String>,
    clicks: Clicks,
}

/// The next beat to be heard. Its accent is the sign of `at`.
struct Clicks {
    serial: AtomicU32,
    at: AtomicU64,
    volume: AtomicU32,
}

impl Default for Clicks {
    fn default() -> Self {
        Self {
            serial: AtomicU32::new(0),
            at: AtomicU64::new(NO_CLICK.to_bits()),
            volume: AtomicU32::new(0),
        }
    }
}

pub(super) struct Speaker {
    shared: Arc<Shared>,
    messages: Mutex<Sender<Message>>,
    /// The latency that positions and clicks are both counted with, as bits. The measured one
    /// changes a little with every callback.
    steady_latency: AtomicU64,
}

/// Opens nothing yet.
pub(super) fn speaker() -> &'static Speaker {
    static SPEAKER: OnceLock<Speaker> = OnceLock::new();
    SPEAKER.get_or_init(|| {
        let shared = Arc::<Shared>::default();
        let (messages, inbox) = mpsc::channel();
        let keeper = Keeper {
            shared: Arc::clone(&shared),
            messages: messages.clone(),
            output: None,
            number: 0,
            changes: Vec::new(),
        };
        // If this fails nobody takes the messages, and playing says so.
        let _ = thread::Builder::new()
            .name("openlib-output".into())
            .spawn(move || keeper.run(&inbox));
        Speaker {
            shared,
            messages: Mutex::new(messages),
            steady_latency: AtomicU64::new(0),
        }
    })
}

impl Speaker {
    pub(super) fn add(&self, voice: Arc<Voice>) {
        if let Ok(mut voices) = self.shared.voices.lock() {
            voices.playing.push(voice);
            self.shared.version.fetch_add(1, Ordering::Release);
        }
    }

    /// Asks for an output and does not wait for it, because a device can take long. If there
    /// is none, the voices that wait for it hear so, and `failure` says why.
    pub(super) fn wake(&self) -> Result<()> {
        let sent = self
            .messages
            .lock()
            .is_ok_and(|messages| messages.send(Message::Open).is_ok());
        ensure!(sent, "Could not start playback. The sound output is unavailable.");
        Ok(())
    }

    pub(super) fn failure(&self) -> String {
        self.shared.failure.lock().map(|text| text.clone()).unwrap_or_default()
    }

    /// Seconds between handing over a frame and hearing it, as last measured by
    /// `measure_latency`.
    pub(super) fn latency(&self) -> f64 {
        f64::from_bits(self.steady_latency.load(Ordering::Relaxed))
    }

    pub(super) fn measure_latency(&self) {
        let latency = self.shared.latency.load(Ordering::Relaxed);
        self.steady_latency.store(latency, Ordering::Relaxed);
    }

    /// Lets a click be heard `delay` seconds after the frame that is handed over now.
    pub(super) fn click_after(&self, delay: f64, accent: bool) {
        self.click(host_seconds() + self.latency() + delay, accent);
    }

    /// Lets one click be heard at `at`, by `host_seconds`, instead of any that still waits.
    fn click(&self, at: f64, accent: bool) {
        let clicks = &self.shared.clicks;
        let at = if accent { -at } else { at };
        clicks.at.store(at.to_bits(), Ordering::Relaxed);
        clicks.serial.fetch_add(1, Ordering::Release);
    }

    pub(super) fn stop_clicks(&self) {
        self.click(NO_CLICK, false);
    }

    pub(super) fn click_volume(&self, volume: f32) {
        self.shared.clicks.volume.store(volume.to_bits(), Ordering::Relaxed);
    }
}

struct Keeper {
    shared: Arc<Shared>,
    messages: Sender<Message>,
    output: Option<Output>,
    number: u64,
    changes: Vec<Instant>,
}

impl Keeper {
    fn run(mut self, inbox: &Receiver<Message>) {
        let mut busy = Instant::now();
        loop {
            // Players that are gone have to be let go of even without an output.
            let wait = if self.output.is_some() { TICK } else { IDLE };
            match inbox.recv_timeout(wait) {
                Ok(Message::Open) => {
                    busy = Instant::now();
                    if self.output.is_none()
                        && let Err(message) = self.open(1)
                    {
                        self.give_up(format!("Could not start playback. {message}"));
                    }
                }
                Ok(Message::Changed(number)) if number == self.number => self.reopen(),
                Ok(Message::Changed(_)) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if self.sweep() {
                busy = Instant::now();
                if self.output.as_ref().is_some_and(|output| !output.running()) {
                    self.reopen();
                }
            } else if busy.elapsed() > IDLE {
                self.output = None;
            }
        }
    }

    fn open(&mut self, tries: usize) -> Result<(), String> {
        let mut failure = String::new();
        for round in 0..tries {
            if round > 0 {
                thread::sleep(RETRY);
            }
            self.number += 1;
            let (number, messages) = (self.number, self.messages.clone());
            let mut mixer = Mixer::new(Arc::clone(&self.shared));
            let opened = Output::open(
                move |left, right, host| mixer.fill(left, right, host),
                move || {
                    let _ = messages.send(Message::Changed(number));
                },
            );
            match opened {
                Ok(output) => {
                    self.output = Some(output);
                    return Ok(());
                }
                Err(error) => failure = format!("{error:#}"),
            }
        }
        Err(failure)
    }

    /// Goes on from the same place on the device that is there now.
    fn reopen(&mut self) {
        self.output = None;
        if !self.sweep() {
            return;
        }
        self.changes.retain(|then| then.elapsed() < CHANGE_SPAN);
        self.changes.push(Instant::now());
        let opened = if self.changes.len() > CHANGES {
            self.changes.clear();
            Err("The sound output keeps changing.".to_owned())
        } else {
            self.open(TRIES)
        };
        if let Err(message) = opened {
            log::failed(log::event::SOUND_OUTPUT, &anyhow::anyhow!(message));
            self.give_up("The sound output is gone. Connect one and play again.".into());
        }
    }

    fn give_up(&self, message: String) {
        // Before the voices hear of it, because they lead to this text.
        if let Ok(mut failure) = self.shared.failure.lock() {
            *failure = message;
        }
        if let Ok(voices) = self.shared.voices.lock() {
            for voice in &voices.playing {
                let want = voice.want();
                if want.playing {
                    voice.finish(want.serial, Ending::NoOutput);
                }
            }
        }
    }

    /// Lets go of the voices nobody needs. Whether any of the others plays.
    fn sweep(&self) -> bool {
        let mut free = Vec::new();
        let Ok(mut voices) = self.shared.voices.lock() else {
            return false;
        };
        let silent = self.output.is_none();
        let (gone, stay): (Vec<_>, Vec<_>) = voices.playing.drain(..).partition(|voice| {
            voice.gone.load(Ordering::Acquire) && (silent || voice.silent.load(Ordering::Acquire))
        });
        voices.playing = stay;
        if !gone.is_empty() {
            voices.retired.extend(gone);
            self.shared.version.fetch_add(1, Ordering::Release);
        }
        let playing = voices.playing.iter().any(|voice| voice.want().playing);
        for voice in std::mem::take(&mut voices.retired) {
            // Once only this list has it nobody can take it again.
            if Arc::strong_count(&voice) == 1 {
                free.push(voice);
            } else {
                voices.retired.push(voice);
            }
        }
        drop(voices);
        drop(free);
        playing
    }
}

/// Owned by the audio callback.
struct Mixer {
    shared: Arc<Shared>,
    version: u64,
    voices: Vec<(Reader, Arc<Voice>)>,
    clicks: ClickReader,
}

impl Mixer {
    fn new(shared: Arc<Shared>) -> Self {
        let clicks = ClickReader {
            serial: shared.clicks.serial.load(Ordering::Acquire),
            ..ClickReader::new()
        };
        Self {
            shared,
            version: u64::MAX,
            voices: Vec::with_capacity(VOICES),
            clicks,
        }
    }

    fn fill(&mut self, left: &mut [f32], right: &mut [f32], host: f64) {
        self.follow();
        for (reader, voice) in &mut self.voices {
            reader.mix(voice, left, right, host);
        }
        self.clicks.mix(&self.shared.clicks, left, right, host);
        for sample in left.iter_mut().chain(right.iter_mut()) {
            *sample = sample.clamp(-1.0, 1.0);
        }
        let latency = (host - host_seconds()).clamp(0.0, 1.0);
        self.shared.latency.store(latency.to_bits(), Ordering::Relaxed);
    }

    /// Takes over the list of voices, unless somebody is just changing it.
    fn follow(&mut self) {
        let version = self.shared.version.load(Ordering::Acquire);
        if version == self.version {
            return;
        }
        let Ok(voices) = self.shared.voices.try_lock() else {
            return;
        };
        let same = |a: &Arc<Voice>, b: &Arc<Voice>| Arc::ptr_eq(a, b);
        // `retired` still has those that go, so nothing is freed here.
        self.voices
            .retain(|(_, voice)| voices.playing.iter().any(|other| same(voice, other)));
        for voice in &voices.playing {
            let known = self.voices.iter().any(|(_, other)| same(voice, other));
            if !known && self.voices.len() < VOICES {
                self.voices.push((Reader::resume(voice), Arc::clone(voice)));
            }
        }
        self.version = version;
    }
}

/// How long a click lasts.
pub(super) const CLICK_FRAMES: usize = 1_323;

struct ClickReader {
    serial: u32,
    /// When the next one is due, until it began.
    due: f64,
    next_accent: bool,
    /// Of the one that sounds.
    accent: bool,
    /// The next frame of the one that sounds.
    frame: usize,
    /// The click of a beat, and of a downbeat.
    sounds: [Vec<f32>; 2],
}

impl ClickReader {
    fn new() -> Self {
        Self {
            serial: 0,
            due: NO_CLICK,
            next_accent: false,
            accent: false,
            frame: CLICK_FRAMES,
            sounds: super::metronome::CLICK_TONES
                .map(|tone| super::metronome::click_samples(tone).collect()),
        }
    }

    fn mix(&mut self, clicks: &Clicks, left: &mut [f32], right: &mut [f32], host: f64) {
        let serial = clicks.serial.load(Ordering::Acquire);
        if serial != self.serial {
            self.serial = serial;
            let at = f64::from_bits(clicks.at.load(Ordering::Relaxed));
            self.due = at.abs();
            self.next_accent = at < 0.0;
            if self.due == NO_CLICK {
                self.frame = CLICK_FRAMES;
            }
        }
        let volume = f32::from_bits(clicks.volume.load(Ordering::Relaxed));
        for (index, (left, right)) in left.iter_mut().zip(right).enumerate() {
            if host + index as f64 / RATE >= self.due {
                self.due = NO_CLICK;
                self.accent = self.next_accent;
                self.frame = 0;
            }
            if let Some(sample) = self.sounds[usize::from(self.accent)].get(self.frame) {
                *left += sample * volume;
                *right += sample * volume;
                self.frame += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{super::voice::tests::region, *};

    #[test]
    fn a_click_is_heard_at_its_time() {
        let clicks = Clicks::default();
        clicks.volume.store(1.0_f32.to_bits(), Ordering::Relaxed);
        clicks.at.store((-10.005_f64).to_bits(), Ordering::Relaxed);
        clicks.serial.store(1, Ordering::Release);
        let mut reader = ClickReader::new();
        let (mut left, mut right) = ([0.0; 441], [0.0; 441]);
        reader.mix(&clicks, &mut left, &mut right, 10.0);
        // The first sample of a click is still silent.
        let begin = left.iter().position(|sample| *sample != 0.0).unwrap();
        assert!((221..=223).contains(&begin), "{begin}");
        assert!(reader.accent);
        let mut rest = [0.0; CLICK_FRAMES];
        reader.mix(&clicks, &mut rest, &mut [0.0; CLICK_FRAMES], 10.01);
        assert_eq!(rest[CLICK_FRAMES - 200..], [0.0; 200]);
    }

    #[test]
    fn the_next_beat_does_not_change_the_accent_of_this_one() {
        let clicks = Clicks::default();
        clicks.at.store((-10.005_f64).to_bits(), Ordering::Relaxed);
        clicks.serial.store(1, Ordering::Release);
        let mut reader = ClickReader::new();
        reader.mix(&clicks, &mut [0.0; 8], &mut [0.0; 8], 10.0);
        // The interface is just writing the next one.
        clicks.at.store(10.5_f64.to_bits(), Ordering::Relaxed);
        reader.mix(&clicks, &mut [0.0; 441], &mut [0.0; 441], 10.001);
        assert!(reader.accent && reader.frame > 0);
    }

    fn silent_speaker() -> (Speaker, Receiver<Message>) {
        let (messages, inbox) = mpsc::channel();
        let speaker = Speaker {
            shared: Arc::default(),
            messages: Mutex::new(messages),
            steady_latency: AtomicU64::new(0),
        };
        (speaker, inbox)
    }

    #[test]
    fn clicks_and_positions_count_with_the_same_latency() {
        let (speaker, _inbox) = silent_speaker();
        speaker.shared.latency.store(0.25_f64.to_bits(), Ordering::Relaxed);
        let due = |speaker: &Speaker| f64::from_bits(speaker.shared.clicks.at.load(Ordering::Relaxed));
        // The first sound came, but positions are still counted without a latency.
        speaker.click_after(0.0, false);
        assert!(due(&speaker) <= host_seconds());
        speaker.measure_latency();
        assert_eq!(speaker.latency(), 0.25);
        speaker.click_after(0.0, false);
        assert!((due(&speaker) - host_seconds() - 0.25).abs() < 0.1);
    }

    /// Nobody answers here, as with a device that hangs.
    #[test]
    fn a_start_does_not_wait_for_the_device() {
        let (speaker, inbox) = silent_speaker();
        let began = Instant::now();
        assert!(speaker.wake().is_ok());
        assert!(began.elapsed() < Duration::from_millis(100));
        drop(inbox);
        assert!(speaker.wake().is_err());
    }

    fn idle_keeper(shared: Arc<Shared>) -> Keeper {
        Keeper {
            shared,
            messages: mpsc::channel().0,
            output: None,
            number: 0,
            changes: Vec::new(),
        }
    }

    #[test]
    fn a_failure_reaches_the_voices_that_play() {
        let shared = Arc::<Shared>::default();
        let (playing, paused) = (Arc::new(Voice::new()), Arc::new(Voice::new()));
        playing.ask(playing.want().next(true, 0));
        shared.voices.lock().unwrap().playing.extend([Arc::clone(&playing), Arc::clone(&paused)]);
        idle_keeper(Arc::clone(&shared)).give_up("No device.".into());
        assert_eq!(playing.take_ending(playing.want().serial), Some(Ending::NoOutput));
        assert_eq!(paused.take_ending(paused.want().serial), None);
        assert_eq!(*shared.failure.lock().unwrap(), "No device.");
    }

    /// A voice that played its frames 1000 to 1882 on an output that is gone now.
    fn interrupted() -> (Arc<Shared>, Arc<Voice>) {
        let shared = Arc::<Shared>::default();
        let voice = Arc::new(Voice::new());
        voice.insert(0, region(0, 44_100));
        voice.ask(voice.want().next(true, 1000));
        shared.voices.lock().unwrap().playing.push(Arc::clone(&voice));
        shared.version.fetch_add(1, Ordering::Release);
        let mut mixer = Mixer::new(Arc::clone(&shared));
        for host in [1.0, 1.01] {
            mixer.fill(&mut [0.0; 441], &mut [0.0; 441], host);
        }
        assert_eq!(voice.head(), 1882);
        (shared, voice)
    }

    fn first_place(voice: &Voice) -> u64 {
        voice.moments_at(voice.want().serial, f64::MAX).unwrap().1.frame
    }

    #[test]
    fn another_output_goes_on_from_the_same_place() {
        let (shared, voice) = interrupted();
        Mixer::new(shared).fill(&mut [0.0; 100], &mut [0.0; 100], 2.0);
        assert_eq!((first_place(&voice), voice.head()), (1882, 1982));
    }

    #[test]
    fn what_was_asked_while_the_output_changed_wins() {
        let (shared, voice) = interrupted();
        voice.ask(voice.want().next(true, 20_000));
        Mixer::new(shared).fill(&mut [0.0; 100], &mut [0.0; 100], 2.0);
        assert_eq!((first_place(&voice), voice.head()), (20_000, 20_100));

        let (shared, voice) = interrupted();
        voice.ask(voice.want().next(false, 1500));
        let mut left = [0.0; 100];
        Mixer::new(shared).fill(&mut left, &mut [0.0; 100], 2.0);
        assert_eq!((left, voice.head()), ([0.0; 100], 1500));
    }

    #[test]
    fn a_voice_is_freed_only_after_the_callback_let_go() {
        let shared = Arc::<Shared>::default();
        let voice = Arc::new(Voice::new());
        let weak = Arc::downgrade(&voice);
        shared.voices.lock().unwrap().playing.push(Arc::clone(&voice));
        shared.version.fetch_add(1, Ordering::Release);
        let mut mixer = Mixer::new(Arc::clone(&shared));
        mixer.fill(&mut [0.0; 8], &mut [0.0; 8], 0.0);
        assert_eq!(mixer.voices.len(), 1);
        voice.gone.store(true, Ordering::Release);
        drop(voice);
        let keeper = idle_keeper(shared);
        keeper.sweep();
        assert!(weak.upgrade().is_some());
        mixer.fill(&mut [0.0; 8], &mut [0.0; 8], 0.0);
        assert!(mixer.voices.is_empty() && weak.upgrade().is_some());
        keeper.sweep();
        assert!(weak.upgrade().is_none());
    }
}
