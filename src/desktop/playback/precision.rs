use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use openlib::log;
use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, Timer, TimerMode};

use super::super::wave_image::{Look, Style};
use super::{Deck, Playback, waveform_render::MATCH_KEY};

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Preferences {
    pub volume: f32,
    pub snap: bool,
    pub palette: usize,
    /// An index into `Style::ALL`.
    pub wave_style: usize,
    pub wave_upright: bool,
    /// Close up, keep the envelope instead of showing the wave itself.
    pub wave_smooth: bool,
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
            wave_style: 0,
            wave_upright: false,
            wave_smooth: false,
            version: PREFERENCES_VERSION,
        }
    }
}

impl Preferences {
    pub(super) fn look(self) -> Look {
        Look {
            style: Style::ALL[self.wave_style],
            upright: self.wave_upright,
        }
    }

    pub(super) fn load(path: &Path, migrate_legacy: bool) -> Self {
        match fs::read(path) {
            Ok(raw) => serde_json::from_slice::<Self>(&raw).map_or_else(
                |error| {
                    log::failed(log::event::PLAYBACK_SETTINGS_READ, &error.into());
                    Self::default()
                },
                |saved| {
                    let mut preferences = Self {
                        volume: saved.volume.clamp(0.0, 1.0),
                        palette: saved.palette.min(MATCH_KEY),
                        wave_style: saved.wave_style.min(Style::ALL.len() - 1),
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
                log::failed(log::event::PLAYBACK_SETTINGS_READ, &error.into());
                Self::default()
            }
        }
    }
}

impl Preferences {
    pub(super) fn publish_look(self, deck: &Deck<'_>) {
        deck.set_waveform_mode(self.palette as i32);
        deck.set_wave_style(self.wave_style as i32);
        deck.set_wave_upright(self.wave_upright);
        deck.set_wave_smooth(self.wave_smooth);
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
        log::failed(log::event::PLAYBACK_SETTINGS_SAVE, &error);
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
        match parsed.filter(|time| time.is_finite() && (0.0..=self.limit()).contains(time)) {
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
        if index <= MATCH_KEY {
            self.change_look(|preferences| preferences.palette = index);
        }
    }

    pub(super) fn set_wave_look(&self, style: i32, upright: bool, smooth: bool) {
        let Some(style) = usize::try_from(style).ok().filter(|&style| style < Style::ALL.len())
        else {
            return;
        };
        self.change_look(|preferences| {
            preferences.wave_style = style;
            preferences.wave_upright = upright;
            preferences.wave_smooth = smooth;
        });
    }

    /// Redraws every waveform with changed preferences, and saves them.
    fn change_look(&self, change: impl FnOnce(&mut Preferences)) {
        let preferences = {
            let mut state = self.0.state.borrow_mut();
            change(&mut state.preferences);
            state.detail_revision = state.detail_revision.wrapping_add(1);
            state.detail_pending = None;
            state.preferences
        };
        if let Some(ui) = self.0.ui.upgrade() {
            preferences.publish_look(&ui.global::<Deck>());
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

    #[test]
    fn a_waveform_look_survives_a_restart_and_an_unknown_style() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("deck-settings.json");
        let default = Look { style: Style::Layers, upright: false };
        fs::write(&path, r#"{"palette":3,"version":1}"#)?;
        let old = Preferences::load(&path, false);
        assert!(old.look() == default && !old.wave_smooth);

        write_settings(&path, Preferences { wave_style: 2, wave_upright: true, wave_smooth: true, ..old });
        let saved = Preferences::load(&path, false);
        assert!(saved.look() == Look { style: Style::Bars, upright: true } && saved.wave_smooth);
        assert_eq!(saved.palette, 3);

        // A style from a newer version must not stop the app from opening.
        fs::write(&path, r#"{"wave_style":99,"version":1}"#)?;
        let _ = Preferences::load(&path, false).look();
        Ok(())
    }
}
