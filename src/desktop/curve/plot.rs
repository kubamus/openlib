//! Where things lie in a plot, and the words for them. Paths are in logical pixels.

use std::{collections::HashSet, fmt::Write as _};

use openlib::{
    set_curve::{Curve, END, target_at},
    wheel_code,
};
use serde_json::Value;

use crate::desktop::workspace::{array, string};

/// How far a track may lie from the plan and still fit it, in tenths of a level. Energies are
/// whole levels and many are estimates, so closer than this says nothing.
const ROOM: f64 = 15.0;

/// One track, or one empty slot, of a timeline as the library gives it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Row {
    pub slot: String,
    pub title: String,
    pub empty: bool,
    pub gone: bool,
    /// Seconds.
    pub start: f64,
    pub end: f64,
    /// Its length is known.
    pub timed: bool,
    /// A fraction of the length the curve covers.
    pub middle: f64,
    pub level: Option<u8>,
    pub estimated: bool,
    pub bpm: Option<f64>,
    pub key: Option<String>,
    /// Unix milliseconds, for a past session.
    pub played_at: Option<i64>,
}

pub(super) fn rows(timeline: &Value) -> Vec<Row> {
    array(&timeline["rows"])
        .iter()
        .map(|row| Row {
            slot: string(row, "slotId").into(),
            title: string(row, "title").into(),
            empty: row["trackId"].is_null(),
            gone: !row["trackId"].is_null() && row["inLibrary"] != true,
            start: row["start"].as_f64().unwrap_or_default(),
            end: row["end"].as_f64().unwrap_or_default(),
            timed: row["timed"] == true,
            middle: row["middle"].as_f64().unwrap_or_default(),
            level: row["energyLevel"].as_u64().map(|level| level as u8),
            estimated: row["energySource"] == "estimate",
            bpm: row["bpm"].as_f64().filter(|bpm| *bpm > 0.0),
            key: row["key"]
                .as_str()
                .filter(|key| !key.is_empty())
                .map(|key| wheel_code(key).unwrap_or_else(|| key.to_owned())),
            played_at: row["playedAt"].as_i64(),
        })
        .collect()
}

/// What runs from left to right.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Axis {
    /// The seconds a curve covers, when they are known.
    pub length: Option<f64>,
    /// How much is shown, as a part of that length. More than 1 when a set runs over its target.
    pub span: f64,
}

impl Axis {
    pub fn new(timeline: &Value) -> Self {
        let number = |key: &str| timeline[key].as_f64().unwrap_or_default();
        let (total, length) = (number("totalSeconds"), number("lengthSeconds"));
        Self {
            length: (length > 0.0).then_some(length),
            span: if length > 0.0 {
                (total / length).max(1.0)
            } else {
                1.0
            },
        }
    }

    /// From 0 to 1 across the plot.
    pub fn across(&self, fraction: f64) -> f64 {
        fraction / self.span
    }

    /// Where the length ends, when there is more after it.
    pub fn end(&self) -> Option<f64> {
        (self.span > 1.0 + 1e-6).then(|| self.across(1.0))
    }

    /// A curve position under a part of the plot.
    pub fn position(&self, across: f64) -> f64 {
        across * self.span * f64::from(END)
    }

    /// Marks along the bottom, at least this many pixels apart.
    pub fn ticks(&self, width: f64, apart: f64) -> Vec<(f64, String)> {
        const STEPS: [f64; 14] = [
            10.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0, 7200.0, 14_400.0,
            28_800.0, 86_400.0, 604_800.0,
        ];
        let Some(length) = self.length else {
            return Vec::new();
        };
        let shown = length * self.span;
        let step = STEPS
            .into_iter()
            .find(|step| step / shown * width >= apart)
            .unwrap_or(shown);
        (0..=(shown / step) as usize)
            .map(|index| index as f64 * step)
            // A label at the very edge would be cut off.
            .filter(|seconds| (1.0 - seconds / shown) * width >= 20.0)
            .map(|seconds| (seconds / shown, tick(seconds, step)))
            .collect()
    }
}

fn tick(seconds: f64, step: f64) -> String {
    let whole = seconds.round() as u64;
    if whole == 0 {
        "0".into()
    } else if step < 60.0 {
        format!("{}:{:02}", whole / 60, whole % 60)
    } else if step >= 3600.0 || whole >= 10_800 && whole.is_multiple_of(3600) {
        format!("{} h", whole / 3600)
    } else if whole >= 10_800 {
        format!("{} h {} min", whole / 3600, whole % 3600 / 60)
    } else {
        format!("{} min", whole / 60)
    }
}

/// A moment in words. Seconds only count while everything shown is short.
pub(super) fn moment(seconds: f64, shown: f64) -> String {
    let seconds = seconds.max(0.0);
    let whole = seconds.round() as u64;
    let minutes = (seconds / 60.0).round() as u64;
    if shown < 1200.0 && !whole.is_multiple_of(60) {
        match whole / 60 {
            0 => format!("{whole} s"),
            minutes => format!("{minutes} min {} s", whole % 60),
        }
    } else if minutes < 180 {
        format!("{minutes} min")
    } else {
        match minutes % 60 {
            0 => format!("{} h", minutes / 60),
            rest => format!("{} h {rest} min", minutes / 60),
        }
    }
}

/// Tenths as a level: "7" or "7.5".
pub(super) fn level(tenths: f64) -> String {
    format!("{}", (tenths.round()) / 10.0)
}

/// From 0 at the top, level 10, to 1 at the bottom, level 1.
pub(super) fn down(tenths: f64) -> f64 {
    ((100.0 - tenths) / 90.0).clamp(0.0, 1.0)
}

/// Tenths under a part of the plot's height.
pub(super) fn energy_at(down: f64) -> f64 {
    100.0 - down.clamp(0.0, 1.0) * 90.0
}

pub(super) fn bpm(value: f64) -> String {
    format!("{}", (value * 10.0).round() / 10.0)
}

/// A line through these points. It breaks where a value is missing, and a value between two
/// gaps gets a short mark of its own.
pub(super) fn trace(points: impl IntoIterator<Item = (f64, Option<f64>)>) -> String {
    let mut path = String::new();
    for run in runs(points) {
        join(&mut path, &run);
    }
    path
}

/// The ground between such a line and the bottom of the plot.
pub(super) fn ground(points: impl IntoIterator<Item = (f64, Option<f64>)>, bottom: f64) -> String {
    let mut path = String::new();
    for run in runs(points) {
        let (left, right) = (run[0].0, run[run.len() - 1].0);
        // One track alone has no ground.
        if right - left <= 4.0 {
            continue;
        }
        join(&mut path, &run);
        let _ = write!(path, "L{right:.1} {bottom:.1}L{left:.1} {bottom:.1}Z");
    }
    path
}

/// The stretches without a gap. One value on its own is a few pixels wide.
fn runs(points: impl IntoIterator<Item = (f64, Option<f64>)>) -> Vec<Vec<(f64, f64)>> {
    let mut runs = vec![Vec::new()];
    for (x, y) in points {
        match y {
            Some(y) => runs.last_mut().expect("A run.").push((x, y)),
            None => runs.push(Vec::new()),
        }
    }
    runs.retain(|run| !run.is_empty());
    for run in &mut runs {
        *run = match run[..] {
            [(x, y)] => vec![(x - 2.0, y), (x + 2.0, y)],
            _ => thin(run),
        };
    }
    runs
}

fn join(path: &mut String, points: &[(f64, f64)]) {
    for (index, (x, y)) in points.iter().enumerate() {
        let _ = write!(path, "{}{x:.1} {y:.1}", if index == 0 { 'M' } else { 'L' });
    }
}

/// Of many points in one column of pixels, the highest and the lowest are all that shows.
fn thin(run: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut kept = Vec::new();
    for column in run.chunk_by(|a, b| a.0.floor() == b.0.floor()) {
        if column.len() <= 4 {
            kept.extend_from_slice(column);
            continue;
        }
        let by = |a: &&(f64, f64), b: &&(f64, f64)| a.1.total_cmp(&b.1);
        kept.push(column[0]);
        kept.extend(column.iter().min_by(by));
        kept.extend(column.iter().max_by(by));
        kept.push(column[column.len() - 1]);
    }
    kept
}

/// Dots for a path with a thick line and round ends. Dots on top of each other are drawn once.
pub(super) fn dots(points: impl IntoIterator<Item = (f64, f64)>) -> String {
    let mut seen = HashSet::new();
    let mut path = String::new();
    for (x, y) in points {
        if seen.insert((x.round() as i64, y.round() as i64)) {
            let _ = write!(path, "M{x:.1} {y:.1}L{:.1} {y:.1}", x + 0.1);
        }
    }
    path
}

/// Hollow marks for a path with a thin line.
pub(super) fn rings(points: impl IntoIterator<Item = (f64, f64)>, radius: f64) -> String {
    let mut seen = HashSet::new();
    let mut path = String::new();
    for (x, y) in points {
        // Wider apart than dots: rings over each other become a blot.
        if seen.insert((x / radius) as i64) {
            let (left, right) = (x - radius, x + radius);
            let _ = write!(
                path,
                "M{left:.1} {y:.1}A{radius} {radius} 0 0 1 {right:.1} {y:.1}\
                 A{radius} {radius} 0 0 1 {left:.1} {y:.1}Z"
            );
        }
    }
    path
}

/// The tracks of a plot as three paths: set by the DJ, estimated, and unknown.
pub(super) struct Marks {
    pub set: String,
    pub estimated: String,
    pub unknown: String,
}

pub(super) fn marks(rows: &[Row], axis: Axis, (width, height): (f64, f64)) -> Marks {
    let x = |row: &Row| axis.across(row.middle) * width;
    let known = |estimated: bool| {
        dots(
            rows.iter()
                .filter(|row| row.estimated == estimated)
                .filter_map(|row| {
                    let energy = f64::from(row.level?) * 10.0;
                    Some((x(row), down(energy) * height))
                }),
        )
    };
    let unknown = rows
        .iter()
        .filter(|row| !row.empty && row.level.is_none())
        .map(|row| (x(row), height));
    Marks {
        set: known(false),
        estimated: known(true),
        unknown: rings(unknown, 3.0),
    }
}

pub(super) fn curve_line(curve: &Curve, axis: Axis, (width, height): (f64, f64)) -> String {
    let point = |at: u16, energy: u8| {
        let x = axis.across(f64::from(at) / f64::from(END)) * width;
        (x, Some(down(f64::from(energy)) * height))
    };
    trace(curve.points.iter().map(|p| point(p.at, p.energy)))
}

/// Whether a track is as energetic as planned.
fn fits(level: u8, target: f64) -> bool {
    (f64::from(level) * 10.0 - target).abs() <= ROOM + 1e-6
}

/// The room around the plan in which a track fits. It can reach over the edges of the plot.
pub(super) fn corridor(curve: &Curve, axis: Axis, (width, height): (f64, f64)) -> String {
    let edge = |by: f64| {
        curve.points.iter().map(move |point| {
            let x = axis.across(f64::from(point.at) / f64::from(END)) * width;
            (x, (100.0 - f64::from(point.energy) - by) / 90.0 * height)
        })
    };
    let around: Vec<_> = edge(ROOM).chain(edge(-ROOM).rev()).collect();
    let mut path = String::new();
    join(&mut path, &around);
    path.push('Z');
    path
}

/// From each track that does not fit to where the plan has it.
pub(super) fn stems(
    rows: &[Row],
    curve: &Curve,
    axis: Axis,
    (width, height): (f64, f64),
) -> String {
    let mut seen = HashSet::new();
    let mut path = String::new();
    for row in rows {
        let target = target_at(curve, row.middle);
        let Some(level) = row.level.filter(|&level| !fits(level, target)) else {
            continue;
        };
        let x = axis.across(row.middle) * width;
        let (from, to) = (
            down(f64::from(level) * 10.0) * height,
            down(target) * height,
        );
        if seen.insert((x.round() as i64, level)) {
            let _ = write!(path, "M{x:.1} {from:.1}L{x:.1} {to:.1}");
        }
    }
    path
}

/// Keys that fit side by side, and how many more follow each before the next one.
#[derive(Debug, PartialEq)]
pub(super) struct KeyMark {
    pub x: f64,
    pub key: String,
    pub more: usize,
}

pub(super) fn key_marks(rows: &[Row], axis: Axis, width: f64, badge: f64) -> Vec<KeyMark> {
    let mut marks: Vec<KeyMark> = Vec::new();
    // The plot has no size yet.
    if width < badge {
        return marks;
    }
    for row in rows {
        let Some(key) = &row.key else { continue };
        let x = (axis.across(row.middle) * width).clamp(badge / 2.0, width - badge / 2.0);
        match marks.last_mut() {
            Some(last) if x < last.x + badge + 4.0 => last.more += 1,
            _ => marks.push(KeyMark {
                x,
                key: key.clone(),
                more: 0,
            }),
        }
    }
    marks
}

/// The lowest and highest tempo.
pub(super) fn tempos(rows: &[Row]) -> Option<(f64, f64)> {
    let known = || rows.iter().filter_map(|row| row.bpm);
    Some((known().reduce(f64::min)?, known().reduce(f64::max)?))
}

/// From 0 at the top. One tempo throughout lies in the middle.
pub(super) fn tempo_down(bpm: f64, (low, high): (f64, f64)) -> f64 {
    if high - low < 0.1 {
        0.5
    } else {
        (high - bpm) / (high - low)
    }
}

/// The track that is playing at this time.
pub(super) fn playing(rows: &[Row], seconds: f64) -> Option<&Row> {
    rows.iter()
        .rfind(|row| row.timed && row.start <= seconds && seconds < row.end)
}

/// The track whose middle is closest to a part of the plot.
pub(super) fn nearest(rows: &[Row], axis: Axis, across: f64) -> Option<usize> {
    let away = |row: &Row| (axis.across(row.middle) - across).abs();
    (0..rows.len()).min_by(|&a, &b| away(&rows[a]).total_cmp(&away(&rows[b])))
}

/// The same thing as it is shown and as VoiceOver says it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Words {
    pub shown: String,
    /// The track, which is shown after it in a quieter tone.
    pub more: String,
    pub spoken: String,
}

fn same(text: impl Into<String>) -> (String, String) {
    let text = text.into();
    (text.clone(), text)
}

/// "energy 7", or "energy ~7" and "estimated energy 7".
pub(super) fn energy(level: Option<u8>, estimated: bool) -> (String, String) {
    match level {
        None => same("no energy"),
        Some(level) if estimated => (
            format!("energy ~{level}"),
            format!("estimated energy {level}"),
        ),
        Some(level) => same(format!("energy {level}")),
    }
}

pub(super) fn named(row: &Row) -> &str {
    match row.title.as_str() {
        _ if row.empty => "Empty slot",
        "" if row.gone => "A track no longer in the library",
        "" => "Untitled track",
        title => title,
    }
}

/// "Night Driver 7, 124 BPM, 8A". What is not known is said.
pub(super) fn track(row: &Row) -> Words {
    let name = named(row);
    if row.empty {
        let (shown, spoken) = same(name);
        return Words {
            shown,
            spoken,
            ..Words::default()
        };
    }
    let first = match row.level {
        Some(level) => {
            let about = if row.estimated { "~" } else { "" };
            (
                format!("{name} {about}{level}"),
                format!("{name}, {}", energy(row.level, row.estimated).1),
            )
        }
        None => same(format!("{name}, no energy")),
    };
    let tempo = row
        .bpm
        .map_or("no BPM".to_owned(), |value| format!("{} BPM", bpm(value)));
    let key = match &row.key {
        Some(key) => (key.clone(), format!("key {key}")),
        None => same("no key"),
    };
    let mut parts = vec![first, same(tempo), key];
    if !row.timed {
        parts.push(same("no known length"));
    }
    let (shown, spoken): (Vec<_>, Vec<_>) = parts.into_iter().unzip();
    Words {
        shown: shown.join(", "),
        spoken: spoken.join(", "),
        ..Words::default()
    }
}

/// A place in the set and the plan there, "Slot 5 · 32 min · plan 7.5", and the track:
/// "Night Driver 7, 124 BPM, 8A".
pub(super) fn place(
    what: &str,
    fraction: f64,
    axis: Axis,
    target: Option<f64>,
    row: Option<&Row>,
) -> Words {
    let when = match axis.length {
        Some(length) => moment(fraction * length, length * axis.span),
        None => format!("{}%", (fraction * 100.0).round()),
    };
    let mut shown = [what, &when].join(if what.is_empty() { "" } else { " · " });
    let mut spoken = [what, &when].join(if what.is_empty() { "" } else { ", " });
    if let Some(target) = target {
        let _ = write!(shown, " · plan {}", level(target));
        let _ = write!(spoken, ", planned energy {}", level(target));
    }
    let mut more = String::new();
    if let Some(row) = row {
        let words = track(row);
        more = words.shown;
        let _ = write!(spoken, ". {}", words.spoken);
    }
    Words {
        shown,
        more,
        spoken,
    }
}

/// What the plan and the track in a slot say, for the strip: "energy 7, plan 6".
pub(super) fn plan(row: &Row, target: f64) -> Words {
    // How long the track will be is not known, so neither is where the slot lies on the plan.
    if row.empty {
        let (shown, spoken) = same("empty");
        return Words {
            shown,
            spoken,
            ..Words::default()
        };
    }
    let target = level(target);
    let (shown, spoken) = energy(row.level, row.estimated);
    Words {
        shown: format!("{shown}, plan {target}"),
        spoken: format!("{spoken}, planned energy {target}"),
        ..Words::default()
    }
}

/// The target at a row, or nothing without a curve.
pub(super) fn target(curve: Option<&Curve>, row: &Row) -> Option<f64> {
    curve.map(|curve| target_at(curve, row.middle))
}

/// What a plan is for, or how the tracks follow it: one sentence that says it all, and what
/// helps to do something about it.
pub(super) fn verdict(rows: &[Row], curve: Option<&Curve>) -> [String; 2] {
    let Some(curve) = curve else {
        return [
            "Plan how the energy of the set should rise and fall.".into(),
            "Pick a shape or draw one. Then you see which tracks fit the plan and which do not. \
             Your tracks and their order stay as they are."
                .into(),
        ];
    };
    let count = rows.iter().filter(|row| !row.empty).count();
    if count == 0 {
        return [
            "This is your plan for the set.".into(),
            "Each track you add shows up as a dot, from 1, calm, to 10, peak. In the band around \
             the line it fits."
                .into(),
        ];
    }
    let known = rows.iter().enumerate().filter_map(|(index, row)| {
        let (level, target) = (row.level?, target_at(curve, row.middle));
        Some((index, row, level, target))
    });
    let known: Vec<_> = known.collect();
    if known.is_empty() {
        return [
            "None of the tracks has an energy yet.".into(),
            "Set it in Track details, or let OpenLib estimate it. Then each track shows up as a \
             dot against your plan."
                .into(),
        ];
    }
    let away = |level: u8, target: f64| (f64::from(level) * 10.0 - target).abs();
    let off = known
        .iter()
        .filter(|(_, _, level, target)| !fits(*level, *target));
    let furthest = off
        .clone()
        .max_by(|a, b| away(a.2, a.3).total_cmp(&away(b.2, b.3)));
    let (all, off) = (known.len(), off.count());
    let headline = match (all, off) {
        (1, 0) => "The track fits your plan.".into(),
        (1, _) => "The track does not fit your plan.".into(),
        (_, 0) => format!("All {all} tracks fit your plan."),
        (_, _) if off == all => format!("None of the {all} tracks fits your plan."),
        _ => format!("{} of {all} tracks fit your plan.", all - off),
    };
    let mut detail = match furthest {
        Some((index, row, energy, target)) => format!(
            "Furthest from it is slot {}, {}: energy {}{energy}, plan {}.",
            index + 1,
            named(row),
            if row.estimated { "~" } else { "" },
            level(*target)
        ),
        None => "Drag a point to change the plan and see which tracks still fit.".into(),
    };
    match count - all {
        0 => {}
        1 => detail.push_str(" 1 more has no energy yet."),
        more => {
            let _ = write!(detail, " {more} more have no energy yet.");
        }
    }
    [headline, detail]
}

/// The lowest and highest energy and tempo in one sentence, where there is no plan.
pub(super) fn reach(rows: &[Row]) -> String {
    let levels = || rows.iter().filter_map(|row| row.level);
    let energy = levels().min().zip(levels().max());
    let part = |what: &str, low: String, high: String| {
        if low == high {
            format!("{what} {low} throughout")
        } else {
            format!("{what} between {low} and {high}")
        }
    };
    let parts: Vec<_> = [
        energy.map(|(low, high)| part("energy", low.to_string(), high.to_string())),
        tempos(rows).map(|(low, high)| part("BPM", bpm(low), bpm(high))),
    ]
    .into_iter()
    .flatten()
    .collect();
    let text = match &parts[..] {
        [] if rows.is_empty() => "There are no tracks here".into(),
        [] => "No energy or BPM is known here yet".into(),
        parts => parts.join(", "),
    };
    let mut letters = text.chars();
    let first = letters.next().map(|letter| letter.to_ascii_uppercase());
    format!("{}{}.", first.unwrap_or_default(), letters.as_str())
}

/// What a timeline leaves out, counted. Empty when nothing is missing.
pub(super) fn missing(rows: &[Row]) -> String {
    let tracks: Vec<_> = rows.iter().filter(|row| !row.empty).collect();
    let count = |lacks: fn(&Row) -> bool| tracks.iter().filter(|row| lacks(row)).count();
    let parts: Vec<_> = [
        (count(|row| row.level.is_none()), "energy"),
        (count(|row| row.bpm.is_none()), "BPM"),
        (count(|row| row.key.is_none()), "key"),
        (count(|row| !row.timed), "known length"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, what)| format!("{count} without {what}"))
    .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!("Of {} tracks: {}.", tracks.len(), parts.join(", "))
    }
}

/// The opener, the highest track between, and the closer. Needs three tracks. A track past the
/// target length lies outside the curve, so it is only the peak when no other can be.
pub(super) fn usual_anchors(rows: &[Row]) -> Option<(usize, usize, usize)> {
    let tracks: Vec<_> = (0..rows.len())
        .filter(|&index| !rows[index].empty)
        .collect();
    let [opener, between @ .., closer] = &tracks[..] else {
        return None;
    };
    let inside: Vec<_> = between
        .iter()
        .copied()
        .filter(|&index| rows[index].middle < 1.0)
        .collect();
    let between = if inside.is_empty() { between } else { &inside };
    let highest = between.iter().filter_map(|&index| rows[index].level).max();
    let peak = match highest {
        Some(_) => between.iter().find(|&&index| rows[index].level == highest),
        None => between.get(between.len() / 2),
    }?;
    Some((*opener, *peak, *closer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(middle: f64, level: Option<u8>) -> Row {
        Row {
            title: "Night Driver".into(),
            start: middle * 3600.0 - 150.0,
            end: middle * 3600.0 + 150.0,
            timed: true,
            middle,
            level,
            bpm: Some(124.0),
            key: Some("8A".into()),
            ..Row::default()
        }
    }

    const HOUR: Axis = Axis {
        length: Some(3600.0),
        span: 1.0,
    };

    #[test]
    fn a_set_over_its_target_shows_what_lies_past_it() {
        let axis = |total: f64, length: f64| {
            Axis::new(&json!({"totalSeconds": total, "lengthSeconds": length}))
        };
        assert_eq!(axis(1800.0, 3600.0), HOUR);
        assert_eq!(HOUR.end(), None);
        let over = axis(4500.0, 3600.0);
        assert_eq!((over.span, over.end()), (1.25, Some(0.8)));
        assert_eq!(over.position(0.4), 5000.0);
        // Nothing is known: no minutes, and nothing divided by zero.
        let none = axis(0.0, 0.0);
        assert_eq!((none.length, none.span), (None, 1.0));
        assert!(none.ticks(800.0, 70.0).is_empty());
    }

    #[test]
    fn marks_along_the_bottom_keep_their_distance() {
        let labels = |length: f64, width: f64| {
            let axis = Axis {
                length: Some(length),
                span: 1.0,
            };
            let ticks = axis.ticks(width, 70.0);
            assert!(ticks.windows(2).all(|t| (t[1].0 - t[0].0) * width >= 69.9));
            ticks.into_iter().map(|tick| tick.1).collect::<Vec<_>>()
        };
        assert_eq!(
            labels(3600.0, 500.0),
            ["0", "10 min", "20 min", "30 min", "40 min", "50 min"]
        );
        assert_eq!(labels(75.0, 300.0), ["0", "0:30", "1:00"]);
        assert_eq!(labels(300_000.0, 500.0), ["0", "24 h", "48 h", "72 h"]);
        assert!(labels(13_000.0, 900.0).contains(&"3 h".to_owned()));
        assert_eq!(labels(1e9, 500.0), ["0"]);
    }

    #[test]
    fn moments_are_as_exact_as_they_need_to_be() {
        assert_eq!(moment(1920.4, 3600.0), "32 min");
        assert_eq!(moment(270.0, 600.0), "4 min 30 s");
        assert_eq!(moment(20.0, 600.0), "20 s");
        assert_eq!(moment(12_000.0, 20_000.0), "3 h 20 min");
        assert_eq!((level(75.0), level(70.0)), ("7.5".into(), "7".into()));
    }

    #[test]
    fn lines_break_at_gaps_and_stay_small() {
        let path = trace([
            (0.0, Some(1.0)),
            (10.0, Some(2.0)),
            (20.0, None),
            (30.0, Some(3.0)),
        ]);
        assert_eq!(path, "M0.0 1.0L10.0 2.0M28.0 3.0L32.0 3.0");
        assert_eq!(trace([(1.0, None)]), "");
        // 10,000 tracks on 800 pixels.
        let many = (0..10_000).map(|i| (f64::from(i) * 0.08, Some(f64::from(i % 90))));
        assert!(trace(many).matches('L').count() <= 4 * 801);
        let many = (0..10_000).map(|i| (f64::from(i) * 0.08, f64::from(i % 10) * 20.0));
        assert!(dots(many).matches('M').count() <= 10 * 802);
        let many = (0..10_000).map(|i| (f64::from(i) * 0.08, 200.0));
        assert!(rings(many, 3.0).matches('M').count() <= 268);
    }

    #[test]
    fn keys_that_do_not_fit_are_counted() {
        let mut rows: Vec<_> = [0.05, 0.06, 0.07, 0.5, 0.99]
            .map(|middle| row(middle, None))
            .into();
        rows[1].key = None;
        let marks = key_marks(&rows, HOUR, 400.0, 34.0);
        let shown: Vec<_> = marks.iter().map(|mark| (mark.x, mark.more)).collect();
        assert_eq!(shown, [(20.0, 1), (200.0, 0), (383.0, 0)]);
        let many: Vec<_> = (0..1000)
            .map(|i| row(f64::from(i) / 1000.0, None))
            .collect();
        let marks = key_marks(&many, HOUR, 400.0, 34.0);
        assert_eq!(marks.iter().map(|mark| mark.more + 1).sum::<usize>(), 1000);
        assert!(marks.windows(2).all(|m| m[1].x - m[0].x >= 38.0));
        assert_eq!(key_marks(&[row(0.5, None)], HOUR, 1.0, 34.0), []);
    }

    #[test]
    fn words_tell_an_estimate_from_a_value_and_name_what_is_missing() {
        let mut night = row(0.5333, Some(7));
        let words = place("Slot 5", night.middle, HOUR, Some(75.0), Some(&night));
        assert_eq!(
            (words.shown.as_str(), words.more.as_str()),
            ("Slot 5 · 32 min · plan 7.5", "Night Driver 7, 124 BPM, 8A")
        );
        assert_eq!(
            words.spoken,
            "Slot 5, 32 min, planned energy 7.5. Night Driver, energy 7, 124 BPM, key 8A"
        );
        night.estimated = true;
        assert_eq!(track(&night).shown, "Night Driver ~7, 124 BPM, 8A");
        assert!(track(&night).spoken.contains("estimated energy 7"));
        assert_eq!(plan(&night, 60.0).shown, "energy ~7, plan 6");
        assert_eq!(
            plan(&night, 60.0).spoken,
            "estimated energy 7, planned energy 6"
        );
        let blank = Row {
            title: "Pad".into(),
            ..Row::default()
        };
        assert_eq!(
            track(&blank).shown,
            "Pad, no energy, no BPM, no key, no known length"
        );
        let empty = Row {
            empty: true,
            ..Row::default()
        };
        assert_eq!(track(&empty).shown, "Empty slot");
        assert_eq!(plan(&empty, 60.0).shown, "empty");
        assert_eq!(
            missing(&[night.clone(), blank, empty]),
            "Of 2 tracks: 1 without energy, 1 without BPM, 1 without key, 1 without known length."
        );
        assert_eq!(missing(&[night]), "");
    }

    #[test]
    fn a_plan_says_how_the_tracks_follow_it() {
        let curve = Curve::parse(&json!({"shape": "custom", "low": 50, "high": 50,
            "points": [{"at": 0, "energy": 50}, {"at": 10000, "energy": 50}]}))
        .unwrap();
        let say = |levels: &[Option<u8>]| {
            let rows: Vec<_> = levels.iter().map(|&level| row(0.5, level)).collect();
            verdict(&rows, Some(&curve))
        };
        assert!(verdict(&[], None)[0].starts_with("Plan how"));
        assert!(say(&[])[0].starts_with("This is your plan"));
        assert!(say(&[None])[0].starts_with("None of the tracks has"));
        assert_eq!(say(&[Some(5)])[0], "The track fits your plan.");
        // One level away fits, two do not.
        assert_eq!(say(&[Some(4), Some(6)])[0], "All 2 tracks fit your plan.");
        let [headline, detail] = say(&[Some(5), Some(7), Some(2), None]);
        assert_eq!(headline, "1 of 3 tracks fit your plan.");
        assert_eq!(
            detail,
            "Furthest from it is slot 3, Night Driver: energy 2, plan 5. 1 more has no energy yet."
        );
        assert_eq!(
            say(&[Some(9), Some(8)])[0],
            "None of the 2 tracks fits your plan."
        );

        let size = (90.0, 90.0);
        assert_eq!(
            corridor(&curve, HOUR, size),
            "M0.0 35.0L90.0 35.0L90.0 65.0L0.0 65.0Z"
        );
        let rows = [row(0.5, Some(6)), row(0.5, Some(8)), row(0.5, Some(8))];
        assert_eq!(stems(&rows, &curve, HOUR, size), "M45.0 20.0L45.0 50.0");
    }

    #[test]
    fn a_timeline_without_a_plan_says_its_reach() {
        assert_eq!(reach(&[]), "There are no tracks here.");
        let blank = Row::default();
        assert_eq!(reach(&[blank]), "No energy or BPM is known here yet.");
        let rows = [row(0.1, Some(3)), row(0.5, Some(9))];
        assert_eq!(reach(&rows), "Energy between 3 and 9, BPM 124 throughout.");
        let path = ground([(0.0, Some(1.0)), (9.0, Some(2.0)), (20.0, None)], 5.0);
        assert_eq!(path, "M0.0 1.0L9.0 2.0L9.0 5.0L0.0 5.0Z");
    }

    #[test]
    fn the_highest_track_between_the_ends_is_the_peak() {
        let rows = |levels: &[Option<u8>]| -> Vec<Row> {
            levels.iter().map(|&level| row(0.5, level)).collect()
        };
        let levels = [Some(10), Some(6), Some(8), Some(8), Some(3)];
        assert_eq!(usual_anchors(&rows(&levels)), Some((0, 2, 4)));
        assert_eq!(usual_anchors(&rows(&[None; 5])), Some((0, 2, 4)));
        assert_eq!(usual_anchors(&rows(&[None; 2])), None);
        let mut gap = rows(&levels);
        gap[0].empty = true;
        gap[4].empty = true;
        assert_eq!(usual_anchors(&gap), Some((1, 2, 3)));
        // Past the target length is only good enough when nothing lies before it.
        let mut over = rows(&levels);
        over[2].middle = 1.2;
        assert_eq!(usual_anchors(&over), Some((0, 3, 4)));
        over[1].middle = 1.1;
        over[3].middle = 1.3;
        assert_eq!(usual_anchors(&over), Some((0, 2, 4)));
    }

    #[test]
    fn the_track_at_a_time_and_near_a_place() {
        let rows = [row(0.1, None), row(0.5, None), row(0.9, None)];
        assert_eq!(playing(&rows, 1800.0), Some(&rows[1]));
        assert_eq!(playing(&rows, 1000.0), None);
        assert_eq!(nearest(&rows, HOUR, 0.65), Some(1));
        assert_eq!(nearest(&[], HOUR, 0.65), None);
    }
}
