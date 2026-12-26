//! The part of the smoke test for the columns of the track table and the button of the side
//! panel, with a real pointer. Runs among the set builder's steps.

use anyhow::{Context as _, Result};
use slint::{ComponentHandle, Model};

use super::Workspace;
use super::set_steps::{Act, Check, Stage, step};
use crate::desktop::{TableLayout, focus::find};

fn shown(stage: &Stage) -> Vec<String> {
    let columns = stage.ui().global::<TableLayout>().get_columns();
    columns.iter().map(|column| column.id.into()).collect()
}

fn listed(stage: &Stage) -> Vec<String> {
    let options = stage.ui().global::<TableLayout>().get_options();
    options.iter().map(|option| option.id.into()).collect()
}

/// The order it was, with the first of these two just after the second.
fn moved_after(before: &[String], source: &str, target: &str) -> Vec<String> {
    let mut order: Vec<_> = before.iter().filter(|id| *id != source).cloned().collect();
    let at = order.iter().position(|id| id == target).unwrap_or_default();
    order.insert(at + 1, source.into());
    order
}

/// The grip is right of the button that moves the column down.
fn drag_grip(stage: &Stage, from: &str, to: &str, part: f32) -> Result<()> {
    let grip = |label: &str| {
        let name = format!("Move {label} down");
        let (_, [left, top, width, height]) = find(&stage.ui(), &name).context("No such row.")?;
        anyhow::Ok(slint::LogicalPosition::new(
            left + width + 19.0,
            top - 4.0 + (height + 8.0) * part,
        ))
    };
    let (from, to) = (grip(from)?, grip(to)?);
    stage.grab(slint::LogicalPosition::new(from.x, from.y))?;
    stage.point(to)?;
    stage.picture("OPENLIB_SMOKE_COLUMNS_SCREENSHOT")?;
    stage.release(to)
}

pub(super) fn steps() -> Vec<(&'static str, Act, Check)> {
    vec![
        step(
            "the table with its columns",
            |stage| {
                let ui = stage.ui();
                let view = ui.global::<Workspace>();
                stage.command("panel:dismiss");
                view.invoke_navigate("library".into());
                view.invoke_sort("bpm".into());
                Ok(())
            },
            |stage| {
                shown(stage).len() > 3
                    && find(&stage.ui(), "Sort by Key").is_some()
                    && stage.ui().global::<Workspace>().get_sort_field() == "bpm"
            },
        ),
        step(
            "the first click on a header sorts",
            |stage| stage.click("Sort by Key"),
            |stage| stage.ui().global::<Workspace>().get_sort_field() == "key",
        ),
        step(
            "a header is dragged past the next one",
            |stage| {
                stage.keep(shown(stage));
                let ui = stage.ui();
                let view = ui.global::<Workspace>();
                view.invoke_select(1, false, false);
                view.invoke_select(2, false, true);
                stage.grab(stage.at("Sort by BPM", (0.3, 0.3))?)?;
                stage.point(stage.at("Sort by Key", (0.8, 0.5))?)?;
                stage.picture("OPENLIB_SMOKE_HEADER_SCREENSHOT")?;
                stage.release(stage.at("Sort by Key", (0.8, 0.5))?)
            },
            |stage| {
                shown(stage) == moved_after(&stage.kept.borrow(), "bpm", "key")
                    && stage.ui().global::<Workspace>().get_sort_field() == "key"
            },
        ),
        step(
            "and back",
            |stage| {
                stage.grab(stage.at("Sort by BPM", (0.3, 0.3))?)?;
                stage.release(stage.at("Waveform column", (0.2, 0.5))?)
            },
            |stage| shown(stage) == *stage.kept.borrow(),
        ),
        step(
            "a column is dragged by its handle",
            |stage| {
                stage.command("track-columns");
                stage.keep(listed(stage));
                drag_grip(stage, "BPM", "Rating", 0.8)
            },
            |stage| listed(stage) == moved_after(&stage.kept.borrow(), "bpm", "rating"),
        ),
        step(
            "Cancel forgets it",
            |stage| stage.click("Cancel"),
            |stage| !stage.ui().global::<TableLayout>().get_editor_open(),
        ),
        step(
            "the panel's button opens it",
            |stage| {
                let ui = stage.ui();
                let docked = find(&ui, "Mixes next").is_some();
                stage.keep(vec![docked.to_string()]);
                stage.click("Side panel")
            },
            |stage| {
                let open = find(&stage.ui(), "Mixes next").is_some();
                open.to_string() != stage.kept.borrow()[0]
            },
        ),
        step(
            "and closes it in the same place",
            |stage| stage.click("Side panel"),
            |stage| {
                let open = find(&stage.ui(), "Mixes next").is_some();
                open.to_string() == stage.kept.borrow()[0]
            },
        ),
    ]
}
