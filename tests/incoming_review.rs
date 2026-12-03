use openlib::Backend;
use serde_json::{Value, json};

fn call(library: &Backend, action: &str, payload: Value) -> Value {
    library
        .run(action, payload)
        .unwrap_or_else(|error| panic!("{action}: {error:#}"))
}

fn incoming(library: &Backend, root: &std::path::Path) -> Vec<Value> {
    let paths = ["A.mp3", "B.mp3"].map(|name| {
        let path = root.join(name);
        std::fs::write(&path, []).unwrap();
        path
    });
    let imported = call(
        library,
        "importFiles",
        json!({"paths":paths,"incoming":true}),
    );
    imported["tracks"].as_array().unwrap().clone()
}

#[test]
fn commit_updates_rating_tags_membership_and_incoming_together_and_undo_restores_them() {
    let tmp = tempfile::tempdir().unwrap();
    let library = Backend::open(&tmp.path().join("catalog.sqlite")).unwrap();
    let tracks = incoming(&library, tmp.path());
    let first = &tracks[0]["id"];
    let later = &tracks[1]["id"];
    call(
        &library,
        "updateTrack",
        json!({"id":first,"changes":{"rating":2,"tags":["Intro Edit"]}}),
    );
    let playlist = call(
        &library,
        "createPlaylist",
        json!({"name":"Saturday","trackIds":[later]}),
    );
    let reviewed = call(
        &library,
        "commitIncomingReview",
        json!({"id":first,"rating":4,"addTags":"intro edit, Singalong","playlistId":playlist["id"]}),
    );
    assert_eq!(reviewed["rating"], 4);
    assert_eq!(reviewed["tags"], json!(["Intro Edit", "Singalong"]));
    assert_eq!(reviewed["incoming"], false);
    assert_eq!(
        call(&library, "incomingTracks", json!({}))
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        call(&library, "state", json!({}))["playlists"][0]["trackIds"],
        json!([later, first])
    );
    call(&library, "undo", json!({}));
    let restored = call(&library, "getTrack", json!({"id":first}));
    assert_eq!(restored["rating"].as_f64(), Some(2.0));
    assert_eq!(restored["tags"], json!(["Intro Edit"]));
    assert_eq!(restored["incoming"], true);
    assert_eq!(
        call(&library, "state", json!({}))["playlists"][0]["trackIds"],
        json!([later])
    );
}

#[test]
fn invalid_destination_rolls_back_all_changes_and_skipped_tracks_remain_incoming() {
    let tmp = tempfile::tempdir().unwrap();
    let library = Backend::open(&tmp.path().join("catalog.sqlite")).unwrap();
    let tracks = incoming(&library, tmp.path());
    let first = &tracks[0]["id"];
    let second = &tracks[1]["id"];
    let smart = call(
        &library,
        "createPlaylist",
        json!({"name":"Smart","smartRules":[{"field":"artist","operator":"contains","value":"demo"}]}),
    );
    assert!(
        library
            .run(
                "commitIncomingReview",
                json!({"id":second,"rating":5,"addTags":"New tag","playlistId":smart["id"]}),
            )
            .is_err()
    );
    let current = call(&library, "getTrack", json!({"id":second}));
    assert_eq!(current["incoming"], true);
    assert!(current["rating"].is_null());
    assert_eq!(current["tags"], json!([]));
    let names = call(&library, "listTags", json!({}));
    assert!(!names.to_string().contains("New tag"));

    let reviewed = call(&library, "commitIncomingReview", json!({"id":second}));
    assert_eq!(reviewed["incoming"], false);
    assert_eq!(call(&library, "incomingTracks", json!({}))[0]["id"], *first);
    assert!(
        library
            .run("commitIncomingReview", json!({"id":second}))
            .is_err()
    );
}
