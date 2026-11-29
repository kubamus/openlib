use super::open_audio_container;
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use rustfft::{FftPlanner, num_complex::Complex32};
use serde_json::{Value, json};
use std::{f32::consts::TAU, path::Path};
use symphonia::core::{errors::Error, formats::TrackType};

const WINDOW: usize = 2048;
const BANDS: usize = 256;
const MAX_COLUMNS: usize = 768;

pub(super) fn generate(path: &Path) -> Result<Value> {
    let mut container = open_audio_container(path)?;
    let track = container
        .default_track(TrackType::Audio)
        .context("The file contains no audio track.")?;
    let id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .context("The audio codec is unknown.")?;
    let mut decoder =
        symphonia::default::get_codecs().make_audio_decoder(params, &Default::default())?;
    let fft = FftPlanner::new().plan_fft_forward(WINDOW);
    let window: Vec<_> = (0..WINDOW)
        .map(|i| 0.5 - 0.5 * (TAU * i as f32 / WINDOW as f32).cos())
        .collect();
    let amplitude_scale = 2.0 / window.iter().sum::<f32>();
    let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
    let mut spectrum = vec![Complex32::default(); WINDOW];
    let mut interleaved = Vec::<f32>::new();
    let mut samples = Vec::<f32>::new();
    let mut columns: Vec<[f32; BANDS]> = Vec::new();
    let mut windows_per_column = 1;
    let mut windows = 0;
    let mut rate = 0;
    let mut channels = 0;
    let mut frames = 0;

    let mut add_window = |samples: &[f32], channels: usize| {
        if windows / windows_per_column == MAX_COLUMNS {
            // Merge adjacent time bins by peak power to preserve narrow bursts.
            for i in 0..MAX_COLUMNS / 2 {
                columns[i] =
                    std::array::from_fn(|band| columns[2 * i][band].max(columns[2 * i + 1][band]));
            }
            columns.truncate(MAX_COLUMNS / 2);
            windows_per_column *= 2;
        }
        let column = windows / windows_per_column;
        if column == columns.len() {
            columns.push([0.0; BANDS]);
        }
        // Combine the channel spectra after the FFT so opposite phases cannot cancel.
        for channel in 0..channels {
            for (i, value) in spectrum.iter_mut().enumerate() {
                let sample = samples.get(i * channels + channel).copied().unwrap_or(0.0);
                *value = Complex32::new(
                    if sample.is_finite() {
                        sample * window[i]
                    } else {
                        0.0
                    },
                    0.0,
                );
            }
            fft.process_with_scratch(&mut spectrum, &mut scratch);
            for (i, value) in spectrum[..WINDOW / 2].iter().enumerate() {
                let power = &mut columns[column][i * BANDS / (WINDOW / 2)];
                *power = power.max(value.norm_sqr());
            }
        }
        windows += 1;
    };
    while let Some(packet) = container.next_packet()? {
        if packet.track_id != id {
            continue;
        }
        let audio = match decoder.decode(&packet) {
            Ok(audio) => audio,
            Err(Error::DecodeError(_)) => continue,
            Err(error) => return Err(error.into()),
        };
        if audio.is_empty() {
            continue;
        }
        let spec = audio.spec();
        if rate == 0 {
            rate = spec.rate();
            channels = spec.channels().count();
        }
        ensure!(
            rate > 0 && channels > 0 && spec.rate() == rate && spec.channels().count() == channels,
            "The audio format changed during decoding."
        );
        audio.copy_to_vec_interleaved(&mut interleaved);
        for frame in interleaved[..audio.frames() * channels].chunks_exact(channels) {
            samples.extend_from_slice(frame);
            if samples.len() == WINDOW * channels {
                add_window(&samples, channels);
                samples.clear();
            }
        }
        frames += audio.frames();
    }
    ensure!(frames > 0, "The file contains no decodable audio.");
    if !samples.is_empty() {
        add_window(&samples, channels);
    }
    let levels: Vec<_> = columns
        .iter()
        .flatten()
        .map(|power| {
            let db = 10.0 * (power * amplitude_scale.powi(2)).log10();
            ((db.clamp(-90.0, 0.0) + 90.0) * 255.0 / 90.0).round() as u8
        })
        .collect();
    Ok(json!({
        "columns": columns.len(), "bands": BANDS, "sampleRate": rate,
        "secondsPerColumn": (windows_per_column * WINDOW) as f64 / f64::from(rate),
        "duration": frames as f64 / f64::from(rate),
        "levels": STANDARD.encode(levels)
    }))
}
