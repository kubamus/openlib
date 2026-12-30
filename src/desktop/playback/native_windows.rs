//! The deck's player on Windows, with the same behaviour as the one in `native.rs`. The
//! speaker plays a `Voice`, a loader thread keeps the audio ahead of it in memory.

use std::{
    cell::{Cell, RefCell},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::Ordering,
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use openlib::{Playable, Region};

use super::{
    output::host_seconds,
    speaker::speaker,
    timing::SteadyClock,
    voice::{Ending, Moment, RATE, Voice, Want},
};

/// How long a drawn frame takes to reach the eye, as on macOS.
const DISPLAY_DELAY: f64 = 0.025;
const LATENCY_REFRESH: Duration = Duration::from_secs(1);
/// Blocks begin and end at multiples of this, so that they never overlap.
const GRID: u32 = 44_100 / 2;
/// The first audio after a jump is a short piece, so that it can be heard soon.
const FIRST_BLOCK: u32 = GRID * 2;
const BLOCK: u32 = 44_100 * 8;
const AHEAD: u64 = 44_100 * 10;
/// Frames kept in memory, about 35 MB. They hold the places around a loop or a few cues too.
const KEPT: u64 = BLOCK as u64 * 12;
/// How often the loader looks after a track that plays.
const LOOK: Duration = Duration::from_millis(200);
/// Where a start that has not begun yet is, before its first sample. Further back than the
/// beatgrid click looks ahead.
const NOT_YET: f64 = 0.1;
/// Longer without news than this, and the sound has stopped.
const NEWS: f64 = 0.1;

pub(super) struct NativePlayer {
    voice: Arc<Voice>,
    /// Wakes the loader. Dropping it ends the loader.
    loader: Sender<()>,
    /// Zero as long as nobody knows it.
    pub(super) duration: f64,
    /// Whether the track really ends there.
    exact: bool,
    /// The real length, once the loader found it.
    found: Arc<Mutex<Option<f64>>>,
    running: Cell<bool>,
    /// Where it rests or, while running, where it started from.
    origin: Cell<f64>,
    drawn: Cell<f64>,
    latency_read: Cell<Instant>,
    clock: RefCell<SteadyClock>,
    lost_output: Cell<bool>,
}

impl NativePlayer {
    /// `known` is the length in the library, asked for only if the file does not simply tell
    /// it. Then the loader finds the real one and calls `news`, for `learn_length`.
    pub(super) fn open(
        path: &Path,
        known: impl FnOnce() -> Option<f64>,
        news: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        let track = Playable::open(path, known)?;
        let (duration, exact) = (track.duration, track.exact);
        let found = Arc::new(Mutex::new(None));
        let finds = Arc::clone(&found);
        let tell = move |length| {
            if let Ok(mut found) = finds.lock() {
                *found = Some(length);
            }
            news();
        };
        let voice = Arc::new(Voice::new());
        let (loader, wake) = mpsc::channel();
        let loaded = Arc::clone(&voice);
        thread::Builder::new()
            .name("openlib-deck-loader".into())
            .spawn(move || load(track, &loaded, &wake, &tell))
            .context("The audio could not be loaded.")?;
        speaker().add(Arc::clone(&voice));
        Ok(Self {
            voice,
            loader,
            duration,
            exact,
            found,
            running: Cell::new(false),
            origin: Cell::new(0.0),
            drawn: Cell::new(0.0),
            latency_read: Cell::new(Instant::now()),
            clock: RefCell::default(),
            lost_output: Cell::new(false),
        })
    }

    /// Takes over the length that the loader found. Whether there was a new one.
    pub(super) fn learn_length(&mut self) -> bool {
        let found = self.found.lock().ok().and_then(|mut found| found.take());
        let Some(length) = found else { return false };
        self.duration = length;
        self.exact = true;
        if !self.running.get() && self.origin.get() > length {
            self.halt(length);
        }
        true
    }

    /// No place in the track is past this. Without an end while the length is only a guess.
    pub(super) fn limit(&self) -> f64 {
        if self.exact { self.duration } else { f64::INFINITY }
    }

    /// Starts from where it rests.
    pub(super) fn play(&self) -> Result<()> {
        if self.origin.get() >= self.limit() {
            self.rest_at(0.0);
        }
        self.lost_output.set(false);
        self.running.set(true);
        self.ask();
        if let Err(error) = speaker().wake() {
            self.running.set(false);
            self.ask();
            return Err(error);
        }
        self.read_latency();
        Ok(())
    }

    /// Stops on the picture last drawn, so that nothing on screen moves.
    pub(super) fn pause(&self) {
        if !self.running.get() {
            return;
        }
        let heard = self.position();
        let drawn = self.drawn.get();
        // Nothing is drawn while the window is hidden.
        let recent = (drawn - heard).abs() < 0.1;
        self.halt(if recent { drawn } else { heard });
    }

    fn halt(&self, seconds: f64) {
        self.running.set(false);
        self.rest_at(seconds);
        self.ask();
    }

    fn rest_at(&self, seconds: f64) {
        self.origin.set(seconds);
        self.drawn.set(seconds);
        self.clock.borrow_mut().reset();
    }

    /// Tells the voice and the loader what is wanted now.
    fn ask(&self) {
        let frame = (self.origin.get() * RATE).round() as u64;
        self.voice.ask(self.voice.want().next(self.running.get(), frame));
        let _ = self.loader.send(());
    }

    /// The position being heard now.
    pub(super) fn position(&self) -> f64 {
        self.ahead(0.0)
    }

    /// The position that will be heard once a frame drawn now is seen.
    pub(super) fn draw_position(&self) -> f64 {
        let position = self.ahead(DISPLAY_DELAY);
        self.drawn.set(position);
        position
    }

    fn ahead(&self, delay: f64) -> f64 {
        let origin = self.origin.get();
        if !self.running.get() {
            return origin;
        }
        let measured = self.raw_position() - speaker().latency();
        let heard = self.clock.borrow_mut().read(Instant::now(), measured);
        (heard + delay).clamp(origin, self.limit().max(origin))
    }

    /// The position being handed to the output, which is heard only later. Below the
    /// starting point until the first sample.
    pub(super) fn raw_position(&self) -> f64 {
        if !self.running.get() {
            return self.origin.get();
        }
        let host = host_seconds() + speaker().latency();
        match self.voice.moments_at(self.voice.want().serial, host) {
            Some((_, moment)) => place(&moment, host).min(self.limit()),
            None => self.origin.get() - NOT_YET,
        }
    }

    /// Where playback last started from.
    pub(super) fn origin(&self) -> f64 {
        self.origin.get()
    }

    pub(super) fn seek(&self, seconds: f64) -> Result<()> {
        if !seconds.is_finite() {
            return Ok(());
        }
        let seconds = seconds.clamp(0.0, self.limit());
        if !self.running.get() {
            self.rest_at(seconds);
            self.ask();
            return Ok(());
        }
        if seconds >= self.limit() {
            // Playing from the very end would start over.
            self.halt(seconds);
            self.voice.finish(self.voice.want().serial, Ending::Done);
            return Ok(());
        }
        self.rest_at(seconds);
        self.play()
    }

    /// Jumps for previews while scrubbing. Here this is as exact as any other jump.
    pub(super) fn seek_roughly(&self, seconds: f64) {
        if seconds.is_finite() {
            self.rest_at(seconds.clamp(0.0, self.limit()));
            self.ask();
        }
    }

    /// Follows a change of output device while playing.
    pub(super) fn refresh_latency(&self) {
        // It is zero until the first sound of an output.
        let new = speaker().latency() == 0.0;
        if new || self.latency_read.get().elapsed() >= LATENCY_REFRESH {
            self.read_latency();
        }
    }

    fn read_latency(&self) {
        speaker().measure_latency();
        self.latency_read.set(Instant::now());
    }

    /// The place by the frames that were handed over, the same moment counted by the device's
    /// clock since the start, and the latency.
    #[cfg(debug_assertions)]
    pub(super) fn clocks(&self) -> (f64, f64, f64) {
        let host = host_seconds() + speaker().latency();
        let origin = self.origin.get();
        let begun = self
            .voice
            .moments_at(self.voice.want().serial, host)
            .filter(|_| self.running.get());
        let (raw, device) = begun.map_or((origin, origin), |(first, now)| {
            let first_place = first.frame as f64 / RATE;
            (place(&now, host), first_place + host - first.host)
        });
        (raw, device, speaker().latency())
    }

    pub(super) fn volume(&self, volume: f32) {
        self.voice.set_volume(volume.clamp(0.0, 1.0));
    }

    pub(super) fn finished(&self) -> Option<bool> {
        let ending = self.voice.take_ending(self.voice.want().serial)?;
        if ending == Ending::NoOutput {
            // The track stays where it was, for when there is a device again.
            self.lost_output.set(true);
            self.halt(self.position());
        } else {
            self.halt(0.0);
        }
        Some(ending == Ending::Done)
    }

    /// Whether the sound has begun since the last start or jump.
    pub(super) fn heard(&self) -> bool {
        self.running.get() && self.voice.heard(self.voice.want().serial, host_seconds())
    }

    /// Why the sound stopped, if it was the device's fault and not the file's.
    pub(super) fn lost_output(&self) -> Option<String> {
        self.lost_output.get().then(|| speaker().failure())
    }
}

impl Drop for NativePlayer {
    fn drop(&mut self) {
        self.running.set(false);
        self.ask();
        self.voice.gone.store(true, Ordering::Release);
    }
}

/// Seconds of the track at the time `host`, given the newest moment before it.
fn place(moment: &Moment, host: f64) -> f64 {
    let handed = f64::from(moment.frames) / RATE;
    // The next account may be a little late, but where the sound stopped it stays.
    let most = if moment.goes_on { handed + NEWS } else { handed };
    moment.frame as f64 / RATE + (host - moment.host).min(most)
}

/// What to read when `missing` is the first frame from `head` on that is not loaded: the first
/// frame, and how many.
fn piece(voice: &Voice, head: u64, missing: u64) -> (u64, u32) {
    let first = missing - missing % u64::from(GRID);
    let count = if missing == head { FIRST_BLOCK } else { BLOCK };
    let free = voice.next_loaded(missing) - first;
    (first, free.min(count.into()) as u32)
}

/// What the loader needs of a `Playable`.
trait Track {
    fn exact(&self) -> bool;
    fn read(&mut self, first: u64, count: u32, wanted: &Wanted) -> Result<Option<Region>>;
    fn length(&mut self, wanted: &Wanted) -> Result<Option<f64>>;
}

type Wanted<'a> = dyn Fn() -> bool + Sync + 'a;

impl Track for Playable {
    fn exact(&self) -> bool {
        self.exact
    }

    fn read(&mut self, first: u64, count: u32, wanted: &Wanted) -> Result<Option<Region>> {
        self.read(first, count, wanted)
    }

    fn length(&mut self, wanted: &Wanted) -> Result<Option<f64>> {
        self.length(wanted)
    }
}

/// How many frames from the head on have to be in memory.
fn ahead(want: Want) -> u64 {
    if want.playing { AHEAD } else { FIRST_BLOCK.into() }
}

/// Whether nothing has to be read for now.
fn supplied(voice: &Voice) -> bool {
    let head = voice.head();
    voice.missing(head) >= (head + ahead(voice.want())).min(voice.end())
}

/// Keeps the audio that `voice` needs next in memory, until the player is gone. Tells the
/// real length if the file did not.
fn load(mut track: impl Track, voice: &Voice, wake: &Receiver<()>, tell: &dyn Fn(f64)) {
    let mut settled = track.exact();
    // Where the file could not be read.
    let mut broken = None;
    while !voice.gone.load(Ordering::Acquire) {
        let want = voice.want();
        let head = voice.head();
        let ahead = ahead(want);
        let missing = voice.missing(head);
        let complete = missing >= (head + ahead).min(voice.end());
        if complete || broken == Some(missing) {
            if broken == Some(head) && want.playing {
                voice.finish(want.serial, Ending::Undecodable);
            }
            voice.trim(KEPT, head..head + ahead);
            if complete && !settled {
                // It may read the whole file, so it makes way as soon as audio is needed.
                let idle = || supplied(voice) && !voice.gone.load(Ordering::Acquire);
                match track.length(&idle) {
                    Ok(Some(length)) => tell(length),
                    Ok(None) => continue,
                    Err(error) => eprintln!("The length of the track is not known. {error:#}"),
                }
                settled = true;
                continue;
            }
            let wait = if want.playing { LOOK } else { Duration::from_secs(3600) };
            match wake.recv_timeout(wait) {
                Ok(()) | Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        let (first, count) = piece(voice, head, missing);
        // A jump makes it look again. What follows in the same place is still useful.
        let wanted = || still_wanted(voice, want);
        match track.read(first, count, &wanted) {
            Ok(Some(region)) => {
                let end = first + region.left.len() as u64;
                voice.insert(first, region);
                if end < first + u64::from(count) {
                    voice.set_end(end);
                }
                voice.trim(KEPT, head..head + AHEAD);
            }
            Ok(None) if first > 0 => voice.set_end(first),
            Ok(None) => broken = Some(missing),
            Err(_) if !wanted() => {}
            Err(error) => {
                eprintln!("The deck could not read its track. {error:#}");
                broken = Some(missing);
            }
        }
    }
}

fn still_wanted(voice: &Voice, then: Want) -> bool {
    let now = voice.want();
    let same_place = now.serial == then.serial || now.frame == then.frame;
    same_place && !voice.gone.load(Ordering::Acquire)
}

/// The beatgrid click, played by the same output as the track.
pub(super) struct Clicks;

impl Clicks {
    pub(super) fn new() -> Option<Self> {
        Some(Self)
    }

    pub(super) fn stop(&self) {
        speaker().stop_clicks();
    }

    pub(super) fn set_volume(&self, volume: f32) {
        speaker().click_volume(volume);
    }

    /// `delay` counts from the moment that `raw_position` tells of.
    pub(super) fn play(&self, downbeat: bool, delay: f64) -> bool {
        speaker().click_after(delay, downbeat);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{super::voice::Reader, *};

    #[test]
    fn the_place_goes_on_between_two_accounts_and_stops_with_the_sound() {
        let mut moment = Moment { serial: 1, host: 10.0, frame: 44_100, frames: 441, goes_on: true };
        assert!((place(&moment, 10.02) - 1.02).abs() < 1e-9);
        assert!((place(&moment, 9.99) - 0.99).abs() < 1e-9);
        assert!((place(&moment, 12.0) - 1.11).abs() < 1e-9);
        moment.goes_on = false;
        assert!((place(&moment, 10.02) - 1.01).abs() < 1e-9);
    }

    /// As the loader does it, but with audio that is there at once.
    #[test]
    fn scrubbing_backwards_keeps_the_audio_within_its_limit() {
        for (step, steps, playing) in [(20, 1000, false), (11_025, 1000, true), (70_000, 150, true)] {
            let voice = Voice::new();
            let mut head = 44_100 * 300;
            for _ in 0..steps {
                head -= step;
                voice.ask(voice.want().next(playing, head));
                for _ in 0..2 {
                    let missing = voice.missing(head);
                    if missing >= head + AHEAD || missing > head && !playing {
                        break;
                    }
                    let (first, count) = piece(&voice, head, missing);
                    let side = vec![0.0; count as usize];
                    let (left, right) = (side.clone(), side);
                    voice.insert(first, Region { start: 0.0, left, right });
                    assert!(voice.missing(head) > missing);
                    voice.trim(KEPT, head..head + AHEAD);
                }
            }
            let (kept, distinct) = voice.kept();
            assert_eq!(kept, distinct, "blocks overlap");
            assert!(kept <= KEPT);
            if step == 20 {
                assert!(kept <= 3 * u64::from(FIRST_BLOCK), "{kept} frames for a tiny move");
            }
        }
    }

    /// Audio without an end, whose length is found by `count`.
    struct Endless<F> {
        count: F,
        broken: bool,
    }

    impl<F: FnMut(&Wanted) -> Option<f64>> Track for Endless<F> {
        fn exact(&self) -> bool {
            false
        }

        fn read(&mut self, _first: u64, count: u32, _wanted: &Wanted) -> Result<Option<Region>> {
            anyhow::ensure!(!self.broken, "This is no audio.");
            let side = vec![1.0; count as usize];
            Ok(Some(Region { start: 0.0, left: side.clone(), right: side }))
        }

        fn length(&mut self, wanted: &Wanted) -> Result<Option<f64>> {
            Ok((self.count)(wanted))
        }
    }

    #[test]
    fn a_player_that_goes_while_its_track_is_counted_ends_the_loader() {
        let voice = Voice::new();
        let mut calls = 0;
        let count = |wanted: &Wanted| {
            calls += 1;
            assert_eq!(calls, 1, "the loader goes on without a player");
            assert!(wanted());
            voice.gone.store(true, Ordering::Release);
            assert!(!wanted());
            None
        };
        let (_loader, wake) = mpsc::channel();
        load(Endless { count, broken: false }, &voice, &wake, &|_| panic!("no length"));
        assert_eq!(calls, 1);
    }

    /// Each step of the count takes as long as the output needs for 441 frames.
    #[test]
    fn a_slow_count_never_stops_the_sound_and_still_ends() {
        let voice = Voice::new();
        let mut reader = Reader::default();
        let mut steps = 0;
        let count = |wanted: &Wanted| {
            while steps < 6000 {
                if steps == 0 {
                    // Until now it was paused, with a second of audio in memory.
                    voice.ask(voice.want().next(true, 0));
                }
                let (mut left, mut right) = ([0.0; 441], [0.0; 441]);
                reader.mix(&voice, &mut left, &mut right, f64::from(steps) / 100.0);
                assert!(left[440] > 0.0, "silence after {steps} steps");
                steps += 1;
                if !wanted() {
                    return None;
                }
            }
            Some(60.0)
        };
        let told = Cell::new(0.0);
        let (loader, wake) = mpsc::channel();
        drop(loader);
        load(Endless { count, broken: false }, &voice, &wake, &|length| told.set(length));
        assert_eq!(told.get(), 60.0);
    }

    #[test]
    fn a_track_that_cannot_be_decoded_is_not_counted() {
        let voice = Voice::new();
        voice.ask(voice.want().next(true, 0));
        let count = |_: &Wanted| panic!("it was read again for its length");
        let (loader, wake) = mpsc::channel();
        drop(loader);
        load(Endless { count, broken: true }, &voice, &wake, &|_| ());
        assert_eq!(voice.take_ending(voice.want().serial), Some(Ending::Undecodable));
    }

    /// An MP3 that does not tell its length, and whose beginning promises a much shorter one.
    #[test]
    fn the_real_length_arrives_and_the_end_can_be_played() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("variable.mp3");
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "anoisesrc=d=10:r=44100,adelay=20000|20000"])
            .args(["-c:a", "libmp3lame", "-q:a", "2", "-write_xing", "0"])
            .arg(&path)
            .status();
        if !made.is_ok_and(|status| status.success()) {
            eprintln!("Skipped: FFmpeg cannot write MP3.");
            return Ok(());
        }
        let (news, arrived) = mpsc::channel();
        let mut player = NativePlayer::open(&path, || None, move || {
            let _ = news.send(());
        })?;
        assert!((player.duration - 30.0).abs() > 3.0, "{}", player.duration);
        // Already now nothing is cut off.
        player.seek(29.0)?;
        assert_eq!(player.position(), 29.0);
        arrived.recv_timeout(Duration::from_secs(20))?;
        assert!(player.learn_length() && !player.learn_length());
        assert!((player.duration - 30.0).abs() < 0.1, "{}", player.duration);
        player.seek(100.0)?;
        assert_eq!(player.position(), player.duration);
        Ok(())
    }

    #[test]
    fn the_loader_brings_the_place_that_is_wanted() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("long.wav");
        let seconds = 40_u32;
        let bytes = seconds * 44_100 * 2;
        let mut file = b"RIFF".to_vec();
        file.extend((bytes + 36).to_le_bytes());
        file.extend(b"WAVEfmt ");
        for field in [16, 0x1_0001, 44_100, 88_200, 0x10_0002] {
            file.extend(u32::to_le_bytes(field));
        }
        file.extend(b"data");
        file.extend(bytes.to_le_bytes());
        file.resize(file.len() + bytes as usize, 1);
        std::fs::write(&path, file)?;

        let player = NativePlayer::open(&path, || None, || {})?;
        assert_eq!(player.duration, 40.0);
        let began = Instant::now();
        let loaded = |first: u64, frames: u64| {
            while player.voice.missing(first) < first + frames {
                assert!(began.elapsed() < Duration::from_secs(20), "nothing was loaded");
                thread::yield_now();
            }
        };
        loaded(0, 1000);
        player.seek(35.0)?;
        assert_eq!((player.position(), player.origin()), (35.0, 35.0));
        loaded(35 * 44_100, 1000);
        player.seek(39.9)?;
        loaded(39 * 44_100 + 39_690, 4410);
        while player.voice.end() == u64::MAX {
            assert!(began.elapsed() < Duration::from_secs(20), "the end was not found");
            thread::yield_now();
        }
        assert_eq!(player.voice.end(), 40 * 44_100);
        Ok(())
    }
}
