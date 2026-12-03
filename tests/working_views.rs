use anyhow::Result;
use openlib::{Backend, library::working_views::WorkingView};
use serde_json::{Value, json};

fn snapshot() -> Value {
    json!({
        "query": "polski rap",
        "filters": {
            "bpm_min": 90.0, "bpm_max": 110.0, "key": "8A", "genre": "Hip-Hop",
            "tag": "Intro, Peak", "rating": 4, "prep": "Has cues", "missing": "comment"
        },
        "sort": "bpm",
        "descending": true,
        "table": {
            "visible": ["bpm", "tags", "rating"],
            "order": ["tags", "bpm", "rating"],
            "widths": { "title": 320, "tags": 150, "bpm": 65 },
            "density": "compact"
        }
    })
}

#[test]
fn persists_reusable_search_filters_sort_and_layout_without_a_playlist() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("library.sqlite");
    let backend = Backend::open(&path)?;
    assert_eq!(backend.run("listWorkingViews", json!({}))?, json!([]));
    let payload = json!({"name": "  Polski rap · peak  ", "snapshot": snapshot()});
    let created = backend.run("createWorkingView", payload)?;
    let preset = &created[0];
    assert_eq!(preset["name"], "Polski rap · peak");
    assert_eq!(preset["snapshot"]["query"], "polski rap");
    assert_eq!(preset["snapshot"]["filters"]["prep"], "Has cues");
    assert_eq!(preset["snapshot"]["sort"], "bpm");
    assert_eq!(preset["snapshot"]["descending"], true);
    assert_eq!(
        preset["snapshot"]["table"]["widths"],
        snapshot()["table"]["widths"]
    );
    assert_eq!(preset["snapshot"]["table"]["density"], "compact");
    assert_eq!(
        preset["snapshot"]["table"]["visible"],
        json!(["tags", "bpm", "rating"])
    );
    assert_eq!(
        &preset["snapshot"]["table"]["order"].as_array().unwrap()[..3],
        &["tags", "bpm", "rating"]
    );
    assert_eq!(preset["snapshot"]["filters"], snapshot()["filters"]);
    drop(backend);
    let reopened = Backend::open(&path)?;
    assert_eq!(reopened.run("listWorkingViews", json!({}))?, created);
    let workspace = reopened.run("workspaceState", json!({}))?;
    assert_eq!(workspace["workingViews"], created);
    assert_eq!(workspace["playlists"], json!([]));
    assert_eq!(
        reopened.run("getTablePreferences", json!({}))?["configured"],
        false
    );

    let restored: WorkingView = serde_json::from_value(preset.clone())?;
    let filters = restored.snapshot.filters;
    let mut track = json!({
        "bpm": 102, "genre": "hip-hop", "key": "8a", "rating": 5,
        "cues": [{"time": 0.1}], "tags": ["intro", "PEAK"], "comment": ""
    });
    assert!(filters.includes(&track));
    track["cues"] = json!([]);
    assert!(!filters.includes(&track));
    track["cues"] = json!([{ "time": 0.1 }]);
    track["comment"] = json!("Tagged");
    assert!(!filters.includes(&track));
    Ok(())
}

#[test]
fn presets_can_be_edited_and_deleted_and_invalid_updates_do_not_change_them() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let backend = Backend::open(&directory.path().join("library.sqlite"))?;
    let created = backend.run(
        "createWorkingView",
        json!({"name":"Édit", "snapshot":snapshot()}),
    )?;
    let id = created[0]["id"].as_str().unwrap();
    assert!(
        backend
            .run(
                "createWorkingView",
                json!({"name":"e\u{301}DIT", "snapshot":snapshot()})
            )
            .is_err()
    );

    let invalid = json!({
        "id": id, "snapshot": { "query":"x", "filters":{"bpm_min":120,"bpm_max":110}, "sort":"", "descending":false, "table":{} }
    });
    assert!(backend.run("updateWorkingView", invalid).is_err());
    assert_eq!(backend.run("listWorkingViews", json!({}))?, created);

    let renamed = backend.run("renameWorkingView", json!({"id":id,"name":"Warmup"}))?;
    assert_eq!(renamed[0]["name"], "Warmup");
    assert_eq!(renamed[0]["snapshot"], created[0]["snapshot"]);
    let mut replacement = snapshot();
    replacement["query"] = json!("house");
    let updated = backend.run("updateWorkingView", json!({"id":id,"snapshot":replacement}))?;
    assert_eq!(updated[0]["id"], id);
    assert_eq!(updated[0]["name"], "Warmup");
    assert_eq!(updated[0]["snapshot"]["query"], "house");

    assert_eq!(
        backend.run("deleteWorkingView", json!({"id":id}))?,
        json!([])
    );
    assert!(backend.run("deleteWorkingView", json!({"id":id})).is_err());
    Ok(())
}
