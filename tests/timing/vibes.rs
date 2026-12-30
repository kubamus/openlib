//! See `main.rs` for how to run it.

use openlib::platform::Canonical;
use openlib::library::{Library, file_signature};
use rusqlite::params;
use serde_json::{Value, json};
use std::{fs, time::Instant};

const TRACKS: usize = 10_000;
const RUNS: usize = 21;

/// Numbers from -1 to 1 that look random and are always the same.
struct Random(u64);

impl Random {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1 << 23) as f32 - 1.
    }

    /// A unit vector near one of a few centres, as genres are.
    fn vector(&mut self, centre: &[f32], spread: f32) -> Vec<f32> {
        let vector: Vec<_> = centre
            .iter()
            .map(|value| value + spread * self.next())
            .collect();
        let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
        vector.iter().map(|value| value / norm).collect()
    }
}

/// The same library with and without an analysis of each track. Half of it has no genre, which
/// is the most work for genre suggestions.
#[test]
#[ignore = "timing"]
fn ten_thousand_tracks_with_vibes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonical().unwrap();
    let catalog = root.join("catalog.sqlite");
    let library = Library::open(&catalog).unwrap();
    let mut db = rusqlite::Connection::open(&catalog).unwrap();
    let mut random = Random(7);
    let centres: Vec<_> = (0..12).map(|_| random.vector(&[0.; 512], 1.)).collect();
    let peaks: Vec<f64> = (0..600).map(|i| f64::from(i % 97) / 97.0).collect();
    let ids: Vec<_> = (0..TRACKS).map(|index| format!("{index:032x}")).collect();
    let mut heard = Vec::new();
    let write = db.transaction().unwrap();
    for (index, id) in ids.iter().enumerate() {
        let path = root.join(format!("{index}.wav"));
        fs::write(&path, b"audio").unwrap();
        let path = path.to_str().unwrap().to_owned();
        let group = index * 7 % 12;
        let genre = if index % 2 == 0 {
            String::new()
        } else {
            format!("Genre {group}")
        };
        let data = json!({"id": id, "path": path, "title": format!("Title {index}"),
            "artist": format!("Artist {}", index % 3000), "genre": genre,
            "bpm": 116. + (index % 240) as f64 / 10., "key": format!("{}A", 1 + index % 12),
            "duration": 200 + index % 200, "rating": 3, "tags": ["Peak", "Vocal"], "cues": [],
            "archived": false, "incoming": false, "addedAt": "2026-01-01T00:00:00Z", "peaks": peaks});
        write
            .execute(
                "INSERT INTO tracks VALUES (?, ?, ?)",
                params![id, path, data.to_string()],
            )
            .unwrap();
        let signature = file_signature(&path).unwrap();
        let signature: Vec<u8> = signature.into_iter().flat_map(i64::to_le_bytes).collect();
        write
            .execute(
                "INSERT INTO energy_estimates VALUES (?, ?, ?, 1, ?, NULL, '{}', 300.0)",
                params![id, path, signature, (index % 100) as f64 / 100.0],
            )
            .unwrap();
        let vector = random.vector(&centres[group], 0.05);
        let vector: Vec<u8> = vector.into_iter().flat_map(f32::to_le_bytes).collect();
        heard.push((id, path, signature, vector));
    }
    write.commit().unwrap();

    let run = |action: &str, payload: &Value| library.dispatch(action, payload).unwrap();
    let time = |name: &str, action: &str, payload: &Value, before: &dyn Fn()| {
        let mut times: Vec<_> = (0..RUNS)
            .map(|_| {
                before();
                let start = Instant::now();
                run(action, payload);
                start.elapsed().as_secs_f64() * 1000.
            })
            .collect();
        times.sort_by(f64::total_cmp);
        println!(
            "{name}: median {:.1} ms, fastest {:.1}, slowest {:.1}",
            times[RUNS / 2],
            times[0],
            times[RUNS - 1]
        );
    };
    let none = json!({});
    let first: Vec<_> = ids.iter().step_by(500).collect();
    let set = run("createSet", &json!({"name": "Big", "trackIds": first}));
    let slot = |options: Value| json!({"id": set["id"], "at": 9, "options": options});
    time("listing, not analysed", "workspaceState", &none, &|| ());
    time(
        "suggestSlot, not analysed",
        "suggestSlot",
        &slot(json!({})),
        &|| (),
    );

    let write = db.transaction().unwrap();
    for (id, path, signature, vector) in &heard {
        write
            .execute(
                "INSERT INTO track_vibes VALUES (?, ?, ?, 1, ?, 60.0)",
                params![id, path, signature, vector],
            )
            .unwrap();
    }
    write.commit().unwrap();
    // Each of these makes the library read everything about vibes again.
    let forget = || {
        db.execute("UPDATE vibe_state SET token = randomblob(16)", [])
            .unwrap();
    };
    time("listing, analysed", "workspaceState", &none, &|| ());
    time(
        "listing, just after a write",
        "workspaceState",
        &none,
        &forget,
    );
    let mut customs = Vec::new();
    for vibe in 0..10 {
        let examples: Vec<_> = (0..10).map(|n| &ids[vibe + n * 12]).collect();
        let payload = json!({"name": format!("Vibe {vibe}"), "trackIds": examples});
        customs.push(run("saveCustomVibe", &payload)["savedId"].clone());
    }
    time("listing, 10 custom vibes", "workspaceState", &none, &|| ());
    time(
        "listing, 10 custom vibes, just after a write",
        "workspaceState",
        &none,
        &forget,
    );
    time("customVibes, 10", "customVibes", &none, &|| ());
    time(
        "suggestSlot, analysed",
        "suggestSlot",
        &slot(json!({})),
        &|| (),
    );
    let all = json!({
        "prefer": {"vibes": ["dark", "vocal", customs[0], customs[1]], "similar": "very"},
        "filters": {"vibes": [customs[0]]},
    });
    time(
        "suggestSlot, everything on",
        "suggestSlot",
        &slot(all.clone()),
        &|| (),
    );
    time(
        "suggestSlot, everything on, just after a write",
        "suggestSlot",
        &slot(all),
        &forget,
    );
    time(
        "suggestGenres, 5,000 of 10,000 without",
        "suggestGenres",
        &none,
        &|| (),
    );
}
