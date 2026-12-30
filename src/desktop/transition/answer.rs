//! What the library's worker does for the preview: both tracks, the plan and the pictures.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
    thread,
};

use anyhow::{Result, ensure};
use openlib::{
    Backend, read_region,
    set_mix::{self, Side, Slot},
    transition::{Plan, PlanTrack},
    wheel_position,
};
use serde_json::{Value, json};

use super::{
    grid::Grid,
    picture::{Lane, Picture, paint},
};
use crate::desktop::{
    playback::{Wave, read_wave},
    wave_image::{Layers, Look},
    workspace::title,
};

/// What is known about one track.
pub(super) struct Facts {
    pub track: Value,
    /// The reply of `getPhraseMap`.
    pub phrases: Value,
    pub grid: Grid,
    pub duration: f64,
    /// The saved one.
    wave: Option<Wave>,
    /// Without a saved one: the last part that was read from the file.
    part: Mutex<Option<Arc<Part>>>,
    pub path: PathBuf,
}

struct Part {
    start: f64,
    end: f64,
    wave: Wave,
}

impl Facts {
    fn read(backend: &Backend, id: &str) -> Result<Self> {
        let track = backend.run("getTrack", json!({"id": id}))?;
        let name = title(&track);
        ensure!(track["archived"] != true, "“{name}” is archived.");
        ensure!(track["missing"] != true, "The file of “{name}” is missing.");
        let duration = track["duration"].as_f64().unwrap_or_default();
        Ok(Self {
            phrases: backend.run("getPhraseMap", json!({"id": id}))?,
            grid: Grid::new(&track, duration),
            duration,
            wave: read_wave(backend, id)?,
            part: Mutex::default(),
            path: backend.track_path(id)?,
            track,
        })
    }

    /// What a track without a saved waveform sounds like where the plan needs it. None if
    /// there is a saved one, or if the file cannot be read.
    fn part(&self, plan: &PlanTrack) -> Option<Arc<Part>> {
        if self.wave.is_some() {
            return None;
        }
        let mut part = self.part.lock().unwrap_or_else(PoisonError::into_inner);
        let holds = |part: &Arc<Part>| part.start <= plan.start && plan.end <= part.end;
        if !part.as_ref().is_some_and(holds) {
            let region = read_region(&self.path, plan.start, plan.end, &|| true).ok()?;
            *part = Some(Arc::new(Part {
                start: plan.start,
                end: plan.end,
                wave: Wave::of(&region),
            }));
        }
        part.clone()
    }

    fn side(&self) -> Side {
        Side {
            bpm: self.track["bpm"].as_f64().filter(|bpm| *bpm > 0.0),
            key: self.track["key"].as_str().and_then(wheel_position),
        }
    }
}

pub(super) struct Question {
    pub ids: [String; 2],
    pub payload: Value,
    /// What was read before and is still true.
    pub known: [Option<Arc<Facts>>; 2],
    pub paint: [(Layers, Look); 2],
    pub size: (u32, u32),
}

pub(super) struct Answer {
    pub payload: Value,
    pub facts: [Arc<Facts>; 2],
    pub plan: Plan,
    pub pictures: [Option<Picture>; 2],
    /// Whether there is a wave in the picture.
    pub waves: [bool; 2],
    /// How they go together, in the words of a set.
    pub reason: String,
}

impl Question {
    pub fn answer(self, backend: &Backend) -> Result<Answer> {
        let [from, to] = self.known;
        let read = |known: Option<Arc<Facts>>, id: &str| match known {
            Some(facts) => Ok(facts),
            None => Facts::read(backend, id).map(Arc::new),
        };
        let facts = [read(from, &self.ids[0])?, read(to, &self.ids[1])?];
        let plan: Plan =
            serde_json::from_value(backend.run("planTransition", self.payload.clone())?)?;
        // Like the audio, both at the same time.
        let [from, to] = &facts;
        let parts = thread::scope(|scope| {
            let to = scope.spawn(|| to.part(&plan.to));
            [from.part(&plan.from), to.join().unwrap_or_default()]
        });
        let wave = |index: usize| {
            let part = parts[index].as_ref().map(|part| &part.wave);
            facts[index].wave.as_ref().or(part)
        };
        let picture = |index: usize| {
            let facts = &facts[index];
            let lane = Lane::of(&plan, index == 1);
            let beats = &facts.grid.beats;
            paint(
                lane,
                plan.total,
                facts.duration,
                wave(index),
                beats,
                self.size,
                self.paint[index],
            )
        };
        let mut incoming = facts[1].side();
        incoming.key = wheel_position(&plan.key_after).or(incoming.key);
        let ways = set_mix::transition(Slot::Track(facts[0].side()), Slot::Track(incoming));
        Ok(Answer {
            payload: self.payload,
            pictures: [picture(0), picture(1)],
            waves: [0, 1].map(|index| wave(index).is_some()),
            reason: ways.reason,
            facts,
            plan,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use openlib::Region;

    use super::*;
    use openlib::platform::Canonical;

    /// Silence, with a loud tone from 60 to 62 seconds.
    fn sound(path: &Path) {
        const RATE: u32 = 8000;
        let data = 120 * RATE;
        let mut bytes = Vec::from(*b"RIFF");
        bytes.extend((data + 36).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16u32.to_le_bytes());
        bytes.extend([1, 0, 1, 0]);
        bytes.extend(RATE.to_le_bytes());
        bytes.extend(RATE.to_le_bytes());
        bytes.extend([1, 0, 8, 0]);
        bytes.extend(b"data");
        bytes.extend(data.to_le_bytes());
        bytes.extend((0..data).map(|index| {
            let loud = (60 * RATE..62 * RATE).contains(&index);
            if loud && index % 80 < 40 { 192 } else { 128 }
        }));
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn a_track_that_was_never_analyzed_is_drawn_from_its_audio() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonical()?;
        let backend = Backend::open(&root.join("catalog.sqlite"))?;
        let path = root.join("a.wav");
        sound(&path);
        fs::copy(&path, root.join("b.wav"))?;
        let tracks = ["a", "b"].map(|name| {
            json!({"path": root.join(format!("{name}.wav")), "title": name, "bpm": 120.0,
                "duration": 120.0, "grid": [{"time": 0.0, "bpm": 120.0, "beat": 1}]})
        });
        backend.run("importLibraryData", json!({"tracks": tracks}))?;
        let state = backend.run("workspaceState", json!({}))?;
        let id = |name: &str| {
            let tracks = state["tracks"].as_array().unwrap();
            let track = tracks.iter().find(|track| track["title"] == name).unwrap();
            track["id"].as_str().unwrap().to_owned()
        };
        let ids = [id("a"), id("b")];
        assert!(backend.run("getWaveform", json!({"id": ids[0]}))?.is_null());
        let ask = |known: [Option<Arc<Facts>>; 2], overlap: u32| {
            let question = Question {
                payload: json!({"fromId": ids[0], "toId": ids[1], "fromAnchor": 60.0,
                    "toAnchor": 60.0, "overlapBars": overlap, "sync": true}),
                ids: ids.clone(),
                known,
                paint: [(Layers::default(), Look::default()); 2],
                size: (400, 40),
            };
            question.answer(&backend)
        };
        let part = |facts: &Facts| facts.part.lock().unwrap().clone().unwrap();

        let answer = ask([None, None], 8)?;
        assert_eq!(answer.waves, [true, true]);
        assert!(answer.pictures.iter().all(Option::is_some));
        let first = part(&answer.facts[0]);
        assert!((first.wave.start - answer.plan.from.start.max(0.0)).abs() < 1e-3);
        let level = |time: f64| {
            let index = (time - first.wave.start) * first.wave.per_second;
            first.wave.bins[index as usize].peak
        };
        assert!(level(59.9) < 0.1 && (0.4..0.6).contains(&level(61.0)) && level(62.1) < 0.1);
        assert!((first.wave.peak - 0.5).abs() < 0.1);

        // A shorter one inside of it is not read again.
        let known = answer.facts.clone().map(Some);
        let shorter = ask(known.clone(), 4)?;
        assert!(Arc::ptr_eq(&first, &part(&shorter.facts[0])));
        // A longer one is, and without the file there is no wave. That is no error here.
        let longer = ask(known.clone(), 16)?;
        assert!(!Arc::ptr_eq(&first, &part(&longer.facts[0])));
        fs::write(&path, b"no audio")?;
        let broken = ask([None, longer.facts[1].clone().into()], 8)?;
        assert_eq!(broken.waves, [false, true]);
        assert!(broken.pictures[0].is_some());
        Ok(())
    }

    #[test]
    fn a_wave_from_audio_ends_with_it() {
        let region = |frames: usize| Region {
            start: 2.0,
            left: vec![0.5; frames],
            right: vec![0.5; frames],
        };
        assert_eq!(Wave::of(&region(44_100)).bins.len(), 100);
        assert_eq!(Wave::of(&region(44_600)).bins.len(), 102);
        assert_eq!(Wave::of(&region(0)).bins.len(), 0);
    }
}
