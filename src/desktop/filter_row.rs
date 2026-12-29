//! The filter row: which filters stand in it, where, and what those are called that do not.
//! See `ui/filters.slint`.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use anyhow::{Context, Result, ensure};
use openlib::{same_key, wheel_position};
use serde_json::{Value, json};
use slint::{ComponentHandle, DataTransfer};

use super::{
    FilterPin, FilterRow as View, MainWindow, PinOption, Vibes, Workspace,
    actions::chosen_vibes,
    tint::key_code,
    workspace::{Catalog, Controller, Filters, State, array, fold, refill, string},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pin {
    Energy,
    Rating,
    Bpm,
    Key,
    Genre,
    Tags,
    Vibe,
    Prep,
}

impl Pin {
    /// In the standard order, as in `src/library/values.rs`.
    const ALL: [Self; 8] = [
        Self::Energy, Self::Rating, Self::Bpm, Self::Key, Self::Genre, Self::Tags, Self::Vibe,
        Self::Prep,
    ];

    fn id(self) -> &'static str {
        match self {
            Self::Energy => "energy",
            Self::Rating => "rating",
            Self::Bpm => "bpm",
            Self::Key => "key",
            Self::Genre => "genre",
            Self::Tags => "tags",
            Self::Vibe => "vibe",
            Self::Prep => "prep",
        }
    }

    fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|pin| pin.id() == id)
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Energy => "Energy",
            Self::Rating => "Rating",
            Self::Bpm => "BPM",
            Self::Key => "Key",
            Self::Genre => "Genre",
            Self::Tags => "Tags",
            Self::Vibe => "Vibe",
            Self::Prep => "Preparation",
        }
    }

    /// The least a button needs, whatever is chosen, and what it takes where there is room.
    /// It never depends on the choice, so choosing moves nothing.
    fn widths(self) -> (f32, f32) {
        match self {
            Self::Energy => (108.0, 112.0),
            Self::Rating => (86.0, 86.0),
            Self::Bpm => (96.0, 112.0),
            Self::Key => (72.0, 72.0),
            Self::Genre => (92.0, 150.0),
            Self::Tags => (80.0, 130.0),
            Self::Vibe => (88.0, 150.0),
            Self::Prep => (118.0, 136.0),
        }
    }
}

/// Both ends are included.
type Range = (Option<f64>, Option<f64>);

const STANDARD_RANGES: [Range; 8] = [
    (None, Some(99.99)),
    (Some(100.0), Some(115.0)),
    (Some(115.0), Some(122.0)),
    (Some(122.0), Some(126.0)),
    (Some(126.0), Some(130.0)),
    (Some(130.0), Some(140.0)),
    (Some(140.0), Some(160.0)),
    (Some(160.01), None),
];
const MAX_RANGES: usize = 20;
pub(super) const ANY_BPM: &str = "Any BPM";

/// What the user made of the row, as the library keeps it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct FilterRow {
    pins: Vec<Pin>,
    /// Empty for the standard ones.
    ranges: Vec<Range>,
}

impl Default for FilterRow {
    fn default() -> Self {
        Self {
            pins: Pin::ALL.into_iter().filter(|&pin| pin != Pin::Key).collect(),
            ranges: Vec::new(),
        }
    }
}

impl FilterRow {
    pub(super) fn read(saved: &Value) -> Self {
        if !saved["pins"].is_array() {
            return Self::default();
        }
        Self {
            pins: array(&saved["pins"])
                .iter()
                .filter_map(|id| Pin::parse(id.as_str()?))
                .collect(),
            ranges: array(&saved["bpmRanges"])
                .iter()
                .map(|range| (range[0].as_f64(), range[1].as_f64()))
                .collect(),
        }
    }

    fn write(&self) -> Value {
        let pins: Vec<_> = self.pins.iter().map(|pin| pin.id()).collect();
        json!({"pins": pins, "bpmRanges": self.ranges})
    }

    pub(super) fn ranges(&self) -> &[Range] {
        if self.ranges.is_empty() { &STANDARD_RANGES } else { &self.ranges }
    }
}

/// "Under 100" is stored as up to 99.99, so that it and "100–115" share no track.
fn below(max: f64) -> Option<f64> {
    ((max * 100.0).round() as i64 % 10 == 9).then(|| hundredths(max + 0.01))
}

fn above(min: f64) -> Option<f64> {
    ((min * 100.0).round() as i64 % 10 == 1).then(|| hundredths(min - 0.01))
}

fn hundredths(bpm: f64) -> f64 {
    (bpm * 100.0).round() / 100.0
}

pub(super) fn range_label((min, max): Range) -> String {
    match (min, max) {
        (Some(min), Some(max)) => format!("{min}–{max}"),
        (Some(min), None) => above(min).map_or_else(|| format!("From {min}"), |bpm| format!("Over {bpm}")),
        (None, Some(max)) => below(max).map_or_else(|| format!("Up to {max}"), |bpm| format!("Under {bpm}")),
        (None, None) => ANY_BPM.into(),
    }
}

/// The ranges as the sheet's text field has them.
fn write_ranges(ranges: &[Range]) -> String {
    let write = |&(min, max): &Range| match (min, max) {
        (Some(min), Some(max)) => format!("{min}–{max}"),
        (Some(min), None) => format!("{}-", hundredths(min - 0.01)),
        (None, max) => format!("-{}", hundredths(max.unwrap_or_default() + 0.01)),
    };
    ranges.iter().map(write).collect::<Vec<_>>().join(", ")
}

fn read_ranges(text: &str) -> Result<Vec<Range>> {
    let mut ranges = Vec::new();
    for part in text.split([',', ';', '\n']).map(str::trim).filter(|part| !part.is_empty()) {
        let plain = part.replace(['–', '—', '−'], "-");
        let (from, to) = plain.split_once('-').with_context(|| {
            format!("“{part}” is no range. Write two numbers, such as 120–124, or 160- for everything over 160.")
        })?;
        let bpm = |text: &str| -> Result<Option<f64>> {
            let text = text.trim();
            if text.is_empty() {
                return Ok(None);
            }
            let bpm: f64 = text
                .parse()
                .ok()
                .with_context(|| format!("“{text}” in “{part}” is not a BPM."))?;
            ensure!((20.0..=400.0).contains(&bpm), "“{part}”: a BPM is a number from 20 to 400.");
            Ok(Some(hundredths(bpm)))
        };
        let range = match (bpm(from)?, bpm(to)?) {
            (Some(from), Some(to)) => {
                ensure!(from < to, "“{part}” ends before it starts.");
                (Some(from), Some(to))
            }
            (Some(from), None) => (Some(hundredths(from + 0.01)), None),
            (None, Some(to)) => (None, Some(hundredths(to - 0.01))),
            (None, None) => anyhow::bail!("“{part}” has no BPM."),
        };
        if !ranges.contains(&range) {
            ranges.push(range);
        }
    }
    ensure!(ranges.len() <= MAX_RANGES, "Use at most {MAX_RANGES} BPM ranges. These are {}.", ranges.len());
    if ranges == STANDARD_RANGES {
        ranges.clear();
    }
    Ok(ranges)
}

/// The tempo choices and the active one. A range typed into the filter form is listed too.
pub(super) fn bpm_choices(ranges: &[Range], min: Option<f64>, max: Option<f64>) -> (Vec<String>, i32) {
    let mut options = vec![ANY_BPM.to_owned()];
    options.extend(ranges.iter().copied().map(range_label));
    let index = if (min, max) == (None, None) {
        0
    } else if let Some(index) = ranges.iter().position(|&range| range == (min, max)) {
        index + 1
    } else {
        options.push(range_label((min, max)));
        options.len() - 1
    };
    (options, index as i32)
}

/// A first entry for everything, the values, and the active one. One that was typed into the
/// form and fits none of them is listed last.
pub(super) fn choices(any: &str, values: &[String], active: &str, same: impl Fn(&str) -> bool) -> (Vec<String>, i32) {
    let mut options = vec![any.to_owned()];
    options.extend(values.iter().cloned());
    let index = if active.is_empty() {
        0
    } else {
        options.iter().skip(1).position(|value| same(value)).map_or_else(
            || {
                options.push(active.to_owned());
                options.len() - 1
            },
            |index| index + 1,
        )
    };
    (options, index as i32)
}

pub(super) fn key_choices(keys: &[String], active: &str) -> (Vec<String>, i32) {
    choices("Any key", keys, &key_code(active), |key| {
        same_key(key, active) || fold(key) == fold(active)
    })
}

/// The keys tracks have, once each whatever their spelling: around the wheel, then the others.
pub(super) fn keys_of(tracks: &[Value]) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for track in tracks {
        let stored = string(track, "key").trim();
        if !stored.is_empty() && seen.insert(stored) {
            let code = key_code(stored);
            if !keys.iter().any(|key| fold(key) == fold(&code)) {
                keys.push(code);
            }
        }
    }
    keys.sort_by_cached_key(|key| {
        let place = wheel_position(key).map_or((99, false), |(number, minor)| (number, !minor));
        (place, fold(key))
    });
    keys
}

pub(super) fn genres_of(tracks: &[Value]) -> Vec<String> {
    let genres: std::collections::BTreeSet<_> = tracks
        .iter()
        .map(|track| string(track, "genre").trim())
        .filter(|genre| !genre.is_empty())
        .collect();
    genres.into_iter().map(str::to_owned).collect()
}

fn span(min: Option<i64>, max: Option<i64>, top: i64) -> Option<String> {
    if (min, max) == (None, None) {
        return None;
    }
    let (min, max) = (min.unwrap_or(1), max.unwrap_or(top));
    Some(if min >= max {
        min.to_string()
    } else if max >= top {
        format!("{min}+")
    } else {
        format!("{min}–{max}")
    })
}

/// The last step of a scale.
fn top(pin: Pin) -> i32 {
    if pin == Pin::Energy { 10 } else { 5 }
}

/// The filter for these steps, 0 and 0 for none. No filter at all for what is not on the scale.
/// Up to the last step it has no upper end, so that a smart playlist says "at least".
fn ends(pin: Pin, from: i32, to: i32) -> Option<(Option<i32>, Option<i32>)> {
    if (from, to) == (0, 0) {
        return Some((None, None));
    }
    let valid = 1 <= from && from <= to && to <= top(pin);
    valid.then_some((Some(from), (from == to || to < top(pin)).then_some(to)))
}

/// What a filter is set to, or `None` when it is off.
fn value(pin: Pin, filters: &Filters, catalog: &Catalog) -> Option<String> {
    let text = |text: &str| (!text.is_empty()).then(|| text.to_owned());
    match pin {
        Pin::Energy => span(filters.energy_min.map(Into::into), filters.energy_max.map(Into::into), 10),
        Pin::Rating => span(filters.rating, filters.rating_max, 5).map(|stars| format!("{stars} ★")),
        Pin::Bpm => Some((filters.bpm_min, filters.bpm_max))
            .filter(|&range| range != (None, None))
            .map(range_label),
        Pin::Key => text(&key_code(&filters.key)),
        Pin::Genre => text(&filters.genre),
        Pin::Tags => text(&filters.tag),
        Pin::Vibe => text(&chosen_vibes(&filters.vibes, &catalog.vibes)),
        Pin::Prep => text(&filters.prep),
    }
}

/// The button of a scale: "Energy 7+", but "4+ ★", which says itself what it is.
fn button(pin: Pin, value: Option<&str>) -> String {
    match (pin, value) {
        (_, None) => pin.label().into(),
        (Pin::Rating, Some(value)) => value.into(),
        (_, Some(value)) => format!("{} {value}", pin.label()),
    }
}

/// The active filters that are not in the row, such as "Key 8A".
fn hidden(shown: &[Pin], filters: &Filters, catalog: &Catalog) -> Vec<String> {
    let mut names: Vec<String> = Pin::ALL
        .into_iter()
        .filter(|pin| !shown.contains(pin))
        .filter_map(|pin| Some(format!("{} {}", pin.label(), value(pin, filters, catalog)?)))
        .collect();
    if !filters.missing.is_empty() {
        let field = match filters.missing.as_str() {
            "energyLevel" => "energy",
            "vibes" => "vibe",
            "bpm" => "BPM",
            field => field,
        };
        names.push(format!("Missing {field}"));
    }
    names
}

const GUTTER: f32 = 24.0;
const GAP: f32 = 6.0;
const ICON: f32 = 30.0;
const SEARCH: f32 = 124.0;
const MORE: f32 = 46.0;
/// "Mixes with 12A" and its cross, and an icon with only the key.
const MIX: (f32, f32) = (134.0, 84.0);

/// Where everything in the row is. The only place that knows widths.
#[derive(Clone, Debug, Default, PartialEq)]
struct Layout {
    search: f32,
    mix: f32,
    mix_brief: bool,
    /// The filters in the row with where they start and how wide they are.
    pins: Vec<(Pin, f32, f32)>,
    more: f32,
    clear: (f32, f32),
    save: (f32, f32),
    tight: bool,
    names_add: bool,
    count: f32,
    activity: bool,
}

/// What the layout goes by, apart from what is active.
#[derive(Clone, Debug, Default, PartialEq)]
struct Room {
    width: f32,
    mix: bool,
    /// The pinned filters that have something to choose from.
    pins: Vec<Pin>,
}

impl Room {
    /// The filters that fit into this much. From the end of the user's order the inactive ones
    /// leave first.
    fn fitting(&self, room: f32, active: impl Fn(Pin) -> bool) -> Vec<Pin> {
        let mut pins = self.pins.clone();
        // While the window opens there can be less than no room.
        while !pins.is_empty() && pins.iter().map(|pin| pin.widths().0 + GAP).sum::<f32>() > room {
            let last = pins.iter().rposition(|&pin| !active(pin)).unwrap_or(pins.len() - 1);
            pins.remove(last);
        }
        pins
    }

    /// `kept` are the filters that were shown in the same room. They stay while the active ones
    /// are among them, so that a choice, or taking it back, moves nothing.
    fn layout(&self, active: impl Fn(Pin) -> bool, kept: Option<&[Pin]>) -> Layout {
        let width = self.width;
        // Small rows have most of the tools behind one button.
        let tight = width < 960.0;
        let names_add = width >= 800.0;
        let count = if width < 700.0 { 0.0 } else if width < 1300.0 { 98.0 } else { 132.0 };
        let add = if names_add { 108.0 } else { ICON };
        let tools = if tight { 2.0 } else { 3.0 } * (ICON + GAP) + add
            + if count > 0.0 { count + GAP + 4.0 + GAP } else { 0.0 };
        // The two sides are never closer than 12.
        let middle = width - 2.0 * GUTTER - tools - 12.0;
        let fixed = SEARCH + GAP + MORE + GAP + ICON;
        let room = middle - fixed - if self.mix { MIX.1 + GAP } else { 0.0 };
        let mut shown = self.fitting(room, &active);
        if let Some(kept) = kept
            && shown.iter().all(|pin| !active(*pin) || kept.contains(pin))
        {
            shown = kept.to_vec();
        }
        let least: f32 = shown.iter().map(|pin| pin.widths().0 + GAP).sum();
        let mut spare = (room - least).max(0.0);
        let mut take = |most: f32| {
            let taken = spare.min(most).floor();
            spare -= taken;
            taken
        };
        // What more room is used for, the most useful first.
        let mut search = SEARCH + take(52.0);
        let mut save = if take(ICON + GAP) >= ICON + GAP { ICON } else { 0.0 };
        let wanted: f32 = shown.iter().map(|pin| pin.widths().1 - pin.widths().0).sum();
        let extra = take(wanted);
        let share = if wanted > 0.0 { extra / wanted } else { 0.0 };
        let brief = self.mix && take(MIX.0 - MIX.1) < MIX.0 - MIX.1;
        search += take(88.0);
        let clear = if take(22.0) >= 22.0 { 52.0 } else { ICON };
        if save > 0.0 && take(148.0) >= 148.0 {
            save += 148.0;
        }
        let mut x = GUTTER + search + GAP;
        let mix = if !self.mix { 0.0 } else if brief { MIX.1 } else { MIX.0 };
        if self.mix {
            x += mix + GAP;
        }
        let mut pins = Vec::new();
        for pin in shown {
            let (least, most) = pin.widths();
            let width = (least + (most - least) * share).floor();
            pins.push((pin, x, width));
            x += width + GAP;
        }
        let clear = (x + MORE + GAP, clear);
        Layout {
            search,
            mix,
            mix_brief: brief,
            pins,
            more: x,
            clear,
            save: (clear.0 + clear.1 + GAP, save),
            tight,
            names_add,
            count,
            // Without a count the icon needs room that is really free.
            activity: count > 0.0 || spare >= ICON + 2.0 * GAP,
        }
    }
}

/// The sheet while it is open.
#[derive(Clone)]
struct Draft {
    order: Vec<Pin>,
    shown: Vec<Pin>,
}

impl Draft {
    fn of(row: &FilterRow) -> Self {
        let mut order = row.pins.clone();
        order.extend(Pin::ALL.into_iter().filter(|pin| !row.pins.contains(pin)));
        Self { order, shown: row.pins.clone() }
    }

    fn pins(&self) -> Vec<Pin> {
        self.order.iter().copied().filter(|pin| self.shown.contains(pin)).collect()
    }

    fn drop(&mut self, source: Pin, target: Pin, after: bool) {
        if source != target {
            self.order.retain(|&pin| pin != source);
            let at = self.order.iter().position(|&pin| pin == target).unwrap_or_default();
            self.order.insert(at + usize::from(after), source);
        }
    }
}

/// What the row remembers between two looks at it.
#[derive(Default)]
pub(super) struct Row {
    width: Cell<f32>,
    kept: RefCell<Option<(Room, Vec<Pin>)>>,
    draft: RefCell<Option<Draft>>,
}

struct PinDrag(Pin);

fn pin_drag(data: &DataTransfer) -> Option<Rc<PinDrag>> {
    data.user_data()?.downcast().ok()
}

pub(super) fn bind(ui: &MainWindow, controller: &Controller) {
    let view = ui.global::<View>();
    let this = controller.clone();
    view.on_resized(move |width| {
        this.filter_row().width.set(width);
        // Slint may be in the middle of a layout, or the library in one of a change.
        if let Ok(state) = this.state().try_borrow() {
            this.render_filter_row(&state);
        }
    });
    let this = controller.clone();
    view.on_open_menu(move |id| this.open_scale_filter(&id));
    let this = controller.clone();
    view.on_choose(move |id, from, to| {
        if let Some(pin) = Pin::parse(&id) {
            this.choose_scale(pin, from, to);
        }
    });
    let this = controller.clone();
    view.on_cancel_editor(move || this.close_filter_editor());
    let this = controller.clone();
    view.on_apply_editor(move || this.apply_filter_editor());
    let this = controller.clone();
    view.on_reset_editor(move || this.fill_filter_editor(&FilterRow::default()));
    let this = controller.clone();
    view.on_set_pinned(move |id, on| {
        this.edit_pins(|draft| {
            if let Some(pin) = Pin::parse(&id) {
                draft.shown.retain(|&shown| shown != pin);
                if on {
                    draft.shown.push(pin);
                }
            }
        });
    });
    let this = controller.clone();
    view.on_move_pin(move |index, by| {
        this.edit_pins(|draft| {
            let (from, to) = (index as usize, index.saturating_add(by) as usize);
            if from < draft.order.len() && to < draft.order.len() {
                draft.order.swap(from, to);
            }
        });
    });
    view.on_drag_pin(|id| {
        let mut data = DataTransfer::default();
        if let Some(pin) = Pin::parse(&id) {
            data.set_user_data(Rc::new(PinDrag(pin)));
        }
        data
    });
    view.on_can_drop_pin(|target, data| pin_drag(&data).is_some_and(|source| source.0.id() != target.as_str()));
    let this = controller.clone();
    view.on_drop_pin(move |target, after, data| {
        if let (Some(source), Some(target)) = (pin_drag(&data), Pin::parse(&target)) {
            this.edit_pins(|draft| draft.drop(source.0, target, after));
        }
    });
}

impl Controller {
    /// Puts the filters where they fit and says what is chosen.
    pub(super) fn render_filter_row(&self, state: &State) {
        let Some(ui) = self.ui() else { return };
        let row = self.filter_row();
        let (filters, catalog) = (&state.filters, &state.catalog);
        let mix = state.filters.mix.is_some() || !ui.global::<Workspace>().get_mix_label().is_empty();
        let on = |pin: Pin| value(pin, filters, catalog).is_some();
        let room = Room {
            width: row.width.get(),
            mix,
            pins: catalog
                .filter_row
                .pins
                .iter()
                .copied()
                .filter(|&pin| match pin {
                    Pin::Key => !catalog.keys.is_empty() || on(pin),
                    Pin::Genre => !catalog.genres.is_empty() || on(pin),
                    Pin::Tags => !catalog.tag_names.is_empty() || on(pin),
                    _ => true,
                })
                .collect(),
        };
        let resized = row.kept.borrow().as_ref().is_none_or(|(before, _)| before.width != room.width);
        let layout = {
            let kept = row.kept.borrow();
            let kept = kept.as_ref().filter(|(before, _)| *before == room);
            room.layout(on, kept.map(|(_, pins)| pins.as_slice()))
        };
        let shown: Vec<Pin> = layout.pins.iter().map(|&(pin, ..)| pin).collect();
        let place = |pin: Pin| layout.pins.iter().find(|&&(shown, ..)| shown == pin);

        let view = ui.global::<View>();
        // Every filter, so that an element stays when another one comes or goes.
        let order = Draft::of(&catalog.filter_row).order;
        let pins = order
            .into_iter()
            .map(|pin| {
                let value = value(pin, filters, catalog);
                let place = place(pin);
                FilterPin {
                    id: pin.id().into(),
                    shown: place.is_some(),
                    x: place.map_or(0.0, |place| place.1),
                    width: place.map_or(0.0, |place| place.2),
                    active: value.is_some(),
                    label: button(pin, value.as_deref()).into(),
                    spoken: format!(
                        "Filter by {}{}",
                        pin.label().to_lowercase(),
                        value.as_ref().map(|value| format!(": {}", value.replace('★', "stars"))).unwrap_or_default()
                    )
                    .into(),
                }
            })
            .collect();
        view.set_pins(refill(view.get_pins(), pins));
        view.set_search_width(layout.search);
        view.set_mix_width(layout.mix);
        view.set_mix_brief(layout.mix_brief);
        view.set_more_x(layout.more);
        view.set_clear_x(layout.clear.0);
        view.set_clear_width(layout.clear.1);
        view.set_save_x(layout.save.0);
        view.set_save_width(layout.save.1);
        view.set_tight(layout.tight);
        view.set_names_add(layout.names_add);
        view.set_count_width(layout.count);
        view.set_shows_activity(layout.activity);
        view.set_own(filters.own());
        let hidden = hidden(&shown, filters, catalog);
        view.set_hidden_count(hidden.len() as i32);
        view.set_hidden_names(hidden.join(", ").into());
        view.set_vibe_x(place(Pin::Vibe).map_or(layout.more, |place| place.1));
        let (keys, key) = key_choices(&catalog.keys, &filters.key);
        view.set_key_options(refill(view.get_key_options(), keys.into_iter().map(Into::into).collect()));
        view.set_key_index(key);
        if let Some(pin) = Pin::parse(&view.get_menu()) {
            // The chooser stays where it opened while its filter comes into the row.
            if resized {
                view.set_menu_x(place(pin).map_or(layout.more, |place| place.1));
            }
            show_scale(&view, pin, filters);
        }
        row.kept.replace(Some((room, shown)));
    }

    pub(super) fn open_scale_filter(&self, id: &str) {
        let Some((ui, pin)) = self.ui().zip(Pin::parse(id)) else { return };
        ui.global::<Vibes>().set_menu_open(false);
        self.prepare_scale(&ui, pin);
        ui.global::<View>().set_menu(pin.id().into());
    }

    /// What the chooser starts from. It is made anew each time it opens.
    fn prepare_scale(&self, ui: &MainWindow, pin: Pin) {
        let state = self.state().borrow();
        let view = ui.global::<View>();
        let x = view.get_pins();
        let place = slint::Model::iter(&x).find(|place| place.id == pin.id() && place.shown);
        view.set_menu_x(place.map_or(view.get_more_x(), |place| place.x));
        show_scale(&view, pin, &state.filters);
    }

    fn choose_scale(&self, pin: Pin, from: i32, to: i32) {
        let Some((from, to)) = ends(pin, from, to) else { return };
        {
            let mut state = self.state().borrow_mut();
            let filters = &mut state.filters;
            if pin == Pin::Energy {
                filters.energy_min = from.map(|level| level as u8);
                filters.energy_max = to.map(|level| level as u8);
            } else {
                filters.rating = from.map(Into::into);
                filters.rating_max = to.map(Into::into);
            }
        }
        self.filters_changed();
    }

    pub(super) fn open_filter_editor(&self) {
        let row = self.state().borrow().catalog.filter_row.clone();
        self.fill_filter_editor(&row);
        if let Some(ui) = self.ui() {
            ui.global::<View>().set_editor_open(true);
        }
    }

    fn fill_filter_editor(&self, row: &FilterRow) {
        self.filter_row().draft.replace(Some(Draft::of(row)));
        if let Some(ui) = self.ui() {
            let view = ui.global::<View>();
            view.set_ranges(write_ranges(row.ranges()).into());
            view.set_error("".into());
        }
        self.edit_pins(|_| {});
    }

    fn edit_pins(&self, change: impl FnOnce(&mut Draft)) {
        let mut draft = self.filter_row().draft.borrow_mut();
        let Some((ui, draft)) = self.ui().zip(draft.as_mut()) else { return };
        change(draft);
        let options = draft
            .order
            .iter()
            .map(|pin| PinOption {
                id: pin.id().into(),
                label: pin.label().into(),
                shown: draft.shown.contains(pin),
            })
            .collect();
        let view = ui.global::<View>();
        view.set_options(refill(view.get_options(), options));
    }

    fn close_filter_editor(&self) {
        self.filter_row().draft.take();
        if let Some(ui) = self.ui() {
            ui.global::<View>().set_editor_open(false);
            ui.invoke_return_focus();
        }
    }

    fn apply_filter_editor(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let ranges = match read_ranges(&view.get_ranges()) {
            Ok(ranges) => ranges,
            Err(error) => {
                view.set_error(format!("{error:#}").into());
                return;
            }
        };
        let pins = self.filter_row().draft.borrow().as_ref().map(Draft::pins);
        self.close_filter_editor();
        if let Some(pins) = pins {
            self.save_filter_row(FilterRow { pins, ranges });
        }
    }

    pub(super) fn unpin_filter(&self, id: &str) {
        let mut row = self.state().borrow().catalog.filter_row.clone();
        row.pins.retain(|pin| pin.id() != id);
        self.save_filter_row(row);
    }

    /// Shows it at once. What the library says to it comes with the next look at the library.
    fn save_filter_row(&self, row: FilterRow) {
        let payload = row.write();
        self.state().borrow_mut().catalog.filter_row = row;
        self.render_tracks();
        let this = self.clone();
        let queued = self.jobs().submit(
            move |backend| backend.run("setFilterRow", payload),
            move |result| {
                if let Err(error) = result {
                    this.notice(&format!("Could not save the filter row: {error:#}"), true);
                }
                this.refresh_again();
            },
        );
        if let Err(error) = queued {
            self.notice(&format!("Could not save the filter row: {error:#}"), true);
        }
    }
}

/// Tells the chooser what is chosen.
fn show_scale(view: &View, pin: Pin, filters: &Filters) {
    let (from, to) = match pin {
        Pin::Energy => (filters.energy_min.map(i64::from), filters.energy_max.map(i64::from)),
        _ => (filters.rating, filters.rating_max),
    };
    let on = from.is_some() || to.is_some();
    let step = |end: Option<i64>, open: i32| {
        if on { end.map_or(open, |end| end as i32).clamp(1, top(pin)) } else { 0 }
    };
    view.set_from(step(from, 1));
    view.set_to(step(to, top(pin)));
}

/// The name of a filter for its menu, unless it is always there.
pub(super) fn pin_label(id: &str) -> Option<&'static str> {
    Pin::parse(id).map(Pin::label)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_room(width: f32, mix: bool) -> Room {
        Room { width, mix, pins: FilterRow::default().pins }
    }

    fn ids(layout: &Layout) -> Vec<&'static str> {
        layout.pins.iter().map(|(pin, ..)| pin.id()).collect()
    }

    /// The left end of the tools on the right.
    fn tools(layout: &Layout, width: f32) -> f32 {
        let count = if layout.count > 0.0 { layout.count + 16.0 } else { 0.0 };
        width - GUTTER - count - if layout.tight { 72.0 } else { 108.0 }
            - if layout.names_add { 108.0 } else { 30.0 }
    }

    #[test]
    fn nothing_in_the_row_overlaps_or_is_cut() {
        for width in 560..2200 {
            for mix in [false, true] {
                let mut room = default_room(width as f32, mix);
                room.pins.insert(3, Pin::Key);
                let layout = room.layout(|pin| pin == Pin::Prep, None);
                let mut end = GUTTER + layout.search;
                if mix {
                    end += GAP + layout.mix;
                }
                for &(pin, x, wide) in &layout.pins {
                    assert!(x >= end + GAP, "{pin:?} at {width}");
                    assert!(wide >= pin.widths().0 && wide <= pin.widths().1);
                    end = x + wide;
                }
                assert!(layout.search >= SEARCH && layout.search <= 264.0);
                assert!(layout.more >= end + GAP && layout.clear.0 >= layout.more + MORE + GAP);
                end = layout.clear.0 + layout.clear.1;
                if layout.save.1 > 0.0 {
                    assert!(layout.save.0 >= end + GAP);
                    end = layout.save.0 + layout.save.1;
                }
                assert!(end + 12.0 <= tools(&layout, width as f32) + 0.01, "{width}: {layout:?}");
            }
        }
    }

    /// The row in windows of 820, 960, 1200, 1400 and 1900, and beside the cue editor and an open
    /// panel, where it is as wide as the table.
    #[test]
    fn more_room_shows_more_filters() {
        let shown = |width: f32, mix: bool| ids(&default_room(width, mix).layout(|_| false, None)).len();
        let widths = [608.0, 748.0, 988.0, 1188.0, 1688.0];
        assert_eq!(widths.map(|width| shown(width, false)), [2, 2, 3, 6, 7]);
        assert_eq!(widths.map(|width| shown(width, true)), [1, 1, 2, 5, 7]);
        assert_eq!([688.0, 888.0, 1388.0].map(|width| shown(width, false)), [3, 3, 7]);
    }

    #[test]
    fn a_window_that_only_just_opens_has_no_room_and_no_filters() {
        for width in [0.0, 100.0, 300.0] {
            assert!(ids(&default_room(width, true).layout(|_| true, None)).is_empty());
        }
    }

    #[test]
    fn active_filters_stay_longest_and_a_choice_moves_nothing() {
        let room = default_room(988.0, false);
        let rest = room.layout(|_| false, None);
        assert_eq!(ids(&rest), ["energy", "rating", "bpm"]);
        // Set in the form: it takes the place of the last one.
        let on = room.layout(|pin| pin == Pin::Vibe, None);
        assert_eq!(ids(&on), ["energy", "rating", "vibe"]);
        let kept: Vec<Pin> = on.pins.iter().map(|&(pin, ..)| pin).collect();
        // Taking it back or choosing another one that is there leaves the row alone.
        assert_eq!(room.layout(|_| false, Some(&kept)), on);
        assert_eq!(room.layout(|pin| pin == Pin::Energy, Some(&kept)), on);
        assert_eq!(ids(&room.layout(|pin| pin == Pin::Prep, Some(&kept))), ["energy", "rating", "prep"]);
        let none = Room { pins: Vec::new(), ..room };
        assert!(none.layout(|_| false, None).pins.is_empty());
    }

    #[test]
    fn ranges_are_read_as_they_are_written() {
        let standard = write_ranges(&STANDARD_RANGES);
        assert_eq!(standard, "-100, 100–115, 115–122, 122–126, 126–130, 130–140, 140–160, 160-");
        // The standard ones stay the standard ones.
        assert_eq!(read_ranges(&standard).unwrap(), []);
        assert_eq!(read_ranges("  ").unwrap(), []);
        let own = read_ranges("—90, 90 - 102.5,90–102.5, 170-,").unwrap();
        assert_eq!(own, [(None, Some(89.99)), (Some(90.0), Some(102.5)), (Some(170.01), None)]);
        assert_eq!(own.iter().copied().map(range_label).collect::<Vec<_>>(), ["Under 90", "90–102.5", "Over 170"]);
        assert_eq!(read_ranges(&write_ranges(&own)).unwrap(), own);
        let many: Vec<_> = (0..21).map(|step| format!("{}–{}", 100 + step, 101 + step)).collect();
        for (text, says) in [
            ("120", "no range"),
            ("120–fast", "not a BPM"),
            ("130–120", "ends before it starts"),
            ("120–120", "ends before it starts"),
            ("5–120", "from 20 to 400"),
            ("-", "no BPM"),
            (&many.join(","), "at most 20"),
        ] {
            let error = read_ranges(text).unwrap_err().to_string();
            assert!(error.contains(says), "{text}: {error}");
        }
    }

    #[test]
    fn bpm_choices_match_ranges_and_list_custom_ones() {
        let choices = |min, max| bpm_choices(&STANDARD_RANGES, min, max);
        assert_eq!(choices(None, None).1, 0);
        let (options, index) = choices(Some(122.0), Some(126.0));
        assert_eq!((options.len(), options[index as usize].as_str()), (9, "122–126"));
        assert_eq!((options[1].as_str(), options[8].as_str()), ("Under 100", "Over 160"));
        for (min, max, label) in [
            (Some(90.0), Some(100.0), "90–100"),
            (Some(90.0), None, "From 90"),
            (None, Some(124.5), "Up to 124.5"),
        ] {
            let (options, index) = choices(min, max);
            assert_eq!((index, options[9].as_str()), (9, label));
        }
    }

    #[test]
    fn keys_are_listed_once_around_the_wheel() {
        let tracks = ["8A", "Am", "12B", "2A", "2B", "", "weird", "10A", "Bm"].map(|key| json!({"key": key}));
        let keys = keys_of(&tracks);
        assert_eq!(keys, ["2A", "2B", "8A", "10A", "12B", "weird"]);
        assert_eq!(key_choices(&keys, "Am").1, 3);
        assert_eq!(key_choices(&keys, "").1, 0);
        let (options, index) = key_choices(&keys, "5A");
        assert_eq!((options[index as usize].as_str(), index), ("5A", 7));
    }

    #[test]
    fn buttons_and_hidden_filters_say_what_is_chosen() {
        let catalog = Catalog::default();
        let filters = Filters {
            energy_min: Some(7),
            rating: Some(4),
            key: "Am".into(),
            tag: "House".into(),
            missing: "artist".into(),
            ..Default::default()
        };
        let say = |pin, filters: &Filters| button(pin, value(pin, filters, &catalog).as_deref());
        assert_eq!(say(Pin::Energy, &filters), "Energy 7+");
        assert_eq!(say(Pin::Rating, &filters), "4+ ★");
        assert_eq!(say(Pin::Energy, &Filters::default()), "Energy");
        let scale = |energy_min, energy_max, rating, rating_max| Filters {
            energy_min, energy_max, rating, rating_max, ..Default::default()
        };
        let exact = scale(Some(5), Some(5), Some(5), None);
        assert_eq!((say(Pin::Energy, &exact), say(Pin::Rating, &exact)), ("Energy 5".into(), "5 ★".into()));
        let range = scale(Some(3), Some(6), Some(3), Some(4));
        assert_eq!((say(Pin::Energy, &range), say(Pin::Rating, &range)), ("Energy 3–6".into(), "3–4 ★".into()));
        assert_eq!(say(Pin::Rating, &scale(None, None, None, Some(2))), "1–2 ★");
        let up = scale(Some(7), Some(10), Some(4), Some(5));
        assert_eq!((say(Pin::Energy, &up), say(Pin::Rating, &up)), ("Energy 7+".into(), "4+ ★".into()));
        assert_eq!(hidden(&[Pin::Energy, Pin::Rating], &filters, &catalog), ["Key 8A", "Tags House", "Missing artist"]);
        assert_eq!(hidden(&Pin::ALL, &filters, &catalog), ["Missing artist"]);
    }

    #[test]
    fn only_steps_of_the_scale_become_a_filter() {
        assert_eq!(ends(Pin::Energy, 7, 7), Some((Some(7), Some(7))));
        assert_eq!(ends(Pin::Energy, 7, 10), Some((Some(7), None)));
        assert_eq!(ends(Pin::Rating, 5, 5), Some((Some(5), Some(5))));
        assert_eq!(ends(Pin::Rating, 2, 4), Some((Some(2), Some(4))));
        assert_eq!(ends(Pin::Rating, 0, 0), Some((None, None)));
        for (pin, from, to) in [(Pin::Rating, 7, 7), (Pin::Rating, 4, 6), (Pin::Energy, 1, 11), (Pin::Energy, 0, 3), (Pin::Energy, 5, 4)] {
            assert_eq!(ends(pin, from, to), None, "{pin:?} {from}–{to}");
        }
    }

    #[test]
    fn the_sheet_moves_and_hides_filters() {
        let mut draft = Draft::of(&FilterRow::default());
        assert_eq!(draft.order.last(), Some(&Pin::Key), "A filter that is not pinned comes after the others.");
        draft.shown.push(Pin::Key);
        draft.drop(Pin::Key, Pin::Energy, false);
        draft.shown.retain(|&pin| pin != Pin::Vibe);
        assert_eq!(draft.pins()[..3], [Pin::Key, Pin::Energy, Pin::Rating]);
        let row = FilterRow { pins: draft.pins(), ranges: read_ranges("120–124").unwrap() };
        assert_eq!(FilterRow::read(&row.write()), row);
        // Nothing pinned is a choice too.
        assert!(FilterRow::read(&json!({"pins": [], "bpmRanges": []})).pins.is_empty());
        assert_eq!(FilterRow::read(&Value::Null), FilterRow::default());
    }
}
