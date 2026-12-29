use openlib::{Backend, library::Library};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{fs, path::Path, thread};

fn call(library: &Library, action: &str, payload: Value) -> Value {
    library
        .dispatch(action, &payload)
        .unwrap_or_else(|error| panic!("{action}: {error:#}"))
}

fn wave(directory: &Path, name: &str) -> String {
    let path = directory.join(name);
    let mut bytes = b"RIFF".to_vec();
    bytes.extend_from_slice(&8036u32.to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&[16, 0, 0, 0, 1, 0, 1, 0]);
    bytes.extend_from_slice(&8000u32.to_le_bytes());
    bytes.extend_from_slice(&16000u32.to_le_bytes());
    bytes.extend_from_slice(&[2, 0, 16, 0]);
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&8000u32.to_le_bytes());
    bytes.resize(8044, 0);
    fs::write(&path, bytes).unwrap();
    path.to_str().unwrap().to_owned()
}

#[test]
fn smart_playlist_keeps_cross_field_search_prep_status_and_source_membership() {
    let temp = tempfile::tempdir().unwrap();
    let library = Library::open(&temp.path().join("library.sqlite")).unwrap();
    let tracks = [
        ("Night Driver", "Rin Mata", "House"),
        ("Night Shift", "Rin Mata", "house"),
        ("Night Train", "Rin Mata", "House"),
    ];
    let paths = tracks.map(|(title, artist, genre)| {
        json!({"path": wave(temp.path(), &format!("{title}.wav")), "title": title, "artist": artist, "genre": genre})
    });
    call(&library, "importLibraryData", json!({"tracks": paths}));
    let state = call(&library, "workspaceState", json!({}));
    let identifier = |title| {
        state["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|track| track["title"] == title)
            .unwrap()["id"]
            .clone()
    };
    let first = identifier("Night Driver");
    let lower_genre = identifier("Night Shift");
    let third = identifier("Night Train");
    let source = call(
        &library,
        "createPlaylist",
        json!({"name":"Source", "trackIds":[&lower_genre,&first]}),
    );
    let smart = call(
        &library,
        "createPlaylist",
        json!({
            "name":"Filtered source",
            "smartRules":[
                {"field":"collection","operator":"is","value":format!("playlist:{}", source["id"].as_str().unwrap())},
                {"field":"trackSearch","operator":"contains","value":"mata night"},
                {"field":"prepStatus","operator":"is","value":"nocues"},
                {"field":"genre","operator":"exact","value":"House"}
            ]
        }),
    );
    let members = || {
        let playlists = call(&library, "workspaceState", json!({}))["playlists"]
            .as_array()
            .unwrap()
            .clone();
        playlists
            .iter()
            .find(|playlist| playlist["id"] == smart["id"])
            .unwrap()["trackIds"]
            .clone()
    };
    assert_eq!(members(), json!([&first]));
    call(
        &library,
        "updateRegularPlaylist",
        json!({"id":source["id"], "changes":{"addTrackIds":[&third]}}),
    );
    assert_eq!(members(), json!([&first, &third]));
    call(
        &library,
        "updateTrack",
        json!({"id":first, "changes":{"cues":[{"type":"cue","time":0}]}}),
    );
    assert_eq!(members(), json!([&third]));
}

#[test]
fn import_to_playlist_adds_existing_tracks_and_undoes_membership_with_import() {
    let temp = tempfile::tempdir().unwrap();
    let library = Library::open(&temp.path().join("catalog.sqlite")).unwrap();
    let first = wave(temp.path(), "A.wav");
    let second = wave(temp.path(), "B.wav");
    let imported = call(&library, "importFiles", json!({"paths": [first]}));
    let first_id = &imported["tracks"][0]["id"];
    let playlist = call(&library, "createPlaylist", json!({"name": "Set"}));
    let report = call(
        &library,
        "importFiles",
        json!({"paths": [first, second, second, temp.path().join("Missing.wav")], "playlistId": playlist["id"]}),
    );
    assert_eq!(report["imported"], 1);
    assert_eq!(report["playlistAdded"], 2);
    assert_eq!(
        report["skippedFiles"][0]["reason"],
        "Included more than once."
    );
    assert_eq!(report["errors"][0]["error"], "File or folder is missing.");
    assert_eq!(
        call(&library, "state", json!({}))["playlists"][0]["trackIds"],
        json!([first_id, report["tracks"][0]["id"]]),
    );
    call(&library, "undo", json!({}));
    let state = call(&library, "state", json!({}));
    assert_eq!(state["playlists"][0]["trackIds"], json!([]));
    assert_eq!(state["tracks"].as_array().unwrap().len(), 1);
    assert!(Path::new(&second).is_file());
}

#[test]
fn concurrent_native_import_is_idempotent() {
    let temp = tempfile::tempdir().unwrap();
    let library = Library::open(&temp.path().join("catalog.sqlite")).unwrap();
    let path = wave(temp.path(), "Artist - Lantern.wav");
    let count: u64 = thread::scope(|scope| {
        let threads: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    call(&library, "importFiles", json!({"paths": [path]}))["imported"]
                        .as_u64()
                        .unwrap()
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .sum()
    });
    assert_eq!(count, 1);
    let result = call(&library, "state", json!({}));
    assert_eq!(result["tracks"][0]["duration"].as_f64(), Some(0.5));
    assert_eq!(result["tracks"][0]["title"], "Lantern");
    assert_eq!(result["tracks"][0]["artist"], "Artist");
    assert_eq!(result["tracks"].as_array().unwrap().len(), 1);
}

#[test]
fn track_tag_sets_and_metadata_retries_preserve_other_edits() {
    let temp = tempfile::tempdir().unwrap();
    let library = Library::open(&temp.path().join("catalog.sqlite")).unwrap();
    let run = |action, payload| call(&library, action, payload);
    run(
        "importLibraryData",
        json!({"tracks": [{"path": temp.path().join("Track.flac"),
            "tags": ["House"], "comment": "Original", "rating": 4}]}),
    );
    let initial = run("state", json!({}))["tracks"][0].clone();
    let id = &initial["id"];
    let assign = |tag, assigned| {
        run(
            "setTrackTag",
            json!({"id": id, "tag": tag, "assigned": assigned}),
        )
    };
    assert_eq!(
        assign("Peak", true),
        json!({"tag": "Peak", "assigned": true})
    );
    assert_eq!(
        assign("peak", true),
        json!({"tag": "Peak", "assigned": true})
    );
    assign("house", false);
    assign("Warmup", true);
    assert_eq!(
        assign("HOUSE", false),
        json!({"tag": "House", "assigned": false})
    );

    let save =
        json!({"id": id, "changes": {"comment": "Draft"}, "expected": {"comment": "Original"}});
    run("updateTrack", save.clone());
    run("updateTrack", save);
    let stale = json!({"id": id, "changes": {"comment": "Other", "rating": 2}, "expected": {"comment": "Original"}});
    assert!(library.dispatch("updateTrack", &stale).is_err());
    let track = run("getTrack", json!({"id": id}));
    assert_eq!(track["tags"], json!(["Peak", "Warmup"]));
    assert_eq!(track["comment"], "Draft");
    assert_eq!(track["rating"].as_f64(), Some(4.0));
    run("undo", json!({}));
    assert_eq!(run("getTrack", json!({"id": id}))["comment"], "Original");
}

#[test]
fn library_tags_can_be_renamed_removed_and_restored() {
    let temp = tempfile::tempdir().unwrap();
    let backend = Backend::open(&temp.path().join("catalog.sqlite")).unwrap();
    let run = |action, payload| backend.run(action, payload).unwrap();
    run(
        "importLibraryData",
        json!({"tracks": [
            {"path": temp.path().join("Active.wav"), "tags": ["Peak", "House"]},
            {"path": temp.path().join("Archived.wav"), "tags": ["peak"], "archived": true}
        ]}),
    );
    let smartlist = run(
        "createPlaylist",
        json!({"name": "Peak tracks", "smartRules": [{"field": "tags", "operator": "is", "value": "peak"}]}),
    );
    let before = run("state", json!({}));
    let active = &before["tracks"][0]["id"];
    assert_eq!(before["playlists"][0]["trackIds"], json!([active]));

    assert!(
        backend
            .run("renameTag", json!({"name": "Peak", "newName": "HOUSE"}))
            .is_err()
    );
    assert_eq!(
        run("renameTag", json!({"name": "peak", "newName": " PEAK "}))["tag"],
        "PEAK"
    );
    let renamed = run(
        "renameTag",
        json!({"name": "PEAK", "newName": "  Main   Set  "}),
    );
    assert_eq!(
        renamed,
        json!({"tag": "Main Set", "tags": ["House", "Main Set"]})
    );
    let state = run("state", json!({}));
    assert_eq!(state["tracks"][0]["tags"], json!(["Main Set", "House"]));
    assert_eq!(state["tracks"][1]["tags"], json!(["Main Set"]));
    assert_eq!(state["playlists"][0]["id"], smartlist["id"]);
    assert_eq!(state["playlists"][0]["smartRules"][0]["value"], "Main Set");
    assert_eq!(state["playlists"][0]["trackIds"], json!([active]));
    run("undo", json!({}));
    assert_eq!(run("listTags", json!({})), json!(["House", "PEAK"]));
    run("undo", json!({}));
    assert_eq!(run("state", json!({})), before);

    run(
        "deleteTag",
        json!({"name": "Peak", "removeFromTracks": true}),
    );
    assert_eq!(run("listTags", json!({})), json!(["House"]));
    let state = run("state", json!({}));
    assert_eq!(state["tracks"][0]["tags"], json!(["House"]));
    assert_eq!(state["tracks"][1]["tags"], json!([]));
    run("undo", json!({}));
    assert_eq!(run("state", json!({})), before);

    run("createTag", json!({"names": ["Warm-up"]}));
    run("renameTag", json!({"name": "Warm-up", "newName": "Opener"}));
    assert_eq!(
        run("listTags", json!({})),
        json!(["House", "Opener", "Peak"])
    );
    run(
        "deleteTag",
        json!({"name": "Opener", "removeFromTracks": true}),
    );
    assert_eq!(run("listTags", json!({})), json!(["House", "Peak"]));
    run("undo", json!({}));
    assert_eq!(
        run("listTags", json!({})),
        json!(["House", "Opener", "Peak"])
    );
    run("undo", json!({}));
    assert_eq!(
        run("listTags", json!({})),
        json!(["House", "Peak", "Warm-up"])
    );
    run("undo", json!({}));
    assert_eq!(run("listTags", json!({})), json!(["House", "Peak"]));
}

#[test]
fn json_tag_import_merges_unique_matches_and_undoes_as_one_edit() {
    let temp = tempfile::tempdir().unwrap();
    let catalog = temp.path().join("catalog.sqlite");
    let backend = Backend::open(&catalog).unwrap();
    let source = temp.path().join("tags.json");
    let cafe = temp.path().join("Café.flac");
    let empty = temp.path().join("Empty.wav");
    let second = temp.path().join("Second.wav");
    let run = |action, payload| backend.run(action, payload).unwrap();
    run(
        "importLibraryData",
        json!({"tracks": [
            {"path": cafe, "title": "Keep this title", "rating": 4, "tags": ["House"]},
            {"path": empty, "tags": ["Keep"]},
            {"path": second},
            {"path": temp.path().join("left/Duplicate.flac")},
            {"path": temp.path().join("right/Duplicate.flac")}
        ]}),
    );
    let entries = json!([
        {"filename":"CAFE\u{301}.FLAC", "tags":["house", "Peak"]},
        {"filename":"Café.flac", "tags":["Peak", "Singalong"]},
        {"filename":"Empty.wav", "tags":[]},
        {"filename":"Second.wav", "tags":["Warm-up"]},
        {"filename":"Duplicate.flac", "tags":["Ambiguous"]},
        {"filename":"Missing.wav", "tags":["Unmatched"]}
    ]);
    fs::write(&source, format!("\u{feff}{entries}")).unwrap();
    let before_preview = run("state", json!({}));
    let preview = run("previewTagsJson", json!({"path":source}));
    assert_eq!(preview["updated"], 2);
    assert_eq!(run("state", json!({})), before_preview);
    assert!(
        backend
            .run(
                "importTagsJson",
                json!({"path":source, "previewToken":"stale"})
            )
            .is_err()
    );
    assert_eq!(run("state", json!({})), before_preview);
    let result = run(
        "importTagsJson",
        json!({"path":source, "previewToken":preview["previewToken"]}),
    );
    assert_eq!(
        result,
        json!({
            "entries":6, "matched":3, "updated":2, "ratingMatched":0, "ratingUpdated":0,
            "unmatched":["Missing.wav"], "ambiguous":["Duplicate.flac"]
        })
    );
    let tracks = || {
        run("state", json!({}))["tracks"]
            .as_array()
            .unwrap()
            .clone()
    };
    let imported = tracks();
    assert_eq!(imported.len(), 5);
    assert_eq!(imported[0]["tags"], json!(["House", "Peak", "Singalong"]));
    assert_eq!(imported[0]["title"], "Keep this title");
    assert_eq!(imported[0]["rating"].as_f64(), Some(4.0));
    assert_eq!(imported[1]["tags"], json!(["Keep"]));
    assert_eq!(imported[2]["tags"], json!(["Warm-up"]));
    assert!(imported[3]["tags"].as_array().unwrap().is_empty());
    assert!(imported[4]["tags"].as_array().unwrap().is_empty());
    assert_eq!(run("importTagsJson", json!({"path":source}))["updated"], 0);

    fs::write(
        &source,
        r#"[{"filename":"Second.wav","tags":["Extra"]},{"filename":"../Outside.wav","tags":["Invalid"]}]"#,
    )
    .unwrap();
    assert!(
        backend
            .run("importTagsJson", json!({"path":source}))
            .is_err()
    );
    assert_eq!(tracks(), imported);
    assert_eq!(run("undo", json!({}))["undone"], true);
    let restored = tracks();
    assert_eq!(restored[0]["tags"], json!(["House"]));
    assert_eq!(restored[2]["tags"], json!([]));
}

#[test]
fn json_rating_import_preserves_scores_across_undo_and_backup() {
    let temp = tempfile::tempdir().unwrap();
    let catalog = temp.path().join("catalog.sqlite");
    let source = temp.path().join("rating.json");
    let snapshot = temp.path().join("backup.sqlite");
    let backend = Backend::open(&catalog).unwrap();
    let run = |action, payload| backend.run(action, payload).unwrap();
    run(
        "importLibraryData",
        json!({"tracks": [
            {"path": temp.path().join("First.flac"), "tags": ["Existing"], "rating": 4},
            {"path": temp.path().join("Second.flac")}
        ]}),
    );
    let import = |entries: Value| {
        fs::write(&source, entries.to_string()).unwrap();
        run("importTagsJson", json!({"path": source}))
    };
    let tracks = || run("workspaceState", json!({}))["tracks"].clone();
    let entries = json!([
        {"filename": "FIRST.flac", "tags": ["New"], "rating": 3},
        {"filename": "first.FLAC", "rating": 5},
        {"filename": "First.flac", "rating": null},
        {"filename": "Second.flac", "tags": [], "rating": 2},
        {"filename": "Missing.flac", "rating": 4}
    ]);
    let result = import(entries.clone());
    assert_eq!(result["updated"], 2);
    assert_eq!(result["ratingMatched"], 2);
    assert_eq!(result["ratingUpdated"], 2);
    assert_eq!(result["unmatched"], json!(["Missing.flac"]));
    let original = tracks();
    assert_eq!(original[0]["rating"], 5);
    assert_eq!(original[0]["tags"], json!(["Existing", "New"]));
    assert_eq!(original[1]["rating"], 2);
    let repeated = import(entries);
    assert_eq!(repeated["ratingMatched"], 2);
    assert_eq!(repeated["ratingUpdated"], 0);
    assert_eq!(repeated["updated"], 0);
    let changed = import(json!([{"filename": "First.flac", "rating": 3}]));
    assert_eq!(changed["ratingMatched"], 1);
    assert_eq!(changed["ratingUpdated"], 1);
    assert_eq!(tracks()[0]["rating"], 3);
    assert_eq!(
        import(json!([{"filename": "First.flac", "tags": [], "rating": null}]))["updated"],
        0
    );
    assert_eq!(tracks()[0]["rating"], 3);
    run("undo", json!({}));
    assert_eq!(tracks(), original);
    for invalid in [json!("high"), json!(0), json!(6), json!(2.5)] {
        let invalid_entries = json!([
            {"filename": "First.flac", "rating": 1},
            {"filename": "Second.flac", "rating": invalid}
        ]);
        fs::write(&source, invalid_entries.to_string()).unwrap();
        assert!(
            backend
                .run("importTagsJson", json!({"path": source}))
                .is_err()
        );
    }
    assert_eq!(tracks(), original);

    let reopened = Backend::open(&catalog).unwrap();
    assert_eq!(
        reopened.run("workspaceState", json!({})).unwrap()["tracks"],
        original
    );
    run("backup", json!({"path": snapshot}));
    run("undo", json!({}));
    let undone = tracks();
    assert_eq!(undone[0]["rating"].as_f64(), Some(4.0));
    assert!(undone[1]["rating"].is_null());
    assert_eq!(undone[0]["tags"], json!(["Existing"]));
    let restored = run("restore", json!({"path": snapshot}));
    assert_eq!(tracks(), original);
    let previous = Path::new(restored["previousBackup"].as_str().unwrap());
    assert!(previous.is_file());
    let previous = Backend::open(previous).unwrap();
    assert_eq!(
        previous.run("workspaceState", json!({})).unwrap()["tracks"],
        undone
    );
}

#[test]
fn legacy_history_schema_and_backup_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    let catalog = temp.path().join("catalog.sqlite");
    let path = wave(temp.path(), "Lantern.wav");
    let legacy = json!({
        "id":"legacy", "title":"Original", "path":path, "archived":false,
        "tags":["House"], "energy":7.5, "rating":4
    });
    let mut edited = legacy.clone();
    edited["title"] = json!("Edited");
    {
        let db = Connection::open(&catalog).unwrap();
        db.execute_batch(
            "CREATE TABLE tracks (id TEXT PRIMARY KEY, path TEXT NOT NULL UNIQUE, data TEXT NOT NULL);
             CREATE TABLE playlists (id TEXT PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE history (id INTEGER PRIMARY KEY AUTOINCREMENT, changes TEXT NOT NULL);
             PRAGMA user_version = 1;",
        ).unwrap();
        db.execute(
            "INSERT INTO tracks VALUES ('legacy', ?, ?)",
            params![path, edited.to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO history (changes) VALUES (?)",
            [json!([["tracks", "legacy", legacy]]).to_string()],
        )
        .unwrap();
    }

    let legacy_backup = temp.path().join("legacy-backup.sqlite");
    fs::copy(&catalog, &legacy_backup).unwrap();
    let backend = Backend::open(&catalog).unwrap();
    let track = || backend.run("getTrack", json!({"id":"legacy"})).unwrap();
    assert_eq!(track()["title"], "Edited");
    assert!(track().get("energy").is_none());
    assert_eq!(backend.run("undo", json!({})).unwrap()["undone"], true);
    assert!(track().get("energy").is_none());
    assert_eq!(track()["rating"], 4);
    assert_eq!(
        backend.run("listTags", json!({})).unwrap(),
        json!(["House"])
    );
    backend
        .run("recordPlayback", json!({"id":"legacy"}))
        .unwrap();
    let snapshot = temp.path().join("backup.sqlite");
    backend.run("backup", json!({"path": snapshot})).unwrap();
    backend
        .run(
            "updateTrack",
            json!({"id":"legacy", "changes":{"title":"New"}}),
        )
        .unwrap();
    backend
        .run("recordPlayback", json!({"id":"legacy"}))
        .unwrap();
    backend.run("restore", json!({"path": snapshot})).unwrap();
    assert_eq!(
        backend.run("getTrack", json!({"id":"legacy"})).unwrap()["title"],
        "Original"
    );
    assert_eq!(
        backend.run("playHistory", json!({})).unwrap()[0]["plays"],
        1
    );
    assert_eq!(backend.run("state", json!({})).unwrap()["canUndo"], false);
    backend
        .run("restore", json!({"path": legacy_backup}))
        .unwrap();
    assert_eq!(track()["title"], "Edited");
    assert!(track().get("energy").is_none());
    assert_eq!(track()["tags"], json!(["House"]));
}

#[test]
fn stale_previews_roll_back_the_whole_edit_and_membership_undo_is_atomic() {
    let temp = tempfile::tempdir().unwrap();
    let library = Library::open(&temp.path().join("catalog.sqlite")).unwrap();
    let path = wave(temp.path(), "Testing.wav");
    let imported = call(&library, "importFiles", json!({"paths": [path]}));
    let id = &imported["tracks"][0]["id"];
    let edit = library.dispatch(
        "updateTrackChanges",
        &json!({"updates": [
            {"id": id, "before": {"title":"Testing"}, "changes":{"title":"Another"}},
            {"id": id, "before": {"title":"Stale"}, "changes":{"artist":"New"}}
        ]}),
    );
    assert!(edit.is_err());
    assert_eq!(
        call(&library, "getTrack", json!({"id":id}))["title"],
        "Testing"
    );
    call(
        &library,
        "createPlaylist",
        json!({"name":"Set", "trackIds":[id]}),
    );
    call(&library, "deleteTracks", json!({"ids":[id]}));
    assert_eq!(
        call(&library, "state", json!({}))["playlists"][0]["trackIds"],
        json!([])
    );
    call(&library, "undo", json!({}));
    assert_eq!(
        call(&library, "state", json!({}))["playlists"][0]["trackIds"],
        json!([id])
    );
    assert!(Path::new(&path).is_file());
}

#[test]
fn analysis_for_an_old_file_cannot_overwrite_metadata_after_restore() {
    use openlib::library::file_signature;

    let temp = tempfile::tempdir().unwrap();
    let library = Library::open(&temp.path().join("catalog.sqlite")).unwrap();
    let path = wave(temp.path(), "Waveform.wav");
    let imported = call(&library, "importFiles", json!({"paths": [path]}));
    let id = imported["tracks"][0]["id"].as_str().unwrap();
    let source = imported["tracks"][0]["path"].as_str().unwrap();
    let signature = file_signature(source);
    let generation = library.analysis_generation();
    let waveform = json!({"peaks": [1.0], "bpm": 120.0});
    library
        .save_analysis(
            id,
            source,
            signature,
            generation,
            &waveform,
            0.5,
            100,
            &[255, 0, 0, 0],
            false,
        )
        .unwrap();
    let stored = call(&library, "getWaveform", json!({"id": id}));

    let snapshot = temp.path().join("backup.sqlite");
    call(&library, "backup", json!({"path": snapshot}));
    call(&library, "deleteTracks", json!({"ids": [id]}));
    assert!(call(&library, "getWaveform", json!({"id": id})).is_null());
    call(&library, "restore", json!({"path": snapshot}));
    assert_eq!(call(&library, "getWaveform", json!({"id": id})), stored);

    let stale = library.save_analysis(
        id,
        source,
        signature,
        generation,
        &json!({"peaks": [0.0]}),
        0.5,
        100,
        &[0; 4],
        true,
    );
    assert!(stale.is_err());
    assert_eq!(call(&library, "getWaveform", json!({"id": id})), stored);
}

#[test]
fn the_filter_row_and_the_words_of_the_scales_are_checked_and_in_backups() {
    let temp = tempfile::tempdir().unwrap();
    let library = Library::open(&temp.path().join("library.sqlite")).unwrap();
    let standard = call(&library, "getFilterRow", json!({}));
    assert_eq!(
        standard,
        json!({"pins": ["energy", "rating", "bpm", "genre", "tags", "vibe", "prep"], "bpmRanges": []})
    );
    let row = call(&library, "setFilterRow", json!({
        "pins": ["key", "color", "key", 3, "energy"],
        "bpmRanges": [[null, 99.99], [120, 124], [120, 124], [130, 120], [null, null], ["fast", 90], [160, null]]
    }));
    let kept = json!({"pins": ["key", "energy"], "bpmRanges": [[null, 99.99], [120.0, 124.0], [160.0, null]]});
    assert_eq!(row, kept);
    let many: Vec<_> = (0..30).map(|step| json!([100 + step, 101 + step])).collect();
    let cut = call(&library, "setFilterRow", json!({"pins": [], "bpmRanges": many}));
    assert_eq!((cut["pins"].clone(), cut["bpmRanges"].as_array().unwrap().len()), (json!([]), 20));
    assert_eq!(call(&library, "getFilterRow", json!({}))["pins"], json!([]));

    let words = call(&library, "getScaleWords", json!({}));
    assert_eq!(words["rating"][3], json!({"name": "Hit", "sentence": "Most recognize it quickly."}));
    assert_eq!(words["energy"][4]["name"], "Peak");
    let own = json!({"rating": [{"name": "  Rare\nfind ", "sentence": ""}], "energy": []});
    let changed = call(&library, "setScaleWords", own);
    assert_eq!(changed["rating"][0], json!({"name": "Rare find", "sentence": "Few will recognize it."}));
    assert_eq!(changed["rating"][1], words["rating"][1]);
    let long = json!({"energy": [{"name": "x".repeat(25)}]});
    let error = library.dispatch("setScaleWords", &long).unwrap_err().to_string();
    assert!(error.contains("at most 24"), "{error}");

    call(&library, "setFilterRow", kept.clone());
    let backup = temp.path().join("backup.sqlite");
    call(&library, "backup", json!({"path": backup}));
    call(&library, "setFilterRow", standard);
    assert_eq!(call(&library, "setScaleWords", json!({})), words);
    call(&library, "restore", json!({"path": backup}));
    assert_eq!(call(&library, "getFilterRow", json!({})), kept);
    assert_eq!(call(&library, "getScaleWords", json!({})), changed);
}

#[test]
fn an_optional_setting_that_cannot_be_read_is_the_default() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("library.sqlite");
    let library = Library::open(&path).unwrap();
    let read = ["getFilterRow", "getScaleWords", "getExportPreferences", "getTablePreferences"];
    let standard = read.map(|action| call(&library, action, json!({})));
    let db = Connection::open(&path).unwrap();
    let break_all = || {
        for key in ["filterRow", "scaleWords", "exportPreferences.v1", "tablePreferences"] {
            db.execute("INSERT OR REPLACE INTO settings (key, value) VALUES (?, '{')", [key]).unwrap();
        }
    };
    break_all();
    assert_eq!(read.map(|action| call(&library, action, json!({}))), standard);
    // Neither opening the library nor a backup of it stops at one.
    let library = Library::open(&path).unwrap();
    let backup = temp.path().join("backup.sqlite");
    call(&library, "backup", json!({"path": backup}));
    call(&library, "restore", json!({"path": backup}));
    assert_eq!(read.map(|action| call(&library, action, json!({}))), standard);
    break_all();
    call(&library, "setExportPreferences", json!({"format": "csv"}));
    assert_eq!(call(&library, "getExportPreferences", json!({}))["format"], "csv");
    // What the database itself says still comes through.
    db.execute("DROP TABLE settings", []).unwrap();
    assert!(read.iter().all(|action| library.dispatch(action, &json!({})).is_err()));
}

#[test]
fn a_backup_from_before_the_filter_row_brings_back_the_standard_one() {
    let temp = tempfile::tempdir().unwrap();
    let library = Library::open(&temp.path().join("library.sqlite")).unwrap();
    let read = ["getFilterRow", "getScaleWords"];
    let standard = read.map(|action| call(&library, action, json!({})));
    let backup = temp.path().join("backup.sqlite");
    call(&library, "backup", json!({"path": backup}));
    call(&library, "setFilterRow", json!({"pins": ["key"], "bpmRanges": [[120, 124]]}));
    call(&library, "setScaleWords", json!({"rating": [{"name": "Rare"}]}));
    call(&library, "restore", json!({"path": backup}));
    assert_eq!(read.map(|action| call(&library, action, json!({}))), standard);
}

#[test]
fn an_edit_knows_its_own_undo_step() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("library.sqlite");
    let backend = Backend::open(&path).unwrap();
    let files = ["one.wav", "two.wav"].map(|name| wave(temp.path(), name));
    backend.run("importFiles", json!({"paths": files})).unwrap();
    let state = backend.run("workspaceState", json!({})).unwrap();
    let ids = [0, 1].map(|index| state["tracks"][index]["id"].as_str().unwrap().to_owned());
    let edit = |id: &str, comment: String| json!({"id": id, "changes": {"comment": comment}});

    backend.run("updateTrack", json!({"id": ids[0], "changes": {"incoming": true}})).unwrap();
    let review = || backend.run_edit("reviewIncoming", json!({"ids": [ids[0]]})).unwrap();
    let (reviewed, step) = review();
    assert_eq!(reviewed["reviewed"], 1);
    assert_eq!(json!(step), backend.run("libraryStep", json!({})).unwrap());
    // Nothing is left to review, whatever else was changed since.
    backend.run("updateTrack", edit(&ids[1], "since".into())).unwrap();
    let (reviewed, step) = review();
    assert_eq!((reviewed["reviewed"].as_u64(), step), (Some(0), None));

    // Somebody else writes all the time.
    let db = Connection::open(&path).unwrap();
    thread::scope(|scope| {
        scope.spawn(|| {
            for round in 0..60 {
                backend.run("updateTrack", edit(&ids[1], format!("other {round}"))).unwrap();
            }
        });
        for round in 0..30 {
            let (_, step) = backend.run_edit("updateTrack", edit(&ids[0], format!("mine {round}"))).unwrap();
            let changes: String = db
                .query_row("SELECT changes FROM history WHERE id = ?", [step.unwrap()], |row| row.get(0))
                .unwrap();
            assert_eq!(serde_json::from_str::<Value>(&changes).unwrap()[0][1], ids[0]);
        }
    });
}
