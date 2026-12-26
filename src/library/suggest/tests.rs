use super::*;
use std::cell::Cell as Counter;

/// A library of tracks that all fit each other, `t00` first by title, and a set of `t00`.
fn library(tracks: usize) -> (tempfile::TempDir, Library, Value) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let library = Library::open(&root.join("catalog.sqlite")).unwrap();
    let db = library.connect().unwrap();
    for index in 0..tracks {
        let id = format!("t{index:02}");
        let path = root.join(format!("{id}.wav"));
        fs::write(&path, b"audio").unwrap();
        let path = path.to_str().unwrap();
        let data = json!({"id": id, "path": path, "title": id, "bpm": 124, "key": "8A"});
        db.execute(
            "INSERT INTO tracks VALUES (?, ?, ?)",
            params![id, path, data.to_string()],
        )
        .unwrap();
    }
    let set = library
        .dispatch("createSet", &json!({"name": "Friday", "trackIds": ["t00"]}))
        .unwrap();
    (temp, library, set)
}

#[test]
fn a_surprise_is_drawn_from_the_best_ten() {
    let (_temp, library, set) = library(15);
    let offered = Counter::new(0);
    let pick = |payload: Value, number: usize| {
        let mut payload = payload;
        payload["id"] = set["id"].clone();
        payload["at"] = json!(1);
        payload["surprise"] = json!(true);
        let draw = |below: usize| {
            offered.set(below);
            Ok(number)
        };
        let result = library
            .transaction(false, |db| suggest_slot(db, &payload, &draw))
            .unwrap();
        result["pick"]["trackId"].clone()
    };
    assert_eq!(pick(json!({}), 0), "t01");
    assert_eq!(offered.get(), 10);
    assert_eq!(pick(json!({"offset": 5, "limit": 1}), 9), "t10");
    // Not the last one again.
    assert_eq!(pick(json!({"notTrackId": "t01"}), 0), "t02");
    assert_eq!(offered.get(), 9);
    assert_eq!(pick(json!({"notTrackId": "t14"}), 9), "t10");

    for index in 2..15 {
        let id = format!("t{index:02}");
        library
            .dispatch(
                "updateTrack",
                &json!({"id": id, "changes": {"archived": true}}),
            )
            .unwrap();
    }
    // Unless there is no other.
    assert_eq!(pick(json!({"notTrackId": "t01"}), 0), "t01");
    offered.set(0);
    let none = json!({"options": {"filters": {"genres": ["None"]}}});
    assert_eq!(pick(none, 0), Value::Null);
    assert_eq!(offered.get(), 0);
    for below in 1..20 {
        assert!(random(below).unwrap() < below);
    }
}
