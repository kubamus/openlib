//! The sound output on macOS.

use std::{
    ptr::NonNull,
    sync::{Arc, mpsc::Sender},
};

use anyhow::{Result, anyhow, ensure};
use block2::RcBlock;
use objc2::{
    AnyThread,
    rc::{Retained, autoreleasepool},
    runtime::{Bool, NSObjectProtocol, ProtocolObject},
};
use objc2_avf_audio::{
    AVAudioEngine, AVAudioEngineConfigurationChangeNotification, AVAudioSourceNode,
};
use objc2_core_audio_types::{AudioBufferList, AudioTimeStamp, AudioTimeStampFlags};
use objc2_foundation::{NSNotification, NSNotificationCenter};

use super::{
    super::stretch::pitch::{format, stereo},
    Message, Stage,
};

/// One source of sound, connected to the default device.
pub(super) struct Output {
    pub(super) number: u64,
    engine: Retained<AVAudioEngine>,
    observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

impl Output {
    pub(super) fn open(number: u64, stage: Arc<Stage>, messages: Sender<Message>) -> Result<Self> {
        autoreleasepool(|_| {
            let format = format()?;
            // SAFETY: only this thread uses the engine. The callback reaches nothing but the
            // stage, which it owns a share of.
            unsafe {
                let engine = AVAudioEngine::new();
                // Connecting to a missing device would end the whole program.
                ensure!(
                    engine.outputNode().outputFormatForBus(0).sampleRate() > 0.0,
                    "There is no sound output."
                );
                let block = RcBlock::new(
                    move |silent: NonNull<Bool>,
                          time: NonNull<AudioTimeStamp>,
                          frames: u32,
                          list: NonNull<AudioBufferList>| {
                        render(&stage, silent, time, frames, list)
                    },
                );
                let source = AVAudioSourceNode::initWithFormat_renderBlock(
                    AVAudioSourceNode::alloc(),
                    &format,
                    RcBlock::as_ptr(&block),
                );
                engine.attachNode(&source);
                engine.connect_to_format(&source, &engine.mainMixerNode(), Some(&format));
                // The engine must not be touched in here, so this only passes the news on.
                let changed = RcBlock::new(move |_: NonNull<NSNotification>| {
                    let _ = messages.send(Message::Changed(number));
                });
                let observer = NSNotificationCenter::defaultCenter()
                    .addObserverForName_object_queue_usingBlock(
                        Some(AVAudioEngineConfigurationChangeNotification),
                        Some(&engine),
                        None,
                        &changed,
                    );
                let output = Self {
                    number,
                    engine,
                    observer,
                };
                output
                    .engine
                    .startAndReturnError()
                    .map_err(|error| anyhow!("{}", error.localizedDescription()))?;
                Ok(output)
            }
        })
    }

    pub(super) fn running(&self) -> bool {
        unsafe { self.engine.isRunning() }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        unsafe {
            NSNotificationCenter::defaultCenter().removeObserver((*self.observer).as_ref());
            self.engine.stop();
        }
    }
}

/// The audio callback.
///
/// # Safety
/// The pointers must be those of a running render call.
unsafe fn render(
    stage: &Stage,
    silent: NonNull<Bool>,
    time: NonNull<AudioTimeStamp>,
    frames: u32,
    list: NonNull<AudioBufferList>,
) -> i32 {
    let (Some([left, right]), time) = (unsafe { (stereo(list, frames), time.as_ref()) }) else {
        return -1;
    };
    let host = if time.mFlags.contains(AudioTimeStampFlags::HostTimeValid) {
        seconds(time.mHostTime)
    } else {
        host_seconds()
    };
    if stage
        .with(|mixer| mixer.render(left, right, host))
        .is_none()
    {
        left.fill(0.0);
        right.fill(0.0);
        unsafe { silent.write(Bool::YES) };
    }
    0
}

#[repr(C)]
struct Timebase {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    fn mach_absolute_time() -> u64;
    fn mach_timebase_info(info: *mut Timebase) -> i32;
}

/// The clock that the device stamps its frames with.
pub(in super::super) fn host_seconds() -> f64 {
    seconds(unsafe { mach_absolute_time() })
}

fn seconds(ticks: u64) -> f64 {
    let mut base = Timebase { numer: 1, denom: 1 };
    // The system answers from a constant, so this is safe in the callback.
    unsafe { mach_timebase_info(&mut base) };
    ticks as f64 * f64::from(base.numer) / f64::from(base.denom.max(1)) / 1e9
}
