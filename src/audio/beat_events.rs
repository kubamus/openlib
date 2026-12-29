//! The beats and downbeats that Beat This! hears in a track, kept in the library so that the
//! model runs only once for each file.

use super::{
    beat_model::{BeatEvents, Mode},
    media_file_signature,
};
use crate::library::{BeatCacheKey, CachedBeatEvents, FileSignature, Library};
use anyhow::{Context, Result};
use serde_json::Value;
use std::path::Path;

/// The file as it was when its analysis began. Nothing is read or stored for another one.
#[derive(Clone, Copy)]
pub(super) struct Source<'a> {
    pub(super) track_id: &'a str,
    pub(super) path: &'a str,
    pub(super) signature: FileSignature,
    pub(super) generation: u64,
}

impl<'a> Source<'a> {
    pub(super) fn of(lib: &Library, track: &'a Value) -> Result<Self> {
        let generation = lib.analysis_generation();
        let path = track["path"].as_str().context("Track could not be found.")?;
        Ok(Self {
            track_id: track["id"].as_str().context("Track ID is required.")?,
            path,
            signature: media_file_signature(Path::new(path))
                .context("The track file is missing. Relink it before analyzing.")?,
            generation,
        })
    }

    fn key(self, mode: Mode) -> BeatCacheKey<'a> {
        BeatCacheKey {
            track_id: self.track_id,
            path: self.path,
            signature: self.signature,
            generation: self.generation,
            // Include both the model checkpoint and the streaming frontend revision.
            detector: match mode {
                Mode::Full => "beat-this-final0-rten-1.1.0-v1",
                Mode::Small => "beat-this-small1-rten-1.1.0-v1",
            },
        }
    }

    pub(super) fn cached(self, lib: &Library, mode: Mode) -> Result<Option<CachedBeatEvents>> {
        lib.load_beat_events(&self.key(mode))
    }

    /// Runs the model, without holding the database, and stores what it hears.
    pub(super) fn detect(
        self,
        lib: &Library,
        mode: Mode,
        duration: f64,
        model: impl FnOnce(&Path, Mode, Option<u32>) -> Result<BeatEvents>,
    ) -> Result<CachedBeatEvents> {
        let BeatEvents { beats, downbeats } = model(Path::new(self.path), mode, None)?;
        lib.store_beat_events(&self.key(mode), duration, &beats, &downbeats)?;
        Ok(CachedBeatEvents { duration, beats, downbeats })
    }
}
