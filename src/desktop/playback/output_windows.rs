//! The default sound device on Windows, as 44.1 kHz stereo. Windows itself converts that to
//! whatever rate and channels the device has.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use anyhow::{Context, Result, anyhow};
use cpal::{
    BufferSize, ErrorKind, StreamConfig, StreamInstant,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use openlib::Region;
use windows::{
    Win32::System::{
        Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
        Threading::AvSetMmThreadCharacteristicsW,
    },
    core::w,
};

/// The most frames that are asked for at once.
const CHUNK: usize = 1024;

pub(in crate::desktop) struct Output {
    broken: Arc<AtomicBool>,
    _stream: cpal::Stream,
}

impl Output {
    /// Plays what `fill` writes. It gets both sides, silent and of the same length, and the
    /// time by `host_seconds` at which their first frame will be heard. It runs in the audio
    /// callback, so it may not allocate, free, lock or wait. `broke` is called when the
    /// device went away or another one became the default.
    pub(in crate::desktop) fn open(
        mut fill: impl FnMut(&mut [f32], &mut [f32], f64) + Send + 'static,
        mut broke: impl FnMut() + Send + 'static,
    ) -> Result<Self> {
        let device = cpal::default_host()
            .default_output_device()
            .context("There is no sound output.")?;
        let config = StreamConfig {
            channels: 2,
            sample_rate: Region::RATE,
            buffer_size: BufferSize::Default,
        };
        let mut sides = [[0.0_f32; CHUNK]; 2];
        let mut raised = false;
        let broken = Arc::new(AtomicBool::new(false));
        let failed = Arc::clone(&broken);
        let stream = device
            .build_output_stream(
                config,
                move |samples: &mut [f32], info| {
                    if !raised {
                        raised = true;
                        raise_priority();
                    }
                    let mut host = instant_seconds(info.timestamp().playback);
                    for chunk in samples.chunks_mut(CHUNK * 2) {
                        let count = chunk.len() / 2;
                        let [left, right] = &mut sides;
                        let (left, right) = (&mut left[..count], &mut right[..count]);
                        left.fill(0.0);
                        right.fill(0.0);
                        fill(left, right, host);
                        for (frame, (left, right)) in
                            chunk.chunks_exact_mut(2).zip(left.iter().zip(right.iter()))
                        {
                            frame.copy_from_slice(&[*left, *right]);
                        }
                        host += count as f64 / f64::from(Region::RATE);
                    }
                },
                move |error: cpal::Error| {
                    let harmless =
                        matches!(error.kind(), ErrorKind::Xrun | ErrorKind::RealtimeDenied);
                    if !harmless && !failed.swap(true, Ordering::AcqRel) {
                        broke();
                    }
                },
                None,
            )
            .map_err(|error| anyhow!("The sound output could not be opened. {error}"))?;
        stream
            .play()
            .map_err(|error| anyhow!("The sound output could not be started. {error}"))?;
        Ok(Self {
            broken,
            _stream: stream,
        })
    }

    pub(in crate::desktop) fn running(&self) -> bool {
        !self.broken.load(Ordering::Acquire)
    }
}

/// Asks Windows to run this thread before ordinary ones, as every audio program does.
fn raise_priority() {
    // SAFETY: both arguments are plain. If it fails the sound plays at normal priority.
    let _ = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut 0) };
}

fn instant_seconds(instant: StreamInstant) -> f64 {
    instant.as_nanos() as f64 / 1e9
}

/// The clock that the device stamps its frames with.
pub(in crate::desktop) fn host_seconds() -> f64 {
    let (mut count, mut frequency) = (0, 0);
    // SAFETY: both only write the number they are given. Neither can fail.
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
        let _ = QueryPerformanceFrequency(&mut frequency);
    }
    count as f64 / frequency.max(1) as f64
}
