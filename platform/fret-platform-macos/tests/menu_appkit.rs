//! Requires WindowServer. Run with `cargo test -p fret-platform-macos --test menu_appkit -- --ignored`.
#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    // Expose one ignored test to nextest's libtest discovery. Normal headless
    // test runs never initialize NSApplication.
    let args = std::env::args().collect::<Vec<_>>();
    if args.iter().any(|arg| arg == "--list") {
        println!("main_thread_menu: test");
        return;
    }
    if !args
        .iter()
        .any(|arg| arg == "--ignored" || arg == "--include-ignored")
    {
        return;
    }
    objc2::rc::autoreleasepool(|_| main_thread_menu());
}

#[cfg(target_os = "macos")]
fn main_thread_menu() {
    use fret_platform_macos::{
        MacOsMenuBar, MacOsMenuBarDesc, MacOsMenuEvent::Activated, MacOsMenuItemDesc as Item,
        MacOsMenuQueue, MacOsMenuToken,
    };
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSControlStateValueOn};
    use std::rc::Rc;

    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    // Match winit's existing menu. AppKit synthesizes a menu when passed nil.
    use objc2_app_kit::{NSMenu, NSMenuItem};
    let previous = NSMenu::new(mtm);
    let app_menu = NSMenu::new(mtm);
    let previous_services = NSMenu::new(mtm);
    let application = NSMenuItem::new(mtm);
    let services_item = NSMenuItem::new(mtm);
    services_item.setSubmenu(Some(&previous_services));
    app_menu.addItem(&services_item);
    application.setSubmenu(Some(&app_menu));
    previous.addItem(&application);
    app.setServicesMenu(Some(&previous_services));
    app.setMainMenu(Some(&previous));
    let original = app.mainMenu();
    let services = app.servicesMenu();
    let queue = Rc::new(MacOsMenuQueue::default());
    let token = MacOsMenuToken::allocate();
    let quit = MacOsMenuToken::allocate();
    let mut bar = MacOsMenuBar::attach().unwrap();
    bar.install(
        MacOsMenuBarDesc::new(
            quit,
            vec![Item::Submenu {
                title: "File".into(),
                enabled: true,
                items: vec![
                    Item::Action {
                        token,
                        title: "Open".into(),
                        enabled: true,
                        checked: Some(true),
                    },
                    Item::Separator,
                    Item::Action {
                        token: MacOsMenuToken::allocate(),
                        title: "Save".into(),
                        enabled: false,
                        checked: Some(false),
                    },
                ],
            }],
        ),
        queue.clone(),
    );
    let root = app.mainMenu().unwrap();
    let system = root.itemAtIndex(0).unwrap().submenu().unwrap();
    let child = root.itemAtIndex(1).unwrap().submenu().unwrap();
    assert_eq!(app.servicesMenu(), system.itemAtIndex(2).unwrap().submenu());
    for menu in [&root, &system, &child, &app.servicesMenu().unwrap()] {
        assert!(!menu.autoenablesItems());
    }
    assert!(child.delegate().is_none());
    let entry = child.itemAtIndex(0).unwrap();
    assert_eq!(entry.state(), NSControlStateValueOn);
    assert!(entry.target().is_some());
    assert!(entry.keyEquivalent().is_empty());
    assert!(child.itemAtIndex(1).unwrap().isSeparatorItem());
    assert!(!child.itemAtIndex(2).unwrap().isEnabled());
    child.cancelTracking();
    assert!(queue.drain().is_empty());
    child.performActionForItemAtIndex(0);
    system.performActionForItemAtIndex(system.numberOfItems() - 1);
    assert_eq!(queue.drain(), [Activated(token), Activated(quit)]);
    bar.install(MacOsMenuBarDesc::new(quit, vec![]), queue);
    assert!(entry.target().is_none());
    assert!(entry.action().is_none());
    drop(bar);
    assert_eq!(app.mainMenu(), original);
    assert_eq!(app.servicesMenu(), services);
    assert_eq!(services_item.submenu(), services);
    deferred_popup(mtm);
}

#[cfg(target_os = "macos")]
fn deferred_popup(mtm: objc2::MainThreadMarker) {
    use fret_platform_macos::{
        MacOsMenuDesc, MacOsMenuEvent::Dismissed, MacOsMenuItemDesc, MacOsMenuQueue,
        MacOsMenuToken, MacOsPopup,
    };
    use objc2_app_kit::NSWindow;
    use objc2_foundation::{NSDate, NSRunLoop};
    use raw_window_handle::{AppKitWindowHandle, WindowHandle};
    use std::{ptr::NonNull, rc::Rc};
    // SAFETY: This hidden window is owned by the test on the main thread.
    // Disable the extra release on close before exposing the window to AppKit.
    let window = unsafe {
        let window = NSWindow::new(mtm);
        window.setReleasedWhenClosed(false);
        window
    };
    let view = window.contentView().unwrap();
    let handle = AppKitWindowHandle::new(NonNull::from(&*view).cast());
    // SAFETY: Both the view and its window remain retained through dispatch.
    let handle = unsafe { WindowHandle::borrow_raw(handle.into()) };
    let queue = Rc::new(MacOsMenuQueue::default());
    let prepare = |revision| {
        let desc = MacOsMenuDesc::new(
            revision,
            vec![MacOsMenuItemDesc::Action {
                token: MacOsMenuToken::allocate(),
                title: "Open".into(),
                enabled: true,
                checked: None,
            }],
        );
        MacOsPopup::prepare(handle, [1., 2.], desc, queue.clone()).unwrap()
    };
    let mut cancelled = prepare(1);
    cancelled.schedule();
    drop(cancelled);
    let mut pending = prepare(2);
    {
        let _handler = MacOsPopup::defer_tracking();
        pending.schedule();
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.02));
        assert!(queue.drain().is_empty());
    }
    pending.schedule();
    pending.schedule();
    assert!(queue.drain().is_empty());
    // A hidden window can never be key. The posted task must dismiss it once
    // without displaying a menu, and the cancelled task must stay silent.
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.02));
    assert_eq!(queue.drain(), [Dismissed(2)]);
}
