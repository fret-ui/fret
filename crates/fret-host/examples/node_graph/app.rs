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
use fret_graph::{GraphPaint, jellyflow_adapter::JellyflowFretBridge};
use fret_host::{
    SurfaceId,
    session::{
        ClipboardService, FrameRequests, HostApp, HostCommand, HostedSurface, SharedGpuContext,
    },
};
use fret_render::{BorderWidths, Color, Corners, DrawList, PositionedGlyph, QuadPaint, Rect};
use jellyflow::{
    CanvasA11yFormatter, CanvasEngine, CanvasPoint, CanvasProfile, CanvasRect, CanvasSize,
    ChangeBatch, Edge, EdgeCrossingPolicy, EdgeMarkerKind, EdgeRoute, FocusOptions, Graph,
    GraphChange, GraphSource, GraphStore, MeasuredPort, MiniMapA11ySummary, Node, NodeA11yContext,
    NodeId as CardId, NodeMeasurement, OffscreenIndicatorPolicy, Port, PortDirection,
    PortMeasurement, SelectionA11yContext, TabNavigationPolicy, ViewPoint,
};
use std::rc::Rc;

type Bridge = JellyflowFretBridge<&'static str, (), f32>;
type Document = Graph<&'static str, (), f32>;
const CARD_WIDTH: f32 = 172.;
const ARROW: EdgeMarkerKind = EdgeMarkerKind::ArrowClosed;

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
    let mut connect = |from, output, oy, to, input, iy| {
        let src = graph.add_port(Port::with_data(from, output, PortDirection::Out, oy));
        let dst = graph.add_port(Port::with_data(to, input, PortDirection::In, iy));
        graph.add_edge(
            Edge::between_ports(from, src, to, dst)
                .with_route(EdgeRoute::workflow_bezier())
                .with_target_marker(ARROW),
        );
    };
    connect(color, "sRGB", 74., shader, "Base color", 68.);
    connect(normal, "Vector", 74., shader, "Normal", 98.);
    connect(rough, "Value", 74., shader, "Roughness", 128.);
    connect(shader, "Color", 68., bloom, "HDR", 68.);
    connect(shader, "Beauty", 162., tone, "Source", 102.);
    connect(mask, "Alpha", 74., bloom, "Mask", 98.);
    connect(bloom, "Glow", 98., tone, "Bloom", 68.);
    connect(tone, "LDR", 102., export, "RGB", 74.);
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
        format!("Compositor overview, {} nodes", summary.total_nodes)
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
    let store = GraphStore::new(graph).with_edge_defaults(EdgeRoute::workflow_bezier(), ARROW);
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
            .with_a11y_formatter(Rc::new(Labels)),
    )
}

fn measure(
    store: &GraphStore<&'static str, (), f32>,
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
                        CanvasPoint::new(x - 6., p.data - 6.),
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
            .ok_or("Cannot mount compositor")?;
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
                // Reuse Jellyflow's shortcut handling, including its guarded local history.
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
        self.paint = GraphPaint {
            background: bg.background,
            grid_minor: fade(card.border_color, 0.035),
            grid_major: fade(card.border_color, 0.09),
            group: fade(bg.border_color, 0.62),
            node: card.background,
            header: fade(card.border_color, 0.5),
            port: wire.text_color,
            selection: wire.border_color,
            selection_fill: fade(wire.border_color, 0.16),
            connection_ok: signals.text_color,
            connection_rejected: signals.border_color,
            ..self.paint
        };
        self.cards.ink = [
            bg.text_color,
            card.text_color,
            wire.text_color,
            signals.text_color,
            signals.background,
        ];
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
        // Input publication also flushes mounts. Advancing then would cancel a
        // released pointer before handle_input can validate its release receipt.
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
// Shape once for each zoom and display scale. Panning and selection reuse the runs.
#[derive(Default)]
struct Cards {
    ink: [Color; 5],
    scale: Option<(f32, f32, jellyflow::GraphId, u64)>,
    nodes: Vec<Card>,
    runs: Vec<Run>,
}
struct Card {
    id: CardId,
    data: &'static str,
    kind: String,
    ports: Vec<(bool, f32, String)>,
}
struct Run {
    name: String,
    title: bool,
    glyphs: Vec<PositionedGlyph>,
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
                    .map(|p| (p.direction == PortDirection::In, p.data, p.key.clone()))
                    .collect(),
            });
        }
        self.runs.clear();
        let mut shape = |name: &str, title: bool| {
            if self.runs.iter().any(|r| r.name == name && r.title == title) {
                return;
            }
            let font = TextStyle::default().with(|s| {
                s.font_family = "Inter Variable".into();
                s.font_weight = fret_core::text::FontWeight::new(if title { 650. } else { 480. });
            });
            let mut style = font.resolve(fret_core::Direction::Ltr, None, 16.);
            style.font_size = if title { 14. } else { 11.5 } * zoom;
            style.wrap = false;
            let glyphs = text
                .shape_glyph_runs((tree.id(), pane), name, style, None, scale)
                .to_vec();
            self.runs.push(Run {
                name: name.to_owned(),
                title,
                glyphs,
            });
        };
        for node in graph.nodes.values() {
            shape(node.data, true);
            shape(&node.kind, false);
        }
        for port in graph.ports.values() {
            shape(&port.key, false);
        }
        shape("Muted", false);
    }
    fn label(&self, out: &mut DrawList, name: &str, title: bool, x: f32, y: f32, color: Color) {
        if let Some(run) = self
            .runs
            .iter()
            .find(|r| r.name == name && r.title == title)
        {
            out.push_glyph_run_at(&run.glyphs, color, (x, y));
        }
    }
    fn paint(&self, out: &mut DrawList, frame: &jellyflow::FramePlan) {
        let z = frame.viewport.zoom;
        let [primary, secondary, blue, green, gold] = self.ink;
        let block = |out: &mut DrawList, rect: Rect, fill: Color, radius: f32| {
            out.push_quad(
                rect,
                fill,
                BorderWidths::default(),
                1.,
                QuadPaint::default().with(|p| p.corners = Corners::all(radius)),
            )
        };
        for item in frame.backdrop_nodes.iter().chain(&frame.foreground_nodes) {
            let Some(node) = self.nodes.iter().find(|n| n.id == item.id) else {
                continue;
            };
            let origin = item.screen_top_left;
            let (x, y) = (origin.x, origin.y);
            let width = item.screen_size.width;
            let accent = match node.kind.as_str() {
                "Texture" | "Scalar" => green,
                "Post-process" | "Color grading" => gold,
                _ => blue,
            };
            let alpha = if item.muted { 0.55 } else { 1. };
            if item.is_container {
                self.label(out, node.data, true, x + 18. * z, y + 14. * z, secondary);
                continue;
            }
            block(
                out,
                Rect::new(x + 4. * z, y + 4., width - 8. * z, 4.),
                fade(accent, alpha),
                2.,
            );
            if z < 0.38 {
                continue;
            }
            self.label(
                out,
                node.data,
                true,
                x + 14. * z,
                y + 16. * z,
                fade(primary, alpha),
            );
            if z < 0.52 {
                continue;
            }
            self.label(
                out,
                if item.muted { "Muted" } else { &node.kind },
                false,
                x + 14. * z,
                y + 36. * z,
                accent,
            );
            block(
                out,
                Rect::new(x + 12. * z, y + 56. * z, width - 24. * z, 1.),
                fade(secondary, 0.19),
                0.,
            );
            for &(input, offset, ref key) in &node.ports {
                let px = if input { x } else { x + width };
                let py = y + offset * z;
                let r = 5. * z;
                block(
                    out,
                    Rect::new(px - r, py - r, 2. * r, 2. * r),
                    fade(accent, alpha),
                    r,
                );
                self.label(
                    out,
                    key,
                    false,
                    x + if input { 14. } else { 112. } * z,
                    py - 8. * z,
                    fade(primary, alpha),
                );
            }
        }
    }
}
