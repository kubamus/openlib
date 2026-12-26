//! Fits the energy estimates to the tracks the user marked as references.

use super::*;

pub(super) fn open(backend: &Backend) -> Result<Screen> {
    let scale = request(backend, "energyScale")?;
    let preview = request(backend, "tuneEnergyScale")?;
    Ok(screen(&scale, &preview))
}

fn screen(scale: &Value, preview: &Value) -> Screen {
    let mut screen = Screen::new(Page::Energy);
    let references = array(&preview["references"]);
    let possible = preview["possible"] == true;
    let tuned = scale["tuned"] == true;
    let moved = preview["moved"].as_u64().unwrap_or_default();
    if references.is_empty() {
        screen.rows.push(Row::info(
            "No reference tracks yet",
            "Pick a few tracks you know, from calm to intense. For each one, set its energy and estimate it. Then switch on “Use as a reference” in Track details.",
        ));
    } else {
        for problem in array(&preview["problems"]).iter().filter_map(Value::as_str) {
            screen
                .rows
                .push(Row::info("Check this reference first", problem));
        }
        if possible {
            screen.rows.push(change_row(preview, moved));
        }
        screen.rows.extend(references.iter().map(reference_row));
    }
    screen.status = status(scale, tuned);
    if tuned {
        screen
            .actions
            .push(Action::run("Reset to the standard scale", false, |_| {
                Ok(change(|backend| {
                    backend.run("resetEnergyScale", json!({}))?;
                    let mut screen = open(backend)?;
                    screen.status = "Estimates are back on the standard scale.".into();
                    Ok(screen)
                }))
            }));
    }
    let settled = tuned && scale["referencesChanged"] != true;
    if possible && !settled {
        screen.actions.push(Action::run("Apply", true, |_| {
            Ok(change(|backend| {
                let result = backend.run("tuneEnergyScale", json!({"apply": true}))?;
                let moved = result["moved"].as_u64().unwrap_or_default();
                let mut screen = open(backend)?;
                screen.status = format!("Estimates tuned. {} changed level.", tracks(moved));
                Ok(screen)
            }))
        }));
    }
    screen
}

fn status(scale: &Value, tuned: bool) -> String {
    let count = scale["estimated"].as_u64().unwrap_or_default();
    let mut text = if tuned {
        "Estimates use your scale."
    } else {
        "Estimates use the standard scale."
    }
    .to_owned();
    text.push_str(&format!(
        " {} {} an estimate.",
        tracks(count),
        if count == 1 { "shows" } else { "show" }
    ));
    let stale = scale["stale"].as_u64().unwrap_or_default();
    if stale > 0 {
        text.push_str(&format!(
            " {} changed since and need{} a new one.",
            tracks(stale),
            if stale == 1 { "s" } else { "" }
        ));
    }
    text
}

fn change_row(preview: &Value, moved: u64) -> Row {
    if moved == 0 {
        return Row::info(
            "No track would change level",
            "The estimates agree with your references.",
        );
    }
    let shown: Vec<_> = array(&preview["movedTracks"])
        .iter()
        .take(5)
        .map(|track| format!("{} {} → {}", name(track), track["from"], track["to"]))
        .collect();
    let more = moved as usize - shown.len();
    let more = if more == 0 {
        String::new()
    } else {
        format!(", and {more} more")
    };
    Row::info(
        format!("{} would change level", tracks(moved)),
        format!("{}{more}. Energy you set yourself stays.", shown.join(", ")),
    )
}

fn reference_row(reference: &Value) -> Row {
    let set = &reference["level"];
    let detail = match reference["scaleLevel"].as_u64() {
        Some(estimate) => format!("Set to {set} by you · estimated {estimate}"),
        None if set.is_null() => "Not used".into(),
        None => format!("Set to {set} by you · not used, because it has no current estimate"),
    };
    let track = id(reference).to_owned();
    Row::info(name(reference), detail).extra(Action::run("Stop using", false, move |_| {
        let track = track.clone();
        Ok(change(move |backend| {
            backend.run(
                "updateTrack",
                json!({"id": track, "changes": {"energyReference": false}}),
            )?;
            open(backend)
        }))
    }))
}

fn name(track: &Value) -> String {
    match text(&track["title"]).trim() {
        "" => "Untitled track".into(),
        title => format!("“{title}”"),
    }
}

fn tracks(count: u64) -> String {
    format!("{count} {}", if count == 1 { "track" } else { "tracks" })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(screen: &Screen) -> Vec<&str> {
        screen
            .actions
            .iter()
            .map(|action| action.label.as_str())
            .collect()
    }

    fn reference(title: &str) -> Value {
        json!({"id": title, "title": title, "level": 8, "raw": 0.5, "scaleLevel": 6, "usable": true})
    }

    #[test]
    fn without_references_the_page_says_how_to_make_them() {
        let screen = screen(
            &json!({"tuned": false, "estimated": 1, "stale": 0}),
            &json!({"possible": false, "problems": ["Mark a track"], "references": []}),
        );
        assert_eq!(screen.rows.len(), 1);
        assert!(screen.rows[0].detail.contains("Use as a reference"));
        assert!(labels(&screen).is_empty());
        assert_eq!(
            screen.status,
            "Estimates use the standard scale. 1 track shows an estimate."
        );
    }

    #[test]
    fn a_contradiction_is_told_and_cannot_be_applied() {
        let screen = screen(
            &json!({"tuned": true, "referencesChanged": true, "estimated": 4, "stale": 2}),
            &json!({"possible": false, "problems": ["“A” measures lower than “B”"],
                "references": [reference("A"), reference("B")], "moved": 0}),
        );
        assert_eq!(screen.rows.len(), 3);
        assert_eq!(screen.rows[0].detail, "“A” measures lower than “B”");
        assert_eq!(screen.rows[1].detail, "Set to 8 by you · estimated 6");
        assert_eq!(labels(&screen), ["Reset to the standard scale"]);
        assert!(
            screen
                .status
                .ends_with("2 tracks changed since and need a new one.")
        );
    }

    #[test]
    fn the_preview_counts_before_apply() {
        let moved: Vec<_> = (0..7)
            .map(|index| json!({"id": "x", "title": format!("T{index}"), "from": 5, "to": 6}))
            .collect();
        let preview = json!({"possible": true, "problems": [], "references": [reference("A")],
            "moved": 7, "movedTracks": moved});
        let page = screen(
            &json!({"tuned": false, "referencesChanged": true}),
            &preview,
        );
        assert_eq!(page.rows[0].title, "7 tracks would change level");
        assert!(page.rows[0].detail.contains("“T4” 5 → 6, and 2 more."));
        assert_eq!(labels(&page), ["Apply"]);
        // Applied already: nothing is left to do but to reset.
        let page = screen(
            &json!({"tuned": true, "referencesChanged": false}),
            &json!({"possible": true, "problems": [], "references": [reference("A")], "moved": 0}),
        );
        assert_eq!(labels(&page), ["Reset to the standard scale"]);
    }
}
