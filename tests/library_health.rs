use anyhow::Result;
use openlib::Backend;
use serde_json::json;
use std::{f64::consts::TAU, fs, path::Path};

#[test]
fn relink_uses_folder_layout_and_applies_the_review_as_one_edit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let base = dir.path().canonicalize()?;
    let app = Backend::open(&base.join("catalog.sqlite"))?;
    let old_a = base.join("Old/Set A/Original.wav");
    let old_b = base.join("Old/Set B/Second.wav");
    let root = base.join("Moved");
    let new_a = root.join("Set A/Original.wav");
    let new_b = root.join("Set B/Second.wav");
    let ambiguous = root.join("Different/Original.wav");
    for path in [&new_a, &new_b, &ambiguous] {
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, b"test audio")?;
    }
    app.run(
        "importLibraryData",
        json!({"tracks": [
            {"id": "first", "path": old_a, "title": "Curated", "cues": [{"time": 1.5}]},
            {"id": "second", "path": old_b, "title": "Second"}
        ], "playlists": [{"name": "Keep order", "trackIds": ["second", "first"]}]}),
    )?;
    let before = app.run("state", json!({}))?;
    let ids = before["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|track| &track["id"])
        .collect::<Vec<_>>();
    let preview = || app.run("previewRelink", json!({"ids": ids, "root": root}));
    let first = preview()?;
    assert_eq!(first["entries"].as_array().unwrap().len(), 2);
    assert_eq!(first["entries"][0]["destination"], json!(new_a));
    let apply = |entries| {
        app.run(
            "applyRelink",
            json!({
                "ids": ids, "root": root, "entries": entries, "confirmed": true
            }),
        )
    };
    fs::write(&new_b, b"replacement changed after preview")?;
    assert!(apply(&first["entries"]).is_err());
    assert_eq!(app.run("state", json!({}))?["tracks"], before["tracks"]);

    let newest = preview()?;
    assert_eq!(
        apply(&newest["entries"])?["completed"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let after = app.run("state", json!({}))?;
    assert_eq!(after["tracks"][0]["path"], json!(new_a));
    assert_eq!(after["tracks"][0]["cues"], before["tracks"][0]["cues"]);
    assert_eq!(after["playlists"], before["playlists"]);
    app.run("undo", json!({}))?;
    assert_eq!(app.run("state", json!({}))?["tracks"], before["tracks"]);
    Ok(())
}

fn music(rate: u32, variant: usize, gain: f64, lead: f64) -> Vec<i16> {
    let frequencies = [93., 166., 380., 701., 143., 282., 955., 531., 1250.];
    (0..(rate * 18))
        .map(|sample| {
            let elapsed = f64::from(sample) / f64::from(rate) - lead;
            if elapsed < 0.0 {
                return 0;
            }
            let section = (elapsed / 0.33) as usize;
            let position =
                (section * 5 + section / 7 + variant * (section / 4 + 1)) % frequencies.len();
            let pitch = frequencies[position];
            let signal =
                (TAU * pitch * elapsed).sin() * 0.8 + (TAU * pitch * 1.5 * elapsed).sin() * 0.2;
            (gain * signal * f64::from(i16::MAX)) as i16
        })
        .collect()
}

fn wav(path: &Path, samples: &[i16]) -> Result<()> {
    let size = (samples.len() * 2) as u32;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((36 + size).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(8000u32.to_le_bytes());
    bytes.extend(16000u32.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(size.to_le_bytes());
    bytes.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
    fs::write(path, bytes)?;
    Ok(())
}

fn aiff(path: &Path, samples: &[i16]) -> Result<()> {
    let size = (samples.len() * 2) as u32;
    let mut bytes = b"FORM".to_vec();
    bytes.extend((46 + size).to_be_bytes());
    bytes.extend(b"AIFFCOMM");
    bytes.extend(18u32.to_be_bytes());
    bytes.extend(1u16.to_be_bytes());
    bytes.extend((samples.len() as u32).to_be_bytes());
    bytes.extend(16u16.to_be_bytes());
    // 16,000 Hz as an 80-bit extended float.
    bytes.extend(0x400cu16.to_be_bytes());
    bytes.extend(0xfa00000000000000u64.to_be_bytes());
    bytes.extend(b"SSND");
    bytes.extend((8 + size).to_be_bytes());
    bytes.extend([0; 8]);
    bytes.extend(samples.iter().flat_map(|sample| sample.to_be_bytes()));
    fs::write(path, bytes)?;
    Ok(())
}

#[test]
fn exact_duplicates_check_beyond_the_file_prefix() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let base = dir.path().canonicalize()?;
    let library = Backend::open(&base.join("catalog.sqlite"))?;
    let original = base.join("Original.wav");
    let identical = base.join("Identical.wav");
    let different = base.join("Different.wav");
    let mut samples = vec![0; 40_000];
    wav(&original, &samples)?;
    fs::copy(&original, &identical)?;
    samples[39_999] = 1;
    wav(&different, &samples)?;
    library.run(
        "importLibraryData",
        json!({"tracks": [{"path": original},{"path": identical},{"path": different}]}),
    )?;
    let groups = library.run("duplicateGroups", json!({}))?;
    assert_eq!(groups.as_array().unwrap().len(), 1);
    assert_eq!(groups[0]["method"], "file");
    let tracks = groups[0]["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[0]["path"], json!(original));
    assert_eq!(tracks[1]["path"], json!(identical));
    Ok(())
}

#[test]
fn finds_reencoded_audio_without_copying_timing() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let base = dir.path().canonicalize()?;
    let app = Backend::open(&base.join("catalog.sqlite"))?;
    let source = base.join("First.wav");
    let copy = base.join("Other name.aiff");
    let unrelated = base.join("Different.wav");
    wav(&source, &music(8000, 0, 0.5, 0.0))?;
    aiff(&copy, &music(16000, 0, 0.8, 0.025))?;
    wav(&unrelated, &music(8000, 1, 0.5, 0.0))?;
    app.run("importLibraryData", json!({"tracks": [
        {"path": source, "title": "Song"},
        {"path": copy, "title": "Retagged", "tags": ["Peak"], "rating": 4, "cues": [{"time": 1.5}], "grid": [{"time": 0, "bpm": 120}]},
        {"path": unrelated, "title": "Different"}
    ]}))?;
    assert_eq!(app.run("duplicateGroups", json!({}))?, json!([]));
    let matches = app.run("duplicateGroups", json!({"audio": true}))?;
    assert_eq!(matches.as_array().unwrap().len(), 1);
    assert_eq!(matches[0]["method"], "audio");
    assert_eq!(matches[0]["tracks"].as_array().unwrap().len(), 2);
    let pair = &matches[0]["tracks"];
    assert_eq!(pair[1]["path"], json!(copy));
    app.run(
        "reconcileDuplicates",
        json!({"keeperId": pair[0]["id"], "duplicateIds": [pair[1]["id"]],
            "audio": true, "copyMetadata": true, "confirmed": true
        }),
    )?;
    let keeper = app.run("getTrack", json!({"id": pair[0]["id"]}))?;
    assert_eq!(keeper["tags"], json!(["Peak"]));
    assert_eq!(keeper["rating"].as_f64(), Some(4.0));
    assert_eq!(keeper["cues"], json!([]));
    assert_eq!(keeper["grid"], json!([]));
    Ok(())
}
