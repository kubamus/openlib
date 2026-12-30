//! Settings for vibes: the model they need, how the words fit the library, and the vibes the
//! user made.

use super::*;

pub(super) fn open(backend: &Backend) -> Result<Screen> {
    Ok(screen(&json!({
        "installed": request(backend, "vibeModel")?["installed"],
        "scale": request(backend, "vibeScale")?,
        "own": request(backend, "customVibes")?["vibes"],
    })))
}

fn open_with(backend: &Backend, status: impl Into<String>) -> Result<Screen> {
    let mut screen = open(backend)?;
    screen.status = status.into();
    Ok(screen)
}

fn library(label: &str, command: &'static str) -> Action {
    Action::run(label, false, move |_| Ok(CommandResult::Library(command)))
}

fn screen(state: &Value) -> Screen {
    let mut screen = Screen::new(Page::Vibes);
    screen.rows.push(if state["installed"] == true {
        Row::info("Model", system::words("Downloaded. Everything happens on this Mac."))
            .extra(library("Remove download", "vibe-remove-download"))
    } else {
        Row::info(
            "Model",
            system::words("Not downloaded. 282 MB, once, from Hugging Face. After that everything stays on this Mac."),
        )
        .extra(library("Download", "vibe-download"))
    });
    let scale = &state["scale"];
    let analyzed = scale["analyzed"].as_u64().unwrap_or_default();
    screen.rows.push(
        Row::info(
            "Analyzed",
            match analyzed {
                0 => "No track yet.".into(),
                count => format!("{}.", tracks(count)),
            },
        )
        .extra(library("Analyze…", "analyze-vibe-all")),
    );
    screen.rows.push(fit_row(scale, analyzed));
    let own = array(&state["own"]);
    if own.is_empty() {
        screen.rows.push(
            Row::info(
                "Vibes of your own",
                "None yet. Choose a few tracks that share a sound, and OpenLib finds the others.",
            )
            .extra(library("New from examples…", "new-vibe")),
        );
    }
    screen.rows.extend(own.iter().map(own_row));
    screen
}

fn fit_row(scale: &Value, analyzed: u64) -> Row {
    let needed = scale["needed"].as_u64().unwrap_or_default();
    let fitted = scale["fitted"] == true;
    let detail = if fitted {
        let count = scale["fittedTo"].as_u64().unwrap_or_default();
        format!(
            "Fitted to {} of yours. “Dark” means dark for your library.",
            tracks(count)
        )
    } else if analyzed < needed {
        format!(
            "Needs {needed} analyzed tracks. Until then words such as “Dark” compare with music in general."
        )
    } else {
        "Words such as “Dark” compare with music in general. Fitted, they compare with your own tracks.".into()
    };
    let mut row = Row::info("Fit to your library", detail);
    if analyzed >= needed {
        row = row.extra(Action::run(
            if fitted { "Fit again…" } else { "Fit…" },
            false,
            |_| {
                Ok(work(|backend| {
                    Ok(fit_screen(
                        &backend.run("fitVibeScale", json!({"apply": false}))?,
                    ))
                }))
            },
        ));
    }
    if fitted {
        row = row.extra(Action::run("Reset", false, |_| {
            Ok(change(|backend| {
                backend.run("resetVibeScale", json!({}))?;
                open_with(backend, "Vibes compare with music in general again.")
            }))
        }));
    }
    row
}

/// What would change, one axis a row. Nothing is saved yet.
fn fit_screen(preview: &Value) -> Screen {
    let mut screen = Screen::titled(
        "Fit to your library",
        "How many tracks have each vibe, now and after. The words then compare your tracks with each other.",
    );
    if preview["possible"] != true {
        let problem = text(&preview["problem"]);
        screen.rows.push(Row::info("Not possible yet", problem));
        return screen;
    }
    let less_reliable = |axis: &&Value| matches!(text(&axis["id"]), "vocal" | "hypnotic");
    let mut axes: Vec<_> = array(&preview["axes"]).iter().collect();
    axes.sort_by_key(less_reliable);
    for axis in axes {
        let (low, high) = (word(&axis["low"]), word(&axis["high"]));
        let count = |when: &str, side: usize| axis[when][side].as_u64().unwrap_or_default();
        let side = |name: &str, side: usize| match (count("before", side), count("after", side)) {
            (before, after) if before == after => format!("{name} stays at {after}"),
            (before, after) => format!("{name} {before} → {after}"),
        };
        let detail = format!("{}, {}", side(&low, 0), side(&high.to_lowercase(), 1));
        let note = if less_reliable(&axis) {
            " · less reliable"
        } else {
            ""
        };
        screen.rows.push(Row::info(
            format!("{low} and {}{note}", high.to_lowercase()),
            detail,
        ));
    }
    screen.actions.push(Action::run("Fit", true, |_| {
        Ok(finish_review(true, |backend| {
            let result = backend.run("fitVibeScale", json!({"apply": true}))?;
            let count = result["analyzed"].as_u64().unwrap_or_default();
            open_with(backend, format!("Fitted to {}.", tracks(count)))
        }))
    }));
    screen
}

fn own_row(vibe: &Value) -> Row {
    let count = vibe["tracks"].as_u64().unwrap_or_default();
    let examples = array(&vibe["examples"]).len() as u64;
    let detail = if vibe["outdated"] == true {
        "Made with an older version of the model. Make it again from its examples.".into()
    } else {
        format!(
            "Yours. {} {} it, learned from {examples} examples",
            tracks(count),
            if count == 1 { "has" } else { "have" }
        )
    };
    let (rename, delete) = (vibe.clone(), id(vibe).to_owned());
    let name = text(&vibe["name"]).to_owned();
    Row::info(name.clone(), detail)
        .extra(Action::run("Rename…", false, move |_| {
            let vibe = rename.clone();
            Ok(work(move |_| Ok(rename_screen(&vibe))))
        }))
        .extra(Action::run("Delete…", false, move |_| {
            let (vibe, name) = (delete.clone(), name.clone());
            Ok(work(move |backend| {
                let uses = backend.run("deleteCustomVibe", json!({"id": vibe, "check": true}))?;
                Ok(delete_screen(vibe, &name, &uses["usedBy"]))
            }))
        }))
}

fn rename_screen(vibe: &Value) -> Screen {
    let mut screen = Screen::titled("Rename vibe", "Playlists and filters that use it follow.");
    screen.fields.push(Field::text(
        "name",
        "Name",
        text(&vibe["name"]),
        "Name of the vibe",
    ));
    let vibe = id(vibe).to_owned();
    screen
        .actions
        .push(Action::run("Rename", true, move |screen| {
            let name = screen.text("name").trim().to_owned();
            ensure!(!name.is_empty(), "Enter a name.");
            let vibe = vibe.clone();
            Ok(finish_review(true, move |backend| {
                backend.run("renameCustomVibe", json!({"id": vibe, "name": name}))?;
                open_with(backend, format!("Renamed to “{name}”."))
            }))
        }));
    screen
}

fn delete_screen(vibe: String, name: &str, uses: &Value) -> Screen {
    let mut screen = Screen::titled(
        format!("Delete “{name}”?"),
        system::words("The tracks stay as they are. You can undo this with ⌘Z."),
    );
    for one in array(uses) {
        let name = text(&one["name"]);
        screen.rows.push(match text(&one["kind"]) {
            "playlist" => Row::info(
                name,
                "Smart playlist. Its rule then asks for a vibe that is gone.",
            ),
            "preset" => Row::info(
                name,
                "Preset for matches. It then asks for a vibe that is gone.",
            ),
            _ => Row::info("Matches", "The options used last ask for it."),
        });
    }
    let name = name.to_owned();
    screen
        .actions
        .push(Action::run("Delete vibe", true, move |_| {
            let (vibe, name) = (vibe.clone(), name.clone());
            Ok(finish_review(true, move |backend| {
                backend.run("deleteCustomVibe", json!({"id": vibe}))?;
                open_with(backend, format!("“{name}” deleted."))
            }))
        }));
    screen
}

/// "dark" as the first word of a line.
fn word(id: &Value) -> String {
    let id = text(id);
    let first = id.chars().next().into_iter().flat_map(char::to_uppercase);
    first.chain(id.chars().skip(1)).collect()
}

fn tracks(count: u64) -> String {
    format!("{count} {}", if count == 1 { "track" } else { "tracks" })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buttons(row: &Row) -> Vec<&str> {
        row.extra_actions
            .iter()
            .map(|action| action.label.as_str())
            .collect()
    }

    #[test]
    fn a_new_library_is_offered_the_download_first() {
        let page =
            screen(&json!({"installed": false, "scale": {"analyzed": 0, "needed": 40}, "own": []}));
        assert!(page.rows[0].detail.starts_with("Not downloaded. 282 MB"));
        assert_eq!(buttons(&page.rows[0]), ["Download"]);
        assert_eq!(page.rows[1].detail, "No track yet.");
        assert!(page.rows[2].detail.starts_with("Needs 40 analyzed tracks."));
        assert!(buttons(&page.rows[2]).is_empty());
        assert_eq!(buttons(&page.rows[3]), ["New from examples…"]);
    }

    #[test]
    fn own_vibes_and_the_fit_can_be_changed() {
        let page = screen(&json!({"installed": true,
            "scale": {"analyzed": 50, "needed": 40, "fitted": true, "fittedTo": 48},
            "own": [{"id": "custom:1", "name": "Warehouse", "tracks": 1, "examples": [{}, {}, {}]}]}));
        assert_eq!(buttons(&page.rows[0]), ["Remove download"]);
        assert_eq!(buttons(&page.rows[2]), ["Fit again…", "Reset"]);
        assert_eq!(page.rows[3].title, "Warehouse");
        assert_eq!(
            page.rows[3].detail,
            "Yours. 1 track has it, learned from 3 examples"
        );
        assert_eq!(buttons(&page.rows[3]), ["Rename…", "Delete…"]);
    }

    #[test]
    fn the_preview_shows_every_axis_before_it_is_saved() {
        let page = fit_screen(&json!({"possible": true, "axes": [
            {"id": "vocal", "low": "instrumental", "high": "vocal", "before": [1, 1], "after": [1, 1]},
            {"id": "bright", "low": "dark", "high": "bright", "before": [31, 2], "after": [14, 2]}]}));
        assert_eq!(page.rows[0].title, "Dark and bright");
        assert_eq!(page.rows[0].detail, "Dark 31 → 14, bright stays at 2");
        assert_eq!(page.rows[1].title, "Instrumental and vocal · less reliable");
        assert_eq!(page.actions.len(), 1);
        let page = fit_screen(&json!({"possible": false, "problem": "Too few"}));
        assert!(page.actions.is_empty() && page.rows[0].detail == "Too few");
    }

    #[test]
    fn deleting_says_what_uses_the_vibe() {
        let uses = json!([{"kind": "playlist", "id": "p", "name": "Late"}, {"kind": "options"}]);
        let page = delete_screen("custom:1".into(), "Warehouse", &uses);
        assert_eq!(page.title, "Delete “Warehouse”?");
        assert_eq!(
            (page.rows[0].title.as_str(), page.rows[1].title.as_str()),
            ("Late", "Matches")
        );
    }
}
