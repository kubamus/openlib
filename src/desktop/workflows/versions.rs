use super::*;

pub(super) fn open(backend: &Backend, context: Context) -> Result<Screen> {
    let groups = request(backend, "listTrackVersions")?;
    if let [selected] = context.selected.as_slice()
        && let Some(group) = array(&groups).iter().find(|group| {
            array(&group["tracks"])
                .iter()
                .any(|track| id(track) == selected)
        })
    {
        return review_group(group, "");
    }
    index(&groups)
}

fn group_title(group: &Value) -> String {
    format!("{} · {}", text(&group["artist"]), text(&group["title"]))
}

fn index(groups: &Value) -> Result<Screen> {
    let mut screen = Screen::new(Page::Versions);
    let groups = array(groups);
    screen.status = match groups.len() {
        0 => "No groups found. Tracks need matching artist and title plus an edition label such as (Clean) or (Extended Mix).".to_owned(),
        1 => "1 version group".to_owned(),
        count => format!("{count} version groups"),
    };
    for group in groups {
        let key = text(&group["key"]).to_owned();
        let tracks = array(&group["tracks"]);
        let details = format!("{} tracks", tracks.len());
        screen
            .rows
            .push(Row::info(group_title(group), details).action(Action::run(
                "Compare versions",
                false,
                move |_| {
                    let key = key.clone();
                    Ok(work(move |backend| review(backend, &key, "")))
                },
            )));
    }
    Ok(screen)
}

fn review(backend: &Backend, key: &str, status: &str) -> Result<Screen> {
    let groups = backend.run("listTrackVersions", json!({"key": key}))?;
    let group = array(&groups)
        .first()
        .context("This version group is no longer available.")?;
    review_group(group, status)
}

fn review_group(group: &Value, status: &str) -> Result<Screen> {
    let key = text(&group["key"]).to_owned();
    let mut screen = Screen::titled(
        group_title(group),
        "Audition two versions to compare at the same elapsed time. The first audition starts at the beginning. A preferred version is just a label; all tracks, cues, and playlists stay as they are.",
    );
    screen.status = status.to_owned();
    for track in array(&group["tracks"]) {
        let track_id = id(track);
        let edition = text(&track["versionLabel"]);
        let preferred = group["preferredId"] == track_id;
        let mut details = vec![track_name(track), filename(text(&track["path"])).to_owned()];
        if track["missing"] == true {
            details.push("Missing audio".into());
        } else if let Some(duration) = track["duration"].as_f64().filter(|n| *n > 0.0) {
            let time = duration.round() as u64;
            details.push(format!("{}:{:02}", time / 60, time % 60));
        }
        let cue_count = array(&track["cues"]).len();
        details.push(format!(
            "{cue_count} cue{}",
            if cue_count == 1 { "" } else { "s" }
        ));
        let mut row = Row::info(
            if preferred {
                format!("{edition} · Preferred")
            } else {
                edition.to_owned()
            },
            details.join(" · "),
        );
        if track["missing"] != true {
            row.audition_id = track_id.to_owned();
            let id = track_id.to_owned();
            row = row.action(Action::run("Audition", false, move |_| {
                Ok(CommandResult::AuditionVersion(id.clone()))
            }));
        }
        if !preferred {
            let key = key.clone();
            let id = track_id.to_owned();
            row = row.extra(Action::run("Mark preferred", false, move |_| {
                let (key, id) = (key.clone(), id.clone());
                Ok(reload(move |backend| {
                    backend.run(
                        "setPreferredTrackVersion",
                        json!({"key": key, "trackId": id}),
                    )?;
                    review(
                        backend,
                        &key,
                        "Preferred version saved. All versions remain in your library.",
                    )
                }))
            }));
        }
        screen.rows.push(row);
    }
    if !group["preferredId"].is_null() {
        screen
            .actions
            .push(Action::run("Clear preference", false, move |_| {
                let key = key.clone();
                Ok(reload(move |backend| {
                    backend.run(
                        "setPreferredTrackVersion",
                        json!({"key": key, "trackId": null}),
                    )?;
                    review(backend, &key, "Preferred version cleared.")
                }))
            }));
    }
    screen
        .actions
        .push(Action::run("All version groups", false, |_| {
            Ok(reload(|backend| {
                index(&request(backend, "listTrackVersions")?)
            }))
        }));
    Ok(screen)
}
