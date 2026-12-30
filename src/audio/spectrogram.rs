use super::open_audio_container;
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use rustfft::num_complex::Complex32;
use serde_json::{Value, json};
use std::{f32::consts::TAU, path::Path};
use symphonia::core::{
    codecs::audio::AudioCodecId,
    errors::Error,
    formats::TrackType,
};
#[cfg(target_os = "macos")]
use symphonia::core::codecs::audio::well_known::CODEC_ID_AAC;

const WINDOW: usize = 2048;
const BANDS: usize = 256;
const MAX_COLUMNS: usize = 768;
const FLOOR_DB: f32 = -110.0;

pub(super) fn generate(path: &Path) -> Result<Value> {
    match try_open_native(path) {
        Ok((container, id, codec)) => {
            // Symphonia's AAC decoder ignores SBR (HE-AAC), reporting half the true sample rate.
            // On macOS, decode AAC through CoreAudio (`afconvert`) to preserve the full spectrum.
            #[cfg(target_os = "macos")]
            if codec == CODEC_ID_AAC
                && let Some(converted) = decode_via_afconvert(path)
                && let Ok((wav_container, wav_id, _)) = try_open_native(converted.path())
            {
                return compute(wav_container, wav_id);
            }
            let _ = codec;
            compute(container, id)
        }
        Err(native_error) => {
            #[cfg(target_os = "macos")]
            if let Some(converted) = decode_via_afconvert(path)
                && let Ok((wav_container, wav_id, _)) = try_open_native(converted.path())
            {
                return compute(wav_container, wav_id);
            }
            Err(native_error)
        }
    }
}

fn try_open_native(
    path: &Path,
) -> Result<(
    Box<dyn symphonia::core::formats::FormatReader>,
    u32,
    AudioCodecId,
)> {
    let container = open_audio_container(path)?;
    let track = container
        .default_track(TrackType::Audio)
        .context("The file contains no audio track.")?;
    let id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .context("The audio codec is unknown.")?;
    let codec = params.codec;
    Ok((container, id, codec))
}

#[cfg(target_os = "macos")]
fn decode_via_afconvert(path: &Path) -> Option<tempfile::NamedTempFile> {
    use std::process::{Command, Stdio};
    let temp = tempfile::Builder::new().suffix(".wav").tempfile().ok()?;
    let status = Command::new("/usr/bin/afconvert")
        .args(["-f", "WAVE", "-d", "LEF32"])
        .arg(path)
        .arg(temp.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    status.success().then_some(temp)
}

fn compute(
    mut container: Box<dyn symphonia::core::formats::FormatReader>,
    id: u32,
) -> Result<Value> {
    let params = container
        .tracks()
        .iter()
        .find(|track| track.id == id)
        .and_then(|track| track.codec_params.as_ref())
        .and_then(|params| params.audio())
        .context("The audio codec is unknown.")?;
    let mut decoder =
        symphonia::default::get_codecs().make_audio_decoder(params, &Default::default())?;
    let fft = openlib_dsp::forward_fft(WINDOW);
    let window: Vec<_> = (0..WINDOW)
        .map(|i| 0.5 - 0.5 * (TAU * i as f32 / WINDOW as f32).cos())
        .collect();
    let power_scale = (2.0 / window.iter().sum::<f32>()).powi(2);
    let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
    let mut spectrum = vec![Complex32::default(); WINDOW];
    let mut interleaved = Vec::<f32>::new();
    let mut samples = Vec::<f32>::new();
    // Store (sum_of_window_powers, window_count) per column for smooth RMS averaging.
    let mut columns: Vec<([f32; BANDS], u32)> = Vec::new();
    let mut windows_per_column = 1usize;
    let mut windows = 0usize;
    let mut rate = 0u32;
    let mut channels = 0usize;
    let mut frames = 0usize;

    let mut add_window = |samples: &[f32], channels: usize| {
        if windows / windows_per_column == MAX_COLUMNS {
            for i in 0..MAX_COLUMNS / 2 {
                let (left_sum, left_n) = columns[2 * i];
                let (right_sum, right_n) = columns[2 * i + 1];
                columns[i] = (
                    std::array::from_fn(|band| left_sum[band] + right_sum[band]),
                    left_n + right_n,
                );
            }
            columns.truncate(MAX_COLUMNS / 2);
            windows_per_column *= 2;
        }
        let column = windows / windows_per_column;
        if column == columns.len() {
            columns.push(([0.0; BANDS], 0));
        }
        // Compute power per channel after FFT (so opposite phases cannot cancel),
        // take the peak bin inside each frequency band to keep harmonics crisp,
        // and average power across channels & windows within each time column.
        let mut window_bands = [0.0f32; BANDS];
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
            let mut ch_bands = [0.0f32; BANDS];
            for (i, value) in spectrum[..WINDOW / 2].iter().enumerate() {
                let band = &mut ch_bands[i * BANDS / (WINDOW / 2)];
                *band = band.max(value.norm_sqr());
            }
            for band in 0..BANDS {
                window_bands[band] += ch_bands[band];
            }
        }
        let inv_ch = 1.0 / (channels.max(1) as f32);
        let (col_sum, col_n) = &mut columns[column];
        for band in 0..BANDS {
            col_sum[band] += window_bands[band] * inv_ch;
        }
        *col_n += 1;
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
    let range = -FLOOR_DB;
    let levels: Vec<_> = columns
        .iter()
        .flat_map(|(sum, count)| {
            let inv = 1.0 / (*count).max(1) as f32;
            sum.iter().map(move |power| {
                let mean_power = power * inv * power_scale;
                let db = 10.0 * mean_power.log10();
                ((db.clamp(FLOOR_DB, 0.0) - FLOOR_DB) * 255.0 / range).round() as u8
            })
        })
        .collect();
    Ok(json!({
        "columns": columns.len(), "bands": BANDS, "sampleRate": rate,
        "secondsPerColumn": (windows_per_column * WINDOW) as f64 / f64::from(rate),
        "duration": frames as f64 / f64::from(rate),
        "levels": STANDARD.encode(levels)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_wav(path: &Path, rate: u32, samples: &[i16]) {
        let data_len = (samples.len() * 2) as u32;
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for &s in samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn sine_wave_peaks_at_exact_frequency_band() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("tone.wav");
        let rate = 44100u32;
        let freq = 4410.0f32; // exact 20% of Nyquist (22050 Hz) -> band ~51
        let samples: Vec<i16> = (0..rate)
            .map(|i| ((TAU * freq * i as f32 / rate as f32).sin() * 30000.0) as i16)
            .collect();
        write_wav(&wav, rate, &samples);
        let val = generate(&wav).unwrap();
        let cols = val["columns"].as_u64().unwrap() as usize;
        let bands = val["bands"].as_u64().unwrap() as usize;
        let levels = STANDARD.decode(val["levels"].as_str().unwrap()).unwrap();
        assert_eq!(val["sampleRate"].as_u64(), Some(44100));
        assert_eq!(levels.len(), cols * bands);
        let mid_col = cols / 2;
        let col_slice = &levels[mid_col * bands..(mid_col + 1) * bands];
        let (peak_band, &peak_val) = col_slice
            .iter()
            .enumerate()
            .max_by_key(|&(_, v)| v)
            .unwrap();
        let expected_band = ((freq / (rate as f32 / 2.0)) * bands as f32).round() as usize;
        assert!(
            peak_band.abs_diff(expected_band) <= 1,
            "expected peak near band {expected_band}, got {peak_band}"
        );
        assert!(peak_val > 235, "expected near-0dB peak, got {peak_val}");
        // Far-away band should sit at 16-bit PCM quantization floor (~-96 dBFS -> < 40/255)
        assert!(col_slice[200] < 40, "expected quiet off-band, got {}", col_slice[200]);
    }
}
