use super::*;
use std::cell::{Cell, RefCell};

struct Fixture {
    folder: tempfile::TempDir,
    library: Library,
    ids: Vec<String>,
}

fn guess(raw: f64) -> estimator::Estimate {
    estimator::Estimate {
        raw: Some(raw),
        reason: None,
        features: json!({"pulse": 0.5}),
        coverage: 300.0,
    }
}

impl Fixture {
    fn new(titles: &[&str]) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let library = Library::open(&folder.path().join("catalog.sqlite")).unwrap();
        let tracks: Vec<_> = titles
            .iter()
            .map(|title| {
                let path = folder.path().join(format!("{title}.wav"));
                fs::write(&path, title).unwrap();
                json!({"path": path, "title": title})
            })
            .collect();
        let mut fixture = Self {
            folder,
            library,
            ids: Vec::new(),
        };
        fixture.run("importLibraryData", json!({"tracks": tracks}));
        let tracks = fixture.run("workspaceState", json!({}))["tracks"].take();
        fixture.ids = tracks
            .as_array()
            .unwrap()
            .iter()
            .map(|track| track["id"].as_str().unwrap().to_owned())
            .collect();
        fixture
    }

    fn run(&self, action: &str, payload: Value) -> Value {
        self.library
            .dispatch(action, &payload)
            .unwrap_or_else(|error| panic!("{action}: {error:#}"))
    }

    fn refused(&self, action: &str, payload: Value) -> String {
        self.library
            .dispatch(action, &payload)
            .unwrap_err()
            .to_string()
    }

    fn estimate(&self, index: usize, raw: f64) -> Value {
        let payload = json!({"ids": [self.ids[index]], "again": true});
        self.library
            .estimate_energy(&payload, &|_, _| Ok(Some(guess(raw))))
            .unwrap()["results"][0]
            .take()
    }

    fn edit(&self, index: usize, changes: Value) -> Value {
        self.run(
            "updateTrack",
            json!({"id": self.ids[index], "changes": changes}),
        )
    }

    /// Level and source from every place that reads tracks, which have to agree.
    fn energy(&self, index: usize) -> (Value, Value) {
        let id = &self.ids[index];
        let track = self.run("getTrack", json!({"id": id}));
        for action in ["state", "workspaceState"] {
            let state = self.run(action, json!({}));
            let tracks = state["tracks"].as_array().unwrap();
            let same = tracks.iter().find(|track| track["id"] == *id).unwrap();
            for field in [
                "energyLevel",
                "energySource",
                "energyStale",
                "energyEstimate",
                "energyUnclear",
                "missing",
            ] {
                assert_eq!(same[field], track[field], "{action} {field}");
            }
        }
        let levels = levels(&self.library.connect().unwrap(), [id.as_str()]).unwrap();
        let level = levels.get(id);
        assert_eq!(track["energyLevel"], json!(level.map(|level| level.value)));
        assert_eq!(
            track["energySource"],
            json!(level.map(|level| level.source))
        );
        (track["energyLevel"].clone(), track["energySource"].clone())
    }

    fn unknown(&self, index: usize) -> bool {
        self.energy(index) == (Value::Null, Value::Null)
    }

    fn members(&self, rule: Value) -> Value {
        let list = self.run(
            "createPlaylist",
            json!({"name": "Rule", "smartRules": [rule]}),
        );
        let state = self.run("workspaceState", json!({}));
        let lists = state["playlists"].as_array().unwrap();
        let found = lists.iter().find(|item| item["id"] == list["id"]).unwrap();
        found["trackIds"].clone()
    }

    fn stored_row(&self, index: usize) -> Value {
        let db = self.library.connect().unwrap();
        one(&db, Tracks, &self.ids[index]).unwrap().unwrap()
    }
}

#[test]
fn a_manual_value_wins_and_analysis_never_touches_it() {
    let fixture = Fixture::new(&["One"]);
    assert!(fixture.unknown(0));
    let result = fixture.estimate(0, 0.475);
    assert_eq!(result["status"], "estimated");
    assert_eq!(
        (&result["energyLevel"], &result["energySource"]),
        (&json!(6), &json!("estimate"))
    );
    assert_eq!(fixture.energy(0), (json!(6), json!("estimate")));

    let edited = fixture.edit(0, json!({"energyManual": 9}));
    assert_eq!(
        (&edited["energyLevel"], &edited["energySource"]),
        (&json!(9), &json!("manual"))
    );
    let before = fixture.stored_row(0);
    assert_eq!(before["energyManual"], 9);
    assert_eq!(fixture.estimate(0, 0.1)["energySource"], "manual");
    assert_eq!(fixture.energy(0), (json!(9), json!("manual")));
    assert_eq!(fixture.stored_row(0), before);

    // Clearing gives the estimate back and leaves nothing behind.
    fixture.edit(0, json!({"energyManual": null}));
    assert_eq!(fixture.energy(0), (json!(1), json!("estimate")));
    let row = fixture.stored_row(0);
    for field in ["energyManual", "energyLevel", "energySource", "energyStale"] {
        assert!(row.get(field).is_none(), "{field}");
    }
}

#[test]
fn edits_take_whole_levels_and_undo_as_one_step() {
    let fixture = Fixture::new(&["One", "Two"]);
    let step = || {
        fixture.run("workspaceState", json!({}))["undoStep"]
            .as_i64()
            .unwrap()
    };
    let start = step();
    for value in [
        json!(0),
        json!(11),
        json!(7.5),
        json!("loud"),
        json!(true),
        json!([5]),
    ] {
        let payload = json!({"id": fixture.ids[0], "changes": {"energyManual": value}});
        assert_eq!(
            fixture.refused("updateTrack", payload),
            "Energy must be a whole number from 1 to 10."
        );
    }
    // Clearing nothing is no edit.
    fixture.edit(0, json!({"energyManual": null, "energyReference": false}));
    assert_eq!(step(), start);

    fixture.edit(0, json!({"energyManual": "4"}));
    fixture.run(
        "updateTracks",
        json!({"ids": fixture.ids, "changes": {"energyManual": 8.0}}),
    );
    assert_eq!(step(), start + 2);
    assert_eq!(fixture.stored_row(1)["energyManual"].as_u64(), Some(8));
    assert_eq!(fixture.energy(0).0, 8);
    fixture.run("undo", json!({}));
    assert_eq!(fixture.energy(0).0, 4);
    assert!(fixture.unknown(1));
    fixture.run("undo", json!({}));
    assert!(fixture.unknown(0));
}

#[test]
fn tracks_say_what_the_audio_gave_beside_a_manual_value() {
    let fixture = Fixture::new(&["One", "Two"]);
    let track = |index: usize| fixture.run("getTrack", json!({"id": fixture.ids[index]}));
    fixture.edit(0, json!({"energyManual": 9}));
    assert!(track(0).get("energyEstimate").is_none());
    fixture.estimate(0, 0.475);
    assert_eq!(fixture.energy(0), (json!(9), json!("manual")));
    assert_eq!(track(0)["energyEstimate"], 6);
    assert!(fixture.stored_row(0).get("energyEstimate").is_none());

    let unclear = |_: &Path, _: &dyn Fn() -> bool| {
        Ok(Some(estimator::Estimate {
            raw: None,
            reason: Some("The track is silent."),
            features: json!({}),
            coverage: 0.0,
        }))
    };
    let payload = json!({"ids": [fixture.ids[1]]});
    fixture.library.estimate_energy(&payload, &unclear).unwrap();
    assert!(fixture.unknown(1));
    assert_eq!(track(1)["energyUnclear"], true);
    assert!(track(0).get("energyUnclear").is_none());
}

#[test]
fn undo_can_be_held_to_one_step() {
    let fixture = Fixture::new(&["One"]);
    let step = || fixture.run("libraryStep", json!({}));
    fixture.edit(0, json!({"energyManual": 4}));
    let mine = step();
    fixture.edit(0, json!({"rating": 5}));
    assert!(
        fixture
            .refused("undo", json!({"step": mine}))
            .contains("changed since")
    );
    assert_eq!(fixture.stored_row(0)["rating"].as_f64(), Some(5.0));
    fixture.run("undo", json!({"step": step()}));
    fixture.run("undo", json!({"step": mine}));
    assert!(fixture.unknown(0));
}

#[test]
fn a_changed_file_makes_its_estimate_unknown() {
    let fixture = Fixture::new(&["One"]);
    fixture.estimate(0, 0.5);
    let path = fixture.folder.path().join("One.wav");
    let away = fixture.folder.path().join("away");
    let track = || fixture.run("getTrack", json!({"id": fixture.ids[0]}));

    // A drive that is not there says nothing about the sound.
    fs::rename(&path, &away).unwrap();
    assert_eq!(track()["missing"], true);
    assert_eq!(fixture.energy(0).1, "estimate");
    fs::rename(&away, &path).unwrap();
    assert_eq!(fixture.energy(0).1, "estimate");
    assert!(track().get("energyStale").is_none());

    fs::write(&path, "Two").unwrap();
    assert!(fixture.unknown(0));
    assert_eq!(track()["energyStale"], true);
    assert_eq!(fixture.run("energyScale", json!({}))["stale"], 1);
    fixture.edit(0, json!({"energyManual": 3}));
    assert_eq!(fixture.energy(0), (json!(3), json!("manual")));
}

#[test]
fn an_older_extractor_and_another_file_count_as_stale() {
    let fixture = Fixture::new(&["One", "Two"]);
    fixture.estimate(0, 0.5);
    let db = fixture.library.connect().unwrap();
    db.execute("UPDATE energy_estimates SET extractor = 0", [])
        .unwrap();
    assert!(fixture.unknown(0));
    assert_eq!(fixture.estimate(0, 0.5)["status"], "estimated");

    let other = fixture.folder.path().join("Other.wav");
    fs::write(&other, "One").unwrap();
    fixture.run("relinkTrack", json!({"id": fixture.ids[0], "path": other}));
    assert!(fixture.unknown(0));
    fixture.run("undo", json!({}));
    assert_eq!(fixture.energy(0).1, "estimate");
}

#[test]
fn estimates_follow_files_openlib_moves_or_tags() {
    let fixture = Fixture::new(&["One"]);
    let folder = fixture.folder.path().canonicalize().unwrap();
    let (from, to) = (folder.join("One.wav"), folder.join("Moved.wav"));
    fixture.estimate(0, 0.5);
    fs::rename(&from, &to).unwrap();
    fixture.run(
        "commitFileMove",
        json!({"id": fixture.ids[0], "from": from, "path": to}),
    );
    assert_eq!(fixture.energy(0).1, "estimate");

    let stamp = crate::filetools::stamp(&to).unwrap();
    fs::write(&to, "One with tags").unwrap();
    let written = file_signature(&to).unwrap();
    assert!(fixture.unknown(0));
    let wrong = json!(["0", "0", "1", "1"]);
    fixture
        .library
        .keep_energy_estimate(&fixture.ids[0], &to, &wrong, written)
        .unwrap();
    assert!(fixture.unknown(0));
    fixture
        .library
        .keep_energy_estimate(&fixture.ids[0], &to, &stamp, written)
        .unwrap();
    assert_eq!(fixture.energy(0).1, "estimate");
}

#[test]
fn deleting_a_track_deletes_its_estimate_for_good() {
    let fixture = Fixture::new(&["One"]);
    fixture.edit(0, json!({"energyManual": 7}));
    fixture.estimate(0, 0.5);
    fixture.run("deleteTracks", json!({"ids": fixture.ids}));
    let count: i64 = fixture
        .library
        .connect()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM energy_estimates", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 0);
    fs::write(fixture.folder.path().join("One.wav"), "Another").unwrap();
    fixture.run("undo", json!({}));
    assert_eq!(fixture.energy(0), (json!(7), json!("manual")));
    fixture.edit(0, json!({"energyManual": null}));
    assert!(fixture.unknown(0));
}

#[test]
fn estimating_skips_fresh_ones_and_survives_trouble() {
    let fixture = Fixture::new(&["One", "Two", "Three", "Four"]);
    let calls = Cell::new(0);
    let estimator = |path: &Path, _: &dyn Fn() -> bool| {
        calls.set(calls.get() + 1);
        match path.file_stem().unwrap().to_str().unwrap() {
            "Two" => bail!("no codec"),
            "Three" => Ok(Some(estimator::Estimate {
                raw: None,
                reason: Some("The track is silent."),
                features: json!({}),
                coverage: 0.0,
            })),
            _ => Ok(Some(guess(0.5))),
        }
    };
    let mut ids = fixture.ids.clone();
    ids.push("gone".into());
    fs::remove_file(fixture.folder.path().join("Four.wav")).unwrap();
    let run = |again: bool| {
        fixture
            .library
            .estimate_energy(&json!({"ids": ids, "again": again}), &estimator)
            .unwrap()["results"]
            .take()
    };
    let statuses = |results: &Value| {
        let results = results.as_array().unwrap().iter();
        results
            .map(|result| result["status"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let first = run(false);
    assert_eq!(
        statuses(&first),
        ["estimated", "failed", "unknown", "failed", "failed"]
    );
    assert!(first[1]["reason"].as_str().unwrap().contains("no codec"));
    assert_eq!(first[2]["reason"], "The track is silent.");
    assert_eq!(first[4]["reason"], "Track no longer exists.");
    assert!(fixture.unknown(2));
    assert_eq!(calls.get(), 3);
    // Silence is an answer, so only the failure is tried again.
    assert_eq!(statuses(&run(false))[..3], ["fresh", "failed", "unknown"]);
    assert_eq!(calls.get(), 4);
    run(true);
    assert_eq!(calls.get(), 7);
}

#[test]
fn an_estimate_of_a_track_that_changed_meanwhile_is_dropped() {
    let fixture = Fixture::new(&["One", "Two", "Three"]);
    let path = |title: &str| fixture.folder.path().join(format!("{title}.wav"));
    let estimate = |index: usize, meanwhile: &dyn Fn()| {
        let result = fixture
            .library
            .estimate_energy(&json!({"ids": [fixture.ids[index]]}), &|_, wanted| {
                // Another writer gets through, so no write lock is held while decoding.
                meanwhile();
                Ok(wanted().then(|| guess(0.5)))
            })
            .unwrap();
        result["results"][0].clone()
    };
    let changed = estimate(0, &|| fs::write(path("One"), "Changed").unwrap());
    assert_eq!(
        changed["reason"],
        "Track source changed during analysis. Try again."
    );
    let deleted = estimate(1, &|| {
        fixture.run("deleteTracks", json!({"ids": [fixture.ids[1]]}));
    });
    assert_eq!(deleted["status"], "failed");
    let cancelled = estimate(2, &|| {
        fixture.run("cancelEnergy", json!({}));
    });
    assert_eq!(cancelled["status"], "cancelled");
    let count: i64 = fixture
        .library
        .connect()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM energy_estimates", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 0);
    // Cancelling stops what runs, not what comes later.
    assert_eq!(estimate(2, &|| ())["status"], "estimated");
}

#[test]
fn smart_rules_compare_levels_and_leave_unknown_ones_out() {
    let fixture = Fixture::new(&["One", "Two", "Three"]);
    fixture.estimate(0, 0.475);
    fixture.edit(1, json!({"energyManual": 9}));
    let ids =
        |indices: &[usize]| json!(indices.iter().map(|i| &fixture.ids[*i]).collect::<Vec<_>>());
    for (operator, value, expected) in [
        ("gte", json!(6), &[0, 1][..]),
        ("gt", json!("6"), &[1]),
        ("lt", json!(9), &[0]),
        ("lte", json!(10), &[0, 1]),
        ("between", json!([5, 7]), &[0]),
        ("is", json!(6.0), &[0]),
        ("is", json!("9"), &[1]),
        ("isNot", json!(9), &[0]),
        ("empty", json!(""), &[2]),
        ("notEmpty", json!(""), &[0, 1]),
    ] {
        let rule = json!({"field": "energyLevel", "operator": operator, "value": value});
        assert_eq!(fixture.members(rule), ids(expected), "{operator} {value}");
    }
    for rule in [
        json!({"field": "energyLevel", "operator": "contains", "value": 7}),
        json!({"field": "energyLevel", "operator": "gte", "value": "high"}),
        json!({"field": "energyLevel", "operator": "between", "value": [5]}),
        json!({"field": "energy", "operator": "gte", "value": 5}),
    ] {
        fixture.refused(
            "createPlaylist",
            json!({"name": "No", "smartRules": [rule]}),
        );
    }
}

#[test]
fn backups_carry_energy_and_old_ones_go_without() {
    let fixture = Fixture::new(&["One", "Two", "Three"]);
    // Before the tables and settings of this version.
    let old = fixture.folder.path().join("old.sqlite");
    fixture.run("backup", json!({"path": old}));
    Connection::open(&old)
        .unwrap()
        .execute_batch(
            "DROP TRIGGER delete_energy_estimate; DROP TABLE energy_estimates;
             UPDATE tracks SET data = json_set(data, '$.energy', 7, '$.energyManual', 70);",
        )
        .unwrap();

    for (index, raw) in [(0, 0.5), (1, 0.5), (2, 0.4)] {
        fixture.estimate(index, raw);
    }
    fixture.edit(0, json!({"energyManual": 8, "energyReference": true}));
    fixture.run("tuneEnergyScale", json!({"apply": true}));
    assert_eq!(fixture.energy(1), (json!(8), json!("estimate")));
    let backup = fixture.folder.path().join("new.sqlite");
    fixture.run("backup", json!({"path": backup}));
    Connection::open(&backup)
        .unwrap()
        .execute(
            "UPDATE energy_estimates SET raw = 40.0 WHERE track_id = ?",
            [&fixture.ids[2]],
        )
        .unwrap();

    fixture.run("restore", json!({"path": old}));
    for index in 0..3 {
        assert!(fixture.unknown(index));
        let row = fixture.stored_row(index);
        assert!(row.get("energy").is_none() && row.get("energyManual").is_none());
    }
    assert_eq!(fixture.run("energyScale", json!({}))["tuned"], false);

    fixture.run("restore", json!({"path": backup}));
    assert_eq!(fixture.energy(0), (json!(8), json!("manual")));
    assert_eq!(fixture.energy(1), (json!(8), json!("estimate")));
    assert!(fixture.unknown(2), "a broken estimate is left out");
    let scale = fixture.run("energyScale", json!({}));
    assert_eq!(
        (&scale["tuned"], &scale["referencesChanged"]),
        (&json!(true), &json!(false))
    );
}

#[test]
fn references_need_a_level_and_an_estimate() {
    let fixture = Fixture::new(&["One"]);
    let mark = || json!({"id": fixture.ids[0], "changes": {"energyReference": true}});
    assert!(
        fixture
            .refused("updateTrack", mark())
            .contains("“One” yourself")
    );
    fixture.edit(0, json!({"energyManual": 5}));
    assert!(
        fixture
            .refused("updateTrack", mark())
            .starts_with("Estimate the energy of “One”")
    );
    let preview = json!({"updates": [mark()]});
    assert!(
        fixture
            .refused("updateTrackChanges", preview)
            .starts_with("Estimate")
    );
    fixture.estimate(0, 0.5);
    fixture.run("updateTrack", mark());
    assert_eq!(fixture.stored_row(0)["energyReference"], true);
    fixture.run("undo", json!({}));
    assert!(fixture.stored_row(0).get("energyReference").is_none());
    fixture.run("updateTrack", mark());
    fixture.edit(0, json!({"energyManual": null}));
    assert!(fixture.stored_row(0).get("energyReference").is_none());
}

#[test]
fn tuning_previews_applies_and_resets() {
    let titles = ["Low", "High", "Between", "Top"];
    let fixture = Fixture::new(&titles);
    for (index, raw) in [0.3, 0.5, 0.4, 0.9].into_iter().enumerate() {
        fixture.estimate(index, raw);
    }
    let nothing = fixture.run("tuneEnergyScale", json!({}));
    assert_eq!(
        (&nothing["possible"], &nothing["applied"]),
        (&json!(false), &json!(false))
    );
    assert!(
        fixture
            .refused("tuneEnergyScale", json!({"apply": true}))
            .starts_with("Mark a track")
    );

    assert_eq!(fixture.energy(2).0, 5);
    fixture.edit(0, json!({"energyManual": 6, "energyReference": true}));
    fixture.edit(1, json!({"energyManual": 8, "energyReference": true}));
    assert_eq!(
        fixture.run("energyScale", json!({}))["referencesChanged"],
        true
    );
    let preview = fixture.run("tuneEnergyScale", json!({}));
    assert_eq!(preview["problems"], json!([]));
    assert_eq!(
        preview["newKnots"],
        json!([[0.1, 1.0], [0.3, 6.0], [0.5, 8.0], [0.85, 10.0]])
    );
    assert_eq!(preview["moved"], 1);
    assert_eq!(
        preview["movedTracks"],
        json!([{"id": fixture.ids[2], "title": "Between", "from": 5, "to": 7}])
    );
    assert_eq!(preview["oldCounts"], json!([0, 0, 0, 0, 1, 0, 0, 0, 0, 1]));
    assert_eq!(preview["newCounts"], json!([0, 0, 0, 0, 0, 0, 1, 0, 0, 1]));
    assert_eq!(fixture.energy(2).0, 5, "a preview changes nothing");

    fixture.run("tuneEnergyScale", json!({"apply": true}));
    assert_eq!(fixture.energy(2).0, 7);
    // The scale stays until it is tuned again.
    fixture.edit(1, json!({"energyManual": 9}));
    assert_eq!(fixture.energy(2).0, 7);
    let scale = fixture.run("energyScale", json!({}));
    assert_eq!(
        (&scale["tuned"], &scale["referencesChanged"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(fixture.run("resetEnergyScale", json!({}))["tuned"], false);
    assert_eq!(fixture.energy(2).0, 5);
}

#[test]
fn contradicting_references_are_named_and_refused() {
    let fixture = Fixture::new(&["Calm", "Hard", "Twin"]);
    for (index, raw, level) in [(0, 0.6, 3), (1, 0.4, 8), (2, 0.401, 7)] {
        fixture.estimate(index, raw);
        fixture.edit(
            index,
            json!({"energyManual": level, "energyReference": true}),
        );
    }
    let preview = fixture.run("tuneEnergyScale", json!({}));
    assert_eq!(preview["possible"], false);
    assert_eq!(
        preview["problems"],
        json!([
            "“Hard” and “Twin” measure the same, but you set them to 8 and 7.",
            "“Hard” measures lower than “Calm”, but you set it higher (8 against 3).",
            "“Twin” measures lower than “Calm”, but you set it higher (7 against 3).",
        ])
    );
    assert_eq!(
        fixture.run("energyScale", json!({}))["problems"],
        preview["problems"]
    );
    assert!(
        fixture
            .refused("tuneEnergyScale", json!({"apply": true}))
            .contains("“Calm”")
    );

    // A reference whose file changed is reported and left out.
    fixture.edit(2, json!({"energyReference": false}));
    fs::write(fixture.folder.path().join("Calm.wav"), "Another").unwrap();
    let preview = fixture.run("tuneEnergyScale", json!({}));
    assert_eq!(preview["possible"], true);
    assert!(
        preview["problems"][0]
            .as_str()
            .unwrap()
            .starts_with("“Calm” changed")
    );
}

#[test]
fn every_scale_rises_between_fixed_ends() {
    let reference = |raw, level| Reference {
        id: String::new(),
        title: String::new(),
        level,
        raw,
    };
    let standard = Scale::standard();
    let levels = |scale: &Scale| {
        (0..=1000)
            .map(|i| scale.level(f64::from(i) / 1000.0))
            .collect::<Vec<_>>()
    };
    for references in [
        vec![],
        vec![reference(0.05, 4)],
        vec![reference(0.95, 7)],
        vec![reference(0.0, 1), reference(1.0, 10)],
        vec![reference(0.1, 2), reference(0.85, 9)],
        vec![reference(0.4, 6), reference(0.402, 6), reference(0.7, 6)],
    ] {
        assert!(contradictions(&references).is_empty());
        let scale = Scale::through(&references);
        let levels = levels(&scale);
        assert!(levels.is_sorted() && levels[0] == 1 && levels[1000] == 10);
        for reference in &references {
            assert_eq!(scale.level(reference.raw), reference.level);
        }
        let saved =
            json!({"extractor": estimator::EXTRACTOR, "knots": scale.knots, "references": []});
        assert!(Scale::parse(saved).is_some());
    }
    assert_eq!(levels(&standard), levels(&Scale::through(&[])));
    assert!(!contradictions(&[reference(0.0, 3)]).is_empty());
    let falling = json!({"extractor": estimator::EXTRACTOR, "references": [],
        "knots": [[0.1, 1.0], [0.3, 8.0], [0.5, 4.0], [0.85, 10.0]]});
    assert!(Scale::parse(falling).is_none());
}

#[test]
fn export_writes_stars_or_a_comment_as_one_undoable_edit() {
    let fixture = Fixture::new(&["One", "Two", "Three", "Four"]);
    for (index, level) in [(0, 7), (1, 10), (2, 1)] {
        fixture.edit(index, json!({"energyManual": level}));
    }
    fixture.edit(0, json!({"rating": 2, "comment": "Vocal, E03 in C"}));
    fixture.edit(1, json!({"rating": 5, "comment": "Peak"}));
    let before = fixture.run("state", json!({}));
    let export = |kind: &str, apply: bool| {
        fixture.run(
            "energyExport",
            json!({"ids": fixture.ids, "as": kind, "apply": apply}),
        )
    };
    let field = |name: &str| {
        (0..4)
            .map(|i| fixture.stored_row(i)[name].clone())
            .collect::<Vec<_>>()
    };

    let preview = export("stars", false);
    for (name, expected) in [
        ("changed", 2),
        ("unchanged", 1),
        ("unknown", 1),
        ("ratingsReplaced", 1),
    ] {
        assert_eq!(preview[name], expected, "{name}");
    }
    assert_eq!(
        fixture.run("state", json!({})),
        before,
        "a preview changes nothing"
    );
    let applied = export("stars", true);
    assert_eq!(applied["entries"], preview["entries"]);
    assert_eq!(
        field("rating"),
        [json!(4.0), json!(5.0), json!(1.0), Value::Null]
    );
    assert_eq!(export("stars", true)["changed"], 0);
    fixture.run("undo", json!({}));
    assert_eq!(fixture.run("state", json!({})), before);

    export("comment", true);
    assert_eq!(
        field("comment"),
        [
            json!("E07 Vocal, E03 in C"),
            json!("E10 Peak"),
            json!("E01"),
            json!("")
        ]
    );
    fixture.run("undo", json!({}));
    assert_eq!(fixture.run("state", json!({})), before);
    fixture.refused("energyExport", json!({"ids": fixture.ids, "as": "file"}));
}

#[test]
fn a_copy_does_what_its_preview_said_or_nothing() {
    let fixture = Fixture::new(&["One", "Two"]);
    fixture.edit(0, json!({"energyManual": 7}));
    fixture.edit(1, json!({"rating": 5}));
    let copy = |apply: bool, expected: &Value| json!({"ids": fixture.ids, "as": "stars", "apply": apply, "expected": expected});
    let preview = |()| fixture.run("energyExport", copy(false, &Value::Null))["entries"].take();
    let old = preview(());
    assert_eq!(old.as_array().unwrap().len(), 1);

    // An estimate that arrives in between would replace the five stars.
    fixture.estimate(1, 0.475);
    let before = fixture.run("state", json!({}));
    assert!(
        fixture
            .refused("energyExport", copy(true, &old))
            .contains("changed since this was opened")
    );
    // So does another value for the same track, or a rating that is not what was shown.
    let mut other = preview(());
    other[1]["before"] = json!(4);
    fixture.refused("energyExport", copy(true, &other));
    assert_eq!(fixture.run("state", json!({})), before);

    let fresh = preview(());
    assert_eq!(fresh.as_array().unwrap().len(), 2);
    assert_eq!(
        fixture.run("energyExport", copy(true, &fresh))["entries"],
        fresh
    );
    assert_eq!(fixture.stored_row(1)["rating"].as_f64(), Some(3.0));
    fixture.run("undo", json!({}));
    assert_eq!(fixture.run("state", json!({})), before);
}

#[test]
fn an_edit_of_many_tracks_returns_and_records_only_what_changed() {
    let fixture = Fixture::new(&["One", "Two"]);
    fixture.edit(0, json!({"energyManual": 7}));
    let set = |level: Value| {
        let updates: Vec<_> = fixture
            .ids
            .iter()
            .map(|id| json!({"id": id, "changes": {"energyManual": level}}))
            .collect();
        let changed = fixture.run("updateTrackChanges", json!({"updates": updates}));
        changed.as_array().unwrap().len()
    };
    let step = || fixture.run("libraryStep", json!({}));
    assert_eq!(set(json!(7)), 1);
    let after = step();
    assert_eq!((set(json!(7)), step()), (0, after));
    assert_eq!(set(Value::Null), 2);
    let after = step();
    assert_eq!((set(Value::Null), step()), (0, after));
}

#[test]
fn the_energy_word_leaves_the_rest_of_a_comment_alone() {
    for (comment, expected) in [
        ("", "E07"),
        ("E10", "E07"),
        ("E02 and E03", "E07 and E03"),
        ("E02\nnotes ", "E07\nnotes "),
        ("  Größe – E02\n\nnotes ", "E07   Größe – E02\n\nnotes "),
        ("E11 E5 e05", "E07 E11 E5 e05"),
        ("E00", "E07 E00"),
        ("E+1 intro", "E07 E+1 intro"),
        ("E02_take-3", "E07 E02_take-3"),
        (
            "CAT-E04 https://a.org/E03/",
            "E07 CAT-E04 https://a.org/E03/",
        ),
        // The line that exports manage is not the user's, and stays the last block.
        (
            "E02 House\u{2063}\u{2063}",
            "E07\n\nE02 House\u{2063}\u{2063}",
        ),
        (
            "E02 Notes\n\nStage E03\u{2063}\u{2063}",
            "E07 Notes\n\nStage E03\u{2063}\u{2063}",
        ),
    ] {
        assert_eq!(with_energy(comment, 7), expected);
        assert_eq!(with_energy(expected, 7), expected);
    }
}

#[test]
fn merging_duplicates_keeps_a_manual_level() {
    let merged = |keeper: Value| {
        crate::duplicates::merge_metadata(&keeper, &[json!({}), json!({"energyManual": 6})], false)
    };
    assert_eq!(merged(json!({}))["energyManual"], 6);
    assert_eq!(merged(json!({"energyManual": 2}))["energyManual"], 2);
}

#[test]
fn estimates_can_be_made_side_by_side() {
    let fixture = Fixture::new(&["One", "Two", "Three", "Four"]);
    let seen = std::sync::Mutex::new(RefCell::new(0));
    std::thread::scope(|scope| {
        for id in &fixture.ids {
            let (library, seen) = (fixture.library.clone(), &seen);
            scope.spawn(move || {
                let results = library
                    .estimate_energy(&json!({"ids": [id]}), &|_, _| Ok(Some(guess(0.5))))
                    .unwrap();
                assert_eq!(results["results"][0]["status"], "estimated");
                *seen.lock().unwrap().borrow_mut() += 1;
            });
        }
    });
    assert_eq!(*seen.lock().unwrap().borrow(), 4);
}

#[test]
fn a_set_plans_with_estimates_and_with_what_the_user_set() {
    let fixture = Fixture::new(&["One", "Two"]);
    fixture.estimate(0, 0.475);
    fixture.edit(1, json!({"energyManual": 9}));
    let set = fixture.run(
        "createSet",
        json!({"name": "Friday", "trackIds": fixture.ids[..2]}),
    );
    let rows = &set["timeline"]["rows"];
    assert_eq!(
        (&rows[0]["energyLevel"], &rows[0]["energySource"]),
        (&json!(6), &json!("estimate"))
    );
    assert_eq!(
        (&rows[1]["energyLevel"], &rows[1]["energySource"]),
        (&json!(9), &json!("manual"))
    );
    let alone = fixture.run("energyTimeline", json!({"trackIds": fixture.ids[..2]}));
    assert_eq!(alone["rows"][0]["energyLevel"], 6);
}

#[test]
fn stopping_while_the_result_waits_to_be_saved_saves_nothing() {
    let fixture = Fixture::new(&["One"]);
    let result = fixture
        .library
        .estimate_energy(&json!({"ids": fixture.ids}), &|_, _| {
            fixture.run("cancelEnergy", json!({}));
            Ok(Some(guess(0.5)))
        })
        .unwrap();
    assert_eq!(result["results"][0]["status"], "cancelled");
    assert!(fixture.energy(0).0.is_null());
}

#[test]
fn a_swapped_file_does_not_inherit_the_estimate_of_a_tagged_one() {
    let fixture = Fixture::new(&["One"]);
    let path = fixture
        .folder
        .path()
        .canonicalize()
        .unwrap()
        .join("One.wav");
    fixture.estimate(0, 0.5);
    let stamp = crate::filetools::stamp(&path).unwrap();
    fs::write(&path, "One with tags").unwrap();
    let written = file_signature(&path).unwrap();
    fs::write(&path, "Something else entirely").unwrap();
    fixture
        .library
        .keep_energy_estimate(&fixture.ids[0], &path, &stamp, written)
        .unwrap();
    assert!(fixture.unknown(0));
}

#[test]
fn every_reference_keeps_its_level_on_the_tuned_scale() {
    let points = [(0.4, 2), (0.404, 2), (0.41, 10), (0.9, 10), (0.903, 10)];
    let references: Vec<_> = points
        .iter()
        .map(|&(raw, level)| Reference {
            id: String::new(),
            title: String::new(),
            level,
            raw,
        })
        .collect();
    assert!(contradictions(&references).is_empty());
    let scale = Scale::through(&references);
    let saved = json!({
        "extractor": estimator::EXTRACTOR, "knots": scale.knots, "references": [],
    });
    let saved = Scale::parse(saved).expect("what tuning saves can be read back");
    for (raw, level) in points {
        assert_eq!(
            (scale.level(raw), saved.level(raw)),
            (level, level),
            "{raw}"
        );
    }
}

#[test]
fn a_scale_that_cannot_be_read_does_not_block_the_library_or_a_restore() {
    let fixture = Fixture::new(&["One"]);
    fixture.estimate(0, 0.475);
    fixture.edit(0, json!({"energyManual": 3}));
    let backup = fixture.folder.path().join("backup.sqlite");
    fixture.run("backup", json!({"path": backup}));
    for damaged in [&backup, &fixture.library.db_path] {
        Connection::open(damaged)
            .unwrap()
            .execute("INSERT INTO settings VALUES (?, '{')", [SCALE])
            .unwrap();
    }
    Connection::open(&backup)
        .unwrap()
        .execute(
            "UPDATE tracks SET data = json_set(data, '$.energyReference', 'yes')",
            [],
        )
        .unwrap();
    assert_eq!(fixture.energy(0).0, 3);
    fixture.run("restore", json!({"path": backup}));
    fixture.edit(0, json!({"energyManual": null}));
    assert_eq!(fixture.energy(0), (json!(6), json!("estimate")));
    assert!(fixture.stored_row(0)["energyReference"].is_null());
    assert_eq!(fixture.run("energyScale", json!({}))["tuned"], false);
}

#[test]
fn an_import_cannot_mark_a_reference() {
    let fixture = Fixture::new(&["One"]);
    let path = fixture
        .folder
        .path()
        .canonicalize()
        .unwrap()
        .join("Two.wav");
    let track = json!({"path": path, "title": "Two", "energyManual": 7, "energyReference": true});
    fixture.run("importLibraryData", json!({"tracks": [track]}));
    let row = fixture.run("workspaceState", json!({}))["tracks"][1].take();
    assert_eq!(row["energyLevel"], 7);
    assert!(row["energyReference"].is_null());
}

impl Fixture {
    /// The Clear and "Use estimates" of the app.
    fn order(&self, what: &str) -> Value {
        let updates: Vec<_> = self
            .ids
            .iter()
            .map(|id| json!({"id": id, "changes": {}, "energy": what}))
            .collect();
        self.run("updateTrackChanges", json!({"updates": updates}))
    }

    fn count(&self, table: &str) -> i64 {
        self.library
            .connect()
            .unwrap()
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    }
}

#[test]
fn clear_leaves_no_energy_and_undo_brings_all_of_it_back() {
    let fixture = Fixture::new(&["Set", "Both", "Estimated", "None"]);
    fixture.edit(0, json!({"energyManual": 3}));
    fixture.estimate(1, 0.475);
    fixture.edit(1, json!({"energyManual": 9, "energyReference": true}));
    fixture.estimate(2, 0.475);
    let before: Vec<_> = (0..4).map(|index| fixture.energy(index)).collect();

    let changed = fixture.order("clear");
    assert_eq!(changed.as_array().unwrap().len(), 3);
    assert!(changed[2]["energyLevel"].is_null() && changed[2]["energyEstimate"].is_null());
    assert!((0..4).all(|index| fixture.unknown(index)));
    assert_eq!(fixture.count("energy_estimates"), 0);

    fixture.run("undo", json!({}));
    assert_eq!(
        before,
        (0..4)
            .map(|index| fixture.energy(index))
            .collect::<Vec<_>>()
    );
    assert_eq!(fixture.stored_row(1)["energyReference"], true);
    assert_eq!(fixture.count("energy_cleared"), 0);
    // Nothing left to clear is no step.
    let step = fixture.run("libraryStep", json!({}));
    fixture.order("clear");
    let cleared = fixture.run("libraryStep", json!({}));
    assert_ne!(step, cleared);
    assert_eq!(fixture.order("clear"), json!([]));
    assert_eq!(fixture.run("libraryStep", json!({})), cleared);
}

#[test]
fn going_back_to_estimates_touches_only_tracks_with_both() {
    let fixture = Fixture::new(&["Set", "Both"]);
    fixture.edit(0, json!({"energyManual": 3}));
    fixture.estimate(1, 0.475);
    fixture.edit(1, json!({"energyManual": 9}));
    assert_eq!(fixture.order("estimate").as_array().unwrap().len(), 1);
    assert_eq!(fixture.energy(0), (json!(3), json!("manual")));
    assert_eq!(fixture.energy(1), (json!(6), json!("estimate")));
}

#[test]
fn a_cleared_estimate_never_comes_back_over_a_newer_one_or_for_another_file() {
    let fixture = Fixture::new(&["Newer", "Changed", "Gone"]);
    for index in 0..3 {
        fixture.estimate(index, 0.475);
    }
    fixture.order("clear");
    fixture.estimate(0, 0.85);
    fs::write(
        fixture.folder.path().join("Changed.wav"),
        "Something longer",
    )
    .unwrap();
    fs::remove_file(fixture.folder.path().join("Gone.wav")).unwrap();
    fixture.run("undo", json!({}));
    assert_eq!(fixture.energy(0), (json!(10), json!("estimate")));
    assert!(fixture.unknown(1));
    // A file that is away keeps what it has.
    assert_eq!(fixture.energy(2), (json!(6), json!("estimate")));
}

/// An older version knows nothing of the cleared estimates, only of the history.
#[test]
fn cleared_estimates_leave_with_their_step() {
    let fixture = Fixture::new(&["One"]);
    fixture.estimate(0, 0.475);
    fixture.order("clear");
    assert_eq!(fixture.count("energy_cleared"), 1);
    let db = fixture.library.connect().unwrap();
    let changes: String = db
        .query_row(
            "SELECT changes FROM history ORDER BY id DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(changes, "[]");
    for level in 0..101 {
        fixture.edit(0, json!({"energyManual": level % 10 + 1}));
    }
    assert_eq!(fixture.count("energy_cleared"), 0);
}
