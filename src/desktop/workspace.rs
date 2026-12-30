use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use openlib::{Backend, matches_words, same_key, wheel_code};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};

use super::{
    Deck, EditorField, MainWindow, MarkerRow, NavigationRow, TableLayout, TagOption, TrackRow, Workflows,
    Workspace, actions::{Energy, Form, MenuTarget, Vibes, analysis_fields as fields_for, OwnVibe, own_vibes, vibe_words}, filter_row::{self, FilterRow}, jobs::Jobs, mixes, playback::Playback, scale_words::ScaleWords, sets::Sets, tags as tagging, workflows,
};

const METADATA: &[(&str, &str, &str)] = &[
    ("title", "Title", "Track title"),
    ("artist", "Artist", "Artist name"),
    ("album", "Album", "Album or release"),
    ("genre", "Genre", "e.g. House"),
    ("bpm", "BPM", "e.g. 124"),
    ("key", "Musical key", "e.g. 8A"),
    ("rating", "Rating", "Whole stars from 1 to 5"),
    ("tags", "Tags", "Separate tags with commas"),
    ("comment", "Comment", "Production or set notes"),
];

const WAIT_TO_RETRY: &str = "Wait for the analysis that is running, or stop it. Then try again.";

#[derive(Default)]
pub(super) struct Catalog {
    pub tracks: Vec<Value>,
    pub playlists: Vec<Value>,
    index: HashMap<String, usize>,
    search: RefCell<HashMap<String, String>>,
    pub history: Vec<Value>,
    pub tag_names: Vec<String>,
    pub can_undo: bool,
    /// The vibes the user made, by name.
    pub vibes: Vec<OwnVibe>,
    /// Some track is analyzed for its vibe.
    pub heard: bool,
    /// What the filter row offers: every genre and every key, once.
    pub genres: Vec<String>,
    pub keys: Vec<String>,
    pub filter_row: FilterRow,
    pub words: ScaleWords,
}

impl Catalog {
    /// Tells one state of everything suggestions go by from another. Waveforms, cues and the
    /// like are not part of it.
    pub fn mixing_facts(&self) -> u64 {
        const FIELDS: [&str; 17] = [
            "id", "title", "artist", "genre", "tags", "bpm", "key", "energyLevel", "energySource",
            "rating", "duration", "addedAt", "archived", "incoming", "missing", "vibes",
            "vibePositions",
        ];
        let mut hasher = DefaultHasher::new();
        for track in &self.tracks {
            for field in FIELDS {
                track[field].hash(&mut hasher);
            }
        }
        // Their names too, which no track has.
        self.vibes.hash(&mut hasher);
        hasher.finish()
    }

    /// The same for a playlist to choose from. The ids of a smart one are those it has now.
    pub fn playlist_facts(&self, id: &str) -> u64 {
        let mut hasher = DefaultHasher::new();
        let playlist = self.playlist(id);
        playlist.is_some().hash(&mut hasher);
        if let Some(playlist) = playlist {
            playlist["name"].hash(&mut hasher);
            playlist["trackIds"].hash(&mut hasher);
        }
        hasher.finish()
    }

    fn new(snapshot: &Value) -> Self {
        let tracks = array(&snapshot["tracks"]).to_vec();
        let index = tracks
            .iter()
            .enumerate()
            .map(|(i, track)| (string(track, "id").into(), i))
            .collect();
        Self {
            genres: filter_row::genres_of(&tracks),
            keys: filter_row::keys_of(&tracks),
            filter_row: FilterRow::read(&snapshot["filterRow"]),
            words: ScaleWords::read(&snapshot["scaleWords"]),
            tracks,
            playlists: array(&snapshot["playlists"]).to_vec(),
            index,
            search: RefCell::default(),
            history: array(&snapshot["playHistory"]).to_vec(),
            tag_names: array(&snapshot["tagNames"])
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            can_undo: snapshot["canUndo"] == true,
            vibes: own_vibes(&snapshot["customVibes"]),
            heard: snapshot["heard"] == true,
        }
    }

    pub fn track(&self, id: &str) -> Option<&Value> {
        self.index.get(id).map(|&i| &self.tracks[i])
    }

    pub fn playlist(&self, id: &str) -> Option<&Value> {
        self.playlists.iter().find(|playlist| playlist["id"] == id)
    }
}

#[derive(Default, Clone)]
pub(super) struct Filters {
    pub bpm_min: Option<f64>,
    pub bpm_max: Option<f64>,
    pub key: String,
    pub genre: String,
    pub tag: String,
    pub rating: Option<i64>,
    pub rating_max: Option<i64>,
    pub energy_min: Option<u8>,
    pub energy_max: Option<u8>,
    pub prep: String,
    pub missing: String,
    /// What the track must sound like, all of it. Ids as in its `vibes`.
    pub vibes: Vec<String>,
    /// "Mixes with X", pinned to the reference it was switched on for.
    pub mix: Option<mixes::Pin>,
}

impl Filters {
    pub fn active(&self) -> bool {
        self.count() > 0
    }

    /// Something is on besides "Mixes with", which has a button of its own.
    pub fn own(&self) -> bool {
        self.count() > i32::from(self.mix.is_some())
    }

    pub fn count(&self) -> i32 {
        i32::from(self.bpm_min.is_some())
            + i32::from(self.bpm_max.is_some())
            + i32::from(!self.key.is_empty())
            + i32::from(!self.genre.is_empty())
            + i32::from(!self.tag.is_empty())
            + i32::from(self.rating.is_some())
            + i32::from(self.rating_max.is_some())
            + i32::from(self.energy_min.is_some())
            + i32::from(self.energy_max.is_some())
            + i32::from(!self.prep.is_empty())
            + i32::from(!self.missing.is_empty())
            + i32::from(!self.vibes.is_empty())
            + i32::from(self.mix.is_some())
    }

    pub fn includes(&self, track: &Value) -> bool {
        let bpm = track["bpm"].as_f64();
        let energy = track["energyLevel"].as_u64();
        self.mix.as_ref().is_none_or(|mix| mix.includes(track))
            && self
                .bpm_min
                .is_none_or(|min| bpm.is_some_and(|bpm| bpm >= min))
            && self
                .bpm_max
                .is_none_or(|max| bpm.is_some_and(|bpm| bpm <= max))
            && self
                .energy_min
                .is_none_or(|min| energy.is_some_and(|level| level >= min.into()))
            && self
                .energy_max
                .is_none_or(|max| energy.is_some_and(|level| level <= max.into()))
            && self.rating.is_none_or(|min| {
                track["rating"]
                    .as_f64()
                    .is_some_and(|rating| rating >= min as f64)
            })
            && self.rating_max.is_none_or(|max| {
                // An unrated track has no stars rather than few.
                track["rating"]
                    .as_f64()
                    .is_some_and(|rating| rating > 0.0 && rating <= max as f64)
            })
            && (self.key.is_empty()
                || fold(string(track, "key")) == fold(&self.key)
                || same_key(string(track, "key"), &self.key))
            && (self.genre.is_empty() || fold(string(track, "genre")) == fold(&self.genre))
            && self
                .tag
                .split(',')
                .map(str::trim)
                .filter(|tag| !tag.is_empty())
                .all(|wanted| {
                    array(&track["tags"])
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|tag| fold(tag) == fold(wanted))
                })
            && self
                .vibes
                .iter()
                .all(|wanted| array(&track["vibes"]).iter().any(|vibe| vibe == wanted))
            && (self.missing.is_empty() || {
                let field = &track[&self.missing];
                field.is_null()
                    || field.as_str().is_some_and(|value| value.trim().is_empty())
                    || field.as_array().is_some_and(Vec::is_empty)
            })
            && match self.prep.as_str() {
                "Needs analysis" => track["hasPeaks"] != true,
                "Has cues" => !array(&track["cues"]).is_empty(),
                "No cues" => array(&track["cues"]).is_empty(),
                _ => true,
            }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Draft {
    values: HashMap<String, String>,
    expected: Map<String, Value>,
}

#[derive(Clone, Default)]
struct ViewState {
    query: String,
    sort: String,
    descending: bool,
    filters: Filters,
    cursor: Option<String>,
}

#[derive(Clone)]
pub(super) struct AnalysisFailure {
    pub id: String,
    pub label: String,
    pub reanalyze: Vec<String>,
    pub missing_key: bool,
    pub phrases: bool,
    pub energy: bool,
    pub vibe: bool,
}

pub(super) struct State {
    pub catalog: Catalog,
    /// Counts catalog snapshots, so derived lists know when to recompute.
    pub revision: u64,
    pub view: String,
    nav_back: Vec<String>,
    nav_forward: Vec<String>,
    pub menu_target: MenuTarget,
    /// The rows of the menu's File submenu.
    pub menu_files: Vec<super::MenuOption>,
    collection_views: HashMap<String, ViewState>,
    pub visible: Vec<String>,
    pub selected: HashSet<String>,
    pub cursor: Option<String>,
    anchor: Option<String>,
    collapsed: HashSet<String>,
    pub query: String,
    pub sort: String,
    pub descending: bool,
    pub filters: Filters,
    pub last_import: HashSet<String>,
    pub session: Option<Vec<String>>,
    drafts: HashMap<String, Draft>,
    save_at: Option<Instant>,
    saving: HashSet<String>,
    inspection: Option<String>,
    inspector_tag_query: String,
    tag_edits: tagging::Edits,
    pub form: Option<Form>,
    pub ready: bool,
    refresh_pending: bool,
    /// Read again after the refresh on its way, which may have looked too early.
    refresh_after: bool,
    last_refresh: Instant,
    watch_revision: Option<u64>,
    last_watch_poll: Instant,
    watch_polling: bool,
    notice_error_current: bool,
    analysis_attempted: HashSet<String>,
    analysis_candidates: VecDeque<(String, String)>,
    phrase_candidates: VecDeque<(String, String)>,
    analysis_running: bool,
    pub analysis_paused: bool,
    pub analysis_failures: Vec<AnalysisFailure>,
    pub manual_analysis: Option<Arc<AnalysisProgress>>,
    pub spectrogram_gen: u64,
}

impl State {
    fn new(drafts: HashMap<String, Draft>) -> Self {
        Self {
            catalog: Catalog::default(),
            revision: 0,
            view: "library".into(),
            nav_back: Vec::new(),
            nav_forward: Vec::new(),
            menu_target: MenuTarget::default(),
            menu_files: Vec::new(),
            collection_views: HashMap::new(),
            visible: Vec::new(),
            selected: HashSet::new(),
            cursor: None,
            anchor: None,
            collapsed: HashSet::new(),
            query: String::new(),
            sort: String::new(),
            descending: false,
            filters: Filters::default(),
            last_import: HashSet::new(),
            session: None,
            drafts,
            save_at: None,
            saving: HashSet::new(),
            inspection: None,
            inspector_tag_query: String::new(),
            tag_edits: tagging::Edits::default(),
            form: None,
            ready: false,
            refresh_pending: false,
            refresh_after: false,
            last_refresh: Instant::now(),
            watch_revision: None,
            last_watch_poll: Instant::now() - Duration::from_secs(10),
            watch_polling: false,
            notice_error_current: false,
            analysis_attempted: HashSet::new(),
            analysis_candidates: VecDeque::new(),
            phrase_candidates: VecDeque::new(),
            analysis_running: false,
            analysis_paused: false,
            analysis_failures: Vec::new(),
            manual_analysis: None,
            spectrogram_gen: 0,
        }
    }

    pub fn current_playlist(&self) -> Option<&Value> {
        self.view
            .strip_prefix("playlist:")
            .and_then(|id| self.catalog.playlist(id))
    }

    pub fn selected_ids(&self) -> Vec<String> {
        let visible = self.visible.iter().filter(|id| self.selected.contains(*id));
        let visible_ids = self
            .visible
            .iter()
            .map(String::as_str)
            .collect::<HashSet<_>>();
        let hidden = self
            .collection(&self.view)
            .into_iter()
            .map(|track| string(track, "id"))
            .filter(|id| self.selected.contains(*id) && !visible_ids.contains(id));
        visible
            .map(String::as_str)
            .chain(hidden)
            .map(str::to_owned)
            .collect()
    }

    pub fn incoming_ids(&self) -> Vec<String> {
        let tracks = self.collection("incoming");
        tracks.into_iter().map(|track| string(track, "id").to_owned()).collect()
    }

    /// What marking as reviewed is about now: the selection, else what is shown. The button's
    /// words and the command both come from here.
    pub fn review(&self) -> Review {
        if self.view != "incoming" {
            return Review { ids: Vec::new(), scope: ReviewScope::Shown };
        }
        let new = |id: &&String| self.catalog.track(id).is_some_and(|track| track["incoming"] == true);
        let selected: Vec<_> = self.selected_ids().iter().filter(new).cloned().collect();
        if selected.is_empty() {
            let ids: Vec<_> = self.visible.iter().filter(new).cloned().collect();
            let all = ids.len() == self.collection("incoming").len();
            return Review { ids, scope: if all { ReviewScope::All } else { ReviewScope::Shown } };
        }
        let visible: HashSet<_> = self.visible.iter().collect();
        let hidden = selected.iter().filter(|id| !visible.contains(id)).count();
        Review { ids: selected, scope: ReviewScope::Selected { hidden } }
    }

    /// What the selection bar marks as reviewed: the selection, and never anything else.
    pub fn review_selected(&self) -> Vec<String> {
        let review = self.review();
        if matches!(review.scope, ReviewScope::Selected { .. }) { review.ids } else { Vec::new() }
    }

    /// Drops from the selection what has left the open view, such as a track that was marked as
    /// reviewed. What only a filter or the search hides stays.
    fn keep_selection(&mut self) {
        if self.selected.is_empty() {
            return;
        }
        let here = self.collection(&self.view).into_iter().map(|track| string(track, "id"));
        self.selected = here.filter(|id| self.selected.contains(*id)).map(str::to_owned).collect();
    }

    fn collection<'a>(&'a self, view: &str) -> Vec<&'a Value> {
        if let Some(playlist) = view
            .strip_prefix("playlist:")
            .and_then(|id| self.catalog.playlist(id))
        {
            return array(&playlist["trackIds"])
                .iter()
                .filter_map(|id| self.catalog.track(id.as_str()?))
                .collect();
        }
        if view == "history" {
            return self
                .catalog
                .history
                .iter()
                .filter_map(|entry| self.catalog.track(string(entry, "id")))
                .collect();
        }
        self.catalog
            .tracks
            .iter()
            .filter(|track| match view {
                "missing" => track["archived"] != true && track["missing"] == true,
                "incoming" => track["archived"] != true && track["incoming"] == true,
                "archive" => track["archived"] == true,
                "last-import" => self.last_import.contains(string(track, "id")),
                _ => track["archived"] != true,
            })
            .collect()
    }

    fn visible_ids(&self, table: &super::table::Table) -> Vec<String> {
        let query = fold(&self.query);
        let terms: Vec<_> = query.split_whitespace().collect();
        let mut tracks = self.collection(&self.view);
        tracks.retain(|track| {
            if !self.filters.includes(track) {
                return false;
            }
            if terms.is_empty() {
                return true;
            }
            let mut search = self.catalog.search.borrow_mut();
            let id = string(track, "id");
            let haystack = search.entry(id.to_owned()).or_insert_with(|| {
                fold(
                    &[
                        string(track, "title"),
                        string(track, "artist"),
                        string(track, "album"),
                        string(track, "genre"),
                        string(track, "key"),
                        &wheel_code(string(track, "key")).unwrap_or_default(),
                        string(track, "comment"),
                        &tags(track),
                        string(track, "path"),
                    ]
                    .join(" "),
                )
            });
            matches_words(haystack, string(track, "key"), &terms)
        });
        table.sort_tracks(&mut tracks, &self.sort, self.descending);
        tracks
            .into_iter()
            .map(|track| string(track, "id").into())
            .collect()
    }
}

pub(super) struct Review {
    pub ids: Vec<String>,
    scope: ReviewScope,
}

enum ReviewScope {
    All,
    /// A search or a filter leaves some out.
    Shown,
    /// Some of them may be filtered out.
    Selected { hidden: usize },
}

impl Review {
    pub fn label(&self) -> String {
        let count = thousands(self.ids.len());
        match self.scope {
            _ if self.ids.is_empty() => String::new(),
            ReviewScope::All if self.ids.len() > 1 => format!("Mark all {count} reviewed"),
            ReviewScope::Shown => format!("Mark {count} shown reviewed"),
            ReviewScope::Selected { hidden } if hidden > 0 => format!("Mark {count} reviewed, {} hidden", thousands(hidden)),
            _ => format!("Mark {count} reviewed"),
        }
    }
}

pub(super) struct AnalysisProgress {
    pub total: usize,
    pub done: AtomicUsize,
    pub cancel: AtomicBool,
    /// The worker is through with it.
    pub ended: Mutex<bool>,
    /// It estimates energy, which analysis does not.
    pub energy: bool,
    /// It listens for the vibe.
    pub vibe: bool,
}

impl AnalysisProgress {
    pub fn end(&self) {
        *self.ended.lock().unwrap_or_else(PoisonError::into_inner) = true;
    }

    /// The job cannot end while this runs, so what it stops is never the next job.
    pub fn unless_ended(&self, stop: impl FnOnce() -> Result<Value>) -> Result<Value> {
        let ended = self.ended.lock().unwrap_or_else(PoisonError::into_inner);
        if *ended { Ok(Value::Null) } else { stop() }
    }
}

struct Inner {
    ui: slint::Weak<MainWindow>,
    #[cfg(debug_assertions)]
    backend: Backend,
    pub state: RefCell<State>,
    jobs: Jobs,
    assets: Jobs,
    analysis: Jobs,
    rows: Rc<VecModel<TrackRow>>,
    table: super::table::Table,
    sets: Sets,
    energy: Energy,
    vibes: Vibes,
    filter_row: filter_row::Row,
    metadata: Rc<VecModel<EditorField>>,
    inspector_tags: Rc<VecModel<TagOption>>,
    form_tags: Rc<VecModel<TagOption>>,
    playback: RefCell<Option<Playback>>,
    draft_path: PathBuf,
    tick: Timer,
    drop_timer: Timer,
    dropped: RefCell<Vec<PathBuf>>,
    notice_timer: Timer,
    closing: Cell<bool>,
}

#[derive(Clone)]
pub(super) struct Controller(Rc<Inner>);

impl Controller {
    pub fn install(ui: &MainWindow, backend: Backend, directory: &Path) -> Result<Self> {
        let draft_path = directory.join("slint-metadata-drafts.json");
        let mut drafts = match std::fs::read(&draft_path) {
            Ok(raw) => {
                serde_json::from_slice(&raw).context("Could not read the saved track edits.")?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(error) => return Err(error).context("Could not read the saved track edits."),
        };
        let imported = !super::isolated_run() && import_legacy_drafts(directory, &mut drafts);
        let import_legacy_layout = std::env::var_os("OPENLIB_DATA_DIR")
            .filter(|path| !path.is_empty())
            .is_none()
            && !super::isolated_run();
        let table = super::table::Table::new(&backend, import_legacy_layout)?;
        let controller = Self(Rc::new(Inner {
            ui: ui.as_weak(),
            #[cfg(debug_assertions)]
            backend: backend.clone(),
            state: RefCell::new(State::new(drafts)),
            jobs: Jobs::new(backend.clone(), "openlib-library")?,
            assets: Jobs::new(backend.clone(), "openlib-assets")?,
            analysis: Jobs::new(backend, "openlib-analysis")?,
            rows: Rc::new(VecModel::default()),
            table,
            sets: Sets::default(),
            energy: Energy::default(),
            vibes: Vibes::new(directory),
            filter_row: filter_row::Row::default(),
            metadata: Rc::new(VecModel::default()),
            inspector_tags: Rc::new(VecModel::default()),
            form_tags: Rc::new(VecModel::default()),
            playback: RefCell::new(None),
            draft_path,
            tick: Timer::default(),
            drop_timer: Timer::default(),
            dropped: RefCell::new(Vec::new()),
            notice_timer: Timer::default(),
            closing: Cell::new(false),
        }));
        if imported && controller.persist_drafts() {
            let _ = std::fs::write(directory.join(".slint-drafts-migrated"), []);
        }
        let view = ui.global::<Workspace>();
        view.set_tracks(controller.0.rows.clone().into());
        let this = controller.clone();
        view.on_refresh_mix(move || this.refresh_mix());
        let this = controller.clone();
        view.on_mix_command(move |id, action| {
            if let Err(error) = this.mix_command(&id, &action) {
                this.notice(&format!("{error:#}"), true);
            }
        });
        view.set_metadata(controller.0.metadata.clone().into());
        view.set_inspector_tag_options(controller.0.inspector_tags.clone().into());
        view.set_form_tags(controller.0.form_tags.clone().into());
        let this = controller.clone();
        view.on_navigate(move |id| this.navigate(id.as_str()));
        let this = controller.clone();
        view.on_open_shelf(move |shelf| this.open_shelf(shelf.as_str()));
        let this = controller.clone();
        view.on_go_back(move || this.go_back());
        let this = controller.clone();
        view.on_go_forward(move || this.go_forward());
        let this = controller.clone();
        view.on_expand(move |id| {
            let mut state = this.state().borrow_mut();
            if !state.collapsed.remove(id.as_str()) {
                state.collapsed.insert(id.into());
            }
            drop(state);
            this.render_navigation();
        });
        let this = controller.clone();
        view.on_search(move |query| {
            this.state().borrow_mut().query = query.into();
            this.render_tracks();
            if let Some(ui) = this.ui() {
                ui.invoke_reset_table();
            }
        });
        let this = controller.clone();
        view.on_sort(move |field| {
            if field == "waveform" {
                return;
            }
            let mut state = this.state().borrow_mut();
            if state.sort == field.as_str() {
                if state.descending {
                    state.sort.clear();
                    state.descending = false;
                } else {
                    state.descending = true;
                }
            } else {
                state.sort = field.into();
                state.descending = false;
            }
            drop(state);
            this.render_tracks();
        });
        let this = controller.clone();
        view.on_select(move |i, extend, toggle| this.select(i, extend, toggle));
        let this = controller.clone();
        view.on_move_cursor(move |direction, extend| {
            let index = {
                let state = this.state().borrow();
                let index = state
                    .cursor
                    .as_ref()
                    .and_then(|id| state.visible.iter().position(|row| row == id));
                index.map_or(0, |i| {
                    (i as i32 + direction).clamp(0, state.visible.len().saturating_sub(1) as i32)
                })
            };
            this.select(index, extend, false);
        });
        let this = controller.clone();
        view.on_place_cursor(move |index| {
            let Some(id) = this.state().borrow().visible.get(index as usize).cloned() else {
                return;
            };
            if this.state().borrow().cursor.as_ref() != Some(&id) {
                this.save_metadata();
                this.state().borrow_mut().cursor = Some(id);
                this.render_selection();
            }
        });
        let this = controller.clone();
        view.on_play(move |i| {
            let track = this
                .state()
                .borrow()
                .visible
                .get(i as usize)
                .and_then(|id| this.state().borrow().catalog.track(id).cloned());
            if let (Some(playback), Some(track)) = (this.playback(), track) {
                playback.play(&track);
            }
        });
        let this = controller.clone();
        view.on_edit_field(move |i, value| this.edit_metadata(i as usize, value.as_str()));
        super::actions::bind(ui, &controller);
        super::table::bind(ui, &controller);
        filter_row::bind(ui, &controller);
        ScaleWords::default().publish(ui);
        super::drag::bind(ui, &controller);
        super::sets::bind(ui, &controller);
        super::curve::bind(ui, &controller);
        super::set_plan::bind(ui, &controller);
        super::suggest::bind(ui, &controller);
        super::transition::bind(ui, &controller);
        let weak = Rc::downgrade(&controller.0);
        controller
            .0
            .tick
            .start(TimerMode::Repeated, Duration::from_millis(45), move || {
                if let Some(inner) = weak.upgrade() {
                    Self(inner).tick();
                }
            });
        Ok(controller)
    }

    pub fn state(&self) -> &RefCell<State> {
        &self.0.state
    }

    pub fn ui(&self) -> Option<MainWindow> {
        self.0.ui.upgrade()
    }

    pub fn table(&self) -> &super::table::Table {
        &self.0.table
    }

    pub fn sorted_playlist_ids(
        &self,
        playlist: &Value,
        field: &str,
        descending: bool,
    ) -> Vec<String> {
        let state = self.state().borrow();
        let mut tracks: Vec<_> = array(&playlist["trackIds"])
            .iter()
            .filter_map(|id| state.catalog.track(id.as_str()?))
            .collect();
        self.table().sort_tracks(&mut tracks, field, descending);
        tracks
            .into_iter()
            .map(|track| string(track, "id").into())
            .collect()
    }

    pub(super) fn sets(&self) -> &Sets {
        &self.0.sets
    }

    pub(super) fn energy(&self) -> &Energy {
        &self.0.energy
    }

    pub(super) fn vibes(&self) -> &Vibes {
        &self.0.vibes
    }

    pub(super) fn filter_row(&self) -> &filter_row::Row {
        &self.0.filter_row
    }

    pub(super) fn analysis(&self) -> &Jobs {
        &self.0.analysis
    }

    pub(super) fn jobs(&self) -> &Jobs {
        &self.0.jobs
    }

    pub fn save_table_preferences(&self, payload: Value) {
        let this = self.clone();
        let queued = self.0.jobs.submit(
            move |backend| backend.run("setTablePreferences", payload),
            move |result| {
                if let Err(error) = result {
                    this.notice(&format!("Could not save track layout: {error:#}"), true);
                }
            },
        );
        if let Err(error) = queued {
            self.notice(&format!("Could not save track layout: {error:#}"), true);
        }
    }

    fn schedule_table_specs(&self) {
        let state = self.state().borrow();
        let batch = self.table().specification_batch(
            state
                .visible
                .iter()
                .filter_map(|id| state.catalog.track(id)),
            &state.sort,
        );
        drop(state);
        if batch.is_empty() {
            return;
        }
        let ids = batch.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
        let this = self.clone();
        let on_failure = batch.clone();
        let queued = self.0.assets.submit(
            move |backend| backend.run("trackAudioSpecsBatch", json!({"ids": ids})),
            move |result| {
                let ready_ids: HashSet<_> = batch.iter().map(|(id, _)| id.clone()).collect();
                this.table()
                    .receive_specs(batch, result.unwrap_or_default());
                let state = this.state().borrow();
                let mut unloaded = state
                    .visible
                    .iter()
                    .filter_map(|id| state.catalog.track(id));
                if state.sort == "audioSpecs" && !this.table().specs_pending(&mut unloaded) {
                    drop(state);
                    this.render_tracks();
                } else {
                    for (index, id) in state.visible.iter().enumerate() {
                        if !ready_ids.contains(id) {
                            continue;
                        }
                        if let Some(track) = state.catalog.track(id)
                            && let Some(mut row) = this.0.rows.row_data(index)
                        {
                            row.audio_specs = this
                                .table()
                                .cached_display(track)
                                .unwrap_or_default()
                                .into();
                            this.0.rows.set_row_data(index, row);
                        }
                    }
                }
            },
        );
        if let Err(error) = queued {
            self.table().receive_specs(on_failure, Value::Null);
            self.notice(
                &format!("Could not read audio specifications: {error:#}"),
                true,
            );
        }
    }

    fn schedule_table_waves(&self) {
        let state = self.state().borrow();
        let batch = self.table().wave_batch(
            state
                .visible
                .iter()
                .filter_map(|id| state.catalog.track(id)),
        );
        drop(state);
        let Some(batch) = batch else { return };
        let ids = json!(batch.ids());
        let this = self.clone();
        let queued = self.0.assets.submit(
            move |backend| backend.run("getTrackBands", json!({"ids": ids})),
            move |result| {
                // A failed request is asked again when the view next changes.
                let Ok(reply) = result else {
                    this.table().waves.abandon();
                    return;
                };
                if this.table().waves.receive(batch, &reply)
                    && let Some(ui) = this.ui()
                {
                    let view = ui.global::<TableLayout>();
                    view.set_wave_revision(view.get_wave_revision().wrapping_add(1));
                }
                this.schedule_table_waves();
            },
        );
        if queued.is_err() {
            self.table().waves.abandon();
        }
    }

    /// Lets go of covers far from the view, in the cache and in the rows.
    fn trim_covers(&self) {
        let mut keep = self.0.sets.cover_ids();
        let state = self.state().borrow();
        let dropped = self.table().trim_covers(&mut keep, &state.visible);
        if dropped.is_empty() {
            return;
        }
        for (index, id) in state.visible.iter().enumerate() {
            if dropped.contains(id)
                && let Some(mut row) = self.0.rows.row_data(index)
            {
                row.cover = slint::Image::default();
                row.has_cover = false;
                self.0.rows.set_row_data(index, row);
            }
        }
        drop(state);
        self.update_set_covers(&dropped);
    }

    pub(super) fn schedule_table_covers(&self) {
        self.schedule_table_waves();
        let panel_ids = self.0.sets.cover_ids();
        let state = self.state().borrow();
        let batch = self.table().cover_batch(
            panel_ids.iter().filter_map(|id| state.catalog.track(id)),
            state
                .visible
                .iter()
                .filter_map(|id| state.catalog.track(id)),
        );
        drop(state);
        if batch.is_empty() {
            return;
        }
        let payload = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(
            String,
            String,
            Option<(u32, u32, Vec<u8>)>,
        )>::new()));
        let worker_payload = payload.clone();
        let worker_batch = batch.clone();
        let this = self.clone();
        let queued = self.0.assets.submit(
            move |backend| {
                let mut decoded = Vec::with_capacity(worker_batch.len());
                for (id, path) in worker_batch {
                    let pixels = backend.track_cover_thumbnail(&id).and_then(|(_, bytes)| {
                        let img = image::load_from_memory(&bytes).ok()?;
                        let thumb = img
                            .resize_to_fill(72, 72, image::imageops::FilterType::Triangle)
                            .into_rgba8();
                        let (w, h) = thumb.dimensions();
                        Some((w, h, thumb.into_raw()))
                    });
                    decoded.push((id, path, pixels));
                }
                if let Ok(mut guard) = worker_payload.lock() {
                    *guard = decoded;
                }
                Ok(Value::Null)
            },
            move |_| {
                let decoded = payload
                    .lock()
                    .map(|mut guard| std::mem::take(&mut *guard))
                    .unwrap_or_default();
                let updated = this.table().receive_covers(decoded);
                if !updated.is_empty() {
                    let state = this.state().borrow();
                    for (index, id) in state.visible.iter().enumerate() {
                        if !updated.contains(id) {
                            continue;
                        }
                        if let Some(track) = state.catalog.track(id)
                            && let Some(mut row) = this.0.rows.row_data(index)
                            && let Some(img) = this.table().cached_cover(track)
                        {
                            row.cover = img;
                            row.has_cover = true;
                            this.0.rows.set_row_data(index, row);
                        }
                    }
                    drop(state);
                    this.update_set_covers(&updated);
                }
                this.trim_covers();
                this.schedule_table_covers();
            },
        );
        if queued.is_err() {
            let empty = batch
                .into_iter()
                .map(|(id, path)| (id, path, None))
                .collect();
            self.table().receive_covers(empty);
        }
    }

    pub fn playback(&self) -> Option<Playback> {
        self.0.playback.borrow().clone()
    }

    pub(super) fn assets(&self) -> &Jobs {
        &self.0.assets
    }

    pub fn set_playback(&self, playback: Playback) {
        self.0.playback.replace(Some(playback));
    }

    pub fn refresh_callback(&self) -> impl Fn() + 'static {
        let weak = Rc::downgrade(&self.0);
        move || {
            if let Some(inner) = weak.upgrade() {
                Self(inner).refresh();
            }
        }
    }

    /// Library tools can analyse audio again, so row waveforms are read afresh too.
    pub fn tool_refresh_callback(&self) -> impl Fn() + 'static {
        let weak = Rc::downgrade(&self.0);
        move || {
            if let Some(inner) = weak.upgrade() {
                let this = Self(inner);
                this.table().waves.invalidate_all();
                this.refresh();
            }
        }
    }

    pub fn context_callback(&self) -> impl Fn() -> workflows::Context + 'static {
        let weak = Rc::downgrade(&self.0);
        move || {
            let Some(inner) = weak.upgrade() else {
                return workflows::Context::default();
            };
            let state = inner.state.borrow();
            workflows::Context {
                selected: state.selected_ids(),
                focused: state.cursor.clone(),
                visible: state.visible.clone(),
                playlist: state.current_playlist().map(|p| string(p, "id").into()),
            }
        }
    }

    pub fn prepare_backup_callback(&self) -> impl Fn(bool) -> Result<()> + 'static {
        let weak = Rc::downgrade(&self.0);
        move |restore| {
            let this = Self(weak.upgrade().context("OpenLib is closing.")?);
            this.save_metadata();
            let state = this.state().borrow();
            ensure!(
                state.saving.is_empty(),
                "Track edits are saving. Try again when they finish."
            );
            ensure!(
                state
                    .inspection
                    .as_ref()
                    .is_none_or(|id| !state.drafts.contains_key(id)),
                "Save or revert the current track draft in Track details before continuing."
            );
            if restore {
                ensure!(
                    state.manual_analysis.is_none(),
                    "Stop the current track analysis before restoring a catalog."
                );
                drop(state);
                {
                    let mut state = this.state().borrow_mut();
                    state.analysis_failures.clear();
                    state.analysis_attempted.clear();
                    state.phrase_candidates.clear();
                }
                if let Some(playback) = this.playback() {
                    playback.unload();
                }
            }
            Ok(())
        }
    }

    fn tick(&self) {
        self.0.jobs.poll();
        self.0.assets.poll();
        self.0.analysis.poll();
        if self.0.closing.get() {
            return;
        }
        if let Some(ui) = self.ui() {
            super::focus::follow_typing(&ui);
        }
        let (save, poll_watch, manual_progress) = {
            let state = self.state().borrow();
            let manual = state.manual_analysis.as_ref().map(|job| {
                let count = job.done.load(Ordering::Relaxed);
                let status = if job.energy {
                    super::actions::estimate_progress(job)
                } else if job.vibe {
                    super::actions::vibe_progress(job)
                } else if job.cancel.load(Ordering::Relaxed) {
                    format!("Stopping analysis · {count} of {} tracks", job.total)
                } else {
                    format!("Analyzing · {count} of {} tracks", job.total)
                };
                let frac = if job.total > 0 {
                    count as f32 / job.total as f32
                } else {
                    0.0
                };
                (status, frac)
            });
            (
                state.save_at.is_some_and(|time| Instant::now() >= time),
                state.ready
                    && !state.watch_polling
                    && state.last_watch_poll.elapsed() >= Duration::from_millis(3500),
                manual,
            )
        };
        if save {
            self.save_metadata();
        }
        if poll_watch {
            self.poll_watch_folder();
        }
        if let Some((status, frac)) = manual_progress {
            self.set_analysis_status(&status);
            if let Some(ui) = self.ui() {
                ui.global::<Workspace>().set_activity_progress(frac);
            }
            self.show_new_estimates();
            self.show_new_vibes();
        }
        self.poll_vibes();
        self.schedule_analysis();
        self.schedule_table_specs();
        self.schedule_table_covers();
    }

    /// For what another worker than the library's has written. A refresh that is on its way may
    /// have read the library before that, so one more follows it.
    pub fn refresh_again(&self) {
        let pending = {
            let mut state = self.state().borrow_mut();
            state.refresh_after = state.refresh_pending;
            state.refresh_pending
        };
        if !pending {
            self.refresh();
        }
    }

    pub fn refresh(&self) {
        let mut state = self.state().borrow_mut();
        if self.0.closing.get() || state.refresh_pending {
            return;
        }
        state.refresh_pending = true;
        drop(state);
        let this = self.clone();
        let open_set = self.0.sets.open_id();
        let asked = open_set.clone();
        let queued = self.0.jobs.submit(
            move |backend| {
                let mut value = backend.run("workspaceState", json!({}))?;
                value["playHistory"] = backend.run("playHistory", json!({}))?;
                value["tagNames"] = backend.run("listTags", json!({})).unwrap_or_default();
                value["customVibes"] = backend.run("customVibes", json!({})).unwrap_or_default();
                vibe_words(&mut value);
                value["filterRow"] = backend.run("getFilterRow", json!({}))?;
                value["scaleWords"] = backend.run("getScaleWords", json!({}))?;
                value["phraseBackground"] = backend.run("phraseBackgroundSettings", json!({}))?;
                value["sets"] = backend.run("listSets", json!({}))?;
                if let Some(id) = asked {
                    value["openSet"] = backend.run("getSet", json!({"id": id})).unwrap_or_default();
                }
                Ok(value)
            },
            move |result| {
                let again = {
                    let mut state = this.state().borrow_mut();
                    state.refresh_pending = false;
                    state.last_refresh = Instant::now();
                    std::mem::take(&mut state.refresh_after)
                };
                match result {
                    Ok(snapshot) => this.receive_snapshot(snapshot, open_set.as_deref()),
                    Err(error) => this.notice(&format!("{error:#}"), true),
                }
                if again {
                    this.refresh();
                }
            },
        );
        if let Err(error) = queued {
            self.state().borrow_mut().refresh_pending = false;
            self.notice(&format!("{error:#}"), true);
        }
    }

    fn receive_snapshot(&self, snapshot: Value, open_set: Option<&str>) {
        let playing_id = self
            .ui()
            .map(|ui| ui.global::<Deck>().get_track_id())
            .filter(|id| !id.is_empty());
        let mut state = self.state().borrow_mut();
        let catalog = Catalog::new(&snapshot);
        if state.ready && snapshot["phraseBackground"]["enabled"] == true {
            let arrivals = catalog
                .tracks
                .iter()
                .filter(|track| {
                    let identifier = string(track, "id");
                    !identifier.is_empty()
                        && track["archived"] != true
                        && track["missing"] != true
                        && state.catalog.track(identifier).is_none()
                        && !state.phrase_candidates.iter().any(|(id, _)| id == identifier)
                })
                .map(|track| (string(track, "id").into(), title(track).into()))
                .collect::<Vec<_>>();
            state.phrase_candidates.extend(arrivals);
        } else if snapshot["phraseBackground"]["enabled"] != true {
            state.phrase_candidates.clear();
        }
        if state.catalog.words != catalog.words
            && let Some(ui) = self.ui()
        {
            catalog.words.publish(&ui);
        }
        state.catalog = catalog;
        state.tag_edits.snapshot();
        self.energy().snapshot();
        state.revision += 1;
        state.analysis_candidates = analysis_candidates(&state);
        if state.view.starts_with("playlist:") && state.current_playlist().is_none() {
            state.view = "library".into();
        }
        let recovered = if !state.ready {
            state
                .drafts
                .keys()
                .find(|id| state.catalog.track(id).is_some())
                .cloned()
        } else {
            None
        };
        state.ready = true;
        let playing = playing_id
            .as_ref()
            .and_then(|id| state.catalog.track(id.as_str()).cloned());
        drop(state);

        self.receive_sets(&snapshot, open_set);
        self.render_navigation();
        self.render_tracks();
        self.render_inspector(false);
        if let Some(playback) = self.playback() {
            if let Some(track) = playing {
                playback.refresh(&track);
            } else if playing_id.is_some() {
                playback.unload();
            }
        }
        self.preview_vibe();
        self.refresh_mix();
        if let Some(id) = recovered {
            self.show_panel("details");
            self.select_id(&id);
            self.notice(
                "Recovered unsaved track edits. Review them in Track details.",
                false,
            );
        }
    }

    pub fn notice(&self, message: &str, error: bool) {
        if let Some(ui) = self.ui() {
            let view = ui.global::<Workspace>();
            view.set_notice(message.into());
            view.set_notice_action("".into());
            view.set_notice_error(error);
            self.state().borrow_mut().notice_error_current = error;
            self.start_notice_timer(error);
        }
    }

    /// Puts an Undo button in the message that shows, and keeps it up longer.
    pub(super) fn offer_undo_in_notice(&self) {
        if let Some(ui) = self.ui() {
            ui.global::<Workspace>().set_notice_action("Undo".into());
            self.start_notice_timer(false);
        }
    }

    fn start_notice_timer(&self, error: bool) {
        let offers = self
            .ui()
            .is_some_and(|ui| !ui.global::<Workspace>().get_notice_action().is_empty());
        let duration = if error || offers {
            Duration::from_secs(8)
        } else {
            Duration::from_millis(3500)
        };
        let weak = self.0.ui.clone();
        self.0
            .notice_timer
            .start(TimerMode::SingleShot, duration, move || {
                if let Some(ui) = weak.upgrade() {
                    ui.global::<Workspace>().set_notice("".into());
                }
            });
    }

    pub fn dismiss_notice(&self) {
        self.0.notice_timer.stop();
        if let Some(ui) = self.ui() {
            ui.global::<Workspace>().set_notice("".into());
        }
    }

    pub fn pause_notice(&self, paused: bool) {
        if paused {
            self.0.notice_timer.stop();
        } else if self
            .ui()
            .is_some_and(|ui| !ui.global::<Workspace>().get_notice().is_empty())
        {
            let err = self.state().borrow().notice_error_current;
            self.start_notice_timer(err);
        }
    }

    fn poll_watch_folder(&self) {
        {
            let mut state = self.state().borrow_mut();
            state.watch_polling = true;
            state.last_watch_poll = Instant::now();
        }
        let this = self.clone();
        let _ = self.0.assets.submit(
            |backend| backend.run("watchStatus", json!({})),
            move |result| {
                let mut state = this.state().borrow_mut();
                state.watch_polling = false;
                let Ok(status) = result else {
                    return;
                };
                let path = string(&status, "path");
                let enabled = status["enabled"] == true;
                let error = !string(&status, "error").is_empty();
                let rev = status["revision"].as_u64();
                let changed = rev.is_some() && state.watch_revision.is_some() && rev != state.watch_revision;
                if rev.is_some() {
                    state.watch_revision = rev;
                }
                drop(state);
                if let Some(ui) = this.ui() {
                    let view = ui.global::<Workspace>();
                    let label = if error {
                        "Watch error"
                    } else if !path.is_empty() && enabled {
                        "Watch active"
                    } else if !path.is_empty() {
                        "Watch paused"
                    } else {
                        "Watch folder"
                    };
                    view.set_watch_label(label.into());
                    view.set_watch_active(!path.is_empty() && enabled && !error);
                    view.set_watch_error(error);
                }
                if changed {
                    this.refresh();
                }
            },
        );
    }

    pub fn navigate(&self, id: &str) {
        self.navigate_with_history(id, true);
    }

    pub fn go_back(&self) {
        let target = {
            let mut state = self.state().borrow_mut();
            let Some(prev) = state.nav_back.pop() else {
                return;
            };
            let current = state.view.clone();
            state.nav_forward.push(current);
            prev
        };
        self.navigate_with_history(&target, false);
    }

    pub fn go_forward(&self) {
        let target = {
            let mut state = self.state().borrow_mut();
            let Some(next) = state.nav_forward.pop() else {
                return;
            };
            let current = state.view.clone();
            state.nav_back.push(current);
            next
        };
        self.navigate_with_history(&target, false);
    }

    /// Shows a page of tools over the library without losing the current view.
    pub fn open_shelf(&self, shelf: &str) {
        let Some(ui) = self.ui() else {
            return;
        };
        if self.state().borrow().form.is_some() || ui.global::<Workflows>().get_busy() {
            return;
        }
        ui.global::<Workflows>().invoke_close();
        self.save_metadata();
        let view = ui.global::<Workspace>();
        view.set_menu_open(false);
        if shelf == "sets" {
            self.render_sets_page();
            // Edits to the open set change its line here.
            self.reload_sets();
        }
        view.set_shelf(shelf.into());
    }

    fn sync_nav_history(&self) {
        if let Some(ui) = self.ui() {
            let state = self.state().borrow();
            let view = ui.global::<Workspace>();
            view.set_can_go_back(!state.nav_back.is_empty());
            view.set_can_go_forward(!state.nav_forward.is_empty());
        }
    }

    fn navigate_with_history(&self, id: &str, record_history: bool) {
        // Sets have a page of their own, and an open one is in the side panel.
        if id == "sets" {
            self.open_shelf(id);
            return;
        }
        if let Some(set) = id.strip_prefix("set:") {
            self.open_set(set);
            return;
        }
        if self.state().borrow().form.is_some() {
            return;
        }
        if let Some(ui) = self.ui() {
            if ui.global::<Workflows>().get_busy() {
                return;
            }
            ui.global::<Workflows>().set_open(false);
            ui.global::<Workspace>().set_menu_open(false);
            ui.global::<Workspace>().set_shelf("".into());
            ui.invoke_reset_table();
        }
        self.save_metadata();
        let restored_query = {
            let mut state = self.state().borrow_mut();
            // Persist current collection view state before leaving (legacy parity: app.js:2381-2399).
            let current_view = state.view.clone();
            if record_history && current_view != id {
                state.nav_back.push(current_view.clone());
                if state.nav_back.len() > 40 {
                    state.nav_back.remove(0);
                }
                state.nav_forward.clear();
            }
            let snapshot = ViewState {
                query: state.query.clone(),
                sort: state.sort.clone(),
                descending: state.descending,
                filters: state.filters.clone(),
                cursor: state.cursor.clone(),
            };
            state.collection_views.insert(current_view, snapshot);

            state.view = id.into();
            if let Some(saved) = state.collection_views.get(id).cloned() {
                state.query = saved.query;
                state.sort = saved.sort;
                state.descending = saved.descending;
                state.filters = saved.filters;
                state.cursor = saved.cursor;
            } else {
                state.query.clear();
                state.sort.clear();
                state.descending = false;
                state.filters = Filters::default();
                state.cursor = None;
            }
            state.selected.clear();
            state.anchor = None;
            if let Some(folder) = state
                .current_playlist()
                .filter(|list| list["isFolder"] == true)
            {
                let fid = string(folder, "id").to_owned();
                state.collapsed.remove(&format!("playlist:{fid}"));
            }
            state.query.clone()
        };
        if let Some(ui) = self.ui() {
            ui.global::<Workspace>().set_query(restored_query.into());
        }
        self.sync_nav_history();
        self.render_navigation();
        self.render_tracks();
        self.render_inspector(false);
    }

    pub fn select_id(&self, id: &str) {
        if self.state().borrow().cursor.as_deref() != Some(id) {
            self.save_metadata();
        }
        let mut state = self.state().borrow_mut();
        state.selected = HashSet::from([id.to_owned()]);
        state.cursor = Some(id.into());
        state.anchor = Some(id.into());
        drop(state);
        self.render_selection();
    }

    fn select(&self, index: i32, extend: bool, toggle: bool) {
        let mut state = self.state().borrow_mut();
        let Some(id) = state.visible.get(index as usize).cloned() else {
            return;
        };
        if state.cursor.as_ref() != Some(&id) {
            drop(state);
            self.save_metadata();
            state = self.state().borrow_mut();
        }
        if extend {
            let anchor = state
                .anchor
                .as_ref()
                .and_then(|id| state.visible.iter().position(|row| row == id))
                .unwrap_or(index as usize);
            let current = index as usize;
            let range: Vec<String> = state.visible[anchor.min(current)..=anchor.max(current)].to_vec();
            if toggle {
                state.selected.extend(range);
            } else {
                state.selected = range.into_iter().collect();
            }
        } else {
            if toggle {
                if !state.selected.remove(&id) {
                    state.selected.insert(id.clone());
                }
            } else {
                state.selected = HashSet::from([id.clone()]);
            }
            state.anchor = Some(id.clone());
        }
        state.cursor = Some(id);
        drop(state);
        self.render_selection();
    }

    pub fn select_all(&self) {
        let mut state = self.state().borrow_mut();
        let ids = state.visible.clone();
        state.selected.extend(ids);
        if state.cursor.is_none() {
            state.cursor = state.visible.first().cloned();
        }
        drop(state);
        self.render_selection();
    }

    pub fn clear_selection(&self, hidden_only: bool) {
        let mut state = self.state().borrow_mut();
        if hidden_only {
            let visible = state.visible.iter().cloned().collect::<HashSet<_>>();
            state.selected.retain(|id| visible.contains(id));
        } else {
            state.selected.clear();
            state.anchor = None;
        }
        drop(state);
        self.render_selection();
    }

    pub fn clear_visible_selection(&self) {
        let mut state = self.state().borrow_mut();
        let visible = state.visible.iter().cloned().collect::<HashSet<_>>();
        state.selected.retain(|id| !visible.contains(id));
        if state.anchor.as_ref().is_some_and(|id| visible.contains(id)) {
            state.anchor = None;
        }
        drop(state);
        self.render_selection();
    }

    pub fn playback_recorded(&self) -> impl Fn(&str) + 'static {
        let weak = Rc::downgrade(&self.0);
        move |id| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let app = Self(inner);
            let mut state = app.state().borrow_mut();
            if let Some(session) = state.session.as_mut()
                && !session.iter().any(|track| track == id)
            {
                session.push(id.to_owned());
            }
            drop(state);
            app.publish_session();
            app.refresh();
        }
    }

    pub fn publish_session(&self) {
        if let Some(ui) = self.ui() {
            let state = self.state().borrow();
            ui.global::<Workspace>().set_session_count(
                state
                    .session
                    .as_ref()
                    .map_or(-1, |session| session.len() as i32),
            );
        }
    }

    fn render_selection(&self) {
        let state = self.state().borrow();
        for index in 0..self.0.rows.row_count() {
            let Some(mut row) = self.0.rows.row_data(index) else {
                continue;
            };
            let selected = state.selected.contains(row.id.as_str());
            if selected != row.selected {
                row.selected = selected;
                self.0.rows.set_row_data(index, row);
            }
        }
        drop(state);
        self.render_selection_state();
    }

    /// All of a selection but the rows.
    fn render_selection_state(&self) {
        let state = self.state().borrow();
        if let Some(playback) = self.playback() {
            playback.set_preferred_track(state.cursor.clone());
        }
        if let Some(ui) = self.ui() {
            let view = ui.global::<Workspace>();
            let index = state
                .cursor
                .as_ref()
                .and_then(|id| state.visible.iter().position(|row| row == id));
            view.set_cursor_index(index.map_or(-1, |i| i as i32));
            view.set_review_label(state.review().label().into());
            view.set_selection_count(state.selected.len() as i32);
            view.set_hidden_selection_count(
                state.selected.len().saturating_sub(
                    state
                        .visible
                        .iter()
                        .filter(|id| state.selected.contains(*id))
                        .count(),
                ) as i32,
            );
            view.set_selection_revision(view.get_selection_revision().wrapping_add(1));
        }
        drop(state);
        self.render_inspector(false);
        self.refresh_mix();
    }

    pub fn set_quick_filter(&self, kind: &str, value: &str) {
        let mut state = self.state().borrow_mut();
        match kind {
            "genre" => {
                state.filters.genre = if value == "All genres" {
                    String::new()
                } else {
                    value.to_owned()
                };
            }
            "tag" => {
                state.filters.tag = if value == "All tags" {
                    String::new()
                } else {
                    value.to_owned()
                };
            }
            "prep" => {
                state.filters.prep = if matches!(value, "Any prep status" | "Any prep" | "") {
                    String::new()
                } else {
                    value.to_owned()
                };
            }
            "bpm" => {
                let ranges = state.catalog.filter_row.ranges();
                let range = ranges.iter().copied().find(|&range| filter_row::range_label(range) == value);
                let Some((min, max)) = range.or((value == filter_row::ANY_BPM).then_some((None, None)))
                else {
                    return;
                };
                state.filters.bpm_min = min;
                state.filters.bpm_max = max;
            }
            "key" => {
                state.filters.key = if value == "Any key" {
                    String::new()
                } else {
                    value.to_owned()
                };
            }
            _ => return,
        }
        drop(state);
        self.filters_changed();
    }

    /// Works the table out once for what the filters are now.
    pub(super) fn filters_changed(&self) {
        self.render_tracks();
        if let Some(ui) = self.ui() {
            ui.invoke_reset_table();
        }
    }

    pub fn render_tracks(&self) {
        let Some(ui) = self.ui() else {
            return;
        };
        let mut state = self.state().borrow_mut();
        // One that was deleted leaves the filter with it.
        let mut wanted = std::mem::take(&mut state.filters.vibes);
        wanted.retain(|id| !id.starts_with("custom:") || state.catalog.vibes.iter().any(|vibe| vibe.0 == *id));
        state.filters.vibes = wanted;
        let table = self.table();
        let visible = state.visible_ids(table);
        let active: HashSet<_> = visible.iter().collect();
        state.keep_selection();
        if state.cursor.as_ref().is_some_and(|id| !active.contains(id)) {
            state.cursor = None;
        }
        let view = ui.global::<Workspace>();
        view.set_ready(state.ready);
        view.set_can_undo(state.catalog.can_undo);
        view.set_view(state.view.as_str().into());
        view.set_sort_field(state.sort.as_str().into());
        view.set_sort_descending(state.descending);
        view.set_filters_active(state.filters.active());
        view.set_active_filter_count(state.filters.count());
        view.set_library_empty(state.ready && state.catalog.tracks.is_empty());
        let current_pl = state.current_playlist();
        view.set_is_playlist(current_pl.is_some());
        view.set_is_folder_view(current_pl.is_some_and(|p| p["isFolder"] == true));
        view.set_is_smart_playlist(
            current_pl.is_some_and(|p| p["isFolder"] != true && !manual(p)),
        );
        view.set_manual_playlist(current_pl.is_some_and(manual));

        // Populate inline toolbar Genre, Tag, and Prep dropdown options & current indices
        let genre = &state.filters.genre;
        let (options, index) = filter_row::choices("All genres", &state.catalog.genres, genre, |name| fold(name) == fold(genre));
        view.set_genre_options(refill(view.get_genre_options(), options.into_iter().map(Into::into).collect()));
        view.set_genre_index(index);
        let tag = &state.filters.tag;
        let (options, index) = filter_row::choices("All tags", &state.catalog.tag_names, tag, |name| fold(name) == fold(tag));
        view.set_tag_options(refill(view.get_tag_options(), options.into_iter().map(Into::into).collect()));
        view.set_tag_index(index);

        let prep_idx = match state.filters.prep.as_str() {
            "Needs analysis" => 1,
            "Has cues" => 2,
            "No cues" => 3,
            _ => 0,
        };
        view.set_prep_index(prep_idx);
        let ranges = state.catalog.filter_row.ranges();
        let (bpm_options, bpm_index) = filter_row::bpm_choices(ranges, state.filters.bpm_min, state.filters.bpm_max);
        view.set_bpm_options(refill(view.get_bpm_options(), bpm_options.into_iter().map(Into::into).collect()));
        view.set_bpm_index(bpm_index);
        let mix = state.filters.mix.as_ref();
        view.set_mix_filter_label(mix.map_or("", |pin| pin.label.as_str()).into());
        view.set_mix_filter_detail(mix.map(mixes::Pin::detail).unwrap_or_default().into());
        self.render_vibe_filter(&state);
        self.render_filter_row(&state);

        let heading = current_pl.map_or_else(
            || view_label(&state.view),
            |playlist| string(playlist, "name"),
        );
        view.set_heading(heading.into());
        let total = state.collection(&state.view).len();
        let n = visible.len();
        let total_secs: f64 = visible
            .iter()
            .filter_map(|id| state.catalog.track(id))
            .filter_map(|t| t["duration"].as_f64())
            .sum();
        let dur = format_total_duration(total_secs);
        let count_part = if n != total {
            format!("{} of {} tracks", thousands(n), thousands(total))
        } else if state.view == "missing" {
            format!("{n} {} with missing audio files", if n == 1 { "track" } else { "tracks" })
        } else if state.view == "incoming" {
            format!("{n} {} to review", if n == 1 { "track" } else { "tracks" })
        } else if state.view == "archive" {
            format!("{n} {} in the archive", if n == 1 { "track" } else { "tracks" })
        } else if n == 1 {
            "1 track".into()
        } else {
            format!("{} tracks", thousands(n))
        };
        let mut summary = count_part.clone();
        if !dur.is_empty() {
            summary.push_str(&format!(" · {dur}"));
        }
        if current_pl.is_some_and(|p| p["isFolder"] != true && !manual(p)) {
            summary.push_str(" · Smartlist");
        }
        view.set_summary(summary.into());
        view.set_footer_count(if n != total {
            format!("{} of {}", thousands(n), thousands(total)).into()
        } else if n == 1 {
            "1 track".into()
        } else {
            format!("{} tracks", thousands(n)).into()
        });
        let rows: Vec<_> = visible
            .iter()
            .filter_map(|id| {
                state.catalog.track(id).map(|track| {
                    let mut row = make_row(track, state.selected.contains(id));
                    table.update_row(&mut row, track);
                    row
                })
            })
            .collect();
        if self.0.rows.row_count() != rows.len() || !self.0.rows.iter().eq(rows.iter().cloned()) {
            self.0.rows.set_vec(rows);
        }
        if let Some(playback) = self.playback() {
            playback.set_collection_label(heading);
            playback.set_collection(visible.iter().filter_map(|id| state.catalog.track(id)));
        }
        let loading_specs = state.sort == "audioSpecs"
            && table.specs_pending(visible.iter().filter_map(|id| state.catalog.track(id)));
        state.visible = visible;
        drop(state);
        super::table::report_loading(self, loading_specs);
        // The rows were made with their selection.
        self.render_selection_state();
        self.schedule_table_covers();
    }

    pub(super) fn render_navigation(&self) {
        let Some(ui) = self.ui() else {
            return;
        };
        let state = self.state().borrow();
        let view = ui.global::<Workspace>();
        let nav: Vec<_> = [
            "library",
            "sets",
            "incoming",
            "history",
            "archive",
            "last-import",
        ]
        .into_iter()
        .filter(|item| *item != "last-import" || !state.last_import.is_empty())
        .map(|item| {
            let count = match item {
                "sets" => self.0.sets.count(),
                _ => state.collection(item).len(),
            };
            NavigationRow {
                id: item.into(),
                name: view_label(item).into(),
                selected: state.view == item,
                count: if item == "history" {
                    "".into()
                } else {
                    count_label(count)
                },
                alert: item == "incoming" && count > 0,
                ..Default::default()
            }
        })
        .collect();
        view.set_navigation(refill(view.get_navigation(), nav));

        // Favorites section (legacy parity: index.html:64-89)
        let mut favs: Vec<NavigationRow> = state
            .catalog
            .playlists
            .iter()
            .filter(|p| p["isFolder"] != true && p["favorite"] == true)
            .map(|p| {
                let id = format!("playlist:{}", string(p, "id"));
                NavigationRow {
                    selected: state.view == id,
                    id: id.into(),
                    name: string(p, "name").into(),
                    kind: if manual(p) { "playlist" } else { "smart" }.into(),
                    count: count_label(array(&p["trackIds"]).len()),
                    ..Default::default()
                }
            })
            .collect();
        favs.sort_by_cached_key(|row| fold(row.name.as_str()));
        view.set_favorites(refill(view.get_favorites(), favs));

        let mut entries = Vec::new();
        add_playlists(&state, "", 0, &mut entries);
        view.set_playlists(refill(view.get_playlists(), entries));

        // Maintenance section: Missing files + Duplicates (legacy parity: app.js:813)
        let missing_count = state.collection("missing").len();
        let maintenance = vec![
            NavigationRow {
                id: "missing".into(),
                name: "Missing files".into(),
                selected: state.view == "missing",
                count: count_label(missing_count),
                alert: missing_count > 0,
                ..Default::default()
            },
            NavigationRow {
                id: "duplicates".into(),
                name: "Duplicates".into(),
                ..Default::default()
            },
        ];
        view.set_maintenance(model(maintenance));
    }

    pub fn render_inspector(&self, force: bool) {
        let Some(ui) = self.ui() else {
            return;
        };
        let view = ui.global::<Workspace>();
        let mut state = self.state().borrow_mut();
        let id = state
            .cursor
            .clone()
            .filter(|id| state.catalog.track(id).is_some());
        let changed = state.inspection != id;
        if changed {
            state.inspection = id.clone();
            view.set_inspector_has_cover(false);
            view.set_inspector_specs("".into());
            view.set_inspector_cover(slint::Image::default());
            view.set_inspector_error("".into());
        }
        let Some(id) = id else {
            view.set_inspector_id("".into());
            view.set_inspector_dirty(false);
            drop(state);
            self.render_energy();
            self.render_vibe();
            return;
        };
        let track = state.catalog.track(&id).expect("existing track");
        let draft = state.drafts.get(&id);
        view.set_inspector_id(id.as_str().into());
        view.set_inspector_title(title(track).into());
        view.set_inspector_subtitle(artist(track).into());
        view.set_inspector_path(string(track, "path").into());
        view.set_inspector_missing(track["missing"] == true);
        view.set_inspector_dirty(draft.is_some_and(|draft| !draft.values.is_empty()));
        if changed || force || draft.is_none() {
            let fields: Vec<_> = METADATA
                .iter()
                .map(|(key, label, placeholder)| {
                    let value = draft
                        .and_then(|draft| draft.values.get(*key))
                        .cloned()
                        .unwrap_or_else(|| metadata_value(track, key));
                    text_field(label, &value, placeholder)
                })
                .collect();
            let current = &self.0.metadata;
            if changed || current.row_count() != fields.len() {
                current.set_vec(fields);
            } else {
                for (index, field) in fields.into_iter().enumerate() {
                    if current.row_data(index).as_ref() != Some(&field) {
                        current.set_row_data(index, field);
                    }
                }
            }
        }
        let rating = draft
            .and_then(|draft| draft.values.get("rating"))
            .and_then(|value| value.parse::<i32>().ok())
            .or_else(|| track["rating"].as_f64().map(|value| value as i32))
            .unwrap_or_default();
        view.set_inspector_rating(rating);
        let mut applied = tagging::split_names(
            &draft
                .and_then(|draft| draft.values.get("tags"))
                .cloned()
                .unwrap_or_else(|| tags(track)),
        );
        state.tag_edits.apply(&id, &mut applied);
        let options = tagging::options(&state.catalog.tag_names, &[applied]);
        let (found, create) = tagging::search(&options, &state.inspector_tag_query);
        view.set_inspector_tag_total(options.len() as i32);
        view.set_inspector_tag_create(create.into());
        tagging::show(&self.0.inspector_tags, found);
        if let Some(history) = state
            .catalog
            .history
            .iter()
            .find(|row| row["id"] == id.as_str())
        {
            let count = history["plays"].as_u64().unwrap_or_default();
            if count > 0 {
                view.set_inspector_subtitle(format!("{} · Played {count}×", artist(track)).into());
            }
        }
        const CUE_HEX: [&str; 8] = [
            "#22d3ee", "#818cf8", "#f472b6", "#fb923c", "#facc15", "#34d399", "#f87171", "#a3e635",
        ];
        let markers = [("cues", false), ("grid", true)]
            .into_iter()
            .flat_map(|(key, grid)| {
                array(&track[key])
                    .iter()
                    .enumerate()
                    .map(move |(index, marker)| {
                        let slot = if grid {
                            -1
                        } else {
                            marker["slot"].as_i64().filter(|s| (0..8).contains(s)).unwrap_or(-1) as i32
                        };
                        let hex = marker["color"]
                            .as_str()
                            .filter(|c| c.len() == 7 && c.starts_with('#'))
                            .unwrap_or_else(|| {
                                let idx = if slot >= 0 { slot as usize } else { index };
                                CUE_HEX[idx % CUE_HEX.len()]
                            });
                        let rgb = u32::from_str_radix(&hex[1..], 16).unwrap_or(0x22d3ee);
                        MarkerRow {
                            index: index as i32,
                            grid,
                            slot,
                            looping: !grid && marker["type"] == "loop",
                            color: slint::Color::from_argb_encoded(0xff00_0000 | rgb),
                            position: clock(marker["time"].as_f64(), true).into(),
                            title: if grid {
                                format!(
                                    "{} BPM · Beat {}",
                                    shown(&marker["bpm"]),
                                    marker["beat"].as_i64().unwrap_or(1)
                                )
                                .into()
                            } else {
                                let name = string(marker, "name");
                                if name.is_empty() {
                                    if marker["type"] == "loop" {
                                        "Loop".into()
                                    } else {
                                        "Cue".into()
                                    }
                                } else {
                                    name.into()
                                }
                            },
                        }
                    })
            })
            .collect::<Vec<_>>();
        view.set_markers(refill(view.get_markers(), markers));
        drop(state);
        self.render_energy();
        self.render_vibe();
        if (changed || force) && view.get_inspector_open() && view.get_inspector_specs().is_empty()
        {
            self.load_cover(id);
        }
    }

    fn load_cover(&self, id: String) {
        let lookup = id.clone();
        let weak = self.0.ui.clone();
        let _ = self.0.assets.submit(
            move |backend| {
                use base64::Engine;
                let specs = backend
                    .run("trackAudioSpecs", json!({"id":lookup}))
                    .unwrap_or_default();
                let cover = backend
                    .track_cover_thumbnail(&lookup)
                    .map(|(_, bytes)| base64::engine::general_purpose::STANDARD.encode(bytes));
                Ok(json!({"specs":specs, "cover":cover}))
            },
            move |result| {
                use base64::Engine;
                let Some(ui) = weak.upgrade() else {
                    return;
                };
                let view = ui.global::<Workspace>();
                if view.get_inspector_id() != id.as_str() {
                    return;
                }
                let Ok(value) = result else {
                    return;
                };
                view.set_inspector_specs(format_specs(&value["specs"]).into());
                if let Some(data) = value["cover"].as_str()
                    && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data)
                    && let Ok(pixels) = image::load_from_memory(&bytes)
                {
                    let pixels = pixels.to_rgba8();
                    let buffer = slint::SharedPixelBuffer::clone_from_slice(
                        pixels.as_raw(),
                        pixels.width(),
                        pixels.height(),
                    );
                    view.set_inspector_cover(slint::Image::from_rgba8(buffer));
                    view.set_inspector_has_cover(true);
                }
            },
        );
    }

    pub fn rate_inspected(&self, rating: i32) {
        let Some(id) = self.state().borrow().inspection.clone() else {
            return;
        };
        // Clicking the active star keeps the saved rating; explicit Clear passes 0 (legacy parity).
        let value = if rating <= 0 {
            Value::Null
        } else {
            json!(rating.clamp(1, 5))
        };
        self.queue_quick_edit("updateTrack", json!({"id": id, "changes": {"rating": value}}));
    }

    pub fn apply_quick_rate(&self, index: i32, stars: i32) {
        if let Some(ui) = self.ui() {
            ui.global::<Workspace>().set_quick_rate_index(-1);
        }
        let id = self
            .state()
            .borrow()
            .visible
            .get(index.max(0) as usize)
            .cloned();
        let Some(id) = id else {
            return;
        };
        let value = if stars <= 0 {
            Value::Null
        } else {
            json!(stars.clamp(1, 5))
        };
        self.queue_quick_edit("updateTrack", json!({"id": id, "changes": {"rating": value}}));
    }

    pub fn filter_inspector_tags(&self, query: &str) {
        self.state().borrow_mut().inspector_tag_query = query.to_owned();
        self.render_inspector(false);
    }

    pub fn form_tags(&self) -> &VecModel<TagOption> {
        &self.0.form_tags
    }

    pub fn change_inspector_tag(&self, tag: &str, add: bool) {
        let Some(id) = self.state().borrow().inspection.clone() else {
            return;
        };
        for tag in tagging::split_names(tag) {
            let serial = self.state().borrow_mut().tag_edits.start(&id, &tag, add);
            let this = self.clone();
            // Queued, so rapid clicks are all saved.
            self.queue_edit(
                "setTrackTag",
                json!({"id": id, "tag": tag, "assigned": add}),
                move |saved| {
                    this.state().borrow_mut().tag_edits.finish(serial, saved);
                    if !saved {
                        this.render_inspector(false);
                    }
                },
            );
        }
        self.render_inspector(false);
    }

    fn queue_quick_edit(&self, action: &'static str, payload: Value) {
        self.queue_edit(action, payload, |_| {});
    }

    /// `done` learns whether the edit was saved, before the catalog is read again.
    pub(super) fn queue_edit(
        &self,
        action: &'static str,
        payload: Value,
        done: impl Fn(bool) + Clone + 'static,
    ) {
        if self.0.closing.get() {
            done(false);
            return;
        }
        let this = self.clone();
        let settle = done.clone();
        if let Err(error) = self.0.jobs.submit(
            move |backend| backend.run(action, payload),
            move |result| match result {
                Ok(_) => {
                    settle(true);
                    this.refresh();
                }
                Err(error) => {
                    settle(false);
                    this.notice(&format!("{error:#}"), true);
                }
            },
        ) {
            done(false);
            self.notice(&format!("{error:#}"), true);
        }
    }

    fn edit_metadata(&self, index: usize, value: &str) {
        let Some(&(key, _, _)) = METADATA.get(index) else {
            return;
        };
        let mut state = self.state().borrow_mut();
        let Some(id) = state.inspection.clone() else {
            return;
        };
        let Some(track) = state.catalog.track(&id) else {
            return;
        };
        let previous = track[key].clone();
        let original = metadata_value(track, key);
        let saving = state.saving.contains(&id);
        let draft = state.drafts.entry(id.clone()).or_default();
        if value == original && !saving {
            draft.values.remove(key);
            draft.expected.remove(key);
        } else {
            draft.values.insert(key.to_owned(), value.to_owned());
            draft.expected.entry(key.to_owned()).or_insert(previous);
        }
        let dirty = !draft.values.is_empty();
        if !dirty {
            state.drafts.remove(&id);
        }
        state.save_at = dirty.then(|| Instant::now() + Duration::from_millis(900));
        drop(state);
        self.persist_drafts();
        // The field shows this already. The model has to agree, or undoing and
        // reverting to its old value would look like no change at all.
        if let Some(mut field) = self.0.metadata.row_data(index) {
            field.value = value.into();
            self.0.metadata.set_row_data(index, field);
        }
        if let Some(ui) = self.ui() {
            let view = ui.global::<Workspace>();
            view.set_inspector_dirty(dirty);
            view.set_inspector_error("".into());
        }
    }

    fn persist_drafts(&self) -> bool {
        let result = (|| -> Result<()> {
            let state = self.state().borrow();
            if state.drafts.is_empty() {
                match std::fs::remove_file(&self.0.draft_path) {
                    Ok(()) => (),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                    Err(error) => return Err(error.into()),
                }
            } else {
                let directory = self
                    .0
                    .draft_path
                    .parent()
                    .context("Draft directory missing")?;
                let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
                serde_json::to_writer(temporary.as_file_mut(), &state.drafts)?;
                temporary.persist(&self.0.draft_path)?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            self.notice(&format!("Could not preserve track edits. {error:#}"), true);
            return false;
        }
        true
    }

    pub fn save_metadata(&self) {
        self.save_metadata_mode(false);
    }

    pub fn save_metadata_explicit(&self) {
        self.save_metadata_mode(true);
    }

    fn save_metadata_mode(&self, explicit: bool) {
        let mut state = self.state().borrow_mut();
        state.save_at = None;
        if let Some(id) = state.inspection.clone() {
            drop(state);
            self.save_draft(id, explicit);
        }
    }

    pub fn ensure_draft_clean(&self) -> Result<()> {
        self.save_metadata();
        let state = self.state().borrow();
        ensure!(
            state.saving.is_empty(),
            "Track edits are saving. Try again in a moment."
        );
        ensure!(
            state
                .inspection
                .as_ref()
                .is_none_or(|id| !state.drafts.contains_key(id)),
            "Save or revert the current track draft in Track details before continuing."
        );
        Ok(())
    }

    pub fn revert_metadata(&self) {
        let mut state = self.state().borrow_mut();
        let Some(id) = state.inspection.clone() else {
            return;
        };
        if state.saving.contains(&id) {
            return;
        }
        state.drafts.remove(&id);
        state.save_at = None;
        drop(state);
        self.persist_drafts();
        self.inspector_error(&id, "");
        self.render_inspector(true);
    }

    fn save_draft(&self, id: String, explicit: bool) {
        let mut state = self.state().borrow_mut();
        let Some(draft) = state.drafts.get(&id).cloned() else {
            return;
        };
        if draft.values.is_empty() || state.saving.contains(&id) {
            return;
        }
        let changes = match draft
            .values
            .iter()
            .map(|(key, value)| metadata_change(key, value).map(|value| (key.clone(), value)))
            .collect::<Result<Map<_, _>>>()
        {
            Ok(changes) => changes,
            Err(error) => {
                drop(state);
                self.inspector_error(&id, &format!("{error:#}"));
                return;
            }
        };
        state.saving.insert(id.clone());
        drop(state);
        let payload = if explicit {
            json!({"id": id, "changes": changes})
        } else {
            json!({"id": id, "changes": changes, "expected": draft.expected})
        };
        let this = self.clone();
        let lookup = id.clone();
        if let Err(error) = self.0.jobs.submit(
            move |backend| backend.run("updateTrack", payload),
            move |result| {
                let mut state = this.state().borrow_mut();
                state.saving.remove(&lookup);
                match result {
                    Ok(track) => {
                        if let Some(&index) = state.catalog.index.get(&lookup) {
                            state.catalog.tracks[index] = track.clone();
                            state.catalog.search.borrow_mut().remove(&lookup);
                        }
                        if let Some(current) = state.drafts.get_mut(&lookup) {
                            for (key, value) in draft.values {
                                if current.values.get(&key) == Some(&value) {
                                    current.values.remove(&key);
                                    current.expected.remove(&key);
                                } else if current.values.contains_key(&key) {
                                    current.expected.insert(key.clone(), track[&key].clone());
                                }
                            }
                            if current.values.is_empty() {
                                state.drafts.remove(&lookup);
                            }
                        }
                        let remaining = state.drafts.contains_key(&lookup);
                        drop(state);
                        this.persist_drafts();
                        this.inspector_error(&lookup, "");
                        this.render_tracks();
                        this.render_inspector(true);
                        if remaining && !this.0.closing.get() {
                            this.save_draft(lookup, false);
                        }
                        this.refresh();
                    }
                    Err(error) => {
                        drop(state);
                        this.inspector_error(&lookup, &format!("{error:#}"));
                    }
                }
            },
        ) {
            self.state().borrow_mut().saving.remove(&id);
            self.inspector_error(&id, &format!("{error:#}"));
        }
    }

    fn inspector_error(&self, id: &str, error: &str) {
        if let Some(ui) = self.ui() {
            let view = ui.global::<Workspace>();
            if view.get_inspector_id() == id {
                view.set_inspector_error(error.into());
            } else if !error.is_empty() {
                self.notice(error, true);
            }
        }
    }

    pub fn run_action(
        &self,
        action: &'static str,
        payload: Value,
        done: impl FnOnce(Result<Value>) + 'static,
    ) {
        self.work(move |backend| backend.run(action, payload), done);
    }

    pub fn work(
        &self,
        task: impl FnOnce(&Backend) -> Result<Value> + Send + 'static,
        done: impl FnOnce(Result<Value>) + 'static,
    ) {
        if self.0.closing.get() {
            return;
        }
        let Some(ui) = self.ui() else {
            return;
        };
        if ui.global::<Workspace>().get_busy() {
            self.notice("Wait for the current library action to finish.", false);
            return;
        }
        ui.global::<Workspace>().set_busy(true);
        let this = self.clone();
        if let Err(error) = self.0.jobs.submit(task, move |result| {
            if let Some(ui) = this.ui() {
                ui.global::<Workspace>().set_busy(false);
            }
            done(result);
        }) {
            ui.global::<Workspace>().set_busy(false);
            self.notice(&format!("{error:#}"), true);
        }
    }

    fn schedule_analysis(&self) {
        let mut state = self.state().borrow_mut();
        if state.analysis_running
            || state.analysis_paused
            || state.manual_analysis.is_some()
            || !state.ready
        {
            return;
        }
        // Prioritize currently loaded deck track in auto-analysis (legacy parity: app.js:512-513).
        let playing_id = self
            .ui()
            .map(|ui| ui.global::<Deck>().get_track_id().to_string())
            .filter(|id| !id.is_empty());
        let next_candidate = if let Some(ref pid) = playing_id {
            state
                .analysis_candidates
                .iter()
                .position(|(cid, _)| cid == pid)
                .and_then(|pos| state.analysis_candidates.remove(pos))
                .or_else(|| state.analysis_candidates.pop_front())
        } else {
            state.analysis_candidates.pop_front()
        };
        let (id, title, phrases) = match next_candidate {
            Some((id, title)) => (id, title, false),
            None => {
                let Some((id, title)) = state.phrase_candidates.pop_front() else {
                    return;
                };
                (id, title, true)
            }
        };
        state.analysis_running = true;
        if !phrases {
            state.analysis_attempted.insert(id.clone());
        }
        drop(state);
        let is_deck = playing_id.as_deref() == Some(id.as_str());
        if is_deck && let Some(ui) = self.ui() {
            ui.global::<Deck>().set_analyzing(true);
        }
        let label = if phrases { "Analyzing phrases in" } else { "Analyzing" };
        self.set_analysis_status(&format!("{label} {title}"));
        let this = self.clone();
        let finished_id = id.clone();
        let queued = self.0.analysis.submit(
            move |backend| {
                if phrases {
                    if backend.run("phraseBackgroundSettings", json!({}))?["enabled"] != true {
                        return Ok(Value::Null);
                    }
                    let payload = json!({"id": id});
                    if !backend.run("getPhraseMap", payload.clone())?["map"].is_null() {
                        return Ok(Value::Null);
                    }
                    return backend.run("analyzePhraseMap", payload);
                }
                backend.run("analyzeTrack", json!({"id": id, "background": true}))
            },
            move |result| {
                if let Some(ui) = this.ui()
                    && ui.global::<Deck>().get_track_id() == finished_id.as_str()
                {
                    ui.global::<Deck>().set_analyzing(false);
                    if phrases && result.is_ok() {
                        ui.global::<Deck>().invoke_reload_phrases();
                    }
                }
                let mut state = this.state().borrow_mut();
                state.analysis_running = false;
                match result {
                    Err(error) => state.analysis_failures.push(AnalysisFailure {
                        id: finished_id.clone(),
                        label: if phrases {
                            format!("{title} · Phrases: {error:#}")
                        } else {
                            format!("{title} · {error:#}")
                        },
                        reanalyze: Vec::new(),
                        missing_key: false,
                        phrases,
                        energy: false,
                        vibe: false,
                    }),
                    Ok(value) if value["keyError"].is_string() => {
                        state.analysis_failures.push(AnalysisFailure {
                            id: finished_id.clone(),
                            label: format!("{title} · {}", string(&value, "keyError")),
                            reanalyze: vec!["key".into()],
                            missing_key: true,
                            phrases: false,
                            energy: false,
                            vibe: false,
                        });
                    }
                    _ => {}
                }
                if state.analysis_failures.len() > 50 {
                    let excess = state.analysis_failures.len() - 50;
                    state.analysis_failures.drain(..excess);
                }
                let status = if state.analysis_paused {
                    "Analysis paused"
                } else if state.analysis_failures.is_empty() {
                    ""
                } else {
                    "Analysis completed with issues"
                };
                drop(state);
                if !phrases {
                    this.table().waves.invalidate([finished_id.as_str()]);
                    if let Some(playback) = this.playback() {
                        playback.reload_waveform(std::slice::from_ref(&finished_id));
                    }
                }
                this.set_analysis_status(status);
                this.publish_activity();
                this.refresh();
            },
        );
        if let Err(error) = queued {
            self.state().borrow_mut().analysis_running = false;
            self.notice(&format!("{error:#}"), true);
        }
    }

    pub fn run_analysis(&self, ids: Vec<String>, again: Vec<String>, missing_key: bool) {
        let mut state = self.state().borrow_mut();
        if state.manual_analysis.is_some() {
            drop(state);
            self.notice("A track analysis is already running.", true);
            return;
        }
        let targets = ids
            .into_iter()
            .filter_map(|id| {
                state
                    .catalog
                    .track(&id)
                    .map(|track| {
                        let unseen = track["hasPeaks"] != true || track["waveformVersion"] != 1;
                        (id, title(track).to_owned(), fields_for(track, &again), unseen)
                    })
            })
            .collect::<Vec<_>>();
        let count = targets.len();
        if count == 0 {
            drop(state);
            self.notice("No tracks need this analysis.", false);
            return;
        }
        let progress = Arc::new(AnalysisProgress {
            total: count,
            done: AtomicUsize::new(0),
            cancel: AtomicBool::new(false),
            ended: Mutex::new(false),
            energy: false,
            vibe: false,
        });
        state.manual_analysis = Some(Arc::clone(&progress));
        drop(state);
        if let Some(ui) = self.ui() {
            ui.global::<Workspace>().set_manual_analysis(true);
        }
        self.set_analysis_status(&format!("Analyzing · 0 of {count} tracks"));
        let this = self.clone();
        let running = progress.clone();
        let analyzed: Vec<String> = targets.iter().map(|(id, ..)| id.clone()).collect();
        let queued = self.0.analysis.submit(move |backend| {
            let mut failed = Vec::new();
            let mut unresolved = 0;
            let mut preserved_grids = 0;
            for (id, name, fields, unseen) in targets {
                if running.cancel.load(Ordering::Relaxed) { break; }
                // Detecting only the key never reads the waveform, so that takes its own pass.
                if fields == ["key"] && unseen
                    && let Err(error) = backend.run("analyzeTrack", json!({"id":id, "recordUndo":true}))
                {
                    failed.push(json!({"id": id, "label": format!("{name} · {error:#}")}));
                    running.done.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                let mut payload = json!({"id":id, "recordUndo":true});
                if missing_key { payload["missingKeyOnly"] = json!(true); }
                else if !fields.is_empty() { payload["reanalyze"] = json!(fields); }
                match backend.run("analyzeTrack", payload) {
                    Err(error) => failed.push(json!({"id": id, "label": format!("{name} · {error:#}")})),
                    Ok(result) if result["keyError"].is_string() => failed.push(json!({"id": id, "label": format!("{name} · {}", string(&result, "keyError"))})),
                    Ok(result) if result["gridPreserved"] == true => preserved_grids += 1,
                    Ok(result) if !array(&result["unresolved"]).is_empty() => unresolved += 1,
                    _ => {}
                }
                running.done.fetch_add(1, Ordering::Relaxed);
            }
            Ok(json!({"failed":failed,"unresolved":unresolved,"preservedGrids":preserved_grids}))
        }, move |result| {
            let mut state = this.state().borrow_mut();
            state.manual_analysis = None;
            let done = progress.done.load(Ordering::Relaxed);
            let (status, error) = match result {
                Ok(value) => {
                    let failed = array(&value["failed"]);
                    let unresolved = value["unresolved"].as_u64().unwrap_or_default();
                    let preserved = value["preservedGrids"].as_u64().unwrap_or_default();
                    for item in failed {
                        state.analysis_failures.push(AnalysisFailure {
                            id: string(item, "id").to_owned(),
                            label: string(item, "label").to_owned(),
                            reanalyze: again.clone(),
                            missing_key,
                            phrases: false,
                            energy: false,
                            vibe: false,
                        });
                    }
                    if state.analysis_failures.len() > 50 {
                        let excess = state.analysis_failures.len() - 50;
                        state.analysis_failures.drain(..excess);
                    }
                    let verb = if progress.cancel.load(Ordering::Relaxed) && done < count { "Stopped" } else { "Finished" };
                    let mut status = format!("{verb} · {done} of {count} processed · {} failed · {unresolved} unresolved", failed.len());
                    if preserved > 0 {
                        status.push_str(&format!(" · Saved grids kept {preserved}"));
                    }
                    (status, !failed.is_empty())
                }
                Err(failure) => (format!("{failure:#}"), true)
            };
            drop(state);
            this.table().waves.invalidate(analyzed.iter().map(String::as_str));
            if let Some(playback) = this.playback() { playback.reload_waveform(&analyzed); }
            if let Some(ui) = this.ui() { ui.global::<Workspace>().set_manual_analysis(false); }
            this.set_analysis_status(&status);
            this.publish_activity();
            this.notice(&status, error);
            this.refresh_again();
            this.retry_estimates(progress.cancel.load(Ordering::Relaxed));
            this.retry_vibes(progress.cancel.load(Ordering::Relaxed));
        });
        if let Err(error) = queued {
            self.state().borrow_mut().manual_analysis = None;
            if let Some(ui) = self.ui() {
                ui.global::<Workspace>().set_manual_analysis(false);
            }
            self.notice(&format!("{error:#}"), true);
        }
    }

    pub fn stop_analysis(&self) {
        let mut state = self.state().borrow_mut();
        if let Some(job) = &state.manual_analysis {
            job.cancel.store(true, Ordering::Relaxed);
            if job.energy || job.vibe {
                let job = Arc::clone(job);
                drop(state);
                self.cancel_estimates(job);
                return;
            }
        }
        // Stopping analysis also pauses background auto-analysis (legacy parity: app.js:5169-5172).
        state.analysis_paused = true;
        drop(state);
        self.publish_activity();
    }

    pub fn set_analysis_status(&self, status: &str) {
        if let Some(ui) = self.ui() {
            ui.global::<Workspace>().set_analysis_status(status.into());
        }
        self.publish_activity();
    }

    pub fn publish_activity(&self) {
        let Some(ui) = self.ui() else {
            return;
        };
        let state = self.state().borrow();
        let view = ui.global::<Workspace>();
        view.set_activity_running(state.analysis_running || state.manual_analysis.is_some() || self.vibes().downloading());
        view.set_activity_pending((state.analysis_candidates.len() + state.phrase_candidates.len()) as i32);
        view.set_activity_errors(state.analysis_failures.len() as i32);
        view.set_activity_failures(refill(
            view.get_activity_failures(),
            state
                .analysis_failures
                .iter()
                .rev()
                .map(|f| f.label.as_str().into())
                .collect(),
        ));
    }

    pub fn retry_failure(&self, rev_index: usize) {
        let failure = {
            let mut state = self.state().borrow_mut();
            let len = state.analysis_failures.len();
            if rev_index >= len {
                return;
            }
            let index = len - 1 - rev_index;
            if state.manual_analysis.is_some() && !state.analysis_failures[index].phrases {
                drop(state);
                self.notice(WAIT_TO_RETRY, false);
                return;
            }
            state.analysis_failures.remove(index)
        };
        if failure.phrases {
            self.retry_phrase(failure.id);
            return;
        }
        self.publish_activity();
        if failure.energy {
            self.run_estimates(vec![failure.id], true);
        } else if failure.vibe {
            self.retry_vibe(failure.id);
        } else if failure.missing_key {
            self.analyze_missing_keys(vec![failure.id]);
        } else {
            self.analyze_selection(vec![failure.id], failure.reanalyze);
        }
    }

    fn retry_phrase(&self, id: String) {
        let mut state = self.state().borrow_mut();
        let name = state.catalog.track(&id).map(title).unwrap_or("Track").to_owned();
        if !state.phrase_candidates.iter().any(|(queued, _)| queued == &id) {
            state.phrase_candidates.push_front((id, name));
        }
        state.analysis_paused = false;
        drop(state);
        self.publish_activity();
    }

    pub fn retry_analysis(&self) {
        let failures = {
            let mut state = self.state().borrow_mut();
            if state.manual_analysis.is_some() {
                drop(state);
                self.notice(WAIT_TO_RETRY, false);
                return;
            }
            let prev = std::mem::take(&mut state.analysis_failures);
            state.analysis_attempted.clear();
            state.analysis_candidates = analysis_candidates(&state);
            state.analysis_paused = false;
            prev
        };
        self.set_analysis_status("");
        self.publish_activity();
        let mut retry_ids = Vec::new();
        for failure in failures {
            if failure.phrases {
                self.retry_phrase(failure.id);
            } else if failure.energy {
                self.energy().retry_later(failure);
            } else if failure.vibe {
                self.vibes().retry_later(failure.id);
            } else {
                retry_ids.push(failure.id);
            }
        }
        if !retry_ids.is_empty() {
            self.analyze_selection(retry_ids, Vec::new());
        }
        self.retry_estimates(false);
        self.retry_vibes(false);
    }

    pub fn drag_state(&self, active: bool) {
        if let Some(ui) = self.ui() {
            let workspace = ui.global::<Workspace>();
            workspace.set_dragging(
                active
                    && !ui.global::<Workflows>().get_open()
                    && !ui.global::<super::TableLayout>().get_editor_open()
                    && !ui.global::<super::SpectrogramState>().get_open()
                    && workspace.get_form_title().is_empty(),
            );
            if !active {
                workspace.set_file_drop_target("".into());
                workspace.set_drop_target_label("Drop to import music".into());
            }
        }
    }

    pub fn dropped_file(&self, path: PathBuf, playlist: Option<String>) {
        self.0.dropped.borrow_mut().push(path);
        let weak = Rc::downgrade(&self.0);
        self.0.drop_timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(120),
            move || {
                if let Some(inner) = weak.upgrade() {
                    let paths = inner.dropped.take();
                    Self(inner).import_into(paths, playlist.clone());
                }
            },
        );
    }

    pub fn finish(&self) {
        // Called when the window closes and again when the app ends.
        if self.0.closing.get() {
            return;
        }
        self.finish_set_edits();
        self.0.closing.set(true);
        let ids = self
            .state()
            .borrow()
            .drafts
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        for id in ids {
            self.save_draft(id, false);
        }
        if let Some(playback) = self.playback() {
            playback.finish();
        }
        self.0.vibes.finish();
        self.end_vibes();
        self.0.jobs.finish();
    }

    #[cfg(debug_assertions)]
    pub fn run_scale(&self, ui: &MainWindow, directory: &Path) -> Result<()> {
        super::actions::run_scale(self, ui, directory)
    }

    #[cfg(debug_assertions)]
    pub fn run_playback(&self, ui: &MainWindow, directory: &Path) -> Result<()> {
        super::actions::run_playback(self, ui, directory)
    }

    #[cfg(debug_assertions)]
    pub fn run_smoke(&self, ui: &MainWindow, parts: super::actions::Parts) -> Result<()> {
        super::actions::run_smoke(self, ui, self.0.backend.clone(), parts)
    }
}

fn format_specs(data: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(codec) = data["codec"].as_str() {
        parts.push(codec.to_owned());
    }
    if let Some(rate) = data["sampleRate"].as_f64() {
        parts.push(format!("{} kHz", rate / 1000.0));
    }
    if let Some(depth) = data["bitDepth"].as_u64() {
        parts.push(format!("{depth}-bit"));
    }
    if let Some(rate) = data["bitrateKbps"].as_u64() {
        parts.push(format!("{rate} kbps"));
    }
    if parts.is_empty() {
        "Audio specs unavailable".into()
    } else {
        parts.join(" · ")
    }
}

fn import_legacy_drafts(directory: &Path, drafts: &mut HashMap<String, Draft>) -> bool {
    use sha2::{Digest, Sha256};

    if directory.join(".slint-drafts-migrated").exists() {
        return false;
    }
    let scope = Sha256::digest(directory.as_os_str().as_encoded_bytes());
    let prefix = format!("openlib.metadataDraft.v1.{scope:x}.");
    for (key, raw) in super::legacy_storage::read(&prefix) {
        let Some(id) = key.strip_prefix(&prefix).filter(|id| !id.is_empty()) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if value["trackId"] != id {
            continue;
        }
        if let Ok(mut draft) = serde_json::from_value::<Draft>(value) {
            draft
                .values
                .retain(|key, _| METADATA.iter().any(|&(field, _, _)| field == key));
            draft
                .expected
                .retain(|key, _| draft.values.contains_key(key));
            if !draft.values.is_empty() {
                drafts.entry(id.to_owned()).or_insert(draft);
            }
        }
    }
    true
}

fn analysis_candidates(state: &State) -> VecDeque<(String, String)> {
    state
        .catalog
        .tracks
        .iter()
        .filter(|track| {
            track["archived"] != true
                && track["missing"] != true
                && (track["hasPeaks"] != true || track["waveformVersion"] != 1)
                && !state.analysis_attempted.contains(string(track, "id"))
        })
        .map(|track| (string(track, "id").into(), title(track).into()))
        .collect()
}

fn add_playlists(state: &State, parent: &str, depth: i32, items: &mut Vec<NavigationRow>) {
    let mut playlists: Vec<_> = state
        .catalog
        .playlists
        .iter()
        .filter(|item| string(item, "parentId") == parent)
        .collect();
    playlists.sort_by_cached_key(|item| (item["favorite"] != true, fold(string(item, "name"))));
    for playlist in playlists {
        let identifier = string(playlist, "id");
        let id = format!("playlist:{identifier}");
        let folder = playlist["isFolder"] == true;
        let expanded = !state.collapsed.contains(&id);
        items.push(NavigationRow {
            selected: state.view == id,
            id: id.into(),
            name: string(playlist, "name").into(),
            depth,
            kind: if folder {
                "folder"
            } else if manual(playlist) {
                "playlist"
            } else {
                "smart"
            }
            .into(),
            count: if folder {
                "".into()
            } else {
                count_label(array(&playlist["trackIds"]).len())
            },
            expanded,
            alert: false,
        });
        if folder && expanded && depth < 64 {
            add_playlists(state, identifier, depth + 1, items);
        }
    }
}

pub(super) fn make_row(track: &Value, selected: bool) -> TrackRow {
    let rating_val = track["rating"]
        .as_f64()
        .filter(|r| *r > 0.0)
        .map_or(0, |r| r.round().clamp(0.0, 5.0) as i32);
    let rating_str = if rating_val > 0 {
        format!(
            "{}{}",
            "★".repeat(rating_val as usize),
            "☆".repeat((5 - rating_val) as usize)
        )
    } else {
        String::new()
    };
    let bpm_str = track["bpm"]
        .as_f64()
        .filter(|b| *b > 0.0)
        .map_or_else(
            || "—".to_owned(),
            |bpm| {
                let rounded = (bpm * 10.0).round() / 10.0;
                if (rounded - rounded.round()).abs() < 0.05 {
                    format!("{}", rounded.round() as i64)
                } else {
                    format!("{rounded:.1}")
                }
            },
        );
    TrackRow {
        id: string(track, "id").into(),
        title: title(track).into(),
        artist: artist(track).into(),
        bpm: bpm_str.into(),
        key: match string(track, "key") {
            "" => "—".into(),
            key => super::tint::key_code(key).into(),
        },
        duration: clock(track["duration"].as_f64(), false).into(),
        genre: string(track, "genre").into(),
        rating: rating_str.into(),
        rating_value: rating_val,
        selected,
        missing: track["missing"] == true,
        incoming: track["incoming"] == true,
        analyzed: track["hasPeaks"] == true,
        cue_count: array(&track["cues"]).len() as i32,
        ..Default::default()
    }
}

fn format_total_duration(seconds: f64) -> String {
    let total = seconds.round().max(0.0) as u64;
    if total == 0 {
        return String::new();
    }
    let hours = total / 3600;
    let mins = (total % 3600) / 60;
    if hours > 0 {
        format!("{hours}h {mins:02}m")
    } else if mins > 0 {
        format!("{mins}m")
    } else {
        format!("{total}s")
    }
}

fn view_label(view: &str) -> &'static str {
    match view {
        "incoming" => "Incoming",
        "missing" => "Missing files",
        "history" => "Play history",
        "archive" => "Archive",
        "sets" => "Sets",
        "last-import" => "Last import",
        _ => "All tracks",
    }
}

fn count_label(count: usize) -> SharedString {
    if count == 0 {
        "".into()
    } else {
        thousands(count).into()
    }
}

/// "2,418"
fn thousands(count: usize) -> String {
    let digits = count.to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

pub(super) fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    Rc::new(VecModel::from(items)).into()
}

/// Like `model`, but changes the rows of `current` in place. A new model builds every row anew,
/// and the keyboard goes with the row it was on.
pub(super) fn refill<T: Clone + PartialEq + 'static>(
    current: ModelRc<T>,
    items: Vec<T>,
) -> ModelRc<T> {
    let Some(rows) = current.as_any().downcast_ref::<VecModel<T>>() else {
        return model(items);
    };
    while rows.row_count() > items.len() {
        rows.remove(rows.row_count() - 1);
    }
    for (index, item) in items.into_iter().enumerate() {
        if index >= rows.row_count() {
            rows.push(item);
        } else if rows.row_data(index).as_ref() != Some(&item) {
            rows.set_row_data(index, item);
        }
    }
    current
}

pub(super) fn text_field(label: &str, value: &str, placeholder: &str) -> EditorField {
    EditorField {
        label: label.into(),
        value: value.into(),
        placeholder: placeholder.into(),
        ..Default::default()
    }
}

pub(super) fn choice_field(label: &str, value: &str, options: Vec<String>) -> EditorField {
    let index = options
        .iter()
        .position(|option| option == value)
        .unwrap_or(0);
    EditorField {
        label: label.into(),
        value: options.get(index).map_or("", String::as_str).into(),
        option_index: index as i32,
        options: model(options.into_iter().map(Into::into).collect()),
        ..Default::default()
    }
}

pub(super) fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

pub(super) fn string<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or_default()
}

pub(super) fn fold(text: &str) -> String {
    use unicode_casefold::UnicodeCaseFold;
    use unicode_normalization::UnicodeNormalization;
    // Most titles. A sort folds every one of them.
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    text.nfkc().case_fold().collect()
}

pub(super) fn title(track: &Value) -> &str {
    track["title"]
        .as_str()
        .filter(|value| !value.is_empty())
        .unwrap_or("Untitled track")
}

fn artist(track: &Value) -> &str {
    track["artist"]
        .as_str()
        .filter(|value| !value.is_empty())
        .unwrap_or("Unknown artist")
}

pub(super) fn tags(track: &Value) -> String {
    array(&track["tags"])
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn shown(value: &Value) -> String {
    value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_number().map(ToString::to_string))
        .unwrap_or_default()
}

fn metadata_value(track: &Value, key: &str) -> String {
    if key == "tags" {
        tags(track)
    } else {
        shown(&track[key])
    }
}

pub(super) fn metadata_change(key: &str, value: &str) -> Result<Value> {
    let value = value.trim();
    Ok(match key {
        "title" => {
            ensure!(!value.is_empty(), "Enter a track title.");
            json!(value)
        }
        "bpm" if value.is_empty() => Value::Null,
        "bpm" => {
            let bpm: f64 = value.parse().context("Enter a number for BPM.")?;
            ensure!(
                (1.0..=999.0).contains(&bpm),
                "BPM must be between 1 and 999."
            );
            json!(bpm)
        }
        "rating" if value.is_empty() => Value::Null,
        "rating" => {
            let stars: u8 = value.parse().context("Enter a whole number for rating.")?;
            ensure!((1..=5).contains(&stars), "Rating must be between 1 and 5.");
            json!(stars)
        }
        "tags" => json!(
            value
                .split(',')
                .map(str::trim)
                .filter(|tag| !tag.is_empty())
                .collect::<Vec<_>>()
        ),
        _ => json!(value),
    })
}

pub(super) fn manual(playlist: &Value) -> bool {
    playlist["isFolder"] != true && playlist["smartRules"].is_null()
}

fn clock(seconds: Option<f64>, detailed: bool) -> String {
    let Some(seconds) = seconds.filter(|seconds| seconds.is_finite() && *seconds >= 0.0) else {
        return "—".into();
    };
    let ms = (seconds * 1000.0).round() as u64;
    let (minutes, seconds) = (ms / 60_000, (ms / 1000) % 60);
    if detailed {
        format!("{minutes}:{seconds:02}.{:03}", ms % 1000)
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_suggestions_go_by_is_noticed() {
        let track = json!({"id": "a", "energyLevel": 7, "energySource": "estimate",
            "addedAt": "2026-06-01T12:00:00Z", "cues": []});
        let list = json!({"id": "p", "name": "Peak", "trackIds": ["a"], "smartRules": null});
        let catalog = |field: &str, value: Value| {
            let mut track = track.clone();
            track[field] = value;
            Catalog::new(&json!({"tracks": [track]})).mixing_facts()
        };
        let before = catalog("id", json!("a"));
        assert_eq!(before, catalog("cues", json!([1])));
        assert_ne!(before, catalog("energySource", json!("manual")));
        assert_ne!(before, catalog("addedAt", json!("2026-06-02T12:00:00Z")));
        assert_ne!(before, catalog("vibes", json!(["dark"])));

        let named = |name: &str| {
            let vibe = json!({"id": "custom:1", "name": name});
            Catalog::new(&json!({"tracks": [track], "customVibes": {"vibes": [vibe]}})).mixing_facts()
        };
        assert_ne!(named("Warehouse"), named("Basement"));

        let playlist = |field: &str, value: Value| {
            let mut list = list.clone();
            list[field] = value;
            Catalog::new(&json!({"playlists": [list]})).playlist_facts("p")
        };
        let before = playlist("id", json!("p"));
        assert_eq!(before, playlist("favorite", json!(true)));
        assert_ne!(before, playlist("trackIds", json!([])));
        assert_ne!(before, playlist("name", json!("Late")));
        assert_ne!(before, playlist("id", json!("other")), "it is gone");
    }

    /// `cargo test --release --bin openlib -- --ignored --nocapture facts_of_ten_thousand`
    #[test]
    #[ignore = "timing on a large library"]
    fn facts_of_ten_thousand_tracks() {
        let id = |index: usize| format!("{index:032x}");
        let tracks: Vec<_> = (0..10_000)
            .map(|index| {
                json!({"id": id(index), "title": format!("Some title {index}"),
                    "artist": format!("Artist {}", index % 3000), "album": "Album", "genre": "House",
                    "tags": ["Peak", "Vocal"], "bpm": 124.5, "key": "8A", "energyLevel": 7,
                    "energySource": "estimate", "rating": 4, "duration": 301.5, "comment": "",
                    "addedAt": "2026-06-01T12:00:00Z", "archived": false, "incoming": false,
                    "missing": false, "cues": [], "hasPeaks": true, "path": "/Music/track.wav",
                    "beatgrid": null, "waveformVersion": 3, "size": 1, "playCount": 0})
            })
            .collect();
        let members: Vec<_> = (0..10_000).map(id).collect();
        let list = json!({"id": "p", "name": "All", "trackIds": members});
        let catalog = Catalog::new(&json!({"tracks": tracks, "playlists": [list]}));
        let timed = |name: &str, run: &dyn Fn() -> u64| {
            let mut times: Vec<_> = (0..51)
                .map(|_| {
                    let start = Instant::now();
                    std::hint::black_box(run());
                    start.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            times.sort_by(f64::total_cmp);
            println!("{name}: median {:.2} ms, slowest {:.2} ms", times[25], times[50]);
        };
        timed("tracks", &|| catalog.mixing_facts());
        timed("a playlist of all", &|| catalog.playlist_facts("p"));
    }

    #[test]
    fn large_counts_are_grouped() {
        assert_eq!(
            [7, 999, 2418, 1_000_000].map(super::thousands),
            ["7", "999", "2,418", "1,000,000"]
        );
    }

    #[test]
    fn refilling_changes_only_the_rows_that_differ() {
        let rows = model(vec![1, 2, 3]);
        for items in [vec![1, 5], vec![], vec![7, 8, 9, 10]] {
            let refilled = refill(rows.clone(), items.clone());
            assert!(refilled == rows, "The rows were built anew.");
            assert_eq!(refilled.iter().collect::<Vec<_>>(), items);
        }
        // A model made in Slint cannot be changed in place.
        assert_eq!(refill(ModelRc::default(), vec![1]).iter().collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn the_energy_filter_takes_a_range_and_what_is_missing() {
        let levels = [
            json!({"energyLevel": 3}),
            json!({"energyLevel": 7}),
            json!({"energyLevel": null}),
            json!({}),
        ];
        let shown = |filters: Filters| levels.each_ref().map(|track| filters.includes(track));
        let range = |energy_min, energy_max| Filters {
            energy_min,
            energy_max,
            ..Default::default()
        };
        assert_eq!(shown(range(None, None)), [true; 4]);
        assert_eq!(shown(range(Some(4), None)), [false, true, false, false]);
        assert_eq!(shown(range(None, Some(3))), [true, false, false, false]);
        assert_eq!(shown(range(Some(3), Some(7))), [true, true, false, false]);
        assert_eq!(range(Some(3), Some(7)).count(), 2);
        let missing = Filters {
            missing: "energyLevel".into(),
            ..Default::default()
        };
        assert_eq!(shown(missing), [false, false, true, true]);
    }

    #[test]
    fn the_rating_filter_takes_a_range_and_never_an_unrated_track() {
        let tracks = [json!({"rating": 2}), json!({"rating": 5}), json!({"rating": null}), json!({"rating": 0})];
        let shown = |rating, rating_max| {
            let filters = Filters { rating, rating_max, ..Default::default() };
            tracks.each_ref().map(|track| filters.includes(track))
        };
        assert_eq!(shown(None, None), [true; 4]);
        assert_eq!(shown(Some(4), None), [false, true, false, false]);
        assert_eq!(shown(None, Some(3)), [true, false, false, false]);
        assert_eq!(shown(Some(2), Some(2)), [true, false, false, false]);
    }

    #[test]
    fn reviewing_says_what_it_is_about() {
        let tracks: Vec<_> = (0..4)
            .map(|id| json!({"id": id.to_string(), "incoming": id != 3}))
            .collect();
        let mut state = State::new(HashMap::new());
        state.catalog = Catalog::new(&json!({"tracks": tracks}));
        state.view = "incoming".into();
        let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        state.visible = ids(&["0", "1", "2"]);
        assert_eq!(state.review().label(), "Mark all 3 reviewed");
        state.visible = ids(&["1"]);
        assert_eq!(state.review().label(), "Mark 1 shown reviewed");
        state.selected = ids(&["1", "2"]).into_iter().collect();
        assert_eq!((state.review().label(), state.review().ids), ("Mark 2 reviewed, 1 hidden".into(), ids(&["1", "2"])));
        // Nothing shows, and the selection is still there.
        state.visible.clear();
        assert_eq!(state.review().label(), "Mark 2 reviewed, 2 hidden");
        state.selected.clear();
        assert_eq!(state.review().label(), "");
        state.selected = ids(&["1", "2"]).into_iter().collect();
        state.visible = ids(&["0", "1", "2"]);
        assert_eq!(state.review().label(), "Mark 2 reviewed");
        state.view = "library".into();
        assert!(state.review().ids.is_empty());
    }

    #[test]
    fn what_was_reviewed_leaves_the_selection() {
        let mut state = State::new(HashMap::new());
        let catalog = |incoming: &[bool]| {
            let track = |(id, new): (usize, &bool)| json!({"id": id.to_string(), "incoming": new});
            Catalog::new(&json!({"tracks": incoming.iter().enumerate().map(track).collect::<Vec<_>>()}))
        };
        state.catalog = catalog(&[true, true, true, true]);
        state.view = "incoming".into();
        state.visible = vec!["0".into(), "2".into(), "3".into()];
        state.selected = HashSet::from(["0".to_owned(), "1".to_owned()]);
        // A filter hides one of them.
        state.keep_selection();
        assert_eq!(state.selected.len(), 2);
        assert_eq!(state.review_selected(), ["0", "1"]);
        state.catalog = catalog(&[false, false, true, true]);
        state.visible = vec!["2".into(), "3".into()];
        state.keep_selection();
        assert!(state.selected.is_empty());
        // The bar's button never means the others, the one above the table does.
        assert!(state.review_selected().is_empty());
        assert_eq!(state.review().ids, ["2", "3"]);
    }

    #[test]
    fn reviewing_a_large_selection_is_quick() {
        let tracks: Vec<_> = (0..30_000).map(|id| json!({"id": format!("track-{id}"), "incoming": true})).collect();
        let mut state = State::new(HashMap::new());
        state.catalog = Catalog::new(&json!({"tracks": tracks}));
        state.view = "incoming".into();
        let ids: Vec<_> = (0..30_000).map(|id| format!("track-{id}")).collect();
        state.visible = ids[..15_000].to_vec();
        state.selected = ids.into_iter().collect();
        let begun = Instant::now();
        assert_eq!(state.review().label(), "Mark 30,000 reviewed, 15,000 hidden");
        // Looking through the rows for each of them takes many seconds.
        assert!(begun.elapsed() < Duration::from_secs(2), "{:?}", begun.elapsed());
    }
}
