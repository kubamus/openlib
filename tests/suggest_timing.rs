//! Run by hand: `cargo test --release --test suggest_timing -- --ignored --nocapture`

use openlib::library::{Library, file_signature};
use rusqlite::params;
use serde_json::{Value, json};
use std::{fs, time::Instant};

const TRACKS: usize = 10_000;

/// Numbers that look random and are always the same.
fn mixed(index: usize, below: usize) -> usize {
    let mut value = (index as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    value ^= value >> 29;
    value = value.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    ((value ^ (value >> 32)) % below as u64) as usize
}

fn timed(name: &str, runs: usize, mut run: impl FnMut() -> Value) -> Value {
    let mut times = Vec::new();
    let mut result = Value::Null;
    for _ in 0..runs {
        let start = Instant::now();
        result = run();
        times.push(start.elapsed().as_secs_f64() * 1000.);
    }
    times.sort_by(f64::total_cmp);
    println!(
        "{name}: median {:.0} ms, slowest {:.0} ms",
        times[runs / 2],
        times[runs - 1]
    );
    result
}

#[test]
#[ignore = "timing on a large library"]
fn suggesting_from_ten_thousand_tracks() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let catalog = root.join("catalog.sqlite");
    let library = Library::open(&catalog).unwrap();
    let mut db = rusqlite::Connection::open(&catalog).unwrap();
    let peaks: Vec<f64> = (0..600).map(|i| f64::from(i % 97) / 97.0).collect();
    let ids: Vec<_> = (0..TRACKS).map(|index| format!("{index:032x}")).collect();
    let write = db.transaction().unwrap();
    for (index, id) in ids.iter().enumerate() {
        let path = root.join(format!("{index}.wav"));
        fs::write(&path, b"audio").unwrap();
        let path = path.to_str().unwrap();
        let bpm = 116. + mixed(index, 240) as f64 / 10.;
        let key = format!(
            "{}{}",
            1 + mixed(index + 1, 12),
            ["A", "B"][mixed(index + 2, 2)]
        );
        let genre = ["House", "Techno", "Deep House"][mixed(index + 3, 3)];
        let data = json!({"id": id, "path": path, "title": format!("Title {index}"),
            "artist": format!("Artist {}", mixed(index, 3000)), "genre": genre, "bpm": bpm,
            "key": key, "duration": 200 + mixed(index, 200), "rating": 3, "tags": ["Peak", "Vocal"],
            "archived": false, "incoming": false, "addedAt": "2026-01-01T00:00:00Z", "peaks": peaks});
        write
            .execute(
                "INSERT INTO tracks VALUES (?, ?, ?)",
                params![id, path, data.to_string()],
            )
            .unwrap();
        let signature: Vec<u8> = file_signature(path)
            .unwrap()
            .into_iter()
            .flat_map(i64::to_le_bytes)
            .collect();
        write
            .execute(
                "INSERT INTO energy_estimates VALUES (?, ?, ?, 1, ?, NULL, '{}', 300.0)",
                params![id, path, signature, mixed(index, 100) as f64 / 100.0],
            )
            .unwrap();
    }
    write.commit().unwrap();

    let curve = library
        .dispatch(
            "previewSetCurve",
            &json!({"shape": "slowBuild", "low": 20, "high": 90}),
        )
        .unwrap();
    let set = |count: usize, every: usize| {
        let items: Vec<_> = (0..count)
            .map(|index| json!({"query": "", "trackId": (index % every == 0).then(|| &ids[index])}))
            .collect();
        library
            .dispatch(
                "createSetFromMatches",
                &json!({"name": "Big", "items": items, "curve": curve}),
            )
            .unwrap()
    };
    let rules = |set: &Value| {
        let changes = json!({"rules": {"artistSpacing": 5, "skipSessions": 3}});
        library
            .dispatch("updateSet", &json!({"id": set["id"], "changes": changes}))
            .unwrap();
    };
    let small = set(21, 2);
    rules(&small);
    let slot = &small["slots"][9]["id"];
    timed("suggestSlot", 21, || {
        library
            .dispatch("suggestSlot", &json!({"id": small["id"], "slotId": slot}))
            .unwrap()
    });
    let smart = library
        .dispatch(
            "createPlaylist",
            &json!({"name": "Smart", "smartRules": [{"field": "genre", "operator": "is", "value": "House"}]}),
        )
        .unwrap();
    timed("suggestSlot from a smart playlist", 11, || {
        let options = json!({"filters": {"playlistId": smart["id"]}});
        library
            .dispatch(
                "suggestSlot",
                &json!({"id": small["id"], "slotId": slot, "options": options}),
            )
            .unwrap()
    });
    for (count, runs) in [(100, 5), (1000, 3)] {
        let empty = set(count, count + 1);
        // Slot 1 is filled by `set`, so clear it.
        library
            .dispatch(
                "editSet",
                &json!({"id": empty["id"], "op": "clear", "slotId": empty["slots"][0]["id"]}),
            )
            .unwrap();
        rules(&empty);
        for (name, options) in [
            ("previewFill", json!({})),
            (
                "previewFill, nothing fits",
                json!({"filters": {"bpm": {"min": 900}}}),
            ),
        ] {
            let plan = timed(&format!("{name} {count}"), runs, || {
                library
                    .dispatch(
                        "previewFill",
                        &json!({"id": empty["id"], "options": options}),
                    )
                    .unwrap()
            });
            println!("  filled {}, left {}", plan["filled"], plan["left"]);
        }
    }
    for count in [30, 100, 1000] {
        let full = set(count, 1);
        rules(&full);
        let plan = timed(&format!("previewReorder {count}"), 3, || {
            library
                .dispatch("previewReorder", &json!({"id": full["id"]}))
                .unwrap()
        });
        println!("  before {}\n  after  {}", plan["before"], plan["after"]);
    }
}
