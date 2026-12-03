use super::*;

#[derive(Clone)]
enum ReturnTo {
    List(Option<String>),
    Previous,
}

pub(super) fn open(backend: &Backend, context: Context) -> Result<Screen> {
    let source = if context.selected.len() == 1 {
        context.selected.into_iter().next()
    } else {
        None
    };
    list(backend, source)
}

fn list(backend: &Backend, focus: Option<String>) -> Result<Screen> {
    let transitions = backend.run("listTransitions", json!({"trackId":focus}))?;
    let mut screen = Screen::new(Page::Transitions);
    if let Some(id) = focus.as_deref()
        && let Some(track) = lookup(backend, id)?
    {
        screen.description = format!(
            "To or from {}. Exit and entry points stay at their saved times.",
            track_name(&track)
        );
    }
    let from = focus.clone();
    let return_to = ReturnTo::List(focus.clone());
    screen
        .actions
        .push(Action::run("New transition…", true, move |_| {
            let from = from.clone();
            let return_to = return_to.clone();
            Ok(work(move |backend| {
                picker(backend, from, String::new(), return_to)
            }))
        }));
    if focus.is_some() {
        screen
            .actions
            .push(Action::run("Show all transitions", false, |_| {
                Ok(reload(|backend| list(backend, None)))
            }));
    }
    if array(&transitions).is_empty() {
        screen.status = if focus.is_some() {
            "No saved transitions for this track.".into()
        } else {
            "No saved transitions yet.".into()
        };
    }
    for pair in array(&transitions) {
        let from = text(&pair["fromId"]).to_owned();
        let to = text(&pair["toId"]).to_owned();
        let source = text(&pair["fromName"]);
        let target = text(&pair["toName"]);
        let unavailable = if pair["fromExists"] != true || pair["toExists"] != true {
            "Track removed from library"
        } else if pair["fromMissing"] == true || pair["toMissing"] == true {
            "Audio file missing"
        } else {
            ""
        };
        let details = [
            point_summary("Exit", &pair["exit"]),
            point_summary("Entry", &pair["entry"]),
            text(&pair["note"]).into(),
            unavailable.into(),
        ]
        .into_iter()
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        let return_to = ReturnTo::List(focus.clone());
        screen.rows.push(
            Row::info(format!("{source} → {target}"), details).action(Action::run(
                "Open transition",
                false,
                move |_| {
                    let (from, to, return_to) = (from.clone(), to.clone(), return_to.clone());
                    Ok(work(move |backend| {
                        editor(backend, from, to, return_to, false)
                    }))
                },
            )),
        );
    }
    Ok(screen)
}

fn point_summary(label: &str, point: &Value) -> String {
    let Some(time) = point["time"].as_f64() else {
        return String::new();
    };
    let time = clock(time);
    let name = text(&point["cueName"]);
    if name.is_empty() {
        format!("{label} {time}")
    } else {
        format!("{label} {name} ({time})")
    }
}

fn picker(
    backend: &Backend,
    source: Option<String>,
    query: String,
    return_to: ReturnTo,
) -> Result<Screen> {
    let source_track = source
        .as_deref()
        .map(|source| backend.run("getTrack", json!({"id":source})))
        .transpose()?;
    let mut screen = Screen::titled(
        if source.is_some() {
            "Choose the incoming track"
        } else {
            "Choose the outgoing track"
        },
        source_track.as_ref().map_or_else(
            || "Search by artist or title. You’ll choose a second track next.".into(),
            |track| format!("{} → …", track_name(track)),
        ),
    );
    screen.fields.push(Field::text(
        "query",
        "Search tracks",
        &query,
        "Artist or title",
    ));
    if query.is_empty() {
        screen.status = "Enter a search term to find a track.".into();
    } else {
        let found = backend.run("search", json!({"query":query}))?;
        let mut available: Vec<_> = array(&found)
            .iter()
            .filter(|track| source.as_deref() != Some(id(track)))
            .collect();
        available.sort_by_cached_key(|track| track_name(track).to_lowercase());
        screen.status = match available.len() {
            0 => "No matching tracks.".into(),
            1 => "1 track found".into(),
            count => format!("{count} tracks found"),
        };
        for track in available {
            let from = source.clone();
            let return_to = return_to.clone();
            let track_id = id(track).to_owned();
            let details = if track["missing"] == true {
                "Audio file missing"
            } else {
                text(&track["album"])
            };
            let mut row = Row::info(track_name(track), details).action(Action::run(
                "Choose track",
                true,
                move |_| {
                    let chosen = track_id.clone();
                    let from = from.clone();
                    let return_to = return_to.clone();
                    Ok(reload(move |backend| match from {
                        None => picker(backend, Some(chosen), String::new(), return_to),
                        Some(from) => editor(backend, from, chosen, return_to, false),
                    }))
                },
            ));
            if track["missing"] != true {
                row = row.extra(Action::audition(id(track)));
            }
            screen.rows.push(row);
        }
    }
    screen
        .actions
        .push(Action::run("Search", true, move |screen| {
            let source = source.clone();
            let query = screen.text("query").trim().to_owned();
            let return_to = return_to.clone();
            Ok(reload(move |backend| {
                picker(backend, source, query, return_to)
            }))
        }));
    Ok(screen)
}

pub(super) fn reference_action() -> Action {
    Action::run("Saved transitions for reference…", false, |screen| {
        let reference = text(screen.option("reference"));
        ensure!(!reference.is_empty(), "Choose a reference track first.");
        let reference = reference.to_owned();
        Ok(work(move |backend| list(backend, Some(reference))))
    })
    .requires_choice("reference")
}

pub(super) fn pair_action(from: String, to: String) -> Action {
    Action::run("Transition…", false, move |_| {
        let (from, to) = (from.clone(), to.clone());
        Ok(work(move |backend| {
            editor(backend, from, to, ReturnTo::Previous, false)
        }))
    })
}

fn editor(
    backend: &Backend,
    from: String,
    to: String,
    return_to: ReturnTo,
    just_saved: bool,
) -> Result<Screen> {
    let transitions = backend.run("listTransitions", json!({"fromId":from}))?;
    let existing = array(&transitions).iter().find(|pair| pair["toId"] == to);
    let from_track = lookup(backend, &from)?;
    let to_track = lookup(backend, &to)?;
    let name = |track: &Option<Value>, key: &str| {
        track.as_ref().map_or_else(
            || {
                existing
                    .map(|pair| text(&pair[key]))
                    .unwrap_or("Track removed")
                    .to_owned()
            },
            track_name,
        )
    };
    let mut screen = Screen::titled(
        if existing.is_some() {
            "Saved transition"
        } else {
            "New transition"
        },
        format!(
            "{} → {}",
            name(&from_track, "fromName"),
            name(&to_track, "toName")
        ),
    );
    let empty = Value::Null;
    let current = existing.unwrap_or(&empty);
    if let (Some(a), Some(b)) = (&from_track, &to_track) {
        screen.fields.extend(point_fields(
            a,
            &current["exit"],
            "Exit from outgoing track",
            "exit",
            "exit-time",
        ));
        screen.fields.extend(point_fields(
            b,
            &current["entry"],
            "Entry into incoming track",
            "entry",
            "entry-time",
        ));
        screen.fields.push(Field::multiline(
            "note",
            "Transition notes",
            text(&current["note"]),
        ));
        let (from, to, return_to) = (from.clone(), to.clone(), return_to.clone());
        screen
            .actions
            .push(Action::run("Save transition", true, move |screen| {
                let payload = json!({
                    "fromId":from, "toId":to,
                    "exit":read_point(screen.option("exit"), screen.text("exit-time"), "exit")?,
                    "entry":read_point(screen.option("entry"), screen.text("entry-time"), "entry")?,
                    "note":screen.text("note"),
                });
                let (from, to, return_to) = (from.clone(), to.clone(), return_to.clone());
                Ok(match return_to {
                    ReturnTo::List(focus) => finish_review(false, move |backend| {
                        backend.run("saveTransition", payload)?;
                        let mut screen = list(backend, focus)?;
                        screen.status = "Transition saved.".into();
                        Ok(screen)
                    }),
                    ReturnTo::Previous => reload(move |backend| {
                        backend.run("saveTransition", payload)?;
                        editor(backend, from, to, ReturnTo::Previous, true)
                    }),
                })
            }));
        screen.status = if just_saved {
            "Transition saved.".into()
        } else if a["missing"] == true || b["missing"] == true {
            "An audio file is missing. You can still save the pair.".into()
        } else {
            "Cue selections save their current timestamp, without changing either track.".into()
        };
    } else if existing.is_some() {
        screen.status = "A track was removed from the library. Your notes are still here.".into();
        screen.rows.push(Row::info(
            "Saved details",
            [
                point_summary("Exit", &current["exit"]),
                point_summary("Entry", &current["entry"]),
                text(&current["note"]).to_owned(),
            ]
            .into_iter()
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        ));
    } else {
        return Err(anyhow::anyhow!("A track was removed from the library."));
    }

    if existing.is_some() {
        screen
            .actions
            .push(Action::run("Remove transition…", false, move |_| {
                let (from, to, return_to) = (from.clone(), to.clone(), return_to.clone());
                Ok(reload(move |_| {
                    Ok(remove_confirmation(from, to, return_to))
                }))
            }));
    }
    Ok(screen)
}

fn lookup(backend: &Backend, track: &str) -> Result<Option<Value>> {
    match backend.run("getTrack", json!({"id":track})) {
        Ok(track) => Ok(Some(track)),
        Err(error) if error.to_string() == "Track no longer exists." => Ok(None),
        Err(error) => Err(error),
    }
}

fn remove_confirmation(from: String, to: String, return_to: ReturnTo) -> Screen {
    let mut screen = Screen::titled(
        "Remove this transition?",
        "The saved pair, timing and notes will be removed. Neither track nor its cue points will change.",
    );
    let (a, b, target) = (from.clone(), to.clone(), return_to.clone());
    screen
        .actions
        .push(Action::run("Keep transition", true, move |_| {
            let (from, to, target) = (a.clone(), b.clone(), target.clone());
            Ok(reload(move |backend| {
                editor(backend, from, to, target, false)
            }))
        }));
    screen.fields.push(Field::toggle(
        "confirm-remove",
        "Remove this saved pair",
        false,
    ));
    screen.actions.push(
        Action::run("Remove transition", false, move |_| {
            let payload = json!({"fromId":from,"toId":to});
            let return_to = return_to.clone();
            let scoped = matches!(return_to, ReturnTo::List(_));
            let task = move |backend: &Backend| {
                backend.run("deleteTransition", payload)?;
                let focus = match return_to {
                    ReturnTo::List(focus) => focus,
                    ReturnTo::Previous => None,
                };
                let mut screen = list(backend, focus)?;
                screen.status = "Transition removed.".into();
                Ok(screen)
            };
            Ok(if scoped {
                finish_review(false, task)
            } else {
                reload(task)
            })
        })
        .confirmed("confirm-remove"),
    );
    screen
}

fn point_fields(
    track: &Value,
    current: &Value,
    label: &str,
    key: &'static str,
    time_key: &'static str,
) -> [Field; 2] {
    let mut points = vec![
        ("No timing".to_owned(), json!({"kind":"none"})),
        ("Enter a timestamp…".to_owned(), json!({"kind":"custom"})),
    ];
    let mut selected = if current["time"].is_number() { 1 } else { 0 };
    if selected == 1 && !text(&current["cueName"]).is_empty() {
        points.push((point_summary("Saved", current), current.clone()));
        selected = points.len() - 1;
    }
    for cue in array(&track["cues"]) {
        let Some(time) = cue["time"]
            .as_f64()
            .filter(|time| time.is_finite() && *time >= 0.0)
        else {
            continue;
        };
        let name = text(&cue["name"]);
        let cue_name = if name.is_empty() {
            cue["slot"]
                .as_u64()
                .map_or_else(|| "Cue".into(), |slot| format!("Hot cue {}", slot + 1))
        } else {
            name.to_owned()
        };
        let label = format!("{cue_name} · {}", clock(time));
        points.push((label, json!({"time":time,"cueName":cue_name})));
    }
    let mut choices = Choices::new(points);
    choices.index = selected;
    let prior = current["time"].as_f64().map(clock).unwrap_or_default();
    [
        Field::select(key, label, choices),
        Field::text(time_key, "Timestamp", &prior, "m:ss.mmm or seconds").when(key, &["custom"]),
    ]
}

fn read_point(choice: &Value, value: &str, label: &str) -> Result<Value> {
    if choice["kind"] == "none" {
        return Ok(Value::Null);
    }
    if choice["kind"] == "custom" {
        let time = parse_time(value)
            .with_context(|| format!("Enter the {label} as seconds or m:ss.mmm."))?;
        return Ok(json!({"time":time}));
    }
    Ok(choice.clone())
}

fn parse_time(input: &str) -> Option<f64> {
    let input = input.trim();
    let total = if let Some((minutes, seconds)) = input.split_once(':') {
        let minutes = minutes.parse::<u32>().ok()?;
        let seconds = seconds.parse::<f64>().ok()?;
        if !(0.0..60.0).contains(&seconds) {
            return None;
        }
        f64::from(minutes) * 60.0 + seconds
    } else {
        input.parse::<f64>().ok()?
    };
    (total.is_finite() && total >= 0.0 && total <= 86400.0).then_some(total)
}

fn clock(seconds: f64) -> String {
    let millis = (seconds * 1000.0).round() as u64;
    format!(
        "{}:{:02}.{:03}",
        millis / 60_000,
        (millis / 1000) % 60,
        millis % 1000
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(action: &Action, screen: &Screen, backend: &Backend) -> Screen {
        let Command::Handler(handler) = &action.command else {
            panic!("expected direct workflow handler");
        };
        let CommandResult::Work { task, .. } = handler(screen).unwrap() else {
            panic!("expected workflow task");
        };
        task(backend).unwrap()
    }

    #[test]
    fn editor_saves_cue_and_timestamp_then_reopens_and_removes_pair() {
        let temp = tempfile::tempdir().unwrap();
        let backend = Backend::open(&temp.path().join("catalog.sqlite")).unwrap();
        backend
            .run(
                "importLibraryData",
                json!({
                    "tracks": [
                        {"path":temp.path().join("out.wav"), "title":"Outgoing", "duration":120.0,
                            "cues":[{"name":"Break", "time":30.0, "type":"cue"}]},
                        {"path":temp.path().join("in.wav"), "title":"Incoming", "duration":120.0},
                    ],
                }),
            )
            .unwrap();
        let tracks = backend.run("listTracks", json!({})).unwrap();
        let get = |title: &str| {
            array(&tracks)
                .iter()
                .find(|track| track["title"] == title)
                .map(id)
                .unwrap()
                .to_owned()
        };
        let (from, to) = (get("Outgoing"), get("Incoming"));

        let mut screen = run(
            &pair_action(from.clone(), to.clone()),
            &Screen::default(),
            &backend,
        );
        assert!(screen.description.contains("Outgoing → Incoming"));
        screen
            .fields
            .iter_mut()
            .find(|field| field.key == "exit")
            .unwrap()
            .options
            .index = 2;
        screen
            .fields
            .iter_mut()
            .find(|field| field.key == "entry")
            .unwrap()
            .options
            .index = 1;
        screen
            .fields
            .iter_mut()
            .find(|field| field.key == "entry-time")
            .unwrap()
            .value = "0:12.250".into();
        screen
            .fields
            .iter_mut()
            .find(|field| field.key == "note")
            .unwrap()
            .value = "Echo on 4".into();
        let saved = run(&screen.actions[0], &screen, &backend);
        assert_eq!(saved.status, "Transition saved.");
        let scoped = list(&backend, Some(to.clone())).unwrap();
        assert_eq!(scoped.rows.len(), 1);
        assert!(scoped.rows[0].detail.contains("Break (0:30.000)"));
        assert!(scoped.rows[0].detail.contains("Entry 0:12.250"));
        let opened = run(scoped.rows[0].action.as_ref().unwrap(), &scoped, &backend);
        assert_eq!(opened.text("note"), "Echo on 4");
        let mut confirmation = run(&opened.actions[1], &opened, &backend);
        assert!(!confirmation.actions[1].model(&confirmation).enabled);
        confirmation.fields[0].checked = true;
        assert!(confirmation.actions[1].model(&confirmation).enabled);
        let removed = run(&confirmation.actions[1], &confirmation, &backend);
        assert_eq!(removed.status, "Transition removed.");
        assert!(removed.rows.is_empty());
    }

    #[test]
    fn accepts_raw_seconds_and_minute_clock() {
        assert_eq!(parse_time("1:25.123"), Some(85.123));
        assert_eq!(parse_time(" 42.5 "), Some(42.5));
        assert_eq!(parse_time("0"), Some(0.0));
        for value in ["1:60", "1:-2", "-5", "1:2:3", "NaN", ""] {
            assert_eq!(parse_time(value), None, "{value}");
        }
        assert_eq!(clock(59.9998), "1:00.000");
    }
}
