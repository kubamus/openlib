//! Row waveforms: raw bands per track, and a small cache of the images drawn from them.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;

use super::super::{
    wave_image::{self, Look},
    workspace::string,
};

const BATCH_SIZE: usize = 40;
/// Beyond this many tracks, bands outside the visible window are forgotten.
const BAND_LIMIT: usize = 2000;
const IMAGE_LIMIT: usize = 150;
const GREYS: wave_image::Layers = [[0x5d, 0x5f, 0x70], [0x97, 0x99, 0xa8], [0xdc, 0xdd, 0xe4]];

#[derive(Clone, PartialEq)]
struct Source {
    path: String,
    analyzed: bool,
    version: Option<i64>,
}

impl Source {
    fn of(track: &Value) -> Self {
        Self {
            path: string(track, "path").to_owned(),
            analyzed: track["hasPeaks"] == true,
            version: track["waveformVersion"].as_i64(),
        }
    }
}

struct Bands {
    source: Source,
    levels: Option<Rc<[u8]>>,
    stale: bool,
}

/// What one `getTrackBands` request asked for, and when.
#[derive(Clone)]
pub(in super::super) struct Batch {
    epoch: u64,
    tracks: Vec<(String, Source)>,
}

impl Batch {
    pub(in super::super) fn ids(&self) -> Vec<&str> {
        self.tracks.iter().map(|(id, _)| id.as_str()).collect()
    }
}

#[derive(Default)]
pub(in super::super) struct Waves {
    bands: RefCell<HashMap<String, Bands>>,
    images: RefCell<HashMap<String, (slint::Image, u64)>>,
    /// What the images were drawn with.
    look: Cell<Look>,
    clock: Cell<u64>,
    /// Counts invalidations, so that a batch requested before one can be told apart.
    epoch: Cell<u64>,
    invalidated: RefCell<HashMap<String, u64>>,
    all_invalidated: Cell<u64>,
    pending: Cell<bool>,
}

impl Waves {
    /// The next tracks of `window` without current bands, if no request is in flight.
    pub(in super::super) fn batch(&self, window: &[&Value]) -> Option<Batch> {
        if self.pending.get() {
            return None;
        }
        // Nothing is in flight, so no late reply can still need these.
        self.invalidated.borrow_mut().clear();
        let mut bands = self.bands.borrow_mut();
        if bands.len() > BAND_LIMIT {
            let keep: HashSet<&str> = window.iter().map(|track| string(track, "id")).collect();
            bands.retain(|id, _| keep.contains(id.as_str()));
        }
        let tracks: Vec<_> = window
            .iter()
            .filter_map(|track| {
                let id = string(track, "id");
                let source = Source::of(track);
                let current = bands
                    .get(id)
                    .is_some_and(|entry| !entry.stale && entry.source == source);
                (!current).then(|| (id.to_owned(), source))
            })
            .take(BATCH_SIZE)
            .collect();
        if tracks.is_empty() {
            return None;
        }
        self.pending.set(true);
        Some(Batch {
            epoch: self.epoch.get(),
            tracks,
        })
    }

    /// The request failed. What is already drawn stays.
    pub(in super::super) fn abandon(&self) {
        self.pending.set(false);
    }

    /// Stores a reply. Returns whether rows need repainting.
    pub(in super::super) fn receive(&self, batch: Batch, reply: &Value) -> bool {
        self.pending.set(false);
        let mut bands = self.bands.borrow_mut();
        let mut images = self.images.borrow_mut();
        let invalidated = self.invalidated.borrow();
        let mut changed = false;
        for (id, source) in batch.tracks {
            if self.all_invalidated.get() > batch.epoch
                || invalidated.get(&id).is_some_and(|&at| at > batch.epoch)
            {
                continue;
            }
            let levels: Option<Rc<[u8]>> = reply[&id]
                .as_str()
                .and_then(|data| STANDARD.decode(data).ok())
                .map(Into::into);
            images.remove(&id);
            changed = true;
            bands.insert(
                id,
                Bands {
                    source,
                    levels,
                    stale: false,
                },
            );
        }
        changed
    }

    /// The track's audio was analysed again. Its old image stays up until new bands land.
    pub(in super::super) fn invalidate<'a>(&self, ids: impl IntoIterator<Item = &'a str>) {
        self.epoch.set(self.epoch.get() + 1);
        for id in ids {
            self.invalidated
                .borrow_mut()
                .insert(id.to_owned(), self.epoch.get());
            if let Some(entry) = self.bands.borrow_mut().get_mut(id) {
                entry.stale = true;
            }
        }
    }

    pub(in super::super) fn invalidate_all(&self) {
        self.epoch.set(self.epoch.get() + 1);
        self.all_invalidated.set(self.epoch.get());
        for entry in self.bands.borrow_mut().values_mut() {
            entry.stale = true;
        }
    }

    /// Whether the track has current bands to draw.
    #[cfg(debug_assertions)]
    pub(in super::super) fn ready(&self, id: &str) -> bool {
        self.bands
            .borrow()
            .get(id)
            .is_some_and(|entry| !entry.stale && entry.levels.is_some())
    }

    /// Tracks with bands, and drawn images.
    #[cfg(debug_assertions)]
    pub(in super::super) fn sizes(&self) -> (usize, usize) {
        (self.bands.borrow().len(), self.images.borrow().len())
    }

    pub(in super::super) fn image(&self, id: &str, look: Look) -> slint::Image {
        if self.look.replace(look) != look {
            self.images.borrow_mut().clear();
        }
        self.clock.set(self.clock.get() + 1);
        let now = self.clock.get();
        let mut images = self.images.borrow_mut();
        if let Some((image, used)) = images.get_mut(id) {
            *used = now;
            return image.clone();
        }
        let Some(bytes) = self
            .bands
            .borrow()
            .get(id)
            .and_then(|entry| entry.levels.clone())
        else {
            return slint::Image::default();
        };
        let levels: Vec<[f32; 4]> = bytes
            .as_chunks::<4>().0.iter()
            .map(|level| std::array::from_fn(|band| f32::from(level[band]) / 255.0))
            .collect();
        let image = slint::Image::from_rgba8(wave_image::render(&levels, 640, 52, GREYS, look));
        if images.len() >= IMAGE_LIMIT
            && let Some(oldest) = images
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(id, _)| id.clone())
        {
            images.remove(&oldest);
        }
        images.insert(id.to_owned(), (image.clone(), now));
        image
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn track(id: usize) -> Value {
        json!({"id": id.to_string(), "path": "/music/a.wav", "hasPeaks": true, "waveformVersion": 1})
    }

    fn reply(batch: &Batch) -> Value {
        let data = STANDARD.encode([255_u8; 8]);
        Value::Object(
            batch
                .ids()
                .into_iter()
                .map(|id| (id.to_owned(), json!(data)))
                .collect(),
        )
    }

    #[test]
    fn late_replies_are_dropped_and_images_stay_bounded() {
        let waves = Waves::default();
        let look = Look::default();
        let tracks: Vec<Value> = (0..400).map(track).collect();
        let window: Vec<&Value> = tracks.iter().collect();

        let batch = waves.batch(&window).unwrap();
        assert_eq!(batch.ids().len(), BATCH_SIZE);
        assert!(waves.batch(&window).is_none(), "one request at a time");
        // Analysed again while the request was out.
        waves.invalidate(["0"]);
        let answer = reply(&batch);
        assert!(waves.receive(batch, &answer));
        assert_eq!(waves.image("0", look).size().width, 0);
        assert_eq!(waves.image("1", look).size().width, 640);
        let next = waves.batch(&window).unwrap();
        assert_eq!(next.ids()[0], "0");
        waves.invalidate_all();
        let answer = reply(&next);
        assert!(!waves.receive(next, &answer));

        while let Some(batch) = waves.batch(&window) {
            let answer = reply(&batch);
            waves.receive(batch, &answer);
        }
        for id in 0..400 {
            waves.image(&id.to_string(), look);
        }
        assert_eq!(waves.images.borrow().len(), IMAGE_LIMIT);
        // Another look draws them again.
        let bars = Look {
            style: wave_image::Style::Bars,
            upright: true,
        };
        assert_ne!(
            waves.image("399", look).to_rgba8().unwrap().as_bytes(),
            waves.image("399", bars).to_rgba8().unwrap().as_bytes()
        );
        assert_eq!(waves.images.borrow().len(), 1);

        // A failed request leaves its tracks to be asked for again.
        waves.invalidate(["399"]);
        assert_eq!(waves.batch(&window).unwrap().ids(), ["399"]);
        waves.abandon();
        assert_eq!(waves.image("399", look).size().width, 640);
        assert_eq!(waves.batch(&window).unwrap().ids(), ["399"]);
        waves.abandon();

        // A moved file is a different source.
        let mut moved = track(0);
        moved["path"] = json!("/music/b.wav");
        assert_eq!(waves.batch(&[&moved]).unwrap().ids(), ["0"]);
    }
}
