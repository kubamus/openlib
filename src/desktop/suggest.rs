//! The Matches tab: which of the user's tracks go after a track, or fit a slot of the open set,
//! and why. See `ui/suggest.slint`.
//!
//! What shows is always one answer of the library, with the place it was for. A changed rule or
//! another selected track asks again, and the old rows stay until the new ones are here.

pub(super) mod vibes;
mod words;

use std::{
    cell::{Cell, RefCell, RefMut},
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};

use anyhow::Result;
use openlib::{library::MAX_SLOTS, wheel_position};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, Timer, TimerMode, VecModel};

use super::{
    Deck, Focus, MainWindow, Sets as SetsView, Suggest as View, SuggestList, SuggestLoosen,
    SuggestRow, TagOption,
    suggest_options::{CUSTOM, KEYS, List, SuggestOptions, Typed, accepted_keys},
    transition::{Goal, Opening},
    workspace::{Controller, array, fold, model, refill, string},
};
use vibes::Own;
use words::Loosen;
pub(super) use words::{reason_text, row as match_row};

/// Rows asked for at once, and how close to the end the view comes before there are more.
const PAGE: usize = 60;
const AHEAD: usize = 20;
/// The library gives no more at once.
const MOST_ROWS: usize = 200;
/// Rows whose covers are kept ready, from the first one in view.
const ROWS_WITH_COVERS: usize = 16;
/// Between a changed rule, or a typed letter, and asking.
const PAUSE: Duration = Duration::from_millis(120);
const TYPING: Duration = Duration::from_millis(450);
/// Longer than this and the old rows are dimmed.
const SLOW: Duration = Duration::from_millis(300);
const NO_ROOM: &str = "This set has no room for another slot.";

const LISTS: [(List, &str, &str); 4] = [
    (List::PreferGenres, "Genres", "None"),
    (List::PreferTags, "Tags", "None"),
    (List::Genres, "Genres", "Any"),
    (List::Tags, "Tags", "Any"),
];

#[derive(Default)]
pub(super) struct Suggestions {
    /// Only while the tab shows.
    open: RefCell<Option<Sheet>>,
    aim: RefCell<Aim>,
    rows: Rc<VecModel<SuggestRow>>,
    lists: [Rc<VecModel<TagOption>>; 4],
    /// The newest question, so a late answer does not cover a newer one.
    asked: Cell<u64>,
    /// The library has a question to answer, and there is another one after it.
    waiting: Cell<bool>,
    again: Cell<bool>,
    surprise: Cell<bool>,
    more: Cell<bool>,
    /// The newest edit from here, so one the tab has moved on from no longer moves it.
    edits: Cell<u64>,
    pause: Timer,
    slow: Timer,
    /// The preset used last, for as long as the app runs.
    preset: RefCell<Option<String>>,
    in_view: Cell<(usize, usize)>,
}

#[derive(Clone, Debug, PartialEq)]
enum Place {
    /// There is no track to match.
    Nothing,
    /// What goes after this track.
    Track(String),
    /// What sounds like this track.
    Like(String),
    Slot(String),
    /// A new slot at the end.
    New,
}

impl Place {
    fn in_set(&self) -> bool {
        matches!(self, Place::Slot(_) | Place::New)
    }

    /// The track that is matched outside of a set.
    fn track(&self) -> Option<&str> {
        match self {
            Place::Track(id) | Place::Like(id) => Some(id),
            _ => None,
        }
    }

    fn is_like(&self) -> bool {
        matches!(self, Place::Like(_))
    }
}

/// What the tab is about, also while it does not show.
#[derive(Default)]
struct Aim {
    /// The open set when this was decided. With another one it starts anew.
    set: Option<String>,
    in_slot: bool,
    /// Without a slot: what sounds like the track, in place of what mixes with it.
    like: bool,
    /// The slot that showed last.
    slot: Option<Place>,
    /// A track to match in place of the selected one, and what was selected then. It counts
    /// until the selection changes.
    pinned: Option<(String, Option<String>)>,
    /// Slots of the set that were empty or new until they were filled from here, and whether
    /// they still are filled.
    filled: Vec<(String, bool)>,
}

/// The library's answer, without its rows, and the rows loaded so far.
struct Shown {
    place: Place,
    answer: Value,
    rows: Vec<Value>,
    loosen: Vec<Loosen>,
}

struct Sheet {
    /// What is asked about. What shows is in `shown`.
    place: Place,
    options: SuggestOptions,
    /// The BPM rule is typed, also when it says what another choice does.
    custom: bool,
    /// The options as the library remembers them.
    remembered: Value,
    presets: Vec<Value>,
    genres: Vec<String>,
    /// The user's vibes, and whether any track was analyzed for its vibe.
    vibes: Own,
    heard: bool,
    shown: Option<Shown>,
    /// The edit that is on its way, and decides where the tab goes.
    saving: Option<u64>,
    /// The last surprise, so the next one is another.
    surprise: Option<String>,
    /// Goes with the next answer.
    note: Option<String>,
    /// The playlist's id for each choice after the first.
    playlists: Vec<String>,
}

impl Sheet {
    fn revision(&self) -> Value {
        let shown = self.shown.as_ref();
        shown.map_or(Value::Null, |shown| shown.answer["revision"].clone())
    }

    fn row(&self, index: i32) -> Option<&Value> {
        self.shown.as_ref()?.rows.get(usize::try_from(index).ok()?)
    }
}

impl Suggestions {
    fn request(&self) -> u64 {
        self.asked.set(self.asked.get() + 1);
        self.asked.get()
    }

    /// The tracks of the rows in view, whose covers are wanted.
    pub fn cover_ids(&self) -> Vec<String> {
        let first = self.in_view.get().0;
        let rows = self.rows.iter().skip(first).take(ROWS_WITH_COVERS);
        rows.map(|row| row.id.into()).collect()
    }

    fn with<T>(&self, get: impl FnOnce(&mut Sheet) -> T) -> Option<T> {
        self.open.borrow_mut().as_mut().map(get)
    }
}

pub(super) fn bind(ui: &MainWindow, controller: &Controller) {
    let view = ui.global::<View>();
    let sheet = controller.suggestions();
    view.set_rows(sheet.rows.clone().into());
    let this = controller.clone();
    view.on_choose(move |name, value| this.choose_rule(&name, value));
    let this = controller.clone();
    view.on_toggle(move |list, name| {
        if let Some((list, ..)) = LISTS.get(list.max(0) as usize) {
            this.change_options(|options| options.flip(*list, &name));
        }
    });
    let this = controller.clone();
    view.on_steer(move |id| this.steer(&id));
    let this = controller.clone();
    view.on_must(move |id| {
        this.change_options(|options| {
            vibes::flip(&mut options.vibes, &id, false);
        });
    });
    let this = controller.clone();
    view.on_typed(move |finished| {
        this.ask_soon(if finished { Duration::ZERO } else { TYPING });
    });
    let this = controller.clone();
    view.on_reset(move || this.use_options(SuggestOptions::default()));
    let this = controller.clone();
    view.on_command(move |command| match command.as_str() {
        "track" => this.match_slots(false),
        "slot" => this.match_slots(true),
        "analyze" => this.analyze_match(),
        "analyze-vibe" => this.analyze_vibe(),
        "find-similar" => this.show_similar(true),
        "mixes" => this.show_similar(false),
        "presets" => this.preset_menu(),
        "surprise" => {
            // It is among the matches, and so is the keyboard.
            if let Some(ui) = this.ui() {
                ui.global::<View>().set_wants_keys(true);
                ui.global::<View>().set_options_open(false);
            }
            this.suggestions().surprise.set(true);
            this.ask_soon(Duration::ZERO);
        }
        _ => {}
    });
    let this = controller.clone();
    view.on_showing(move |showing| {
        if showing {
            this.start_matches();
        } else {
            this.stop_matches();
        }
    });
    let this = controller.clone();
    view.on_escape(move |here| this.leave_matches(here));
    let this = controller.clone();
    view.on_go(move |forward| this.go_to_slot(forward));
    let this = controller.clone();
    view.on_play(move |index| this.play_suggestion(index));
    let this = controller.clone();
    view.on_put(move |index| this.put_in(index));
    let this = controller.clone();
    view.on_preview(move |index| {
        let track = this
            .suggestions()
            .with(|open| Some(string(open.row(index)?, "trackId").to_owned()));
        if let Some(Some(track)) = track {
            this.preview_match(&track);
        }
    });
    let this = controller.clone();
    view.on_use_loosen(move |index| this.loosen_rule(index));
    let this = controller.clone();
    view.on_viewport(move |first, last| {
        let view = (first.max(0) as usize, last.max(0) as usize);
        this.suggestions().in_view.set(view);
        this.load_more();
        this.schedule_table_covers();
    });
}

fn any_heard(tracks: &[Value]) -> bool {
    tracks.iter().any(|track| !track["vibes"].is_null())
}

/// Any BPM and key, and nothing but the sound decides.
fn only_sound() -> Value {
    json!({"bpm": "any", "key": "off", "prefer": {"energy": false, "similar": "very"}})
}

/// Every genre of the library once, in alphabetical order.
fn genres(tracks: &[Value]) -> Vec<String> {
    let mut found = HashMap::new();
    for track in tracks {
        let genre = string(track, "genre").trim();
        if !genre.is_empty() && track["archived"] != true {
            found.entry(genre).or_insert_with(|| fold(genre));
        }
    }
    let mut genres: Vec<_> = found.into_iter().collect();
    genres.sort_by(|a, b| (&a.1, a.0).cmp(&(&b.1, b.0)));
    genres.dedup_by(|a, b| a.1 == b.1);
    genres
        .into_iter()
        .map(|(genre, _)| genre.to_owned())
        .collect()
}

/// The names to choose from, with those chosen on. One that is gone can still be switched off.
fn choices(names: &[String], chosen: &[String]) -> Vec<TagOption> {
    let mut left: Vec<_> = chosen.iter().map(|name| (fold(name), name)).collect();
    let mut options: Vec<_> = names
        .iter()
        .map(|name| {
            let folded = fold(name);
            let at = left.iter().position(|(chosen, _)| *chosen == folded);
            let state = at.map_or(0, |at| {
                left.remove(at);
                2
            });
            TagOption {
                name: name.into(),
                state,
            }
        })
        .collect();
    options.extend(left.into_iter().map(|(_, name)| TagOption {
        name: name.into(),
        state: 2,
    }));
    options
}

/// Where to go when no slot is named: the target, the first empty slot or a new one at the end.
/// A set that can take no more has its last slot instead, and a note about that.
fn usual_place(slots: &[Value], is_target: impl Fn(&str) -> bool) -> (Place, Option<&'static str>) {
    let place = |slot: &Value| Place::Slot(string(slot, "id").into());
    let slot = slots.iter().find(|slot| is_target(string(slot, "id")));
    let slot = slot.or_else(|| slots.iter().find(|slot| slot["trackId"].is_null()));
    match (slot, slots.last()) {
        (Some(slot), _) => (place(slot), None),
        (None, Some(last)) if slots.len() >= MAX_SLOTS => (place(last), Some(NO_ROOM)),
        _ => (Place::New, None),
    }
}

/// Of the slots filled from here, one that this set no longer has filled, and its index if there
/// still is such a slot. A step that can be done again keeps its slot.
fn emptied(filled: &mut Vec<(String, bool)>, set: &Value) -> Option<(String, Option<usize>)> {
    let slots = array(&set["slots"]);
    let mut back = None;
    for (id, full) in filled.iter_mut() {
        let at = slots.iter().position(|slot| slot["id"] == id.as_str());
        let holds = at.is_some_and(|at| !slots[at]["trackId"].is_null());
        if std::mem::replace(full, holds) && !holds {
            back = back.or_else(|| Some((id.clone(), at)));
        }
    }
    if set["redo"].is_null() {
        filled.retain(|(_, full)| *full);
    }
    back
}

/// What asks for the rows after those that are loaded.
fn next_rows(place: &Place, answer: &Value, loaded: usize) -> Value {
    let mut payload = json!({
        "options": answer["options"], "limit": MOST_ROWS, "offset": loaded,
    });
    if place.in_set() {
        payload["expectedRevision"] = answer["revision"].clone();
    }
    if *place == Place::New {
        payload["at"] = answer["at"].clone();
    }
    payload
}

/// The rows of this answer that are not loaded yet.
fn new_rows(loaded: &[Value], answer: &Value) -> Vec<Value> {
    let known: HashSet<_> = loaded.iter().map(|row| string(row, "trackId")).collect();
    let rows = array(&answer["rows"]).iter();
    rows.filter(|row| !known.contains(string(row, "trackId")))
        .cloned()
        .collect()
}

/// The place before or after this one, if there is any.
fn beside(slots: &[Value], place: &Place, forward: bool) -> Option<Place> {
    let at = match place {
        Place::Slot(id) => slots.iter().position(|slot| slot["id"] == id.as_str())?,
        Place::New => slots.len(),
        Place::Nothing | Place::Track(_) | Place::Like(_) => return None,
    };
    let to = if forward { at + 1 } else { at.checked_sub(1)? };
    match slots.get(to) {
        Some(slot) => Some(Place::Slot(string(slot, "id").into())),
        None => (to == slots.len() && to < MAX_SLOTS).then_some(Place::New),
    }
}

impl Controller {
    fn suggestions(&self) -> &Suggestions {
        &self.sets().suggest
    }

    /// Nothing is asked or about to be, for the smoke test.
    #[cfg(debug_assertions)]
    pub(super) fn suggest_idle(&self) -> bool {
        let sheet = self.suggestions();
        // After an edit the set is newer than the list for a moment, before it is asked again.
        let now = self.sets().open_set().unwrap_or_default();
        let behind = sheet.with(|open| {
            open.place.in_set() && open.shown.is_some() && open.revision() != now["revision"]
        });
        behind != Some(true) && !sheet.waiting.get() && !sheet.more.get() && !sheet.pause.running()
    }

    /// What the library is watched for is what the tab or a plan shows, for the smoke test.
    #[cfg(debug_assertions)]
    pub(super) fn suggest_watched(&self) -> bool {
        self.sets().watches(&self.playlists_in_use())
    }

    /// Opens the tab for a slot of the open set, with the keyboard on the matches. Without one:
    /// the target, or the first empty slot, or a new one at the end.
    pub(super) fn open_suggestions(&self, slot: Option<&str>) {
        if self.sets().open_id().is_none() {
            return;
        }
        self.keep_place();
        let mut aim = self.aim();
        aim.in_slot = true;
        aim.like = false;
        aim.slot = slot.map(|slot| Place::Slot(slot.to_owned()));
        drop(aim);
        self.take_keyboard();
        self.show_panel("matches");
    }

    /// Opens the tab for this track, or for the selected one.
    pub(super) fn find_matches(&self, track: Option<&str>) {
        self.open_for_track(track, false);
    }

    /// The same for what sounds like the track, at any BPM and key.
    pub(super) fn find_similar(&self, track: Option<&str>) {
        self.open_for_track(track, true);
    }

    fn open_for_track(&self, track: Option<&str>, like: bool) {
        let selected = self.state().borrow().cursor.clone();
        self.keep_place();
        let mut aim = self.aim();
        aim.in_slot = false;
        aim.like = like;
        aim.pinned = track.map(|track| (track.to_owned(), selected));
        drop(aim);
        self.show_panel("matches");
    }

    /// The matches get the keyboard once they are there.
    pub(super) fn take_keyboard(&self) {
        if let Some(ui) = self.ui() {
            ui.global::<View>().set_wants_keys(true);
        }
    }

    /// What the tab is about, for the set that is open now.
    fn aim(&self) -> RefMut<'_, Aim> {
        let set = self.sets().open_id();
        let mut aim = self.suggestions().aim.borrow_mut();
        if aim.set != set {
            *aim = Aim {
                in_slot: set.is_some(),
                like: aim.like && set.is_none(),
                set,
                slot: None,
                pinned: aim.pinned.take(),
                filled: Vec::new(),
            };
        }
        aim
    }

    /// Remembers the slot that shows for when the tab comes back to the set.
    fn keep_place(&self) {
        let place = self.suggestions().with(|open| open.place.clone());
        let mut aim = self.aim();
        if let Some(place) = place.filter(|place| place.in_set() && aim.in_slot) {
            aim.slot = Some(place);
        }
    }

    /// The track or slot to match, and what to say about it.
    fn aimed(&self) -> (Place, Option<&'static str>) {
        let aim = self.aim();
        if aim.in_slot {
            let set = self.sets().open_set().unwrap_or_default();
            let slots = array(&set["slots"]);
            let kept = aim.slot.clone().filter(|place| match place {
                Place::Slot(id) => words::has_slot(&set, id),
                _ => slots.len() < MAX_SLOTS,
            });
            return kept.map_or_else(
                || usual_place(slots, |id| self.sets().is_target(id)),
                |place| (place, None),
            );
        }
        let state = self.state().borrow();
        let pinned = aim.pinned.as_ref().map(|(track, _)| track.clone());
        let loaded = || {
            self.playback()
                .and_then(|playback| playback.loaded_track_id())
        };
        let track = [pinned, state.cursor.clone()]
            .into_iter()
            .flatten()
            .chain(loaded())
            .find(|id| state.catalog.track(id).is_some());
        let place = if aim.like { Place::Like } else { Place::Track };
        (track.map_or(Place::Nothing, place), None)
    }

    /// The tab is about to show, or something else is to be matched in it.
    pub(super) fn aim_matches(&self) {
        // What is being saved no longer decides where the tab goes.
        self.finish_edit();
        let (place, note) = self.aimed();
        let known = self.suggestions().with(|open| {
            open.place = place.clone();
            open.note = note.map(Into::into);
        });
        if let Some(ui) = self.ui() {
            ui.global::<View>().set_options_open(false);
            ui.global::<View>().set_vibe_open(false);
            if known.is_none() {
                self.clear_answer(&ui.global::<View>());
            }
        }
        if known.is_some() {
            self.suggest_note("", false);
            self.ask_soon(Duration::ZERO);
        } else {
            self.render_unanswered(&place);
        }
    }

    fn match_slots(&self, in_slot: bool) {
        self.keep_place();
        let mut aim = self.aim();
        aim.in_slot = in_slot;
        aim.like = false;
        drop(aim);
        self.aim_matches();
    }

    /// From what mixes with the track to what sounds like it, or back.
    fn show_similar(&self, like: bool) {
        self.aim().like = like;
        self.aim_matches();
    }

    /// The selection moved on, or the track that is matched is gone. A pinned track goes with
    /// the first other selection, also while the tab does not show it. Without a selection the
    /// tab keeps its track, so that listening to a match does not replace the list.
    pub(super) fn follow_selection(&self) {
        let cursor = self.state().borrow().cursor.clone();
        self.aim().pinned.take_if(|(_, at)| *at != cursor);
        let about = self.suggestions().with(|open| open.place.clone());
        if cursor.is_none()
            && let Some(id) = about.as_ref().and_then(Place::track)
            && let Some(track) = self.state().borrow().catalog.track(id)
            && track["archived"] != true
        {
            return;
        }
        if about.is_some_and(|place| !place.in_set()) {
            let (place, _) = self.aimed();
            let moved = self.suggestions().with(|open| {
                let before = std::mem::replace(&mut open.place, place);
                before != open.place
            });
            if moved == Some(true) {
                self.suggest_note("", false);
                self.ask_soon(PAUSE);
            }
        }
    }

    /// The tab shows.
    fn start_matches(&self) {
        if self.suggesting() {
            return;
        }
        let request = self.suggestions().request();
        self.aim_matches();
        let this = self.clone();
        let queued = self.jobs().submit(
            |backend| {
                let mut presets = backend.run("suggestPresets", json!({}))?;
                presets["vibes"] = vibes::own(backend);
                Ok(presets)
            },
            move |result| match result {
                Ok(presets) if this.suggestions().asked.get() == request => {
                    this.begin_matches(&presets);
                }
                Ok(_) => {}
                Err(error) => this.notice(&format!("{error:#}"), true),
            },
        );
        if let Err(error) = queued {
            self.notice(&format!("{error:#}"), true);
        }
    }

    fn begin_matches(&self, presets: &Value) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let options = SuggestOptions::from_json(&presets["last"]);
        let (genres, heard) = {
            let state = self.state().borrow();
            let tracks = &state.catalog.tracks;
            (genres(tracks), any_heard(tracks))
        };
        let (place, note) = self.aimed();
        view.set_open_list(-1);
        let sheet = self.suggestions();
        sheet.open.replace(Some(Sheet {
            place,
            custom: options.bpm_mode() == CUSTOM,
            remembered: options.to_json(),
            options,
            presets: array(&presets["presets"]).to_vec(),
            genres,
            vibes: vibes::read_own(&presets["vibes"]),
            heard,
            shown: None,
            saving: None,
            surprise: None,
            note: note.map(Into::into),
            playlists: Vec::new(),
        }));
        sheet.surprise.set(false);
        self.render_rules();
        self.watch_library();
        self.ask_now();
    }

    /// Empties everything that comes with an answer.
    fn clear_answer(&self, view: &View) {
        self.suggestions().rows.set_vec(Vec::new());
        view.set_cursor(0);
        view.set_loosen(model(Vec::new()));
        for clear in [
            View::set_title,
            View::set_heading,
            View::set_facts,
            View::set_now,
            View::set_around,
            View::set_no_energy,
            View::set_count,
            View::set_message,
            View::set_keys,
            View::set_gap,
        ] {
            clear(view, "".into());
        }
        view.set_has_before(false);
        view.set_has_after(false);
        view.set_saving(false);
        view.set_note("".into());
        view.set_note_is_error(false);
    }

    /// The tab no longer shows.
    fn stop_matches(&self) {
        let sheet = self.suggestions();
        sheet.request();
        if sheet.open.borrow().is_none() {
            return;
        }
        // What was changed a moment ago is still remembered for the next time.
        if sheet.pause.running() {
            self.read_typed();
        }
        self.remember_options();
        self.keep_place();
        sheet.pause.stop();
        self.stop_slow();
        sheet.again.set(false);
        sheet.open.replace(None);
        sheet.rows.set_vec(Vec::new());
        self.watch_playlist();
        if let Some(ui) = self.ui() {
            let view = ui.global::<View>();
            view.set_options_open(false);
            view.set_vibe_open(false);
            view.set_wants_keys(false);
        }
    }

    /// Escape, and whether the keyboard is in the panel. False when it has nothing to do here.
    fn leave_matches(&self, here: bool) -> bool {
        let Some(ui) = self.ui() else { return false };
        let view = ui.global::<View>();
        if view.get_options_open() {
            view.set_wants_keys(here);
            view.set_options_open(false);
            return true;
        }
        let about = self.suggestions().with(|open| open.place.clone());
        if about.is_some_and(|place| place.is_like()) {
            view.set_wants_keys(here);
            self.show_similar(false);
            return true;
        }
        if !here || !view.get_in_slot() {
            return false;
        }
        // Back to the slot it was opened from.
        let place = self.suggestions().with(|open| open.place.clone());
        let sets = ui.global::<SetsView>();
        let index = match place {
            Some(Place::Slot(id)) => self.sets().slot(&id).map(|(index, _)| index),
            _ => self.sets().slot_count().checked_sub(1),
        };
        if let Some(index) = index {
            sets.set_cursor(index as i32);
        }
        sets.set_wants_keys(true);
        self.show_panel("set");
        true
    }

    /// The command of the empty state, for the track it names. Nothing happens once another one
    /// is about to take its place.
    fn analyze_match(&self) {
        if let Some(Place::Track(id)) = self.place_in_view()
            && let Err(error) = self.ask_analysis(vec![id])
        {
            self.notice(&format!("{error:#}"), true);
        }
    }

    /// What the tab shows, or None once something else is about to take its place.
    fn place_in_view(&self) -> Option<Place> {
        self.suggestions().with(|open| {
            let shown = open.shown.as_ref()?;
            (shown.place == open.place).then(|| shown.place.clone())
        })?
    }

    /// Asks to listen to the track that is matched, whatever is selected. In a set, where it
    /// is only offered while nothing is analyzed, to every track.
    fn analyze_vibe(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        if view.get_vibe_open() {
            view.set_vibe_open(false);
            ui.invoke_return_focus();
        }
        let ids = match self.place_in_view() {
            Some(Place::Track(id) | Place::Like(id)) => vec![id],
            Some(Place::Slot(_) | Place::New) => Vec::new(),
            Some(Place::Nothing) | None => return,
        };
        if let Err(error) = self.ask_vibes(&ids) {
            self.notice(&format!("{error:#}"), true);
        }
    }

    pub(super) fn suggesting(&self) -> bool {
        self.suggestions().open.borrow().is_some()
    }

    /// The playlist the suggestions come from.
    pub(super) fn suggest_playlist(&self) -> Option<String> {
        self.suggestions()
            .with(|open| open.options.playlist.clone())?
    }

    /// The library is not what the suggestions were made from.
    pub(super) fn suggest_library_changed(&self) {
        self.follow_selection();
        let ask = self.suggestions().with(|open| {
            let state = self.state().borrow();
            open.genres = genres(&state.catalog.tracks);
            open.heard = any_heard(&state.catalog.tracks);
            open.saving.is_none()
        });
        if ask.is_some() {
            self.reload_vibes();
        }
        if ask == Some(true) {
            self.ask_soon(PAUSE);
        }
    }

    /// The user's vibes may have other names, or be gone.
    pub(super) fn reload_vibes(&self) {
        let this = self.clone();
        // They are only names here, so nobody waits for this.
        let _ = self.jobs().submit(
            |backend| Ok(vibes::own(backend)),
            move |result| {
                let Ok(vibes) = result else { return };
                this.suggestions()
                    .with(|open| open.vibes = vibes::read_own(&vibes));
                this.render_choices();
            },
        );
    }

    /// The open set was drawn anew: another edit, a refresh, or it was closed.
    pub(super) fn suggest_set_changed(&self) {
        let sheet = self.suggestions();
        if self.sets().open_id() != sheet.aim.borrow().set {
            // Another set, or none.
            drop(self.aim());
            if self.suggesting() {
                self.aim_matches();
                if let Some(ui) = self.ui() {
                    ui.global::<Focus>().invoke_settle();
                }
            }
            return;
        }
        let now = self.sets().open_set().unwrap_or_default();
        let back = emptied(&mut self.aim().filled, &now);
        let stale = sheet.with(|open| {
            if !open.place.in_set() {
                return false;
            }
            // An undo that empties a slot filled from here goes back to it.
            if let Some((id, slot)) = back {
                open.place = slot.map_or(Place::New, |_| Place::Slot(id));
                open.note = Some(match slot {
                    Some(slot) => format!("Slot {} is empty again.", slot + 1),
                    None => "The new slot is gone again.".into(),
                });
                return true;
            }
            let changed = open.shown.is_some() && open.revision() != now["revision"];
            changed && open.saving.is_none() && !sheet.waiting.get()
        });
        if stale == Some(true) {
            self.ask_soon(Duration::ZERO);
        }
    }

    // Asking

    fn ask_soon(&self, pause: Duration) {
        let sheet = self.suggestions();
        if sheet.open.borrow().is_none() {
            return;
        }
        sheet.request();
        let this = self.clone();
        sheet
            .pause
            .start(TimerMode::SingleShot, pause, move || this.ask_now());
    }

    fn ask_now(&self) {
        let sheet = self.suggestions();
        if sheet.open.borrow().is_none() {
            return;
        }
        let request = sheet.request();
        self.keep_place();
        self.read_typed();
        self.watch_playlist();
        if sheet.waiting.replace(true) {
            sheet.again.set(true);
            return;
        }
        self.remember_options();
        let surprise = sheet.surprise.take();
        let Some((place, mut payload)) = sheet.with(|open| {
            let options = if open.place.is_like() {
                only_sound()
            } else {
                open.options.to_json()
            };
            let mut payload = json!({"options": options, "limit": PAGE, "surprise": surprise});
            if surprise && let Some(last) = &open.surprise {
                payload["notTrackId"] = json!(last);
            }
            (open.place.clone(), payload)
        }) else {
            return;
        };
        payload["keepTrackId"] = json!(self.chosen_match(&place));
        if self.nothing_to_ask(&place) {
            sheet.waiting.set(false);
            self.stop_slow();
            return self.show_unanswered("");
        }
        let this = self.clone();
        sheet.slow.start(TimerMode::SingleShot, SLOW, move || {
            // Slint still fires a timer that was stopped in the same round.
            let waiting = this.suggesting() && this.suggestions().waiting.get();
            if let Some(ui) = this.ui().filter(|_| waiting) {
                ui.global::<View>().set_slow(true);
            }
        });
        let about = place.clone();
        self.ask_place(&about, payload, move |this, result| {
            this.take_answer(request, place, None, result);
        });
    }

    /// Takes in an answer, or more rows of `first`. The old rows stay until the chosen track is
    /// among the new ones, or is known to be gone, so that no other one is put in for it.
    fn take_answer(&self, request: u64, place: Place, first: Option<Value>, result: Result<Value>) {
        let sheet = self.suggestions();
        sheet.waiting.set(false);
        if sheet.again.take() {
            return self.ask_now();
        }
        if sheet.asked.get() != request {
            return self.stop_slow();
        }
        let answer = match (first, result) {
            (None, Ok(answer)) => answer,
            (None, Err(error)) => {
                self.stop_slow();
                return self.suggest_refused(&error, false);
            }
            // The set or the playlist is not what the first rows were made from.
            (Some(_), Err(_)) => return self.ask_now(),
            (Some(mut first), Ok(next)) => {
                let rows = new_rows(array(&first["rows"]), &next);
                if rows.is_empty() {
                    self.stop_slow();
                    return self.show_answer(place, first);
                }
                if let Some(all) = first["rows"].as_array_mut() {
                    all.extend(rows);
                }
                first
            }
        };
        let loaded = array(&answer["rows"]).len();
        let all = loaded as u64 >= answer["total"].as_u64().unwrap_or_default();
        if all || !self.misses_chosen(&place, &answer) {
            self.stop_slow();
            return self.show_answer(place, answer);
        }
        sheet.waiting.set(true);
        let payload = next_rows(&place, &answer, loaded);
        let about = place.clone();
        self.ask_place(&about, payload, move |this, result| {
            this.take_answer(request, place, Some(answer), result);
        });
    }

    /// The chosen track of the rows that show, when they are about this place.
    fn chosen_match(&self, place: &Place) -> Option<String> {
        let cursor = self.ui()?.global::<View>().get_cursor();
        let chosen = self.suggestions().with(|open| {
            let same = open.shown.as_ref()?.place == *place;
            let row = open.row(cursor).filter(|_| same)?;
            Some(string(row, "trackId").to_owned())
        });
        chosen.flatten()
    }

    /// The chosen track fits here, but is not among these rows yet.
    fn misses_chosen(&self, place: &Place, answer: &Value) -> bool {
        let mut rows = array(&answer["rows"]).iter();
        answer["pick"].is_null()
            && self.chosen_match(place).is_some_and(|id| {
                answer["gone"] != id.as_str() && rows.all(|row| row["trackId"] != id.as_str())
            })
    }

    fn stop_slow(&self) {
        self.suggestions().slow.stop();
        if let Some(ui) = self.ui() {
            ui.global::<View>().set_slow(false);
        }
    }

    /// There is no track to match, or none that can be compared.
    fn nothing_to_ask(&self, place: &Place) -> bool {
        match place {
            Place::Nothing => true,
            Place::Track(id) => self.is_bare(id),
            Place::Like(id) => self.is_unheard(id),
            _ => false,
        }
    }

    /// Whether this track has neither a BPM nor a key to go by.
    fn is_bare(&self, track: &str) -> bool {
        let state = self.state().borrow();
        state.catalog.track(track).is_some_and(|track| {
            track["bpm"].as_f64().is_none_or(|bpm| bpm <= 0.0)
                && wheel_position(string(track, "key")).is_none()
        })
    }

    /// Whether nobody has listened to this track, or not to the file it has now.
    fn is_unheard(&self, track: &str) -> bool {
        let state = self.state().borrow();
        let track = state.catalog.track(track);
        track.is_some_and(|track| track["vibes"].is_null())
    }

    /// Why nothing can be said about what sounds alike.
    fn gap(&self, place: &Place, answer: &Value) -> &'static str {
        match place {
            Place::Like(id) if self.is_unheard(id) || answer["code"] == "trackNotAnalyzed" => {
                "track"
            }
            // Only an answer says what it was compared with.
            Place::Like(_) if !answer["comparedWith"].is_null() && answer["total"] == 0 => {
                "library"
            }
            _ => "",
        }
    }

    /// Asks the library what fits here.
    fn ask_place(
        &self,
        place: &Place,
        mut payload: Value,
        done: impl FnOnce(&Controller, Result<Value>) + 'static,
    ) {
        match place {
            Place::Slot(id) => payload["slotId"] = json!(id),
            Place::New if payload["at"].is_null() => payload["at"] = json!("end"),
            Place::New | Place::Nothing => {}
            Place::Track(id) | Place::Like(id) => {
                payload["afterTrackId"] = json!(id);
                let this = self.clone();
                let like = place.is_like();
                let offset = payload["offset"].as_u64().unwrap_or_default() as usize;
                let queued = self.jobs().submit(
                    move |backend| {
                        let answer = backend.run("suggestSlot", payload)?;
                        Ok(if like {
                            words::only_heard(answer, offset)
                        } else {
                            answer
                        })
                    },
                    move |result| done(&this, result),
                );
                if let Err(error) = queued {
                    self.suggestions().waiting.set(false);
                    self.suggestions().more.set(false);
                    self.notice(&format!("{error:#}"), true);
                }
                return;
            }
        }
        let set = self.sets().open_id().unwrap_or_default();
        self.ask_set(&set, "suggestSlot", payload, done);
    }

    fn show_answer(&self, place: Place, answer: Value) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let sheet = self.suggestions();
        let (answer, rows) = words::without_rows(answer);
        let pick = answer["pick"]["trackId"].as_str().map(str::to_owned);
        let cursor = view.get_cursor();
        let gap = !self.gap(&place, &answer).is_empty();
        let Some((cursor, moved, note)) = sheet.with(|open| {
            let same = open
                .shown
                .as_ref()
                .is_some_and(|shown| shown.place == place);
            // The chosen track stays chosen as long as it still fits.
            let wanted = pick.clone().or_else(|| {
                let row = open.row(cursor).filter(|_| same)?;
                Some(string(row, "trackId").to_owned())
            });
            let at = wanted.and_then(|id| rows.iter().position(|row| row["trackId"] == id));
            let picked = pick.as_ref().and(at).map(|at| {
                format!(
                    "Surprise: {}. Nothing is put in yet.",
                    string(&rows[at], "title")
                )
            });
            open.surprise = pick.or(open.surprise.take());
            open.shown = Some(Shown {
                // Where only the sound counts there is no rule to loosen.
                loosen: if place.is_like() {
                    Vec::new()
                } else {
                    words::loosen(&answer)
                },
                place,
                answer,
                rows,
            });
            (
                at.unwrap_or(0) as i32,
                !same || picked.is_some(),
                picked.or(open.note.take()),
            )
        }) else {
            return;
        };
        self.render_answer(&ui);
        if gap {
            // The list is gone, and the keyboard may have been there.
            ui.global::<Focus>().invoke_settle();
        }
        view.set_cursor(cursor);
        if moved || cursor == 0 {
            view.set_reveal(view.get_reveal() + 1);
        }
        if let Some(note) = note {
            self.suggest_note(&note, false);
        } else if !view.get_note_is_error() {
            view.set_note("".into());
        }
        self.render_rules_beside();
        self.schedule_table_covers();
        self.load_more();
        // The panel can be older than the answer, when another copy of the app edited the set.
        let known = self.sets().open_set().unwrap_or_default();
        let revision = sheet.with(|open| open.place.in_set().then(|| open.revision()));
        if let Some(Some(revision)) = revision
            && known.is_object()
            && known["revision"] != revision
        {
            self.ask_set(string(&known, "id"), "getSet", json!({}), |this, result| {
                if result.is_ok() {
                    this.render_set();
                    this.render_place();
                }
            });
        }
    }

    /// The track or slot that is matched, and what is beside it.
    fn render_place(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let open = self.suggestions().open.borrow();
        if let Some(shown) = open.as_ref().and_then(|open| open.shown.as_ref()) {
            self.render_header(&view, &shown.place, &shown.answer);
        }
    }

    fn render_header(&self, view: &View, place: &Place, answer: &Value) {
        view.set_no_track(*place == Place::Nothing);
        view.set_bare(matches!(place, Place::Track(id) if self.is_bare(id)));
        view.set_like(place.is_like());
        view.set_gap(self.gap(place, answer).into());
        view.set_in_slot(place.in_set());
        view.set_track_id(place.track().unwrap_or_default().into());
        if !place.in_set() {
            let [heading, facts, spoken] = if place.is_like() {
                words::like(&answer["previous"])
            } else {
                words::track(&answer["previous"])
            };
            view.set_heading(heading.into());
            view.set_facts(facts.into());
            view.set_now("".into());
            view.set_around(spoken.into());
            view.set_put_label("Add to queue".into());
            return;
        }
        let slot = answer["slot"].as_u64().unwrap_or(1) as usize;
        let slots = match place {
            Place::Slot(_) => self.sets().slot_count(),
            _ => slot,
        };
        let around = words::around(answer, slots);
        view.set_title(words::heading(answer, slots).into());
        let new = if *place == Place::New {
            "New slot"
        } else {
            "Slot"
        };
        view.set_heading(format!("{new} {slot}").into());
        view.set_facts(around.facts.into());
        view.set_now(around.now.into());
        view.set_around(around.spoken.into());
        view.set_has_before(slot > 1);
        view.set_has_after(*place != Place::New && (slot < slots || slots < MAX_SLOTS));
        view.set_put_label(words::fill_label(answer).into());
    }

    fn render_answer(&self, ui: &MainWindow) {
        self.render_place();
        let view = ui.global::<View>();
        let open = self.suggestions().open.borrow();
        let Some((open, shown)) = open
            .as_ref()
            .and_then(|open| Some((open, open.shown.as_ref()?)))
        else {
            return;
        };
        let answer = &shown.answer;
        view.set_count(words::count_text(answer).into());
        let stuck = shown.rows.is_empty() && shown.loosen.is_empty();
        let stuck = if stuck {
            "Change the BPM or key rule, or look under More, to let tracks in."
        } else {
            ""
        };
        view.set_message(stuck.into());
        view.set_loosen(refill(
            view.get_loosen(),
            shown
                .loosen
                .iter()
                .map(|loosen| SuggestLoosen {
                    label: loosen.label.as_str().into(),
                    adds: loosen.adds.as_str().into(),
                    spoken: loosen.spoken.as_str().into(),
                })
                .collect(),
        ));
        view.set_saving(open.saving.is_some());
        view.set_no_energy(
            if answer["target"].is_null() {
                "This set has no energy curve yet."
            } else {
                ""
            }
            .into(),
        );
        let state = self.state().borrow();
        let rows = shown
            .rows
            .iter()
            .map(|row| self.suggest_row(&state.catalog, row, &shown.place, &open.vibes));
        refill(self.suggestions().rows.clone().into(), rows.collect());
    }

    fn suggest_row(
        &self,
        catalog: &super::workspace::Catalog,
        row: &Value,
        place: &Place,
        own: &Own,
    ) -> SuggestRow {
        let track = catalog.track(string(row, "trackId"));
        let cover = track.and_then(|track| self.table().cached_cover(track));
        SuggestRow {
            has_cover: cover.is_some(),
            cover: cover.unwrap_or_default(),
            ..match place {
                Place::Like(id) => {
                    let tracks = catalog.track(id).zip(track);
                    let shared = tracks.map(|(one, other)| vibes::shared(one, other, own));
                    words::similar_row(row, &shared.unwrap_or_default())
                }
                _ => words::row(row, place.in_set()),
            }
        }
    }

    /// Covers that were decoded, or let go of.
    pub(super) fn update_suggest_covers(&self, tracks: &HashSet<String>) {
        let rows = &self.suggestions().rows;
        if rows.row_count() == 0 {
            return;
        }
        let state = self.state().borrow();
        for index in 0..rows.row_count() {
            if let Some(mut row) = rows.row_data(index)
                && tracks.contains(row.id.as_str())
            {
                let track = state.catalog.track(&row.id);
                let cover = track.and_then(|track| self.table().cached_cover(track));
                row.has_cover = cover.is_some();
                row.cover = cover.unwrap_or_default();
                rows.set_row_data(index, row);
            }
        }
    }

    /// More rows once the view comes close to the last one.
    fn load_more(&self) {
        let sheet = self.suggestions();
        if sheet.waiting.get() || sheet.more.get() || sheet.pause.running() {
            return;
        }
        let Some(Some((place, payload))) = sheet.with(|open| {
            let shown = open.shown.as_ref()?;
            let (loaded, total) = (shown.rows.len(), shown.answer["total"].as_u64()? as usize);
            if loaded >= total || sheet.in_view.get().1 + AHEAD < loaded {
                return None;
            }
            let payload = next_rows(&shown.place, &shown.answer, loaded);
            Some((shown.place.clone(), payload))
        }) else {
            return;
        };
        sheet.more.set(true);
        let request = sheet.asked.get();
        self.ask_place(&place, payload, move |this, result| {
            let sheet = this.suggestions();
            sheet.more.set(false);
            if sheet.asked.get() != request {
                return;
            }
            // The set or the playlist is not what the first rows were made from. Asking for
            // those again says so, or brings new ones.
            let Ok(answer) = result else {
                return this.ask_soon(Duration::ZERO);
            };
            let state = this.state().borrow();
            sheet.with(|open| {
                if let Some(shown) = &mut open.shown {
                    shown.answer["total"] = answer["total"].clone();
                    for row in new_rows(&shown.rows, &answer) {
                        let shows =
                            this.suggest_row(&state.catalog, &row, &shown.place, &open.vibes);
                        sheet.rows.push(shows);
                        shown.rows.push(row);
                    }
                }
            });
        });
    }

    /// There is no answer to what is asked now, and why. Rows of an earlier question go, and
    /// with them what could be put in or loaded after them. The track or slot is shown as the
    /// window knows it.
    fn show_unanswered(&self, why: &str) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let Some(place) = self.suggestions().with(|open| open.place.clone()) else {
            return;
        };
        self.clear_answer(&view);
        view.set_saving(self.suggestions().with(|open| open.saving.is_some()) == Some(true));
        let answer = self.render_unanswered(&place);
        self.suggestions().with(|open| {
            open.shown = answer.map(|answer| Shown {
                place,
                answer,
                rows: Vec::new(),
                loosen: Vec::new(),
            });
        });
        self.render_rules_beside();
        view.set_message(why.into());
        if view.get_no_track() || view.get_bare() || !view.get_gap().is_empty() {
            // The list and the options are gone, and the keyboard may have been there.
            view.set_options_open(false);
            view.set_vibe_open(false);
            view.set_wants_keys(false);
            ui.global::<Focus>().invoke_settle();
        }
    }

    /// Shows what is matched before the library has answered.
    fn render_unanswered(&self, place: &Place) -> Option<Value> {
        let ui = self.ui()?;
        let answer = {
            let state = self.state().borrow();
            let track = |id: &str| state.catalog.track(id);
            match place {
                Place::Nothing => Some(json!({"total": 0})),
                Place::Track(id) | Place::Like(id) => Some(words::unanswered_track(track(id))),
                Place::Slot(_) | Place::New => {
                    let set = self.sets().open_set().unwrap_or_default();
                    let slot = match place {
                        Place::Slot(id) => Some(id.as_str()),
                        _ => None,
                    };
                    words::unanswered(&set, slot, track)
                }
            }
        };
        let view = ui.global::<View>();
        self.render_header(&view, place, answer.as_ref().unwrap_or(&Value::Null));
        answer
    }

    /// The library would not answer, or not take an edit of what showed.
    fn suggest_refused(&self, error: &anyhow::Error, edit: bool) {
        let text = format!("{error:#}");
        if !edit {
            self.show_unanswered(&text);
        }
        let about = self.suggestions().with(|open| open.place.in_set());
        let Some(set) = self.sets().open_id().filter(|_| about == Some(true)) else {
            // A track that is gone goes with the refresh.
            return;
        };
        let request = self.suggestions().asked.get();
        // Whether that is because the set is not what it was, only the set can say.
        self.ask_set(&set, "getSet", json!({}), move |this, result| {
            let Ok(set) = result else {
                // It is gone. The refresh closes its tab, and this one leaves it.
                return this.refresh();
            };
            let slots = array(&set["slots"]);
            let Some(note) = this.suggestions().with(|open| {
                if !open.place.in_set() {
                    return false;
                }
                let lost = match &open.place {
                    Place::Slot(id) if !words::has_slot(&set, id) => {
                        Some("That slot is gone, so this is another one.")
                    }
                    Place::New if slots.len() >= MAX_SLOTS => Some(NO_ROOM),
                    _ => None,
                };
                if lost.is_some() {
                    (open.place, _) = usual_place(slots, |id| this.sets().is_target(id));
                }
                let moved = edit && open.revision() != set["revision"];
                let note = lost.or(moved.then_some("The set has changed, so nothing was put in."));
                open.note = note.map(Into::into).or(open.note.take());
                note.is_some()
            }) else {
                return;
            };
            if note {
                this.ask_soon(Duration::ZERO);
            } else if edit {
                this.suggest_note(&text, true);
            } else if this.suggestions().asked.get() == request {
                this.show_unanswered(&text);
            }
            this.render_set();
        });
    }

    fn suggest_note(&self, note: &str, error: bool) {
        if let Some(ui) = self.ui() {
            let view = ui.global::<View>();
            view.set_note(note.into());
            view.set_note_is_error(error);
        }
    }

    // The rules

    fn choose_rule(&self, name: &str, value: i32) {
        let index = value.max(0) as usize;
        match name {
            "bpm" => {
                self.read_typed();
                self.suggestions().with(|open| {
                    open.custom = index == CUSTOM;
                    open.options.set_bpm_mode(index);
                });
                self.render_rules();
                self.ask_soon(PAUSE);
            }
            "half" => self.change_options(|options| options.half_double = value == 1),
            "key" => self.change_options(|options| {
                options.key = KEYS.get(index).copied().unwrap_or(options.key);
            }),
            "energy" => self.change_options(|options| options.prefer_energy = value == 1),
            "similar" => self.change_options(|options| {
                options.similar = index.min(vibes::SIMILAR.len() - 1);
            }),
            "rating" => self.change_options(|options| options.prefer_rating = value == 1),
            "playlist" => {
                let id = self.suggestions().with(|open| {
                    let index = index.checked_sub(1)?;
                    open.playlists.get(index).cloned()
                });
                self.change_options(|options| options.playlist = id.flatten());
            }
            _ => {}
        }
    }

    /// Goes more towards this vibe, or no longer.
    fn steer(&self, id: &str) {
        let done = Cell::new(false);
        self.change_options(|options| {
            done.set(vibes::flip(&mut options.prefer_vibes, id, true));
        });
        if let Some(ui) = self.ui() {
            let note = if done.get() { "" } else { vibes::TOO_MANY };
            ui.global::<View>().set_vibe_note(note.into());
        }
    }

    fn change_options(&self, change: impl FnOnce(&mut SuggestOptions)) {
        self.read_typed();
        if self
            .suggestions()
            .with(|open| change(&mut open.options))
            .is_some()
        {
            self.render_choices();
            self.ask_soon(PAUSE);
        }
    }

    /// Takes over options from elsewhere: a preset, Reset, or a rule that was loosened.
    fn use_options(&self, options: SuggestOptions) {
        self.suggestions().with(|open| {
            open.custom = options.bpm_mode() == CUSTOM;
            open.options = options;
        });
        self.render_rules();
        self.ask_soon(Duration::ZERO);
    }

    /// Takes in the fields. What cannot be used is said and changes nothing.
    fn read_typed(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let Some(wrong) = self.suggestions().with(|open| {
            open.options.read(&Typed {
                bpm: open.custom.then(|| view.get_bpm_text().into()),
                bpm_range: [view.get_bpm_from().into(), view.get_bpm_to().into()],
                energy_range: [view.get_energy_from().into(), view.get_energy_to().into()],
                added: [view.get_added_from().into(), view.get_added_to().into()],
            })
        }) else {
            return;
        };
        let was_wrong = view.get_note_is_error();
        match wrong {
            Some((_, words)) => self.suggest_note(&words, true),
            None if was_wrong => self.suggest_note("", false),
            None => {}
        }
        self.render_choices();
    }

    fn remember_options(&self) {
        let Some(Some(options)) = self.suggestions().with(|open| {
            let options = open.options.to_json();
            (options != open.remembered).then(|| {
                open.remembered = options.clone();
                options
            })
        }) else {
            return;
        };
        // They only make the next time quicker, so nobody waits for this.
        let _ = self.jobs().submit(
            move |backend| backend.run("rememberSuggestOptions", json!({"options": options})),
            |_| {},
        );
    }

    fn render_rules(&self) {
        self.render_typed();
        self.render_choices();
    }

    fn render_typed(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let Some(typed) = self.suggestions().with(|open| open.options.typed()) else {
            return;
        };
        view.set_bpm_text(typed.bpm.unwrap_or_default().into());
        let [from, to] = typed.bpm_range;
        view.set_bpm_from(from.into());
        view.set_bpm_to(to.into());
        let [from, to] = typed.energy_range;
        view.set_energy_from(from.into());
        view.set_energy_to(to.into());
        let [from, to] = typed.added;
        view.set_added_from(from.into());
        view.set_added_to(to.into());
    }

    /// The rules as they are chosen, and what else there is to choose.
    pub(super) fn render_choices(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let sheet = self.suggestions();
        let mut open = sheet.open.borrow_mut();
        let Some(open) = open.as_mut() else { return };
        let options = &open.options;
        view.set_bpm_mode(if open.custom {
            CUSTOM
        } else {
            options.bpm_mode()
        } as i32);
        view.set_half_double(options.half_double);
        let key = KEYS.iter().position(|key| *key == options.key);
        view.set_key_mode(key.unwrap_or(1) as i32);
        view.set_prefer_energy(options.prefer_energy);
        view.set_prefer_rating(options.prefer_rating);
        view.set_option_count(options.more_count(open.place.in_set()) as i32);
        view.set_can_reset(*options != SuggestOptions::default() || open.custom);
        let state = self.state().borrow();
        let lists = LISTS
            .iter()
            .zip(&sheet.lists)
            .map(|((list, title, none), rows)| {
                let names = match list {
                    List::PreferGenres | List::Genres => &open.genres,
                    List::PreferTags | List::Tags => &state.catalog.tag_names,
                };
                let chosen = options.list(*list);
                SuggestList {
                    title: (*title).into(),
                    value: words::chosen_text(chosen, none).into(),
                    options: refill(rows.clone().into(), choices(names, chosen)),
                }
            });
        view.set_lists(refill(view.get_lists(), lists.collect()));
        view.set_similar(options.similar as i32);
        let [words, brief, said] = vibes::menu(&options.prefer_vibes, options.similar, &open.vibes);
        view.set_steering(!options.prefer_vibes.is_empty() || options.similar > 0);
        view.set_vibe_words(words.into());
        view.set_vibe_brief(brief.into());
        view.set_vibe_said(said.into());
        view.set_no_vibes(!open.heard);
        let [poles, yours] = vibes::cells(&options.prefer_vibes, &open.vibes);
        view.set_poles(refill(view.get_poles(), poles));
        view.set_yours(refill(view.get_yours(), yours));
        let [poles, yours] = vibes::cells(&options.vibes, &open.vibes);
        view.set_must_poles(refill(view.get_must_poles(), poles));
        view.set_must_yours(refill(view.get_must_yours(), yours));
        let must = options.vibes.iter();
        let must: Vec<_> = must
            .map(|id| words::capital(vibes::name(id, &open.vibes)))
            .collect();
        view.set_must_words(words::chosen_text(&must, "Any").into());

        let playlists = state.catalog.playlists.iter();
        let playlists = playlists.filter(|list| list["isFolder"] != true);
        let (mut names, mut ids): (Vec<_>, Vec<_>) = playlists
            .map(|list| {
                (
                    string(list, "name").to_owned(),
                    string(list, "id").to_owned(),
                )
            })
            .unzip();
        if let Some(chosen) = &options.playlist
            && !ids.contains(chosen)
        {
            names.push("Deleted playlist".into());
            ids.push(chosen.clone());
        }
        let at = options.playlist.as_ref();
        let at = at.and_then(|id| ids.iter().position(|playlist| playlist == id));
        names.insert(0, "Any".into());
        let names = names.into_iter().map(Into::into).collect();
        view.set_playlists(refill(view.get_playlists(), names));
        view.set_playlist(at.map_or(0, |at| at as i32 + 1));
        open.playlists = ids;

        let preset = sheet.preset.borrow();
        let options = options.to_json();
        let preset = open
            .presets
            .iter()
            .find(|saved| Some(string(saved, "id")) == preset.as_deref())
            .or_else(|| {
                open.presets
                    .iter()
                    .find(|saved| saved["options"] == options)
            });
        view.set_preset_label(words::preset_label(preset, &options).into());
        drop(state);
        self.render_keys(&view, open);
    }

    fn render_keys(&self, view: &View, open: &Sheet) {
        // The neighbours are known with the first answer.
        if let Some(shown) = &open.shown {
            let key = |side: &str| string(&shown.answer[side], "key");
            let (before, after) = (key("previous"), key("next"));
            let keys = accepted_keys(open.options.key, before, after, shown.place.in_set());
            view.set_keys(keys.into());
        }
    }

    /// What the rules say about the slot that shows, and what the library noted about it.
    fn render_rules_beside(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let open = self.suggestions().open.borrow();
        let Some(open) = open.as_ref() else { return };
        self.render_keys(&view, open);
        view.set_option_count(open.options.more_count(open.place.in_set()) as i32);
        if view.get_note_is_error() || !view.get_note().is_empty() {
            return;
        }
        if let Some(shown) = open.shown.as_ref().filter(|shown| !shown.place.is_like()) {
            let notes = array(&shown.answer["notes"]).iter();
            let mut notes: Vec<_> = notes.filter_map(Value::as_str).map(words::note).collect();
            if shown.answer["comparedWith"] == 0 {
                notes.push(if shown.place.in_set() {
                    "No other track of this set is analyzed for its vibe, so there is no sound to stay close to."
                } else {
                    "This track is not analyzed for its vibe, so there is no sound to stay close to."
                });
            }
            view.set_note(notes.join(" ").into());
        }
    }

    fn loosen_rule(&self, index: i32) {
        let Some(Some((changes, options))) = self.suggestions().with(|open| {
            let shown = open.shown.as_ref()?;
            let loosen = shown.loosen.get(usize::try_from(index).ok()?)?;
            Some((loosen.changes.clone(), open.options.clone()))
        }) else {
            return;
        };
        let changed = changes
            .iter()
            .filter(|change| change["options"].is_object())
            .fold(options.clone(), |options, change| {
                options.changed(&change["options"])
            });
        if changed != options {
            self.use_options(changed);
        }
        let rules = words::set_rules(&changes);
        if !rules.is_empty() {
            let note = match rules.len() {
                1 => "That rule is changed for the whole set.",
                _ => "Those rules are changed for the whole set.",
            };
            let payload = json!({"changes": {"rules": rules}});
            self.edit_from_suggestions("updateSet", payload, |_, _| (None, note.into()));
        }
    }

    // Slots

    fn go_to_slot(&self, forward: bool) {
        let set = self.sets().open_set().unwrap_or_default();
        let slots = array(&set["slots"]);
        let Some(Some((moved, no_room))) = self.suggestions().with(|open| {
            // What is being saved decides where the tab goes.
            if open.saving.is_some() {
                return None;
            }
            let to = beside(slots, &open.place, forward);
            let last = slots.last().map(|slot| string(slot, "id"));
            let at_end = matches!(&open.place, Place::Slot(id) if Some(id.as_str()) == last);
            let moved = to.is_some();
            open.place = to.unwrap_or(open.place.clone());
            Some((moved, forward && at_end && !moved))
        }) else {
            return;
        };
        if moved {
            self.suggest_note("", false);
            self.ask_soon(Duration::ZERO);
        } else if no_room {
            self.suggest_note(NO_ROOM, false);
        }
    }

    fn play_suggestion(&self, index: i32) {
        let Some(Some(track)) = self
            .suggestions()
            .with(|open| Some(string(open.row(index)?, "trackId").to_owned()))
        else {
            return;
        };
        let Some(ui) = self.ui() else { return };
        let deck = ui.global::<Deck>();
        if deck.get_track_id() == track.as_str() && !deck.get_auditioning() {
            deck.invoke_toggle();
        } else if let Err(error) = self.mix_command(&track, "play") {
            self.suggest_note(&format!("{error:#}"), true);
        }
    }

    /// How the track before goes into this match. A match for the first slot goes into the
    /// track after it.
    pub(super) fn preview_match(&self, track: &str) {
        let about = self.suggestions().with(|open| {
            let shown = open.shown.as_ref()?;
            Some((shown.place.clone(), shown.answer.clone()))
        });
        let Some(Some((place, answer))) = about else {
            return;
        };
        let beside = |side: &str| {
            let id = answer[side]["trackId"].as_str()?;
            self.playable(id).then(|| id.to_owned())
        };
        let set = self.sets().open_id().unwrap_or_default();
        let (before, goal) = match place {
            Place::Track(id) | Place::Like(id) => (Some(id), Goal::Queue),
            Place::Slot(slot) => (
                beside("previous"),
                Goal::Slot {
                    set,
                    revision: answer["revision"].clone(),
                    slot,
                    number: answer["slot"].as_u64().unwrap_or(1) as usize,
                },
            ),
            Place::New => (
                beside("previous"),
                Goal::New {
                    set,
                    revision: answer["revision"].clone(),
                    at: answer["at"].clone(),
                },
            ),
            Place::Nothing => return,
        };
        let track = track.to_owned();
        // Only without a track before: one that is there but cannot be played is no gap.
        let after = || beside("next").filter(|_| answer["previous"].is_null());
        let (tracks, outgoing) = match before {
            Some(before) => ([before, track], false),
            None => match after() {
                Some(after) => ([track, after], true),
                None => {
                    let why = "There is no track beside this slot to preview the match with.";
                    return self.suggest_note(why, false);
                }
            },
        };
        self.open_preview(Opening {
            tracks,
            anchors: [None, None],
            outgoing,
            goal,
            placed: answer["current"]["trackId"].as_str().map(str::to_owned),
        });
    }

    /// Puts a match into the slot, or into the queue.
    fn put_in(&self, index: i32) {
        let Some(Some((payload, place, answer, track, title))) = self.suggestions().with(|open| {
            let row = open.row(index)?;
            let shown = open.shown.as_ref()?;
            let track = string(row, "trackId").to_owned();
            let payload = match &shown.place {
                Place::Slot(id) => json!({"op": "fill", "slotId": id, "trackId": track}),
                Place::New => {
                    json!({"op": "insert", "at": shown.answer["at"], "trackIds": [track]})
                }
                Place::Track(_) | Place::Like(_) | Place::Nothing => Value::Null,
            };
            let title = super::workspace::title(row).to_owned();
            Some((
                payload,
                shown.place.clone(),
                shown.answer.clone(),
                track,
                title,
            ))
        }) else {
            return;
        };
        if !place.in_set() {
            return match self.mix_command(&track, "queue") {
                Ok(()) => self.suggest_note(&words::queued_text(&title), false),
                Err(error) => self.suggest_note(&format!("{error:#}"), true),
            };
        }
        self.edit_from_suggestions("editSet", payload, move |this, set| {
            let at = answer["slot"].as_u64().unwrap_or(1) as usize;
            let slot = match &place {
                Place::Slot(id) => id.clone(),
                _ => string(&set["slots"][at - 1], "id").to_owned(),
            };
            // A track that took another one's place leads nowhere else.
            let was_empty = answer["current"].is_null();
            if was_empty && this.sets().open_id().as_deref() == Some(string(set, "id")) {
                let filled = &mut this.aim().filled;
                filled.retain(|(id, _)| *id != slot);
                filled.push((slot.clone(), true));
            }
            let next = was_empty.then(|| words::next_empty(set, &slot)).flatten();
            let note = words::filled_text(&answer, &title, next.as_ref().map(|next| next.1));
            (Some(Place::Slot(next.map_or(slot, |next| next.0))), note)
        });
    }

    /// Edits the set as it shows here. `done` says where the tab goes and what happened. That is
    /// only for the tab as it is now, not after it was left or went on to something else.
    fn edit_from_suggestions(
        &self,
        action: &'static str,
        mut payload: Value,
        done: impl FnOnce(&Controller, &Value) -> (Option<Place>, String) + 'static,
    ) {
        let edits = &self.suggestions().edits;
        let edit = edits.get() + 1;
        let Some(Some((set, revision))) = self.suggestions().with(|open| {
            let shown = open.shown.as_ref().filter(|_| open.saving.is_none())?;
            let set = self.sets().open_id().filter(|_| shown.place.in_set())?;
            open.saving = Some(edit);
            Some((set, open.revision()))
        }) else {
            return;
        };
        edits.set(edit);
        if let Some(ui) = self.ui() {
            ui.global::<View>().set_saving(true);
        }
        payload["expectedRevision"] = revision;
        self.change_shown_set(&set, action, payload, move |this, result| {
            let done = result.map(|set| done(this, &set));
            let saving = this.suggestions().with(|open| open.saving).flatten();
            if saving != Some(edit) {
                if let Err(error) = done {
                    this.notice(&format!("{error:#}"), true);
                }
                return;
            }
            this.finish_edit();
            match done {
                Ok((place, note)) => {
                    this.suggestions().with(|open| {
                        open.place = place.unwrap_or(open.place.clone());
                        open.note = Some(note);
                    });
                    this.ask_soon(Duration::ZERO);
                }
                Err(error) => this.suggest_refused(&error, true),
            }
        });
    }

    fn finish_edit(&self) {
        self.suggestions().with(|open| open.saving = None);
        if let Some(ui) = self.ui() {
            ui.global::<View>().set_saving(false);
        }
    }

    // Presets. Their menu and forms are in `actions/suggest.rs`.

    /// The saved presets, which of them is in use, and the options as they are.
    pub(super) fn suggest_presets(&self) -> Option<(Vec<Value>, Option<String>, Value)> {
        let sheet = self.suggestions();
        let (presets, options) =
            sheet.with(|open| (open.presets.clone(), open.options.to_json()))?;
        let used = sheet.preset.borrow().clone();
        let used = used.filter(|id| presets.iter().any(|preset| preset["id"] == id.as_str()));
        let used = used.or_else(|| {
            let same = presets.iter().find(|preset| preset["options"] == options)?;
            Some(string(same, "id").to_owned())
        });
        Some((presets, used, options))
    }

    pub(super) fn use_preset(&self, id: &str) {
        let Some((presets, ..)) = self.suggest_presets() else {
            return;
        };
        if let Some(preset) = presets.iter().find(|preset| preset["id"] == id) {
            self.suggestions().preset.replace(Some(id.to_owned()));
            let options = SuggestOptions::from_json(&preset["options"]);
            self.use_options(options);
        }
    }

    /// Runs an action on the presets and shows what they are then.
    pub(super) fn change_presets(
        &self,
        action: &'static str,
        payload: Value,
        done: impl FnOnce(&Controller, Result<()>) + 'static,
    ) {
        let this = self.clone();
        self.run_action(action, payload, move |result| {
            let result = result.map(|presets| {
                let saved = presets["savedId"].as_str().map(str::to_owned);
                if saved.is_some() {
                    this.suggestions().preset.replace(saved);
                }
                this.suggestions()
                    .with(|open| open.presets = array(&presets["presets"]).to_vec());
                this.render_choices();
            });
            done(&this, result);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn genres_are_listed_once() {
        let track = |genre: &str| json!({"genre": genre});
        let mut tracks: Vec<_> = ["house", "Disco", "House", "", " Dub ", "disco"]
            .into_iter()
            .map(track)
            .collect();
        tracks.push(json!({"genre": "Old", "archived": true}));
        assert_eq!(genres(&tracks), ["Disco", "Dub", "House"]);
    }

    #[test]
    fn a_chosen_name_that_is_gone_can_be_switched_off() {
        let names = ["Dub", "House"].map(String::from);
        let chosen = ["HOUSE", "Gone"].map(String::from);
        let options = choices(&names, &chosen);
        let states: Vec<_> = options
            .iter()
            .map(|option| (option.name.as_str(), option.state))
            .collect();
        assert_eq!(states, [("Dub", 0), ("House", 2), ("Gone", 2)]);
    }

    #[test]
    fn an_undo_leads_back_to_what_was_filled_here() {
        let set = |tracks: [Option<&str>; 3], redo: Option<&str>| {
            let slots = tracks.iter().enumerate();
            let slots: Vec<_> = slots
                .map(|(id, track)| json!({"id": id.to_string(), "trackId": track}))
                .collect();
            json!({"slots": slots, "redo": redo})
        };
        let (full, undone) = (
            set([Some("a"), Some("b"), None], None),
            set([Some("a"), None, None], Some("Add b")),
        );
        let mut filled = vec![("1".to_owned(), true)];
        let back = Some(("1".to_owned(), Some(1)));
        assert_eq!(emptied(&mut filled, &full), None);
        assert_eq!(emptied(&mut filled, &undone), back);
        // Only once, and again after it was done again.
        assert_eq!(emptied(&mut filled, &undone), None);
        assert_eq!(emptied(&mut filled, &full), None);
        assert_eq!(emptied(&mut filled, &undone), back);
        // Another edit takes the way to do it again, and the slot is like any other.
        let edited = set([None, None, None], None);
        assert_eq!(emptied(&mut filled, &edited), None);
        assert!(filled.is_empty());
        // A new slot goes with its track.
        let mut filled = vec![("7".to_owned(), true)];
        assert_eq!(emptied(&mut filled, &undone), Some(("7".to_owned(), None)));
    }

    #[test]
    fn no_way_leads_to_a_slot_too_many() {
        let set = |slots: usize| -> Vec<Value> {
            let slots = 0..slots;
            slots
                .map(|id| json!({"id": id.to_string(), "trackId": "t"}))
                .collect()
        };
        let at = |id: usize| Place::Slot(id.to_string());
        let (room, mut full) = (set(MAX_SLOTS - 1), set(MAX_SLOTS));
        let last = MAX_SLOTS - 1;
        assert_eq!(usual_place(&[], |_| false), (Place::New, None));
        assert_eq!(usual_place(&room, |_| false), (Place::New, None));
        assert_eq!(usual_place(&full, |_| false), (at(last), Some(NO_ROOM)));
        assert_eq!(usual_place(&full, |id| id == "7"), (at(7), None));
        full[3]["trackId"] = Value::Null;
        assert_eq!(usual_place(&full, |_| false), (at(3), None));

        assert_eq!(beside(&room, &at(last - 1), true), Some(Place::New));
        assert_eq!(beside(&full, &at(last), true), None);
        assert_eq!(beside(&full, &at(last - 1), true), Some(at(last)));
        assert_eq!(beside(&room, &Place::New, true), None);
        assert_eq!(beside(&room, &Place::New, false), Some(at(last - 1)));
        assert_eq!(beside(&room, &at(0), false), None);
        assert_eq!(beside(&room, &Place::Slot("gone".into()), true), None);
    }
}
