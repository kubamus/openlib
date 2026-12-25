use serde_json::{Value, json};
use slint::{Color, ComponentHandle, ModelRc};

use super::super::{BeatSegment, CueMark, CuePad, workspace::refill};
use super::{Deck, Playback, Work, clock};

const HOT_CUE_COLORS: [&str; 8] = [
    "#22d3ee", "#818cf8", "#f472b6", "#fb923c", "#facc15", "#34d399", "#f87171", "#a3e635",
];

impl Playback {
    pub(super) fn jump_beat(&self, direction: i32) {
        let position = self.position();
        let tempo = active_tempo(&self.0.state.borrow().track, position);
        let period = tempo.map_or(0.5, |tempo| 60.0 / tempo.bpm);
        self.seek((position + f64::from(direction) * period) as f32);
    }

    pub(super) fn exit_loop(&self) {
        if self.0.state.borrow_mut().active_loop.take().is_some()
            && let Some(ui) = self.0.ui.upgrade()
        {
            ui.global::<Deck>().set_looping(false);
        }
    }

    pub(super) fn activate_cue(&self, slot: usize) {
        let cue = cue_at(&self.0.state.borrow().track, slot).cloned();
        if let Some(cue) = cue {
            let Some(start) = cue["time"].as_f64() else {
                return;
            };
            self.seek(start as f32);
            if cue["type"] == "loop"
                && let Some(end) = cue["end"].as_f64().filter(|end| *end > start)
                && let bounded_end = end.min(self.duration())
                && start < bounded_end
            {
                self.0.state.borrow_mut().active_loop = Some((start, bounded_end));
                self.publish_transport();
            }
            self.resume();
        } else {
            self.set_cue(slot, false);
        }
    }

    pub(super) fn add_loop(&self) {
        let slot = {
            let state = self.0.state.borrow();
            (0..HOT_CUE_COLORS.len()).find(|slot| cue_at(&state.track, *slot).is_none())
        };
        self.save_cue(slot, true);
    }

    pub(super) fn set_cue(&self, slot: usize, new_loop: bool) {
        if slot < HOT_CUE_COLORS.len() {
            self.save_cue(Some(slot), new_loop);
        }
    }

    fn save_cue(&self, slot: Option<usize>, new_loop: bool) {
        let position = self.position();
        let duration = self.duration();
        let state = self.0.state.borrow();
        let time = if state.preferences.snap {
            snap_time(&state.track, position, duration)
        } else {
            position
        };
        let time = millis_within(time, duration);
        let mut cues = values(&state.track["cues"]);
        let previous = slot.and_then(|slot| {
            cues.iter()
                .position(|cue| cue["slot"].as_u64() == Some(slot as u64))
        });
        let mut cue = previous.map(|index| cues[index].clone()).unwrap_or_else(|| {
            if let Some(slot) = slot {
                json!({"slot": slot, "type": "cue", "name": format!("Cue {}", slot+1), "color": HOT_CUE_COLORS[slot]})
            } else {
                json!({"type": "cue", "name": "Memory loop"})
            }
        });
        let loop_length = if new_loop {
            if previous.is_none()
                && let Some(slot) = slot
            {
                cue["name"] = json!(format!("Loop {}", slot + 1));
            }
            Some(active_tempo(&state.track, time).map_or(2.0, |tempo| 240.0 / tempo.bpm))
        } else if cue["type"] == "loop" {
            cue["end"]
                .as_f64()
                .zip(cue["time"].as_f64())
                .map(|(end, start)| end - start)
                .filter(|length| *length > 0.0)
        } else {
            None
        };
        if let Some(length) = loop_length {
            let end = millis_within(time + length, duration);
            if end <= time {
                self.feedback("Place the loop before the end of the track.", true);
                return;
            }
            cue["type"] = json!("loop");
            cue["end"] = json!(end);
        }
        cue["time"] = json!(time);
        if let Some(index) = previous {
            cues[index] = cue;
        } else {
            cues.push(cue);
        }
        sort_markers(&mut cues);
        drop(state);
        self.save_field(
            "cues",
            json!(cues),
            if loop_length.is_some() {
                "Loop saved"
            } else {
                "Cue saved"
            },
        );
    }

    pub(super) fn remove_cue(&self, slot: usize) {
        let mut cues = values(&self.0.state.borrow().track["cues"]);
        if let Some(index) = cues
            .iter()
            .position(|cue| cue["slot"].as_u64() == Some(slot as u64))
        {
            cues.remove(index);
            self.exit_loop();
            self.save_field("cues", json!(cues), "Cue cleared");
        }
    }

    pub(super) fn set_beat_one(&self) {
        let position = self.position();
        let state = self.0.state.borrow();
        let Some(tempo) = active_tempo(&state.track, position) else {
            self.feedback("Set a BPM before placing beat 1.", true);
            return;
        };
        let mut grid = values(&state.track["grid"]);
        let mut marker = tempo
            .index
            .map_or_else(|| json!({}), |index| grid[index].clone());
        let duration = state.player.as_ref().map_or(0.0, |player| player.duration);
        marker["time"] = json!(millis_within(position, duration));
        marker["bpm"] = json!(tempo.bpm);
        marker["beat"] = json!(1);
        marker.as_object_mut().unwrap().remove("phaseSource");
        marker["gridEdited"] = json!(true);
        if let Some(index) = tempo.index {
            grid[index] = marker;
        } else {
            grid.push(marker);
        }
        sort_markers(&mut grid);
        drop(state);
        self.save_field("grid", json!(grid), "Beat 1 saved");
    }

    fn save_field(&self, field: &'static str, updated: Value, message: &'static str) {
        let Some(ui) = self.0.ui.upgrade() else {
            return;
        };
        let deck = ui.global::<Deck>();
        let state = self.0.state.borrow();
        if !deck.get_ready_for_cues() || deck.get_saving_cues() {
            return;
        }
        if self.send(Work::Save {
            id: state.track_id().to_owned(),
            generation: state.generation,
            field,
            previous: state.track[field].clone(),
            updated,
            message,
        }) {
            deck.set_saving_cues(true);
            self.feedback("Saving…", false);
        } else {
            self.feedback("Cue changes are unavailable.", true);
        }
    }
}

pub(super) fn publish(deck: &Deck<'_>, track: &Value, duration: f64) -> Vec<BeatSegment> {
    let mut markers = track["cues"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(index, cue)| {
            let time = cue["time"].as_f64()?;
            if duration <= 0.0 || !(0.0..duration).contains(&time) {
                return None;
            }
            let end = cue["end"].as_f64().unwrap_or(time).clamp(time, duration);
            Some(CueMark {
                start: (time / duration) as f32,
                end: (end / duration) as f32,
                tag: cue["slot"]
                    .as_u64()
                    .filter(|slot| *slot < 8)
                    .map_or_else(|| "M".to_owned(), |slot| (slot + 1).to_string())
                    .into(),
                color: marker_color(cue, index),
                label: cue["name"].as_str().unwrap_or_default().into(),
                room: 0.0,
            })
        })
        .collect::<Vec<_>>();
    set_marker_room(&mut markers);
    let mut pads = (0..HOT_CUE_COLORS.len())
        .map(|slot| {
            let found = track["cues"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .find(|(_, cue)| cue["slot"].as_u64() == Some(slot as u64));
            let cue = found.map(|(_, cue)| cue);
            let label = cue
                .and_then(|cue| cue["name"].as_str())
                .filter(|name| !name.is_empty());
            let clock = cue.and_then(|cue| cue["time"].as_f64()).map(clock);
            let description = match (label, clock) {
                (Some(label), Some(clock)) => {
                    format!("Hot cue {}: {label} at {clock}", slot + 1)
                }
                (None, Some(clock)) => format!("Hot cue {} at {clock}", slot + 1),
                (_, None) => format!("Set hot cue {}", slot + 1),
            };
            CuePad {
                slot: slot as i32,
                index: found.map_or(-1, |(index, _)| index as i32),
                position: cue.and_then(|cue| cue["time"].as_f64()).unwrap_or(-1.0) as f32,
                time_label: cue
                    .and_then(|cue| cue["time"].as_f64())
                    .map(precise_time)
                    .unwrap_or_default()
                    .into(),
                looping: cue.is_some_and(|cue| cue["type"] == "loop"),
                label: label
                    .map_or_else(|| format!("{}", slot + 1), str::to_owned)
                    .into(),
                description: description.into(),
                populated: cue.is_some(),
                color: marker_color(cue.unwrap_or(&Value::Null), slot),
                next: duration as f32,
            }
        })
        .collect::<Vec<_>>();
    set_pad_ranges(&mut pads);
    let cue_count = track["cues"].as_array().map_or(0, Vec::len);
    let slotted_count = pads.iter().filter(|pad| pad.populated).count();
    deck.set_memory_count(cue_count.saturating_sub(slotted_count) as i32);
    let segments = segments(track, duration);
    let grid = track["grid"].as_array();
    let first = grid.and_then(|grid| grid.first()).unwrap_or(&Value::Null);
    let mode = match first["gridMode"].as_str() {
        Some("fixed") => (1, "Fixed"),
        Some("flexible") => (2, "Flexible"),
        _ => (0, "Auto"),
    };
    deck.set_grid_fit_mode(mode.0);
    deck.set_grid_model(i32::from(first["gridQuality"] == "fast"));
    deck.set_grid_refit_ready(first["gridMode"].is_string() && first["gridModel"] == "beat-this"
        && !openlib::grid_is_protected(&track["grid"]));
    let status = match grid.and_then(|grid| grid.first()) {
        None => "No saved beatgrid".into(),
        Some(_) if openlib::grid_is_protected(&track["grid"]) => "Saved beatgrid".into(),
        Some(marker) if marker["gridReview"] == true || marker["phaseSource"] == "estimated" =>
            "Estimated beatgrid · Check by ear".into(),
        Some(marker) if marker["gridModel"] == "beat-this" => {
            let quality = if marker["gridQuality"] == "fast" { "Fast" } else { "Full" };
            if let Some(grid) = grid.filter(|grid| grid.len() > 1) {
                format!("Beat This! {quality} · {} · {} tempo sections", mode.1, grid.len())
            } else {
                format!("Beat This! {quality} · {} · Steady tempo", mode.1)
            }
        }
        Some(_) => "Saved beatgrid".into(),
    };
    deck.set_grid_status(status.into());
    deck.set_has_grid(!segments.is_empty());
    deck.set_segments(ModelRc::from(segments.as_slice()));
    deck.set_markers(ModelRc::from(markers.as_slice()));
    deck.set_pads(refill(deck.get_pads(), pads));
    segments
}

/// Where the next or previous section starts. Half a second into one, the previous is its own start.
pub(super) fn section_start(starts: &[f32], position: f32, forward: bool) -> Option<f32> {
    let starts = starts.iter().copied();
    if forward {
        starts.filter(|&start| start > position + 0.01).min_by(f32::total_cmp)
    } else {
        starts.filter(|&start| start < position - 0.5).max_by(f32::total_cmp)
    }
}

/// How much of the track each marker has before the next one (or the end) begins.
fn set_marker_room(markers: &mut [CueMark]) {
    let starts: Vec<f32> = markers.iter().map(|marker| marker.start).collect();
    for marker in markers {
        let next = starts
            .iter()
            .copied()
            .filter(|&start| start > marker.start)
            .fold(1.0, f32::min);
        marker.room = next - marker.start;
    }
}

/// Points each populated pad at the next one in time, whatever their slots. Of two pads at
/// the same time the earlier slot gets an empty range, so the later one is the current one.
fn set_pad_ranges(pads: &mut [CuePad]) {
    let mut order: Vec<usize> = (0..pads.len()).filter(|&i| pads[i].populated).collect();
    order.sort_by(|&a, &b| pads[a].position.total_cmp(&pads[b].position).then(a.cmp(&b)));
    for pair in order.windows(2) {
        pads[pair[0]].next = pads[pair[1]].position;
    }
}

fn precise_time(seconds: f64) -> String {
    let ms = (seconds.max(0.0) * 1000.0).round() as u64;
    format!("{}:{:02}.{:03}", ms / 60_000, ms / 1000 % 60, ms % 1000)
}

fn segments(track: &Value, duration: f64) -> Vec<BeatSegment> {
    let mut anchors = track["grid"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|marker| {
            let anchor = marker["time"]
                .as_f64()
                .filter(|time| (0.0..duration).contains(time))?;
            let bpm = marker["bpm"].as_f64().filter(|bpm| *bpm > 0.0)?;
            let beat = marker["beat"].as_i64().unwrap_or(1).clamp(1, 4);
            Some((anchor, bpm, beat))
        })
        .collect::<Vec<_>>();
    anchors.sort_by(|a, b| a.0.total_cmp(&b.0));
    anchors.dedup_by(|a, b| a.0 == b.0);
    anchors
        .iter()
        .enumerate()
        .map(|(index, &(anchor, bpm, beat))| BeatSegment {
            anchor: anchor as f32,
            start: if index == 0 { 0.0 } else { anchor as f32 },
            end: anchors.get(index + 1).map_or(duration, |next| next.0) as f32,
            period: (60.0 / bpm) as f32,
            beat: beat as i32,
        })
        .collect()
}

fn cue_at(track: &Value, slot: usize) -> Option<&Value> {
    track["cues"]
        .as_array()?
        .iter()
        .find(|cue| cue["slot"].as_u64() == Some(slot as u64))
}

pub(super) struct Tempo {
    pub(super) index: Option<usize>,
    pub(super) bpm: f64,
    pub(super) anchor: f64,
    segment_start: f64,
    next_anchor: f64,
}

pub(super) fn active_tempo(track: &Value, time: f64) -> Option<Tempo> {
    let markers = track["grid"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(index, marker)| {
            let time = marker["time"].as_f64().filter(|time| *time >= 0.0)?;
            let bpm = marker["bpm"].as_f64().filter(|bpm| *bpm > 0.0)?;
            Some((index, time, bpm))
        });
    let mut current = None::<(usize, f64, f64)>;
    let mut first = None::<(usize, f64, f64)>;
    let mut next = None::<(usize, f64, f64)>;
    for marker in markers {
        if first.is_none_or(|first| marker.1 < first.1) {
            first = Some(marker);
        }
        if marker.1 <= time {
            if current.is_none_or(|current| marker.1 >= current.1) {
                current = Some(marker);
            }
        } else if next.is_none_or(|next| marker.1 < next.1) {
            next = Some(marker);
        }
    }
    if let Some((index, anchor, bpm)) = current.or(first) {
        if next.is_some_and(|next| next.0 == index) {
            next = track["grid"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .filter_map(|(index, marker)| {
                    let time = marker["time"].as_f64().filter(|time| *time > anchor)?;
                    let bpm = marker["bpm"].as_f64().filter(|bpm| *bpm > 0.0)?;
                    Some((index, time, bpm))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1));
        }
        Some(Tempo {
            index: Some(index),
            bpm,
            anchor,
            segment_start: if first.is_some_and(|first| first.0 == index) {
                0.0
            } else {
                anchor
            },
            next_anchor: next.map_or(f64::INFINITY, |next| next.1),
        })
    } else {
        track["bpm"]
            .as_f64()
            .filter(|bpm| *bpm > 0.0)
            .map(|bpm| Tempo {
                index: None,
                bpm,
                anchor: 0.0,
                segment_start: 0.0,
                next_anchor: f64::INFINITY,
            })
    }
}

pub(super) fn snap_time(track: &Value, time: f64, duration: f64) -> f64 {
    active_tempo(track, time).map_or(time, |tempo| tempo.snap_time(time, duration))
}

impl Tempo {
    pub(super) fn snap_time(&self, time: f64, duration: f64) -> f64 {
        let interval = 60.0 / self.bpm;
        let first = ((self.segment_start - self.anchor) / interval - 1e-7).ceil();
        let last = ((duration.min(self.next_anchor) - self.anchor) / interval + 1e-7).floor();
        if first > last {
            return time;
        }
        let snapped =
            self.anchor + ((time - self.anchor) / interval).round().clamp(first, last) * interval;
        if self.next_anchor <= duration && (time - self.next_anchor).abs() < (time - snapped).abs()
        {
            self.next_anchor
        } else {
            snapped
        }
    }
}

fn values(value: &Value) -> Vec<Value> {
    value.as_array().cloned().unwrap_or_default()
}

fn sort_markers(markers: &mut [Value]) {
    markers.sort_by(|a, b| {
        a["time"]
            .as_f64()
            .unwrap_or_default()
            .total_cmp(&b["time"].as_f64().unwrap_or_default())
    });
}

fn millis_within(time: f64, duration: f64) -> f64 {
    (time.max(0.0) * 1000.0)
        .round()
        .min((duration * 1000.0).floor())
        / 1000.0
}

fn marker_color(cue: &Value, fallback: usize) -> Color {
    let fallback = cue["slot"].as_u64().map_or(fallback, |slot| slot as usize);
    let hex = cue["color"]
        .as_str()
        .filter(|value| value.len() == 7)
        .and_then(|value| value.strip_prefix('#'))
        .and_then(|value| u32::from_str_radix(value, 16).ok())
        .unwrap_or_else(|| {
            u32::from_str_radix(&HOT_CUE_COLORS[fallback % HOT_CUE_COLORS.len()][1..], 16).unwrap()
        });
    Color::from_argb_encoded(0xff00_0000 | hex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_are_stepped_through_in_time() {
        // Cues are in the order they were set.
        let starts = [30.0, 0.0, 60.0];
        assert_eq!(section_start(&starts, 10.0, true), Some(30.0));
        assert_eq!(section_start(&starts, 30.0, true), Some(60.0));
        assert_eq!(section_start(&starts, 60.0, true), None);
        assert_eq!(section_start(&starts, 45.0, false), Some(30.0));
        assert_eq!(section_start(&starts, 30.2, false), Some(0.0));
        assert_eq!(section_start(&starts, 0.0, false), None);
        assert_eq!(section_start(&[], 5.0, true), None);
    }

    #[test]
    fn marker_room_and_pad_ranges_follow_time_not_slot() {
        let pad = |position: f32, populated| CuePad {
            position,
            populated,
            next: 100.0,
            ..Default::default()
        };
        let mut pads = [pad(60.0, true), pad(10.0, true), pad(-1.0, false), pad(60.0, true)];
        set_pad_ranges(&mut pads);
        assert_eq!(pads.map(|pad| pad.next), [60.0, 60.0, 100.0, 100.0]);

        let mark = |start| CueMark {
            start,
            ..Default::default()
        };
        let mut markers = [mark(0.5), mark(0.25), mark(0.5)];
        set_marker_room(&mut markers);
        assert_eq!(markers.map(|marker| marker.room), [0.5, 0.25, 0.5]);
    }
}
