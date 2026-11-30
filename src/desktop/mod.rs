mod media;
mod menu;
mod picker;
mod resources;

use std::{
    cell::{Cell, RefCell},
    env,
    fs::{self, File, OpenOptions, TryLockError},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::ExitCode,
    rc::Rc,
    sync::mpsc::{self, SyncSender, TrySendError},
    thread::{self, JoinHandle},
};

use anyhow::{Context, Result, ensure};
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString, NSWorkspace};
use objc2_foundation::{NSArray, NSString, NSURL};
use openlib::Backend;
use rfd::{MessageDialog, MessageLevel};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    platform::macos::WindowExtMacOS,
    window::WindowBuilder,
};
use wry::{DragDropEvent, NewWindowResponse, WebViewBuilder};

const WORKSPACE_URL: &str = "openlib://app/index.html";
const REQUEST_LIMIT: usize = 128;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Request {
    CloseReady {
        saved: bool,
    },
    #[cfg(debug_assertions)]
    SmokeReport {
        error: Option<String>,
    },
    Run {
        id: u64,
        action: String,
        payload: Value,
    },
    Pick {
        id: u64,
        options: PickOptions,
    },
    CopyText {
        id: u64,
        text: String,
    },
    RevealFile {
        id: u64,
        path: String,
    },
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct PickOptions {
    mode: String,
    title: String,
    extensions: Vec<String>,
    default_path: String,
}

enum DesktopEvent {
    CloseReady(bool),
    LibraryDrained,
    SelectAll,
    MenuAction(String),
    #[cfg(debug_assertions)]
    SmokeFinished(Option<String>),
    Response(String),
    Pick {
        id: u64,
        options: PickOptions,
    },
    CopyText {
        id: u64,
        text: String,
    },
    RevealFile {
        id: u64,
        path: String,
    },
    DragState(bool),
    DragPosition((i32, i32)),
    Import(Vec<PathBuf>, (i32, i32)),
}

struct Job {
    id: u64,
    action: String,
    payload: Value,
}

pub fn launch() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let details = format!("{error:#}");
            eprintln!("OpenLib could not start. {details}");
            MessageDialog::new()
                .set_level(MessageLevel::Error)
                .set_title("OpenLib could not start")
                .set_description(details)
                .show();
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    #[cfg(debug_assertions)]
    let mut smoke_directory = env::args_os()
        .any(|arg| arg == "--smoke-test")
        .then(|| {
            tempfile::Builder::new()
                .prefix("openlib-desktop-smoke-")
                .tempdir()
        })
        .transpose()?;
    #[cfg(debug_assertions)]
    let smoke = smoke_directory.is_some();

    #[cfg(debug_assertions)]
    let directory = smoke_directory
        .as_ref()
        .map_or_else(data_directory, |directory| {
            Ok(directory.path().to_path_buf())
        })?;
    #[cfg(not(debug_assertions))]
    let directory = data_directory()?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)
        .with_context(|| format!("Could not create {}", directory.display()))?;
    let directory = directory.canonicalize()?;
    let instance_lock = lock_catalog(&directory)?;
    let draft_scope = format!(
        "{:x}",
        Sha256::digest(directory.as_os_str().as_encoded_bytes())
    );
    let backend = Backend::open(&directory.join("library.sqlite"))?;
    let media = media::Server::start(backend.clone())?;
    let event_loop = EventLoopBuilder::<DesktopEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let (actions, regular_worker) = start_worker(
        "openlib-library",
        backend.clone(),
        proxy.clone(),
        REQUEST_LIMIT,
    )?;
    let (analysis, _) = start_worker("openlib-analysis", backend.clone(), proxy.clone(), 8)?;
    let (scans, _) = start_worker("openlib-scans", backend, proxy.clone(), 4)?;
    let actions = Rc::new(RefCell::new(Some(actions)));
    let requests = Rc::clone(&actions);
    let mut regular_worker = Some(regular_worker);
    let mut draining_worker = None;
    let mut close_pending = false;
    let quit = proxy.clone();

    let window = WindowBuilder::new()
        .with_title("OpenLib")
        .with_inner_size(LogicalSize::new(1370, 900))
        .with_min_inner_size(LogicalSize::new(760, 600))
        .build(&event_loop)?;
    let select_all_proxy = proxy.clone();
    let menu_proxy = proxy.clone();
    let picker_proxy = proxy.clone();
    let menu_actions = menu::install(
        window.ns_window(),
        move || {
            let _ = select_all_proxy.send_event(DesktopEvent::SelectAll);
        },
        move |action| {
            let _ = menu_proxy.send_event(DesktopEvent::MenuAction(action));
        },
    )?;
    let messages = proxy.clone();
    let external_drag = Cell::new(false);
    let drag_position = Cell::new(None);
    let origin = media.origin();
    let initialization = format!(
        "(() => {{ const media = {}; const draftScope = {}; {} }})();",
        json!(media.base_url()),
        json!(draft_scope),
        include_str!("preload.js")
    );

    #[cfg(debug_assertions)]
    let initialization = if smoke {
        // Keep the test path outside normal startup and ensure failures also exit on timeout.
        let completion = proxy.clone();
        thread::Builder::new()
            .name("openlib-smoke-timeout".into())
            .spawn(move || {
                thread::sleep(std::time::Duration::from_secs(45));
                let _ =
                    completion.send_event(DesktopEvent::SmokeFinished(Some("Timed out".into())));
            })?;
        format!(
            "{initialization}\n{}",
            include_str!("../../tests/native-desktop-smoke.js")
        )
    } else {
        initialization
    };

    let webview = WebViewBuilder::new();
    #[cfg(debug_assertions)]
    let webview = webview.with_incognito(smoke);

    let webview = webview
        .with_background_color((27, 28, 30, 255))
        .with_autoplay(true)
        .with_url(WORKSPACE_URL)
        .with_custom_protocol("openlib".into(), move |_, request| {
            resources::serve(request, &origin)
        })
        .with_initialization_script_for_main_only(initialization, true)
        .with_navigation_handler(|url| url == WORKSPACE_URL)
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_ipc_handler(move |request| {
            if request.uri() != WORKSPACE_URL {
                return;
            }
            match serde_json::from_str(request.body()) {
                Ok(Request::CloseReady { saved }) => {
                    let _ = messages.send_event(DesktopEvent::CloseReady(saved));
                }
                #[cfg(debug_assertions)]
                Ok(Request::SmokeReport { error }) => {
                    if smoke {
                        let _ = messages.send_event(DesktopEvent::SmokeFinished(error));
                    }
                }
                Ok(Request::Run {
                    id,
                    action,
                    payload,
                }) if payload.is_object() => {
                    let requests = requests.borrow();
                    let Some(regular) = requests.as_ref() else {
                        respond(&messages, id, Err(anyhow::anyhow!("OpenLib is closing.")));
                        return;
                    };
                    let worker = match action.as_str() {
                        "analyzeTrack" if payload["background"] == true => &analysis,
                        "duplicateGroups"
                        | "previewRelink"
                        | "previewTagWrite"
                        | "previewOrganize"
                        | "matchSetList"
                        | "generateSpectrogram"
                        | "trackCover"
                        | "trackCovers"
                        | "trackAudioSpecsBatch" => &scans,
                        _ => regular,
                    };
                    enqueue(
                        worker,
                        &messages,
                        Job {
                            id,
                            action,
                            payload,
                        },
                    );
                }
                Ok(Request::Run { id, .. }) => {
                    respond(
                        &messages,
                        id,
                        Err(anyhow::anyhow!("Invalid library request.")),
                    );
                }
                Ok(Request::Pick { id, options }) => {
                    let _ = messages.send_event(DesktopEvent::Pick { id, options });
                }
                Ok(Request::CopyText { id, text }) => {
                    let _ = messages.send_event(DesktopEvent::CopyText { id, text });
                }
                Ok(Request::RevealFile { id, path }) => {
                    let _ = messages.send_event(DesktopEvent::RevealFile { id, path });
                }
                Err(error) => eprintln!("Invalid OpenLib desktop request: {error}"),
            }
        })
        .with_drag_drop_handler(move |event| match event {
            DragDropEvent::Enter { paths, position } => {
                let dragging = !paths.is_empty();
                if external_drag.replace(dragging) != dragging {
                    let _ = proxy.send_event(DesktopEvent::DragState(dragging));
                }
                if dragging {
                    drag_position.set(Some(position));
                    let _ = proxy.send_event(DesktopEvent::DragPosition(position));
                }
                dragging
            }
            DragDropEvent::Over { position } => {
                let dragging = external_drag.get();
                if dragging && drag_position.replace(Some(position)) != Some(position) {
                    let _ = proxy.send_event(DesktopEvent::DragPosition(position));
                }
                dragging
            }
            DragDropEvent::Drop { paths, position } => {
                drag_position.set(None);
                if external_drag.replace(false) {
                    let _ = proxy.send_event(DesktopEvent::DragState(false));
                }
                if paths.is_empty() {
                    return false;
                }
                let _ = proxy.send_event(DesktopEvent::Import(paths, position));
                true
            }
            DragDropEvent::Leave => {
                drag_position.set(None);
                let dragging = external_drag.replace(false);
                if dragging {
                    let _ = proxy.send_event(DesktopEvent::DragState(false));
                }
                dragging
            }
            _ => false,
        })
        .build(&window)?;

    event_loop.run(move |event, _, control| {
        let _keep_media_alive = &media;
        let _keep_menu_actions_alive = &menu_actions;
        let _keep_instance_lock_alive = &instance_lock;
        *control = ControlFlow::Wait;
        let preparing_close = matches!(
            &event,
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            }
        );
        let script = match event {
            Event::LoopDestroyed => {
                // macOS can terminate directly (for example from the Dock), without
                // delivering a window CloseRequested event first.
                actions.borrow_mut().take();
                if let Some(worker) = regular_worker.take().or_else(|| draining_worker.take()) {
                    join_library_worker(worker);
                }
                return;
            }
            #[cfg(debug_assertions)]
            Event::UserEvent(DesktopEvent::SmokeFinished(error)) if smoke => {
                let cleanup = smoke_directory.take().map(|directory| directory.close());
                if let Some(error) = error {
                    eprintln!("Native desktop smoke failed. {error}");
                    *control = ControlFlow::ExitWithCode(1);
                } else if let Some(Err(error)) = cleanup {
                    eprintln!("Could not remove the native smoke test library. {error}");
                    *control = ControlFlow::ExitWithCode(1);
                } else {
                    println!("Native desktop smoke passed.");
                    *control = ControlFlow::Exit;
                }
                return;
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if close_pending || regular_worker.is_none() {
                    return;
                }
                close_pending = true;
                "window.dispatchEvent(new Event('openlib:prepare-close'))".into()
            }
            Event::UserEvent(DesktopEvent::CloseReady(saved)) if close_pending => {
                close_pending = false;
                if !saved {
                    return;
                }
                if let Some(worker) = regular_worker.take() {
                    // The regular worker finishes every accepted action before quitting.
                    // Analysis has its own worker and never holds the event loop open.
                    actions.borrow_mut().take();
                    window.set_title("OpenLib — Finishing library changes");
                    let quit = quit.clone();
                    draining_worker = Some(thread::spawn(move || {
                        join_library_worker(worker);
                        let _ = quit.send_event(DesktopEvent::LibraryDrained);
                    }));
                }
                return;
            }
            Event::UserEvent(DesktopEvent::LibraryDrained) => {
                *control = ControlFlow::Exit;
                return;
            }
            Event::UserEvent(DesktopEvent::SelectAll) => {
                "window.dispatchEvent(new Event('openlib:select-all'))".into()
            }
            Event::UserEvent(DesktopEvent::MenuAction(action)) if actions.borrow().is_some() => format!(
                "window.dispatchEvent(new CustomEvent('openlib:menu-action',{{detail:{}}}))",
                json!(action)
            ),
            Event::UserEvent(DesktopEvent::Response(script)) => script,
            Event::UserEvent(DesktopEvent::Pick { id, options }) => {
                if actions.borrow().is_none() {
                    response_script(id, Err(anyhow::anyhow!("OpenLib is closing.")))
                } else {
                    let completion = picker_proxy.clone();
                    match picker::show(&window, options, move |result| {
                        respond(&completion, id, result.map(|paths| json!(paths)));
                    }) {
                        Ok(()) => return,
                        Err(error) => response_script(id, Err(error)),
                    }
                }
            }
            Event::UserEvent(DesktopEvent::CopyText { id, text }) => {
                #[cfg(debug_assertions)]
                let pasteboard = if smoke {
                    NSPasteboard::pasteboardWithUniqueName()
                } else {
                    NSPasteboard::generalPasteboard()
                };
                #[cfg(not(debug_assertions))]
                let pasteboard = NSPasteboard::generalPasteboard();
                response_script(id, copy_text(&pasteboard, &text).map(|()| Value::Null))
            }
            Event::UserEvent(DesktopEvent::RevealFile { id, path }) => {
                response_script(id, reveal_file(&path).map(|()| Value::Null))
            }
            Event::UserEvent(DesktopEvent::DragState(dragging)) => format!(
                "window.dispatchEvent(new CustomEvent('openlib:drag-state',{{detail:{dragging}}}))"
            ),
            Event::UserEvent(DesktopEvent::DragPosition(position)) => format!(
                "window.dispatchEvent(new CustomEvent('openlib:drag-position',{{detail:{}}}))",
                json!(position)
            ),
            Event::UserEvent(DesktopEvent::Import(paths, position)) if actions.borrow().is_some() => format!(
                "window.dispatchEvent(new CustomEvent('openlib:import',{{detail:{}}}))",
                json!({"paths": paths.iter().filter_map(|path| path.to_str()).collect::<Vec<_>>(),
                    "position": position})
            ),
            _ => return,
        };
        if let Err(error) = webview.evaluate_script(&script) {
            if preparing_close {
                close_pending = false;
            }
            eprintln!("Could not deliver an OpenLib desktop event: {error}");
        }
    });
}

fn reveal_file(path: &str) -> Result<()> {
    let location = Path::new(path);
    ensure!(
        location.is_absolute() && location.exists(),
        "This file is unavailable."
    );
    let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(path), location.is_dir());
    NSWorkspace::sharedWorkspace()
        .activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
    Ok(())
}

fn lock_catalog(directory: &Path) -> Result<File> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(directory.join(".openlib-instance"))
        .context("Could not open the OpenLib instance lock.")?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => anyhow::bail!("This OpenLib library is already open."),
        Err(TryLockError::Error(error)) => {
            Err(error).context("Could not lock the OpenLib library.")
        }
    }
}

fn join_library_worker(worker: JoinHandle<()>) {
    if worker.join().is_err() {
        eprintln!("The OpenLib library worker stopped unexpectedly.");
    }
}

#[cfg(test)]
#[test]
fn only_one_desktop_can_open_each_catalog() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let other = tempfile::tempdir()?;
    let lock = lock_catalog(directory.path())?;
    assert!(lock_catalog(directory.path()).is_err());
    let _other_lock = lock_catalog(other.path())?;
    drop(lock);
    let _reopened = lock_catalog(directory.path())?;
    Ok(())
}

fn data_directory() -> Result<PathBuf> {
    if let Some(path) = env::var_os("OPENLIB_DATA_DIR").filter(|value| !value.is_empty()) {
        return Ok(std::path::absolute(path)?);
    }
    let home = env::var_os("HOME").context("The home directory is unavailable")?;
    let support = PathBuf::from(home).join("Library/Application Support");
    let directory = support.join("OpenLib");
    let legacy = support.join("openlib");
    if !directory.join("library.sqlite").exists() && legacy.join("library.sqlite").is_file() {
        return Ok(legacy);
    }
    Ok(directory)
}

fn start_worker(
    name: &str,
    backend: Backend,
    proxy: EventLoopProxy<DesktopEvent>,
    limit: usize,
) -> Result<(SyncSender<Job>, JoinHandle<()>)> {
    let (sender, receiver) = mpsc::sync_channel::<Job>(limit);
    let worker = thread::Builder::new().name(name.into()).spawn(move || {
        for job in receiver {
            respond(&proxy, job.id, backend.run(&job.action, job.payload));
        }
    })?;
    Ok((sender, worker))
}

fn enqueue(worker: &SyncSender<Job>, proxy: &EventLoopProxy<DesktopEvent>, job: Job) {
    if let Err(error) = worker.try_send(job) {
        let (job, message) = match error {
            TrySendError::Full(job) => (job, "The library is busy. Try this action again."),
            TrySendError::Disconnected(job) => (job, "The library worker stopped."),
        };
        respond(proxy, job.id, Err(anyhow::anyhow!("{message}")));
    }
}

fn respond(proxy: &EventLoopProxy<DesktopEvent>, id: u64, result: Result<Value>) {
    let _ = proxy.send_event(DesktopEvent::Response(response_script(id, result)));
}

fn copy_text(pasteboard: &NSPasteboard, text: &str) -> Result<()> {
    pasteboard.clearContents();
    ensure!(
        pasteboard.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString }),
        "OpenLib could not copy text to the clipboard."
    );
    Ok(())
}

fn response_script(id: u64, result: Result<Value>) -> String {
    #[derive(serde::Serialize)]
    struct Response {
        id: u64,
        #[serde(flatten)]
        payload: Payload,
    }

    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    enum Payload {
        Value(Value),
        Error(String),
    }

    let payload = match result {
        Ok(value) => Payload::Value(value),
        Err(error) => Payload::Error(format!("{error:#}")),
    };
    let mut script = b"window.dispatchEvent(new CustomEvent('openlib:response',{detail:".to_vec();
    serde_json::to_writer(&mut script, &Response { id, payload })
        .expect("desktop response is valid JSON");
    script.extend_from_slice(b"}))");
    String::from_utf8(script).expect("desktop response is UTF-8")
}
