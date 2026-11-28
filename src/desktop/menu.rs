use anyhow::{Context, Result};
use objc2::{MainThreadMarker, MainThreadOnly, runtime::Sel, sel};
use objc2_app_kit::{NSApplication, NSMenu, NSMenuItem};
use objc2_foundation::NSString;

pub fn install() -> Result<()> {
    let main_thread = MainThreadMarker::new().context("The desktop must run on the main thread")?;
    let application = NSApplication::sharedApplication(main_thread);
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
        ("Select All", sel!(selectAll:), "a"),
    ] {
        add_action(&edit, label, action, key);
    }

    let window = add_menu(&menu, "Window", main_thread);
    add_action(&window, "Close", sel!(performClose:), "w");
    add_action(&window, "Minimize", sel!(performMiniaturize:), "m");
    application.setWindowsMenu(Some(&window));
    application.setMainMenu(Some(&menu));
    Ok(())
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

fn add_action(menu: &NSMenu, title: &str, action: Sel, key: &str) {
    // AppKit dispatches these documented actions through its responder chain.
    unsafe {
        menu.addItemWithTitle_action_keyEquivalent(
            &NSString::from_str(title),
            Some(action),
            &NSString::from_str(key),
        )
    };
}
