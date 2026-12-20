use dockspace::ExternalKey;
use fret_core::{CommandAvailability, KeyChord, UiAction};
use fret_dockspace::PanelState;
use fret_inspector::{DocumentId, TargetId, asset::AssetCatalog};
use std::collections::BTreeMap;

use super::{
    CONSOLE, CONTROL_TAGS, DataStore, HistoryDirection, HostedSurface, InputEvent, InputResponse,
    MountedBlueprint, PREVIEW, SCENE, SurfaceId, TextLayoutCache, UiBlueprint, WorkbenchInspector,
    find,
    model::{AssetUse, DOCUMENT, Document, DocumentStore},
    mount_surface, set_label, studio,
};

pub type Result<T> = super::Result<T>;

pub const PINNED: &str = "inspector.pinned";
pub const ACTIVE: &str = "inspector.active";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentBinding {
    FollowActive,
    Pinned(DocumentId),
}

impl DocumentBinding {
    pub fn resolve(self, active: DocumentId) -> DocumentId {
        match self {
            Self::FollowActive => active,
            Self::Pinned(id) => id,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Scene,
    Outliner,
    Viewport,
    Inspector(DocumentBinding),
    Panel(SurfaceId),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CommandContext {
    pub surface: SurfaceId,
    pub instance: Option<fret_core::TreeId>,
    pub seat: fret_core::SeatId,
    pub targets: std::sync::Arc<[TargetId]>,
    pub focus: Focus,
    pub document: DocumentId,
}

#[derive(Clone)]
pub struct PanelCommand {
    pub id: &'static str,
    pub label: &'static str,
    pub category: &'static str,
    pub shortcut: Option<KeyChord>,
    pub available: fn(CommandContext, SurfaceId) -> CommandAvailability,
    /// Returns whether the command changed the panel's archived state.
    pub run: fn(&mut dyn PluginPanel) -> bool,
}

pub struct PanelContext<'a> {
    pub title: &'a str,
    pub assets: &'a [AssetUse],
    pub preview_mesh: &'a str,
    pub catalog: &'a AssetCatalog,
}

pub trait PluginPanel {
    fn publish(&self, context: PanelContext<'_>, store: &mut DataStore) -> Result<()>;
    fn action(&mut self, action: &str) -> bool;
    fn save(&self) -> Result<PanelState>;
}

pub struct Plugin {
    pub kind: &'static str,
    pub key: &'static str,
    pub title: &'static str,
    pub template: &'static str,
    pub source: &'static str,
    pub state_version: u32,
    pub factory: fn(Option<&PanelState>) -> Result<Box<dyn PluginPanel>>,
    pub commands: Vec<PanelCommand>,
}

impl Plugin {
    pub fn blueprint(&self) -> Result<UiBlueprint> {
        // Plugin panels display bounded per-asset metadata lists (e.g. a few reference slots).
        super::compile_module_with_allows(
            "panel.fret",
            &[("panel.fret", self.source)],
            CONTROL_TAGS,
            &["unbounded_scroll_for_loop"],
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Scene,
    Console,
    Preview,
    Instance,
}

pub(super) struct PanelSources {
    pub workbench: UiBlueprint,
    pub inspector: UiBlueprint,
}

pub struct PanelRegistry {
    core: BTreeMap<SurfaceId, Route>,
    archive_revision: u64,
    pub instances: BTreeMap<SurfaceId, Instance>,
    pub plugins: BTreeMap<&'static str, Plugin>,
    pub next_id: u64,
}

impl Default for PanelRegistry {
    fn default() -> Self {
        Self {
            archive_revision: 0,
            core: BTreeMap::from([
                (SCENE, Route::Scene),
                (CONSOLE, Route::Console),
                (PREVIEW, Route::Preview),
            ]),
            instances: BTreeMap::new(),
            plugins: BTreeMap::new(),
            next_id: 5,
        }
    }
}

impl PanelRegistry {
    pub fn archive_revision(&self) -> u64 {
        self.archive_revision
    }

    pub fn mark_archive_changed(&mut self) {
        self.archive_revision = self.archive_revision.wrapping_add(1);
    }

    pub fn register_plugin(&mut self, plugin: Plugin) -> Result<()> {
        let mut ids = std::collections::HashSet::new();
        if plugin.kind.trim().is_empty()
            || plugin.key.trim().is_empty()
            || ["scene", "console", "preview", "Inspector"].contains(&plugin.kind)
            || self.plugins.contains_key(plugin.kind)
            || [PINNED, ACTIVE, "scene", "console", "preview"].contains(&plugin.key)
            || self.plugins.values().any(|p| p.key == plugin.key)
            || plugin.commands.iter().any(|cmd| {
                cmd.id.trim().is_empty()
                    || cmd.id.starts_with("editor.")
                    || cmd.id.starts_with("fret.")
                    || cmd.id.starts_with("workbench.")
                    || !ids.insert(cmd.id)
                    || self
                        .plugins
                        .values()
                        .flat_map(|other| &other.commands)
                        .any(|existing| existing.id == cmd.id)
            })
        {
            return Err("Duplicate or invalid panel registration".into());
        }
        self.plugins.insert(plugin.kind, plugin);
        Ok(())
    }

    pub fn route(&self, id: SurfaceId) -> Option<Route> {
        self.core
            .get(&id)
            .copied()
            .or_else(|| self.instances.contains_key(&id).then_some(Route::Instance))
    }

    pub fn id(&self, key: &str) -> Option<SurfaceId> {
        self.instances
            .iter()
            .find_map(|(&id, panel)| (panel.key.as_str() == key).then_some(id))
    }

    pub fn supports(&self, key: &ExternalKey, state: &PanelState) -> bool {
        match state.kind() {
            "Inspector" => matches!(key.as_str(), ACTIVE | PINNED) && state.state_version() <= 2,
            kind => self
                .plugins
                .get(kind)
                .is_some_and(|p| state.state_version() <= p.state_version),
        }
    }

    pub fn build(
        &self,
        key: ExternalKey,
        state: &PanelState,
        sources: &PanelSources,
        docs: &DocumentStore,
        text: &mut TextLayoutCache,
    ) -> Result<(Instance, Box<HostedSurface>)> {
        let supported = self.supports(&key, state);
        let mut pinned_target = None;
        let plugin = self.plugins.get(state.kind()).filter(|_| supported);
        let (binding, title, template, blueprint) = match key.as_str() {
            PINNED | ACTIVE if supported && state.kind() == "Inspector" => {
                let (binding, pin) = decode_inspector(&key, state, docs)?;
                pinned_target = pin;
                (
                    binding,
                    if matches!(binding, DocumentBinding::Pinned(_)) {
                        "Pinned inspector"
                    } else {
                        "Active inspector"
                    }
                    .to_owned(),
                    "DetachedInspector",
                    sources.workbench.clone(),
                )
            }
            _ => match plugin {
                Some(plugin) => (
                    DocumentBinding::FollowActive,
                    plugin.title.to_owned(),
                    plugin.template,
                    plugin.blueprint()?,
                ),
                None => (
                    DocumentBinding::FollowActive,
                    format!("{} (Unavailable)", state.kind()),
                    "MissingPanel",
                    sources.workbench.clone(),
                ),
            },
        };
        let document = docs.get(binding.resolve(docs.targets.document));
        let mut store = DataStore::new();
        set_label(&mut store, "editor.panel_caption", &title);
        let (mut ui, mount) = mount_surface(blueprint, template, store, text)?;
        if plugin.is_none() {
            super::palette::install_shortcuts(&mut ui, []);
        }
        let content = if supported
            && state.kind() == "Inspector"
            && matches!(key.as_str(), PINNED | ACTIVE)
        {
            let slot = find(&ui, "panel-fields")?;
            // An unavailable document gets an empty controller until prepare can resolve it.
            let selection = document
                .map(|doc| inspector_targets(doc, binding, pinned_target))
                .unwrap_or_default();
            Content::Inspector(Box::new(WorkbenchInspector::new(
                &mut ui,
                slot,
                sources.inspector.clone(),
                document.unwrap_or(docs),
                &selection,
            )?))
        } else if let Some(plugin) = plugin {
            Content::Plugin((plugin.factory)(Some(state))?)
        } else {
            Content::Placeholder(state.clone())
        };
        Ok((
            Instance {
                plugin_kind: plugin.map(|p| p.kind),
                key,
                title,
                binding,
                mount,
                content,
                published: None,
                parked: None,
                pinned_target,
                tree: ui.tree.id(),
                status: Status::Ready,
            },
            ui,
        ))
    }
}

// v2 is a mode byte, followed for pins by two little-endian u64 stable IDs.
fn decode_inspector(
    key: &ExternalKey,
    state: &PanelState,
    docs: &DocumentStore,
) -> Result<(DocumentBinding, Option<TargetId>)> {
    match (state.state_version(), state.opaque_state()) {
        (0 | 1, []) if key.as_str() == PINNED => {
            let pin = docs
                .get(DOCUMENT)
                .and_then(|doc| doc.selection.first().copied());
            Ok((DocumentBinding::Pinned(DOCUMENT), pin))
        }
        (0 | 1, []) | (2, [0]) => Ok((DocumentBinding::FollowActive, None)),
        (2, [1, ids @ ..]) if ids.len() == 16 => {
            let document = DocumentId(u64::from_le_bytes(ids[..8].try_into()?));
            let target = TargetId(u64::from_le_bytes(ids[8..].try_into()?));
            Ok((DocumentBinding::Pinned(document), Some(target)))
        }
        (2, [2, doc @ ..]) if doc.len() == 8 => Ok((
            DocumentBinding::Pinned(DocumentId(u64::from_le_bytes(doc.try_into()?))),
            None,
        )),
        _ => Err("Invalid inspector payload".into()),
    }
}

fn inspector_targets(
    document: &Document,
    binding: DocumentBinding,
    pin: Option<TargetId>,
) -> Vec<TargetId> {
    match binding {
        DocumentBinding::Pinned(_) => pin.filter(|&id| document.live(id)).into_iter().collect(),
        DocumentBinding::FollowActive => document
            .selection
            .iter()
            .copied()
            .filter(|&id| document.live(id))
            .collect(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ready,
    DocumentUnavailable,
    TargetDeleted,
    NoSelection,
}

pub enum Content {
    Inspector(Box<WorkbenchInspector>),
    Plugin(Box<dyn PluginPanel>),
    Placeholder(PanelState),
}

pub struct Instance {
    pub tree: fret_core::TreeId,
    pub plugin_kind: Option<&'static str>,
    pub status: Status,
    pinned_target: Option<TargetId>,
    pub key: ExternalKey,
    pub title: String,
    pub binding: DocumentBinding,
    pub mount: MountedBlueprint,
    pub content: Content,
    published: Option<(DocumentId, u64, u64, (u64, u64))>,
    pub parked: Option<Box<HostedSurface>>,
}

impl Instance {
    pub fn focus(&self, id: SurfaceId) -> Focus {
        if self.status != Status::DocumentUnavailable
            && matches!(self.content, Content::Inspector(_))
        {
            Focus::Inspector(self.binding)
        } else {
            Focus::Panel(id)
        }
    }

    pub fn save(&self) -> Result<PanelState> {
        match &self.content {
            Content::Plugin(plugin) => plugin.save(),
            Content::Placeholder(state) => Ok(state.clone()),
            Content::Inspector(_) => {
                let bytes = match self.binding {
                    DocumentBinding::FollowActive => vec![0],
                    DocumentBinding::Pinned(doc) => {
                        // A legacy pin opened without a selection has no target to infer.
                        let mut bytes = vec![if self.pinned_target.is_some() { 1 } else { 2 }];
                        bytes.extend_from_slice(&doc.0.to_le_bytes());
                        if let Some(target) = self.pinned_target {
                            bytes.extend_from_slice(&target.0.to_le_bytes());
                        }
                        bytes
                    }
                };
                Ok(PanelState::new("Inspector", 2, bytes)?)
            }
        }
    }

    pub fn inspector(&mut self) -> Option<&mut WorkbenchInspector> {
        if let Content::Inspector(inspector) = &mut self.content {
            Some(inspector)
        } else {
            None
        }
    }

    pub fn mounts(&mut self) -> [Option<&mut MountedBlueprint>; 3] {
        let skin = match &mut self.content {
            Content::Inspector(inspector) => Some(inspector.skin_mount()),
            _ => None,
        };
        [Some(&mut self.mount), skin, None]
    }

    pub fn run(&mut self, callback: fn(&mut dyn PluginPanel) -> bool) -> bool {
        if let Content::Plugin(plugin) = &mut self.content {
            self.published = None;
            return callback(plugin.as_mut());
        }
        false
    }

    pub fn prepare(
        &mut self,
        ui: &mut HostedSurface,
        docs: &DocumentStore,
        catalog: &studio::Catalog,
    ) -> Result<()> {
        let id = self.binding.resolve(docs.targets.document);
        let Some(document) = docs.get(id) else {
            if self.status != Status::DocumentUnavailable {
                if let Content::Inspector(inspector) = &mut self.content {
                    inspector.retire(ui, docs)?;
                }
                self.status = Status::DocumentUnavailable;
                self.published = None;
                set_label(
                    &mut ui.store,
                    "editor.panel_caption",
                    "Document unavailable",
                );
                super::set_value(&mut ui.store, "editor.panel_unavailable", true.into());
            }
            return Ok(());
        };
        let version = (
            id,
            document.revision,
            document.selection_revision,
            catalog.stamp(),
        );
        if self.published == Some(version) {
            return Ok(());
        }
        match &mut self.content {
            Content::Inspector(inspector) => {
                let targets = inspector_targets(document, self.binding, self.pinned_target);
                let prefix = match self.binding {
                    DocumentBinding::Pinned(_) => "Pinned",
                    DocumentBinding::FollowActive => "Active",
                };
                self.status = if targets.is_empty() && self.binding == DocumentBinding::FollowActive
                {
                    Status::NoSelection
                } else if targets.is_empty() {
                    Status::TargetDeleted
                } else {
                    Status::Ready
                };
                let unavailable = self.status != Status::Ready;
                super::set_value(
                    &mut ui.store,
                    "editor.panel_unavailable",
                    unavailable.into(),
                );
                if unavailable {
                    set_label(
                        &mut ui.store,
                        "editor.panel_caption",
                        if self.status == Status::NoSelection {
                            "No selection"
                        } else {
                            "Inspected target deleted"
                        },
                    );
                    inspector.retire(ui, document)?;
                } else {
                    set_label(
                        &mut ui.store,
                        "editor.panel_caption",
                        format!("{prefix}: {}", document.title),
                    );
                    inspector.set_selection(ui, document, &targets)?;
                }
                inspector.publish_catalog(ui, catalog)?;
            }
            Content::Plugin(plugin) => plugin.publish(
                PanelContext {
                    title: document.title,
                    assets: &document.assets,
                    preview_mesh: &document.targets.preview.mesh,
                    catalog,
                },
                &mut ui.store,
            )?,
            Content::Placeholder(_) => {}
        }
        self.published = Some(version);
        Ok(())
    }

    pub fn actions(
        &mut self,
        ui: &mut HostedSurface,
        docs: &mut DocumentStore,
        event: Option<&InputEvent>,
        response: &mut InputResponse,
    ) -> Result<bool> {
        let id = self.binding.resolve(docs.targets.document);
        let actions = ui.take_published_actions();
        if self.status != Status::Ready {
            if matches!(self.binding, DocumentBinding::Pinned(_))
                && actions.iter().any(|item| {
                    item.is_deliverable_in(&ui.tree)
                        && matches!(&item.action, UiAction::Trigger { action, .. }
                            if ui.store.action_interner().resolve(*action) == Some("editor.panel_unpin"))
                })
            {
                self.binding = DocumentBinding::FollowActive;
                self.pinned_target = None;
                self.published = None;
                return Ok(true);
            }
            return Ok(false);
        }
        let Some(document) = docs.get_mut(id) else {
            return Ok(false);
        };
        // An input batch captured before a document switch belongs to the old binding.
        if self.published.is_none_or(|old| old.0 != id) {
            return Ok(false);
        }
        let mut changed = false;
        match &mut self.content {
            Content::Inspector(inspector) => {
                // Reject stale writes even if selection changed between prepare and dispatch.
                if self.binding == DocumentBinding::FollowActive
                    && !inspector.target_refs().iter().map(|r| r.target).eq(document
                        .selection
                        .iter()
                        .copied()
                        .filter(|&id| document.live(id)))
                {
                    inspector.retire(ui, document)?;
                    self.published = None;
                    return Ok(false);
                }
                if let Some(event) = event {
                    inspector.route_input(ui, event, response)?;
                }
                changed |= inspector.apply_color_events(ui, document)?;
                for item in actions {
                    let (applied, forwarded) = inspector.apply_action(ui, document, item)?;
                    changed |= applied;
                    if let Some(action) = forwarded
                        && let Some(direction) = HistoryDirection::from_action(&ui.store, &action)
                    {
                        inspector.cancel_color(ui)?;
                        changed |= document.replay(direction)?;
                    }
                }
            }
            Content::Plugin(_) => {
                for item in actions {
                    if let Some(direction) = HistoryDirection::from_action(&ui.store, &item.action)
                        && item.is_deliverable_in(&ui.tree)
                    {
                        changed |= document.replay(direction)?;
                    }
                }
            }
            Content::Placeholder(_) => {}
        }
        Ok(changed)
    }
}
