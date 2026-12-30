//! Vibes through the actions the app calls. What was heard is written straight into the catalog:
//! listening needs a model that is not here.

use openlib::platform::Canonical;
use openlib::{Backend, library::file_signature};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

struct App {
    dir: tempfile::TempDir,
    backend: Backend,
}

impl App {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let backend = Backend::open(&dir.path().join("catalog.sqlite")).unwrap();
        Self { dir, backend }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().canonical().unwrap().join(name)
    }

    fn database(&self) -> Connection {
        Connection::open(self.path("catalog.sqlite")).unwrap()
    }

    fn add(&self, id: &str, fields: Value) {
        let path = self.path(&format!("{id}.wav"));
        fs::write(&path, b"audio").unwrap();
        let mut track = json!({"id": id, "path": path, "title": id.to_uppercase(),
            "artist": format!("Artist {id}"), "genre": "", "bpm": 124, "key": "8A",
            "duration": 300, "addedAt": "2026-06-01T12:00:00Z"});
        for (name, value) in fields.as_object().unwrap() {
            track[name] = value.clone();
        }
        self.database()
            .execute(
                "INSERT INTO tracks VALUES (?, ?, ?)",
                params![id, path.to_str(), track.to_string()],
            )
            .unwrap();
    }

    /// Makes a track sound like a direction in the plane of the first two dimensions.
    fn hear(&self, id: &str, degrees: f64) {
        let mut vector = vec![0_f32; 512];
        let (sin, cos) = degrees.to_radians().sin_cos();
        (vector[0], vector[1]) = (cos as f32, sin as f32);
        self.hear_vector(id, &vector);
    }

    fn hear_vector(&self, id: &str, vector: &[f32]) {
        let path = self.path(&format!("{id}.wav"));
        let signature = file_signature(&path).unwrap();
        let signature: Vec<u8> = signature.into_iter().flat_map(i64::to_le_bytes).collect();
        let vector: Vec<u8> = vector.iter().copied().flat_map(f32::to_le_bytes).collect();
        self.database()
            .execute(
                "INSERT OR REPLACE INTO track_vibes VALUES (?, ?, ?, 1, ?, 60.0)",
                params![id, path.to_str(), signature, vector],
            )
            .unwrap();
    }

    fn call(&self, action: &str, payload: Value) -> Value {
        self.backend
            .run(action, payload)
            .unwrap_or_else(|error| panic!("{action}: {error:#}"))
    }

    fn after(&self, id: &str, options: Value) -> Value {
        self.call(
            "suggestSlot",
            json!({"afterTrackId": id, "options": options}),
        )
    }
}

fn ids(result: &Value) -> Vec<&str> {
    let rows = result["rows"].as_array().unwrap().iter();
    rows.map(|row| row["trackId"].as_str().unwrap()).collect()
}

/// What the screen for similar tracks asks for.
fn similar() -> Value {
    json!({"bpm": "any", "key": "off", "prefer": {"energy": false, "similar": "very"}})
}

#[test]
fn similar_tracks_need_no_bpm_or_key_and_nothing_else_counts() {
    let app = App::new();
    let unknown = json!({"bpm": null, "key": ""});
    app.add("seed", unknown.clone());
    for (id, degrees) in [("z", 1.), ("y", 30.), ("x", 45.), ("w", 70.)] {
        app.add(
            id,
            if id == "y" {
                unknown.clone()
            } else {
                json!({"rating": 5})
            },
        );
        app.hear(id, degrees);
    }
    app.add("a", json!({"rating": 5}));
    // Past choices that would change the order.
    app.call("setSuggestLearning", json!({"on": true}));
    for _ in 0..3 {
        app.call("createSet", json!({"name": "Old", "trackIds": ["w", "x"]}));
    }

    // Not analysed yet: the screen can offer that.
    let result = app.after("seed", similar());
    assert_eq!(result["code"], "trackNotAnalyzed");
    assert_eq!(result["comparedWith"], 0);

    app.hear("seed", 0.);
    let result = app.after("seed", similar());
    assert_eq!(ids(&result), ["z", "y", "x", "w", "a"]);
    assert_eq!(
        (&result["code"], &result["comparedWith"]),
        (&Value::Null, &json!(1))
    );
    let column = |name: &str| -> Vec<Value> {
        let rows = result["rows"].as_array().unwrap().iter();
        rows.map(|row| row[name].clone()).collect()
    };
    assert_eq!(
        column("similar"),
        [
            json!("close"),
            json!("close"),
            json!("some"),
            json!("far"),
            json!(null)
        ]
    );
    assert_eq!(column("sameRecording"), [true, false, false, false, false]);
    assert!(result["rows"][0].get("cosine").is_none());
    let row = app.after("seed", json!({}));
    assert!(row.get("comparedWith").is_none() && row["rows"][0].get("similar").is_none());
}

#[test]
fn a_set_is_kept_together_and_a_fill_does_not_drift() {
    let app = App::new();
    for (id, degrees) in [
        ("a", 0.),
        ("b", 10.),
        ("near", 5.),
        ("next", 60.),
        ("off", 120.),
    ] {
        app.add(id, json!({}));
        app.hear(id, degrees);
    }
    let items: Vec<_> = ["a", "-", "-", "b"]
        .map(|id| json!({"query": "", "trackId": (id != "-").then_some(id)}))
        .into();
    let set = app.call(
        "createSetFromMatches",
        json!({"name": "Friday", "items": items}),
    );
    let options = json!({"prefer": {"similar": "very"}});
    let slot = |index: usize, options: &Value| {
        let slot = &set["slots"][index]["id"];
        app.call(
            "suggestSlot",
            json!({"id": set["id"], "slotId": slot, "options": options}),
        )
    };
    let result = slot(1, &options);
    assert_eq!(ids(&result), ["near", "next", "off"]);
    assert_eq!(result["comparedWith"], 2);
    let reasons = result["rows"][0]["reasons"].as_array().unwrap();
    assert_eq!(
        reasons.last().unwrap(),
        &json!({"kind": "similar", "text": "sounds very similar", "level": "close"})
    );
    // The track in the slot is not what others should sound like.
    assert_eq!(slot(0, &options)["comparedWith"], 1);

    let fill = app.call("previewFill", json!({"id": set["id"], "options": options}));
    let row = |index: usize| fill["slots"][index]["row"].clone();
    assert_eq!(
        (&row(0)["trackId"], &row(1)["trackId"]),
        (&json!("near"), &json!("next"))
    );
    // Judged against a and b only, not against the one just filled in.
    assert_eq!(row(1)["similar"], "far");

    let filter = json!({"filters": {"vibes": ["custom:gone"]}});
    app.add("unheard", json!({}));
    let result = slot(1, &filter);
    assert_eq!(
        (&result["total"], &result["unknown"]["vibe"]),
        (&json!(0), &json!(1))
    );
    assert_eq!(result["loosen"][0]["label"], "Any vibe");
}

#[test]
fn genres_come_from_ten_alike_tracks_and_apply_as_one_step() {
    let app = App::new();
    let label = |group: &str, count: usize, degrees: f64, genre: &dyn Fn(usize) -> &'static str| {
        for index in 0..count {
            let id = format!("{group}{index:02}");
            app.add(
                &id,
                json!({"genre": genre(index), "artist": format!("Artist {}", index % 4)}),
            );
            app.hear(&id, degrees + index as f64 / 10.);
        }
    };
    let spelled = |index: usize| {
        if index.is_multiple_of(3) {
            "deep  house"
        } else {
            "Deep House"
        }
    };
    label("house", 15, 0., &spelled);
    label("mixed", 14, 90., &|index| ["Techno", "Trance"][index % 2]);
    app.add("one", json!({"genre": null}));
    app.hear("one", 1.);
    app.add("two", json!({"genre": " "}));
    app.hear("two", 0.);
    app.add("between", json!({}));
    app.hear("between", 90.);
    app.add("unheard", json!({}));
    app.add("archived", json!({"archived": true}));
    app.hear("archived", 0.);

    let few = app.call("suggestGenres", json!({}));
    assert_eq!((&few["labelled"], &few["needed"]), (&json!(29), &json!(30)));
    assert_eq!(
        (&few["suggestions"], &few["unsure"]),
        (&json!([]), &json!(3))
    );
    // Nobody has agreed yet to the genre an incoming track came with.
    app.add("new", json!({"genre": "Wrong", "incoming": true}));
    app.hear("new", 0.);
    let few = app.call("suggestGenres", json!({}));
    assert_eq!(few["labelled"], 29);
    label("last", 1, 180., &|_| "Ambient");

    let result = app.call("suggestGenres", json!({}));
    let suggestions = result["suggestions"].as_array().unwrap();
    assert_eq!(suggestions.len(), 2);
    assert_eq!(
        (&result["unsure"], &result["notAnalyzed"]),
        (&json!(1), &json!(1))
    );
    let one = &suggestions[0];
    assert_eq!(
        (&one["trackId"], &one["genre"], &one["agree"], &one["of"]),
        (&json!("one"), &json!("Deep House"), &json!(10), &json!(10))
    );
    assert_eq!(one["support"][0], "HOUSE10");
    assert_eq!(one["support"].as_array().unwrap().len(), 3);

    let genres =
        || ["one", "two"].map(|id| app.call("getTrack", json!({"id": id}))["genre"].clone());
    let before = genres();
    let updates: Vec<_> = suggestions.iter().map(|item| &item["update"]).collect();
    let changed = app.call("updateTrackChanges", json!({"updates": updates}));
    assert_eq!(changed.as_array().unwrap().len(), 2);
    assert_eq!(genres(), ["Deep House", "Deep House"]);
    app.call("undo", json!({}));
    assert_eq!(genres(), before);
}

#[test]
fn steering_asks_for_a_way_along_an_axis() {
    let app = App::new();
    let axes = include_bytes!("../assets/models/vibe-axes.bin");
    let axes = axes
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(f32::from_le_bytes);
    let axes: Vec<_> = axes.collect();
    app.add("a seed", json!({}));
    for (id, way) in [("bright", 1.), ("dark", -1.)] {
        app.add(id, json!({}));
        // The first axis, shortened to a length that windows can have.
        let vector: Vec<_> = axes[..512].iter().map(|value| way * value).collect();
        app.hear_vector(id, &vector);
    }
    let first = |vibe: &str| {
        let result = app.after("a seed", json!({"prefer": {"vibes": [vibe]}}));
        assert_eq!(result["total"], 2);
        let row = &result["rows"][0];
        let reasons = row["reasons"].as_array().unwrap();
        let vibe = json!({"kind": "vibe", "text": format!("sounds {vibe}"),
            "matched": [vibe], "wanted": 1});
        assert!(reasons.contains(&vibe), "{reasons:?}");
        row["trackId"].clone()
    };
    assert_eq!(
        (first("dark"), first("bright")),
        (json!("dark"), json!("bright"))
    );
}
