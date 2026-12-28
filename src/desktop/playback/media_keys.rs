use std::{
    ptr::null_mut,
    sync::Mutex,
};

use objc2::{
    AnyThread, DefinedClass, define_class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Bool},
    sel,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use slint::{ComponentHandle, Weak};

use crate::desktop::{Deck, MainWindow, Transition};

#[link(name = "MediaPlayer", kind = "framework")]
unsafe extern "C" {
    static MPMediaItemPropertyTitle: &'static NSString;
    static MPMediaItemPropertyArtist: &'static NSString;
    static MPMediaItemPropertyPlaybackDuration: &'static NSString;
    static MPNowPlayingInfoPropertyElapsedPlaybackTime: &'static NSString;
    static MPNowPlayingInfoPropertyPlaybackRate: &'static NSString;
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "OpenLibRemoteCommandTarget"]
    #[ivars = Mutex<Weak<MainWindow>>]
    struct RemoteCommandTarget;

    unsafe impl NSObjectProtocol for RemoteCommandTarget {}

    impl RemoteCommandTarget {
        #[unsafe(method(handlePlay:))]
        fn handle_play(&self, _event: *mut AnyObject) -> isize {
            self.dispatch(
                |preview| {
                    if !preview.get_playing() {
                        preview.invoke_toggle();
                    }
                },
                |deck| {
                    if !deck.get_playing() {
                        deck.invoke_toggle();
                    }
                },
            );
            0
        }

        #[unsafe(method(handlePause:))]
        fn handle_pause(&self, _event: *mut AnyObject) -> isize {
            self.dispatch(
                |preview| {
                    if preview.get_playing() {
                        preview.invoke_toggle();
                    }
                },
                |deck| {
                    if deck.get_playing() {
                        deck.invoke_toggle();
                    }
                },
            );
            0
        }

        #[unsafe(method(handleToggle:))]
        fn handle_toggle(&self, _event: *mut AnyObject) -> isize {
            self.dispatch(|preview| preview.invoke_toggle(), |deck| deck.invoke_toggle());
            0
        }

        #[unsafe(method(handleNext:))]
        fn handle_next(&self, _event: *mut AnyObject) -> isize {
            self.dispatch(|preview| preview.invoke_step(1), |deck| deck.invoke_step(1));
            0
        }

        #[unsafe(method(handlePrevious:))]
        fn handle_previous(&self, _event: *mut AnyObject) -> isize {
            self.dispatch(|preview| preview.invoke_step(-1), |deck| deck.invoke_step(-1));
            0
        }
    }
);

impl RemoteCommandTarget {
    /// The keys belong to the transition preview while it is open.
    fn dispatch(
        &self,
        preview: impl FnOnce(Transition<'_>) + Send + 'static,
        action: impl FnOnce(Deck<'_>) + Send + 'static,
    ) {
        let Ok(guard) = self.ivars().lock() else {
            return;
        };
        let weak = guard.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                if ui.global::<Transition>().get_open() {
                    preview(ui.global::<Transition>());
                } else {
                    action(ui.global::<Deck>());
                }
            }
        });
    }
}

pub(super) struct MediaKeys {
    target: Option<Retained<RemoteCommandTarget>>,
}

impl MediaKeys {
    pub(super) fn install(ui: &MainWindow, enabled: bool) -> Self {
        if !enabled {
            return Self { target: None };
        }
        let Some(center_cls) = AnyClass::get(c"MPRemoteCommandCenter") else {
            return Self { target: None };
        };
        let target: Retained<RemoteCommandTarget> = unsafe {
            msg_send![
                super(RemoteCommandTarget::alloc().set_ivars(Mutex::new(ui.as_weak()))),
                init
            ]
        };
        unsafe {
            let center: *mut AnyObject = msg_send![center_cls, sharedCommandCenter];
            if !center.is_null() {
                let commands: [(*mut AnyObject, objc2::runtime::Sel); 5] = [
                    (msg_send![center, playCommand], sel!(handlePlay:)),
                    (msg_send![center, pauseCommand], sel!(handlePause:)),
                    (
                        msg_send![center, togglePlayPauseCommand],
                        sel!(handleToggle:),
                    ),
                    (msg_send![center, nextTrackCommand], sel!(handleNext:)),
                    (
                        msg_send![center, previousTrackCommand],
                        sel!(handlePrevious:),
                    ),
                ];
                for (cmd, selector) in commands {
                    if !cmd.is_null() {
                        let _: () = msg_send![cmd, setEnabled: Bool::YES];
                        let _: () = msg_send![cmd, addTarget: &*target, action: selector];
                    }
                }
            }
        }
        Self {
            target: Some(target),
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
        if self.target.is_none() {
            return;
        }
        let Some(info_center_cls) = AnyClass::get(c"MPNowPlayingInfoCenter") else {
            return;
        };
        unsafe {
            let center: *mut AnyObject = msg_send![info_center_cls, defaultCenter];
            if center.is_null() {
                return;
            }
            if title.is_empty() || duration <= 0.0 {
                let _: () = msg_send![center, setNowPlayingInfo: null_mut::<AnyObject>()];
                return;
            }
            let Some(dict_cls) = AnyClass::get(c"NSMutableDictionary") else {
                return;
            };
            let Some(num_cls) = AnyClass::get(c"NSNumber") else {
                return;
            };
            let dict: *mut AnyObject = msg_send![dict_cls, dictionary];
            if dict.is_null() {
                return;
            }
            let ns_title = NSString::from_str(title);
            let ns_artist = NSString::from_str(artist);
            let ns_duration: *mut AnyObject = msg_send![num_cls, numberWithDouble: duration];
            let ns_elapsed: *mut AnyObject = msg_send![num_cls, numberWithDouble: elapsed];
            let ns_rate: *mut AnyObject =
                msg_send![num_cls, numberWithDouble: if playing { 1.0_f64 } else { 0.0_f64 }];

            let _: () = msg_send![dict, setObject: &*ns_title, forKey: MPMediaItemPropertyTitle];
            if !artist.is_empty() {
                let _: () =
                    msg_send![dict, setObject: &*ns_artist, forKey: MPMediaItemPropertyArtist];
            }
            let _: () = msg_send![
                dict,
                setObject: ns_duration,
                forKey: MPMediaItemPropertyPlaybackDuration
            ];
            let _: () = msg_send![
                dict,
                setObject: ns_elapsed,
                forKey: MPNowPlayingInfoPropertyElapsedPlaybackTime
            ];
            let _: () = msg_send![
                dict,
                setObject: ns_rate,
                forKey: MPNowPlayingInfoPropertyPlaybackRate
            ];
            let _: () = msg_send![center, setNowPlayingInfo: dict];
        }
    }

    pub(super) fn clear_now_playing(&self) {
        self.update_now_playing("", "", 0.0, 0.0, false);
    }
}

impl Drop for MediaKeys {
    fn drop(&mut self) {
        let Some(target) = self.target.take() else {
            return;
        };
        unsafe {
            if let Some(center_cls) = AnyClass::get(c"MPRemoteCommandCenter") {
                let center: *mut AnyObject = msg_send![center_cls, sharedCommandCenter];
                if !center.is_null() {
                    let commands: [*mut AnyObject; 5] = [
                        msg_send![center, playCommand],
                        msg_send![center, pauseCommand],
                        msg_send![center, togglePlayPauseCommand],
                        msg_send![center, nextTrackCommand],
                        msg_send![center, previousTrackCommand],
                    ];
                    for cmd in commands {
                        if !cmd.is_null() {
                            let _: () = msg_send![cmd, removeTarget: &*target];
                        }
                    }
                }
            }
            if let Some(info_center_cls) = AnyClass::get(c"MPNowPlayingInfoCenter") {
                let center: *mut AnyObject = msg_send![info_center_cls, defaultCenter];
                if !center.is_null() {
                    let _: () = msg_send![center, setNowPlayingInfo: null_mut::<AnyObject>()];
                }
            }
        }
    }
}
