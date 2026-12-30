//! Settings for matches: whether they learn from the user's sets, and from what.

use super::*;

pub(super) fn open(backend: &Backend) -> Result<Screen> {
    Ok(screen(&request(backend, "suggestLearning")?))
}

fn screen(state: &Value) -> Screen {
    let on = state["on"] == true;
    let mut screen = Screen::new(Page::Suggestions);
    screen.keeps_fields = true;
    let mut switch = Field::toggle("learn", "Learn from my sets", on);
    switch.live = Some(Arc::new(|screen: &Screen| {
        let on = screen.checked("learn");
        Ok(reload(move |backend| {
            Ok(self::screen(
                &backend.run("setSuggestLearning", json!({"on": on}))?,
            ))
        }))
    }));
    screen.fields.push(switch);
    screen.rows.push(Row::info(
        "What it looks at",
        system::words("The sets that hold a track, the tracks you left in Maybe, and what you played. It moves a track up or down only a little, and everything stays on this Mac."),
    ));
    screen.rows.push(Row::info("What it knows", known(state)));
    screen.actions.push(Action::run("Start over…", false, |_| {
        Ok(work(|_| Ok(ask())))
    }));
    screen
}

fn ask() -> Screen {
    let mut screen = Screen::titled(
        "Start over?",
        "Matches forget what they know about your tracks and count from now on. Your sets and your play history stay as they are.",
    );
    screen
        .actions
        .push(Action::run("Forget and start over", true, |_| {
            Ok(finish_review(false, |backend| {
                let mut screen = screen_after(backend, "resetSuggestLearning")?;
                screen.status = "Counting starts now. Your sets and history are unchanged.".into();
                Ok(screen)
            }))
        }));
    screen
}

fn screen_after(backend: &Backend, action: &str) -> Result<Screen> {
    Ok(screen(&request(backend, action)?))
}

fn known(state: &Value) -> String {
    let number = |field: &str, noun: &str| {
        let count = state[field].as_u64().unwrap_or_default() as usize;
        crate::desktop::sets::count(count, noun)
    };
    let mut words = format!(
        "{} kept in {}, {} left in Maybe, {} played in {}.",
        number("kept", "track"),
        number("sets", "set"),
        number("cut", "track"),
        number("played", "track"),
        number("sessions", "session"),
    );
    if let Ok(since) = chrono::DateTime::parse_from_rfc3339(text(&state["since"])) {
        let day = since.with_timezone(&chrono::Local);
        words.push_str(&format!(
            " Counted since {}.",
            day.format("%-d %B %Y, %H:%M")
        ));
    }
    if state["on"] != true {
        words.push_str(" Not used while this is off.");
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_says_what_it_knows_and_whether_it_is_used() {
        let mut state = json!({
            "on": false, "since": null, "sets": 12, "sessions": 1, "kept": 80, "cut": 9, "played": 40,
        });
        assert_eq!(
            known(&state),
            "80 tracks kept in 12 sets, 9 tracks left in Maybe, 40 tracks played in 1 session. \
             Not used while this is off."
        );
        assert!(!screen(&state).checked("learn"));
        state["on"] = json!(true);
        state["since"] = json!("2026-06-12T19:00:00Z");
        assert!(
            known(&state).contains("Counted since 12 June 2026")
                || known(&state).contains("13 June")
        );
        assert!(screen(&state).checked("learn"));
    }

    #[test]
    fn starting_over_asks_and_keeps_sets_and_the_switch() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let backend = Backend::open(&directory.path().join("library.sqlite"))?;
        backend.run("setSuggestLearning", json!({"on": true}))?;
        assert!(
            ask()
                .description
                .contains("sets and your play history stay")
        );
        assert!(screen_after(&backend, "resetSuggestLearning")?.checked("learn"));
        let state = request(&backend, "suggestLearning")?;
        assert!(state["since"].is_string());
        Ok(())
    }
}
