//! The Suggestions sheet: which of the user's tracks fit a slot of the open set, and why.
//! See `ui/suggest.slint`.
//!
//! What shows is always one answer of the library, with the slot and the revision it was for. A
//! changed rule asks again and the old rows stay until the new ones are here.

mod words;

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};

use anyhow::Result;
use openlib::{PlaylistGone, library::MAX_SLOTS};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, Timer, TimerMode, VecModel};

use super::{
    Deck, MainWindow, SpectrogramState, Suggest as View, SuggestList, SuggestLoosen, SuggestRow,
    TableLayout, TagOption, Workspace,
    suggest_options::{BPM_MODES, CUSTOM, KEYS, List, SuggestOptions, Typed, accepted_keys},
    workspace::{Controller, array, fold, model, refill, string},
};
use words::Loosen;

/// Rows asked for at once, and how close to the end the view comes before there are more.
const PAGE: usize = 60;
const AHEAD: usize = 20;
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
    open: RefCell<Option<Sheet>>,
    rows: Rc<VecModel<SuggestRow>>,
    lists: [Rc<VecModel<TagOption>>; 4],
    /// The newest question, so a late answer does not cover a newer one.
    asked: Cell<u64>,
    /// The library has a question to answer, and there is another one after it.
    waiting: Cell<bool>,
    again: Cell<bool>,
    surprise: Cell<bool>,
    more: Cell<bool>,
    pause: Timer,
    slow: Timer,
    /// The preset used last, for as long as the app runs.
    preset: RefCell<Option<String>>,
    in_view: Cell<(usize, usize)>,
}

#[derive(Clone, Debug, PartialEq)]
enum Place {
    Slot(String),
    /// A new slot at the end.
    New,
}

/// The library's answer, without its rows, and the rows loaded so far.
struct Shown {
    place: Place,
    answer: Value,
    rows: Vec<Value>,
    loosen: Vec<Loosen>,
}

/// An edit made here, for ⌘Z.
struct Step {
    before: Value,
    after: Value,
    /// Where the sheet was.
    place: Place,
}

struct Sheet {
    set: String,
    /// What is asked about. What shows is in `shown`.
    place: Place,
    options: SuggestOptions,
    /// The BPM rule is typed, also when it says what another choice does.
    custom: bool,
    /// The options as the library remembers them.
    remembered: Value,
    presets: Vec<Value>,
    genres: Vec<String>,
    shown: Option<Shown>,
    steps: Vec<Step>,
    saving: bool,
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
    view.set_bpm_modes(model(BPM_MODES.map(Into::into).to_vec()));
    let this = controller.clone();
    view.on_choose(move |name, value| this.choose_rule(&name, value));
    let this = controller.clone();
    view.on_toggle(move |list, name| {
        if let Some((list, ..)) = LISTS.get(list.max(0) as usize) {
            this.change_options(|options| options.flip(*list, &name));
        }
    });
    let this = controller.clone();
    view.on_typed(move |finished| {
        this.ask_soon(if finished { Duration::ZERO } else { TYPING });
    });
    let this = controller.clone();
    view.on_reset(move || this.use_options(SuggestOptions::default(), false));
    let this = controller.clone();
    view.on_command(move |command| match command.as_str() {
        "close" => this.close_suggestions(),
        "presets" => this.preset_menu(),
        "surprise" => {
            this.suggestions().surprise.set(true);
            this.ask_soon(Duration::ZERO);
        }
        "undo" => this.undo_suggestion(),
        _ => {}
    });
    let this = controller.clone();
    view.on_go(move |forward| this.go_to_slot(forward));
    let this = controller.clone();
    view.on_play(move |index| this.play_suggestion(index));
    let this = controller.clone();
    view.on_put(move |index| this.put_in(index));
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

/// The place before or after this one, if there is any.
fn beside(slots: &[Value], place: &Place, forward: bool) -> Option<Place> {
    let at = match place {
        Place::Slot(id) => slots.iter().position(|slot| slot["id"] == id.as_str())?,
        Place::New => slots.len(),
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
        !sheet.waiting.get() && !sheet.more.get() && !sheet.pause.running()
    }

    /// Opens the sheet for a slot of the open set. Without one: the target, or the first empty
    /// slot, or a new one at the end.
    pub(super) fn open_suggestions(&self, slot: Option<&str>) {
        let Some(set) = self.sets().open_set() else {
            return;
        };
        let (place, note) = slot.map_or_else(
            || usual_place(array(&set["slots"]), |id| self.sets().is_target(id)),
            |slot| (Place::Slot(slot.to_owned()), None),
        );
        let id = string(&set, "id").to_owned();
        let request = self.suggestions().request();
        let this = self.clone();
        let queued = self.jobs().submit(
            |backend| backend.run("suggestPresets", json!({})),
            move |result| match result {
                Ok(presets) if this.suggestions().asked.get() == request => {
                    this.show_suggestions(id, place, note, &presets);
                }
                Ok(_) => {}
                Err(error) => this.notice(&format!("{error:#}"), true),
            },
        );
        if let Err(error) = queued {
            self.notice(&format!("{error:#}"), true);
        }
    }

    fn show_suggestions(
        &self,
        set: String,
        place: Place,
        note: Option<&'static str>,
        presets: &Value,
    ) {
        let Some(ui) = self.ui() else { return };
        // Something else has come up since it was asked for.
        if self.sets().open_id().as_ref() != Some(&set)
            || !ui.global::<Workspace>().get_form_title().is_empty()
            || ui.global::<TableLayout>().get_editor_open()
            || ui.global::<SpectrogramState>().get_open()
            || ui.global::<super::Curves>().get_open()
            || self.planning()
        {
            return;
        }
        let view = ui.global::<View>();
        let options = SuggestOptions::from_json(&presets["last"]);
        let genres = genres(&self.state().borrow().catalog.tracks);
        view.set_open_list(-1);
        view.set_filters_open(options.filter_count() > 0);
        let sheet = self.suggestions();
        sheet.open.replace(Some(Sheet {
            set,
            place,
            custom: options.bpm_mode() == CUSTOM,
            remembered: options.to_json(),
            options,
            presets: array(&presets["presets"]).to_vec(),
            genres,
            shown: None,
            steps: Vec::new(),
            saving: false,
            surprise: None,
            note: note.map(Into::into),
            playlists: Vec::new(),
        }));
        sheet.surprise.set(false);
        self.clear_answer(&view);
        view.set_title("Suggestions".into());
        view.set_no_energy("".into());
        view.set_saving(false);
        self.render_rules();
        view.set_open(true);
        self.watch_library();
        self.ask_now();
    }

    /// Empties everything that comes with an answer.
    fn clear_answer(&self, view: &View) {
        self.suggestions().rows.set_vec(Vec::new());
        view.set_cursor(0);
        view.set_loosen(model(Vec::new()));
        for clear in [
            View::set_before,
            View::set_before_key,
            View::set_after,
            View::set_after_key,
            View::set_plan,
            View::set_around,
            View::set_count,
            View::set_message,
            View::set_keys,
        ] {
            clear(view, "".into());
        }
        view.set_fill_label("Fill slot".into());
        view.set_note("".into());
        view.set_note_is_error(false);
    }

    pub(super) fn close_suggestions(&self) {
        let sheet = self.suggestions();
        if sheet.open.borrow().is_none() {
            return;
        }
        // What was changed a moment ago is still remembered for the next time.
        if sheet.pause.running() {
            self.read_typed();
        }
        self.remember_options();
        sheet.pause.stop();
        sheet.slow.stop();
        sheet.request();
        sheet.again.set(false);
        sheet.open.replace(None);
        sheet.rows.set_vec(Vec::new());
        if let Some(ui) = self.ui() {
            ui.global::<View>().set_slow(false);
            ui.global::<View>().set_open(false);
            ui.invoke_return_focus();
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
        let ask = self.suggestions().with(|open| {
            open.genres = genres(&self.state().borrow().catalog.tracks);
            !open.saving
        });
        if ask == Some(true) {
            self.ask_soon(PAUSE);
        }
    }

    /// The open set was drawn anew: another edit, a refresh, or it was closed.
    pub(super) fn suggest_set_changed(&self) {
        let sheet = self.suggestions();
        let now = self.sets().open_set().unwrap_or_default();
        let stale = sheet.with(|open| {
            if now["id"] != open.set.as_str() {
                return None;
            }
            let changed = open.shown.is_some() && open.revision() != now["revision"];
            Some(changed && !open.saving && !sheet.waiting.get())
        });
        match stale {
            Some(None) => self.close_suggestions(),
            Some(Some(true)) => self.ask_soon(Duration::ZERO),
            _ => {}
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
        self.read_typed();
        self.watch_playlist();
        if sheet.waiting.replace(true) {
            sheet.again.set(true);
            return;
        }
        self.remember_options();
        let surprise = sheet.surprise.take();
        let Some((set, place, payload)) = sheet.with(|open| {
            let mut payload = json!({
                "options": open.options.to_json(), "limit": PAGE, "surprise": surprise,
            });
            match &open.place {
                Place::Slot(id) => payload["slotId"] = json!(id),
                Place::New => payload["at"] = json!("end"),
            }
            if surprise && let Some(last) = &open.surprise {
                payload["notTrackId"] = json!(last);
            }
            (open.set.clone(), open.place.clone(), payload)
        }) else {
            return;
        };
        let this = self.clone();
        sheet.slow.start(TimerMode::SingleShot, SLOW, move || {
            // Slint still fires a timer that was stopped in the same round.
            let waiting = this.suggesting() && this.suggestions().waiting.get();
            if let Some(ui) = this.ui().filter(|_| waiting) {
                ui.global::<View>().set_slow(true);
            }
        });
        self.ask_set(&set, "suggestSlot", payload, move |this, result| {
            let sheet = this.suggestions();
            sheet.waiting.set(false);
            if sheet.again.take() {
                return this.ask_now();
            }
            sheet.slow.stop();
            if let Some(ui) = this.ui() {
                ui.global::<View>().set_slow(false);
            }
            if sheet.asked.get() != request {
                return;
            }
            match result {
                Ok(answer) => this.show_answer(place, answer),
                Err(error) => this.suggest_refused(&error, false),
            }
        });
    }

    fn show_answer(&self, place: Place, answer: Value) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let sheet = self.suggestions();
        let (answer, rows) = words::without_rows(answer);
        let pick = answer["pick"]["trackId"].as_str().map(str::to_owned);
        let cursor = view.get_cursor();
        let Some((cursor, moved, note)) = sheet.with(|open| {
            let same = open
                .shown
                .as_ref()
                .is_some_and(|shown| shown.place == place);
            // The chosen track stays chosen as long as it is among the first ones.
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
                place,
                loosen: words::loosen(&answer),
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
        let Some((set, revision)) = sheet.with(|open| (open.set.clone(), open.revision())) else {
            return;
        };
        if known["id"] == set.as_str() && known["revision"] != revision {
            self.ask_set(&set, "getSet", json!({}), |this, result| {
                if result.is_ok() {
                    this.render_set();
                    this.render_place();
                }
            });
        }
    }

    /// Which slot shows and what is beside it.
    fn render_place(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let open = self.suggestions().open.borrow();
        let Some(shown) = open.as_ref().and_then(|open| open.shown.as_ref()) else {
            return;
        };
        let answer = &shown.answer;
        let slot = answer["slot"].as_u64().unwrap_or(1) as usize;
        let slots = match shown.place {
            Place::Slot(_) => {
                let (filled, empty) = self.sets().filled_and_empty();
                filled + empty
            }
            Place::New => slot,
        };
        let around = words::around(answer, slots);
        view.set_title(words::heading(answer, slots).into());
        view.set_before(around.before.into());
        view.set_before_key(around.before_key.into());
        view.set_after(around.after.into());
        view.set_after_key(around.after_key.into());
        view.set_plan(around.plan.into());
        view.set_around(around.spoken.into());
        view.set_has_before(slot > 1);
        view.set_has_after(shown.place != Place::New && (slot < slots || slots < MAX_SLOTS));
        view.set_fill_label(words::fill_label(answer).into());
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
        let count = [string(answer, "message"), &words::count_text(answer)].join(" ");
        view.set_count(count.trim().into());
        let stuck = shown.rows.is_empty() && shown.loosen.is_empty();
        let stuck = if stuck {
            "Change a rule on the left to let tracks in."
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
                    spoken: loosen.spoken.as_str().into(),
                })
                .collect(),
        ));
        view.set_saving(open.saving);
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
            .map(|row| self.suggest_row(&state.catalog, row));
        refill(self.suggestions().rows.clone().into(), rows.collect());
    }

    fn suggest_row(&self, catalog: &super::workspace::Catalog, row: &Value) -> SuggestRow {
        let track = catalog.track(string(row, "trackId"));
        let cover = track.and_then(|track| self.table().cached_cover(track));
        SuggestRow {
            has_cover: cover.is_some(),
            cover: cover.unwrap_or_default(),
            ..words::row(row)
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
        let Some(Some((set, payload))) = sheet.with(|open| {
            let shown = open.shown.as_ref()?;
            let (loaded, total) = (shown.rows.len(), shown.answer["total"].as_u64()? as usize);
            if loaded >= total || sheet.in_view.get().1 + AHEAD < loaded {
                return None;
            }
            let mut payload = json!({
                "options": shown.answer["options"], "limit": 2 * PAGE, "offset": loaded,
                "expectedRevision": shown.answer["revision"],
            });
            match &shown.place {
                Place::Slot(id) => payload["slotId"] = json!(id),
                Place::New => payload["at"] = shown.answer["at"].clone(),
            }
            Some((open.set.clone(), payload))
        }) else {
            return;
        };
        sheet.more.set(true);
        let request = sheet.asked.get();
        self.ask_set(&set, "suggestSlot", payload, move |this, result| {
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
                    let known: HashSet<_> = shown
                        .rows
                        .iter()
                        .map(|row| string(row, "trackId").to_owned())
                        .collect();
                    for row in array(&answer["rows"]) {
                        if !known.contains(string(row, "trackId")) {
                            sheet.rows.push(this.suggest_row(&state.catalog, row));
                            shown.rows.push(row.clone());
                        }
                    }
                }
            });
        });
    }

    /// There is no answer to what is asked now, and why. Rows of an earlier question go, and
    /// with them what could be put in or loaded after them. The slot is shown as the panel
    /// knows it.
    fn show_unanswered(&self, why: &str) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let set = self.sets().open_set().unwrap_or_default();
        self.clear_answer(&view);
        view.set_title("Suggestions".into());
        view.set_has_before(false);
        view.set_has_after(false);
        self.suggestions().with(|open| {
            let slot = match &open.place {
                Place::Slot(id) => Some(id.as_str()),
                Place::New => None,
            };
            let state = self.state().borrow();
            let answer = words::unanswered(&set, slot, |id| state.catalog.track(id));
            open.shown = answer.map(|answer| Shown {
                place: open.place.clone(),
                answer,
                rows: Vec::new(),
                loosen: Vec::new(),
            });
        });
        self.render_place();
        self.render_rules_beside();
        view.set_message(why.into());
    }

    /// The library would not answer, or not take an edit of what showed.
    fn suggest_refused(&self, error: &anyhow::Error, edit: bool) {
        let text = format!("{error:#}");
        if !edit {
            self.show_unanswered(&text);
        }
        if error.downcast_ref::<PlaylistGone>().is_some()
            && let Some(ui) = self.ui()
        {
            ui.global::<View>().set_filters_open(true);
        }
        let Some(set) = self.suggestions().with(|open| open.set.clone()) else {
            return;
        };
        let request = self.suggestions().asked.get();
        // Whether that is because the set is not what it was, only the set can say.
        self.ask_set(&set, "getSet", json!({}), move |this, result| {
            let Ok(set) = result else {
                // It is gone. The refresh closes its tab, and the sheet with it.
                return this.refresh();
            };
            let slots = array(&set["slots"]);
            let Some(note) = this.suggestions().with(|open| {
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

    // The rules on the left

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
    fn use_options(&self, options: SuggestOptions, show_filters: bool) {
        self.suggestions().with(|open| {
            open.custom = options.bpm_mode() == CUSTOM;
            open.options = options;
        });
        if show_filters && let Some(ui) = self.ui() {
            ui.global::<View>().set_filters_open(true);
        }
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
        view.set_filter_count(options.filter_count() as i32);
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
            let keys = accepted_keys(open.options.key, key("previous"), key("next"));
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
        if view.get_note_is_error() || !view.get_note().is_empty() {
            return;
        }
        if let Some(shown) = &open.shown {
            let notes = array(&shown.answer["notes"]).iter();
            let notes: Vec<_> = notes.filter_map(Value::as_str).map(words::note).collect();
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
            let filters = |options: &SuggestOptions| options.to_json()["filters"].clone();
            let show = filters(&changed) != filters(&options);
            self.use_options(changed, show);
        }
        let rules = words::set_rules(&changes);
        if !rules.is_empty() {
            let note = match rules.len() {
                1 => "That rule is changed for the whole set.",
                _ => "Those rules are changed for the whole set.",
            };
            let payload = json!({"changes": {"rules": rules}});
            self.edit_from_suggestions("updateSet", payload, |_, _| note.into());
        }
    }

    // Slots

    fn go_to_slot(&self, forward: bool) {
        let set = self.sets().open_set().unwrap_or_default();
        let slots = array(&set["slots"]);
        let Some(Some((moved, no_room))) = self.suggestions().with(|open| {
            // What is being saved decides where the sheet goes.
            if open.saving {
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

    fn put_in(&self, index: i32) {
        let Some(Some((payload, place, title))) = self.suggestions().with(|open| {
            let row = open.row(index)?;
            let shown = open.shown.as_ref()?;
            let track = string(row, "trackId");
            let payload = match &shown.place {
                Place::Slot(id) => json!({"op": "fill", "slotId": id, "trackId": track}),
                Place::New => {
                    json!({"op": "insert", "at": shown.answer["at"], "trackIds": [track]})
                }
            };
            let title = super::workspace::title(row).to_owned();
            Some((payload, shown.place.clone(), title))
        }) else {
            return;
        };
        self.edit_from_suggestions("editSet", payload, move |open, set| {
            let answer = open.shown.as_ref().map(|shown| shown.answer.clone());
            let answer = answer.unwrap_or_default();
            let at = answer["slot"].as_u64().unwrap_or(1) as usize;
            let slot = match &place {
                Place::Slot(id) => id.clone(),
                Place::New => string(&set["slots"][at - 1], "id").to_owned(),
            };
            // A track that took another one's place leads nowhere else.
            let next = answer["current"]
                .is_null()
                .then(|| words::next_empty(set, &slot))
                .flatten();
            let note = words::filled_text(&answer, &title, next.as_ref().map(|next| next.1));
            open.place = Place::Slot(next.map_or(slot, |next| next.0));
            note
        });
    }

    /// Edits the set as it shows here. `done` moves the sheet on and says what happened.
    fn edit_from_suggestions(
        &self,
        action: &'static str,
        mut payload: Value,
        done: impl FnOnce(&mut Sheet, &Value) -> String + 'static,
    ) {
        let Some(Some((set, revision))) = self.suggestions().with(|open| {
            let ready = !open.saving && open.shown.is_some();
            ready.then(|| {
                open.saving = true;
                (open.set.clone(), open.revision())
            })
        }) else {
            return;
        };
        if let Some(ui) = self.ui() {
            ui.global::<View>().set_saving(true);
        }
        payload["expectedRevision"] = revision.clone();
        self.change_shown_set(&set, action, payload, move |this, result| {
            this.finish_edit();
            match result {
                Ok(set) => {
                    let sheet = this.suggestions();
                    sheet.with(|open| {
                        let place = open
                            .shown
                            .as_ref()
                            .map_or(open.place.clone(), |shown| shown.place.clone());
                        if set["revision"] != revision {
                            open.steps.push(Step {
                                before: revision,
                                after: set["revision"].clone(),
                                place,
                            });
                        }
                        open.note = Some(done(open, &set));
                    });
                    this.ask_soon(Duration::ZERO);
                }
                Err(error) => this.suggest_refused(&error, true),
            }
        });
    }

    fn finish_edit(&self) {
        self.suggestions().with(|open| open.saving = false);
        if let Some(ui) = self.ui() {
            ui.global::<View>().set_saving(false);
        }
    }

    /// Takes back what was put in from here, last first, as long as nothing came after it.
    fn undo_suggestion(&self) {
        let Some(step) = self.suggestions().with(|open| {
            if open.saving {
                return Err(None);
            }
            let step = open
                .steps
                .last()
                .map(|step| step.after.clone())
                .ok_or(Some("Nothing was put in from here yet."))?;
            open.saving = true;
            Ok((open.set.clone(), step))
        }) else {
            return;
        };
        let (set, revision) = match step {
            Ok(step) => step,
            Err(note) => {
                if let Some(note) = note {
                    self.suggest_note(note, false);
                }
                return;
            }
        };
        if let Some(ui) = self.ui() {
            ui.global::<View>().set_saving(true);
        }
        let payload = json!({"expectedRevision": revision});
        self.change_shown_set(&set, "undoSet", payload, move |this, result| {
            this.finish_edit();
            match result {
                Ok(set) => {
                    this.suggestions().with(|open| {
                        let Some(step) = open.steps.pop() else { return };
                        // The one before it can go next: the set is again what it made of it.
                        if let Some(earlier) = open.steps.last_mut()
                            && earlier.after == step.before
                        {
                            earlier.after = set["revision"].clone();
                        }
                        open.place = step.place;
                        open.note = Some(format!("Undone: {}", string(&set, "redo")));
                    });
                    this.ask_soon(Duration::ZERO);
                }
                Err(_) => {
                    this.suggestions().with(|open| open.steps.clear());
                    this.suggest_note(
                        "The set has changed since. Undo in the set goes back step by step.",
                        true,
                    );
                }
            }
        });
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
            let filters = options.filter_count() > 0;
            self.use_options(options, filters);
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
