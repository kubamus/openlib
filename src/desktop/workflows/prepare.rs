use super::*;
use std::io::Read as _;

pub(super) fn open(page: Page, backend: &Backend, context: Context) -> Result<Screen> {
    let mut screen = Screen::new(page);
    if matches!(page, Page::Tracklist) {
        return Ok(tracklist(screen));
    }
    if matches!(page, Page::SetList) {
        return Ok(set_list(screen));
    }
    let catalog = request(backend, "workspaceState")?;
    if matches!(page, Page::Mix) {
        return Ok(mix(screen, &catalog, &context));
    }
    screen.fields.push(Field::select(
        "scope",
        "Apply to",
        scope_options(&context, active, &catalog),
    ));
    if matches!(page, Page::Recipes) {
        Ok(recipes(screen))
    } else {
        Ok(cues(screen))
    }
}

fn recipes(mut screen: Screen) -> Screen {
    screen.fields.extend([
        Field::select(
            "operation",
            "Recipe",
            Choices::new([
                ("Clean up filenames and links", "clean"),
                ("Remove leading track numbers", "removeNumbers"),
                ("Title case", "titleCase"),
                ("Uppercase", "uppercase"),
                ("Lowercase", "lowercase"),
                ("Remove web links", "removeUrls"),
                ("Find and replace", "replace"),
                ("Add a prefix", "prefix"),
                ("Add a suffix", "suffix"),
                ("Split Artist - Title", "splitArtist"),
            ]),
        ),
        Field::select(
            "field",
            "Track field",
            Choices::new([
                ("Title", "title"),
                ("Artist", "artist"),
                ("Album", "album"),
                ("Genre", "genre"),
                ("Comments", "comment"),
                ("Label", "label"),
                ("Remixer", "remixer"),
            ]),
        )
        .unless("operation", &["splitArtist"]),
        Field::text("find", "Find text", "", "Text to find").when("operation", &["replace"]),
        Field::text("value", "New text", "", "Replacement, prefix, or suffix")
            .when("operation", &["replace", "prefix", "suffix"]),
    ]);
    screen.actions.push(Action::run("Review changes", true, |screen| {
        let payload = json!({"ids": screen.scope()?, "operation": screen.option("operation"), "field": screen.option("field"), "find": screen.text("find"), "value": screen.text("value")});
        Ok(work(move |backend| recipe_preview(backend, payload)))
    }));
    screen
}

fn recipe_preview(backend: &Backend, payload: Value) -> Result<Screen> {
    let updates = backend.run("previewRecipe", payload)?;
    let updates = array(&updates);
    let mut screen = Screen::titled(
        "Review metadata changes",
        if updates.is_empty() {
            "No changes found.".into()
        } else {
            format!(
                "{} tracks have changes. Check the edits to apply.",
                updates.len()
            )
        },
    );
    for update in updates {
        let changes = update["changes"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(field, after)| {
                format!(
                    "{field} · {} → {}",
                    display_value(&update["before"][field]),
                    display_value(after)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        screen
            .rows
            .push(Row::info(text(&update["title"]), changes).selected(true, update.clone()));
    }
    if !updates.is_empty() {
        screen.actions.push(
            Action::run("Apply checked edits", true, |screen| {
                let payload = json!({"updates": screen.checked_values()});
                Ok(change(move |backend| {
                    let result = backend.run("applyRecipe", payload)?;
                    Ok(Screen::titled(
                        "Metadata updated",
                        format!(
                            "{} tracks updated. Undo is available in the library.",
                            result["updated"]
                        ),
                    ))
                }))
            })
            .selection(),
        );
    }
    Ok(screen)
}

fn display_value(value: &Value) -> &str {
    value
        .as_str()
        .filter(|value| !value.is_empty())
        .unwrap_or("Empty")
}

fn cues(mut screen: Screen) -> Screen {
    screen.fields.extend([
        Field::select(
            "units",
            "Timing unit",
            Choices::new([("Beats", "beats"), ("Seconds", "seconds")]),
        ),
        Field::select(
            "anchor",
            "Anchor",
            Choices::new([
                ("Track start / first beat", "start"),
                ("Track end (use negative offsets)", "end"),
                ("Named cue", "cue"),
            ]),
        ),
        Field::text("name", "Existing cue name", "", "Enter a cue name").when("anchor", &["cue"]),
        Field::toggle(
            "overwrite",
            "Replace existing cues when the template fits",
            false,
        ),
    ]);
    screen.marker_template = Some(vec![
        MarkerDraft::new("Start", "0".into()),
        MarkerDraft::new("Mix in", "16".into()),
    ]);
    screen.actions.push(Action::run("Review cues", true, |screen| {
        let anchor = screen.option("anchor");
        let name = screen.text("name").trim();
        ensure!(anchor != "cue" || !name.is_empty(), "Enter the existing cue name.");
        let payload = json!({"ids": screen.scope()?, "template": parse_template(screen.marker_template.as_deref().unwrap_or_default(), screen.option("units"))?, "anchor": anchor, "anchorName": name, "overwrite": screen.checked("overwrite")});
        Ok(work(move |backend| cue_preview(backend, payload)))
    }));
    screen
}

pub(super) const MAX_TEMPLATE_MARKERS: usize = 8;

pub(super) struct MarkerDraft {
    name: String,
    offset: String,
    length: String,
}

impl MarkerDraft {
    pub(super) fn new(name: &str, offset: String) -> Self {
        Self {
            name: name.into(),
            offset,
            length: String::new(),
        }
    }

    pub(super) fn model(&self) -> WorkflowMarker {
        WorkflowMarker {
            name: self.name.as_str().into(),
            offset: self.offset.as_str().into(),
            length: self.length.as_str().into(),
        }
    }

    pub(super) fn edit(&mut self, field: i32, value: String) {
        match field {
            0 => self.name = value,
            1 => self.offset = value,
            2 => self.length = value,
            _ => {}
        }
    }
}

fn parse_template(template: &[MarkerDraft], units: &Value) -> Result<Vec<Value>> {
    ensure!(!template.is_empty(), "Add at least one marker.");
    template.iter().enumerate().map(|(slot, marker)| {
        let context = || format!("Marker {} needs a numeric offset and an optional loop length.", slot + 1);
        let number = |value: &str| {
            value.trim().parse::<f64>().ok().filter(|value| value.is_finite()).with_context(context)
        };
        let offset = number(&marker.offset)?;
        let length = if marker.length.trim().is_empty() { 0.0 } else { number(&marker.length)? };
        ensure!(length >= 0.0, "Loop length must be zero or greater.");
        let name = marker.name.trim();
        let name = if name.is_empty() { format!("Cue {}", slot + 1) } else { name.to_owned() };
        Ok(json!({"name": name, "offset": offset, "length": length, "units": units, "slot": slot}))
    }).collect()
}

const WAVE_WIDTH: usize = 224;
const WAVE_HEIGHT: usize = 42;

pub(super) struct MarkerWave {
    peaks: Vec<f32>,
    marks: Vec<(usize, Option<usize>)>,
}

impl MarkerWave {
    const CLEAR: slint::Rgba8Pixel = slint::Rgba8Pixel {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };
    const MARKER: slint::Rgba8Pixel = slint::Rgba8Pixel {
        r: 239,
        g: 179,
        b: 91,
        a: 255,
    };
    const LOOP: slint::Rgba8Pixel = slint::Rgba8Pixel {
        r: 239,
        g: 179,
        b: 91,
        a: 52,
    };
    const WAVE: slint::Rgba8Pixel = slint::Rgba8Pixel {
        r: 163,
        g: 163,
        b: 175,
        a: 210,
    };

    fn new(peaks: &[Value], entry: &Value) -> Option<Self> {
        let duration = entry["duration"].as_f64().filter(|value| *value > 0.0)?;
        let column = |time| ((time / duration * WAVE_WIDTH as f64) as usize).min(WAVE_WIDTH - 1);
        let marks = array(&entry["markers"])
            .iter()
            .filter_map(|marker| {
                Some((
                    column(marker["time"].as_f64()?),
                    marker["end"].as_f64().map(column),
                ))
            })
            .collect();
        let mut columns = vec![0.0_f32; WAVE_WIDTH];
        for (index, peak) in peaks.iter().enumerate() {
            let column = index * WAVE_WIDTH / peaks.len();
            columns[column] = columns[column].max(peak.as_f64().unwrap_or_default() as f32);
        }
        Some(Self {
            peaks: columns,
            marks,
        })
    }

    pub(super) fn image(&self) -> slint::Image {
        let mut buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(
            WAVE_WIDTH as u32,
            WAVE_HEIGHT as u32,
        );
        let pixels = buffer.make_mut_slice();
        pixels.fill(Self::CLEAR);
        for &(start, end) in &self.marks {
            if let Some(end) = end.filter(|end| *end > start) {
                for row in pixels.chunks_exact_mut(WAVE_WIDTH) {
                    row[start..=end].fill(Self::LOOP);
                }
            }
        }
        let middle = WAVE_HEIGHT / 2;
        for (x, &peak) in self.peaks.iter().enumerate() {
            let half = (peak.clamp(0.0, 1.0) * (middle - 3) as f32).round() as usize;
            for y in middle - half..=middle + half {
                pixels[y * WAVE_WIDTH + x] = Self::WAVE;
            }
        }
        for &(x, _) in &self.marks {
            for row in pixels.chunks_exact_mut(WAVE_WIDTH) {
                row[x] = Self::MARKER;
            }
        }
        slint::Image::from_rgba8(buffer)
    }
}

fn cue_preview(backend: &Backend, mut payload: Value) -> Result<Screen> {
    let result = backend.run("previewCues", payload.clone())?;
    let catalog = request(backend, "workspaceState")?;
    let track_names: std::collections::HashMap<&str, String> = array(&catalog["tracks"])
        .iter()
        .map(|track| (id(track), track_name(track)))
        .collect();
    let name = |item: &Value| {
        track_names
            .get(id(item))
            .cloned()
            .unwrap_or_else(|| "Unavailable track".into())
    };
    let entries = array(&result["entries"]);
    let skipped = array(&result["skipped"]);
    let total_markers: usize = entries.iter().map(|e| array(&e["markers"]).len()).sum();
    let mut screen = Screen::titled(
        "Review cue template",
        format!(
            "{} tracks ({total_markers} proposed cues) · {} skipped",
            entries.len(),
            skipped.len()
        ),
    );
    for batch in entries.chunks(40) {
        let ids = batch.iter().map(id).collect::<Vec<_>>();
        let overviews = backend
            .run("getTrackOverviews", json!({"ids": ids}))
            .unwrap_or_default();
        for entry in batch {
            let mut details: Vec<_> = array(&entry["markers"])
                .iter()
                .map(|marker| {
                    let time = marker["time"].as_f64().unwrap_or_default();
                    if let Some(end) = marker["end"].as_f64() {
                        format!(
                            "{} · {} – {}",
                            text(&marker["name"]),
                            format_ms_clock(time),
                            format_ms_clock(end)
                        )
                    } else {
                        format!("{} · {}", text(&marker["name"]), format_ms_clock(time))
                    }
                })
                .collect();
            if entry["replaced"].as_u64().unwrap_or_default() > 0 {
                details.push(format!("Replaces {} existing cues", entry["replaced"]));
            }
            let mut row =
                Row::info(name(entry), details.join("\n")).selected(true, entry["id"].clone());
            row.marker_wave = MarkerWave::new(array(&overviews[id(entry)]), entry);
            screen.rows.push(row);
        }
    }
    for item in skipped {
        screen
            .rows
            .push(Row::info(name(item), text(&item["reason"])));
    }
    if !entries.is_empty() {
        payload["stamp"] = result["stamp"].clone();
        screen.actions.push(
            Action::run("Apply checked cues", true, move |screen| {
                let mut payload = payload.clone();
                payload["selectedIds"] = json!(screen.checked_values());
                Ok(change(move |backend| {
                    let result = backend.run("applyCuePreview", payload)?;
                    Ok(Screen::titled(
                        "Cue template applied",
                        format!(
                            "{} cues added across {} tracks. Undo is available in the library.",
                            result["generated"], result["updated"]
                        ),
                    ))
                }))
            })
            .selection(),
        );
    }
    Ok(screen)
}

fn mix(mut screen: Screen, catalog: &Value, context: &Context) -> Screen {
    let mut available: Vec<_> = array(&catalog["tracks"])
        .iter()
        .filter(|track| active(track) && track["bpm"].as_f64().is_some_and(|bpm| bpm > 0.0))
        .collect();
    available.sort_by_cached_key(|track| track_name(track).to_lowercase());
    if available.is_empty() {
        screen.status = "Analyze a track or enter its BPM to find compatible tracks.".into();
        return screen;
    }
    let mut choices = Choices::new(
        available
            .iter()
            .map(|track| (track_name(track), track["id"].clone())),
    );
    if let Some(index) = available.iter().position(|track| {
        context
            .selected
            .iter()
            .any(|selected| selected == id(track))
    }) {
        choices.index = index;
    }
    screen.fields.extend([
        Field::select("reference", "Reference track", choices),
        Field::text("tolerance", "Tempo tolerance (%)", "6", "0.1–100"),
        Field::toggle("harmonic", "Harmonic matches only", true),
    ]);
    screen
        .actions
        .push(Action::run("Search for reference…", false, |_| {
            Ok(work(|backend| {
                track_search(
                    backend,
                    TrackTarget::Reference,
                    String::new(),
                    String::new(),
                )
            }))
        }));
    let missing_ids: std::collections::HashSet<String> = available
        .iter()
        .filter(|track| track["missing"] == true)
        .map(|track| id(track).to_owned())
        .collect();
    screen.actions.push(
        Action::run("Audition reference", false, move |screen| {
            let id = text(screen.option("reference"));
            ensure!(!id.is_empty(), "Choose a reference track first.");
            ensure!(
                !missing_ids.contains(id),
                "The selected reference track's audio file is missing."
            );
            Ok(CommandResult::Audition(id.to_owned()))
        })
        .requires_choice("reference"),
    );
    screen.actions.push(Action::run("Find matches", true, |screen| {
        let tolerance = screen.text("tolerance").trim().parse::<f64>().ok().filter(|value| (0.1..=100.0).contains(value)).context("Enter a tempo tolerance from 0.1 to 100 percent.")?;
        let payload = json!({"id": screen.option("reference"), "tolerance": tolerance, "harmonicOnly": screen.checked("harmonic")});
        Ok(work(move |backend| mix_result(backend, payload)))
    }));
    screen
}

fn mix_result(backend: &Backend, payload: Value) -> Result<Screen> {
    let result = backend.run("mixableTracks", payload)?;
    let matches = array(&result);
    let mut screen = Screen::titled(
        "Mixable tracks",
        if matches.is_empty() {
            "No tracks match these settings.".into()
        } else {
            format!("{} compatible tracks", matches.len())
        },
    );
    for item in matches {
        let track = &item["track"];
        let metadata = format!(
            "{} BPM · {}% tempo change",
            item["effectiveBpm"], item["tempoDifference"]
        );
        let missing = track["missing"] == true;
        let detail = [
            text(&track["key"]),
            &metadata,
            text(&item["keyMatch"]),
            if missing { "File missing" } else { "" },
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        let mut row = Row::info(track_name(track), detail);
        if !missing {
            row = row.action(Action::audition(id(track)));
            for (label, next) in [("Play next", true), ("Add to queue", false)] {
                let id = id(track).to_owned();
                row = row.extra(Action::run(label, false, move |_| {
                    Ok(CommandResult::Queue(id.clone(), next))
                }));
            }
        }
        let id = id(track).to_owned();
        row = row.extra(Action::run("Add to playlist…", false, move |_| {
            let id = id.clone();
            Ok(work(move |backend| add_to_playlist(backend, id)))
        }));
        screen.rows.push(row);
    }
    Ok(screen)
}

fn add_to_playlist(backend: &Backend, track: String) -> Result<Screen> {
    let catalog = request(backend, "workspaceState")?;
    let track_title = array(&catalog["tracks"])
        .iter()
        .find(|item| id(item) == track)
        .map(track_name)
        .context("This track is no longer in the library.")?;
    let playlists: Vec<_> = array(&catalog["playlists"])
        .iter()
        .filter(|item| item["isFolder"] != true && item["smartRules"].is_null())
        .collect();
    let mut screen = Screen::titled("Add track to playlist", track_title);
    if playlists.is_empty() {
        screen.fields.push(Field::text(
            "playlist",
            "New playlist name",
            "",
            "Playlist name",
        ));
        screen
            .actions
            .push(Action::run("Create playlist", true, move |screen| {
                let name = screen.text("playlist").trim();
                ensure!(!name.is_empty(), "Enter a name for the new playlist.");
                let payload = json!({"name": name, "trackIds": [track]});
                Ok(change(move |backend| {
                    let playlist = backend.run("createPlaylist", payload)?;
                    Ok(Screen::titled("Playlist created", text(&playlist["name"])))
                }))
            }));
    } else {
        screen.fields.push(Field::select(
            "playlist",
            "Manual playlist",
            Choices::new(playlists.iter().map(|item| (text(&item["name"]), id(item)))),
        ));
        screen
            .actions
            .push(Action::run("Add track", true, move |screen| {
                let payload =
                    json!({"id": screen.option("playlist"), "changes": {"addTrackIds": [track]}});
                Ok(change(move |backend| {
                    let playlist = backend.run("updateRegularPlaylist", payload)?;
                    Ok(Screen::titled(
                        "Track added to playlist",
                        text(&playlist["name"]),
                    ))
                }))
            }));
    }
    Ok(screen)
}

fn set_list(mut screen: Screen) -> Screen {
    screen.fields.push(Field::multiline(
        "requests",
        "Track requests · one per line or artist/title CSV",
        "",
    ));
    screen
        .actions
        .push(Action::run("Match requests", true, |screen| {
            let requests = screen.text("requests").trim().to_owned();
            ensure!(
                !requests.is_empty(),
                "Paste one or more track requests first."
            );
            Ok(work(move |backend| set_list_result(backend, &requests)))
        }));
    screen
}

fn set_list_result(backend: &Backend, requests: &str) -> Result<Screen> {
    let results = backend.run("matchSetList", json!({"text": requests}))?;
    let matches = array(&results);
    let mut screen = Screen::titled(
        "Review set list matches",
        format!(
            "{} requests. Review the suggested tracks and choose any alternatives before saving.",
            matches.len()
        ),
    );
    for (index, item) in matches.iter().enumerate() {
        let row = match_row(index, item, text(&item["query"]), "Skip this request");
        screen.rows.push(row);
    }
    if !matches.is_empty() {
        screen.fields.push(Field::text(
            "name",
            "Playlist name",
            "Matched set list",
            "Playlist name",
        ));
        screen.actions.push(
            Action::run("Create playlist", true, |screen| {
                let name = screen.text("name").trim().to_owned();
                ensure!(!name.is_empty(), "Enter a playlist name.");
                let mut seen = std::collections::HashSet::new();
                let ids: Vec<_> = screen
                    .selected()
                    .filter(|id| seen.insert(*id))
                    .cloned()
                    .collect();
                let count = ids.len();
                Ok(change(move |backend| {
                    let playlist = backend.run(
                        "saveMatchedPlaylist",
                        json!({"name": name, "trackIds": ids}),
                    )?;
                    let target = format!("playlist:{}", id(&playlist));
                    let mut screen =
                        Screen::titled("Playlist created", format!("{name} · {count} tracks"));
                    screen
                        .actions
                        .push(Action::run("Open playlist", true, move |_| {
                            Ok(CommandResult::Navigate(target.clone()))
                        }));
                    Ok(screen)
                }))
            })
            .selection(),
        );
    }
    Ok(screen)
}

/// One requested line with its suggestions. `none` is the choice that takes none of them.
fn match_row(index: usize, item: &Value, title: &str, none: &str) -> Row {
    let best = &item["track"];
    let mut options = vec![(none.to_owned(), Value::Null)];
    let pushed_option = |options: &mut Vec<_>, track: &Value, confidence: &Value| {
        let confidence = confidence.as_f64().unwrap_or_default() * 100.0;
        let missing = if track["missing"] == true {
            " · File missing"
        } else {
            ""
        };
        options.push((
            format!("{} · {confidence:.0}%{missing}", track_name(track)),
            track["id"].clone(),
        ));
    };
    if !best.is_null() {
        pushed_option(&mut options, best, &item["confidence"]);
    }
    let alternatives = array(&item["alternatives"]);
    for item in alternatives {
        pushed_option(&mut options, &item["track"], &item["confidence"]);
    }
    let confidence = item["confidence"].as_f64().unwrap_or_default();
    let next_confidence = alternatives
        .first()
        .and_then(|item| item["confidence"].as_f64())
        .unwrap_or_default();
    let confident = !best.is_null()
        && best["missing"] != true
        && confidence >= 0.90
        && confidence - next_confidence >= 0.05;
    let mut choices = Choices::new(options);
    choices.index = usize::from(confident);
    let detail = if best.is_null() {
        "No suggested match"
    } else if confident {
        "High-confidence match"
    } else {
        "Check suggested tracks"
    };
    let query = text(&item["query"]).to_owned();
    Row::info(title, detail)
        .options(choices)
        .action(Action::run("Search library…", false, move |_| {
            let query = query.clone();
            let search = query.replace(" - ", " ");
            Ok(work(move |backend| {
                track_search(backend, TrackTarget::SetList(index), query, search)
            }))
        }))
}

const TRACKLIST_LIMIT: u64 = 1_000_000;
const TRACKLIST_FILES: &[&str] = &["txt", "csv", "m3u", "m3u8"];

/// Reads a tracklist somebody saved, whatever its encoding.
fn read_tracklist(path: &str) -> Result<String> {
    let file = Path::new(path);
    let unreadable = || format!("Could not read “{}”.", filename(path));
    let regular = |kind: std::fs::Metadata| {
        ensure!(kind.is_file(), "“{}” is not a file with a tracklist.", filename(path));
        Ok(())
    };
    // Only opening a pipe can already wait forever, and a device never ends.
    regular(std::fs::metadata(file).with_context(unreadable)?)?;
    let opened = std::fs::File::open(file).with_context(unreadable)?;
    regular(opened.metadata().with_context(unreadable)?)?;
    let mut bytes = Vec::new();
    opened.take(TRACKLIST_LIMIT + 1).read_to_end(&mut bytes).with_context(unreadable)?;
    ensure!(bytes.len() as u64 <= TRACKLIST_LIMIT, "This file is too large for a tracklist.");
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let playlist = file
        .extension()
        .is_some_and(|kind| kind.to_string_lossy().to_lowercase().starts_with("m3u"));
    // Simple playlists are only paths, without the line that says what they are.
    Ok(if playlist && !text.trim_start_matches('\u{feff}').trim_start().starts_with("#EXT") {
        format!("#EXTM3U\n{text}")
    } else {
        text
    })
}

fn tracklist(mut screen: Screen) -> Screen {
    screen
        .fields
        .push(Field::multiline("lines", "Tracklist, one track per line", ""));
    screen.fields.push(Field::path(
        "file",
        "Or a file",
        "",
        "Text, CSV, M3U, or M3U8",
        Picker::File("Tracklists", TRACKLIST_FILES),
    ));
    screen
        .actions
        .push(Action::run("Find matches", true, |screen| {
            let pasted = screen.text("lines").trim().to_owned();
            let path = screen.text("file").trim().to_owned();
            ensure!(
                !pasted.is_empty() || !path.is_empty(),
                "Paste a tracklist or choose a file first."
            );
            ensure!(
                pasted.is_empty() || path.is_empty(),
                "There is a pasted tracklist and a file. Clear one of them."
            );
            Ok(work(move |backend| {
                if path.is_empty() {
                    tracklist_result(backend, &pasted, "From a tracklist")
                } else {
                    let name = Path::new(&path)
                        .file_stem()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    tracklist_result(backend, &read_tracklist(&path)?, &name)
                }
            }))
        }));
    screen
}

/// Lines are only matched for you when the match is sure.
fn review_text(lines: usize, unsure: usize, unmatched: usize) -> String {
    let mut text = if lines == 1 { "1 line.".to_owned() } else { format!("{lines} lines.") };
    match unsure {
        0 => {}
        1 => text.push_str(" 1 has suggestions to choose from."),
        count => text.push_str(&format!(" {count} have suggestions to choose from.")),
    }
    match unmatched {
        0 => {}
        1 => text.push_str(" 1 has no match."),
        count => text.push_str(&format!(" {count} have no match.")),
    }
    text.push_str(if unsure + unmatched == 0 {
        " All are matched."
    } else {
        " Lines without a track stay empty slots."
    });
    text
}

fn tracklist_result(backend: &Backend, lines: &str, name: &str) -> Result<Screen> {
    let results = backend.run("matchTracklist", json!({"text": lines}))?;
    let matches = array(&results);
    ensure!(!matches.is_empty(), "No tracks found in this tracklist.");
    let mut screen = Screen::titled("Review the tracklist", "");
    screen.keeps_all_rows = true;
    screen
        .fields
        .push(Field::text("name", "Set name", name, "Set name"));
    let mut queries = Vec::new();
    for (index, item) in matches.iter().enumerate() {
        queries.push(text(&item["query"]).to_owned());
        screen.rows.push(match_row(
            index,
            item,
            text(&item["line"]),
            "No match, keep an empty slot",
        ));
    }
    let count = |suggested: bool| {
        let rows = matches.iter().zip(&screen.rows);
        rows.filter(|(item, row)| row.options.index == 0 && item["track"].is_null() != suggested).count()
    };
    screen.description = review_text(matches.len(), count(true), count(false));
    screen
        .actions
        .push(Action::run("Create set", true, move |screen| {
            let name = screen.text("name").trim().to_owned();
            ensure!(!name.is_empty(), "Enter a set name.");
            let items: Vec<_> = queries
                .iter()
                .zip(&screen.rows)
                .map(|(query, row)| json!({"query": query, "trackId": row.options.value()}))
                .collect();
            Ok(reload(move |backend| {
                let set = backend.run(
                    "createSetFromMatches",
                    json!({"name": name, "items": items}),
                )?;
                let mut screen = Screen::titled("Set created", name);
                screen.then = Some(format!("set:{}", id(&set)));
                Ok(screen)
            }))
        }));
    Ok(screen)
}

fn track_search(
    backend: &Backend,
    target: TrackTarget,
    requested: String,
    query: String,
) -> Result<Screen> {
    let results = if query.is_empty() {
        Value::Null
    } else {
        backend.run("search", json!({"query": query}))?
    };
    let mut tracks: Vec<_> = array(&results)
        .iter()
        .filter(|track| {
            !matches!(target, TrackTarget::Reference)
                || track["bpm"].as_f64().is_some_and(|bpm| bpm > 0.0)
        })
        .collect();
    if tracks.len() > 1 {
        tracks.sort_by_cached_key(|track| track_name(track).to_lowercase());
    }
    let heading = match target {
        TrackTarget::Reference => "Find a reference track".into(),
        TrackTarget::SetList(_) => format!("Find a match for {requested}"),
    };
    let mut screen = Screen::titled(
        heading,
        "Search by artist, title, or another catalog field.",
    );
    screen.fields.push(Field::text(
        "query",
        "Search library",
        &query,
        "Artist or track title",
    ));
    screen.status = match tracks.len() {
        0 if query.is_empty() => "Enter a search term to find tracks.".into(),
        0 => "No matches. Try a shorter search.".into(),
        1 => "1 track found".into(),
        count => format!("{count} tracks found"),
    };
    for track in tracks {
        let title = track_name(track);
        let id = id(track).to_owned();
        let missing = track["missing"] == true;
        let album = text(&track["album"]);
        let detail = if missing { "Audio file missing" } else { album };
        let label = title.clone();
        let track_id = id.clone();
        let mut result =
            Row::info(title, detail).action(Action::run("Use this track", true, move |_| {
                Ok(CommandResult::ChooseTrack {
                    target,
                    label: label.clone(),
                    id: track_id.clone(),
                })
            }));
        if !missing {
            result = result.extra(Action::audition(&id));
        }
        screen.rows.push(result);
    }
    screen
        .actions
        .push(Action::run("Search", true, move |screen| {
            let requested = requested.clone();
            let query = screen.text("query").trim().to_owned();
            Ok(reload(move |backend| {
                track_search(backend, target, requested, query)
            }))
        }));
    Ok(screen)
}

fn format_ms_clock(seconds: f64) -> String {
    let millis = (seconds.max(0.0) * 1000.0).round() as u64;
    format!(
        "{}:{:02}.{:03}",
        millis / 60_000,
        (millis / 1000) % 60,
        millis % 1000
    )
}

#[cfg(test)]
mod tracklist_tests {
    use super::*;

    #[test]
    fn a_saved_playlist_without_a_header_is_read_as_one() {
        let folder = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &[u8]| {
            let path = folder.path().join(name);
            std::fs::write(&path, text).unwrap();
            read_tracklist(path.to_str().unwrap()).unwrap()
        };
        assert_eq!(file("a.M3U8", b"/music/One.mp3"), "#EXTM3U\n/music/One.mp3");
        assert_eq!(file("b.m3u", b"#EXTM3U\nx.mp3"), "#EXTM3U\nx.mp3");
        assert_eq!(file("c.txt", b"Caf\xe9 - One"), "Caf\u{fffd} - One");
        assert!(read_tracklist("/nowhere/at/all.txt").is_err());
    }

    #[test]
    fn only_a_file_of_a_sane_size_is_read_as_a_tracklist() {
        let folder = tempfile::tempdir().unwrap();
        for path in ["/dev/null", folder.path().to_str().unwrap()] {
            let error = read_tracklist(path).unwrap_err().to_string();
            assert!(error.ends_with("is not a file with a tracklist."), "{error}");
        }
        let link = folder.path().join("null.txt");
        std::os::unix::fs::symlink("/dev/null", &link).unwrap();
        assert!(read_tracklist(link.to_str().unwrap()).is_err());
        let file = folder.path().join("long.txt");
        std::fs::write(&file, vec![b'a'; TRACKLIST_LIMIT as usize]).unwrap();
        assert!(read_tracklist(file.to_str().unwrap()).is_ok());
        std::fs::write(&file, vec![b'a'; TRACKLIST_LIMIT as usize + 1]).unwrap();
        let error = read_tracklist(file.to_str().unwrap()).unwrap_err().to_string();
        assert_eq!(error, "This file is too large for a tracklist.");
    }

    #[test]
    fn the_review_counts_every_line_that_has_no_track_yet() {
        assert_eq!(review_text(1, 0, 0), "1 line. All are matched.");
        assert_eq!(
            review_text(4, 1, 1),
            "4 lines. 1 has suggestions to choose from. 1 has no match. Lines without a track stay empty slots."
        );
        assert_eq!(review_text(3, 0, 2), "3 lines. 2 have no match. Lines without a track stay empty slots.");
    }
}
