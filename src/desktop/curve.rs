//! Energy curves of sets and the timeline of energy, BPM and key. See `ui/curve.slint`.
//!
//! An edited curve is a draft until Apply sends it to the library as one step.

mod draft;
mod plot;

use std::cell::{Cell, RefCell};

use anyhow::{Context, Result, ensure};
use openlib::set_curve::{Curve, END, Point, target_at};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, SharedString};

use super::{
    CurveAnchor, CurveKey, CurvePoint, CurveShape, CurveTick, Curves as View, MainWindow, SetSlot,
    workspace::{Controller, array, model, refill, string},
};
use draft::Draft;
pub(super) use draft::{SHAPES, shaped};
use plot::{Axis, Row, Words};

/// How close the pointer has to come to the line, in pixels.
const REACH: f64 = 10.0;
/// The same for a point, and how far from a track in time the pointer still means it.
const POINT_REACH: f64 = 14.0;
const TRACK_REACH: f64 = 24.0;
/// The picture of a shape on its button.
const TILE: (f64, f64) = (56.0, 20.0);
/// As in `KeyBadge` on the timeline.
const BADGE: f64 = 34.0;
/// The least distance between two times under a plot.
const TICKS_APART: f64 = 74.0;
const PAGE: usize = 10;
/// The library takes no longer stroke.
const LONGEST_STROKE: usize = 10_000;

#[derive(Default)]
pub(super) struct Curves {
    open: RefCell<Option<Sheet>>,
    /// The newest request, so a late answer does not cover a newer one.
    asked: Cell<u64>,
    /// The press on the plot was refused, so the drag after it means nothing either.
    refused: Cell<bool>,
    strip: RefCell<Strip>,
}

#[derive(Default)]
struct Strip {
    size: (f64, f64),
    rows: Vec<Row>,
    axis: Axis,
    curve: Option<Curve>,
}

struct Sheet {
    rows: Vec<Row>,
    axis: Axis,
    /// The width, and the heights of the energy and the BPM lane.
    size: (f64, f64, f64),
    pointed: Option<Pointed>,
    kind: Kind,
}

/// What the pointer is at.
#[derive(Clone, Copy, PartialEq)]
enum Pointed {
    Row(usize),
    Point(usize),
    /// No track is near: a fraction of the length.
    Time(f64),
}

enum Kind {
    Editor(Box<Editor>),
    Timeline {
        cursor: usize,
        curve: Option<Curve>,
        /// "Slot" in a set, "Track" elsewhere.
        noun: &'static str,
        sessions: Vec<String>,
    },
}

struct Editor {
    set: String,
    /// The set's revision that the rows and the draft are based on.
    revision: Value,
    /// The set's tab shows, so what was saved needs no message.
    shown: bool,
    draft: Draft,
    drag: Option<usize>,
    /// Curve positions and tenths, while it is being drawn.
    stroke: Option<Vec<(f64, f64)>>,
    anchors: Anchors,
}

/// What "From my tracks…" is set to. The rows of the tracks in the choices.
#[derive(Clone, Default, PartialEq)]
struct Anchors {
    tracks: Vec<usize>,
    opener: usize,
    peaks: [Option<usize>; 3],
    closer: usize,
    /// Levels given here, by slot.
    given: Vec<(String, u8)>,
}

impl Anchors {
    /// In the order they are listed.
    fn chosen(&self) -> [Option<usize>; 5] {
        let [first, second, third] = self.peaks;
        [Some(self.opener), first, second, third, Some(self.closer)]
    }

    fn given(&self, slot: &str) -> Option<u8> {
        let found = self.given.iter().find(|(id, _)| id == slot);
        found.map(|(_, level)| *level)
    }
}

impl Curves {
    fn request(&self) -> u64 {
        self.asked.set(self.asked.get() + 1);
        self.asked.get()
    }
}

pub(super) fn bind(ui: &MainWindow, controller: &Controller) {
    let view = ui.global::<View>();
    let whole = Axis {
        length: None,
        span: 1.0,
    };
    let shapes = SHAPES.iter().map(|&(shape, name, ..)| CurveShape {
        name: name.into(),
        line: shaped(shape)
            .map(|curve| plot::curve_line(&curve, whole, TILE))
            .unwrap_or_default()
            .into(),
    });
    view.set_shapes(model(shapes.collect()));
    let this = controller.clone();
    view.on_resized(move |width, energy, bpm| {
        if let Some(sheet) = this.curves().open.borrow_mut().as_mut() {
            sheet.size = (width.into(), energy.into(), bpm.into());
        }
        // Text that is being typed stays, and so does what is wrong with it.
        this.render_track_marks();
        this.render_draft();
        this.render_words();
    });
    let this = controller.clone();
    view.on_strip_resized(move |width, height| {
        let size = (f64::from(width), f64::from(height));
        if this.curves().strip.borrow().size != size {
            this.curves().strip.borrow_mut().size = size;
            this.render_strip();
        }
    });
    let this = controller.clone();
    view.on_choose_shape(move |index| {
        this.edit_draft(|editor| {
            let shape = index.checked_sub(1).and_then(|at| SHAPES.get(at as usize));
            let shape = shape.context("Choose a curve shape.")?;
            editor.draft.set_shape(shape.0)?;
            Ok(None)
        });
    });
    let this = controller.clone();
    view.on_strip_at(move |x| {
        let strip = this.curves().strip.borrow();
        let across = f64::from(x) / strip.size.0.max(1.0);
        plot::nearest(&strip.rows, strip.axis, across).map_or(-1, |index| index as i32)
    });
    let this = controller.clone();
    view.on_press(move |x, y| {
        let refused = this.saving_curve() || !this.commit_point();
        this.curves().refused.set(refused);
        if !refused {
            this.with_sheet(|sheet| sheet.press(x.into(), y.into()));
        }
    });
    let this = controller.clone();
    view.on_drag(move |x, y| {
        if !this.curves().refused.get() && !this.saving_curve() {
            this.with_sheet(|sheet| sheet.drag(x.into(), y.into()));
        }
    });
    let this = controller.clone();
    view.on_release(move || {
        if this.curves().refused.get() {
            return;
        }
        if this.saving_curve() {
            if let Some(sheet) = this.curves().open.borrow_mut().as_mut() {
                sheet.let_go();
            }
            this.render_draft();
        } else {
            this.with_sheet(Sheet::release);
        }
    });
    let this = controller.clone();
    view.on_point_at(move |x, y| this.point_at(Some((x.into(), y.into()))));
    let this = controller.clone();
    view.on_leave(move || this.point_at(None));
    let this = controller.clone();
    view.on_key(move |key| this.curve_key(&key));
    let this = controller.clone();
    view.on_choose(move |index| {
        this.edit_draft(|editor| {
            editor.draft.chosen =
                (index.max(0) as usize).min(editor.draft.points().len().saturating_sub(1));
            Ok(None)
        });
    });
    let this = controller.clone();
    view.on_commit(move || {
        this.commit_point();
    });
    let this = controller.clone();
    view.on_apply(move || this.apply_curve());
    let this = controller.clone();
    view.on_cancel(move || this.close_curve());
    let this = controller.clone();
    view.on_open_tracks(move || {
        if this.saving_curve() {
            return;
        }
        this.with_sheet(Sheet::open_tracks);
        this.render_anchors();
        if let Some(ui) = this.ui() {
            ui.global::<View>().set_from_tracks(true);
        }
    });
    let this = controller.clone();
    view.on_choose_anchor(move |row, choice| {
        this.edit_anchors(|_, anchors| {
            let track = |choice: i32| anchors.tracks.get(usize::try_from(choice).ok()?).copied();
            match row {
                0 => anchors.opener = track(choice).unwrap_or(anchors.opener),
                1 => anchors.peaks[0] = track(choice).or(anchors.peaks[0]),
                // They start with "None".
                2 | 3 => anchors.peaks[row as usize - 1] = track(choice - 1),
                _ => anchors.closer = track(choice).unwrap_or(anchors.closer),
            }
        });
    });
    let this = controller.clone();
    view.on_give_level(move |row, level| {
        this.edit_anchors(|rows, anchors| {
            let chosen = anchors.chosen();
            let index = chosen.get(row.max(0) as usize).copied().flatten();
            if let Some(track) = index.and_then(|index| rows.get(index)) {
                anchors.given.retain(|(slot, _)| *slot != track.slot);
                if (1..=10).contains(&level) {
                    anchors.given.push((track.slot.clone(), level as u8));
                }
            }
        });
    });
    let this = controller.clone();
    view.on_preview(move || this.preview_anchors());
    let this = controller.clone();
    view.on_choose_session(move |index| {
        let wanted = match this
            .curves()
            .open
            .borrow()
            .as_ref()
            .map(|sheet| &sheet.kind)
        {
            Some(Kind::Timeline { sessions, .. }) => sessions.get(index.max(0) as usize).cloned(),
            _ => None,
        };
        if wanted.is_some() {
            this.open_session_timeline(wanted);
        }
    });
}

struct Lanes {
    /// Joins the tracks where there is no plan, with the ground under it.
    line: String,
    ground: String,
    bpm_line: String,
    bpm_dots: String,
    bpm_low: String,
    bpm_high: String,
    keys: Vec<CurveKey>,
}

/// The timeline's cursor, and where its marks go. Without tracks they have no place.
struct Cursor {
    at: usize,
    place: Option<Place>,
}

/// In pixels, or -1 for what is not known.
struct Place {
    band: f64,
    band_x: f64,
    bpm: f64,
    spoken: String,
}

/// Where the line stands that the words belong to, and what it crosses. In pixels, or -1.
struct Mark {
    x: f64,
    energy: f64,
    plan: f64,
}

impl Sheet {
    fn editor(&mut self) -> Option<&mut Editor> {
        match &mut self.kind {
            Kind::Editor(editor) => Some(editor),
            Kind::Timeline { .. } => None,
        }
    }

    fn plot(&self) -> (f64, f64) {
        (self.size.0.max(1.0), self.size.1.max(1.0))
    }

    /// A place in the plot as a curve position and tenths.
    fn value_at(&self, x: f64, y: f64) -> (f64, f64) {
        let (width, height) = self.plot();
        (
            self.axis
                .position((x / width).clamp(0.0, 1.0))
                .min(f64::from(END)),
            plot::energy_at(y / height),
        )
    }

    fn place(&self, point: Point) -> (f64, f64) {
        let (width, height) = self.plot();
        (
            self.axis.across(f64::from(point.at) / f64::from(END)) * width,
            plot::down(f64::from(point.energy)) * height,
        )
    }

    fn point_under(&self, x: f64, y: f64) -> Option<usize> {
        let Kind::Editor(editor) = &self.kind else {
            return None;
        };
        let away = |point: &Point| {
            let (px, py) = self.place(*point);
            (px - x).hypot(py - y)
        };
        let points = editor.draft.points();
        (0..points.len())
            .min_by(|&a, &b| away(&points[a]).total_cmp(&away(&points[b])))
            .filter(|&index| away(&points[index]) <= POINT_REACH)
    }

    fn on_line(&self, x: f64, y: f64) -> bool {
        let Kind::Editor(editor) = &self.kind else {
            return false;
        };
        let points = editor.draft.points();
        points.windows(2).any(|pair| {
            let ((ax, ay), (bx, by)) = (self.place(pair[0]), self.place(pair[1]));
            let (dx, dy) = (bx - ax, by - ay);
            let along = ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy).max(1e-9);
            let along = along.clamp(0.0, 1.0);
            (ax + along * dx - x).hypot(ay + along * dy - y) <= REACH
        })
    }

    fn curve(&self) -> Option<&Curve> {
        match &self.kind {
            Kind::Editor(editor) => editor.draft.curve.as_ref(),
            Kind::Timeline { curve, .. } => curve.as_ref(),
        }
    }

    /// Anywhere over the plot the pointer means a time, whatever its height. In the editor a
    /// point of the curve comes first.
    fn pointed_at(&self, x: f64, y: f64) -> Option<Pointed> {
        let across = (x / self.plot().0).clamp(0.0, 1.0);
        if matches!(self.kind, Kind::Timeline { .. }) {
            return plot::nearest(&self.rows, self.axis, across).map(Pointed::Row);
        }
        if let Some(index) = self.point_under(x, y) {
            return Some(Pointed::Point(index));
        }
        let near = |&index: &usize| {
            let row = &self.rows[index];
            (self.axis.across(row.middle) - across).abs() * self.plot().0 <= TRACK_REACH
        };
        plot::nearest(&self.rows, self.axis, across)
            .filter(near)
            .map(Pointed::Row)
            .or_else(|| {
                self.curve()?;
                Some(Pointed::Time(across * self.axis.span))
            })
    }

    fn press(&mut self, x: f64, y: f64) -> Result<()> {
        let (at, energy) = self.value_at(x, y);
        let point = self.point_under(x, y);
        let line = self.on_line(x, y);
        let pointed = self.pointed_at(x, y);
        match &mut self.kind {
            Kind::Timeline { cursor, .. } => {
                if let Some(Pointed::Row(row)) = pointed {
                    *cursor = row;
                }
            }
            Kind::Editor(editor) => {
                self.pointed = None;
                if let Some(stroke) = &mut editor.stroke {
                    *stroke = vec![(at, energy)];
                } else if let Some(index) = point {
                    editor.draft.chosen = index;
                    editor.drag = Some(index);
                } else if line || editor.draft.curve.is_none() {
                    editor.draft.add_at(at, Some(energy))?;
                    editor.drag = Some(editor.draft.chosen);
                }
            }
        }
        Ok(())
    }

    fn drag(&mut self, x: f64, y: f64) -> Result<()> {
        let (at, energy) = self.value_at(x, y);
        let Some(editor) = self.editor() else {
            return Ok(());
        };
        if let Some(stroke) = &mut editor.stroke {
            if stroke.len() < LONGEST_STROKE {
                stroke.push((at, energy));
            }
        } else if let Some(index) = editor.drag {
            editor.draft.move_to(index, at, energy);
        }
        Ok(())
    }

    fn release(&mut self) -> Result<()> {
        if let Some(editor) = self.editor() {
            editor.drag = None;
            if let Some(stroke) = &mut editor.stroke {
                let drawn = std::mem::take(stroke);
                editor.draft.draw(&drawn)?;
            }
        }
        Ok(())
    }

    /// Ends a drag or a stroke without taking it in.
    fn let_go(&mut self) {
        if let Some(editor) = self.editor() {
            editor.drag = None;
            if let Some(stroke) = &mut editor.stroke {
                stroke.clear();
            }
        }
    }

    /// Puts the tracks of a newer revision under the draft. The choices of "From my tracks…"
    /// follow their slots, or start again when one of them has gone.
    fn replace_tracks(&mut self, rows: Vec<Row>, axis: Axis) {
        let old = std::mem::replace(&mut self.rows, rows);
        self.axis = axis;
        self.pointed = None;
        self.let_go();
        let rows = &self.rows;
        let Kind::Editor(editor) = &mut self.kind else {
            return;
        };
        if editor.anchors.tracks.is_empty() {
            return;
        }
        let now = |index: usize| {
            let same = |row: &Row| !row.empty && row.slot == old[index].slot;
            rows.iter().position(same)
        };
        let mut anchors = std::mem::take(&mut editor.anchors);
        // A level was given for the track, which another one may have replaced.
        anchors.given.retain(|(slot, _)| {
            let title = |rows: &[Row]| {
                let row = rows.iter().find(|row| row.slot == *slot)?;
                Some(row.title.clone())
            };
            title(rows).is_some_and(|now| Some(now) == title(&old))
        });
        let moved = anchors.chosen().map(|chosen| chosen.map(now));
        if let [Some(Some(opener)), first, second, third, Some(Some(closer))] = moved
            && [first, second, third]
                .iter()
                .all(|peak| *peak != Some(None))
        {
            editor.anchors = Anchors {
                tracks: (0..rows.len())
                    .filter(|&index| !rows[index].empty)
                    .collect(),
                opener,
                peaks: [first, second, third].map(Option::flatten),
                closer,
                given: anchors.given,
            };
        } else if self.open_tracks().is_ok()
            && let Some(editor) = self.editor()
        {
            editor.anchors.given = anchors.given;
        }
    }

    fn open_tracks(&mut self) -> Result<()> {
        let usual = plot::usual_anchors(&self.rows);
        let tracks = (0..self.rows.len())
            .filter(|&index| !self.rows[index].empty)
            .collect();
        let Some(editor) = self.editor() else {
            return Ok(());
        };
        let (opener, peak, closer) = usual.context("This needs a set with three tracks.")?;
        // What was chosen before stays.
        if editor.anchors.tracks.is_empty() {
            editor.anchors = Anchors {
                tracks,
                opener,
                peaks: [Some(peak), None, None],
                closer,
                given: Vec::new(),
            };
        }
        Ok(())
    }

    /// What the point says: when, how much, and which track plays then.
    fn point_words(&self, draft: &Draft, index: usize) -> Words {
        let point = draft.points()[index];
        let fraction = f64::from(point.at) / f64::from(END);
        let playing = self
            .axis
            .length
            .and_then(|length| plot::playing(&self.rows, fraction * length));
        plot::place(
            &format!("Point {} of {}", index + 1, draft.points().len()),
            fraction,
            self.axis,
            Some(f64::from(point.energy)),
            playing,
        )
    }

    /// What the line of words says now.
    fn words(&self) -> Words {
        let plain = |text: &str| Words {
            shown: text.into(),
            spoken: text.into(),
            ..Words::default()
        };
        match (&self.kind, self.pointed) {
            (_, Some(Pointed::Row(index))) => self.row_words(index),
            (Kind::Editor(editor), Some(Pointed::Point(index)))
                if index < editor.draft.points().len() =>
            {
                self.point_words(&editor.draft, index)
            }
            (_, Some(Pointed::Time(at))) => {
                let target = self.curve().map(|curve| target_at(curve, at));
                plot::place("", at, self.axis, target, None)
            }
            (Kind::Editor(editor), _) if editor.draft.point().is_some() => {
                self.point_words(&editor.draft, editor.draft.chosen)
            }
            (Kind::Editor(_), _) => plain("No plan yet"),
            (Kind::Timeline { cursor, .. }, _) if *cursor < self.rows.len() => {
                self.row_words(*cursor)
            }
            (Kind::Timeline { .. }, _) => plain("There are no tracks here"),
        }
    }

    fn mark(&self) -> Option<Mark> {
        let (width, height) = self.plot();
        let row = |index: usize| {
            let row = self.rows.get(index)?;
            Some((row.middle, row.level.map(|level| f64::from(level) * 10.0)))
        };
        let point = |index: usize| {
            let Kind::Editor(editor) = &self.kind else {
                return None;
            };
            let point = editor.draft.points().get(index)?;
            Some((f64::from(point.at) / f64::from(END), None))
        };
        let on_point = matches!(self.pointed, None | Some(Pointed::Point(_)))
            && matches!(self.kind, Kind::Editor(_));
        let (at, energy) = match (self.pointed, &self.kind) {
            (Some(Pointed::Row(index)), _) => row(index),
            (Some(Pointed::Point(index)), _) => point(index),
            (Some(Pointed::Time(at)), _) => Some((at, None)),
            (None, Kind::Editor(editor)) => point(editor.draft.chosen),
            (None, Kind::Timeline { cursor, .. }) => row(*cursor),
        }?;
        let lies = |tenths: Option<f64>| tenths.map_or(-1.0, |tenths| plot::down(tenths) * height);
        // A point is on the line already.
        let plan = self.curve().filter(|_| !on_point);
        Some(Mark {
            x: self.axis.across(at) * width,
            energy: lies(energy),
            plan: lies(plan.map(|curve| target_at(curve, at))),
        })
    }

    fn cursor(&self) -> Option<Cursor> {
        let Kind::Timeline { cursor, .. } = &self.kind else {
            return None;
        };
        let at = match self.pointed {
            Some(Pointed::Row(index)) => index,
            _ => *cursor,
        };
        let place = self.rows.get(at).map(|row| {
            let (width, _) = self.plot();
            let middle = self.axis.across(row.middle) * width;
            let seconds = self.axis.length.map(|length| length * self.axis.span);
            let band = seconds.map_or(0.0, |shown| (row.end - row.start) / shown * width);
            let band = band.max(2.0);
            let tempo = row.bpm.zip(plot::tempos(&self.rows));
            Place {
                band,
                band_x: (middle - band / 2.0).clamp(0.0, (width - band).max(0.0)),
                bpm: tempo.map_or(-1.0, |(bpm, range)| {
                    plot::tempo_down(bpm, range) * self.size.2
                }),
                spoken: self.row_words(*cursor).spoken,
            }
        });
        Some(Cursor { at: *cursor, place })
    }

    /// What a timeline shows beside the marks of the tracks.
    fn lanes(&self) -> Option<Lanes> {
        let Kind::Timeline { curve, .. } = &self.kind else {
            return None;
        };
        let (axis, plot_size) = (self.axis, self.plot());
        let (width, height) = plot_size;
        let x = |row: &Row| axis.across(row.middle) * width;
        let energies = || {
            self.rows.iter().map(|row| {
                let level = row.level.map(|level| f64::from(level) * 10.0);
                (x(row), level.map(|tenths| plot::down(tenths) * height))
            })
        };
        let (line, ground) = match curve {
            Some(_) => Default::default(),
            None => (plot::trace(energies()), plot::ground(energies(), height)),
        };
        let range = plot::tempos(&self.rows);
        let tempo = |row: &Row| Some(plot::tempo_down(row.bpm?, range?) * self.size.2);
        let tempos = || self.rows.iter().map(|row| (x(row), tempo(row)));
        let (bpm_low, bpm_high) = range.map_or_else(Default::default, |(low, high)| {
            let (low, high) = (plot::bpm(low), plot::bpm(high));
            if low == high {
                (String::new(), high)
            } else {
                (low, high)
            }
        });
        let keys = plot::key_marks(&self.rows, axis, width, BADGE)
            .into_iter()
            .map(|mark| CurveKey {
                x: mark.x as f32,
                key: mark.key.into(),
                more: if mark.more > 0 {
                    format!("+{}", mark.more)
                } else {
                    String::new()
                }
                .into(),
            })
            .collect();
        Some(Lanes {
            line,
            ground,
            bpm_line: plot::trace(tempos()),
            bpm_dots: plot::dots(tempos().filter_map(|(x, y)| Some((x, y?)))),
            bpm_low,
            bpm_high,
            keys,
        })
    }

    fn row_words(&self, index: usize) -> Words {
        let row = &self.rows[index];
        let (curve, noun, many) = match &self.kind {
            Kind::Editor(editor) => (editor.draft.curve.as_ref(), "Slot", false),
            Kind::Timeline { curve, noun, .. } => (curve.as_ref(), *noun, true),
        };
        let mut what = format!("{noun} {}", index + 1);
        if many {
            what.push_str(&format!(" of {}", self.rows.len()));
        }
        if let Some(clock) = row.played_at.and_then(local) {
            what.push_str(&format!(" · {}", clock.format("%H:%M")));
        }
        // In a timeline a track is where it starts. The target counts in its middle everywhere.
        let at = match self.axis.length {
            Some(length) if many => row.start / length,
            _ => row.middle,
        };
        plot::place(&what, at, self.axis, plot::target(curve, row), Some(row))
    }
}

fn local(milliseconds: i64) -> Option<chrono::DateTime<chrono::Local>> {
    Some(chrono::DateTime::from_timestamp_millis(milliseconds)?.with_timezone(&chrono::Local))
}

/// "26 Dec 2026, 21:04 · 14 tracks".
fn session_name(session: &Value) -> String {
    let when = session["startedAt"]
        .as_i64()
        .and_then(local)
        .map_or("Unknown time".into(), |time| {
            time.format("%-d %b %Y, %H:%M").to_string()
        });
    let count = session["trackCount"].as_u64().unwrap_or_default() as usize;
    format!("{when} · {}", super::sets::count(count, "track"))
}

fn set_basis(set: &Value) -> String {
    let overlap = set["overlapSeconds"].as_u64().unwrap_or_default();
    format!("Times count {overlap} s of overlap in each mix.")
}

/// Which session to show, and its timeline. The newest one first.
fn read_session(backend: &openlib::Backend, wanted: Option<String>) -> Result<Value> {
    let sessions = backend.run("listSessions", json!({}))?;
    let listed = array(&sessions);
    let id = wanted.or_else(|| Some(string(listed.first()?, "sessionId").to_owned()));
    let id = id.context("Play a track first. Its session appears here.")?;
    let timeline = backend.run("energyTimeline", json!({"sessionId": id}))?;
    Ok(json!({"sessions": sessions, "id": id, "timeline": timeline}))
}

/// "32", "32.5" or "32:30" in the unit of the field, as seconds or percent.
fn read_time(text: &str, percent: bool) -> Option<f64> {
    let number = |text: &str| {
        let value: f64 = text.trim().replace(',', ".").parse().ok()?;
        (value.is_finite() && value >= 0.0).then_some(value)
    };
    if percent {
        return number(text.trim_end_matches('%'));
    }
    match text.split_once(':') {
        Some((minutes, seconds)) => {
            let seconds = number(seconds).filter(|seconds| *seconds < 60.0)?;
            Some(number(minutes)? * 60.0 + seconds)
        }
        None => Some(number(text)? * 60.0),
    }
}

/// What the two fields show for a point.
fn point_fields(point: Point, axis: Axis) -> [String; 2] {
    let fraction = f64::from(point.at) / f64::from(END);
    let time = axis
        .length
        .map_or(fraction * 100.0, |length| fraction * length / 60.0);
    [
        format!("{}", (time * 10.0).round() / 10.0),
        plot::level(f64::from(point.energy)),
    ]
}

impl Controller {
    fn curves(&self) -> &Curves {
        &self.sets().curves
    }

    /// Changes what is open, then shows it again. An error is shown in the sheet.
    fn with_sheet(&self, change: impl FnOnce(&mut Sheet) -> Result<()>) {
        let drawing = self
            .ui()
            .is_some_and(|ui| ui.global::<View>().get_drawing());
        let result = match self.curves().open.borrow_mut().as_mut() {
            Some(sheet) => {
                if let Some(editor) = sheet.editor()
                    && editor.stroke.is_some() != drawing
                {
                    editor.stroke = drawing.then(Vec::new);
                }
                change(sheet)
            }
            None => return,
        };
        self.render_draft();
        self.render_fields([true; 2]);
        self.render_words();
        self.curve_error(result);
    }

    /// Apply is on its way, so nothing in the editor may change: the sheet closes with it.
    fn saving_curve(&self) -> bool {
        let busy = |ui: MainWindow| ui.global::<super::Workspace>().get_busy();
        let editing = |sheet: &Sheet| matches!(sheet.kind, Kind::Editor(_));
        self.curves().open.borrow().as_ref().is_some_and(editing) && self.ui().is_some_and(busy)
    }

    fn curve_error(&self, result: Result<()>) {
        if let Some(ui) = self.ui() {
            let error = result.err().map(|error| format!("{error:#}"));
            ui.global::<View>()
                .set_error(error.unwrap_or_default().into());
        }
    }

    /// An edit by a key or a control. What it returns is said aloud.
    fn edit_draft(&self, edit: impl FnOnce(&mut Editor) -> Result<Option<String>>) {
        if self.saving_curve() {
            return;
        }
        let mut note = None;
        self.with_sheet(|sheet| {
            sheet.pointed = None;
            if let Some(editor) = sheet.editor() {
                note = edit(editor)?;
            }
            Ok(())
        });
        if let (Some(note), Some(ui)) = (note, self.ui()) {
            ui.global::<View>().set_note(note.into());
        }
    }

    fn edit_anchors(&self, edit: impl FnOnce(&[Row], &mut Anchors)) {
        if self.saving_curve() {
            return;
        }
        if let Some(sheet) = self.curves().open.borrow_mut().as_mut()
            && let Kind::Editor(editor) = &mut sheet.kind
        {
            edit(&sheet.rows, &mut editor.anchors);
        }
        self.curve_error(Ok(()));
        self.render_anchors();
    }

    fn point_at(&self, place: Option<(f64, f64)>) {
        let mut open = self.curves().open.borrow_mut();
        let Some(sheet) = open.as_mut() else { return };
        let pointed = place.and_then(|(x, y)| sheet.pointed_at(x, y));
        let under = place.map_or(0, |(x, y)| {
            if sheet.point_under(x, y).is_some() {
                1
            } else {
                2 * i32::from(sheet.on_line(x, y))
            }
        });
        let moved = std::mem::replace(&mut sheet.pointed, pointed) != pointed;
        drop(open);
        if let Some(ui) = self.ui() {
            ui.global::<View>().set_under(under);
        }
        if moved {
            self.render_words();
        }
    }

    fn curve_key(&self, key: &str) {
        if self.saving_curve() {
            return;
        }
        let mut timeline = false;
        if let Some(sheet) = self.curves().open.borrow_mut().as_mut() {
            sheet.pointed = None;
            if let Kind::Timeline { cursor, .. } = &mut sheet.kind {
                let last = sheet.rows.len().saturating_sub(1);
                *cursor = match key {
                    "previous" => cursor.saturating_sub(1),
                    "next" => *cursor + 1,
                    "page-back" => cursor.saturating_sub(PAGE),
                    "page-on" => *cursor + PAGE,
                    "first" => 0,
                    _ => last,
                }
                .min(last);
                timeline = true;
            }
        }
        if timeline {
            return self.render_words();
        }
        // With a curve in it, the sheet shows a typed value before anything else happens, unless
        // the point it is for is about to go.
        if !matches!(key, "clear" | "remove") && !self.commit_point() {
            return;
        }
        let key = key.to_owned();
        let mut said = None;
        self.with_sheet(|sheet| {
            let axis = sheet.axis;
            let Some(editor) = sheet.editor() else {
                return Ok(());
            };
            let draft = &mut editor.draft;
            let last = draft.points().len().saturating_sub(1);
            // A minute, or a twentieth of a short set.
            let step = axis.length.map_or(0.01, |length| (60.0 / length).min(0.05));
            let what = match key.as_str() {
                "previous" => {
                    draft.chosen = draft.chosen.saturating_sub(1);
                    return Ok(());
                }
                "next" => {
                    draft.chosen = (draft.chosen + 1).min(last);
                    return Ok(());
                }
                "first" => {
                    draft.chosen = 0;
                    return Ok(());
                }
                "last" => {
                    draft.chosen = last;
                    return Ok(());
                }
                "clear" => {
                    draft.replace(None);
                    said = Some("Curve cleared".to_owned());
                    return Ok(());
                }
                "up" => draft.raise(true).then_some(""),
                "down" => draft.raise(false).then_some(""),
                "earlier" => draft.shift(-step).then_some(""),
                "later" => draft.shift(step).then_some(""),
                "add" => {
                    draft.add_beside()?;
                    Some("Added. ")
                }
                "remove" => draft.remove().then_some("Removed. Now on "),
                _ => return Ok(()),
            };
            let Kind::Editor(editor) = &sheet.kind else {
                return Ok(());
            };
            let draft = &editor.draft;
            if draft.points().is_empty() {
                return Ok(());
            }
            let words = sheet.point_words(draft, draft.chosen).spoken;
            said = Some(match what {
                Some(what) => format!("{what}{words}"),
                None if key == "remove" => "The first and last point stay".into(),
                None => format!("No further. {words}"),
            });
            Ok(())
        });
        if let (Some(said), Some(ui)) = (said, self.ui()) {
            ui.global::<View>().set_note(said.into());
        }
    }

    /// Takes in what was typed into the two fields. False when it makes no sense.
    fn commit_point(&self) -> bool {
        if self.saving_curve() {
            return true;
        }
        let Some(ui) = self.ui() else { return true };
        let view = ui.global::<View>();
        let typed = [view.get_point_time(), view.get_point_energy()].map(String::from);
        let result = (|| -> Result<bool> {
            let mut open = self.curves().open.borrow_mut();
            let Some(sheet) = open.as_mut() else {
                return Ok(false);
            };
            let axis = sheet.axis;
            let Some(editor) = sheet.editor() else {
                return Ok(false);
            };
            let draft = &mut editor.draft;
            let Some(point) = draft.point() else {
                return Ok(false);
            };
            let shown = point_fields(point, axis);
            if typed == shown {
                return Ok(false);
            }
            let (mut at, mut energy) = (f64::from(point.at), f64::from(point.energy));
            if typed[0] != shown[0] {
                let whole = axis.length.unwrap_or(100.0);
                at = read_time(&typed[0], axis.length.is_none())
                    .with_context(|| format!("Enter a time such as {}.", shown[0]))?
                    / whole
                    * f64::from(END);
                let (first, last) = draft.room(draft.chosen);
                ensure!(
                    (f64::from(first)..=f64::from(last)).contains(&at.round()),
                    "The time has to lie between the points beside it."
                );
            }
            if typed[1] != shown[1] {
                energy = typed[1]
                    .trim()
                    .replace(',', ".")
                    .parse::<f64>()
                    .ok()
                    .filter(|level| (1.0..=10.0).contains(level))
                    .context("Enter an energy from 1 to 10.")?
                    * 10.0;
            }
            draft.move_to(draft.chosen, at, energy);
            Ok(true)
        })();
        match result {
            Ok(changed) => {
                if changed {
                    self.with_sheet(|_| Ok(()));
                }
                true
            }
            Err(error) => {
                self.curve_error(Err(error));
                false
            }
        }
    }

    /// Opens the editor, or the timeline, for a set. Accepted edits come first.
    pub(super) fn open_set_curve(&self, id: &str, timeline: bool) {
        let request = self.curves().request();
        self.after_set_edits(id, "getSet", false, move |this, set| {
            if this.curves().asked.get() != request {
                return;
            }
            let data = &set["timeline"];
            let curve = Curve::parse(&set["curve"]).ok();
            let id = string(&set, "id").to_owned();
            let kind = if timeline {
                Kind::Timeline {
                    cursor: 0,
                    curve,
                    noun: "Slot",
                    sessions: Vec::new(),
                }
            } else {
                Kind::Editor(Box::new(Editor {
                    shown: this.sets().open_id().as_ref() == Some(&id)
                        && this
                            .ui()
                            .is_some_and(|ui| ui.global::<super::Sets>().get_shown()),
                    set: id,
                    revision: set["revision"].clone(),
                    draft: Draft::new(curve),
                    drag: None,
                    stroke: None,
                    anchors: Anchors::default(),
                }))
            };
            this.open_sheet(string(&set, "name"), data, kind, &set_basis(&set));
        });
    }

    pub(super) fn open_playlist_timeline(&self, id: &str, name: &str) {
        let (id, name) = (id.to_owned(), name.to_owned());
        self.ask(
            move |backend| backend.run("energyTimeline", json!({"playlistId": id})),
            move |this, data| {
                let kind = Kind::Timeline {
                    cursor: 0,
                    curve: None,
                    noun: "Track",
                    sessions: Vec::new(),
                };
                let basis = "Tracks play in full, one after another.";
                this.open_sheet(&name, &data, kind, basis);
            },
        );
    }

    pub(super) fn open_session_timeline(&self, wanted: Option<String>) {
        self.ask(
            move |backend| read_session(backend, wanted),
            |this, data| {
                let listed = array(&data["sessions"]);
                let at = listed
                    .iter()
                    .position(|session| session["sessionId"] == data["id"])
                    .unwrap_or_default();
                let kind = Kind::Timeline {
                    cursor: 0,
                    curve: None,
                    noun: "Track",
                    sessions: listed
                        .iter()
                        .map(|session| string(session, "sessionId").to_owned())
                        .collect(),
                };
                if let Some(ui) = this.ui() {
                    let view = ui.global::<View>();
                    let names = listed.iter().map(|session| session_name(session).into());
                    view.set_sessions(refill(view.get_sessions(), names.collect()));
                    view.set_session(at as i32);
                }
                let basis = "Times are when each track was started. When it stopped is not \
                    recorded, so it ends with its length or when the next one starts. Energy, BPM \
                    and key are what the library says now.";
                this.open_sheet("Past sessions", &data["timeline"], kind, basis);
            },
        );
    }

    /// Reads something for the sheet. A newer request makes the answer void.
    fn ask(
        &self,
        task: impl FnOnce(&openlib::Backend) -> Result<Value> + Send + 'static,
        done: impl FnOnce(&Self, Value) + 'static,
    ) {
        self.ask_either(task, |this, result| match result {
            Ok(value) => done(this, value),
            Err(error) => this.report_curve_error(&error),
        });
    }

    fn ask_either(
        &self,
        task: impl FnOnce(&openlib::Backend) -> Result<Value> + Send + 'static,
        done: impl FnOnce(&Self, Result<Value>) + 'static,
    ) {
        let (this, request) = (self.clone(), self.curves().request());
        let queued = self.jobs().submit(task, move |result| {
            if this.curves().asked.get() == request {
                done(&this, result);
            }
        });
        if let Err(error) = queued {
            self.report_curve_error(&error);
        }
    }

    /// The library refused the draft or a preview. When the set has changed since the sheet read
    /// it, the draft goes on the set as it is now, to be applied again.
    fn curve_refused(&self, error: anyhow::Error) {
        let base = {
            let open = self.curves().open.borrow();
            open.as_ref().and_then(|sheet| match &sheet.kind {
                Kind::Editor(editor) => Some((editor.set.clone(), editor.revision.clone())),
                Kind::Timeline { .. } => None,
            })
        };
        let Some((id, revision)) = base else {
            return self.report_curve_error(&error);
        };
        self.ask_either(
            move |backend| backend.run("getSet", json!({"id": id})),
            move |this, result| match result {
                Ok(set) if set["revision"] != revision => this.rebase_curve(&set),
                Ok(_) => this.report_curve_error(&error),
                Err(gone) => this.report_curve_error(&gone),
            },
        );
    }

    fn rebase_curve(&self, set: &Value) {
        let Some(ui) = self.ui() else { return };
        // What is being typed stays. The rest shows the point on the new axis.
        let stale = self.typed_fields().map(|typed| !typed);
        if let Some(sheet) = self.curves().open.borrow_mut().as_mut() {
            sheet.replace_tracks(plot::rows(&set["timeline"]), Axis::new(&set["timeline"]));
            if let Some(editor) = sheet.editor() {
                editor.revision = set["revision"].clone();
                editor.draft.rebase(Curve::parse(&set["curve"]).ok());
            }
        }
        // A drag that is under way was on the older one.
        self.curves().refused.set(true);
        let view = ui.global::<View>();
        view.set_name(string(set, "name").into());
        self.render_facts(&set_basis(set));
        if !view.get_can_use_tracks() {
            view.set_from_tracks(false);
        }
        self.render_track_marks();
        self.render_draft();
        self.render_fields(stale);
        self.render_anchors();
        self.render_words();
        self.curve_error(Err(anyhow::anyhow!(
            "This set changed since the curve was opened. Your curve is kept. Check it and try again."
        )));
        // The Set tab may show the older one too.
        self.refresh();
    }

    /// In the sheet when it is open, as a message otherwise.
    fn report_curve_error(&self, error: &anyhow::Error) {
        if self.curves().open.borrow().is_some() {
            self.curve_error(Err(anyhow::anyhow!("{error:#}")));
        } else {
            self.notice(&format!("{error:#}"), true);
        }
    }

    fn open_sheet(&self, name: &str, data: &Value, kind: Kind, basis: &str) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let was_open = view.get_open();
        // Something else has come up since it was asked for.
        if !was_open
            && (!ui.global::<super::Workspace>().get_form_title().is_empty()
                || ui.global::<super::TableLayout>().get_editor_open()
                || ui.global::<super::SpectrogramState>().get_open())
        {
            return;
        }
        let rows = plot::rows(data);
        let axis = Axis::new(data);
        self.curves().refused.set(false);
        view.set_timeline(matches!(kind, Kind::Timeline { .. }));
        view.set_changed_curve(false);
        view.set_name(name.into());
        if !matches!(&kind, Kind::Timeline { sessions, .. } if !sessions.is_empty()) {
            view.set_sessions(model(Vec::new()));
        }
        view.set_drawing(false);
        view.set_from_tracks(false);
        view.set_note("".into());
        view.set_error("".into());
        view.set_under(0);
        // The plot is as wide as before while the sheet stays open.
        let size = if was_open {
            let open = self.curves().open.borrow();
            open.as_ref().map_or((0.0, 0.0, 0.0), |sheet| sheet.size)
        } else {
            (0.0, 0.0, 0.0)
        };
        self.curves().open.replace(Some(Sheet {
            rows,
            axis,
            size,
            pointed: None,
            kind,
        }));
        self.render_facts(basis);
        view.set_open(true);
        self.render_track_marks();
        self.render_draft();
        self.render_fields([true; 2]);
        self.render_words();
    }

    /// What the sheet says about its tracks as a whole.
    fn render_facts(&self, basis: &str) {
        let Some(ui) = self.ui() else { return };
        let (timed, missing, anchors) = {
            let open = self.curves().open.borrow();
            let Some(sheet) = open.as_ref() else { return };
            (
                sheet.axis.length.is_some(),
                plot::missing(&sheet.rows),
                plot::usual_anchors(&sheet.rows).is_some(),
            )
        };
        let view = ui.global::<View>();
        view.set_basis(
            if timed {
                basis
            } else {
                "No track here has a known length, so they are spaced evenly."
            }
            .into(),
        );
        view.set_missing(missing.into());
        view.set_can_use_tracks(anchors);
        view.set_time_unit(if timed { "Minutes" } else { "Percent" }.into());
    }

    fn close_curve(&self) {
        let Some(ui) = self.ui() else { return };
        if ui.global::<super::Workspace>().get_busy() {
            return;
        }
        self.curves().request();
        self.curves().open.replace(None);
        ui.global::<View>().set_open(false);
        ui.invoke_return_focus();
    }

    fn apply_curve(&self) {
        if !self.commit_point() {
            return;
        }
        let (id, revision, shown, curve) = {
            let open = self.curves().open.borrow();
            let Some(Kind::Editor(editor)) = open.as_ref().map(|sheet| &sheet.kind) else {
                return;
            };
            if !editor.draft.changed() {
                drop(open);
                return self.close_curve();
            }
            (
                editor.set.clone(),
                editor.revision.clone(),
                editor.shown,
                json!(editor.draft.curve),
            )
        };
        // The sheet stays until the library has answered, so a refusal costs nothing.
        self.save_set_details(
            &id,
            json!({"curve": curve}),
            revision,
            move |this, result| match result {
                Ok(set) => {
                    this.close_curve();
                    this.set_curve_saved(&set, shown);
                }
                Err(error) => this.curve_refused(error),
            },
        );
    }

    /// Everything that a preview would replace, or is made from.
    fn curve_work(&self) -> Option<(Option<Curve>, Anchors, bool, [String; 2])> {
        let ui = self.ui()?;
        let view = ui.global::<View>();
        let typed = [view.get_point_time(), view.get_point_energy()].map(String::from);
        let open = self.curves().open.borrow();
        let Kind::Editor(editor) = &open.as_ref()?.kind else {
            return None;
        };
        let stroke = editor.stroke.as_ref();
        let held = editor.drag.is_some() || stroke.is_some_and(|stroke| !stroke.is_empty());
        Some((
            editor.draft.curve.clone(),
            editor.anchors.clone(),
            held,
            typed,
        ))
    }

    fn preview_anchors(&self) {
        if self.saving_curve() {
            return;
        }
        // Now, or it would count as an edit made after this.
        self.commit_point();
        let payload = {
            let open = self.curves().open.borrow();
            let Some((sheet, editor)) = open.as_ref().and_then(|sheet| match &sheet.kind {
                Kind::Editor(editor) => Some((sheet, editor)),
                Kind::Timeline { .. } => None,
            }) else {
                return;
            };
            let slot = |index: usize| sheet.rows[index].slot.clone();
            let anchors = &editor.anchors;
            let chosen = anchors.chosen().into_iter().flatten();
            if chosen
                .filter(|&index| sheet.rows[index].middle >= 1.0)
                .count()
                > 1
            {
                drop(open);
                return self.curve_error(Err(anyhow::anyhow!(
                    "Two of these tracks play after the target length. Choose an earlier one."
                )));
            }
            let levels: serde_json::Map<_, _> = anchors
                .chosen()
                .into_iter()
                .flatten()
                .map(slot)
                .filter_map(|slot| Some((slot.clone(), json!(anchors.given(&slot)?))))
                .collect();
            json!({
                "id": editor.set, "expectedRevision": editor.revision, "low": 10, "high": 100, "levels": levels,
                "anchors": {
                    "opener": slot(anchors.opener), "closer": slot(anchors.closer),
                    "peaks": anchors.peaks.into_iter().flatten().map(slot).collect::<Vec<_>>(),
                },
            })
        };
        let before = self.curve_work();
        self.ask_either(
            move |backend| backend.run("previewSetCurve", payload),
            move |this, result| {
                let curve = match result {
                    Ok(curve) => curve,
                    Err(error) => return this.curve_refused(error),
                };
                // Something was done in the meantime, and that counts more.
                if this.curve_work() != before {
                    return;
                }
                this.edit_draft(|editor| {
                    let curve = draft::snug(Curve::parse(&curve)?);
                    let points = curve.points.len();
                    editor.draft.replace(Some(curve));
                    editor.draft.chosen = 0;
                    Ok(Some(format!("Curve from your tracks, {points} points")))
                });
            },
        );
    }

    fn render_anchors(&self) {
        let Some(ui) = self.ui() else { return };
        let open = self.curves().open.borrow();
        let Some(sheet) = open.as_ref() else { return };
        let Kind::Editor(editor) = &sheet.kind else {
            return;
        };
        let (rows, anchors) = (&sheet.rows, &editor.anchors);
        if anchors.tracks.is_empty() {
            return;
        }
        let names: Vec<SharedString> = anchors
            .tracks
            .iter()
            .map(|&index| format!("{} · {}", index + 1, plot::named(&rows[index])).into())
            .collect();
        let optional = [SharedString::from("None")]
            .into_iter()
            .chain(names.iter().cloned())
            .collect();
        let (names, optional) = (model(names), model(optional));
        let view = ui.global::<View>();
        // The two lists are the same as long as the sheet is open, so the rows keep theirs.
        let before: Vec<CurveAnchor> = view.get_anchors().iter().collect();
        let listed = ["Opener", "Peak", "Peak 2", "Peak 3", "Closer"]
            .into_iter()
            .zip(anchors.chosen())
            .enumerate()
            .map(|(at, (label, chosen))| {
                let can_be_none = at == 2 || at == 3;
                let options = if can_be_none { &optional } else { &names };
                let options = before
                    .get(at)
                    .filter(|row| row.options.iter().eq(options.iter()))
                    .map_or_else(|| options.clone(), |row| row.options.clone());
                let track = chosen.map(|index| &rows[index]);
                let place = chosen
                    .and_then(|index| anchors.tracks.iter().position(|&track| track == index))
                    .map_or(0, |place| place as i32 + i32::from(can_be_none));
                let asks = track.is_some_and(|track| track.level.is_none());
                let known = track.filter(|track| track.level.is_some());
                CurveAnchor {
                    label: label.into(),
                    options,
                    index: place,
                    level: track
                        .and_then(|track| {
                            let about = if track.estimated { "~" } else { "" };
                            Some(format!("{about}{}", track.level?))
                        })
                        .unwrap_or_default()
                        .into(),
                    spoken: known
                        .map_or_else(String::new, |track| {
                            plot::energy(track.level, track.estimated).1
                        })
                        .into(),
                    asks,
                    given: track
                        .and_then(|track| anchors.given(&track.slot))
                        .map_or(0, i32::from),
                    title: track.map_or("", plot::named).into(),
                }
            })
            .collect();
        drop(open);
        view.set_anchors(refill(view.get_anchors(), listed));
    }

    /// The marks of the tracks and the time axis, which no edit of the curve changes.
    fn render_track_marks(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let open = self.curves().open.borrow();
        let Some(sheet) = open.as_ref() else { return };
        let (axis, plot_size) = (sheet.axis, sheet.plot());
        let (width, _) = plot_size;
        let ticks = axis
            .ticks(width, TICKS_APART)
            .into_iter()
            .map(|(at, label)| CurveTick {
                x: (at * width) as f32,
                label: label.into(),
            })
            .collect();
        let past = axis.end().map_or(-1.0, |at| (at * width) as f32);
        let marks = plot::marks(&sheet.rows, axis, plot_size);
        let lanes = sheet.lanes();
        let rows = sheet.rows.len() as i32;
        drop(open);
        view.set_ticks(refill(view.get_ticks(), ticks));
        view.set_past(past);
        view.set_dots_set(marks.set.into());
        view.set_dots_estimated(marks.estimated.into());
        view.set_dots_unknown(marks.unknown.into());
        if let Some(lanes) = lanes {
            self.render_plan();
            if !lanes.line.is_empty() {
                view.set_line(lanes.line.into());
            }
            view.set_ground(lanes.ground.into());
            view.set_bpm_line(lanes.bpm_line.into());
            view.set_bpm_dots(lanes.bpm_dots.into());
            view.set_bpm_low(lanes.bpm_low.into());
            view.set_bpm_high(lanes.bpm_high.into());
            view.set_keys(refill(view.get_keys(), lanes.keys));
            view.set_rows(rows);
        }
    }

    /// The plan, how the tracks lie to it, and the sentence that sums it up.
    fn render_plan(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let open = self.curves().open.borrow();
        let Some(sheet) = open.as_ref() else { return };
        let (axis, size) = (sheet.axis, sheet.plot());
        let curve = sheet.curve();
        let [line, corridor, stems] = curve.map_or_else(Default::default, |curve| {
            [
                plot::curve_line(curve, axis, size),
                plot::corridor(curve, axis, size),
                plot::stems(&sheet.rows, curve, axis, size),
            ]
        });
        let [headline, detail] = if curve.is_none() && matches!(sheet.kind, Kind::Timeline { .. }) {
            [plot::reach(&sheet.rows), String::new()]
        } else {
            plot::verdict(&sheet.rows, curve)
        };
        drop(open);
        view.set_line(line.into());
        view.set_corridor(corridor.into());
        view.set_stems(stems.into());
        view.set_headline(headline.into());
        view.set_detail(detail.into());
    }

    /// The curve that is edited, except for the two fields.
    fn render_draft(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let open = self.curves().open.borrow();
        let Some(sheet) = open.as_ref() else { return };
        let Kind::Editor(editor) = &sheet.kind else {
            return;
        };
        let (axis, plot_size) = (sheet.axis, sheet.plot());
        let (width, _) = plot_size;
        let draft = &editor.draft;
        let curve = draft.curve.as_ref();
        let stroke = editor.stroke.as_deref().unwrap_or_default();
        let stroke = plot::trace(stroke.iter().map(|&(at, energy)| {
            let x = axis.across(at / f64::from(END)) * width;
            (x, Some(plot::down(energy) * plot_size.1))
        }));
        let shape = curve.map_or(0, |curve| {
            let named = SHAPES.iter().position(|shape| shape.0 == curve.shape);
            named.unwrap_or(SHAPES.len()) + 1
        });
        let points = draft.points().iter().enumerate().map(|(index, &point)| {
            let (x, y) = sheet.place(point);
            CurvePoint {
                x: x as f32,
                y: y as f32,
                spoken: sheet.point_words(draft, index).spoken.into(),
            }
        });
        let points: Vec<_> = points.collect();
        let (has_curve, changed) = (curve.is_some(), draft.changed());
        let (chosen, fixed) = (draft.chosen, draft.is_end(draft.chosen));
        drop(open);
        self.render_plan();
        view.set_ground("".into());
        view.set_stroke(stroke.into());
        view.set_shape(shape as i32);
        view.set_has_curve(has_curve);
        view.set_changed_curve(changed);
        view.set_points(refill(view.get_points(), points));
        view.set_chosen(chosen as i32);
        view.set_time_fixed(fixed);
    }

    /// What the two fields show for the chosen point, when it is not typed over.
    fn point_shown(&self) -> Option<[String; 2]> {
        let open = self.curves().open.borrow();
        let sheet = open.as_ref()?;
        let Kind::Editor(editor) = &sheet.kind else {
            return None;
        };
        let point = editor.draft.point();
        Some(point.map_or_else(Default::default, |point| point_fields(point, sheet.axis)))
    }

    /// Which of the two fields hold something that was not taken in yet.
    fn typed_fields(&self) -> [bool; 2] {
        let Some((ui, [time, energy])) = self.ui().zip(self.point_shown()) else {
            return [false; 2];
        };
        let view = ui.global::<View>();
        [
            view.get_point_time() != time.as_str(),
            view.get_point_energy() != energy.as_str(),
        ]
    }

    fn render_fields(&self, [with_time, with_energy]: [bool; 2]) {
        let Some((ui, [time, energy])) = self.ui().zip(self.point_shown()) else {
            return;
        };
        let view = ui.global::<View>();
        if with_time {
            view.set_point_time(time.into());
        }
        if with_energy {
            view.set_point_energy(energy.into());
        }
    }

    /// The line of words, and where the timeline's cursor is.
    fn render_words(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let (words, mark, cursor, pointed) = {
            let open = self.curves().open.borrow();
            let Some(sheet) = open.as_ref() else { return };
            let pointed = sheet.pointed.is_some();
            (sheet.words(), sheet.mark(), sheet.cursor(), pointed)
        };
        let mark = mark.unwrap_or(Mark {
            x: -1.0,
            energy: -1.0,
            plan: -1.0,
        });
        view.set_mark_x(mark.x as f32);
        view.set_mark_energy(mark.energy as f32);
        view.set_mark_plan(mark.plan as f32);
        view.set_scrubbing(pointed);
        view.set_words_more(words.more.into());
        view.set_words(words.shown.into());
        view.set_words_spoken(words.spoken.into());
        let Some(cursor) = cursor else { return };
        let Some(place) = cursor.place else {
            view.set_voices(model(Vec::new()));
            return;
        };
        view.set_band_width(place.band as f32);
        view.set_band_x(place.band_x as f32);
        view.set_bpm_y(place.bpm as f32);
        // VoiceOver goes with the cursor, not with the pointer.
        let said: SharedString = place.spoken.into();
        let voices = view.get_voices();
        let voice = view.get_voice().clamp(0, 1);
        if voices.row_data(voice as usize).as_ref() != Some(&said) {
            let next = 1 - voice;
            let both = [0, 1].map(|index| {
                if index == next {
                    said.clone()
                } else {
                    "".into()
                }
            });
            view.set_voices(refill(voices, both.into()));
            view.set_cursor(cursor.at as i32);
            view.set_voice(next);
        }
    }

    /// The strip above the slots for the open set, which may be null.
    pub(super) fn show_strip(&self, set: &Value) {
        let strip = Strip {
            size: self.curves().strip.borrow().size,
            curve: Curve::parse(&set["curve"]).ok(),
            rows: plot::rows(&set["timeline"]),
            axis: Axis::new(&set["timeline"]),
        };
        self.curves().strip.replace(strip);
        self.render_strip();
    }

    fn render_strip(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let strip = self.curves().strip.borrow();
        view.set_has_strip(strip.curve.is_some());
        let Some(curve) = &strip.curve else { return };
        let marks = plot::marks(&strip.rows, strip.axis, strip.size);
        view.set_strip_line(plot::curve_line(curve, strip.axis, strip.size).into());
        view.set_strip_corridor(plot::corridor(curve, strip.axis, strip.size).into());
        view.set_strip_stems(plot::stems(&strip.rows, curve, strip.axis, strip.size).into());
        let [headline, _] = plot::verdict(&strip.rows, Some(curve));
        view.set_strip_headline(headline.into());
        view.set_strip_set(marks.set.into());
        view.set_strip_estimated(marks.estimated.into());
        view.set_strip_unknown(marks.unknown.into());
        let past = strip.axis.end().map(|at| at * strip.size.0);
        view.set_strip_past(past.map_or(-1.0, |x| x as f32));
    }
}

/// What the plan adds to the rows of the slots: words, a place in the strip, and the energy
/// beside the artist.
pub(super) struct Plans {
    rows: Vec<Row>,
    axis: Axis,
    curve: Option<Curve>,
}

impl Plans {
    pub fn new(set: &Value) -> Self {
        Self {
            rows: plot::rows(&set["timeline"]),
            axis: Axis::new(&set["timeline"]),
            curve: Curve::parse(&set["curve"]).ok(),
        }
    }

    /// What VoiceOver says of a slot: its energy when it is known, and its target.
    pub fn spoken(&self, index: usize) -> String {
        let Some(row) = self.rows.get(index) else {
            return String::new();
        };
        let mut parts = Vec::new();
        if row.level.is_some() {
            parts.push(plot::energy(row.level, row.estimated).1);
        }
        if let Some(target) = plot::target(self.curve.as_ref(), row) {
            parts.push(format!("planned energy {}", plot::level(target)));
        }
        parts.join(", ")
    }

    pub fn add_to(&self, index: usize, slot: &mut SetSlot) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        // Only on a row that has its artist there, or nothing.
        if slot.kind == 0 && row.level.is_some() {
            let energy = plot::energy(row.level, row.estimated).0;
            slot.detail = if slot.detail.is_empty() {
                energy
            } else {
                format!("{} · {energy}", slot.detail)
            }
            .into();
        }
        slot.level = -1.0;
        if let Some(target) = plot::target(self.curve.as_ref(), row) {
            let words = plot::plan(row, target);
            slot.plan = words.shown.into();
            slot.plan_spoken = words.spoken.into();
            slot.across = self.axis.across(row.middle) as f32;
            slot.level = row
                .level
                .map_or(-1.0, |level| plot::down(f64::from(level) * 10.0) as f32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openlib::set_curve::Shape;

    fn editor(points: &[(u16, u8)]) -> Sheet {
        let mut draft = Draft::new(None);
        let points: Vec<_> = points
            .iter()
            .map(|&(at, energy)| Point { at, energy })
            .collect();
        draft.replace((!points.is_empty()).then(|| {
            draft::snug(Curve {
                shape: Shape::Custom,
                low: 10,
                high: 100,
                points,
            })
        }));
        Sheet {
            rows: Vec::new(),
            axis: Axis {
                length: Some(3600.0),
                span: 1.25,
            },
            size: (500.0, 180.0, 0.0),
            pointed: None,
            kind: Kind::Editor(Box::new(Editor {
                set: "set".into(),
                revision: json!(1),
                shown: true,
                draft,
                drag: None,
                stroke: None,
                anchors: Anchors::default(),
            })),
        }
    }

    fn points(sheet: &mut Sheet) -> Vec<(u16, u8)> {
        let points = sheet.editor().unwrap().draft.points().iter();
        points.map(|point| (point.at, point.energy)).collect()
    }

    #[test]
    fn the_pointer_moves_a_point_and_adds_one_on_the_line() {
        // 500 pixels show an hour and a quarter of it past the target, so the curve ends at 400.
        let mut sheet = editor(&[(0, 50), (END, 50)]);
        assert_eq!(
            sheet.place(Point {
                at: END,
                energy: 100
            }),
            (400.0, 0.0)
        );
        sheet.press(200.0, 104.0).unwrap();
        assert_eq!(points(&mut sheet), [(0, 50), (5000, 50), (END, 50)]);
        sheet.drag(100.0, 0.0).unwrap();
        sheet.release().unwrap();
        // Let go, so this moves nothing.
        sheet.drag(300.0, 180.0).unwrap();
        assert_eq!(points(&mut sheet), [(0, 50), (2500, 100), (END, 50)]);
        // Away from the line nothing happens.
        sheet.press(300.0, 170.0).unwrap();
        sheet.release().unwrap();
        assert_eq!(points(&mut sheet).len(), 3);
        // The last point only goes up and down.
        sheet.press(400.0, 100.0).unwrap();
        sheet.drag(480.0, 180.0).unwrap();
        assert_eq!(points(&mut sheet)[2], (END, 10));
    }

    #[test]
    fn a_stroke_past_the_end_is_held_at_the_end() {
        let mut sheet = editor(&[]);
        sheet.editor().unwrap().stroke = Some(Vec::new());
        sheet.press(0.0, 180.0).unwrap();
        sheet.drag(400.0, 0.0).unwrap();
        sheet.drag(490.0, 0.0).unwrap();
        sheet.release().unwrap();
        assert_eq!(points(&mut sheet), [(0, 10), (END, 100)]);
    }

    #[test]
    fn a_stroke_let_go_of_draws_nothing() {
        let mut sheet = editor(&[(0, 50), (END, 50)]);
        sheet.editor().unwrap().stroke = Some(Vec::new());
        sheet.press(0.0, 180.0).unwrap();
        sheet.drag(400.0, 0.0).unwrap();
        sheet.let_go();
        sheet.release().unwrap();
        assert_eq!(points(&mut sheet), [(0, 50), (END, 50)]);
    }

    #[test]
    fn anchors_follow_their_slots_to_a_newer_revision() {
        let rows = |slots: &str| -> Vec<Row> {
            slots
                .chars()
                .map(|slot| Row {
                    slot: slot.into(),
                    title: slot.into(),
                    level: Some(5),
                    middle: 0.5,
                    ..Default::default()
                })
                .collect()
        };
        let mut sheet = editor(&[(0, 50), (END, 50)]);
        sheet.rows = rows("abcde");
        sheet.editor().unwrap().anchors = Anchors {
            tracks: (0..5).collect(),
            opener: 0,
            peaks: [Some(2), None, Some(3)],
            closer: 4,
            given: vec![("a".into(), 3), ("c".into(), 9)],
        };
        let axis = Axis {
            length: Some(1800.0),
            span: 1.0,
        };
        let mut newer = rows("xabcde");
        newer[1].title = "another track".into();
        sheet.replace_tracks(newer, axis);
        let anchors = &sheet.editor().unwrap().anchors;
        assert_eq!(anchors.chosen(), [Some(1), Some(3), None, Some(4), Some(5)]);
        assert_eq!(anchors.tracks.len(), 6);
        assert_eq!((anchors.given("a"), anchors.given("c")), (None, Some(9)));
        assert_eq!(sheet.axis, axis);

        // Without one of them, they start again within the tracks there are.
        sheet.replace_tracks(rows("xabd"), axis);
        let anchors = &sheet.editor().unwrap().anchors;
        assert!(
            anchors
                .chosen()
                .into_iter()
                .flatten()
                .all(|index| index < 4)
        );
        sheet.replace_tracks(rows("x"), axis);
        assert!(sheet.editor().unwrap().anchors.tracks.is_empty());
        assert_eq!(points(&mut sheet), [(0, 50), (END, 50)]);
    }

    #[test]
    fn typed_times() {
        assert_eq!(read_time("32", false), Some(1920.0));
        assert_eq!(read_time(" 32,5 ", false), Some(1950.0));
        assert_eq!(read_time("1:30", false), Some(90.0));
        assert_eq!(read_time("40%", true), Some(40.0));
        for wrong in ["", "x", "-3", "1:75", "inf"] {
            assert_eq!(read_time(wrong, false), None, "{wrong}");
        }
        let axis = Axis {
            length: Some(3600.0),
            span: 1.0,
        };
        let point = Point {
            at: 5417,
            energy: 75,
        };
        assert_eq!(point_fields(point, axis), ["32.5", "7.5"]);
        assert_eq!(point_fields(point, Axis::default()), ["54.2", "7.5"]);
    }

    #[test]
    fn a_slot_says_its_energy_and_its_target() {
        let set = json!({
            "curve": {"shape": "custom", "low": 60, "high": 60,
                "points": [{"at": 0, "energy": 60}, {"at": 10000, "energy": 60}]},
            "timeline": {"totalSeconds": 300.0, "lengthSeconds": 300.0, "rows": [
                {"trackId": "one", "title": "One", "inLibrary": true, "start": 0.0, "end": 300.0,
                    "timed": true, "middle": 0.5, "energyLevel": 7, "energySource": "estimate"},
                {"trackId": null, "title": "", "start": 268.0, "end": 268.0, "middle": 0.9}]}
        });
        let plans = Plans::new(&set);
        assert_eq!(plans.spoken(0), "estimated energy 7, planned energy 6");
        assert_eq!(plans.spoken(1), "planned energy 6");
        let mut slot = SetSlot {
            detail: "Dusk Harbor".into(),
            ..Default::default()
        };
        plans.add_to(0, &mut slot);
        assert_eq!(slot.detail, "Dusk Harbor · energy ~7");
        assert_eq!(slot.plan, "energy ~7, plan 6");
        let mut empty = SetSlot {
            kind: 1,
            ..Default::default()
        };
        plans.add_to(1, &mut empty);
        assert_eq!((empty.plan.as_str(), empty.level), ("empty, plan 6", -1.0));
        assert_eq!(Plans::new(&Value::Null).spoken(0), "");
    }
}
