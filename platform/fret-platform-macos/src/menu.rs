//! Owned menu snapshots. AppKit actions only publish opaque tokens and signal a wake.
//! No application, window or menu delegate is installed. Only the return from
//! tracking the root can finish a popup (menuDidClose can precede its action).
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Sel},
    sel,
};
use objc2_app_kit::{
    NSApplication, NSControlStateValueOff, NSControlStateValueOn, NSEventModifierFlags as Flags,
    NSMenu, NSMenuItem, NSView,
};
use objc2_foundation::{
    NSBundle, NSObject, NSObjectNSDelayedPerforming, NSObjectProtocol, NSPoint, NSProcessInfo,
    NSRect, NSString, ns_string,
};
use raw_window_handle::{RawWindowHandle, WindowHandle};
use std::{
    cell::{Cell, RefCell},
    fmt,
    rc::{Rc, Weak},
    sync::atomic::{AtomicU64, Ordering},
};

/// Process-unique identifier for an action routed back to the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MacOsMenuToken(u64);

impl MacOsMenuToken {
    /// Tokens are never recycled, including across focus changes and menu rebuilds.
    pub fn allocate() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .expect("menu token space exhausted"),
        )
    }
}

/// One entry in a menu bar or popup snapshot.
#[derive(Debug, PartialEq, Eq)]
pub enum MacOsMenuItemDesc {
    /// An actionable menu item.
    Action {
        /// Token returned on activation.
        token: MacOsMenuToken,
        /// Visible item label.
        title: String,
        /// Whether the item accepts interaction.
        enabled: bool,
        /// Checkmark state for a toggle, or `None` for a plain action.
        checked: Option<bool>,
    },
    /// A divider between groups of items.
    Separator,
    /// A nested menu.
    Submenu {
        /// Visible item label.
        title: String,
        /// Whether the item accepts interaction.
        enabled: bool,
        /// Child entries in display order.
        items: Vec<Self>,
    },
}

/// Application menu bar snapshot with a host-routed Quit command.
#[derive(Debug)]
pub struct MacOsMenuBarDesc {
    quit: MacOsMenuToken,
    items: Vec<MacOsMenuItemDesc>,
}
impl MacOsMenuBarDesc {
    /// Pair a Quit token with the items following the application menu.
    pub fn new(quit: MacOsMenuToken, items: Vec<MacOsMenuItemDesc>) -> Self {
        Self { quit, items }
    }
    /// Return the token used by the application menu’s Quit command.
    pub fn quit(&self) -> MacOsMenuToken {
        self.quit
    }
    /// Borrow the top-level entries in display order.
    pub fn items(&self) -> &[MacOsMenuItemDesc] {
        &self.items
    }
}

/// Popup snapshot identified by a host revision.
#[derive(Debug)]
pub struct MacOsMenuDesc {
    revision: u64,
    items: Vec<MacOsMenuItemDesc>,
}
impl MacOsMenuDesc {
    /// Associate a popup revision with its entries.
    pub fn new(revision: u64, items: Vec<MacOsMenuItemDesc>) -> Self {
        Self { revision, items }
    }
    /// Return the revision reported on dismissal.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Borrow the top-level entries in display order.
    pub fn items(&self) -> &[MacOsMenuItemDesc] {
        &self.items
    }
}

/// An action or dismissal awaiting delivery to the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MacOsMenuEvent {
    /// The user selected an action with this token.
    Activated(MacOsMenuToken),
    /// The popup with this revision closed without an action.
    Dismissed(u64),
}

/// Ordered delivery of AppKit menu events outside native callbacks.
#[derive(Default)]
pub struct MacOsMenuQueue {
    events: RefCell<Vec<MacOsMenuEvent>>,
    wake: Option<Box<dyn Fn()>>,
}
impl fmt::Debug for MacOsMenuQueue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MacOsMenuQueue").finish_non_exhaustive()
    }
}
impl MacOsMenuQueue {
    /// `wake` must only signal the event loop and must never call the host inline.
    pub fn with_wake(wake: impl Fn() + 'static) -> Self {
        Self {
            wake: Some(Box::new(wake)),
            ..Self::default()
        }
    }
    /// Take all pending events in callback order.
    pub fn drain(&self) -> Vec<MacOsMenuEvent> {
        self.events.take()
    }
    fn push(&self, event: MacOsMenuEvent) {
        self.events.borrow_mut().push(event);
        if let Some(wake) = &self.wake {
            // A client-provided waker must not unwind across Objective-C.
            crate::ffi_guard::catch_ffi_unwind((), wake);
        }
    }
}

struct Callbacks {
    queue: Rc<MacOsMenuQueue>,
    popup: Option<u64>,
    live: Cell<bool>,
}
impl Callbacks {
    fn new(queue: Rc<MacOsMenuQueue>, popup: Option<u64>) -> Rc<Self> {
        Rc::new(Self {
            queue,
            popup,
            live: Cell::new(true),
        })
    }
    fn activate(&self, token: MacOsMenuToken) {
        if self.live.get() {
            if self.popup.is_some() {
                self.live.set(false);
            }
            self.queue.push(MacOsMenuEvent::Activated(token));
        }
    }
    fn finish_root(&self) {
        if let Some(revision) = self.popup
            && self.live.replace(false)
        {
            self.queue.push(MacOsMenuEvent::Dismissed(revision));
        }
    }
    fn cancel(&self, cancel_tracking: impl FnOnce()) {
        if self.live.replace(false) {
            cancel_tracking();
        }
    }
}

struct Action {
    callbacks: Rc<Callbacks>,
    token: MacOsMenuToken,
}

define_class!(
    // SAFETY: NSObject subclass with main-thread-only Rust ivars and a void
    // action taking the single object argument sent by NSMenuItem.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FretMenuTarget"]
    #[ivars = Action]
    struct MenuTarget;
    unsafe impl NSObjectProtocol for MenuTarget {}
    impl MenuTarget {
        #[unsafe(method(fretActivate:))]
        fn activate(&self, _sender: &AnyObject) {
            crate::ffi_guard::catch_ffi_unwind((), || {
                let action = self.ivars();
                action.callbacks.activate(action.token);
            });
        }
    }
);

fn services_item(root: &NSMenu, services: &NSMenu) -> Option<Retained<NSMenuItem>> {
    // Walk the retained hierarchy instead of reading NSMenu's unretained supermenu.
    for i in 0..root.numberOfItems() {
        let entry = root.itemAtIndex(i)?;
        if let Some(child) = entry.submenu() {
            if std::ptr::eq(&*child, services) {
                return Some(entry);
            }
            if let Some(found) = services_item(&child, services) {
                return Some(found);
            }
        }
    }
    None
}

fn menu(mtm: MainThreadMarker, title: &str) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str(title));
    menu.setAutoenablesItems(false);
    menu
}
fn item(mtm: MainThreadMarker, title: &str, action: Option<Sel>) -> Retained<NSMenuItem> {
    // SAFETY: Private callers supply only standard, single-sender NSApplication
    // selectors or fretActivate: on the retained MenuTarget below.
    unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &NSString::from_str(title),
            action,
            ns_string!(""),
        )
    }
}

struct MenuTree {
    root: Retained<NSMenu>,
    callbacks: Rc<Callbacks>,
    // NSMenuItem.target does not retain its receiver. Keep the actual items as
    // well, even if AppKit removes them from their original menu.
    targets: Vec<(Retained<NSMenuItem>, Retained<MenuTarget>)>,
}
impl MenuTree {
    fn new(mtm: MainThreadMarker, callbacks: Rc<Callbacks>) -> Self {
        Self {
            root: menu(mtm, ""),
            callbacks,
            targets: Vec::new(),
        }
    }
    fn add_action(
        &mut self,
        parent: &NSMenu,
        title: &str,
        token: MacOsMenuToken,
        enabled: bool,
        checked: Option<bool>,
    ) -> Retained<NSMenuItem> {
        let mtm = parent.mtm();
        let target = MenuTarget::alloc(mtm).set_ivars(Action {
            callbacks: self.callbacks.clone(),
            token,
        });
        // SAFETY: Initialize the freshly allocated NSObject subclass exactly once.
        let target: Retained<MenuTarget> = unsafe { msg_send![super(target), init] };
        let entry = item(mtm, title, Some(sel!(fretActivate:)));
        entry.setEnabled(enabled);
        if let Some(checked) = checked {
            entry.setState(if checked {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }
        // SAFETY: The target implements fretActivate: and remains alive until
        // Drop clears all weak targets, including those of nested items.
        unsafe { entry.setTarget(Some(&target)) };
        parent.addItem(&entry);
        self.targets.push((entry.clone(), target));
        entry
    }
    fn populate(&mut self, parent: &NSMenu, items: Vec<MacOsMenuItemDesc>) {
        let mtm = parent.mtm();
        for desc in items {
            match desc {
                MacOsMenuItemDesc::Separator => parent.addItem(&NSMenuItem::separatorItem(mtm)),
                MacOsMenuItemDesc::Action {
                    token,
                    title,
                    enabled,
                    checked,
                } => {
                    self.add_action(parent, &title, token, enabled, checked);
                }
                MacOsMenuItemDesc::Submenu {
                    title,
                    enabled,
                    items,
                } => {
                    let child = menu(mtm, &title);
                    self.populate(&child, items);
                    let entry = item(mtm, &title, None);
                    entry.setSubmenu(Some(&child));
                    entry.setEnabled(enabled);
                    parent.addItem(&entry);
                }
            }
        }
    }
    fn application_menu(&mut self, quit: MacOsMenuToken) -> Retained<NSMenuItem> {
        let mtm = self.root.mtm();
        let name = NSBundle::mainBundle()
            .name()
            .unwrap_or_else(|| NSProcessInfo::processInfo().processName());
        let app = menu(mtm, &name.to_string());
        let services = item(mtm, "Services", None);
        app.addItem(&item(
            mtm,
            &format!("About {name}"),
            Some(sel!(orderFrontStandardAboutPanel:)),
        ));
        app.addItem(&NSMenuItem::separatorItem(mtm));
        app.addItem(&services);
        app.addItem(&NSMenuItem::separatorItem(mtm));
        let hide = item(mtm, &format!("Hide {name}"), Some(sel!(hide:)));
        hide.setKeyEquivalent(ns_string!("h"));
        hide.setKeyEquivalentModifierMask(Flags::Command);
        app.addItem(&hide);
        let others = item(mtm, "Hide Others", Some(sel!(hideOtherApplications:)));
        others.setKeyEquivalent(ns_string!("h"));
        others.setKeyEquivalentModifierMask(Flags::Command | Flags::Option);
        app.addItem(&others);
        app.addItem(&item(mtm, "Show All", Some(sel!(unhideAllApplications:))));
        app.addItem(&NSMenuItem::separatorItem(mtm));
        let quit = self.add_action(&app, &format!("Quit {name}"), quit, true, None);
        quit.setKeyEquivalent(ns_string!("q"));
        quit.setKeyEquivalentModifierMask(Flags::Command);
        let entry = item(mtm, "", None);
        entry.setSubmenu(Some(&app));
        self.root.addItem(&entry);
        services
    }
}
impl Drop for MenuTree {
    fn drop(&mut self) {
        self.callbacks.live.set(false);
        for (item, _) in &self.targets {
            // SAFETY: nil clears both the selector and its non-owning receiver.
            unsafe {
                item.setAction(None);
                item.setTarget(None);
            }
        }
    }
}

struct Services {
    menu: Retained<NSMenu>,
    // None means this installation made the first registration.
    previous: Option<(Option<Retained<NSMenuItem>>, bool)>,
    parent: Retained<NSMenuItem>,
}

/// One application-wide installation. Main and Services menus have independent owners.
pub struct MacOsMenuBar {
    app: Retained<NSApplication>,
    previous: Option<Retained<NSMenu>>,
    services: Option<Services>,
    tree: Option<MenuTree>,
}
impl fmt::Debug for MacOsMenuBar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MacOsMenuBar").finish_non_exhaustive()
    }
}
impl MacOsMenuBar {
    /// Call after the application has finished launching on the main thread.
    pub fn attach() -> Option<Self> {
        let app = NSApplication::sharedApplication(MainThreadMarker::new()?);
        Some(Self {
            app,
            previous: None,
            services: None,
            tree: None,
        })
    }
    /// Install or replace the application menu bar and its event destination.
    pub fn install(&mut self, desc: MacOsMenuBarDesc, queue: Rc<MacOsMenuQueue>) {
        let mut tree = MenuTree::new(self.app.mtm(), Callbacks::new(queue, None));
        let parent = tree.application_menu(desc.quit);
        tree.populate(&tree.root.clone(), desc.items);
        // Snapshot on first use. AppKit can keep the first Services registration,
        // so move that same submenu between retained trees on every rebuild.
        if let Some(services) = &mut self.services {
            services.parent.setSubmenu(None);
            services.parent = parent;
            services.parent.setSubmenu(Some(&services.menu));
        } else {
            self.previous = self.app.mainMenu();
            let (menu, previous) = if let Some(menu) = self.app.servicesMenu() {
                let original = self
                    .previous
                    .as_ref()
                    .and_then(|root| services_item(root, &menu));
                if let Some(entry) = &original {
                    entry.setSubmenu(None);
                }
                let auto = menu.autoenablesItems();
                (menu, Some((original, auto)))
            } else {
                let menu = menu(self.app.mtm(), "Services");
                self.app.setServicesMenu(Some(&menu));
                (menu, None)
            };
            menu.setAutoenablesItems(false);
            parent.setSubmenu(Some(&menu));
            self.services = Some(Services {
                menu,
                previous,
                parent,
            });
        }
        self.app.setMainMenu(Some(&tree.root));
        self.tree = Some(tree);
    }
}
impl Drop for MacOsMenuBar {
    fn drop(&mut self) {
        let Some(services) = self.services.take() else {
            return;
        };
        let owns_services = |menu: &NSMenu| std::ptr::eq(menu, &*services.menu);
        if services
            .parent
            .submenu()
            .as_deref()
            .is_some_and(owns_services)
        {
            services.parent.setSubmenu(None);
            if let Some((entry, auto)) = &services.previous {
                services.menu.setAutoenablesItems(*auto);
                if let Some(entry) = entry
                    && entry.submenu().is_none()
                {
                    entry.setSubmenu(Some(&services.menu));
                }
            }
        }
        if services.previous.is_none()
            && self
                .app
                .servicesMenu()
                .as_deref()
                .is_some_and(owns_services)
        {
            self.app.setServicesMenu(None);
        }
        if let Some(tree) = &self.tree
            && self
                .app
                .mainMenu()
                .is_some_and(|menu| std::ptr::eq(&*menu, &*tree.root))
        {
            self.app.setMainMenu(self.previous.as_deref());
        }
    }
}

fn view_point(bounds: NSRect, flipped: bool, [x, y]: [f32; 2]) -> NSPoint {
    NSPoint::new(
        bounds.origin.x + f64::from(x),
        bounds.origin.y
            + if flipped {
                f64::from(y)
            } else {
                bounds.size.height - f64::from(y)
            },
    )
}

thread_local! {
    static IN_HANDLER: Cell<bool> = const { Cell::new(false) };
}

struct Popup {
    scheduled: Cell<bool>,
    tree: MenuTree,
    view: Retained<NSView>,
    anchor: [f32; 2],
    tracking: Cell<bool>,
}
impl Popup {
    fn track(&self) {
        let callbacks = &self.tree.callbacks;
        if !callbacks.live.get() {
            return;
        }
        // A different handler might have started a nested default-mode loop
        // since posting. Retry at its next about_to_wait instead of tracking.
        if MacOsPopup::tracking_deferred() {
            self.scheduled.set(false);
            return;
        }
        if self
            .view
            .window()
            .is_some_and(|window| window.isKeyWindow())
        {
            struct TrackingGuard<'a>(&'a Cell<bool>);
            impl Drop for TrackingGuard<'_> {
                fn drop(&mut self) {
                    self.0.set(false);
                }
            }

            let point = view_point(self.view.bounds(), self.view.isFlipped(), self.anchor);
            self.tracking.set(true);
            let _tracking_guard = TrackingGuard(&self.tracking);
            // No queue, host or handler borrow spans this nested event loop. The
            // dispatcher's local Rc keeps the entire tree pinned through cancel.
            self.tree.root.popUpMenuPositioningItem_atLocation_inView(
                None,
                point,
                Some(&self.view),
            );
            drop(_tracking_guard);
        }
        callbacks.finish_root();
    }
}

define_class!(
    // SAFETY: Main-thread NSObject with a single nullable object parameter
    // matching the delayed perform request below.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FretMenuDispatch"]
    #[ivars = Weak<Popup>]
    struct MenuDispatch;
    unsafe impl NSObjectProtocol for MenuDispatch {}
    impl MenuDispatch {
        #[unsafe(method(fretTrack:))]
        fn track(&self, _sender: Option<&AnyObject>) {
            crate::ffi_guard::catch_ffi_unwind((), || {
                if let Some(popup) = self.ivars().upgrade() {
                    popup.track();
                }
            });
        }
    }
);

/// A pending or tracking popup. Dropping it cancels either state.
pub struct MacOsPopup {
    popup: Rc<Popup>,
}
impl fmt::Debug for MacOsPopup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MacOsPopup")
            .field("scheduled", &self.popup.scheduled.get())
            .finish_non_exhaustive()
    }
}
impl MacOsPopup {
    /// Whether the current thread is inside a handler that must not start tracking.
    pub fn tracking_deferred() -> bool {
        IN_HANDLER.get()
    }

    /// Suppress popup tracking while the calling thread borrows an event
    /// handler, even if a nested run loop fires a previously posted timer.
    pub fn defer_tracking() -> impl Drop {
        struct Scope(bool, std::marker::PhantomData<Rc<()>>);
        impl Drop for Scope {
            fn drop(&mut self) {
                IN_HANDLER.set(self.0);
            }
        }
        Scope(IN_HANDLER.replace(true), std::marker::PhantomData)
    }

    /// Build a popup anchored in logical points from the top left of a live view.
    /// Call [`Self::schedule`] to post it to the main run loop.
    pub fn prepare(
        handle: WindowHandle<'_>,
        anchor: [f32; 2],
        desc: MacOsMenuDesc,
        queue: Rc<MacOsMenuQueue>,
    ) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            return None;
        };
        if desc.items.is_empty() || !anchor.into_iter().all(f32::is_finite) {
            return None;
        }
        // SAFETY: The borrowed AppKit handle guarantees a live NSView. Retain it
        // on the main thread before the handle expires and recheck at dispatch.
        let view = unsafe { Retained::<NSView>::retain(handle.ns_view.as_ptr().cast()) }?;
        view.window()?;
        let mut tree = MenuTree::new(mtm, Callbacks::new(queue, Some(desc.revision)));
        tree.populate(&tree.root.clone(), desc.items);
        Some(Self {
            popup: Rc::new(Popup {
                tree,
                view,
                anchor,
                tracking: Cell::new(false),
                scheduled: Cell::new(false),
            }),
        })
    }
    /// Post once to the main run loop's default mode. Even a zero delay uses a
    /// timer, so this never tracks inline or inside another menu's tracking mode.
    pub fn schedule(&mut self) {
        if self.popup.scheduled.replace(true) {
            return;
        }
        let dispatch =
            MenuDispatch::alloc(self.popup.view.mtm()).set_ivars(Rc::downgrade(&self.popup));
        // SAFETY: The run loop retains the initialized dispatcher until firing.
        // fretTrack: accepts nil, and its weak reference cannot revive a popup.
        unsafe {
            let dispatch: Retained<MenuDispatch> = msg_send![super(dispatch), init];
            dispatch.performSelector_withObject_afterDelay(sel!(fretTrack:), None, 0.0);
        }
    }
}
impl Drop for MacOsPopup {
    fn drop(&mut self) {
        self.popup.tree.callbacks.cancel(|| {
            if self.popup.tracking.get() {
                self.popup.tree.root.cancelTracking();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use MacOsMenuEvent::*;
    use objc2_foundation::NSSize;

    #[test]
    fn bar_tokens_are_distinct_and_invalidated_before_teardown() {
        let queue = Rc::new(MacOsMenuQueue::default());
        let callbacks = Callbacks::new(queue.clone(), None);
        let first = MacOsMenuToken::allocate();
        let second = MacOsMenuToken::allocate();
        assert_ne!(first, second);
        callbacks.activate(first);
        callbacks.activate(second);
        callbacks.live.set(false);
        callbacks.activate(first);
        assert_eq!(queue.drain(), [Activated(first), Activated(second)]);
    }

    #[test]
    fn popup_has_one_terminal_result_even_if_cancel_reenters() {
        for activate in [false, true] {
            let queue = Rc::new(MacOsMenuQueue::default());
            let callbacks = Callbacks::new(queue.clone(), Some(42));
            let token = MacOsMenuToken::allocate();
            if activate {
                callbacks.activate(token);
            }
            callbacks.finish_root();
            callbacks.finish_root();
            callbacks.activate(token);
            assert_eq!(
                queue.drain(),
                [if activate {
                    Activated(token)
                } else {
                    Dismissed(42)
                }]
            );
        }
        let queue = Rc::new(MacOsMenuQueue::default());
        let callbacks = Callbacks::new(queue.clone(), Some(43));
        callbacks.cancel(|| {
            assert!(!callbacks.live.get());
            callbacks.activate(MacOsMenuToken::allocate());
            callbacks.finish_root();
        });
        callbacks.cancel(|| panic!("cancelled twice"));
        assert!(queue.drain().is_empty());
    }

    #[test]
    fn wake_can_drain_without_a_queue_borrow() {
        let drained = Rc::new(Cell::new(false));
        let observed = drained.clone();
        let queue = Rc::new_cyclic(|weak: &Weak<MacOsMenuQueue>| {
            let weak = weak.clone();
            MacOsMenuQueue::with_wake(move || {
                observed.set(weak.upgrade().unwrap().drain() == [Dismissed(7)])
            })
        });
        Callbacks::new(queue.clone(), Some(7)).finish_root();
        assert!(drained.get());
        assert!(queue.drain().is_empty());
    }

    #[test]
    fn logical_points_respect_view_origin_and_flipping() {
        let bounds = NSRect::new(NSPoint::new(5., 6.), NSSize::new(500., 300.));
        assert_eq!(view_point(bounds, true, [10., 20.]), NSPoint::new(15., 26.));
        assert_eq!(
            view_point(bounds, false, [10., 20.]),
            NSPoint::new(15., 286.)
        );
    }

    #[test]
    fn worker_thread_cannot_attach_to_appkit() {
        std::thread::spawn(|| assert!(MacOsMenuBar::attach().is_none()))
            .join()
            .unwrap();
    }
}
