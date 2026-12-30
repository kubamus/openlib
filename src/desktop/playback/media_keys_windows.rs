//! The media keys and the volume flyout of Windows, routed like the keys on macOS.

use std::cell::RefCell;

use slint::{ComponentHandle, Weak, winit_030::WinitWindowAccessor};
use windows::{
    Foundation::{TimeSpan, TypedEventHandler},
    Media::{
        MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
        SystemMediaTransportControlsButton as Button,
        SystemMediaTransportControlsButtonPressedEventArgs,
        SystemMediaTransportControlsTimelineProperties,
    },
    Win32::System::WinRT::ISystemMediaTransportControlsInterop,
    core::{HSTRING, Result, factory},
};

use crate::desktop::{Deck, MainWindow, Transition, system};

pub(super) struct MediaKeys {
    /// Nothing in a check, which must not answer the keys.
    ui: Option<Weak<MainWindow>>,
    /// Made with the first track that plays, because it needs the window.
    controls: RefCell<Option<SystemMediaTransportControls>>,
}

impl MediaKeys {
    pub(super) fn install(ui: &MainWindow, enabled: bool) -> Self {
        Self {
            ui: enabled.then(|| ui.as_weak()),
            controls: RefCell::default(),
        }
    }

    pub(super) fn update_now_playing(
        &self,
        title: &str,
        artist: &str,
        duration: f64,
        elapsed: f64,
        playing: bool,
    ) {
        let empty = title.is_empty() || duration <= 0.0;
        let mut controls = self.controls.borrow_mut();
        if controls.is_none() && !empty {
            *controls = self.ui.as_ref().and_then(connect);
        }
        let Some(controls) = &*controls else { return };
        // Without the flyout everything else still works.
        let _ = if empty {
            clear(controls)
        } else {
            show(controls, title, artist, duration, elapsed, playing)
        };
    }

    pub(super) fn clear_now_playing(&self) {
        self.update_now_playing("", "", 0.0, 0.0, false);
    }
}

impl Drop for MediaKeys {
    fn drop(&mut self) {
        if let Some(controls) = self.controls.get_mut().take() {
            let _ = clear(&controls);
            let _ = controls.SetIsEnabled(false);
        }
    }
}

fn connect(ui: &Weak<MainWindow>) -> Option<SystemMediaTransportControls> {
    let handle = ui
        .upgrade()?
        .window()
        .with_winit_window(|window| system::window_handle(window))
        .flatten()?;
    let ui = ui.clone();
    let connect = || -> Result<SystemMediaTransportControls> {
        let interop =
            factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?;
        // SAFETY: the handle is that of our own open window.
        let controls: SystemMediaTransportControls = unsafe { interop.GetForWindow(handle)? };
        controls.SetIsPlayEnabled(true)?;
        controls.SetIsPauseEnabled(true)?;
        controls.SetIsNextEnabled(true)?;
        controls.SetIsPreviousEnabled(true)?;
        controls.ButtonPressed(&TypedEventHandler::<
            SystemMediaTransportControls,
            SystemMediaTransportControlsButtonPressedEventArgs,
        >::new(move |_, pressed| {
            if let Some(pressed) = &*pressed {
                press(&ui, pressed.Button()?);
            }
            Ok(())
        }))?;
        controls.SetIsEnabled(true)?;
        Ok(controls)
    };
    connect().ok()
}

/// Called by Windows on a thread of its own. The keys belong to the transition preview while
/// it is open.
fn press(ui: &Weak<MainWindow>, button: Button) {
    let _ = ui.upgrade_in_event_loop(move |ui| {
        let (preview, deck) = (ui.global::<Transition>(), ui.global::<Deck>());
        let open = preview.get_open();
        let playing = if open { preview.get_playing() } else { deck.get_playing() };
        let toggle = || if open { preview.invoke_toggle() } else { deck.invoke_toggle() };
        let step = |by| if open { preview.invoke_step(by) } else { deck.invoke_step(by) };
        match button {
            Button::Play if !playing => toggle(),
            Button::Pause if playing => toggle(),
            Button::Next => step(1),
            Button::Previous => step(-1),
            _ => {}
        }
    });
}

fn show(
    controls: &SystemMediaTransportControls,
    title: &str,
    artist: &str,
    duration: f64,
    elapsed: f64,
    playing: bool,
) -> Result<()> {
    controls.SetIsEnabled(true)?;
    let display = controls.DisplayUpdater()?;
    display.SetType(MediaPlaybackType::Music)?;
    let music = display.MusicProperties()?;
    music.SetTitle(&HSTRING::from(title))?;
    music.SetArtist(&HSTRING::from(artist))?;
    display.Update()?;
    let time = |seconds: f64| TimeSpan { Duration: (seconds * 1e7) as i64 };
    let line = SystemMediaTransportControlsTimelineProperties::new()?;
    line.SetStartTime(time(0.0))?;
    line.SetEndTime(time(duration))?;
    line.SetPosition(time(elapsed.clamp(0.0, duration)))?;
    controls.UpdateTimelineProperties(&line)?;
    controls.SetPlaybackStatus(if playing {
        MediaPlaybackStatus::Playing
    } else {
        MediaPlaybackStatus::Paused
    })
}

fn clear(controls: &SystemMediaTransportControls) -> Result<()> {
    controls.SetPlaybackStatus(MediaPlaybackStatus::Closed)?;
    let display = controls.DisplayUpdater()?;
    display.ClearAll()?;
    display.Update()?;
    controls.SetIsEnabled(false)
}
