use super::*;

fn phrase_screen(title: impl Into<String>, description: impl Into<String>) -> Screen {
    let mut screen = Screen::titled(title, description);
    screen.phrase_preview_scope = true;
    screen
}

pub(super) fn open(backend: &Backend, context: Context) -> Result<Screen> {
    let Some(id) = context
        .focused
        .or_else(|| context.selected.first().cloned())
    else {
        return Ok(phrase_screen(
            "Phrase prep",
            "Select a track in the library, then choose Track → Phrase prep.",
        ));
    };
    let next = context
        .selected
        .into_iter()
        .find(|candidate| candidate != &id);
    overview(backend, &id, next.as_deref())
}

fn overview(backend: &Backend, id: &str, next: Option<&str>) -> Result<Screen> {
    let track = backend.run("getTrack", json!({"id": id}))?;
    let analysis = backend.run("getPhraseMap", json!({"id": id}))?;
    let mut screen = screen_for_map(id, &track, &analysis, next);
    if analysis["map"].is_object() {
        let id = id.to_owned();
        let next = next.map(str::to_owned);
        let catalog = request(backend, "workspaceState")?;
        let mut choices: Vec<_> = array(&catalog["tracks"])
            .iter()
            .filter(|track| {
                track["id"].as_str().is_some_and(|track_id| track_id != id)
                    && track["archived"] != true
            })
            .map(|track| (track_name(track), track["id"].clone()))
            .collect();
        choices.sort_by(|a, b| {
            a.0.to_lowercase()
                .cmp(&b.0.to_lowercase())
                .then_with(|| a.0.cmp(&b.0))
        });
        if !choices.is_empty() {
            screen
                .actions
                .push(Action::run("Pre-align next track…", false, move |_| {
                    let (id, next, choices) = (id.clone(), next.clone(), choices.clone());
                    Ok(work(move |_| Ok(pair_input(id, next.as_deref(), choices))))
                }));
        }
    }
    Ok(screen)
}

fn screen_for_map(id: &str, track: &Value, analysis: &Value, next: Option<&str>) -> Screen {
    let mut screen = phrase_screen("Phrase prep", track_name(track));
    let (own, next) = (id.to_owned(), next.map(str::to_owned));
    let local = track["missing"] != true;
    let file_revision = analysis["fileRevision"].as_str().map(str::to_owned);
    let force = !analysis["generated"].is_null();
    if local {
        let (id, next) = (own.clone(), next.clone());
        screen.actions.push(Action::run(
            if analysis["generated"].is_null() {
                "Analyze phrases"
            } else {
                "Re-analyze phrases"
            },
            analysis["map"].is_null(),
            move |_| {
                let (id, next) = (id.clone(), next.clone());
                Ok(change(move |backend| {
                    let result = backend.run("analyzePhraseMap", json!({"id":id,"force":force}))?;
                    let mut view = overview(backend, &id, next.as_deref())?;
                    if result["source"] == "curated" {
                        view.status
                            .push_str(" · Local estimate updated; manual edits kept.");
                    }
                    Ok(view)
                }))
            },
        ));
    }
    if local {
        let (id, next, expected, revision) = (
            own.clone(),
            next.clone(),
            Arc::new(analysis["map"].clone()),
            file_revision.clone(),
        );
        screen
            .actions
            .push(Action::run("Import analysis JSON…", false, move |_| {
                let (id, next, expected, revision) = (
                    id.clone(),
                    next.clone(),
                    Arc::clone(&expected),
                    revision.clone(),
                );
                Ok(work(move |_| {
                    Ok(import_screen(id, next, expected, revision))
                }))
            }));
    }
    let map = &analysis["map"];
    if map.is_null() {
        let (heading, status) = if !local {
            ("Audio file not found", "Relink the file to analyze the track.")
        } else if analysis["stale"] == true {
            (
                "Analyze this track again",
                "The saved sections are from an older version of OpenLib, or the audio file has changed.",
            )
        } else {
            (
                "No sections yet",
                if cfg!(windows) {
                    "OpenLib can find the sections, phrases, and mix points of this track on your computer."
                } else {
                    "OpenLib can find the sections, phrases, and mix points of this track on your Mac."
                },
            )
        };
        screen.heading = heading;
        screen.status = status.into();
        return screen;
    }

    let sections = array(&map["sections"]);
    let phrases = array(&map["phrases"]);
    let vocal_events = array(&map["vocalEvents"]);
    let source = if analysis["source"] == "curated" {
        "Curated map"
    } else {
        "Local estimate"
    };
    let provenance = &map["provenance"];
    screen.status = format!(
        "{source} · Sections {} · Phrases {} · Vocal markers {}",
        sections.len(),
        phrases.len(),
        vocal_events.len()
    );
    if provenance["nativeAlgorithm"].is_string() {
        screen.status.push_str(" · Local timing");
    }
    let vocal_sources: Vec<_> = array(&provenance["vocalSources"])
        .iter()
        .filter_map(Value::as_str)
        .map(|source| human_label(source, "Unknown source"))
        .collect();
    if !vocal_sources.is_empty() {
        screen
            .status
            .push_str(&format!(" · Vocals: {}", vocal_sources.join(", ")));
    }
    if analysis["gridMismatch"] == true {
        screen.status.push_str(
            " · The saved beatgrid does not fit these sections. Check it with Prepare → Beatgrid → Analyze grid.",
        );
    }
    if analysis["stale"] == true {
        screen
            .status
            .push_str(" · Another cached map is out of date.");
    }
    {
        let (id, next) = (own.clone(), next.clone());
        screen.actions.push(Action::run(
            "Export current map JSON…",
            false,
            move |_| {
                let (id, next) = (id.clone(), next.clone());
                Ok(work(move |_| Ok(export_screen(id, next))))
            },
        ));
    }
    if !analysis["curated"].is_null() {
        let (id, next, revision) = (own.clone(), next.clone(), file_revision.clone());
        screen
            .actions
            .push(Action::run("Reset curated edits…", false, move |_| {
                let (id, next, revision) = (id.clone(), next.clone(), revision.clone());
                Ok(work(move |_| Ok(reset_screen(id, next, revision))))
            }));
    }

    let duration = map["duration"].as_f64().unwrap_or_default();
    let suggestions = array(&analysis["suggestions"]);
    screen.phrase_timeline = timeline(sections, phrases, vocal_events, suggestions, duration);
    screen.phrase_duration = time(duration);
    let shared_map = Arc::new(map.clone());
    if !sections.is_empty() {
        screen.rows.push(Row::info("Sections", ""));
    }
    for (index, section) in sections.iter().enumerate() {
        let Some((start, end)) = range(section) else {
            continue;
        };
        let label = human_label(text(&section["label"]), "Section");
        let anchor = section["mixAnchor"]
            .as_f64()
            .filter(|value| (start..end).contains(value));
        let anchored = anchor.map_or(String::new(), |anchor| {
            format!(" · Mix anchor {}", time(anchor))
        });
        let row = Row::info(
            format!("{} · {label}", index + 1),
            format!(
                "{} – {} · {}{anchored}",
                time(start),
                time(end),
                confidence_score(
                    section["boundaryConfidence"]
                        .as_f64()
                        .or_else(|| { section["confidence"].as_f64() })
                )
            ),
        );
        let mut row = if local {
            transport(row, id, start, end, anchor)
        } else {
            row
        };
        if local {
            let (id, next, map, revision) = (
                own.clone(),
                next.clone(),
                Arc::clone(&shared_map),
                file_revision.clone(),
            );
            row = row.extra(Action::run("Edit section…", false, move |_| {
                let (id, next, map, revision) =
                    (id.clone(), next.clone(), (*map).clone(), revision.clone());
                Ok(work(move |_| {
                    edit_screen(id, next, map, index, "sections", revision)
                }))
            }));
        }
        screen.rows.push(row);
    }
    if !phrases.is_empty() {
        screen.rows.push(Row::info("Musical phrases", ""));
    }
    for (index, phrase) in phrases.iter().enumerate() {
        let Some((start, end)) = range(phrase) else {
            continue;
        };
        let label = format!("Phrase {}", index + 1);
        let row = Row::info(
            &label,
            format!("{} – {} · {}", time(start), time(end), confidence(phrase)),
        );
        let mut row = if local {
            transport(row, id, start, end, None)
        } else {
            row
        };
        if local {
            let (id, next, map, revision) = (
                own.clone(),
                next.clone(),
                Arc::clone(&shared_map),
                file_revision.clone(),
            );
            row = row.extra(Action::run("Edit bounds…", false, move |_| {
                let (id, next, map, revision) =
                    (id.clone(), next.clone(), (*map).clone(), revision.clone());
                Ok(work(move |_| {
                    edit_screen(id, next, map, index, "phrases", revision)
                }))
            }));
        }
        screen.rows.push(row);
    }
    if vocal_events.is_empty() {
        screen.rows.push(Row::info(
            "Vocal timing unverified",
            "Import a synchronized vocal stem or vocal markers to check vocal timing.",
        ));
        if local {
            let (id, next, revision) = (own.clone(), next.clone(), file_revision.clone());
            screen.actions.push(Action::run(
                "Analyze isolated vocal stem…",
                false,
                move |_| {
                    let (id, next, revision) = (id.clone(), next.clone(), revision.clone());
                    Ok(work(move |_| Ok(vocal_stem_screen(id, next, revision))))
                },
            ));
        }
    } else {
        screen.rows.push(Row::info("Vocals", ""));
    }
    for (start, end) in vocal_intervals(vocal_events) {
        let event = &vocal_events[start];
        let Some(at) = event["time"].as_f64() else {
            continue;
        };
        let paired = end.map(|i| &vocal_events[i]);
        let end_time = paired.and_then(|event| event["time"].as_f64());
        let kind = human_label(text(&event["kind"]), "Vocal event");
        let detail = end_time.map_or_else(
            || format!("{} · {}", time(at), confidence(event)),
            |until| {
                format!(
                    "{} – {} · {} in / {} out",
                    time(at),
                    time(until),
                    confidence(event),
                    confidence(paired.unwrap())
                )
            },
        );
        let mut row = Row::info(
            if end_time.is_some() {
                "Vocal interval"
            } else {
                &kind
            },
            detail,
        );
        if local {
            row = if let Some(until) = end_time.filter(|until| *until > at) {
                transport(row, id, at, until, None)
            } else {
                row.action(jump_action("Jump", id.to_owned(), at))
            };
            row = row.extra(countdown_action(id.to_owned(), at));
        }
        if local {
            let (id, next, map, revision) = (
                own.clone(),
                next.clone(),
                Arc::clone(&shared_map),
                file_revision.clone(),
            );
            row = row.extra(Action::run("Edit timing…", false, move |_| {
                let (id, next, map, revision) =
                    (id.clone(), next.clone(), (*map).clone(), revision.clone());
                Ok(work(move |_| {
                    vocal_edit_screen(id, next, map, start, end, revision)
                }))
            }));
        }
        screen.rows.push(row);
    }

    if local && !suggestions.is_empty() {
        screen
            .actions
            .push(Action::run("Review cue suggestions…", true, move |_| {
                let id = own.clone();
                Ok(work(move |backend| cue_screen(backend, id)))
            }));
    } else if local {
        screen.status.push_str(" · No strong cue candidates.");
    }
    screen
}

fn timeline(
    sections: &[Value],
    phrases: &[Value],
    vocals: &[Value],
    suggestions: &[Value],
    duration: f64,
) -> Vec<WorkflowPhraseMark> {
    if duration <= 0.0 {
        return Vec::new();
    }
    let mut marks = Vec::new();
    let mut add = |start: f64, end: f64, label: String, lane: i32, color_index: i32| {
        marks.push(WorkflowPhraseMark {
            start_fraction: (start / duration).clamp(0.0, 1.0) as f32,
            end_fraction: (end / duration).clamp(0.0, 1.0) as f32,
            label: label.into(),
            lane,
            color_index,
        });
    };
    for (index, item) in sections.iter().enumerate() {
        let Some((start, end)) = range(item) else {
            continue;
        };
        let raw = text(&item["label"]).to_ascii_lowercase();
        let color = match raw.as_str() {
            "intro" | "outro" => 0,
            "verse" => 1,
            "chorus" | "drop" | "hook" => 2,
            "bridge" | "breakdown" | "instrumental" => 3,
            _ => (index % 5) as i32,
        };
        add(start, end, human_label(&raw, "Section"), 0, color);
    }
    for (index, item) in phrases.iter().enumerate() {
        if let Some((start, end)) = range(item) {
            add(start, end, (index + 1).to_string(), 1, (index % 2) as i32);
        }
    }
    for (start, end) in vocal_intervals(vocals) {
        if let Some(at) = vocals[start]["time"].as_f64() {
            let until = end
                .and_then(|end| vocals[end]["time"].as_f64())
                .unwrap_or(at);
            add(at, until, "Vocal".into(), 2, 0);
        }
    }
    for suggestion in suggestions {
        if let Some(at) = suggestion["time"].as_f64() {
            add(at, at, text(&suggestion["name"]).to_owned(), 3, 0);
        }
    }
    marks
}

fn transport(mut row: Row, id: &str, start: f64, end: f64, anchor: Option<f64>) -> Row {
    let id = id.to_owned();
    row = row.action(jump_action("Jump", id.clone(), start));
    let loop_id = id.clone();
    row = row.extra(Action::run("Loop preview", false, move |_| {
        Ok(CommandResult::PhraseAudition {
            id: loop_id.clone(),
            start,
            end,
            looping: true,
        })
    }));
    if let Some(anchor) = anchor {
        row = row.extra(jump_action("Mix anchor", id.clone(), anchor));
        row = row.extra(countdown_action(id, anchor));
    }
    row
}

fn jump_action(label: &str, id: String, start: f64) -> Action {
    Action::run(label, false, move |_| {
        Ok(CommandResult::PhraseJump {
            id: id.clone(),
            start,
        })
    })
}

fn countdown_action(id: String, anchor: f64) -> Action {
    Action::run("Countdown", false, move |_| {
        Ok(CommandResult::PhraseCountdown {
            id: id.clone(),
            anchor,
        })
    })
}

fn range(item: &Value) -> Option<(f64, f64)> {
    let start = item["start"].as_f64()?;
    let end = item["end"].as_f64()?;
    (end > start).then_some((start, end))
}

fn confidence(item: &Value) -> String {
    confidence_score(item["confidence"].as_f64())
}

fn confidence_score(score: Option<f64>) -> String {
    match score {
        Some(0.8..) => "Strong evidence".into(),
        Some(0.55..) => "Moderate evidence".into(),
        Some(_) => "Limited evidence".into(),
        None => "Confidence unavailable".into(),
    }
}

fn human_label(label: &str, fallback: &str) -> String {
    let label = label.trim();
    if label.is_empty() {
        return fallback.into();
    }
    let label = label.replace(['-', '_'], " ");
    let mut chars = label.chars();
    chars
        .next()
        .map(|first| format!("{}{}", first.to_uppercase(), chars.as_str()))
        .unwrap_or_else(|| fallback.into())
}

fn time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "—".into();
    }
    let ms = (seconds * 1000.0).round() as u64;
    format!("{}:{:02}.{:03}", ms / 60_000, ms / 1000 % 60, ms % 1000)
}

fn read_time(input: &str, field: &str) -> Result<f64> {
    let input = input.trim();
    let seconds = if let Some((minutes, seconds)) = input.split_once(':') {
        let m = minutes
            .parse::<u32>()
            .with_context(|| format!("{field} minutes must be a whole non-negative number."))?;
        let s = seconds
            .parse::<f64>()
            .with_context(|| format!("Enter {field} as seconds or M:SS.mmm."))?;
        ensure!(
            (0.0..60.0).contains(&s),
            "{field} seconds must be less than 60 after a colon."
        );
        f64::from(m) * 60.0 + s
    } else {
        input
            .parse::<f64>()
            .with_context(|| format!("Enter {field} as seconds or M:SS.mmm."))?
    };
    ensure!(
        seconds.is_finite() && seconds >= 0.0,
        "{field} must be finite and non-negative."
    );
    Ok(seconds)
}

fn edited_time(input: &str, field: &str, original: f64) -> Result<f64> {
    if input.trim() == time(original) {
        Ok(original)
    } else {
        read_time(input, field)
    }
}

fn import_screen(
    id: String,
    next: Option<String>,
    expected: Arc<Value>,
    revision: Option<String>,
) -> Screen {
    let mut screen = phrase_screen(
        "Import phrase analysis",
        "Choose a local OpenLib map or a SongFormer section JSON file. The result becomes the curated map; the generated version is kept.",
    );
    screen.fields.push(Field::path(
        "phrase_json",
        "Analysis JSON",
        "",
        "Choose a JSON file…",
        Picker::File("JSON", &["json"]),
    ));
    screen.fields.push(Field::path(
        "phrase_vocals",
        "Optional vocal timing JSON",
        "",
        "Choose a separate vocal file…",
        Picker::File("JSON", &["json"]),
    ));
    screen
        .actions
        .push(Action::run("Import map", true, move |screen| {
            let path = screen.text("phrase_json").trim().to_owned();
            ensure!(!path.is_empty(), "Choose a local JSON file.");
            let vocals = screen.text("phrase_vocals").trim();
            let mut payload = json!({"id":id,"path":path,"expected": &*expected});
            add_revision(&mut payload, revision.as_deref());
            if !vocals.is_empty() {
                payload["vocalFile"] = json!(vocals);
            }
            let (id, next) = (id.clone(), next.clone());
            Ok(finish_review(true, move |backend| {
                let imported = backend.run("importPhraseMap", payload)?;
                let mut view = overview(backend, &id, next.as_deref())?;
                view.add_warnings(&imported["importWarnings"], "Import note");
                Ok(view)
            }))
        }));
    screen
}

fn vocal_stem_screen(id: String, next: Option<String>, revision: Option<String>) -> Screen {
    let mut screen = phrase_screen(
        "Analyze isolated vocal stem",
        "Choose an already isolated vocal stem from the exact version of this track, aligned to its original start. OpenLib does not separate vocals from the mix or change either audio file. Existing markers are never overwritten here.",
    );
    screen.fields.push(Field::path(
        "phrase_stem",
        "Aligned vocal audio file",
        "",
        "Choose the isolated vocal stem…",
        Picker::File("Audio", openlib::library::AUDIO_EXTENSIONS),
    ));
    screen
        .actions
        .push(Action::run("Analyze vocal stem", true, move |screen| {
            let path = screen.text("phrase_stem").trim();
            ensure!(!path.is_empty(), "Choose a local vocal stem audio file.");
            let mut payload = json!({"id":id,"path":path});
            add_revision(&mut payload, revision.as_deref());
            let (id, next) = (id.clone(), next.clone());
            Ok(finish_review(true, move |backend| {
                backend.run("attachPhraseVocalStem", payload)?;
                overview(backend, &id, next.as_deref())
            }))
        }));
    screen
}

fn add_revision(payload: &mut Value, revision: Option<&str>) {
    if let Some(revision) = revision {
        payload["expectedFileRevision"] = json!(revision);
    }
}

fn export_screen(id: String, next: Option<String>) -> Screen {
    let mut screen = phrase_screen(
        "Export phrase map",
        "Save the effective map as a new local JSON file. It can be re-imported or compared with a reference analysis.",
    );
    screen.fields.push(Field::path(
        "phrase_export",
        "Destination JSON",
        "openlib-phrase-map.json",
        "Choose a new JSON path…",
        Picker::Save("JSON", &["json"]),
    ));
    screen
        .actions
        .push(Action::run("Export JSON", true, move |screen| {
            let path = PathBuf::from(screen.text("phrase_export").trim());
            let (id, next) = (id.clone(), next.clone());
            Ok(finish_review(false, move |backend| {
                let response = backend.run("getPhraseMap", json!({"id":id}))?;
                ensure!(
                    response["map"].is_object(),
                    "No current phrase map can be exported."
                );
                export_map(&path, &response["map"])?;
                let mut view = overview(backend, &id, next.as_deref())?;
                view.status.push_str(&format!(
                    " · Exported {}",
                    filename(path.to_str().unwrap_or_default())
                ));
                Ok(view)
            }))
        }));
    screen
}

fn export_map(path: &Path, map: &Value) -> Result<()> {
    use std::io::Write;
    ensure!(
        path.is_absolute()
            && path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json")),
        "Choose an absolute .json path using Browse."
    );
    let directory = path.parent().context("Choose a destination directory.")?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)
        .context("Could not write to the destination.")?;
    serde_json::to_writer_pretty(&mut temp, map)?;
    writeln!(temp)?;
    temp.persist_noclobber(path)
        .context("Could not create the new JSON file. Choose a filename that does not exist.")?;
    Ok(())
}

fn reset_screen(id: String, next: Option<String>, revision: Option<String>) -> Screen {
    let mut screen = phrase_screen(
        "Reset curated phrase map?",
        "This discards the curated boundaries and labels and returns to the saved local estimate, if available. Track cues remain unchanged.",
    );
    screen.fields.push(Field::toggle(
        "confirm_reset",
        "Discard curated changes",
        false,
    ));
    screen.actions.push(
        Action::run("Reset curated map", true, move |_| {
            let (id, next, revision) = (id.clone(), next.clone(), revision.clone());
            Ok(finish_review(true, move |backend| {
                let mut payload = json!({"id":id});
                add_revision(&mut payload, revision.as_deref());
                backend.run("resetPhraseMap", payload)?;
                overview(backend, &id, next.as_deref())
            }))
        })
        .confirmed("confirm_reset"),
    );
    screen
}

type TimingKey = &'static str;

fn edit_screen(
    id: String,
    next: Option<String>,
    map: Value,
    index: usize,
    key: TimingKey,
    revision: Option<String>,
) -> Result<Screen> {
    let item = array(&map[key])
        .get(index)
        .context("The entry no longer exists.")?;
    let (start, end) = range(item).context("Invalid original boundaries.")?;
    let semantic = key == "sections";
    let initial_anchor = item["mixAnchor"].as_f64();
    let mut screen = phrase_screen(
        if semantic {
            "Edit section"
        } else {
            "Edit musical phrase"
        },
        "Use seconds or M:SS.mmm. Moving a boundary shared with its neighbor moves both edges together.",
    );
    screen.fields.extend([
        Field::text("phrase_start", "Start", &time(start), "0:00.000"),
        Field::text("phrase_end", "End", &time(end), "0:32.000"),
    ]);
    if semantic {
        screen.fields.push(Field::text(
            "phrase_label",
            "Label",
            text(&item["label"]),
            "e.g. chorus",
        ));
        screen.fields.push(Field::text(
            "mix_anchor",
            "Mix anchor (optional)",
            &item["mixAnchor"].as_f64().map(time).unwrap_or_default(),
            "Leave blank for no anchor",
        ));
    }
    screen
        .actions
        .push(Action::run("Save curated map", true, move |screen| {
            let start = edited_time(screen.text("phrase_start"), "Start", start)?;
            let end = edited_time(screen.text("phrase_end"), "End", end)?;
            let mut edited = map.clone();
            edit_bounds(&mut edited, key, index, start, end)?;
            if semantic {
                let label = screen.text("phrase_label").trim();
                ensure!(!label.is_empty(), "Enter a section label.");
                edited[key][index]["label"] = json!(label);
                let anchor = screen.text("mix_anchor").trim();
                if anchor.is_empty() {
                    if let Some(fields) = edited[key][index].as_object_mut() {
                        fields.remove("mixAnchor");
                    }
                } else {
                    let anchor = match initial_anchor {
                        Some(previous) => edited_time(anchor, "Mix anchor", previous)?,
                        None => read_time(anchor, "Mix anchor")?,
                    };
                    ensure!(
                        (start..end).contains(&anchor),
                        "Mix anchor must lie inside the section."
                    );
                    edited[key][index]["mixAnchor"] = json!(anchor);
                }
            }
            let (id, next, base, revision) =
                (id.clone(), next.clone(), map.clone(), revision.clone());
            Ok(finish_review(true, move |backend| {
                save_edit(
                    backend,
                    &id,
                    next.as_deref(),
                    base,
                    edited,
                    revision.as_deref(),
                )
            }))
        }));
    Ok(screen)
}

fn edit_bounds(map: &mut Value, key: TimingKey, index: usize, start: f64, end: f64) -> Result<()> {
    let duration = map["duration"]
        .as_f64()
        .context("Map duration unavailable.")?;
    ensure!(
        start < end && end <= duration,
        "Boundaries must be in order and inside the track ({}).",
        time(duration)
    );
    let rows = map[key].as_array_mut().context("Missing map entries.")?;
    let (old_start, old_end) = rows
        .get(index)
        .and_then(range)
        .context("The entry no longer exists.")?;
    let same = |a: f64, b: f64| (a - b).abs() < 0.001;
    if let Some(previous) = index.checked_sub(1).and_then(|i| rows.get_mut(i))
        && let Some((left, previous_end)) = range(previous)
    {
        if same(previous_end, old_start) {
            ensure!(left < start, "Start cannot cross the previous entry.");
            check_anchor(previous, left, start)?;
            previous["end"] = json!(start);
        } else {
            ensure!(previous_end <= start, "Start overlaps the previous entry.");
        }
    }
    if let Some(next) = rows.get_mut(index + 1)
        && let Some((next_start, right)) = range(next)
    {
        if same(next_start, old_end) {
            ensure!(end < right, "End cannot cross the next entry.");
            check_anchor(next, end, right)?;
            next["start"] = json!(end);
        } else {
            ensure!(end <= next_start, "End overlaps the next entry.");
        }
    }
    rows[index]["start"] = json!(start);
    rows[index]["end"] = json!(end);
    Ok(())
}

fn check_anchor(item: &Value, start: f64, end: f64) -> Result<()> {
    ensure!(
        item["mixAnchor"]
            .as_f64()
            .is_none_or(|anchor| (start..end).contains(&anchor)),
        "This would move a neighboring mix anchor outside its section. Edit that anchor first."
    );
    Ok(())
}

fn vocal_kind(value: &Value) -> i8 {
    let kind = text(&value["kind"]).to_ascii_lowercase();
    let kind = kind.trim().replace(['-', '_'], "");
    if matches!(
        kind.as_str(),
        "start" | "begin" | "on" | "onset" | "vocalin" | "vocalstart" | "vocalonset" | "entry"
    ) {
        1
    } else if matches!(
        kind.as_str(),
        "end" | "off" | "offset" | "vocalout" | "vocalend" | "vocaloffset" | "exit"
    ) {
        -1
    } else {
        0
    }
}

fn vocal_intervals(events: &[Value]) -> Vec<(usize, Option<usize>)> {
    let mut output = Vec::new();
    let mut start = None;
    for (i, event) in events.iter().enumerate() {
        match (vocal_kind(event), start) {
            (-1, Some(pending)) => {
                output.push((pending, Some(i)));
                start = None;
            }
            (1, Some(pending)) => {
                output.push((pending, None));
                start = Some(i);
            }
            (1, None) => start = Some(i),
            _ => output.push((i, None)),
        }
    }
    if let Some(start) = start {
        output.push((start, None));
    }
    output.sort_by_key(|(index, _)| *index);
    output
}

fn vocal_edit_screen(
    id: String,
    next: Option<String>,
    map: Value,
    start: usize,
    end: Option<usize>,
    revision: Option<String>,
) -> Result<Screen> {
    let events = array(&map["vocalEvents"]);
    let at = events
        .get(start)
        .and_then(|event| event["time"].as_f64())
        .context("Vocal marker not found.")?;
    let mut screen = phrase_screen(
        if end.is_some() {
            "Edit vocal interval"
        } else {
            "Edit vocal marker"
        },
        "Adjust the detected timing. This affects vocal-overlap warnings and countdowns; it does not edit the audio.",
    );
    screen.fields.push(Field::text(
        "vocal_at",
        if end.is_some() { "Vocal entry" } else { "Time" },
        &time(at),
        "0:00.000",
    ));
    if let Some(end) = end {
        let until = events
            .get(end)
            .and_then(|event| event["time"].as_f64())
            .context("Vocal exit not found.")?;
        screen.fields.push(Field::text(
            "vocal_end",
            "Vocal exit",
            &time(until),
            "0:30.000",
        ));
    }
    screen
        .actions
        .push(Action::run("Save curated map", true, move |screen| {
            let mut edited = map.clone();
            let at = edited_time(screen.text("vocal_at"), "Vocal time", at)?;
            let duration = map["duration"]
                .as_f64()
                .context("Map duration unavailable.")?;
            ensure!(at <= duration, "Vocal time exceeds the track duration.");
            edited["vocalEvents"][start]["time"] = json!(at);
            if let Some(end) = end {
                let previous = map["vocalEvents"][end]["time"]
                    .as_f64()
                    .context("Vocal exit not found.")?;
                let until = edited_time(screen.text("vocal_end"), "Vocal exit", previous)?;
                ensure!(
                    at < until && until <= duration,
                    "Vocal exit must be after the entry and inside the track."
                );
                edited["vocalEvents"][end]["time"] = json!(until);
            }
            ensure!(
                array(&edited["vocalEvents"])
                    .windows(2)
                    .all(|pair| pair[0]["time"].as_f64() < pair[1]["time"].as_f64()),
                "The edited marker cannot cross another vocal marker."
            );
            let (id, next, base, revision) =
                (id.clone(), next.clone(), map.clone(), revision.clone());
            Ok(finish_review(true, move |backend| {
                save_edit(
                    backend,
                    &id,
                    next.as_deref(),
                    base,
                    edited,
                    revision.as_deref(),
                )
            }))
        }));
    Ok(screen)
}

fn save_edit(
    backend: &Backend,
    id: &str,
    next: Option<&str>,
    base: Value,
    map: Value,
    revision: Option<&str>,
) -> Result<Screen> {
    let current = backend.run("getPhraseMap", json!({"id":id}))?;
    ensure!(
        current["map"] == base,
        "The saved map changed. Return to Phrase prep before editing."
    );
    let mut payload = json!({"id":id,"map":map,"expected":base});
    add_revision(&mut payload, revision);
    backend.run("savePhraseMap", payload)?;
    overview(backend, id, next)
}

pub(super) fn cue_screen(backend: &Backend, id: String) -> Result<Screen> {
    let track = backend.run("getTrack", json!({"id":id}))?;
    let analysis = backend.run("getPhraseMap", json!({"id":id}))?;
    let occupied = array(&track["cues"]);
    let mut screen = phrase_screen(
        "Review phrase cue suggestions",
        "Preview each point, then add it to the first free hot cue slot.",
    );
    let suggestions = array(&analysis["suggestions"]);
    let duration = analysis["map"]["duration"].as_f64().unwrap_or_default();
    let revision = analysis["fileRevision"].as_str().map(str::to_owned);
    let free_slots = (0..8)
        .filter(|slot| {
            !occupied
                .iter()
                .any(|marker| marker["slot"].as_u64() == Some(*slot))
        })
        .count();
    screen.status = match (suggestions.is_empty(), free_slots) {
        (true, _) => "No current cue suggestions. Return to Phrase prep to review the map.".into(),
        (_, 0) => "All hot cue slots are filled.".into(),
        (_, count) => format!("{count} free hot cue slots"),
    };
    for suggestion in suggestions {
        let Some(at) = suggestion["time"].as_f64() else {
            continue;
        };
        let name = text(&suggestion["name"]);
        let reason = text(&suggestion["reason"]);
        let existing = occupied.iter().any(|marker| {
            marker["time"]
                .as_f64()
                .is_some_and(|time| (time - at).abs() < 0.015)
        });
        let mut row = Row::info(
            name,
            format!(
                "{} · {} · {}{}",
                time(at),
                reason,
                confidence(suggestion),
                if existing {
                    " · Cue already present"
                } else {
                    ""
                },
            ),
        );
        if track["missing"] != true {
            let id = id.clone();
            let end = (at + 6.0).min(duration);
            row = if end - at >= 0.08 {
                row.action(Action::run("Preview", false, move |_| {
                    Ok(CommandResult::PhraseAudition {
                        id: id.clone(),
                        start: at,
                        end,
                        looping: false,
                    })
                }))
            } else {
                row.action(jump_action("Jump", id, at))
            };
        }
        if !existing && free_slots > 0 && revision.is_some() {
            let mut payload = json!({
                "id": id, "time": at, "name": name,
                "expectedMapRevision": analysis["mapRevision"],
                "expectedGridRevision": analysis["gridRevision"],
            });
            add_revision(&mut payload, revision.as_deref());
            let id = id.clone();
            row = row.extra(Action::run("Add hot cue", false, move |_| {
                let (id, payload) = (id.clone(), payload.clone());
                Ok(change(move |backend| {
                    backend.run("applyPhraseCue", payload)?;
                    let mut view = cue_screen(backend, id)?;
                    view.status = format!("Hot cue added · {}", view.status);
                    Ok(view)
                }))
            }));
        }
        screen.rows.push(row);
    }
    Ok(screen)
}

fn pair_input(id: String, next: Option<&str>, choices: Vec<(String, Value)>) -> Screen {
    let mut screen = phrase_screen(
        "Pre-align next track",
        "Compare phrase timing, BPM and vocal overlap on two tracks. This creates a preview only; it does not alter your beatgrids, loading order or cue points.",
    );
    let mut options = Choices::new(
        std::iter::once(("Choose an incoming track".to_owned(), Value::Null)).chain(choices),
    );
    if let Some(next) = next
        && let Some(index) = options
            .items
            .iter()
            .position(|(_, value)| value.as_str() == Some(next))
    {
        options.index = index;
    }
    screen.fields.extend([
        Field::select("pair_track", "Incoming track", options),
        Field::text(
            "pair_out",
            "Outgoing anchor (optional)",
            "",
            "Use suggested anchor",
        ),
        Field::text(
            "pair_in",
            "Incoming anchor (optional)",
            "",
            "Use suggested anchor",
        ),
        Field::select(
            "pair_bars",
            "Overlap",
            Choices::new([("4 bars", 4), ("8 bars", 8), ("16 bars", 16), ("1 bar", 1)]),
        ),
    ]);
    screen.actions.push(Action::run("Build alignment preview",true,move |screen| {
        let to=screen.option("pair_track").as_str().context("Choose an incoming track.")?.to_owned();
        let optional=|field,label| {
            let value=screen.text(field).trim();
            if value.is_empty() { Ok(None) } else { read_time(value,label).map(Some) }
        };
        let payload=json!({"fromId":id,"toId":to,"fromAnchor":optional("pair_out","Outgoing anchor")?,
            "toAnchor":optional("pair_in","Incoming anchor")?,"overlapBars":screen.option("pair_bars")});
        Ok(work(move |backend| pair_preview(backend,payload)))
    }).requires_choice("pair_track"));
    screen
}

fn pair_preview(backend: &Backend, payload: Value) -> Result<Screen> {
    let result = backend.run("preAlignPhrases", payload)?;
    let outgoing = &result["from"];
    let incoming = &result["to"];
    let from = text(&outgoing["trackId"]).to_owned();
    let to = text(&incoming["trackId"]).to_owned();
    let from_label = track_name(&backend.run("getTrack", json!({"id":from}))?);
    let to_label = track_name(&backend.run("getTrack", json!({"id":to}))?);
    let anchor = |side: &Value| side["anchor"].as_f64().context("No usable phrase anchor.");
    let (out, enter) = (anchor(outgoing)?, anchor(incoming)?);
    let mut screen = phrase_screen(
        "Pre-alignment preview",
        format!("{from_label} → {to_label}"),
    );
    for (label, side, id, at) in [
        ("Outgoing", outgoing, from.clone(), out),
        ("Incoming", incoming, to.clone(), enter),
    ] {
        let bpm = side["bpm"]
            .as_f64()
            .map_or("BPM unknown".into(), |bpm| format!("{bpm:.1} BPM"));
        let offset = side["offsetSeconds"]
            .as_f64()
            .map_or(String::new(), |seconds| {
                format!(" · Grid offset {seconds:+.3}s")
            });
        screen.rows.push(
            Row::info(
                label,
                format!(
                    "{} · {} · {bpm} · {}{offset}",
                    time(at),
                    human_label(text(&side["label"]), "Phrase anchor"),
                    confidence(side)
                ),
            )
            .action(jump_action("Jump", id.clone(), at))
            .extra(countdown_action(id, at)),
        );
    }
    let settings = result["tempoRatio"]
        .as_f64()
        .map_or("Tempo match unavailable".into(), |ratio| {
            format!("Incoming rate {:+.2}%", (ratio - 1.0) * 100.0)
        });
    let overlap = result["overlapSeconds"]
        .as_f64()
        .map_or("Overlap unavailable".into(), |value| {
            format!("{value:.2}s overlap")
        });
    screen.rows.push(Row::info(
        "Timing",
        format!(
            "{overlap} · {settings} · {}",
            if result["gridAligned"] == true {
                "Both anchors near estimated downbeats"
            } else {
                "Downbeat unverified"
            }
        ),
    ));
    let vocals = &result["vocalOverlap"];
    screen
        .rows
        .push(Row::info("Vocal overlap", text(&vocals["description"])));
    screen.add_warnings(&result["warnings"], "Check alignment");
    let (mix_from, mix_to) = (from.clone(), to.clone());
    if out >= 0.08 {
        screen
            .actions
            .push(Action::run("Preview hard cut", true, move |_| {
                Ok(CommandResult::PhrasePairPreview {
                    from: from.clone(),
                    out,
                    to: to.clone(),
                    enter,
                })
            }));
        screen.status = "Hard-cut preview is sequential, not a simultaneous mix.".into();
    } else {
        screen.status = "Choose a later outgoing anchor to hear audio before the cut.".into();
    }
    screen
        .actions
        .push(Action::run("Preview mix", true, move |_| {
            Ok(CommandResult::MixPreview {
                from: mix_from.clone(),
                out,
                to: mix_to.clone(),
                enter,
            })
        }));
    Ok(screen)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn updates_shared_boundaries_without_touching_unrelated_data() {
        let mut map = json!({"duration":30.0,"sections":[
            {"start":0.0,"end":10.0,"mixAnchor":5.0,"label":"intro"},
            {"start":10.0,"end":20.0,"label":"verse"},
            {"start":20.0,"end":30.0,"mixAnchor":26.0,"label":"chorus"}
        ],"phrases":[{"start":0,"end":30}],"vocalEvents":[{"time":13,"kind":"start"}]});
        edit_bounds(&mut map, "sections", 1, 9.0, 21.0).unwrap();
        assert_eq!(map["sections"][0]["end"], 9.0);
        assert_eq!(map["sections"][2]["start"], 21.0);
        assert_eq!(map["phrases"][0]["end"], 30);
        assert_eq!(map["vocalEvents"][0]["time"], 13);
        assert!(edit_bounds(&mut map, "sections", 1, 4.0, 21.0).is_err());
    }

    #[test]
    fn presents_distinct_sections_phrases_and_vocal_rows() {
        let response = json!({"source":"curated","stale":false,
            "suggestions":[{"time":8.0,"name":"Intro mix","reason":"Mix anchor","confidence":0.8}],
            "map":{"duration":32.0,
            "sections":[{"start":0.0,"end":32.0,"label":"Intro","mixAnchor":8.0,"confidence":0.82}],
            "phrases":[{"start":0.0,"end":16.0,"confidence":0.79}],
            "vocalEvents":[{"time":8.0,"kind":"onset","confidence":0.7},{"time":12.0,"kind":"offset","confidence":0.7}]
        }});
        let view = screen_for_map("one", &json!({"title":"Test song"}), &response, None);
        assert!(view.rows.iter().any(|row| row.title == "Sections"));
        assert!(view.rows.iter().any(|row| row.title == "Musical phrases"));
        assert!(view.rows.iter().any(|row| row.title == "Vocal interval"));
        assert_eq!(view.phrase_timeline.len(), 4);
        assert_eq!(view.phrase_timeline[2].start_fraction, 0.25);
        assert_eq!(view.phrase_timeline[3].lane, 3);
        assert!(
            view.actions
                .iter()
                .all(|action| action.label != "Analyze isolated vocal stem…")
        );
        assert!(
            view.actions
                .iter()
                .any(|action| action.label == "Review cue suggestions…")
        );
        let mut without_vocals = response.clone();
        without_vocals["map"]["vocalEvents"] = json!([]);
        let view = screen_for_map("one", &json!({"title":"Test song"}), &without_vocals, None);
        assert!(
            view.actions
                .iter()
                .any(|action| action.label == "Analyze isolated vocal stem…")
        );
        let mut stale = response;
        stale["stale"] = json!(true);
        stale["map"] = Value::Null;
        let view = screen_for_map("one", &json!({"title":"Test song"}), &stale, None);
        assert!(view.rows.iter().all(|row| row.action.is_none()));
        assert!(
            !view
                .actions
                .iter()
                .any(|action| action.label == "Review cue suggestions…")
        );
    }

    #[test]
    fn export_json_keeps_values_and_never_replaces_existing_files() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("test.json");
        let map = json!({"duration":42.0,"sections":[{"start":0,"end":42,"label":"Intro","confidence":0.9}],"algorithm":"fixture"});
        export_map(&path, &map).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&std::fs::read(&path).unwrap()).unwrap(),
            map
        );
        assert!(export_map(&path, &json!({})).is_err());
        assert_eq!(
            serde_json::from_slice::<Value>(&std::fs::read(path).unwrap()).unwrap(),
            map
        );
    }

    #[test]
    fn supports_clocks_and_rejects_bad_times() {
        assert_eq!(read_time("1:16.125", "Start").unwrap(), 76.125);
        assert_eq!(time(76.125), "1:16.125");
        assert!(read_time("1:61", "Start").is_err());
        assert!(read_time("NaN", "Start").is_err());
        assert!(read_time("-4", "Start").is_err());
    }
}
