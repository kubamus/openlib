//! One track on its way to the speaker. The interface says what it wants, a loader brings
//! blocks of audio, and the audio callback mixes them: it never allocates, frees, locks or
//! waits. Everything here counts frames of 44.1 kHz.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering, fence},
};

use openlib::Region;

pub(super) const RATE: f64 = Region::RATE as f64;
/// How much louder each frame gets at a start, and quieter at a stop, so that neither clicks.
const RISE: f32 = 1.0 / 44.0;
const FALL: f32 = 1.0 / 132.0;
const VOLUME_STEP: f32 = 1.0 / 882.0;
/// Enough for the delay of wireless headphones.
const MOMENTS: usize = 128;

const FRAME_BITS: u32 = 40;
const PLAYING: u64 = 1 << FRAME_BITS;

/// What the interface asks for: in one number, so that it always belongs together.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Want {
    /// Another one for each start, stop and jump.
    pub(super) serial: u32,
    pub(super) playing: bool,
    pub(super) frame: u64,
}

impl Want {
    fn pack(self) -> u64 {
        let playing = if self.playing { PLAYING } else { 0 };
        (u64::from(self.serial) << (FRAME_BITS + 1)) | playing | (self.frame & (PLAYING - 1))
    }

    fn unpack(value: u64) -> Self {
        Self {
            serial: (value >> (FRAME_BITS + 1)) as u32,
            playing: value & PLAYING != 0,
            frame: value & (PLAYING - 1),
        }
    }

    /// Serials start over after 8 million, which is as good as never.
    pub(super) fn next(self, playing: bool, frame: u64) -> Self {
        let serial = (self.serial + 1) & 0x7f_ffff;
        Self { serial, playing, frame }
    }
}

pub(super) struct Block {
    pub(super) first: u64,
    pub(super) left: Vec<f32>,
    pub(super) right: Vec<f32>,
    /// When it was last played, by `Voice::uses`.
    used: AtomicU64,
}

impl Block {
    pub(super) fn end(&self) -> u64 {
        self.first + self.left.len() as u64
    }

    fn holds(&self, frame: u64) -> bool {
        (self.first..self.end()).contains(&frame)
    }
}

/// The callback may let go of a block, but not free it. So whoever takes one out of `ready`
/// keeps it in `retired` until nobody else has it.
#[derive(Default)]
struct Store {
    ready: Vec<Arc<Block>>,
    retired: Vec<Arc<Block>>,
}

/// Where the sound was at one moment.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(super) struct Moment {
    pub(super) serial: u32,
    /// The time by `host_seconds` at which `frame` is heard.
    pub(super) host: f64,
    pub(super) frame: u64,
    pub(super) frames: u32,
    /// False if the sound stopped after those frames.
    pub(super) goes_on: bool,
}

/// `Moment` as plain numbers, with a counter that is odd while they are written.
#[derive(Default)]
struct Slot {
    version: AtomicU32,
    values: [AtomicU64; 4],
}

impl Slot {
    fn write(&self, moment: &Moment) {
        let version = self.version.load(Ordering::Relaxed);
        self.version.store(version.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        let counts = u64::from(moment.frames) << 1 | u64::from(moment.goes_on);
        let values = [u64::from(moment.serial), moment.host.to_bits(), moment.frame, counts];
        for (slot, value) in self.values.iter().zip(values) {
            slot.store(value, Ordering::Relaxed);
        }
        self.version.store(version.wrapping_add(2), Ordering::Release);
    }

    fn read(&self) -> Option<Moment> {
        let version = self.version.load(Ordering::Acquire);
        let values: [u64; 4] = std::array::from_fn(|index| self.values[index].load(Ordering::Relaxed));
        fence(Ordering::Acquire);
        let whole = version != 0
            && version.is_multiple_of(2)
            && version == self.version.load(Ordering::Relaxed);
        whole.then(|| Moment {
            serial: values[0] as u32,
            host: f64::from_bits(values[1]),
            frame: values[2],
            frames: (values[3] >> 1) as u32,
            goes_on: values[3] & 1 != 0,
        })
    }
}

/// How a start ended by itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Ending {
    Done = 1,
    Undecodable = 2,
    NoOutput = 3,
}

pub(super) struct Voice {
    want: AtomicU64,
    volume: AtomicU32,
    /// The frame that the callback needs next, for the loader.
    head: AtomicU64,
    /// Where the audio really ends, once the loader has been there.
    end: AtomicU64,
    /// The serial and the `Ending` of the last start that ended by itself.
    ending: AtomicU64,
    /// Nothing of it sounds any more.
    pub(super) silent: AtomicBool,
    /// The player is gone. The speaker lets go once it is silent.
    pub(super) gone: AtomicBool,
    store: Mutex<Store>,
    uses: AtomicU64,
    moments: [Slot; MOMENTS],
    written: AtomicU64,
}

impl Voice {
    pub(super) fn new() -> Self {
        Self {
            want: AtomicU64::new(0),
            volume: AtomicU32::new(1.0_f32.to_bits()),
            head: AtomicU64::new(0),
            end: AtomicU64::new(u64::MAX),
            ending: AtomicU64::new(0),
            silent: AtomicBool::new(true),
            gone: AtomicBool::new(false),
            store: Mutex::default(),
            uses: AtomicU64::new(0),
            moments: std::array::from_fn(|_| Slot::default()),
            written: AtomicU64::new(0),
        }
    }

    pub(super) fn want(&self) -> Want {
        Want::unpack(self.want.load(Ordering::Acquire))
    }

    /// Only the interface calls this.
    pub(super) fn ask(&self, want: Want) {
        self.want.store(want.pack(), Ordering::Release);
    }

    pub(super) fn set_volume(&self, volume: f32) {
        self.volume.store(volume.to_bits(), Ordering::Relaxed);
    }

    pub(super) fn end(&self) -> u64 {
        self.end.load(Ordering::Acquire)
    }

    pub(super) fn set_end(&self, end: u64) {
        self.end.fetch_min(end, Ordering::AcqRel);
    }

    /// The frame that will be needed next.
    pub(super) fn head(&self) -> u64 {
        let want = self.want();
        let head = self.head.load(Ordering::Acquire);
        // The callback may not have seen the newest wish yet.
        match self.last_moment() {
            Some(moment) if want.playing && moment.serial == want.serial => head,
            _ => want.frame,
        }
    }

    pub(super) fn finish(&self, serial: u32, ending: Ending) {
        let value = u64::from(serial) << 8 | ending as u64;
        self.ending.store(value, Ordering::Release);
    }

    /// Whether the start with this serial ended by itself. Told only once.
    pub(super) fn take_ending(&self, serial: u32) -> Option<Ending> {
        let value = self.ending.load(Ordering::Acquire);
        if value & 0xff == 0 || (value >> 8) as u32 != serial {
            return None;
        }
        self.ending.store(0, Ordering::Release);
        Some(match value & 0xff {
            1 => Ending::Done,
            2 => Ending::Undecodable,
            _ => Ending::NoOutput,
        })
    }

    pub(super) fn insert(&self, first: u64, region: Region) {
        let block = Arc::new(Block {
            first,
            left: region.left,
            right: region.right,
            used: AtomicU64::new(self.uses.load(Ordering::Relaxed)),
        });
        if let Ok(mut store) = self.store.lock() {
            store.ready.push(block);
        }
    }

    /// The first frame from `from` on that is not loaded.
    pub(super) fn missing(&self, from: u64) -> u64 {
        let Ok(store) = self.store.lock() else {
            return from;
        };
        let mut frame = from;
        while let Some(block) = store.ready.iter().find(|block| block.holds(frame)) {
            frame = block.end();
        }
        frame
    }

    /// Where the first loaded audio after `from` begins.
    pub(super) fn next_loaded(&self, from: u64) -> u64 {
        let Ok(store) = self.store.lock() else {
            return u64::MAX;
        };
        let firsts = store.ready.iter().map(|block| block.first);
        firsts.filter(|first| *first > from).min().unwrap_or(u64::MAX)
    }

    /// Frees blocks until `most` frames are left: first those that were played longest ago, and
    /// none that is about to be played.
    pub(super) fn trim(&self, most: u64, needed: std::ops::Range<u64>) {
        let mut free = Vec::new();
        if let Ok(mut store) = self.store.lock() {
            let mut kept: u64 = store.ready.iter().map(|block| block.left.len() as u64).sum();
            while kept > most {
                let oldest = (0..store.ready.len())
                    .filter(|index| {
                        let block = &store.ready[*index];
                        block.end() <= needed.start || block.first >= needed.end
                    })
                    .min_by_key(|index| store.ready[*index].used.load(Ordering::Relaxed));
                let Some(oldest) = oldest else { break };
                let block = store.ready.swap_remove(oldest);
                kept -= block.left.len() as u64;
                store.retired.push(block);
            }
            let (alone, shared) = store
                .retired
                .drain(..)
                .partition(|block| Arc::strong_count(block) == 1);
            free = alone;
            store.retired = shared;
        }
        // Outside the lock, because freeing takes a while.
        drop(free);
    }

    /// Frames in memory, and how many different ones.
    #[cfg(test)]
    pub(super) fn kept(&self) -> (u64, u64) {
        let store = self.store.lock().unwrap();
        let mut spans: Vec<_> = store.ready.iter().map(|block| (block.first, block.end())).collect();
        spans.sort_unstable();
        let (mut distinct, mut reached) = (0, 0);
        for (first, end) in &spans {
            distinct += end.saturating_sub(reached.max(*first));
            reached = reached.max(*end);
        }
        (spans.iter().map(|(first, end)| end - first).sum(), distinct)
    }

    fn publish(&self, moment: &Moment) {
        let count = self.written.load(Ordering::Relaxed);
        self.moments[count as usize % MOMENTS].write(moment);
        self.written.store(count + 1, Ordering::Release);
    }

    fn last_moment(&self) -> Option<Moment> {
        let count = self.written.load(Ordering::Acquire);
        self.moments[(count.checked_sub(1)? as usize) % MOMENTS].read()
    }

    /// Whether this start could be heard by the time `host`.
    pub(super) fn heard(&self, serial: u32, host: f64) -> bool {
        self.moments_at(serial, host).is_some_and(|(first, _)| first.host <= host)
    }

    /// The first moment of this start that is still known, and the one heard at `host`.
    pub(super) fn moments_at(&self, serial: u32, host: f64) -> Option<(Moment, Moment)> {
        let count = self.written.load(Ordering::Acquire);
        let mut first = None;
        let mut heard = None;
        for index in (count.saturating_sub(MOMENTS as u64 - 8)..count).rev() {
            let Some(moment) = self.moments[index as usize % MOMENTS].read() else {
                break;
            };
            if moment.serial != serial {
                break;
            }
            first = Some(moment);
            if heard.is_none() && moment.host <= host {
                heard = Some(moment);
            }
        }
        first.map(|first| (first, heard.unwrap_or(first)))
    }
}

/// What the callback itself remembers of a voice.
#[derive(Default)]
pub(super) struct Reader {
    serial: u32,
    frame: u64,
    level: f32,
    volume: f32,
    block: Option<Arc<Block>>,
    next: Option<Arc<Block>>,
    finished: bool,
}

impl Reader {
    /// For another output that takes over a voice: goes on where the last one stopped, unless
    /// something else was asked for since.
    pub(super) fn resume(voice: &Voice) -> Self {
        let want = voice.want();
        let head = voice.head.load(Ordering::Acquire);
        match voice.last_moment() {
            Some(moment) if want.playing && moment.serial == want.serial => Self {
                serial: want.serial,
                frame: head,
                ..Self::default()
            },
            _ => Self::default(),
        }
    }

    /// Adds the voice to both sides, whose first frame is heard at `host`.
    pub(super) fn mix(&mut self, voice: &Voice, left: &mut [f32], right: &mut [f32], host: f64) {
        let want = voice.want();
        let count = left.len();
        let mut done = 0;
        let mut begun = (0, self.frame);
        if self.level <= 0.0 {
            self.volume = f32::from_bits(voice.volume.load(Ordering::Relaxed));
        }
        while done < count {
            if self.serial != want.serial && self.level <= 0.0 {
                self.serial = want.serial;
                self.frame = want.frame;
                self.finished = false;
                begun = (done, self.frame);
            }
            let rising = want.playing && self.serial == want.serial && !self.finished;
            if !rising && self.level <= 0.0 {
                break;
            }
            let Some((l, r)) = self.sample(voice) else {
                // Past the end, or not loaded yet. Then the rest waits for the next call.
                self.level = 0.0;
                if self.frame >= voice.end() && self.serial == want.serial && rising {
                    self.finished = true;
                    voice.finish(self.serial, Ending::Done);
                }
                if self.serial == want.serial {
                    break;
                }
                continue;
            };
            self.level = if rising {
                (self.level + RISE).min(1.0)
            } else {
                (self.level - FALL).max(0.0)
            };
            let wanted = f32::from_bits(voice.volume.load(Ordering::Relaxed));
            self.volume += (wanted - self.volume).clamp(-VOLUME_STEP, VOLUME_STEP);
            let gain = self.level * self.volume;
            left[done] += l * gain;
            right[done] += r * gain;
            self.frame += 1;
            done += 1;
        }
        if self.serial == want.serial && want.playing {
            let frames = (done - begun.0) as u32;
            // A start that waits for its audio says nothing, so that nobody counts from it.
            if frames > 0 {
                voice.publish(&Moment {
                    serial: self.serial,
                    host: host + begun.0 as f64 / RATE,
                    frame: begun.1,
                    frames,
                    goes_on: done == count,
                });
            }
            voice.head.store(self.frame, Ordering::Release);
        }
        voice.silent.store(self.level <= 0.0, Ordering::Release);
        self.prefetch(voice);
    }

    fn sample(&mut self, voice: &Voice) -> Option<(f32, f32)> {
        let held = |block: &Option<Arc<Block>>, frame| {
            block.as_ref().is_some_and(|block| block.holds(frame))
        };
        if !held(&self.block, self.frame) {
            self.block = if held(&self.next, self.frame) {
                self.next.take()
            } else {
                find(voice, self.frame)
            };
            if let Some(block) = &self.block {
                let use_number = voice.uses.fetch_add(1, Ordering::Relaxed);
                block.used.store(use_number, Ordering::Relaxed);
            }
        }
        let block = self.block.as_ref()?;
        let index = (self.frame - block.first) as usize;
        Some((block.left[index], block.right[index]))
    }

    /// Takes the following block early, so that a busy lock never matters.
    fn prefetch(&mut self, voice: &Voice) {
        let Some(end) = self.block.as_ref().map(|block| block.end()) else {
            return;
        };
        if !self.next.as_ref().is_some_and(|next| next.holds(end)) {
            self.next = find(voice, end);
        }
    }
}

fn find(voice: &Voice, frame: u64) -> Option<Arc<Block>> {
    let store = voice.store.try_lock().ok()?;
    store.ready.iter().find(|block| block.holds(frame)).cloned()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Every sample is the number of its frame.
    pub(in super::super) fn region(first: u64, count: usize) -> Region {
        let side: Vec<f32> = (0..count).map(|index| (first + index as u64) as f32).collect();
        Region {
            start: first as f64 / RATE,
            left: side.clone(),
            right: side,
        }
    }

    fn render(reader: &mut Reader, voice: &Voice, host: f64) -> Vec<f32> {
        let (mut left, mut right) = (vec![0.0; 441], vec![0.0; 441]);
        reader.mix(voice, &mut left, &mut right, host);
        assert_eq!(left, right);
        left
    }

    #[test]
    fn wishes_keep_their_parts() {
        let want = Want { serial: 0x7f_ffff, playing: true, frame: PLAYING - 1 };
        assert_eq!(Want::unpack(want.pack()), want);
        assert_eq!(want.next(false, 5), Want { serial: 0, playing: false, frame: 5 });
    }

    #[test]
    fn blocks_join_and_the_end_is_told_once() {
        let (voice, mut reader) = (Voice::new(), Reader::default());
        voice.insert(1000, region(1000, 600));
        voice.insert(1600, region(1600, 200));
        voice.ask(voice.want().next(true, 1000));
        assert!(!voice.heard(voice.want().serial, 9.0));
        let first = render(&mut reader, &voice, 5.0);
        assert!(!voice.heard(voice.want().serial, 4.9) && voice.heard(voice.want().serial, 5.0));
        assert_eq!(first[440], 1440.0);
        let second = render(&mut reader, &voice, 5.01);
        assert!((0..359).all(|index| second[index] == 1441.0 + index as f32));
        assert!(second[359..].iter().all(|sample| *sample == 0.0));
        // Audio that is late is not the end.
        let serial = voice.want().serial;
        assert_eq!(voice.take_ending(serial), None);
        assert_eq!(voice.missing(1000), 1800);
        voice.set_end(1800);
        render(&mut reader, &voice, 5.02);
        assert_eq!(voice.take_ending(serial), Some(Ending::Done));
        render(&mut reader, &voice, 5.03);
        assert_eq!(voice.take_ending(serial), None);
        let (first, last) = voice.moments_at(serial, 5.015).unwrap();
        assert_eq!((first.frame, first.host), (1000, 5.0));
        assert_eq!((last.frame, last.frames, last.goes_on), (1441, 359, false));
    }

    #[test]
    fn a_jump_fades_out_and_starts_at_its_frame() {
        let (voice, mut reader) = (Voice::new(), Reader::default());
        voice.insert(0, region(0, 44_100));
        voice.ask(voice.want().next(true, 0));
        render(&mut reader, &voice, 1.0);
        voice.ask(voice.want().next(true, 20_000));
        let sound = render(&mut reader, &voice, 1.01);
        let begin = sound.iter().position(|sample| *sample > 400.0 * 2.0).unwrap();
        assert!((130..=134).contains(&begin), "{begin}");
        let moment = voice.last_moment().unwrap();
        assert_eq!(moment.frame, 20_000);
        assert!((moment.host - 1.01 - 132.0 / RATE).abs() < 2.0 / RATE);
        voice.ask(voice.want().next(false, 7));
        render(&mut reader, &voice, 1.02);
        assert!(voice.silent.load(Ordering::Acquire));
        assert_eq!(render(&mut reader, &voice, 1.03), vec![0.0; 441]);
        assert_eq!(voice.head(), 7);
    }

    #[test]
    fn blocks_in_use_are_not_freed() {
        let (voice, mut reader) = (Voice::new(), Reader::default());
        for index in 0..5 {
            voice.insert(index * 1000, region(index * 1000, 1000));
        }
        voice.ask(voice.want().next(true, 0));
        render(&mut reader, &voice, 0.0);
        voice.trim(1, 2000..3000);
        // The callback still plays the first one and holds the second.
        assert_eq!(voice.store.lock().unwrap().retired.len(), 2);
        assert_eq!(voice.missing(2000), 3000);
        assert_eq!(render(&mut reader, &voice, 0.01)[440], 881.0);
        drop(reader);
        voice.trim(1, 2000..3000);
        assert!(voice.store.lock().unwrap().retired.is_empty());
    }
}
