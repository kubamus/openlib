use anyhow::{Context, Result, ensure};
use openlib::library::working_views::{ViewSnapshot, WorkingView};
use serde_json::{Value, json};
use slint::ComponentHandle;

use super::commands::CommandEntry;
use super::{Controller, Form, FormKind, Workflows, Workspace, choice_field, text_field};

#[derive(Clone)]
pub(super) enum ViewEdit {
    Create,
    Manage(Vec<WorkingView>),
    Rename(String),
    Replace(String),
    Delete(String),
}

impl Controller {
    pub(super) fn save_working_view_form(&self) {
        let mut form = Form::new(
            FormKind::WorkingView(ViewEdit::Create),
            "Save current view",
            "Save this search, its filters, sort order and table layout. No playlist is created.",
            "Save view",
        );
        form.fields = vec![text_field("View name", "", "e.g. Party rap · 90–110 BPM")];
        self.show_form(form);
    }

    pub(super) fn manage_working_views_form(&self) {
        let views = self.state().borrow().working_views.clone();
        if views.is_empty() {
            self.save_working_view_form();
            return;
        }
        let mut form = Form::new(
            FormKind::WorkingView(ViewEdit::Manage(views.clone())),
            "Manage saved views",
            "Apply a view to the current collection, or rename, replace or delete the preset.",
            "Apply view",
        );
        form.fields = vec![choice_field(
            "Saved view",
            &views[0].name,
            views.iter().map(|view| view.name.clone()).collect(),
        )];
        form.actions = ["Rename…", "Replace with current view…", "Delete…"]
            .map(str::to_owned)
            .to_vec();
        self.show_form(form);
    }

    pub(super) fn working_view_picker(&self) {
        let views = self.state().borrow().working_views.clone();
        if views.is_empty() {
            self.save_working_view_form();
            return;
        }
        self.show_form(Form::new(
            FormKind::Commands(views.iter().map(working_view_command).collect()),
            "Open saved view",
            "Search or use the arrow keys to apply a view to this collection.",
            "",
        ));
    }

    pub(super) fn working_view_action(&self, form: &Form, index: usize) -> Result<()> {
        let view = selected_view(form)?;
        let id = view.id.clone();
        let dialog = match index {
            0 => {
                let mut form = Form::new(
                    FormKind::WorkingView(ViewEdit::Rename(id)),
                    "Rename saved view",
                    "",
                    "Rename view",
                );
                form.fields = vec![text_field("View name", &view.name, "")];
                form
            }
            1 => Form::new(
                FormKind::WorkingView(ViewEdit::Replace(id)),
                "Replace saved view?",
                &format!(
                    "Replace the settings in “{}” with the current search, filters, sort and table layout?",
                    view.name
                ),
                "Replace view",
            ),
            2 => {
                let mut form = Form::new(
                    FormKind::WorkingView(ViewEdit::Delete(id)),
                    "Delete saved view?",
                    &format!(
                        "Delete “{}”? This will not change any tracks or playlists.",
                        view.name
                    ),
                    "Delete view",
                );
                form.danger = true;
                form
            }
            _ => return Ok(()),
        };
        self.show_form(dialog);
        Ok(())
    }

    pub(super) fn submit_working_view(&self, action: &ViewEdit, form: &Form) -> Result<()> {
        let (command, payload, feedback) = match action {
            ViewEdit::Create => (
                "createWorkingView",
                json!({"name": form.value(0), "snapshot": self.working_view_snapshot()}),
                "Saved view",
            ),
            ViewEdit::Manage(_) => {
                let id = selected_view(form)?.id.clone();
                return self.apply_working_view(&id);
            }
            ViewEdit::Rename(id) => (
                "renameWorkingView",
                json!({"id": id, "name": form.value(0)}),
                "Renamed view",
            ),
            ViewEdit::Replace(id) => (
                "updateWorkingView",
                json!({"id": id, "snapshot": self.working_view_snapshot()}),
                "Updated saved view",
            ),
            ViewEdit::Delete(id) => ("deleteWorkingView", json!({"id": id}), "Deleted saved view"),
        };
        let this = self.clone();
        self.run_action(command, payload, move |result| {
            match result.and_then(|value| Ok(serde_json::from_value::<Vec<WorkingView>>(value)?)) {
                Ok(views) => {
                    this.state().borrow_mut().working_views = views;
                    this.dismiss_form();
                    this.notice(feedback, false);
                }
                Err(error) => this.form_error(&format!("{error:#}")),
            }
        });
        Ok(())
    }

    pub(super) fn apply_working_view(&self, id: &str) -> Result<()> {
        let Some(ui) = self.ui() else {
            return Ok(());
        };
        let workflows = ui.global::<Workflows>();
        ensure!(
            !workflows.get_busy(),
            "Finish the current library tool before switching views."
        );
        let view = self
            .state()
            .borrow()
            .working_views
            .iter()
            .find(|view| view.id == id)
            .cloned()
            .context("That saved view no longer exists.")?;
        self.dismiss_form();
        self.save_metadata();
        workflows.set_open(false);
        self.restore_working_view_state(&view.snapshot);
        self.table().replace_preferences(&ui, &view.snapshot.table);
        self.save_table_preferences(view.snapshot.table);
        self.render_tracks();
        ui.invoke_reset_table();
        ui.invoke_focus_table();
        self.notice(&format!("Applied view: {}", view.name), false);
        Ok(())
    }

    fn working_view_snapshot(&self) -> ViewSnapshot {
        let state = self.state().borrow();
        ViewSnapshot {
            query: state.query.clone(),
            filters: state.filters.clone(),
            sort: state.sort.clone(),
            descending: state.descending,
            table: self.table().current_preferences(),
        }
    }
}

fn selected_view(form: &Form) -> Result<&WorkingView> {
    let FormKind::WorkingView(ViewEdit::Manage(views)) = &form.kind else {
        anyhow::bail!("Choose a saved view.");
    };
    views
        .iter()
        .find(|view| view.name == form.value(0))
        .context("Choose a saved view.")
}

pub(super) fn working_view_command(view: &WorkingView) -> CommandEntry {
    CommandEntry::full(
        &view.name,
        "Apply saved filters, sort and columns to the current collection",
        "Saved views",
        "working view saved preset layout filters",
        &format!("apply-working-view:{}", view.id),
    )
}
