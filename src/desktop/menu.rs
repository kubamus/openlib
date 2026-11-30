use anyhow::{Context, Result};
use objc2::{
    DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, Sel},
    sel,
};
use objc2_app_kit::{NSApplication, NSMenu, NSMenuItem};
use objc2_foundation::NSString;
use std::ffi::c_void;

pub(super) struct MenuActionsIvars {
    workspace: *mut c_void,
    select_all: Box<dyn Fn()>,
    dispatch: Box<dyn Fn(String)>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = MenuActionsIvars]
    pub(super) struct MenuActions;

    impl MenuActions {
        #[unsafe(method(selectAllInWorkspace:))]
        fn select_all(&self, sender: &NSMenuItem) {
            if self.workspace_ready() {
                (self.ivars().select_all)();
            } else {
                // Native panels retain their usual text-editing shortcut.
                let application = NSApplication::sharedApplication(self.mtm());
                unsafe { application.sendAction_to_from(sel!(selectAll:), None, Some(sender)) };
            }
        }

        #[unsafe(method(runWorkspaceAction:))]
        fn run_workspace_action(&self, sender: &NSMenuItem) {
            if self.workspace_ready()
                && let Some(value) = sender.representedObject()
                && let Ok(action) = value.downcast::<NSString>()
            {
                (self.ivars().dispatch)(action.to_string());
            }
        }
    }
);

impl MenuActions {
    fn workspace_ready(&self) -> bool {
        let application = NSApplication::sharedApplication(self.mtm());
        application.modalWindow().is_none()
            && application.keyWindow().is_some_and(|window| {
                window.attachedSheet().is_none()
                    && Retained::as_ptr(&window).cast::<c_void>() == self.ivars().workspace
            })
    }
}

pub(super) fn install(
    workspace: *mut c_void,
    select_all: impl Fn() + 'static,
    dispatch: impl Fn(String) + 'static,
) -> Result<Retained<MenuActions>> {
    let main_thread = MainThreadMarker::new().context("The desktop must run on the main thread")?;
    let application = NSApplication::sharedApplication(main_thread);
    let actions = MenuActions::alloc(main_thread).set_ivars(MenuActionsIvars {
        workspace,
        select_all: Box::new(select_all),
        dispatch: Box::new(dispatch),
    });
    let actions: Retained<MenuActions> = unsafe { msg_send![super(actions), init] };
    let menu = NSMenu::new(main_thread);
    let app = add_menu(&menu, "OpenLib", main_thread);
    add_action(
        &app,
        "About OpenLib",
        sel!(orderFrontStandardAboutPanel:),
        "",
    );
    app.addItem(&NSMenuItem::separatorItem(main_thread));
    add_workspace_actions(&app, &actions, &[("Settings…", "settings", ",")]);
    app.addItem(&NSMenuItem::separatorItem(main_thread));
    add_action(&app, "Hide OpenLib", sel!(hide:), "h");
    // CloseRequested drains the regular worker before the application exits.
    add_action(&app, "Quit OpenLib", sel!(performClose:), "q");

    let file = add_menu(&menu, "File", main_thread);
    add_workspace_actions(
        &file,
        &actions,
        &[
            ("Import Audio Files…", "import-files", "o"),
            ("Import Music Folder…", "import-folder", ""),
            ("Import DJ Library…", "import-library", ""),
            ("Import Tags and Ratings…", "import-tags-json", ""),
        ],
    );
    file.addItem(&NSMenuItem::separatorItem(main_thread));
    add_workspace_actions(
        &file,
        &actions,
        &[
            ("Export DJ File…", "export-library", "e"),
            ("Update Existing Rekordbox Tracks…", "rekordbox-sync", ""),
            ("Back Up Library…", "backup", ""),
            ("Restore Library Backup…", "restore", ""),
        ],
    );

    let edit = add_menu(&menu, "Edit", main_thread);
    for (label, action, key) in [
        ("Undo", sel!(undo:), "z"),
        ("Cut", sel!(cut:), "x"),
        ("Copy", sel!(copy:), "c"),
        ("Paste", sel!(paste:), "v"),
    ] {
        add_action(&edit, label, action, key);
    }
    let select_all_item = add_action(&edit, "Select All", sel!(selectAllInWorkspace:), "a");
    // NSMenuItem does not retain its target. The desktop event loop owns it.
    unsafe { select_all_item.setTarget(Some(&actions)) };

    let track = add_menu(&menu, "Track", main_thread);
    add_workspace_actions(
        &track,
        &actions,
        &[
            ("Analyze Selected Tracks", "analyze-selection", ""),
            ("Analyze Missing Keys", "analyze-missing-keys", ""),
            ("Find Mixable Tracks…", "open-mixable", ""),
            ("Edit Selected Metadata…", "bulk-edit", ""),
            ("Add to Playback Queue", "queue-selection", ""),
            ("Reveal Audio in Finder", "reveal-selected", ""),
        ],
    );
    let playlist = add_menu(&menu, "Playlist", main_thread);
    add_workspace_actions(
        &playlist,
        &actions,
        &[
            ("New Playlist…", "new-playlist", "n"),
            ("Add Selected Tracks to Playlist…", "add-to-playlist", ""),
            ("Edit Current Playlist…", "edit-playlist", ""),
            ("Reorder Current Playlist…", "sort-playlist", ""),
        ],
    );
    let view = add_menu(&menu, "View", main_thread);
    add_workspace_actions(
        &view,
        &actions,
        &[
            ("Search Tracks", "focus-search", "f"),
            ("Find Commands…", "find-commands", "k"),
            ("Toggle Track Details", "toggle-details", "i"),
            ("Customize Columns…", "track-columns", ""),
            ("Show Playback Queue", "show-queue", ""),
            ("Show Library Activity", "show-activity", ""),
        ],
    );

    let window = add_menu(&menu, "Window", main_thread);
    add_action(&window, "Close", sel!(performClose:), "w");
    add_action(&window, "Minimize", sel!(performMiniaturize:), "m");
    application.setWindowsMenu(Some(&window));
    let help = add_menu(&menu, "Help", main_thread);
    add_workspace_actions(&help, &actions, &[("Keyboard Shortcuts…", "shortcuts", "")]);
    application.setHelpMenu(Some(&help));
    application.setMainMenu(Some(&menu));
    Ok(actions)
}

fn add_workspace_actions(menu: &NSMenu, target: &MenuActions, items: &[(&str, &str, &str)]) {
    for (title, action, key) in items {
        let item = add_action(menu, title, sel!(runWorkspaceAction:), key);
        let action = NSString::from_str(action);
        // AppKit doesn't retain the target. The desktop event loop owns it.
        // The represented NSString is retained by the menu item.
        unsafe {
            item.setRepresentedObject(Some(&action));
            item.setTarget(Some(target));
        }
    }
}

fn add_menu(
    parent: &NSMenu,
    title: &str,
    main_thread: MainThreadMarker,
) -> objc2::rc::Retained<NSMenu> {
    let label = NSString::from_str(title);
    let submenu = NSMenu::initWithTitle(NSMenu::alloc(main_thread), &label);
    let item = NSMenuItem::new(main_thread);
    item.setTitle(&label);
    item.setSubmenu(Some(&submenu));
    parent.addItem(&item);
    submenu
}

fn add_action(menu: &NSMenu, title: &str, action: Sel, key: &str) -> Retained<NSMenuItem> {
    // AppKit dispatches these documented actions through its responder chain.
    unsafe {
        menu.addItemWithTitle_action_keyEquivalent(
            &NSString::from_str(title),
            Some(action),
            &NSString::from_str(key),
        )
    }
}
