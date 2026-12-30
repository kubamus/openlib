use openlib::library::{ENERGY_WORDS, RATING_WORDS};

use super::*;

/// For each step of a scale: its fields, and what it is called on the page.
type Steps = [(&'static str, &'static str, &'static str); 5];
const STARS: Steps = [
    ("star-1", "star-1-sentence", "1 star"),
    ("star-2", "star-2-sentence", "2 stars"),
    ("star-3", "star-3-sentence", "3 stars"),
    ("star-4", "star-4-sentence", "4 stars"),
    ("star-5", "star-5-sentence", "5 stars"),
];
const LEVELS: Steps = [
    ("energy-1", "energy-1-sentence", "Energy 1–2"),
    ("energy-2", "energy-2-sentence", "Energy 3–4"),
    ("energy-3", "energy-3-sentence", "Energy 5–6"),
    ("energy-4", "energy-4-sentence", "Energy 7–8"),
    ("energy-5", "energy-5-sentence", "Energy 9–10"),
];

pub(super) fn open(page: Page, backend: &Backend) -> Result<Screen> {
    match page {
        Page::Watch => Ok(watch_screen(&request(backend, "watchStatus")?)),
        Page::Incoming => incoming(backend),
        Page::Key => key_screen(backend),
        Page::ScaleWords => scale_words(backend),
        Page::Api => Ok(api_screen(&request(backend, "localApiStatus")?)),
        _ => unreachable!(),
    }
}

fn watch_screen(state: &Value) -> Screen {
    let mut screen = Screen::new(Page::Watch);
    let path = text(&state["path"]);
    let enabled = state["enabled"] == true;
    screen.fields.push(Field::path(
        "path",
        "Folder to watch",
        path,
        "Choose a music folder…",
        Picker::Folder,
    ));
    screen.live_watch = true;
    screen
        .actions
        .push(Action::run("Open Incoming", false, |_| {
            Ok(CommandResult::Navigate("incoming".into()))
        }));
    if !path.is_empty() {
        screen.actions.push(Action::run(
            if enabled { "Pause" } else { "Resume" },
            false,
            move |_| {
                Ok(change(move |backend| {
                    Ok(watch_screen(
                        &backend.run("watchConfigure", json!({"enabled": !enabled}))?,
                    ))
                }))
            },
        ));
        screen.actions.push(Action::run("Scan now", false, |_| {
            Ok(change(|backend| {
                let result = request(backend, "watchScan")?;
                ensure!(
                    text(&result["error"]).is_empty(),
                    "{}",
                    text(&result["error"])
                );
                let mut screen = watch_screen(&request(backend, "watchStatus")?);
                let imported = result["lastImported"].as_u64().unwrap_or_default();
                let pending = result["pending"].as_u64().unwrap_or_default();
                screen.status = if imported > 0 {
                    format!(
                        "Imported {imported} {} into Incoming.",
                        if imported == 1 { "track" } else { "tracks" }
                    )
                } else if pending > 0 {
                    "New files will be imported once they finish copying.".into()
                } else if result["scanning"] == true {
                    "A scan is running.".into()
                } else {
                    "No new audio files found.".into()
                };
                Ok(screen)
            }))
        }));
    }
    screen
        .actions
        .push(Action::run("Save folder", true, |screen| {
            let path = screen.text("path").trim().to_owned();
            Ok(change(move |backend| {
                Ok(watch_screen(
                    &backend.run("watchConfigure", json!({"path": path}))?,
                ))
            }))
        }));
    screen
}

pub(super) fn watch_status(state: &Value) -> (String, bool) {
    if let Some(error) = state["error"].as_str().filter(|error| !error.is_empty()) {
        return (error.to_owned(), true);
    }
    if state["path"] == "" {
        return ("Choose a folder to start monitoring.".into(), false);
    }
    if state["enabled"] != true {
        return ("Folder monitoring is paused.".into(), false);
    }
    let pending = state["pending"].as_u64().unwrap_or_default();
    let imported = state["lastImported"].as_u64().unwrap_or_default();
    let mut status = if state["scanning"] == true {
        "Scanning for new audio…".into()
    } else if pending > 0 {
        format!("Watching · {pending} files waiting to settle")
    } else if imported > 0 {
        format!("Watching · {imported} imported in the last scan")
    } else {
        "Watching for new audio".into()
    };
    if let Ok(scan) = chrono::DateTime::parse_from_rfc3339(text(&state["lastScan"])) {
        let local = scan.with_timezone(&chrono::Local);
        status.push_str(&format!(" · Last scan {}", local.format("%H:%M:%S")));
    }
    (status, false)
}

fn incoming(backend: &Backend) -> Result<Screen> {
    let mut screen = Screen::new(Page::Incoming);
    let arrivals = request(backend, "incomingTracks")?;
    for track in array(&arrivals) {
        let mut row =
            Row::info(track_name(track), text(&track["path"])).selected(true, track["id"].clone());
        if track["missing"] != true {
            row = row.action(Action::audition(id(track)));
        }
        let path = text(&track["path"]).to_owned();
        if !path.is_empty() {
            row = row.extra(Action::run("Reveal file", false, move |_| reveal(&path)));
        }
        screen.rows.push(row);
    }
    screen.status = if screen.rows.is_empty() {
        "No incoming tracks to review.".into()
    } else {
        format!("{} tracks waiting for review", screen.rows.len())
    };
    screen
        .actions
        .push(Action::run("Refresh", false, |_| Ok(reload(incoming))));
    if !screen.rows.is_empty() {
        screen.actions.push(
            Action::run("Mark reviewed", true, |screen| {
                let ids = screen.checked_values();
                Ok(change(move |backend| {
                    let count =
                        backend.run("reviewIncoming", json!({"ids": ids}))?["reviewed"].clone();
                    let mut screen = incoming(backend)?;
                    screen.status = format!(
                        "{count} marked reviewed · {} still in Incoming",
                        screen.rows.len()
                    );
                    Ok(screen)
                }))
            })
            .selection(),
        );
    }
    Ok(screen)
}

fn scale_words(backend: &Backend) -> Result<Screen> {
    Ok(words_screen(&backend.run("getScaleWords", json!({}))?))
}

fn words_screen(words: &Value) -> Screen {
    let mut screen = Screen::new(Page::ScaleWords);
    screen.keeps_fields = true;
    for (id, steps, standard) in [("rating", STARS, RATING_WORDS), ("energy", LEVELS, ENERGY_WORDS)] {
        for (index, (name, sentence, label)) in steps.into_iter().enumerate() {
            let own = &words[id][index];
            // What an empty field goes back to shows in it.
            let (standard_name, standard_sentence) = standard[index];
            screen.fields.push(Field::text(name, &format!("{label}, name"), text(&own["name"]), standard_name));
            screen.fields.push(Field::text(sentence, &format!("{label}, meaning"), text(&own["sentence"]), standard_sentence));
        }
    }
    screen.actions.push(Action::run("Use the standard words", false, |_| Ok(save_words(json!({}), "The standard words are back."))));
    screen.actions.push(Action::run("Save", true, |screen| {
        let scale = |steps: Steps| -> Vec<Value> {
            steps
                .iter()
                .map(|(name, sentence, _)| json!({"name": screen.text(name), "sentence": screen.text(sentence)}))
                .collect()
        };
        Ok(save_words(json!({"rating": scale(STARS), "energy": scale(LEVELS)}), "Saved."))
    }));
    screen
}

fn save_words(words: Value, status: &'static str) -> CommandResult {
    change(move |backend| {
        let mut screen = words_screen(&backend.run("setScaleWords", words)?);
        screen.status = status.into();
        Ok(screen)
    })
}

fn key_screen(backend: &Backend) -> Result<Screen> {
    let result = request(backend, "keyAnalysisSettings")?;
    let available = result["performanceAvailable"] == true;
    let performance = result["mode"] == "performance";
    let mut screen = Screen::new(Page::Key);
    let mut choices = vec![("Fast · Drone-v2", "fast")];
    if available || performance {
        choices.push(("Performance · KeyMyna", "performance"));
    }
    let mut choices = Choices::new(choices);
    choices.index = usize::from(performance);
    screen
        .fields
        .push(Field::select("mode", "Analysis model", choices));
    if !available {
        let setup = text(&result["setupPath"]);
        let mut row = Row::info(
            "Set up KeyMyna",
            system::words("Performance mode uses a local runtime and model. Run the setup command in Terminal, then check availability."),
        );
        if !setup.is_empty() {
            let command = if cfg!(windows) {
                let setup = setup.replace('\'', "''");
                format!("powershell -NoProfile -ExecutionPolicy Bypass -File '{setup}'")
            } else {
                format!("sh '{}'", setup.replace('\'', "'\\''"))
            };
            row = row.action(Action::run("Copy setup command", false, move |_| {
                copy(&command, "Setup command")
            }));
        }
        screen.rows.push(row);
        screen
            .actions
            .push(Action::run("Check availability", false, |_| {
                Ok(reload(key_screen))
            }));
    }
    let missing_keys = request(backend, "workspaceState")
        .ok()
        .map(|catalog| {
            array(&catalog["tracks"])
                .iter()
                .filter(|t| t["archived"] != true && t["missing"] != true && text(&t["key"]).is_empty())
                .count()
        })
        .unwrap_or(0);
    if missing_keys > 0 {
        screen.actions.push(Action::run(
            &format!("Analyze {missing_keys} missing keys"),
            false,
            |screen| {
                let mode = screen.option("mode").clone();
                Ok(cancellable_change(move |backend, stop| {
                    analyze_keys(backend, mode, stop)
                }))
            },
        ));
    }
    screen
        .actions
        .push(Action::run("Save model", true, |screen| {
            let mode = screen.option("mode").clone();
            Ok(change(move |backend| {
                backend.run("setKeyAnalysisMode", json!({"mode": mode}))?;
                let mut screen = key_screen(backend)?;
                screen.status = "Analysis model saved.".into();
                Ok(screen)
            }))
        }));
    Ok(screen)
}

fn analyze_keys(backend: &Backend, mode: Value, stop: &AtomicBool) -> Result<Screen> {
    let catalog = request(backend, "workspaceState")?;
    backend.run("setKeyAnalysisMode", json!({"mode": mode}))?;
    let mut count = 0;
    let mut skipped = Vec::new();
    for track in array(&catalog["tracks"]).iter().filter(|track| {
        active(track) && track["missing"] != true && text(&track["key"]).trim().is_empty()
    }) {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match backend.run(
            "analyzeTrack",
            json!({"id": id(track), "missingKeyOnly": true, "recordUndo": true}),
        ) {
            Ok(result) if !text(&result["key"]).is_empty() => count += 1,
            Ok(_) => skipped.push(Row::info(track_name(track), "No key detected")),
            Err(error) => skipped.push(Row::info(track_name(track), format!("{error:#}"))),
        }
    }
    let mut screen = key_screen(backend)?;
    screen.status = format!("{count} keys filled · {} unresolved", skipped.len());
    if stop.load(Ordering::Relaxed) {
        screen.status.push_str(" · Analysis stopped");
    }
    screen.rows.extend(skipped);
    Ok(screen)
}

fn api_screen(state: &Value) -> Screen {
    let mut screen = Screen::new(Page::Api);
    let enabled = state["enabled"] == true;
    let running = state["running"] == true;
    let port = state["port"]
        .as_u64()
        .filter(|&port| port != 0)
        .unwrap_or(49312);
    screen.fields.extend([
        Field::toggle("enabled", "Enable local API", enabled),
        Field::text("port", "Port", &port.to_string(), "1024–65535"),
    ]);
    let error = text(&state["error"]);
    screen.failed = !error.is_empty();
    screen.status = if !error.is_empty() {
        error.into()
    } else if running {
        "Running on this computer".into()
    } else {
        "Local API is disabled".into()
    };
    if running {
        let url = text(&state["url"]).to_owned();
        let endpoint = url.clone();
        screen
            .rows
            .push(
                Row::info("Base URL", &url).action(Action::run("Copy URL", false, move |_| {
                    copy(&endpoint, "Base URL")
                })),
            );
        // In PowerShell `curl` alone is another program.
        let (curl, token) = if cfg!(windows) {
            ("curl.exe", "$env:OPENLIB_API_TOKEN")
        } else {
            ("curl", "$OPENLIB_API_TOKEN")
        };
        let example = format!(
            "{curl} --fail-with-body -H \"Authorization: Bearer {token}\" \"{}/library\"",
            url.trim_end_matches('/')
        );
        let command = example.clone();
        screen
            .rows
            .push(Row::info("Test request", &example).action(Action::run(
                "Copy request",
                false,
                move |_| copy(&command, "Test request"),
            )));
        screen.actions.push(Action::run("Copy token", false, |_| {
            Ok(CommandResult::CopyApiToken)
        }));
        screen.actions.push(Action::run("View access token", false, |_| Ok(work(|backend| {
            let result = request(backend, "localApiToken")?;
            let token = text(&result["token"]).to_owned();
            let mut screen = Screen::titled("Local API access token", "Use this token as a Bearer credential for local requests. Keep it private.");
            screen.rows.push(Row::info("Access token", &token));
            screen.actions.push(Action::run("Copy token", true, move |_| copy(&token, "Access token")));
            Ok(screen)
        }))));
    }
    screen.rows.push(
        Row::info(
            "Request reference",
            "Use the base URL with a Bearer token in the Authorization header.",
        )
        .action(Action::run("Show routes", false, |_| {
            Ok(work(|_| Ok(api_reference())))
        })),
    );
    screen
        .actions
        .push(Action::run("Apply settings", true, |screen| {
            let port = screen
                .text("port")
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|port| *port >= 1024)
                .context("Choose a port from 1024 to 65535.")?;
            let enabled = screen.checked("enabled");
            Ok(change(move |backend| {
                Ok(api_screen(&backend.run(
                    "localApiConfigure",
                    json!({"enabled": enabled, "port": port}),
                )?))
            }))
        }));
    screen
}

fn api_reference() -> Screen {
    let mut screen = Screen::titled(
        "Local API requests",
        "Send these requests to the base URL. Use your access token in the Authorization: Bearer header.",
    );
    for (route, description) in [
        (
            "GET /library",
            "Read the tracks and playlists in a single request.",
        ),
        ("GET /tracks", "Read tracks with offset and limit."),
        ("GET /playlists", "Read playlists with offset and limit."),
        ("PATCH /tracks/{id}", "Edit the metadata for one track."),
        ("POST /playlists", "Create a playlist."),
        ("PATCH /playlists/{id}", "Edit a regular playlist."),
    ] {
        screen.rows.push(Row::info(route, description));
    }
    screen
}
