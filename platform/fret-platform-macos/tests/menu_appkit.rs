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
    use objc2_app_kit::{
        NSApplication, NSControlStateValueOn, NSEvent, NSEventModifierFlags as Flags, NSEventType,
    };
    use objc2_foundation::{NSPoint, ns_string};
    use std::rc::Rc;

    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    assert!(app.servicesMenu().is_none());
    let unused = MacOsMenuBar::attach().unwrap();
    assert!(app.servicesMenu().is_none());
    drop(unused);
    assert!(app.servicesMenu().is_none());
    let queue = Rc::new(MacOsMenuQueue::default());
    let empty = || MacOsMenuBarDesc::new(MacOsMenuToken::allocate(), vec![]);
    for replace in [false, true] {
        let third_party = NSMenu::new(mtm);
        // AppKit can keep returning the previous menu until the final retained
        // and autoreleased references to it are gone.
        objc2::rc::autoreleasepool(|_| {
            let mut bar = MacOsMenuBar::attach().unwrap();
            bar.install(empty(), queue.clone());
            let created = app.servicesMenu().unwrap();
            bar.install(empty(), queue.clone());
            assert_eq!(app.servicesMenu().unwrap(), created);
            if replace {
                app.setMainMenu(Some(&third_party));
            }
            drop(bar);
        });
        assert!(app.servicesMenu().is_none());
        if replace {
            assert_eq!(app.mainMenu().unwrap(), third_party);
        }
    }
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
    let auto = previous_services.autoenablesItems();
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
    for (index, key, modifiers) in [
        (4, "h", Flags::Command),
        (5, "h", Flags::Command | Flags::Option),
        (8, "q", Flags::Command),
    ] {
        let item = system.itemAtIndex(index).unwrap();
        assert_eq!(item.keyEquivalent().to_string(), key);
        assert_eq!(item.keyEquivalentModifierMask(), modifiers);
    }
    assert!(system.itemAtIndex(6).unwrap().keyEquivalent().is_empty());
    let quit_key = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown, NSPoint::new(0., 0.), Flags::Command, 0., 0, None,
        ns_string!("q"), ns_string!("q"), false, 12,
    ).unwrap();
    assert!(root.performKeyEquivalent(&quit_key));
    assert_eq!(queue.drain(), [Activated(token), Activated(quit)]);
    bar.install(MacOsMenuBarDesc::new(quit, vec![]), queue);
    assert!(entry.target().is_none());
    assert!(entry.action().is_none());
    drop(bar);
    assert_eq!(app.mainMenu(), original);
    assert_eq!(app.servicesMenu(), services);
    assert_eq!(services_item.submenu(), services);
    assert_eq!(previous_services.autoenablesItems(), auto);
    let mut bar = MacOsMenuBar::attach().unwrap();
    bar.install(empty(), Rc::default());
    let replacement = NSMenu::new(mtm);
    app.setMainMenu(Some(&replacement));
    drop(bar);
    assert_eq!(app.mainMenu().unwrap(), replacement);
    assert_eq!(services_item.submenu(), services);
    assert_eq!(previous_services.autoenablesItems(), auto);
    deferred_popup(mtm);
}

#[cfg(target_os = "macos")]
fn deferred_popup(mtm: objc2::MainThreadMarker) {
    use fret_platform_macos::{
        MacOsMenuDesc, MacOsMenuEvent::Dismissed, MacOsMenuItemDesc, MacOsMenuQueue,
        MacOsMenuToken, MacOsPopup,
    };
    use objc2::sel;
    use objc2_app_kit::{NSMenuItem, NSWindow};
    use objc2_foundation::{NSDate, NSObjectNSDelayedPerforming, NSRunLoop, ns_string};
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
    let child = objc2_app_kit::NSView::new(mtm);
    view.addSubview(&child);
    let detached = objc2_app_kit::NSView::new(mtm);
    let handle = AppKitWindowHandle::new(NonNull::from(&*view).cast());
    let child_handle = AppKitWindowHandle::new(NonNull::from(&*child).cast());
    let detached_handle = AppKitWindowHandle::new(NonNull::from(&*detached).cast());
    // SAFETY: Both the view hierarchy and window remain retained through dispatch.
    let handle = unsafe { WindowHandle::borrow_raw(handle.into()) };
    let child_handle = unsafe { WindowHandle::borrow_raw(child_handle.into()) };
    let detached_handle = unsafe { WindowHandle::borrow_raw(detached_handle.into()) };
    assert!(fret_platform_macos::window::set_window_alpha(handle, 0.9));
    assert!(fret_platform_macos::window::set_window_alpha(
        child_handle,
        0.8
    ));
    assert!(!fret_platform_macos::window::set_window_alpha(
        detached_handle,
        0.5
    ));
    assert_eq!(
        fret_platform_macos::window::screen_max_fps_for_window(child_handle),
        fret_platform_macos::window::screen_max_fps_for_window(handle),
    );
    assert_eq!(
        fret_platform_macos::window::screen_max_fps_for_window(detached_handle),
        None
    );
    presenter_layer(&child, child_handle.as_raw(), detached_handle.as_raw());
    // Post a sentinel after the zero-delay popup dispatch. A timeout alone
    // cannot prove that AppKit ran the guarded timer.
    let run_posted = || {
        let sentinel = NSMenuItem::new(mtm);
        // SAFETY: setTitle: takes one NSString. The run loop retains its receiver.
        unsafe {
            sentinel.performSelector_withObject_afterDelay(
                sel!(setTitle:),
                Some(ns_string!("done")),
                0.,
            );
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while sentinel.title().to_string() != "done" {
            assert!(
                std::time::Instant::now() < deadline,
                "popup dispatch timer stalled"
            );
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.001));
        }
    };
    // Measure the depth a proxy callback would observe if AppKit dispatched
    // a timer during the handler's nested run loop. Keep all assertions outside
    // the callback, since queue wakers cannot unwind into Objective-C.
    let depth = Rc::new(std::cell::Cell::new(0));
    let wake_depths = Rc::new(std::cell::RefCell::new(Vec::new()));
    let queue = Rc::new(MacOsMenuQueue::with_wake({
        let depth = depth.clone();
        let wake_depths = wake_depths.clone();
        move || wake_depths.borrow_mut().push(depth.get() + 1)
    }));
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
    depth.set(1);
    {
        let _handler = MacOsPopup::defer_tracking();
        {
            let _nested = MacOsPopup::defer_tracking();
            pending.schedule();
            run_posted();
        }
        pending.schedule();
        run_posted();
        assert!(wake_depths.borrow().is_empty());
        assert!(queue.drain().is_empty());
    }
    depth.set(0);
    pending.schedule();
    pending.schedule();
    assert!(queue.drain().is_empty());
    // A hidden window can never be key. The posted task must dismiss it once
    // without displaying a menu, and the cancelled task must stay silent.
    run_posted();
    assert_eq!(queue.drain(), [Dismissed(2)]);
    pending.schedule();
    drop(pending);
    run_posted();
    assert!(queue.drain().is_empty());
    assert_eq!(wake_depths.borrow().as_slice(), [1]);
}

#[cfg(target_os = "macos")]
fn presenter_layer(
    view: &objc2_app_kit::NSView,
    handle: raw_window_handle::RawWindowHandle,
    detached: raw_window_handle::RawWindowHandle,
) {
    use fret_platform_macos::IosurfacePresenter;
    use objc2_foundation::{NSPoint, NSSize};
    use objc2_quartz_core::kCAGravityTopLeft;

    assert!(IosurfacePresenter::new(detached, 8, 8, 1.0).is_err());
    view.setFrameSize(NSSize::new(40., 24.));
    let mut presenter = IosurfacePresenter::new(handle, 0, 48, 2.0).unwrap();
    assert!(!presenter.present(|_, _| panic!("zero width")).unwrap());
    let root = view.layer().unwrap();
    // SAFETY: This test owns the child view. Its backing layer contains only
    // CALayer children, with our presenter added last.
    let layer = unsafe { root.sublayers() }.unwrap().lastObject().unwrap();
    assert!(layer.isGeometryFlipped() && layer.isOpaque());
    assert_eq!(layer.anchorPoint(), NSPoint::ZERO);
    // SAFETY: QuartzCore exports this immutable gravity constant.
    assert_eq!(&*layer.contentsGravity(), unsafe { kCAGravityTopLeft });
    assert_eq!(layer.contentsScale(), 2.0);
    assert_eq!(layer.frame(), root.bounds());
    // SAFETY: Only the presenter sets this layer's contents, always to an
    // IOSurface or nil. Compare object identity without interpreting pixels.
    let contents = || unsafe { layer.contents() };
    let paint = |pixels: &mut [u8], _: fret_platform_macos::IosurfaceFrameMeta| {
        pixels.fill(255);
        true
    };
    presenter.resize(80, 48, 2.0);
    assert!(presenter.present(paint).unwrap());
    assert_eq!(presenter.next_idle_purge_deadline(), None);
    assert!(presenter.present(paint).unwrap());
    assert!(presenter.next_idle_purge_deadline().is_some());
    let old = contents().unwrap();

    view.setFrameSize(NSSize::new(50., 32.));
    presenter.resize(50, 32, 1.0);
    assert_eq!(presenter.next_idle_purge_deadline(), None);
    assert!(std::ptr::eq(&*contents().unwrap(), &*old));
    assert!(!presenter.present(|_, _| false).unwrap());
    assert!(std::ptr::eq(&*contents().unwrap(), &*old));

    // AppKit may move the parent bounds without a pixel resize notification.
    let mut bounds = root.bounds();
    bounds.origin = NSPoint::new(3., 5.);
    root.setBounds(bounds);
    assert_ne!(layer.frame(), root.bounds());
    assert!(presenter.present(paint).unwrap());
    assert!(!std::ptr::eq(&*contents().unwrap(), &*old));
    assert_eq!(layer.frame(), root.bounds());
    assert_eq!(layer.contentsScale(), 1.0);

    presenter.resize(50, 0, 1.0);
    assert!(contents().is_none());
    assert!(!presenter.present(|_, _| panic!("zero height")).unwrap());
    assert_eq!(layer.contentsScale(), 1.0);
    assert_eq!(layer.frame(), root.bounds());
    drop(presenter);
    assert!(layer.superlayer().is_none());
}
