use std::{
    env,
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{Context, Result, ensure};
use beat_this::{BeatAnalysis, BeatThis, RtenRuntime, Runtime};
use symphonia::core::{errors::Error as DecodeError, formats::TrackType};

use super::{MAX_ANALYSIS_SECONDS, compatibility, open_audio_container};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    Full,
    Small,
}

pub(super) struct BeatEvents {
    pub(super) beats: Vec<f64>,
    pub(super) downbeats: Vec<f64>,
}

type Tracker = BeatThis<<RtenRuntime as Runtime>::Model>;

// Reuse the active model between tracks and serialize the CPU-intensive inference.
static TRACKER: Mutex<Option<(Mode, Tracker)>> = Mutex::new(None);

pub(super) fn detect(path: &Path, mode: Mode) -> Result<BeatEvents> {
    let mut cached = TRACKER
        .lock()
        .map_err(|_| anyhow::anyhow!("The Beat This! analysis worker stopped."))?;
    if cached.as_ref().is_none_or(|(current, _)| *current != mode) {
        let directory = model_directory();
        let filename = match mode {
            Mode::Full => "beat_this.onnx",
            Mode::Small => "beat_this_small.onnx",
        };
        let mel = directory.join("mel_spectrogram.onnx");
        let model = directory.join(filename);
        ensure!(
            mel.is_file() && model.is_file(),
            "Beat This! model files are missing. Run scripts/setup-beat-this.sh for a source build or use the packaged app."
        );
        let tracker = BeatThis::new(&RtenRuntime, &mel, &model)
            .context("Could not load the bundled Beat This! model.")?;
        *cached = Some((mode, tracker));
    }

    let (_, tracker) = cached.as_mut().expect("loaded beat tracker");
    let analysis = match analyze_file(tracker, path) {
        Err(error)
            if matches!(
                error.downcast_ref::<DecodeError>(),
                Some(DecodeError::Unsupported(_))
            ) =>
        {
            let temporary = tempfile::tempdir()?;
            let wave = temporary.path().join("converted.wav");
            compatibility::convert(path, &wave, MAX_ANALYSIS_SECONDS + 1, compatibility::NARROW)
                .context("Could not decode audio for Beat This! analysis.")?;
            analyze_file(tracker, &wave)?
        }
        result => result?,
    };
    Ok(BeatEvents {
        beats: analysis.beats.into_iter().map(f64::from).collect(),
        downbeats: analysis.downbeats.into_iter().map(f64::from).collect(),
    })
}

fn model_directory() -> PathBuf {
    if let Some(directory) = env::current_exe()
        .ok()
        .as_deref()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .map(|contents| contents.join("Resources/beat-this"))
        .filter(|directory| directory.is_dir())
    {
        return directory;
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/models/beat-this")
}

fn analyze_file(tracker: &mut Tracker, path: &Path) -> Result<BeatAnalysis> {
    let mut container = open_audio_container(path)?;
    let track = container
        .default_track(TrackType::Audio)
        .context("The file contains no audio track.")?;
    let track_id = track.id;
    let parameters = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .context("The audio format is unknown.")?;
    let mut decoder =
        symphonia::default::get_codecs().make_audio_decoder(parameters, &Default::default())?;
    let mut interleaved = Vec::<f32>::new();
    let mut mono = Vec::<f32>::new();
    let mut available_tracker = Some(tracker);
    let mut stream = None;
    let mut sample_rate = 0;
    let mut frames = 0u64;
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
        let channels = audio.spec().channels().count();
        ensure!(rate > 0 && channels > 0, "Invalid decoded audio format.");
        ensure!(
            sample_rate == 0 || sample_rate == rate,
            "The audio sample rate changed during decoding."
        );
        sample_rate = rate;
        frames += audio.frames() as u64;
        ensure!(
            frames <= u64::from(rate) * u64::from(MAX_ANALYSIS_SECONDS),
            "The audio is longer than two hours."
        );
        let pending = match &mut stream {
            Some(pending) => pending,
            slot @ None => slot.insert(
                available_tracker
                    .take()
                    .expect("first decoded packet")
                    .stream(rate)?,
            ),
        };
        audio.copy_to_vec_interleaved(&mut interleaved);
        mono.clear();
        mono.extend(interleaved.chunks_exact(channels).map(|samples| {
            let average = samples.iter().sum::<f32>() / channels as f32;
            if average.is_finite() {
                average.clamp(-1.0, 1.0)
            } else {
                0.0
            }
        }));
        pending.push(&mono)?;
    }
    stream
        .context("The track contains no decodable audio.")?
        .finish()
}
