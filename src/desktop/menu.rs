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
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = MenuActionsIvars]
    pub(super) struct MenuActions;

    impl MenuActions {
        #[unsafe(method(selectAllInWorkspace:))]
        fn select_all(&self, sender: &NSMenuItem) {
            let application = NSApplication::sharedApplication(self.mtm());
            let in_workspace = application.modalWindow().is_none()
                && application.keyWindow().is_some_and(|window| {
                    Retained::as_ptr(&window).cast::<c_void>() == self.ivars().workspace
                });
            if in_workspace {
                (self.ivars().select_all)();
            } else {
                // Native panels retain their usual text-editing shortcut.
                unsafe { application.sendAction_to_from(sel!(selectAll:), None, Some(sender)) };
            }
        }
    }
);

pub(super) fn install(
    workspace: *mut c_void,
    select_all: impl Fn() + 'static,
) -> Result<Retained<MenuActions>> {
    let main_thread = MainThreadMarker::new().context("The desktop must run on the main thread")?;
    let application = NSApplication::sharedApplication(main_thread);
    let actions = MenuActions::alloc(main_thread).set_ivars(MenuActionsIvars {
        workspace,
        select_all: Box::new(select_all),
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
    add_action(&app, "Hide OpenLib", sel!(hide:), "h");
    // CloseRequested drains the regular worker before the application exits.
    add_action(&app, "Quit OpenLib", sel!(performClose:), "q");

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

    let window = add_menu(&menu, "Window", main_thread);
    add_action(&window, "Close", sel!(performClose:), "w");
    add_action(&window, "Minimize", sel!(performMiniaturize:), "m");
    application.setWindowsMenu(Some(&window));
    application.setMainMenu(Some(&menu));
    Ok(actions)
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
