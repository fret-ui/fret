use super::{Result, jellyflow};
use fret_base::UiSurfaceRuntime;
use fret_core::{
    DirtyFlags, InputEvent, InputResponse, KeyCode, KeyStroke, Modifiers, NodeId, SeatId, UiAction,
    UiTree, UiValue, WakeDemand, WakeLeaseId, WakeReason,
    input::ShortcutPlatform,
    paint::{PaintOverlay, PaintOverlayContext},
    text::{TextLayoutCache, TextStyle},
};
use fret_data::{BlueprintError, DataStore, frame::SurfaceFrameInput, patch::MountedBlueprint};
use fret_graph::{
    GraphPaint,
    jellyflow_adapter::{EdgeInk, JellyflowFretBridge},
};
use fret_host::{
    SurfaceId,
    session::{
        ClipboardService, FrameRequests, HostApp, HostCommand, HostedSurface, SharedGpuContext,
    },
};
use fret_render::{
    BorderWidths, BoxShadow, Color, Corners, DrawList, PositionedGlyph, QuadDecorationView,
    QuadPaint, Rect,
};
use jellyflow::{
    CanvasA11yFormatter, CanvasEngine, CanvasPoint, CanvasProfile, CanvasRect, CanvasSize,
    ChangeBatch, Edge, EdgeAnchor, EdgeCrossingPolicy, EdgeId, EdgeMarkerKind, EdgeRoute,
    EdgeVisualRole, FocusOptions, Graph, GraphChange, GraphSource, GraphStore, MeasuredPort,
    MiniMapA11ySummary, Node, NodeA11yContext, NodeId as CardId, NodeMeasurement,
    OffscreenIndicatorPolicy, Port, PortDirection, PortMeasurement, SelectionA11yContext,
    TabNavigationPolicy, ViewPoint,
};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SocketType {
    Float,
    Vec2,
    Vec3,
    Vec4,
    Tex2D,
}

impl SocketType {
    const fn tag(self) -> &'static str {
        match self {
            Self::Float => "f32",
            Self::Vec2 => "vec2",
            Self::Vec3 => "vec3",
            Self::Vec4 => "vec4",
            Self::Tex2D => "tex2d",
        }
    }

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
    pub(super) offset_y: f32,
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
            "Group" => Color::from_srgb8(59, 130, 246, 255),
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
            "Group" => Color::from_srgb8(96, 165, 250, 255),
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
        _ => 2.35,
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
    let mut connect = |from, output, oy, out_ty, to, input, iy, in_ty| {
        let src = graph.add_port(Port::with_data(
            from,
            output,
            PortDirection::Out,
            PortMeta {
                offset_y: oy,
                ty: out_ty,
            },
        ));
        let dst = graph.add_port(Port::with_data(
            to,
            input,
            PortDirection::In,
            PortMeta {
                offset_y: iy,
                ty: in_ty,
            },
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
        74.,
        SocketType::Tex2D,
        shader,
        "Base color",
        68.,
        SocketType::Vec3,
    );
    connect(
        normal,
        "Vector",
        74.,
        SocketType::Vec2,
        shader,
        "Normal",
        98.,
        SocketType::Vec3,
    );
    connect(
        rough,
        "Value",
        74.,
        SocketType::Float,
        shader,
        "Roughness",
        128.,
        SocketType::Float,
    );
    connect(
        shader,
        "Color",
        68.,
        SocketType::Vec4,
        bloom,
        "HDR",
        68.,
        SocketType::Vec4,
    );
    connect(
        shader,
        "Beauty",
        162.,
        SocketType::Vec3,
        tone,
        "Source",
        102.,
        SocketType::Vec3,
    );
    connect(
        mask,
        "Alpha",
        74.,
        SocketType::Float,
        bloom,
        "Mask",
        98.,
        SocketType::Float,
    );
    connect(
        bloom,
        "Glow",
        98.,
        SocketType::Vec4,
        tone,
        "Bloom",
        68.,
        SocketType::Vec3,
    );
    connect(
        tone,
        "LDR",
        102.,
        SocketType::Vec3,
        export,
        "RGB",
        74.,
        SocketType::Vec4,
    );
    graph
}

struct Labels;
impl CanvasA11yFormatter for Labels {
    fn node_label(&self, ctx: NodeA11yContext<'_>) -> String {
        ctx.title.unwrap_or("Shader node").to_owned()
    }
    fn selection_announcement(&self, ctx: SelectionA11yContext<'_>) -> String {
        ctx.focused_title.map_or_else(
            || "No node selected".into(),
            |title| format!("Selected {title}"),
        )
    }
    fn minimap_label(&self, summary: MiniMapA11ySummary) -> String {
        format!("Shader Studio overview, {} nodes", summary.total_nodes)
    }
}

fn mount_graph(
    tree: &mut UiTree,
    mount: &MountedBlueprint,
    pane: NodeId,
    graph: Document,
    view: Option<jellyflow::ViewState>,
    minimap: bool,
) -> Option<Bridge> {
    let mut profile = CanvasProfile::shader_graph();
    // Exit at the last node so the inspector is reachable without a mouse.
    profile.bindings.tab_navigation = TabNavigationPolicy::ExitAtBoundary;
    profile.scene.edge_crossings = EdgeCrossingPolicy::subtle();
    profile.scene.offscreen_indicators = OffscreenIndicatorPolicy::standard();
    profile.scene.minimap_margin_px = 18.;
    let mut engine = CanvasEngine::new(profile);
    if !minimap {
        engine.set_minimap_override(Some(None), None);
    }
    let store =
        GraphStore::new(graph).with_edge_defaults(EdgeRoute::shader_noodle(), EdgeMarkerKind::None);
    engine.sync(&store);
    if let Some(state) = view {
        engine.restore_view_state(&store, state);
    } else {
        engine.select_node(
            &store,
            store
                .graph()
                .nodes
                .values()
                .find(|n| n.data == "PBR Shader")
                .map(|n| n.id),
        );
    }
    Some(
        JellyflowFretBridge::mount(tree, mount, pane, engine, store)?
            .with_node_title(|s| s)
            .with_a11y_formatter(Rc::new(Labels))
            .with_edge_style(resolve_edge_ink)
            .with_node_accent(resolve_node_accent)
            .with_custom_card_chrome(true),
    )
}

fn measure(
    store: &GraphStore<&'static str, (), PortMeta>,
    mount: &jellyflow::MountPlan,
    out: &mut Vec<NodeMeasurement>,
) {
    for item in mount
        .foreground_nodes
        .iter()
        .chain(&mount.measure_only_nodes)
    {
        let ports = store
            .graph()
            .node_ports(item.id)
            .map(|p| {
                let x = if p.direction == PortDirection::In {
                    0.
                } else {
                    CARD_WIDTH
                };
                MeasuredPort {
                    id: p.id,
                    side: p.resolved_side(),
                    rect_in_node: CanvasRect::new(
                        CanvasPoint::new(x - 6., p.data.offset_y - 6.),
                        CanvasSize::new(12., 12.),
                    ),
                }
            })
            .collect();
        out.push(NodeMeasurement::new(
            item.id,
            item.known_size,
            PortMeasurement::Measured(ports),
        ));
    }
}

pub(super) struct Workbench {
    mount: MountedBlueprint,
    pub(super) pane: NodeId,
    pub(super) bridge: Bridge,
    input: Option<SurfaceFrameInput>,
    frame_pending: bool,
    pub(super) paint: GraphPaint,
    wake: WakeLeaseId,
    theme: &'static str,
    minimap: bool,
    pointer: [f32; 2],
    cards: Cards,
}

impl Workbench {
    pub(super) fn new(tree: &mut UiTree, mount: MountedBlueprint) -> Result<Self> {
        let pane = tree
            .find_by_key(mount.root(), "graph-canvas")
            .ok_or("Studio canvas missing")?;
        let bridge = mount_graph(tree, &mount, pane, document(), None, true)
            .ok_or("Cannot mount Shader Studio")?;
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
            cards: Cards::default(),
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
            "dark" => self.theme = "dark",
            "light" => self.theme = "light",
            "contrast" => self.theme = "contrast",
            "grid" => self.paint.show_grid = !self.paint.show_grid,
            "motion" => {
                self.bridge
                    .set_host_reduce_motion(tree, !self.bridge.engine().host_reduce_motion());
            }
            "reset" | "minimap" => {
                let reduced = self.bridge.engine().host_reduce_motion();
                let (graph, state) = if id == "reset" {
                    (document(), None)
                } else {
                    self.minimap = !self.minimap;
                    (
                        self.bridge.store().graph().clone(),
                        Some(self.bridge.engine().save_view_state()),
                    )
                };
                self.bridge.retire(tree);
                self.bridge = mount_graph(tree, &self.mount, self.pane, graph, state, self.minimap)
                    .expect("live workbench pane");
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

    pub(super) fn prepare_frame(&mut self, input: SurfaceFrameInput) {
        self.input = Some(input);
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
        let canvas_bg = if self.theme == "dark" {
            Color::from_srgb8(13, 17, 25, 255)
        } else {
            bg.background
        };
        let card_bg = if self.theme == "dark" {
            Color::from_srgb8(21, 27, 39, 255)
        } else {
            card.background
        };
        let card_border = if self.theme == "dark" {
            Color::from_srgb8(50, 61, 82, 255)
        } else {
            card.border_color
        };
        self.paint = GraphPaint {
            background: canvas_bg,
            grid_minor: fade(card_border, if light { 0.14 } else { 0.08 }),
            grid_major: fade(card_border, if light { 0.28 } else { 0.16 }),
            group: fade(bg.border_color, 0.55),
            node: card_bg,
            header: card_border,
            port: wire.text_color,
            selection: wire.border_color,
            selection_fill: fade(wire.border_color, 0.16),
            connection_ok: signals.text_color,
            connection_rejected: signals.border_color,
            ..self.paint
        };
        self.cards.palette = CardPalette {
            light,
            canvas_bg,
            card_bg,
            card_border,
            text_primary: bg.text_color,
            text_muted: card.text_color,
            pill_bg: if light {
                Color::from_srgb8(241, 245, 249, 255)
            } else {
                Color::from_srgb8(28, 36, 51, 255)
            },
            pill_value: if light {
                Color::from_srgb8(2, 132, 199, 255)
            } else {
                Color::from_srgb8(94, 234, 212, 255)
            },
        };
        self.bridge.set_paint(self.paint);
    }
}

impl HostApp for Workbench {
    fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBlueprint> {
        std::iter::once(&mut self.mount)
    }

    fn before_frame(
        &mut self,
        _: SurfaceId,
        _: &mut HostedSurface,
        _: &mut SharedGpuContext,
        _: &mut wgpu::CommandEncoder,
        input: SurfaceFrameInput,
        _: &mut TextLayoutCache,
    ) -> FrameRequests {
        self.prepare_frame(input);
        FrameRequests::default()
    }

    fn flush_surface_mounts(
        &mut self,
        _: SurfaceId,
        rt: &mut UiSurfaceRuntime<'_>,
    ) -> std::result::Result<(), BlueprintError> {
        let tree = &mut *rt.frame.tree;
        let now = tree.frame_monotonic_ns();
        if std::mem::take(&mut self.frame_pending) {
            self.bridge.advance(tree, now);
        }
        if let Some(input) = self.input {
            input.layout(tree, rt.frame.text);
            let bounds = tree.visual_bounds(self.pane).unwrap_or_default();
            if self.bridge.frame().is_none() {
                tree.mark_dirty(self.pane, DirtyFlags::PAINT);
            }
            self.bridge.update_frame(bounds, measure);
        }
        self.publish(rt.frame.store);
        rt.flush_with_mount_deltas([&mut self.mount], |tree, _, mount, delta| {
            self.bridge.sync_mount(tree, mount, delta);
        })?;
        let tree = &mut *rt.frame.tree;
        self.palette(tree);
        if let Some(input) = self.input {
            self.bridge
                .update_frame(tree.visual_bounds(self.pane).unwrap_or_default(), measure);
            self.cards.prepare(
                &self.bridge,
                tree,
                self.pane,
                rt.frame.text,
                input.scale_factor(),
            );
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
        Some(self)
    }
}

impl PaintOverlay for Workbench {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        (node == self.pane).then_some(bounds)
    }

    fn paint(&mut self, _: &UiTree, ctx: PaintOverlayContext, out: &mut DrawList) {
        if ctx.node == self.pane {
            self.draw(out);
        }
    }
}

impl Workbench {
    pub(super) fn draw(&mut self, out: &mut DrawList) {
        self.bridge
            .record_sandwich(out, |out, frame, _| self.cards.paint(out, frame));
    }
}

fn fade(mut color: Color, alpha: f32) -> Color {
    color.a *= alpha;
    color
}

fn blend(a: Color, b: Color, t: f32) -> Color {
    let inv = 1.0 - t;
    Color::from_linear(
        a.r * inv + b.r * t,
        a.g * inv + b.g * t,
        a.b * inv + b.b * t,
        a.a * inv + b.a * t,
    )
}

#[derive(Clone, Copy, Default)]
struct CardPalette {
    light: bool,
    canvas_bg: Color,
    card_bg: Color,
    card_border: Color,
    text_primary: Color,
    text_muted: Color,
    pill_bg: Color,
    pill_value: Color,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextRole {
    Title,
    Body,
    Tag,
}

// Shape once for each zoom and display scale. Panning and selection reuse the runs.
#[derive(Default)]
struct Cards {
    palette: CardPalette,
    scale: Option<(f32, f32, jellyflow::GraphId, u64)>,
    nodes: Vec<Card>,
    runs: Vec<Run>,
}

struct Card {
    id: CardId,
    data: &'static str,
    kind: String,
    ports: Vec<(bool, f32, SocketType, String)>,
}

struct Run {
    name: String,
    role: TextRole,
    width: f32,
    glyphs: Vec<PositionedGlyph>,
}

const GROUP_SUBTITLE: &str = "Typed sockets · PBR + Post-Process";

fn header_badge(kind: &str) -> &str {
    match kind {
        "Color grading" => "Grading",
        other => other,
    }
}

fn node_param(name: &str) -> Option<(&'static str, &'static str)> {
    match name {
        "Normal Map" => Some(("Strength", "1.00")),
        "Roughness" => Some(("Value", "0.38")),
        "Bloom Mask" => Some(("Cutoff", "0.72")),
        "Bloom Pass" => Some(("Intensity", "0.65")),
        "Tone Mapper" => Some(("ACES", "1.00")),
        "PBR Shader" => Some(("Metallic", "0.25")),
        _ => None,
    }
}

impl Cards {
    fn prepare(
        &mut self,
        bridge: &Bridge,
        tree: &UiTree,
        pane: NodeId,
        text: &mut TextLayoutCache,
        scale: f32,
    ) {
        let graph = bridge.store().graph();
        let zoom = bridge.engine().view().viewport().zoom;
        let key = Some((zoom, scale, graph.id, bridge.store().revisions().topology));
        if self.scale == key {
            return;
        }
        self.scale = key;
        self.nodes.clear();
        for n in graph.nodes.values() {
            self.nodes.push(Card {
                id: n.id,
                data: n.data,
                kind: n.kind.clone(),
                ports: graph
                    .node_ports(n.id)
                    .map(|p| {
                        (
                            p.direction == PortDirection::In,
                            p.data.offset_y,
                            p.data.ty,
                            p.key.clone(),
                        )
                    })
                    .collect(),
            });
        }
        self.runs.clear();
        let mut shape = |name: &str, role: TextRole| {
            if self.runs.iter().any(|r| r.name == name && r.role == role) {
                return;
            }
            let font = TextStyle::default().with(|s| {
                s.font_family = if role == TextRole::Tag {
                    "JetBrains Mono".into()
                } else {
                    "Inter Variable".into()
                };
                s.font_weight = fret_core::text::FontWeight::new(match role {
                    TextRole::Title => 650.,
                    TextRole::Body => 500.,
                    TextRole::Tag => 550.,
                });
            });
            let mut style = font.resolve(fret_core::Direction::Ltr, None, 16.);
            style.font_size = match role {
                TextRole::Title => 12.0,
                TextRole::Body => 10.5,
                TextRole::Tag => 9.0,
            } * zoom;
            style.wrap = false;
            let (width, _) = text.measure_intrinsic(
                (tree.id(), pane),
                name,
                style,
                fret_core::layout::AvailableSpace::MaxContent,
                scale,
            );
            let glyphs = text
                .shape_glyph_runs((tree.id(), pane), name, style, None, scale)
                .to_vec();
            self.runs.push(Run {
                name: name.to_owned(),
                role,
                width,
                glyphs,
            });
        };
        for node in graph.nodes.values() {
            shape(node.data, TextRole::Title);
            shape(header_badge(&node.kind), TextRole::Tag);
            if let Some((k, v)) = node_param(node.data) {
                shape(k, TextRole::Tag);
                shape(v, TextRole::Tag);
            }
        }
        for port in graph.ports.values() {
            shape(&port.key, TextRole::Body);
            shape(port.data.ty.tag(), TextRole::Tag);
        }
        shape("BYPASS", TextRole::Tag);
        shape(GROUP_SUBTITLE, TextRole::Tag);
    }

    fn run(&self, name: &str, role: TextRole) -> Option<&Run> {
        self.runs.iter().find(|r| r.name == name && r.role == role)
    }

    fn label(&self, out: &mut DrawList, name: &str, role: TextRole, x: f32, y: f32, color: Color) {
        if let Some(run) = self.run(name, role) {
            out.push_glyph_run_at(&run.glyphs, color, (x, y));
        }
    }

    fn label_right(
        &self,
        out: &mut DrawList,
        name: &str,
        role: TextRole,
        right_x: f32,
        y: f32,
        color: Color,
    ) {
        if let Some(run) = self.run(name, role) {
            out.push_glyph_run_at(&run.glyphs, color, (right_x - run.width, y));
        }
    }

    fn paint(&self, out: &mut DrawList, frame: &jellyflow::FramePlan) {
        let z = frame.viewport.zoom;
        let pal = self.palette;
        let quad = |out: &mut DrawList,
                    rect: Rect,
                    fill: Color,
                    border: Color,
                    border_w: f32,
                    corners: Corners,
                    shadow: Option<BoxShadow>| {
            let decoration = shadow.map(|s| {
                out.push_decoration_view(
                    QuadDecorationView::default().with(|d| d.shadows = std::slice::from_ref(&s)),
                )
            });
            out.push_quad(
                rect,
                fill,
                BorderWidths::all(border_w),
                1.0,
                QuadPaint::default().with(|p| {
                    p.border_color = border;
                    p.corners = corners;
                    p.decoration = decoration;
                }),
            );
        };

        // 1. Comment group header labels (group frame itself is already painted behind wires).
        for item in &frame.backdrop_nodes {
            let Some(node) = self.nodes.iter().find(|n| n.id == item.id) else {
                continue;
            };
            if z < 0.42 {
                continue;
            }
            let origin = item.screen_top_left;
            let (x, y, w) = (origin.x, origin.y, item.screen_size.width);
            let alpha = 1.0 - 0.55 * item.emphasis_dim;
            self.label(
                out,
                node.data,
                TextRole::Title,
                x + 12. * z,
                y + 7. * z,
                fade(pal.text_primary, alpha),
            );
            if z >= 0.58 {
                self.label_right(
                    out,
                    GROUP_SUBTITLE,
                    TextRole::Tag,
                    x + w - 12. * z,
                    y + 9. * z,
                    fade(pal.text_muted, 0.85 * alpha),
                );
            }
        }

        // 2. Shader Studio foreground node cards (over wires).
        for item in &frame.foreground_nodes {
            let Some(node) = self.nodes.iter().find(|n| n.id == item.id) else {
                continue;
            };
            let origin = item.screen_top_left;
            let (x, y) = (origin.x, origin.y);
            let width = item.screen_size.width;
            let height = item.screen_size.height;
            let accent = category_accent(&node.kind, pal.light);
            let alpha = (1.0 - 0.6 * item.emphasis_dim) * if item.muted { 0.50 } else { 1.0 };
            let radius = (8.0 * z).clamp(4.0, 12.0);
            let border = if item.selected {
                accent
            } else if item.hovered {
                fade(accent, 0.80)
            } else {
                pal.card_border
            };
            let border_w = if item.selected { 1.5 } else { 1.0 };
            let shadow = Some(BoxShadow {
                offset: [0.0, 4.0 * z],
                blur: if item.selected { 18.0 * z } else { 12.0 * z },
                spread: 0.0,
                color: if item.selected {
                    fade(accent, if pal.light { 0.22 } else { 0.28 })
                } else {
                    Color::from_linear(0.0, 0.0, 0.0, if pal.light { 0.10 } else { 0.42 })
                },
                inset: false,
            });
            quad(
                out,
                Rect::new(x, y, width, height),
                fade(pal.card_bg, alpha),
                fade(border, alpha),
                border_w,
                Corners::all(radius),
                shadow,
            );

            // Full rounded category header band (matches Jellyflow Shader Studio cards).
            let header_h = (28.0 * z).min(height * 0.45);
            let header_bg = blend(pal.card_bg, accent, if pal.light { 0.14 } else { 0.26 });
            let inner_r = (radius - border_w).max(0.0);
            quad(
                out,
                Rect::new(
                    x + border_w,
                    y + border_w,
                    (width - 2.0 * border_w).max(0.0),
                    header_h,
                ),
                fade(header_bg, alpha),
                Color::TRANSPARENT,
                0.0,
                Corners {
                    top_left: inner_r,
                    top_right: inner_r,
                    bottom_left: 0.0,
                    bottom_right: 0.0,
                },
                None,
            );
            // Crisp hairline below header.
            quad(
                out,
                Rect::new(
                    x + border_w,
                    y + border_w + header_h,
                    (width - 2.0 * border_w).max(0.0),
                    1.0,
                ),
                fade(blend(pal.card_border, accent, 0.35), alpha),
                Color::TRANSPARENT,
                0.0,
                Corners::default(),
                None,
            );

            if z < 0.38 {
                continue;
            }
            // Glowing header dot + title + right-aligned category tag.
            let dot_d = (6.0 * z).clamp(3.5, 8.0);
            quad(
                out,
                Rect::new(
                    x + 9.0 * z,
                    y + border_w + (header_h - dot_d) * 0.5,
                    dot_d,
                    dot_d,
                ),
                fade(accent, alpha),
                Color::TRANSPARENT,
                0.0,
                Corners::all(dot_d * 0.5),
                None,
            );
            self.label(
                out,
                node.data,
                TextRole::Title,
                x + 19.0 * z,
                y + border_w + (header_h - 14.0 * z) * 0.5,
                fade(pal.text_primary, alpha),
            );
            if z >= 0.62 {
                let tag = if item.muted {
                    "BYPASS"
                } else {
                    header_badge(&node.kind)
                };
                let tag_col = if item.muted {
                    Color::from_srgb8(251, 191, 36, 255)
                } else {
                    fade(pal.text_muted, 0.90 * alpha)
                };
                self.label_right(
                    out,
                    tag,
                    TextRole::Tag,
                    x + width - 9.0 * z,
                    y + border_w + (header_h - 11.0 * z) * 0.5,
                    tag_col,
                );
            }

            if z < 0.52 {
                continue;
            }

            // Inline procedural previews inside Albedo Map, PBR Shader, and Tone Mapper.
            if node.data == "Albedo Map" {
                let gx = x + 10.0 * z;
                let gy = y + 35.0 * z;
                let gw = width - 20.0 * z;
                let gh = 20.0 * z;
                quad(
                    out,
                    Rect::new(gx, gy, gw, gh),
                    pal.canvas_bg,
                    fade(accent, 0.45 * alpha),
                    1.0,
                    Corners::all(4.0 * z),
                    None,
                );
                let cols = 8;
                let cw = (gw - 4.0 * z) / cols as f32;
                let ch = (gh - 4.0 * z) * 0.5;
                for r in 0..2 {
                    for c in 0..cols {
                        let u = c as f32 / (cols - 1) as f32;
                        let v = r as f32;
                        let wave = 0.5 + 0.5 * ((u * 5.2).sin() * (v * 2.1 + 0.6).cos());
                        let col = Color::from_srgb(
                            (0.88 * wave + 0.08).clamp(0.0, 1.0),
                            (0.32 + 0.55 * (1.0 - wave)).clamp(0.0, 1.0),
                            (0.34 + 0.62 * wave).clamp(0.0, 1.0),
                            alpha,
                        );
                        quad(
                            out,
                            Rect::new(
                                gx + 2.0 * z + c as f32 * cw,
                                gy + 2.0 * z + r as f32 * ch,
                                cw.max(1.0),
                                ch.max(1.0),
                            ),
                            col,
                            Color::TRANSPARENT,
                            0.0,
                            Corners::default(),
                            None,
                        );
                    }
                }
            } else if node.data == "PBR Shader" || node.data == "Tone Mapper" {
                let gx = x + 10.0 * z;
                let gy = y + height - 22.0 * z;
                let gw = width - 20.0 * z;
                let gh = 12.0 * z;
                quad(
                    out,
                    Rect::new(gx, gy, gw, gh),
                    pal.canvas_bg,
                    fade(pal.card_border, 0.85 * alpha),
                    1.0,
                    Corners::all(4.0 * z),
                    None,
                );
                let stops = 14;
                let cw = (gw - 4.0 * z) / stops as f32;
                for i in 0..stops {
                    let t = i as f32 / (stops - 1) as f32;
                    let col = if node.data == "PBR Shader" {
                        let angle = t * std::f32::consts::TAU * 0.78 + 0.6;
                        Color::from_srgb(
                            0.52 + 0.44 * angle.cos(),
                            0.52 + 0.44 * (angle - 2.09).cos(),
                            0.56 + 0.42 * (angle + 2.09).cos(),
                            alpha,
                        )
                    } else {
                        let v = t.powf(0.65);
                        Color::from_srgb(
                            (0.14 + 0.84 * v).clamp(0.0, 1.0),
                            (0.16 + 0.66 * v * v).clamp(0.0, 1.0),
                            (0.24 + 0.48 * (1.0 - (t - 0.5).abs() * 1.4).max(0.0)).clamp(0.0, 1.0),
                            alpha,
                        )
                    };
                    quad(
                        out,
                        Rect::new(
                            gx + 2.0 * z + i as f32 * cw,
                            gy + 2.0 * z,
                            cw.max(1.0),
                            gh - 4.0 * z,
                        ),
                        col,
                        Color::TRANSPARENT,
                        0.0,
                        Corners::default(),
                        None,
                    );
                }
            } else if let Some((k, v)) = node_param(node.data) {
                let py = if node.data == "Bloom Mask" {
                    y + 38.0 * z
                } else {
                    y + height - 24.0 * z
                };
                let px = x + 10.0 * z;
                let pw = width - 20.0 * z;
                let ph = 16.0 * z;
                quad(
                    out,
                    Rect::new(px, py, pw, ph),
                    fade(pal.pill_bg, alpha),
                    fade(pal.card_border, 0.55 * alpha),
                    1.0,
                    Corners::all(4.0 * z),
                    None,
                );
                self.label(
                    out,
                    k,
                    TextRole::Tag,
                    px + 6.0 * z,
                    py + 2.5 * z,
                    fade(pal.text_muted, alpha),
                );
                self.label_right(
                    out,
                    v,
                    TextRole::Tag,
                    px + pw - 6.0 * z,
                    py + 2.5 * z,
                    fade(pal.pill_value, alpha),
                );
            }

            // Typed sockets on the card boundary + port labels + colored type badges.
            for &(input, offset, ty, ref key) in &node.ports {
                let px = if input { x } else { x + width };
                let py = y + offset * z;
                let r = 5.0 * z;
                let scol = ty.color(pal.light);
                quad(
                    out,
                    Rect::new(px - r, py - r, 2.0 * r, 2.0 * r),
                    fade(scol, alpha),
                    fade(pal.canvas_bg, alpha),
                    1.5,
                    Corners::all(r),
                    None,
                );
                if input {
                    let label_x = x + 11.0 * z;
                    self.label(
                        out,
                        key,
                        TextRole::Body,
                        label_x,
                        py - 6.5 * z,
                        fade(pal.text_primary, alpha),
                    );
                    if let Some(run) = self.run(key, TextRole::Body)
                        && z >= 0.72
                    {
                        self.label(
                            out,
                            ty.tag(),
                            TextRole::Tag,
                            label_x + run.width + 5.0 * z,
                            py - 5.5 * z,
                            fade(scol, 0.88 * alpha),
                        );
                    }
                } else {
                    let label_right = x + width - 11.0 * z;
                    self.label_right(
                        out,
                        key,
                        TextRole::Body,
                        label_right,
                        py - 6.5 * z,
                        fade(pal.text_primary, alpha),
                    );
                    if let Some(run) = self.run(key, TextRole::Body)
                        && z >= 0.72
                    {
                        self.label_right(
                            out,
                            ty.tag(),
                            TextRole::Tag,
                            label_right - run.width - 5.0 * z,
                            py - 5.5 * z,
                            fade(scol, 0.88 * alpha),
                        );
                    }
                }
            }
        }
    }
}
