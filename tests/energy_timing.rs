//! Run by hand: `cargo test --release --test energy_timing -- --ignored --nocapture`

use openlib::library::{Library, file_signature};
use rusqlite::params;
use serde_json::json;
use std::{fs, time::Instant};

/// Reads a library of 10,000 tracks, all with estimates where the catalog can hold them.
#[test]
#[ignore = "timing"]
fn reading_ten_thousand_tracks() {
    const TRACKS: usize = 10_000;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let catalog = root.join("catalog.sqlite");
    let library = Library::open(&catalog).unwrap();
    let mut db = rusqlite::Connection::open(&catalog).unwrap();
    let estimates: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = 'energy_estimates')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let peaks: Vec<f64> = (0..600).map(|i| f64::from(i % 97) / 97.0).collect();
    let transaction = db.transaction().unwrap();
    for index in 0..TRACKS {
        let path = root.join(format!("Artist {index} - Title.wav"));
        fs::write(&path, b"audio").unwrap();
        let id = format!("{index:032x}");
        let data = json!({"id": id, "path": path, "title": format!("Title {index}"),
            "artist": format!("Artist {index}"), "album": "Album", "genre": "House", "bpm": 124.0,
            "key": "8A", "duration": 361.2, "rating": 3.0, "tags": ["Peak", "Vocal"], "cues": [],
            "grid": [{"time": 0.2, "bpm": 124.0, "beat": 1}], "archived": false, "incoming": false,
            "comment": "A comment", "year": 2024, "addedAt": "2026-01-01T00:00:00Z", "peaks": peaks});
        let path = path.to_str().unwrap();
        transaction
            .execute(
                "INSERT INTO tracks VALUES (?, ?, ?)",
                params![id, path, data.to_string()],
            )
            .unwrap();
        if estimates {
            let signature: Vec<u8> = file_signature(path)
                .unwrap()
                .into_iter()
                .flat_map(i64::to_le_bytes)
                .collect();
            transaction
                .execute(
                    "INSERT INTO energy_estimates VALUES (?, ?, ?, 1, ?, NULL, '{}', 300.0)",
                    params![id, path, signature, (index % 100) as f64 / 100.0],
                )
                .unwrap();
        }
    }
    transaction.commit().unwrap();
    for action in ["workspaceState", "state"] {
        let mut times: Vec<_> = (0..41)
            .map(|_| {
                let start = Instant::now();
                let state = library.dispatch(action, &json!({})).unwrap();
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                assert_eq!(state["tracks"].as_array().unwrap().len(), TRACKS);
                elapsed
            })
            .collect();
        times.sort_by(f64::total_cmp);
        println!(
            "{action}: median {:.1} ms, fastest {:.1} ms (estimates: {estimates})",
            times[20], times[0]
        );
    }
}
