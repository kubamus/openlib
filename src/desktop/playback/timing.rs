//! What time it is in the track: a steady clock, and how late the sound comes out.

use std::time::{Duration, Instant};
#[cfg(target_os = "macos")]
use std::{ffi::c_void, ptr};

/// A larger error than this is a real jump, not jitter.
const SNAP: f64 = 0.015;
/// How long the clock takes to close most of a small error.
const SETTLE: Duration = Duration::from_millis(250);

/// Runs with the wall clock and leans towards the player's own, noisier one.
#[derive(Default)]
pub(in crate::desktop) struct SteadyClock(Option<(Instant, f64)>);

impl SteadyClock {
    /// Forgets the past, so the next reading is taken as it is.
    pub(in crate::desktop) fn reset(&mut self) {
        self.0 = None;
    }

    /// The steady time at `now`, given the player's reading for the same moment.
    pub(in crate::desktop) fn read(&mut self, now: Instant, measured: f64) -> f64 {
        let steady = self.0.map_or(measured, |(then, last)| {
            let elapsed = now.saturating_duration_since(then).as_secs_f64();
            let expected = last + elapsed;
            let error = measured - expected;
            if error.abs() > SNAP {
                return measured;
            }
            let share = 1.0 - (-elapsed / SETTLE.as_secs_f64()).exp();
            (expected + error * share).max(last)
        });
        self.0 = Some((now, steady));
        steady
    }
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct PropertyAddress {
    selector: u32,
    scope: u32,
    element: u32,
}

#[cfg(target_os = "macos")]
#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyData(
        object: u32,
        address: *const PropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> i32;
}

#[cfg(target_os = "macos")]
const SYSTEM_OBJECT: u32 = 1;
#[cfg(target_os = "macos")]
const GLOBAL: [u8; 4] = *b"glob";
#[cfg(target_os = "macos")]
const OUTPUT: [u8; 4] = *b"outp";

/// Reads one number, or the first of a list of them.
#[cfg(target_os = "macos")]
fn property<T: Copy + Default>(object: u32, selector: [u8; 4], scope: [u8; 4]) -> Option<T> {
    let address = PropertyAddress {
        selector: u32::from_be_bytes(selector),
        scope: u32::from_be_bytes(scope),
        element: 0,
    };
    let mut value = T::default();
    let mut size = size_of::<T>() as u32;
    // SAFETY: CoreAudio writes at most `size` bytes, the size of `value`. Every type
    // asked for below is a plain number.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            &address,
            0,
            ptr::null(),
            &mut size,
            (&raw mut value).cast(),
        )
    };
    (status == 0 && size as usize == size_of::<T>()).then_some(value)
}

/// Seconds between the player's clock and the sound leaving the default output.
#[cfg(target_os = "macos")]
pub(in crate::desktop) fn output_latency() -> f64 {
    let read = || {
        let device: u32 = property(SYSTEM_OBJECT, *b"dOut", GLOBAL)?;
        let rate: f64 = property(device, *b"nsrt", GLOBAL)?;
        // Not every device and stream has a latency of its own.
        let device_frames: u32 = property(device, *b"ltnc", OUTPUT).unwrap_or(0);
        let stream_frames = property(device, *b"stm#", OUTPUT)
            .and_then(|stream: u32| property::<u32>(stream, *b"ltnc", GLOBAL))
            .unwrap_or(0);
        Some(latency_seconds(device_frames, stream_frames, rate))
    };
    read().unwrap_or(0.0)
}

/// The device's own clock counts all of it on Windows.
#[cfg(windows)]
pub(in crate::desktop) fn output_latency() -> f64 {
    0.0
}

/// No real output is a second late, so such an answer counts as none.
#[cfg(target_os = "macos")]
fn latency_seconds(device_frames: u32, stream_frames: u32, rate: f64) -> f64 {
    let seconds = (f64::from(device_frames) + f64::from(stream_frames)) / rate;
    if rate > 0.0 && (0.0..1.0).contains(&seconds) {
        seconds
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f64 = 1.0 / 60.0;

    fn at(start: Instant, seconds: f64) -> Instant {
        start + Duration::from_secs_f64(seconds)
    }

    #[test]
    fn jitter_is_smoothed_and_time_never_runs_backwards() {
        let start = Instant::now();
        let mut clock = SteadyClock::default();
        let mut last = 0.0;
        for frame in 0..600 {
            let now = f64::from(frame) * FRAME;
            // Up to 8 ms off, in no order.
            let noise = f64::from(frame * 7919 % 17 - 8) * 0.001;
            let shown = clock.read(at(start, now), 10.0 + now + noise);
            assert!(shown >= last);
            last = shown;
            if frame > 60 {
                assert!((shown - 10.0 - now).abs() < 0.002, "{frame}: {shown}");
            }
        }
    }

    #[test]
    fn a_steady_error_is_closed_and_a_jump_is_taken_at_once() {
        let start = Instant::now();
        let mut clock = SteadyClock::default();
        clock.read(start, 5.0);
        // 10 ms behind: held back a little each frame, never reversed.
        let first = clock.read(at(start, FRAME), 5.0 + FRAME - 0.010);
        assert!(first > 5.0 + FRAME - 0.002 && first < 5.0 + FRAME);
        for frame in 2..=90 {
            let now = f64::from(frame) * FRAME;
            clock.read(at(start, now), 5.0 + now - 0.010);
        }
        let settled = clock.read(at(start, 91.0 * FRAME), 5.0 + 91.0 * FRAME - 0.010);
        assert!((settled - (5.0 + 91.0 * FRAME - 0.010)).abs() < 0.0005);
        assert_eq!(clock.read(at(start, 92.0 * FRAME), 2.0), 2.0);
        // After a reset even a small step back is taken as it is.
        clock.reset();
        assert_eq!(clock.read(at(start, 92.0 * FRAME), 1.999), 1.999);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_absurd_latency_counts_as_none() {
        assert!((latency_seconds(600, 16, 48_000.0) - 616.0 / 48_000.0).abs() < 1e-9);
        for (device, stream, rate) in [
            (u32::MAX, u32::MAX, 48_000.0),
            (48_000, 0, 48_000.0),
            (600, 0, 0.0),
            (0, 0, 0.0),
            (600, 0, -1.0),
            (600, 0, f64::NAN),
        ] {
            assert_eq!(latency_seconds(device, stream, rate), 0.0);
        }
    }
}
