use super::*;

const LIBRARY_PICKER: Picker = Picker::File(
    "DJ library",
    &["xml", "plist", "nml", "crate", "m3u8", "m3u", "csv"],
);
const TAGS_PICKER: Picker = Picker::File("JSON file", &["json"]);
const BACKUP_PICKER: Picker = Picker::File("OpenLib backup", &["sqlite", "db"]);

const FORMATS: &[(&str, &str, &[&str])] = &[
    ("rekordbox", "Rekordbox XML", &["xml"]),
    ("traktor", "Traktor NML", &["nml"]),
    ("virtualdj", "VirtualDJ XML", &["xml"]),
    ("itunes", "Apple Music / iTunes XML", &["xml"]),
    ("serato", "Legacy Serato crate", &["crate"]),
    ("m3u", "M3U playlist", &["m3u8"]),
    ("csv", "CSV track list", &["csv"]),
];

pub(super) fn open(page: Page, backend: &Backend, context: Context) -> Result<Screen> {
    let mut screen = Screen::new(page);
    match page {
        Page::Import | Page::Tags => {
            let is_library = matches!(page, Page::Import);
            let (label, picker) = if is_library {
                ("DJ library file", LIBRARY_PICKER)
            } else {
                ("Tags and ratings JSON file", TAGS_PICKER)
            };
            screen
                .fields
                .push(Field::path("path", label, "", "Choose a file…", picker));
            screen
                .actions
                .push(Action::run("Review import", true, move |screen| {
                    let path = required_path(screen)?;
                    Ok(work(move |backend| {
                        if is_library {
                            preview_import(backend, path)
                        } else {
                            preview_tags(backend, path)
                        }
                    }))
                }));
        }
        Page::Export => return export_setup(backend, &context),
        Page::Rekordbox => {
            let catalog = request(backend, "workspaceState")?;
            screen.fields.extend([
                Field::select(
                    "scope",
                    "Tracks to sync",
                    scope_options(&context, active, &catalog),
                ),
                Field::path(
                    "path",
                    "Rekordbox database",
                    "",
                    "Use the default Rekordbox database",
                    Picker::File("Rekordbox database", &["db"]),
                ),
            ]);
            screen
                .actions
                .push(Action::run("Review sync", true, |screen| {
                    let mut payload = json!({"ids": screen.scope()?});
                    let path = screen.text("path").trim();
                    if !path.is_empty() {
                        payload["path"] = json!(path);
                    }
                    Ok(work(move |backend| preview_rekordbox(backend, payload)))
                }));
        }
        Page::Backup => {
            screen.actions.push(Action::run("Save backup…", true, |_| {
                let picker = Picker::Save("OpenLib backup", &["sqlite"]);
                let Some(path) = picker.choose("Save OpenLib backup", "OpenLib Backup.sqlite")
                else {
                    return Ok(CommandResult::Cancelled);
                };
                Ok(work(move |backend| {
                    backend.run("backup", json!({"path": path}))?;
                    Ok(saved(
                        "Backup saved",
                        "Your catalog backup is ready.",
                        &path,
                    ))
                }))
            }));
        }
        Page::Diagnostics => {
            screen.actions.push(Action::run("Save diagnostics…", true, |_| {
                let picker = Picker::Save("Text file", &["txt"]);
                let Some(path) = picker.choose("Save diagnostics", "OpenLib Diagnostics.txt")
                else {
                    return Ok(CommandResult::Cancelled);
                };
                Ok(work(move |backend| {
                    backend.export_diagnostics(Path::new(&path))?;
                    Ok(saved(
                        "Diagnostics saved",
                        "You can read the file before you send it to anyone.",
                        &path,
                    ))
                }))
            }));
        }
        Page::Restore => {
            screen.fields.extend([
                Field::path(
                    "path",
                    "OpenLib backup",
                    "",
                    "Choose a backup file…",
                    BACKUP_PICKER,
                ),
                Field::toggle(
                    "confirmed",
                    "Replace the current catalog with this backup",
                    false,
                ),
            ]);
            screen.actions.push(
                Action::run("Restore catalog", true, |screen| {
                    ensure!(
                        screen.checked("confirmed"),
                        "Confirm that this backup should replace your catalog."
                    );
                    let path = required_path(screen)?;
                    Ok(change(move |backend| {
                        let result = backend.run("restore", json!({"path": path}))?;
                        let mut screen = saved(
                            "Catalog restored",
                            "Your previous catalog was saved here.",
                            text(&result["previousBackup"]),
                        );
                        screen.status = format!(
                            "{} tracks and {} playlists restored.",
                            result["tracks"], result["playlists"]
                        );
                        Ok(screen)
                    }))
                })
                .confirmed("confirmed"),
            );
        }
        _ => unreachable!(),
    }
    Ok(screen)
}

fn required_path(screen: &Screen) -> Result<String> {
    let path = screen.text("path").trim();
    ensure!(!path.is_empty(), "Choose a file first.");
    Ok(path.to_owned())
}

fn saved(title: &str, description: impl Into<String>, path: &str) -> Screen {
    let mut screen = Screen::titled(title, description);
    let path = path.to_owned();
    if !path.is_empty() {
        let reveal_path = path.clone();
        screen
            .rows
            .push(Row::info(filename(&path), &path).action(Action::run(
                &system::words("Reveal in Finder"),
                false,
                move |_| reveal(&reveal_path),
            )));
    }
    screen
}

fn import_summary(result: &Value, preview: bool) -> String {
    if preview {
        format!(
            "{} tracks and {} playlists to add · {} tracks and {} playlists to update",
            result["imported"], result["playlists"], result["updated"], result["playlistsUpdated"]
        )
    } else {
        format!(
            "{} tracks and {} playlists added · {} tracks and {} playlists updated",
            result["imported"], result["playlists"], result["updated"], result["playlistsUpdated"]
        )
    }
}

fn preview_import(backend: &Backend, path: String) -> Result<Screen> {
    let result = backend.run("previewLibraryImport", json!({"path": path}))?;
    let format_label = FORMATS
        .iter()
        .find(|(format, _, _)| result["format"] == *format)
        .map_or("DJ Library", |(_, label, _)| *label);
    let mut screen = Screen::titled(
        format!("Import from {format_label}"),
        import_summary(&result, true),
    );
    screen.rows.push(Row::info(filename(&path), &path));
    let conflicts = result["conflictCount"].as_u64().unwrap_or_default();
    if conflicts > 0 {
        screen.fields.push(Field::toggle(
            "overwrite",
            "Replace conflicting fields with imported values",
            false,
        ));
        for conflict in array(&result["conflicts"]) {
            let fields = array(&conflict["fields"])
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            screen.rows.push(Row::info(
                filename(text(&conflict["path"])),
                format!("Conflicting fields · {fields}"),
            ));
        }
        screen.status = format!(
            "{conflicts} tracks have conflicting values. OpenLib keeps existing values by default."
        );
        let remaining = conflicts.saturating_sub(array(&result["conflicts"]).len() as u64);
        if remaining > 0 {
            screen.rows.push(Row::info(
                "More conflicts",
                format!("{remaining} additional tracks have conflicting fields."),
            ));
        }
    }
    screen.add_warnings(&result["warnings"], "Import note");
    let format = result["format"].clone();
    screen
        .actions
        .push(Action::run("Import library", true, move |screen| {
            let overwrite = conflicts > 0 && screen.checked("overwrite");
            let payload = json!({"path": path, "format": format, "overwriteConflicts": overwrite});
            Ok(change(move |backend| {
                let result = backend.run("importLibrary", payload)?;
                let mut screen = Screen::titled("Library imported", import_summary(&result, false));
                screen.add_warnings(&result["warnings"], "Import note");
                Ok(screen)
            }))
        }));
    Ok(screen)
}

fn tags_summary(result: &Value, preview: bool) -> Screen {
    let (title, state) = if preview {
        ("Review tags and ratings", "to update")
    } else {
        ("Tags and ratings imported", "updated")
    };
    let mut screen = Screen::titled(
        title,
        format!(
            "{} matched · {} {state} · {} already current · {} ratings {state}",
            result["matched"],
            result["updated"],
            result["unchanged"],
            result["ratingUpdated"]
        ),
    );
    screen.add_warnings(&result["unmatched"], "No matching track");
    screen.add_warnings(&result["ambiguous"], "Multiple matches for filename");
    screen
}

fn preview_tags(backend: &Backend, path: String) -> Result<Screen> {
    let result = backend.run("previewTagsJson", json!({"path": path}))?;
    let mut screen = tags_summary(&result, true);
    let preview_token = result["previewToken"].as_str().map(str::to_owned);
    if result["updated"].as_u64().unwrap_or_default() > 0 {
        screen
            .actions
            .push(Action::run("Import tags and ratings", true, move |_| {
                let mut payload = json!({"path": path});
                if let Some(token) = &preview_token {
                    payload["previewToken"] = json!(token);
                }
                Ok(change(move |backend| {
                    Ok(tags_summary(
                        &backend.run("importTagsJson", payload)?,
                        false,
                    ))
                }))
            }));
    }
    Ok(screen)
}

fn export_setup(backend: &Backend, context: &Context) -> Result<Screen> {
    let catalog = request(backend, "workspaceState")?;
    let stored = request(backend, "getExportPreferences")?;
    let mut screen = Screen::new(Page::Export);
    screen.columns = Some(Columns::new(&stored));
    let mut formats = Choices::new(FORMATS.iter().map(|&(id, name, _)| (name, id)));
    formats.index = FORMATS
        .iter()
        .position(|(format, _, _)| stored["format"] == *format)
        .unwrap_or_default();
    let mut chosen_ids = scope_options(context, active, &catalog).items;
    chosen_ids.pop();
    let playlists: Vec<_> = array(&catalog["playlists"])
        .iter()
        .filter(|playlist| playlist["isFolder"] != true)
        .collect();
    let mut scopes = vec![("Entire active library".to_owned(), json!({}))];
    scopes.extend(
        chosen_ids
            .into_iter()
            .map(|(label, ids)| (label, json!({"trackIds": ids}))),
    );
    if !playlists.is_empty() {
        scopes.push((
            "Checked playlists".to_owned(),
            json!({"kind": "playlists", "playlistIds": []}),
        ));
        screen.rows_when = Some(ChoiceFilter {
            key: "target",
            values: &["playlists"],
            invert: false,
        });
    }
    let mut options = Choices::new(scopes);
    if context.playlist.is_some() && !playlists.is_empty() {
        options.index = options.items.len() - 1;
    } else if options
        .items
        .get(1)
        .is_some_and(|(label, _)| label.starts_with("Selected tracks"))
    {
        options.index = 1;
    }
    screen.fields.extend([
        Field::select("format", "File format", formats),
        Field::select("target", "Export scope", options),
    ]);
    let playlist_names: std::collections::HashMap<_, _> = playlists
        .iter()
        .map(|playlist| (id(playlist).to_owned(), text(&playlist["name"]).to_owned()))
        .collect();
    for playlist in playlists {
        let id = id(playlist);
        screen.rows.push(
            Row::info(
                playlist_path(playlist, array(&catalog["playlists"])),
                format!("{} tracks", array(&playlist["trackIds"]).len()),
            )
            .selected(context.playlist.as_deref() == Some(id), json!(id)),
        );
    }
    screen
        .actions
        .push(Action::run("Review export", true, move |screen| {
            let scope = screen.field("target").options.clone_label();
            let mut payload = screen.option("target").clone();
            let mut filename = if scope.starts_with("Selected tracks") {
                "Selected tracks".to_owned()
            } else if scope.starts_with("Current results") {
                "Current results".to_owned()
            } else {
                "OpenLib".to_owned()
            };
            let mut scope = scope;
            if payload.get("playlistIds").is_some() {
                let ids = screen.checked_values();
                ensure!(!ids.is_empty(), "Check at least one playlist to export.");
                payload = json!({"playlistIds": ids});
                if let [selected] = ids.as_slice()
                    && let Some(name) = playlist_names.get(text(selected))
                {
                    scope = name.clone();
                    filename = name.clone();
                } else {
                    filename = format!("{} selected playlists", ids.len());
                }
            }
            payload["format"] = screen.option("format").clone();
            if let Some(columns) = screen.columns() {
                columns.write(&mut payload)?;
            }
            Ok(work(move |backend| {
                preview_export(backend, payload, &scope, &filename)
            }))
        }));
    Ok(screen)
}

/// The CSV columns of the Export page, and how it writes keys.
pub(super) struct Columns {
    /// Id, name, and whether the default has it.
    all: Vec<(String, String, bool)>,
    chosen: Vec<bool>,
    camelot: bool,
}

impl Columns {
    fn new(stored: &Value) -> Self {
        let all: Vec<_> = array(&stored["available"])
            .iter()
            .map(|column| {
                (
                    id(column).to_owned(),
                    text(&column["label"]).to_owned(),
                    column["default"] == true,
                )
            })
            .collect();
        let chosen = all
            .iter()
            .map(|(id, _, _)| array(&stored["columns"]).iter().any(|value| value == id))
            .collect();
        Self {
            all,
            chosen,
            camelot: stored["keyNotation"] == "camelot",
        }
    }

    pub(super) fn any(&self) -> bool {
        self.chosen.contains(&true)
    }

    fn write(&self, payload: &mut Value) -> Result<()> {
        let chosen: Vec<_> = self
            .all
            .iter()
            .zip(&self.chosen)
            .filter_map(|((id, _, _), &chosen)| chosen.then_some(id))
            .collect();
        ensure!(!chosen.is_empty(), "Choose at least one column.");
        payload["columns"] = json!(chosen);
        payload["keyNotation"] = json!(if self.camelot { "camelot" } else { "musical" });
        Ok(())
    }
}

impl Screen {
    /// The columns, while the format has them.
    pub(super) fn columns(&self) -> Option<&Columns> {
        self.columns
            .as_ref()
            .filter(|_| self.option("format") == "csv")
    }
}

impl Session {
    pub(super) fn render_columns(&self, ui: &MainWindow) {
        let global = ui.global::<Workflows>();
        let columns = self.screen.columns();
        let cells = columns.map_or_else(Vec::new, |columns| {
            columns
                .all
                .iter()
                .zip(&columns.chosen)
                .map(|((_, label, _), &checked)| WorkflowColumn {
                    label: label.as_str().into(),
                    checked,
                })
                .collect()
        });
        global.set_columns(refill(global.get_columns(), cells));
        global.set_chosen_columns(columns.map_or(0, |columns| {
            columns.chosen.iter().filter(|&&chosen| chosen).count() as i32
        }));
        global.set_key_chosen(columns.is_some_and(|columns| {
            columns
                .all
                .iter()
                .zip(&columns.chosen)
                .any(|((id, _, _), &chosen)| chosen && id == "key")
        }));
        global.set_key_notation(columns.map_or(0, |columns| i32::from(columns.camelot)));
    }
}

/// What the column grid of the Export page asks for.
pub(super) fn install_columns(ui: &MainWindow, session: &Rc<RefCell<Session>>) {
    let global = ui.global::<Workflows>();
    let change = {
        let session = session.clone();
        let ui = ui.as_weak();
        Rc::new(move |change: &dyn Fn(&mut Columns)| {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            let mut state = session.borrow_mut();
            if let Some(columns) = state.screen.columns.as_mut() {
                change(columns);
                state.render_columns(&ui);
                state.render_actions(&ui);
            }
        })
    };
    global.on_toggle_column({
        let change = change.clone();
        move |index| {
            change(&|columns| {
                if let Some(chosen) = columns.chosen.get_mut(index as usize) {
                    *chosen = !*chosen;
                }
            })
        }
    });
    global.on_pick_columns({
        let change = change.clone();
        move |which| {
            change(&|columns| {
                for (chosen, (_, _, default)) in columns.chosen.iter_mut().zip(&columns.all) {
                    *chosen = match which.as_str() {
                        "all" => true,
                        "none" => false,
                        _ => *default,
                    };
                }
            })
        }
    });
    global.on_choose_key_notation(move |index| change(&|columns| columns.camelot = index == 1));
}

fn playlist_path(playlist: &Value, playlists: &[Value]) -> String {
    let mut chain = vec![text(&playlist["name"])];
    let mut next = text(&playlist["parentId"]);
    // The catalog validates its tree. The cap also keeps a malformed legacy catalog navigable.
    for _ in 0..32 {
        if next.is_empty() {
            break;
        }
        let Some(parent) = playlists.iter().find(|playlist| id(playlist) == next) else {
            break;
        };
        chain.push(text(&parent["name"]));
        next = text(&parent["parentId"]);
    }
    chain.reverse();
    chain.join(" / ")
}

fn preview_export(
    backend: &Backend,
    mut payload: Value,
    scope: &str,
    filename: &str,
) -> Result<Screen> {
    let result = backend.run("previewLibraryExport", payload.clone())?;
    let (_, label, extensions) = FORMATS
        .iter()
        .copied()
        .find(|&(format, _, _)| payload["format"] == format)
        .context("Choose a file format.")?;
    let mut screen = Screen::titled(
        format!("Export {label}"),
        format!("{scope} · {} tracks ready to export.", result["tracks"]),
    );
    screen.add_warnings(&result["warnings"], "Export note");
    payload["review"] = result;
    let base = filename.replace(['/', '\\', ':'], " ");
    let base: String = base.chars().filter(|ch| !ch.is_control()).collect();
    let base = base.trim();
    let name = format!(
        "{}.{}",
        if base.is_empty() { "OpenLib" } else { base },
        extensions[0]
    );
    screen
        .actions
        .push(Action::run("Save export…", true, move |_| {
            let picker = Picker::Save(label, extensions);
            let Some(path) = picker.choose("Save DJ file", &name) else {
                return Ok(CommandResult::Cancelled);
            };
            let mut payload = payload.clone();
            payload["path"] = json!(path);
            Ok(work(move |backend| {
                let mut chosen = json!({"format": payload["format"]});
                for key in ["columns", "keyNotation"] {
                    chosen[key] = payload[key].clone();
                }
                let result = backend.run("exportLibrary", payload)?;
                // The file is written; that the choice could not be kept is no reason to fail.
                let _ = backend.run("setExportPreferences", chosen);
                Ok(saved(
                    "Export saved",
                    format!("{} tracks exported.", result["tracks"]),
                    &path,
                ))
            }))
        }));
    Ok(screen)
}

fn preview_rekordbox(backend: &Backend, mut payload: Value) -> Result<Screen> {
    let result = backend.run("previewRekordboxSync", payload.clone())?;
    let changes = array(&result["changes"]);
    let mut screen = Screen::titled(
        "Review Rekordbox sync",
        format!(
            "{} tracks to update · {} already current. Quit Rekordbox before applying.",
            changes.len(),
            result["unchanged"]
        ),
    );
    screen
        .rows
        .push(Row::info("Rekordbox database", text(&result["path"])));
    let status_count = |field: &str| {
        changes
            .iter()
            .filter(|entry| entry["before"][field] != entry["after"][field])
            .count()
    };
    if !changes.is_empty() {
        screen.status = format!(
            "{} star rating updates · {} comment or tag updates. OpenLib backs up the database before applying changes.",
            status_count("rating"),
            status_count("comment"),
        );
    }
    let display_rating = |value: &Value| {
        value
            .as_i64()
            .filter(|value| *value > 0)
            .map(|rating| format!("{rating} / 5"))
            .unwrap_or_else(|| "Unrated".into())
    };
    let display_comment = |value: &Value| {
        let cleaned = text(value).replace(['\u{2063}', '\u{2064}'], "");
        if cleaned.is_empty() {
            "Empty".to_owned()
        } else {
            cleaned
        }
    };
    let mut all_ids = Vec::new();
    for entry in changes {
        let before = &entry["before"];
        let after = &entry["after"];
        let mut details = vec![text(&entry["path"]).to_owned()];
        if before["rating"] != after["rating"] {
            details.push(format!(
                "Rating {} → {}",
                display_rating(&before["rating"]),
                display_rating(&after["rating"])
            ));
        }
        if before["comment"] != after["comment"] {
            details.push(format!(
                "Previous comment: {}\nSynced comment: {}",
                display_comment(&before["comment"]),
                display_comment(&after["comment"])
            ));
        }
        let id = entry["id"].clone();
        all_ids.push(id.clone());
        screen
            .rows
            .push(Row::info(track_name(entry), details.join("\n")).selected(true, id));
    }
    screen.add_warnings(&result["unmatched"], "No matching Rekordbox track");
    screen.add_warnings(&result["ambiguous"], "Multiple Rekordbox matches");
    if !changes.is_empty() {
        payload["confirmed"] = json!(true);
        payload["path"] = result["path"].clone();
        payload["previewToken"] = result["previewToken"].clone();
        screen.actions.push(
            Action::run("Back up and apply changes", true, move |screen| {
                let mut payload = payload.clone();
                let selected = screen.checked_values();
                payload["excludeChangeIds"] = json!(
                    all_ids
                        .iter()
                        .filter(|id| !selected.contains(id))
                        .collect::<Vec<_>>()
                );
                Ok(change(move |backend| {
                    let result = backend.run("applyRekordboxSync", payload)?;
                    Ok(saved(
                        "Rekordbox updated",
                        format!(
                            "{} tracks updated. Reopen Rekordbox to see the changes.",
                            result["updated"]
                        ),
                        text(&result["backup"]),
                    ))
                }))
            })
            .selection(),
        );
    }
    Ok(screen)
}
