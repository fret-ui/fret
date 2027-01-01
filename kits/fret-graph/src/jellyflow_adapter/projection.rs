use fret_core::{PseudoState, semantics::SemanticsRole};
use fret_data::{patch::CustomTagSpec, schema::ProjectionSpec};

pub(super) const ROOT_PROJECTION: &[ProjectionSpec] = &[ProjectionSpec {
    part: None,
    role: SemanticsRole::Group,
    pseudo_states: PseudoState::empty(),
    state_attrs: &[
        "data-graph-lod",
        "data-graph-selection",
        "data-graph-port-hover",
        "data-graph-connection",
        "data-graph-active-descendant",
        "data-graph-active-port",
    ],
}];

/// Register alongside `fret_base::CONTROL_TAGS` before compiling and attaching a mount.
pub const GRAPH_CANVAS_TAG: CustomTagSpec = CustomTagSpec::new("graph_canvas", &[])
    .with_parts(&[])
    .with_control_metadata(&[], ROOT_PROJECTION)
    .with_projected_contract("fret-graph", 1);

use super::JellyflowFretBridge;
use fret_base::{ControlProjector, MountedParts, Projection};
use fret_core::{NodeId, UiTree};
use fret_data::{
    DataStore, PathId, PathOrigin, UiValue, patch::InstanceId, runtime::MountedBundle,
    store::StoreId,
};
use jellyflow::{CanvasPoint, ConnectionRejection, PathCommand};
use jellyflow::{ConnectionDecision, ConnectionEndpoint, EdgeAnchor, NodeLod};
use smol_str::format_smolstr;
use std::borrow::Cow;

type Socket = (u64, u64);
fn socket(endpoint: ConnectionEndpoint) -> Option<Socket> {
    let EdgeAnchor::Port(port) = endpoint.anchor else {
        return None;
    };
    Some((key(endpoint.node.as_u128()), key(port.as_u128())))
}
// Studio's v1 schema uses u64 keys. Preserve database IDs and fold UUID halves.
fn key(value: u128) -> u64 {
    value as u64 ^ (value >> 64) as u64
}

#[derive(Debug, Clone, PartialEq)]
struct Preview<'a> {
    state: &'static str,
    fixed: Socket,
    target: Option<Socket>,
    replacing: Option<u64>,
    reason: Option<Cow<'a, ConnectionRejection>>,
    cubic: Option<[CanvasPoint; 4]>,
}

/// Read-only Studio GraphViewState. Names borrow the document, even for long titles.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphProjection<'a> {
    lod: NodeLod,
    zoom: f32,
    count: usize,
    active: Option<u64>,
    name: Option<Cow<'a, str>>,
    port: Option<Socket>,
    port_name: Option<Cow<'a, str>>,
    hover: Option<Socket>,
    preview: Option<Preview<'a>>,
}
impl Default for GraphProjection<'_> {
    fn default() -> Self {
        Self {
            lod: NodeLod::Full,
            zoom: 1.,
            count: 0,
            active: None,
            name: None,
            port: None,
            port_name: None,
            hover: None,
            preview: None,
        }
    }
}
impl<'a> GraphProjection<'a> {
    /// Reads the current read-only Studio view projection from a completed frame.
    pub fn read<N: Clone, E: Clone + Default, P: Clone>(
        bridge: &'a JellyflowFretBridge<N, E, P>,
    ) -> Option<Self> {
        let frame = bridge.frame()?;
        let graph = bridge.store.graph();
        let selection = bridge.engine.view().selection();
        let wire = frame.presentation.connection_preview.as_ref();
        let hover = frame
            .presentation
            .hovered_port
            .and_then(|id| graph.ports.get(&id));
        let port = wire.and_then(|w| match w.from.anchor {
            EdgeAnchor::Port(id) => graph.ports.get(&id),
            _ => None,
        });
        let active = port
            .map(|p| p.node)
            .or_else(|| selection.nodes.first().copied());
        let preview = wire.and_then(|w| {
            let (state, reason) = match &w.target {
                Some((_, ConnectionDecision::Rejected(r))) => ("rejected", Some(Cow::Borrowed(r))),
                Some(_) => ("valid", None),
                None => ("dragging", None),
            };
            Some(Preview {
                state,
                fixed: socket(w.from)?,
                target: w.target.as_ref().and_then(|(e, _)| socket(*e)),
                replacing: w.reconnecting_edge.map(|id| key(id.as_u128())),
                reason,
                cubic: w
                    .path
                    .as_ref()
                    .and_then(|path| match path.commands.as_slice() {
                        [
                            PathCommand::MoveTo(a),
                            PathCommand::CubicTo {
                                control1,
                                control2,
                                to,
                            },
                        ] => Some([*a, *control1, *control2, *to]),
                        _ => None,
                    }),
            })
        });
        Some(Self {
            lod: frame.lod,
            zoom: frame.viewport.zoom,
            count: selection.nodes.len()
                + selection.edges.len()
                + selection.structural_branches.len(),
            active: active.map(|id| key(id.as_u128())),
            name: active.and_then(|id| bridge.title(id)).map(Into::into),
            port: port.map(|p| (key(p.node.as_u128()), key(p.id.as_u128()))),
            port_name: port.map(|p| p.key.as_str().into()),
            hover: hover.map(|p| (key(p.node.as_u128()), key(p.id.as_u128()))),
            preview,
        })
    }
    /// Current level-of-detail label (`"full"`, `"compact"`, or `"overview"`).
    pub fn lod(&self) -> &'static str {
        match self.lod {
            NodeLod::Full => "full",
            NodeLod::Compact => "compact",
            NodeLod::Overview => "overview",
        }
    }
    /// Total number of selected nodes, edges, and structural branches.
    pub fn selection_count(&self) -> usize {
        self.count
    }
    /// Active connection preview state (`"dragging"`, `"valid"`, or `"rejected"`), if any.
    pub fn connection_state(&self) -> Option<&'static str> {
        self.preview.as_ref().map(|p| p.state)
    }
    /// Serializes this projection into a Studio-compatible [`UiValue`] map.
    pub fn to_value(&self) -> UiValue {
        let port =
            |(node, port)| object([("node", UiValue::U64(node)), ("port", UiValue::U64(port))]);
        let preview = self.preview.as_ref().map(|p| {
            object([
                ("state", p.state.into()),
                ("fixed", port(p.fixed)),
                ("target", p.target.map_or(UiValue::Null, port)),
                ("replacing", p.replacing.map_or(UiValue::Null, UiValue::U64)),
                (
                    "reason",
                    p.reason
                        .as_deref()
                        .map_or(UiValue::Null, |r| r.to_string().into()),
                ),
                (
                    "cubic",
                    UiValue::List(
                        p.cubic
                            .map(|curve| {
                                curve
                                    .map(|p| {
                                        UiValue::List(
                                            [UiValue::F64(p.x.into()), UiValue::F64(p.y.into())]
                                                .into(),
                                        )
                                    })
                                    .into()
                            })
                            .unwrap_or_default(),
                    ),
                ),
            ])
        });
        object([
            ("lod", self.lod().into()),
            ("zoom", UiValue::F64(self.zoom.into())),
            ("selection_count", UiValue::U64(self.count as u64)),
            (
                "active_descendant",
                self.active.map_or(UiValue::Null, UiValue::U64),
            ),
            (
                "active_descendant_name",
                self.name.as_deref().map_or(UiValue::Null, UiValue::from),
            ),
            ("active_port", self.port.map_or(UiValue::Null, port)),
            (
                "active_port_name",
                self.port_name
                    .as_deref()
                    .map_or(UiValue::Null, UiValue::from),
            ),
            ("hovered_port", self.hover.map_or(UiValue::Null, port)),
            ("preview", preview.unwrap_or(UiValue::Null)),
        ])
    }
    fn attributes(&self) -> Projection {
        let mut p = Projection::default();
        p.attr("data-graph-lod", self.lod());
        if self.count != 0 {
            p.attr("data-graph-selection", "true");
        }
        if self.hover.is_some() {
            p.attr("data-graph-port-hover", "true");
        }
        if let Some(state) = self.connection_state() {
            p.attr("data-graph-connection", state);
        }
        if let Some(id) = self.active {
            p.attr("data-graph-active-descendant", format_smolstr!("{id}"));
        }
        if let Some((node, id)) = self.port {
            p.attr("data-graph-active-port", format_smolstr!("{node}:{id}"));
        }
        p.semantics.description = match (&self.name, &self.port_name) {
            (Some(n), Some(port)) => Some(format_smolstr!("Active node: {n}. Active port: {port}")),
            (Some(n), _) => Some(format_smolstr!("Active node: {n}")),
            (_, Some(port)) => Some(format_smolstr!("Active port: {port}")),
            _ => None,
        };
        p
    }
    fn snapshot(self) -> GraphProjection<'static> {
        let Self {
            lod,
            zoom,
            count,
            active,
            name,
            port,
            port_name,
            hover,
            preview,
        } = self;
        GraphProjection {
            lod,
            zoom,
            count,
            active,
            name: name.map(|n| n.into_owned().into()),
            port,
            port_name: port_name.map(|n| n.into_owned().into()),
            hover,
            preview: preview.map(|p| Preview {
                state: p.state,
                fixed: p.fixed,
                target: p.target,
                replacing: p.replacing,
                cubic: p.cubic,
                reason: p.reason.map(|r| Cow::Owned(r.into_owned())),
            }),
        }
    }
}
fn object<const N: usize>(fields: [(&str, UiValue); N]) -> UiValue {
    UiValue::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect::<std::collections::BTreeMap<_, _>>()
            .into(),
    )
}

/// Publishes a single coherent Studio revision and skips unchanged projections.
#[derive(Debug)]
pub struct GraphBinding {
    parts: MountedParts,
    projector: ControlProjector,
    mount: InstanceId,
    store: StoreId,
    path: PathId,
    last: Option<(u64, GraphProjection<'static>)>,
}
impl GraphBinding {
    /// Binds a mounted Studio graph canvas node and host store path for projection updates.
    pub fn bind(
        tree: &mut UiTree,
        store: &DataStore,
        mounted: &MountedBundle,
        node: NodeId,
        path: PathId,
    ) -> Option<Self> {
        if !mounted.tracks_changes(store)
            || store.origin(path) != Some(PathOrigin::Host)
            || store.public_value(path).is_none()
            || !mounted
                .registered_tags()
                .iter()
                .any(|tag| tag.is_compatible_with(&GRAPH_CANVAS_TAG))
        {
            return None;
        }
        let parts = MountedParts::new(tree, mounted, node, &GRAPH_CANVAS_TAG);
        parts.owns(tree, node).then(|| Self {
            parts,
            projector: ControlProjector::with_channel(tree, "fret.graph"),
            mount: mounted.root_instance(),
            store: store.id(),
            path,
            last: None,
        })
    }
    /// Publishes the latest completed frame projection if its revision or snapshot changed.
    pub fn publish<N: Clone, E: Clone + Default, P: Clone>(
        &mut self,
        bridge: &JellyflowFretBridge<N, E, P>,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounted: &MountedBundle,
    ) -> bool {
        let root = self.parts.root();
        if bridge.pane.node() != root
            || !bridge.is_live(tree)
            || store.id() != self.store
            || mounted.root_instance() != self.mount
            || !mounted.tracks_changes(store)
            || !self.parts.owns(tree, root)
            || !mounted.is_live_node(root)
            || mounted.tag(root) != Some(GRAPH_CANVAS_TAG.tag)
        {
            return false;
        }
        let Some(state) = GraphProjection::read(bridge) else {
            return false;
        };
        if self
            .last
            .as_ref()
            .is_some_and(|(rev, prev)| store.revision(self.path) == Some(*rev) && prev == &state)
        {
            return true;
        }
        let value = state.to_value();
        if store.public_value(self.path) != Some(&value) && !store.set(self.path, value) {
            return false;
        }
        if !self.projector.project_part(
            tree,
            &self.parts,
            ROOT_PROJECTION,
            root,
            None,
            state.attributes(),
        ) {
            return false;
        }
        self.last = store.revision(self.path).map(|rev| (rev, state.snapshot()));
        true
    }
}
