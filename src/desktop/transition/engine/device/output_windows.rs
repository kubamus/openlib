//! The sound output on Windows, which works like the deck's.

use std::sync::{Arc, mpsc::Sender};

use anyhow::Result;

pub(in super::super) use crate::desktop::playback::output::host_seconds;

use super::{Message, Stage};
use crate::desktop::playback::output;

pub(super) struct Output {
    pub(super) number: u64,
    output: output::Output,
}

impl Output {
    pub(super) fn open(number: u64, stage: Arc<Stage>, messages: Sender<Message>) -> Result<Self> {
        let output = output::Output::open(
            // The sides stay silent if somebody else has the mixer.
            move |left, right, host| {
                stage.with(|mixer| mixer.render(left, right, host));
            },
            move || {
                let _ = messages.send(Message::Changed(number));
            },
        )?;
        Ok(Self { number, output })
    }

    pub(super) fn running(&self) -> bool {
        self.output.running()
    }
}
