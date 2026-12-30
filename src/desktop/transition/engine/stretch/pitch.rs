//! Moves the pitch with the unit of macOS.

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
pub(in super::super) fn format() -> Result<Retained<AVAudioFormat>> {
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
pub(in super::super) unsafe fn stereo<'a>(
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

/// Moves the pitch and nothing else.
pub(super) fn shift(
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
