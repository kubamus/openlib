use openlib::Backend;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

struct App {
    dir: tempfile::TempDir,
    backend: Backend,
}

impl App {
    /// A catalog with four tracks: `one`, `two`, `three` and `four`.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let backend = Backend::open(&dir.path().join("catalog.sqlite")).unwrap();
        let app = Self { dir, backend };
        let tracks: Vec<_> = [
            ("one", "Night Driver", 124, "8A", 300),
            ("two", "River Glow", 62, "8B", 240),
            ("three", "Second Light", 126, "9A", 200),
            ("four", "Slow Dance", 140, "2A", 100),
        ]
        .into_iter()
        .map(|(id, title, bpm, key, duration)| {
            json!({"id": id, "path": app.path(&format!("{id}.wav")), "title": title,
                "artist": "Dusk Harbor", "bpm": bpm, "key": key, "duration": duration})
        })
        .collect();
        app.import(tracks);
        app
    }

    /// Imports tracks, then gives each the id it was listed with.
    fn import(&self, tracks: Vec<Value>) {
        let paths: Vec<_> = tracks
            .iter()
            .map(|track| (track["id"].clone(), track["path"].clone()))
            .collect();
        self.call("importLibraryData", json!({ "tracks": tracks }));
        let mut db = self.database();
        let transaction = db.transaction().unwrap();
        for (id, path) in paths {
            transaction
                .execute(
                    "UPDATE tracks SET id = ?1, data = json_set(data, '$.id', ?1) WHERE path = ?2",
                    params![id.as_str(), path.as_str()],
                )
                .unwrap();
        }
        transaction.commit().unwrap();
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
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
        let error = self
            .backend
            .run(action, payload.clone())
            .expect_err(&format!("{action} {payload} should fail"));
        assert_eq!(format!("{error:#}"), message, "{action} {payload}");
    }

    fn create(&self, ids: &[&str]) -> Value {
        self.call("createSet", json!({"name": "Friday", "trackIds": ids}))
    }

    fn get(&self, set: &Value) -> Value {
        self.call("getSet", json!({"id": set["id"]}))
    }

    fn edit(&self, set: &Value, mut payload: Value) -> Value {
        payload["id"] = set["id"].clone();
        self.call("editSet", payload)
    }

    /// Applies an edit, then checks its name and that undo and redo restore both sides.
    fn step(&self, set: &Value, payload: Value, name: &str) -> Value {
        let before = self.get(set);
        let after = self.edit(set, payload);
        assert_eq!(after["undo"], name);
        assert_eq!(after["redo"], Value::Null);
        assert_eq!(after["revision"], before["revision"].as_u64().unwrap() + 1);
        let undone = self.call("undoSet", json!({"id": set["id"]}));
        assert_eq!(contents(&undone), contents(&before), "undo {name}");
        assert_eq!(undone["redo"], name);
        assert_eq!(undone["undo"], before["undo"]);
        let redone = self.call("redoSet", json!({"id": set["id"]}));
        assert_eq!(contents(&redone), contents(&after), "redo {name}");
        assert_eq!(redone["undo"], name);
        redone
    }
}

fn contents(set: &Value) -> Value {
    json!([
        set["name"],
        set["date"],
        set["targetSeconds"],
        set["overlapSeconds"],
        set["slots"],
        set["shelf"]
    ])
}

/// Track ids in slot order, "-" for an empty slot.
fn order(set: &Value) -> Vec<&str> {
    set["slots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|slot| slot["trackId"].as_str().unwrap_or("-"))
        .collect()
}

fn shelf(set: &Value) -> Vec<&str> {
    set["shelf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["trackId"].as_str().unwrap())
        .collect()
}

fn slot(set: &Value, index: usize) -> &Value {
    &set["slots"][index]["id"]
}

#[test]
fn every_edit_has_a_name_and_can_be_undone_and_redone() {
    let app = App::new();
    let set = app.create(&["one", "two"]);
    assert_eq!(order(&set), ["one", "two"]);
    assert_eq!(
        (&set["revision"], &set["undo"], &set["redo"]),
        (&json!(1), &Value::Null, &Value::Null)
    );
    assert_eq!(set["overlapSeconds"], 32);

    let set = app.step(
        &set,
        json!({"op":"insert", "trackIds":["three", "one", "one"], "at":1}),
        "Add 3 tracks",
    );
    assert_eq!(order(&set), ["one", "three", "one", "one", "two"]);
    let ids: std::collections::HashSet<_> = (0..5).map(|i| slot(&set, i).to_string()).collect();
    assert_eq!(ids.len(), 5, "repeated tracks still have their own slots");

    let set = app.step(&set, json!({"op":"insert", "empty":2}), "Add 2 empty slots");
    assert_eq!(order(&set), ["one", "three", "one", "one", "two", "-", "-"]);
    let set = app.step(
        &set,
        json!({"op":"fill", "slotId":slot(&set, 5), "trackId":"four"}),
        "Add Slow Dance",
    );
    let set = app.step(
        &set,
        json!({"op":"fill", "slotId":slot(&set, 5), "trackId":"two"}),
        "Replace Slow Dance with River Glow",
    );
    let kept = slot(&set, 5).clone();
    let set = app.step(
        &set,
        json!({"op":"clear", "slotId":&kept}),
        "Clear River Glow",
    );
    assert_eq!(slot(&set, 5), &kept);
    assert_eq!(order(&set).len(), 7);
    let set = app.step(
        &set,
        json!({"op":"remove", "slotIds":[slot(&set, 5), slot(&set, 6)]}),
        "Remove 2 slots",
    );
    let set = app.step(
        &set,
        json!({"op":"move", "slotIds":[slot(&set, 1)], "to":0}),
        "Move Second Light",
    );
    assert_eq!(order(&set), ["three", "one", "one", "one", "two"]);

    // Two slots of one track: the shelf holds it once, and only once ever.
    let set = app.step(
        &set,
        json!({"op":"shelve", "slotIds":[slot(&set, 1), slot(&set, 2)]}),
        "Move 2 slots to Maybe",
    );
    assert_eq!(
        (order(&set), shelf(&set)),
        (vec!["three", "one", "two"], vec!["one"])
    );
    let set = app.step(
        &set,
        json!({"op":"shelve", "slotIds":[slot(&set, 1)]}),
        "Move Night Driver to Maybe",
    );
    assert_eq!(shelf(&set), ["one"]);
    let set = app.step(
        &set,
        json!({"op":"shelfAdd", "trackIds":["four", "one", "four"]}),
        "Add Slow Dance to Maybe",
    );
    let set = app.step(
        &set,
        json!({"op":"shelfRemove", "trackIds":["four", "nothing"]}),
        "Remove Slow Dance from Maybe",
    );
    let set = app.step(
        &set,
        json!({"op":"unshelve", "trackId":"one", "at":0}),
        "Add Night Driver from Maybe",
    );
    assert_eq!(
        (order(&set), shelf(&set)),
        (vec!["one", "three", "two"], vec![])
    );
    let set = app.edit(&set, json!({"op":"shelfAdd", "trackIds":["four"]}));
    let set = app.step(
        &set,
        json!({"op":"unshelve", "trackId":"four", "slotId":slot(&set, 1)}),
        "Replace Second Light with Slow Dance",
    );
    assert_eq!(
        (order(&set), shelf(&set)),
        (vec!["one", "four", "two"], vec![])
    );

    for (changes, name) in [
        (json!({"name":" Saturday "}), "Rename set"),
        (json!({"date":"2028-02-29"}), "Change date"),
        (json!({"targetSeconds":3600}), "Change target length"),
        (json!({"overlapSeconds":0}), "Change overlap"),
        (json!({"name":"Late", "date":null}), "Edit set details"),
    ] {
        let changed = app.call("updateSet", json!({"id":set["id"], "changes":changes}));
        assert_eq!(changed["undo"], name);
        let undone = app.call("undoSet", json!({"id":set["id"]}));
        assert_eq!(undone["redo"], name);
        let redone = app.call("redoSet", json!({"id":set["id"]}));
        assert_eq!(contents(&redone), contents(&changed));
    }
}

#[test]
fn a_new_edit_drops_redo_and_no_ops_record_nothing() {
    let app = App::new();
    let set = app.create(&["one", "two"]);
    let first = app.edit(&set, json!({"op":"insert", "trackIds":["three"]}));
    app.edit(&set, json!({"op":"insert", "trackIds":["four"]}));
    let undone = app.call("undoSet", json!({"id":set["id"]}));
    assert_eq!(undone["redo"], "Add Slow Dance");

    let unchanged = [
        json!({"op":"insert", "trackIds":[]}),
        json!({"op":"insert", "empty":0}),
        json!({"op":"fill", "slotId":slot(&undone, 0), "trackId":"one"}),
        json!({"op":"remove", "slotIds":[]}),
        json!({"op":"shelve", "slotIds":[]}),
        json!({"op":"move", "slotIds":[slot(&undone, 0)], "to":0}),
        json!({"op":"move", "slotIds":[slot(&undone, 0)], "to":1}),
        json!({"op":"shelfAdd", "trackIds":[]}),
        json!({"op":"shelfRemove", "trackIds":["one"]}),
    ];
    for payload in unchanged {
        let same = app.edit(&set, payload.clone());
        assert_eq!(same["revision"], undone["revision"], "{payload}");
        assert_eq!(same["redo"], "Add Slow Dance", "{payload}");
    }
    let same = app.call(
        "updateSet",
        json!({"id":set["id"], "changes":{"name":"Friday"}}),
    );
    assert_eq!(same["revision"], undone["revision"]);

    let branched = app.edit(&set, json!({"op":"insert", "empty":1}));
    assert_eq!(branched["redo"], Value::Null);
    let nothing = app.call("redoSet", json!({"id":set["id"]}));
    assert_eq!(nothing["revision"], branched["revision"]);
    app.call("undoSet", json!({"id":set["id"]}));
    let back = app.call("undoSet", json!({"id":set["id"]}));
    assert_eq!(order(&first), ["one", "two", "three"]);
    assert_eq!(order(&back), ["one", "two"]);
    let start = app.call("undoSet", json!({"id":set["id"]}));
    assert_eq!(start["revision"], back["revision"]);
    assert_eq!(start["undo"], Value::Null);
}

#[test]
fn keeps_the_last_hundred_steps_of_each_set() {
    let app = App::new();
    let set = app.create(&[]);
    let other = app.create(&[]);
    app.edit(&other, json!({"op":"insert", "empty":1}));
    for _ in 0..103 {
        app.edit(&set, json!({"op":"insert", "empty":1}));
    }
    let mut undone = app.get(&set);
    let mut steps = 0;
    while !undone["undo"].is_null() {
        undone = app.call("undoSet", json!({"id":set["id"]}));
        steps += 1;
    }
    assert_eq!((steps, order(&undone).len()), (100, 3));
    assert_eq!(app.get(&other)["undo"], "Add an empty slot");
}

#[test]
fn moves_a_block_to_a_position_in_the_old_list() {
    let app = App::new();
    let set = app.create(&["one", "two", "three", "four"]);
    for (moved, to, expected) in [
        (vec![0], 4, ["two", "three", "four", "one"]),
        (vec![3], 0, ["four", "one", "two", "three"]),
        (vec![1], 2, ["one", "two", "three", "four"]),
        (vec![1], 3, ["one", "three", "two", "four"]),
        // Separate slots gather, keeping their order whatever order they are named in.
        (vec![2, 0], 4, ["two", "four", "one", "three"]),
        (vec![3, 1], 0, ["two", "four", "one", "three"]),
        (vec![0, 3], 2, ["two", "one", "four", "three"]),
        (vec![0, 1, 2, 3], 2, ["one", "two", "three", "four"]),
    ] {
        let ids: Vec<_> = moved.iter().map(|&index| slot(&set, index)).collect();
        let result = app.edit(&set, json!({"op":"move", "slotIds":ids, "to":to}));
        assert_eq!(order(&result), expected, "{moved:?} to {to}");
        app.call("undoSet", json!({"id":set["id"]}));
    }
    app.fails(
        "editSet",
        json!({"id":set["id"], "op":"move", "slotIds":[slot(&set, 0)], "to":5}),
        "Choose a position inside the set.",
    );
}

#[test]
fn rejects_stale_and_invalid_requests() {
    let app = App::new();
    let set = app.create(&["one"]);
    let id = &set["id"];
    app.edit(
        &set,
        json!({"op":"insert", "empty":1, "expectedRevision":1}),
    );
    let stale = "This set changed since it was opened. Try again on the current set.";
    for action in ["editSet", "updateSet", "undoSet", "redoSet", "deleteSet"] {
        app.fails(
            action,
            json!({"id":id, "op":"insert", "empty":1, "changes":{}, "expectedRevision":1}),
            stale,
        );
    }
    let current = app.get(&set);
    assert_eq!(current["revision"], 2);
    // Undo moves the revision on, so an older view stays stale.
    let undone = app.call("undoSet", json!({"id":id, "expectedRevision":2}));
    assert_eq!(undone["revision"], 3);

    let filled = slot(&set, 0);
    for (payload, message) in [
        (json!({"op":"insert"}), "Add either tracks or empty slots."),
        (
            json!({"op":"insert", "trackIds":["one"], "empty":1}),
            "Add either tracks or empty slots.",
        ),
        (
            json!({"op":"insert", "trackIds":["gone"]}),
            "Track no longer exists.",
        ),
        (
            json!({"op":"insert", "trackIds":"one"}),
            "Track IDs must be a list.",
        ),
        (
            json!({"op":"insert", "trackIds":[1]}),
            "A valid identifier is required.",
        ),
        (
            json!({"op":"insert", "empty":-1}),
            "The number of empty slots must be a whole number.",
        ),
        (
            json!({"op":"insert", "empty":"2"}),
            "The number of empty slots must be a whole number.",
        ),
        (
            json!({"op":"insert", "empty":1001}),
            "A set can hold at most 1,000 slots.",
        ),
        (
            json!({"op":"insert", "empty":1000}),
            "A set can hold at most 1,000 slots.",
        ),
        (
            json!({"op":"insert", "empty":1, "at":2}),
            "Choose a position inside the set.",
        ),
        (
            json!({"op":"insert", "empty":1, "at":-1}),
            "Choose a position inside the set.",
        ),
        (
            json!({"op":"fill", "slotId":"no", "trackId":"one"}),
            "That slot is no longer in the set.",
        ),
        (
            json!({"op":"fill", "slotId":filled, "trackId":"no"}),
            "Track no longer exists.",
        ),
        (
            json!({"op":"remove", "slotIds":[filled, "no"]}),
            "That slot is no longer in the set.",
        ),
        (
            json!({"op":"move", "slotIds":[filled]}),
            "Choose a position inside the set.",
        ),
        (
            json!({"op":"shelfAdd", "trackIds":["no"]}),
            "Track no longer exists.",
        ),
        (
            json!({"op":"unshelve", "trackId":"one"}),
            "That track is no longer on the Maybe shelf.",
        ),
        (json!({"op":"explode"}), "Unknown set edit: explode."),
        (json!({}), "Choose a set edit."),
        (
            json!({"op":"insert", "empty":1, "expectedRevision":"3"}),
            "The expected revision must be a whole number.",
        ),
    ] {
        let mut payload = payload;
        payload["id"] = id.clone();
        app.fails("editSet", payload, message);
    }
    for (field, value, message) in [
        ("name", json!("  "), "Enter a set name."),
        ("name", json!(4), "Enter a set name."),
        ("date", json!("2027-02-29"), "Enter the date as YYYY-MM-DD."),
        ("date", json!("2027-2-9"), "Enter the date as YYYY-MM-DD."),
        ("date", json!("tomorrow"), "Enter the date as YYYY-MM-DD."),
        ("date", json!(2027), "Enter the date as YYYY-MM-DD."),
        (
            "targetSeconds",
            json!(-5),
            "Enter a target length in seconds, up to seven days.",
        ),
        (
            "targetSeconds",
            json!(0),
            "Enter a target length in seconds, up to seven days.",
        ),
        (
            "targetSeconds",
            json!("NaN"),
            "Enter a target length in seconds, up to seven days.",
        ),
        (
            "overlapSeconds",
            json!(301),
            "Enter an overlap from 0 to 300 seconds.",
        ),
        (
            "overlapSeconds",
            json!(-1),
            "Enter an overlap from 0 to 300 seconds.",
        ),
        (
            "overlapSeconds",
            json!(null),
            "Enter an overlap from 0 to 300 seconds.",
        ),
        ("slots", json!([]), "Unknown set field: slots."),
    ] {
        let mut changes = json!({});
        changes[field] = value.clone();
        app.fails("updateSet", json!({"id":id, "changes":changes}), message);
        if !value.is_null() && field != "slots" {
            let mut payload = json!({"name":"New"});
            payload[field] = value;
            app.fails("createSet", payload, message);
        }
    }
    app.fails("createSet", json!({}), "Enter a set name.");
    for action in [
        "getSet",
        "editSet",
        "updateSet",
        "duplicateSet",
        "deleteSet",
        "undoSet",
        "saveSetAsPlaylist",
    ] {
        app.fails(action, json!({"id":"no"}), "Set no longer exists.");
        app.fails(action, json!({"id":7}), "A valid identifier is required.");
    }
    assert_eq!(app.call("listSets", json!({})).as_array().unwrap().len(), 1);
}

#[test]
fn several_tracks_fill_a_slot_and_go_on_after_it_in_one_step() {
    let app = App::new();
    let set = app.create(&["one"]);
    let set = app.edit(&set, json!({"op":"insert", "empty":2}));
    let filled = slot(&set, 1).clone();
    let set = app.step(
        &set,
        json!({"op":"fill", "slotId":&filled, "trackIds":["two", "three"]}),
        "Add 2 tracks",
    );
    assert_eq!(order(&set), ["one", "two", "three", "-"]);
    assert_eq!(slot(&set, 1), &filled);
    let set = app.step(
        &set,
        json!({"op":"fill", "slotId":&filled, "trackIds":["four", "one"]}),
        "Replace River Glow with 2 tracks",
    );
    assert_eq!(order(&set), ["one", "four", "one", "three", "-"]);
    let set = app.step(
        &set,
        json!({"op":"fill", "slotId":slot(&set, 4), "trackIds":["two"]}),
        "Add River Glow",
    );
    app.fails(
        "editSet",
        json!({"id":set["id"], "op":"fill", "slotId":&filled, "trackIds":[]}),
        "Choose a track for this slot.",
    );
    let undone = app.call("undoSet", json!({"id":set["id"]}));
    assert_eq!(order(&undone), ["one", "four", "one", "three", "-"]);
}

#[test]
fn the_undo_step_grows_with_library_edits_only() {
    let app = App::new();
    let step = || {
        let step = app.call("libraryStep", json!({}));
        assert_eq!(app.call("state", json!({}))["undoStep"], step);
        step.as_i64().unwrap()
    };
    let start = step();
    app.create(&["one"]);
    assert_eq!(step(), start);
    let edit = json!({"id":"one", "changes":{"comment":"x"}});
    app.call("updateTrack", edit.clone());
    let edited = step();
    assert!(edited > start);
    app.call("undo", json!({}));
    assert!(step() < edited);
    app.call("updateTrack", edit);
    assert!(step() > edited);
}

#[test]
fn a_set_outlives_its_tracks() {
    let app = App::new();
    let set = app.create(&["one", "three"]);
    app.edit(&set, json!({"op":"shelfAdd", "trackIds":["three"]}));
    let before = app.get(&set);
    assert_eq!(before["slots"][1]["inLibrary"], true);
    assert_eq!(before["transitions"][0]["rating"], "smooth");

    app.call("deleteTracks", json!({"ids":["three"]}));
    let without = app.get(&set);
    assert_eq!(without["revision"], before["revision"]);
    assert_eq!(order(&without), ["one", "three"]);
    assert_eq!(without["slots"][1]["inLibrary"], false);
    assert_eq!(without["slots"][1]["title"], "Second Light");
    assert_eq!(without["shelf"][0]["inLibrary"], false);
    assert_eq!(without["transitions"][0]["rating"], "unknown");
    assert_eq!(without["transitions"][0]["reason"], "track not in library");
    assert_eq!(without["estimatedSeconds"], 300);
    assert_eq!(without["unknownDurations"], 1);
    // It can still be moved and shelved while missing.
    let moved = app.edit(
        &set,
        json!({"op":"move", "slotIds":[slot(&set, 1)], "to":0}),
    );
    assert_eq!(moved["undo"], "Move Second Light");
    app.call("undoSet", json!({"id":set["id"]}));

    app.call("undo", json!({}));
    let again = app.get(&set);
    assert_eq!(again["slots"], before["slots"]);
    assert_eq!(again["transitions"], before["transitions"]);
}

#[test]
fn rates_transitions_and_estimates_length() {
    let app = App::new();
    let set = app.create(&["one", "two", "three", "four"]);
    assert_eq!(set["estimatedSeconds"], 840 - 3 * 32);
    assert_eq!(set["unknownDurations"], 0);
    let transitions = set["transitions"].as_array().unwrap();
    assert_eq!(transitions.len(), 3);
    assert_eq!(transitions[0]["from"], *slot(&set, 0));
    assert_eq!(transitions[0]["to"], *slot(&set, 1));
    assert_eq!(transitions[0]["tempoMode"], "half");
    assert_eq!(transitions[0]["reason"], "half-time, relative key");
    assert_eq!(transitions[2]["rating"], "weak");
    assert_eq!(transitions[2]["reason"], "+14 BPM, key clash");

    // Current library values decide, not those from when the track was added.
    app.call(
        "updateTrack",
        json!({"id":"four", "changes":{"bpm":122, "key":"9A", "title":"Renamed"}}),
    );
    let changed = app.get(&set);
    assert_eq!(changed["transitions"][2]["reason"], "−4 BPM, same key");
    assert_eq!(changed["slots"][3]["title"], "Renamed");

    let holes = app.edit(&set, json!({"op":"insert", "empty":1, "at":1}));
    assert_eq!(holes["transitions"][0]["reason"], "empty slot");
    assert_eq!(holes["estimatedSeconds"], 840 - 3 * 32);
    let long = app.call(
        "updateSet",
        json!({"id":set["id"], "changes":{"overlapSeconds":300}}),
    );
    assert_eq!(long["estimatedSeconds"], 840 - 120 - 100 - 50);
    let empty = app.call("createSet", json!({"name":"Empty"}));
    assert_eq!(
        (&empty["estimatedSeconds"], &empty["transitions"]),
        (&json!(0), &json!([]))
    );
}

#[test]
fn lists_duplicates_deletes_and_restores_sets() {
    let app = App::new();
    let make = |name: &str, date: Value| {
        app.call(
            "createSet",
            json!({"name":name, "date":date, "trackIds":["one"], "targetSeconds":600}),
        )
    };
    let undated = make("Undated", Value::Null);
    let old = make("Old", json!("2026-01-01"));
    let new = make("New", json!("2026-06-01"));
    std::thread::sleep(std::time::Duration::from_millis(5));
    let latest = app.call("createSet", json!({"name":"Latest undated"}));
    let names = || {
        app.call("listSets", json!({}))
            .as_array()
            .unwrap()
            .iter()
            .map(|set| set["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(), ["New", "Old", "Latest undated", "Undated"]);
    let summary = &app.call("listSets", json!({}))[0];
    assert_eq!(
        *summary,
        json!({"id":new["id"], "name":"New", "date":"2026-06-01", "trackCount":1, "slotCount":1,
            "unknownDurations":0, "estimatedSeconds":300, "targetSeconds":600, "updatedAt":new["updatedAt"]})
    );

    app.edit(&old, json!({"op":"insert", "empty":1}));
    app.edit(&old, json!({"op":"shelfAdd", "trackIds":["two"]}));
    let copy = app.call("duplicateSet", json!({"id":old["id"]}));
    let source = app.get(&old);
    assert_eq!(copy["name"], "Old copy");
    assert_eq!(
        (order(&copy), shelf(&copy)),
        (order(&source), shelf(&source))
    );
    assert_ne!(slot(&copy, 0), slot(&source, 0));
    assert_eq!(
        (&copy["undo"], &copy["revision"]),
        (&Value::Null, &json!(1))
    );
    assert_eq!(
        app.call("duplicateSet", json!({"id":old["id"], "name":"Spare"}))["name"],
        "Spare"
    );

    app.call("undoSet", json!({"id":old["id"]}));
    let kept = app.get(&old);
    assert_eq!(
        app.call("deleteSet", json!({"id":old["id"]}))["id"],
        old["id"]
    );
    assert!(!names().contains(&"Old".to_owned()));
    app.fails("getSet", json!({"id":old["id"]}), "Set no longer exists.");
    app.fails(
        "deleteSet",
        json!({"id":old["id"]}),
        "Set no longer exists.",
    );
    let restored = app.call("restoreDeletedSet", json!({"id":old["id"]}));
    assert_eq!(contents(&restored), contents(&kept));
    assert_eq!(
        (&restored["undo"], &restored["redo"]),
        (&kept["undo"], &kept["redo"])
    );
    let gone = "This deleted set can no longer be restored.";
    app.fails("restoreDeletedSet", json!({"id":old["id"]}), gone);

    // Only the twenty most recently deleted sets can come back.
    app.call("deleteSet", json!({"id":undated["id"]}));
    for set in [&old, &latest] {
        app.call("deleteSet", json!({"id":set["id"]}));
    }
    for index in 0..18 {
        let set = app.call("createSet", json!({"name":format!("Extra {index}")}));
        app.call("deleteSet", json!({"id":set["id"]}));
    }
    app.fails("restoreDeletedSet", json!({"id":undated["id"]}), gone);
    app.call("restoreDeletedSet", json!({"id":old["id"]}));
    let rows: i64 = app
        .database()
        .query_row(
            "SELECT COUNT(*) FROM sets WHERE json_extract(data, '$.deleted') IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rows, 19);
}

#[test]
fn saves_a_set_as_an_ordinary_playlist() {
    let app = App::new();
    let set = app.create(&["three", "one", "three", "two"]);
    app.edit(&set, json!({"op":"insert", "empty":1, "at":1}));
    app.call("deleteTracks", json!({"ids":["two"]}));
    let saved = app.call("saveSetAsPlaylist", json!({"id":set["id"]}));
    assert_eq!(saved["playlist"]["name"], "Friday");
    assert_eq!(saved["playlist"]["trackIds"], json!(["three", "one"]));
    assert_eq!(
        (
            &saved["added"],
            &saved["skippedEmpty"],
            &saved["skippedMissing"],
            &saved["skippedRepeats"]
        ),
        (&json!(2), &json!(1), &json!(1), &json!(1))
    );
    let playlists = || app.call("state", json!({}))["playlists"].clone();
    assert_eq!(playlists().as_array().unwrap().len(), 1);
    app.call("undo", json!({}));
    assert_eq!(playlists(), json!([]));
    let named = app.call(
        "saveSetAsPlaylist",
        json!({"id":set["id"], "name":"Export"}),
    );
    assert_eq!(named["playlist"]["name"], "Export");
    app.fails(
        "saveSetAsPlaylist",
        json!({"id":set["id"], "name":" "}),
        "Enter a playlist name.",
    );
    let empty = app.create(&["one"]);
    app.edit(&empty, json!({"op":"insert", "empty":2, "trackIds":null}));
    app.call("deleteTracks", json!({"ids":["one"]}));
    app.fails(
        "saveSetAsPlaylist",
        json!({"id":empty["id"]}),
        "This set has no tracks from your library to save.",
    );
}

#[test]
fn builds_a_set_from_a_tracklist() {
    let app = App::new();
    let text = "1. [00:00] Dusk Harbor - Slow Dance\n\n2. Nobody - Unheard Song\n\
                w/ Dusk Harbor - Night Driver\n[01:02:33] Dusk Harbor - River Glow";
    let matches = app.call("matchTracklist", json!({"text":text}));
    let found: Vec<_> = matches
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["track"]["id"].as_str().unwrap_or("-"))
        .collect();
    assert_eq!(found, ["four", "-", "one", "two"]);
    assert_eq!(matches[0]["line"], "1. [00:00] Dusk Harbor - Slow Dance");
    assert_eq!(matches[0]["query"], "Dusk Harbor - Slow Dance");
    assert_eq!(matches[0]["confidence"], 1.0);
    assert!(matches[0]["alternatives"].is_array());

    let items: Vec<_> = matches
        .as_array()
        .unwrap()
        .iter()
        .map(|item| json!({"query":item["query"], "trackId":item["track"]["id"]}))
        .collect();
    let set = app.call(
        "createSetFromMatches",
        json!({"name":"Improve", "items":items}),
    );
    assert_eq!(order(&set), ["four", "-", "one", "two"]);
    assert_eq!(set["slots"][1]["title"], "Nobody - Unheard Song");
    assert_eq!(set["slots"][1]["inLibrary"], false);
    app.fails(
        "createSetFromMatches",
        json!({"name":"Bad", "items":[{"query":"x", "trackId":"no"}]}),
        "Track no longer exists.",
    );
    app.fails(
        "createSetFromMatches",
        json!({"name":"Bad"}),
        "Items must be a list.",
    );
    assert_eq!(app.call("listSets", json!({})).as_array().unwrap().len(), 1);
}

#[test]
fn backup_and_restore_carry_sets() {
    let app = App::new();
    let set = app.create(&["one", "two"]);
    let gone = app.create(&[]);
    app.call("deleteSet", json!({"id":gone["id"]}));
    let backup = app.path("backup.sqlite");
    app.call("backup", json!({"path":backup}));
    let saved = app.get(&set);
    app.edit(&set, json!({"op":"insert", "empty":1}));
    app.create(&["three"]);

    assert_eq!(app.call("restore", json!({"path":backup}))["sets"], 1);
    let restored = app.get(&set);
    assert_eq!(contents(&restored), contents(&saved));
    assert_eq!(restored["undo"], Value::Null);
    assert_eq!(app.call("listSets", json!({})).as_array().unwrap().len(), 1);
    app.fails(
        "restoreDeletedSet",
        json!({"id":gone["id"]}),
        "This deleted set can no longer be restored.",
    );

    // A damaged backup changes nothing.
    let damaged = app.path("damaged.sqlite");
    fs::copy(&backup, &damaged).unwrap();
    Connection::open(&damaged)
        .unwrap()
        .execute("INSERT INTO sets VALUES (?, ?)", params!["bad", "{}"])
        .unwrap();
    let error = app
        .backend
        .run("restore", json!({"path":damaged}))
        .unwrap_err();
    assert!(format!("{error:#}").starts_with("The backup contains invalid sets."));
    assert_eq!(app.get(&set)["slots"], saved["slots"]);

    // So does one that is well-formed but does not add up.
    let good: Value = serde_json::from_str(
        &Connection::open(&backup)
            .unwrap()
            .query_row(
                "SELECT data FROM sets WHERE id = ?",
                [set["id"].as_str()],
                |row| row.get::<_, String>(0),
            )
            .unwrap(),
    )
    .unwrap();
    let wrong = |change: &dyn Fn(&mut Value)| {
        let mut other = good.clone();
        other["id"] = json!("other");
        change(&mut other);
        other
    };
    for (other, reason) in [
        (
            wrong(&|other| other["id"] = set["id"].clone()),
            "A set is filed under another id.",
        ),
        (
            wrong(&|other| other["slots"][1]["id"] = other["slots"][0]["id"].clone()),
            "Two slots of a set have the same id.",
        ),
        (
            wrong(&|other| other["revision"] = json!(u64::MAX)),
            "A set has an impossible revision.",
        ),
        (
            wrong(&|other| other["revision"] = json!(0)),
            "A set has an impossible revision.",
        ),
        (
            wrong(&|other| other["slots"] = json!(vec![other["slots"][0].clone(); 1001])),
            "A set can hold at most 1,000 slots.",
        ),
        (
            wrong(&|other| other["overlapSeconds"] = json!(301)),
            "Enter an overlap from 0 to 300 seconds.",
        ),
        (
            wrong(&|other| {
                let entry = json!({"trackId": "one", "title": "", "artist": ""});
                other["shelf"] = json!([entry, entry]);
            }),
            "A track is on the Maybe shelf twice.",
        ),
        (wrong(&|other| other["id"] = json!("")), "A set has no id."),
    ] {
        let key = if other["id"] == "" { "" } else { "other" };
        fs::copy(&backup, &damaged).unwrap();
        Connection::open(&damaged)
            .unwrap()
            .execute(
                "INSERT INTO sets VALUES (?, ?)",
                params![key, other.to_string()],
            )
            .unwrap();
        app.fails(
            "restore",
            json!({"path":damaged}),
            &format!("The backup contains invalid sets.: {reason}"),
        );
        assert_eq!(app.call("listSets", json!({})).as_array().unwrap().len(), 1);
        assert_eq!(app.get(&set)["slots"], saved["slots"]);
    }

    // A backup from before sets existed leaves none.
    let older = app.path("older.sqlite");
    fs::copy(&backup, &older).unwrap();
    Connection::open(&older)
        .unwrap()
        .execute_batch("DROP TABLE sets; DROP TABLE set_history;")
        .unwrap();
    assert_eq!(app.call("restore", json!({"path":older}))["sets"], 0);
    assert_eq!(app.call("listSets", json!({})), json!([]));
}

#[test]
fn opens_a_catalog_made_before_sets() {
    let app = App::new();
    app.database()
        .execute_batch("DROP TABLE sets; DROP TABLE set_history;")
        .unwrap();
    let reopened = Backend::open(&app.path("catalog.sqlite")).unwrap();
    assert_eq!(reopened.run("listSets", json!({})).unwrap(), json!([]));
    reopened
        .run("createSet", json!({"name":"First", "trackIds":["one"]}))
        .unwrap();
    let version: u32 = app
        .database()
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 1);
}

/// `cargo test --release --test sets -- --ignored --nocapture`
#[test]
#[ignore = "timing on a large library"]
fn lists_many_sets_over_a_large_library() {
    let app = App::new();
    let peaks = vec![0.5; 800];
    let tracks: Vec<_> = (0..10_000)
        .map(|index| {
            json!({"id":format!("t{index}"), "path":app.path(&format!("{index}.wav")),
                "title":format!("Track {index}"), "duration":300, "bpm":124, "key":"8A", "peaks":peaks})
        })
        .collect();
    app.import(tracks);
    for set in 0..500 {
        let ids: Vec<_> = (0..60)
            .map(|slot| format!("t{}", (set * 60 + slot) % 10_000))
            .collect();
        app.call("createSet", json!({"name":"Big", "trackIds":ids}));
    }
    let started = std::time::Instant::now();
    let sets = app.call("listSets", json!({}));
    println!("listSets: {:?}", started.elapsed());
    assert_eq!(sets.as_array().unwrap().len(), 500);
}
