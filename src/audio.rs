mod compatibility;
mod spectrogram;
#[cfg(target_os = "macos")]
mod thumbnail;

use crate::library::{FileSignature, Library, signature_from_metadata};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use lofty::{
    config::ParseOptions,
    file::{AudioFile, TaggedFileExt},
    picture::PictureType,
    probe::Probe,
    tag::ItemKey,
};
use rustfft::{FftPlanner, num_complex::Complex32};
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
    io::MediaSourceStream,
};
use tempfile::NamedTempFile;

const RATE: f64 = 11025.0;
const RESOLUTION: u32 = 100;
const MAX_ANALYSIS_SECONDS: u32 = 7200;
const KEY_SAMPLE_SECONDS: u32 = 1800;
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
    fn new(rate: f64) -> Self {
        Self {
            rate,
            bins: Vec::new(),
            count: 0,
            end: (rate / f64::from(RESOLUTION)).ceil() as usize,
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
            ((self.bins.len() / 4 + 1) as f64 * self.rate / f64::from(RESOLUTION)).ceil() as usize;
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
            != ((self.bins.len() / 4) as f64 * self.rate / f64::from(RESOLUTION)).ceil() as usize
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
    Analyze { sample_seconds: u32 },
}

impl DecodePurpose {
    fn sample_seconds(self) -> u32 {
        match self {
            Self::Verify => 0,
            Self::Fingerprint => KEY_SAMPLE_SECONDS,
            Self::Analyze { sample_seconds } => sample_seconds,
        }
    }
}

struct DecodedAudio {
    duration: f64,
    rate: f64,
    samples: Vec<f32>,
    waveform: Option<Waveform>,
}

pub(crate) fn decode_first_audio(path: &Path) -> Result<()> {
    decode(path, DecodePurpose::Verify).map(|_| ())
}

pub(crate) fn fingerprint_samples(path: &Path) -> Result<(Vec<f32>, f64, f64)> {
    let audio = decode(path, DecodePurpose::Fingerprint)?;
    Ok((audio.samples, audio.rate, audio.duration))
}

fn decode(path: &Path, purpose: DecodePurpose) -> Result<DecodedAudio> {
    match decode_native(path, purpose) {
        Err(error)
            if matches!(
                error.downcast_ref::<DecodeError>(),
                Some(DecodeError::Unsupported(_))
            ) =>
        {
            let temporary = tempfile::tempdir()?;
            let wave = temporary.path().join("converted.wav");
            let seconds = if matches!(purpose, DecodePurpose::Verify) {
                1
            } else {
                MAX_ANALYSIS_SECONDS
            };
            compatibility::convert(path, &wave, seconds).with_context(|| {
                format!("The native decoder does not support this audio format ({error})")
            })?;
            decode_native(&wave, purpose)
        }
        result => result,
    }
}

fn open_audio_container(path: &Path) -> Result<Box<dyn FormatReader>> {
    let stream = MediaSourceStream::new(Box::new(File::open(path)?), Default::default());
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

fn decode_native(path: &Path, purpose: DecodePurpose) -> Result<DecodedAudio> {
    let mut container = open_audio_container(path)?;
    let track = container
        .default_track(TrackType::Audio)
        .context("The file contains no audio track.")?;
    let track_id = track.id;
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
    while let Some(packet) = container.next_packet()? {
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
        let channels = audio.spec().channels().count();
        ensure!(channels > 0, "The audio track contains no channels.");
        let result = decoded.get_or_insert_with(|| {
            source_rate = rate;
            step = (f64::from(rate) / RATE).round().max(1.0) as usize;
            frame_limit = (rate as usize).saturating_mul(MAX_ANALYSIS_SECONDS as usize);
            let rate = f64::from(rate) / step as f64;
            sample_limit = (rate * f64::from(purpose.sample_seconds())).round() as usize;
            DecodedAudio {
                duration: 0.0,
                rate,
                samples: Vec::new(),
                waveform: matches!(purpose, DecodePurpose::Analyze { .. })
                    .then(|| Waveform::new(rate)),
            }
        });
        if matches!(purpose, DecodePurpose::Verify) {
            break;
        }
        let frames = audio.frames().min(frame_limit - frame_count);
        let start = (step - frame_count % step) % step;
        if start < frames && (result.waveform.is_some() || result.samples.len() < sample_limit) {
            audio.copy_to_vec_interleaved(&mut interleaved);
            for frame in interleaved[..frames * channels]
                .chunks_exact(channels)
                .skip(start)
                .step_by(step)
            {
                let mono = frame.iter().sum::<f32>() / channels as f32;
                let sample = if mono.is_finite() {
                    mono.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                if let Some(waveform) = result.waveform.as_mut() {
                    waveform.push(sample);
                }
                if result.samples.len() < sample_limit {
                    result.samples.push(sample);
                }
            }
        }
        frame_count += frames;
        if frame_count == frame_limit {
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

fn offsets(length: usize, size: usize, maximum: usize) -> impl Iterator<Item = usize> {
    let count = (length / size).min(maximum);
    (0..count).map(move |index| (length - size) * index / count.saturating_sub(1).max(1))
}

fn centered(mut profile: [f32; 12]) -> [f32; 12] {
    let mean = profile.iter().sum::<f32>() / 12.0;
    profile.iter_mut().for_each(|value| *value -= mean);
    let norm = profile
        .iter()
        .map(|value| value * value)
        .sum::<f32>()
        .sqrt();
    if norm > 0.0 {
        profile.iter_mut().for_each(|value| *value /= norm);
    }
    profile
}

fn musical_key(samples: &[f32], rate: f64) -> Option<(String, f64)> {
    const WINDOW: usize = 8192;
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
    ];
    const MAJOR: [f32; 12] = [
        6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
    ];
    const MINOR: [f32; 12] = [
        6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
    ];
    if samples.len() < 3 * WINDOW {
        return None;
    }
    static FFT: LazyLock<Arc<dyn rustfft::Fft<f32>>> =
        LazyLock::new(|| FftPlanner::new().plan_fft_forward(WINDOW));
    static WEIGHTS: LazyLock<Vec<f32>> = LazyLock::new(|| {
        (0..WINDOW)
            .map(|index| (0.5 - 0.5 * (TAU * index as f64 / (WINDOW - 1) as f64).cos()) as f32)
            .collect()
    });
    let mut spectrum = vec![Complex32::default(); WINDOW];
    let mut mags = vec![0.0f32; WINDOW / 2];
    let mut scratch = vec![Complex32::default(); FFT.get_inplace_scratch_len()];
    let bin_hz = rate / WINDOW as f64;
    let lower = ((55.0 / bin_hz).round() as usize).max(2);
    let upper = ((1500.0 / bin_hz).round() as usize).min(WINDOW / 2 - 1);
    if lower >= upper {
        return None;
    }
    let mut chroma = [0.0; 12];
    let mut usable = 0;
    for offset in offsets(samples.len(), WINDOW, 12) {
        for (output, (sample, weight)) in spectrum
            .iter_mut()
            .zip(samples[offset..offset + WINDOW].iter().zip(WEIGHTS.iter()))
        {
            *output = Complex32::new(sample * weight, 0.0);
        }
        FFT.process_with_scratch(&mut spectrum, &mut scratch);
        for (magnitude, sample) in mags.iter_mut().zip(&spectrum) {
            *magnitude = sample.norm();
        }
        let loudest = mags[lower..upper].iter().copied().fold(0.0, f32::max);
        if loudest < WINDOW as f32 * 2.0 / 32768.0 {
            continue;
        }
        let mut frame = [0.0; 12];
        for index in lower..upper {
            let [left, center, right] = [mags[index - 1], mags[index], mags[index + 1]];
            if center <= left.max(right).max(loudest * 0.07) {
                continue;
            }
            let fraction = 0.5 * (right - left) / (2.0 * center - left - right);
            let midi =
                69.0 + 12.0 * (((index as f64 + f64::from(fraction)) * bin_hz / 440.0).log2());
            let nearest = midi.round();
            if (midi - nearest).abs() <= 0.4 {
                frame[(nearest as i32).rem_euclid(12) as usize] +=
                    center * (1.0 - (midi - nearest).abs() as f32);
            }
        }
        let energy = frame.iter().sum::<f32>();
        if energy > 0.0
            && frame
                .iter()
                .filter(|value| **value > energy * 0.025)
                .count()
                >= 2
        {
            for (value, note) in chroma.iter_mut().zip(frame) {
                *value += note / energy;
            }
            usable += 1;
        }
    }
    let floor = chroma.iter().sum::<f32>() * 0.035;
    if usable < 3 || chroma.iter().filter(|value| **value > floor).count() < 3 {
        return None;
    }
    let measured = centered(chroma);
    let mut ranked = Vec::with_capacity(24);
    for (mode, profile) in [("major", MAJOR), ("minor", MINOR)] {
        for (root, name) in NAMES.iter().enumerate() {
            let expected = centered(std::array::from_fn(|note| profile[(note + 12 - root) % 12]));
            let score = measured
                .iter()
                .zip(expected)
                .map(|(a, b)| a * b)
                .sum::<f32>();
            ranked.push((score, name, mode));
        }
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (score, name, mode) = ranked[0];
    (score >= 0.72 && score - ranked[1].0 >= 0.045)
        .then(|| (format!("{name} {mode}"), round(f64::from(score), 100.0)))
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
    let bpm_wanted = wants("bpm", existing_bpm == 0.0);
    let grid_wanted = wants("grid", array(&track["grid"]).is_empty());
    let key_wanted = wants("key", track["key"].as_str().unwrap_or_default().is_empty());
    let sample_seconds = if key_wanted {
        KEY_SAMPLE_SECONDS
    } else if bpm_wanted || grid_wanted {
        TEMPO_SAMPLE_SECONDS
    } else {
        0
    };
    let audio = decode(path, DecodePurpose::Analyze { sample_seconds })
        .with_context(|| format!("Could not decode {} for audio analysis.", path.display()))?;
    let waveform = audio
        .waveform
        .context("Audio analysis did not produce a waveform.")?;
    let mut changes = json!({"peaks": waveform.overview()});
    let hint = if bpm_wanted { 0.0 } else { existing_bpm };
    if (bpm_wanted || grid_wanted)
        && let Some((bpm, anchor)) = tempo(&audio.samples, audio.rate, hint)
    {
        if bpm_wanted {
            changes["bpm"] = json!(bpm);
        }
        if grid_wanted {
            changes["grid"] =
                json!([{"time": anchor, "bpm": if hint > 0.0 { hint } else { bpm }, "beat": 1}]);
        }
    }
    if number(&track["duration"]).unwrap_or(0.0) == 0.0 {
        changes["duration"] = json!(audio.duration);
    }
    let mut confidence = None;
    if key_wanted && let Some((key, score)) = musical_key(&audio.samples, audio.rate) {
        changes["key"] = json!(key);
        confidence = Some(score);
    }
    let unresolved: Vec<_> = fields
        .iter()
        .flatten()
        .filter(|&&field| changes.get(field).is_none())
        .collect();
    let background =
        fields.is_none() && payload["background"] == true && payload["recordUndo"] != true;
    let (saved, committed) = lib.save_analysis_with_replacements(
        id,
        location,
        signature,
        generation,
        &changes,
        audio.duration,
        RESOLUTION,
        &waveform.bins,
        background,
        fields.as_deref().map(|fields| (fields, &track)),
    )?;
    Ok(
        json!({"peaks": saved["peaks"], "bpm": saved["bpm"], "grid": saved["grid"], "duration": saved["duration"],
        "key": saved["key"], "keyConfidence": confidence, "changes": committed, "unresolved": unresolved}),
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
    let metadata = path.metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }
    signature_from_metadata(&metadata)
}

#[derive(Clone)]
struct Cover {
    mime: Option<&'static str>,
    stamp: FileSignature,
    data: Option<Arc<[u8]>>,
    #[cfg(target_os = "macos")]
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
        #[cfg(target_os = "macos")]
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

#[cfg(target_os = "macos")]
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
                    if !path.is_absolute() || !path.is_file() {
                        return None;
                    }
                    audio_specs(path).ok().map(|specs| (id.to_owned(), specs))
                })
                .collect::<serde_json::Map<_, _>>();
            Ok(Value::Object(specs))
        }
        "analyzeTrack" => analyze(lib, payload),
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

#[cfg(test)]
mod tests {
    use super::*;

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

    #[cfg(unix)]
    #[test]
    fn media_signatures_track_changes_to_symlink_targets() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("Pulse.wav");
        let link = directory.path().join("Link.wav");
        fs::write(&path, b"original")?;
        std::os::unix::fs::symlink(&path, &link)?;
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
            &json!({"id": id, "reanalyze": ["grid", "bpm"]}),
        )?;
        assert_eq!(replaced["unresolved"], json!([]));
        assert_ne!(replaced["grid"], grid);
        assert_eq!(replaced["grid"][0]["bpm"].as_f64(), Some(detected));
        assert_eq!(replaced["key"], "8A");
        lib.dispatch("undo", &json!({}))?;
        assert_eq!(lib.dispatch("getTrack", &json!({"id": id}))?["grid"], grid);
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
