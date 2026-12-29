use super::*;
use std::cell::Cell;

const ALL: usize = listener::DIMENSIONS;

struct Fixture {
    folder: tempfile::TempDir,
    library: Library,
    ids: Vec<String>,
}

/// Sounds like nothing but one way along one axis.
fn towards(axis: usize, way: f32) -> Vec<f32> {
    let bytes = include_bytes!("../../../assets/models/vibe-axes.bin");
    let (floats, _) = bytes.as_chunks::<4>();
    let row = &floats[axis * ALL..][..ALL];
    let row: Vec<_> = row
        .iter()
        .map(|bytes| way * f32::from_le_bytes(*bytes))
        .collect();
    sound::unit(&row)
}

fn at(degrees: f64) -> Vec<f32> {
    let mut vector = vec![0.; ALL];
    let (sin, cos) = degrees.to_radians().sin_cos();
    (vector[0], vector[1]) = (cos as f32, sin as f32);
    vector
}

fn answer(vector: Vec<f32>) -> Result<Option<listener::Sound>> {
    Ok(Some(listener::Sound {
        vector,
        coverage: 60.,
    }))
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
        let state = fixture.run("workspaceState", json!({}));
        let tracks = state["tracks"].as_array().unwrap().iter();
        fixture.ids = tracks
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
        let error = self.library.dispatch(action, &payload).unwrap_err();
        error.to_string()
    }

    fn analyze(&self, index: usize, vector: Vec<f32>) -> Value {
        let payload = json!({"ids": [self.ids[index]], "again": true});
        self.library
            .analyze_vibes(&payload, self.library.vibe_batch(), &|_, _| {
                answer(vector.clone())
            })
            .unwrap()["results"][0]
            .take()
    }

    /// What every place that reads tracks says, which has to agree.
    fn vibes(&self, index: usize) -> Value {
        let id = &self.ids[index];
        let track = self.run("getTrack", json!({"id": id}));
        for action in ["state", "workspaceState"] {
            let state = self.run(action, json!({}));
            let tracks = state["tracks"].as_array().unwrap();
            let same = tracks.iter().find(|track| track["id"] == *id).unwrap();
            assert_eq!(same["vibes"], track["vibes"], "{action}");
            assert_eq!(same["vibePositions"], track["vibePositions"], "{action}");
        }
        assert_eq!(track["vibes"].is_null(), track["vibePositions"].is_null());
        track["vibes"].clone()
    }

    fn members(&self, operator: &str, value: &str) -> Value {
        let rule = json!({"field": "vibes", "operator": operator, "value": value});
        let list = self.run(
            "createPlaylist",
            json!({"name": "Rule", "smartRules": [rule]}),
        );
        let state = self.run("workspaceState", json!({}));
        let lists = state["playlists"].as_array().unwrap();
        let found = lists.iter().find(|item| item["id"] == list["id"]).unwrap();
        found["trackIds"].clone()
    }

    fn some(&self, indices: &[usize]) -> Value {
        json!(
            indices
                .iter()
                .map(|index| &self.ids[*index])
                .collect::<Vec<_>>()
        )
    }

    fn save(&self, name: &str, indices: &[usize]) -> Value {
        self.run(
            "saveCustomVibe",
            json!({"name": name, "trackIds": self.some(indices)}),
        )
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().canonicalize().unwrap().join(name)
    }
}

#[test]
fn an_analysis_gives_a_track_its_vibes() {
    let fixture = Fixture::new(&["One", "Two"]);
    assert_eq!(fixture.vibes(0), Value::Null);
    let result = fixture.analyze(0, towards(0, -1.));
    assert_eq!(result["status"], "analyzed");
    assert_eq!(fixture.vibes(0), result["vibes"]);
    assert_eq!(result["vibes"][0], "dark");
    let positions = result["vibePositions"].as_array().unwrap();
    assert_eq!((positions.len(), &positions[0]), (7, &json!(-5)));
    assert_eq!(fixture.vibes(1), Value::Null);
    // Another analysis is seen at once.
    fixture.analyze(0, towards(0, 1.));
    assert_eq!(fixture.vibes(0)[0], "bright");
    let db = fixture.library.connect().unwrap();
    let row = one(&db, Tracks, &fixture.ids[0]).unwrap().unwrap();
    assert!(row.get("vibes").is_none() && row.get("vibePositions").is_none());
    let edited = json!({"id": fixture.ids[0], "changes": {"rating": 3}});
    assert_eq!(fixture.run("updateTrack", edited)["vibes"][0], "bright");
}

#[test]
fn a_missing_model_fails_as_a_whole_with_a_code() {
    let fixture = Fixture::new(&["One"]);
    let payload = json!({"ids": fixture.ids});
    let error = fixture
        .library
        .dispatch("analyzeVibes", &payload)
        .unwrap_err();
    assert!(error.downcast_ref::<VibeModelMissing>().is_some());
    assert_eq!(VibeModelMissing::CODE, "vibeModelMissing");
    // With one, each track answers for itself.
    fs::create_dir(fixture.path("Models")).unwrap();
    fs::write(fixture.path(MODEL), "model").unwrap();
    let results = fixture.run("analyzeVibes", payload);
    assert_eq!(results["results"][0]["status"], "failed");
}

#[test]
fn only_what_is_missing_is_heard_and_trouble_stays_with_its_track() {
    let fixture = Fixture::new(&["One", "Two", "Three", "Four"]);
    fs::remove_file(fixture.path("Four.wav")).unwrap();
    let mut ids = fixture.ids.clone();
    ids.push("gone".into());
    let calls = Cell::new(0);
    let run = |again: bool| -> Vec<String> {
        let payload = json!({"ids": ids, "again": again});
        let listen = |path: &Path, _: &dyn Fn() -> bool| {
            calls.set(calls.get() + 1);
            match path.file_stem().unwrap().to_str().unwrap() {
                "Two" => bail!("The track is silent."),
                "Three" => answer(vec![f32::NAN; ALL]),
                _ => answer(at(0.)),
            }
        };
        let results = fixture
            .library
            .analyze_vibes(&payload, fixture.library.vibe_batch(), &listen)
            .unwrap();
        let results = results["results"].as_array().unwrap();
        assert_eq!(results[1]["reason"], "The track is silent.");
        assert!(results[2]["reason"].as_str().unwrap().contains("no usable"));
        assert!(results[3]["reason"].as_str().unwrap().contains("missing"));
        assert_eq!(results[4]["reason"], "Track no longer exists.");
        let status = |result: &Value| result["status"].as_str().unwrap().to_owned();
        results.iter().map(status).collect()
    };
    assert_eq!(
        run(false),
        ["analyzed", "failed", "failed", "failed", "failed"]
    );
    assert_eq!((run(false)[0].as_str(), calls.get()), ("fresh", 5));
    assert_eq!((run(true)[0].as_str(), calls.get()), ("analyzed", 8));
}

#[test]
fn cancelling_and_changes_meanwhile_save_nothing() {
    let fixture = Fixture::new(&["One", "Two"]);
    let run = |meanwhile: &dyn Fn()| {
        let payload = json!({"ids": fixture.ids});
        let results = fixture
            .library
            .analyze_vibes(&payload, fixture.library.vibe_batch(), &|_, _| {
                meanwhile();
                answer(at(0.))
            })
            .unwrap();
        [0, 1].map(|index| {
            results["results"][index]["status"]
                .as_str()
                .unwrap()
                .to_owned()
        })
    };
    let cancel = || {
        fixture.run("cancelVibes", json!({}));
    };
    // One of many calls does not read everything again to say what its track has.
    let payload = json!({"ids": [fixture.ids[0]], "more": true});
    let batch = fixture.library.vibe_batch();
    let streamed = fixture.library.analyze_vibes(&payload, batch, &|_, _| Ok(None));
    assert!(streamed.unwrap()["results"][0].get("vibes").is_none());
    assert_eq!(run(&cancel), ["cancelled", "cancelled"]);
    assert_eq!(fixture.vibes(0), Value::Null);
    let change = || fs::write(fixture.path("One.wav"), "Changed").unwrap();
    assert_eq!(run(&change), ["failed", "analyzed"]);
    // Cancelling stops what runs, not what comes later.
    assert_eq!(run(&|| ()), ["analyzed", "fresh"]);
}

#[test]
fn an_analysis_belongs_to_the_sound_of_a_file() {
    let fixture = Fixture::new(&["One", "Other"]);
    let id = &fixture.ids[0];
    fixture.analyze(0, towards(0, 1.));
    let known = || !fixture.vibes(0).is_null();
    let (one, away) = (fixture.path("One.wav"), fixture.path("away"));
    // A drive that is not there says nothing about the sound.
    fs::rename(&one, &away).unwrap();
    assert!(known());
    fs::rename(&away, &one).unwrap();

    // OpenLib moves it, then writes its tags.
    let moved = fixture.path("Moved.wav");
    fs::rename(&one, &moved).unwrap();
    fixture.run(
        "commitFileMove",
        json!({"id": id, "from": one, "path": moved}),
    );
    assert!(known());
    let stamp = crate::filetools::stamp(&moved).unwrap();
    fs::write(&moved, "One with tags").unwrap();
    assert!(!known());
    let written = file_signature(&moved).unwrap();
    let keep = |stamp: &Value| {
        let kept = fixture
            .library
            .keep_energy_estimate(id, &moved, stamp, written);
        kept.unwrap();
    };
    keep(&json!(["0", "0", "1", "1"]));
    assert!(!known());
    keep(&stamp);
    assert!(known());

    // Renamed in Finder, then found again: the same file, and undoing that is no other one.
    let renamed = fixture.path("Renamed.wav");
    fs::rename(&moved, &renamed).unwrap();
    fixture.run("relinkTrack", json!({"id": id, "path": renamed}));
    assert!(known());
    fs::rename(&renamed, &moved).unwrap();
    fixture.run("undo", json!({}));
    assert!(known());

    // Another file, and back.
    let other = fixture.path("Another.wav");
    fs::write(&other, "x").unwrap();
    fixture.run("relinkTrack", json!({"id": id, "path": other}));
    assert!(!known());
    fixture.run("undo", json!({}));
    assert!(known());

    let db = fixture.library.connect().unwrap();
    db.execute("UPDATE track_vibes SET extractor = 0", [])
        .unwrap();
    assert!(!known());
    fixture.analyze(0, at(0.));
    fixture.run("deleteTracks", json!({"ids": [id]}));
    fixture.run("undo", json!({}));
    assert!(!known());
}

#[test]
fn what_is_remembered_is_never_older_than_the_catalog() {
    let fixture = Fixture::new(&["One"]);
    fixture.analyze(0, towards(0, 1.));
    assert_eq!(fixture.vibes(0)[0], "bright");
    // Read inside a write that is then taken back.
    let failed: Result<()> = fixture.library.transaction(true, |db| {
        db.execute(
            "UPDATE track_vibes SET vector = ?",
            [sound::to_bytes(&towards(0, -1.))],
        )?;
        let tracks = load_tracks(db, None, false)?;
        assert_eq!(tracks[0]["vibes"][0], "dark");
        bail!("no")
    });
    assert!(failed.is_err());
    assert_eq!(fixture.vibes(0)[0], "bright");
    // Written by another connection.
    let db = Connection::open(fixture.library.db_path()).unwrap();
    db.execute(
        "UPDATE track_vibes SET vector = ?",
        [sound::to_bytes(&towards(0, -1.))],
    )
    .unwrap();
    assert_eq!(fixture.vibes(0)[0], "dark");
    let clone = fixture.library.clone();
    let known = |library: &Library| known(&library.connect().unwrap()).unwrap();
    assert!(Arc::ptr_eq(&known(&clone), &known(&fixture.library)));
}

#[test]
fn smart_rules_ask_for_vibes_and_leave_unknown_ones_out() {
    let fixture = Fixture::new(&["One", "Two", "Three", "Four"]);
    fixture.analyze(0, towards(0, -1.));
    fixture.analyze(1, towards(0, 1.));
    let nothing: Vec<f32> = {
        // In the middle of every axis: no vibe at all.
        let scale = json!({"extractor": listener::EXTRACTOR, "spread": ([1; 7]),
            "median": sound::scores(&at(5.))});
        let db = fixture.library.connect().unwrap();
        save_scale(&db, Some(&scale)).unwrap();
        at(5.)
    };
    fixture.analyze(2, nothing);
    assert_eq!(fixture.vibes(2), json!([]));
    let having = fixture.members("contains", "bright");
    assert_eq!(having, fixture.some(&[1]));
    assert_eq!(fixture.members("is", "bright"), having);
    assert_eq!(fixture.members("isNot", "bright"), fixture.some(&[0, 2]));
    assert_eq!(fixture.members("empty", ""), fixture.some(&[2, 3]));
    assert_eq!(fixture.members("notEmpty", ""), fixture.some(&[0, 1]));
    assert_eq!(fixture.members("contains", "custom:gone"), json!([]));
    assert_eq!(
        fixture.members("isNot", "custom:gone"),
        fixture.some(&[0, 1, 2])
    );
    for (operator, value) in [("contains", "sad"), ("gte", "dark"), ("isNot", "")] {
        let rule = json!({"field": "vibes", "operator": operator, "value": value});
        fixture.refused(
            "createPlaylist",
            json!({"name": "No", "smartRules": [rule]}),
        );
    }
}

#[test]
fn a_scale_is_fitted_when_asked_and_then_stays() {
    let titles: Vec<_> = (0..41).map(|index| format!("T{index:02}")).collect();
    let titles: Vec<_> = titles.iter().map(String::as_str).collect();
    let fixture = Fixture::new(&titles);
    for index in 0..39 {
        fixture.analyze(index, at(index as f64));
    }
    let early = fixture.run("fitVibeScale", json!({}));
    assert_eq!(
        (&early["possible"], &early["analyzed"]),
        (&json!(false), &json!(39))
    );
    let message = fixture.refused("fitVibeScale", json!({"apply": true}));
    assert_eq!(
        message,
        "Analyze at least 40 tracks first. This library has 39."
    );
    fixture.analyze(39, at(39.));

    let before = fixture.run("vibeScale", json!({}));
    assert_eq!(
        (&before["fitted"], &before["analyzed"]),
        (&json!(false), &json!(40))
    );
    let preview = fixture.run("fitVibeScale", json!({}));
    assert_eq!(
        (&preview["applied"], &preview["possible"]),
        (&json!(false), &json!(true))
    );
    assert_eq!(fixture.run("vibeScale", json!({})), before);
    fixture.run("fitVibeScale", json!({"apply": true}));
    let fitted = fixture.run("vibeScale", json!({}));
    assert_eq!(
        (&fitted["fitted"], &fitted["fittedTo"]),
        (&json!(true), &json!(40))
    );
    for axis in 0..7 {
        assert_eq!(
            preview["axes"][axis]["before"],
            before["axes"][axis]["counts"]
        );
        assert_eq!(
            preview["axes"][axis]["after"],
            fitted["axes"][axis]["counts"]
        );
    }
    // The middle of the library is in the middle now.
    let near = |index: usize| {
        let track = fixture.run("getTrack", json!({"id": fixture.ids[index]}));
        let positions = track["vibePositions"].as_array().unwrap().clone();
        positions
            .iter()
            .all(|position| position.as_i64().unwrap().abs() <= 1)
    };
    assert!(near(19) && near(20));
    fixture.analyze(40, towards(0, 1.));
    let later = fixture.run("vibeScale", json!({}));
    assert_eq!(later["axes"][0]["median"], fitted["axes"][0]["median"]);
    assert_eq!(fixture.run("resetVibeScale", json!({}))["fitted"], false);
}

#[test]
fn a_vibe_is_learned_from_examples_and_undone_as_one_step() {
    let fixture = Fixture::new(&["A", "B", "C", "Near", "Far", "New"]);
    for (index, degrees) in [0., 10., 20., 12., 90.].into_iter().enumerate() {
        fixture.analyze(index, at(degrees));
    }
    let preview = fixture.run(
        "previewCustomVibe",
        json!({"trackIds": fixture.some(&[0, 1, 2])}),
    );
    let titles = preview["tracks"].as_array().unwrap().iter();
    let titles: Vec<_> = titles
        .map(|track| track["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        (titles[..2].to_vec(), &preview["count"]),
        (vec!["B", "Near"], &json!(4))
    );
    assert_eq!(preview["unlike"], json!([]));
    let odd = json!({"trackIds": fixture.some(&[0, 1, 2, 4])});
    let odd = fixture.run("previewCustomVibe", odd);
    assert_eq!(odd["unlike"][0]["title"], "Far");

    let shown = fixture.save("  Warm   Cellar ", &[0, 1, 2]);
    let id = shown["savedId"].as_str().unwrap().to_owned();
    assert!(id.starts_with("custom:"));
    let vibe = &shown["vibes"][0];
    assert_eq!(
        (&vibe["name"], &vibe["tracks"]),
        (&json!("Warm Cellar"), &json!(4))
    );
    assert_eq!(vibe["examples"][0]["counts"], true);
    assert!(vibe["agreement"].as_f64().unwrap() > 0.9);
    let has = |index: usize| {
        fixture
            .vibes(index)
            .as_array()
            .unwrap()
            .contains(&json!(id))
    };
    assert_eq!([0, 1, 2, 3, 4].map(has), [true, true, true, true, false]);
    // A new track that fits gets it, and learning does not happen again by itself.
    fixture.analyze(5, at(11.));
    assert!(has(5));

    let rename = |name: &str| json!({"id": id, "name": name});
    let shown = fixture.run("renameCustomVibe", rename("Cellar"));
    assert_eq!(shown["vibes"][0]["name"], "Cellar");
    fixture.save("attic", &[3, 4, 5]);
    let names = |shown: &Value| {
        let vibes = shown["vibes"].as_array().unwrap().iter();
        vibes
            .map(|vibe| vibe["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let list = || names(&fixture.run("customVibes", json!({})));
    assert_eq!(list(), ["attic", "Cellar"]);
    assert_eq!(
        fixture.refused("renameCustomVibe", rename("ATTIC")),
        "There is already a vibe called “attic”."
    );
    fixture.run("undo", json!({}));
    assert_eq!(list(), ["Cellar"]);
    fixture.run("undo", json!({}));
    assert_eq!(list(), ["Warm Cellar"]);
    fixture.run("deleteCustomVibe", json!({"id": id}));
    assert!(!has(0));
    fixture.run("undo", json!({}));
    assert!(has(0));
    fixture.run("undo", json!({}));
    assert!(list().is_empty() && !has(0));
}

#[test]
fn examples_are_checked_and_deleted_ones_stay_in_the_vibe() {
    let fixture = Fixture::new(&["A", "B", "C", "D", "Unheard"]);
    for index in 0..4 {
        fixture.analyze(index, at(index as f64 * 10.));
    }
    let try_save =
        |ids: Value| fixture.refused("saveCustomVibe", json!({"name": "V", "trackIds": ids}));
    assert_eq!(
        try_save(fixture.some(&[0, 1])),
        "Choose 3 to 50 example tracks."
    );
    assert!(try_save(fixture.some(&[0, 1, 4])).starts_with("Analyze “Unheard” first."));
    assert_eq!(
        try_save(json!([fixture.ids[0], fixture.ids[1], "no"])),
        "Track no longer exists."
    );
    let nameless = json!({"name": " ", "trackIds": fixture.some(&[0, 1, 2])});
    assert_eq!(
        fixture.refused("saveCustomVibe", nameless),
        "Enter a name for the vibe."
    );
    let two = json!({"name": "Dark, driving", "trackIds": fixture.some(&[0, 1, 2])});
    assert_eq!(
        fixture.refused("saveCustomVibe", two),
        "A vibe name cannot have a comma."
    );

    let shown = fixture.save("V", &[0, 1, 2]);
    let id = shown["savedId"].clone();
    let stored = || {
        let db = fixture.library.connect().unwrap();
        require(&db, CustomVibes, id.as_str().unwrap()).unwrap()
    };
    let before = stored();
    fixture.run("deleteTracks", json!({"ids": [fixture.ids[0]]}));
    assert_eq!(stored(), before);
    let example = &fixture.run("customVibes", json!({}))["vibes"][0]["examples"][0];
    assert_eq!(
        (&example["title"], &example["inLibrary"], &example["counts"]),
        (&json!("A"), &json!(false), &json!(true))
    );
    // Saved again with the same examples, it is the same vibe.
    let again = |indices: &[usize]| {
        let payload = json!({"id": id, "name": "V", "trackIds": fixture.some(indices)});
        fixture.run("saveCustomVibe", payload);
    };
    again(&[0, 1, 2]);
    assert_eq!(stored(), before);
    again(&[0, 1, 2, 3]);
    assert_ne!(stored()["centre"], before["centre"]);
    assert_eq!(stored()["examples"].as_array().unwrap().len(), 4);

    // Learned from vectors of another extractor, it cannot be compared with anything.
    let db = fixture.library.connect().unwrap();
    db.execute(
        "UPDATE custom_vibes SET data = json_set(data, '$.extractor', 0)",
        [],
    )
    .unwrap();
    let vibe = &fixture.run("customVibes", json!({}))["vibes"][0];
    assert_eq!(
        (&vibe["outdated"], &vibe["tracks"]),
        (&json!(true), &json!(0))
    );
    let counting = vibe["examples"].as_array().unwrap().iter();
    let counting: Vec<_> = counting.map(|example| example["counts"] == true).collect();
    assert_eq!(counting, [false, true, true, true]);
    assert!(!fixture.vibes(1).as_array().unwrap().contains(&id));
}

#[test]
fn deleting_a_vibe_says_what_uses_it() {
    let fixture = Fixture::new(&["A", "B", "C"]);
    for index in 0..3 {
        fixture.analyze(index, at(0.));
    }
    let id = fixture.save("V", &[0, 1, 2])["savedId"].clone();
    fixture.members("contains", id.as_str().unwrap());
    let options = json!({"prefer": {"vibes": [id]}});
    fixture.run(
        "saveSuggestPreset",
        json!({"name": "P", "options": options}),
    );
    fixture.run(
        "rememberSuggestOptions",
        json!({"options": {"filters": {"vibes": [id]}}}),
    );
    let deleted = fixture.run("deleteCustomVibe", json!({"id": id}));
    let used = deleted["usedBy"].as_array().unwrap();
    let kinds: Vec<_> = used.iter().map(|used| &used["kind"]).collect();
    assert_eq!(kinds, ["playlist", "preset", "options"]);
    assert_eq!(
        (&used[0]["name"], &used[1]["name"]),
        (&json!("Rule"), &json!("P"))
    );
    let state = fixture.run("workspaceState", json!({}));
    assert_eq!(state["playlists"][0]["trackIds"], json!([]));
    let presets = fixture.run("suggestPresets", json!({}));
    assert_eq!(
        presets["presets"][0]["options"]["prefer"]["vibes"],
        json!([id])
    );
    let payload = json!({"afterTrackId": fixture.ids[0], "options": presets["last"]});
    assert_eq!(fixture.run("suggestSlot", payload)["total"], 0);
}

#[test]
fn backups_carry_vibes_and_leave_out_what_is_broken() {
    let fixture = Fixture::new(&["A", "B", "C", "D"]);
    let old = fixture.path("old.sqlite");
    fixture.run("backup", json!({"path": old}));
    Connection::open(&old)
        .unwrap()
        .execute_batch("DROP TABLE track_vibes; DROP TABLE custom_vibes; DROP TABLE vibe_state;")
        .unwrap();
    let db = fixture.library.connect().unwrap();
    for index in 0..4 {
        fixture.analyze(index, at(0.));
    }
    let id = fixture.save("V", &[0, 1, 2])["savedId"].clone();
    let scale = json!({"extractor": listener::EXTRACTOR, "median": ([0.5; 7]), "spread": ([1; 7])});
    save_scale(&db, Some(&scale)).unwrap();
    let vibes = fixture.vibes(0);
    let customs = fixture.run("customVibes", json!({}));
    let backup = fixture.path("new.sqlite");
    fixture.run("backup", json!({"path": backup}));
    let broken = fixture.path("broken.sqlite");
    fs::copy(&backup, &broken).unwrap();
    let edit = Connection::open(&broken).unwrap();
    for (index, bytes) in [
        (0, vec![0; 2047]),
        (1, sound::to_bytes(&vec![f32::NAN; ALL])),
        (2, vec![0; 2048]),
    ] {
        let changed = params![bytes, fixture.ids[index]];
        edit.execute(
            "UPDATE track_vibes SET vector = ? WHERE track_id = ?",
            changed,
        )
        .unwrap();
    }
    edit.execute_batch(
        "UPDATE custom_vibes SET data = json_remove(data, '$.centre');
         UPDATE settings SET value = '{' WHERE key LIKE 'vibeScale%';",
    )
    .unwrap();
    drop(edit);

    fixture.run("restore", json!({"path": old}));
    assert_eq!(fixture.vibes(0), Value::Null);
    assert_eq!(fixture.run("customVibes", json!({})), json!({"vibes": []}));
    assert_eq!(fixture.run("vibeScale", json!({}))["fitted"], false);
    fixture.run("restore", json!({"path": backup}));
    assert_eq!(fixture.vibes(0), vibes);
    assert!(vibes.as_array().unwrap().contains(&id));
    assert_eq!(fixture.run("customVibes", json!({})), customs);
    assert_eq!(fixture.run("vibeScale", json!({}))["fitted"], true);
    fixture.run("restore", json!({"path": broken}));
    let known = [0, 1, 2, 3].map(|index| !fixture.vibes(index).is_null());
    assert_eq!(known, [false, false, false, true]);
    assert_eq!(fixture.run("customVibes", json!({})), json!({"vibes": []}));
    assert_eq!(fixture.run("vibeScale", json!({}))["fitted"], false);
}

#[test]
fn a_damaged_vibe_or_scale_is_not_read() {
    let fixture = Fixture::new(&["A", "B", "C"]);
    for index in 0..3 {
        fixture.analyze(index, at(index as f64));
    }
    let id = fixture.save("V", &[0, 1, 2])["savedId"].clone();
    let id = id.as_str().unwrap();
    let db = fixture.library.connect().unwrap();
    let data: String = db
        .query_row("SELECT data FROM custom_vibes", [], |row| row.get(0))
        .unwrap();
    assert!(CustomVibe::read(id, &data).is_some());
    let double = sound::to_bytes(&at(0.).iter().map(|value| value * 2.).collect::<Vec<_>>());
    for (at, value) in [
        ("/cut", json!(0.1)),
        ("/agreement", json!(7)),
        ("/centre", json!(STANDARD.encode(double))),
        ("/examples/1/id", json!(fixture.ids[0])),
    ] {
        let mut damaged: Value = serde_json::from_str(&data).unwrap();
        *damaged.pointer_mut(at).unwrap() = value;
        if at == "/examples/1/id" {
            damaged["examples"][0]["id"] = json!(fixture.ids[0]);
        }
        assert!(CustomVibe::read(id, &damaged.to_string()).is_none(), "{at}");
    }
    for (median, spread, fitted) in [
        (0., 1e-9, false),
        (1e100, 0.2, false),
        (0., 1e100, false),
        (0., 0.2, true),
    ] {
        let scale =
            json!({"extractor": listener::EXTRACTOR, "median": ([median; 7]), "spread": ([spread; 7])});
        save_scale(&db, Some(&scale)).unwrap();
        assert_eq!(fixture.run("vibeScale", json!({}))["fitted"], fitted);
    }
}

#[test]
fn a_batch_cancelled_before_it_starts_listens_to_nothing() {
    let fixture = Fixture::new(&["One"]);
    let batch = fixture.library.vibe_batch();
    fixture.run("cancelVibes", json!({}));
    let payload = json!({"ids": fixture.ids});
    let results = fixture
        .library
        .analyze_vibes(&payload, batch, &|_, _| panic!("listened"));
    assert_eq!(results.unwrap()["results"][0]["status"], "cancelled");
}
