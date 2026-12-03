use super::*;

pub(super) fn setup(backend: &Backend, context: Context) -> Result<Screen> {
    let source = request(backend, "workspaceState")?;
    let playlists = array(&source["playlists"]);
    let mut screen = Screen::new(Page::Gig);
    let mut choices = Choices::new(
        playlists
            .iter()
            .filter(|playlist| playlist["isFolder"] != true)
            .map(|playlist| {
                (
                    interchange::playlist_path(playlist, playlists),
                    json!(id(playlist)),
                )
            }),
    );
    if choices.items.is_empty() {
        screen.rows.push(Row::info(
            "No playlists yet",
            "Create a manual or smart playlist, then run this check.",
        ));
        return Ok(screen);
    }
    if let Some(index) = context
        .playlist
        .as_ref()
        .and_then(|current| choices.items.iter().position(|(_, value)| value == current))
    {
        choices.index = index;
    }
    screen.fields.extend([
        Field::select("playlist", "Playlist", choices),
        Field::select(
            "format",
            "Destination format",
            Choices::new(interchange::FORMATS.iter().map(|&(id, name, _)| (name, id))),
        ),
    ]);
    screen
        .actions
        .push(Action::run("Check playlist", true, |screen| {
            let ids = (
                text(screen.option("playlist")).to_owned(),
                text(screen.option("format")).to_owned(),
            );
            Ok(work(move |backend| report(backend, &ids.0, &ids.1)))
        }));
    Ok(screen)
}

fn inspect(track: &Value, label: &str) -> Action {
    let id = id(track).to_owned();
    Action::run(label, false, move |_| {
        Ok(CommandResult::ReadinessTrack(id.clone()))
    })
}

fn relink(track: &Value, playlist: &str, format: &str) -> Action {
    let id = id(track).to_owned();
    let path = text(&track["path"]).to_owned();
    let (playlist, format) = (playlist.to_owned(), format.to_owned());
    Action::run("Relink…", false, move |_| {
        let picker = Picker::File("Audio files", openlib::library::AUDIO_EXTENSIONS);
        let Some(path) = picker.choose("Choose the replacement audio file", &path) else {
            return Ok(CommandResult::Cancelled);
        };
        let request = json!({"id": id, "path": path});
        let (playlist, format) = (playlist.clone(), format.clone());
        Ok(change(move |backend| {
            backend.run("relinkTrack", request)?;
            report(backend, &playlist, &format)
        }))
    })
}

fn report(backend: &Backend, playlist: &str, format: &str) -> Result<Screen> {
    let result = backend.run(
        "gigReadiness",
        json!({"playlistId": playlist, "format": format}),
    )?;
    let format_label = interchange::FORMATS
        .iter()
        .find(|row| row.0 == format)
        .map_or(format, |row| row.1);
    let missing = result["missing"].as_u64().unwrap_or_default();
    let count = result["count"].as_u64().unwrap_or_default();
    let no_cues = result["noCues"].as_u64().unwrap_or_default();
    let versions = result["versions"].as_u64().unwrap_or_default();
    let title = text(&result["playlist"]);
    let mut screen = Screen::titled(
        format!("Gig readiness · {title}"),
        format!(
            "{count} tracks · {missing} missing · {no_cues} without cues · {versions} with alternate versions"
        ),
    );
    screen.status = match (count, missing, no_cues + versions) {
        (0, _, _) => "Not ready: this playlist is empty.".into(),
        (_, 1, _) => "Not ready: 1 audio file is missing.".into(),
        (_, missing, _) if missing > 1 => format!("Not ready: {missing} audio files are missing."),
        (_, _, 0) => "Ready: all audio files are available.".into(),
        _ => "Audio ready. Cues and alternate versions are optional checks.".into(),
    };
    for issue in array(&result["issues"]) {
        let track = &issue["track"];
        let name = track_name(track);
        match text(&issue["kind"]) {
            "missing" => screen.rows.push(
                Row::info(format!("Missing file · {name}"), text(&track["path"]))
                    .action(relink(track, playlist, format)),
            ),
            "cues" => screen.rows.push(
                Row::info(
                    format!("No cues · {name}"),
                    "Optional: open the track to prepare cues or a loop.",
                )
                .action(inspect(track, "Inspect track")),
            ),
            "versions" => {
                let related = array(&issue["related"]);
                let names = related
                    .iter()
                    .take(3)
                    .map(track_name)
                    .collect::<Vec<_>>()
                    .join(", ");
                let detail = if related.len() > 3 {
                    format!("{names} · +{} more", related.len() - 3)
                } else {
                    names
                };
                let mut row = Row::info(format!("Alternate versions · {name}"), detail)
                    .action(inspect(track, "Inspect track"));
                if let Some(other) = related.first() {
                    row = row.extra(inspect(other, "Inspect alternate"));
                }
                screen.rows.push(row);
            }
            _ => {}
        }
    }

    let export = &result["export"];
    screen.rows.push(Row::info(
        format!("Export coverage · {format_label}"),
        format!(
            "{} track references · audio files themselves are not copied.",
            export["tracks"]
        ),
    ));
    let tags = if format == "rekordbox" {
        "tags in Comments"
    } else {
        "tags"
    };
    let format_fields = [
        ("orderedPlaylist", "playlist order"),
        ("cues", "cue points and loops"),
        ("grid", "beatgrids"),
        ("rating", "ratings"),
        ("tags", tags),
    ];
    for (available, label) in [(true, "Format supports"), (false, "Format does not carry")] {
        let fields = format_fields
            .iter()
            .filter(|(key, _)| result["coverage"][*key].as_bool() == Some(available))
            .map(|&(_, name)| name)
            .collect::<Vec<_>>()
            .join(", ");
        if !fields.is_empty() {
            screen.rows.push(Row::info(label, fields));
        }
    }
    screen.add_warnings(&export["warnings"], "Format note");

    let delta = &result["delta"];
    if delta.is_object() {
        let added = array(&delta["added"]);
        let removed = array(&delta["removed"]);
        let edited = array(&delta["edited"]);
        let order = if delta["reordered"] == true {
            " · order changed"
        } else {
            ""
        };
        let name = if delta["renamed"] == true {
            " · playlist renamed"
        } else {
            ""
        };
        screen.rows.push(Row::info(
            "Since last export",
            format!(
                "{} UTC · {} added · {} removed · {} changed{order}{name}",
                text(&delta["savedAt"])
                    .trim_end_matches('Z')
                    .replace('T', " "),
                added.len(),
                removed.len(),
                edited.len()
            ),
        ));
        if delta["exportStillPresent"] == false {
            screen.rows.push(Row::info(
                "Previous export file is unavailable",
                text(&delta["path"]),
            ));
        }
        for (verb, entries) in [("Added", added), ("Removed", removed), ("Changed", edited)] {
            for track in entries {
                let mut row = Row::info(
                    format!("{verb} · {}", track_name(track)),
                    "Compared with the last saved export in this format.",
                );
                if verb != "Removed" {
                    row = row.action(inspect(track, "Inspect track"));
                }
                screen.rows.push(row);
            }
        }
    } else {
        screen.rows.push(Row::info(
            "No recorded export in this format",
            "Export this playlist explicitly to establish the baseline for future checks.",
        ));
    }

    let playlist_id = playlist.to_owned();
    let format = format.to_owned();
    let name = title.to_owned();
    screen.actions.push(Action::run("Check again", false, {
        let (playlist, format) = (playlist_id.clone(), format.clone());
        move |_| {
            let (playlist, format) = (playlist.clone(), format.clone());
            Ok(reload(move |backend| report(backend, &playlist, &format)))
        }
    }));
    if count > 0 {
        let button = if missing == 0 {
            "Review export"
        } else {
            "Review export anyway"
        };
        screen
            .actions
            .push(Action::run(button, missing == 0, move |_| {
                let payload = json!({"playlistIds": [playlist_id], "format": format});
                let name = name.clone();
                Ok(work(move |backend| {
                    interchange::preview_export(backend, payload, &name, &name)
                }))
            }));
    }
    Ok(screen)
}
