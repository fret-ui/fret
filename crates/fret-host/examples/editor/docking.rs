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
            .find(|tab| tab.item() == Some(item))
            .map(|tab| tab.tabs_node())
    };
    tab_group(first).is_some_and(|group| tab_group(second) == Some(group))
}

pub(super) struct DockWorkspace {
    pub dock: Dockspace,
    pub slots: PanelSlots,
    pub keys: ItemKeyMap,
    app_version: Option<u32>,
    reserved: std::collections::BTreeMap<ExternalKey, PaneId>,
}

impl DockWorkspace {
    pub fn open(snapshot: Option<&[u8]>, registry: &PanelRegistry) -> Result<Self> {
        let limits = PanelArchiveLimits::default();
        let mut app_version = None;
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
                let saved = DockDocument::from_json_slice(bytes)?;
                app_version = saved.app_version;
                let (layout, _) = saved.into_layout_with_policy(
                    &mut keys,
                    dockspace::UnknownKeyPolicy::Prune,
                    |key| {
                        panel_id(key.as_str()).is_some()
                            || matches!(
                                key.as_str(),
                                ACTIVE | PINNED | super::plugins::asset_dependencies::KEY
                            )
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
                if !registry
                    .plugins
                    .contains_key(super::plugins::asset_dependencies::KIND)
                {
                    tabs.push(keys.ensure_item(super::plugins::asset_dependencies::KEY));
                }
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
        let app_version = app_version.or(archive.layout().app_version);
        archive.layout().clone().into_layout(&mut keys, |_| true)?;
        let (dock, mut slots) =
            PanelDocument::import(archive, limits)?.restore(dock_policy(), |kind| {
                panel_id(kind).is_some()
                    || kind == "Inspector"
                    || registry.plugins.contains_key(kind)
            })?;
        if slots.item(&ExternalKey::from("scene")).is_none() {
            return Err("Scene must remain open".into());
        }
        slots.set_app_version(app_version);
        for item in dock.all_items() {
            let key = keys.key_of(item).ok_or("Missing panel key")?;
            let state = slots.state(item).ok_or("Missing panel state")?;
            if state.state_version() == 0
                && state.kind() == key.as_str()
                && state.opaque_state().is_empty()
            {
                let canonical = match key.as_str() {
                    ACTIVE | PINNED => Some("Inspector"),
                    super::plugins::asset_dependencies::KEY => {
                        Some(super::plugins::asset_dependencies::KIND)
                    }
                    name => registry
                        .plugins
                        .values()
                        .find(|p| p.key == name)
                        .map(|p| p.kind),
                };
                if let Some(kind) = canonical {
                    slots.register(item, key.clone(), PanelState::new(kind, 0, vec![])?)?;
                }
            }
            if panel_id(key.as_str()).is_none()
                && slots
                    .state(item)
                    .is_some_and(|s| !registry.supports(key, s))
            {
                slots.disable(item);
            }
        }
        Ok(Self {
            dock,
            slots,
            keys,
            app_version,
            reserved: Default::default(),
        })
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
            } else if name == super::plugins::asset_dependencies::KEY {
                PanelState::new(super::plugins::asset_dependencies::KIND, 0, vec![])?
            } else if let Some(plugin) = registry.plugins.values().find(|plugin| plugin.key == name)
            {
                PanelState::new(plugin.kind, 0, vec![])?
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
        slots.set_app_version(
            self.app_version
                .or(DockDocument::from_json_slice(json)?.app_version),
        );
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
        use super::panels::Content;
        let mut staged = Vec::new();
        let mut next = workspace.panels.next_id;
        let mut names = std::collections::HashSet::new();
        for item in self.dock.all_items() {
            let key = self.keys.key_of(item).ok_or("Missing panel key")?;
            if panel_id(key.as_str()).is_some() {
                continue;
            }
            let state = self.slots.state(item).ok_or("Missing panel state")?;
            let existing = workspace.panels.id(key.as_str());
            let enabled = workspace.panels.supports(key, state);
            if let Some(id) = existing
                && (!enabled
                    || !matches!(
                        workspace.panels.instances[&id].content,
                        Content::Placeholder(_)
                    ))
            {
                continue;
            }
            let id = existing
                .or_else(|| self.reserved.get(key).copied())
                .unwrap_or_else(|| {
                    let id = PaneId(next);
                    next += 1;
                    id
                });
            let (mut instance, mut ui) = workspace.panels.build(
                key.clone(),
                state,
                &workspace.panel_sources,
                &workspace.document,
                text,
            )?;
            instance.prepare(&mut ui, &workspace.document, &workspace.studio.catalog)?;
            if instance.plugin_kind.is_some() {
                ui.flush_with_mount_deltas(text, [&mut instance.mount], |_, _, _, _| {})?;
            }
            let mut descriptors = Vec::new();
            if let Some(kind) = instance.plugin_kind {
                let plugin = &workspace.panels.plugins[kind];
                let mut bindings = Vec::new();
                for command in &plugin.commands {
                    let name = if key.as_str() == plugin.key {
                        command.id.to_owned()
                    } else {
                        format!("workbench.{}.{}", id.0, command.id)
                    };
                    if !names.insert(name.clone())
                        || scene
                            .store
                            .action_interner()
                            .lookup(&name)
                            .is_some_and(|a| scene.tree.commands().get(a).is_some())
                    {
                        return Err("Duplicate workbench command".into());
                    }
                    let action = ui.store.action_interner_mut().intern(command.id);
                    let focus = workspace.studio.commands.focus_reader();
                    let available = command.available;
                    ui.tree.commands_mut().register(
                        fret_core::CommandDescriptor::new(action, command.label).with_availability(
                            move |_, _, _| available(focus.read().unwrap().clone(), id),
                        ),
                    );
                    if let Some(chord) = &command.shortcut {
                        bindings.push(fret_core::KeyBinding::new(chord.clone(), action));
                    }
                    descriptors.push((name, command));
                }
                super::palette::install_shortcuts(&mut ui, bindings);
            }
            staged.push((item, id, instance, ui, descriptors));
        }
        // Publish and validate the entire batch first. No slot, ID or placeholder changes
        // until every factory and descriptor has succeeded.
        let mut installed = Vec::new();
        for (_, id, _, _, descriptors) in &staged {
            installed.push(*id);
            for (name, command) in descriptors {
                if let Err(error) = workspace
                    .studio
                    .commands
                    .register_panel(scene, *id, command, name)
                {
                    for id in installed {
                        workspace.studio.commands.unregister(scene, id);
                    }
                    return Err(error);
                }
            }
        }
        let mut claimed = Vec::new();
        for (item, _, instance, _, _) in &staged {
            if matches!(instance.content, Content::Placeholder(_)) {
                continue;
            }
            let kind = instance.plugin_kind.unwrap_or("Inspector");
            if self.slots.reclaim(*item, kind).is_none() {
                for item in claimed {
                    self.slots.disable(item);
                }
                for id in installed {
                    workspace.studio.commands.unregister(scene, id);
                }
                return Err("Panel already claimed".into());
            }
            claimed.push(*item);
        }
        workspace.panels.next_id = next;
        let mut surfaces = Vec::new();
        for (item, id, instance, ui, _) in staged {
            if matches!(instance.content, Content::Placeholder(_)) {
                self.slots.disable(item);
            }
            self.reserved.remove(&instance.key);
            workspace.panels.instances.insert(id, instance);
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
                .with_dock_chrome(
                    Some(fret_host::session::DockChromeTheme::studio_dark()),
                    Default::default(),
                ),
            items,
        ))
    }

    pub fn disable(
        &mut self,
        workspace: &mut Workspace,
        scene: &mut HostedSurface,
        kind: &str,
    ) -> Result<()> {
        let mut saved = Vec::new();
        for (&id, panel) in &workspace.panels.instances {
            if panel.plugin_kind == Some(kind) {
                let item = self.slots.item(&panel.key).ok_or("Unknown plugin slot")?;
                saved.push((id, item, panel.key.clone(), panel.save()?));
            }
        }
        for (id, item, key, state) in saved {
            self.slots.register(item, key.clone(), state)?;
            self.slots.disable(item);
            self.reserved.insert(key, id);
            workspace.retire_focus(id);
            workspace.studio.commands.unregister(scene, id);
            workspace.panels.instances.remove(&id);
        }
        workspace.panels.plugins.remove(kind);
        Ok(())
    }

    pub fn toggle(
        &mut self,
        workspace: &mut Workspace,
        scene: &mut HostedSurface,
        text: &mut TextLayoutCache,
        commands: &mut Vec<super::HostCommand>,
    ) -> Result<()> {
        use super::plugins::asset_dependencies::KIND;
        let enabling = !workspace.panels.plugins.contains_key(KIND);
        if enabling {
            super::plugins::register(&mut workspace.panels)?;
        } else {
            self.disable(workspace, scene, KIND)?;
        }
        let surfaces = match self.mount(workspace, scene, text) {
            Ok(surfaces) => surfaces,
            Err(error) => {
                if enabling {
                    workspace.panels.plugins.remove(KIND);
                }
                return Err(error);
            }
        };
        for (id, ui) in surfaces {
            // Dock bindings retain the same SurfaceId. Swap in the host-owned slot
            // before its next frame or input, even if the tab is currently hidden.
            workspace.replacements.insert(id, ui);
            commands.push(super::HostCommand::Redraw(id));
        }
        commands.push(super::HostCommand::Redraw(super::SCENE));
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
