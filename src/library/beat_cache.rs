use super::{Connection, FileSignature, Library, OptionalExtension, params};
use crate::audio::media_file_signature;
use anyhow::{Result, ensure};
use std::path::Path;

const MAX_EVENTS: usize = 72_000;
const MAX_EVENT_BYTES: i64 = (MAX_EVENTS * size_of::<f64>()) as i64;

pub(crate) struct BeatCacheKey<'a> {
    pub(crate) track_id: &'a str,
    pub(crate) path: &'a str,
    pub(crate) signature: FileSignature,
    pub(crate) generation: u64,
    /// Stable identifier for the detector version and model quality, independent
    /// of how its events are fitted into a beatgrid.
    pub(crate) detector: &'a str,
}

pub(crate) struct CachedBeatEvents {
    pub(crate) duration: f64,
    pub(crate) beats: Vec<f64>,
    pub(crate) downbeats: Vec<f64>,
}

impl Library {
    pub(crate) fn load_beat_events(
        &self,
        key: &BeatCacheKey<'_>,
    ) -> Result<Option<CachedBeatEvents>> {
        self.transaction(false, |db| {
            self.verify_beat_source(db, key)?;
            let result: Option<(f64, Vec<u8>, Vec<u8>)> = db
                .query_row(
                    "SELECT duration, beats, downbeats FROM beat_events
                     WHERE track_id = ? AND detector = ? AND source_path = ? AND signature = ?
                     AND length(beats) <= ? AND length(downbeats) <= ?",
                    params![
                        key.track_id,
                        key.detector,
                        key.path,
                        &signature_bytes(key.signature)[..],
                        MAX_EVENT_BYTES,
                        MAX_EVENT_BYTES,
                    ],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            Ok(result.and_then(|(duration, beats, downbeats)| {
                if !valid_duration(duration) {
                    return None;
                }
                Some(CachedBeatEvents {
                    duration,
                    beats: decode_events(&beats, duration)?,
                    downbeats: decode_events(&downbeats, duration)?,
                })
            }))
        })
    }

    pub(crate) fn store_beat_events(
        &self,
        key: &BeatCacheKey<'_>,
        duration: f64,
        beats: &[f64],
        downbeats: &[f64],
    ) -> Result<()> {
        ensure!(valid_duration(duration), "Invalid beat analysis duration.");
        ensure!(
            valid_events(beats, duration) && valid_events(downbeats, duration),
            "Invalid beat analysis timestamps."
        );
        let beats = encode_events(beats);
        let downbeats = encode_events(downbeats);
        self.transaction(true, |db| {
            self.verify_beat_source(db, key)?;
            db.execute(
                "INSERT OR REPLACE INTO beat_events
                 (track_id, detector, source_path, signature, duration, beats, downbeats)
                 VALUES (?, ?, ?, ?, ?, ?, ?)",
                params![
                    key.track_id,
                    key.detector,
                    key.path,
                    &signature_bytes(key.signature)[..],
                    duration,
                    beats,
                    downbeats,
                ],
            )?;
            // Full and Fast may coexist. Older versions and entries for a
            // replaced file need not occupy space indefinitely.
            db.execute(
                "DELETE FROM beat_events WHERE track_id = ? AND
                 (signature != ? OR rowid NOT IN (
                     SELECT rowid FROM beat_events WHERE track_id = ?
                     ORDER BY rowid DESC LIMIT 2
                 ))",
                params![
                    key.track_id,
                    &signature_bytes(key.signature)[..],
                    key.track_id
                ],
            )?;
            Ok(())
        })
    }

    fn verify_beat_source(&self, db: &Connection, key: &BeatCacheKey<'_>) -> Result<()> {
        let current: Option<String> = db
            .query_row(
                "SELECT path FROM tracks WHERE id = ?",
                [key.track_id],
                |row| row.get(0),
            )
            .optional()?;
        ensure!(
            key.generation == self.analysis_generation()
                && current.as_deref() == Some(key.path)
                && media_file_signature(Path::new(key.path)) == Some(key.signature),
            "Track source changed during analysis. Try again."
        );
        Ok(())
    }
}

pub(super) fn signature_bytes(signature: FileSignature) -> [u8; size_of::<FileSignature>()] {
    let mut bytes = [0; size_of::<FileSignature>()];
    for (field, value) in bytes.chunks_exact_mut(size_of::<i64>()).zip(signature) {
        field.copy_from_slice(&value.to_le_bytes());
    }
    bytes
}

fn valid_duration(duration: f64) -> bool {
    duration.is_finite() && duration > 0.0
}

fn valid_events(times: &[f64], duration: f64) -> bool {
    times.len() <= MAX_EVENTS
        && times.iter().all(|t| (0.0..=duration + 1.0).contains(t))
        && times.windows(2).all(|pair| pair[0] <= pair[1])
}

fn encode_events(times: &[f64]) -> Vec<u8> {
    times.iter().flat_map(|time| time.to_le_bytes()).collect()
}

fn decode_events(bytes: &[u8], duration: f64) -> Option<Vec<f64>> {
    let chunks = bytes.chunks_exact(size_of::<f64>());
    if !chunks.remainder().is_empty() {
        return None;
    }
    let times: Vec<_> = chunks
        .map(|chunk| f64::from_le_bytes(chunk.try_into().expect("fixed timestamp width")))
        .collect();
    valid_events(&times, duration).then_some(times)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Canonical;
    use serde_json::json;
    use std::fs;

    #[test]
    fn beat_events_survive_reopening_and_are_scoped_to_the_source_and_model() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let directory_path = directory.path().canonical()?;
        let path = directory_path.join("Track.wav");
        fs::write(&path, "original")?;
        let path_name = path.to_str().unwrap();
        let db_path = directory_path.join("library.sqlite");
        let lib = Library::open(&db_path)?;
        lib.dispatch("importLibraryData", &json!({"tracks":[{"path":path_name}]}))?;
        let catalog = lib.dispatch("workspaceState", &json!({}))?;
        let track_id = catalog["tracks"][0]["id"].as_str().unwrap();
        let stamp = media_file_signature(&path).unwrap();
        let key = BeatCacheKey {
            track_id,
            path: path_name,
            signature: stamp,
            generation: lib.analysis_generation(),
            detector: "beat-this-full-v1",
        };
        lib.store_beat_events(&key, 8.0, &[0.4, 0.9, 1.4], &[0.4])?;
        let fast_key = BeatCacheKey {
            detector: "beat-this-fast-v1",
            ..key
        };
        lib.store_beat_events(&fast_key, 8.0, &[0.42, 0.92], &[0.42])?;
        let lib = Library::open(&db_path)?;
        let full = lib.load_beat_events(&key)?.unwrap();
        assert_eq!(full.duration, 8.0);
        assert_eq!(full.beats, [0.4, 0.9, 1.4]);
        assert_eq!(full.downbeats, [0.4]);
        assert_eq!(
            lib.load_beat_events(&fast_key)?.unwrap().beats,
            [0.42, 0.92]
        );
        let updated_detector = BeatCacheKey {
            detector: "beat-this-full-v2",
            ..key
        };
        assert!(lib.load_beat_events(&updated_detector)?.is_none());
        lib.store_beat_events(&updated_detector, 8.0, &[0.5], &[0.5])?;
        assert!(lib.load_beat_events(&key)?.is_none());

        fs::write(&path, "different contents")?;
        assert!(lib.load_beat_events(&fast_key).is_err());
        assert!(lib.store_beat_events(&fast_key, 8.0, &[0.1], &[]).is_err());
        let updated_file = BeatCacheKey {
            signature: media_file_signature(&path).unwrap(),
            ..fast_key
        };
        assert!(lib.load_beat_events(&updated_file)?.is_none());
        lib.store_beat_events(&updated_file, 8.0, &[0.1, 0.6], &[0.1])?;

        let relocated = directory_path.join("Relocated.wav");
        fs::rename(&path, &relocated)?;
        lib.transaction(true, |db| {
            db.execute(
                "UPDATE tracks SET path = ? WHERE id = ?",
                params![relocated.to_str().unwrap(), track_id],
            )?;
            let rows: i64 =
                db.query_row("SELECT count(*) FROM beat_events", [], |row| row.get(0))?;
            assert_eq!(rows, 0);
            Ok(())
        })?;
        assert!(lib.load_beat_events(&updated_file).is_err());
        Ok(())
    }
}
