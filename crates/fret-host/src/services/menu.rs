//! Activations identify the root surface, including selections in submenus.

use fret_core::{
    CommandAvailability, MenuSurfaceId, MenuSurfaceKind, ProjectedMenu, ProjectedMenuItem,
};
use std::{cell::RefCell, fmt::Debug, rc::Rc};

/// Commands retain the interner identity of the projecting tree.
pub use fret_core::ActionId as CommandId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NativeMenuRevision(u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuSyncUpdate {
    Updated(NativeMenuRevision),
    Unchanged(NativeMenuRevision),
    InvalidSurface,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuActivation {
    surface: MenuSurfaceId,
    command: CommandId,
    revision: NativeMenuRevision,
}

impl MenuActivation {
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
    pub fn surface(&self) -> &str {
        &self.surface
    }
    pub fn command(&self) -> CommandId {
        self.command
    }
    pub fn revision(&self) -> NativeMenuRevision {
        self.revision
    }
}

pub trait NativeMenuProvider: Debug {
    fn sync_menu_bar(&mut self, revision: NativeMenuRevision, menu: &ProjectedMenu);
    fn show_context_menu(
        &mut self,
        revision: NativeMenuRevision,
        anchor_logical: [f32; 2],
        menu: &ProjectedMenu,
    ) -> bool;
    fn dismiss_context_menu(&mut self, surface: MenuSurfaceId);
    fn drain_activations(&mut self) -> Vec<MenuActivation>;
}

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
    fn drain_activations(&mut self) -> Vec<MenuActivation> {
        Vec::new()
    }
}

#[derive(Debug)]
struct LiveMenu {
    revision: NativeMenuRevision,
    projection: ProjectedMenu,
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

#[derive(Debug)]
pub struct NativeMenuBridge {
    provider: Box<dyn NativeMenuProvider>,
    generation: u64,
    bar: Option<LiveMenu>,
    context: Option<LiveMenu>,
}

impl Default for NativeMenuBridge {
    fn default() -> Self {
        Self::new(NullMenuProvider::default())
    }
}

impl NativeMenuBridge {
    pub fn new(provider: impl NativeMenuProvider + 'static) -> Self {
        Self {
            provider: Box::new(provider),
            generation: 0,
            bar: None,
            context: None,
        }
    }

    /// Replay the current projection for a newly attached provider.
    pub fn set_provider(&mut self, provider: impl NativeMenuProvider + 'static) {
        self.dismiss_context_menu();
        self.provider = Box::new(provider);
        if let Some(bar) = self.bar.take() {
            self.sync_menu_bar(&bar.projection);
        }
    }

    fn next_revision(&mut self) -> NativeMenuRevision {
        self.generation = self
            .generation
            .checked_add(1)
            .expect("menu revisions exhausted");
        NativeMenuRevision(self.generation)
    }

    pub fn sync_menu_bar(&mut self, menu: &ProjectedMenu) -> MenuSyncUpdate {
        if menu.kind() != Some(MenuSurfaceKind::MenuBar) {
            return MenuSyncUpdate::InvalidSurface;
        }
        if let Some(bar) = &self.bar
            && bar.projection == *menu
        {
            return MenuSyncUpdate::Unchanged(bar.revision);
        }
        let revision = self.next_revision();
        self.provider.sync_menu_bar(revision, menu);
        self.bar = Some(LiveMenu {
            revision,
            projection: menu.clone(),
        });
        MenuSyncUpdate::Updated(revision)
    }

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
        });
        Some(revision)
    }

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
        self.bar = None;
    }

    /// Preserve surface identity for clients that capture a distinct context-menu target.
    pub fn poll_selections(&mut self) -> Vec<MenuActivation> {
        let mut selections = self.provider.drain_activations();
        selections.retain(|event| {
            if self
                .context
                .as_ref()
                .is_some_and(|menu| menu.accepts(event))
            {
                self.dismiss_context_menu();
                return true;
            }
            self.bar.as_ref().is_some_and(|menu| menu.accepts(event))
        });
        selections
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
    }
}

#[derive(Debug, Default)]
struct MenuRecording {
    bars: Vec<(NativeMenuRevision, ProjectedMenu)>,
    contexts: Vec<(NativeMenuRevision, [f32; 2], ProjectedMenu)>,
    dismissed: Vec<MenuSurfaceId>,
    activations: Vec<MenuActivation>,
}

/// Clones observe the same recorded calls and feed the same callback queue.
#[derive(Debug, Default, Clone)]
pub struct RecordingMenuProvider(Rc<RefCell<MenuRecording>>);

impl RecordingMenuProvider {
    pub fn bars(&self) -> Vec<(NativeMenuRevision, ProjectedMenu)> {
        self.0.borrow().bars.clone()
    }
    pub fn contexts(&self) -> Vec<(NativeMenuRevision, [f32; 2], ProjectedMenu)> {
        self.0.borrow().contexts.clone()
    }
    pub fn dismissed(&self) -> Vec<MenuSurfaceId> {
        self.0.borrow().dismissed.clone()
    }
    pub fn activate(&self, activation: MenuActivation) {
        self.0.borrow_mut().activations.push(activation);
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
    fn drain_activations(&mut self) -> Vec<MenuActivation> {
        std::mem::take(&mut self.0.borrow_mut().activations)
    }
}
