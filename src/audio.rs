mod beat_events;
mod beat_fit;
mod beat_model;
mod beat_refine;
mod compatibility;
mod detail;
mod drone_key;
pub(crate) mod energy;
mod key_analysis;
mod myna_key;
pub(crate) mod phrases;
#[cfg(windows)]
mod playable;
mod region;
mod section_model;
mod spectrogram;
#[cfg(any(target_os = "macos", windows))]
mod thumbnail;
pub(crate) mod vibe;

pub use detail::DetailWave;
#[cfg(windows)]
pub use playable::Playable;
pub use region::{Region, read_region};

use crate::{
    library::{FileSignature, Library, target_signature},
    platform::local_file,
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use lofty::{
    config::ParseOptions,
    file::{AudioFile, TaggedFileExt},
    picture::PictureType,
    probe::Probe,
    tag::ItemKey,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashSet, VecDeque},
    f64::consts::TAU,
    fs::{self, File},
    io::{self, Write},
    path::Path,
    sync::{Arc, LazyLock, Mutex},
};
use symphonia::core::{
    codecs::audio::well_known::*,
    errors::Error as DecodeError,
    formats::{FormatReader, TrackType, probe::Hint},
    io::{MediaSource, MediaSourceStream, ReadOnlySource},
};
use tempfile::NamedTempFile;

const RATE: f64 = 11025.0;
const SECTION_RATE: u32 = 20_000;
const RESOLUTION: u32 = 100;
const MAX_ANALYSIS_SECONDS: u32 = 7200;
const PHRASE_SECONDS: u32 = 15 * 60;
const KEY_SAMPLE_SECONDS: u32 = 1800;
const FAST_KEY_SAMPLE_SECONDS: u32 = 300;
const TEMPO_SAMPLE_SECONDS: u32 = 60;
const MAX_COVER: usize = 15 * 1024 * 1024;
const DEMO_TRACKS: [(&str, &str, &str, &str, u32, &str, u32); 10] = [
    (
        "Afterimage",
        "Glass Current",
        "Low Light",
        "Deep House",
        118,
        "6A",
        43,
    ),
    (
        "Glass Elevator",
        "Nico Vale",
        "Transit",
        "Melodic House",
        122,
        "8A",
        45,
    ),
    (
        "Surface Noise",
        "Studio North",
        "Monochrome",
        "House",
        124,
        "4A",
        41,
    ),
    (
        "Blue Hour",
        "Rin Mata",
        "Field Notes",
        "Breaks",
        126,
        "7A",
        38,
    ),
    (
        "Night Service",
        "Glass Current",
        "Low Light",
        "Deep House",
        120,
        "6A",
        43,
    ),
    (
        "Soft Signal",
        "Nico Vale",
        "Transit",
        "Melodic House",
        123,
        "8A",
        45,
    ),
    (
        "Pressure System",
        "Mere Coast",
        "Still Water",
        "Techno",
        132,
        "9A",
        40,
    ),
    (
        "Fixed Point",
        "Studio North",
        "Monochrome",
        "House",
        125,
        "4A",
        41,
    ),
    (
        "Underpass",
        "Mere Coast",
        "Still Water",
        "Techno",
        134,
        "9A",
        40,
    ),
    (
        "Halftone",
        "Rin Mata",
        "Field Notes",
        "Breaks",
        128,
        "7A",
        38,
    ),
];

pub fn metadata(path: &Path) -> Value {
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    let (artist, title) = stem.split_once(" - ").unwrap_or(("", stem));
    let mut result = json!({"title": title, "artist": artist});
    let Ok(audio) = Probe::open(path).and_then(|probe| {
        probe
            .options(ParseOptions::new().read_cover_art(false))
            .read()
    }) else {
        if path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("wma"))
        {
            let _ = compatibility::probe(path, &mut result);
        }
        return result;
    };
    let properties = audio.properties();
    if !properties.duration().is_zero() {
        result["duration"] = json!(properties.duration().as_secs_f64());
    }
    if let Some(rate) = properties.sample_rate() {
        result["sampleRate"] = json!(rate);
    }
    if let Some(rate) = properties.overall_bitrate() {
        result["bitrate"] = json!(u64::from(rate) * 1000);
    }
    if let Some(tag) = audio.primary_tag().or_else(|| audio.first_tag()) {
        for (field, keys) in [
            ("title", &[ItemKey::TrackTitle][..]),
            ("artist", &[ItemKey::TrackArtist]),
            ("album", &[ItemKey::AlbumTitle]),
            ("albumArtist", &[ItemKey::AlbumArtist]),
            ("genre", &[ItemKey::Genre]),
            ("comment", &[ItemKey::Comment, ItemKey::Description]),
            ("key", &[ItemKey::InitialKey]),
            ("composer", &[ItemKey::Composer]),
            ("label", &[ItemKey::Label, ItemKey::Publisher]),
            ("remixer", &[ItemKey::Remixer]),
            (
                "grouping",
                &[ItemKey::ContentGroup, ItemKey::AppleId3v2ContentGroup],
            ),
        ] {
            if let Some(value) = keys
                .iter()
                .find_map(|key| tag.get_string(*key).filter(|value| !value.is_empty()))
            {
                result[field] = json!(value);
            }
        }
        for (field, keys) in [
            ("bpm", &[ItemKey::Bpm, ItemKey::IntegerBpm][..]),
            ("trackNumber", &[ItemKey::TrackNumber]),
        ] {
            if let Some(number) = keys.iter().find_map(|key| {
                tag.get_string(*key)?
                    .split('/')
                    .next()?
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|number| number.is_finite())
            }) {
                result[field] = json!(number);
            }
        }
        if let Some(date) = lofty::tag::Accessor::date(tag) {
            result["year"] = json!(date.year);
        }
    }
    result
}

struct Waveform {
    rate: f64,
    resolution: f64,
    bins: Vec<u8>,
    count: usize,
    end: usize,
    low_alpha: f32,
    upper_alpha: f32,
    low_first: f32,
    low: f32,
    upper_first: f32,
    upper: f32,
    levels: [f32; 4],
}

impl Waveform {
    fn new(rate: f64, resolution: u32) -> Self {
        let resolution = f64::from(resolution);
        Self {
            rate,
            resolution,
            bins: Vec::new(),
            count: 0,
            end: (rate / resolution).ceil() as usize,
            low_alpha: (1.0 - (-TAU * 220.0 / rate).exp()) as f32,
            upper_alpha: (1.0 - (-TAU * 1900.0 / rate).exp()) as f32,
            low_first: 0.0,
            low: 0.0,
            upper_first: 0.0,
            upper: 0.0,
            levels: [0.0; 4],
        }
    }

    fn flush(&mut self) {
        self.bins.extend(
            self.levels
                .map(|value| (value * 255.0).round().clamp(0.0, 255.0) as u8),
        );
        self.levels = [0.0; 4];
        self.end =
            ((self.bins.len() / 4 + 1) as f64 * self.rate / self.resolution).ceil() as usize;
    }

    fn push(&mut self, value: f32) {
        self.low_first += self.low_alpha * (value - self.low_first);
        self.low += self.low_alpha * (self.low_first - self.low);
        self.upper_first += self.upper_alpha * (value - self.upper_first);
        self.upper += self.upper_alpha * (self.upper_first - self.upper);
        for (previous, current) in
            self.levels
                .iter_mut()
                .zip([value, self.low, self.upper - self.low, value - self.upper])
        {
            *previous = previous.max(current.abs());
        }
        self.count += 1;
        if self.count == self.end {
            self.flush();
        }
    }

    fn finish(&mut self) {
        if self.count
            != ((self.bins.len() / 4) as f64 * self.rate / self.resolution).ceil() as usize
        {
            self.flush();
        }
    }

    fn overview(&self) -> Vec<f64> {
        let length = self.bins.len() / 4;
        let segments = length.min(600);
        (0..segments)
            .map(|i| {
                let largest = (i * length / segments..(i + 1) * length / segments)
                    .map(|index| self.bins[index * 4])
                    .max()
                    .unwrap_or(0);
                round(f64::from(largest) / 255.0, 100000.0)
            })
            .collect()
    }
}

#[derive(Clone, Copy)]
enum DecodePurpose {
    Verify,
    Fingerprint,
    Phrase,
    /// Up to the treble, which the section model listens to as well.
    Sections,
    Key,
    Analyze { sample_seconds: u32 },
    Detail,
    Energy,
    /// `frames` overrides the length in the header.
    Vibe { frames: Option<u64> },
}

impl DecodePurpose {
    fn sample_seconds(self) -> u32 {
        match self {
            Self::Verify | Self::Detail | Self::Energy | Self::Vibe { .. } => 0,
            Self::Fingerprint => KEY_SAMPLE_SECONDS,
            Self::Phrase | Self::Sections => PHRASE_SECONDS,
            Self::Key => FAST_KEY_SAMPLE_SECONDS,
            Self::Analyze { sample_seconds } => sample_seconds,
        }
    }
}

struct DecodedAudio {
    duration: f64,
    rate: f64,
    samples: Vec<f32>,
    waveform: Option<Waveform>,
    detail: Option<detail::DetailBuilder>,
    energy: Option<energy::EnergyBuilder>,
    vibe: Option<vibe::Collector>,
}

pub(crate) fn decode_first_audio(path: &Path) -> Result<()> {
    decode(path, DecodePurpose::Verify).map(|_| ())
}

pub(crate) fn fingerprint_samples(path: &Path) -> Result<(Vec<f32>, f64, f64)> {
    let audio = decode(path, DecodePurpose::Fingerprint)?;
    Ok((audio.samples, audio.rate, audio.duration))
}

fn decode(path: &Path, purpose: DecodePurpose) -> Result<DecodedAudio> {
    decode_while(path, purpose, &|| true)
}

/// Decodes for as long as `wanted` says so.
fn decode_while(
    path: &Path,
    purpose: DecodePurpose,
    wanted: &dyn Fn() -> bool,
) -> Result<DecodedAudio> {
    match decode_native(path, purpose, wanted) {
        Err(error)
            if matches!(
                error.downcast_ref::<DecodeError>(),
                Some(DecodeError::Unsupported(_))
            ) && wanted() =>
        {
            let temporary = tempfile::tempdir()?;
            let wave = temporary.path().join("converted.wav");
            let seconds = match purpose {
                DecodePurpose::Verify => 1,
                DecodePurpose::Key => purpose.sample_seconds(),
                _ => MAX_ANALYSIS_SECONDS,
            };
            // Energy needs both channels, and sections and energy the treble that the other analyses
            // do without.
            let format = match purpose {
                DecodePurpose::Energy | DecodePurpose::Sections => compatibility::WIDE,
                DecodePurpose::Vibe { .. } => ["1", "48000"],
                _ => compatibility::NARROW,
            };
            compatibility::convert_while(path, &wave, seconds, format, wanted).with_context(|| {
                format!("The native decoder does not support this audio format ({error})")
            })?;
            decode_native(&wave, purpose, wanted)
        }
        result => result,
    }
}

fn open_audio_container(path: &Path) -> Result<Box<dyn FormatReader>> {
    let container = probe_container(path, Box::new(File::open(path)?))?;
    // Symphonia guesses the length of an MP3 that does not tell it, from the first frames, and
    // cuts the audio off there. It does not guess for a source that cannot go back, which
    // nothing here needs. macOS still has the guess.
    if cfg!(windows) && matches!(container.format_info().short_name, "mp1" | "mp2" | "mp3") {
        let forward = probe_container(path, Box::new(ReadOnlySource::new(File::open(path)?)))?;
        if forward.default_track(TrackType::Audio).is_some_and(|track| track.num_frames.is_none()) {
            return Ok(forward);
        }
    }
    Ok(container)
}

fn probe_container(path: &Path, source: Box<dyn MediaSource>) -> Result<Box<dyn FormatReader>> {
    let stream = MediaSourceStream::new(source, Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|extension| extension.to_str()) {
        hint.with_extension(extension);
    }
    Ok(symphonia::default::get_probe().probe(
        &hint,
        stream,
        Default::default(),
        Default::default(),
    )?)
}

fn audio_specs(path: &Path) -> Result<Value> {
    let container = open_audio_container(path)?;
    let parameters = container
        .default_track(TrackType::Audio)
        .and_then(|track| track.codec_params.as_ref())
        .and_then(|params| params.audio())
        .context("The audio format is unknown.")?;
    let pcm = (CODEC_ID_PCM_S32LE..=CODEC_ID_PCM_F64BE_PLANAR).contains(&parameters.codec);
    let codec = match parameters.codec {
        CODEC_ID_FLAC => "FLAC",
        CODEC_ID_ALAC => "ALAC",
        CODEC_ID_MP3 => "MP3",
        CODEC_ID_AAC => "AAC",
        CODEC_ID_VORBIS => "Vorbis",
        CODEC_ID_OPUS => "Opus",
        _ if pcm => match container.format_info().short_name {
            "wave" => "WAV (PCM)",
            "aiff" => "AIFF (PCM)",
            _ => "PCM",
        },
        _ => bail!("The audio format is unsupported."),
    };
    let lossless = pcm || matches!(parameters.codec, CODEC_ID_FLAC | CODEC_ID_ALAC);
    // Lossy codecs can expose a decoder's output precision, which is not a source bit depth.
    let bit_depth = parameters
        .bits_per_coded_sample
        .or(parameters.bits_per_sample)
        .filter(|&bits| lossless && bits > 0);
    let mut sample_rate = parameters.sample_rate.filter(|&rate| rate > 0);
    let mut bitrate = None;
    if (!lossless || sample_rate.is_none())
        && let Ok(audio) = Probe::open(path)
            .and_then(|probe| probe.options(ParseOptions::new().read_tags(false)).read())
    {
        let properties = audio.properties();
        sample_rate = sample_rate.or(properties.sample_rate().filter(|&rate| rate > 0));
        if !lossless {
            bitrate = properties.audio_bitrate().filter(|&rate| rate > 0);
        }
    }
    Ok(
        json!({"codec": codec, "sampleRate": sample_rate, "bitDepth": bit_depth, "bitrateKbps": bitrate}),
    )
}

fn decode_native(
    path: &Path,
    purpose: DecodePurpose,
    wanted: &dyn Fn() -> bool,
) -> Result<DecodedAudio> {
    let mut container = open_audio_container(path)?;
    let track = container
        .default_track(TrackType::Audio)
        .context("The file contains no audio track.")?;
    let track_id = track.id;
    let header_frames = track.num_frames;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .context("The audio codec is unknown.")?;
    let mut decoder =
        symphonia::default::get_codecs().make_audio_decoder(params, &Default::default())?;
    let mut interleaved = Vec::<f32>::new();
    let mut decoded = None;
    let mut source_rate = 0;
    let mut frame_count = 0usize;
    let mut step = 1usize;
    let mut frame_limit = 0usize;
    let mut sample_limit = 0usize;
    // The samples of a group that the last packet left unfinished.
    let mut group = (0.0f32, 0usize);
    loop {
        let packet = match container.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            // A header that promises more than the file holds. A vibe can do with what there is.
            Err(DecodeError::IoError(error))
                if matches!(purpose, DecodePurpose::Vibe { .. })
                    && error.kind() == io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(error) => return Err(error.into()),
        };
        ensure!(wanted(), "Decoding was cancelled.");
        if packet.track_id != track_id {
            continue;
        }
        let audio = match decoder.decode(&packet) {
            Ok(audio) => audio,
            Err(DecodeError::DecodeError(_)) => continue,
            Err(error) => return Err(error.into()),
        };
        if audio.is_empty() {
            continue;
        }
        let rate = audio.spec().rate();
        ensure!(
            rate > 0 && (source_rate == 0 || source_rate == rate),
            "The audio sample rate changed during decoding."
        );
        // The analysis buffers grow with the rate, and a damaged header can claim any.
        ensure!(
            !matches!(purpose, DecodePurpose::Energy | DecodePurpose::Vibe { .. })
                || rate <= energy::MAX_RATE,
            "The audio file claims an impossible sample rate."
        );
        let channels = audio.spec().channels().count();
        ensure!(channels > 0, "The audio track contains no channels.");
        let result = decoded.get_or_insert_with(|| {
            source_rate = rate;
            // Drone-v2 applies its own anti-aliasing filter before resampling.
            step = match purpose {
                DecodePurpose::Key => 1,
                DecodePurpose::Sections => (rate / SECTION_RATE).max(1) as usize,
                _ => (f64::from(rate) / RATE).round().max(1.0) as usize,
            };
            frame_limit = (rate as usize).saturating_mul(MAX_ANALYSIS_SECONDS as usize);
            let rate = f64::from(rate) / step as f64;
            sample_limit = (rate * f64::from(purpose.sample_seconds())).round() as usize;
            DecodedAudio {
                duration: 0.0,
                rate,
                samples: Vec::new(),
                waveform: matches!(purpose, DecodePurpose::Analyze { .. })
                    .then(|| Waveform::new(rate, RESOLUTION)),
                detail: matches!(purpose, DecodePurpose::Detail)
                    .then(|| detail::DetailBuilder::new(f64::from(source_rate), step)),
                energy: matches!(purpose, DecodePurpose::Energy)
                    .then(|| energy::EnergyBuilder::new(f64::from(source_rate), channels)),
                vibe: match purpose {
                    DecodePurpose::Vibe { frames } => {
                        Some(vibe::Collector::new(source_rate, frames.or(header_frames)))
                    }
                    _ => None,
                },
            }
        });
        if matches!(purpose, DecodePurpose::Verify) {
            break;
        }
        let frames = audio.frames().min(frame_limit - frame_count);
        let start = (step - frame_count % step) % step;
        if let Some(vibe) = result.vibe.as_mut() {
            audio.copy_to_vec_interleaved(&mut interleaved);
            vibe.push(&interleaved[..frames * channels], channels);
        } else if let Some(energy) = result.energy.as_mut() {
            audio.copy_to_vec_interleaved(&mut interleaved);
            energy.push(&interleaved[..frames * channels], channels)?;
        } else if let Some(detail) = result.detail.as_mut() {
            audio.copy_to_vec_interleaved(&mut interleaved);
            for frame in interleaved[..frames * channels].chunks_exact(channels) {
                detail.push(mono(frame));
            }
        } else if matches!(purpose, DecodePurpose::Sections) {
            if result.samples.len() < sample_limit {
                audio.copy_to_vec_interleaved(&mut interleaved);
                for frame in interleaved[..frames * channels].chunks_exact(channels) {
                    group = (group.0 + mono(frame), group.1 + 1);
                    // The mean of a group filters out most of what the lower rate cannot hold.
                    if group.1 == step {
                        result.samples.push(group.0 / step as f32);
                        group = (0.0, 0);
                    }
                }
                result.samples.truncate(sample_limit);
            }
        } else if start < frames && (result.waveform.is_some() || result.samples.len() < sample_limit) {
            audio.copy_to_vec_interleaved(&mut interleaved);
            for frame in interleaved[..frames * channels]
                .chunks_exact(channels)
                .skip(start)
                .step_by(step)
            {
                let sample = mono(frame);
                if let Some(waveform) = result.waveform.as_mut() {
                    waveform.push(sample);
                }
                if result.samples.len() < sample_limit {
                    result.samples.push(sample);
                }
            }
        }
        frame_count += frames;
        if frame_count == frame_limit
            || (matches!(purpose, DecodePurpose::Key) && result.samples.len() >= sample_limit)
        {
            break;
        }
    }
    let mut audio = decoded.context("The track contains no decodable audio.")?;
    audio.duration = frame_count as f64 / f64::from(source_rate);
    if let Some(waveform) = audio.waveform.as_mut() {
        waveform.finish();
    }
    Ok(audio)
}

fn mono(frame: &[f32]) -> f32 {
    let mono = frame.iter().sum::<f32>() / frame.len() as f32;
    if mono.is_finite() {
        mono.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

fn round(value: f64, factor: f64) -> f64 {
    (value * factor).round() / factor
}

fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|value| value.is_finite())
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn tempo(samples: &[f32], rate: f64, hint: f64) -> Option<(f64, f64)> {
    let frame = (rate / 100.0).round().max(1.0) as usize;
    let scan = samples
        .len()
        .min((rate * f64::from(TEMPO_SAMPLE_SECONDS)).round() as usize);
    let mut previous = 0.0;
    let mut envelope: Vec<f64> = samples[..scan]
        .chunks_exact(frame)
        .map(|window| {
            let energy = window
                .iter()
                .map(|sample| f64::from(sample.abs()))
                .sum::<f64>()
                / frame as f64;
            let onset = (energy - previous).max(0.0);
            previous = energy * 0.75 + previous * 0.25;
            onset
        })
        .collect();
    if envelope.len() < 300 || envelope.iter().copied().fold(0.0, f64::max) < 16.0 / 32768.0 {
        return None;
    }
    let mean = envelope.iter().sum::<f64>() / envelope.len() as f64;
    envelope
        .iter_mut()
        .for_each(|value| *value = (*value - mean).max(0.0));
    let scale = envelope.iter().map(|value| value * value).sum::<f64>();
    let fps = rate / frame as f64;
    let first = (60.0 * fps / 180.0).round() as usize;
    let last = (60.0 * fps / 65.0).round() as usize;
    let mut scores = vec![0.0; last + 2];
    let mut best = first;
    let mut weighted = 0.0;
    for lag in first..=last {
        let score = envelope
            .iter()
            .zip(&envelope[lag..])
            .map(|(a, b)| a * b)
            .sum::<f64>()
            / scale;
        scores[lag] = score;
        let bpm = 60.0 * fps / lag as f64;
        let weight = if hint > 0.0 {
            0.65 + 0.35 * (-((bpm - hint) / 25.0).powi(2)).exp()
        } else {
            0.8 + 0.2 * (-((bpm - 122.0) / 40.0).powi(2)).exp()
        };
        if score * weight > weighted {
            best = lag;
            weighted = score * weight;
        }
    }
    let center = scores[best];
    if center < 0.1 || !center.is_finite() {
        return None;
    }
    let left = if best > first {
        scores[best - 1]
    } else {
        center
    };
    let right = if best < last {
        scores[best + 1]
    } else {
        center
    };
    let curvature = 2.0 * center - left - right;
    let shift = if curvature > 0.0 {
        ((right - left) / (2.0 * curvature)).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    let period = (best as f64 + shift) / fps;
    let mut bins = vec![0.0; best];
    for (index, onset) in envelope
        .iter()
        .take((8.0 * fps).round() as usize)
        .enumerate()
    {
        let phase = ((index as f64 / fps % period) / period * (best - 1) as f64).round() as usize;
        bins[phase.min(best - 1)] += onset;
    }
    let phase = bins
        .iter()
        .enumerate()
        .rev()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map_or(0, |(index, _)| index);
    Some((
        round(60.0 / period, 100.0),
        round(phase as f64 * period / (best - 1) as f64, 10000.0),
    ))
}

pub fn grid_is_protected(grid: &Value) -> bool {
    array(grid).iter().any(|marker| {
        marker["gridEdited"] == true || marker["phaseSource"] != "estimated"
            && !(marker["gridModel"] == "beat-this" && marker["phaseSource"] == "neural")
    })
}

fn analyze(lib: &Library, payload: &Value) -> Result<Value> {
    let fields = payload
        .get("reanalyze")
        .map(|fields| {
            let fields = fields
                .as_array()
                .filter(|fields| !fields.is_empty())
                .context("Select BPM, key or beatgrid for re-analysis.")?;
            fields
                .iter()
                .map(|field| {
                    field
                        .as_str()
                        .filter(|field| matches!(*field, "bpm" | "key" | "grid"))
                        .context("Re-analysis supports BPM, key and beatgrid.")
                })
                .collect::<Result<Vec<_>>>()
        })
        .transpose()?;
    let generation = lib.analysis_generation();
    let id = payload["id"].as_str().context("Track ID is required.")?;
    let track = lib.dispatch("getTrack", &json!({"id": id}))?;
    if let Some(expected) = payload.get("expectedGrid") {
        ensure!(expected == &track["grid"], "The saved beatgrid changed. Review it before replacing it.");
    }
    let location = track["path"]
        .as_str()
        .context("Track could not be found.")?;
    let path = Path::new(location);
    let signature = media_file_signature(path);
    ensure!(
        signature.is_some(),
        "The track file is missing. Relink it before analyzing."
    );
    let existing_bpm = number(&track["bpm"]).unwrap_or(0.0);
    let wants = |field, default| {
        fields
            .as_ref()
            .map_or(default, |fields| fields.contains(&field))
    };
    let missing_key_only = payload["missingKeyOnly"] == true;
    ensure!(
        !missing_key_only || fields.is_none(),
        "Choose either missing keys or fields to re-analyze."
    );
    let grid_requested = !missing_key_only && wants("grid", array(&track["grid"]).is_empty());
    let grid_protected = grid_requested && grid_is_protected(&track["grid"]);
    let grid_preserved = grid_protected && payload["replaceGrid"] != true;
    let grid_wanted = grid_requested && !grid_preserved;
    let bpm_wanted = !missing_key_only && !grid_preserved && wants("bpm", existing_bpm == 0.0);
    let refit_only = payload["refitCached"] == true;
    ensure!(
        !refit_only
            || grid_wanted && !grid_protected && fields.as_ref().is_some_and(|fields| {
                fields.len() == 2 && fields.contains(&"bpm") && fields.contains(&"grid")
            }),
        "Choose a generated beatgrid to refit."
    );
    let saved_marker = array(&track["grid"]).first().unwrap_or(&Value::Null);
    let saved_mode = saved_marker["gridMode"]
        .as_str()
        .filter(|mode| matches!(*mode, "auto" | "fixed" | "flexible"));
    let grid_mode = payload["gridMode"].as_str().or(saved_mode).unwrap_or("auto");
    let fit_mode = match grid_mode {
        "auto" => beat_fit::Mode::Auto,
        "fixed" => beat_fit::Mode::Fixed,
        "flexible" => beat_fit::Mode::Flexible,
        _ => bail!("Choose Auto, Fixed or Flexible for the beatgrid."),
    };
    let key_missing = track["key"].as_str().unwrap_or_default().trim().is_empty();
    let key_wanted = wants("key", key_missing);
    let key_only = missing_key_only || fields.as_deref() == Some(&["key"]);
    let mut changes = json!({});
    let audio = if key_only || refit_only {
        None
    } else {
        let sample_seconds = if grid_wanted {
            180
        } else if bpm_wanted {
            TEMPO_SAMPLE_SECONDS
        } else {
            0
        };
        let audio = decode(path, DecodePurpose::Analyze { sample_seconds })
            .with_context(|| format!("Could not decode {} for audio analysis.", path.display()))?;
        if let Some(waveform) = &audio.waveform {
            changes["peaks"] = json!(waveform.overview());
        }
        if number(&track["duration"]).unwrap_or(0.0) == 0.0 {
            changes["duration"] = json!(audio.duration);
        }
        Some(audio)
    };
    let mut grid_error = None;
    let mut used_cached_beats = false;
    if bpm_wanted || grid_wanted {
        let mode = if payload["beatModel"] == "small" {
            beat_model::Mode::Small
        } else {
            beat_model::Mode::Full
        };
        let source = beat_events::Source {
            track_id: id,
            path: location,
            signature: signature.expect("analyzable file has a signature"),
            generation,
        };
        let fitted = (|| {
            let events = if let Some(cached) = source.cached(lib, mode)? {
                used_cached_beats = true;
                cached
            } else {
                ensure!(!refit_only, "Saved beat detections are unavailable for this file. Use Analyze grid again.");
                let duration = audio.as_ref().map(|audio| audio.duration)
                    .filter(|duration| *duration > 0.0)
                    .context("Analyze the file to determine its duration before refitting.")?;
                source.detect(lib, mode, duration, beat_model::detect)?
            };
            beat_fit::fit_mode(&events.beats, &events.downbeats, events.duration, fit_mode)
                .context("Beat This! found too little consistent rhythm to build a grid.")
        })();
        match fitted {
            Ok(mut fit) => {
                if bpm_wanted {
                    changes["bpm"] = json!(fit.bpm);
                }
                if grid_wanted {
                    let mut attack_offset = saved_marker["attackOffset"].as_f64()
                        .filter(|offset| refit_only && offset.abs() <= 0.018)
                        .unwrap_or(0.0);
                    if !fit.needs_review {
                        if let Some(audio) = &audio {
                            let before = fit.grid[0]["time"].as_f64().unwrap_or(0.0);
                            beat_refine::refine(&mut fit.grid, &audio.samples, audio.rate);
                            attack_offset = fit.grid[0]["time"].as_f64().unwrap_or(before) - before;
                        } else if fit.grid.as_array().is_some_and(|markers| markers.len() == 1)
                            && let Some(start) = fit.grid[0]["time"].as_f64()
                        {
                            fit.grid[0]["time"] = json!((start + attack_offset).max(0.0));
                        }
                    }
                    for marker in fit.grid.as_array_mut().into_iter().flatten() {
                        marker["gridModel"] = json!("beat-this");
                        marker["gridQuality"] = json!(if payload["beatModel"] == "small" {"fast"} else {"full"});
                        marker["gridReview"] = json!(fit.needs_review);
                        marker["gridMode"] = json!(grid_mode);
                        marker["attackOffset"] = json!(attack_offset);
                    }
                    changes["grid"] = fit.grid;
                }
            }
            Err(error) if refit_only => return Err(error),
            Err(error) => {
                if grid_wanted {
                    grid_error = Some(format!("{error:#}"));
                }
                let hint = if bpm_wanted { 0.0 } else { existing_bpm };
                if let Some(audio) = &audio
                    && let Some((bpm, anchor)) = tempo(&audio.samples, audio.rate, hint)
                {
                    if bpm_wanted && (!grid_wanted || array(&track["grid"]).is_empty()) {
                        changes["bpm"] = json!(bpm);
                    }
                    if grid_wanted && array(&track["grid"]).is_empty() {
                        changes["grid"] = json!([{
                            "time": anchor, "bpm": if hint > 0.0 { hint } else { bpm },
                            "beat": 1, "phaseSource": "estimated", "gridReview": true
                        }]);
                    }
                }
            }
        }
    }
    let mut key_error = None;
    if key_wanted {
        let mode = key_analysis::Mode::selected(lib)?;
        match mode.detect(path) {
            Ok(Some(key)) => changes["key"] = json!(key),
            Ok(None) => {}
            Err(error) if key_only => return Err(error),
            Err(error) => key_error = Some(format!("{error:#}")),
        }
    }
    let mut unresolved: Vec<_> = fields
        .iter()
        .flatten()
        .filter(|&&field| changes.get(field).is_none() && !(grid_preserved && matches!(field, "grid" | "bpm")))
        .collect();
    if missing_key_only && key_wanted && changes.get("key").is_none() {
        unresolved.push(&"key");
    }
    let background =
        fields.is_none() && payload["background"] == true && payload["recordUndo"] != true;
    let (saved, committed) = lib.save_analysis_with_replacements(
        id,
        location,
        signature,
        generation,
        &changes,
        audio.as_ref().map_or(0.0, |audio| audio.duration),
        RESOLUTION,
        audio
            .as_ref()
            .and_then(|audio| audio.waveform.as_ref())
            .map_or(&[], |waveform| waveform.bins.as_slice()),
        background,
        fields.as_deref().map(|fields| (fields, &track)),
    )?;
    Ok(
        json!({"peaks": saved["peaks"], "bpm": saved["bpm"], "grid": saved["grid"], "duration": saved["duration"],
        "key": saved["key"], "keyConfidence": null, "keyError": key_error,
        "gridError":grid_error,"gridPreserved":grid_preserved,"usedCachedBeats":used_cached_beats,
        "changes": committed, "unresolved": unresolved}),
    )
}

fn write_demo(path: &Path, bpm: u32, note: u32, index: usize) -> Result<()> {
    if path.is_file() {
        return Ok(());
    }
    const RATE: u32 = 22050;
    let beat = 60.0 / f64::from(bpm);
    let seconds = beat * 4.0;
    let count = (seconds * f64::from(RATE)).round() as u32;
    let bass_hz = 440.0 * 2.0f64.powf((f64::from(note) - 69.0) / 12.0);
    let mut bar = Vec::with_capacity(count as usize * 2);
    for frame in 0..count {
        let time = f64::from(frame) / f64::from(RATE);
        let pulse = time % beat;
        let half = time % (beat / 2.0);
        let frequency = bass_hz * if time / beat < 3.0 { 1.0 } else { 1.5 };
        let drum = 0.63
            * (-pulse * 20.0).exp()
            * (TAU * (49.0 * pulse + 2.4 * (1.0 - (-pulse * 24.0).exp()))).sin();
        let hat =
            0.15 * (-half * 73.0).exp() * (TAU * 3917.0 * time).sin() * (TAU * 2611.0 * time).sin();
        let bass =
            0.22 * (pulse * 80.0).min(1.0) * (-pulse * 4.4).exp() * (TAU * frequency * pulse).sin();
        let pad = 0.055
            * (std::f64::consts::PI * time / seconds).sin().powi(2)
            * [1.0, 1.1892, 1.4983]
                .iter()
                .map(|ratio| (TAU * bass_hz * 4.0 * ratio * time + index as f64).sin())
                .sum::<f64>();
        bar.extend(
            ((drum + hat + bass + pad)
                .tanh()
                .mul_add(30500.0, 0.0)
                .round() as i16)
                .to_le_bytes(),
        );
    }
    let mut target = NamedTempFile::new_in(path.parent().context("Missing demo directory.")?)?;
    let bytes = count * 24;
    target.write_all(b"RIFF")?;
    target.write_all(&(bytes + 36).to_le_bytes())?;
    target.write_all(b"WAVEfmt ")?;
    target.write_all(&16u32.to_le_bytes())?;
    target.write_all(&[1, 0, 1, 0])?;
    target.write_all(&RATE.to_le_bytes())?;
    target.write_all(&(RATE * 2).to_le_bytes())?;
    target.write_all(&[2, 0, 16, 0])?;
    target.write_all(b"data")?;
    target.write_all(&bytes.to_le_bytes())?;
    for _ in 0..12 {
        target.write_all(&bar)?;
    }
    target.as_file().sync_all()?;
    match target.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists && path.is_file() => {
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

fn load_demo(lib: &Library, payload: &Value) -> Result<Value> {
    let root = payload["dataDirectory"]
        .as_str()
        .filter(|value| !value.is_empty())
        .map(Path::new)
        .or_else(|| lib.db_path.parent())
        .context("Demo audio needs an OpenLib data directory.")?;
    let directory = std::path::absolute(root.join("demo-audio-v1"))?;
    fs::create_dir_all(&directory)?;
    let mut tracks = Vec::with_capacity(DEMO_TRACKS.len());
    for (index, (title, artist, album, genre, bpm, key, note)) in
        DEMO_TRACKS.into_iter().enumerate()
    {
        let path = directory.join(format!("{artist} - {title}.wav"));
        write_demo(&path, bpm, note, index)?;
        tracks.push(
            json!({"path": path, "title": title, "artist": artist, "album": album,
            "genre": genre, "bpm": bpm, "key": key, "duration": 2880.0 / f64::from(bpm),
            "grid": [{"time": 0, "bpm": bpm, "beat": 1}],
            "cues": [{"time": 0, "type": "cue", "name": "Intro", "slot": 0, "color": "#22d3ee"}]}),
        );
    }
    let state = lib.dispatch("state", &json!({}))?;
    let existing: HashSet<_> = array(&state["tracks"])
        .iter()
        .filter_map(|track| track["path"].as_str())
        .collect();
    if tracks.iter().all(|track| {
        track["path"]
            .as_str()
            .is_some_and(|path| existing.contains(path))
    }) {
        return Ok(json!({"imported": 0, "skipped": tracks.len()}));
    }
    let paths = |tracks: &[Value]| {
        tracks
            .iter()
            .map(|track| track["path"].clone())
            .collect::<Vec<_>>()
    };
    lib.dispatch(
        "importLibraryData",
        &json!({"tracks": tracks, "playlists": [
            {"name": "Low Light", "paths": paths(&tracks[..6])},
            {"name": "Peak Hour", "paths": paths(&tracks[6..])},
        ]}),
    )
}

struct CueRow<'a> {
    offset: f64,
    length: f64,
    beats: bool,
    slot: Option<u64>,
    row: &'a Value,
}

fn beat_at_time(grid: &[(f64, f64)], time: f64) -> f64 {
    let mut beat = 0.0;
    for pair in grid.windows(2) {
        let [current, following] = [pair[0], pair[1]];
        if time < following.0 {
            return beat + (time - current.0) * current.1 / 60.0;
        }
        beat += (following.0 - current.0) * current.1 / 60.0;
    }
    let (end, bpm) = grid[grid.len() - 1];
    beat + (time - end) * bpm / 60.0
}

fn beat_position(grid: &[(f64, f64)], mut beat: f64) -> f64 {
    for pair in grid.windows(2) {
        let [current, following] = [pair[0], pair[1]];
        let section_beats = (following.0 - current.0) * current.1 / 60.0;
        if beat < section_beats {
            return current.0 + beat * 60.0 / current.1;
        }
        beat -= section_beats;
    }
    let (time, bpm) = grid[grid.len() - 1];
    time + beat * 60.0 / bpm
}

fn generate_cues(lib: &Library, action: &str, payload: &Value) -> Result<Value> {
    let rows = array(&payload["template"]);
    ensure!(
        (1..=32).contains(&rows.len()),
        "Provide between 1 and 32 cue template rows."
    );
    let mut template = Vec::with_capacity(rows.len());
    let timing = "Use finite cue offsets and finite, nonnegative loop lengths.";
    for row in rows {
        let offset = number(&row["offset"]).context(timing)?;
        let length = if row["length"].is_null() || row["length"] == "" {
            0.0
        } else {
            number(&row["length"]).context(timing)?
        };
        ensure!(length >= 0.0 && (offset + length).is_finite(), "{timing}");
        let beats = match row["units"].as_str().unwrap_or("beats") {
            "beats" => true,
            "seconds" => false,
            _ => bail!("Use beats or seconds for cue timing."),
        };
        let slot = if row["slot"].is_null() {
            None
        } else {
            Some(
                row["slot"]
                    .as_u64()
                    .filter(|slot| *slot <= 15)
                    .context("Cue slot must be between 0 and 15.")?,
            )
        };
        template.push(CueRow {
            offset,
            length,
            beats,
            slot,
            row,
        });
    }
    let ids = array(&payload["ids"]);
    ensure!(
        !ids.is_empty() && ids.iter().all(Value::is_string),
        "Select tracks for cue generation."
    );
    let anchor = payload["anchor"].as_str().unwrap_or("start");
    let cue_name = payload["anchorName"].as_str().unwrap_or("").trim();
    ensure!(
        matches!(anchor, "start" | "end" | "cue") && (anchor != "cue" || !cue_name.is_empty()),
        "Choose a cue anchor. Enter its name when anchoring to an existing cue."
    );
    let state = lib.dispatch("listTracks", &json!({}))?;
    let tracks: std::collections::HashMap<_, _> = array(&state)
        .iter()
        .filter_map(|track| Some((track["id"].as_str()?, track)))
        .collect();
    let mut skipped = Vec::new();
    let mut updates = Vec::new();
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    for id in ids
        .iter()
        .filter_map(Value::as_str)
        .filter(|id| seen.insert(*id))
    {
        let Some(track) = tracks.get(id) else {
            skipped.push(json!({"id": id, "reason": "Track could not be found."}));
            continue;
        };
        if action != "generateCues" && track["archived"] == true {
            skipped.push(json!({"id": id, "reason": "Track is archived."}));
            continue;
        }
        let existing = array(&track["cues"]);
        let mut cues = if payload["overwrite"] == true {
            Vec::new()
        } else {
            existing.to_vec()
        };
        let mut grid: Vec<_> = array(&track["grid"])
            .iter()
            .filter_map(|mark| {
                let bpm = number(&mark["bpm"])?;
                (bpm > 0.0).then_some((number(&mark["time"])?, bpm))
            })
            .collect();
        grid.sort_by(|a, b| a.0.total_cmp(&b.0));
        if grid.is_empty()
            && let Some(bpm) = number(&track["bpm"]).filter(|bpm| *bpm > 0.0)
        {
            grid.push((0.0, bpm));
        }
        let duration = number(&track["duration"]).unwrap_or(0.0);
        let anchor_time = match anchor {
            "end" if duration > 0.0 => Some(duration),
            "cue" => existing
                .iter()
                .filter(|cue| {
                    cue["name"]
                        .as_str()
                        .is_some_and(|name| name.trim() == cue_name)
                })
                .filter_map(|cue| number(&cue["time"]))
                .min_by(f64::total_cmp),
            _ => None,
        };
        if anchor != "start" && anchor_time.is_none() {
            let reason = if anchor == "end" {
                "Track duration is unknown."
            } else {
                "Named anchor cue was not found."
            };
            skipped.push(json!({"id": id, "reason": reason}));
            continue;
        }
        let first_addition = cues.len();
        for CueRow {
            offset,
            length,
            beats,
            slot,
            row,
        } in &template
        {
            let mut start = anchor_time.unwrap_or(0.0) + offset;
            let mut end = start + length;
            if *beats {
                if grid.is_empty() {
                    continue;
                }
                let anchor_beat = anchor_time.map_or(0.0, |time| beat_at_time(&grid, time));
                start = beat_position(&grid, anchor_beat + offset);
                end = beat_position(&grid, anchor_beat + offset + length);
            }
            let start = round(start, 10000.0);
            let end = round(end, 10000.0);
            if !start.is_finite()
                || !end.is_finite()
                || start < 0.0
                || duration > 0.0 && (start >= duration || end > duration)
                || *length > 0.0 && end <= start
            {
                continue;
            }
            if cues.iter().any(|cue| {
                number(&cue["time"]).is_some_and(|time| (time - start).abs() < 0.015)
                    || slot.is_some() && cue["slot"].as_u64() == *slot
            }) {
                continue;
            }
            let mut cue = json!({"name": row["name"].as_str().unwrap_or_default(), "time": start, "type": "cue"});
            if let Some(slot) = slot {
                cue["slot"] = json!(slot);
            }
            if row["color"].as_str().is_some_and(|color| !color.is_empty()) {
                cue["color"] = row["color"].clone();
            }
            if *length > 0.0 {
                cue["type"] = json!("loop");
                cue["end"] = json!(end);
            }
            cues.push(cue);
        }
        if cues.len() > first_addition && cues != existing {
            let before = ["path", "archived", "cues", "grid", "bpm", "duration"]
                .into_iter()
                .map(|field| (field.to_owned(), track[field].clone()))
                .collect::<serde_json::Map<_, _>>();
            entries.push(json!({
                "id": id,
                "duration": duration,
                "markers": &cues[first_addition..],
                "replaced": existing.len() - first_addition,
            }));
            updates.push(json!({"id": id, "before": before, "changes": {"cues": cues}}));
        } else {
            let reason = if grid.is_empty() && template.iter().all(|row| row.beats) {
                "No usable beatgrid or tempo."
            } else {
                "Template fits no empty cue positions."
            };
            skipped.push(json!({"id": id, "reason": reason}));
        }
    }
    let stamp = || -> Result<String> {
        let mut hasher = Sha256::new();
        serde_json::to_writer(&mut hasher, &updates)?;
        serde_json::to_writer(&mut hasher, &skipped)?;
        Ok(format!("{:x}", hasher.finalize()))
    };
    if action == "previewCues" {
        return Ok(json!({"entries": entries, "skipped": skipped, "stamp": stamp()?}));
    }
    let selected = if action == "applyCuePreview" {
        ensure!(
            payload["stamp"].as_str() == Some(stamp()?.as_str()),
            "A track changed since this preview. Refresh the preview and try again."
        );
        let selected = payload["selectedIds"]
            .as_array()
            .context("Select tracks from the cue preview.")?;
        let selection: HashSet<_> = selected.iter().filter_map(Value::as_str).collect();
        ensure!(
            !selection.is_empty() && selection.len() == selected.len(),
            "Select tracks from the cue preview."
        );
        updates.retain(|item| item["id"].as_str().is_some_and(|id| selection.contains(id)));
        entries.retain(|item| item["id"].as_str().is_some_and(|id| selection.contains(id)));
        ensure!(
            updates.len() == selection.len(),
            "Select tracks from the cue preview."
        );
        updates
    } else {
        updates
    };
    let generated: usize = entries
        .iter()
        .map(|entry| array(&entry["markers"]).len())
        .sum();
    let updated = if selected.is_empty() {
        0
    } else {
        let result = lib.dispatch("updateTrackChanges", &json!({"updates": selected}))?;
        array(&result).len()
    };
    Ok(json!({"updated": updated, "generated": generated, "skipped": skipped}))
}

fn image_mime(data: &[u8]) -> Option<&'static str> {
    if !(16..=MAX_COVER).contains(&data.len()) {
        return None;
    }
    if data.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        Some("image/webp")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some("image/gif")
    } else {
        None
    }
}

pub(crate) fn media_file_signature(path: &Path) -> Option<FileSignature> {
    if !local_file(path) {
        return None;
    }
    target_signature(path)
}

#[derive(Clone)]
struct Cover {
    mime: Option<&'static str>,
    stamp: FileSignature,
    data: Option<Arc<[u8]>>,
    #[cfg(any(target_os = "macos", windows))]
    thumbnail: Arc<std::sync::OnceLock<Option<thumbnail::Image>>>,
}

type Cache = VecDeque<(String, Cover)>;
static COVER_CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(|| Mutex::new(VecDeque::new()));

fn cover(path: &Path, include_data: bool) -> Option<Cover> {
    if !path.is_absolute() {
        return None;
    }
    let signature = media_file_signature(path)?;
    let path = path.to_str()?;
    {
        let mut cache = COVER_CACHE.lock().ok()?;
        if let Some(index) = cache.iter().position(|(cached, cover)| {
            cached == path
                && cover.stamp == signature
                && (!include_data || cover.mime.is_none() || cover.data.is_some())
        }) {
            let entry = cache.remove(index)?;
            let result = entry.1.clone();
            cache.push_back(entry);
            return Some(result);
        }
    }
    let mut cover = Cover {
        mime: None,
        stamp: signature,
        data: None,
        #[cfg(any(target_os = "macos", windows))]
        thumbnail: Arc::default(),
    };
    if let Ok(probe) = Probe::open(path)
        && let Ok(audio) = probe
            .options(ParseOptions::new().read_properties(false))
            .read()
    {
        let image = audio
            .tags()
            .iter()
            .flat_map(|tag| tag.pictures())
            .filter_map(|picture| {
                let bytes = picture.data();
                let (mime, image) = (0..bytes.len().min(65)).find_map(|offset| {
                    image_mime(&bytes[offset..]).map(|mime| (mime, &bytes[offset..]))
                })?;
                Some((picture.pic_type() != PictureType::CoverFront, mime, image))
            })
            .min_by_key(|item| item.0);
        if let Some((_, mime, image)) = image {
            cover.mime = Some(mime);
            cover.data = Some(Arc::from(image));
        }
    }
    if let Ok(mut cache) = COVER_CACHE.lock() {
        cache.retain(|(cached, _)| cached != path);
        cache.push_back((path.into(), cover.clone()));
        if cache.len() > 256 {
            cache.pop_front();
        }
        let mut total: usize = cache
            .iter()
            .filter_map(|(_, cover)| cover.data.as_ref())
            .map(|data| data.len())
            .sum();
        for (_, entry) in cache.iter_mut() {
            if total <= 32 * 1024 * 1024 {
                break;
            }
            if let Some(data) = entry.data.take() {
                total -= data.len();
            }
        }
    }
    Some(cover)
}

fn cover_value(cover: Option<Cover>, include_data: bool) -> Value {
    let Some(cover) = cover else {
        return json!({"hasCover": false, "mime": null, "stamp": ""});
    };
    let [device, inode, size, modified, changed] = cover.stamp;
    let stamp = format!("{device:x}-{inode:x}-{size:x}-{modified:x}-{changed:x}");
    let mut result = json!({"hasCover": cover.mime.is_some(), "mime": cover.mime, "stamp": stamp});
    if include_data && let Some(data) = cover.data {
        result["data"] = json!(STANDARD.encode(data));
    }
    result
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) fn cover_thumbnail(path: &Path) -> Option<thumbnail::Image> {
    let mut cached = cover(path, false)?;
    cached.mime?;
    if cached.thumbnail.get().is_none() && cached.data.is_none() {
        cached = cover(path, true)?;
    }
    cached
        .thumbnail
        .get_or_init(|| thumbnail::generate(cached.mime?, cached.data.as_ref()?))
        .clone()
}

pub fn dispatch(lib: &Library, action: &str, payload: &Value) -> Result<Value> {
    match action {
        "generateSpectrogram" => {
            let id = payload["id"].as_str().context("Track ID is required.")?;
            spectrogram::generate(&lib.track_path(id)?)
        }
        "trackAudioSpecs" => {
            let id = payload["id"].as_str().context("Track ID is required.")?;
            audio_specs(&lib.track_path(id)?)
        }
        "trackAudioSpecsBatch" => {
            let ids = payload["ids"]
                .as_array()
                .context("Track IDs must be a list.")?;
            let paths = lib.track_paths(ids.iter().take(16).filter_map(Value::as_str))?;
            let specs = paths
                .into_iter()
                .filter_map(|(id, path)| {
                    let path = Path::new(&path);
                    if !local_file(path) {
                        return None;
                    }
                    audio_specs(path).ok().map(|specs| (id.to_owned(), specs))
                })
                .collect::<serde_json::Map<_, _>>();
            Ok(Value::Object(specs))
        }
        "analyzeTrack" => analyze(lib, payload),
        "keyAnalysisSettings" => key_analysis::settings(lib, None),
        "setKeyAnalysisMode" => key_analysis::settings(lib, Some(&payload["mode"])),
        "loadDemo" => load_demo(lib, payload),
        "generateCues" | "previewCues" | "applyCuePreview" => generate_cues(lib, action, payload),
        "trackCover" => {
            let id = payload["id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .context("Track ID is required.")?;
            let include_data = payload["includeData"] == true;
            let paths = lib.track_paths([id])?;
            let mut result = cover_value(
                paths
                    .get(id)
                    .and_then(|path| cover(Path::new(path), include_data)),
                include_data,
            );
            result["id"] = json!(id);
            Ok(result)
        }
        "trackCovers" => {
            let ids = payload["ids"]
                .as_array()
                .context("Track IDs must be a list.")?;
            let ids = ids.iter().take(128).filter_map(Value::as_str);
            let paths = lib.track_paths(ids.clone())?;
            let mut result = serde_json::Map::new();
            for id in ids {
                result.entry(id).or_insert_with(|| {
                    cover_value(
                        paths.get(id).and_then(|path| cover(Path::new(path), false)),
                        false,
                    )
                });
            }
            Ok(result.into())
        }
        _ => bail!("Unsupported audio action: {action}"),
    }
}

/// Writes 16-bit samples, interleaved if there are several channels.
#[cfg(test)]
fn write_test_wave(path: &Path, rate: u32, channels: u16, samples: &[i16]) -> Result<()> {
    let bytes = (samples.len() * 2) as u32;
    let mut data = b"RIFF".to_vec();
    data.extend((bytes + 36).to_le_bytes());
    data.extend(b"WAVEfmt ");
    data.extend(16u32.to_le_bytes());
    data.extend([1, 0]);
    data.extend(channels.to_le_bytes());
    data.extend(rate.to_le_bytes());
    data.extend((rate * u32::from(channels) * 2).to_le_bytes());
    data.extend((channels * 2).to_le_bytes());
    data.extend([16, 0]);
    data.extend(b"data");
    data.extend(bytes.to_le_bytes());
    data.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
    fs::write(path, data)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_average_groups_of_samples_across_packets() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("Odd.wav");
        // Five samples in a group, which no packet of a power of two holds evenly.
        let rate = 101_003;
        let frames: Vec<[i16; 2]> = (0..rate as i64 / 2)
            .map(|index| [(index * 7919 % 20_011) as i16 - 9_000, (index * 104_729 % 9_973) as i16])
            .collect();
        write_test_wave(&path, rate, 2, frames.as_flattened())?;
        let audio = decode_native(&path, DecodePurpose::Sections, &|| true)?;
        assert!((audio.rate - 20_200.6).abs() < 1e-9);
        assert!((audio.duration - frames.len() as f64 / f64::from(rate)).abs() < 1e-9);
        let expected: Vec<f32> = frames
            .as_chunks::<5>()
            .0
            .iter()
            .map(|group| {
                let sum: f32 = group.as_flattened().iter().map(|&sample| f32::from(sample)).sum();
                sum / 32_768.0 / 10.0
            })
            .collect();
        assert_eq!(audio.samples.len(), expected.len());
        for (sample, expected) in audio.samples.iter().zip(expected) {
            assert!((sample - expected).abs() < 1e-5);
        }
        Ok(())
    }

    #[test]
    fn reads_source_bit_depth_and_rate_from_a_24_bit_wave() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("24-bit.wav");
        let mut file = File::create(&path)?;
        file.write_all(b"RIFF")?;
        file.write_all(&42u32.to_le_bytes())?;
        file.write_all(b"WAVEfmt ")?;
        file.write_all(&16u32.to_le_bytes())?;
        file.write_all(&1u16.to_le_bytes())?; // PCM
        file.write_all(&2u16.to_le_bytes())?;
        file.write_all(&44_100u32.to_le_bytes())?;
        file.write_all(&264_600u32.to_le_bytes())?;
        file.write_all(&6u16.to_le_bytes())?;
        file.write_all(&24u16.to_le_bytes())?;
        file.write_all(b"data")?;
        file.write_all(&6u32.to_le_bytes())?;
        file.write_all(&[0; 6])?;
        drop(file);
        assert_eq!(
            audio_specs(&path)?,
            json!({"codec": "WAV (PCM)", "sampleRate": 44_100, "bitDepth": 24, "bitrateKbps": null})
        );
        Ok(())
    }

    #[test]
    fn waveform_only_decode_omits_samples_without_losing_duration() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("Pulse.wav");
        write_demo(&path, 118, 43, 0)?;
        let audio = decode(&path, DecodePurpose::Analyze { sample_seconds: 0 })?;
        let fingerprint = decode(&path, DecodePurpose::Fingerprint)?;
        assert!(audio.samples.is_empty());
        assert_eq!(audio.duration, fingerprint.duration);
        assert!(audio.duration > 0.0);
        assert!(
            audio
                .waveform
                .is_some_and(|waveform| !waveform.bins.is_empty())
        );
        assert!(fingerprint.waveform.is_none());
        assert!(!fingerprint.samples.is_empty());
        Ok(())
    }

    #[test]
    fn media_signatures_track_changes_to_symlink_targets() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("Pulse.wav");
        let link = directory.path().join("Link.wav");
        fs::write(&path, b"original")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&path, &link)?;
        // A symbolic link needs a right that not every Windows user has.
        #[cfg(windows)]
        fs::hard_link(&path, &link)?;
        let original = media_file_signature(&link).context("Missing signature for linked file.")?;
        assert_eq!(Some(original), media_file_signature(&path));
        fs::write(&path, b"new contents")?;
        assert_ne!(Some(original), media_file_signature(&link));
        Ok(())
    }

    #[test]
    fn explicit_reanalysis_replaces_only_requested_fields() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("Pulse.wav");
        write_demo(&path, 118, 43, 0)?;
        let lib = Library::open(&directory.path().join("catalog.sqlite"))?;
        let grid = json!([{"time": 1.25, "bpm": 86, "beat": 1}]);
        lib.dispatch(
            "importLibraryData",
            &json!({"tracks": [{"path": path, "bpm": 86, "grid": grid, "key": "8A"}]}),
        )?;
        let state = lib.dispatch("state", &json!({}))?;
        let id = &state["tracks"][0]["id"];
        let normal = dispatch(&lib, "analyzeTrack", &json!({"id": id}))?;
        assert_eq!(normal["bpm"].as_f64(), Some(86.0));
        assert_eq!(normal["grid"], grid);

        let protected = dispatch(
            &lib,
            "analyzeTrack",
            &json!({"id": id, "reanalyze": ["bpm", "grid"]}),
        )?;
        assert_eq!(protected["gridPreserved"], true);
        assert_eq!(protected["grid"], grid);
        assert_eq!(protected["bpm"], 86.0);
        assert!(
            dispatch(&lib, "analyzeTrack", &json!({
                "id": id, "reanalyze": ["bpm", "grid"], "replaceGrid": true, "expectedGrid": []
            })).is_err()
        );

        let bpm_only = dispatch(
            &lib,
            "analyzeTrack",
            &json!({"id": id, "reanalyze": ["bpm"]}),
        )?;
        let detected = bpm_only["bpm"]
            .as_f64()
            .context("Expected a detected tempo.")?;
        assert!((detected - 118.0).abs() < 2.0);
        assert_eq!(bpm_only["grid"], grid);
        assert_eq!(bpm_only["key"], "8A");

        let replaced = dispatch(
            &lib,
            "analyzeTrack",
            &json!({"id": id, "reanalyze": ["grid", "bpm"], "replaceGrid": true}),
        )?;
        assert_eq!(replaced["unresolved"], json!([]));
        assert_ne!(replaced["grid"], grid);
        assert_eq!(replaced["grid"][0]["bpm"], replaced["bpm"]);
        assert_eq!(replaced["key"], "8A");
        lib.dispatch("undo", &json!({}))?;
        assert_eq!(lib.dispatch("getTrack", &json!({"id": id}))?["grid"], grid);
        Ok(())
    }

    #[test]
    fn refit_uses_saved_events_and_preserves_a_manual_grid() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("Pulse.wav");
        write_demo(&path, 120, 43, 0)?;
        let lib = Library::open(&directory.path().join("catalog.sqlite"))?;
        lib.dispatch("importLibraryData", &json!({"tracks": [{"path":path}]}))?;
        let state = lib.dispatch("state", &json!({}))?;
        let id = state["tracks"][0]["id"].as_str().unwrap();
        let path = state["tracks"][0]["path"].as_str().unwrap();
        let key = crate::library::BeatCacheKey {
            track_id: id,
            path,
            signature: media_file_signature(Path::new(path)).unwrap(),
            generation: lib.analysis_generation(),
            detector: "beat-this-final0-rten-1.1.0-v1",
        };
        let beats: Vec<_> = (0..40).map(|beat| 0.21 + f64::from(beat) * 0.5).collect();
        let downbeats: Vec<_> = beats.iter().copied().step_by(4).collect();
        let request = json!({"id":id,"reanalyze":["bpm","grid"],"gridMode":"fixed","refitCached":true});
        assert!(dispatch(&lib, "analyzeTrack", &request).is_err());
        lib.store_beat_events(&key, 20.0, &beats, &downbeats)?;

        let result = dispatch(&lib, "analyzeTrack", &request)?;
        assert_eq!(result["usedCachedBeats"], true);
        assert_eq!(result["grid"][0]["gridMode"], "fixed");
        assert!((result["bpm"].as_f64().unwrap() - 120.0).abs() < 0.01);
        let first = result["grid"][0]["time"].as_f64().unwrap();
        assert!((first - 0.21).abs() < 0.01);

        let flexible = dispatch(&lib, "analyzeTrack", &json!({
            "id":id,"reanalyze":["grid","bpm"],"gridMode":"flexible","refitCached":true
        }))?;
        assert_eq!(flexible["usedCachedBeats"], true);
        assert_eq!(flexible["grid"][0]["gridMode"], "flexible");
        assert_eq!(flexible["grid"].as_array().unwrap().len(), 1);
        lib.dispatch("undo", &json!({}))?;
        assert_eq!(lib.dispatch("getTrack", &json!({"id":id}))?["grid"], result["grid"]);

        let manual = json!([{"time":0.5,"bpm":118.0,"beat":1}]);
        lib.dispatch("updateTrack", &json!({"id":id,"changes":{"grid":manual}}))?;
        assert!(dispatch(&lib, "analyzeTrack", &request).is_err());
        let mut replace = request;
        replace["replaceGrid"] = json!(true);
        assert!(dispatch(&lib, "analyzeTrack", &replace).is_err());
        assert_eq!(lib.dispatch("getTrack", &json!({"id":id}))?["grid"], manual);
        Ok(())
    }

    #[test]
    fn fast_key_analysis_fills_only_missing_keys_without_rebuilding_waveforms() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let catalog = directory.path().join("catalog.sqlite");
        let lib = Library::open(&catalog)?;
        assert_eq!(
            dispatch(&lib, "keyAnalysisSettings", &json!({}))?["mode"],
            "fast"
        );
        assert!(dispatch(&lib, "setKeyAnalysisMode", &json!({"mode": "unknown"})).is_err());
        dispatch(&lib, "setKeyAnalysisMode", &json!({"mode": "fast"}))?;
        let file = directory.path().join("Track.wav");
        write_demo(&file, 120, 45, 0)?;
        lib.dispatch(
            "importLibraryData",
            &json!({"tracks": [{"path": file, "key": "8A", "bpm": 119}]}),
        )?;
        let state = lib.dispatch("state", &json!({}))?;
        let id = &state["tracks"][0]["id"];
        let existing = dispatch(
            &lib,
            "analyzeTrack",
            &json!({"id": id, "missingKeyOnly": true}),
        )?;
        assert_eq!(existing["changes"], json!({}));
        assert_eq!(existing["key"], "8A");
        lib.dispatch("updateTrack", &json!({"id": id, "changes": {"key": ""}}))?;
        let filled = dispatch(
            &lib,
            "analyzeTrack",
            &json!({"id": id, "missingKeyOnly": true}),
        )?;
        assert!(
            filled["key"]
                .as_str()
                .is_some_and(|key| key.ends_with(" major") || key.ends_with(" minor"))
        );
        assert_eq!(filled["bpm"], json!(119.0));
        assert_eq!(filled["changes"], json!({"key": filled["key"]}));
        assert!(lib.dispatch("getWaveform", &json!({"id": id}))?.is_null());
        Ok(())
    }

    #[test]
    fn cue_preview_uses_named_anchors_and_rejects_stale_grids() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let lib = Library::open(&directory.path().join("catalog.sqlite"))?;
        let drop = json!({"name": "Drop", "time": 8.0, "slot": 0, "type": "cue"});
        let tracks: Vec<_> = ["First.wav", "Second.wav"]
            .into_iter()
            .map(|name| {
                json!({
                    "path": directory.path().join(name), "duration": 20.0,
                    "cues": [drop], "grid": [{"time": 0, "bpm": 120}, {"time": 6, "bpm": 60}]
                })
            })
            .collect();
        lib.dispatch("importLibraryData", &json!({"tracks": tracks}))?;
        let state = lib.dispatch("state", &json!({}))?;
        let ids: Vec<_> = array(&state["tracks"])
            .iter()
            .map(|track| &track["id"])
            .collect();
        let mut request = json!({
            "ids": ids, "anchor": "cue", "anchorName": "Drop",
            "template": [{"name": "Mix in", "offset": -4, "length": 3, "slot": 1}]
        });
        let preview = dispatch(&lib, "previewCues", &request)?;
        assert_eq!(array(&preview["entries"]).len(), 2);
        assert_eq!(preview["entries"][0]["markers"][0]["time"], 5.0);
        assert_eq!(preview["entries"][0]["markers"][0]["end"], 7.0);
        assert_eq!(
            lib.dispatch("getTrack", &json!({"id": ids[0]}))?["cues"],
            json!([drop])
        );

        request["stamp"] = preview["stamp"].clone();
        request["selectedIds"] = json!([ids[0]]);
        lib.dispatch(
            "updateTrack",
            &json!({"id": ids[0], "changes": {"grid": [{"time": 0, "bpm": 90}]}}),
        )?;
        assert!(dispatch(&lib, "applyCuePreview", &request).is_err());
        assert_eq!(
            lib.dispatch("getTrack", &json!({"id": ids[0]}))?["cues"],
            json!([drop])
        );

        request["stamp"] = dispatch(&lib, "previewCues", &request)?["stamp"].clone();
        let result = dispatch(&lib, "applyCuePreview", &request)?;
        assert_eq!(result["updated"], 1);
        assert_eq!(
            array(&lib.dispatch("getTrack", &json!({"id": ids[0]}))?["cues"]).len(),
            2
        );
        assert_eq!(
            lib.dispatch("getTrack", &json!({"id": ids[1]}))?["cues"],
            json!([drop])
        );
        lib.dispatch("undo", &json!({}))?;
        assert_eq!(
            lib.dispatch("getTrack", &json!({"id": ids[0]}))?["cues"],
            json!([drop])
        );
        Ok(())
    }
}
