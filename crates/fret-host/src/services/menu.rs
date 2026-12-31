//! Activations identify the root surface, including selections in submenus.

use fret_core::{
    CommandAvailability, MenuSurfaceId, MenuSurfaceKind, ProjectedMenu, ProjectedMenuItem,
};
use std::{
    cell::RefCell,
    collections::VecDeque,
    fmt::Debug,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_NATIVE_MENU_REVISION: AtomicU64 = AtomicU64::new(1);

/// Commands retain the interner identity of the projecting tree.
pub use fret_core::ActionId as CommandId;

/// Identity of one published menu projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NativeMenuRevision(pub(super) u64);

/// Result of synchronizing a projected menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuSyncUpdate {
    /// A new projection was published.
    Updated(NativeMenuRevision),
    /// The previous projection remains current.
    Unchanged(NativeMenuRevision),
    /// The projection targets an invalid surface.
    InvalidSurface,
}

/// Command selected from a specific menu publication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuActivation {
    surface: MenuSurfaceId,
    command: CommandId,
    revision: NativeMenuRevision,
}

/// Notification queued by a native menu backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuProviderEvent {
    /// A command was selected.
    Activated(MenuActivation),
    /// A context menu closed.
    Dismissed {
        /// Dismissed menu's surface.
        surface: MenuSurfaceId,
        /// Publication visible at dismissal.
        revision: NativeMenuRevision,
    },
}

impl MenuProviderEvent {
    pub(super) fn revision(&self) -> NativeMenuRevision {
        match self {
            Self::Activated(activation) => activation.revision(),
            Self::Dismissed { revision, .. } => *revision,
        }
    }
}

impl MenuActivation {
    /// Associate a selected command with its source menu and revision.
    pub fn new(
        surface: impl Into<MenuSurfaceId>,
        command: CommandId,
        revision: NativeMenuRevision,
    ) -> Self {
        Self {
            surface: surface.into(),
            command,
            revision,
        }
    }
    /// Source menu surface name.
    pub fn surface(&self) -> &str {
        &self.surface
    }
    /// Selected command identity.
    pub fn command(&self) -> CommandId {
        self.command
    }
    /// Publication that supplied the command.
    pub fn revision(&self) -> NativeMenuRevision {
        self.revision
    }
}

/// Backend for native menu presentation and deferred activation delivery.
pub trait NativeMenuProvider: Debug {
    /// Publish the current application menu bar.
    fn sync_menu_bar(&mut self, revision: NativeMenuRevision, menu: &ProjectedMenu);
    /// Present a context menu at the requested position.
    fn show_context_menu(
        &mut self,
        revision: NativeMenuRevision,
        anchor_logical: [f32; 2],
        menu: &ProjectedMenu,
    ) -> bool;
    /// Close the context menu for this surface.
    fn dismiss_context_menu(&mut self, surface: MenuSurfaceId);
    /// Remove the application menu bar.
    fn clear_menu_bar(&mut self) {}
    /// Take queued command selections.
    fn drain_activations(&mut self) -> Vec<MenuActivation>;
    /// Take selections and dismissal notifications.
    fn drain_events(&mut self) -> Vec<MenuProviderEvent> {
        self.drain_activations()
            .into_iter()
            .map(MenuProviderEvent::Activated)
            .collect()
    }
    /// Drain events for the specified publications when supported.
    fn drain_events_for(&mut self, revisions: &[NativeMenuRevision]) -> Vec<MenuProviderEvent> {
        self.drain_events()
            .into_iter()
            .filter(|event| revisions.contains(&event.revision()))
            .collect()
    }
}

/// Fallback provider that presents no native menus.
#[derive(Debug, Default)]
pub struct NullMenuProvider {
    _private: (),
}

impl NativeMenuProvider for NullMenuProvider {
    fn sync_menu_bar(&mut self, _: NativeMenuRevision, _: &ProjectedMenu) {}
    fn show_context_menu(&mut self, _: NativeMenuRevision, _: [f32; 2], _: &ProjectedMenu) -> bool {
        false
    }
    fn dismiss_context_menu(&mut self, _: MenuSurfaceId) {}
    fn clear_menu_bar(&mut self) {}
    fn drain_activations(&mut self) -> Vec<MenuActivation> {
        Vec::new()
    }
}

#[derive(Debug)]
struct LiveMenu {
    revision: NativeMenuRevision,
    projection: ProjectedMenu,
    context_key: u64,
}

impl LiveMenu {
    fn accepts(&self, activation: &MenuActivation) -> bool {
        self.revision == activation.revision
            && self.projection.id() == activation.surface()
            && enabled(&self.projection, activation.command)
    }
}

fn enabled(menu: &ProjectedMenu, command: CommandId) -> bool {
    menu.items().iter().any(|item| match item {
        ProjectedMenuItem::Command(node) => {
            node.command().action() == command
                && *node.command().availability() == CommandAvailability::Enabled
        }
        ProjectedMenuItem::Submenu { menu, .. } => enabled(menu, command),
        ProjectedMenuItem::Separator => false,
    })
}

/// Tracks published menus and filters events by revision.
#[derive(Debug)]
pub struct NativeMenuBridge {
    provider: Box<dyn NativeMenuProvider>,
    bar: Option<LiveMenu>,
    context: Option<LiveMenu>,
    context_dismissed: bool,
}

impl Default for NativeMenuBridge {
    fn default() -> Self {
        Self::new(NullMenuProvider::default())
    }
}

impl NativeMenuBridge {
    /// Create a bridge around the supplied native backend.
    pub fn new(provider: impl NativeMenuProvider + 'static) -> Self {
        Self {
            provider: Box::new(provider),
            bar: None,
            context: None,
            context_dismissed: false,
        }
    }

    /// Replay the current projection for a newly attached provider.
    pub fn set_provider(&mut self, provider: impl NativeMenuProvider + 'static) {
        self.dismiss_context_menu();
        self.provider.clear_menu_bar();
        self.provider = Box::new(provider);
        if let Some(bar) = self.bar.take() {
            self.sync_menu_bar_for_context(bar.context_key, &bar.projection);
        }
    }

    fn next_revision(&mut self) -> NativeMenuRevision {
        NativeMenuRevision(
            NEXT_NATIVE_MENU_REVISION
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                    value.checked_add(1)
                })
                .expect("menu revisions exhausted"),
        )
    }

    /// Update the menu bar if its projection changed.
    pub fn sync_menu_bar(&mut self, menu: &ProjectedMenu) -> MenuSyncUpdate {
        self.sync_menu_bar_for_context(0, menu)
    }

    /// Synchronize the menu bar for a particular application context.
    pub fn sync_menu_bar_for_context(
        &mut self,
        context_key: u64,
        menu: &ProjectedMenu,
    ) -> MenuSyncUpdate {
        if menu.kind() != Some(MenuSurfaceKind::MenuBar) {
            return MenuSyncUpdate::InvalidSurface;
        }
        if let Some(bar) = &self.bar
            && bar.context_key == context_key
            && bar.projection == *menu
        {
            return MenuSyncUpdate::Unchanged(bar.revision);
        }
        let revision = self.next_revision();
        self.provider.sync_menu_bar(revision, menu);
        self.bar = Some(LiveMenu {
            revision,
            projection: menu.clone(),
            context_key,
        });
        MenuSyncUpdate::Updated(revision)
    }

    /// Open a context menu and track its publication.
    pub fn show_context_menu(
        &mut self,
        anchor_logical: [f32; 2],
        menu: &ProjectedMenu,
    ) -> Option<NativeMenuRevision> {
        if menu.kind() != Some(MenuSurfaceKind::ContextMenu)
            || !anchor_logical.into_iter().all(f32::is_finite)
        {
            return None;
        }
        self.context_dismissed = false;
        self.dismiss_context_menu();
        let revision = self.next_revision();
        if !self
            .provider
            .show_context_menu(revision, anchor_logical, menu)
        {
            return None;
        }
        self.context = Some(LiveMenu {
            revision,
            projection: menu.clone(),
            context_key: 0,
        });
        Some(revision)
    }

    /// Close the currently tracked context menu.
    pub fn dismiss_context_menu(&mut self) {
        if let Some(context) = self.context.take() {
            self.provider
                .dismiss_context_menu(context.projection.id().into());
        }
    }

    /// Retire callback identities when a window is rebound to another document.
    /// The next sync publishes a fresh revision even for an identical projection.
    pub fn retire_surfaces(&mut self) {
        self.dismiss_context_menu();
        self.provider.clear_menu_bar();
        self.bar = None;
    }

    /// Preserve surface identity for clients that capture a distinct context-menu target.
    pub fn poll_selections(&mut self) -> Vec<MenuActivation> {
        let revisions: Vec<_> = self
            .bar
            .iter()
            .chain(self.context.iter())
            .map(|menu| menu.revision)
            .collect();
        let events = self.provider.drain_events_for(&revisions);
        let mut selections = Vec::new();
        for event in events {
            match event {
                MenuProviderEvent::Activated(event) => {
                    if self
                        .context
                        .as_ref()
                        .is_some_and(|menu| menu.accepts(&event))
                    {
                        self.dismiss_context_menu();
                        selections.push(event);
                    } else if self.bar.as_ref().is_some_and(|menu| menu.accepts(&event)) {
                        selections.push(event);
                    }
                }
                MenuProviderEvent::Dismissed { surface, revision } => {
                    if self.context.as_ref().is_some_and(|menu| {
                        menu.revision == revision && menu.projection.id() == surface.as_str()
                    }) {
                        self.context = None;
                        self.context_dismissed = true;
                    }
                }
            }
        }
        selections
    }

    /// Take the pending dismissal flag and reset it.
    pub fn take_context_dismissed(&mut self) -> bool {
        std::mem::take(&mut self.context_dismissed)
    }

    /// Whether the bridge currently tracks an open context menu.
    pub fn has_active_context_menu(&self) -> bool {
        self.context.is_some()
    }

    /// The caller should still execute through the current tree's command route.
    pub fn poll_activations(&mut self) -> Vec<CommandId> {
        self.poll_selections()
            .into_iter()
            .map(|event| event.command)
            .collect()
    }
}

impl Drop for NativeMenuBridge {
    fn drop(&mut self) {
        self.dismiss_context_menu();
        self.provider.clear_menu_bar();
    }
}

#[derive(Debug, Default)]
struct MenuRecording {
    bars: Vec<(NativeMenuRevision, ProjectedMenu)>,
    contexts: Vec<(NativeMenuRevision, [f32; 2], ProjectedMenu)>,
    dismissed: Vec<MenuSurfaceId>,
    events: VecDeque<MenuProviderEvent>,
    menu_bar_clears: usize,
}

/// Clones observe the same recorded calls and feed the same callback queue.
#[derive(Debug, Default, Clone)]
pub struct RecordingMenuProvider(Rc<RefCell<MenuRecording>>);

impl RecordingMenuProvider {
    /// Snapshot menu bars published to the test provider.
    pub fn bars(&self) -> Vec<(NativeMenuRevision, ProjectedMenu)> {
        self.0.borrow().bars.clone()
    }
    /// Snapshot context menu presentations and positions.
    pub fn contexts(&self) -> Vec<(NativeMenuRevision, [f32; 2], ProjectedMenu)> {
        self.0.borrow().contexts.clone()
    }
    /// Snapshot dismissed context surfaces.
    pub fn dismissed(&self) -> Vec<MenuSurfaceId> {
        self.0.borrow().dismissed.clone()
    }
    /// Simulate a native command selection.
    pub fn activate(&self, activation: MenuActivation) {
        self.0
            .borrow_mut()
            .events
            .push_back(MenuProviderEvent::Activated(activation));
    }
    /// Simulate a dismissal initiated by the operating system.
    pub fn os_dismiss(&self, surface: impl Into<MenuSurfaceId>, revision: NativeMenuRevision) {
        self.0
            .borrow_mut()
            .events
            .push_back(MenuProviderEvent::Dismissed {
                surface: surface.into(),
                revision,
            });
    }
    /// Number of times the test provider cleared the menu bar.
    pub fn menu_bar_clears(&self) -> usize {
        self.0.borrow().menu_bar_clears
    }
}

impl NativeMenuProvider for RecordingMenuProvider {
    fn sync_menu_bar(&mut self, revision: NativeMenuRevision, menu: &ProjectedMenu) {
        self.0.borrow_mut().bars.push((revision, menu.clone()));
    }
    fn show_context_menu(
        &mut self,
        revision: NativeMenuRevision,
        anchor_logical: [f32; 2],
        menu: &ProjectedMenu,
    ) -> bool {
        self.0
            .borrow_mut()
            .contexts
            .push((revision, anchor_logical, menu.clone()));
        true
    }
    fn dismiss_context_menu(&mut self, surface: MenuSurfaceId) {
        self.0.borrow_mut().dismissed.push(surface);
    }
    fn clear_menu_bar(&mut self) {
        self.0.borrow_mut().menu_bar_clears += 1;
    }
    fn drain_activations(&mut self) -> Vec<MenuActivation> {
        let mut queue = self.0.borrow_mut();
        let mut activations = Vec::new();
        let mut retained = VecDeque::new();
        for event in queue.events.drain(..) {
            match event {
                MenuProviderEvent::Activated(activation) => activations.push(activation),
                event => retained.push_back(event),
            }
        }
        queue.events = retained;
        activations
    }
    fn drain_events(&mut self) -> Vec<MenuProviderEvent> {
        self.0.borrow_mut().events.drain(..).collect()
    }
    fn drain_events_for(&mut self, revisions: &[NativeMenuRevision]) -> Vec<MenuProviderEvent> {
        let mut queue = self.0.borrow_mut();
        let mut selected = Vec::new();
        let mut retained = VecDeque::new();
        for event in queue.events.drain(..) {
            if revisions.contains(&event.revision()) {
                selected.push(event);
            } else {
                retained.push_back(event);
            }
        }
        queue.events = retained;
        selected
    }
}
