use openlib::platform::Canonical;
use openlib::{Backend, PlaylistGone};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, thread::sleep, time::Duration};

struct App {
    dir: tempfile::TempDir,
    backend: Backend,
}

impl App {
    fn new(tracks: &[Value]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let backend = Backend::open(&dir.path().join("catalog.sqlite")).unwrap();
        let app = Self { dir, backend };
        for track in tracks {
            app.add(track.clone());
        }
        app
    }

    /// Five tracks by five artists that all fit each other. `a` comes first.
    fn simple() -> Self {
        Self::new(&["a", "b", "c", "d", "e"].map(|id| track(id, 124, "8A")))
    }

    fn add(&self, mut track: Value) {
        let id = track["id"].as_str().unwrap().to_owned();
        let path = self.path(&format!("{id}.wav"));
        fs::write(&path, b"audio").unwrap();
        track["path"] = json!(path);
        self.database()
            .execute(
                "INSERT INTO tracks VALUES (?, ?, ?)",
                params![id, path.to_str(), track.to_string()],
            )
            .unwrap();
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().canonical().unwrap().join(name)
    }

    fn database(&self) -> Connection {
        Connection::open(self.path("catalog.sqlite")).unwrap()
    }

    fn call(&self, action: &str, payload: Value) -> Value {
        self.backend
            .run(action, payload)
            .unwrap_or_else(|error| panic!("{action}: {error:#}"))
    }

    fn fails(&self, action: &str, payload: Value, message: &str) {
        let error = self.backend.run(action, payload.clone());
        let error = error.expect_err(&format!("{action} {payload} should fail"));
        assert_eq!(format!("{error:#}"), message, "{action} {payload}");
    }

    /// A set with a slot for each id, "-" for an empty one.
    fn set(&self, ids: &[&str]) -> Value {
        let items: Vec<_> = ids
            .iter()
            .map(|&id| json!({"query": "", "trackId": (id != "-").then_some(id)}))
            .collect();
        self.call(
            "createSetFromMatches",
            json!({"name": "Friday", "items": items}),
        )
    }

    fn edit(&self, set: &Value, payload: Value) -> Value {
        self.on("editSet", set, payload)
    }

    /// Runs an action on a set.
    fn on(&self, action: &str, set: &Value, mut payload: Value) -> Value {
        payload["id"] = set["id"].clone();
        self.call(action, payload)
    }

    fn suggest(&self, set: &Value, index: usize, options: Value) -> Value {
        let slot = &set["slots"][index]["id"];
        self.on(
            "suggestSlot",
            set,
            json!({"slotId": slot, "options": options}),
        )
    }

    fn rules(&self, set: &Value, rules: Value) -> Value {
        self.on("updateSet", set, json!({"changes": {"rules": rules}}))
    }

    fn play(&self, id: &str, minutes: i64) {
        self.play_at(id, minutes * 60_000);
    }

    fn play_at(&self, id: &str, at: i64) {
        self.database()
            .execute(
                "INSERT INTO play_events (track_id, started_at) VALUES (?, ?)",
                params![id, at],
            )
            .unwrap();
    }

    /// Everything a read must leave alone.
    fn stored(&self) -> Vec<String> {
        let db = self.database();
        let mut all = Vec::new();
        for query in [
            "SELECT data FROM sets",
            "SELECT before || after FROM set_history",
            "SELECT key || value FROM settings",
            "SELECT data FROM tracks",
        ] {
            let mut query = db.prepare(query).unwrap();
            let rows = query.query_map([], |row| row.get(0)).unwrap();
            all.extend(rows.map(Result::unwrap));
        }
        all
    }
}

fn track(id: &str, bpm: impl Into<Value>, key: &str) -> Value {
    json!({"id": id, "title": id.to_uppercase(), "artist": format!("Artist {id}"), "genre": "House",
        "bpm": bpm.into(), "key": key, "duration": 300, "tags": [], "archived": false,
        "incoming": false, "addedAt": "2026-06-01T12:00:00Z"})
}

fn with(mut track: Value, fields: Value) -> Value {
    for (name, value) in fields.as_object().unwrap() {
        track[name] = value.clone();
    }
    track
}

fn ids(result: &Value) -> Vec<&str> {
    let rows = result["rows"].as_array().unwrap().iter();
    rows.map(|row| row["trackId"].as_str().unwrap()).collect()
}

fn order(set: &Value) -> Vec<&str> {
    let slots = set["slots"].as_array().unwrap().iter();
    slots
        .map(|slot| slot["trackId"].as_str().unwrap_or("-"))
        .collect()
}

fn slot(set: &Value, index: usize) -> &Value {
    &set["slots"][index]["id"]
}

fn pins(set: &Value) -> Vec<bool> {
    let slots = set["slots"].as_array().unwrap().iter();
    slots.map(|slot| slot["pinned"] == true).collect()
}

fn texts(row: &Value) -> Vec<&str> {
    let reasons = row["reasons"].as_array().unwrap().iter();
    reasons
        .map(|reason| reason["text"].as_str().unwrap())
        .collect()
}

#[test]
fn explains_each_suggestion() {
    let app = App::new(&[
        track("before", 124, "8A"),
        track("after", 123, "9A"),
        with(
            track("best", 125, "8A"),
            json!({"energyManual": 7, "genre": "Deep House", "tags": ["Late", "Vocal"], "rating": 4}),
        ),
        track("plain", 124, "9A"),
        track("clash", 124, "2A"),
        track("unknown", Value::Null, "8A"),
        with(track("archived", 124, "8A"), json!({"archived": true})),
        with(track("incoming", 124, "8A"), json!({"incoming": true})),
        track("away", 124, "8A"),
    ]);
    fs::remove_file(app.path("away.wav")).unwrap();
    let set = app.set(&["before", "-", "after"]);
    let curve = json!({"shape": "custom", "low": 10, "high": 100,
        "points": [{"at": 0, "energy": 75}, {"at": 10000, "energy": 75}]});
    let set = app.on("updateSet", &set, json!({"changes": {"curve": curve}}));
    let before = app.stored();
    let result = app.suggest(
        &set,
        1,
        json!({"prefer": {"genres": ["deep house"], "tags": ["vocal", "Dark"], "rating": true}}),
    );
    assert_eq!(app.stored(), before, "a read writes nothing");
    assert_eq!(ids(&result), ["best", "plain"]);
    let best = &result["rows"][0];
    assert_eq!(
        texts(best),
        [
            "In +1 BPM, same key · Out −2 BPM, key up",
            "energy 7, plan 7.5",
            "Deep House",
            "Vocal",
            "4 stars"
        ]
    );
    assert_eq!(best["reasons"][0]["in"]["rating"], "smooth");
    assert_eq!(best["reasons"][1]["fits"], true);
    assert_eq!(best["warnings"], json!([]));
    assert_eq!(
        (&best["energyLevel"], &best["energySource"], &best["bpm"]),
        (&json!(7), &json!("manual"), &json!(125.0))
    );
    let plain = &result["rows"][1];
    assert_eq!(plain["warnings"][0]["kind"], "noEnergy");
    assert_eq!(
        (&result["slot"], &result["target"], &result["revision"]),
        (&json!(2), &json!(7.5), &set["revision"])
    );
    assert_eq!(
        (
            &result["current"],
            &result["previous"]["trackId"],
            &result["next"]["slot"]
        ),
        (&Value::Null, &json!("before"), &json!(3))
    );
    assert_eq!(
        result["unknown"],
        json!({"bpm": 1, "key": 0, "energy": 0, "vibe": 0})
    );
    assert_eq!(result["leftOut"], 1);
    assert_eq!(result["loosen"][0]["label"], "Any BPM");
    assert_eq!(
        result["loosen"][0]["change"],
        json!({"options": {"bpm": "any"}})
    );
    assert_eq!(result["options"]["halfDouble"], true);
    assert_eq!(
        (&result["total"], &result["message"]),
        (&json!(2), &Value::Null)
    );
}

#[test]
fn suggests_for_filled_new_and_paged_slots() {
    let app = App::simple();
    let set = app.set(&["a", "b"]);
    let result = app.suggest(&set, 1, json!({}));
    assert_eq!(ids(&result), ["c", "d", "e"], "not the track that is there");
    assert_eq!(result["current"]["trackId"], "b");
    for at in 0..=2 {
        let result = app.on("suggestSlot", &set, json!({"at": at}));
        assert_eq!(ids(&result), ["c", "d", "e"]);
        assert_eq!(
            (&result["slot"], &result["at"]),
            (&json!(at + 1), &json!(at))
        );
        assert_eq!(result["previous"].is_null(), at == 0);
        assert_eq!(result["next"].is_null(), at == 2);
        let mix = result["rows"][0]["reasons"][0]["text"].as_str().unwrap();
        assert_eq!(
            (mix.contains("In "), mix.contains("Out ")),
            (at > 0, at < 2)
        );
    }
    // The end is where it is when the question has its turn.
    let end = |at: u64| {
        let result = app.on("suggestSlot", &set, json!({"at": "end"}));
        assert_eq!(
            (&result["at"], &result["slot"]),
            (&json!(at), &json!(at + 1))
        );
        assert!(result["slotId"].is_null() && result["next"].is_null());
        (
            result["previous"]["trackId"].clone(),
            result["revision"].clone(),
        )
    };
    assert_eq!(end(2), (json!("b"), json!(1)));
    let longer = app.edit(&set, json!({"op": "insert", "trackIds": ["c"]}));
    assert_eq!(end(3), (json!("c"), longer["revision"].clone()));
    app.on("undoSet", &set, json!({}));
    let page = app.on(
        "suggestSlot",
        &set,
        json!({"at": 0, "limit": 1, "offset": 1}),
    );
    assert_eq!((ids(&page), &page["total"]), (vec!["d"], &json!(3)));

    let id = &set["id"];
    for (payload, message) in [
        (json!({"id": id}), "Choose either a position or a slot."),
        (
            json!({"id": id, "at": 0, "slotId": slot(&set, 0)}),
            "Choose either a position or a slot.",
        ),
        (
            json!({"id": id, "at": 3}),
            "Choose a position inside the set.",
        ),
        (
            json!({"id": id, "at": "start"}),
            "Choose a position inside the set.",
        ),
        (
            json!({"id": id, "slotId": "no"}),
            "That slot is no longer in the set.",
        ),
        (
            json!({"id": id, "at": 0, "limit": 0}),
            "Show 1 to 200 suggestions at a time.",
        ),
        (
            json!({"id": id, "at": 0, "offset": 0.5}),
            "The offset must be a whole number.",
        ),
        (
            json!({"id": id, "at": 0, "expectedRevision": 9}),
            "This set changed since it was opened. Try again on the current set.",
        ),
    ] {
        app.fails("suggestSlot", payload, message);
    }

    // A neighbour that left the library is named, not a reason to refuse everything.
    app.call("deleteTracks", json!({"ids": ["a"]}));
    let result = app.suggest(&set, 1, json!({}));
    assert_eq!(result["previous"]["inLibrary"], false);
    assert_eq!(
        result["notes"],
        json!(["Slot 1 is not in your library, so it is not compared."])
    );
    assert_eq!(ids(&result), ["c", "d", "e"]);
}

#[test]
fn suggests_after_a_track_without_a_set() {
    let app = App::simple();
    app.add(track("far", 140, "8A"));
    app.add(track("bare", Value::Null, ""));
    let before = app.stored();
    let after = |id: &str, options: Value| {
        let payload = json!({"afterTrackId": id, "options": options});
        app.call("suggestSlot", payload)
    };
    let found = after("a", json!({}));
    assert_eq!(ids(&found), ["b", "c", "d", "e"]);
    assert_eq!(found["afterTrackId"], "a");
    assert_eq!(found["revision"], Value::Null);
    assert_eq!(
        (&found["previous"]["trackId"], &found["next"]),
        (&json!("a"), &Value::Null)
    );
    // Never the track itself, and no rule of a set to loosen.
    let same = after("a", json!({"filters": {"genres": ["None"]}}));
    assert_eq!(same["total"], 0);
    assert_eq!(same["loosen"][0]["label"], "Any genre");
    assert_eq!(same["loosen"][0]["adds"], 4);
    assert_eq!(same["loosen"].as_array().unwrap().len(), 1);
    // The next page, and what cannot be compared.
    let page = json!({"afterTrackId": "a", "offset": 3, "limit": 2});
    assert_eq!(ids(&app.call("suggestSlot", page)), ["e"]);
    assert_eq!(
        after("bare", json!({}))["notes"],
        json!(["This track has no BPM and no key, so neither is compared."])
    );
    app.fails(
        "suggestSlot",
        json!({"afterTrackId": "gone"}),
        "That track is no longer in your library.",
    );
    assert_eq!(app.stored(), before);
}

#[test]
fn filters_narrow_the_library() {
    let noon = |day: u32| {
        let local = chrono::NaiveDate::from_ymd_opt(2026, 6, day).unwrap();
        let time = local.and_hms_opt(23, 30, 0).unwrap();
        let time = time.and_local_timezone(chrono::Local).unwrap();
        json!(time.with_timezone(&chrono::Utc).to_rfc3339())
    };
    let app = App::new(&[
        with(
            track("a", 124, "8A"),
            json!({"genre": "Deep House", "addedAt": noon(1)}),
        ),
        with(
            track("b", 62, "8A"),
            json!({"tags": ["Late", "Vocal"], "addedAt": noon(2)}),
        ),
        with(
            track("c", 126, "8A"),
            json!({"energyManual": 8, "addedAt": noon(3)}),
        ),
        with(
            track("d", 122, "8A"),
            json!({"tags": ["late"], "energyManual": 3, "addedAt": ""}),
        ),
    ]);
    let manual = app.call(
        "createPlaylist",
        json!({"name": "Manual", "trackIds": ["b", "c"]}),
    );
    let smart = app.call(
        "createPlaylist",
        json!({"name": "Smart", "match": "all",
            "smartRules": [{"field": "bpm", "operator": "gte", "value": 124}]}),
    );
    let set = app.set(&["-"]);
    for (filters, expected) in [
        (json!({"genres": ["deep house", "Techno"]}), vec!["a"]),
        (json!({"tags": ["LATE"]}), vec!["b", "d"]),
        (json!({"tags": ["late", "vocal"]}), vec!["b"]),
        (json!({"bpm": {"min": 122, "max": 124}}), vec!["a", "d"]),
        (json!({"energy": {"max": 7}}), vec!["d"]),
        (json!({"addedFrom": "2026-06-02"}), vec!["b", "c"]),
        (
            json!({"addedFrom": "2026-06-01", "addedTo": "2026-06-02"}),
            vec!["a", "b"],
        ),
        (json!({"playlistId": manual["id"]}), vec!["b", "c"]),
        (json!({"playlistId": smart["id"]}), vec!["a", "c"]),
        (
            json!({"playlistId": manual["id"], "energy": {"min": 8}}),
            vec!["c"],
        ),
    ] {
        let result = app.suggest(&set, 0, json!({"filters": filters}));
        assert_eq!(ids(&result), expected, "{filters}");
        assert!(!result["loosen"].as_array().unwrap().is_empty());
    }

    app.call("deletePlaylist", json!({"id": manual["id"]}));
    let options = json!({"filters": {"playlistId": manual["id"]}});
    for action in ["suggestSlot", "previewFill"] {
        let mut payload = json!({"id": set["id"], "options": options});
        if action == "suggestSlot" {
            payload["at"] = json!(0);
        }
        let error = app.backend.run(action, payload).unwrap_err();
        let gone = error.downcast_ref::<PlaylistGone>().unwrap();
        assert_eq!(manual["id"], gone.id.as_str());
        assert_eq!(
            error.to_string(),
            "The playlist to suggest from no longer exists. Choose another one or clear that filter."
        );
    }
}

#[test]
fn set_rules_hold_for_suggestions_and_are_one_undo_step() {
    let app = App::simple();
    let set = app.set(&["a", "-", "b"]);
    assert_eq!(
        set["rules"],
        json!({"noRepeats": true, "artistSpacing": 0, "skipSessions": 0})
    );
    // Two sessions, the later one with “d”.
    for (id, minutes) in [("c", 0), ("c", 5), ("d", 100)] {
        app.play(id, minutes);
    }
    assert_eq!(ids(&app.suggest(&set, 1, json!({}))), ["c", "d", "e"]);
    let changed = app.rules(&set, json!({"skipSessions": 1, "noRepeats": false}));
    assert_eq!(changed["undo"], "Change set rules");
    let result = app.suggest(&set, 1, json!({}));
    assert_eq!(ids(&result), ["a", "b", "c", "e"]);
    assert_eq!(
        result["rows"][0]["warnings"][0]["text"],
        "Already in slot 1"
    );
    let session = json!({"rule": "skipSessions", "label": "Include recent sessions", "adds": 1,
        "change": {"rules": {"skipSessions": 0}}});
    assert_eq!(result["loosen"], json!([session]));
    let changed = app.rules(&set, json!({"skipSessions": 2}));
    assert_eq!(changed["rules"]["noRepeats"], false, "the rest stays");
    assert_eq!(ids(&app.suggest(&set, 1, json!({}))), ["a", "b", "e"]);

    let copy = app.on("duplicateSet", &set, json!({}));
    assert_eq!(copy["rules"], changed["rules"]);
    let undone = app.on("undoSet", &set, json!({}));
    assert_eq!(undone["rules"]["skipSessions"], 1);
    assert_eq!(
        app.on("redoSet", &set, json!({}))["rules"],
        changed["rules"]
    );
    assert_eq!(app.rules(&set, json!(null))["rules"], set["rules"]);
    for (rules, message) in [
        (json!(3), "Set rules must be an object."),
        (json!({"mood": 1}), "Unknown set rule: mood."),
        (json!({"noRepeats": 1}), "No repeats must be on or off."),
        (
            json!({"artistSpacing": 21}),
            "Artist spacing is a whole number from 0 to 20.",
        ),
        (
            json!({"skipSessions": 1.5}),
            "Recent sessions to skip is a whole number from 0 to 50.",
        ),
    ] {
        let payload = json!({"id": set["id"], "changes": {"rules": rules}});
        app.fails("updateSet", payload, message);
    }
}

#[test]
fn pins_follow_the_track_through_every_edit() {
    let app = App::simple();
    let set = app.set(&["a", "b", "c", "-"]);
    let pinned = app.edit(
        &set,
        json!({"op": "pin", "slotIds": [slot(&set, 1)], "pinned": true}),
    );
    assert_eq!(
        (&pinned["undo"], pins(&pinned)),
        (&json!("Pin B"), vec![false, true, false, false])
    );
    let same = app.edit(
        &set,
        json!({"op": "pin", "slotIds": [slot(&set, 1)], "pinned": true}),
    );
    assert_eq!(same["revision"], pinned["revision"]);
    let copy = app.on("duplicateSet", &set, json!({}));
    assert_eq!(pins(&copy), pins(&pinned));

    let b = slot(&set, 1);
    let same = app.edit(&set, json!({"op": "fill", "slotId": b, "trackId": "b"}));
    assert_eq!(pins(&same), pins(&pinned), "the same track is not a change");
    for (payload, expected) in [
        (
            json!({"op": "move", "slotIds": [b], "to": 0}),
            vec![true, false, false, false],
        ),
        (
            json!({"op": "insert", "empty": 1, "at": 0}),
            vec![false, false, true, false, false],
        ),
        (
            json!({"op": "fill", "slotId": b, "trackId": "d"}),
            vec![false; 4],
        ),
        (
            json!({"op": "fill", "slotId": b, "trackIds": ["d", "e"]}),
            vec![false; 5],
        ),
        (json!({"op": "clear", "slotId": b}), vec![false; 4]),
        (json!({"op": "remove", "slotIds": [b]}), vec![false; 3]),
        (json!({"op": "shelve", "slotIds": [b]}), vec![false; 3]),
        (
            json!({"op": "pin", "slotIds": [b], "pinned": false}),
            vec![false; 4],
        ),
    ] {
        let edited = app.edit(&set, payload.clone());
        assert_eq!(pins(&edited), expected, "{payload}");
        assert_eq!(pins(&app.on("undoSet", &set, json!({}))), pins(&pinned));
        assert_eq!(pins(&app.on("redoSet", &set, json!({}))), expected);
        app.on("undoSet", &set, json!({}));
    }
    // Back from Maybe it is not pinned, and what it replaces loses its pin.
    app.edit(&set, json!({"op": "shelfAdd", "trackIds": ["e"]}));
    let edited = app.edit(&set, json!({"op": "unshelve", "trackId": "e", "slotId": b}));
    assert_eq!((order(&edited)[1], pins(&edited)[1]), ("e", false));

    let id = &set["id"];
    app.fails(
        "editSet",
        json!({"id": id, "op": "pin", "slotIds": [slot(&set, 3)], "pinned": true}),
        "Only a slot with a track can be pinned.",
    );
    app.fails(
        "editSet",
        json!({"id": id, "op": "pin", "slotIds": [b]}),
        "Choose whether to pin or unpin.",
    );
    let all = json!([slot(&set, 0), slot(&set, 1), slot(&set, 2)]);
    let edited = app.edit(&set, json!({"op": "pin", "slotIds": all, "pinned": true}));
    assert_eq!(edited["undo"], "Pin 3 slots");
    app.call("deleteSet", json!({"id": id}));
    let back = app.call("restoreDeletedSet", json!({"id": id}));
    assert_eq!(pins(&back), [true, true, true, false]);
}

#[test]
fn fills_empty_slots_as_shown_and_in_one_step() {
    let app = App::new(&[
        track("a", 120, "8A"),
        track("b", 122, "8A"),
        track("c", 125, "8A"),
        track("d", 128, "8A"),
        track("far", 170, "8A"),
    ]);
    let items = json!([
        {"query": "", "trackId": "a"}, {"query": "", "trackId": null},
        {"query": "", "trackId": null}, {"query": "", "trackId": "d"},
        {"query": "Lost - Song", "trackId": null}, {"query": "", "trackId": null},
    ]);
    let set = app.call(
        "createSetFromMatches",
        json!({"name": "Friday", "items": items}),
    );
    let before = app.stored();
    let plan = app.on("previewFill", &set, json!({"skip": [slot(&set, 5)]}));
    assert_eq!(app.stored(), before, "a preview writes nothing");
    // The first choice is the one a suggestion for that slot puts first.
    assert_eq!(
        plan["slots"][0]["row"]["trackId"],
        ids(&app.suggest(&set, 1, json!({})))[0]
    );
    assert_eq!(
        plan["assignments"],
        json!([{"slotId": slot(&set, 1), "trackId": "b"}, {"slotId": slot(&set, 2), "trackId": "c"}])
    );
    assert_eq!(
        texts(&plan["slots"][0]["row"]),
        ["In +2 BPM, same key · Out +3 BPM, same key"]
    );
    assert_eq!((&plan["filled"], &plan["left"]), (&json!(2), &json!(0)));
    let skipped = plan["skipped"].as_array().unwrap();
    assert_eq!(
        [&skipped[0]["reason"], &skipped[1]["reason"]],
        [
            "This line of your tracklist has no match yet.",
            "You left this slot out."
        ]
    );
    assert_eq!(
        (&plan["before"]["unknown"], &plan["after"]["unknown"]),
        (&json!(5), &json!(2))
    );
    assert_eq!(plan["after"]["estimatedSeconds"], 4 * 300 - 3 * 32);

    let all = app.on("previewFill", &set, json!({"includeNamed": true}));
    let hole = &all["slots"][2];
    assert_eq!((&hole["slot"], &hole["row"]), (&json!(5), &Value::Null));
    assert_eq!(hole["title"], "Lost - Song");
    assert!(
        hole["reason"]
            .as_str()
            .unwrap()
            .starts_with("No track fits here. “")
    );

    let payload = json!({"op": "fillEmpty", "assignments": plan["assignments"],
        "expectedRevision": plan["revision"]});
    let filled = app.edit(&set, payload.clone());
    assert_eq!(filled["undo"], "Fill 2 empty slots");
    assert_eq!(order(&filled), ["a", "b", "c", "d", "-", "-"]);
    let mut stale = payload;
    stale["id"] = set["id"].clone();
    app.fails(
        "editSet",
        stale,
        "This set changed since it was opened. Try again on the current set.",
    );
    let undone = app.on("undoSet", &set, json!({}));
    assert_eq!(undone["slots"], set["slots"]);
    assert_eq!(order(&app.on("redoSet", &set, json!({}))), order(&filled));

    let (free, next) = (slot(&set, 4), slot(&set, 5));
    for (assignments, message) in [
        (
            json!([{"slotId": slot(&set, 0), "trackId": "far"}]),
            "That slot already has a track.",
        ),
        (
            json!([{"slotId": "no", "trackId": "far"}]),
            "That slot is no longer in the set.",
        ),
        (
            json!([{"slotId": free, "trackId": "far"}, {"slotId": free, "trackId": "a"}]),
            "Fill each slot once.",
        ),
        (
            json!([{"slotId": free, "trackId": "far"}, {"slotId": next, "trackId": "no"}]),
            "Track no longer exists.",
        ),
        (json!(3), "Assignments must be a list."),
    ] {
        let payload = json!({"id": set["id"], "op": "fillEmpty", "assignments": assignments});
        app.fails("editSet", payload, message);
    }
    let same = app.edit(&set, json!({"op": "fillEmpty", "assignments": []}));
    assert_eq!(
        (order(&same), &same["undo"]),
        (order(&filled), &json!("Fill 2 empty slots"))
    );
    assert_eq!(
        app.on("previewFill", &app.set(&["a"]), json!({}))["message"],
        "This set has no empty slots."
    );
}

#[test]
fn reorders_only_what_may_move_and_only_for_the_better() {
    let app = App::new(&[
        track("a", 120, "8A"),
        track("b", 140, "8A"),
        track("c", 121, "8A"),
        track("d", 141, "8A"),
        track("gone", 120, "8A"),
    ]);
    let set = app.set(&["a", "b", "c", "d", "-", "gone"]);
    app.call("deleteTracks", json!({"ids": ["gone"]}));
    let set = app.edit(
        &set,
        json!({"op": "pin", "slotIds": [slot(&set, 0)], "pinned": true}),
    );
    let before = app.stored();
    let plan = app.on(
        "previewReorder",
        &set,
        json!({"expectedRevision": set["revision"]}),
    );
    assert_eq!(app.stored(), before);
    assert_eq!(
        (&plan["better"], &plan["message"]),
        (&json!(true), &Value::Null)
    );
    assert_eq!(
        (&plan["before"]["weak"], &plan["after"]["weak"]),
        (&json!(3), &json!(1))
    );
    let new = plan["order"].as_array().unwrap();
    for index in [0, 4, 5] {
        assert_eq!(new[index], *slot(&set, index));
    }
    assert_eq!(plan["moves"].as_array().unwrap().len(), 2);
    assert_eq!(
        (&plan["moves"][0]["from"], &plan["moves"][0]["to"]),
        (&json!(3), &json!(2))
    );
    assert_eq!(plan["transitions"][0]["reason"], "+1 BPM, same key");
    assert_eq!(plan["transitions"][0]["changed"], true);

    let payload =
        json!({"op": "reorder", "order": plan["order"], "expectedRevision": plan["revision"]});
    let reordered = app.edit(&set, payload);
    assert_eq!(reordered["undo"], "Reorder set");
    assert_eq!(order(&reordered), ["a", "c", "b", "d", "-", "gone"]);
    assert_eq!(pins(&reordered)[0], true);
    let weak = |set: &Value| {
        let transitions = set["transitions"].as_array().unwrap().iter();
        transitions.filter(|mix| mix["rating"] == "weak").count()
    };
    assert_eq!(weak(&reordered), 1);
    let again = app.on("previewReorder", &set, json!({}));
    assert_eq!(
        again["message"],
        "No order with fewer weak transitions was found."
    );
    assert_eq!(
        (&again["better"], &again["moves"]),
        (&json!(false), &json!([]))
    );
    let same = app.edit(&set, json!({"op": "reorder", "order": again["order"]}));
    assert_eq!(same["revision"], reordered["revision"]);
    assert_eq!(order(&app.on("undoSet", &set, json!({}))), order(&set));
    assert_eq!(
        order(&app.on("redoSet", &set, json!({}))),
        order(&reordered)
    );
    app.on("undoSet", &set, json!({}));

    let slots: Vec<_> = (0..6).map(|index| slot(&set, index).clone()).collect();
    let keep = "Pinned, empty and missing slots must keep their place.";
    let every = "The new order must name every slot of the set once.";
    let swapped = |a: usize, b: usize| {
        let mut order = slots.clone();
        order.swap(a, b);
        json!(order)
    };
    let mut twice = slots.clone();
    twice[1] = slots[2].clone();
    for (order, message) in [
        (swapped(0, 1), keep),
        (swapped(3, 4), keep),
        (swapped(3, 5), keep),
        (json!(twice), every),
        (json!(slots[..5]), every),
        (json!(["x"]), every),
        (json!(5), "The new order must be a list."),
    ] {
        let payload = json!({"id": set["id"], "op": "reorder", "order": order});
        app.fails("editSet", payload, message);
    }
    assert_eq!(
        app.on("previewReorder", &app.set(&["a", "c"]), json!({}))["message"],
        "This set has no weak transitions."
    );
    let stuck = app.set(&["a", "b"]);
    let pin = json!({"op": "pin", "slotIds": [slot(&stuck, 0)], "pinned": true});
    app.edit(&stuck, pin);
    assert_eq!(
        app.on("previewReorder", &stuck, json!({}))["message"],
        "Fewer than two tracks can change places."
    );
}

#[test]
fn backups_carry_rules_pins_and_presets_but_not_learning() {
    let app = App::simple();
    let set = app.set(&["a", "-"]);
    app.rules(&set, json!({"artistSpacing": 2}));
    let set = app.edit(
        &set,
        json!({"op": "pin", "slotIds": [slot(&set, 0)], "pinned": true}),
    );
    app.call(
        "saveSuggestPreset",
        json!({"name": "Warm-up", "options": {"bpm": 0}}),
    );
    app.call("rememberSuggestOptions", json!({"options": {"key": "off"}}));
    let presets = app.call("suggestPresets", json!({}));
    app.call("setSuggestLearning", json!({"on": true}));
    let backup = app.path("backup.sqlite");
    app.call("backup", json!({"path": backup}));

    app.call("setSuggestLearning", json!({"on": false}));
    app.rules(&set, json!(null));
    app.call(
        "deleteSuggestPreset",
        json!({"id": presets["presets"][0]["id"]}),
    );
    app.call("restore", json!({"path": backup}));
    let restored = app.call("getSet", json!({"id": set["id"]}));
    assert_eq!(
        (&restored["rules"], &restored["slots"]),
        (&set["rules"], &set["slots"])
    );
    assert_eq!(app.call("suggestPresets", json!({})), presets);
    assert_eq!(app.call("suggestLearning", json!({}))["on"], false);

    let altered = app.path("altered.sqlite");
    for (change, reason) in [
        (
            "json_set(data, '$.rules', json('{\"artistSpacing\":21}'))",
            "Artist spacing is a whole number from 0 to 20.",
        ),
        (
            "json_set(data, '$.slots[1].pinned', json('true'))",
            "An empty slot of a set is pinned.",
        ),
    ] {
        fs::copy(&backup, &altered).unwrap();
        let db = Connection::open(&altered).unwrap();
        db.execute(&format!("UPDATE sets SET data = {change}"), [])
            .unwrap();
        app.fails(
            "restore",
            json!({"path": altered}),
            &format!("The backup contains invalid sets.: {reason}"),
        );
    }
    // From before this feature: defaults, and no presets.
    fs::copy(&backup, &altered).unwrap();
    Connection::open(&altered)
        .unwrap()
        .execute_batch(
            "UPDATE sets SET data = json_remove(data, '$.rules', '$.slots[0].pinned');
             DELETE FROM settings WHERE key LIKE 'suggest%';",
        )
        .unwrap();
    app.call("restore", json!({"path": altered}));
    let old = app.call("getSet", json!({"id": set["id"]}));
    assert_eq!(
        (&old["rules"]["artistSpacing"], pins(&old)),
        (&json!(0), vec![false; 2])
    );
    assert_eq!(
        app.call("suggestPresets", json!({})),
        json!({"presets": [], "last": null})
    );
}

#[test]
fn a_backup_with_unreadable_presets_leaves_the_ones_here() {
    let app = App::simple();
    let options = json!({"filters": {"genres": ["House"]}});
    app.call(
        "saveSuggestPreset",
        json!({"name": "Mine", "options": options}),
    );
    let presets = app.call("suggestPresets", json!({}));
    let backup = app.path("backup.sqlite");
    app.call("backup", json!({"path": backup}));
    let restore = |change: &str| {
        let altered = app.path("altered.sqlite");
        fs::copy(&backup, &altered).unwrap();
        let change = format!("UPDATE settings SET value = {change} WHERE key LIKE 'suggestP%'");
        Connection::open(&altered)
            .unwrap()
            .execute(&change, [])
            .unwrap();
        app.call("restore", json!({"path": altered}));
        app.call("suggestPresets", json!({}))
    };
    assert_eq!(restore("json_set(value, '$.version', 2)"), presets);
    assert_eq!(restore("'{'"), presets);
    // One without its options would otherwise come back meaning the whole library.
    let without = restore("json_remove(value, '$.presets[0].options')");
    assert_eq!(without["presets"], json!([]));
}

#[test]
fn listening_now_does_not_make_a_track_recent() {
    let app = App::simple();
    let set = app.set(&["a", "-"]);
    app.play("b", 0);
    app.call("recordPlayback", json!({"id": "c"}));
    app.rules(&set, json!({"skipSessions": 1}));
    // The session of “c” is still going on, so the last one is that of “b”.
    assert_eq!(ids(&app.suggest(&set, 1, json!({}))), ["c", "d", "e"]);
}

#[test]
fn hints_for_a_hole_do_not_count_what_the_plan_used() {
    let app = App::new(&[track("a", 120, "8A"), track("b", 150, "8A")]);
    let set = app.set(&["a", "-", "-"]);
    let plan = app.on("previewFill", &set, json!({}));
    assert_eq!(plan["slots"][1]["row"]["trackId"], "b");
    let filled = app.edit(
        &set,
        json!({"op": "fillEmpty", "assignments": plan["assignments"]}),
    );
    let then = app.suggest(&filled, 1, json!({}));
    let hole = &plan["slots"][0];
    assert_eq!(hole["loosen"], then["loosen"]);
    assert_eq!(hole["loosenPair"], then["loosenPair"]);
    assert_ne!(hole["loosen"][0]["label"], "Any BPM");
}

#[test]
fn a_full_set_takes_suggestions_for_its_slots_only() {
    let app = App::simple();
    let set = app.set(&["-"; 1000]);
    for at in [json!(1000), json!("end")] {
        app.fails(
            "suggestSlot",
            json!({"id": set["id"], "at": at}),
            "A set can hold at most 1,000 slots.",
        );
    }
    assert_eq!(app.suggest(&set, 0, json!({}))["total"], 5);
}

#[test]
fn a_lonely_slot_is_only_explained_while_something_would_be_compared() {
    let app = App::simple();
    let set = app.set(&["-"]);
    assert_eq!(
        app.suggest(&set, 0, json!({}))["notes"],
        json!(["There is no track on either side, so BPM and key are not compared."])
    );
    let off = app.suggest(&set, 0, json!({"bpm": "any", "key": "off"}));
    assert_eq!(off["notes"], json!([]));
}

#[test]
fn sets_and_steps_from_before_rules_still_work() {
    let app = App::simple();
    let set = app.set(&["a", "b"]);
    app.on("updateSet", &set, json!({"changes": {"name": "Renamed"}}));
    // Nothing about rules or pins is stored until they are used, so this is the old form.
    assert!(
        app.stored()[..2]
            .iter()
            .all(|data| !data.contains("rules") && !data.contains("pinned"))
    );
    let undone = app.on("undoSet", &set, json!({}));
    assert_eq!(
        (&undone["name"], &undone["rules"]),
        (&json!("Friday"), &set["rules"])
    );
    assert_eq!(pins(&undone), [false, false]);
}

#[test]
fn presets_are_named_once_and_checked() {
    let app = App::simple();
    let save = |name: &str| app.call("saveSuggestPreset", json!({"name": name, "options": {}}));
    let first = save(" Warm-up ");
    save("closing");
    let names = |shown: &Value| {
        let list = shown["presets"].as_array().unwrap().iter();
        list.map(|preset| preset["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(&app.call("suggestPresets", json!({}))),
        ["closing", "Warm-up"]
    );
    let id = &first["savedId"];
    let changed = app.call(
        "saveSuggestPreset",
        json!({"id": id, "name": "WARM-UP", "options": {"bpm": "any"}}),
    );
    assert_eq!(names(&changed), ["closing", "WARM-UP"]);
    assert_eq!(changed["presets"][1]["options"]["bpm"], "any");
    let taken = "There is already a preset called “closing”.";
    for (action, payload, message) in [
        ("saveSuggestPreset", json!({"name": "Closing"}), taken),
        (
            "renameSuggestPreset",
            json!({"id": id, "name": "CLOSING"}),
            taken,
        ),
        (
            "saveSuggestPreset",
            json!({"name": " "}),
            "Enter a preset name.",
        ),
        (
            "saveSuggestPreset",
            json!({"name": "x".repeat(101)}),
            "A preset name can hold at most 100 characters.",
        ),
        (
            "saveSuggestPreset",
            json!({"name": "x", "options": {"noRepeats": true}}),
            "Unknown suggestion option: noRepeats.",
        ),
        (
            "deleteSuggestPreset",
            json!({"id": "no"}),
            "That preset no longer exists.",
        ),
    ] {
        app.fails(action, payload, message);
    }
    let renamed = app.call("renameSuggestPreset", json!({"id": id, "name": "Early"}));
    assert_eq!(names(&renamed), ["closing", "Early"]);
    let last = app.call(
        "rememberSuggestOptions",
        json!({"options": {"key": "strict"}}),
    );
    assert_eq!(last["last"]["key"], "strict");
    let deleted = app.call("deleteSuggestPreset", json!({"id": id}));
    assert_eq!(
        (names(&deleted), &deleted["last"]),
        (vec!["closing".into()], &last["last"])
    );
    for index in 1..50 {
        save(&format!("Preset {index}"));
    }
    app.fails(
        "saveSuggestPreset",
        json!({"name": "One more"}),
        "You can save at most 50 presets.",
    );
}

#[test]
fn learning_is_off_until_asked_and_forgets_on_reset() {
    let app = App::simple();
    let open = app.set(&["a", "-"]);
    // “e” was kept twice, “d” only ever cut, and “b” is cut and kept in one set: kept.
    app.set(&["e"]);
    let other = app.set(&["e", "b"]);
    app.edit(&other, json!({"op": "shelfAdd", "trackIds": ["d", "b"]}));
    app.edit(&open, json!({"op": "shelfAdd", "trackIds": ["c"]}));
    app.play("e", 0);
    app.play("e", 5);
    app.play("e", 100);
    let suggested = || app.suggest(&open, 1, json!({}));
    assert_eq!(ids(&suggested()), ["b", "c", "d", "e"]);
    let state = app.call("suggestLearning", json!({}));
    assert_eq!(
        state,
        json!({"on": false, "since": null, "sets": 3, "sessions": 2, "kept": 3, "cut": 2, "played": 1})
    );

    app.call("setSuggestLearning", json!({"on": true}));
    let result = suggested();
    assert_eq!(ids(&result), ["e", "b", "c", "d"]);
    let last = |row: usize| texts(&result["rows"][row]).last().unwrap().to_string();
    assert_eq!(last(0), "kept in 2 sets, played in 2 sessions");
    assert_eq!(last(1), "kept in 1 set");
    // The open set does not count.
    assert_eq!(last(2), "In same tempo, same key");
    assert_eq!(last(3), "cut from 1 set");
    assert_eq!(result["rows"][3]["reasons"][1]["effect"], "down");

    sleep(Duration::from_millis(5));
    let reset = app.call("resetSuggestLearning", json!({}));
    assert_eq!(
        (&reset["on"], &reset["sets"], &reset["played"]),
        (&json!(true), &json!(0), &json!(0))
    );
    assert!(reset["since"].is_string());
    assert_eq!(ids(&suggested()), ["b", "c", "d", "e"]);
    // Nor does a set whose date says nothing.
    app.database()
        .execute(
            "UPDATE sets SET data = json_set(data, '$.createdAt', '') WHERE id = ?",
            [other["id"].as_str()],
        )
        .unwrap();
    assert_eq!(app.call("suggestLearning", json!({}))["sets"], 0);
    let history = app.call("playHistory", json!({}));
    assert_eq!(history[0]["plays"], 3, "a reset deletes nothing");
    sleep(Duration::from_millis(5));
    app.set(&["d"]);
    app.call("recordPlayback", json!({"id": "d"}));
    assert_eq!(ids(&suggested())[0], "d");
    app.call("setSuggestLearning", json!({"on": false}));
    assert_eq!(ids(&suggested()), ["b", "c", "d", "e"]);
    app.fails(
        "setSuggestLearning",
        json!({}),
        "Learning must be on or off.",
    );
}

#[test]
fn a_kept_track_that_no_longer_fits_is_named() {
    let app = App::simple();
    let set = app.set(&["a", "-"]);
    let kept = |id: &str| {
        let payload = json!({"at": 2, "limit": 1, "keepTrackId": id});
        app.on("suggestSlot", &set, payload)["gone"].clone()
    };
    assert_eq!(kept("e"), Value::Null, "it is on a later page");
    assert_eq!(kept("a"), "a");
}

#[test]
fn a_surprise_changes_nothing() {
    let app = App::simple();
    let set = app.set(&["a", "-"]);
    let before = app.stored();
    let payload = json!({"at": 2, "surprise": true, "notTrackId": "b"});
    for _ in 0..20 {
        let result = app.on("suggestSlot", &set, payload.clone());
        let pick = result["pick"]["trackId"].as_str().unwrap();
        assert!(["c", "d", "e"].contains(&pick), "{pick}");
    }
    assert_eq!(app.stored(), before);
}
