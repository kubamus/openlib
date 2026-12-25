use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, Timer, TimerMode};

use super::{Deck, Playback, waveform_render::MATCH_KEY};

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Preferences {
    pub volume: f32,
    pub snap: bool,
    pub palette: usize,
    /// 0 in files written before "Match the key" became the default palette.
    #[serde(default)]
    version: u32,
}

const PREFERENCES_VERSION: u32 = 1;

impl Default for Preferences {
    fn default() -> Self {
        Self {
            volume: 0.8,
            snap: true,
            palette: MATCH_KEY,
            version: PREFERENCES_VERSION,
        }
    }
}

impl Preferences {
    pub(super) fn load(path: &Path, migrate_legacy: bool) -> Self {
        match fs::read(path) {
            Ok(raw) => serde_json::from_slice::<Self>(&raw).map_or_else(
                |error| {
                    eprintln!("Could not read playback settings. {error}");
                    Self::default()
                },
                |saved| {
                    let mut preferences = Self {
                        volume: saved.volume.clamp(0.0, 1.0),
                        palette: saved.palette.min(MATCH_KEY),
                        ..saved
                    };
                    // Palette 0 was the unchosen default. Move it on exactly once, so
                    // picking it again later sticks.
                    if preferences.version < PREFERENCES_VERSION {
                        preferences.version = PREFERENCES_VERSION;
                        if preferences.palette == 0 {
                            preferences.palette = MATCH_KEY;
                        }
                        write_settings(path, preferences);
                    }
                    preferences
                },
            ),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let mut preferences = Self::default();
                if migrate_legacy
                    && let Some((_, palette)) =
                        super::super::legacy_storage::read("openlib.waveformColor")
                            .into_iter()
                            .find(|(key, _)| key == "openlib.waveformColor")
                    && let Some(index) = [
                        "red-amber",
                        "rgb",
                        "blue-orange",
                        "lilac-cyan",
                        "blue",
                        "mono",
                    ]
                    .iter()
                    .position(|name| *name == palette)
                {
                    // The legacy app's first palette was its default too.
                    preferences.palette = if index == 0 { MATCH_KEY } else { index };
                    write_settings(path, preferences);
                }
                preferences
            }
            Err(error) => {
                eprintln!("Could not read playback settings. {error}");
                Self::default()
            }
        }
    }
}

pub(super) struct Settings {
    path: PathBuf,
    timer: Timer,
}

impl Settings {
    pub(super) fn new(path: PathBuf) -> Self {
        Self {
            path,
            timer: Timer::default(),
        }
    }

    pub(super) fn save_soon(&self, preferences: Preferences) {
        let path = self.path.clone();
        self.timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(300),
            move || write_settings(&path, preferences),
        );
    }

    pub(super) fn flush(&self, preferences: Preferences) {
        if self.timer.running() {
            self.timer.stop();
            write_settings(&self.path, preferences);
        }
    }
}

fn write_settings(path: &Path, preferences: Preferences) {
    let save = || -> anyhow::Result<()> {
        let mut stage = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
        serde_json::to_writer(stage.as_file_mut(), &preferences)?;
        stage.persist(path)?;
        Ok(())
    };
    if let Err(error) = save() {
        eprintln!("Could not save playback settings. {error}");
    }
}

pub(super) struct Scrub {
    position: f64,
    resume: bool,
    previewed_at: Option<Instant>,
}

impl Playback {
    pub(super) fn seek_exact(&self, raw: &str) {
        let parsed = raw
            .trim()
            .split_once(':')
            .and_then(|(minutes, seconds)| {
                let minutes = minutes.parse::<u32>().ok()?;
                let seconds = seconds.parse::<f64>().ok()?;
                (0.0..60.0)
                    .contains(&seconds)
                    .then_some(f64::from(minutes) * 60.0 + seconds)
            })
            .or_else(|| raw.trim().parse::<f64>().ok());
        match parsed.filter(|time| (0.0..=self.duration()).contains(time)) {
            Some(time) => {
                self.seek((time * 1000.0).round() as f32 / 1000.0);
                self.feedback("", false);
            }
            None => self.feedback("Enter a position within the track.", true),
        }
    }

    pub(super) fn set_palette(&self, index: i32) {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        if index > MATCH_KEY {
            return;
        }
        let preferences = {
            let mut state = self.0.state.borrow_mut();
            if state.preferences.palette == index {
                return;
            }
            state.preferences.palette = index;
            state.detail_revision = state.detail_revision.wrapping_add(1);
            state.detail_pending = None;
            state.preferences
        };
        if let Some(ui) = self.0.ui.upgrade() {
            ui.global::<Deck>().set_waveform_mode(index as i32);
        }
        self.refresh_overview_images();
        self.refresh_detail_image();
        self.0.settings.save_soon(preferences);
    }

    pub(super) fn set_snap(&self, snap: bool) {
        let preferences = {
            let mut state = self.0.state.borrow_mut();
            state.preferences.snap = snap;
            state.preferences
        };
        if let Some(ui) = self.0.ui.upgrade() {
            let deck = ui.global::<Deck>();
            deck.set_snap(snap);
        }
        self.0.settings.save_soon(preferences);
    }

    pub(super) fn begin_scrub(&self, pause: bool) {
        let mut state = self.0.state.borrow_mut();
        if state.scrub.is_some() {
            return;
        }
        let resume = state.playing && pause;
        let Some(player) = &state.player else { return };
        if resume {
            player.pause();
        }
        let position = player.position();
        if resume {
            state.playing = false;
        }
        state.active_loop = None;
        state.scrub = Some(Scrub {
            position,
            resume,
            previewed_at: None,
        });
        drop(state);
        self.publish_transport();
    }

    pub(super) fn preview_scrub(&self, seconds: f32) {
        let mut state = self.0.state.borrow_mut();
        let Some(scrub) = &mut state.scrub else {
            return;
        };
        if scrub
            .previewed_at
            .is_some_and(|last| last.elapsed() < Duration::from_millis(60))
        {
            return;
        }
        scrub.previewed_at = Some(Instant::now());
        if let Some(player) = &state.player {
            player.seek_roughly(f64::from(seconds));
        }
    }

    pub(super) fn finish_scrub(&self, seconds: f32, cancel: bool) {
        let scrub = self.0.state.borrow_mut().scrub.take();
        if let Some(scrub) = scrub {
            self.seek(if cancel {
                scrub.position as f32
            } else {
                seconds
            });
            if scrub.resume {
                self.resume();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_silent_default_palette_migrates_once() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("deck-settings.json");
        let load = |json: &str| -> anyhow::Result<Preferences> {
            fs::write(&path, json)?;
            Ok(Preferences::load(&path, false))
        };
        assert_eq!(load(r#"{"volume":0.5,"snap":false,"palette":0}"#)?.palette, MATCH_KEY);
        let saved = fs::read_to_string(&path)?;
        assert!(saved.contains(r#""palette":6"#) && saved.contains(r#""version":1"#));
        assert_eq!(load(r#"{"volume":0.5,"snap":false,"palette":3}"#)?.palette, 3);
        assert_eq!(load(r#"{"palette":0,"version":1}"#)?.palette, 0);
        assert_eq!(Preferences::load(&path, false).palette, 0);
        assert_eq!(load(r#"{"volume":0.5}"#)?.palette, MATCH_KEY);
        Ok(())
    }
}
