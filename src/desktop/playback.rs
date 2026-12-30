mod cues;
#[cfg_attr(windows, path = "playback/media_keys_windows.rs")]
mod media_keys;
mod metronome;
#[cfg_attr(windows, path = "playback/native_windows.rs")]
mod native;
#[cfg(windows)]
#[path = "playback/output_windows.rs"]
pub(super) mod output;
mod phrases;
mod precision;
mod preview;
#[cfg(windows)]
#[path = "playback/speaker_windows.rs"]
mod speaker;
pub(super) mod timing;
#[cfg(windows)]
#[path = "playback/voice_windows.rs"]
mod voice;
mod wave_loader;
mod waveform_render;

use std::{
    borrow::Borrow,
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    path::Path,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use openlib::{Backend, DetailWave};
use serde_json::{Value, json};
use slint::{ComponentHandle, DataTransfer, Image, Model, ModelRc, Timer, TimerMode, VecModel, Weak};

use super::{BeatSegment, Deck, MainWindow, QueueTrack, Theme, WaveBin, tint, workspace::refill};
use media_keys::MediaKeys;
use native::NativePlayer;
use precision::{Preferences, Scrub, Settings};
pub(super) use preview::{Wave, beat_segments, clock_text, cue_color, read_wave, section_look};
use wave_loader::WaveLoader;
use waveform_render::{
    DetailRender, DetailRenderer, DetailRequest, DetailView, DetailWindow, MATCH_KEY,
};

#[derive(Clone)]
struct TrackSummary {
    id: String,
    title: String,
    artist: String,
    missing: bool,
}

impl TrackSummary {
    fn parse(track: &Value) -> Option<Self> {
        Some(Self {
            id: track["id"].as_str()?.to_owned(),
            title: track["title"]
                .as_str()
                .filter(|title| !title.is_empty())
                .unwrap_or("Untitled track")
                .to_owned(),
            artist: track["artist"].as_str().unwrap_or_default().to_owned(),
            missing: track["missing"] == true,
        })
    }

    fn stub(&self) -> Value {
        json!({"id": self.id, "title": self.title, "artist": self.artist, "missing": self.missing})
    }
}

enum Work {
    Inspect {
        id: String,
        generation: u64,
    },
    Phrases {
        id: String,
        request: u64,
    },
    Record {
        id: String,
    },
    Save {
        id: String,
        generation: u64,
        field: &'static str,
        previous: Value,
        updated: Value,
        message: &'static str,
    },
}

enum Update {
    Recorded(String),
    Detail {
        window: DetailWindow,
        render: DetailRender,
    },
    Wave {
        generation: u64,
        wave: DetailWave,
    },
    Phrases {
        request: u64,
        map: Option<Value>,
    },
    Track {
        generation: u64,
        details: Result<Value>,
        cover: Option<Arc<[u8]>>,
        waveform: Result<Option<Waveform>>,
    },
    Saved {
        generation: u64,
        field: &'static str,
        result: Result<Value>,
        message: &'static str,
    },
}

#[derive(PartialEq)]
struct Waveform {
    bins: Arc<[WaveBin]>,
    resolution: f32,
}

impl Waveform {
    /// `Ok(None)` if the track has none.
    fn read(backend: &Backend, id: &str) -> Result<Option<Self>> {
        Ok(Self::parse(&backend.run("getWaveform", json!({"id": id}))?))
    }

    fn parse(waveform: &Value) -> Option<Self> {
        let resolution = waveform["binsPerSecond"]
            .as_f64()
            .filter(|value| *value > 0.0)? as f32;
        let samples = STANDARD.decode(waveform["samples"].as_str()?).ok()?;
        Some(Self {
            bins: samples
                .chunks_exact(4)
                .map(|bin| WaveBin {
                    peak: f32::from(bin[0]) / 255.0,
                    low: f32::from(bin[1]) / 255.0,
                    mid: f32::from(bin[2]) / 255.0,
                    high: f32::from(bin[3]) / 255.0,
                })
                .collect::<Vec<_>>()
                .into(),
            resolution,
        })
    }
}

struct State {
    player: Option<NativePlayer>,
    track: Value,
    waveform: Option<Waveform>,
    /// The loaded file decoded in more detail, once that is done.
    wave: Option<Arc<DetailWave>>,
    peaks: Arc<[f32]>,
    segments: Arc<[BeatSegment]>,
    waveform_changed: bool,
    tint: tint::Tint,
    detail_view: Option<DetailView>,
    detail_revision: u64,
    detail_pending: Option<DetailWindow>,
    detail_rendered: Option<DetailWindow>,
    preferred_track: Option<String>,
    loading_details: bool,
    playing: bool,
    recorded: bool,
    preferences: Preferences,
    scrub: Option<Scrub>,
    auditioning: bool,
    suspended: Option<SuspendedTrack>,
    active_loop: Option<(f64, f64)>,
    phrase: phrases::PhraseRuntime,
    phrase_restore_playing: bool,
    collection_label: String,
    collection: Rc<[TrackSummary]>,
    playback_label: String,
    playback_collection: Rc<[TrackSummary]>,
    collection_cursor: Option<String>,
    queue: VecDeque<TrackSummary>,
    generation: u64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            player: None,
            track: Value::Null,
            waveform: None,
            wave: None,
            peaks: Arc::default(),
            segments: Arc::default(),
            waveform_changed: false,
            tint: tint::Tint::default(),
            detail_view: None,
            detail_revision: 0,
            detail_pending: None,
            detail_rendered: None,
            preferred_track: None,
            loading_details: false,
            playing: false,
            recorded: false,
            preferences: Preferences::default(),
            scrub: None,
            auditioning: false,
            suspended: None,
            active_loop: None,
            phrase: phrases::PhraseRuntime::default(),
            phrase_restore_playing: false,
            collection_label: String::new(),
            collection: Rc::default(),
            playback_label: String::new(),
            playback_collection: Rc::default(),
            collection_cursor: None,
            queue: VecDeque::new(),
            generation: 0,
        }
    }
}

/// The part of a loop that lies in the track, if there is any.
fn loop_within(start: f64, end: f64, limit: f64) -> Option<(f64, f64)> {
    let end = end.min(limit);
    (start < end).then_some((start, end))
}

impl State {
    fn limit(&self) -> f64 {
        self.player.as_ref().map_or(0.0, NativePlayer::limit)
    }

    fn track_id(&self) -> &str {
        self.track["id"].as_str().unwrap_or_default()
    }

    fn adjacent(&self, direction: i32) -> Option<TrackSummary> {
        let tracks = if self.collection_cursor.is_some() {
            &self.playback_collection
        } else {
            &self.collection
        };
        let index = self
            .collection_cursor
            .as_ref()
            .and_then(|id| tracks.iter().position(|track| &track.id == id));
        if direction < 0 {
            tracks[..index.unwrap_or_default()]
                .iter()
                .rev()
                .find(|track| !track.missing)
                .cloned()
        } else {
            tracks[index.map_or(0, |index| index + 1)..]
                .iter()
                .find(|track| !track.missing)
                .cloned()
        }
    }
}

struct QueueDrag(String);

struct SuspendedTrack {
    player: NativePlayer,
    track: Value,
    recorded: bool,
    playing: bool,
    active_loop: Option<(f64, f64)>,
    countdown: Option<phrases::Countdown>,
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Source {
    Direct,
    Collection,
    Queue,
    Audition,
}

type TrackRecorded = Box<dyn Fn(&str)>;

struct Inner {
    backend: Backend,
    ui: Weak<MainWindow>,
    state: RefCell<State>,
    jobs: RefCell<Option<Sender<Work>>>,
    worker: RefCell<Option<JoinHandle<()>>>,
    updates: Receiver<Update>,
    detail_renderer: DetailRenderer,
    wave_loader: WaveLoader,
    elapsed_second: Cell<u64>,
    precise_millis: Cell<u64>,
    phrase_request: Arc<AtomicU64>,
    metronome: RefCell<metronome::Metronome>,
    /// The transition preview has the sound. No track is loaded or started meanwhile.
    away: Cell<bool>,
    /// Tracks whose new rating is on its way to the library, once for each edit.
    rating_edits: RefCell<HashMap<String, usize>>,
    timer: Timer,
    media_keys: MediaKeys,
    refresh_catalog: Box<dyn Fn()>,
    track_recorded: RefCell<Option<TrackRecorded>>,
    settings: Settings,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.timer.stop();
        self.metronome.get_mut().reset();
        self.settings.flush(self.state.get_mut().preferences);
        self.state.get_mut().player.take();
        self.finish_work();
    }
}

impl Inner {
    /// Waits until all that was asked for is in the library. The worker only posts its news to
    /// the interface, so it never waits for the thread that waits here.
    fn finish_work(&self) {
        self.jobs.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Clone)]
pub(super) struct Playback(Rc<Inner>);

impl Playback {
    pub(super) fn install(
        ui: &MainWindow,
        backend: Backend,
        refresh_catalog: impl Fn() + 'static,
        directory: &Path,
        migrate_legacy: bool,
        enable_media_keys: bool,
    ) -> Self {
        let settings_path = directory.join("deck-settings.json");
        let preferences = Preferences::load(&settings_path, migrate_legacy);
        let (jobs, inbox) = mpsc::channel();
        let (replies, updates) = mpsc::channel();
        let detail_renderer = {
            let replies = replies.clone();
            let ui = ui.as_weak();
            DetailRenderer::start(move |window, render| {
                if replies.send(Update::Detail { window, render }).is_ok() {
                    let ui = ui.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = ui.upgrade() {
                            ui.global::<Deck>().invoke_drain_updates();
                        }
                    });
                }
            })
        };
        let wave_loader = {
            let replies = replies.clone();
            let ui = ui.as_weak();
            WaveLoader::start(move |generation, wave| {
                if replies.send(Update::Wave { generation, wave }).is_ok() {
                    let ui = ui.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = ui.upgrade() {
                            ui.global::<Deck>().invoke_drain_updates();
                        }
                    });
                }
            })
        };
        let phrase_request = Arc::new(AtomicU64::new(0));
        let worker_phrase_request = Arc::clone(&phrase_request);
        let worker_backend = backend.clone();
        let worker_ui = ui.as_weak();
        let worker = thread::Builder::new()
            .name("openlib-playback".into())
            .spawn(move || {
                let mut pending: Option<Work> = None;
                loop {
                    let job = match pending.take() {
                        Some(job) => job,
                        None => match inbox.recv() {
                            Ok(job) => job,
                            Err(_) => break,
                        },
                    };
                    // Coalesce queued Inspect jobs on rapid track stepping.
                    let job = if matches!(job, Work::Inspect { .. }) {
                        let mut latest = job;
                        while let Ok(next) = inbox.try_recv() {
                            if matches!(next, Work::Inspect { .. }) {
                                latest = next;
                            } else {
                                pending = Some(next);
                                break;
                            }
                        }
                        latest
                    } else {
                        job
                    };
                    let update = match job {
                        Work::Phrases { id, request } => {
                            if request != worker_phrase_request.load(Ordering::Relaxed) {
                                continue;
                            }
                            Update::Phrases {
                                request,
                                map: worker_backend.run("getPhraseMap", json!({"id": id})).ok(),
                            }
                        }
                        Work::Inspect { id, generation } => {
                            let details = worker_backend.run("getTrack", json!({"id": id}));
                            let waveform = Waveform::read(&worker_backend, &id);
                            let cover = worker_backend
                                .track_cover_thumbnail(&id)
                                .map(|(_, data)| data);
                            Update::Track {
                                generation,
                                details,
                                cover,
                                waveform,
                            }
                        }
                        Work::Record { id } => {
                            match worker_backend.run("recordPlayback", json!({"id": id})) {
                                Ok(_) => Update::Recorded(id),
                                Err(error) => {
                                    eprintln!("Could not record playback history. {error}");
                                    continue;
                                }
                            }
                        }
                        Work::Save {
                            id,
                            generation,
                            field,
                            previous,
                            updated,
                            message,
                        } => {
                            let result = worker_backend.run(
                                "updateTrack",
                                json!({
                                    "id": id,
                                    "expected": {(field): previous},
                                    "changes": {(field): updated},
                                }),
                            );
                            Update::Saved {
                                generation,
                                field,
                                result,
                                message,
                            }
                        }
                    };
                    if replies.send(update).is_err() {
                        break;
                    }
                    let wake_ui = worker_ui.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = wake_ui.upgrade() {
                            ui.global::<Deck>().invoke_drain_updates();
                        }
                    });
                }
            })
            .map_err(|error| eprintln!("Could not start playback support. {error}"))
            .ok();
        let media_keys = MediaKeys::install(ui, enable_media_keys);
        let this = Self(Rc::new(Inner {
            backend,
            ui: ui.as_weak(),
            state: RefCell::new(State {
                preferences,
                ..State::default()
            }),
            jobs: RefCell::new(Some(jobs)),
            worker: RefCell::new(worker),
            updates,
            detail_renderer,
            wave_loader,
            elapsed_second: Cell::new(0),
            rating_edits: RefCell::default(),
            precise_millis: Cell::new(0),
            phrase_request,
            metronome: RefCell::default(),
            away: Cell::new(false),
            timer: Timer::default(),
            media_keys,
            refresh_catalog: Box::new(refresh_catalog),
            track_recorded: RefCell::new(None),
            settings: Settings::new(settings_path),
        }));
        let deck = ui.global::<Deck>();
        preferences.publish_look(&deck);
        deck.set_snap(preferences.snap);
        deck.set_volume(preferences.volume);
        this.bind(ui);
        this.publish_track();
        this
    }

    pub(super) fn on_track_recorded(&self, callback: impl Fn(&str) + 'static) {
        self.0.track_recorded.replace(Some(Box::new(callback)));
    }

    fn bind(&self, ui: &MainWindow) {
        let deck = ui.global::<Deck>();
        let playback = self.downgrade();
        deck.on_toggle(move || playback.with(Self::toggle));
        let playback = self.downgrade();
        deck.on_frame(move || playback.with(Self::frame));
        let playback = self.downgrade();
        deck.on_sync_grid_click(move || playback.with(Self::publish_transport));
        let playback = self.downgrade();
        deck.on_play_id(move |id| {
            playback.with(|this| {
                this.play(&json!({"id": id.as_str()}));
            });
        });
        let playback = self.downgrade();
        deck.on_audition_id(move |id, preserve| {
            playback.with(|this| this.audition(id.as_str(), preserve));
        });
        let playback = self.downgrade();
        deck.on_stop_audition(move || playback.with(Self::stop_audition));
        self.bind_phrases(&deck);
        let playback = self.downgrade();
        deck.on_step(move |direction| playback.with(|this| this.step(direction)));
        let playback = self.downgrade();
        deck.on_seek_to(move |fraction| {
            playback.with(|this| {
                let duration = this.duration();
                this.seek(fraction.clamp(0.0, 1.0) * duration as f32);
            });
        });
        let playback = self.downgrade();
        deck.on_seek_seconds(move |seconds| playback.with(|this| this.seek(seconds)));
        let playback = self.downgrade();
        let weak = self.0.ui.clone();
        deck.on_section_start(move |forward| {
            let (Some(playback), Some(ui)) = (playback.0.upgrade().map(Playback), weak.upgrade()) else {
                return -1.0;
            };
            let deck = ui.global::<Deck>();
            // The same stretches as the strip under the waveform.
            let starts: Vec<f32> = if deck.get_phrase_ready() {
                deck.get_phrase_sections().iter().map(|section| section.start).collect()
            } else {
                let duration = deck.get_duration();
                deck.get_markers().iter().map(|cue| cue.start * duration).collect()
            };
            cues::section_start(&starts, playback.position() as f32, forward).unwrap_or(-1.0)
        });
        let playback = self.downgrade();
        deck.on_seek_exact(move |text| playback.with(|this| this.seek_exact(text.as_str())));
        let playback = self.downgrade();
        deck.on_begin_scrub(move |pause| playback.with(|this| this.begin_scrub(pause)));
        let playback = self.downgrade();
        deck.on_preview_scrub(move |time| playback.with(|this| this.preview_scrub(time)));
        let playback = self.downgrade();
        deck.on_finish_scrub(move |time, cancel| {
            playback.with(|this| this.finish_scrub(time, cancel))
        });
        let playback = self.downgrade();
        deck.on_nudge(move |seconds| {
            playback.with(|this| this.seek((this.position() + f64::from(seconds)) as f32));
        });
        let playback = self.downgrade();
        deck.on_jump_beat(move |direction| playback.with(|this| this.jump_beat(direction)));
        let playback = self.downgrade();
        deck.on_adjust_volume(move |volume| playback.with(|this| this.set_volume(volume)));
        let playback = self.downgrade();
        deck.on_set_snap(move |snap| playback.with(|this| this.set_snap(snap)));
        let playback = self.downgrade();
        deck.on_set_palette(move |palette| playback.with(|this| this.set_palette(palette)));
        let playback = self.downgrade();
        deck.on_set_wave_look(move |style, upright, smooth| {
            playback.with(|this| this.set_wave_look(style, upright, smooth));
        });
        let playback = self.downgrade();
        deck.on_refresh_previews(move || playback.with(Self::refresh_overview_images));
        let playback = self.downgrade();
        deck.on_add_loop(move || playback.with(Self::add_loop));
        let playback = self.downgrade();
        deck.on_activate_cue(move |slot| playback.with(|this| this.activate_cue(slot as usize)));
        let playback = self.downgrade();
        deck.on_set_cue(move |slot, looping| {
            playback.with(|this| this.set_cue(slot as usize, looping));
        });
        let playback = self.downgrade();
        deck.on_remove_cue(move |slot| playback.with(|this| this.remove_cue(slot as usize)));
        let playback = self.downgrade();
        deck.on_set_beat_one(move || playback.with(Self::set_beat_one));
        let playback = self.downgrade();
        deck.on_exit_loop(move || playback.with(Self::exit_loop));
        let playback = self.downgrade();
        deck.on_play_queued(move |index| playback.with(|this| this.play_queued(index as usize)));
        let playback = self.downgrade();
        deck.on_remove_queued(move |index| {
            playback.with(|this| {
                this.0.state.borrow_mut().queue.remove(index as usize);
                this.publish_queue();
            });
        });
        let playback = self.downgrade();
        deck.on_move_queued(move |index, direction| {
            playback.with(|this| this.move_queued(index, direction));
        });
        deck.on_queue_drag(|id| {
            let mut data = DataTransfer::default();
            data.set_user_data(Rc::new(QueueDrag(id.into())));
            data
        });
        deck.on_can_drop_on_queue(|id, data| {
            queue_drag(&data).is_some_and(|origin| origin.0 != id.as_str())
        });
        let queue_playback = self.downgrade();
        deck.on_drop_on_queue(move |id, after, data| {
            if let Some(origin) = queue_drag(&data) {
                queue_playback.with(|this| this.drop_on_queue(&origin.0, id.as_str(), after));
            }
        });
        let playback = self.downgrade();
        deck.on_request_detail(move |left, columns, rate, rows, show_grid| {
            playback.with(|this| {
                let (Ok(columns), Ok(rows)) = (usize::try_from(columns), usize::try_from(rows))
                else {
                    return;
                };
                if columns == 0 || rows == 0 || !rate.is_finite() || rate <= 0.0 {
                    return;
                }
                this.0.state.borrow_mut().detail_view = Some(DetailView {
                    left: left.into(),
                    columns,
                    rate,
                    rows,
                    show_grid,
                });
                this.refresh_detail_image();
            });
        });
        let playback = self.downgrade();
        deck.on_clear_queue(move || {
            playback.with(|this| {
                this.0.state.borrow_mut().queue.clear();
                this.publish_queue();
            });
        });

        let playback = self.downgrade();
        deck.on_drain_updates(move || playback.with(Self::drain_updates));
    }

    fn sync_timer(&self) {
        let should_run = {
            let state = self.0.state.borrow();
            state.playing && state.scrub.is_none()
        };
        if should_run {
            if !self.0.timer.running() {
                let playback = self.downgrade();
                self.0
                    .timer
                    .start(TimerMode::Repeated, Duration::from_millis(16), move || {
                        playback.with(Self::tick);
                    });
            }
        } else if self.0.timer.running() {
            self.0.timer.stop();
        }
    }

    fn sync_now_playing(&self) {
        let state = self.0.state.borrow();
        let (position, duration) = state
            .player
            .as_ref()
            .map_or((0.0, 0.0), |player| (player.position(), player.duration));
        if let Some(track) = TrackSummary::parse(&state.track) {
            self.0.media_keys.update_now_playing(
                &track.title,
                &track.artist,
                duration,
                position,
                state.playing,
            );
        } else {
            self.0.media_keys.clear_now_playing();
        }
    }

    fn drain_updates(&self) {
        while let Ok(update) = self.0.updates.try_recv() {
            self.apply_update(update);
        }
        #[cfg(windows)]
        self.follow_length();
    }

    fn downgrade(&self) -> WeakPlayback {
        WeakPlayback(Rc::downgrade(&self.0))
    }

    pub(super) fn play(&self, track: &Value) {
        let already_playing = {
            let state = self.0.state.borrow();
            !state.auditioning && state.playing && track["id"].as_str() == Some(state.track_id())
        };
        if !already_playing {
            self.start_track(track, true, Source::Direct);
        }
    }

    pub(super) fn load(&self, track: &Value) {
        self.start_track(track, false, Source::Direct);
    }

    pub(super) fn play_at(&self, track: &Value, position: f32, loop_end: Option<f64>) {
        if self.0.away.get() {
            return;
        }
        let same_track = {
            let state = self.0.state.borrow();
            !state.auditioning && track["id"].as_str() == Some(state.track_id())
        };
        if !same_track && !self.start_track(track, false, Source::Direct) {
            return;
        }
        self.seek(position);
        if let Some(end) = loop_end {
            self.start_loop(f64::from(position), end);
        }
        self.resume();
    }

    fn start_loop(&self, start: f64, end: f64) {
        let within = loop_within(start, end, self.limit());
        if within.is_some() {
            self.0.state.borrow_mut().active_loop = within;
            self.publish_transport();
        }
    }

    /// Writes all that was still waiting. Nothing can be saved after it.
    pub(super) fn finish(&self) {
        self.0.settings.flush(self.0.state.borrow().preferences);
        // An answer nobody will see.
        self.0.phrase_request.fetch_add(1, Ordering::Relaxed);
        self.0.finish_work();
    }

    pub(super) fn unload(&self) {
        {
            let mut state = self.0.state.borrow_mut();
            state.player.take();
            state.track = Value::Null;
            state.loading_details = false;
            state.playing = false;
            state.recorded = false;
            state.active_loop = None;
            state.phrase = phrases::PhraseRuntime::default();
            state.phrase_restore_playing = false;
            state.scrub = None;
            state.auditioning = false;
            state.suspended = None;
            state.collection_cursor = None;
            state.playback_collection = Rc::default();
            state.playback_label.clear();
            state.generation += 1;
        }
        self.0.wave_loader.cancel();
        self.clear_track_art();
        self.feedback("", false);
        self.publish_track();
        self.publish_transport();
        self.publish_availability();
        self.sync_now_playing();
    }

    #[cfg(not(windows))]
    fn open_player(&self, path: &Path, _id: &str) -> Result<NativePlayer> {
        NativePlayer::open(path)
    }

    #[cfg(windows)]
    fn open_player(&self, path: &Path, id: &str) -> Result<NativePlayer> {
        let known = || {
            let track = self.0.backend.run("getTrack", json!({"id": id})).ok()?;
            track["duration"].as_f64()
        };
        let ui = self.0.ui.clone();
        NativePlayer::open(path, known, move || {
            let _ = ui.upgrade_in_event_loop(|ui| ui.global::<Deck>().invoke_drain_updates());
        })
    }

    /// Shows the real length of a track whose file did not tell it, and keeps loops within it.
    #[cfg(windows)]
    fn follow_length(&self) {
        let learned = {
            let state = &mut *self.0.state.borrow_mut();
            if let Some(saved) = &mut state.suspended
                && saved.player.learn_length()
            {
                let length = saved.player.duration;
                saved.active_loop = saved
                    .active_loop
                    .and_then(|(start, end)| loop_within(start, end, length));
                saved.countdown.take_if(|countdown| countdown.anchor >= length);
            }
            let learned = state.player.as_mut().is_some_and(NativePlayer::learn_length);
            if learned {
                let length = state.limit();
                state.active_loop = state
                    .active_loop
                    .and_then(|(start, end)| loop_within(start, end, length));
                state.phrase.keep_within(length);
            }
            learned
        };
        if learned {
            self.publish_track();
            self.publish_transport();
            self.refresh_detail_image();
            self.reload_phrase_timeline();
        }
    }

    fn start_track(&self, track: &Value, autoplay: bool, source: Source) -> bool {
        if self.0.away.get() {
            return false;
        }
        let Some(id) = track["id"].as_str() else {
            return false;
        };
        let same_track = {
            let state = self.0.state.borrow();
            state.track_id() == id && !state.auditioning
        };
        if same_track && source == Source::Direct {
            {
                let mut state = self.0.state.borrow_mut();
                state.collection_cursor = Some(id.to_owned());
                state.playback_collection = Rc::clone(&state.collection);
                state.playback_label = state.collection_label.clone();
            }
            self.publish_availability();
            if autoplay {
                self.resume();
            }
            return true;
        }

        match self.0.backend.track_path(id).and_then(|path| {
            let player = self.open_player(&path, id)?;
            Ok((player, path))
        }) {
            Ok((player, path)) => {
                let generation = {
                    let mut state = self.0.state.borrow_mut();
                    player.volume(state.preferences.volume);
                    if source == Source::Audition && !state.auditioning {
                        state.suspended = state.player.take().map(|player| {
                            player.pause();
                            SuspendedTrack {
                                player,
                                track: state.track.clone(),
                                recorded: state.recorded,
                                playing: state.playing,
                                active_loop: state.active_loop,
                                countdown: state.phrase.countdown.take(),
                            }
                        });
                    } else if source != Source::Audition {
                        state.suspended = None;
                    }
                    state.auditioning = source == Source::Audition;
                    state.player = Some(player);
                    state.track = track.clone();
                    state.loading_details = true;
                    state.playing = false;
                    state.recorded = false;
                    state.active_loop = None;
                    state.phrase = phrases::PhraseRuntime::default();
                    state.phrase_restore_playing = false;
                    state.scrub = None;
                    if source != Source::Audition
                        && (source == Source::Direct || state.collection_cursor.is_none())
                    {
                        state.playback_collection = Rc::clone(&state.collection);
                        state.playback_label = state.collection_label.clone();
                    }
                    if matches!(source, Source::Direct | Source::Collection) {
                        state.collection_cursor = Some(id.to_owned());
                    }
                    state.generation += 1;
                    state.generation
                };
                self.clear_track_art();
                self.feedback("", false);
                self.publish_track();
                self.publish_transport();
                self.publish_availability();
                self.0.wave_loader.load(generation, path);
                if !self.send(Work::Inspect {
                    id: id.into(),
                    generation,
                }) {
                    self.0.state.borrow_mut().loading_details = false;
                }
                self.reload_phrase_timeline();
                if autoplay {
                    self.resume();
                }
                true
            }
            Err(error) => {
                self.feedback(&error.to_string(), true);
                false
            }
        }
    }

    /// The track on the deck. An audition borrows the player, so the track it
    /// interrupted still counts and the audition does not.
    pub(super) fn loaded_track_id(&self) -> Option<String> {
        let state = self.0.state.try_borrow().ok()?;
        let track = if state.auditioning {
            &state.suspended.as_ref()?.track
        } else {
            &state.track
        };
        track["id"].as_str().map(str::to_owned)
    }

    pub(super) fn set_preferred_track(&self, id: Option<String>) {
        self.0.state.borrow_mut().preferred_track = id;
    }

    pub(super) fn toggle(&self) {
        if self.0.state.borrow().playing {
            {
                let mut state = self.0.state.borrow_mut();
                if let Some(player) = &state.player {
                    player.pause();
                }
                state.playing = false;
            }
            self.publish_transport();
            self.sync_now_playing();
        } else if self.0.state.borrow().player.is_none() {
            let preferred = {
                let state = self.0.state.borrow();
                state.preferred_track.as_ref().and_then(|id| {
                    state
                        .collection
                        .iter()
                        .find(|track| &track.id == id && !track.missing)
                        .cloned()
                })
            };
            if let Some(track) = preferred {
                self.start_track(&track.stub(), true, Source::Direct);
            } else {
                self.step(1);
            }
        } else {
            self.resume();
        }
    }

    fn audition(&self, id: &str, preserve: bool) {
        let (same_audition, was_playing, start) = {
            let state = self.0.state.borrow();
            let same = state.auditioning && state.track_id() == id;
            let start = if preserve && state.auditioning {
                self.position()
            } else {
                0.0
            };
            (same, state.playing, start)
        };
        if same_audition {
            if was_playing {
                self.toggle();
            } else {
                self.resume();
            }
            return;
        }
        if self.start_track(&json!({"id": id}), false, Source::Audition) {
            self.seek(start as f32);
            self.resume();
        }
    }

    fn stop_audition(&self) {
        let (generation, id, resume_original) = {
            let mut state = self.0.state.borrow_mut();
            if !state.auditioning {
                return;
            }
            state.player.take();
            state.track = Value::Null;
            state.playing = false;
            state.auditioning = false;
            state.recorded = false;
            state.active_loop = None;
            let mut resume_original = false;
            state.phrase = phrases::PhraseRuntime::default();
            state.scrub = None;
            state.loading_details = false;
            state.generation += 1;
            if let Some(saved) = state.suspended.take() {
                state.player = Some(saved.player);
                state.track = saved.track;
                state.recorded = saved.recorded;
                state.active_loop = saved.active_loop;
                state.phrase.countdown = saved.countdown;
                resume_original = state.phrase_restore_playing && saved.playing;
            }
            state.phrase_restore_playing = false;
            (
                state.generation,
                state.track_id().to_owned(),
                resume_original,
            )
        };
        self.clear_track_art();
        self.feedback("", false);
        self.publish_track();
        self.publish_transport();
        self.publish_availability();
        self.0.wave_loader.cancel();
        if !id.is_empty() {
            if let Ok(path) = self.0.backend.track_path(&id) {
                self.0.wave_loader.load(generation, path);
            }
            self.0.state.borrow_mut().loading_details = self.send(Work::Inspect { id, generation });
            self.reload_phrase_timeline();
        }
        if resume_original {
            self.resume();
        } else {
            self.sync_now_playing();
        }
    }

    fn resume(&self) {
        if self.0.away.get() {
            return;
        }
        let record = {
            let mut state = self.0.state.borrow_mut();
            if state.playing {
                return;
            }
            let Some(player) = &state.player else { return };
            if let Err(error) = player.play() {
                self.feedback(&error.to_string(), true);
                return;
            }
            state.playing = true;
            // On Windows the output may still fail, so `record_heard` does it.
            if cfg!(windows) || state.recorded || state.auditioning {
                None
            } else {
                state.recorded = true;
                Some(state.track_id().to_owned())
            }
        };
        self.feedback("", false);
        if let Some(id) = record {
            self.send(Work::Record { id });
        }
        self.publish_transport();
        self.sync_now_playing();
    }

    /// Puts the track into the history once its first sound was played.
    #[cfg(windows)]
    fn record_heard(&self) {
        let id = {
            let mut state = self.0.state.borrow_mut();
            let due = state.playing && !state.recorded && !state.auditioning;
            if !due || !state.player.as_ref().is_some_and(NativePlayer::heard) {
                return;
            }
            state.recorded = true;
            state.track_id().to_owned()
        };
        self.send(Work::Record { id });
    }

    pub(super) fn set_collection_label(&self, label: &str) {
        self.0.state.borrow_mut().collection_label = label.to_owned();
    }

    pub(super) fn set_collection<T>(&self, tracks: impl IntoIterator<Item = T>)
    where
        T: Borrow<Value>,
    {
        self.0.state.borrow_mut().collection = tracks
            .into_iter()
            .filter_map(|track| TrackSummary::parse(track.borrow()))
            .collect();
        self.publish_availability();
    }

    pub(super) fn enqueue<T>(&self, tracks: impl IntoIterator<Item = T>, next: bool)
    where
        T: Borrow<Value>,
    {
        {
            let mut state = self.0.state.borrow_mut();
            let tracks: Vec<_> = tracks
                .into_iter()
                .filter_map(|track| TrackSummary::parse(track.borrow()))
                .filter(|track| !track.missing)
                .collect();
            let incoming: HashSet<_> = tracks.iter().map(|track| &track.id).collect();
            state.queue.retain(|track| !incoming.contains(&track.id));
            if next {
                for track in tracks.into_iter().rev() {
                    state.queue.push_front(track);
                }
            } else {
                state.queue.extend(tracks);
            }
        }
        self.publish_queue();
    }

    /// Reads the loaded track's audio data again if it is among the `analyzed` tracks.
    pub(super) fn reload_waveform(&self, analyzed: &[String]) {
        let mut state = self.0.state.borrow_mut();
        if !analyzed.iter().any(|id| id == state.track_id()) {
            return;
        }
        let (id, generation) = (state.track_id().to_owned(), state.generation);
        state.loading_details = true;
        drop(state);
        if !self.send(Work::Inspect { id, generation }) {
            self.0.state.borrow_mut().loading_details = false;
        }
    }

    pub(super) fn refresh(&self, track: &Value) {
        {
            let state = self.0.state.borrow();
            if state.track_id() != track["id"].as_str().unwrap_or_default()
                || state.track_id().is_empty()
            {
                return;
            }
            if track["missing"] == true
                || (state.track.get("path").is_some() && state.track["path"] != track["path"])
            {
                drop(state);
                self.unload();
                return;
            }
        }
        let reanalyzed = {
            let state = self.0.state.borrow();
            state.track["path"] == track["path"]
                && state.track["waveformVersion"] != track["waveformVersion"]
        };
        let (inspect, grid_changed) = {
            let mut state = self.0.state.borrow_mut();
            let grid_changed =
                state.track["grid"] != track["grid"] || state.track["bpm"] != track["bpm"];
            let same_audio = state.track["path"] == track["path"];
            let old_peaks = same_audio
                .then(|| state.track["peaks"].clone())
                .unwrap_or_default();
            state.track = track.clone();
            let inspect = if state.track["peaks"].is_null() && state.track["hasPeaks"] == true {
                state.track["peaks"] = old_peaks;
                if state.track["peaks"].is_null() && !state.loading_details {
                    state.loading_details = true;
                    Some((state.track_id().to_owned(), state.generation))
                } else {
                    None
                }
            } else {
                None
            };
            (inspect, grid_changed)
        };
        if let Some((id, generation)) = inspect
            && !self.send(Work::Inspect { id, generation })
        {
            self.0.state.borrow_mut().loading_details = false;
        }
        if reanalyzed {
            self.reload_waveform(&[track["id"].as_str().unwrap_or_default().to_owned()]);
        }
        if grid_changed {
            self.clear_phrase_timeline();
            self.reload_phrase_timeline();
        }
        self.publish_track();
        self.publish_transport();
    }

    pub(super) fn step(&self, direction: i32) {
        // Or it would empty the queue.
        if self.0.away.get() {
            return;
        }
        if direction > 0 {
            loop {
                let next = self.0.state.borrow_mut().queue.pop_front();
                let Some(next) = next else { break };
                self.publish_queue();
                if self.start_track(&next.stub(), true, Source::Queue) {
                    return;
                }
            }
        }
        let adjacent = self.0.state.borrow().adjacent(direction);
        if let Some(adjacent) = adjacent {
            self.start_track(&adjacent.stub(), true, Source::Collection);
        }
    }

    fn play_queued(&self, index: usize) {
        if self.0.away.get() {
            return;
        }
        let track = self.0.state.borrow_mut().queue.remove(index);
        if let Some(track) = track {
            self.publish_queue();
            self.start_track(&track.stub(), true, Source::Queue);
        }
    }

    fn move_queued(&self, index: i32, direction: i32) {
        let dest = index.saturating_add(direction) as usize;
        {
            let mut state = self.0.state.borrow_mut();
            if (index as usize) < state.queue.len() && dest < state.queue.len() {
                state.queue.swap(index as usize, dest);
            }
        }
        self.publish_queue();
    }

    fn drop_on_queue(&self, source: &str, target: &str, after: bool) {
        let mut state = self.0.state.borrow_mut();
        if source == target || !state.queue.iter().any(|entry| entry.id == target) {
            return;
        }
        let Some(index) = state.queue.iter().position(|entry| entry.id == source) else {
            return;
        };
        let Some(entry) = state.queue.remove(index) else {
            return;
        };
        let Some(index) = state.queue.iter().position(|entry| entry.id == target) else {
            return;
        };
        state.queue.insert(index + usize::from(after), entry);
        drop(state);
        self.publish_queue();
    }

    fn set_volume(&self, volume: f32) {
        let mut state = self.0.state.borrow_mut();
        if !volume.is_finite() {
            return;
        }
        state.preferences.volume = volume.clamp(0.0, 1.0);
        if let Some(player) = &state.player {
            player.volume(state.preferences.volume);
        }
        if let Some(saved) = &state.suspended {
            saved.player.volume(state.preferences.volume);
        }
        self.0
            .metronome
            .borrow()
            .set_volume(state.preferences.volume);
        if let Some(ui) = self.0.ui.upgrade() {
            ui.global::<Deck>().set_volume(state.preferences.volume);
        }
        self.0.settings.save_soon(state.preferences);
        if let Some(ui) = self.0.ui.upgrade() {
            ui.global::<super::Transition>().invoke_volume(state.preferences.volume);
        }
    }

    pub(super) fn seek(&self, seconds: f32) {
        self.exit_loop();
        self.0.metronome.borrow_mut().reset();
        let sought = self
            .0
            .state
            .borrow()
            .player
            .as_ref()
            .map_or(Ok(()), |player| player.seek(f64::from(seconds)));
        if let Err(error) = sought {
            self.0.state.borrow_mut().playing = false;
            self.feedback(&error.to_string(), true);
        }
        self.publish_transport();
        self.sync_now_playing();
    }

    fn duration(&self) -> f64 {
        self.0
            .state
            .borrow()
            .player
            .as_ref()
            .map_or(0.0, |player| player.duration)
    }

    /// No place in the track is past this. Not the same as `duration` while that is a guess.
    fn limit(&self) -> f64 {
        self.0.state.borrow().limit()
    }

    fn position(&self) -> f64 {
        self.0
            .state
            .borrow()
            .player
            .as_ref()
            .map_or(0.0, NativePlayer::position)
    }

    /// For the native check: the player's clock, the device's count of the same moment, and
    /// the output latency.
    #[cfg(debug_assertions)]
    pub(super) fn clocks(&self) -> Option<(f64, f64, f64)> {
        self.0.state.borrow().player.as_ref().map(NativePlayer::clocks)
    }

    /// For the smoke test: the active loop, and whether the play is in the history.
    #[cfg(debug_assertions)]
    pub(super) fn loop_and_record(&self) -> (Option<(f64, f64)>, bool) {
        let state = self.0.state.borrow();
        (state.active_loop, state.recorded)
    }

    /// For the native check: whether the zoomed waveform fills its view, and whether it is
    /// drawn from the decoded file.
    #[cfg(debug_assertions)]
    pub(super) fn detail_state(&self) -> (bool, bool) {
        let state = self.0.state.borrow();
        let covered = state.player.as_ref().is_some_and(|player| {
            state.detail_view.zip(state.detail_rendered).is_some_and(|(view, rendered)| {
                rendered.covers(
                    DetailWindow::around(view, player.duration, state.detail_revision),
                    false,
                )
            })
        });
        (covered, state.wave.is_some())
    }

    fn send(&self, job: Work) -> bool {
        self.0
            .jobs
            .borrow()
            .as_ref()
            .is_some_and(|sender| sender.send(job).is_ok())
    }

    fn tick(&self) {
        while let Ok(update) = self.0.updates.try_recv() {
            self.apply_update(update);
        }
        #[cfg(windows)]
        self.record_heard();

        let (finish, phrase_event) = {
            let mut state = self.0.state.borrow_mut();
            if !state.playing || state.scrub.is_some() {
                return;
            }
            let Some(player) = &state.player else { return };
            player.refresh_latency();
            let finished = player.finished();
            // Loops and previews end when the player has handed over their last sample,
            // which is still to be heard.
            let position = if finished == Some(true) {
                player.duration
            } else {
                player.raw_position()
            };
            let active_loop = state.active_loop.is_some();
            let event = state.phrase.preview_event(finished, position, active_loop);
            let finish = if event.is_some() {
                None
            } else if let Some((start, end)) = state.active_loop {
                if finished == Some(false) {
                    state.playing = false;
                    state.active_loop = None;
                    Some(false)
                } else if position >= end || finished == Some(true) {
                    self.0.metronome.borrow_mut().reset();
                    let player = state.player.as_ref().expect("active player");
                    let restarted = player.seek(start).and_then(|()| {
                        // Reaching the end of the file stopped it.
                        if finished == Some(true) {
                            player.play()
                        } else {
                            Ok(())
                        }
                    });
                    if let Err(error) = restarted {
                        state.playing = false;
                        self.feedback(&error.to_string(), true);
                    }
                    None
                } else {
                    None
                }
            } else {
                if finished.is_some() {
                    state.playing = false;
                }
                finished
            };
            (finish, event)
        };
        if let Some(event) = phrase_event {
            self.finish_phrase_preview(event);
            return;
        }
        if !self.0.state.borrow().playing {
            self.publish_transport();
        } else if let Some(ui) = self.0.ui.upgrade() {
            self.schedule_clicks(&ui.global::<Deck>());
        }
        if finish.is_some() {
            self.sync_now_playing();
        }
        match finish {
            Some(true) if !self.0.state.borrow().auditioning => self.step(1),
            Some(true) => (),
            Some(false) => self.feedback(&self.failure(), true),
            None => (),
        }
    }

    /// Runs once for each frame while playing, right before it is drawn. Nothing else moves
    /// the playhead during steady playback.
    fn frame(&self) {
        let Some(ui) = self.0.ui.upgrade() else {
            return;
        };
        let state = self.0.state.borrow();
        if let Some(player) = &state.player
            && state.playing
            && state.scrub.is_none()
        {
            self.publish_position(
                &ui.global::<Deck>(),
                &state,
                player.draw_position(),
            );
        }
    }

    fn apply_update(&self, update: Update) {
        match update {
            Update::Detail { window, render } => {
                let mut state = self.0.state.borrow_mut();
                let pending = state.detail_pending == Some(window);
                if pending {
                    state.detail_pending = None;
                }
                let Some(player) = &state.player else { return };
                let Some(view) = state.detail_view else { return };
                let desired = DetailWindow::around(view, player.duration, state.detail_revision);
                let complete = window.covers(desired, false);
                let previous_coverage = state
                    .detail_rendered
                    .map_or(0, |previous| previous.coverage(desired));
                // A drag can move ahead of the renderer. Use an intermediate
                // image if it shows more of the current view while the next
                // request is being rendered.
                if !(pending && complete || window.coverage(desired) > previous_coverage) {
                    if pending {
                        drop(state);
                        self.refresh_detail_image();
                    }
                    return;
                }
                state.detail_rendered = Some(window);
                drop(state);
                if let Some(ui) = self.0.ui.upgrade() {
                    let deck = ui.global::<Deck>();
                    deck.set_detail_image_column(window.start as i32);
                    deck.set_detail_image_rate(window.view.rate);
                    deck.set_detail_image(Image::from_rgba8(render.pixels));
                    deck.set_detail_grid_labels(ModelRc::new(VecModel::from(render.grid_labels)));
                    deck.set_detail_ruler_ticks(ModelRc::new(VecModel::from(render.ruler_ticks)));
                }
                if pending && !complete {
                    self.refresh_detail_image();
                }
            }
            Update::Wave { generation, wave } => {
                let mut state = self.0.state.borrow_mut();
                if state.generation != generation {
                    return;
                }
                state.wave = Some(Arc::new(wave));
                state.detail_revision = state.detail_revision.wrapping_add(1);
                state.detail_pending = None;
                drop(state);
                self.refresh_detail_image();
            }
            Update::Phrases { request, map } => {
                if self.0.phrase_request.load(Ordering::Relaxed) == request {
                    self.publish_phrase_timeline(map.as_ref());
                }
            }
            Update::Recorded(id) => {
                if let Some(callback) = self.0.track_recorded.borrow().as_ref() {
                    callback(&id);
                }
            }
            Update::Track {
                generation,
                details,
                cover,
                waveform,
            } => {
                let mut state = self.0.state.borrow_mut();
                if state.generation != generation {
                    return;
                }
                state.loading_details = false;
                // Keep a newer catalog snapshot's metadata. A queued track starts
                // with a summary and needs full metadata from this lookup.
                if let Ok(details) = details {
                    if state.track.get("path").is_none() {
                        state.track = details;
                    } else if state.track["path"] == details["path"] {
                        state.track["peaks"] = details["peaks"].clone();
                        state.track["waveformVersion"] = details["waveformVersion"].clone();
                    }
                }
                // A failed read says nothing about what is already drawn.
                if let Ok(waveform) = waveform {
                    state.waveform_changed = state.waveform != waveform;
                    state.waveform = waveform;
                }
                drop(state);
                if let Some(ui) = self.0.ui.upgrade() {
                    let deck = ui.global::<Deck>();
                    if let Some(cover) = cover
                        && let Ok(image) = Image::load_from_data(&cover, None)
                    {
                        deck.set_cover(image);
                    }
                }
                self.publish_track();
                self.publish_transport();
            }
            Update::Saved {
                generation,
                field,
                result,
                message,
            } => {
                let current = self.0.state.borrow().generation == generation;
                match result {
                    Ok(track) => {
                        if current {
                            self.0.state.borrow_mut().track[field] = track[field].clone();
                            if field == "grid" {
                                self.clear_phrase_timeline();
                                self.reload_phrase_timeline();
                            }
                            self.feedback(message, false);
                            self.publish_track();
                            self.publish_transport();
                        }
                        (self.0.refresh_catalog)();
                    }
                    Err(error) => {
                        if current {
                            self.feedback(&error.to_string(), true);
                            let mut state = self.0.state.borrow_mut();
                            state.loading_details = self.send(Work::Inspect {
                                id: state.track_id().to_owned(),
                                generation,
                            });
                        }
                        (self.0.refresh_catalog)();
                    }
                }
                if current && let Some(ui) = self.0.ui.upgrade() {
                    ui.global::<Deck>().set_saving_cues(false);
                }
            }
        }
    }

    pub(super) fn rating_started(&self, ids: &[String], stars: i32) {
        let mut edits = self.0.rating_edits.borrow_mut();
        for id in ids {
            *edits.entry(id.clone()).or_default() += 1;
        }
        drop(edits);
        if let Some(ui) = self.0.ui.upgrade() {
            let deck = ui.global::<Deck>();
            if ids.iter().any(|id| deck.get_track_id() == id.as_str()) {
                deck.set_rating(stars);
            }
        }
    }

    /// `saved` is the new rating, or nothing when it could not be written.
    pub(super) fn rating_finished(&self, ids: &[String], saved: Option<Value>) {
        let mut edits = self.0.rating_edits.borrow_mut();
        for id in ids {
            if let Some(count) = edits.get_mut(id) {
                *count -= 1;
                if *count == 0 {
                    edits.remove(id);
                }
            }
        }
        drop(edits);
        match saved {
            // The library is read again only after this, and something else can show the track first.
            Some(rating) => {
                let mut state = self.0.state.borrow_mut();
                if ids.iter().any(|id| id == state.track_id()) {
                    state.track["rating"] = rating;
                }
            }
            None => self.publish_track(),
        }
    }

    fn publish_track(&self) {
        let Some(ui) = self.0.ui.upgrade() else {
            return;
        };
        let deck = ui.global::<Deck>();
        let mut state = self.0.state.borrow_mut();
        if let Some(track) = TrackSummary::parse(&state.track) {
            // What is shown is newer than the library until the last edit is through.
            let edited = deck.get_track_id() == track.id
                && self.0.rating_edits.borrow().contains_key(&track.id);
            if !edited {
                let rating = state.track["rating"].as_f64().unwrap_or_default();
                deck.set_rating(rating.round() as i32);
            }
            deck.set_track_id(track.id.into());
            deck.set_title(track.title.into());
            deck.set_artist(if track.artist.is_empty() {
                "Unknown artist".into()
            } else {
                track.artist.into()
            });
            let bpm_label = state.track["bpm"]
                .as_f64()
                .filter(|&bpm| bpm > 0.0)
                .map(|bpm| {
                    let rounded = (bpm * 10.0).round() / 10.0;
                    if (rounded - rounded.round()).abs() < 0.05 {
                        format!("{} BPM", rounded.round() as i64)
                    } else {
                        format!("{rounded:.1} BPM")
                    }
                })
                .unwrap_or_default();
            deck.set_bpm_label(bpm_label.into());
            deck.set_key_label(
                tint::key_code(state.track["key"].as_str().unwrap_or_default()).into(),
            );
            deck.set_tempo(
                state.track["bpm"]
                    .as_f64()
                    .filter(|&bpm| bpm > 0.0)
                    .map(|bpm| format!("{bpm:.1}"))
                    .unwrap_or_default()
                    .into(),
            );
            deck.set_key_name(
                tint::key_name(state.track["key"].as_str().unwrap_or_default()).into(),
            );
        } else {
            deck.set_track_id("".into());
            deck.set_rating(0);
            deck.set_title("".into());
            deck.set_artist("".into());
            deck.set_bpm_label("".into());
            deck.set_key_label("".into());
            deck.set_tempo("".into());
            deck.set_key_name("".into());
        }
        let tint = tint::Tint::for_key(state.track["key"].as_str().unwrap_or_default());
        tint.publish(&ui.global::<Theme>());
        let recolored = state.tint != tint && state.preferences.palette == MATCH_KEY;
        state.tint = tint;
        let duration = state.player.as_ref().map_or(0.0, |player| player.duration);
        deck.set_ready_for_cues(
            duration > 0.0 && !state.auditioning && state.track.get("path").is_some(),
        );
        deck.set_auditioning(state.auditioning);
        let segments = cues::publish(&deck, &state.track, duration);
        let peaks = waveform_peaks(&state.track["peaks"]);
        let needs_analysis = peaks.is_empty() || state.track["waveformVersion"].as_i64() != Some(1);
        deck.set_needs_analysis(needs_analysis);
        let peaks_changed = state.peaks.as_ref() != peaks.as_slice();
        if peaks_changed {
            deck.set_peaks(ModelRc::from(peaks.as_slice()));
            state.peaks = peaks.into();
        }
        deck.set_length(clock(duration).into());
        let segments_changed = state.segments.as_ref() != segments.as_slice();
        if segments_changed {
            self.0.metronome.borrow_mut().reset();
            state.segments = segments.into();
        }
        let waveform_changed = std::mem::take(&mut state.waveform_changed);
        let render_changed = peaks_changed || segments_changed || waveform_changed || recolored;
        if render_changed {
            state.detail_revision = state.detail_revision.wrapping_add(1);
            state.detail_pending = None;
        }
        drop(state);
        if render_changed {
            self.refresh_overview_images();
            self.refresh_detail_image();
        }
        self.sync_now_playing();
    }

    pub(super) fn refresh_overview_images(&self) {
        let Some(ui) = self.0.ui.upgrade() else {
            return;
        };
        let state = self.0.state.borrow();
        let detail_bins = state
            .waveform
            .as_ref()
            .map_or(&[][..], |waveform| waveform.bins.as_ref());
        let palette = waveform_render::palette(state.preferences.palette, &state.tint);
        let look = state.preferences.look();
        let pair = |width, height| {
            waveform_render::render_overview_pair(
                &state.peaks,
                detail_bins,
                palette,
                look,
                width,
                height,
            )
        };
        let deck = ui.global::<Deck>();
        let (played, unplayed) = pair(2400, 148);
        deck.set_overview_played(played);
        deck.set_overview_unplayed(unplayed);
        let (played, unplayed) = pair(640, 52);
        deck.set_row_played(played);
        deck.set_row_unplayed(unplayed);
        if deck.get_look_open() {
            deck.set_palettes(ModelRc::new(VecModel::from(waveform_render::choices(
                &state.tint,
            ))));
            deck.set_style_previews(ModelRc::new(VecModel::from(waveform_render::previews(
                detail_bins,
                palette,
                look.upright,
            ))));
        }
    }

    pub(super) fn refresh_detail_image(&self) {
        let Some(ui) = self.0.ui.upgrade() else {
            return;
        };
        let deck = ui.global::<Deck>();
        if !deck.get_preparation_open() {
            return;
        }
        let mut state = self.0.state.borrow_mut();
        let Some(player) = &state.player else { return };
        let duration = player.duration;
        if !state.playing {
            self.publish_precision_status(&deck, &state, player.position());
        }
        let Some(view) = state.detail_view else { return };
        let window = DetailWindow::around(view, duration, state.detail_revision);
        if state
            .detail_rendered
            .is_some_and(|painted| painted.covers(window, true))
            || state
                .detail_pending
                .is_some_and(|pending| pending.covers(window, false))
        {
            return;
        }
        let (detail_bins, detail_res) = state.waveform.as_ref().map_or_else(
            || (Arc::default(), 0.0),
            |waveform| (Arc::clone(&waveform.bins), waveform.resolution),
        );
        let request = DetailRequest {
            window,
            peaks: Arc::clone(&state.peaks),
            bins: detail_bins,
            bins_per_second: detail_res,
            wave: state.wave.clone(),
            duration,
            segments: Arc::clone(&state.segments),
            palette: waveform_render::palette(state.preferences.palette, &state.tint),
            look: state.preferences.look(),
            smooth: state.preferences.wave_smooth,
        };
        state.detail_pending = self.0.detail_renderer.submit(request).then_some(window);
    }

    fn clear_track_art(&self) {
        self.clear_phrase_timeline();
        self.0.metronome.borrow_mut().reset();
        {
            let mut state = self.0.state.borrow_mut();
            state.waveform = None;
            state.wave = None;
            state.peaks = Arc::default();
            state.segments = Arc::default();
            state.detail_revision = state.detail_revision.wrapping_add(1);
            state.detail_pending = None;
            state.detail_rendered = None;
        }
        if let Some(ui) = self.0.ui.upgrade() {
            let deck = ui.global::<Deck>();
            deck.set_grid_click(false);
            deck.set_cover(Image::default());
            deck.set_overview_played(Image::default());
            deck.set_overview_unplayed(Image::default());
            deck.set_row_played(Image::default());
            deck.set_row_unplayed(Image::default());
            deck.set_detail_image(Image::default());
            deck.set_peaks(ModelRc::default());
            deck.set_detail_grid_labels(ModelRc::default());
            deck.set_detail_ruler_ticks(ModelRc::default());
            deck.set_detail_bins(ModelRc::default());
            deck.set_overview_bins(ModelRc::default());
            deck.set_detail_resolution(0.0);
            deck.set_nearby_cue("".into());
            deck.set_saving_cues(false);
        }
    }

    /// Why the track stopped before its end.
    fn failure(&self) -> String {
        #[cfg(windows)]
        if let Some(reason) = self.0.state.borrow().player.as_ref().and_then(NativePlayer::lost_output) {
            return reason;
        }
        "The audio file could not be decoded.".into()
    }

    fn publish_transport(&self) {
        let Some(ui) = self.0.ui.upgrade() else {
            return;
        };
        let deck = ui.global::<Deck>();
        let state = self.0.state.borrow();
        let (position, duration) = state
            .player
            .as_ref()
            .map_or((0.0, 0.0), |player| (player.draw_position(), player.duration));
        deck.set_duration(duration as f32);
        deck.set_playing(state.playing);
        deck.set_looping(state.active_loop.is_some());
        self.publish_position(&deck, &state, position);
        drop(state);
        self.schedule_clicks(&deck);
        self.sync_timer();
    }

    fn schedule_clicks(&self, deck: &Deck<'_>) {
        let state = self.0.state.borrow();
        let available = {
            let mut metronome = self.0.metronome.borrow_mut();
            if deck.get_grid_click()
                && deck.get_preparation_open()
                && state.playing
                && state.scrub.is_none()
                && !state.auditioning
                && state.preferences.volume > 0.0
                && !state.segments.is_empty()
                && let Some(player) = &state.player
            {
                let (start, end) = state.active_loop.unwrap_or((0.0, player.duration));
                // Clicks pass through the same output latency as the track, so they follow
                // the player's own clock. No beat before the starting point is heard.
                metronome.schedule(
                    &state.segments,
                    &state.track,
                    player.raw_position(),
                    (start.max(player.origin() - 0.001), end),
                    state.preferences.volume,
                )
            } else {
                metronome.reset();
                true
            }
        };
        drop(state);
        if !available {
            deck.set_grid_click(false);
            self.feedback("Could not start the beatgrid click.", true);
        }
    }

    /// Everything on screen that follows the playhead. Texts change only with their value.
    fn publish_position(&self, deck: &Deck<'_>, state: &State, position: f64) {
        let second = position.max(0.0) as u64;
        if self.0.elapsed_second.replace(second) != second {
            deck.set_elapsed(clock(position).into());
        }
        if deck.get_preparation_open() && !state.auditioning {
            self.publish_precision_status(deck, state, position);
        }
        deck.set_position(position as f32);
        let phrase_status = state
            .phrase
            .readout(position, state.playing, state.active_loop);
        if deck.get_phrase_status() != phrase_status {
            deck.set_phrase_status(phrase_status.into());
        }
        // Nearby cue/loop status readout within 0.4s (legacy parity: app.js:3285-3290).
        let nearby = state.track["cues"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|cue| {
                let t = cue["time"].as_f64()?;
                let end = cue["end"].as_f64();
                let inside_loop = cue["type"] == "loop"
                    && end.is_some_and(|e| position >= t - 0.1 && position <= e);
                let dist = (position - t).abs();
                (inside_loop || dist <= 0.4).then_some((if inside_loop { 0.0 } else { dist }, cue))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, cue)| {
                let name = cue["name"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        cue["slot"]
                            .as_u64()
                            .map_or_else(|| "Memory cue".into(), |s| format!("Cue {}", s + 1))
                    });
                if cue["type"] == "loop" {
                    format!("Loop · {name}")
                } else {
                    name
                }
            })
            .unwrap_or_default();
        if deck.get_nearby_cue() != nearby {
            deck.set_nearby_cue(nearby.into());
        }
    }

    fn publish_precision_status(
        &self,
        deck: &Deck<'_>,
        state: &State,
        position: f64,
    ) {
        let millis = (position.max(0.0) * 1000.0).round() as u64;
        if self.0.precise_millis.replace(millis) != millis {
            deck.set_precise_elapsed(
                format!(
                    "{}:{:02}.{:03}",
                    millis / 60_000,
                    millis / 1000 % 60,
                    millis % 1000
                )
                .into(),
            );
        }
        if let Some(tempo) = cues::active_tempo(&state.track, position) {
            let beat = tempo
                .index
                .and_then(|index| state.track["grid"][index]["beat"].as_i64())
                .unwrap_or(1);
            deck.set_beat_period((60.0 / tempo.bpm) as f32);
            deck.set_beat_anchor(tempo.anchor as f32);
            deck.set_beat_number(beat as i32);
            deck.set_snapped_position(tempo.snap_time(position, state.limit()) as f32);
        } else {
            deck.set_beat_period(0.0);
            deck.set_snapped_position(position as f32);
        }
    }

    fn publish_availability(&self) {
        let Some(ui) = self.0.ui.upgrade() else {
            return;
        };
        let deck = ui.global::<Deck>();
        let state = self.0.state.borrow();
        deck.set_queue_source(state.playback_label.as_str().into());
        deck.set_has_previous(state.adjacent(-1).is_some());
        deck.set_has_next(!state.queue.is_empty() || state.adjacent(1).is_some());
    }

    fn publish_queue(&self) {
        if let Some(ui) = self.0.ui.upgrade() {
            let queue = self
                .0
                .state
                .borrow()
                .queue
                .iter()
                .map(|track| QueueTrack {
                    id: track.id.as_str().into(),
                    title: track.title.clone().into(),
                    artist: track.artist.clone().into(),
                })
                .collect::<Vec<_>>();
            let deck = ui.global::<Deck>();
            deck.set_queue(refill(deck.get_queue(), queue));
        }
        self.publish_availability();
    }

    fn feedback(&self, message: &str, error: bool) {
        if let Some(ui) = self.0.ui.upgrade() {
            let deck = ui.global::<Deck>();
            deck.set_error(error);
            deck.set_message(message.into());
        }
    }
}

fn queue_drag(data: &DataTransfer) -> Option<Rc<QueueDrag>> {
    data.user_data()?.downcast().ok()
}

struct WeakPlayback(std::rc::Weak<Inner>);

impl WeakPlayback {
    fn with(&self, action: impl FnOnce(&Playback)) {
        if let Some(inner) = self.0.upgrade() {
            action(&Playback(inner));
        }
    }
}

fn waveform_peaks(value: &Value) -> Vec<f32> {
    let Some(peaks) = value.as_array() else {
        return Vec::new();
    };
    peaks
        .iter()
        .map(|peak| peak.as_f64().unwrap_or_default().clamp(0.0, 1.0) as f32)
        .collect()
}

fn clock(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}
