//! The engine without a device: the mixer as plain code, and preparing.

use std::{
    f64::consts::TAU,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::Ordering,
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::Result;
use openlib::{Region, platform::Canonical, transition::Plan};
use serde_json::json;

use super::{
    Engine, Event, Request, Side,
    device::{Message, host_seconds, start},
    mixer::{Controls, Deck, Mixer, Prepared, RATE},
    prepare::{Preparer, build, prepare_now},
};

const HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// One value for both sides of every frame.
fn region(frames: usize, sample: impl Fn(usize) -> f32) -> Arc<Region> {
    let left: Vec<f32> = (0..frames).map(sample).collect();
    Arc::new(Region {
        start: 0.0,
        right: left.clone(),
        left,
    })
}

fn deck(audio: Arc<Region>, anchor: i64, bar: f64, bars: u32) -> Deck {
    Deck {
        original: audio,
        changed: None,
        rate: 1.0,
        anchor,
        loops: (1..=bars).map(|bars| bar * f64::from(bars)).collect(),
    }
}

struct Rig {
    controls: Arc<Controls>,
    mixer: Mixer,
    serial: u64,
    block: usize,
}

impl Rig {
    fn new(pair: Prepared) -> Self {
        let controls = Arc::new(Controls::default());
        controls.cue(Some(Arc::new(pair)), 0, 1);
        controls.play.store(1, Ordering::Relaxed);
        Self {
            mixer: Mixer::new(Arc::clone(&controls)),
            controls,
            serial: 1,
            block: 0,
        }
    }

    /// Renders in blocks of changing size.
    fn run(&mut self, frames: usize) -> Vec<f32> {
        let mut left = vec![7.0; frames];
        let mut right = vec![7.0; frames];
        let mut done = 0;
        while done < frames {
            self.block = (self.block * 31 + 97) % 701 + 1;
            let end = (done + self.block).min(frames);
            self.mixer
                .render(&mut left[done..end], &mut right[done..end], 0.0);
            done = end;
        }
        assert_eq!(left, right);
        left
    }

    fn seek(&mut self, t: i64) {
        self.serial += 1;
        self.controls.cue(None, t, self.serial);
    }
}

/// The frames of all single clicks.
fn clicks(output: &[f32]) -> Vec<usize> {
    output
        .iter()
        .enumerate()
        .filter(|(_, sample)| sample.abs() > 0.05)
        .map(|(index, _)| index)
        .collect()
}

fn largest_step(output: &[f32]) -> f32 {
    output
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

/// A click on `anchor` and on every bar after it, `height` tall.
fn clicking(frames: usize, anchor: i64, bar: f64, height: f32) -> Arc<Region> {
    let mut side = vec![0.0; frames];
    for index in 0.. {
        let place = anchor + (f64::from(index) * bar).round() as i64;
        match side.get_mut(place as usize) {
            Some(sample) => *sample = height,
            None => break,
        }
    }
    Arc::new(Region {
        start: 0.0,
        left: side.clone(),
        right: side,
    })
}

#[test]
fn both_anchors_and_all_bars_fall_on_the_same_frame() {
    let bar = 20_000.37;
    let mut rig = Rig::new(Prepared {
        decks: [
            deck(clicking(300_000, 40_000, bar, 0.4), 40_000, bar, 4),
            deck(clicking(300_000, 9_000, bar, 0.4), 9_000, bar, 4),
        ],
        lead: 40_000,
        overlap: 100_000,
        tail: 40_000,
    });
    rig.controls.set_fade(Some(0.5));
    let output = rig.run(180_000);
    let expected: Vec<usize> = (0..7)
        .map(|index| 40_000 + (f64::from(index) * bar).round() as usize)
        .collect();
    assert_eq!(clicks(&output), expected);
    for place in expected {
        // Both at once: half the power each, and the headroom.
        assert!((output[place] - 0.8 * HALF * HALF).abs() < 1e-3);
    }
}

#[test]
fn hundreds_of_loop_turns_keep_the_beat_to_the_frame() {
    let bar = 9_999.63;
    let pair = || Prepared {
        decks: [
            deck(clicking(200_000, 5_000, bar, 0.4), 5_000, bar, 16),
            deck(clicking(200_000, 3_000, bar, 0.4), 3_000, bar, 16),
        ],
        lead: 5_000,
        overlap: 40_000,
        tail: 10_000,
    };
    // Loops of 1 and 3 bars both click on every bar of the first.
    let bars = 900;
    let turns = &|from, to, fade, name: &str| {
        let mut rig = Rig::new(pair());
        rig.controls.set_loop(0, from);
        rig.controls.set_loop(1, to);
        rig.controls.set_fade(Some(fade));
        let heard = clicks(&rig.run((f64::from(bars) * bar) as usize));
        assert_eq!(heard.len(), bars as usize, "{name}");
        for (index, place) in (0..).zip(heard) {
            let wanted = 5_000 + (f64::from(index) * bar).round() as i64;
            assert!((place as i64 - wanted).abs() <= 1, "{name} at bar {index}");
        }
    };
    // Each is minutes of sound of its own, so they run side by side.
    thread::scope(|scope| {
        for (from, to) in [(1, 3), (3, 1), (4, 7)] {
            for (fade, name) in [(0.0, "from"), (1.0, "to")] {
                scope.spawn(move || turns(from, to, fade, name));
            }
        }
    });
}

/// A slope whose height tells the frame.
fn slope(frames: usize) -> Arc<Region> {
    region(frames, move |index| index as f32 / frames as f32 * 0.8)
}

fn frame_of(sample: f32, frames: usize) -> i64 {
    (f64::from(sample) / f64::from(HALF) / 0.8 * frames as f64).round() as i64
}

const LONG: usize = 200_000;

fn slopes(overlap: i64) -> Rig {
    Rig::new(Prepared {
        decks: [
            deck(slope(LONG), 10_000, 5_000.0, 16),
            deck(slope(LONG), 30_000, 5_000.0, 16),
        ],
        lead: 10_000,
        overlap,
        tail: 10_000,
    })
}

fn close_to(sample: f32, frame: i64) {
    let heard = frame_of(sample, LONG);
    assert!((heard - frame).abs() <= 1, "{heard} instead of {frame}");
}

#[test]
fn without_its_loop_a_track_goes_on_from_where_it_is() {
    let mut rig = slopes(100_000);
    rig.controls.set_fade(Some(0.0));
    rig.controls.set_loop(0, 2);
    // Two turns of 10 000 frames and 3 000 more.
    let output = rig.run(33_000);
    close_to(output[32_999], 12_999);
    rig.controls.set_loop(0, 0);
    let output = rig.run(20_000);
    close_to(output[19_999], 32_999);
    // A loop that ends before the head brings it back in step: 33 000 is 3 000 into a bar.
    rig.controls.set_loop(0, 1);
    let output = rig.run(5_400);
    close_to(output[399], 13_399);
    close_to(output[5_399], 13_399);
}

#[test]
fn a_nudge_moves_the_incoming_track_at_once_and_positive_is_later() {
    let mut rig = slopes(100_000);
    rig.controls.set_fade(Some(1.0));
    let output = rig.run(20_000);
    close_to(output[19_999], 39_999);
    rig.controls.set_nudge(100);
    let output = rig.run(2_000);
    close_to(output[1_999], 41_999 - 4_410);
    rig.controls.set_nudge(-100);
    let output = rig.run(2_000);
    close_to(output[1_999], 43_999 + 4_410);
    rig.controls.set_nudge(9_000);
    let output = rig.run(2_000);
    close_to(output[1_999], 45_999 - 22_050);
    rig.controls.set_nudge(0);
    let output = rig.run(2_000);
    close_to(output[1_999], 47_999);

    // Before the entry it only changes how the track comes in.
    let mut rig = slopes(100_000);
    rig.controls.set_fade(Some(1.0));
    rig.controls.set_loop(1, 1);
    rig.run(5_000);
    rig.controls.set_nudge(50);
    let output = rig.run(8_000);
    // But for what the other side leaves at the very end of the fader.
    assert!(output[..4_700].iter().all(|sample| sample.abs() < 1e-6));
    close_to(output[7_999], 33_000 - 2_205 - 1);
    // Inside a loop it stays inside.
    let output = rig.run(3_000);
    close_to(output[2_999], 31_000 + 5_000 - 2_205 - 1 - 1);
}

#[test]
fn the_fade_keeps_the_power_and_can_be_taken_over() {
    let flat = |height: f32| region(LONG, move |_| height);
    let pair = |a, b| Prepared {
        decks: [
            deck(flat(a), 10_000, 5_000.0, 16),
            deck(flat(b), 30_000, 5_000.0, 16),
        ],
        lead: 10_000,
        overlap: 50_000,
        tail: 10_000,
    };
    let a = Rig::new(pair(0.5, 0.0)).run(69_000);
    let b = Rig::new(pair(0.0, 0.5)).run(69_000);
    let full = 0.5 * HALF;
    for frame in (200..69_000).step_by(100) {
        let power = (a[frame].powi(2) + b[frame].powi(2)).sqrt();
        assert!((power - full).abs() < 1e-3, "{frame}: {power}");
        assert!(a[frame + 1] <= a[frame] + 1e-6 && b[frame + 1] >= b[frame] - 1e-6);
    }
    assert!((a[35_000] - b[35_000]).abs() < 1e-3);
    assert!(b[9_700] == 0.0 && a[60_010].abs() < 1e-3);

    let mut rig = Rig::new(pair(0.5, 0.0));
    rig.run(1_000);
    rig.controls.set_fade(Some(1.0));
    let output = rig.run(4_000);
    assert!(output[3_999].abs() < 1e-6 && largest_step(&output) < 0.002);
    rig.controls.set_fade(None);
    assert!((rig.run(4_000)[3_999] - full).abs() < 1e-5);
    // Full tracks at any place of the fader stay below the top.
    let loud = Rig::new(pair(1.3, 1.3)).run(69_000);
    assert!(loud.iter().all(|sample| sample.abs() <= 1.0));
}

#[test]
fn it_ends_after_the_tail_or_with_the_incoming_track() {
    let ended = |rig: &Rig| rig.controls.ended.load(Ordering::Relaxed);
    let mut rig = slopes(50_000);
    let output = rig.run(69_990);
    assert!(!ended(&rig) && output[69_000] > 0.0);
    let output = rig.run(500);
    assert!(ended(&rig) && rig.controls.play.load(Ordering::Relaxed) == 0);
    assert!(output[10..].iter().all(|sample| *sample == 0.0));
    let moment = rig.controls.heard(1.0).unwrap();
    assert!((moment.t - 70_000.0 / RATE).abs() < 1e-9 && moment.frames == 0);

    let mut rig = slopes(190_000);
    rig.run(179_900);
    assert!(!ended(&rig));
    // 200 000 frames, entered at 30 000 when 10 000 had passed.
    rig.run(200);
    assert!(ended(&rig));

    // A loop has no end. Afterwards the incoming track gets its tail.
    let mut rig = slopes(50_000);
    rig.controls.set_loop(0, 4);
    rig.run(150_000);
    assert!(!ended(&rig));
    rig.controls.set_loop(0, 0);
    rig.run(9_900);
    assert!(!ended(&rig));
    rig.run(200);
    assert!(ended(&rig));
}

#[test]
fn a_jump_sets_both_heads_and_a_pause_keeps_them() {
    let mut rig = slopes(100_000);
    rig.controls.set_fade(Some(0.0));
    rig.controls.set_loop(0, 1);
    rig.run(18_000);
    rig.controls.set_loop(0, 0);
    rig.seek(50_000);
    // 131 or 132 frames to fade out, then from there.
    let output = rig.run(2_132);
    close_to(output[2_131], 51_999);
    rig.controls.play.store(0, Ordering::Relaxed);
    let output = rig.run(1_000);
    assert!(output[200..].iter().all(|sample| *sample == 0.0));
    rig.controls.play.store(1, Ordering::Relaxed);
    let output = rig.run(1_000);
    close_to(output[999], 52_999 + 132);
    // Where the looping head would be if it had looped all along.
    rig.controls.set_loop(0, 1);
    rig.seek(23_000);
    let output = rig.run(1_132);
    close_to(output[1_131], 13_999);
    // The other side is where it belongs too.
    rig.controls.set_fade(Some(1.0));
    let output = rig.run(3_000);
    close_to(output[2_999], 46_999);
}

#[test]
fn nothing_that_is_done_while_playing_clicks() {
    let tone = |step: f64| {
        region(400_000, move |index| {
            (index as f64 * step).sin() as f32 * 0.6
        })
    };
    let pair = || Prepared {
        decks: [
            deck(tone(0.011), 30_000, 7_001.4, 16),
            deck(tone(0.013), 40_000, 7_001.4, 16),
        ],
        lead: 30_000,
        overlap: 80_000,
        tail: 30_000,
    };
    let mut rig = Rig::new(pair());
    rig.controls.set_volume(0.9);
    let mut output = rig.run(3_000);
    let mut random = 12_345_u32;
    for round in 0..600 {
        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let value = random >> 8;
        match value % 9 {
            0 => rig.controls.set_loop(0, value / 9 % 5),
            1 => rig.controls.set_loop(1, value / 9 % 5),
            2 | 3 => rig.controls.set_nudge((value / 9 % 1000) as i32 - 500),
            4 => rig.controls.set_fade(Some((value / 9 % 100) as f32 / 99.0)),
            5 => rig.controls.set_fade(None),
            6 => rig.seek(i64::from(value / 9 % 130_000)),
            7 => rig.controls.set_volume((value / 9 % 100) as f32 / 99.0),
            _ => {
                rig.serial += 1;
                rig.controls.cue(
                    Some(Arc::new(pair())),
                    i64::from(value / 9 % 90_000),
                    rig.serial,
                );
            }
        }
        output.extend(rig.run(200 + (value % 1_500) as usize));
        rig.controls
            .play
            .store(u64::from(round % 40 != 0), Ordering::Relaxed);
        rig.controls.sweep();
    }
    assert!(largest_step(&output) < 0.02, "{}", largest_step(&output));
    assert!(output.iter().any(|sample| sample.abs() > 0.3));
}

#[test]
fn old_pairs_are_freed_outside_the_mixer() {
    let pair = |height: f32| {
        Arc::new(Prepared {
            decks: [
                deck(region(LONG, move |_| height), 100, 5_000.0, 4),
                deck(region(LONG, |_| 0.0), 100, 5_000.0, 4),
            ],
            lead: 100,
            overlap: 100_000,
            tail: 100,
        })
    };
    let controls = Arc::new(Controls::default());
    let mut mixer = Mixer::new(Arc::clone(&controls));
    let pairs = [pair(0.1), pair(0.2), pair(0.3)];
    controls.play.store(1, Ordering::Relaxed);
    let mut render = |frames: usize| {
        let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
        mixer.render(&mut left, &mut right, 0.0);
        left[frames - 1]
    };
    controls.cue(Some(Arc::clone(&pairs[0])), 0, 1);
    render(1_000);
    // One that the mixer never sees, and a jump that keeps the new pair.
    controls.cue(Some(Arc::clone(&pairs[1])), 0, 2);
    assert_eq!(Arc::strong_count(&pairs[1]), 2);
    controls.cue(Some(Arc::clone(&pairs[2])), 0, 3);
    controls.cue(None, 500, 4);
    assert_eq!(Arc::strong_count(&pairs[1]), 1);
    let heard = render(1_000);
    assert!((heard - 0.3 * HALF).abs() < 1e-3, "{heard}");
    assert_eq!(Arc::strong_count(&pairs[0]), 2);
    controls.sweep();
    assert_eq!(Arc::strong_count(&pairs[0]), 1);
    mixer.clear(5);
    controls.sweep();
    assert_eq!(Arc::strong_count(&pairs[2]), 1);

    // The close of an older preview comes late: the new one is in use, or about to be.
    controls.cue(Some(Arc::clone(&pairs[0])), 700, 7);
    mixer.settle(0.0);
    mixer.clear(6);
    controls.sweep();
    assert_eq!(Arc::strong_count(&pairs[0]), 2);
    assert!((controls.heard(1.0).unwrap().t - 700.0 / RATE).abs() < 1e-9);
    controls.cue(Some(Arc::clone(&pairs[1])), 0, 9);
    mixer.clear(8);
    mixer.settle(0.0);
    controls.sweep();
    let counts = [0, 1].map(|index| Arc::strong_count(&pairs[index]));
    assert_eq!(counts, [1, 2]);
}

#[test]
fn a_pause_after_a_long_loop_goes_on_from_there() {
    let mut rig = slopes(50_000);
    rig.controls.set_fade(Some(1.0));
    rig.controls.set_loop(1, 4);
    // The whole transition lasts 70 000.
    rig.run(95_000);
    rig.controls.play.store(0, Ordering::Relaxed);
    rig.run(1_000);
    let paused = rig.controls.heard(1.0).unwrap().t;
    assert!(paused > 95_000.0 / RATE && !rig.controls.finished.load(Ordering::Relaxed));
    rig.controls.play.store(1, Ordering::Relaxed);
    let output = rig.run(1_000);
    // 86 131 since the anchor, in turns of 20 000.
    close_to(output[999], 30_000 + 86_000 - 80_000 + 131);
    // Also in the tail that follows the loop.
    rig.controls.set_loop(1, 0);
    rig.run(3_000);
    rig.controls.play.store(0, Ordering::Relaxed);
    rig.run(1_000);
    assert!(!rig.controls.finished.load(Ordering::Relaxed));
}

#[test]
fn a_loop_finds_its_place_after_any_time() {
    let mut rig = slopes(50_000);
    rig.controls.set_fade(Some(0.0));
    rig.controls.set_loop(0, 1);
    rig.seek(10_000 + 5_000 * 8_000_000_000 + 1_234);
    let output = rig.run(1_132);
    close_to(output[1_131], 10_000 + 1_234 + 1_131);
}

#[test]
fn a_nudged_beat_sounds_where_its_mark_is_drawn() {
    use crate::desktop::transition::picture::Lane;
    let anchor = 50_000;
    for millis in [500, -500] {
        let mut rig = Rig::new(Prepared {
            decks: [
                deck(region(LONG, |_| 0.0), 60_000, 5_000.0, 4),
                deck(clicking(LONG, anchor, 1e6, 0.4), anchor, 5_000.0, 4),
            ],
            lead: 60_000,
            overlap: 80_000,
            tail: 1_000,
        });
        rig.controls.set_nudge(millis);
        rig.controls.set_fade(Some(1.0));
        // Later than the entry, or else it is left out.
        let first = if millis < 0 { None } else { Some(82_050) };
        let heard = clicks(&rig.run(100_000)).first().copied();
        assert_eq!(heard, first);
        let lane = Lane {
            anchor: f64::from(anchor as i32) / RATE,
            lead: 60_000.0 / RATE,
            rate: 1.0,
        };
        let drawn = lane.nudged(millis).t(lane.anchor) * RATE;
        assert!((drawn - 60_000.0 - f64::from(millis) * 44.1).abs() < 1e-6);
        // What the head says lies under the playhead.
        rig.seek(90_000);
        rig.run(1_000);
        let now = rig.controls.heard(0.0).unwrap();
        assert!((lane.nudged(millis).t(now.heads[1]) - now.t).abs() < 1e-6);
    }
}

#[test]
fn the_time_that_is_heard_follows_the_device_clock() {
    let mut rig = slopes(100_000);
    let mut side = [vec![0.0; 441], vec![0.0; 441]];
    for block in 0..200 {
        let [left, right] = &mut side;
        rig.mixer
            .render(left, right, 10.0 + f64::from(block) * 0.01);
    }
    let moment = rig.controls.heard(10.505).unwrap();
    assert!((moment.t - 0.505).abs() < 1e-6 && moment.serial == 1);
    assert!((moment.heads[0] - 0.505).abs() < 1e-6);
    assert!((moment.heads[1] - (30_000.0 / RATE + 0.505 - 10_000.0 / RATE)).abs() < 1e-6);
    // Before the first sound, and after the last block that was rendered.
    assert_eq!(rig.controls.heard(9.0).unwrap().t, 0.0);
    assert!((rig.controls.heard(99.0).unwrap().t - 2.0).abs() < 1e-6);
}

fn write_wave(path: &Path, seconds: u32, sample: impl Fn(f64) -> f64) -> Result<()> {
    let count = seconds * Region::RATE;
    let mut bytes = Vec::with_capacity(count as usize * 2 + 44);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(count * 2 + 36).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    for field in [16, 0x1_0001, Region::RATE, Region::RATE * 2, 0x10_0002] {
        bytes.extend_from_slice(&field.to_le_bytes());
    }
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(count * 2).to_le_bytes());
    for index in 0..count {
        let sample = sample(f64::from(index) / RATE) * 32_767.0;
        bytes.extend_from_slice(&(sample as i16).to_le_bytes());
    }
    std::fs::write(path, bytes)?;
    Ok(())
}

/// 8 bars at 120 BPM into a track at `120 * 1/rate`, both with their anchor at 10 s.
fn plan(rate: f64, semitones: i32, end: f64) -> Plan {
    let side = |anchor: f64, start: f64, bar: f64| {
        json!({"trackId": "t", "anchor": anchor, "start": start, "end": end, "label": "",
            "confidence": 1.0, "bpm": 240.0 / bar, "barSeconds": bar, "downbeatKnown": true,
            "barsAfter": 8, "loopEnds": (1..=8).map(|n| anchor + bar * f64::from(n)).collect::<Vec<_>>()})
    };
    serde_json::from_value(json!({
        "from": side(10.0, 6.0, 2.0), "to": side(10.0, 9.0, 2.0 * rate), "lead": 4.0,
        "overlap": 16.0, "tail": 4.0, "total": 24.0, "overlapBars": 8, "rate": rate,
        "synced": true, "syncNote": "", "semitones": semitones, "keyFrom": "8A", "keyTo": "8A",
        "keyAfter": "8A", "keyFits": true, "suggestedShift": 0,
        "vocalOverlap": {"risk": "none", "seconds": 0.0, "description": ""},
        "gridAligned": true, "warnings": []
    }))
    .unwrap()
}

/// A short tick every half second of `beat` seconds, from 0.
fn ticking(time: f64, beat: f64) -> f64 {
    let since = (time + 1e-9) % beat;
    if since < 0.002 {
        (since * 2_000.0 * TAU).sin() * 0.8
    } else {
        0.0
    }
}

#[test]
fn a_faster_and_higher_track_stays_on_the_beat_of_the_other() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let paths = [
        directory.path().join("a.wav"),
        directory.path().join("b.wav"),
    ];
    write_wave(&paths[0], 42, |time| ticking(time, 0.5))?;
    let rate = 1.0373;
    write_wave(&paths[1], 42, |time| {
        ticking(time - 10.0 + 100.0 * rate, 0.5 * rate)
    })?;
    let request = Request {
        from: paths[0].clone(),
        to: paths[1].clone(),
        plan: plan(rate, 2, 40.0),
    };
    let render = |fade: f32| -> Result<Vec<f32>> {
        let pair = prepare_now(&request)?;
        let [from, to] = &pair.decks;
        assert_eq!((from.loops.len(), to.loops.len()), (8, 8));
        assert!(from.loops == to.loops);
        let controls = Arc::new(Controls::default());
        controls.cue(Some(pair), 0, 1);
        controls.set_fade(Some(fade));
        controls.play.store(1, Ordering::Relaxed);
        let (mut left, mut right) = (vec![0.0; 24 * 44_100], vec![0.0; 24 * 44_100]);
        Mixer::new(controls).render(&mut left, &mut right, 0.0);
        Ok(left)
    };
    let (a, b) = (render(0.0)?, render(1.0)?);
    let middle = |side: &[f32], beat: usize| {
        let around = beat * 22_050 - 4_000..beat * 22_050 + 4_000;
        let power = around.clone().map(|index| f64::from(side[index]).powi(2));
        let moment: f64 = around
            .zip(power.clone())
            .map(|(index, power)| index as f64 * power)
            .sum();
        moment / power.sum::<f64>()
    };
    for beat in 9..46 {
        let late = (middle(&b, beat) - middle(&a, beat)) / RATE;
        assert!(late.abs() < 0.002, "{late} at beat {beat}");
    }
    Ok(())
}

#[test]
fn a_new_plan_uses_what_is_already_loaded() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let paths = [
        directory.path().join("a.wav"),
        directory.path().join("b.wav"),
    ];
    for path in &paths {
        write_wave(path, 45, |time| (time * 700.0).sin() * 0.3)?;
    }
    let request = |rate, semitones, end| Request {
        from: paths[0].clone(),
        to: paths[1].clone(),
        plan: plan(rate, semitones, end),
    };
    let first = Arc::new(build(&request(1.05, 0, 40.0), &[], &|| true)?);
    let known = [Arc::clone(&first)];
    let audio = |pair: &Prepared| {
        let [from, to] = &pair.decks;
        [&from.original, &to.original].map(Arc::as_ptr)
    };
    let changed = |pair: &Prepared| pair.decks[1].changed.as_ref().map(Arc::as_ptr);
    let shorter = build(&request(1.05, 0, 35.0), &known, &|| true)?.prepared;
    assert_eq!(audio(&shorter), audio(&first.prepared));
    assert_eq!(changed(&shorter), changed(&first.prepared));
    let higher = build(&request(1.05, 2, 40.0), &known, &|| true)?.prepared;
    assert_eq!(audio(&higher), audio(&first.prepared));
    assert_ne!(changed(&higher), changed(&first.prepared));
    let longer = build(&request(1.05, 0, 41.0), &known, &|| true)?.prepared;
    assert_ne!(audio(&longer), audio(&first.prepared));
    write_wave(&paths[1], 44, |_| 0.0)?;
    let edited = build(&request(1.05, 0, 40.0), &known, &|| true)?.prepared;
    assert_eq!(audio(&edited)[0], audio(&first.prepared)[0]);
    assert_ne!(audio(&edited)[1], audio(&first.prepared)[1]);
    Ok(())
}

/// The tempo of the second track moves, inside its loops: 118 BPM for four bars, then 122.
#[test]
fn a_loop_is_the_same_in_the_plan_the_sound_and_the_saved_cue() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonical()?;
    let paths = [root.join("a.wav"), root.join("b.wav")];
    let change = 16.0 * 60.0 / 118.0;
    let grids = [
        json!([{"time": 0.0, "bpm": 120.0, "beat": 1}]),
        json!([{"time": 0.0, "bpm": 118.0, "beat": 1}, {"time": change, "bpm": 122.0, "beat": 1}]),
    ];
    let mut tracks = Vec::new();
    for ((path, grid), bpm) in paths.iter().zip(grids).zip([120.0, 119.0]) {
        write_wave(path, 40, |_| 0.0)?;
        tracks.push(json!({"path": path, "duration": 40.0, "bpm": bpm, "grid": grid}));
    }
    let backend = openlib::Backend::open(&root.join("catalog.sqlite"))?;
    backend.run("importLibraryData", json!({"tracks": tracks}))?;
    let state = backend.run("workspaceState", json!({}))?;
    let id = |name: &str| {
        let tracks = state["tracks"].as_array().unwrap().iter();
        let mut tracks = tracks.filter(|track| track["path"].as_str().unwrap().ends_with(name));
        tracks.next().unwrap()["id"].clone()
    };
    let ids = [id("a.wav"), id("b.wav")];
    let payload = json!({"fromId": ids[0], "toId": ids[1], "fromAnchor": 8.0, "toAnchor": 0.0});
    let plan: Plan = serde_json::from_value(backend.run("planTransition", payload)?)?;
    assert!(plan.synced && plan.to.loop_ends.len() == 16);
    let pair = prepare_now(&Request {
        from: paths[0].clone(),
        to: paths[1].clone(),
        plan: plan.clone(),
    })?;
    for (side, track) in [&plan.from, &plan.to].into_iter().enumerate() {
        let deck = &pair.decks[side];
        assert_eq!(deck.loops.len(), track.loop_ends.len());
        for bars in [1, 2, 4, 8] {
            let request = json!({"trackId": ids[side], "start": track.anchor, "bars": bars});
            let cue = backend.run("saveTransitionLoop", request)?["cue"].clone();
            backend.run("undo", json!({}))?;
            let saved = cue["end"].as_f64().unwrap() - cue["time"].as_f64().unwrap();
            let drawn = track.loop_ends[bars - 1] - track.anchor;
            let heard = deck.loops[bars - 1] * deck.rate / RATE;
            assert!(
                (drawn - saved).abs() <= 0.001,
                "{side} {bars}: {drawn} {saved}"
            );
            assert!(
                (heard - drawn).abs() < 0.0051,
                "{side} {bars}: {heard} {drawn}"
            );
        }
    }
    // Four bars at 118 BPM are their own length, not half of the eight.
    assert!((plan.to.loop_ends[3] - change).abs() < 1e-9);
    assert!((pair.decks[1].loops[3] * pair.decks[1].rate / RATE - change).abs() < 1e-6);
    // Eight are as long as those of the other track, to the frame.
    assert_eq!(pair.decks[1].loops[7], pair.decks[0].loops[7]);
    Ok(())
}

#[test]
fn a_loop_up_to_the_very_end_keeps_all_its_bars() -> Result<()> {
    // Four bars at 124 BPM are 341 419.355 frames.
    let duration = 341_419.0 / RATE;
    let track = |id: &str| json!({"id": id, "bpm": 124.0, "duration": duration, "grid": [{"time": 0.0, "bpm": 124.0, "beat": 1}]});
    let none = json!(null);
    let anchors = json!({"fromAnchor": 0.0, "toAnchor": 0.0});
    let plan = openlib::transition::plan(&track("a"), &track("b"), &none, &none, &anchors)?;
    assert_eq!((plan.from.bars_after, plan.to.bars_after), (4, 4));
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("a.wav");
    // The file is a little shorter than the library says.
    write_wave(&path, 7, |_| 0.0)?;
    let pair = prepare_now(&Request {
        from: path.clone(),
        to: path,
        plan,
    })?;
    for deck in &pair.decks {
        assert_eq!(deck.loops.len(), 4);
        assert!((deck.loops[3] - 341_419.355).abs() < 0.01);
    }
    Ok(())
}

#[test]
fn at_most_two_pairs_and_the_one_being_prepared_are_kept() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let paths: Vec<_> = (0..12)
        .map(|index| directory.path().join(format!("{index}.wav")))
        .collect();
    for path in &paths {
        write_wave(path, 30, |_| 0.0)?;
    }
    // Every pair has files of its own, so nothing is shared.
    let request = |id: u64| Request {
        from: paths[id as usize * 2 % 12].clone(),
        to: paths[(id as usize * 2 + 1) % 12].clone(),
        plan: plan(1.0, 0, 28.0),
    };
    let alive: Arc<Mutex<Vec<std::sync::Weak<Prepared>>>> = Arc::default();
    let most = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (send, events) = mpsc::channel();
    let send = Mutex::new(send);
    let preparer = {
        let (alive, most) = (Arc::clone(&alive), Arc::clone(&most));
        Preparer::building(
            Arc::new(move |event| send.lock().unwrap().send(event).unwrap()),
            Arc::new(move |request, known, wanted| {
                let held = |alive: &[std::sync::Weak<Prepared>]| {
                    alive.iter().filter(|pair| pair.strong_count() > 0).count()
                };
                most.fetch_max(held(&alive.lock().unwrap()) + 1, Ordering::Relaxed);
                let pair = build(request, known, wanted)?;
                alive.lock().unwrap().push(Arc::downgrade(&pair.prepared));
                Ok(pair)
            }),
        )
    };
    let ready = |id: u64| loop {
        match events.recv_timeout(PATIENCE).unwrap() {
            Event::Ready { id: found } if found == id => return,
            Event::Ready { .. } => {}
            event => panic!("{event:?}"),
        }
    };
    let mut id = 0;
    for round in 0..4 {
        id += 1;
        preparer.prepare(id, request(id));
        ready(id);
        assert!(preparer.take(id).is_some());
        // The next one, then changes that are never taken, then another next one.
        for _ in 0..3 {
            id += 1;
            preparer.prefetch(id, request(id));
            if round % 2 == 0 {
                ready(id);
            }
            id += 1;
            preparer.prepare(id, request(id));
            ready(id);
        }
    }
    assert!(most.load(Ordering::Relaxed) <= 3, "{most:?}");
    // On to the next one while a change of this one is on its way, or ready and never taken.
    for finished in [false, true] {
        preparer.prefetch(id + 1, request(id + 1));
        ready(id + 1);
        preparer.prepare(id + 2, request(id + 2));
        if finished {
            ready(id + 2);
        }
        assert!(preparer.take(id + 1).is_some());
        preparer.prefetch(id + 3, request(id + 3));
        ready(id + 3);
        // At rest: the one in use and the one after it.
        let alive = alive.lock().unwrap();
        let held = alive.iter().filter(|pair| pair.strong_count() > 0).count();
        assert_eq!(held, 2);
        id += 3;
    }
    // One that is given up does not come back after what was more urgent.
    preparer.prefetch(100, request(1));
    preparer.forget_prefetched();
    preparer.prepare(101, request(2));
    ready(101);
    preparer.forget_prepared();
    assert!(preparer.take(100).is_none() && preparer.take(101).is_none());
    Ok(())
}

#[test]
fn a_worker_that_breaks_down_says_so_and_the_next_request_works() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("a.wav");
    write_wave(&path, 30, |_| 0.0)?;
    let request = || Request {
        from: path.clone(),
        to: path.clone(),
        plan: plan(1.0, 0, 28.0),
    };
    let (send, events) = mpsc::channel();
    let send = Mutex::new(send);
    let first = std::sync::atomic::AtomicBool::new(true);
    let preparer = Preparer::building(
        Arc::new(move |event| {
            // The second panic is outside of what is caught, and ends the thread.
            let last = event == Event::Ready { id: 2 };
            send.lock().unwrap().send(event).unwrap();
            assert!(!last, "as asked");
        }),
        Arc::new(move |request, known, wanted| {
            assert!(!first.swap(false, Ordering::Relaxed), "as asked");
            build(request, known, wanted)
        }),
    );
    preparer.prepare(1, request());
    let event = events.recv_timeout(PATIENCE)?;
    assert!(matches!(event, Event::Failed { id: 1, .. }), "{event:?}");
    preparer.prepare(2, request());
    assert_eq!(events.recv_timeout(PATIENCE)?, Event::Ready { id: 2 });
    thread::sleep(Duration::from_millis(100));
    preparer.prepare(3, request());
    assert_eq!(events.recv_timeout(PATIENCE)?, Event::Ready { id: 3 });
    assert!(preparer.take(3).is_some());
    Ok(())
}

#[test]
fn an_output_that_fails_stops_only_the_session_it_was_opened_for() {
    // Closed and played again before the try with this number fails.
    for (reopened, tries) in [(1, 1), (2, 2), (3, 2)] {
        let controls = Controls::default();
        controls.play.store(1, Ordering::Relaxed);
        let mut tried = 0;
        let failed = start(&controls, 1, || {
            tried += 1;
            if tried == reopened {
                controls.play.store(2, Ordering::Relaxed);
            }
            anyhow::bail!("No output.")
        });
        assert_eq!(tried, tries);
        let (said, plays) = if reopened == 3 {
            (Some("No output.".to_owned()), 0)
        } else {
            (None, 2)
        };
        assert_eq!(
            (failed, controls.play.load(Ordering::Relaxed)),
            (said, plays)
        );
    }
    // Nothing is opened for one that does not play.
    assert_eq!(start(&Controls::default(), 1, || panic!("opened")), None);
    // Nor for one that a newer one has replaced, which goes on.
    let newer = Controls::default();
    newer.play.store(2, Ordering::Relaxed);
    assert_eq!(start(&newer, 1, || panic!("opened")), None);
    assert!(!newer.stop(1) && newer.play.load(Ordering::Relaxed) == 2);
    let (engine, _events) = engine();
    let session = engine.session.get();
    assert!(engine.is_current(session));
    engine.close();
    assert!(!engine.is_current(session));
}

#[test]
fn a_sound_thread_that_breaks_down_says_so_and_can_start_again() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("a.wav");
    write_wave(&path, 45, |_| 0.0)?;
    let (engine, events) = engine();
    let request = Request {
        from: path.clone(),
        to: path,
        plan: plan(1.0, 0, 40.0),
    };
    engine.prepare(1, request);
    assert_eq!(events.recv_timeout(PATIENCE)?, Event::Ready { id: 1 });
    assert!(engine.use_pair(1, 3.0) && engine.device.works());
    // Playing without having told the thread, so that no device is opened.
    engine.controls.play.store(1, Ordering::Relaxed);
    engine.device.send(Message::Break);
    let event = events.recv_timeout(PATIENCE)?;
    assert!(
        matches!(event, Event::DeviceFailed { session: 1, .. }),
        "{event:?}"
    );
    assert!(!engine.now().playing && (engine.now().t - 3.0).abs() < 1e-3);
    let begun = Instant::now();
    while engine.device.works() && begun.elapsed() < PATIENCE {
        thread::sleep(Duration::from_millis(1));
    }
    engine.revive()?;
    assert!(engine.device.works() && (engine.now().t - 3.0).abs() < 1e-3);
    engine.seek(4.0);
    // The new thread has the pair and tells where it is.
    let begun = Instant::now();
    let heard = loop {
        let heard = engine.controls.heard(host_seconds());
        match heard.filter(|heard| heard.serial == engine.serial.get()) {
            Some(heard) => break heard,
            None => assert!(begun.elapsed() < PATIENCE, "The seek was never heard."),
        }
        thread::sleep(Duration::from_millis(1));
    };
    assert!((heard.t - 4.0).abs() < 1e-3);
    Ok(())
}

#[test]
fn nothing_of_a_closed_preview_is_told_later() {
    let (engine, events) = engine();
    engine.controls.finished.store(true, Ordering::Relaxed);
    engine.close();
    assert!(!engine.controls.finished.load(Ordering::Relaxed));
    engine.controls.ended.store(true, Ordering::Relaxed);
    engine.device.send(Message::Close(9));
    drop(engine);
    assert!(events.try_recv().is_err());
}

fn engine() -> (Engine, Receiver<Event>) {
    let (send, events) = mpsc::channel();
    let send = Mutex::new(send);
    let engine = Engine::new(move |event| {
        let _ = send.lock().unwrap().send(event);
    });
    (engine, events)
}

const PATIENCE: Duration = Duration::from_secs(60);

#[test]
fn newer_requests_replace_older_ones_and_a_prefetch_waits() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("a.wav");
    write_wave(&path, 110, |time| (time * 700.0).sin() * 0.3)?;
    let request = |semitones: i32, end: f64| Request {
        from: path.clone(),
        to: path.clone(),
        plan: plan(1.05, semitones, end),
    };
    let (engine, events) = engine();
    assert!(!engine.use_pair(1, 0.0) && engine.play().is_err());

    engine.prefetch(9, request(1, 30.0));
    for id in 1..5 {
        engine.prepare(id, request(3, 105.0));
        thread::sleep(Duration::from_millis(40));
    }
    let asked = Instant::now();
    engine.prepare(5, request(0, 30.0));
    assert_eq!(events.recv_timeout(PATIENCE)?, Event::Ready { id: 5 });
    println!("The last of five was ready after {:?}.", asked.elapsed());
    assert_eq!(events.recv_timeout(PATIENCE)?, Event::Ready { id: 9 });

    assert!(!engine.use_pair(4, 0.0));
    assert!(engine.use_pair(5, 5.0));
    let now = engine.now();
    assert!((now.t - 5.0).abs() < 1e-4 && (now.from - 11.0).abs() < 1e-4 && !now.playing);
    assert!((now.to - 11.05).abs() < 1e-4, "{}", now.to);
    engine.nudge(100);
    engine.set_loop(Side::From, Some(2));
    engine.seek(9.5);
    let now = engine.now();
    assert!((now.from - 11.5).abs() < 1e-3 && (now.to - 10.0 - 5.4 * 1.05).abs() < 1e-3);
    assert!(engine.use_pair(9, 0.0));

    engine.prepare(
        6,
        Request {
            to: directory.path().join("none.wav"),
            ..request(0, 30.0)
        },
    );
    let event = events.recv_timeout(PATIENCE)?;
    assert!(matches!(event, Event::Failed { id: 6, .. }), "{event:?}");
    let mut broken = request(0, 30.0);
    broken.plan.rate = f64::NAN;
    engine.prepare(7, broken);
    let event = events.recv_timeout(PATIENCE)?;
    assert!(matches!(event, Event::Failed { id: 7, .. }), "{event:?}");

    engine.close();
    assert!(!engine.use_pair(9, 0.0));
    assert_eq!(engine.now().t, 0.0);
    // Nothing is left to wait for.
    engine.prepare(8, request(4, 105.0));
    thread::sleep(Duration::from_millis(50));
    let asked = Instant::now();
    drop(engine);
    assert!(
        asked.elapsed() < Duration::from_millis(400),
        "{:?}",
        asked.elapsed()
    );
    assert!(events.try_recv().is_err());
    Ok(())
}

/// `cargo test preparation_times -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn preparation_times() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("a.wav");
    write_wave(&path, 200, |time| (time * 700.0).sin() * 0.3)?;
    for (name, rate, semitones) in [
        ("as it is", 1.0, 0),
        ("tempo", 1.05, 0),
        ("tempo and key", 1.05, 3),
    ] {
        let request = Request {
            from: path.clone(),
            to: path.clone(),
            plan: plan(rate, semitones, 66.0),
        };
        let begun = Instant::now();
        prepare_now(&request)?;
        println!("60 s, {name}: {:?}", begun.elapsed());
    }
    Ok(())
}

/// Opens the default output, in silence:
/// `cargo test real_device -- --ignored --nocapture`
#[test]
#[ignore = "opens the sound output"]
fn real_device_runs_on_time_in_silence() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("a.wav");
    write_wave(&path, 60, |time| ticking(time, 0.5))?;
    let (engine, events) = engine();
    engine.volume(0.0);
    engine.prepare(
        1,
        Request {
            from: path.clone(),
            to: path,
            plan: plan(1.02, 0, 40.0),
        },
    );
    assert_eq!(events.recv_timeout(PATIENCE)?, Event::Ready { id: 1 });
    assert!(engine.use_pair(1, 0.0));
    engine.play()?;
    let begun = Instant::now();
    while engine.now().t == 0.0 {
        assert!(
            begun.elapsed() < Duration::from_secs(5),
            "It did not start."
        );
        thread::sleep(Duration::from_millis(1));
    }
    println!("Heard after {:?}.", begun.elapsed());
    thread::sleep(Duration::from_millis(300));
    let (start, first) = (host_seconds(), engine.now().t);
    let (mut last, mut worst) = (first, 0.0_f64);
    for _ in 0..180 {
        thread::sleep(Duration::from_millis(16));
        let now = engine.now();
        worst = worst.max((now.t - first - (host_seconds() - start)).abs());
        assert!(now.t >= last && now.playing);
        last = now.t;
    }
    println!("At most {:.2} ms off the clock.", worst * 1000.0);
    assert!(worst < 0.005);

    // As if the output had changed: it goes on from there on a new one.
    engine.device.send(Message::Changed(1));
    thread::sleep(Duration::from_millis(1_200));
    let now = engine.now();
    assert!(now.playing && now.t > last + 0.3, "{now:?} after {last}");
    last = now.t;

    engine.pause();
    thread::sleep(Duration::from_millis(400));
    let rest = engine.now();
    thread::sleep(Duration::from_millis(100));
    assert!(!rest.playing && engine.now().t == rest.t && rest.t >= last);

    engine.seek(23.5);
    engine.play()?;
    assert_eq!(events.recv_timeout(Duration::from_secs(5))?, Event::Ended);
    thread::sleep(Duration::from_millis(200));
    assert!((engine.now().t - 24.0).abs() < 1e-3, "{}", engine.now().t);
    // From the end it starts over.
    engine.play()?;
    thread::sleep(Duration::from_millis(500));
    let now = engine.now();
    assert!(now.playing && now.t < 1.0, "{now:?}");
    engine.close();
    assert!(events.try_recv().is_err());
    Ok(())
}
