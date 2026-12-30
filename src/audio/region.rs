//! A short stretch of a track as 44.1 kHz stereo, for the transition preview.

use super::{compatibility, energy, open_audio_container};
use anyhow::{Context, Result, ensure};
use std::{f64::consts::PI, path::Path, thread};
use symphonia::core::{
    audio::{Channels, Position},
    codecs::audio::AudioDecoder,
    errors::Error as DecodeError,
    formats::{FormatReader, SeekMode, SeekTo, TrackType},
    units::{TimeBase, Timestamp},
};

/// Decoded before the wanted part, because lossy frames lean on the ones before them.
const PREROLL: f64 = 0.25;
/// Packets read from the start of the file to learn where its time begins.
const PROBED: usize = 4;
const MAX_SECONDS: f64 = 300.0;
/// The message for a part past the end.
pub(super) const ENDED: &str = "The track ends before this part.";
/// Later than any track lasts, and frames are still counted without overflow.
const MAX_START: f64 = 1e7;

pub struct Region {
    /// The time in the track of the first frame, on a whole frame of 44.1 kHz.
    pub start: f64,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
}

impl Region {
    pub const RATE: u32 = 44_100;

    /// The time in the track where the region stops.
    pub fn end(&self) -> f64 {
        self.start + self.left.len() as f64 / f64::from(Self::RATE)
    }

    /// The same audio played `speed` times as fast, which also moves its pitch. Its frame
    /// `n` is frame `n * speed` of this one, however long it is.
    pub fn at_speed(&self, speed: f64, wanted: &(dyn Fn() -> bool + Sync)) -> Result<Self> {
        ensure!((0.5..=2.0).contains(&speed), "This speed is out of range.");
        let count = (self.left.len() as f64 / speed) as usize;
        let kernel = Kernel::new((f64::from(Self::RATE) * speed).round() as u32);
        let convert = |side: &[f32]| {
            collect(count, wanted, |index| {
                let position = index as f64 * speed;
                kernel.at(side, position as i64, position.fract())
            })
        };
        let [left, right] = both(|| convert(&self.left), || convert(&self.right));
        ensure!(
            left.len() == count && right.len() == count,
            "Decoding was cancelled."
        );
        Ok(Self {
            start: self.start,
            left,
            right,
        })
    }
}

/// Works on the two sides at the same time.
fn both(left: impl FnOnce() -> Vec<f32>, right: impl FnOnce() -> Vec<f32> + Send) -> [Vec<f32>; 2] {
    thread::scope(|scope| {
        let right = scope.spawn(right);
        [left(), right.join().unwrap_or_default()]
    })
}

/// Decodes from `start` to `end` seconds, or to the end of the track if that comes first.
/// Times are those of the analysis: 0 is the first sample that a full decode returns.
/// Fails soon after `wanted` turns false.
pub fn read_region(
    path: &Path,
    start: f64,
    end: f64,
    wanted: &(dyn Fn() -> bool + Sync),
) -> Result<Region> {
    ensure!(
        start <= MAX_START && end > start && end - start <= MAX_SECONDS && end > 0.0,
        "This part of the track cannot be loaded."
    );
    let start = start.max(0.0);
    match read_native(path, start, end, wanted) {
        Err(error)
            if matches!(
                error.downcast_ref::<DecodeError>(),
                Some(DecodeError::Unsupported(_))
            ) && wanted() =>
        {
            let temporary = tempfile::tempdir()?;
            let wave = temporary.path().join("converted.wav");
            // From the beginning, so that time is counted like in the other conversions.
            let seconds = end.ceil() as u32 + 1;
            compatibility::convert_while(path, &wave, seconds, compatibility::FULL, wanted)
                .with_context(|| {
                    format!("The native decoder does not support this audio format ({error})")
                })?;
            read_native(&wave, start, end, wanted)
        }
        result => result,
    }
}

pub(super) struct Source {
    pub(super) container: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    base: Option<TimeBase>,
}

impl Source {
    pub(super) fn open(path: &Path) -> Result<Self> {
        let container = open_audio_container(path)?;
        let track = container
            .default_track(TrackType::Audio)
            .context("The file contains no audio track.")?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|params| params.audio())
            .context("The audio codec is unknown.")?;
        let decoder =
            symphonia::default::get_codecs().make_audio_decoder(params, &Default::default())?;
        let (track, base) = (track.id, track.time_base);
        Ok(Self {
            container,
            decoder,
            track,
            base,
        })
    }

    /// Seconds in all packets, `ticks` of which were counted before. Reads them without
    /// decoding. `None` soon after `wanted` turns false; another call goes on from there.
    #[cfg(windows)]
    pub(super) fn counted_duration(
        &mut self,
        ticks: &mut u64,
        wanted: &dyn Fn() -> bool,
    ) -> Result<Option<f64>> {
        let base = self.base.context("The audio has no clock.")?;
        while let Some(packet) = self.container.next_packet()? {
            if packet.track_id == self.track {
                *ticks += packet.dur.get();
            }
            if !wanted() {
                return Ok(None);
            }
        }
        let seconds = *ticks as f64 * f64::from(base.numer.get()) / f64::from(base.denom.get());
        Ok(Some(seconds))
    }

    /// Calls `take` with every decoded packet, until it returns false: its frame number by
    /// the container's clock, sample rate, channels, and interleaved samples.
    fn each(
        &mut self,
        wanted: &(dyn Fn() -> bool + Sync),
        mut take: impl FnMut(Option<i64>, u32, &Channels, &[f32]) -> Result<bool>,
    ) -> Result<()> {
        let mut interleaved = Vec::new();
        while let Some(packet) = self.container.next_packet()? {
            ensure!(wanted(), "Decoding was cancelled.");
            if packet.track_id != self.track {
                continue;
            }
            let audio = match self.decoder.decode(&packet) {
                Ok(audio) => audio,
                Err(DecodeError::DecodeError(_)) => continue,
                Err(error) => return Err(error.into()),
            };
            if audio.is_empty() {
                continue;
            }
            let rate = audio.spec().rate();
            ensure!(
                (1..=energy::MAX_RATE).contains(&rate),
                "The audio file claims an impossible sample rate."
            );
            let channels = audio.spec().channels();
            ensure!(
                channels.count() > 0,
                "The audio track contains no channels."
            );
            let position = self.base.map(|base| {
                let ticks = i128::from(packet.pts.get()) * i128::from(base.numer.get());
                let denom = i128::from(base.denom.get());
                let frames = (ticks * i128::from(rate) * 2 + denom).div_euclid(denom * 2);
                frames as i64 + packet.trim_start.get() as i64
            });
            audio.copy_to_vec_interleaved(&mut interleaved);
            if !take(position, rate, channels, &interleaved)? {
                break;
            }
        }
        Ok(())
    }
}

fn read_native(
    path: &Path,
    start: f64,
    end: f64,
    wanted: &(dyn Fn() -> bool + Sync),
) -> Result<Region> {
    // Where the container's clock stands at the first frame that a full decode returns.
    let (mut origin, mut rate, mut decoded, mut packets) = (0, 0, 0, 0);
    Source::open(path)?.each(wanted, |position, found, channels, samples| {
        rate = found;
        decoded += (samples.len() / channels.count()) as i64;
        if let Some(position) = position {
            origin = position + (samples.len() / channels.count()) as i64 - decoded;
        }
        packets += 1;
        Ok(packets < PROBED)
    })?;
    ensure!(rate > 0, "The track contains no decodable audio.");

    let first = (start * f64::from(Region::RATE)).round() as i64;
    let last = (end * f64::from(Region::RATE)).round() as i64;
    let kernel = (rate != Region::RATE).then(|| Kernel::new(rate));
    let reach = kernel.as_ref().map_or(0, |kernel| kernel.half as i64);
    let source = |frame: i64| frame * i64::from(rate) / i64::from(Region::RATE);
    let from = source(first) - reach;
    let to = source(last) + reach + 2;

    let mut input = Source::open(path)?;
    let mut tolerance = 0;
    let target = from - (PREROLL * f64::from(rate)) as i64;
    if let Some(base) = input.base.filter(|_| target > 0) {
        // Some containers count in milliseconds, which is too coarse to place each packet.
        let tick = f64::from(base.numer.get()) / f64::from(base.denom.get());
        tolerance = ((tick * f64::from(rate)).ceil() as i64 - 1) * 2;
        let ts = i128::from(target + origin) * i128::from(base.denom.get())
            / (i128::from(rate) * i128::from(base.numer.get()));
        let to = SeekTo::Timestamp {
            ts: Timestamp::new(ts as i64),
            track_id: input.track,
        };
        if input.container.seek(SeekMode::Accurate, to).is_err() {
            input = Source::open(path)?;
        }
        input.decoder.reset();
    }

    let mut sides = [Vec::new(), Vec::new()];
    let mut next = None;
    let mut mix = None;
    input.each(wanted, |position, found, channels, samples| {
        ensure!(
            found == rate,
            "The audio sample rate changed during decoding."
        );
        let running = next.unwrap_or(0);
        let position = match position.map(|position| position - origin) {
            Some(position) if next.is_none() || (position - running).abs() > tolerance => position,
            _ => running,
        };
        let count = channels.count();
        let gains = mix.get_or_insert_with(|| downmix(channels));
        ensure!(
            gains.len() == count,
            "The number of channels changed during decoding."
        );
        let frames = (samples.len() / count) as i64;
        next = Some(position + frames);
        let begin = from.max(position);
        let stop = to.min(position + frames);
        if begin < stop {
            // A damaged packet leaves silence, so that what follows stays in its place.
            let offset = (begin - from) as usize;
            let chunk =
                &samples[(begin - position) as usize * count..(stop - position) as usize * count];
            for (side, output) in sides.iter_mut().enumerate() {
                output.resize(offset, 0.0);
                openlib_dsp::mix_down(chunk, &gains, side, output);
            }
        }
        Ok(position + frames < to)
    })?;

    // Frames of the track up to where it really ended.
    let available = from + sides[0].len() as i64;
    let last = last.min(
        (available * i64::from(Region::RATE)).div_euclid(i64::from(rate))
            + i64::from(available == to),
    );
    let count = usize::try_from(last - first).unwrap_or(0);
    ensure!(count > 0, ENDED);
    let [left, right] = match &kernel {
        None => sides.map(|mut side| {
            side.truncate(count);
            side
        }),
        Some(kernel) => {
            let [left, right] = &sides;
            let resample = |side| kernel.resample(side, from, first, count, wanted);
            both(|| resample(left), || resample(right))
        }
    };
    ensure!(wanted(), "Decoding was cancelled.");
    ensure!(
        left.len() == count && right.len() == count,
        "The audio could not be converted."
    );
    Ok(Region {
        start: first as f64 / f64::from(Region::RATE),
        left,
        right,
    })
}

/// What each channel adds to the left and the right.
fn downmix(channels: &Channels) -> Vec<[f32; 2]> {
    let count = channels.count();
    if count == 1 {
        return vec![[1.0; 2]];
    }
    let mut gains = match channels {
        Channels::Positioned(positions) if count > 2 => positions
            .iter()
            .map(|position| {
                const SIDE: f32 = std::f32::consts::FRAC_1_SQRT_2;
                match position {
                    Position::FRONT_LEFT => [1.0, 0.0],
                    Position::FRONT_RIGHT => [0.0, 1.0],
                    Position::FRONT_CENTER => [SIDE; 2],
                    Position::REAR_CENTER => [0.5; 2],
                    Position::LFE1 | Position::LFE2 => [0.0; 2],
                    Position::REAR_LEFT
                    | Position::SIDE_LEFT
                    | Position::FRONT_LEFT_CENTER
                    | Position::FRONT_LEFT_WIDE => [SIDE, 0.0],
                    Position::REAR_RIGHT
                    | Position::SIDE_RIGHT
                    | Position::FRONT_RIGHT_CENTER
                    | Position::FRONT_RIGHT_WIDE => [0.0, SIDE],
                    _ => [0.0; 2],
                }
            })
            .collect(),
        _ => Vec::new(),
    };
    let sum = |side: usize| gains.iter().map(|gain: &[f32; 2]| gain[side]).sum::<f32>();
    let loudest = sum(0).max(sum(1));
    if gains.len() != count || loudest == 0.0 {
        // Without known positions the first two are the front.
        return (0..count)
            .map(|channel| [f32::from(channel == 0), f32::from(channel == 1)])
            .collect();
    }
    for gain in &mut gains {
        *gain = gain.map(|gain| gain / loudest);
    }
    gains
}

/// A windowed sinc, read between table entries for any ratio of rates.
pub(super) struct Kernel {
    rate: u32,
    /// Input frames on each side of the wanted moment.
    half: usize,
    /// One row of `2 * half` weights for each phase, and one more to interpolate towards.
    table: Vec<f32>,
}

impl Kernel {
    const CROSSINGS: f64 = 32.0;
    const PHASES: usize = 256;
    /// Kaiser window: about 90 dB of rejection.
    const BETA: f64 = 9.0;

    pub(super) fn new(rate: u32) -> Self {
        // Going down, everything above the new limit must go.
        let cutoff = (f64::from(Region::RATE) / f64::from(rate)).min(1.0) * 0.96;
        let half = (Self::CROSSINGS / cutoff).ceil() as usize;
        let mut table = Vec::with_capacity((Self::PHASES + 1) * half * 2);
        for phase in 0..=Self::PHASES {
            let fraction = phase as f64 / Self::PHASES as f64;
            let row = table.len();
            for tap in 0..half * 2 {
                let x = tap as f64 - (half - 1) as f64 - fraction;
                let edge = x / half as f64;
                let window = bessel(Self::BETA * (1.0 - edge * edge).max(0.0).sqrt());
                let angle = PI * x * cutoff;
                let sinc = if angle.abs() < 1e-9 {
                    1.0
                } else {
                    angle.sin() / angle
                };
                table.push((sinc * window) as f32);
            }
            let sum: f32 = table[row..].iter().sum();
            table[row..].iter_mut().for_each(|weight| *weight /= sum);
        }
        Self { rate, half, table }
    }

    /// Input frames used on each side of the wanted moment, and one more.
    pub(super) fn reach(&self) -> usize {
        self.half + 1
    }

    /// `count` output frames from output frame `first`, where `input` begins at the track's
    /// frame `from`.
    fn resample(
        &self,
        input: &[f32],
        from: i64,
        first: i64,
        count: usize,
        wanted: &(dyn Fn() -> bool + Sync),
    ) -> Vec<f32> {
        let out = i64::from(Region::RATE);
        collect(count, wanted, |index| {
            // Whole numbers, so that the position never drifts.
            let position = (first + index as i64) * i64::from(self.rate);
            let fraction = (position % out) as f64 / out as f64;
            self.at(input, position / out - from, fraction)
        })
    }

    /// The input between frames `index` and `index + 1`. Around the input is silence.
    pub(super) fn at(&self, input: &[f32], index: i64, fraction: f64) -> f32 {
        let width = self.half * 2;
        let phase = fraction * Self::PHASES as f64;
        let row = phase as usize * width;
        let share = phase.fract() as f32;
        let begin = index - (self.half as i64 - 1);
        let (left, right) = self.table[row..row + width * 2].split_at(width);
        let inside = usize::try_from(begin)
            .ok()
            .and_then(|begin| input.get(begin..begin + width));
        if let Some(span) = inside {
            openlib_dsp::interpolated(span, left, right, share)
        } else {
            (begin..)
                .zip(left.iter().zip(right))
                .map(|(index, (a, b))| {
                    let index = usize::try_from(index).unwrap_or(usize::MAX);
                    input.get(index).unwrap_or(&0.0) * (a + (b - a) * share)
                })
                .sum()
        }
    }
}

/// Shares the work between a few threads. Returns less when it is no longer wanted.
fn collect(
    count: usize,
    wanted: &(dyn Fn() -> bool + Sync),
    sample: impl Fn(usize) -> f32 + Sync,
) -> Vec<f32> {
    const THREADS: usize = 4;
    let mut output = vec![0.0; count];
    let done = thread::scope(|scope| {
        let part = count.div_ceil(THREADS).max(1);
        let sample = &sample;
        let threads: Vec<_> = output
            .chunks_mut(part)
            .enumerate()
            .map(|(number, chunk)| {
                scope.spawn(move || {
                    for (index, output) in (number * part..).zip(chunk) {
                        if index % 2048 == 0 && !wanted() {
                            return false;
                        }
                        *output = sample(index);
                    }
                    true
                })
            })
            .collect();
        threads
            .into_iter()
            .all(|thread| thread.join().unwrap_or(false))
    });
    if !done {
        output.clear();
    }
    output
}

/// The modified Bessel function of order zero.
fn bessel(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for n in 1..32 {
        term *= (x / 2.0 / f64::from(n)).powi(2);
        sum += term;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::{
        super::{DecodePurpose, decode_native},
        *,
    };
    use std::{
        io::Write,
        path::PathBuf,
        process::{Command, Stdio},
        sync::atomic::{AtomicBool, Ordering},
        time::{Duration, Instant},
    };

    /// 16-bit PCM with `channels` columns.
    fn write_wave(path: &Path, rate: u32, channels: u16, samples: &[f32]) -> Result<()> {
        let bytes = samples.len() as u32 * 2;
        let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
        file.write_all(b"RIFF")?;
        file.write_all(&(bytes + 36).to_le_bytes())?;
        file.write_all(b"WAVEfmt ")?;
        file.write_all(&16_u32.to_le_bytes())?;
        file.write_all(&1_u16.to_le_bytes())?;
        file.write_all(&channels.to_le_bytes())?;
        file.write_all(&rate.to_le_bytes())?;
        file.write_all(&(rate * u32::from(channels) * 2).to_le_bytes())?;
        file.write_all(&(channels * 2).to_le_bytes())?;
        file.write_all(&16_u16.to_le_bytes())?;
        file.write_all(b"data")?;
        file.write_all(&bytes.to_le_bytes())?;
        for sample in samples {
            file.write_all(&((sample * 32767.0) as i16).to_le_bytes())?;
        }
        file.flush()?;
        Ok(())
    }

    /// A drifting tone, different on each side, with a kick every half second.
    fn music(rate: u32, seconds: u32) -> Vec<f32> {
        (0..rate * seconds)
            .flat_map(|index| {
                let time = f64::from(index) / f64::from(rate);
                let kick = (time * 330.0).sin() * (-(time % 0.5) * 20.0).exp() * 0.4;
                let tone = |base: f64| (time * (base + time * 9.0)).sin() * 0.2;
                [(kick + tone(2000.0)) as f32, (kick + tone(3100.0)) as f32]
            })
            .collect()
    }

    fn run(command: &mut Command) -> bool {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    fn ffmpeg(input: &Path, output: &Path, options: &[&str]) -> bool {
        let done = run(Command::new("ffmpeg")
            .args(["-y", "-v", "error", "-i"])
            .arg(input)
            .args(options)
            .arg(output));
        if !done {
            eprintln!("Skipped: FFmpeg cannot write {}", output.display());
        }
        done
    }

    #[test]
    fn a_start_no_track_has_is_refused() {
        for (start, end) in [(1e15, 1e15 + 10.0), (f64::NAN, 10.0), (-1e300, 1.0)] {
            // The file does not exist, so only the message tells that the range was refused.
            let error = read_region(Path::new("none.wav"), start, end, &|| true).err().unwrap();
            assert_eq!(error.to_string(), "This part of the track cannot be loaded.");
        }
    }

    /// The largest difference between a region and the same part of a full decode.
    fn error_against_full_decode(path: &Path, start: f64, end: f64) -> Result<f32> {
        let full = decode_native(path, DecodePurpose::Key, &|| true)?;
        assert_eq!(full.rate, f64::from(Region::RATE));
        let region = read_region(path, start, end, &|| true)?;
        let first = (region.start * full.rate).round() as usize;
        assert!((region.start - start).abs() < 0.6 / full.rate);
        assert_eq!(region.left.len(), region.right.len());
        let length = ((end - start) * full.rate).round() as usize;
        assert_eq!(region.left.len(), length.min(full.samples.len() - first));
        Ok(region
            .left
            .iter()
            .zip(&region.right)
            .zip(&full.samples[first..])
            .map(|((left, right), full)| ((left + right) / 2.0 - full).abs())
            .fold(0.0, f32::max))
    }

    fn check_formats(files: &[(&str, &[&str], f32)]) -> Result<()> {
        let directory = tempfile::tempdir()?;
        let wave = directory.path().join("source.wav");
        write_wave(&wave, 44_100, 2, &music(44_100, 14))?;
        for (name, options, limit) in files {
            let path: PathBuf = directory.path().join(name);
            if *name != "source.wav" && !ffmpeg(&wave, &path, options) {
                continue;
            }
            // From the start, just after it, deep inside, and past the end.
            for (start, end) in [(0.0, 1.0), (0.1, 0.7), (7.123, 9.5), (12.5, 20.0)] {
                let error = error_against_full_decode(&path, start, end)
                    .with_context(|| format!("{name} from {start}"))?;
                assert!(error <= *limit, "{name} from {start}: {error}");
            }
        }
        Ok(())
    }

    #[test]
    fn lossless_regions_equal_a_full_decode() -> Result<()> {
        check_formats(&[
            ("source.wav", &[], 1e-6),
            ("a.flac", &[], 1e-6),
            ("a.aiff", &[], 1e-6),
            ("alac.m4a", &["-c:a", "alac"], 1e-6),
        ])
    }

    #[test]
    fn lossy_regions_equal_a_full_decode() -> Result<()> {
        check_formats(&[
            ("cbr.mp3", &["-b:a", "320k"], 1e-4),
            ("vbr.mp3", &["-q:a", "2"], 1e-4),
            // Without the header that tells the encoder's delay.
            ("bare.mp3", &["-b:a", "128k", "-write_xing", "0"], 1e-4),
            // Some FFmpeg versions replace noise by a random one, which no two decodes share.
            ("a.m4a", &["-c:a", "aac", "-aac_pns", "0", "-b:a", "192k"], 1e-3),
            ("a.aac", &["-c:a", "aac", "-aac_pns", "0", "-b:a", "192k"], 1e-3),
            (
                "a.ogg",
                &["-c:a", "vorbis", "-strict", "-2", "-ac", "2"],
                1e-3,
            ),
        ])
    }

    #[test]
    fn a_codec_of_another_program_is_converted() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let wave = directory.path().join("source.wav");
        let opus = directory.path().join("a.opus");
        let samples = music(48_000, 6);
        write_wave(&wave, 48_000, 2, &samples)?;
        if !ffmpeg(&wave, &opus, &["-c:a", "libopus", "-b:a", "192k"]) {
            return Ok(());
        }
        let original = read_region(&wave, 2.0, 4.0, &|| true)?;
        let decoded = read_region(&opus, 2.0, 4.0, &|| true)?;
        assert_eq!(decoded.left.len(), original.left.len());
        assert_eq!(best_shift(&original.left, &decoded.left, 200), 0);
        Ok(())
    }

    /// How many frames `b` lags behind `a`.
    fn best_shift(a: &[f32], b: &[f32], reach: usize) -> i64 {
        let middle = reach..a.len() - reach;
        (0..=reach * 2)
            .map(|shift| {
                let difference: f32 = middle
                    .clone()
                    .step_by(3)
                    .map(|index| (a[index] - b[index + shift - reach]).powi(2))
                    .sum();
                (difference, shift as i64 - reach as i64)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map_or(i64::MAX, |(_, shift)| shift)
    }

    #[test]
    fn other_rates_and_channel_counts_become_stereo_at_44100() -> Result<()> {
        let directory = tempfile::tempdir()?;
        for (rate, channels) in [(48_000, 2), (96_000, 1), (22_050, 2), (47_999, 2)] {
            let path = directory.path().join(format!("{rate}.wav"));
            let tone = |time: f64| (time * 1000.0 * 2.0 * PI).sin() as f32 * 0.5;
            let samples: Vec<f32> = (0..rate * 4)
                .flat_map(|index| {
                    let sample = tone(f64::from(index) / f64::from(rate));
                    std::iter::repeat_n(sample, usize::from(channels))
                })
                .collect();
            write_wave(&path, rate, channels, &samples)?;
            let region = read_region(&path, 1.3, 9.0, &|| true)?;
            assert!((region.end() - 4.0).abs() < 1e-4, "{}", region.end());
            for (index, (left, right)) in region.left.iter().zip(&region.right).enumerate() {
                // The filter has nothing to read after the end.
                if index + 100 > region.left.len() {
                    break;
                }
                let wanted = tone(region.start + index as f64 / 44_100.0);
                assert!((left - wanted).abs() < 3e-4, "{rate} at {index}: {left}");
                assert_eq!(left, right);
            }
        }
        Ok(())
    }

    #[test]
    fn another_speed_keeps_every_frame_in_its_place() -> Result<()> {
        let frames = 44_100 * 20;
        let tone = |frame: f64| (frame * 0.05).sin() as f32 * 0.5;
        let side: Vec<f32> = (0..frames).map(|index| tone(f64::from(index))).collect();
        let region = Region {
            start: 3.0,
            left: side.clone(),
            right: side,
        };
        for speed in [0.9, 1.0123, 1.1] {
            let faster = region.at_speed(speed, &|| true)?;
            assert_eq!(faster.left.len(), (f64::from(frames) / speed) as usize);
            for index in (100..faster.left.len() - 100).step_by(997) {
                let wanted = tone(index as f64 * speed);
                assert!((faster.left[index] - wanted).abs() < 3e-4);
            }
        }
        assert!(region.at_speed(1.1, &|| false).is_err());
        Ok(())
    }

    #[test]
    fn what_44100_cannot_hold_is_removed() {
        let rate = 96_000;
        let input: Vec<f32> = (0..rate)
            .map(|index| (f64::from(index) / f64::from(rate) * 30_000.0 * 2.0 * PI).sin() as f32)
            .collect();
        let output = Kernel::new(rate).resample(&input, 0, 4000, 20_000, &|| true);
        assert!(output.iter().all(|sample| sample.abs() < 1e-3));
    }

    #[test]
    fn surround_is_folded_without_overload() {
        let gains = downmix(&Channels::Positioned(
            Position::FRONT_LEFT
                | Position::FRONT_RIGHT
                | Position::FRONT_CENTER
                | Position::LFE1
                | Position::REAR_LEFT
                | Position::REAR_RIGHT,
        ));
        assert_eq!(gains.len(), 6);
        assert_eq!(gains[3], [0.0; 2]);
        assert_eq!(gains[2][0], gains[2][1]);
        assert!(gains[0][0] > gains[4][0] && gains[4][1] == 0.0);
        let sum: f32 = gains.iter().map(|gain| gain[0]).sum();
        assert!((sum - 1.0).abs() < 1e-6);
        assert_eq!(
            downmix(&Channels::Discrete(4)),
            [[1.0, 0.0], [0.0, 1.0], [0.0; 2], [0.0; 2]]
        );
    }

    #[test]
    fn a_region_nobody_waits_for_stops_soon() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("long.wav");
        write_wave(&path, 48_000, 2, &music(48_000, 100))?;
        assert!(read_region(&path, 0.0, 1.0, &|| false).is_err());
        let wanted = AtomicBool::new(true);
        let late = thread::scope(|scope| {
            let reader = scope.spawn(|| {
                let result = read_region(&path, 1.0, 99.0, &|| wanted.load(Ordering::Relaxed));
                (result.is_err(), Instant::now())
            });
            thread::sleep(Duration::from_millis(30));
            wanted.store(false, Ordering::Relaxed);
            let asked = Instant::now();
            let (failed, stopped) = reader.join().unwrap();
            assert!(failed);
            stopped.saturating_duration_since(asked)
        });
        assert!(late < Duration::from_millis(100), "{late:?}");
        assert!(read_region(&path, 200.0, 201.0, &|| true).is_err());
        assert!(read_region(&path, 5.0, 5.0, &|| true).is_err());
        Ok(())
    }
}
