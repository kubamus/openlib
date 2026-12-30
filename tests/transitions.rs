use openlib::platform::Canonical;
use openlib::{
    Backend, KeyRelation,
    transition::{Plan, plan},
    wheel_code, wheel_position,
};
use serde_json::{Value, json};

fn track(id: &str, bpm: f64, duration: f64) -> Value {
    json!({"id":id,"bpm":bpm,"duration":duration,"grid":[{"time":0.0,"bpm":bpm,"beat":1}]})
}

fn run(a: &Value, b: &Value, payload: Value) -> Plan {
    plan(a, b, &Value::Null, &Value::Null, &payload).unwrap_or_else(|error| panic!("{error:#}"))
}

fn near(left: f64, right: f64) {
    assert!((left - right).abs() < 1e-6, "{left} is not {right}");
}

/// What holds for every plan of two tracks.
fn check(plan: &Plan, a: &Value, b: &Value) {
    near(plan.total, plan.lead + plan.overlap + plan.tail);
    near(plan.from.start + plan.lead, plan.from.anchor);
    assert!(plan.lead >= 0.0 && plan.tail >= 0.0 && plan.overlap >= 0.999);
    for (side, track) in [(&plan.from, a), (&plan.to, b)] {
        let duration = track["duration"].as_f64().unwrap();
        assert!(0.0 <= side.start && side.start <= side.anchor, "{side:?}");
        assert!(side.anchor < side.end && side.end <= duration, "{side:?}");
        assert!(side.end - side.start <= 115.0, "{side:?}");
        assert!(side.bars_after <= 16);
        assert_eq!(side.loop_ends.len(), side.bars_after as usize);
        assert!(side.loop_ends.is_sorted());
        if let Some(&last) = side.loop_ends.last() {
            assert!(last <= duration + 0.001 && last <= side.end + 0.001);
        }
    }
    let text = serde_json::to_string(plan).unwrap();
    let read: Plan = serde_json::from_str(&text).unwrap();
    assert_eq!(rounded(json!(read)), rounded(json!(plan)));
}

/// JSON numbers come back within the last bit or two.
fn rounded(value: Value) -> Value {
    match value {
        Value::Object(fields) => fields.into_iter().map(|(k, v)| (k, rounded(v))).collect(),
        Value::Array(items) => items.into_iter().map(rounded).collect(),
        Value::Number(number) if number.is_f64() => {
            json!((number.as_f64().unwrap() * 1e9).round() / 1e9)
        }
        other => other,
    }
}

#[test]
fn a_synced_mix_on_two_grids() {
    let (a, b) = (track("a", 124.0, 300.0), track("b", 122.0, 300.0));
    let result = run(&a, &b, json!({}));
    check(&result, &a, &b);
    let bar = 240.0 / 124.0;
    assert!(result.synced && result.grid_aligned && result.sync_note.is_empty());
    near(result.rate, 124.0 / 122.0);
    near(result.lead, 2.0 * bar);
    near(result.overlap, 8.0 * bar);
    near(result.tail, 2.0 * bar);
    near(result.overlap_bars, 8.0);
    near(result.from.bar_seconds, bar);
    near(result.to.bar_seconds, 240.0 / 122.0);
    // The last downbeat that leaves overlap and tail, and the first one.
    assert_eq!(result.from.label, "Last downbeat with room");
    let room = 300.0 - result.from.anchor;
    assert!(room >= 10.0 * bar - 1e-6 && room < 11.0 * bar);
    near(
        (result.from.anchor / bar)
            .fract()
            .min(1.0 - (result.from.anchor / bar).fract()),
        0.0,
    );
    assert_eq!(result.to.anchor, 0.0);
    assert_eq!(result.to.label, "First downbeat");
    assert_eq!((result.to.start, result.from.bars_after), (0.0, 10));
    assert_eq!(result.to.bars_after, 16);
    let shape = serde_json::to_value(&result).unwrap();
    for name in [
        "overlapBars",
        "syncNote",
        "keyFrom",
        "keyAfter",
        "suggestedShift",
        "vocalOverlap",
        "gridAligned",
    ] {
        assert!(shape.get(name).is_some(), "{name}");
    }
    for name in ["trackId", "barSeconds", "downbeatKnown", "barsAfter"] {
        assert!(shape["to"].get(name).is_some(), "{name}");
    }
}

#[test]
fn half_and_double_time_play_at_their_own_speed() {
    for (from, to) in [(124.0, 62.0), (62.0, 124.0)] {
        let (a, b) = (track("a", from, 300.0), track("b", to, 300.0));
        let result = run(&a, &b, json!({}));
        check(&result, &a, &b);
        assert!(result.synced, "{from} {to}");
        near(result.rate, 1.0);
        near(result.overlap, 8.0 * 240.0 / from);
        near(result.to.bar_seconds, 240.0 / to);
        assert!(
            !result
                .warnings
                .iter()
                .any(|warning| warning.contains("drift"))
        );
    }
}

#[test]
fn sync_reaches_from_nine_tenths_to_eleven_tenths() {
    let a = track("a", 110.0, 300.0);
    for (to, rate) in [
        (100.0, Some(1.1)),
        (110.0 / 0.9, Some(0.9)),
        (99.9, None),
        (122.4, None),
    ] {
        let b = track("b", to, 300.0);
        let result = run(&a, &b, json!({}));
        check(&result, &a, &b);
        match rate {
            Some(rate) => near(result.rate, rate),
            None => {
                assert!(!result.synced && !result.sync_note.is_empty(), "{to}");
                assert_eq!(result.rate, 1.0);
            }
        }
        assert_eq!(result.synced, rate.is_some(), "{to}");
    }
    let off = run(&a, &track("b", 109.0, 300.0), json!({"sync":false}));
    assert!(!off.synced && off.rate == 1.0 && off.sync_note.contains("off"));
}

#[test]
fn every_overlap_from_one_to_sixteen_bars() {
    let (a, b) = (track("a", 124.0, 300.0), track("b", 126.0, 300.0));
    for bars in 1..=16 {
        let result = run(&a, &b, json!({ "overlapBars": bars }));
        check(&result, &a, &b);
        near(result.overlap_bars, f64::from(bars));
        near(result.overlap, f64::from(bars) * 240.0 / 124.0);
    }
}

#[test]
fn unknown_tempo_and_key_are_said() {
    let a = json!({"id":"a","duration":200.0});
    let b = json!({"id":"b","duration":200.0});
    let result = run(&a, &b, json!({}));
    check(&result, &a, &b);
    assert!(!result.synced && !result.grid_aligned && !result.from.downbeat_known);
    assert_eq!((result.from.bpm, result.from.bar_seconds), (None, 2.0));
    assert_eq!((result.overlap, result.lead, result.tail), (16.0, 4.0, 4.0));
    assert_eq!(result.from.anchor, 180.0);
    assert_eq!(result.from.label, "Near the end");
    assert_eq!(result.to.label, "Start of the track");
    assert_eq!(
        (result.key_from.as_str(), result.key_after.as_str()),
        ("", "")
    );
    assert!(!result.key_fits && result.suggested_shift.is_none());
    assert_eq!(result.vocal_overlap.risk, "unknown");
    assert!(
        result
            .warnings
            .iter()
            .any(|warning| warning.contains("one bar counts as 2 s"))
    );
    assert!(!result.sync_note.is_empty());

    // A BPM without a grid gives bars but no downbeats.
    let c = json!({"id":"c","duration":200.0,"bpm":120.0});
    let result = run(&c, &c, json!({"sameTrack":true}));
    check(&result, &c, &c);
    assert!(result.synced && !result.grid_aligned);
    assert_eq!((result.overlap, result.from.anchor), (16.0, 180.0));
}

#[test]
fn a_tempo_that_moves_is_averaged_and_warned_about() {
    let a = track("a", 120.0, 300.0);
    // Four bars at 118 BPM, then 122.
    let change = 16.0 * 60.0 / 118.0;
    let b = json!({"id":"b","duration":300.0,"grid":[
        {"time":0.0,"bpm":118.0,"beat":1},{"time":change,"bpm":122.0,"beat":1}]});
    let result = run(&a, &b, json!({}));
    check(&result, &a, &b);
    assert!(result.synced);
    let span = change + 16.0 * 60.0 / 122.0;
    near(result.rate, span / 16.0);
    near(result.to.bar_seconds, span / 8.0);
    // Loops follow the grid, not the mean.
    near(result.to.loop_ends[3], change);
    near(result.to.loop_ends[7], span);
    assert!(
        result
            .warnings
            .iter()
            .any(|warning| warning.contains("20 ms"))
    );
    // Inside the first four bars nothing moves.
    let short = run(&a, &b, json!({"overlapBars":4}));
    near(short.rate, 120.0 / 118.0);
    assert!(
        !short
            .warnings
            .iter()
            .any(|warning| warning.contains("20 ms"))
    );
}

#[test]
fn anchors_near_the_ends_are_kept_and_the_overlap_is_cut() {
    let (a, b) = (track("a", 120.0, 100.0), track("b", 120.0, 100.0));
    let start = run(&a, &b, json!({"fromAnchor":0.0,"toAnchor":0.0}));
    check(&start, &a, &b);
    assert_eq!(
        (start.lead, start.from.start, start.to.start),
        (0.0, 0.0, 0.0)
    );

    let late = run(&a, &b, json!({"fromAnchor":97.0,"toAnchor":10.0123456}));
    check(&late, &a, &b);
    assert_eq!((late.from.anchor, late.to.anchor), (97.0, 10.0123456));
    near(late.overlap, 3.0);
    near(late.overlap_bars, 1.5);
    assert_eq!((late.tail, late.from.bars_after), (4.0, 1));
    assert!(
        late.warnings
            .iter()
            .any(|warning| warning.contains("less audio"))
    );

    let short_b = run(&a, &b, json!({"toAnchor":98.5}));
    check(&short_b, &a, &b);
    near(short_b.overlap, 1.5);
    assert_eq!((short_b.tail, short_b.to.bars_after), (0.0, 0));

    for payload in [
        json!({"fromAnchor":99.5}),
        json!({"toAnchor":99.5}),
        json!({"fromAnchor":100.0}),
        json!({"fromAnchor":-1.0}),
        json!({"toAnchor":"0"}),
    ] {
        assert!(
            plan(&a, &b, &Value::Null, &Value::Null, &payload).is_err(),
            "{payload}"
        );
    }
}

#[test]
fn tracks_shorter_than_the_region() {
    let (a, b) = (track("a", 120.0, 10.0), track("b", 120.0, 6.0));
    let result = run(&a, &b, json!({"overlapBars":16}));
    check(&result, &a, &b);
    assert_eq!(
        (result.from.anchor, result.overlap, result.tail),
        (0.0, 6.0, 0.0)
    );
    near(result.overlap_bars, 3.0);
    let tiny = track("t", 120.0, 0.6);
    assert!(plan(&tiny, &b, &Value::Null, &Value::Null, &json!({})).is_err());

    let slow = run(
        &track("a", 30.0, 900.0),
        &track("b", 30.0, 900.0),
        json!({"overlapBars":16}),
    );
    near(slow.overlap, 80.0);
}

#[test]
fn numbers_and_ids_are_checked() {
    let (a, b) = (track("a", 120.0, 100.0), track("b", 120.0, 100.0));
    let fails = |payload: Value| plan(&a, &b, &Value::Null, &Value::Null, &payload).is_err();
    for payload in [
        json!({"overlapBars":0}),
        json!({"overlapBars":17}),
        json!({"overlapBars":2.5}),
        json!({"semitones":7}),
        json!({"semitones":-7}),
        json!({"semitones":"1"}),
        json!({"sync":1}),
    ] {
        assert!(fails(payload.clone()), "{payload}");
    }
    assert!(plan(&a, &a, &Value::Null, &Value::Null, &json!({})).is_err());
}

#[test]
fn a_phrase_map_places_the_mix() {
    let (a, b) = (track("a", 120.0, 100.0), track("b", 120.0, 100.0));
    let map = |label: &str, anchor: f64| {
        json!({"map":{"duration":100.0,"sections":[
            {"start":anchor,"end":anchor+8.0,"label":label,"mixAnchor":anchor+0.04,"confidence":0.9}]}})
    };
    let result = plan(&a, &b, &map("outro", 64.0), &map("intro", 8.0), &json!({})).unwrap();
    assert_eq!((result.from.anchor, result.to.anchor), (64.0, 8.0));
    assert_eq!(
        (result.from.label.as_str(), result.from.confidence),
        ("outro", 0.9)
    );
    assert!(
        result.grid_aligned && result.warnings.is_empty(),
        "{:?}",
        result.warnings
    );
    assert_eq!(result.to.start, 7.0);
}

#[test]
fn keys_are_shifted_and_a_shift_suggested() {
    let keys: Vec<String> = (1..=12)
        .flat_map(|number| [format!("{number}A"), format!("{number}B")])
        .collect();
    let keyed = |id: &str, key: &str| {
        let mut track = track(id, 120.0, 100.0);
        track["key"] = json!(key);
        track
    };
    let fits = |from: &str, to: &str| {
        openlib::key_relation(wheel_position(from).unwrap(), wheel_position(to).unwrap())
            != KeyRelation::Other
    };
    for from in &keys {
        for to in &keys {
            let (a, b) = (keyed("a", from), keyed("b", to));
            let result = run(&a, &b, json!({}));
            assert_eq!(result.key_fits, fits(from, to));
            let after = |shift: i32| run(&a, &b, json!({ "semitones": shift }));
            let smallest =
                (0..=3).find(|&size| [size, -size].iter().any(|&shift| after(shift).key_fits));
            assert_eq!(
                result.suggested_shift.map(i32::abs),
                smallest,
                "{from} {to}"
            );
            if let Some(shift) = result.suggested_shift {
                let shifted = after(shift);
                assert!(
                    shifted.key_fits && fits(from, &shifted.key_after),
                    "{from} {to}"
                );
                assert_eq!(shifted.suggested_shift, Some(shift));
            }
        }
    }
    // A semitone up is seven steps round the wheel: C is 8B, C sharp is 3B.
    let up = run(&keyed("a", "3B"), &keyed("b", "C"), json!({"semitones":1}));
    assert_eq!(Some(up.key_after), wheel_code("C#"));
    assert_eq!((up.key_to.as_str(), up.suggested_shift), ("8B", Some(1)));
}

struct App {
    _dir: tempfile::TempDir,
    backend: Backend,
    id: String,
}

impl App {
    fn new(cues: Value, grid: Value) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonical().unwrap();
        let backend = Backend::open(&root.join("catalog.sqlite")).unwrap();
        backend
            .run(
                "importLibraryData",
                json!({"tracks":[{"path":root.join("a.wav"),"title":"A","duration":100.0,
                    "bpm":120.0,"cues":cues,"grid":grid}]}),
            )
            .unwrap();
        let state = backend.run("workspaceState", json!({})).unwrap();
        let id = state["tracks"][0]["id"].as_str().unwrap().to_owned();
        Self {
            _dir: dir,
            backend,
            id,
        }
    }

    fn save(&self, mut payload: Value) -> anyhow::Result<Value> {
        payload["trackId"] = json!(self.id);
        self.backend.run("saveTransitionLoop", payload)
    }

    fn cues(&self) -> Value {
        self.backend.run("getTrack", json!({"id":self.id})).unwrap()["cues"].clone()
    }
}

#[test]
fn a_saved_loop_takes_a_free_slot_and_can_be_undone() {
    let other = json!([{"slot":0,"type":"cue","time":1.0,"name":"Drop"},
        {"type":"cue","time":50.0,"name":"Memory"}]);
    let app = App::new(other.clone(), json!([{"time":0.0,"bpm":120.0,"beat":1}]));
    let saved = app
        .save(json!({"start":8.0004,"bars":4,"name":"Mix out"}))
        .unwrap();
    assert_eq!(
        (saved["slot"].as_u64(), saved["exists"].as_bool()),
        (Some(1), Some(false))
    );
    assert_eq!(saved["undo"], "Save mix loop");
    let cues = app.cues();
    assert_eq!(cues.as_array().unwrap().len(), 3);
    assert_eq!(cues[0], other[0]);
    assert_eq!(cues[2], other[1]);
    assert_eq!(
        cues[1],
        json!({"slot":1,"type":"loop","time":8.0,"end":16.0,"name":"Mix out","color":"#818cf8"})
    );

    // The same loop again, whatever slot is asked for.
    for payload in [
        json!({"start":8.0,"bars":4}),
        json!({"start":8.0,"bars":4,"slot":5}),
    ] {
        assert_eq!(app.save(payload).unwrap(), json!({"exists":true,"slot":1}));
    }
    assert_eq!(app.cues(), cues);

    let taken = app
        .save(json!({"start":20.0,"bars":1,"slot":0}))
        .unwrap_err();
    assert_eq!(taken.to_string(), "Hot cue 1 is already used.");
    assert_eq!(app.cues(), cues);
    app.save(json!({"start":20.0,"bars":1,"slot":0,"replace":true}))
        .unwrap();
    assert_eq!(app.cues()[0]["name"], "Mix out");
    assert_eq!(
        app.cues()[1],
        json!({"slot":0,"type":"loop","time":20.0,"end":22.0,
        "name":"Loop 1","color":"#22d3ee"})
    );

    app.backend.run("undo", json!({})).unwrap();
    assert_eq!(app.cues(), cues);
    app.backend.run("undo", json!({})).unwrap();
    assert_eq!(app.cues(), other);
}

#[test]
fn a_loop_follows_the_grid_and_needs_room() {
    // The tempo doubles after one bar.
    let app = App::new(
        json!([]),
        json!([{"time":0.5,"bpm":120.0,"beat":1},{"time":2.5,"bpm":240.0,"beat":1}]),
    );
    app.save(json!({"start":0.5,"bars":3})).unwrap();
    assert_eq!(app.cues()[0]["end"], 4.5);
    for payload in [
        json!({"start":99.0,"bars":2}),
        json!({"start":100.0,"bars":1}),
        json!({"start":-1.0,"bars":1}),
        json!({"start":1.0,"bars":0}),
        json!({"start":1.0,"bars":17}),
        json!({"start":1.0,"bars":1,"slot":8}),
        json!({"bars":1}),
    ] {
        assert!(app.save(payload.clone()).is_err(), "{payload}");
    }
    for start in 1..8 {
        app.save(json!({"start":f64::from(start) * 10.0,"bars":1}))
            .unwrap();
    }
    let full = app.save(json!({"start":90.0,"bars":1})).unwrap_err();
    assert_eq!(
        full.to_string(),
        "All 8 hot cues are used. Clear one under Cues & grid first."
    );
}

#[test]
fn the_action_plans_from_the_library() {
    let app = App::new(json!([]), json!([{"time":0.0,"bpm":120.0,"beat":1}]));
    let payload = json!({"fromId":app.id,"toId":app.id});
    assert!(app.backend.run("planTransition", payload.clone()).is_err());
    let mut payload = payload;
    payload["sameTrack"] = json!(true);
    let reply = app.backend.run("planTransition", payload).unwrap();
    let result: Plan = serde_json::from_value(reply).unwrap();
    assert_eq!((result.overlap, result.synced), (16.0, true));
}
