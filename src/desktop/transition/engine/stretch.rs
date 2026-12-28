//! Changes the tempo and the key of a finished stretch of audio, away from the device.
//!
//! Apple's time and pitch unit rounds the tempo it is given: over 100 seconds it ends up to
//! 50 ms away. At its normal tempo it is exact. So the tempo is changed by resampling, which
//! moves the pitch, and the unit only puts the pitch where it belongs.

use std::{
    cell::Cell,
    ptr::{self, NonNull},
    slice,
};

use anyhow::{Context, Result, anyhow, ensure};
use block2::RcBlock;
use objc2::{
    AnyThread, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::Bool,
};
use objc2_avf_audio::{
    AVAudioEngine, AVAudioEngineManualRenderingMode, AVAudioEngineManualRenderingStatus,
    AVAudioFormat, AVAudioPCMBuffer, AVAudioSourceNode, AVAudioUnitTimePitch,
};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp};
use objc2_foundation::NSError;
use openlib::Region;

const BLOCK: u32 = 1024;
/// Silence that the pitch unit gets first, to settle.
const PRIME: usize = 8192;

/// 44.1 kHz stereo, each side in a buffer of its own.
pub(super) fn format() -> Result<Retained<AVAudioFormat>> {
    let rate = f64::from(Region::RATE);
    unsafe {
        AVAudioFormat::initStandardFormatWithSampleRate_channels(AVAudioFormat::alloc(), rate, 2)
    }
    .context("macOS offers no stereo audio format.")
}

/// The two buffers of a render call in `format`, or nothing if it is another format.
///
/// # Safety
/// `list` must come from the render call that is running.
pub(super) unsafe fn stereo<'a>(
    list: NonNull<AudioBufferList>,
    frames: u32,
) -> Option<[&'a mut [f32]; 2]> {
    unsafe {
        let list = list.as_ptr();
        let count = (*list).mNumberBuffers as usize;
        let buffers = slice::from_raw_parts_mut((&raw mut (*list).mBuffers).cast(), count);
        let [left, right] = buffers else { return None };
        let side = |buffer: &mut AudioBuffer| {
            let length = (frames as usize).min(buffer.mDataByteSize as usize / size_of::<f32>());
            (!buffer.mData.is_null())
                .then(|| slice::from_raw_parts_mut(buffer.mData.cast::<f32>(), length))
        };
        Some([side(left)?, side(right)?])
    }
}

/// `rate` times as fast and `semitones` higher. Frame `n` of the result is the input's
/// frame `n * rate`. `None` if there is nothing to change.
pub(super) fn stretch(
    region: &Region,
    rate: f64,
    semitones: i32,
    wanted: &(dyn Fn() -> bool + Sync),
) -> Result<Option<Region>> {
    if rate == 1.0 && semitones == 0 {
        return Ok(None);
    }
    let resampled = (rate != 1.0)
        .then(|| region.at_speed(rate, wanted))
        .transpose()?;
    let input = resampled.as_ref().unwrap_or(region);
    let cents = f64::from(semitones) * 100.0 - rate.log2() * 1200.0;
    if cents.abs() < 0.5 {
        return Ok(resampled);
    }
    let [left, right] = shift([&input.left, &input.right], cents, wanted)?;
    Ok(Some(Region {
        start: region.start,
        left,
        right,
    }))
}

/// Moves the pitch and nothing else.
fn shift(
    input: [&[f32]; 2],
    cents: f64,
    wanted: &(dyn Fn() -> bool + Sync),
) -> Result<[Vec<f32>; 2]> {
    let sides = input.map(|side| (side.as_ptr(), side.len()));
    let position = Cell::new(0usize);
    let supply = move |_: NonNull<Bool>,
                       _: NonNull<AudioTimeStamp>,
                       frames: u32,
                       list: NonNull<AudioBufferList>| {
        let begin = position.replace(position.get() + frames as usize);
        // SAFETY: called by the engine below, which is gone before `input` is.
        let Some(buffers) = (unsafe { stereo(list, frames) }) else {
            return -1;
        };
        for (buffer, (samples, length)) in buffers.into_iter().zip(sides) {
            let samples = unsafe { slice::from_raw_parts(samples, length) };
            for (index, output) in (begin..).zip(buffer) {
                let index = index.checked_sub(PRIME);
                *output = *index.and_then(|index| samples.get(index)).unwrap_or(&0.0);
            }
        }
        0
    };
    autoreleasepool(|_| {
        let format = format()?;
        let block = RcBlock::new(supply);
        // SAFETY: the engine belongs to this thread and renders only when asked to.
        unsafe {
            let engine = AVAudioEngine::new();
            engine
                .enableManualRenderingMode_format_maximumFrameCount_error(
                    AVAudioEngineManualRenderingMode::Offline,
                    &format,
                    BLOCK,
                )
                .map_err(|error| anyhow!("{}", error.localizedDescription()))?;
            let source = AVAudioSourceNode::initWithFormat_renderBlock(
                AVAudioSourceNode::alloc(),
                &format,
                RcBlock::as_ptr(&block),
            );
            let unit = AVAudioUnitTimePitch::new();
            unit.setPitch(cents as f32);
            engine.attachNode(&source);
            engine.attachNode(&unit);
            engine.connect_to_format(&source, &unit, Some(&format));
            engine.connect_to_format(&unit, &engine.mainMixerNode(), Some(&format));
            engine
                .startAndReturnError()
                .map_err(|error| anyhow!("{}", error.localizedDescription()))?;
            let result = render(&engine, &format, input[0].len(), wanted);
            engine.stop();
            result
        }
    })
}

/// # Safety
/// `engine` must be running in manual mode with `format`.
unsafe fn render(
    engine: &AVAudioEngine,
    format: &AVAudioFormat,
    count: usize,
    wanted: &(dyn Fn() -> bool + Sync),
) -> Result<[Vec<f32>; 2]> {
    let buffer = unsafe {
        AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(AVAudioPCMBuffer::alloc(), format, BLOCK)
    }
    .context("There is no memory for the audio.")?;
    let mut output = [Vec::with_capacity(count), Vec::with_capacity(count)];
    let mut done = 0;
    // The unit makes up for its own delay, so only the silence before the input is dropped.
    while done < PRIME + count {
        ensure!(wanted(), "Preparing was cancelled.");
        let frames = (PRIME + count - done).min(BLOCK as usize);
        // objc2 leaves this method out. The status alone tells whether it worked.
        let status: AVAudioEngineManualRenderingStatus = unsafe {
            msg_send![
                engine,
                renderOffline: frames as u32,
                toBuffer: &*buffer,
                error: ptr::null_mut::<*mut NSError>()
            ]
        };
        ensure!(
            status == AVAudioEngineManualRenderingStatus::Success,
            "macOS could not change the key."
        );
        let skip = PRIME.saturating_sub(done).min(frames);
        let channels = unsafe { slice::from_raw_parts(buffer.floatChannelData(), 2) };
        for (side, channel) in output.iter_mut().zip(channels) {
            let samples = unsafe { slice::from_raw_parts(channel.as_ptr(), frames) };
            side.extend_from_slice(&samples[skip..]);
        }
        done += frames;
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clicks(seconds: usize) -> (Region, Vec<usize>) {
        let mut side = vec![0.0; seconds * 44_100];
        let places: Vec<usize> = (0..seconds * 2 - 2)
            .map(|index| 22_050 * (index + 1) + index * 37 % 900)
            .collect();
        for place in &places {
            side[*place] = 0.9;
        }
        let region = Region {
            start: 0.0,
            left: side.clone(),
            right: side,
        };
        (region, places)
    }

    /// The middle of the energy around `near`.
    fn heard_at(side: &[f32], near: usize) -> f64 {
        let (mut sum, mut moment) = (0.0, 0.0);
        let near = near.saturating_sub(5000)..(near + 5000).min(side.len());
        for (index, sample) in near.clone().zip(&side[near]) {
            let power = f64::from(*sample).powi(2);
            sum += power;
            moment += power * index as f64;
        }
        moment / sum
    }

    #[test]
    fn clicks_stay_within_two_milliseconds_at_every_speed_and_key() -> Result<()> {
        // A long one for each speed, to find any drift, and a short one for each key.
        let (long, short) = (clicks(90), clicks(5));
        let cases: Vec<_> = [(0.9, -6), (1.0, 5), (1.0123, 0), (1.1, 6)]
            .map(|case| (&long, case))
            .into_iter()
            .chain([0.9, 0.95, 1.0, 1.05, 1.1].into_iter().flat_map(|rate| {
                let short = &short;
                (-6..=6).map(move |semitones| (short, (rate, semitones)))
            }))
            .collect();
        std::thread::scope(|scope| {
            for thread in 0..4 {
                let cases = cases.iter().skip(thread).step_by(4);
                scope.spawn(move || {
                    for ((region, places), (rate, semitones)) in cases {
                        let result = stretch(region, *rate, *semitones, &|| true).unwrap();
                        let output = result.as_ref().unwrap_or(region);
                        for place in places {
                            let wanted = *place as f64 / rate;
                            let late = heard_at(&output.left, wanted as usize) - wanted;
                            assert!(
                                late.abs() < 88.0,
                                "{rate} {semitones:+}: {late:.0} frames at {place}"
                            );
                        }
                    }
                });
            }
        });
        Ok(())
    }

    #[test]
    fn the_pitch_is_kept_or_moved_as_asked() -> Result<()> {
        let tone = |frequency: f64| -> Vec<f32> {
            (0..44_100 * 4)
                .map(|index| {
                    (f64::from(index) / 44_100.0 * frequency * std::f64::consts::TAU).sin() as f32
                        * 0.5
                })
                .collect()
        };
        let region = Region {
            start: 0.0,
            left: tone(440.0),
            right: tone(660.0),
        };
        for (rate, semitones) in [(1.08, 0), (0.92, 3), (1.0, -5)] {
            let output = stretch(&region, rate, semitones, &|| true)?.context("no change")?;
            let factor = (f64::from(semitones) / 12.0).exp2();
            for (side, frequency) in [(&output.left, 440.0), (&output.right, 660.0)] {
                let middle = &side[44_100..88_200];
                let turns = middle
                    .windows(2)
                    .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
                    .count() as f64;
                assert!((turns - frequency * factor).abs() < 3.0, "{turns}");
                let loudest = middle.iter().fold(0.0_f32, |peak, x| peak.max(x.abs()));
                assert!((0.4..0.6).contains(&loudest), "{loudest}");
            }
        }
        assert!(stretch(&region, 1.0, 0, &|| true)?.is_none());
        assert!(stretch(&region, 1.0, 1, &|| false).is_err());
        Ok(())
    }
}
