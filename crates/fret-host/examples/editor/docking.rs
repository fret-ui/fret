use super::{
    HostedSurface, TextLayoutCache, Workspace,
    panels::{ACTIVE, PINNED, PanelRegistry},
};
use dockspace::{
    ClosePolicy, DockDocument, DockLayout, DockNode, DockPolicy, DockRoot, DockSurface, Dockspace,
    ExternalKey, ItemId, ItemKeyMap, RootId, SolvedFloating, SurfaceId,
};
use fret_dockspace::{
    PanelArchive, PanelArchiveLimits, PanelDocument, PanelSlots, PanelState, SolvedSurface,
};
use fret_host::{AppHost, SurfaceId as PaneId};

use super::{CONSOLE, PREVIEW, Result, SCENE};

pub(super) const SURFACE: SurfaceId = SurfaceId::const_new::<1>();
const PANES: [(PaneId, &str, &str); 3] = [
    (SCENE, "scene", "Scene"),
    (CONSOLE, "console", "Console"),
    (PREVIEW, "preview", "Preview"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PaneItems {
    pub scene: ItemId,
    pub console: ItemId,
    pub preview: ItemId,
}

impl PaneItems {
    fn from_keys<E>(
        mut lookup: impl FnMut(&str) -> std::result::Result<ItemId, E>,
    ) -> std::result::Result<Self, E> {
        let [scene, console, preview] = PANES.map(|(_, key, _)| lookup(key));
        Ok(Self {
            scene: scene?,
            console: console?,
            preview: preview?,
        })
    }
}

#[cfg(test)]
pub(super) fn with_workspace(
    host: AppHost,
    snapshot: Option<&[u8]>,
) -> Result<(AppHost, PaneItems)> {
    let registry = PanelRegistry::default();
    let mut keys = ItemKeyMap::new();
    let tabs = PANES.map(|(_, key, _)| keys.ensure_item(key));
    let layout = DockLayout::new([DockSurface::new(
        SURFACE,
        DockRoot::new(RootId::const_new::<1>(), DockNode::central_tabs(tabs)),
    )])?;
    let initial = DockDocument::from_layout(&layout, &keys, None)?.to_json_bytes()?;
    DockWorkspace::open(Some(snapshot.unwrap_or(&initial)), &registry)?.install(host, &registry)
}

pub(super) fn read_document(json: &[u8]) -> Result<(Dockspace, ItemKeyMap)> {
    let text = std::str::from_utf8(json)?;
    let doc = DockDocument::from_json(text)?;
    let mut keys = ItemKeyMap::new();
    let (layout, _) = doc.into_layout(&mut keys, |_| true)?;
    Ok((Dockspace::from_layout(layout, dock_policy())?, keys))
}

fn dock_policy() -> DockPolicy {
    DockPolicy {
        allow_contained_floating: true,
        allow_multiview: true,
        close: ClosePolicy::Confirm,
        ..DockPolicy::default()
    }
}

fn panel_id(key: &str) -> Option<PaneId> {
    PANES
        .iter()
        .find_map(|&(id, name, _)| (name == key).then_some(id))
}

pub(super) fn pane_title(id: PaneId, dirty: bool) -> Option<&'static str> {
    match (id, dirty) {
        (SCENE, true) => Some("Scene *"),
        (PREVIEW, true) => Some("Preview *"),
        _ => PANES
            .iter()
            .find_map(|&(pane, _, title)| (pane == id).then_some(title)),
    }
}

pub(super) fn contained_frame(surface: &SolvedSurface, item: ItemId) -> Option<&SolvedFloating> {
    let pane = surface
        .layout()
        .all_panes()
        .find(|pane| pane.item == item)?;
    surface
        .layout()
        .contained
        .iter()
        .find(|frame| frame.root == pane.root)
}

pub(super) fn presented_floating(surface: &SolvedSurface, item: ItemId) -> Option<bool> {
    surface.placement(item)?;
    Some(contained_frame(surface, item).is_some())
}

pub(super) fn shares_tab_group(surface: &SolvedSurface, first: ItemId, second: ItemId) -> bool {
    let tab_group = |item| {
        surface
            .tabs()
            .iter()
            .find(|tab| tab.item == Some(item))
            .map(|tab| tab.tabs_node)
    };
    tab_group(first).is_some_and(|group| tab_group(second) == Some(group))
}

pub(super) struct DockWorkspace {
    pub dock: Dockspace,
    pub slots: PanelSlots,
    pub keys: ItemKeyMap,
}

impl DockWorkspace {
    pub fn open(snapshot: Option<&[u8]>, registry: &PanelRegistry) -> Result<Self> {
        let limits = PanelArchiveLimits::default();
        let archive = match snapshot {
            Some(bytes) if bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'[') => {
                let mut decoder = serde_json::Deserializer::from_slice(bytes);
                let archive = PanelArchive::decode(&mut decoder, limits)?;
                decoder.end()?;
                archive
            }
            Some(bytes) => {
                // Bare host layouts predate panel descriptors. Preserve the legacy
                // treatment of unbound names only during this one-time import.
                let mut keys = ItemKeyMap::new();
                let (layout, _) = DockDocument::from_json_slice(bytes)?.into_layout_with_policy(
                    &mut keys,
                    dockspace::UnknownKeyPolicy::Prune,
                    |key| {
                        panel_id(key.as_str()).is_some()
                            || matches!(key.as_str(), ACTIVE | PINNED)
                            || registry
                                .plugins
                                .values()
                                .any(|plugin| plugin.key == key.as_str())
                    },
                )?;
                let dock = Dockspace::from_layout(layout, dock_policy())?;
                Self::from_layout(&dock, &keys, registry)?
            }
            None => {
                let mut keys = ItemKeyMap::new();
                let mut tabs = PANES.map(|(_, key, _)| keys.ensure_item(key)).to_vec();
                tabs.extend([PINNED, ACTIVE].map(|key| keys.ensure_item(key)));
                tabs.extend(
                    registry
                        .plugins
                        .values()
                        .map(|plugin| keys.ensure_item(plugin.key)),
                );
                let layout = DockLayout::new([DockSurface::new(
                    SURFACE,
                    DockRoot::new(RootId::const_new::<1>(), DockNode::central_tabs(tabs)),
                )])?;
                Self::from_layout(
                    &Dockspace::from_layout(layout, DockPolicy::default())?,
                    &keys,
                    registry,
                )?
            }
        };
        let mut keys = ItemKeyMap::new();
        archive.layout().clone().into_layout(&mut keys, |_| true)?;
        let (dock, slots) =
            PanelDocument::import(archive, limits)?.restore(dock_policy(), |kind| {
                panel_id(kind).is_some()
                    || kind == "Inspector"
                    || registry.plugins.contains_key(kind)
            })?;
        if slots.item(&ExternalKey::from("scene")).is_none() {
            return Err("Scene must remain open".into());
        }
        Ok(Self { dock, slots, keys })
    }

    fn from_layout(
        dock: &Dockspace,
        keys: &ItemKeyMap,
        registry: &PanelRegistry,
    ) -> Result<PanelArchive> {
        let mut slots = PanelSlots::with_limits(PanelArchiveLimits::default());
        for item in dock.all_items() {
            let key = keys.key_of(item).ok_or("Missing panel key")?;
            let name = key.as_str();
            let state = if let Some(id) = registry.id(name) {
                registry.instances[&id].save()?
            } else if matches!(name, ACTIVE | PINNED) {
                PanelState::new("Inspector", 1, vec![])?
            } else if let Some(plugin) = registry.plugins.values().find(|plugin| plugin.key == name)
            {
                (plugin.factory)(None)?.save()?
            } else {
                PanelState::new(name, 0, vec![])?
            };
            slots.register(item, key.clone(), state)?;
        }
        Ok(slots.snapshot(dock)?.into_archive())
    }

    // Host snapshots carry the current dock tree. Rejoin state by durable key,
    // since the host can assign different ItemIds after a redock or restore.
    pub fn save_committed(&self, json: &[u8], registry: &PanelRegistry) -> Result<Vec<u8>> {
        let (dock, keys) = read_document(json)?;
        let mut slots = PanelSlots::with_limits(PanelArchiveLimits::default());
        for item in dock.all_items() {
            let key = keys.key_of(item).ok_or("Missing saved panel key")?;
            let state = if let Some(id) = registry.id(key.as_str()) {
                registry.instances[&id].save()?
            } else if let Some(saved) = self.slots.item(key).and_then(|old| self.slots.state(old)) {
                saved.clone()
            } else {
                PanelState::new(key.as_str(), 0, vec![])?
            };
            slots.register(item, key.clone(), state)?;
        }
        Ok(serde_json::to_vec(&slots.snapshot(&dock)?.into_archive())?)
    }

    pub fn mount(
        &mut self,
        workspace: &mut Workspace,
        scene: &mut HostedSurface,
        text: &mut TextLayoutCache,
    ) -> Result<Vec<(PaneId, Box<HostedSurface>)>> {
        let mut pending = std::collections::HashSet::new();
        for plugin in workspace.panels.plugins.values() {
            if let Some(id) = workspace.panels.id(plugin.key)
                && matches!(
                    workspace.panels.instances[&id].content,
                    super::panels::Content::Plugin(_)
                )
            {
                continue;
            }
            for command in &plugin.commands {
                if !pending.insert(command.id)
                    || scene
                        .store
                        .action_interner()
                        .lookup(command.id)
                        .is_some_and(|id| scene.tree.commands().get(id).is_some())
                {
                    return Err("Duplicate workbench command".into());
                }
            }
        }
        let mut surfaces = Vec::new();
        for item in self.dock.all_items() {
            let key = self.keys.key_of(item).ok_or("Missing panel key")?;
            if panel_id(key.as_str()).is_some() {
                continue;
            }
            let state = self.slots.state(item).ok_or("Missing panel state")?;
            let kind = state.kind().to_owned();
            let enabled =
                kind == "Inspector" || workspace.panels.plugins.contains_key(kind.as_str());
            if let Some(id) = workspace.panels.id(key.as_str())
                && !(enabled
                    && matches!(
                        workspace.panels.instances[&id].content,
                        super::panels::Content::Placeholder(_)
                    ))
            {
                continue;
            }
            let state = if enabled {
                self.slots
                    .reclaim(item, &kind)
                    .ok_or("Panel already claimed")?
            } else {
                self.slots.state(item).ok_or("Missing placeholder")?
            };
            let mounted = workspace.panels.mount(
                key.clone(),
                state,
                &workspace.panel_sources,
                &workspace.document,
                text,
            );
            let (id, mut ui) = match mounted {
                Ok(pair) => pair,
                Err(error) => {
                    self.slots.disable(item);
                    return Err(error);
                }
            };
            if let Some(plugin) = workspace.panels.plugins.get(kind.as_str()) {
                for command in &plugin.commands {
                    let action = ui.store.action_interner_mut().intern(command.id);
                    ui.tree
                        .commands_mut()
                        .register(fret_core::CommandDescriptor::new(action, command.label));
                    if let Some(chord) = &command.shortcut {
                        ui.tree
                            .keymap_mut()
                            .bind(fret_core::KeyBinding::new(chord.clone(), action));
                    }
                    workspace
                        .studio
                        .commands
                        .register_panel(scene, id, command)?;
                }
            }
            let instance = workspace.panels.instances.get_mut(&id).unwrap();
            instance.prepare(&mut ui, &workspace.document, &workspace.studio.catalog)?;
            surfaces.push((id, ui));
        }
        Ok(surfaces)
    }

    pub fn install(
        &mut self,
        host: AppHost,
        registry: &PanelRegistry,
    ) -> Result<(AppHost, PaneItems)> {
        let items = PaneItems::from_keys(|key| Ok::<_, String>(self.keys.ensure_item(key)))?;
        let mut bindings = Vec::new();
        for (item, key) in self.keys.iter() {
            let id = panel_id(key.as_str())
                .or_else(|| registry.id(key.as_str()))
                .ok_or("Unbound pane")?;
            bindings.push((item, id));
        }
        Ok((
            host.with_dockspace_document(self.dock.to_layout(), self.keys.clone(), bindings)
                .with_dock_chrome(None, Default::default()),
            items,
        ))
    }

    pub fn disable(
        &mut self,
        workspace: &mut Workspace,
        scene: &mut HostedSurface,
        kind: &str,
    ) -> Result<()> {
        let Some(plugin) = workspace.panels.plugins.get(kind) else {
            return Ok(());
        };
        if let Some(item) = self.slots.item(&ExternalKey::from(plugin.key)) {
            if let Some(id) = workspace.panels.id(plugin.key) {
                let panel = &workspace.panels.instances[&id];
                self.slots
                    .register(item, panel.key.clone(), panel.save()?)?;
                workspace.studio.commands.unregister(scene, id);
                workspace.panels.instances.remove(&id);
            }
            self.slots.disable(item);
        }
        workspace.panels.plugins.remove(kind);
        Ok(())
    }

    pub fn discard(&mut self, key: &ExternalKey) -> Result<()> {
        if let Some(item) = self.slots.item(key) {
            self.slots.discard(&mut self.dock, item)?;
            self.keys.unbind_item(item);
        }
        Ok(())
    }
}
