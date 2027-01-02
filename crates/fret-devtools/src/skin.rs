use std::{iter::successors, sync::Arc};

use fret_base::BaseRuntime;
use fret_core::{
    NodeId, OccupantId, PathId, UiTree,
    layout::Overflow,
    semantics::{SemanticsFlags, SemanticsNode},
};
use fret_data::{
    DataStore, UiValue, ValueKind,
    patch::{CompiledModule, CustomTagSpec, EnvironmentScope, MountOptions},
    runtime::MountedBundle,
    schema::{PartPlacement, PartSpec, PropSpec, PropType},
};
use fret_render::Color;
use smol_str::SmolStr;

use crate::{DevToolsError, DevToolsView};

const PANEL: &str = "devtools_panel";
const ROW: &str = "devtools_element";
const ELEMENTS: &str = "elements";
const ELEMENT_ROWS: &str = "element_rows";
const ACCESSIBILITY_DETAILS: &str = "accessibility_details";
const STYLE: &str = "style";
const STORE: &str = "store";
const EVENTS: &str = "events";
const PERF: &str = "perf";
const PERF_PLOT: &str = "perf_plot";
const ITEM: &str = "item";

const fn one(name: &'static str) -> PartSpec {
    PartSpec::required(name).with_max_count(1)
}

const PANEL_PARTS: &[PartSpec] = &[
    one(ELEMENTS),
    one(ELEMENT_ROWS).with_placement(PartPlacement::DescendantOf(ELEMENTS)),
    PartSpec::optional(ACCESSIBILITY_DETAILS)
        .with_max_count(1)
        .with_placement(PartPlacement::DescendantOf(ELEMENTS)),
    one(STYLE),
    one(STORE),
    one(EVENTS),
    one(PERF),
    one(PERF_PLOT).with_placement(PartPlacement::DescendantOf(PERF)),
];

pub(crate) const MARGIN_COLOR: &str = "margin_color";
pub(crate) const BORDER_COLOR: &str = "box_border_color";
pub(crate) const PADDING_COLOR: &str = "padding_color";
pub(crate) const CONTENT_COLOR: &str = "content_color";
pub(crate) const CLIP_COLOR: &str = "clip_color";
pub(crate) const DIRTY_COLOR: &str = "dirty_color";
pub(crate) const BATCH_COLOR: &str = "batch_color";
pub(crate) const CPU_COLOR: &str = "cpu_color";
pub(crate) const GPU_COLOR: &str = "gpu_color";
pub(crate) const ROW_TEMPLATE: &str = "row_template";

const PALETTE: &[PropSpec] = &[
    PropSpec::new(MARGIN_COLOR, PropType::Color),
    PropSpec::new(BORDER_COLOR, PropType::Color),
    PropSpec::new(PADDING_COLOR, PropType::Color),
    PropSpec::new(CONTENT_COLOR, PropType::Color),
    PropSpec::new(CLIP_COLOR, PropType::Color),
    PropSpec::new(DIRTY_COLOR, PropType::Color),
    PropSpec::new(BATCH_COLOR, PropType::Color),
    PropSpec::new(CPU_COLOR, PropType::Color),
    PropSpec::new(GPU_COLOR, PropType::Color),
    PropSpec::new(ROW_TEMPLATE, PropType::Text),
];

/// Semantic part bindings for a caller-owned panel and its element rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DevToolsParts {
    pub(crate) panel: NodeId,
    pub(crate) elements: NodeId,
    pub(crate) element_rows: NodeId,
    pub(crate) style: NodeId,
    pub(crate) store: NodeId,
    pub(crate) events: NodeId,
    pub(crate) perf: NodeId,
    pub(crate) perf_plot: NodeId,
}

impl DevToolsParts {
    /// Root node of the diagnostic panel.
    pub const fn panel(&self) -> NodeId {
        self.panel
    }

    /// Pane containing the inspected hierarchy and selection details.
    pub const fn elements(&self) -> NodeId {
        self.elements
    }

    /// Host slot receiving the virtualized element rows.
    pub const fn element_rows(&self) -> NodeId {
        self.element_rows
    }

    /// Pane presenting style diagnostics for the current selection.
    pub const fn style(&self) -> NodeId {
        self.style
    }

    /// Pane presenting reactive paths and the store editor.
    pub const fn store(&self) -> NodeId {
        self.store
    }

    /// Pane presenting event history and routing diagnostics.
    pub const fn events(&self) -> NodeId {
        self.events
    }

    /// Pane presenting frame measurements and renderer statistics.
    pub const fn perf(&self) -> NodeId {
        self.perf
    }

    /// Canvas node used to draw the performance plot.
    pub const fn perf_plot(&self) -> NodeId {
        self.perf_plot
    }

    /// Register these descriptors when compiling a diagnostic skin.
    pub const TAGS: &'static [CustomTagSpec] = &[
        CustomTagSpec::new(PANEL, &[])
            .with_parts(PANEL_PARTS)
            .with_properties(PALETTE),
        CustomTagSpec::new(ROW, &[]).with_parts(&[one(ITEM)]),
    ];

    fn read(tree: &UiTree, mount: &MountedBundle) -> Result<Self, DevToolsError> {
        let panel = controller(mount, PANEL)?;
        let part = |name| part(tree, mount, panel, name)?.ok_or(DevToolsError::MissingPart(name));
        let parts = Self {
            panel,
            elements: part(ELEMENTS)?,
            element_rows: part(ELEMENT_ROWS)?,
            style: part(STYLE)?,
            store: part(STORE)?,
            events: part(EVENTS)?,
            perf: part(PERF)?,
            perf_plot: part(PERF_PLOT)?,
        };
        let viewport = parts.element_viewport(tree)?;
        if mount.tag(parts.element_rows) != Some("host_slot")
            || mount.tag(viewport) != Some("scroll_view")
        {
            return Err(DevToolsError::ElementsHostSlot);
        }
        let panes = DevToolsView::ALL.map(|view| parts.pane(view));
        if panes.into_iter().any(|pane| {
            successors(tree.parent(pane), |&node| tree.parent(node))
                .any(|parent| panes.contains(&parent))
        }) {
            return Err(DevToolsError::NestedPane);
        }
        Ok(parts)
    }

    pub(crate) fn element_viewport(self, tree: &UiTree) -> Result<NodeId, DevToolsError> {
        tree.parent(self.element_rows)
            .filter(|&node| {
                tree.style(node)
                    .is_some_and(|style| style.overflow_y == Overflow::Scroll && style.scrolls())
            })
            .ok_or(DevToolsError::ElementsHostSlot)
    }

    /// Resolves a view to its mounted pane root.
    pub fn pane(self, view: DevToolsView) -> NodeId {
        match view {
            DevToolsView::Elements => self.elements,
            DevToolsView::Style => self.style,
            DevToolsView::Store => self.store,
            DevToolsView::Events => self.events,
            DevToolsView::Perf => self.perf,
        }
    }
}

pub(crate) fn validate_row(tree: &UiTree, mount: &MountedBundle) -> Result<(), DevToolsError> {
    let root = controller(mount, ROW)?;
    part(tree, mount, root, ITEM)?
        .map(drop)
        .ok_or(DevToolsError::MissingPart(ITEM))
}

fn controller(mount: &MountedBundle, tag: &'static str) -> Result<NodeId, DevToolsError> {
    unique(
        mount
            .live_nodes()
            .filter(|&node| mount.tag(node) == Some(tag)),
        tag,
    )?
    .ok_or(DevToolsError::MissingPart(tag))
}

fn part(
    tree: &UiTree,
    mount: &MountedBundle,
    controller: NodeId,
    name: &'static str,
) -> Result<Option<NodeId>, DevToolsError> {
    unique(
        mount.live_nodes().filter(|&node| {
            mount.part(node) == Some(name)
                && successors(tree.parent(node), |&parent| tree.parent(parent))
                    .any(|parent| parent == controller)
        }),
        name,
    )
}

fn unique(
    mut nodes: impl Iterator<Item = NodeId>,
    name: &'static str,
) -> Result<Option<NodeId>, DevToolsError> {
    let first = nodes.next();
    if nodes.next().is_some() {
        return Err(DevToolsError::DuplicatePart(name));
    }
    Ok(first)
}

/// A panel and fixed-height element rows. Bare row names resolve at the `devtools_panel` declaration.
/// Direct entry names and qualified row-pool names such as `@fret_ui/studio::DevToolsElementPoolRow`
/// are also accepted.
#[derive(Debug, Clone)]
pub struct DevToolsSkin {
    pub(crate) module: Arc<CompiledModule>,
    pub(crate) panel: SmolStr,
    pub(crate) element_row: SmolStr,
    pub(crate) row_height: f32,
    pub(crate) row_capacity: usize,
}

impl DevToolsSkin {
    /// Pairs the panel and row entries with a row height in logical pixels and a slot limit.
    pub fn new(
        module: Arc<CompiledModule>,
        panel: impl Into<SmolStr>,
        element_row: impl Into<SmolStr>,
        row_height: f32,
        row_capacity: usize,
    ) -> Self {
        Self {
            module,
            panel: panel.into(),
            element_row: element_row.into(),
            row_height,
            row_capacity,
        }
    }
}

pub(crate) struct Ports {
    pub elements: PathId,
    pub element_query: PathId,
    pub style: PathId,
    pub store: PathId,
    pub store_query: PathId,
    pub store_draft: PathId,
    pub events: PathId,
    pub perf: PathId,
    pub view: PathId,
}

impl Ports {
    fn read(
        mount: &MountedBundle,
        store: &DataStore,
        mounting: bool,
    ) -> Result<Self, DevToolsError> {
        let path = |name, initial| {
            mount
                .state_path(None, name)
                .filter(|&path| {
                    store
                        .inspect_path(path)
                        .is_some_and(|inspection| inspection.writable())
                        && store.public_value(path).is_some_and(|value| {
                            let kind = ValueKind::from(value);
                            kind == initial
                                || !mounting
                                    && initial == ValueKind::Null
                                    && kind == ValueKind::Object
                        })
                })
                .ok_or(DevToolsError::InvalidPort(name))
        };
        Ok(Self {
            elements: path("elements", ValueKind::Null)?,
            element_query: path("element_query", ValueKind::Str)?,
            style: path("style", ValueKind::Null)?,
            store: path("store_model", ValueKind::Null)?,
            store_query: path("store_query", ValueKind::Str)?,
            store_draft: path("store_draft", ValueKind::Str)?,
            events: path("events", ValueKind::Null)?,
            perf: path("perf", ValueKind::Null)?,
            view: path("view", ValueKind::Str)?,
        })
    }

    pub fn model(&self, view: DevToolsView) -> PathId {
        match view {
            DevToolsView::Elements => self.elements,
            DevToolsView::Style => self.style,
            DevToolsView::Store => self.store,
            DevToolsView::Events => self.events,
            DevToolsView::Perf => self.perf,
        }
    }
}

pub(crate) struct Panel {
    pub mount: MountedBundle,
    pub controls: BaseRuntime,
    pub parts: DevToolsParts,
    pub ports: Ports,
    pub accessibility_details: Option<NodeId>,
    pub excluded_prefix: SmolStr,
}

impl Panel {
    pub fn mount(
        tree: &mut UiTree,
        store: &mut DataStore,
        parent: NodeId,
        skin: &DevToolsSkin,
    ) -> Result<Self, DevToolsError> {
        if tree.kind(parent).is_none() {
            return Err(fret_core::TreeError::MissingNode.into());
        }
        let surface = successors(Some(parent), |&node| tree.parent(node))
            .find_map(|node| tree.layer_surface(node))
            .or_else(|| successors(Some(parent), |&node| tree.parent(node)).last())
            .unwrap_or(parent);
        let mut mount = skin.module.mount(
            tree,
            store,
            &skin.panel,
            MountOptions::default().with(|options| {
                options.environment = EnvironmentScope::Shared(surface);
                options.track_changes = true;
            }),
        )?;
        let mut controls = BaseRuntime::default();
        let result = (|| {
            let parts = DevToolsParts::read(tree, &mount)?;
            let accessibility_details = part(tree, &mount, parts.panel, ACCESSIBILITY_DETAILS)?;
            let ports = Ports::read(&mount, store, true)?;
            let root = mount.root();
            tree.node_mut(root)?
                .set_semantics(Some(SemanticsNode::default().with(|semantics| {
                    semantics.flags = SemanticsFlags::DEBUG_OVERLAY;
                })))?;
            tree.append_child(parent, root)?;
            controls.attach(tree, store, &mount)?;
            Ok((parts, ports, accessibility_details))
        })();
        match result {
            Ok((parts, ports, accessibility_details)) => {
                let excluded_prefix = fret_data::HostBindableMount::mount_id(&mount).qualify("");
                Ok(Self {
                    mount,
                    controls,
                    parts,
                    ports,
                    accessibility_details,
                    excluded_prefix,
                })
            }
            Err(error) => {
                controls.unmount(tree, store, &mut mount);
                Err(error)
            }
        }
    }

    pub fn register_occupants(&self, tree: &UiTree, mut register: impl FnMut(OccupantId)) {
        register_subtree_occupants(tree, self.mount.root(), &mut register);
    }

    pub fn unmount(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        self.controls.unmount(tree, store, &mut self.mount);
    }

    pub fn flush(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mut on_panel_occupant: impl FnMut(OccupantId),
    ) -> Result<(), DevToolsError> {
        let mut parts_changed = false;
        self.controls.flush_with_mount_deltas(
            tree,
            store,
            &mut self.mount,
            |tree, _, _, delta| {
                parts_changed |= !delta.spawned.is_empty()
                    || !delta.removed.is_empty()
                    || !delta.parts_changed.is_empty();
                for &node in &delta.spawned {
                    register_subtree_occupants(tree, node, &mut on_panel_occupant);
                }
            },
        )?;
        if parts_changed {
            self.accessibility_details =
                part(tree, &self.mount, self.parts.panel, ACCESSIBILITY_DETAILS)?;
        }
        if self.mount.state_path(None, "view") != Some(self.ports.view) {
            self.ports = Ports::read(&self.mount, store, false)?;
        }
        Ok(())
    }

    pub fn set_view(&self, tree: &mut UiTree, store: &mut DataStore, view: DevToolsView) {
        for pane in DevToolsView::ALL {
            tree.set_control_hidden(self.parts.pane(pane), pane != view);
            if pane != view {
                let _ = store.set(self.ports.model(pane), UiValue::Null);
            }
        }
        let _ = store.set(self.ports.view, view.name().into());
    }

    pub fn tint(&self, tree: &UiTree, store: &DataStore, property: &str) -> Option<Color> {
        self.mount
            .style_trace(tree, store, self.parts.panel)?
            .find(|(name, ..)| *name == property)?
            .1?
            .as_color()
    }
}

pub(crate) fn register_subtree_occupants(
    tree: &UiTree,
    root: NodeId,
    register: &mut impl FnMut(OccupantId),
) {
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if let Some(occupant) = tree.occupant_id(node) {
            register(occupant);
        }
        pending.extend(tree.children(node).iter().copied());
    }
}

pub(crate) fn object<const N: usize>(fields: [(&'static str, UiValue); N]) -> UiValue {
    UiValue::Object(Arc::new(
        fields
            .into_iter()
            .map(|(name, value)| (name.into(), value))
            .collect(),
    ))
}

pub(crate) fn list(items: impl IntoIterator<Item = UiValue>) -> UiValue {
    UiValue::List(items.into_iter().collect::<Vec<_>>().into())
}

pub(crate) fn count(value: impl TryInto<i64>) -> UiValue {
    UiValue::I64(value.try_into().unwrap_or(i64::MAX))
}
