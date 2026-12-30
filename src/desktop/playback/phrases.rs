use super::*;
use crate::desktop::{DeckPhrase, DeckSection};
use slint::Color;

const CUT_WINDOW: f64 = 8.0;
const MIN_AUDITION: f64 = 0.08;

#[derive(Default)]
pub(super) struct PhraseRuntime {
    pub(super) countdown: Option<Countdown>,
    pub(super) preview: Option<Preview>,
}

pub(super) struct Countdown {
    pub(super) anchor: f64,
}

pub(super) struct Preview {
    end: f64,
    next: Option<Cut>,
    label: &'static str,
}

pub(super) struct Cut {
    track: String,
    enter: f64,
}

pub(super) enum PreviewEvent {
    Stop,
    Cut(Cut),
    DecodeFailure,
}

impl PhraseRuntime {
    /// Leaves out what lies past the end of the track, once that is known.
    #[cfg(windows)]
    pub(super) fn keep_within(&mut self, length: f64) {
        self.countdown.take_if(|countdown| countdown.anchor >= length);
        if let Some(preview) = &mut self.preview {
            preview.end = preview.end.min(length);
        }
    }

    pub(super) fn preview_event(
        &mut self,
        finished: Option<bool>,
        position: f64,
        active_loop: bool,
    ) -> Option<PreviewEvent> {
        let preview = self.preview.as_ref()?;
        if finished == Some(false) {
            self.preview.take();
            return Some(PreviewEvent::DecodeFailure);
        }
        let over = !active_loop && (position >= preview.end || finished == Some(true));
        if over {
            let next = self.preview.take()?.next;
            Some(next.map_or(PreviewEvent::Stop, PreviewEvent::Cut))
        } else {
            None
        }
    }

    pub(super) fn readout(
        &self,
        position: f64,
        playing: bool,
        active_loop: Option<(f64, f64)>,
    ) -> String {
        if let Some(preview) = &self.preview {
            return if preview.label == "Looping phrase" && active_loop.is_none() {
                "Auditioning phrase".into()
            } else {
                preview.label.into()
            };
        }
        let Some(countdown) = &self.countdown else {
            return String::new();
        };
        countdown_readout(countdown.anchor, position, playing, active_loop)
    }
}

fn countdown_readout(
    anchor: f64,
    position: f64,
    playing: bool,
    active_loop: Option<(f64, f64)>,
) -> String {
    if active_loop.is_some_and(|(start, end)| anchor < start || anchor >= end) {
        return "Mix anchor outside active loop".into();
    }
    let distance = anchor - position;
    if distance.abs() < 0.12 {
        "At mix anchor".into()
    } else if distance < 0.0 {
        format!("Mix anchor passed · {} ago", clock(distance.abs().floor()))
    } else {
        let suffix = if playing { "" } else { " · paused" };
        format!("Mix anchor in {}{suffix}", clock(distance.ceil()))
    }
}

fn bounded_segment(start: f64, end: f64, duration: f64) -> Option<(f64, f64)> {
    if !end.is_finite() || duration.is_nan() {
        return None;
    }
    let end = end.min(duration);
    (start.is_finite()
        && end.is_finite()
        && start >= 0.0
        && duration > 0.0
        && end - start >= MIN_AUDITION)
        .then_some((start, end))
}

/// The name and the colour of a section.
pub(super) fn section_look(section: &Value) -> (String, (u8, u8, u8)) {
    let label = section["label"].as_str().unwrap_or("unknown").trim();
    match label.to_ascii_lowercase().as_str() {
        "intro" => ("Intro".into(), (68, 109, 128)),
        "outro" => ("Outro".into(), (68, 109, 128)),
        "verse" => ("Verse".into(), (100, 82, 139)),
        "chorus" => ("Chorus".into(), (147, 91, 77)),
        "hook" => ("Hook".into(), (147, 91, 77)),
        "drop" => ("Drop".into(), (147, 91, 77)),
        "build" | "buildup" => ("Build".into(), (128, 99, 60)),
        "bridge" => ("Bridge".into(), (65, 110, 93)),
        "breakdown" => ("Breakdown".into(), (65, 110, 93)),
        "unknown" | "" => ("Unclassified".into(), (82, 88, 100)),
        _ => {
            // Imported and edited labels are written as they are, but begin like the others.
            let mut letters = label.chars();
            let first = letters.next().into_iter().flat_map(char::to_uppercase);
            (first.chain(letters).collect(), (92, 102, 120))
        }
    }
}

impl Playback {
    pub(super) fn reload_phrase_timeline(&self) {
        let Some(ui) = self.0.ui.upgrade() else {
            return;
        };
        let deck = ui.global::<Deck>();
        let (id, request) = {
            let state = self.0.state.borrow();
            if state.track_id().is_empty() || state.auditioning {
                return;
            }
            let request = self
                .0
                .phrase_request
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_add(1);
            (state.track_id().to_owned(), request)
        };
        deck.set_phrase_loading(self.send(Work::Phrases { id, request }));
    }

    pub(super) fn clear_phrase_timeline(&self) {
        self.0.phrase_request.fetch_add(1, Ordering::Relaxed);
        self.publish_phrase_timeline(None);
    }

    pub(super) fn publish_phrase_timeline(&self, result: Option<&Value>) {
        let Some(ui) = self.0.ui.upgrade() else {
            return;
        };
        let deck = ui.global::<Deck>();
        let duration = self.duration();
        let mut sections = Vec::new();
        let mut phrases = Vec::new();
        let mut cues = Vec::new();
        if let Some(result) = result {
            let map = &result["map"];
            for section in map["sections"].as_array().into_iter().flatten() {
                let Some(start) = section["start"]
                    .as_f64()
                    .filter(|t| (0.0..duration).contains(t))
                else {
                    continue;
                };
                let Some(end) = section["end"]
                    .as_f64()
                    .map(|t| t.min(duration))
                    .filter(|&t| t > start)
                else {
                    continue;
                };
                let (label, rgb) = section_look(section);
                sections.push(DeckSection {
                    start: start as f32,
                    end: end as f32,
                    label: label.into(),
                    tint: Color::from_rgb_u8(rgb.0, rgb.1, rgb.2),
                });
            }
            phrases.extend(
                map["phrases"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|item| {
                        let start = item["start"]
                            .as_f64()
                            .filter(|t| (0.0..duration).contains(t))?;
                        let end = item["end"].as_f64()?.min(duration);
                        (start < end).then_some(DeckPhrase {
                            start: start as f32,
                            end: end as f32,
                        })
                    }),
            );
            cues.extend(
                result["suggestions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|item| item["time"].as_f64())
                    .filter(|t| (0.0..duration).contains(t))
                    .map(|t| t as f32),
            );
        }
        deck.set_phrase_sections(ModelRc::new(VecModel::from(sections)));
        deck.set_phrases(ModelRc::new(VecModel::from(phrases)));
        deck.set_suggested_cues(ModelRc::new(VecModel::from(cues)));
        deck.set_phrase_ready(result.is_some_and(|result| result["map"].is_object()));
        deck.set_phrase_stale(result.is_some_and(|result| result["stale"] == true));
        deck.set_phrase_grid_mismatch(result.is_some_and(|result| result["gridMismatch"] == true));
        deck.set_phrase_loading(false);
    }

    pub(super) fn bind_phrases(&self, deck: &Deck<'_>) {
        let playback = self.downgrade();
        deck.on_reload_phrases(move || playback.with(Self::reload_phrase_timeline));
        let playback = self.downgrade();
        deck.on_phrase_audition(move |id, start, end, looping| {
            playback.with(|this| {
                this.begin_phrase_preview(
                    id.as_str(),
                    f64::from(start),
                    f64::from(end),
                    looping,
                    if looping {
                        "Looping phrase"
                    } else {
                        "Auditioning phrase"
                    },
                    None,
                );
            });
        });
        let playback = self.downgrade();
        deck.on_phrase_jump(move |id, start| {
            playback.with(|this| this.jump_to_phrase(id.as_str(), f64::from(start)));
        });
        let playback = self.downgrade();
        deck.on_phrase_countdown(move |id, anchor| {
            playback.with(|this| this.arm_phrase_countdown(id.as_str(), f64::from(anchor)));
        });
        let playback = self.downgrade();
        deck.on_phrase_pair_preview(move |from, out, to, enter| {
            playback.with(|this| {
                this.preview_hard_cut(from.as_str(), f64::from(out), to.as_str(), f64::from(enter));
            });
        });
        let playback = self.downgrade();
        deck.on_clear_phrase_prep(move || playback.with(Self::clear_phrase_prep));
    }

    fn jump_to_phrase(&self, track: &str, time: f64) {
        if !time.is_finite() || time < 0.0 {
            self.feedback("This phrase has no usable start time.", true);
            return;
        }
        if self.start_track(&json!({"id":track}), false, Source::Direct) {
            if time >= self.limit() {
                self.feedback("This phrase starts outside the playable audio.", true);
                return;
            }
            self.seek(time as f32);
        }
    }

    fn arm_phrase_countdown(&self, id: &str, anchor: f64) {
        let mut state = self.0.state.borrow_mut();
        let same_track = state.track_id() == id && !state.auditioning;
        let duration = state.limit();
        if !same_track {
            drop(state);
            self.feedback(
                "Load the outgoing track on the main deck before arming the countdown.",
                true,
            );
            return;
        }
        if !(0.0..duration).contains(&anchor) {
            drop(state);
            self.feedback("This mix anchor is outside the playable audio.", true);
            return;
        }
        state.phrase.countdown = Some(Countdown { anchor });
        drop(state);
        self.feedback("", false);
        self.publish_transport();
    }

    fn clear_phrase_prep(&self) {
        let is_preview = self.0.state.borrow().phrase.preview.is_some();
        if is_preview {
            self.stop_audition();
        } else {
            self.0.state.borrow_mut().phrase.countdown = None;
            self.publish_transport();
        }
    }

    fn begin_phrase_preview(
        &self,
        id: &str,
        requested_start: f64,
        requested_end: f64,
        looping: bool,
        label: &'static str,
        next: Option<Cut>,
    ) {
        if !requested_start.is_finite()
            || !requested_end.is_finite()
            || requested_start < 0.0
            || requested_end - requested_start < MIN_AUDITION
        {
            self.feedback("This section has no playable duration.", true);
            return;
        }
        if !self.start_track(&json!({"id":id}), false, Source::Audition) {
            // If the second part of a cut cannot be opened, leave no stale audition running.
            if label == "Hard cut · Incoming" {
                self.stop_audition();
                self.feedback(
                    "Could not open the incoming track for the cut preview.",
                    true,
                );
            }
            return;
        }
        let duration = self.limit();
        let Some((start, end)) = bounded_segment(requested_start, requested_end, duration) else {
            self.stop_audition();
            self.feedback("This section falls outside the playable audio.", true);
            return;
        };
        {
            let mut state = self.0.state.borrow_mut();
            if let Some(player) = &state.player {
                // Not playing yet, so this only sets the starting point.
                let _ = player.seek(start);
            }
            state.active_loop = looping.then_some((start, end));
            state.phrase_restore_playing = true;
            state.phrase.preview = Some(Preview { end, next, label });
        }
        self.resume();
        if !self.0.state.borrow().playing {
            self.stop_audition();
            self.feedback("Could not start the phrase preview.", true);
        }
    }

    fn preview_hard_cut(&self, from: &str, out: f64, to: &str, enter: f64) {
        if from == to || !out.is_finite() || out < MIN_AUDITION || !enter.is_finite() || enter < 0.0
        {
            self.feedback(
                "A hard-cut preview requires distinct tracks and audio before the outgoing anchor.",
                true,
            );
            return;
        }
        if let Err(error) = self.0.backend.track_path(to) {
            self.feedback(&error.to_string(), true);
            return;
        }
        self.begin_phrase_preview(
            from,
            (out - CUT_WINDOW).max(0.0),
            out,
            false,
            "Hard cut · Outgoing",
            Some(Cut {
                track: to.to_owned(),
                enter,
            }),
        );
    }

    pub(super) fn finish_phrase_preview(&self, event: PreviewEvent) {
        match event {
            PreviewEvent::Cut(Cut { track, enter }) => {
                self.begin_phrase_preview(
                    &track,
                    enter,
                    enter + CUT_WINDOW,
                    false,
                    "Hard cut · Incoming",
                    None,
                );
            }
            PreviewEvent::Stop => self.stop_audition(),
            PreviewEvent::DecodeFailure => {
                self.stop_audition();
                self.feedback(
                    "The audition stopped because the audio could not be decoded.",
                    true,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_section_has_a_proper_name_and_its_kind_a_colour() {
        let look = |label: &str| section_look(&json!({"label": label}));
        let other = look("something else");
        assert_eq!(other.0, "Something else");
        for label in ["intro", "verse", "chorus", "bridge", "outro", "drop", "build", "breakdown", "hook", "unknown"] {
            let (name, colour) = look(label);
            assert!(name.starts_with(char::is_uppercase), "{name}");
            assert_ne!(colour, other.1, "{name}");
        }
    }

    #[test]
    fn countdown_follows_playhead_pause_and_loop() {
        assert_eq!(
            countdown_readout(32.0, 29.7, true, None),
            "Mix anchor in 0:03"
        );
        assert_eq!(
            countdown_readout(32.0, 31.7, false, None),
            "Mix anchor in 0:01 · paused"
        );
        assert_eq!(countdown_readout(32.0, 32.03, true, None), "At mix anchor");
        assert!(countdown_readout(32.0, 35.1, true, None).contains("passed"));
        assert_eq!(
            countdown_readout(32.0, 29.0, true, Some((28.0, 31.0))),
            "Mix anchor outside active loop"
        );
    }

    #[test]
    fn bounded_windows_never_play_a_whole_track_by_accident() {
        assert_eq!(bounded_segment(8.0, 14.0, 12.0), Some((8.0, 12.0)));
        assert_eq!(bounded_segment(13.0, 14.0, 12.0), None);
        assert_eq!(bounded_segment(11.99, 14.0, 12.0), None);
        // While the length is not known.
        assert_eq!(bounded_segment(13.0, 14.0, f64::INFINITY), Some((13.0, 14.0)));
    }

    #[test]
    fn cut_is_emitted_once_and_decode_failure_does_not_advance() {
        let mut runtime = PhraseRuntime {
            countdown: None,
            preview: Some(Preview {
                end: 5.0,
                next: Some(Cut {
                    track: "b".into(),
                    enter: 1.0,
                }),
                label: "Preview",
            }),
        };
        assert!(runtime.preview_event(None, 4.99, false).is_none());
        assert!(matches!(
            runtime.preview_event(None, 5.0, false),
            Some(PreviewEvent::Cut(_))
        ));
        assert!(runtime.preview_event(None, 5.0, false).is_none());
        runtime.preview = Some(Preview {
            end: 5.0,
            next: None,
            label: "Preview",
        });
        assert!(matches!(
            runtime.preview_event(Some(false), 0.0, true),
            Some(PreviewEvent::DecodeFailure)
        ));
    }
}
