use super::{Result, jellyflow};
use fret_base::UiSurfaceRuntime;
use fret_core::{
    DirtyFlags, InputEvent, InputResponse, KeyCode, KeyStroke, Modifiers, NodeId, SeatId, UiAction,
    UiTree, UiValue, WakeDemand, WakeLeaseId, WakeReason, input::ShortcutPlatform,
    paint::PaintOverlay, text::TextLayoutCache,
};
use fret_data::{BlueprintError, DataStore, frame::SurfaceFrameInput, runtime::MountedBundle};
use fret_graph::{
    CardSlot, GraphPaint, RetainedCards,
    jellyflow_adapter::{EdgeInk, JellyflowFretBridge},
};
#[cfg(feature = "backend-wgpu")]
use fret_graph::{
    GRAPH_GRID_MATERIAL, GRAPH_GRID_SHADER_WGSL, GRAPH_WIRE_MATERIAL, GRAPH_WIRE_SHADER_WGSL,
};
#[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
use fret_host::session::FrameRequests;
#[cfg(feature = "backend-cpu")]
use fret_host::session::SharedCpuContext;
#[cfg(feature = "backend-wgpu")]
use fret_host::session::SharedGpuContext;
use fret_host::{
    SurfaceId,
    session::{ClipboardService, HostApp, HostCommand, HostedSurface},
};
use fret_render::Color;
use jellyflow::{
    CanvasEngine, CanvasPoint, CanvasProfile, CanvasRect, CanvasSize, ChangeBatch, Edge,
    EdgeAnchor, EdgeCrossingPolicy, EdgeId, EdgeMarkerKind, EdgeRoute, EdgeVisualRole,
    FocusOptions, Graph, GraphChange, GraphSource, GraphStore, KeyChord, KeymapOverrides,
    LogicalKey, Node, NodeId as CardId, OffscreenIndicatorPolicy, Port, PortDirection,
    TabNavigationPolicy, ViewPoint,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SocketType {
    Float,
    Vec2,
    Vec3,
    Vec4,
    Tex2D,
}

impl SocketType {
    fn color(self, light: bool) -> Color {
        if light {
            match self {
                Self::Float => Color::from_srgb8(5, 150, 105, 255),
                Self::Vec2 => Color::from_srgb8(2, 132, 199, 255),
                Self::Vec3 => Color::from_srgb8(124, 58, 237, 255),
                Self::Vec4 => Color::from_srgb8(217, 119, 6, 255),
                Self::Tex2D => Color::from_srgb8(219, 39, 119, 255),
            }
        } else {
            match self {
                Self::Float => Color::from_srgb8(52, 211, 153, 255),
                Self::Vec2 => Color::from_srgb8(56, 189, 248, 255),
                Self::Vec3 => Color::from_srgb8(167, 139, 250, 255),
                Self::Vec4 => Color::from_srgb8(251, 191, 36, 255),
                Self::Tex2D => Color::from_srgb8(244, 114, 182, 255),
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PortMeta {
    pub(super) ty: SocketType,
}

type Bridge = JellyflowFretBridge<&'static str, (), PortMeta>;
type Document = Graph<&'static str, (), PortMeta>;
const CARD_WIDTH: f32 = 172.;

fn is_light_paint(paint: &GraphPaint) -> bool {
    paint.background.r + paint.background.g + paint.background.b > 1.5
}

fn category_accent(kind: &str, light: bool) -> Color {
    if light {
        match kind {
            "Texture" => Color::from_srgb8(2, 132, 199, 255),
            "Scalar" => Color::from_srgb8(5, 150, 105, 255),
            "Surface" => Color::from_srgb8(124, 58, 237, 255),
            "Post-process" => Color::from_srgb8(217, 119, 6, 255),
            "Color grading" => Color::from_srgb8(219, 39, 119, 255),
            "Output" => Color::from_srgb8(220, 38, 38, 255),
            _ => Color::from_srgb8(79, 70, 229, 255),
        }
    } else {
        match kind {
            "Texture" => Color::from_srgb8(56, 189, 248, 255),
            "Scalar" => Color::from_srgb8(52, 211, 153, 255),
            "Surface" => Color::from_srgb8(167, 139, 250, 255),
            "Post-process" => Color::from_srgb8(251, 191, 36, 255),
            "Color grading" => Color::from_srgb8(244, 114, 182, 255),
            "Output" => Color::from_srgb8(244, 63, 94, 255),
            _ => Color::from_srgb8(129, 140, 248, 255),
        }
    }
}

fn resolve_node_accent(
    node: &Node<&'static str>,
    _selected: bool,
    paint: &GraphPaint,
) -> Option<Color> {
    if node.is_container {
        return Some(paint.header);
    }
    Some(category_accent(node.kind.as_str(), is_light_paint(paint)))
}

fn resolve_edge_ink(
    graph: &Document,
    edge_id: EdgeId,
    role: EdgeVisualRole,
    paint: &GraphPaint,
) -> Option<EdgeInk> {
    let edge = graph.edges.get(&edge_id)?;
    let light = is_light_paint(paint);
    let src_ty = match edge.source_anchor {
        EdgeAnchor::Port(pid) => graph.ports.get(&pid).map(|p| p.data.ty),
        _ => None,
    };
    let dst_ty = match edge.target_anchor {
        EdgeAnchor::Port(pid) => graph.ports.get(&pid).map(|p| p.data.ty),
        _ => None,
    };
    let (mut start, mut end) = match (src_ty, dst_ty) {
        (Some(s), Some(t)) => (s.color(light), t.color(light)),
        (Some(s), None) => (s.color(light), s.color(light)),
        (None, Some(t)) => (t.color(light), t.color(light)),
        (None, None) => (paint.port, paint.port),
    };
    let width = match role {
        EdgeVisualRole::KnifeCut => {
            start = paint.connection_rejected;
            end = paint.connection_rejected;
            3.0
        }
        EdgeVisualRole::SpliceTarget | EdgeVisualRole::AttachTarget { .. } => {
            start = paint.connection_ok;
            end = paint.connection_ok;
            3.0
        }
        EdgeVisualRole::Selected => 3.0,
        EdgeVisualRole::Hovered | EdgeVisualRole::Emphasized => 2.7,
        _ => 1.9,
    };
    Some(EdgeInk::gradient(start, end).with_width(width))
}

fn document() -> Document {
    let mut graph = Graph::new();
    let group = graph.add_node(Node::container_frame(
        "Group",
        CanvasRect::new(CanvasPoint::new(50., 60.), CanvasSize::new(1056., 510.)),
        "PBR Surface",
    ));
    let mut add = |name, kind, x, y, h| {
        let mut node = Node::new(kind, CanvasPoint::new(x, y), name)
            .with_fixed_size(CanvasSize::new(CARD_WIDTH, h))
            .with_resizable(false);
        if name != "LUT Export" {
            node = node.with_container(group);
        }
        graph.add_node(node)
    };
    let color = add("Albedo Map", "Texture", 92., 130., 106.);
    let normal = add("Normal Map", "Texture", 92., 278., 106.);
    let rough = add("Roughness", "Scalar", 92., 426., 106.);
    let shader = add("PBR Shader", "Surface", 408., 224., 204.);
    let mask = add("Bloom Mask", "Texture", 408., 448., 98.);
    let bloom = add("Bloom Pass", "Post-process", 674., 130., 130.);
    let tone = add("Tone Mapper", "Color grading", 894., 354., 144.);
    let export = add("LUT Export", "Output", 1550., 290., 106.);
    let knot = graph.add_node(
        Node::new("Surface", CanvasPoint::new(745., 416.), "Reroute")
            .with_fixed_size(CanvasSize::new(32., 18.))
            .with_resizable(false)
            .with_container(group),
    );
    let mut connect = |from, output, out_ty, to, input, in_ty| {
        let src = graph.add_port(Port::with_data(
            from,
            output,
            PortDirection::Out,
            PortMeta { ty: out_ty },
        ));
        let dst = graph.add_port(Port::with_data(
            to,
            input,
            PortDirection::In,
            PortMeta { ty: in_ty },
        ));
        graph.add_edge(
            Edge::between_ports(from, src, to, dst)
                .with_route(EdgeRoute::shader_noodle())
                .with_target_marker(EdgeMarkerKind::None),
        );
    };
    connect(
        color,
        "sRGB",
        SocketType::Tex2D,
        shader,
        "Base color",
        SocketType::Vec3,
    );
    connect(
        normal,
        "Vector",
        SocketType::Vec2,
        shader,
        "Normal",
        SocketType::Vec3,
    );
    connect(
        rough,
        "Value",
        SocketType::Float,
        shader,
        "Roughness",
        SocketType::Float,
    );
    connect(
        shader,
        "Color",
        SocketType::Vec4,
        bloom,
        "HDR",
        SocketType::Vec4,
    );
    connect(
        shader,
        "Beauty",
        SocketType::Vec3,
        knot,
        "In",
        SocketType::Vec3,
    );
    connect(
        knot,
        "Out",
        SocketType::Vec3,
        tone,
        "Source",
        SocketType::Vec3,
    );
    connect(
        mask,
        "Alpha",
        SocketType::Float,
        bloom,
        "Mask",
        SocketType::Float,
    );
    connect(
        bloom,
        "Glow",
        SocketType::Vec4,
        tone,
        "Bloom",
        SocketType::Vec3,
    );
    connect(
        tone,
        "LDR",
        SocketType::Vec3,
        export,
        "RGB",
        SocketType::Vec4,
    );
    graph
}

fn mount_graph(
    tree: &mut UiTree,
    mount: &MountedBundle,
    pane: NodeId,
    graph: Document,
    minimap: bool,
) -> Option<Bridge> {
    let mut profile = CanvasProfile::shader_graph();
    // Exit at the last node so the inspector is reachable without a mouse.
    profile.bindings.tab_navigation = TabNavigationPolicy::ExitAtBoundary;
    profile.camera = profile
        .camera
        .with_zoom_detent(Some(jellyflow::ZoomDetent::hundred_percent()));
    profile.scene.edge_crossings = EdgeCrossingPolicy::subtle();
    profile.scene.offscreen_indicators = OffscreenIndicatorPolicy::standard();
    profile.scene.compact_zoom = Some(0.72);
    profile.scene.overview_zoom = Some(0.32);
    profile.scene.minimap.insets = jellyflow::ViewInsets::all(18.);
    let mut engine = CanvasEngine::new(profile);
    // The authored catalog has no retained card for a newly allocated node ID.
    engine.set_keymap_overrides(
        KeymapOverrides::new()
            .with_unbind(KeyChord::secondary(LogicalKey::Char('d')))
            .with_unbind(KeyChord::secondary(LogicalKey::Char('v'))),
    );
    if !minimap {
        engine.set_minimap_override(Some(None), None);
    }
    let store =
        GraphStore::new(graph).with_edge_defaults(EdgeRoute::shader_noodle(), EdgeMarkerKind::None);
    engine.sync(&store);
    engine.select_node(
        &store,
        store
            .graph()
            .nodes
            .values()
            .find(|n| n.data == "PBR Shader")
            .map(|n| n.id),
    );
    let mut bridge = JellyflowFretBridge::mount(tree, mount, pane, engine, store)?
        .with_node_title(|s| s)
        .with_edge_style(resolve_edge_ink)
        .with_node_accent(resolve_node_accent)
        .with_custom_card_chrome(true);
    let feedback = tree.find_by_key(mount.root(), "graph-overlay")?;
    let minimap_hit = tree.find_by_key(mount.root(), "graph-minimap-hit")?;
    (bridge.set_feedback_slot(tree, Some(feedback)) && bridge.bind_minimap_hit(tree, minimap_hit))
        .then_some(bridge)
}

// This example has a fixed shader library. The authored roots survive culling,
// undo and reset. Only the bindings depend on the document's Jellyflow IDs.
struct CardView {
    id: CardId,
    ring: NodeId,
    selected: Option<bool>,
}

struct CardViews {
    group_label: NodeId,
    slots: RetainedCards,
    views: Vec<CardView>,
    sockets: Vec<(jellyflow::PortId, NodeId, SocketType)>,
}

impl CardViews {
    fn bind(tree: &mut UiTree, root: NodeId, graph: &Document) -> Result<Self> {
        let layer = tree
            .find_by_key(root, "cards")
            .ok_or("missing card layer")?;
        let mut cards = Self {
            group_label: tree
                .find_by_key(layer, "group-label")
                .ok_or("missing group label")?,
            slots: RetainedCards::default(),
            views: Vec::new(),
            sockets: Vec::new(),
        };
        for child in tree.children(layer).to_vec() {
            tree.set_control_hidden(child, true);
        }
        for node in graph.nodes.values().filter(|n| !n.is_container) {
            let root = tree.find_by_key(layer, node.data).ok_or(node.data)?;
            let find = |key: &str| {
                tree.find_by_key(root, key)
                    .ok_or_else(|| format!("{} missing {key}", node.data))
            };
            let mut slot = CardSlot::new(tree, root).ok_or("invalid card")?;
            if node.data != "Reroute" {
                assert!(slot.bind_detail(tree, find("detail")?));
                assert!(slot.bind_adornment(tree, find("badge")?));
            }
            for port in graph.node_ports(node.id) {
                let socket = find(&format!("port-{}", port.key))?;
                assert!(slot.bind_socket(tree, port.id, socket));
                cards.sockets.push((port.id, socket, port.data.ty));
            }
            cards.views.push(CardView {
                id: node.id,
                ring: find("ring")?,
                selected: None,
            });
            cards.slots.insert(node.id, slot);
        }
        Ok(cards)
    }

    fn project(&mut self, tree: &mut UiTree, bridge: &Bridge, paint: GraphPaint) {
        let Some(frame) = bridge.frame() else { return };
        // The single comment is a Jellyflow backdrop, outside the foreground mount plan.
        let group = frame
            .backdrop_nodes
            .first()
            .filter(|_| frame.viewport.zoom >= 0.72);
        tree.set_control_hidden(self.group_label, group.is_none());
        if let Some(item) = group {
            use fret_core::layout::{Length, Position};
            let left = Some(Length::Px(item.screen_top_left.x));
            let top = Length::Px(item.screen_top_left.y);
            let width = Length::Px(item.screen_size.width);
            let height = Length::Px(28. * frame.viewport.zoom.clamp(0.45, 1.45));
            let unchanged = tree.style(self.group_label).is_some_and(|s| {
                s.position == Position::Absolute
                    && s.inset.left == left
                    && s.inset.top == top
                    && s.w.is_none()
                    && s.width == width
                    && s.h.is_none()
                    && s.height == height
            });
            if !unchanged {
                let _ = tree.node_mut(self.group_label).and_then(|mut node| {
                    node.edit_style(|s| {
                        s.position = Position::Absolute;
                        s.inset.left = left;
                        s.inset.top = top;
                        s.w = None;
                        s.width = width;
                        s.h = None;
                        s.height = height;
                    })
                });
            }
        }
        for (index, item) in frame.foreground_nodes.iter().enumerate() {
            let Some(view) = self.views.iter_mut().find(|v| v.id == item.id) else {
                continue;
            };
            if view.selected != Some(item.selected) {
                tree.set_control_hidden(view.ring, !item.selected);
                bridge.project_slot_semantics(tree, item, &self.slots);
                view.selected = Some(item.selected);
            }
            let z = index as i32;
            let opacity = if item.muted { 0.58 } else { 1. };
            let root = self.slots.get(item.id).unwrap().root();
            let unchanged = tree
                .style(root)
                .is_some_and(|s| s.z_index == z && s.opacity == opacity);
            if !unchanged {
                let _ = tree.node_mut(root).and_then(|mut node| {
                    node.edit_style(|s| {
                        s.z_index = z;
                        s.opacity = opacity;
                    })
                });
            }
        }
        let light = is_light_paint(&paint);
        for &(port, node, ty) in &self.sockets {
            let hovered = frame.presentation.hovered_port == Some(port);
            let compatible = bridge.port_compatibility(port);
            let color = match compatible {
                Some(true) => paint.connection_ok,
                Some(false) if hovered => paint.connection_rejected,
                _ => ty.color(light),
            };
            let border = if hovered {
                paint.selection
            } else {
                paint.background
            };
            let opacity: f32 = if !hovered && compatible == Some(false) {
                0.3
            } else {
                1.
            };
            let unchanged = tree.style(node).is_some_and(|s| {
                s.background == color && s.border_color == border && s.opacity == opacity
            });
            if !unchanged {
                let _ = tree.node_mut(node).and_then(|mut node| {
                    node.edit_style(|s| {
                        s.background = color;
                        s.border_color = border;
                        s.opacity = opacity;
                    })
                });
            }
        }
    }
}

pub(super) struct Workbench {
    mount: MountedBundle,
    pub(super) pane: NodeId,
    pub(super) bridge: Bridge,
    input: Option<SurfaceFrameInput>,
    frame_pending: bool,
    pub(super) paint: GraphPaint,
    wake: WakeLeaseId,
    theme: &'static str,
    minimap: bool,
    pointer: [f32; 2],
    cards: CardViews,
    pub(super) material: Material,
    #[cfg(feature = "backend-wgpu")]
    preview: Option<Sphere>,
    #[cfg(feature = "backend-cpu")]
    cpu_preview: Option<Material>,
}

impl Workbench {
    pub(super) fn new(tree: &mut UiTree, mount: MountedBundle) -> Result<Self> {
        let pane = tree
            .find_by_key(mount.root(), "graph-canvas")
            .ok_or("Studio canvas missing")?;
        let bridge = mount_graph(tree, &mount, pane, document(), true)
            .ok_or("Cannot mount Shader Studio")?;
        let cards = CardViews::bind(tree, mount.root(), bridge.store().graph())?;
        let sphere = tree
            .find_by_key(mount.root(), "sphere")
            .ok_or("missing preview")?;
        tree.set_texture_resource(
            sphere,
            fret_core::TextureResource::default().with(|resource| {
                resource.resolution = Some(fret_core::TextureResolution::Ready(SPHERE))
            }),
        )?;
        let wake = tree.acquire_wake_lease(
            mount.root(),
            tree.occupant_id(pane),
            WakeReason::Animation,
            bridge.wake_demand(),
        );
        Ok(Self {
            mount,
            pane,
            bridge,
            input: None,
            frame_pending: false,
            paint: GraphPaint::default(),
            wake,
            theme: "dark",
            minimap: true,
            pointer: [0.; 2],
            cards,
            material: Material::default(),
            #[cfg(feature = "backend-wgpu")]
            preview: None,
            #[cfg(feature = "backend-cpu")]
            cpu_preview: None,
        })
    }

    fn selected(&self) -> Option<CardId> {
        self.bridge
            .engine()
            .view()
            .selection()
            .nodes
            .first()
            .copied()
    }

    pub(super) fn publish(&self, store: &mut DataStore) {
        let mut changed = false;
        for (name, value) in [
            "graph.roughness",
            "graph.metallic",
            "graph.bloom",
            "graph.exposure",
        ]
        .into_iter()
        .zip(self.material.0)
        {
            let path = store.path(name);
            changed |= store.set(path, UiValue::F64(value.into()));
        }
        if changed {
            let key = store.path("graph.wgsl");
            let _ = store.set(key, self.material.wgsl().into());
        }
        let doc = self.bridge.store();
        let graph = doc.graph();
        let view = self.bridge.engine().view();
        let selection = view.selection();
        let node = self.selected().and_then(|id| graph.nodes.get(&id));
        let (mut incoming, mut outgoing) = (0i64, 0i64);
        if let Some(node) = node {
            for edge in graph.edges.values() {
                incoming += i64::from(edge.target == node.id);
                outgoing += i64::from(edge.source == node.id);
            }
        }
        let pos = node
            .map(|n| {
                self.bridge
                    .frame()
                    .and_then(|f| {
                        f.foreground_nodes
                            .iter()
                            .chain(&f.backdrop_nodes)
                            .find(|i| i.id == n.id)
                    })
                    .map_or(n.pos, |item| item.pos)
            })
            .unwrap_or_default();
        let cursor = view
            .viewport()
            .canvas_point_at_screen(ViewPoint::new(self.pointer[0], self.pointer[1]))
            .unwrap_or_default();
        let mut set = |name: &str, value: UiValue| {
            let key = store.path(name);
            let _ = store.set(key, value);
        };
        set("graph.grid", self.paint.show_grid.into());
        set("graph.minimap", self.minimap.into());
        set(
            "graph.reduced",
            self.bridge.engine().host_reduce_motion().into(),
        );
        set("graph.can_undo", doc.can_undo().into());
        set("graph.can_redo", doc.can_redo().into());
        set("graph.zoom", UiValue::F64(view.viewport().zoom.into()));
        set(
            "graph.selected",
            UiValue::U64((selection.nodes.len() + selection.edges.len()) as u64),
        );
        set("graph.has_node", node.is_some().into());
        set("graph.x", UiValue::F64(pos.x.into()));
        set("graph.y", UiValue::F64(pos.y.into()));
        set("graph.muted", node.is_some_and(|n| n.muted).into());
        set("graph.incoming", incoming.into());
        set("graph.outgoing", outgoing.into());
        set(
            "graph.nodes",
            UiValue::I64(graph.nodes.values().filter(|n| !n.is_container).count() as i64),
        );
        set("graph.edges", UiValue::I64(graph.edges.len() as i64));
        set("graph.depth", UiValue::I64(doc.undo_len() as i64));
        set("graph.cursor_x", UiValue::F64(cursor.x.into()));
        set("graph.cursor_y", UiValue::F64(cursor.y.into()));
        let wake = match self.bridge.wake_demand() {
            WakeDemand::Parked => "Parked",
            WakeDemand::ContinuousFrame => "Animating",
            _ => "Scheduled",
        };
        for (key, value) in [
            ("graph.theme", self.theme),
            (
                "graph.lod",
                match view.viewport().zoom {
                    z if z < 0.32 => "overview",
                    z if z < 0.72 => "compact",
                    _ => "full",
                },
            ),
            ("graph.title", node.map_or("No selection", |n| n.data)),
            ("graph.category", node.map_or("—", |n| n.kind.as_str())),
            ("graph.wake", wake),
        ] {
            let path = store.path(key);
            if store.get(path).and_then(UiValue::as_str) != Some(value) {
                let _ = store.set(path, value.into());
            }
        }
    }

    pub(super) fn command(&mut self, ui: &mut HostedSurface, id: &str) {
        let tree = &mut ui.tree;
        let now = tree.frame_monotonic_ns();
        match id {
            "rough-less" | "rough-more" => self.material.adjust(0, id, 0.05, 1.),
            "metal-less" | "metal-more" => self.material.adjust(1, id, 0., 1.),
            "bloom-less" | "bloom-more" => self.material.adjust(2, id, 0., 1.),
            "ev-less" | "ev-more" => self.material.adjust(3, id, -2., 2.),
            "dark" => self.theme = "dark",
            "light" => self.theme = "light",
            "contrast" => self.theme = "contrast",
            "grid" => self.paint.show_grid = !self.paint.show_grid,
            "motion" => {
                self.bridge
                    .set_host_reduce_motion(tree, !self.bridge.engine().host_reduce_motion());
            }
            "minimap" => {
                self.minimap = !self.minimap;
                self.bridge.set_minimap_visible(self.minimap);
            }
            "reset" => {
                let reduced = self.bridge.engine().host_reduce_motion();
                self.material = Material::default();
                self.bridge.retire(tree);
                self.bridge = mount_graph(tree, &self.mount, self.pane, document(), self.minimap)
                    .expect("live workbench pane");
                self.cards = CardViews::bind(tree, self.mount.root(), self.bridge.store().graph())
                    .expect("shader library");
                self.bridge.set_host_reduce_motion(tree, reduced);
            }
            "mute" => {
                if let Some(node) = self.selected() {
                    let store = self.bridge.store();
                    let batch = ChangeBatch::new(vec![GraphChange::SetNodesMuted {
                        nodes: vec![node],
                        muted: !store.graph().nodes[&node].muted,
                    }])
                    .with_source_id(store.source_id());
                    self.bridge.apply_remote(tree, now, &batch);
                }
            }
            "focus" => {
                if let Some(node) = self.selected() {
                    self.bridge
                        .focus_node(tree, node, FocusOptions::default().with_min_zoom(1.25));
                }
            }
            "fit" | "zoom" | "undo" | "redo" => {
                let seat = SeatId::PRIMARY;
                let previous = tree.focused_for_seat(seat);
                if tree.set_focus_for_seat(ui.root, seat, self.pane) {
                    let history = matches!(id, "undo" | "redo");
                    let mac = tree.shortcut_platform() == ShortcutPlatform::MacOs;
                    let mods = Modifiers {
                        ctrl: history && !mac,
                        meta: history && mac,
                        shift: matches!(id, "redo" | "fit"),
                        ..Default::default()
                    };
                    let key = if history {
                        KeyCode::Character("z".into())
                    } else {
                        KeyCode::Numpad0
                    };
                    let stroke = KeyStroke::logical(key, mods);
                    for event in [
                        InputEvent::KeyDown {
                            stroke: stroke.clone(),
                            repeat: false,
                        },
                        InputEvent::KeyUp { stroke },
                    ] {
                        self.bridge.handle_input(
                            tree,
                            ui.root,
                            &event,
                            &InputResponse::default(),
                            now,
                            false,
                        );
                    }
                    if let Some(prev) = previous {
                        let _ = tree.set_focus_for_seat(ui.root, seat, prev);
                    }
                }
            }
            _ => return,
        }
        tree.mark_dirty(self.pane, DirtyFlags::PAINT);
    }

    pub(super) fn layout_cards(&mut self, tree: &mut UiTree, text: &mut TextLayoutCache) {
        let Some(input) = self.input else { return };
        let bounds = tree.visual_bounds(self.pane).unwrap_or_default();
        if self.bridge.frame().is_none() {
            tree.mark_dirty(self.pane, DirtyFlags::PAINT);
        }
        if let Some(plan) = self.bridge.begin_frame(bounds) {
            self.cards.slots.sync_cards(tree, plan);
            input.layout(tree, text);
            if self
                .bridge
                .finish_frame_from_tree(tree, &self.cards.slots)
                .is_some()
            {
                self.cards.project(tree, &self.bridge, self.paint);
            }
        }
    }

    #[allow(dead_code)]
    pub(super) fn prepare_frame(&mut self, input: SurfaceFrameInput) {
        self.input = Some(input);
        self.paint.scale_factor = input.scale_factor();
        self.frame_pending = true;
    }

    fn palette(&mut self, tree: &UiTree) {
        let style = |key: &str| {
            tree.style(self.mount.named_node(key).expect("theme probe"))
                .expect("probe style")
        };
        let bg = style("canvas_ink");
        let card = style("card_ink");
        let wire = style("wire_ink");
        let signals = style("signals");
        let light = bg.background.r + bg.background.g + bg.background.b > 1.5;
        self.paint.background = bg.background;
        self.paint.grid_minor = fade(card.border_color, if light { 0.28 } else { 0.33 });
        self.paint.grid_major = fade(card.border_color, 0.62);
        self.paint.group = fade(bg.border_color, 0.15);
        self.paint.node = card.background;
        self.paint.header = card.border_color;
        self.paint.port = wire.text_color;
        self.paint.selection = wire.border_color;
        self.paint.selection_fill = fade(wire.border_color, 0.16);
        self.paint.connection_ok = signals.text_color;
        self.paint.connection_rejected = signals.border_color;
        self.bridge.set_paint(self.paint);
    }
}

impl HostApp for Workbench {
    fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
        std::iter::once(&mut self.mount)
    }

    #[cfg(feature = "backend-wgpu")]
    fn on_gpu_recovered(&mut self, _: &mut SharedGpuContext) {
        self.preview = None;
        self.paint.grid_material = None;
        self.paint.wire_material = None;
    }

    #[cfg(feature = "backend-wgpu")]
    fn before_frame(
        &mut self,
        _: SurfaceId,
        _: &mut HostedSurface,
        gpu: &mut SharedGpuContext,
        encoder: &mut wgpu::CommandEncoder,
        input: SurfaceFrameInput,
        _: &mut TextLayoutCache,
    ) -> FrameRequests {
        if self.paint.grid_material.is_none() {
            self.paint.grid_material = fret_wgpu::register_quad_material(
                &gpu.device,
                &mut gpu.renderer,
                GRAPH_GRID_MATERIAL,
                GRAPH_GRID_SHADER_WGSL,
            );
        }
        if self.paint.wire_material.is_none() {
            self.paint.wire_material = fret_wgpu::register_quad_material(
                &gpu.device,
                &mut gpu.renderer,
                GRAPH_WIRE_MATERIAL,
                GRAPH_WIRE_SHADER_WGSL,
            );
        }
        self.preview
            .get_or_insert_with(|| Sphere::new(&gpu.device, &mut gpu.renderer))
            .draw(&gpu.queue, encoder, self.material);
        self.prepare_frame(input);
        FrameRequests::default()
    }

    #[cfg(feature = "backend-cpu")]
    fn before_cpu_frame(
        &mut self,
        _: SurfaceId,
        _: &mut HostedSurface,
        cpu: &mut SharedCpuContext,
        input: SurfaceFrameInput,
        _: &mut TextLayoutCache,
    ) -> FrameRequests {
        self.paint.grid_material = None;
        self.paint.wire_material = None;
        if self.cpu_preview != Some(self.material)
            && let Ok(texture) = render_cpu_sphere(self.material)
        {
            cpu.renderer_mut().register_texture(SPHERE, texture);
            self.cpu_preview = Some(self.material);
        }
        self.prepare_frame(input);
        FrameRequests::default()
    }

    fn flush_surface_mounts(
        &mut self,
        _: SurfaceId,
        rt: &mut UiSurfaceRuntime<'_>,
    ) -> std::result::Result<(), BlueprintError> {
        let tree = rt.frame.tree_mut();
        let now = tree.frame_monotonic_ns();
        if std::mem::take(&mut self.frame_pending) {
            self.bridge.advance(tree, now);
        }
        self.publish(rt.frame.store_mut());
        rt.flush_with_mount_deltas([&mut self.mount], |tree, _, mount, delta| {
            self.bridge.sync_mount(tree, mount, delta);
        })?;
        let (tree, text) = rt.frame.tree_text_mut();
        self.palette(tree);
        if let Some(input) = self.input {
            input.layout(tree, text);
            self.layout_cards(tree, text);
        }
        tree.update_wake_lease(self.wake, self.bridge.wake_demand());
        Ok(())
    }

    fn on_actions(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        event: Option<&InputEvent>,
        response: &mut InputResponse,
        _: &mut ClipboardService,
        _: &mut TextLayoutCache,
    ) -> Vec<HostCommand> {
        let mut redraw = false;
        if let Some(event) = event {
            if let InputEvent::PointerMove { point, .. } = event
                && let Some(r) = ui.tree.visual_bounds(self.pane)
                && r.contains(point[0], point[1])
            {
                self.pointer = [point[0] - r.x, point[1] - r.y];
                redraw = true;
            }
            let now = ui.tree.frame_monotonic_ns();
            let effects =
                self.bridge
                    .handle_input(&mut ui.tree, ui.root, event, response, now, false);
            response.consumed |= effects.consumed;
            redraw |= effects.redraw || effects.consumed;
        }
        for item in ui.take_published_actions() {
            if item.is_deliverable_in(&ui.tree)
                && let UiAction::Trigger {
                    action,
                    payload: Some(UiValue::Str(id)),
                    ..
                } = item.action
                && ui.store.action_interner().resolve(action) == Some("graph.command")
            {
                self.command(ui, &id);
                redraw = true;
            }
        }
        ui.tree
            .update_wake_lease(self.wake, self.bridge.wake_demand());
        if redraw {
            ui.tree.mark_dirty(self.pane, DirtyFlags::PAINT);
            vec![HostCommand::Redraw(SurfaceId::ROOT)]
        } else {
            Vec::new()
        }
    }

    fn paint_overlay(&mut self, _: SurfaceId) -> Option<&mut dyn PaintOverlay> {
        Some(&mut self.bridge)
    }
}

fn fade(mut color: Color, alpha: f32) -> Color {
    color.a *= alpha;
    color
}
const SPHERE: fret_render::TextureId = fret_render::TextureId(1);

#[cfg(feature = "backend-cpu")]
fn render_cpu_sphere(
    material: Material,
) -> std::result::Result<fret_cpu::CpuTexture, fret_cpu::CpuRenderError> {
    const W: u32 = 264;
    const H: u32 = 172;
    let [roughness, metallic, emission, bump] = material.0;
    let mut rgba = Vec::with_capacity((W * H * 4) as usize);
    let to_srgb = |v: f32| -> u8 {
        let v = v.clamp(0.0, 1.0);
        let s = if v <= 0.003_130_8 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        (s * 255.0).round() as u8
    };
    let (klx, kly, klz) = (0.577_35_f32, 0.577_35_f32, 0.577_35_f32);
    let (rlx, rly, rlz) = (-0.65_f32, 0.35_f32, 0.674_f32);
    for row in 0..H {
        for col in 0..W {
            let x = (col as f32 + 0.5 - 132.0) / 68.0;
            let y = (row as f32 + 0.5 - 80.0) / 68.0;
            let r = (x * x + y * y).sqrt();
            let shadow = (-2.0 * x * x - 64.0 * (y - 1.04).powi(2)).exp();
            let bg = [0.018_f32, 0.019, 0.025]
                .map(|c| c * (1.85 + 0.55 * y - 0.61 * r) * (1.0 - 0.91 * shadow));
            let color = if r >= 1.004 {
                bg
            } else {
                let nz = (1.0 - r * r).max(0.0).sqrt();
                let ripple = bump * 0.14 * (x * 11.0).sin() * (y * 11.0).cos();
                let nx = (x + ripple).clamp(-1.0, 1.0);
                let ny = (-y + ripple).clamp(-1.0, 1.0);
                let inv = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-5).recip();
                let (nx, ny, nz) = (nx * inv, ny * inv, nz * inv);
                let n_dot_l = (nx * klx + ny * kly + nz * klz).max(0.0);
                let rim_l = (nx * rlx + ny * rly + nz * rlz).max(0.0);
                let (hx, hy, hz) = (klx, kly, klz + 1.0);
                let h_inv = (hx * hx + hy * hy + hz * hz).sqrt().recip();
                let n_dot_h = (nx * hx * h_inv + ny * hy * h_inv + nz * hz * h_inv).max(0.0);
                let spec_pow = (1.0 - roughness.clamp(0.08, 0.98)) * 96.0 + 6.0;
                let spec = n_dot_h.powf(spec_pow) * (0.25 + 0.75 * metallic);
                let base = [0.16 + 0.24 * (1.0 - metallic), 0.34, 0.58 + 0.22 * metallic];
                let env = [0.06, 0.11, 0.17];
                let fresnel = (1.0 - nz).powi(3);
                let shaded = [0, 1, 2].map(|i| {
                    let diffuse = base[i] * (0.12 + 0.88 * n_dot_l) * (1.0 - 0.65 * metallic);
                    let highlight = spec * (base[i] * metallic + (1.0 - metallic));
                    let rim = (0.18 * rim_l + 0.35 * fresnel) * env[i] * 3.0;
                    let glow = emission * [0.18, 0.72, 0.95][i] * (0.35 + 0.65 * fresnel);
                    diffuse + highlight + rim + glow + env[i] * 0.4
                });
                let edge = ((1.004 - r) / 0.028).clamp(0.0, 1.0);
                [0, 1, 2].map(|i| bg[i] + (shaded[i] - bg[i]) * edge)
            };
            rgba.extend(color.map(to_srgb));
            rgba.push(255);
        }
    }
    fret_cpu::CpuTexture::from_rgba8(W, H, &rgba)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Material([f32; 4]);

impl Default for Material {
    fn default() -> Self {
        Self([0.35, 0.65, 0.25, 0.4])
    }
}

impl Material {
    fn adjust(&mut self, index: usize, id: &str, min: f32, max: f32) {
        let delta = if id.ends_with("more") { 1. } else { -1. };
        self.0[index] = ((self.0[index] * 20.).round() + delta).clamp(min * 20., max * 20.) / 20.;
    }

    // Show the constant-folded form of the live uniform block.
    fn wgsl(self) -> String {
        let [r, m, b, e] = self.0;
        format!(
            "const roughness = {r:.2};\nconst metallic = {m:.2};\nconst bloom = {b:.2};\nconst ev = {e:.2};\n\nconst material = vec4f(\n  roughness, metallic,\n  bloom, ev);"
        )
    }
}

// The interactive window and offscreen captures share this one texture producer.
#[cfg(feature = "backend-wgpu")]
pub(super) struct Sphere {
    target: wgpu::TextureView,
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    binding: wgpu::BindGroup,
    last: Option<Material>,
}

#[cfg(feature = "backend-wgpu")]
impl Sphere {
    pub(super) fn new(device: &wgpu::Device, renderer: &mut fret_wgpu::WgpuUiRenderer) -> Self {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let target = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("Material preview"),
                size: wgpu::Extent3d {
                    width: 528,
                    height: 344,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&Default::default());
        renderer
            .register_external_texture(
                SPHERE,
                fret_wgpu::ExternalTextureDesc::new(
                    target.clone(),
                    fret_render::ColorTransfer::Linear,
                    fret_render::AlphaMode::Straight,
                    fret_wgpu::TextureSamplerDesc::LINEAR,
                ),
            )
            .expect("material preview texture");
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GGX preview"),
            source: wgpu::ShaderSource::Wgsl(PREVIEW.into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("GGX preview"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Material"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let binding = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Material"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        Self {
            target,
            pipeline,
            uniform,
            binding,
            last: None,
        }
    }
    pub(super) fn draw(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        material: Material,
    ) {
        if self.last == Some(material) {
            return;
        }
        self.last = Some(material);
        queue.write_buffer(
            &self.uniform,
            0,
            material.0.map(f32::to_le_bytes).as_flattened(),
        );
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.binding, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(feature = "backend-wgpu")]
const PREVIEW: &str = r#"
@group(0) @binding(0) var<uniform> material: vec4f;
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(f32(i & 1u) * 4.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
}

fn ggx(n: vec3f, l: vec3f, base: vec3f) -> vec3f {
    let h = normalize(l + vec3f(0,0,1));
    let nl = max(dot(n,l), 0.0);
    let nv = max(n.z, 0.001);
    let nh = max(dot(n,h), 0.0);
    let a2 = pow(material.x, 4.0);
    let d = a2 / (3.14159 * pow(nh*nh*(a2-1.0)+1.0, 2.0));
    let k = pow(material.x+1.0, 2.0)/8.0;
    let visibility = 0.25 / ((nl*(1.0-k)+k)*(nv*(1.0-k)+k));
    let f0 = mix(vec3f(0.04), base, material.y);
    let f = f0 + (1.0-f0)*pow(1.0-h.z,5.0);
    return nl*((1.0-f)*(1.0-material.y)*base/3.14159 + f*d*visibility);
}

@fragment fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let p = (pos.xy-vec2f(264,160))/136.0;
    let r = length(p);
    let shadow = exp(-2.0*p.x*p.x - 64.0*(p.y-1.04)*(p.y-1.04));
    let bg = vec3f(0.018,0.019,0.025) * (1.85+0.55*p.y-0.61*r) * (1.0-0.91*shadow);
    let n = normalize(vec3f(p.x,-p.y,sqrt(max(0.0,1.0-r*r))));
    let t = smoothstep(-0.8,0.9,n.y-0.42*n.x+0.12*sin(5.0*n.x+3.0*n.z));
    let base = mix(vec3f(0.055,0.09,0.56),vec3f(0.74,0.13,0.95),t);
    let key = ggx(n,normalize(vec3f(-0.74,0.91,0.45)),base);
    let rim = ggx(n,normalize(vec3f(0.9,0.35,-0.45)),base);
    let env = base*(0.1+0.55*t) + pow(max(0.0,1.0-n.z),3.0)*vec3f(0.9,0.63,1.0);
    let light = (env+key*vec3f(6,5,4)+rim*vec3f(2,5,9))*exp2(material.w);
    let glow = material.z*exp(-6.0*distance(n,normalize(vec3f(-0.4,0.5,1.0))));
    let mapped = light/(1.0+light)+vec3f(glow);
    return vec4f(mix(mapped,bg,smoothstep(0.992,1.004,r)),1.0);
}
"#;
