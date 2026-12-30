mod audio;
mod duplicates;
mod envelope;
mod filetools;
mod formats;
mod history;
pub mod library;
mod localapi;
pub mod log;
mod mix_phrase;
pub mod platform;
#[cfg(target_os = "macos")]
mod rekordbox;
pub mod set_curve;
pub mod set_mix;
mod sound;
mod suggest;
mod tools;
pub mod transition;
pub mod vibe_model;

#[cfg(windows)]
pub use audio::Playable;
pub use audio::{DetailWave, Region, grid_is_protected, read_region};
pub use envelope::{blend, envelope};
pub use suggest::PlaylistGone;
pub use transition::HOT_CUE_COLORS;
pub use tools::{KeyRelation, KeyRule, MIX_TOLERANCE, key_relation, matches_words, tempo_match, same_key, wheel_code, wheel_position};
mod watch;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use library::Library;
use platform::Canonical;
use serde_json::Value;

#[derive(Clone)]
pub struct Backend {
    inner: Arc<Services>,
}

struct Services {
    library: Arc<Library>,
    watch: watch::WatchFolder,
    local_api: localapi::LocalApi,
}

impl Backend {
    pub fn open(db_path: &Path) -> Result<Self> {
        let library = Arc::new(Library::open(db_path)?);
        let watch = watch::WatchFolder::new(Arc::clone(&library))?;
        let local_api = localapi::LocalApi::new(Arc::clone(&library))?;
        Ok(Self {
            inner: Arc::new(Services {
                library,
                watch,
                local_api,
            }),
        })
    }

    /// Runs an edit and gives the undo step it made itself. An edit that changed nothing has
    /// none, also when somebody else wrote meanwhile.
    pub fn run_edit(&self, action: &str, payload: Value) -> Result<(Value, Option<i64>)> {
        library::with_step(|| self.run(action, payload))
    }

    pub fn run(&self, action: &str, payload: Value) -> Result<Value> {
        ensure!(payload.is_object(), "A payload object is required.");
        let lib = &self.inner.library;
        match action {
            "phraseBackgroundSettings" => Ok(serde_json::json!({
                "enabled": lib.get_setting("phraseAnalysisOnImport.v1")?.as_ref() == Some(&Value::Bool(true))
            })),
            "setPhraseBackgroundAnalysis" => {
                let enabled = payload["enabled"]
                    .as_bool()
                    .context("Expected an enabled flag.")?;
                lib.set_setting("phraseAnalysisOnImport.v1", &Value::Bool(enabled))?;
                Ok(serde_json::json!({"enabled": enabled}))
            }
            "previewTagWrite" | "applyTagWrite" | "previewOrganize" | "applyOrganize"
            | "previewRelink" | "applyRelink" => filetools::dispatch(lib, action, &payload),
            #[cfg(target_os = "macos")]
            "previewRekordboxSync" | "applyRekordboxSync" => {
                rekordbox::dispatch(lib, action, &payload)
            }
            "reconcileDuplicates" => duplicates::dispatch(lib, action, &payload),
            "attachPhraseVocalStem" => {
                let id = payload["id"].as_str().context("Choose a track.")?;
                let path = Path::new(payload["path"].as_str().context("Choose a vocal stem.")?);
                let original = lib.track_path(id)?;
                let stem = path
                    .canonical()
                    .context("Could not open the vocal stem.")?;
                ensure!(
                    original.canonical()? != stem,
                    "Choose a separate, already isolated stem, not the original track."
                );
                let original_map = lib.dispatch("getPhraseMap", &serde_json::json!({"id": id}))?;
                if let Some(expected) = payload
                    .get("expectedFileRevision")
                    .filter(|revision| !revision.is_null())
                {
                    ensure!(
                        expected == &original_map["fileRevision"],
                        "The track changed after choosing the stem. Reload Phrase Prep and try again."
                    );
                }
                let current = &original_map["map"];
                let duration = current["duration"]
                    .as_f64()
                    .context("Analyze the track or import a phrase map first.")?;
                ensure!(
                    original_map["stale"] != true,
                    "Refresh the phrase map before adding vocals."
                );
                ensure!(
                    current["vocalEvents"].as_array().is_some_and(Vec::is_empty),
                    "This map already has vocal markers. Review them instead of replacing them."
                );
                let events = audio::phrases::vocal_events(&stem, duration)?;
                ensure!(
                    !events.is_empty(),
                    "No reliable vocal activity was found in the selected stem."
                );
                let mut map = current.clone();
                let count = events.len() / 2;
                map["vocalEvents"] = serde_json::json!(events);
                map["provenance"]["vocalSources"] = serde_json::json!(["isolated-vocal-stem"]);
                let mut result = lib.dispatch(
                    "savePhraseMap",
                    &serde_json::json!({
                        "id": id, "map": map, "expected": current,
                        "expectedFileRevision": original_map["fileRevision"]
                    }),
                )?;
                result["vocalStemRanges"] = serde_json::json!(count);
                Ok(result)
            }
            "preAlignPhrases" => {
                let from = payload["fromId"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("Choose the outgoing track."))?;
                let to = payload["toId"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("Choose the incoming track."))?;
                ensure!(from != to, "Choose two different tracks.");
                let from_payload = serde_json::json!({"id":from});
                let to_payload = serde_json::json!({"id":to});
                mix_phrase::plan(
                    &lib.dispatch("getTrack", &from_payload)?,
                    &lib.dispatch("getTrack", &to_payload)?,
                    &lib.dispatch("getPhraseMap", &from_payload)?,
                    &lib.dispatch("getPhraseMap", &to_payload)?,
                    &payload,
                )
            }
            "importLibrary" | "previewLibraryImport" | "exportLibrary" | "previewLibraryExport" => {
                formats::dispatch(lib, action, &payload)
            }
            "analyzeTrack"
            | "keyAnalysisSettings"
            | "setKeyAnalysisMode"
            | "loadDemo"
            | "generateCues"
            | "previewCues"
            | "applyCuePreview"
            | "trackCover"
            | "trackCovers"
            | "trackAudioSpecs"
            | "generateSpectrogram"
            | "trackAudioSpecsBatch" => audio::dispatch(lib, action, &payload),
            action if history::ACTIONS.contains(&action) => {
                history::dispatch(lib, action, &payload)
            }
            action if transition::ACTIONS.contains(&action) => {
                transition::dispatch(lib, action, &payload)
            }
            action if tools::ACTIONS.contains(&action) => tools::dispatch(lib, action, &payload),
            action if watch::ACTIONS.contains(&action) => {
                self.inner.watch.dispatch(action, &payload)
            }
            action if localapi::ACTIONS.contains(&action) => {
                self.inner.local_api.dispatch(action, &payload)
            }
            _ => lib.dispatch(action, &payload),
        }
    }

    /// Returns the duplicate groups the user chose to keep in this catalog.
    #[cfg(any(target_os = "macos", windows))]
    pub fn kept_duplicate_groups(&self) -> Result<Option<std::collections::BTreeSet<String>>> {
        self.inner
            .library
            .get_setting("duplicateKeepBoth.v1")?
            .map(serde_json::from_value)
            .transpose()
            .map_err(Into::into)
    }

    /// Persists the duplicate review decisions alongside this catalog.
    #[cfg(any(target_os = "macos", windows))]
    pub fn save_kept_duplicate_groups(
        &self,
        groups: &std::collections::BTreeSet<String>,
    ) -> Result<()> {
        self.inner
            .library
            .set_setting("duplicateKeepBoth.v1", &serde_json::to_value(groups)?)
    }

    /// Writes the diagnostics to a file. Of the library they have numbers only.
    pub fn export_diagnostics(&self, destination: &Path) -> Result<()> {
        self.inner.library.ensure_output_path(destination)?;
        let db = self.inner.library.connect()?;
        let number = |sql: &str| db.query_row(sql, [], |row| row.get(0));
        let facts = log::Facts {
            schema: number("PRAGMA user_version")?,
            tracks: number("SELECT COUNT(*) FROM tracks")?,
            playlists: number(
                "SELECT COUNT(*) FROM playlists WHERE json_extract(data, '$.isFolder') IS NOT 1",
            )?,
            sets: number("SELECT COUNT(*) FROM sets")?,
        };
        log::export(destination, &facts)
    }

    pub fn track_path(&self, id: &str) -> Result<PathBuf> {
        self.inner.library.track_path(id)
    }

    #[cfg(any(target_os = "macos", windows))]
    pub fn track_cover_thumbnail(&self, id: &str) -> Option<(&'static str, Arc<[u8]>)> {
        audio::cover_thumbnail(&self.track_path(id).ok()?)
    }
}
