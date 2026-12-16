use dockspace::ExternalKey;
use fret_core::{CommandAvailability, KeyChord, UiAction};
use fret_dockspace::PanelState;
use fret_inspector::{DocumentId, TargetId, asset::AssetCatalog};
use std::collections::BTreeMap;

use super::{
    CONSOLE, CONTROL_TAGS, DataStore, HistoryDirection, HostedSurface, InputEvent, InputResponse,
    MountedBlueprint, PREVIEW, SCENE, SurfaceId, TextLayoutCache, UiBlueprint, WorkbenchInspector,
    compile_module, find,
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
    Outliner,
    Viewport,
    Inspector(DocumentBinding),
    Panel(SurfaceId),
}

#[derive(Clone, Copy)]
pub struct CommandContext {
    pub focus: Focus,
    pub document: DocumentId,
}

pub struct PanelCommand {
    pub id: &'static str,
    pub label: &'static str,
    pub category: &'static str,
    pub shortcut: Option<KeyChord>,
    pub available: fn(CommandContext, SurfaceId) -> CommandAvailability,
    pub run: fn(&mut dyn PluginPanel),
}

pub struct PanelContext<'a> {
    pub title: &'a str,
    pub assets: &'a [AssetUse],
    pub preview_mesh: &'a str,
    pub catalog: &'a AssetCatalog,
}

pub trait PluginPanel {
    fn publish(&self, context: PanelContext<'_>, store: &mut DataStore);
    fn action(&mut self, action: &str) -> bool;
    fn save(&self) -> Result<PanelState>;
}

pub struct Plugin {
    pub kind: &'static str,
    pub key: &'static str,
    pub title: &'static str,
    pub template: &'static str,
    pub source: &'static str,
    pub factory: fn(Option<&PanelState>) -> Result<Box<dyn PluginPanel>>,
    pub commands: Vec<PanelCommand>,
}

impl Plugin {
    pub fn blueprint(&self) -> Result<UiBlueprint> {
        compile_module("panel.fret", &[("panel.fret", self.source)], CONTROL_TAGS)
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
    pub instances: BTreeMap<SurfaceId, Instance>,
    pub plugins: BTreeMap<&'static str, Plugin>,
    next_id: u64,
}

impl Default for PanelRegistry {
    fn default() -> Self {
        Self {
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

    pub fn mount(
        &mut self,
        key: ExternalKey,
        state: &PanelState,
        sources: &PanelSources,
        docs: &DocumentStore,
        text: &mut TextLayoutCache,
    ) -> Result<(SurfaceId, Box<HostedSurface>)> {
        let previous = self.id(key.as_str());
        if let Some(id) = previous
            && !matches!(self.instances[&id].content, Content::Placeholder(_))
        {
            return Err("Duplicate panel instance".into());
        }
        let (binding, title, template, blueprint) = match key.as_str() {
            PINNED | ACTIVE if state.kind() == "Inspector" => {
                let binding = if key.as_str() == PINNED {
                    DocumentBinding::Pinned(DOCUMENT)
                } else {
                    DocumentBinding::FollowActive
                };
                (
                    binding,
                    if key.as_str() == PINNED {
                        "Pinned inspector"
                    } else {
                        "Active inspector"
                    }
                    .to_owned(),
                    "DetachedInspector",
                    sources.workbench.clone(),
                )
            }
            _ => match self.plugins.get(state.kind()) {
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
        let document = docs
            .get(binding.resolve(docs.targets.document))
            .ok_or("Panel document missing")?;
        let mut store = DataStore::new();
        set_label(&mut store, "editor.panel_caption", &title);
        let (mut ui, mount) = mount_surface(blueprint, template, store, text)?;
        let content = if state.kind() == "Inspector" && matches!(key.as_str(), PINNED | ACTIVE) {
            studio::register_history(&mut ui);
            let slot = find(&ui, "panel-fields")?;
            let selection = first_target(document);
            Content::Inspector(Box::new(WorkbenchInspector::new(
                &mut ui,
                slot,
                sources.inspector.clone(),
                document,
                &selection,
            )?))
        } else if let Some(plugin) = self.plugins.get(state.kind()) {
            Content::Plugin((plugin.factory)(Some(state))?)
        } else {
            Content::Placeholder(state.clone())
        };
        let id = previous.unwrap_or_else(|| {
            let id = SurfaceId(self.next_id);
            self.next_id += 1;
            id
        });
        self.instances.insert(
            id,
            Instance {
                key,
                title,
                binding,
                mount,
                content,
                published: None,
                parked: None,
            },
        );
        Ok((id, ui))
    }
}

fn first_target(document: &Document) -> Vec<TargetId> {
    document
        .targets
        .roots
        .first()
        .map(|&id| TargetId(id as u64))
        .into_iter()
        .collect()
}

pub enum Content {
    Inspector(Box<WorkbenchInspector>),
    Plugin(Box<dyn PluginPanel>),
    Placeholder(PanelState),
}

pub struct Instance {
    pub key: ExternalKey,
    pub title: String,
    pub binding: DocumentBinding,
    pub mount: MountedBlueprint,
    pub content: Content,
    published: Option<(DocumentId, u64, u64)>,
    pub parked: Option<Box<HostedSurface>>,
}

impl Instance {
    pub fn focus(&self, id: SurfaceId) -> Focus {
        if matches!(self.content, Content::Inspector(_)) {
            Focus::Inspector(self.binding)
        } else {
            Focus::Panel(id)
        }
    }

    pub fn save(&self) -> Result<PanelState> {
        match &self.content {
            Content::Plugin(plugin) => plugin.save(),
            Content::Placeholder(state) => Ok(state.clone()),
            Content::Inspector(_) => Ok(PanelState::new("Inspector", 1, Vec::new())?),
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

    pub fn run(&mut self, callback: fn(&mut dyn PluginPanel)) {
        if let Content::Plugin(plugin) = &mut self.content {
            callback(plugin.as_mut());
            self.published = None;
        }
    }

    pub fn prepare(
        &mut self,
        ui: &mut HostedSurface,
        docs: &DocumentStore,
        catalog: &AssetCatalog,
    ) -> Result<()> {
        let id = self.binding.resolve(docs.targets.document);
        let document = docs.get(id).ok_or("Document unavailable")?;
        let version = (id, document.revision, catalog.revision());
        if self.published == Some(version) {
            return Ok(());
        }
        match &mut self.content {
            Content::Inspector(inspector) => {
                if self.published.is_none_or(|old| old.0 != id) {
                    let prefix = match self.binding {
                        DocumentBinding::Pinned(_) => "Pinned",
                        DocumentBinding::FollowActive => "Active",
                    };
                    set_label(
                        &mut ui.store,
                        "editor.panel_caption",
                        format!("{prefix}: {}", document.title),
                    );
                    inspector.set_selection(ui, document, &first_target(document))?;
                } else {
                    inspector.refresh(ui, document)?;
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
            ),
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
        let document = docs.get_mut(id).ok_or("Document unavailable")?;
        let actions = ui.take_published_actions();
        // An input batch captured before a document switch belongs to the old binding.
        if self.published.is_none_or(|old| old.0 != id) {
            return Ok(false);
        }
        let mut changed = false;
        match &mut self.content {
            Content::Inspector(inspector) => {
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
            Content::Plugin(plugin) => {
                for item in actions {
                    if item.is_deliverable_in(&ui.tree)
                        && let UiAction::Trigger { action, .. } = item.action
                        && let Some(name) = ui.store.action_interner().resolve(action)
                    {
                        changed |= plugin.action(name);
                    }
                }
                if changed {
                    self.published = None;
                }
            }
            Content::Placeholder(_) => {}
        }
        Ok(changed)
    }
}
