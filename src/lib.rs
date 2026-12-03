mod audio;
mod duplicates;
mod filetools;
mod formats;
mod history;
pub mod library;
mod localapi;
#[cfg(target_os = "macos")]
mod rekordbox;
mod tools;
mod versions;
mod watch;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Result, ensure};
use library::Library;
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

    pub fn run(&self, action: &str, payload: Value) -> Result<Value> {
        ensure!(payload.is_object(), "A payload object is required.");
        let lib = &self.inner.library;
        match action {
            "previewTagWrite" | "applyTagWrite" | "previewOrganize" | "applyOrganize"
            | "previewRelink" | "applyRelink" => filetools::dispatch(lib, action, &payload),
            #[cfg(target_os = "macos")]
            "previewRekordboxSync" | "applyRekordboxSync" => {
                rekordbox::dispatch(lib, action, &payload)
            }
            "reconcileDuplicates" => duplicates::dispatch(lib, action, &payload),
            "listTrackVersions" | "setPreferredTrackVersion" => versions::dispatch(lib, action, &payload),
            "importLibrary"
            | "previewLibraryImport"
            | "exportLibrary"
            | "previewLibraryExport"
            | "gigReadiness" => formats::dispatch(lib, action, &payload),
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
    #[cfg(target_os = "macos")]
    pub fn kept_duplicate_groups(&self) -> Result<Option<std::collections::BTreeSet<String>>> {
        self.inner
            .library
            .get_setting("duplicateKeepBoth.v1")?
            .map(serde_json::from_value)
            .transpose()
            .map_err(Into::into)
    }

    /// Persists the duplicate review decisions alongside this catalog.
    #[cfg(target_os = "macos")]
    pub fn save_kept_duplicate_groups(
        &self,
        groups: &std::collections::BTreeSet<String>,
    ) -> Result<()> {
        self.inner
            .library
            .set_setting("duplicateKeepBoth.v1", &serde_json::to_value(groups)?)
    }

    pub fn track_path(&self, id: &str) -> Result<PathBuf> {
        self.inner.library.track_path(id)
    }

    #[cfg(target_os = "macos")]
    pub fn track_cover_thumbnail(&self, id: &str) -> Option<(&'static str, Arc<[u8]>)> {
        audio::cover_thumbnail(&self.track_path(id).ok()?)
    }
}
