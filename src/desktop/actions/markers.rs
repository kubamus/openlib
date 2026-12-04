use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use slint::ComponentHandle;

use super::{
    Controller, Deck, Form, FormKind, SpectrogramState, SpectrogramTick, array, choice_field,
    format_specs, metadata_change, model, number, options, shown, string, text_field, title,
};

const CUE_COLORS: &[(&str, &str)] = &[
    ("Cyan", "#22d3ee"),
    ("Indigo", "#818cf8"),
    ("Pink", "#f472b6"),
    ("Orange", "#fb923c"),
    ("Yellow", "#facc15"),
    ("Emerald", "#34d399"),
    ("Red", "#f87171"),
    ("Lime", "#a3e635"),
];

impl Controller {
    pub(super) fn marker_action(&self, grid: bool, index: i32, action: &str) -> Result<()> {
        let state = self.state().borrow();
        let track = state
            .cursor
            .as_deref()
            .and_then(|id| state.catalog.track(id))
            .context("Select a track.")?
            .clone();
        drop(state);
        let index = usize::try_from(index).ok();
        let marker = index
            .and_then(|index| array(&track[if grid { "grid" } else { "cues" }]).get(index))
            .cloned();
        let Some(ui) = self.ui() else {
            return Ok(());
        };
        let deck = ui.global::<Deck>();
        let same_track = deck.get_track_id() == string(&track, "id");
        if action == "seek" {
            let position = marker
                .as_ref()
                .and_then(|marker| marker["time"].as_f64())
                .unwrap_or_default();
            let loop_end = if !grid {
                marker
                    .as_ref()
                    .filter(|marker| marker["type"] == "loop")
                    .and_then(|marker| marker["end"].as_f64())
            } else {
                None
            };
            if let Some(playback) = self.playback() {
                playback.play_at(&track, position as f32, loop_end);
            }
            return Ok(());
        }
        let position = marker
            .as_ref()
            .and_then(|marker| marker["time"].as_f64())
            .or_else(|| same_track.then(|| f64::from(deck.get_position())))
            .unwrap_or_default();
        let data = marker.as_ref().unwrap_or(&Value::Null);
        let mut form = Form::new(
            FormKind::Marker {
                track: track.clone(),
                grid,
                index,
            },
            match (grid, marker.is_some()) {
                (true, true) => "Edit grid marker",
                (true, false) => "New grid marker",
                (false, true) => "Edit cue or loop",
                (false, false) => "New cue or loop",
            },
            title(&track),
            "Save marker",
        );
        form.fields.push(text_field(
            "Position in seconds",
            &format!("{position:.3}"),
            "e.g. 32.125",
        ));
        if grid {
            form.fields.push(text_field(
                "BPM",
                &shown(data.get("bpm").unwrap_or(&track["bpm"])),
                "e.g. 124",
            ));
            form.fields.push(text_field(
                "Beat",
                &shown(&data["beat"]),
                "Optional positive beat number",
            ));
        } else {
            form.fields
                .push(text_field("Name", string(data, "name"), "Cue name"));
            form.fields.push(choice_field(
                "Type",
                if data["type"] == "loop" {
                    "Loop"
                } else {
                    "Cue"
                },
                options(&["Cue", "Loop"]),
            ));
            form.fields.push(text_field(
                "Loop end in seconds",
                &shown(&data["end"]),
                "Leave empty for a cue",
            ));
            let slot = data["slot"].as_u64().map(|slot| slot + 1).or_else(|| {
                if marker.is_some() {
                    return None;
                }
                (1..=8).find(|slot| {
                    !array(&track["cues"])
                        .iter()
                        .any(|cue| cue["slot"].as_u64() == Some(slot - 1))
                })
            });
            let slots = std::iter::once("Memory cue".into())
                .chain((1..=8).map(|slot| slot.to_string()))
                .collect();
            form.fields.push(choice_field(
                "Hot cue slot",
                &slot.map(|slot| slot.to_string()).unwrap_or_default(),
                slots,
            ));
            let color = string(data, "color");
            let mut colors = std::iter::once("Default".to_owned())
                .chain(CUE_COLORS.iter().map(|(name, _)| (*name).to_owned()))
                .collect::<Vec<_>>();
            let chosen = CUE_COLORS
                .iter()
                .find(|(_, value)| color.eq_ignore_ascii_case(value))
                .map_or(color, |(name, _)| *name);
            if !chosen.is_empty() && !colors.iter().any(|option| option == chosen) {
                colors.push(chosen.into());
            }
            form.fields.push(choice_field("Cue color", chosen, colors));
            form.fields.push(choice_field(
                "Quick label",
                "",
                options(&[
                    "Keep name",
                    "Intro",
                    "Build",
                    "Drop",
                    "Break",
                    "Vocal",
                    "Outro",
                ]),
            ));
            form.fields.push(choice_field(
                "Loop length preset",
                "",
                options(&["Use end time", "4", "8", "16", "32"]),
            ));
        }
        let mut form_actions = Vec::new();
        if same_track {
            form_actions.push("Use playhead");
        }
        if index.is_some() {
            form_actions.push("Delete marker");
        }
        form.actions = options(&form_actions);
        self.show_form(form);
        Ok(())
    }

    pub(super) fn spectrogram(&self, track: Value) {
        let Some(ui) = self.ui() else {
            return;
        };
        let generation = {
            let mut state = self.state().borrow_mut();
            state.spectrogram_gen = state.spectrogram_gen.wrapping_add(1);
            state.spectrogram_gen
        };
        let label = title(&track).to_owned();
        let id = string(&track, "id").to_owned();
        let spec = ui.global::<SpectrogramState>();
        spec.set_title(label.as_str().into());
        spec.set_specs("".into());
        spec.set_error("".into());
        spec.set_image(slint::Image::default());
        spec.set_loading(true);
        spec.set_open(true);
        let this = self.clone();
        let _ = self.assets().submit(
            move |backend| {
                let specs = backend
                    .run("trackAudioSpecs", json!({"id": id}))
                    .ok()
                    .map(|value| format_specs(&value))
                    .unwrap_or_default();
                let data = backend.run("generateSpectrogram", json!({"id": id}))?;
                Ok(json!({"data": data, "specs": specs}))
            },
            move |result| {
                if this.state().borrow().spectrogram_gen != generation {
                    return;
                }
                let Some(ui) = this.ui() else {
                    return;
                };
                let spec = ui.global::<SpectrogramState>();
                spec.set_loading(false);
                match result.and_then(|mut payload| {
                    let specs = payload["specs"].as_str().unwrap_or_default().to_owned();
                    let data = payload["data"].take();
                    render_spectrogram(data).map(|rendered| (rendered, specs))
                }) {
                    Ok((rendered, specs)) => {
                        spec.set_specs(specs.into());
                        spec.set_error("".into());
                        spec.set_image(rendered.image);
                        spec.set_duration(rendered.duration as f32);
                        spec.set_max_khz(rendered.max_khz as f32);
                        spec.set_freq_ticks(model(rendered.freq_ticks));
                        spec.set_time_ticks(model(
                            rendered.time_ticks.into_iter().map(Into::into).collect(),
                        ));
                    }
                    Err(error) => {
                        spec.set_error(format!("{error:#}").into());
                    }
                }
            },
        );
    }

    pub(super) fn save_marker(
        &self,
        form: &Form,
        track: &Value,
        grid: bool,
        index: Option<usize>,
        delete: bool,
    ) -> Result<()> {
        let field = if grid { "grid" } else { "cues" };
        let old = &track[field];
        let mut markers = array(old).to_vec();
        if delete {
            let index = index
                .filter(|&index| index < markers.len())
                .context("Marker no longer exists.")?;
            markers.remove(index);
        } else {
            let time = number(form.value(0), "position")?;
            ensure!(
                time >= 0.0
                    && track["duration"]
                        .as_f64()
                        .filter(|duration| *duration > 0.0)
                        .is_none_or(|duration| time <= duration),
                "Choose a position within the track."
            );
            let mut marker = index
                .and_then(|index| markers.get(index).cloned())
                .unwrap_or_else(|| json!({}));
            if !marker.is_object() {
                marker = json!({});
            }
            marker["time"] = json!(time);
            if grid {
                marker.as_object_mut().unwrap().remove("phaseSource");
                let bpm = metadata_change("bpm", form.value(1))?
                    .as_f64()
                    .context("Enter BPM for the grid marker.")?;
                marker["bpm"] = json!(bpm);
                if form.value(2).is_empty() {
                    marker.as_object_mut().unwrap().remove("beat");
                } else {
                    let beat: u32 = form
                        .value(2)
                        .parse()
                        .context("Enter a positive beat number.")?;
                    ensure!(beat > 0, "Enter a positive beat number.");
                    marker["beat"] = json!(beat);
                }
            } else {
                let name = if form.value(6) == "Keep name" {
                    form.value(1)
                } else {
                    form.value(6)
                };
                marker["name"] = json!(name);
                let preset = form.value(7).parse::<f64>().ok();
                marker["type"] = json!(if form.value(2) == "Loop" || preset.is_some() {
                    "loop"
                } else {
                    "cue"
                });
                if marker["type"] == "loop" {
                    let end = if let Some(beats) = preset {
                        let bpm = array(&track["grid"])
                            .iter()
                            .filter_map(|marker| {
                                Some((marker["time"].as_f64()?, marker["bpm"].as_f64()?))
                            })
                            .filter(|(at, bpm)| *at <= time && *bpm > 0.0)
                            .max_by(|a, b| a.0.total_cmp(&b.0))
                            .map(|(_, bpm)| bpm)
                            .or_else(|| track["bpm"].as_f64().filter(|bpm| *bpm > 0.0))
                            .context("Set the track BPM to use a loop length in beats.")?;
                        ((time + beats * 60.0 / bpm) * 1000.0).round() / 1000.0
                    } else {
                        number(form.value(3), "loop end")?
                    };
                    ensure!(
                        end > time
                            && track["duration"]
                                .as_f64()
                                .filter(|duration| *duration > 0.0)
                                .is_none_or(|duration| end <= duration),
                        "Loop end must be after its start and within the track."
                    );
                    marker["end"] = json!(end);
                } else {
                    marker.as_object_mut().unwrap().remove("end");
                }
                if form.value(5) == "Default" {
                    marker.as_object_mut().unwrap().remove("color");
                } else {
                    let color = CUE_COLORS
                        .iter()
                        .find(|(name, _)| *name == form.value(5))
                        .map_or(form.value(5), |(_, hex)| *hex);
                    marker["color"] = json!(color);
                }
                if form.value(4) == "Memory cue" {
                    marker.as_object_mut().unwrap().remove("slot");
                } else {
                    let slot: u8 = form
                        .value(4)
                        .parse()
                        .context("Use a hot cue slot from 1 to 8.")?;
                    ensure!((1..=8).contains(&slot), "Use a hot cue slot from 1 to 8.");
                    let target_slot = u64::from(slot - 1);
                    let previous_slot = index
                        .and_then(|i| markers.get(i))
                        .and_then(|item| item["slot"].as_u64());
                    // Swap or demote any existing cue occupying the chosen hot cue slot.
                    for (i, item) in markers.iter_mut().enumerate() {
                        if Some(i) != index && item["slot"].as_u64() == Some(target_slot) {
                            if let Some(prev) = previous_slot {
                                item["slot"] = json!(prev);
                            } else if let Some(obj) = item.as_object_mut() {
                                obj.remove("slot");
                            }
                        }
                    }
                    marker["slot"] = json!(target_slot);
                }
            }
            if let Some(index) = index.filter(|&index| index < markers.len()) {
                markers[index] = marker;
            } else {
                markers.push(marker);
            }
            markers.sort_by(|a, b| {
                a["time"]
                    .as_f64()
                    .partial_cmp(&b["time"].as_f64())
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        }
        if grid && let Some(marker) = markers.first_mut().and_then(Value::as_object_mut) {
            marker.insert("gridEdited".into(), json!(true));
        }
        self.change(
            "updateTrack",
            json!({"id":track["id"], "changes":{(field):markers},"expected":{(field):old}}),
            "Track markers saved",
        );
        Ok(())
    }
}

struct RenderedSpectrogram {
    image: slint::Image,
    duration: f64,
    max_khz: f64,
    freq_ticks: Vec<SpectrogramTick>,
    time_ticks: Vec<String>,
}

fn render_spectrogram(value: Value) -> Result<RenderedSpectrogram> {
    use base64::Engine;
    let columns = value["columns"].as_u64().unwrap_or(0) as usize;
    let bands = value["bands"].as_u64().unwrap_or(0) as usize;
    let levels = base64::engine::general_purpose::STANDARD.decode(string(&value, "levels"))?;
    ensure!(
        columns > 0 && bands > 0 && columns.checked_mul(bands) == Some(levels.len()),
        "The spectrogram data is incomplete."
    );
    let duration = value["duration"].as_f64().unwrap_or_default().max(0.001);
    let seconds_per_column = value["secondsPerColumn"].as_f64().unwrap_or(0.0);
    // Crop trailing padded FFT column to match actual audio duration (parity with legacy canvas drawImage).
    let visible_columns = if seconds_per_column > 0.0 {
        ((duration / seconds_per_column).ceil() as usize).clamp(1, columns)
    } else {
        columns
    };
    let stops: [[f32; 3]; 5] = [
        [9., 10., 21.],
        [42., 36., 106.],
        [137., 51., 120.],
        [228., 106., 68.],
        [255., 231., 148.],
    ];
    let mut image =
        slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new(visible_columns as u32, bands as u32);
    for (i, pixel) in image.make_mut_slice().iter_mut().enumerate() {
        let col = i % visible_columns;
        let band = bands - 1 - (i / visible_columns);
        let level = f32::from(levels[col * bands + band]) * 4.0 / 255.0;
        let from = (level.floor() as usize).min(3);
        let frac = level - from as f32;
        let channel = |c: usize| {
            (stops[from][c] + (stops[from + 1][c] - stops[from][c]) * frac)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        *pixel = slint::Rgb8Pixel {
            r: channel(0),
            g: channel(1),
            b: channel(2),
        };
    }
    let max_khz = value["sampleRate"].as_f64().unwrap_or(44100.0) / 2000.0;
    let step = if max_khz >= 30.0 {
        10.0
    } else if max_khz >= 15.0 {
        5.0
    } else if max_khz >= 6.0 {
        2.0
    } else {
        1.0
    };
    let mut freq_ticks = vec![SpectrogramTick {
        label: format!("{max_khz:.1} kHz").into(),
        fraction: 0.0,
    }];
    let mut khz = (max_khz / step).floor() * step;
    while khz > 0.0 {
        if (max_khz - khz) / max_khz > 0.07 {
            freq_ticks.push(SpectrogramTick {
                label: format!("{} kHz", khz as i32).into(),
                fraction: (1.0 - khz / max_khz) as f32,
            });
        }
        khz -= step;
    }
    freq_ticks.push(SpectrogramTick {
        label: "0 kHz".into(),
        fraction: 1.0,
    });
    let time_ticks = [0.0, 0.25, 0.5, 0.75, 1.0]
        .into_iter()
        .map(|frac| {
            let secs = (duration * frac).round() as u64;
            format!("{}:{:02}", secs / 60, secs % 60)
        })
        .collect();
    Ok(RenderedSpectrogram {
        image: slint::Image::from_rgb8(image),
        duration,
        max_khz,
        freq_ticks,
        time_ticks,
    })
}
