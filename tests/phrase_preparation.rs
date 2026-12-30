use std::{fs, path::Path};

use anyhow::Result;
use openlib::platform::Canonical;
use openlib::Backend;
use serde_json::json;

fn wave_with_energy_change(path: &Path) -> Result<()> {
    write_wave(path, |t| {
        let (hz, level) = if t < 8.0 { (600.0, 0.1) } else { (85.0, 0.6) };
        (t * hz * std::f64::consts::TAU).sin() * level
    })
}

fn write_wave(path: &Path, sample: impl Fn(f64) -> f64) -> Result<()> {
    let rate = 8_000u32;
    let frames = 16 * rate;
    let data_size = frames * 2;
    let mut wav = Vec::with_capacity(data_size as usize + 44);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_size).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_size.to_le_bytes());
    for frame in 0..frames {
        let t = f64::from(frame) / f64::from(rate);
        let pcm = (sample(t) * 32767.0) as i16;
        wav.extend_from_slice(&pcm.to_le_bytes());
    }
    fs::write(path, wav)?;
    Ok(())
}

#[test]
fn analyze_import_and_plan_without_overwriting_cues_or_grid() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path().canonical()?;
    let out = dir.join("out.wav");
    let incoming = dir.join("in.wav");
    wave_with_energy_change(&out)?;
    wave_with_energy_change(&incoming)?;
    let backend = Backend::open(&dir.join("catalog.sqlite"))?;
    backend.run(
        "importLibraryData",
        json!({"tracks":[{"path":out,"title":"Outgoing","duration":16.0},
                         {"path":incoming,"title":"Incoming","duration":16.0}]}),
    )?;
    let snapshot = backend.run("workspaceState", json!({}))?;
    let tracks = snapshot["tracks"].as_array().expect("tracks");
    let find = |name| {
        tracks
            .iter()
            .find(|t| t["title"] == name)
            .expect("fixture track")
    };
    let a = find("Outgoing")["id"].as_str().expect("outgoing id");
    let b = find("Incoming")["id"].as_str().expect("incoming id");
    let grid = json!([{"time":0.0,"bpm":120.0,"beat":1}]);
    for id in [a, b] {
        backend.run(
            "updateTrack",
            json!({"id":id,"changes":{"grid":grid,"bpm":120.0}}),
        )?;
    }
    let generated = backend.run("analyzePhraseMap", json!({"id":a}))?;
    // Too short to have sections of its own, so everything below comes from the imported file.
    let sections = generated["map"]["sections"].as_array().expect("sections");
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[0]["label"], "unknown");
    assert_eq!(sections[0]["end"], 16.0);
    assert_eq!(generated["map"]["vocalEvents"], json!([]));

    let model = dir.join("sections.json");
    fs::write(
        &model,
        serde_json::to_vec(&json!([
            {"start":0.0,"end":8.0,"label":"verse"},
            {"start":8.0,"end":16.0,"label":"chorus"}
        ]))?,
    )?;
    let imported = backend.run("importPhraseMap", json!({"id":a,"path":model}))?;
    assert_eq!(imported["map"]["sections"][1]["label"], "chorus");
    let hook = imported["suggestions"]
        .as_array()
        .expect("ranked suggestions")
        .iter()
        .find(|suggestion| suggestion["name"] == "Hook")
        .expect("a labeled chorus should suggest a hook cue");
    assert_eq!(hook["time"], 8.0);
    backend.run("importPhraseMap", json!({"id":b,"path":model}))?;
    let before_a = backend.run("getTrack", json!({"id":a}))?;
    let before_b = backend.run("getTrack", json!({"id":b}))?;
    let plan = backend.run(
        "preAlignPhrases",
        json!({
            "fromId":a,"toId":b,"fromAnchor":8.0,"toAnchor":0.0,"overlapBars":2
        }),
    )?;
    assert_eq!(plan["from"]["anchor"], 8.0);
    assert_eq!(plan["to"]["anchor"], 0.0);
    assert_eq!(plan["tempoRatio"], 1.0);
    assert_eq!(plan["vocalOverlap"]["risk"], "unknown");
    assert_eq!(backend.run("getTrack", json!({"id":a}))?, before_a);
    assert_eq!(backend.run("getTrack", json!({"id":b}))?, before_b);

    let result = backend.run(
        "applyPhraseCue",
        json!({
            "id":a,"time":hook["time"],"name":hook["name"],
            "expectedFileRevision":imported["fileRevision"],
            "expectedGridRevision":imported["gridRevision"],
            "expectedMapRevision":imported["mapRevision"],
        }),
    )?;
    let after_a = backend.run("getTrack", json!({"id":a}))?;
    assert!(result.is_object());
    assert_eq!(after_a["grid"], before_a["grid"]);
    assert_eq!(after_a["cues"].as_array().expect("cues").len(), 1);

    assert!(
        backend
            .run("attachPhraseVocalStem", json!({"id":a,"path":out}))
            .is_err()
    );
    let stem = dir.join("isolated.wav");
    write_wave(&stem, |t| {
        if (2.25..5.25).contains(&t) {
            (t * 210.0 * std::f64::consts::TAU).sin() * 0.5
        } else {
            0.0
        }
    })?;
    let attached = backend.run("attachPhraseVocalStem", json!({"id":a,"path":stem}))?;
    assert_eq!(attached["vocalStemRanges"], 1);
    assert_eq!(
        attached["map"]["provenance"]["vocalSources"][0],
        "isolated-vocal-stem"
    );
    let start = attached["map"]["vocalEvents"][0]["time"]
        .as_f64()
        .expect("vocal start");
    assert!((start - 2.25).abs() <= 0.15, "vocal start was {start}");
    assert!(
        backend
            .run("attachPhraseVocalStem", json!({"id":a,"path":stem}))
            .is_err()
    );
    assert_eq!(backend.run("getTrack", json!({"id":a}))?, after_a);
    Ok(())
}

#[test]
fn opt_in_to_import_analysis_is_disabled_by_default_and_persisted() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("catalog.sqlite");
    let backend = Backend::open(&path)?;
    assert_eq!(
        backend.run("phraseBackgroundSettings", json!({}))?["enabled"],
        false
    );
    assert!(
        backend
            .run("setPhraseBackgroundAnalysis", json!({"enabled":"yes"}))
            .is_err()
    );
    backend.run("setPhraseBackgroundAnalysis", json!({"enabled":true}))?;
    drop(backend);
    assert_eq!(
        Backend::open(&path)?.run("phraseBackgroundSettings", json!({}))?["enabled"],
        true
    );
    Ok(())
}
