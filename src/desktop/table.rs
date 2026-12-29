mod waves;

use std::{
    cell::{Cell, RefCell},
    cmp::Ordering,
    collections::{HashMap, HashSet},
};

use anyhow::Result;
use openlib::Backend;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use slint::{ComponentHandle, DataTransfer};

use super::{
    ColumnOption, MainWindow, TableLayout, TrackColumn, TrackRow, Workspace, legacy_storage, tint,
    wave_image::{Look, Style},
    workspace::{Controller, fold, refill, shown, string, tags},
};

#[derive(Clone, Copy)]
struct Column {
    id: &'static str,
    label: &'static str,
    width: u16,
    numeric: bool,
}

const fn column(id: &'static str, label: &'static str, width: u16) -> Column {
    Column {
        id,
        label,
        width,
        numeric: false,
    }
}
const fn numeric(id: &'static str, label: &'static str, width: u16) -> Column {
    Column {
        id,
        label,
        width,
        numeric: true,
    }
}

const TITLE: Column = column("title", "Title", 156);
const COLUMNS: &[Column] = &[
    column("waveform", "Waveform", 130),
    numeric("bpm", "BPM", 72),
    column("key", "Key", 42),
    numeric("rating", "Rating", 92),
    column("genre", "Genre", 110),
    numeric("duration", "Time", 72),
    numeric("energyLevel", "Energy", 76),
    column("vibes", "Vibe", 130),
    column("artist", "Artist", 114),
    column("tags", "Tags", 76),
    column("cueCount", "Cues", 58),
    column("album", "Album", 145),
    column("albumArtist", "Album artist", 130),
    numeric("year", "Year", 66),
    column("comment", "Comment", 200),
    column("label", "Label", 120),
    column("remixer", "Remixer", 130),
    column("composer", "Composer", 130),
    column("grouping", "Grouping", 120),
    column("mix", "Mix", 120),
    numeric("trackNumber", "Track #", 72),
    column("addedAt", "Date added", 115),
    column("audioSpecs", "Audio specs", 230),
];

const SELECT_WIDTH: f32 = 40.0;
/// What is left free after the last column.
const TAIL: f32 = 14.0;
/// What the two buttons on the row under the pointer take of its end.
const ROW_BUTTONS: f32 = 72.0;

/// What is left free after these columns, so that the buttons cover none that takes clicks.
fn tail<'a>(columns: impl DoubleEndedIterator<Item = (&'a str, f32)>) -> f32 {
    let mut after = 0.0;
    for (id, width) in columns.rev() {
        match id {
            "rating" | "tags" => return (ROW_BUTTONS - after).max(TAIL),
            // It may be left out.
            "genre" => {}
            _ => after += width,
        }
    }
    TAIL
}

const BATCH_SIZE: usize = 16;
const COVER_BATCH_SIZE: usize = 12;
/// Beyond this many tracks (about 40 MB), covers outside the view are forgotten.
const COVER_LIMIT: usize = 2000;

#[derive(Clone, Deserialize, Serialize)]
struct Preferences {
    visible: HashSet<String>,
    order: Vec<String>,
    #[serde(default)]
    widths: HashMap<String, u16>,
    density: String,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            order: COLUMNS.iter().map(|column| column.id.to_owned()).collect(),
            visible: COLUMNS
                .iter()
                .take(6)
                .map(|column| column.id.to_owned())
                .collect(),
            widths: HashMap::new(),
            density: "default".into(),
        }
    }
}

impl Preferences {
    fn read(value: Value) -> Self {
        serde_json::from_value(value).unwrap_or_default()
    }

    fn columns(&self) -> impl Iterator<Item = &Column> {
        std::iter::once(&TITLE).chain(
            self.order
                .iter()
                .filter(|id| self.visible.contains(id.as_str()))
                .filter_map(|id| find_column(id)),
        )
    }

    fn width(&self, column: &Column) -> u16 {
        self.widths.get(column.id).copied().unwrap_or(column.width)
    }
}

struct CachedSpecs {
    path: String,
    specs: Value,
}

struct CachedCover {
    path: String,
    image: Option<slint::Image>,
}

pub(super) struct Table {
    preferences: RefCell<Preferences>,
    draft: RefCell<Option<Preferences>>,
    specs: RefCell<HashMap<String, CachedSpecs>>,
    covers: RefCell<HashMap<String, CachedCover>>,
    visible: Cell<(usize, usize)>,
    pending: Cell<bool>,
    covers_pending: Cell<bool>,
    pub(super) waves: waves::Waves,
}

impl Table {
    pub fn new(backend: &Backend, import_legacy: bool) -> Result<Self> {
        let mut prefs = backend.run("getTablePreferences", json!({}))?;
        let key = "openlib.trackTable.v1";
        if import_legacy
            && prefs["configured"] != true
            && let Some(legacy) = legacy_storage::read(key)
                .into_iter()
                .find(|(name, _)| name == key)
                .and_then(|(_, data)| serde_json::from_str::<Value>(&data).ok())
                .filter(Value::is_object)
        {
            prefs = backend.run("setTablePreferences", legacy)?;
        }
        Ok(Self {
            preferences: RefCell::new(Preferences::read(prefs)),
            draft: RefCell::default(),
            specs: RefCell::default(),
            covers: RefCell::default(),
            visible: Cell::new((0, 40)),
            pending: Cell::new(false),
            covers_pending: Cell::new(false),
            waves: waves::Waves::default(),
        })
    }

    pub fn publish(&self, ui: &MainWindow) {
        let view = ui.global::<TableLayout>();
        let layout = self.preferences.borrow();
        let active_cols: Vec<_> = layout.columns().collect();
        let flex_id = ["title", "waveform", "artist", "tags", "album", "comment", "genre"]
            .into_iter()
            .find(|&candidate| {
                !layout.widths.contains_key(candidate)
                    && active_cols.iter().any(|col| col.id == candidate)
            })
            .or_else(|| {
                active_cols
                    .iter()
                    .find(|col| !layout.widths.contains_key(col.id))
                    .map(|col| col.id)
            });
        let shares = |column: &Column| {
            column.id == "waveform"
                && flex_id.is_some_and(|id| id != "waveform")
                && !layout.widths.contains_key("waveform")
        };
        let elastic = active_cols.iter().find(|column| shares(column));
        view.set_elastic_width(elastic.map_or(0.0, |column| layout.width(column).into()));
        view.set_genre_yields(
            !layout.widths.contains_key("genre") && layout.visible == Preferences::default().visible,
        );
        view.set_genre_width(find_column("genre").map_or(0.0, |column| column.width.into()));
        let columns = active_cols
            .into_iter()
            .map(|column| TrackColumn {
                id: column.id.into(),
                label: column.label.into(),
                width: layout.width(column).into(),
                numeric: column.numeric,
                flexible: flex_id == Some(column.id),
                elastic: shares(column),
            })
            .collect::<Vec<_>>();
        let tail = tail(columns.iter().map(|column| (column.id.as_str(), column.width)));
        view.set_tail(tail);
        view.set_total_width(SELECT_WIDTH + tail + columns.iter().map(|column| column.width).sum::<f32>());
        view.set_columns(refill(view.get_columns(), columns));
        view.set_artist_inline(!layout.visible.contains("artist"));
        view.set_row_height(if layout.density == "compact" {
            29.0
        } else {
            48.0
        });
    }

    fn publish_editor(&self, ui: &MainWindow) {
        let view = ui.global::<TableLayout>();
        let draft = self.draft.borrow();
        let Some(prefs) = draft.as_ref() else { return };
        view.set_compact(prefs.density == "compact");
        view.set_options(refill(
            view.get_options(),
            prefs
                .order
                .iter()
                .filter_map(|id| {
                    let column = find_column(id)?;
                    Some(ColumnOption {
                        id: id.as_str().into(),
                        label: column.label.into(),
                        shown: prefs.visible.contains(id),
                    })
                })
                .collect(),
        ));
    }

    pub fn update_row(&self, row: &mut TrackRow, track: &Value) {
        (row.energy, row.energy_level, row.energy_estimated) = super::actions::energy_cell(track);
        row.vibe = string(track, "vibeWords").into();
        row.tags = tags(track).into();
        row.album = string(track, "album").into();
        row.album_artist = string(track, "albumArtist").into();
        row.year = shown(&track["year"]).into();
        row.comment = string(track, "comment").into();
        row.label = string(track, "label").into();
        row.remixer = string(track, "remixer").into();
        row.composer = string(track, "composer").into();
        row.grouping = string(track, "grouping").into();
        row.mix = string(track, "mix").into();
        row.track_number = shown(&track["trackNumber"]).into();
        let date = string(track, "addedAt");
        row.added_at = date.split_once('T').map_or(date, |(date, _)| date).into();
        let (colors, loops) = cue_pips(track);
        row.cue_colors = colors;
        row.cue_loops = loops;
        row.audio_specs = self.cached_display(track).unwrap_or_default().into();
        if let Some(img) = self.cached_cover(track) {
            row.cover = img;
            row.has_cover = true;
        } else {
            row.cover = slint::Image::default();
            row.has_cover = false;
        }
    }

    /// The first and last row the table last asked to have ready, margins included.
    #[cfg(debug_assertions)]
    pub fn visible_range(&self) -> (usize, usize) {
        self.visible.get()
    }

    /// Cached covers, and whether each of `ids` is one of them.
    #[cfg(debug_assertions)]
    pub fn cover_cache<'a>(&self, ids: impl Iterator<Item = &'a str>) -> (usize, bool) {
        let cache = self.covers.borrow();
        let mut ids = ids;
        (cache.len(), ids.all(|id| cache.contains_key(id)))
    }

    pub fn cached_cover(&self, track: &Value) -> Option<slint::Image> {
        let cache = self.covers.borrow();
        let entry = cache.get(string(track, "id"))?;
        (entry.path == string(track, "path"))
            .then(|| entry.image.clone())
            .flatten()
    }

    /// Covers still to decode: `first` wherever it is, then the table's visible window.
    pub fn cover_batch<'a>(
        &self,
        first: impl Iterator<Item = &'a Value>,
        tracks: impl Iterator<Item = &'a Value>,
    ) -> Vec<(String, String)> {
        if self.covers_pending.get() {
            return Vec::new();
        }
        let cache = self.covers.borrow();
        let mut seen = HashSet::new();
        let batch: Vec<_> = first
            .chain(self.window(tracks))
            .filter_map(|track| {
                if track["missing"] == true {
                    return None;
                }
                let id = string(track, "id");
                let path = string(track, "path");
                let cached = cache.get(id).is_some_and(|entry| entry.path == path);
                (!cached && seen.insert(id)).then(|| (id.to_owned(), path.to_owned()))
            })
            .take(COVER_BATCH_SIZE)
            .collect();
        self.covers_pending.set(!batch.is_empty());
        batch
    }

    fn window_bounds(&self) -> (usize, usize) {
        let (start, end) = self.visible.get();
        (start.saturating_sub(6), end.max(start + 24) + 12)
    }

    /// The visible rows and a margin around them.
    fn window<'a>(
        &self,
        tracks: impl Iterator<Item = &'a Value>,
    ) -> impl Iterator<Item = &'a Value> {
        let (first, last) = self.window_bounds();
        tracks.skip(first).take(last.saturating_sub(first))
    }

    pub fn wave_batch<'a>(
        &self,
        tracks: impl Iterator<Item = &'a Value>,
    ) -> Option<waves::Batch> {
        if !self.preferences.borrow().visible.contains("waveform") {
            return None;
        }
        self.waves.batch(&self.window(tracks).collect::<Vec<_>>())
    }

    pub fn receive_covers(
        &self,
        decoded: Vec<(String, String, Option<(u32, u32, Vec<u8>)>)>,
    ) -> HashSet<String> {
        let mut cache = self.covers.borrow_mut();
        let mut updated = HashSet::new();
        for (id, path, pixels) in decoded {
            let image = pixels.map(|(w, h, rgba)| {
                let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
                    &rgba, w, h,
                );
                slint::Image::from_rgba8(buf)
            });
            if image.is_some() {
                updated.insert(id.clone());
            }
            cache.insert(id, CachedCover { path, image });
        }
        self.covers_pending.set(false);
        updated
    }

    /// Past the limit, forgets the covers outside the view and `keep`. Returns their tracks.
    pub fn trim_covers(&self, keep: &mut Vec<String>, visible: &[String]) -> HashSet<String> {
        let mut cache = self.covers.borrow_mut();
        if cache.len() <= COVER_LIMIT {
            return HashSet::new();
        }
        let (first, last) = self.window_bounds();
        keep.extend(visible.iter().take(last).skip(first).cloned());
        let keep: HashSet<&String> = keep.iter().collect();
        cache
            .extract_if(|id, _| !keep.contains(id))
            .map(|(id, _)| id)
            .collect()
    }

    pub fn cached_display(&self, track: &Value) -> Option<String> {
        let cache = self.specs.borrow();
        get_cached(&cache, track).map(format_specs)
    }

    pub fn specification_batch<'a>(
        &self,
        tracks: impl Iterator<Item = &'a Value>,
        sort: &str,
    ) -> Vec<(String, String)> {
        if self.pending.get()
            || !(sort == "audioSpecs" || self.preferences.borrow().visible.contains("audioSpecs"))
        {
            return Vec::new();
        }
        let cache = self.specs.borrow();
        let todo = |track: &Value| {
            (track["missing"] != true && get_cached(&cache, track).is_none())
                .then(|| (string(track, "id").into(), string(track, "path").into()))
        };
        let batch: Vec<_> = if sort == "audioSpecs" {
            tracks.filter_map(todo).take(BATCH_SIZE).collect()
        } else {
            let (start, end) = self.visible.get();
            tracks
                .skip(start)
                .take(end.saturating_sub(start))
                .filter_map(todo)
                .take(BATCH_SIZE)
                .collect()
        };
        self.pending.set(!batch.is_empty());
        batch
    }

    pub fn receive_specs(&self, batch: Vec<(String, String)>, value: Value) {
        let mut cache = self.specs.borrow_mut();
        for (id, path) in batch {
            let specs = value[&id].clone();
            cache.insert(id, CachedSpecs { path, specs });
        }
        self.pending.set(false);
    }

    pub fn specs_pending<'a>(&self, mut tracks: impl Iterator<Item = &'a Value>) -> bool {
        let cache = self.specs.borrow();
        tracks.any(|track| track["missing"] != true && get_cached(&cache, track).is_none())
    }

    pub fn sort_tracks(&self, tracks: &mut [&Value], field: &str, descending: bool) {
        let compare_direction = |order: Ordering| if descending { order.reverse() } else { order };
        let sort_number = |track: &Value| {
            if field == "cueCount" {
                Some(
                    track["cues"]
                        .as_array()
                        .map_or(0.0, |cues| cues.len() as f64),
                )
            } else {
                track[field].as_f64().filter(|value| *value != 0.0)
            }
        };
        if field == "audioSpecs" {
            let specs = self.specs.borrow();
            if tracks
                .iter()
                .any(|track| track["missing"] != true && get_cached(&specs, track).is_none())
            {
                return;
            }
            tracks.sort_by(|first, second| {
                compare_optional(
                    get_cached(&specs, first).filter(|data| !data.is_null()),
                    get_cached(&specs, second).filter(|data| !data.is_null()),
                    |left, right| {
                        for key in ["sampleRate", "bitDepth", "bitrateKbps"] {
                            let compared = compare_optional(
                                left[key].as_f64(),
                                right[key].as_f64(),
                                |a, b| compare_direction(a.total_cmp(&b)),
                            );
                            if compared != Ordering::Equal {
                                return compared;
                            }
                        }
                        compare_direction(string(left, "codec").cmp(string(right, "codec")))
                    },
                )
            });
        } else if field == "cueCount" || find_column(field).is_some_and(|col| col.numeric) {
            tracks.sort_by(|first, second| {
                compare_optional(sort_number(first), sort_number(second), |left, right| {
                    compare_direction(left.total_cmp(&right))
                })
            });
        } else if !field.is_empty() {
            // The words stand beside their tracks: looking them up for every comparison took
            // longer than comparing them.
            let mut keyed = Vec::with_capacity(tracks.len());
            for track in tracks.iter() {
                let key = if field == "tags" {
                    fold(&tags(track))
                } else if field == "vibes" {
                    fold(string(track, "vibeWords"))
                } else if field == "key" {
                    fold(&tint::key_code(string(track, field)))
                } else {
                    fold(string(track, field))
                };
                keyed.push((key, *track));
            }
            keyed.sort_by(|(left, _), (right, _)| {
                compare_optional(
                    (!left.is_empty()).then_some(left.as_str()),
                    (!right.is_empty()).then_some(right.as_str()),
                    |left, right| compare_direction(natural_cmp(left, right)),
                )
            });
            for (place, (_, track)) in tracks.iter_mut().zip(keyed) {
                *place = track;
            }
        }
    }
}

fn cue_pips(track: &Value) -> (slint::SharedString, slint::SharedString) {
    const COLORS: &[&str] = &[
        "#22d3ee", "#818cf8", "#f472b6", "#fb923c", "#facc15", "#34d399", "#f87171", "#a3e635",
    ];
    let Some(cues) = track["cues"].as_array().filter(|cues| !cues.is_empty()) else {
        return ("".into(), "".into());
    };
    let mut colors = Vec::with_capacity(6);
    let mut loops = Vec::with_capacity(6);
    for (idx, cue) in cues.iter().take(6).enumerate() {
        let slot = cue["slot"].as_u64().filter(|s| *s < 8).map_or(idx, |s| s as usize);
        let color = cue["color"]
            .as_str()
            .filter(|color| {
                color.strip_prefix('#').is_some_and(|hex| {
                    hex.len() == 6 && hex.bytes().all(|digit| digit.is_ascii_hexdigit())
                })
            })
            .unwrap_or(COLORS[slot % COLORS.len()]);
        colors.push(color);
        loops.push(if cue["type"] == "loop" { "1" } else { "0" });
    }
    (colors.join(",").into(), loops.join(",").into())
}

fn get_cached<'a>(cache: &'a HashMap<String, CachedSpecs>, track: &Value) -> Option<&'a Value> {
    let source = cache.get(string(track, "id"))?;
    (track["missing"] != true && source.path == string(track, "path")).then_some(&source.specs)
}

pub(super) fn format_specs(specs: &Value) -> String {
    let mut parts = Vec::with_capacity(4);
    if let Some(codec) = specs["codec"].as_str().filter(|codec| !codec.is_empty()) {
        parts.push(codec.to_owned());
    }
    if let Some(depth) = specs["bitDepth"].as_u64() {
        parts.push(format!("{depth}-bit"));
    }
    if let Some(rate) = specs["sampleRate"].as_f64() {
        parts.push(format!("{} kHz", rate / 1000.0));
    }
    if let Some(rate) = specs["bitrateKbps"].as_u64() {
        parts.push(format!("{rate} kbps"));
    }
    parts.join(" · ")
}

fn find_column(id: &str) -> Option<&'static Column> {
    COLUMNS.iter().find(|column| column.id == id)
}

fn compare_optional<T>(
    left: Option<T>,
    right: Option<T>,
    compare: impl FnOnce(T, T) -> Ordering,
) -> Ordering {
    match (left, right) {
        (Some(left), Some(right)) => compare(left, right),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn natural_cmp(mut left: &str, mut right: &str) -> Ordering {
    loop {
        if left.is_empty() || right.is_empty() {
            return left.cmp(right);
        }
        let len = |part: &str| part.bytes().take_while(u8::is_ascii_digit).count();
        let (left_digits, right_digits) = (len(left), len(right));
        let next = if left_digits > 0 && right_digits > 0 {
            let (number, next_left) = left.split_at(left_digits);
            let (other, next_right) = right.split_at(right_digits);
            left = next_left;
            right = next_right;
            let number = number.trim_start_matches('0');
            let other = other.trim_start_matches('0');
            number
                .len()
                .cmp(&other.len())
                .then_with(|| number.cmp(other))
        } else {
            let (a, b) = (left.chars().next().unwrap(), right.chars().next().unwrap());
            left = &left[a.len_utf8()..];
            right = &right[b.len_utf8()..];
            a.cmp(&b)
        };
        if next != Ordering::Equal {
            return next;
        }
    }
}

pub(super) fn bind(ui: &MainWindow, controller: &Controller) {
    let global = ui.global::<TableLayout>();
    controller.table().publish(ui);
    let this = controller.clone();
    global.on_open_editor(move || {
        let Some(ui) = this.ui() else { return };
        let table = this.table();
        table
            .draft
            .replace(Some(table.preferences.borrow().clone()));
        table.publish_editor(&ui);
        ui.global::<TableLayout>().set_editor_open(true);
    });
    let this = controller.clone();
    global.on_cancel_editor(move || close_editor(&this));
    let this = controller.clone();
    global.on_apply_editor(move || {
        let draft = this.table().draft.take();
        if let Some(prefs) = draft {
            close_editor(&this);
            save_preferences(&this, prefs);
        }
    });
    let this = controller.clone();
    global.on_reset_editor(move || {
        let table = this.table();
        table.draft.replace(Some(Preferences::default()));
        if let Some(ui) = this.ui() {
            table.publish_editor(&ui);
        }
    });
    let this = controller.clone();
    global.on_set_compact(move |compact| {
        if let Some(prefs) = this.table().draft.borrow_mut().as_mut() {
            prefs.density = if compact { "compact" } else { "default" }.into();
        }
    });
    let this = controller.clone();
    global.on_set_visible(move |id, shown| {
        let table = this.table();
        if let Some(prefs) = table.draft.borrow_mut().as_mut() {
            if shown {
                prefs.visible.insert(id.into());
            } else {
                prefs.visible.remove(id.as_str());
            }
        }
        if let Some(ui) = this.ui() {
            table.publish_editor(&ui);
        }
    });
    let this = controller.clone();
    global.on_move_column(move |index, movement| {
        let table = this.table();
        if let Some(prefs) = table.draft.borrow_mut().as_mut() {
            let from = index as usize;
            let to = index.saturating_add(movement) as usize;
            if from < prefs.order.len() && to < prefs.order.len() {
                prefs.order.swap(from, to);
            }
        }
        if let Some(ui) = this.ui() {
            table.publish_editor(&ui);
        }
    });
    global.on_drag_column(|id| {
        let mut data = DataTransfer::default();
        data.set_user_data(std::rc::Rc::new(ColumnDrag(id.to_string())));
        data
    });
    global.on_can_drop_column(|target, data| {
        column_drag(&data).is_some_and(|source| source.0 != target.as_str())
    });
    let this = controller.clone();
    global.on_drop_column(move |target, after, data| {
        let Some(source) = column_drag(&data) else {
            return;
        };
        let table = this.table();
        if let Some(prefs) = table.draft.borrow_mut().as_mut()
            && let Some(source) = prefs.order.iter().position(|id| id == &source.0)
            && prefs.order.iter().any(|id| id == target.as_str())
            && prefs.order[source] != target.as_str()
        {
            let id = prefs.order.remove(source);
            let index = prefs
                .order
                .iter()
                .position(|id| id == target.as_str())
                .unwrap();
            prefs.order.insert(index + usize::from(after), id);
        }
        if let Some(ui) = this.ui() {
            table.publish_editor(&ui);
        }
    });
    let this = controller.clone();
    global.on_reorder_header_column(move |target, after, data| {
        let Some(source) = column_drag(&data) else {
            return;
        };
        let mut prefs = this.table().preferences.borrow().clone();
        if let Some(from) = prefs.order.iter().position(|id| id == &source.0)
            && prefs.order.iter().any(|id| id == target.as_str())
            && prefs.order[from] != target.as_str()
        {
            let id = prefs.order.remove(from);
            if let Some(to) = prefs.order.iter().position(|id| id == target.as_str()) {
                prefs.order.insert(to + usize::from(after), id);
                save_preferences(&this, prefs);
            }
        }
    });
    let this = controller.clone();
    global.on_resize_column(move |id, width| {
        let mut prefs = this.table().preferences.borrow().clone();
        if width > 0.0 {
            let min = if id == "title" { 128.0 } else { 48.0 };
            prefs
                .widths
                .insert(id.into(), width.round().clamp(min, 2400.0) as u16);
        } else {
            prefs.widths.remove(id.as_str());
        }
        save_preferences(&this, prefs);
    });
    let this = controller.clone();
    global.on_wave(move |id, _revision, style, upright| {
        let style = usize::try_from(style)
            .ok()
            .and_then(|style| Style::ALL.get(style).copied())
            .unwrap_or_default();
        this.table().waves.image(&id, Look { style, upright })
    });
    global.on_cue_color(|colors, slot| {
        let encoded = colors
            .split(',')
            .nth(slot.max(0) as usize)
            .and_then(|hex| hex.strip_prefix('#'))
            .and_then(|hex| u32::from_str_radix(hex, 16).ok());
        slint::Color::from_argb_encoded(encoded.map_or(0xff3a_3834, |color| 0xff00_0000 | color))
    });
    global.on_key_color(|key| {
        openlib::wheel_position(&key).map_or(slint::Color::default(), |(number, _)| {
            let [r, g, b] = tint::oklch(0.84, 0.115, tint::key_hue(number));
            slint::Color::from_rgb_u8(r, g, b)
        })
    });
    global.on_cue_is_loop(|loops, slot| {
        loops
            .split(',')
            .nth(slot.max(0) as usize)
            .is_some_and(|flag| flag == "1")
    });
    let this = controller.clone();
    global.on_deselect_visible(move || this.clear_visible_selection());
    let this = controller.clone();
    global.on_viewport_changed(move |start, end| {
        this.table()
            .visible
            .set((start.max(0) as usize, end.max(0) as usize));
        this.schedule_table_covers();
    });
}

struct ColumnDrag(String);

fn column_drag(data: &DataTransfer) -> Option<std::rc::Rc<ColumnDrag>> {
    data.user_data()?.downcast().ok()
}

fn close_editor(controller: &Controller) {
    controller.table().draft.take();
    if let Some(ui) = controller.ui() {
        ui.global::<TableLayout>().set_editor_open(false);
        ui.invoke_return_focus();
    }
}

fn save_preferences(controller: &Controller, prefs: Preferences) {
    let ui = controller.ui();
    let reset_sort = {
        let state = controller.state().borrow();
        !state.sort.is_empty() && state.sort != "title" && !prefs.visible.contains(&state.sort)
    };
    if reset_sort {
        controller.state().borrow_mut().sort.clear();
    }
    let payload = json!(prefs);
    controller.table().preferences.replace(prefs);
    if let Some(ui) = ui {
        controller.table().publish(&ui);
    }
    controller.save_table_preferences(payload);
    controller.render_tracks();
}

pub(super) fn report_loading(controller: &Controller, loading: bool) {
    if let Some(ui) = controller.ui() {
        ui.global::<Workspace>().set_audio_specs_loading(loading);
    }
}

#[cfg(debug_assertions)]
pub(super) fn smoke_layout(ui: &MainWindow) -> Result<()> {
    use anyhow::ensure;
    use slint::Model;

    let table = ui.global::<TableLayout>();
    table.invoke_open_editor();
    ensure!(
        table.get_editor_open(),
        "The Track columns editor did not open."
    );
    let options = table.get_options();
    let first = options.row_data(0).expect("A track column option.");
    table.invoke_move_column(0, 1);
    ensure!(
        table
            .get_options()
            .row_data(1)
            .is_some_and(|option| option.id == first.id),
        "The editor did not reorder track columns."
    );
    table.invoke_set_visible("audioSpecs".into(), true);
    table.invoke_set_compact(true);
    table.invoke_apply_editor();
    ensure!(
        !table.get_editor_open()
            && table.get_row_height() == 29.0
            && table
                .get_columns()
                .iter()
                .any(|column| column.id == "audioSpecs"),
        "Applying the editor did not update column visibility and density."
    );
    table.invoke_resize_column("title".into(), 297.0);
    ensure!(
        table
            .get_columns()
            .row_data(0)
            .is_some_and(|column| column.width == 297.0 && !column.flexible),
        "Resizing did not update the title column."
    );
    table.invoke_open_editor();
    if let Some(path) = std::env::var_os("OPENLIB_SMOKE_TABLE_SCREENSHOT") {
        let pixels = ui.window().take_snapshot()?;
        image::save_buffer(
            path,
            pixels.as_bytes(),
            pixels.width(),
            pixels.height(),
            image::ColorType::Rgba8,
        )?;
    }
    table.invoke_cancel_editor();
    ensure!(
        !table.get_editor_open(),
        "The Track columns editor did not dismiss."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_buttons_of_a_row_cover_no_column_to_click() {
        let tail = |columns: &[(&'static str, f32)]| tail(columns.iter().copied());
        assert_eq!(tail(&[("rating", 90.0), ("duration", 62.0)]), TAIL);
        assert_eq!(tail(&[("duration", 62.0), ("rating", 90.0)]), ROW_BUTTONS);
        assert_eq!(tail(&[("rating", 90.0), ("genre", 120.0)]), ROW_BUTTONS);
        assert_eq!(tail(&[("tags", 76.0), ("key", 42.0)]), ROW_BUTTONS - 42.0);
        assert_eq!(tail(&[("title", 200.0)]), TAIL);
    }

    #[test]
    fn catalog_retains_widths_density_and_new_columns() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("library.sqlite");
        let backend = Backend::open(&path)?;
        backend.run(
            "setTablePreferences",
            json!({
                "order": ["audioSpecs", "albumArtist", "trackNumber", "tags"],
                "visible": ["audioSpecs", "albumArtist", "trackNumber"],
                "widths": { "title": 290, "audioSpecs": 275, "albumArtist": 5, "invalid": 999 },
                "density": "compact",
            }),
        )?;
        drop(backend);
        let reopened = Backend::open(&path)?;
        let stored = reopened.run("getTablePreferences", json!({}))?;
        assert_eq!(
            stored["visible"],
            json!(["waveform", "audioSpecs", "albumArtist", "trackNumber"])
        );
        assert_eq!(
            stored["widths"],
            json!({ "title": 290, "audioSpecs": 275, "albumArtist": 48 })
        );
        assert_eq!(stored["density"], "compact");
        Ok(())
    }

    #[test]
    fn natural_sort_orders_numbered_mixes() {
        assert_eq!(natural_cmp("nacht mix 9", "nacht mix 10"), Ordering::Less);
        assert_eq!(natural_cmp("nacht mix 09a", "nacht mix 9b"), Ordering::Less);
        assert_eq!(natural_cmp("édition 1", "édition 01"), Ordering::Equal);
    }
}
