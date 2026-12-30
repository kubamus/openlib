use std::{
    cell::{Cell, RefCell},
    fs::File,
    io::{Seek, SeekFrom, Write},
    path::Path,
    sync::atomic::{AtomicI8, Ordering},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use objc2::{
    AnyThread, DefinedClass, define_class, msg_send, rc::Retained, runtime::ProtocolObject,
};
use objc2_avf_audio::{AVAudioPlayer, AVAudioPlayerDelegate};
use objc2_foundation::{NSError, NSObject, NSObjectProtocol, NSString, NSURL};
use symphonia::core::{
    errors::Error as SymphoniaError,
    formats::{TrackType, probe::Hint},
    io::MediaSourceStream,
};
use tempfile::NamedTempFile;

use super::timing::{SteadyClock, output_latency};

define_class!(
    // NSObject has no subclassing requirements. Delegate calls only update atomic state.
    #[unsafe(super(NSObject))]
    #[name = "OpenLibAudioPlayerDelegate"]
    #[ivars = AtomicI8]
    struct AudioPlayerDelegate;

    unsafe impl NSObjectProtocol for AudioPlayerDelegate {}

    unsafe impl AVAudioPlayerDelegate for AudioPlayerDelegate {
        #[unsafe(method(audioPlayerDidFinishPlaying:successfully:))]
        fn audio_player_did_finish(&self, _player: &AVAudioPlayer, success: bool) {
            self.ivars()
                .store(if success { 1 } else { -1 }, Ordering::Release);
        }

        #[unsafe(method(audioPlayerDecodeErrorDidOccur:error:))]
        fn audio_player_decode_failed(&self, _player: &AVAudioPlayer, _error: Option<&NSError>) {
            self.ivars().store(-1, Ordering::Release);
        }
    }
);

/// How far ahead playback is scheduled. `play` itself takes about 12 ms, and a start in
/// the past would skip that much of the sound.
const START_DELAY: f64 = 0.020;
/// How long a drawn frame takes to reach the eye. An assumption, about a frame and a
/// half at 60 Hz: macOS does not say.
const DISPLAY_DELAY: f64 = 0.025;
const LATENCY_REFRESH: Duration = Duration::from_secs(1);

pub(super) struct NativePlayer {
    player: Retained<AVAudioPlayer>,
    delegate: Retained<AudioPlayerDelegate>,
    _decoded_wav: Option<NamedTempFile>,
    pub(super) duration: f64,
    running: Cell<bool>,
    /// Where it rests or, while running, where it started from.
    origin: Cell<f64>,
    /// The device time of the first sample since then.
    began: Cell<f64>,
    /// Whether `play` can start from `origin` without loading audio first.
    prepared: Cell<bool>,
    last_raw: Cell<f64>,
    drawn: Cell<f64>,
    latency: Cell<f64>,
    latency_read: Cell<Instant>,
    clock: RefCell<SteadyClock>,
}

impl NativePlayer {
    pub(super) fn open(path: &Path) -> Result<Self> {
        let mut decoded_wav = None;
        let player = match open_av_player(path) {
            Ok(player) => player,
            Err(primary_err) => {
                // Fallback via Symphonia -> temporary WAV for formats AVAudioPlayer rejects (.ogg, .opus, .webm, .wma).
                let wav = decode_to_temp_wav(path).map_err(|_| primary_err)?;
                let player = open_av_player(wav.path())?;
                decoded_wav = Some(wav);
                player
            }
        };
        let delegate: Retained<AudioPlayerDelegate> = unsafe {
            msg_send![
                super(AudioPlayerDelegate::alloc().set_ivars(AtomicI8::new(0))),
                init
            ]
        };
        let duration = unsafe {
            player.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            player.prepareToPlay();
            player.duration()
        };
        ensure!(
            duration.is_finite() && duration > 0.0,
            "The file has no playable audio."
        );
        Ok(Self {
            player,
            delegate,
            _decoded_wav: decoded_wav,
            duration,
            running: Cell::new(false),
            origin: Cell::new(0.0),
            began: Cell::new(0.0),
            prepared: Cell::new(true),
            last_raw: Cell::new(0.0),
            drawn: Cell::new(0.0),
            latency: Cell::new(0.0),
            latency_read: Cell::new(Instant::now()),
            clock: RefCell::default(),
        })
    }

    /// Starts from where it rests. AVAudioPlayer only starts on time, and at the right
    /// place, after a full stop: after a plain pause or a jump it is up to 60 ms off.
    pub(super) fn play(&self) -> Result<()> {
        if self.origin.get() >= self.duration {
            self.rest_at(0.0);
        }
        if !self.prepared.get() {
            self.prepare();
        }
        self.delegate.ivars().store(0, Ordering::Release);
        self.read_latency();
        let started = unsafe {
            let now = self.player.deviceCurrentTime();
            self.began.set(now + START_DELAY);
            if now > 0.0 {
                self.player.playAtTime(self.began.get())
            } else {
                self.player.play()
            }
        };
        ensure!(started, "Could not start playback.");
        self.prepared.set(false);
        self.running.set(true);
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
        self.prepare();
    }

    fn halt(&self, seconds: f64) {
        self.running.set(false);
        self.rest_at(seconds);
        // Unlike reaching the end, this does not call the delegate.
        unsafe { self.player.stop() }
    }

    fn rest_at(&self, seconds: f64) {
        self.origin.set(seconds);
        self.drawn.set(seconds);
        self.last_raw.set(seconds);
        self.clock.borrow_mut().reset();
        self.prepared.set(false);
    }

    fn prepare(&self) {
        unsafe {
            self.player.stop();
            self.player.setCurrentTime(self.origin.get());
            self.player.prepareToPlay();
        }
        self.prepared.set(true);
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
        let measured = self.raw_position() - self.latency.get();
        let heard = self.clock.borrow_mut().read(Instant::now(), measured);
        (heard + delay).clamp(origin, self.duration)
    }

    /// The position being handed to the output, which is heard only later. Below the
    /// starting point until the scheduled start.
    pub(super) fn raw_position(&self) -> f64 {
        if !self.running.get() {
            return self.origin.get();
        }
        let (now, playing, position) = unsafe {
            (
                self.player.deviceCurrentTime(),
                self.player.isPlaying(),
                self.player.currentTime(),
            )
        };
        if now > 0.0 && now < self.began.get() {
            return self.origin.get() + now - self.began.get();
        }
        // At the end the player jumps back to 0 before it says that it finished.
        if playing {
            self.last_raw.set(position.clamp(0.0, self.duration));
        }
        self.last_raw.get()
    }

    /// Where playback last started from.
    pub(super) fn origin(&self) -> f64 {
        self.origin.get()
    }

    /// No place in the track is past this.
    pub(super) fn limit(&self) -> f64 {
        self.duration
    }

    pub(super) fn seek(&self, seconds: f64) -> Result<()> {
        if !seconds.is_finite() {
            return Ok(());
        }
        let seconds = seconds.clamp(0.0, self.duration);
        if !self.running.get() {
            self.rest_at(seconds);
            return Ok(());
        }
        self.halt(seconds);
        if seconds >= self.duration {
            // Playing from the very end would start over.
            self.delegate.ivars().store(1, Ordering::Release);
            return Ok(());
        }
        self.play()
    }

    /// Jumps without stopping, for previews while scrubbing. Until the next `seek` or
    /// `pause` the clock is not exact.
    pub(super) fn seek_roughly(&self, seconds: f64) {
        if seconds.is_finite() {
            let seconds = seconds.clamp(0.0, self.duration);
            self.rest_at(seconds);
            if self.running.get() {
                unsafe { self.player.setCurrentTime(seconds) }
            }
        }
    }

    /// Follows a change of output device while playing.
    pub(super) fn refresh_latency(&self) {
        if self.latency_read.get().elapsed() >= LATENCY_REFRESH {
            self.read_latency();
        }
    }

    fn read_latency(&self) {
        self.latency.set(output_latency());
        self.latency_read.set(Instant::now());
    }

    /// The player's own clock, the same moment counted by the device since the scheduled
    /// start, and the latency.
    #[cfg(debug_assertions)]
    pub(super) fn clocks(&self) -> (f64, f64, f64) {
        let before = unsafe { self.player.deviceCurrentTime() };
        let raw = self.raw_position();
        let after = unsafe { self.player.deviceCurrentTime() };
        let device = self.origin.get() + (before + after) / 2.0 - self.began.get();
        (raw, device, self.latency.get())
    }

    pub(super) fn volume(&self, volume: f32) {
        unsafe { self.player.setVolume(volume.clamp(0.0, 1.0)) }
    }

    pub(super) fn finished(&self) -> Option<bool> {
        match self.delegate.ivars().swap(0, Ordering::AcqRel) {
            0 => None,
            result => {
                self.running.set(false);
                self.rest_at(0.0);
                Some(result == 1)
            }
        }
    }
}

impl Drop for NativePlayer {
    fn drop(&mut self) {
        unsafe {
            self.player.setDelegate(None);
            self.player.stop();
        }
    }
}

fn open_av_player(path: &Path) -> Result<Retained<AVAudioPlayer>> {
    let path_str = path.to_str().context("The audio path is invalid.")?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(path_str));
    unsafe { AVAudioPlayer::initWithContentsOfURL_error(AVAudioPlayer::alloc(), &url) }.map_err(
        |error| {
            anyhow::anyhow!(
                "macOS could not open this audio file. {}",
                error.localizedDescription()
            )
        },
    )
}

fn decode_to_temp_wav(path: &Path) -> Result<NamedTempFile> {
    let file = File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut container =
        symphonia::default::get_probe().probe(&hint, mss, Default::default(), Default::default())?;
    let track = container
        .default_track(TrackType::Audio)
        .context("No audio track")?;
    let track_id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .context("Unknown audio codec")?;
    let mut decoder =
        symphonia::default::get_codecs().make_audio_decoder(params, &Default::default())?;

    let mut temp = tempfile::Builder::new().suffix(".wav").tempfile()?;
    // Reserve 44-byte WAV header
    temp.write_all(&[0u8; 44])?;
    let mut rate = 0u32;
    let mut channels = 0u16;
    let mut data_bytes = 0u32;
    let mut interleaved = Vec::<f32>::new();
    let mut pcm_bytes = Vec::<u8>::new();

    while let Some(packet) = container.next_packet()? {
        if packet.track_id != track_id {
            continue;
        }
        let audio = match decoder.decode(&packet) {
            Ok(audio) => audio,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(err) => return Err(err.into()),
        };
        if audio.is_empty() {
            continue;
        }
        let spec = audio.spec();
        if rate == 0 {
            rate = spec.rate();
            channels = spec.channels().count() as u16;
        }
        audio.copy_to_vec_interleaved(&mut interleaved);
        pcm_bytes.clear();
        pcm_bytes.reserve(interleaved.len() * 2);
        for &s in &interleaved {
            let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            pcm_bytes.extend_from_slice(&v.to_le_bytes());
        }
        temp.write_all(&pcm_bytes)?;
        data_bytes = data_bytes.saturating_add(pcm_bytes.len() as u32);
    }
    ensure!(rate > 0 && channels > 0 && data_bytes > 0, "Empty decoded audio");
    let byte_rate = rate * u32::from(channels) * 2;
    let block_align = channels * 2;
    let riff_size = 36u32.saturating_add(data_bytes);
    let mut header = [0u8; 44];
    header[0..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&riff_size.to_le_bytes());
    header[8..12].copy_from_slice(b"WAVE");
    header[12..16].copy_from_slice(b"fmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&1u16.to_le_bytes());
    header[22..24].copy_from_slice(&channels.to_le_bytes());
    header[24..28].copy_from_slice(&rate.to_le_bytes());
    header[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    header[32..34].copy_from_slice(&block_align.to_le_bytes());
    header[34..36].copy_from_slice(&16u16.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    temp.seek(SeekFrom::Start(0))?;
    temp.write_all(&header)?;
    temp.flush()?;
    Ok(temp)
}
