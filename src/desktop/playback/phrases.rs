use super::*;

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
    if !end.is_finite() || !duration.is_finite() {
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

impl Playback {
    pub(super) fn bind_phrases(&self, deck: &Deck<'_>) {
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
            let duration = self.duration();
            if time >= duration {
                self.feedback("This phrase starts outside the playable audio.", true);
                return;
            }
            self.seek(time as f32);
        }
    }

    fn arm_phrase_countdown(&self, id: &str, anchor: f64) {
        let mut state = self.0.state.borrow_mut();
        let same_track = state.track_id() == id && !state.auditioning;
        let duration = state.player.as_ref().map_or(0.0, |player| player.duration);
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
        let duration = self.duration();
        let Some((start, end)) = bounded_segment(requested_start, requested_end, duration) else {
            self.stop_audition();
            self.feedback("This section falls outside the playable audio.", true);
            return;
        };
        {
            let mut state = self.0.state.borrow_mut();
            if let Some(player) = &state.player {
                player.seek(start);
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
