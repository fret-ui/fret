//! A session owns the main menu. Each provider has a distinct window registration,
//! even when the same host window is rebound to a new document or provider.
use super::{CommandId, MenuActivation, MenuProviderEvent, NativeMenuProvider, NativeMenuRevision};
use crate::{HostCommand, HostWindowId, SurfaceId};
use fret_core::{
    CommandAvailability, MenuSurfaceId, MenuSurfaceKind, ProjectedMenu, ProjectedMenuItem,
};
use fret_platform_macos::{
    MacOsMenuBar, MacOsMenuBarDesc, MacOsMenuDesc, MacOsMenuEvent, MacOsMenuItemDesc as Item,
    MacOsMenuQueue, MacOsMenuToken as Token, MacOsPopup,
};
use fret_render::SurfaceMapping;
use raw_window_handle::HasWindowHandle;
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    fmt,
    rc::{Rc, Weak},
    sync::Arc,
};
use winit::window::Window;

type WindowRef = std::sync::Weak<dyn Window>;

trait Popup {
    fn schedule(&mut self);
}
impl Popup for MacOsPopup {
    fn schedule(&mut self) {
        MacOsPopup::schedule(self);
    }
}
trait Output {
    fn install(&self, bar: MacOsMenuBarDesc);
    fn prepare(
        &self,
        window: Option<&WindowRef>,
        anchor: [f32; 2],
        desc: MacOsMenuDesc,
    ) -> Option<Box<dyn Popup>>;
    fn drain(&self) -> Vec<MacOsMenuEvent>;
}
struct AppKit {
    bar: RefCell<MacOsMenuBar>,
    queue: Rc<MacOsMenuQueue>,
}
impl Output for AppKit {
    fn install(&self, bar: MacOsMenuBarDesc) {
        self.bar.borrow_mut().install(bar, self.queue.clone());
    }
    fn prepare(
        &self,
        window: Option<&WindowRef>,
        anchor: [f32; 2],
        desc: MacOsMenuDesc,
    ) -> Option<Box<dyn Popup>> {
        let window = window?.upgrade()?;
        Some(Box::new(MacOsPopup::prepare(
            window.window_handle().ok()?,
            anchor,
            desc,
            self.queue.clone(),
        )?))
    }
    fn drain(&self) -> Vec<MacOsMenuEvent> {
        self.queue.drain()
    }
}

struct Route {
    revision: NativeMenuRevision,
    surface: MenuSurfaceId,
    commands: HashMap<Token, CommandId>,
}
impl Route {
    fn project(revision: NativeMenuRevision, menu: &ProjectedMenu) -> (Self, Vec<Item>) {
        let mut route = Self {
            revision,
            surface: menu.id().into(),
            commands: HashMap::new(),
        };
        let items = route.items(menu);
        (route, items)
    }
    fn items(&mut self, menu: &ProjectedMenu) -> Vec<Item> {
        menu.items()
            .iter()
            .map(|entry| match entry {
                ProjectedMenuItem::Command(node) => {
                    let command = node.command();
                    let enabled = *command.availability() == CommandAvailability::Enabled;
                    let token = Token::allocate();
                    if enabled {
                        self.commands.insert(token, command.action());
                    }
                    Item::Action {
                        token,
                        title: command.label().to_owned(),
                        enabled,
                        checked: command.checked(),
                    }
                }
                ProjectedMenuItem::Separator => Item::Separator,
                ProjectedMenuItem::Submenu { label, menu, .. } => Item::Submenu {
                    title: label.to_string(),
                    enabled: !menu.items().is_empty(),
                    items: self.items(menu),
                },
            })
            .collect()
    }
    fn event(&self, event: MacOsMenuEvent) -> Option<MenuProviderEvent> {
        match event {
            MacOsMenuEvent::Activated(token) => {
                Some(MenuProviderEvent::Activated(MenuActivation::new(
                    self.surface.clone(),
                    *self.commands.get(&token)?,
                    self.revision,
                )))
            }
            MacOsMenuEvent::Dismissed(revision) if revision == self.revision.0 => {
                Some(self.dismissed())
            }
            _ => None,
        }
    }
    fn dismissed(&self) -> MenuProviderEvent {
        MenuProviderEvent::Dismissed {
            surface: self.surface.clone(),
            revision: self.revision,
        }
    }
}

struct Opening {
    route: Route,
    native: Box<dyn Popup>,
}
#[derive(Clone, Copy)]
struct AnchorSpace {
    mapping: SurfaceMapping,
    origin: [f32; 2],
}
impl AnchorSpace {
    fn view_point(self, [x, y]: [f32; 2]) -> [f32; 2] {
        // Reverse the window's hit mapping, then convert backing pixels to points.
        self.mapping
            .physical_point([x + self.origin[0], y + self.origin[1]])
            .map(|px| px / self.mapping.dpi())
    }
}

#[derive(Default)]
struct Slot {
    owner: Cell<Option<SurfaceId>>,
    popup_surface: Cell<Option<SurfaceId>>,
    anchor_space: Cell<Option<AnchorSpace>>,
    desired: RefCell<Option<(NativeMenuRevision, ProjectedMenu)>>,
    opening: RefCell<Option<Opening>>,
    events: RefCell<Vec<MenuProviderEvent>>,
}
impl Slot {
    fn clear_bar(&self) -> bool {
        if let Some((revision, _)) = self.desired.take() {
            self.events
                .borrow_mut()
                .retain(|event| event.revision() != revision);
            true
        } else {
            false
        }
    }
    fn cancel_popup(&self) {
        if let Some(opening) = self.opening.take() {
            self.events
                .borrow_mut()
                .retain(|event| event.revision() != opening.route.revision);
            // Drop can cancel active tracking. The routing identity is gone
            // and both RefCell borrows are released before calling AppKit.
        }
    }
    fn deactivate(&self) {
        // A callback may have been translated but not yet polled by the tree.
        self.events
            .borrow_mut()
            .retain(|e| matches!(e, MenuProviderEvent::Dismissed { .. }));
        let opening = self.opening.take();
        if let Some(opening) = opening {
            self.events.borrow_mut().push(opening.route.dismissed());
            // Drop the native handle only after removing its routing identity.
        }
    }
}

#[derive(Default)]
struct Application {
    output: OnceCell<Box<dyn Output>>,
    slots: RefCell<HashMap<HostWindowId, Weak<Slot>>>,
    focused: Cell<Option<HostWindowId>>,
    window: RefCell<Option<WindowRef>>,
    bar: RefCell<Option<Route>>,
    quit: Cell<Option<Token>>,
}
impl Application {
    fn active(&self) -> Option<Rc<Slot>> {
        self.slots.borrow().get(&self.focused.get()?)?.upgrade()
    }
    fn launch(&self, output: Box<dyn Output>) {
        if self.output.set(output).is_ok() {
            // Init precedes window creation. Replay the startup projection now,
            // then reconcile with the actual key window on creation and focus.
            self.focused.set(Some(HostWindowId::PRIMARY));
            self.replay();
        }
    }
    fn replay(&self) {
        let Some(output) = self.output.get() else {
            return;
        };
        // Each focus epoch gets fresh tokens, even on replay of the same revision.
        let projection = self.active().and_then(|slot| {
            slot.desired
                .borrow()
                .as_ref()
                .map(|(revision, menu)| Route::project(*revision, menu))
        });
        let (route, items) = projection.unzip();
        self.bar.replace(route);
        let quit = Token::allocate();
        self.quit.set(Some(quit));
        output.install(MacOsMenuBarDesc::new(quit, items.unwrap_or_default()));
    }
    fn focus(&self, id: Option<HostWindowId>, window: Option<WindowRef>) {
        self.window.replace(window);
        if self.focused.get() == id {
            return;
        }
        if let Some(old) = self.active() {
            old.deactivate();
        }
        self.focused.set(id);
        self.replay();
    }
    fn route(&self, event: MacOsMenuEvent) -> Option<MenuWake> {
        if let MacOsMenuEvent::Activated(token) = event
            && self.quit.get() == Some(token)
        {
            return Some(MenuWake::Quit);
        }
        let slot = self.active()?;
        let popup_event = slot
            .opening
            .borrow()
            .as_ref()
            .and_then(|opening| opening.route.event(event));
        if let Some(event) = popup_event {
            if matches!(event, MenuProviderEvent::Dismissed { .. }) {
                slot.opening.take();
            } else if let Some(opening) = slot.opening.borrow_mut().as_mut() {
                // Preserve the opening until the bridge accepts the selection.
                // Losing focus before polling must instead settle as dismissal.
                opening.route.commands.clear();
            }
            slot.events.borrow_mut().push(event);
        } else if let MacOsMenuEvent::Activated(_) = event
            && let Some(event) = self.bar.borrow().as_ref().and_then(|bar| bar.event(event))
        {
            slot.events.borrow_mut().push(event);
        } else {
            return None;
        }
        Some(MenuWake::Provider(self.focused.get()?, slot.owner.get()))
    }
}

enum MenuWake {
    Provider(HostWindowId, Option<SurfaceId>),
    Quit,
}

/// Only the session keeps the application alive. A provider cannot outlive the
/// event loop and accidentally replace a later session's main menu.
#[derive(Default)]
pub(crate) struct MacOsMenus(Rc<Application>);
impl MacOsMenus {
    pub(crate) fn provider(&self, id: HostWindowId) -> MacOsMenuProvider {
        let slot = Rc::new(Slot::default());
        let old = self.0.slots.borrow_mut().insert(id, Rc::downgrade(&slot));
        if let Some(old) = old.and_then(|old| old.upgrade()) {
            old.deactivate();
        }
        if self.0.focused.get() == Some(id) {
            self.0.replay();
        }
        MacOsMenuProvider {
            app: Rc::downgrade(&self.0),
            id,
            slot,
        }
    }
    pub(crate) fn launch(&self, wake: impl Fn() + 'static) {
        if let Some(bar) = MacOsMenuBar::attach() {
            self.0.launch(Box::new(AppKit {
                bar: RefCell::new(bar),
                queue: Rc::new(MacOsMenuQueue::with_wake(wake)),
            }));
        }
    }
    pub(crate) fn focus(&self, id: HostWindowId, window: &Arc<dyn Window>, focused: bool) {
        if focused {
            self.0.focus(Some(id), Some(Arc::downgrade(window)));
        } else if self.0.focused.get() == Some(id) {
            self.0.focus(None, None);
        }
    }
    pub(crate) fn input_geometry(
        &self,
        id: HostWindowId,
        mapping: SurfaceMapping,
        pane_origin: impl FnOnce(SurfaceId) -> Option<[f32; 2]>,
    ) {
        if let Some(slot) = self.0.slots.borrow().get(&id).and_then(Weak::upgrade) {
            let origin = slot.popup_surface.get().map_or(Some([0., 0.]), pane_origin);
            slot.anchor_space
                .set(origin.map(|origin| AnchorSpace { mapping, origin }));
        }
    }
    pub(crate) fn retire(&self, id: HostWindowId) {
        if self.0.focused.get() == Some(id) {
            self.0.focus(None, None);
        }
        self.0.slots.borrow_mut().remove(&id);
    }
    pub(crate) fn active_owner(&self) -> Option<SurfaceId> {
        self.0.active()?.owner.get()
    }
    pub(crate) fn schedule(&self) {
        if let Some(slot) = self.0.active()
            && let Some(opening) = slot.opening.borrow_mut().as_mut()
        {
            opening.native.schedule();
        }
    }
    pub(crate) fn pump(
        &self,
    ) -> (
        Option<(HostWindowId, Option<SurfaceId>)>,
        Option<HostCommand>,
    ) {
        // Only the focused provider can accept events during this drain. Coalesce
        // its wake, without letting a stale token or Quit overwrite the owner.
        let mut target = None;
        let mut command = None;
        if let Some(output) = self.0.output.get() {
            for event in output.drain() {
                match self.0.route(event) {
                    Some(MenuWake::Provider(window, owner)) => target = Some((window, owner)),
                    Some(MenuWake::Quit) => command = Some(HostCommand::Exit),
                    None => {}
                }
            }
        }
        (target, command)
    }
}
impl Drop for MacOsMenus {
    fn drop(&mut self) {
        if let Some(slot) = self.0.active() {
            slot.deactivate();
        }
    }
}

/// A window-bound native menu endpoint created by `HostSession::macos_menu_provider`.
pub struct MacOsMenuProvider {
    app: Weak<Application>,
    id: HostWindowId,
    slot: Rc<Slot>,
}
impl fmt::Debug for MacOsMenuProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MacOsMenuProvider")
            .field("window", &self.id)
            .finish_non_exhaustive()
    }
}
impl MacOsMenuProvider {
    /// Route bar and popup wakeups to this retained surface, even while hidden.
    /// Without a binding the window's active surface receives the wake.
    #[must_use]
    pub fn with_owner_surface(self, surface: SurfaceId) -> Self {
        self.slot.owner.set(Some(surface));
        self
    }
    /// Bind the menu owner and interpret popup anchors relative to its pane bounds.
    /// The default coordinate space is the window's logical content area.
    #[must_use]
    pub fn with_popup_surface(self, surface: SurfaceId) -> Self {
        self.slot.popup_surface.set(Some(surface));
        self.with_owner_surface(surface)
    }
    fn active(&self) -> Option<Rc<Application>> {
        let app = self.app.upgrade()?;
        Rc::ptr_eq(&app.active()?, &self.slot).then_some(app)
    }
}
impl NativeMenuProvider for MacOsMenuProvider {
    fn sync_menu_bar(&mut self, revision: NativeMenuRevision, menu: &ProjectedMenu) {
        self.slot.clear_bar();
        self.slot.desired.replace(Some((revision, menu.clone())));
        if let Some(app) = self.active() {
            app.replay();
        }
    }
    fn clear_menu_bar(&mut self) {
        if self.slot.clear_bar()
            && let Some(app) = self.active()
        {
            app.replay();
        }
    }
    fn show_context_menu(
        &mut self,
        revision: NativeMenuRevision,
        anchor: [f32; 2],
        menu: &ProjectedMenu,
    ) -> bool {
        if menu.kind() != Some(MenuSurfaceKind::ContextMenu)
            || menu.items().is_empty()
            || !anchor.into_iter().all(f32::is_finite)
        {
            return false;
        }
        let Some(app) = self.active() else {
            return false;
        };
        let Some(output) = app.output.get() else {
            return false;
        };
        let anchor = match self.slot.anchor_space.get() {
            Some(space) => space.view_point(anchor),
            None if self.slot.popup_surface.get().is_some() => return false,
            None => anchor,
        };
        let (route, items) = Route::project(revision, menu);
        let window = app.window.borrow().clone();
        let Some(native) = output.prepare(
            window.as_ref(),
            anchor,
            MacOsMenuDesc::new(revision.0, items),
        ) else {
            return false;
        };
        self.slot.cancel_popup();
        self.slot.opening.replace(Some(Opening { route, native }));
        true
    }
    fn dismiss_context_menu(&mut self, surface: MenuSurfaceId) {
        if self
            .slot
            .opening
            .borrow()
            .as_ref()
            .is_some_and(|o| o.route.surface == surface)
        {
            self.slot.cancel_popup();
        }
    }
    fn drain_activations(&mut self) -> Vec<MenuActivation> {
        self.drain_events()
            .into_iter()
            .filter_map(|event| match event {
                MenuProviderEvent::Activated(a) => Some(a),
                _ => None,
            })
            .collect()
    }
    fn drain_events(&mut self) -> Vec<MenuProviderEvent> {
        self.slot.events.take()
    }
}
impl Drop for MacOsMenuProvider {
    fn drop(&mut self) {
        self.clear_menu_bar();
        self.slot.cancel_popup();
        if let Some(app) = self.app.upgrade() {
            let mut slots = app.slots.borrow_mut();
            if slots
                .get(&self.id)
                .is_some_and(|weak| weak.ptr_eq(&Rc::downgrade(&self.slot)))
            {
                slots.remove(&self.id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::{MenuSyncUpdate, NativeMenuBridge};
    use MacOsMenuEvent::{Activated, Dismissed};
    use MenuSurfaceKind::{ContextMenu, MenuBar};
    use fret_core::{
        ActionId, CommandDescriptor, MenuEntryKind, MenuPlacement, MenuRegistry, NodeKind,
        NodeStyle, SeatId, UiTree,
    };
    use fret_render::Rect;

    const A: HostWindowId = HostWindowId::PRIMARY;
    const B: HostWindowId = HostWindowId(2);
    const OPEN: ActionId = ActionId(1);

    fn projection(kind: MenuSurfaceKind) -> ProjectedMenu {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.node_mut(root)
            .unwrap()
            .set_bounds(Rect::new(0., 0., 120., 100.))
            .unwrap();
        tree.commands_mut()
            .register(CommandDescriptor::new(OPEN, "Open").with_checked(|_, _, _| true));
        tree.commands_mut()
            .register(CommandDescriptor::new(ActionId(2), "Save").with_enablement(|_, _, _| false));
        let mut menus = MenuRegistry::new();
        menus.register_surface("root", kind);
        menus.register_surface("child", MenuSurfaceKind::Submenu);
        menus.place(MenuPlacement::new(
            "root",
            "top",
            0,
            MenuEntryKind::Submenu {
                id: "child".into(),
                label: "File".into(),
                icon: None,
            },
        ));
        for (group, action) in [("first", OPEN), ("second", ActionId(2))] {
            menus.place(MenuPlacement::new(
                "child",
                group,
                0,
                MenuEntryKind::Command(action),
            ));
        }
        let context = tree
            .capture_command_context(root, SeatId::PRIMARY, Some(root))
            .unwrap();
        menus.project(
            tree.commands(),
            &tree,
            &context,
            "root",
            None,
            tree.shortcut_platform(),
        )
    }

    fn tokens(items: &[Item]) -> [Token; 2] {
        let [
            Item::Submenu {
                items,
                enabled: true,
                ..
            },
        ] = items
        else {
            panic!("missing submenu")
        };
        let [
            Item::Action {
                token,
                enabled: true,
                checked: Some(true),
                ..
            },
            Item::Separator,
            Item::Action {
                token: disabled,
                enabled: false,
                ..
            },
        ] = items.as_slice()
        else {
            panic!("wrong projection: {items:?}")
        };
        [*token, *disabled]
    }

    #[derive(Default)]
    struct TestOutput {
        bars: RefCell<Vec<MacOsMenuBarDesc>>,
        popup: RefCell<Option<MacOsMenuDesc>>,
        posted: RefCell<Option<Weak<()>>>,
        events: RefCell<Vec<MacOsMenuEvent>>,
    }
    struct Pending(Rc<TestOutput>, Rc<()>);
    impl Popup for Pending {
        fn schedule(&mut self) {
            self.0.posted.replace(Some(Rc::downgrade(&self.1)));
        }
    }
    impl Output for Rc<TestOutput> {
        fn install(&self, bar: MacOsMenuBarDesc) {
            self.bars.borrow_mut().push(bar);
        }
        fn prepare(
            &self,
            _: Option<&WindowRef>,
            anchor: [f32; 2],
            desc: MacOsMenuDesc,
        ) -> Option<Box<dyn Popup>> {
            assert_eq!(anchor, [8., 12.]);
            self.popup.replace(Some(desc));
            Some(Box::new(Pending(self.clone(), Rc::new(()))))
        }
        fn drain(&self) -> Vec<MacOsMenuEvent> {
            self.events.take()
        }
    }
    impl TestOutput {
        fn launch(app: &MacOsMenus) -> Rc<Self> {
            let output = Rc::new(Self::default());
            app.0.launch(Box::new(output.clone()));
            output
        }
        fn bar(&self) -> Token {
            tokens(self.bars.borrow().last().unwrap().items())[0]
        }
        fn dispatch(&self) -> bool {
            self.posted.take().and_then(|weak| weak.upgrade()).is_some()
        }
    }
    #[test]
    fn prelaunch_replays_only_latest_and_filters_disabled_unknown_and_stale_revisions() {
        let app = MacOsMenus::default();
        let mut provider = app.provider(A);
        let bar = projection(MenuBar);
        let first = NativeMenuRevision(1);
        let live = NativeMenuRevision(2);
        provider.sync_menu_bar(first, &bar);
        provider.sync_menu_bar(live, &bar);
        assert!(app.0.bar.borrow().is_none());
        let output = TestOutput::launch(&app);
        assert_eq!(output.bars.borrow().len(), 1);
        let [open, disabled] = tokens(output.bars.borrow()[0].items());
        output.events.borrow_mut().push(Activated(open));
        app.pump();
        assert!(provider.drain_events_for(&[first]).is_empty());
        output.events.borrow_mut().extend([
            Activated(disabled),
            Activated(Token::allocate()),
            Activated(open),
        ]);
        app.pump();
        assert_eq!(
            provider.drain_events_for(&[live]),
            [MenuProviderEvent::Activated(MenuActivation::new(
                "root", OPEN, live
            ))]
        );
    }
    #[test]
    fn inactive_retirement_and_drop_cannot_clear_another_windows_global_bar() {
        let app = MacOsMenus::default();
        let mut a = NativeMenuBridge::new(app.provider(A));
        let mut b = NativeMenuBridge::new(app.provider(B));
        a.sync_menu_bar(&projection(MenuBar));
        let output = TestOutput::launch(&app);
        let old = output.bar();
        b.sync_menu_bar(&projection(MenuBar));
        assert_eq!(output.bar(), old);
        output.events.borrow_mut().push(Activated(old));
        app.pump();
        app.0.focus(Some(B), None);
        let new = output.bar();
        assert_ne!(old, new);
        assert!(a.poll_selections().is_empty());
        a.retire_surfaces();
        app.retire(A);
        drop(a);
        assert_eq!(output.bars.borrow().len(), 2);
        output
            .events
            .borrow_mut()
            .extend([Activated(old), Activated(new)]);
        app.pump();
        assert_eq!(b.poll_activations(), [OPEN]);
        app.retire(B);
        output.events.borrow_mut().push(Activated(new));
        app.pump();
        assert!(b.poll_activations().is_empty());
    }
    #[test]
    fn identical_action_after_document_rebind_or_refocus_never_revives_old_token() {
        let app = MacOsMenus::default();
        let mut a = NativeMenuBridge::new(app.provider(A));
        let bar = projection(MenuBar);
        a.sync_menu_bar_for_context(11, &bar);
        let output = TestOutput::launch(&app);
        let old = output.bar();
        let MenuSyncUpdate::Updated(current) = a.sync_menu_bar_for_context(12, &bar) else {
            panic!()
        };
        let before_blur = output.bar();
        app.0.focus(None, None);
        app.0.focus(Some(A), None);
        output.events.borrow_mut().extend([
            Activated(old),
            Activated(before_blur),
            Activated(output.bar()),
        ]);
        app.pump();
        assert_eq!(
            a.poll_selections(),
            [MenuActivation::new("root", OPEN, current)]
        );
        let mut rebound = NativeMenuBridge::new(app.provider(A));
        rebound.sync_menu_bar(&bar);
        let new = output.bar();
        drop(a);
        assert_eq!(output.bar(), new);
    }
    #[test]
    fn popup_freezes_pane_origin_zoom_and_letterbox_in_view_points() {
        let app = MacOsMenus::default();
        let surface = SurfaceId::ROOT;
        let mut bridge = NativeMenuBridge::new(app.provider(A).with_popup_surface(surface));
        let _output = TestOutput::launch(&app);
        assert_eq!(app.active_owner(), Some(surface));
        let context = projection(ContextMenu);
        let mapping =
            SurfaceMapping::new([200., 180.], Rect::new(4., 6., 180., 160.), 2., 3., [0.; 4]);
        app.input_geometry(A, mapping, |_| None);
        assert!(bridge.show_context_menu([1., 2.], &context).is_none());
        app.input_geometry(A, mapping, |id| (id == surface).then_some([3., 4.]));
        // TestOutput requires [(4 + 3 * 4) / 2, (6 + 3 * 6) / 2].
        assert!(bridge.show_context_menu([1., 2.], &context).is_some());
    }

    #[test]
    fn native_acceptance_is_deferred_and_escape_does_not_retry_in_tree() {
        let app = MacOsMenus::default();
        let handler = RefCell::new(NativeMenuBridge::new(app.provider(A)));
        let context = projection(ContextMenu);
        let fallback = || {
            handler
                .borrow_mut()
                .show_context_menu([8., 12.], &context)
                .is_none()
        };
        assert!(fallback());
        let output = TestOutput::launch(&app);
        assert!(!fallback());
        {
            let _handler_borrow = handler.borrow_mut();
            assert!(!output.dispatch());
            app.schedule();
        }
        assert!(output.dispatch());
        let revision = output.popup.borrow().as_ref().unwrap().revision();
        output
            .events
            .borrow_mut()
            .extend([Dismissed(revision + 1), Dismissed(revision)]);
        app.pump();
        let mut bridge = handler.borrow_mut();
        assert!(bridge.poll_selections().is_empty());
        assert!(bridge.take_context_dismissed());
        assert!(!bridge.take_context_dismissed());
        assert!(!bridge.has_active_context_menu());
    }
    #[test]
    fn cancellation_before_and_after_post_and_blur_before_poll_retire_the_opening() {
        let app = MacOsMenus::default();
        let mut bridge = NativeMenuBridge::new(app.provider(A));
        let output = TestOutput::launch(&app);
        let context = projection(ContextMenu);
        for post in [false, true] {
            bridge.show_context_menu([8., 12.], &context).unwrap();
            if post {
                app.schedule();
            }
            let old = tokens(output.popup.borrow().as_ref().unwrap().items())[0];
            bridge.dismiss_context_menu();
            app.schedule();
            assert!(!output.dispatch());
            output.events.borrow_mut().push(Activated(old));
        }
        bridge.show_context_menu([8., 12.], &context).unwrap();
        let new = tokens(output.popup.borrow().as_ref().unwrap().items())[0];
        output.events.borrow_mut().push(Activated(new));
        app.pump();
        app.0.focus(None, None);
        assert!(bridge.poll_selections().is_empty());
        assert!(bridge.take_context_dismissed());
    }
    #[test]
    fn nested_popup_uses_root_revision_and_only_one_enabled_selection() {
        let app = MacOsMenus::default();
        let mut bridge = NativeMenuBridge::new(app.provider(A));
        let output = TestOutput::launch(&app);
        let revision = bridge
            .show_context_menu([8., 12.], &projection(ContextMenu))
            .unwrap();
        let [open, disabled] = tokens(output.popup.borrow().as_ref().unwrap().items());
        output
            .events
            .borrow_mut()
            .extend([Activated(disabled), Activated(open), Activated(open)]);
        app.pump();
        assert_eq!(
            bridge.poll_selections(),
            [MenuActivation::new("root", OPEN, revision)]
        );
        assert!(!bridge.has_active_context_menu());
        assert!(!bridge.take_context_dismissed());
    }

    impl MacOsMenus {
        #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
        pub(crate) fn queue_test_bar(&self, owner: SurfaceId) -> NativeMenuBridge {
            let mut bridge = NativeMenuBridge::new(self.provider(A).with_owner_surface(owner));
            bridge.sync_menu_bar(&projection(MenuBar));
            let output = TestOutput::launch(self);
            output.events.borrow_mut().push(Activated(output.bar()));
            bridge
        }

        pub(crate) fn test_popup(
            &self,
            owner: SurfaceId,
        ) -> (NativeMenuBridge, impl FnOnce(&mut dyn FnMut()) + use<>) {
            let mut bridge = NativeMenuBridge::new(self.provider(A).with_owner_surface(owner));
            let output = TestOutput::launch(self);
            let revision = bridge
                .show_context_menu([8., 12.], &projection(ContextMenu))
                .unwrap();
            (bridge, move |during_tracking| {
                assert!(!MacOsPopup::tracking_deferred());
                assert!(output.dispatch());
                during_tracking();
                output
                    .events
                    .borrow_mut()
                    .extend([Dismissed(revision.0); 2]);
            })
        }

        pub(crate) fn with_queued_quit() -> Self {
            let app = Self::default();
            let output = TestOutput::launch(&app);
            let quit = output.bars.borrow()[0].quit();
            output.events.borrow_mut().push(Activated(quit));
            app
        }
    }

    #[test]
    fn only_current_quit_token_requests_session_exit() {
        let app = MacOsMenus::default();
        let mut a = NativeMenuBridge::new(app.provider(A));
        let output = TestOutput::launch(&app);
        let stale = output.bars.borrow()[0].quit();
        a.sync_menu_bar(&projection(MenuBar));
        let quit = output.bars.borrow()[1].quit();
        output.events.borrow_mut().push(Activated(stale));
        assert!(app.pump().1.is_none());
        output.events.borrow_mut().push(Activated(quit));
        assert!(matches!(app.pump().1, Some(HostCommand::Exit)));
        assert!(app.pump().1.is_none());
        assert!(a.poll_activations().is_empty());
    }
}
