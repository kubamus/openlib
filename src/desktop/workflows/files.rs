use super::*;

pub(super) fn open(page: Page, backend: &Backend, context: Context) -> Result<Screen> {
    let mut screen = Screen::new(page);
    let catalog = request(backend, "workspaceState")?;
    let relink = matches!(page, Page::Relink);
    let tag_write = matches!(page, Page::WriteTags);
    let scope = scope_options(
        &context,
        |track| active(track) && (track["missing"] == true) == relink,
        &catalog,
    );
    screen
        .fields
        .push(Field::select("scope", "Apply to", scope));
    if !tag_write {
        let title = if relink {
            "New music folder"
        } else {
            "Destination folder"
        };
        screen.fields.push(Field::path(
            "root",
            title,
            "",
            "Choose a folder…",
            Picker::Folder,
        ));
    }
    if relink {
        screen.fields.extend([
            Field::select(
                "relinkMode",
                "Match files by",
                Choices::new([
                    ("Filename and nearby folders", "name"),
                    ("Relative path from a previous folder", "root"),
                ]),
            ),
            Field::path(
                "oldRoot",
                "Previous music folder",
                "",
                "Enter the original folder path",
                Picker::Folder,
            )
            .when("relinkMode", &["root"]),
        ]);
    } else if tag_write {
        screen
            .fields
            .push(Field::toggle("rb", "Prepare comments for Rekordbox", false));
    } else {
        screen.fields.push(Field::select(
            "pattern",
            "Folder layout",
            Choices::new([
                ("Artist / Album / Artist - Title", "artistAlbum"),
                ("Artist / Artist - Title", "artist"),
                ("Genre / Artist - Title", "genre"),
                ("Artist - Title", "flat"),
            ]),
        ));
    }
    screen
        .actions
        .push(Action::run("Preview changes", true, move |screen| {
            let mut payload = json!({"ids": screen.scope()?});
            if !tag_write {
                let root = screen.text("root").trim();
                ensure!(!root.is_empty(), "Choose a folder first.");
                payload["root"] = json!(root);
            }
            if relink && screen.option("relinkMode") == "root" {
                let previous = screen.text("oldRoot").trim();
                ensure!(
                    !previous.is_empty(),
                    "Enter the previous music folder path."
                );
                payload["oldRoot"] = json!(previous);
            } else if tag_write {
                payload["rekordboxComments"] = json!(screen.checked("rb"));
            } else if !relink {
                payload["pattern"] = screen.option("pattern").clone();
            }
            let preselect = relink
                || screen.field("scope").options.items[0]
                    .0
                    .starts_with("Selected tracks")
                    && screen.field("scope").options.index == 0;
            Ok(work(move |backend| {
                preview(backend, page, payload, preselect)
            }))
        }));
    Ok(screen)
}

fn preview(backend: &Backend, page: Page, payload: Value, preselect: bool) -> Result<Screen> {
    let relink = matches!(page, Page::Relink);
    let tag_write = matches!(page, Page::WriteTags);
    let (preview_action, apply_action, apply_label, confirmation) = if relink {
        (
            "previewRelink",
            "applyRelink",
            "Relink checked tracks",
            "Use the selected replacement files in the catalog",
        )
    } else if tag_write {
        (
            "previewTagWrite",
            "applyTagWrite",
            "Write checked tags",
            "Write tags to the original audio files and save backups",
        )
    } else {
        (
            "previewOrganize",
            "applyOrganize",
            "Move checked files",
            "Move the selected audio files to the paths shown below",
        )
    };
    let result = backend.run(preview_action, payload.clone())?;
    let entries = array(&result["entries"]);
    let skipped = array(&result["skipped"]);
    let ambiguous = array(&result["ambiguous"]);
    let mut screen = Screen::titled(
        format!("Review · {}", page.describe().0),
        format!(
            "{} ready · {} need a choice · {} skipped",
            entries.len(),
            ambiguous.len(),
            skipped.len()
        ),
    );
    for item in entries {
        let old_path = text(&item["path"]);
        let detail = if tag_write {
            let mut lines = vec![old_path.to_owned()];
            if let Some(tags) = item["tags"].as_object() {
                for (field, after) in tags {
                    lines.push(format!(
                        "{field} · {} → {}",
                        tag_value(&item["previousTags"][field]),
                        tag_value(after)
                    ));
                }
            }
            lines.join("\n")
        } else {
            format!("From {old_path}\nTo {}", text(&item["destination"]))
        };
        screen
            .rows
            .push(Row::info(track_name(item), detail).selected(preselect, item.clone()));
    }
    for item in ambiguous {
        let mut options = vec![("Skip this track".to_owned(), Value::Null)];
        options.extend(
            array(&item["choices"])
                .iter()
                .map(|choice| (text(&choice["destination"]).to_owned(), choice.clone())),
        );
        screen.rows.push(
            Row::info(
                track_name(item),
                format!("{}\n{}", text(&item["path"]), text(&item["reason"])),
            )
            .options(Choices::new(options)),
        );
    }
    for item in skipped {
        screen
            .rows
            .push(Row::info(track_name(item), text(&item["reason"])));
    }
    if !entries.is_empty() || !ambiguous.is_empty() {
        screen.reset_confirmation = Some("confirmed");
        screen
            .fields
            .push(Field::toggle("confirmed", confirmation, false));
        screen.actions.push(
            Action::run(apply_label, true, move |screen| {
                ensure!(
                    screen.checked("confirmed"),
                    "Confirm that you want to apply the selected changes."
                );
                let chosen = screen.checked_values();
                if relink {
                    let mut seen_destinations = std::collections::HashSet::new();
                    for entry in &chosen {
                        let dest = text(&entry["destination"]);
                        if !dest.is_empty() && !seen_destinations.insert(dest.to_lowercase()) {
                            anyhow::bail!(
                                "Multiple selected tracks point to the same replacement file ({dest}). Choose a unique file for each track."
                            );
                        }
                    }
                }
                let mut payload = payload.clone();
                payload["entries"] = json!(chosen);
                payload["confirmed"] = json!(true);
                Ok(change(move |backend| {
                    let result = backend.run(apply_action, payload)?;
                    Ok(outcome(page, &result))
                }))
            })
            .selection()
            .confirmed("confirmed"),
        );
    }
    Ok(screen)
}

fn tag_value(value: &Value) -> String {
    match value {
        Value::Null => "Empty".into(),
        Value::String(value) if value.is_empty() => "Empty".into(),
        Value::String(value) => value.clone(),
        other => other.to_string(),
    }
}

fn outcome(page: Page, result: &Value) -> Screen {
    let completed = array(&result["completed"]);
    let errors = array(&result["errors"]);
    let title = if !completed.is_empty() {
        "File changes complete"
    } else {
        "No file changes applied"
    };
    let mut screen = Screen::titled(
        title,
        format!(
            "{} completed · {} failed{}",
            completed.len(),
            errors.len(),
            if matches!(page, Page::Relink) && !completed.is_empty() {
                " · Undo available"
            } else {
                ""
            }
        ),
    );
    if completed.is_empty() && !errors.is_empty() {
        screen.failed = true;
        screen.status = format!("All {} file updates failed.", errors.len());
    }
    for item in completed {
        let detail = if let Some(backup) = item["backup"].as_str() {
            format!("Original saved to {backup}")
        } else {
            [text(&item["path"]), text(&item["warning"])]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        };
        screen.rows.push(Row::info(track_name(item), detail));
    }
    for item in errors {
        screen
            .rows
            .push(Row::info(track_name(item), text(&item["reason"])));
    }
    screen
        .actions
        .push(Action::open("Start another review", page));
    screen
}
