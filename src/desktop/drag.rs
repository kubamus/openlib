use std::{collections::HashSet, rc::Rc};

use serde_json::{Value, json};
use slint::{ComponentHandle, DataTransfer};

use super::{
    Deck, Focus, MainWindow, Workspace,
    workspace::{Controller, array, manual, string},
};

/// A track, which brings the rest of the selection along when it is part of it. A track from
/// outside the table goes alone.
struct TrackDrag {
    id: String,
    alone: bool,
}

fn resolved_ids(controller: &Controller, drag: &TrackDrag) -> Vec<String> {
    let state = controller.state().borrow();
    if !drag.alone && state.selected.contains(&drag.id) {
        state
            .visible
            .iter()
            .filter(|id| state.selected.contains(*id))
            .cloned()
            .collect()
    } else {
        vec![drag.id.clone()]
    }
}

pub(super) fn is_track_drag(data: &DataTransfer) -> bool {
    track_drag(data).is_some()
}

/// The tracks being dragged, in the order of the table.
pub(super) fn dragged_ids(controller: &Controller, data: &DataTransfer) -> Option<Vec<String>> {
    Some(resolved_ids(controller, &*track_drag(data)?))
}

pub(super) fn bind(ui: &MainWindow, controller: &Controller) {
    let workspace = ui.global::<Workspace>();
    // Store only the dragged track ID so selection toggles never trigger O(visible * selected) cloning.
    workspace.on_transfer_for_track(move |id, revision| {
        let mut data = DataTransfer::default();
        data.set_user_data(Rc::new(TrackDrag { id: id.to_string(), alone: revision < 0 }));
        data
    });
    workspace.on_can_drop_on_playlist(|data| track_drag(&data).is_some() || data.has_file_paths());
    let this = controller.clone();
    workspace.on_can_reorder_track(move |target, data| {
        track_drag(&data).is_some_and(|drag| {
            let ids = resolved_ids(&this, &drag);
            !ids.iter().any(|id| id == target.as_str())
        })
    });
    let this = controller.clone();
    workspace.on_drop_on_playlist(move |target, data| {
        let Some(id) = target.strip_prefix("playlist:") else {
            return;
        };
        if let Some(drag) = track_drag(&data) {
            let ids = resolved_ids(&this, &drag);
            this.change(
                "updateRegularPlaylist",
                json!({"id": id, "addTrackIds": ids}),
                "Tracks added to playlist",
            );
        } else if let Ok(paths) = data.file_paths() {
            this.import_into(
                paths.map(std::path::Path::to_path_buf).collect(),
                Some(id.to_owned()),
            );
        }
    });
    let this = controller.clone();
    workspace.on_can_drop_on_deck(move |data, _queue| {
        let Some(drag) = track_drag(&data) else {
            return false;
        };
        let ids = resolved_ids(&this, &drag);
        let state = this.state().borrow();
        ids.iter().any(|id| {
            state
                .catalog
                .track(id)
                .is_some_and(|track| track["missing"] != true)
        })
    });
    let this = controller.clone();
    workspace.on_drop_on_deck(move |data, queue| {
        let Some(drag) = track_drag(&data) else {
            return;
        };
        let Some(playback) = this.playback() else {
            return;
        };
        let ids = resolved_ids(&this, &drag);
        let state = this.state().borrow();
        if queue || ids.len() > 1 {
            playback.enqueue(
                ids.iter().filter_map(|id| state.catalog.track(id)),
                false,
            );
        } else if let Some(track) = ids
            .first()
            .and_then(|id| state.catalog.track(id))
            .cloned()
        {
            drop(state);
            playback.load(&track);
        }
    });
    let this = controller.clone();
    workspace.on_drop_on_track(move |target, after, data| {
        let Some(drag) = track_drag(&data) else {
            return;
        };
        let ids = resolved_ids(&this, &drag);
        let state = this.state().borrow();
        let Some(playlist) = state.current_playlist().filter(|playlist| manual(playlist)) else {
            return;
        };
        let wanted = ids.iter().map(String::as_str).collect::<HashSet<_>>();
        let current = array(&playlist["trackIds"]);
        let (moved, mut remaining): (Vec<Value>, Vec<Value>) = current
            .iter()
            .cloned()
            .partition(|id| id.as_str().is_some_and(|id| wanted.contains(id)));
        let Some(target_index) = remaining.iter().position(|id| id == target.as_str()) else {
            return;
        };
        let insert_at = target_index + usize::from(after);
        remaining.splice(insert_at..insert_at, moved);
        if remaining == current {
            return;
        }
        let payload =
            json!({"id": playlist["id"], "expectedOrder": current, "trackIds": remaining});
        drop(state);
        this.change("updateRegularPlaylist", payload, "Playlist order saved");
    });
}

fn update_drop_destination(ui: &MainWindow, controller: &Controller) {
    let target = file_destination(ui);
    let label = target
        .strip_prefix("playlist:")
        .and_then(|pid| {
            controller
                .state()
                .borrow()
                .catalog
                .playlist(pid)
                .map(|p| format!("Drop audio files into {}", string(p, "name")))
        })
        .unwrap_or_else(|| "Drop to import music".into());
    let workspace = ui.global::<Workspace>();
    workspace.set_file_drop_target(target.into());
    workspace.set_drop_target_label(label.into());
}

pub(super) fn install_file_drop(ui: &MainWindow, controller: &Controller) -> Rc<slint::Timer> {
    use std::cell::Cell;

    use slint::winit_030::{
        EventResult, WinitWindowAccessor,
        winit::event::{TouchPhase, WindowEvent},
    };

    let chrome_installed = Rc::new(Cell::new(install_macos_chrome(ui)));
    let chrome_ref = Rc::clone(&chrome_installed);

    let weak_drag = ui.as_weak();
    ui.global::<Workspace>().on_drag_window(move || {
        if let Some(ui) = weak_drag.upgrade() {
            let _ = ui.window().with_winit_window(|native| {
                let _ = native.drag_window();
            });
        }
    });
    let weak_max = ui.as_weak();
    ui.global::<Workspace>().on_toggle_maximize(move || {
        if let Some(ui) = weak_max.upgrade() {
            let _ = ui.window().with_winit_window(|native| {
                native.set_maximized(!native.is_maximized());
            });
        }
    });

    let weak_buttons = ui.as_weak();
    ui.global::<Workspace>().on_align_window_buttons(move || {
        if let Some(ui) = weak_buttons.upgrade() {
            align_window_buttons(&ui);
        }
    });

    let timer = Rc::new(slint::Timer::default());
    let timer_ref = Rc::clone(&timer);
    let weak = ui.as_weak();
    let controller = controller.clone();
    let pinch_accum = Rc::new(Cell::new(0.0_f64));
    let pinch_accum_ref = Rc::clone(&pinch_accum);
    // Windows tells a window about a pointer that only rests over it, and gives the keyboard to
    // each window that opens. In a check that would end the drags of the script and take its
    // keyboard away. It has a pointer and keys of its own.
    let scripted = cfg!(windows) && super::isolated_run();
    #[cfg(windows)]
    let opened = Cell::new(Opened::default());
    ui.window().on_winit_window_event(move |_window, event| {
        #[cfg(windows)]
        if let WindowEvent::Resized(size) = event
            && outdated_size(_window, *size, &opened)
        {
            return EventResult::PreventDefault;
        }
        if scripted
            && matches!(
                event,
                WindowEvent::CursorEntered { .. }
                    | WindowEvent::CursorMoved { .. }
                    | WindowEvent::CursorLeft { .. }
                    | WindowEvent::MouseInput { .. }
                    | WindowEvent::MouseWheel { .. }
                    | WindowEvent::KeyboardInput { .. }
                    | WindowEvent::ModifiersChanged(_)
                    | WindowEvent::Focused(false)
            )
        {
            return EventResult::PreventDefault;
        }
        if !chrome_ref.get()
            && let Some(ui) = weak.upgrade()
            && install_macos_chrome(&ui)
        {
            chrome_ref.set(true);
        }
        // `Destroyed` arrives while AppKit is taking the title bar apart. Leave its views alone.
        if !matches!(event, WindowEvent::CursorMoved { .. } | WindowEvent::Destroyed)
            && let Some(ui) = weak.upgrade()
        {
            align_window_buttons(&ui);
        }
        if let Some(ui) = weak.upgrade() {
            match event {
                // Before the key, so that it reaches something.
                WindowEvent::KeyboardInput { event, .. } if event.state.is_pressed() => {
                    super::focus::rescue(&ui);
                }
                WindowEvent::MouseInput { state, .. } if state.is_pressed() => {
                    ui.global::<Focus>().set_by_keys(false);
                }
                WindowEvent::KeyboardInput { .. } | WindowEvent::MouseInput { .. } => {
                    ui.global::<Focus>().invoke_settle();
                }
                _ => {}
            }
        }
        match event {
            WindowEvent::PinchGesture { delta, phase, .. } => {
                if matches!(phase, TouchPhase::Started | TouchPhase::Ended | TouchPhase::Cancelled) {
                    pinch_accum_ref.set(0.0);
                }
                if let Some(ui) = weak.upgrade() {
                    let deck = ui.global::<Deck>();
                    if deck.get_preparation_open() && !deck.get_track_id().is_empty() {
                        let next = pinch_accum_ref.get() + *delta;
                        if next.abs() >= 0.08 {
                            let direction = if next > 0.0 { 1 } else { -1 };
                            pinch_accum_ref.set(0.0);
                            deck.set_pinch_x(pointer_x(&ui).unwrap_or(-1.0));
                            deck.set_pinch_direction(direction);
                            deck.set_pinch_nonce(deck.get_pinch_nonce().wrapping_add(1));
                        } else {
                            pinch_accum_ref.set(next);
                        }
                        return EventResult::PreventDefault;
                    }
                }
                return EventResult::Propagate;
            }
            WindowEvent::HoveredFile(_) => {
                controller.drag_state(true);
                if let Some(ui) = weak.upgrade() {
                    update_drop_destination(&ui, &controller);
                }
                if !timer_ref.running() {
                    let poll_ui = weak.clone();
                    let poll_controller = controller.clone();
                    timer_ref.start(
                        slint::TimerMode::Repeated,
                        std::time::Duration::from_millis(80),
                        move || {
                            if let Some(ui) = poll_ui.upgrade()
                                && ui.global::<Workspace>().get_dragging()
                            {
                                update_drop_destination(&ui, &poll_controller);
                            }
                        },
                    );
                }
            }
            WindowEvent::HoveredFileCancelled => {
                timer_ref.stop();
                controller.drag_state(false);
            }
            WindowEvent::DroppedFile(path) => {
                timer_ref.stop();
                if let Some(ui) = weak.upgrade()
                    && ui.invoke_file_drop_enabled()
                {
                    let target = file_destination(&ui);
                    controller.dropped_file(
                        path.clone(),
                        target.strip_prefix("playlist:").map(str::to_owned),
                    );
                }
                controller.drag_state(false);
            }
            _ => return EventResult::Propagate,
        }
        EventResult::PreventDefault
    });
    timer
}

#[cfg(target_os = "macos")]
fn install_macos_chrome(ui: &MainWindow) -> bool {
    use objc2_app_kit::{NSView, NSWindowStyleMask, NSWindowTitleVisibility};
    use slint::winit_030::{
        WinitWindowAccessor,
        winit::raw_window_handle::{HasWindowHandle, RawWindowHandle},
    };

    let applied = ui
        .window()
        .with_winit_window(|native| {
            let handle = native.window_handle().ok()?;
            let RawWindowHandle::AppKit(raw) = handle.as_raw() else {
                return None;
            };
            let view = unsafe { &*raw.ns_view.as_ptr().cast::<NSView>() };
            let window = view.window()?;
            let mask = window.styleMask();
            window.setStyleMask(mask | NSWindowStyleMask::FullSizeContentView);
            window.setTitlebarAppearsTransparent(true);
            window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
            Some(true)
        })
        .flatten()
        .unwrap_or(false);
    if applied {
        ui.global::<Workspace>().set_unified_titlebar(true);
    }
    applied
}

/// Centres the close, minimise and zoom buttons on the row of controls beside them.
/// AppKit puts them back whenever it lays out the title bar, so this runs again on redraw.
#[cfg(target_os = "macos")]
fn align_window_buttons(ui: &MainWindow) {
    use objc2::{msg_send, rc::Retained};
    use objc2_app_kit::{NSView, NSWindow, NSWindowStyleMask};
    use objc2_foundation::NSPoint;
    use slint::winit_030::{
        WinitWindowAccessor,
        winit::raw_window_handle::{HasWindowHandle, RawWindowHandle},
    };

    const LEFT: f64 = 20.0;
    const PITCH: f64 = 20.0;
    // The sidebar header is 52 px tall, the strip that replaces it 36 px.
    let height = if ui.global::<Workspace>().get_sidebar_hidden() { 36.0 } else { 52.0 };

    let _ = ui.window().with_winit_window(|native| {
        let handle = native.window_handle().ok()?;
        let RawWindowHandle::AppKit(raw) = handle.as_raw() else {
            return None;
        };
        let view = unsafe { &*raw.ns_view.as_ptr().cast::<NSView>() };
        let window: Retained<NSWindow> = view.window()?;
        if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
            return None;
        }
        for index in 0..3_usize {
            // NSWindowButton: close 0, miniaturize 1, zoom 2.
            let button: Option<Retained<NSView>> =
                unsafe { msg_send![&*window, standardWindowButton: index] };
            let button = button?;
            let titlebar = unsafe { button.superview() }?;
            let container = unsafe { titlebar.superview() }?;
            let mut frame = container.frame();
            if frame.size.height != height {
                frame.origin.y += frame.size.height - height;
                frame.size.height = height;
                container.setFrame(frame);
            }
            let size = button.frame().size;
            let origin = NSPoint::new(
                LEFT + PITCH * index as f64,
                ((titlebar.frame().size.height - size.height) / 2.0).round(),
            );
            if button.frame().origin != origin {
                button.setFrameOrigin(origin);
            }
        }
        Some(())
    });
}

/// The pointer in window pixels. The waveform turns it into a place of its own.
#[cfg(target_os = "macos")]
fn pointer_x(ui: &MainWindow) -> Option<f32> {
    use objc2_app_kit::NSView;
    use slint::winit_030::{
        WinitWindowAccessor,
        winit::raw_window_handle::{HasWindowHandle, RawWindowHandle},
    };

    ui.window()
        .with_winit_window(|native| {
            let handle = native.window_handle().ok()?;
            let RawWindowHandle::AppKit(raw) = handle.as_raw() else {
                return None;
            };
            let view = unsafe { &*raw.ns_view.as_ptr().cast::<NSView>() };
            let window = view.window()?;
            let position =
                view.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
            let bounds = view.bounds();
            Some((position.x - bounds.origin.x).max(0.0) as f32)
        })
        .flatten()
}

#[cfg(target_os = "macos")]
fn file_destination(ui: &MainWindow) -> String {
    use objc2_app_kit::NSView;
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use slint::winit_030::WinitWindowAccessor;

    ui.window()
        .with_winit_window(|native| {
            let handle = native.window_handle().ok()?;
            let RawWindowHandle::AppKit(raw) = handle.as_raw() else {
                return None;
            };
            // AppKit provides an NSView for the lifetime of the borrowed Winit handle.
            // This call is confined to the Slint main thread.
            let view = unsafe { &*raw.ns_view.as_ptr().cast::<NSView>() };
            let window = view.window()?;
            let position =
                view.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
            let bounds = view.bounds();
            let y = if view.isFlipped() {
                position.y - bounds.origin.y
            } else {
                bounds.origin.y + bounds.size.height - position.y
            };
            Some(
                ui.invoke_file_drop_destination((position.x - bounds.origin.x) as f32, y as f32)
                    .to_string(),
            )
        })
        .flatten()
        .unwrap_or_default()
}

/// Windows draws the title bar itself, with its own buttons. It only needs the icon.
#[cfg(windows)]
fn install_macos_chrome(ui: &MainWindow) -> bool {
    use slint::winit_030::{
        WinitWindowAccessor,
        winit::{
            platform::windows::{IconExtWindows, WindowExtWindows},
            window::Icon,
        },
    };

    // The first icon of the program, see `build.rs`.
    ui.window()
        .with_winit_window(|native| {
            native.set_window_icon(Icon::from_resource(1, None).ok());
            native.set_taskbar_icon(Icon::from_resource(1, Some((256, 256).into())).ok());
        })
        .is_some()
}

#[cfg(windows)]
fn align_window_buttons(_: &MainWindow) {}

/// The window opens in the size asked for, and then the menu bar takes its row from that.
#[cfg(windows)]
#[derive(Clone, Copy, Default)]
enum Opened {
    #[default]
    Not,
    As(slint::winit_030::winit::dpi::PhysicalSize<u32>, std::time::Instant),
    WithMenu,
}

/// Slint takes the menu bar away and puts it back whenever a word in it changes. The window then
/// tells of a size it no longer has, and laying it out for that would make everything jump.
#[cfg(windows)]
fn outdated_size(
    window: &slint::Window,
    told: slint::winit_030::winit::dpi::PhysicalSize<u32>,
    opened: &std::cell::Cell<Opened>,
) -> bool {
    use std::time::{Duration, Instant};

    use slint::winit_030::WinitWindowAccessor;

    window
        .with_winit_window(|native| {
            let outdated = native.inner_size() != told;
            match opened.get() {
                Opened::Not => opened.set(Opened::As(told, Instant::now())),
                Opened::As(asked, since) if !outdated && told != asked => {
                    opened.set(Opened::WithMenu);
                    // Later than this it is the person who makes the window smaller.
                    if told.width == asked.width && since.elapsed() < Duration::from_secs(1) {
                        let _ = native.request_inner_size(asked);
                    }
                }
                _ => {}
            }
            outdated
        })
        .unwrap_or(false)
}

#[cfg(windows)]
fn pointer(ui: &MainWindow) -> Option<(f32, f32)> {
    use slint::winit_030::WinitWindowAccessor;

    ui.window().with_winit_window(|native| super::system::pointer(native)).flatten()
}

#[cfg(windows)]
fn pointer_x(ui: &MainWindow) -> Option<f32> {
    pointer(ui).map(|(x, _)| x.max(0.0))
}

#[cfg(windows)]
fn file_destination(ui: &MainWindow) -> String {
    pointer(ui).map_or_else(String::new, |(x, y)| ui.invoke_file_drop_destination(x, y).into())
}

fn track_drag(data: &DataTransfer) -> Option<Rc<TrackDrag>> {
    data.user_data()?.downcast().ok()
}
