//! Making a vibe from tracks the user knows: a name, the examples, and which tracks would have
//! it, all before anything is saved. See `MakerSheet` in `ui/vibes.slint`.

use std::{
    cell::{Cell, RefCell},
    ops::RangeInclusive,
};

use anyhow::Result;
use openlib::matches_words;
use serde_json::{Value, json};
use slint::ComponentHandle;

use super::super::{VibeRow, Vibes as View};
use super::{Controller, MainWindow, array, energy::edit_once, fold, refill, string, title};

/// How many analyzed examples the library learns from.
const EXAMPLES: RangeInclusive<usize> = 3..=50;
/// More words find the right track better than a longer list.
const FOUND: usize = 30;

#[derive(Default)]
pub(super) struct Maker {
    draft: RefCell<Option<Draft>>,
    /// Counts what was asked for. An answer to an older question is dropped.
    asked: Cell<u64>,
}

#[derive(Default)]
struct Draft {
    ids: Vec<String>,
    /// What the library says about the analyzed examples. Null until it has answered.
    preview: Value,
    /// The preview is of these examples, not of those before.
    current: bool,
    error: String,
}

impl Maker {
    pub(super) fn is_open(&self) -> bool {
        self.draft.borrow().is_some()
    }

    pub(super) fn close(&self) {
        self.draft.take();
        self.asked.set(self.asked.get() + 1);
    }
}

/// An example as the catalog has it.
struct Example {
    id: String,
    title: String,
    artist: String,
    heard: bool,
}

impl Example {
    fn of(track: &Value) -> Self {
        Self {
            id: string(track, "id").to_owned(),
            title: title(track).to_owned(),
            artist: string(track, "artist").to_owned(),
            heard: !track["vibes"].is_null(),
        }
    }

    fn row(&self, trouble: &str) -> VibeRow {
        let detail = if trouble.is_empty() {
            &self.artist
        } else {
            trouble
        };
        VibeRow {
            id: self.id.as_str().into(),
            title: self.title.as_str().into(),
            detail: detail.into(),
            warn: !trouble.is_empty(),
            spoken: spoken(&[&self.title, &self.artist, trouble]),
            ..Default::default()
        }
    }
}

pub(super) fn spoken(parts: &[&str]) -> slint::SharedString {
    let parts: Vec<_> = parts
        .iter()
        .copied()
        .filter(|part| !part.is_empty())
        .collect();
    parts.join(", ").into()
}

/// What stands beside the buttons: the first thing there is to do or to know.
fn note(name: &str, unheard: &[&str], unlike: &[&str], heard: usize, analyzing: bool) -> String {
    match (unheard, unlike) {
        ([_, ..], _) if analyzing => "Analyzing the examples…".into(),
        ([one], _) => format!("“{one}” is not analyzed yet, so it does not count."),
        ([_, _, ..], _) => {
            format!(
                "{} examples are not analyzed yet, so they do not count.",
                unheard.len()
            )
        }
        (_, unlike) if !unlike.is_empty() && unlike.len() >= heard => {
            "These examples do not sound alike. Choose ones that share a sound.".into()
        }
        _ if heard > *EXAMPLES.end() => format!("Use at most {} examples.", EXAMPLES.end()),
        (_, [one]) => format!("“{one}” sounds unlike the others. Without it the vibe is clearer."),
        (_, [_, _, ..]) => format!("{} examples sound unlike the others.", unlike.len()),
        _ if name.is_empty() && EXAMPLES.contains(&heard) => "Give it a name to save it.".into(),
        _ => String::new(),
    }
}

/// The heading of the tracks that would have the vibe, and what stands there without any.
fn having(preview: &Value, heard: usize) -> (String, &'static str) {
    if !EXAMPLES.contains(&heard) {
        let hint = "With 3 analyzed examples you see here which other tracks would have it.";
        return ("Would have it".into(), hint);
    }
    if preview.is_null() {
        return ("Would have it".into(), "Looking through your library…");
    }
    let count = preview["count"].as_u64().unwrap_or_default() as usize;
    let more = count.saturating_sub(heard);
    let shown = array(&preview["tracks"]).len();
    match more {
        0 => ("Would have it".into(), "No other track sounds like them."),
        1 => ("1 more track would have it".into(), ""),
        _ if more > shown => (
            format!("{more} more tracks would have it, closest {shown}"),
            "",
        ),
        _ => (format!("{more} more tracks would have it"), ""),
    }
}

pub(super) fn bind(ui: &MainWindow, controller: &Controller) {
    let view = ui.global::<View>();
    let this = controller.clone();
    view.on_typed(move || {
        this.change_draft(|draft| draft.error.clear());
        this.render_vibe_maker();
    });
    let this = controller.clone();
    view.on_searched(move || this.search_examples());
    let this = controller.clone();
    view.on_add(move |index| {
        let Some(ui) = this.ui() else { return };
        let view = ui.global::<View>();
        let row = slint::Model::row_data(&view.get_found(), index.max(0) as usize);
        let Some(row) = row else { return };
        this.change_draft(|draft| draft.ids.push(row.id.into()));
        view.set_search("".into());
        this.search_examples();
        this.preview_vibe();
    });
    let this = controller.clone();
    view.on_remove(move |index| {
        this.change_draft(|draft| {
            let index = index.max(0) as usize;
            if index < draft.ids.len() {
                draft.ids.remove(index);
            }
        });
        this.preview_vibe();
    });
    let this = controller.clone();
    view.on_analyze_examples(move || {
        let ids = this.examples().into_iter().filter(|example| !example.heard);
        if let Err(error) = this.start_vibes_for(ids.map(|example| example.id).collect()) {
            this.change_draft(|draft| draft.error = format!("{error:#}"));
            this.render_vibe_maker();
        }
    });
    let this = controller.clone();
    view.on_save(move || this.save_vibe());
}

impl Controller {
    fn change_draft(&self, change: impl FnOnce(&mut Draft)) {
        if let Some(draft) = self.vibes().maker.draft.borrow_mut().as_mut() {
            draft.error.clear();
            change(draft);
        }
    }

    pub(super) fn open_vibe_maker(&self, ids: &[String]) {
        let Some(ui) = self.ui() else { return };
        let ids = ids.to_vec();
        self.vibes().maker.draft.replace(Some(Draft {
            ids,
            ..Default::default()
        }));
        let view = ui.global::<View>();
        view.set_name("".into());
        view.set_search("".into());
        self.search_examples();
        self.preview_vibe();
        self.show_vibe_sheet("maker");
    }

    /// The examples that the library still has.
    fn examples(&self) -> Vec<Example> {
        let maker = &self.vibes().maker;
        let draft = maker.draft.borrow();
        let state = self.state().borrow();
        let ids = draft.iter().flat_map(|draft| &draft.ids);
        ids.filter_map(|id| state.catalog.track(id))
            .map(Example::of)
            .collect()
    }

    /// Asks which tracks would have it. What is shown stays until the answer is there.
    pub(in crate::desktop) fn preview_vibe(&self) {
        let maker = &self.vibes().maker;
        if !maker.is_open() {
            return;
        }
        // One that was deleted meanwhile is no longer an example.
        let examples = self.examples();
        if let Some(draft) = maker.draft.borrow_mut().as_mut() {
            draft.ids = examples.iter().map(|example| example.id.clone()).collect();
        }
        let heard: Vec<_> = examples
            .into_iter()
            .filter(|example| example.heard)
            .collect();
        let heard: Vec<_> = heard.into_iter().map(|example| example.id).collect();
        let asked = maker.asked.get() + 1;
        maker.asked.set(asked);
        if let Some(draft) = maker.draft.borrow_mut().as_mut() {
            draft.current = false;
        }
        if EXAMPLES.contains(&heard.len()) {
            let this = self.clone();
            let done = move |result: Result<Value>| {
                if this.vibes().maker.asked.get() != asked {
                    return;
                }
                this.change_draft(|draft| match result {
                    Ok(preview) => (draft.preview, draft.current) = (preview, true),
                    Err(error) => draft.error = format!("{error:#}"),
                });
                this.render_vibe_maker();
            };
            let payload = json!({"trackIds": heard, "others": true});
            let task = move |backend: &openlib::Backend| backend.run("previewCustomVibe", payload);
            if let Err(error) = self.jobs().submit(task, done) {
                self.change_draft(|draft| draft.error = format!("{error:#}"));
            }
        } else {
            self.change_draft(|draft| draft.preview = Value::Null);
        }
        self.render_vibe_maker();
    }

    fn search_examples(&self) {
        let Some(ui) = self.ui() else { return };
        let view = ui.global::<View>();
        let query = fold(&view.get_search());
        let terms: Vec<_> = query.split_whitespace().collect();
        let draft = self.vibes().maker.draft.borrow();
        let state = self.state().borrow();
        let found = if terms.is_empty() {
            Vec::new()
        } else {
            let tracks = state.catalog.tracks.iter().filter(|track| {
                let id = string(track, "id");
                let text = fold(&format!("{} {}", title(track), string(track, "artist")));
                track["archived"] != true
                    && matches_words(&text, "", &terms)
                    && !draft
                        .iter()
                        .any(|draft| draft.ids.iter().any(|example| example == id))
            });
            let row = |track| {
                let example = Example::of(track);
                VibeRow {
                    warn: false,
                    ..example.row(if example.heard {
                        ""
                    } else {
                        "Not analyzed yet"
                    })
                }
            };
            tracks.take(FOUND).map(row).collect()
        };
        drop((state, draft));
        view.set_found(refill(view.get_found(), found));
    }

    pub(in crate::desktop) fn render_vibe_maker(&self) {
        let Some(ui) = self.ui() else { return };
        let examples = self.examples();
        let draft = self.vibes().maker.draft.borrow();
        let Some(draft) = draft.as_ref() else { return };
        let view = ui.global::<View>();
        let unlike: Vec<_> = array(&draft.preview["unlike"])
            .iter()
            .map(|one| string(one, "id"))
            .collect();
        let is_unlike = |example: &&Example| unlike.contains(&example.id.as_str());
        let unheard = examples.iter().filter(|example| !example.heard);
        let unheard: Vec<_> = unheard.map(|example| example.title.as_str()).collect();
        let odd = examples.iter().filter(is_unlike);
        let odd: Vec<_> = odd.map(|example| example.title.as_str()).collect();
        let heard = examples.len() - unheard.len();
        let rows = examples.iter().map(|example| {
            example.row(match example {
                _ if !example.heard => "Not analyzed yet",
                _ if odd.len() < heard && is_unlike(&example) => "Sounds unlike the others",
                _ => "",
            })
        });
        view.set_examples(refill(view.get_examples(), rows.collect()));
        view.set_examples_title(match examples.len() {
            0 => "Examples".into(),
            1 => "1 example".into(),
            count => slint::format!("{count} examples"),
        });
        let (heading, hint) = having(&draft.preview, heard);
        view.set_having_title(heading.into());
        view.set_having_hint(hint.into());
        let having = array(&draft.preview["tracks"])
            .iter()
            .map(|track| Example::of(track).row(""));
        view.set_having(refill(view.get_having(), having.collect()));
        let analyzing = matches!(&self.state().borrow().manual_analysis, Some(job) if job.vibe);
        let name = view.get_name();
        view.set_maker_note(note(name.trim(), &unheard, &odd, heard, analyzing).into());
        view.set_maker_error(draft.error.as_str().into());
        view.set_maker_offers(!unheard.is_empty() && !analyzing);
        view.set_maker_ready(
            draft.current && !name.trim().is_empty() && EXAMPLES.contains(&heard),
        );
    }

    fn save_vibe(&self) {
        let Some(ui) = self.ui() else { return };
        let name = ui.global::<View>().get_name().trim().to_owned();
        let heard = self.examples().into_iter().filter(|example| example.heard);
        let ids: Vec<_> = heard.map(|example| example.id).collect();
        let payload = json!({"name": name, "trackIds": ids});
        let this = self.clone();
        self.work(
            move |backend| {
                let (saved, step) = edit_once(backend, "saveCustomVibe", payload)?;
                let mut vibes = array(&saved["vibes"]).iter();
                let vibe = vibes.find(|vibe| vibe["id"] == saved["savedId"]);
                Ok(json!({"count": vibe.map(|vibe| &vibe["tracks"]), "step": step}))
            },
            move |result| match result {
                Ok(saved) => {
                    this.end_vibe_sheet();
                    let count = saved["count"].as_u64().unwrap_or_default();
                    let have = if count == 1 {
                        "1 track has it".into()
                    } else {
                        format!("{count} tracks have it")
                    };
                    this.notice_with_library_undo(
                        &format!("“{name}” saved. {have}"),
                        saved["step"].clone(),
                    );
                    this.refresh();
                }
                Err(error) => {
                    this.change_draft(|draft| draft.error = format!("{error:#}"));
                    this.render_vibe_maker();
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_note_says_the_first_thing_to_do() {
        assert_eq!(note("", &[], &[], 0, false), "");
        assert_eq!(
            note("", &["A"], &["B"], 4, false),
            "“A” is not analyzed yet, so it does not count."
        );
        assert!(note("", &["A", "B"], &[], 1, false).starts_with("2 examples are not analyzed"));
        assert_eq!(note("", &["A"], &[], 1, true), "Analyzing the examples…");
        assert!(note("x", &[], &["B"], 4, false).starts_with("“B” sounds unlike the others."));
        assert!(
            note("x", &[], &["A", "B", "C"], 3, false)
                .starts_with("These examples do not sound alike.")
        );
        assert_eq!(note("", &[], &[], 3, false), "Give it a name to save it.");
        assert_eq!(note("x", &[], &[], 3, false), "");
        assert_eq!(note("x", &[], &[], 51, false), "Use at most 50 examples.");
    }

    #[test]
    fn the_heading_counts_the_other_tracks() {
        let preview =
            |count: usize, shown: usize| json!({"count": count, "tracks": vec![json!({}); shown]});
        assert!(
            having(&Value::Null, 2)
                .1
                .starts_with("With 3 analyzed examples")
        );
        assert_eq!(having(&Value::Null, 3).1, "Looking through your library…");
        assert_eq!(
            having(&preview(3, 0), 3).1,
            "No other track sounds like them."
        );
        assert_eq!(
            having(&preview(4, 1), 3),
            ("1 more track would have it".into(), "")
        );
        assert_eq!(
            having(&preview(33, 20), 3).0,
            "30 more tracks would have it, closest 20"
        );
    }
}
