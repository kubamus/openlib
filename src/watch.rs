use crate::library::{FileSignature, Library, file_signature, is_audio};
use anyhow::{Context, Result, bail, ensure};
use chrono::Utc;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use uuid::Uuid;
use walkdir::WalkDir;

pub const ACTIONS: &[&str] = &[
    "watchStatus",
    "watchConfigure",
    "watchScan",
    "incomingTracks",
    "reviewIncoming",
];
const SETTING: &str = "watchFolder";
const INTERVAL: Duration = Duration::from_secs(3);
const INCOMING_FIELDS: &[&str] = &["id", "artist", "title", "path", "addedAt", "missing"];
const MAX_BATCH: usize = 20;

type ObservationMap = HashMap<String, (FileSignature, Instant)>;

struct State {
    config: Value,
    observations: ObservationMap,
    pending: usize,
    last_scan: Option<String>,
    error: String,
    last_imported: u64,
    revision: u64,
}

struct Worker {
    library: Arc<Library>,
    state: Mutex<State>,
    scan_lock: Mutex<()>,
    stopped: AtomicBool,
    stable_for: Duration,
}

pub struct WatchFolder {
    worker: Arc<Worker>,
    wake: SyncSender<()>,
    thread: Option<JoinHandle<()>>,
}

impl WatchFolder {
    pub fn new(library: Arc<Library>) -> Result<Self> {
        Self::start(library, INTERVAL, INTERVAL)
    }

    fn start(library: Arc<Library>, interval: Duration, stable_for: Duration) -> Result<Self> {
        let config = library
            .get_setting(SETTING)?
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({"path": "", "enabled": false, "version": ""}));
        let worker = Arc::new(Worker {
            library,
            state: Mutex::new(State {
                config,
                observations: HashMap::new(),
                pending: 0,
                last_scan: None,
                error: String::new(),
                last_imported: 0,
                revision: 0,
            }),
            scan_lock: Mutex::new(()),
            stopped: AtomicBool::new(false),
            stable_for,
        });
        let (wake, wake_receiver) = sync_channel(1);
        let background = Arc::clone(&worker);
        let thread = thread::Builder::new()
            .name("OpenLib Watch Folder".into())
            .spawn(move || {
                while !background.stopped.load(Ordering::Relaxed) {
                    if background.state.lock().unwrap().config["enabled"] == true {
                        background.scan();
                        let _ = wake_receiver.recv_timeout(interval);
                    } else if wake_receiver.recv().is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            worker,
            wake,
            thread: Some(thread),
        })
    }

    pub fn dispatch(&self, action: &str, payload: &Value) -> Result<Value> {
        match action {
            "watchStatus" => Ok(self.worker.status()),
            "watchConfigure" => {
                self.worker.configure(payload)?;
                let _ = self.wake.try_send(());
                Ok(self.worker.status())
            }
            "watchScan" => Ok(self.worker.scan()),
            "incomingTracks" => {
                let tracks = self.worker.library.dispatch("listTracks", &json!({}))?;
                let tracks = tracks.as_array().context("Invalid track list.")?;
                Ok(Value::Array(
                    tracks
                        .iter()
                        .filter(|track| track["incoming"] == true && track["archived"] != true)
                        .map(|track| {
                            Value::Object(
                                INCOMING_FIELDS
                                    .iter()
                                    .map(|&key| (key.to_owned(), track[key].clone()))
                                    .collect::<Map<_, _>>(),
                            )
                        })
                        .collect(),
                ))
            }
            "reviewIncoming" => self.worker.library.dispatch(action, payload),
            _ => bail!("Unknown watch folder action: {action}"),
        }
    }
}

impl Drop for WatchFolder {
    fn drop(&mut self) {
        self.worker.stopped.store(true, Ordering::Relaxed);
        let _ = self.wake.try_send(());
        if let Some(thread) = self.thread.take().filter(JoinHandle::is_finished) {
            let _ = thread.join();
        }
    }
}

impl Worker {
    fn configure(&self, payload: &Value) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        let mut path = state.config["path"].as_str().unwrap_or_default().to_owned();
        let mut enabled = state.config["enabled"] == true;
        if let Some(value) = payload.get("path") {
            let value = value.as_str().context("Choose a folder to watch.")?;
            path = if value.trim().is_empty() {
                String::new()
            } else {
                let expanded = match value.strip_prefix("~/") {
                    Some(relative) => std::env::home_dir()
                        .context("Choose an existing folder to watch.")?
                        .join(relative),
                    None if value == "~" => {
                        std::env::home_dir().context("Choose an existing folder to watch.")?
                    }
                    None => Path::new(value).to_path_buf(),
                };
                let canonical = expanded
                    .canonicalize()
                    .context("Choose an existing folder to watch.")?;
                ensure!(canonical.is_dir(), "Choose an existing folder to watch.");
                canonical
                    .into_os_string()
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("Choose a folder with a valid UTF-8 path."))?
            };
            enabled = !path.is_empty();
        }
        if let Some(value) = payload.get("enabled") {
            enabled = value
                .as_bool()
                .context("Choose whether to enable the watch folder.")?;
        }
        ensure!(
            !enabled || Path::new(&path).is_dir(),
            "Choose an existing folder to watch."
        );
        if state.config["path"] != path || state.config["enabled"] != enabled {
            let config = json!({"path": path, "enabled": enabled, "version": Uuid::new_v4().simple().to_string()});
            self.library.set_setting(SETTING, &config)?;
            state.config = config;
            state.observations.clear();
            state.pending = 0;
            state.last_scan = None;
            state.error.clear();
            state.last_imported = 0;
        }
        Ok(())
    }

    fn status(&self) -> Value {
        let state = self.state.lock().unwrap();
        json!({
            "path": state.config["path"], "enabled": state.config["enabled"],
            "pending": state.pending, "lastScan": state.last_scan, "error": state.error,
            "lastImported": state.last_imported, "revision": state.revision,
            "scanning": self.scan_lock.try_lock().is_err(),
        })
    }

    fn scan(&self) -> Value {
        let Ok(guard) = self.scan_lock.try_lock() else {
            return self.status();
        };
        let (config, observations) = {
            let mut state = self.state.lock().unwrap();
            (
                state.config.clone(),
                std::mem::take(&mut state.observations),
            )
        };
        if config["enabled"] != true || self.stopped.load(Ordering::Relaxed) {
            drop(guard);
            return self.status();
        }
        let result = self.scan_files(&config, observations);
        {
            let mut state = self.state.lock().unwrap();
            if let Ok((_, n)) = &result {
                state.revision += u64::from(*n > 0);
            }
            if state.config == config {
                state.last_scan = Some(Utc::now().to_rfc3339());
                match result {
                    Ok((observations, imported)) => {
                        state.pending = observations.len();
                        state.observations = observations;
                        state.last_imported = imported;
                        state.error.clear();
                    }
                    Err(error) => {
                        state.pending = 0;
                        state.last_imported = 0;
                        state.error = error.to_string();
                    }
                }
            }
        }
        drop(guard);
        self.status()
    }

    fn scan_files(
        &self,
        config: &Value,
        previous: ObservationMap,
    ) -> Result<(ObservationMap, u64)> {
        let root = Path::new(config["path"].as_str().unwrap_or_default());
        ensure!(root.is_dir(), "The watched folder is unavailable.");
        let (known, ingested) = self.library.watch_paths()?;
        let sampled = Instant::now();
        let mut observed = HashMap::new();
        let mut ready = Vec::new();
        let entries = WalkDir::new(root)
            .follow_links(false)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|entry| {
                entry.depth() == 0 || !entry.file_name().to_string_lossy().starts_with('.')
            });
        for entry in entries {
            if self.stopped.load(Ordering::Relaxed) {
                break;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) if error.depth() == 0 => return Err(error.into()),
                Err(_) => continue,
            };
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            if !is_audio(path) {
                continue;
            }
            let Some(path_text) = path.to_str() else {
                continue;
            };
            if known.contains(path_text) {
                continue;
            }
            let Some(signature) = file_signature(path).filter(|info| info[2] > 0) else {
                continue;
            };
            if ingested.get(path_text) == Some(&signature) {
                continue;
            }
            let first_seen = previous
                .get(path_text)
                .filter(|(old, _)| *old == signature)
                .map_or(sampled, |(_, first_seen)| *first_seen);
            if ready.len() < MAX_BATCH && sampled.duration_since(first_seen) >= self.stable_for {
                ready.push((path_text.to_owned(), signature));
            }
            observed.insert(path_text.to_owned(), (signature, first_seen));
        }
        if ready.is_empty() || self.stopped.load(Ordering::Relaxed) {
            return Ok((observed, 0));
        }
        let result = self.library.import_watched(&ready, config)?;
        if let Some(tracks) = result["tracks"].as_array() {
            for track in tracks {
                if let Some(path) = track["path"].as_str() {
                    observed.remove(path);
                }
            }
        }
        Ok((observed, result["imported"].as_u64().unwrap_or(0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ingests_settled_visible_files_and_remembers_deleted_entries() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let inbox = directory.path().join("Inbox");
        std::fs::create_dir(&inbox)?;
        let database = directory.path().join("catalog.sqlite");
        let library = Arc::new(Library::open(&database)?);
        let detector = WatchFolder::start(
            Arc::clone(&library),
            Duration::from_millis(10),
            Duration::from_millis(30),
        )?;
        let wave = [
            82, 73, 70, 70, 38, 0, 0, 0, 87, 65, 86, 69, 102, 109, 116, 32, 16, 0, 0, 0, 1, 0, 1,
            0, 64, 31, 0, 0, 128, 62, 0, 0, 2, 0, 16, 0, 100, 97, 116, 97, 2, 0, 0, 0, 0, 0,
        ];
        let audio = inbox.join("Pulse - Dawn.wav");
        std::fs::write(&audio, wave)?;
        std::fs::write(inbox.join(".Hidden.wav"), wave)?;
        detector.dispatch("watchConfigure", &json!({"path":inbox}))?;
        let track = wait_for_incoming(&detector)?;
        assert_eq!(track["title"], "Dawn");
        assert_eq!(track["artist"], "Pulse");
        library.dispatch("deleteTracks", &json!({"ids":[track["id"]]}))?;
        drop(detector);
        std::fs::write(inbox.join("New.wav"), wave)?;
        let restarted = WatchFolder::start(
            Arc::new(Library::open(&database)?),
            Duration::from_millis(10),
            Duration::ZERO,
        )?;
        assert_eq!(wait_for_incoming(&restarted)?["title"], "New");
        assert!(audio.is_file());
        Ok(())
    }

    fn wait_for_incoming(detector: &WatchFolder) -> Result<Value> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let tracks = detector.dispatch("incomingTracks", &json!({}))?;
            if let Some(tracks) = tracks.as_array().filter(|tracks| !tracks.is_empty()) {
                assert_eq!(tracks.len(), 1);
                return Ok(tracks[0].clone());
            }
            ensure!(
                Instant::now() < deadline,
                "Watch folder scan timed out: {}",
                detector.dispatch("watchStatus", &json!({}))?
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}
