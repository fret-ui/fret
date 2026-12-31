//! Real-GPU stage benchmarks for large `fret-graph` shader-graph scenes (500 nodes / 1,000 wires).
#![forbid(unsafe_code)]

use fret_base::{BaseRuntime, CONTROL_TAGS};
use fret_bench::{
    Report,
    fret_support::{FrameOutput, offscreen::Offscreen},
    print_reports,
    profile::{ChromeTraceRecorder, FrameTimeline, GpuMetrics, measure_frame, profile_with},
    samples, wanted, warmup,
};
use fret_core::{
    InputEvent, InputOrigin, NodeId, PointerButton, PointerId, UiTree,
    input::{PointerPhase, ShortcutPlatform},
    layout::{LayoutPass, ViewportMetrics},
    paint::{PaintCache, extract_draw_list_with_overlay},
};
use fret_data::{DataStore, patch::MountOptions, runtime::MountedBundle};
use fret_graph::{
    EdgeInk, GRAPH_CANVAS_TAG, GRAPH_GRID_MATERIAL, GRAPH_GRID_SHADER_WGSL, GRAPH_WIRE_MATERIAL,
    GRAPH_WIRE_SHADER_WGSL, GraphPaint, JellyflowFretBridge,
    jellyflow::{
        CanvasEngine, CanvasPoint, CanvasProfile, CanvasRect, CanvasSize, Edge, EdgeCrossingPolicy,
        EdgeId, EdgeMarkerKind, EdgeRoute, EdgeVisualRole, Graph, GraphStore, MotionProfile, Node,
        NodeId as GraphNodeId, NodeLod, OffscreenIndicatorPolicy, Port, PortDirection, PortId,
        ViewportTransform,
    },
};
use fret_host::driver_core::{DriverInput, InputTarget, dispatch_input};
use fret_render::{ClipShape, Color, DrawCmd, MaterialId, Rect};
use serde_json::{Value, json};
use std::{env, time::Instant};

const SIZE: [u32; 2] = [1280, 800];
const PANE_UI: &str = r#"@fret(1)
export component Main() {
    stack(w: 1280px, h: 800px) {
        render_slot(key: "pane", size: .fill, hit: .opaque, focusable: true, a11y_label: "Shader Graph")
        render_slot(key: "feedback", size: .fill, hit: .none)
    }
}
"#;

const COLS: usize = 25;
const ROWS: usize = 20;
const NODE_COUNT: usize = COLS * ROWS; // 500 foreground nodes
const EDGE_COUNT: usize = NODE_COUNT * 2; // 1,000 crossing shader-noodle wires

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Case {
    Cold,
    PanGpu,
    PanCpuFallback,
    ZoomLodSweep,
    ZoomCpuFallback,
    DragNode,
    DragNodeCpuFallback,
}

use Case::*;

const CASES: [Case; 7] = [
    Cold,
    PanGpu,
    PanCpuFallback,
    ZoomLodSweep,
    ZoomCpuFallback,
    DragNode,
    DragNodeCpuFallback,
];

impl Case {
    fn id(self) -> &'static str {
        match self {
            Cold => "NodeGraph500.cold",
            PanGpu => "NodeGraph500.pan_120hz",
            PanCpuFallback => "NodeGraph500.pan_cpu_fallback_120hz",
            ZoomLodSweep => "NodeGraph500.zoom_120hz",
            ZoomCpuFallback => "NodeGraph500.zoom_cpu_fallback_120hz",
            DragNode => "NodeGraph500.drag_node_120hz",
            DragNodeCpuFallback => "NodeGraph500.drag_node_cpu_fallback_120hz",
        }
    }

    fn matches_prefix(self, prefix: &str) -> bool {
        !prefix.is_empty() && self.id().starts_with(prefix)
    }

    fn hz(self) -> Option<u32> {
        match self {
            Cold => None,
            _ => Some(120),
        }
    }

    fn uses_gpu_materials(self) -> bool {
        !matches!(self, PanCpuFallback | ZoomCpuFallback | DragNodeCpuFallback)
    }
}

#[derive(Clone, Copy, Debug)]
struct NodeMeta {
    lane: u8,
}

fn node_accent(node: &Node<NodeMeta>, selected: bool, paint: &GraphPaint) -> Option<Color> {
    if selected {
        return Some(paint.selection);
    }
    let palette = [
        Color::from_srgb8(116, 152, 232, 255),
        Color::from_srgb8(146, 118, 224, 255),
        Color::from_srgb8(74, 188, 140, 255),
        Color::from_srgb8(216, 156, 92, 255),
        Color::from_srgb8(204, 108, 118, 255),
    ];
    Some(palette[usize::from(node.data.lane) % palette.len()])
}

fn edge_ink(
    graph: &Graph<NodeMeta, (), ()>,
    id: EdgeId,
    role: EdgeVisualRole,
    paint: &GraphPaint,
) -> Option<EdgeInk> {
    let edge = graph.edges.get(&id)?;
    let start = graph
        .nodes
        .get(&edge.source)
        .and_then(|n| node_accent(n, false, paint))
        .unwrap_or(paint.port);
    let end = graph
        .nodes
        .get(&edge.target)
        .and_then(|n| node_accent(n, false, paint))
        .unwrap_or(paint.selection);
    let width = match role {
        EdgeVisualRole::Selected => 3.0,
        EdgeVisualRole::Hovered | EdgeVisualRole::Emphasized => 2.6,
        _ => 1.9,
    };
    Some(EdgeInk::gradient(start, end).with_width(width))
}

fn build_shader_graph() -> (Graph<NodeMeta, (), ()>, GraphNodeId) {
    let mut graph = Graph::new();
    let mut groups = Vec::with_capacity(10);
    for g in 0..10usize {
        let gx = (g % 5) as f32 * 1160.0 - 24.0;
        let gy = (g / 5) as f32 * 1440.0 - 32.0;
        let id = graph.add_node(
            Node::container_frame(
                "Group",
                CanvasRect::new(CanvasPoint::new(gx, gy), CanvasSize::new(1110.0, 1380.0)),
                NodeMeta {
                    lane: (g % 5) as u8,
                },
            )
            .with_id(GraphNodeId::from_u64(1 + g as u64)),
        );
        groups.push(id);
    }

    let mut nodes = Vec::with_capacity(NODE_COUNT);
    let mut out_ports = Vec::with_capacity(NODE_COUNT);
    let mut in_ports = Vec::with_capacity(NODE_COUNT);

    for row in 0..ROWS {
        for col in 0..COLS {
            let idx = row * COLS + col;
            let group = groups[(row / 10) * 5 + (col / 5)];
            let x = col as f32 * 232.0 + if row % 2 == 1 { 42.0 } else { 0.0 };
            let y = row as f32 * 142.0;
            let node = Node::new(
                "ShaderOp",
                CanvasPoint::new(x, y),
                NodeMeta {
                    lane: ((col + row) % 5) as u8,
                },
            )
            .with_id(GraphNodeId::from_u64(100 + idx as u64))
            .with_fixed_size(CanvasSize::new(164.0, 88.0))
            .with_container(group);
            let id = graph.add_node(node);
            let p_in = graph.add_port(
                Port::new(id, "in", PortDirection::In)
                    .with_id(PortId::from_u64(10_000 + (idx * 2) as u64)),
            );
            let p_out = graph.add_port(
                Port::new(id, "out", PortDirection::Out)
                    .with_id(PortId::from_u64(10_000 + (idx * 2 + 1) as u64)),
            );
            nodes.push(id);
            in_ports.push(p_in);
            out_ports.push(p_out);
        }
    }

    // Two deterministic wires per node (horizontal neighbor + diagonal cross-row wire)
    // with stable EdgeIds guarantee identical crossing order and Halo gaps across paired runs.
    let mut edge_seq = 0u64;
    for row in 0..ROWS {
        for col in 0..COLS {
            let i = row * COLS + col;
            let next_col = (col + 1) % COLS;
            let diag_row = (row + 1) % ROWS;
            let cross_row = (row + 2) % ROWS;
            let target_a = diag_row * COLS + next_col;
            let target_b = cross_row * COLS + ((col + 2) % COLS);
            for target in [target_a, target_b] {
                edge_seq += 1;
                graph.add_edge(
                    Edge::between_ports(nodes[i], out_ports[i], nodes[target], in_ports[target])
                        .with_id(EdgeId::from_u64(100_000 + edge_seq))
                        .with_route(EdgeRoute::shader_noodle())
                        .with_target_marker(EdgeMarkerKind::None),
                );
            }
        }
    }

    let drag_target = nodes[3 * COLS + 3];
    (graph, drag_target)
}

struct Scene {
    case: Case,
    tree: UiTree,
    store: DataStore,
    controls: BaseRuntime,
    #[allow(dead_code)]
    mount: MountedBundle,
    active_touches: Vec<PointerId>,
    root: NodeId,
    pane: NodeId,
    bridge: JellyflowFretBridge<NodeMeta, (), ()>,
    paint_cache: PaintCache,
    output: FrameOutput,
    drag_target: GraphNodeId,
    drag_active: bool,
    drag_pos: [f32; 2],
    now_ns: u64,
    grid_material: Option<MaterialId>,
    wire_material: Option<MaterialId>,
    max_wire_polygon_clips: usize,
    max_push_transforms: usize,
    max_crossing_gaps: usize,
    max_quad_commands: usize,
    max_material_commands: usize,
    max_paint_allocated_bytes: u64,
    seen_full: bool,
    seen_compact: bool,
    seen_overview: bool,
}

impl Scene {
    fn new(
        case: Case,
        grid_material: Option<MaterialId>,
        wire_material: Option<MaterialId>,
    ) -> Self {
        let mut tags = CONTROL_TAGS.to_vec();
        tags.push(GRAPH_CANVAS_TAG);
        let compiled = fret_bench::fret_support::compile(PANE_UI, &tags);
        let mut tree = UiTree::new();
        tree.set_shortcut_platform(ShortcutPlatform::Control);
        let mut store = DataStore::new();
        let mount = compiled
            .mount(
                &mut tree,
                &mut store,
                "Main",
                MountOptions {
                    track_changes: true,
                    ..Default::default()
                },
            )
            .expect("mount pane");
        let root = mount.root();
        let mut controls = BaseRuntime::default();
        controls
            .attach(&mut tree, &mut store, &mount)
            .expect("attach controls");
        let pane = tree.find_by_key(root, "pane").expect("pane node");
        let feedback = tree.find_by_key(root, "feedback").expect("feedback node");

        let mut output = FrameOutput::default();
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([SIZE[0] as f32, SIZE[1] as f32]))
                .with_text(&mut output.text, 1.0),
        );

        let (graph, drag_target) = build_shader_graph();
        let mut profile = CanvasProfile::shader_graph().with_motion(MotionProfile::instant());
        profile.scene.edge_crossings = EdgeCrossingPolicy::Halo {
            width_px: 14.0,
            max_crossings: 256,
        };
        profile.scene.offscreen_indicators = OffscreenIndicatorPolicy::standard();
        profile.scene.compact_zoom = Some(0.72);
        profile.scene.overview_zoom = Some(0.32);

        let mut engine = CanvasEngine::new(profile);
        let initial_viewport = match case {
            DragNode | DragNodeCpuFallback => {
                ViewportTransform::new(CanvasPoint::new(-260.0, -180.0), 1.0).unwrap()
            }
            _ => ViewportTransform::new(CanvasPoint::new(-420.0, -240.0), 0.92).unwrap(),
        };
        engine.set_viewport(initial_viewport);

        let graph_store = GraphStore::new(graph)
            .with_edge_defaults(EdgeRoute::shader_noodle(), EdgeMarkerKind::None);

        let mut paint = GraphPaint::dark();
        if case.uses_gpu_materials() {
            paint.grid_material = grid_material;
            paint.wire_material = wire_material;
        }

        let mut bridge = JellyflowFretBridge::mount(&mut tree, &mount, pane, engine, graph_store)
            .expect("mount bridge")
            .with_edge_style(edge_ink)
            .with_node_accent(node_accent);
        bridge.set_paint(paint);
        assert!(bridge.set_feedback_slot(&tree, Some(feedback)));

        let mut scene = Self {
            case,
            tree,
            store,
            controls,
            mount,
            active_touches: Vec::new(),
            root,
            pane,
            bridge,
            paint_cache: PaintCache::new(),
            output,
            drag_target,
            drag_active: false,
            drag_pos: [0.0, 0.0],
            now_ns: 0,
            grid_material,
            wire_material,
            max_wire_polygon_clips: 0,
            max_push_transforms: 0,
            max_crossing_gaps: 0,
            max_quad_commands: 0,
            max_material_commands: 0,
            max_paint_allocated_bytes: 0,
            seen_full: false,
            seen_compact: false,
            seen_overview: false,
        };

        if case != Cold {
            scene.step_update();
            scene.step_paint();
        }
        scene
    }

    fn reset_observations(&mut self) {
        self.max_wire_polygon_clips = 0;
        self.max_push_transforms = 0;
        self.max_crossing_gaps = 0;
        self.max_quad_commands = 0;
        self.max_material_commands = 0;
        self.max_paint_allocated_bytes = 0;
        self.seen_full = false;
        self.seen_compact = false;
        self.seen_overview = false;
    }

    fn send_pointer(&mut self, event: InputEvent) {
        let response = dispatch_input(
            InputTarget {
                tree: &mut self.tree,
                store: &mut self.store,
                controls: &mut self.controls,
                root: self.root,
                active_touches: &mut self.active_touches,
            },
            DriverInput {
                event: &event,
                origin: InputOrigin::Real,
                scroll: None,
                pointer: (None, None),
            },
            |_| None,
        );
        self.bridge.handle_input(
            &mut self.tree,
            self.root,
            &event,
            &response,
            self.now_ns,
            false,
        );
    }

    fn input(&mut self, i: usize) {
        self.now_ns += 8_333_333;
        match self.case {
            Cold => {}
            PanGpu | PanCpuFallback => {
                // Smooth figure-8 pan across dense crossing region; completes one full Lissajous
                // orbit within the 16-frame warmup window so steady-state buffers never regrow.
                let phase = (i as f32) * (std::f32::consts::TAU / 16.0);
                let pan_x = -620.0 + phase.cos() * 260.0;
                let pan_y = -360.0 + (phase * 2.0).sin() * 190.0;
                let vp = ViewportTransform::new(CanvasPoint::new(pan_x, pan_y), 0.92).unwrap();
                self.bridge.set_viewport(&mut self.tree, vp);
            }
            ZoomLodSweep | ZoomCpuFallback => {
                // Sweep continuously from Full (1.15) -> Compact (0.60) -> Overview (0.22) -> Full.
                let t = (i % 64) as f32 / 63.0;
                let wave = 0.5 - 0.5 * (t * std::f32::consts::TAU).cos();
                let zoom = 1.15 * (0.22f32 / 1.15).powf(wave);
                let pan_x = -180.0 * zoom;
                let pan_y = -110.0 * zoom;
                let vp = ViewportTransform::new(CanvasPoint::new(pan_x, pan_y), zoom).unwrap();
                self.bridge.set_viewport(&mut self.tree, vp);
            }
            DragNode | DragNodeCpuFallback => {
                if !self.drag_active {
                    let frame = self.bridge.frame().expect("warm frame before drag");
                    let target = frame
                        .foreground_nodes
                        .iter()
                        .find(|n| n.id == self.drag_target)
                        .expect("drag target node visible");
                    let start = [
                        target.screen_top_left.x + target.screen_size.width * 0.5,
                        target.screen_top_left.y + target.screen_size.height * 0.5,
                    ];
                    let down =
                        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start);
                    self.send_pointer(down);
                    self.drag_pos = start;
                    self.drag_active = true;
                } else {
                    // Complete one full drag orbit within the 16-frame warmup window so
                    // steady-state crossing counts stay bounded across all measured frames.
                    let phase = (i as f32) * (std::f32::consts::TAU / 16.0);
                    let dx = phase.cos() * 14.0;
                    let dy = phase.sin() * 10.0;
                    self.drag_pos[0] += dx;
                    self.drag_pos[1] += dy;
                    let mv = PointerPhase::Move([dx, dy]).at(PointerId::Mouse, self.drag_pos);
                    self.send_pointer(mv);
                }
            }
        }
    }

    fn step_update(&mut self) {
        let pane_bounds = self.tree.bounds(self.pane).unwrap_or(Rect::new(
            0.,
            0.,
            SIZE[0] as f32,
            SIZE[1] as f32,
        ));
        self.bridge
            .update_frame(pane_bounds, |_, _, _| {})
            .expect("update graph frame");
    }

    fn step_paint(&mut self) {
        self.output.list.clear();
        extract_draw_list_with_overlay(
            &self.tree,
            self.root,
            &mut self.output.text,
            &mut self.paint_cache,
            1.0,
            &mut self.output.list,
            &mut self.bridge,
        );
    }

    fn observe(&mut self) {
        let mut polygon_clips = 0usize;
        let mut push_transforms = 0usize;
        let mut quad_commands = 0usize;
        let mut material_commands = 0usize;
        for cmd in self.output.list.commands() {
            match cmd {
                DrawCmd::PushClip(ClipShape::Polygon(_)) => polygon_clips += 1,
                DrawCmd::PushTransform(_) => push_transforms += 1,
                DrawCmd::SdfQuad { .. } => quad_commands += 1,
                DrawCmd::CustomMaterial { .. } => material_commands += 1,
                _ => {}
            }
        }
        // Offscreen indicators draw 1 triangle clip each; any polygon clip beyond those
        // would indicate a wire fell back to per-segment polygon clipping.
        let indicator_triangles = self
            .bridge
            .frame()
            .map_or(0, |f| f.offscreen_indicators().len());
        let wire_polygon_clips = polygon_clips.saturating_sub(indicator_triangles);
        self.max_wire_polygon_clips = self.max_wire_polygon_clips.max(wire_polygon_clips);
        self.max_push_transforms = self.max_push_transforms.max(push_transforms);
        self.max_quad_commands = self.max_quad_commands.max(quad_commands);
        self.max_material_commands = self.max_material_commands.max(material_commands);
        if let Some(frame) = self.bridge.frame() {
            match frame.lod {
                NodeLod::Full => self.seen_full = true,
                NodeLod::Compact => self.seen_compact = true,
                NodeLod::Overview => self.seen_overview = true,
            }
            let gaps: usize = frame
                .edge_plan
                .resting_edges
                .iter()
                .chain(&frame.edge_plan.elevated_edges)
                .map(|e| frame.edge_plan.crossing_gaps(e).len())
                .sum();
            self.max_crossing_gaps = self.max_crossing_gaps.max(gaps);
        }
    }

    fn frame(
        &mut self,
        i: usize,
        render: impl FnOnce(&FrameOutput) -> (GpuMetrics, Instant, Instant),
    ) -> (GpuMetrics, FrameTimeline, u64) {
        let mut cpu_allocated_bytes = 0u64;
        let t0 = Instant::now();
        let input_alloc = allocation_counter::measure(|| self.input(i));
        cpu_allocated_bytes += input_alloc.bytes_total as u64;
        let t1 = Instant::now();
        let ctrl_alloc = allocation_counter::measure(|| {
            self.bridge.advance(&mut self.tree, self.now_ns);
        });
        cpu_allocated_bytes += ctrl_alloc.bytes_total as u64;
        let t2 = Instant::now();
        // No blueprint VM flush needed on canvas-only interactions.
        let t3 = Instant::now();
        let layout_alloc = allocation_counter::measure(|| {
            self.step_update();
        });
        cpu_allocated_bytes += layout_alloc.bytes_total as u64;
        let t4 = Instant::now();
        let paint_alloc = allocation_counter::measure(|| {
            self.step_paint();
        });
        let paint_bytes = paint_alloc.bytes_total as u64;
        self.max_paint_allocated_bytes = self.max_paint_allocated_bytes.max(paint_bytes);
        cpu_allocated_bytes += paint_bytes;
        let t5 = Instant::now();
        let (gpu, prepared, completed) = render(&self.output);
        let timeline = FrameTimeline {
            setup: None,
            input: t0..t1,
            controls: t1..t2,
            vm_flush: t2..t3,
            layout_text: t3..t4,
            paint_extract: t4..t5,
            wgpu_prepare: t5..prepared,
            wgpu_render: prepared..completed,
        };
        (gpu, timeline, cpu_allocated_bytes)
    }

    fn details(&self, gpu_receipt: Value) -> Value {
        json!({
            "nodes": NODE_COUNT,
            "edges": EDGE_COUNT,
            "render_mode": if self.case.uses_gpu_materials()
                && self.grid_material.is_some()
                && self.wire_material.is_some()
            {
                "gpu_batched_grid_and_wires"
            } else {
                "cpu_sdf_dots_and_transform_wires"
            },
            "max_wire_polygon_clips": self.max_wire_polygon_clips,
            "max_push_transforms": self.max_push_transforms,
            "max_crossing_gaps": self.max_crossing_gaps,
            "max_quad_commands": self.max_quad_commands,
            "max_material_commands": self.max_material_commands,
            "max_paint_allocated_bytes": self.max_paint_allocated_bytes,
            "lods_seen": {
                "full": self.seen_full,
                "compact": self.seen_compact,
                "overview": self.seen_overview,
            },
            "gpu": gpu_receipt,
        })
    }
}

fn run(case: Case, trace: &mut ChromeTraceRecorder) -> Report {
    let mut gpu = Offscreen::new(SIZE, false).expect("offscreen wgpu adapter");
    let grid_material = gpu.register_quad_material(GRAPH_GRID_MATERIAL, GRAPH_GRID_SHADER_WGSL);
    let wire_material = gpu.register_quad_material(GRAPH_WIRE_MATERIAL, GRAPH_WIRE_SHADER_WGSL);
    if case.uses_gpu_materials() {
        assert!(
            grid_material.is_some() && wire_material.is_some(),
            "{}: expected GPU quad materials to register",
            case.id()
        );
    }
    let mut scene = Scene::new(case, grid_material, wire_material);
    let (warm, count) = if case == Cold {
        (0, 1)
    } else {
        (
            warmup(),
            env::var_os("FRET_BENCH_SAMPLES").map_or(64, |_| samples()),
        )
    };
    let report = profile_with(case.id(), warm, count, case.hz(), trace, |i| {
        if i == warm {
            scene.reset_observations();
        }
        let measured = measure_frame(|| {
            scene.frame(i, |output| {
                gpu.resize(SIZE);
                gpu.render_stamped(output)
            })
        });
        if i >= warm {
            scene.observe();
        }
        measured
    });
    let profile = report.profile().expect("profile summary");
    assert_eq!(
        scene.max_wire_polygon_clips,
        0,
        "{}: uniform Halo wires must emit 0 polygon clips",
        case.id()
    );
    assert!(
        scene.max_crossing_gaps > 0,
        "{}: expected visible Halo wire crossing gaps",
        case.id()
    );
    if case.uses_gpu_materials() {
        assert!(
            scene.max_material_commands > 100,
            "{}: expected procedural grid + batched wire material commands",
            case.id()
        );
        assert_eq!(
            profile.gpu_metrics.batch_breaks.transform_change,
            0,
            "{}: batched GPU wires must have 0 transform_change batch breaks",
            case.id()
        );
    } else {
        assert_eq!(scene.max_material_commands, 0);
        assert_eq!(profile.gpu_metrics.custom_materials, 0);
    }
    if matches!(
        case,
        PanGpu | PanCpuFallback | DragNode | DragNodeCpuFallback
    ) {
        assert_eq!(
            scene.max_paint_allocated_bytes,
            0,
            "{}: warm paint extraction must allocate 0 B on CPU",
            case.id()
        );
    }
    if matches!(case, ZoomLodSweep | ZoomCpuFallback) && count >= 64 {
        assert!(
            scene.seen_full && scene.seen_compact && scene.seen_overview,
            "{}: zoom sweep must exercise Full, Compact, and Overview LODs",
            case.id()
        );
    }
    report.with_details(scene.details(gpu.receipt()))
}

fn main() {
    let mut trace = ChromeTraceRecorder::from_env();
    let mut reports = Vec::new();
    let filter = env::var("FRET_BENCH_WORKLOAD").ok();
    for case in CASES {
        if wanted(case.id())
            || filter
                .as_deref()
                .is_some_and(|prefix| case.matches_prefix(prefix))
        {
            reports.push(run(case, &mut trace));
        }
    }
    assert!(!reports.is_empty(), "unknown FRET_BENCH_WORKLOAD");
    trace.write().expect("write Chrome trace");
    print_reports("graph-bench", &reports);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_gpu(_: &FrameOutput) -> (GpuMetrics, Instant, Instant) {
        let now = Instant::now();
        (GpuMetrics::default(), now, now)
    }

    #[test]
    fn gpu_materials_eliminate_wire_transforms_and_pan_paint_is_zero_alloc() {
        let mut gpu_scene = Scene::new(PanGpu, Some(MaterialId(7)), Some(MaterialId(8)));
        let mut cpu_scene = Scene::new(PanCpuFallback, None, None);

        for i in 0..16 {
            gpu_scene.frame(i, fake_gpu);
            cpu_scene.frame(i, fake_gpu);
        }
        gpu_scene.reset_observations();
        cpu_scene.reset_observations();

        for i in 16..32 {
            gpu_scene.frame(i, fake_gpu);
            gpu_scene.observe();
            cpu_scene.frame(i, fake_gpu);
            cpu_scene.observe();
        }

        assert_eq!(
            gpu_scene.max_paint_allocated_bytes, 0,
            "warm pan paint extraction allocated on CPU"
        );
        assert_eq!(
            cpu_scene.max_paint_allocated_bytes, 0,
            "warm CPU-fallback pan paint extraction allocated on CPU"
        );
        assert_eq!(gpu_scene.max_wire_polygon_clips, 0);
        assert_eq!(cpu_scene.max_wire_polygon_clips, 0);
        assert!(gpu_scene.max_crossing_gaps > 0);
        assert!(gpu_scene.max_material_commands > 100);
        assert_eq!(cpu_scene.max_material_commands, 0);
        // Pane + feedback use at most 2 outer transforms; CPU fallback pushes thousands of per-segment transforms.
        assert!(
            gpu_scene.max_push_transforms <= 2,
            "expected <= 2 transforms with batched wire material, got {}",
            gpu_scene.max_push_transforms
        );
        assert!(
            cpu_scene.max_push_transforms > 2_000,
            "expected CPU fallback to emit >2,000 per-segment transforms, got {}",
            cpu_scene.max_push_transforms
        );
    }

    #[test]
    fn zoom_sweep_hits_all_three_lods_without_polygon_clips() {
        for (case, grid, wire) in [
            (ZoomLodSweep, Some(MaterialId(7)), Some(MaterialId(8))),
            (ZoomCpuFallback, None, None),
        ] {
            let mut scene = Scene::new(case, grid, wire);
            assert!(matches!(
                scene.bridge.engine().profile().scene.edge_crossings,
                EdgeCrossingPolicy::Halo { .. }
            ));
            for i in 0..64 {
                scene.frame(i, fake_gpu);
                scene.observe();
            }
            assert!(scene.seen_full && scene.seen_compact && scene.seen_overview);
            assert_eq!(scene.max_wire_polygon_clips, 0);
            assert!(scene.max_crossing_gaps > 0);
            if case.uses_gpu_materials() {
                assert!(scene.max_push_transforms <= 2);
            } else {
                assert!(scene.max_push_transforms > 2_000);
            }
        }
    }

    #[test]
    fn drag_node_reroutes_wires_live_without_polygon_clips() {
        for (case, grid, wire) in [
            (DragNode, Some(MaterialId(7)), Some(MaterialId(8))),
            (DragNodeCpuFallback, None, None),
        ] {
            let mut scene = Scene::new(case, grid, wire);
            let before = scene
                .bridge
                .frame()
                .unwrap()
                .foreground_nodes
                .iter()
                .find(|n| n.id == scene.drag_target)
                .unwrap()
                .screen_top_left;
            for i in 0..24 {
                scene.frame(i, fake_gpu);
                scene.observe();
            }
            let after = scene
                .bridge
                .frame()
                .unwrap()
                .foreground_nodes
                .iter()
                .find(|n| n.id == scene.drag_target)
                .unwrap()
                .screen_top_left;
            assert!(scene.bridge.engine().has_active_gesture());
            assert_ne!(after, before);
            assert_eq!(scene.max_wire_polygon_clips, 0);
            assert!(scene.max_crossing_gaps > 0);
        }
    }

    #[test]
    fn paired_gpu_and_cpu_fallback_workloads_process_identical_crossings() {
        for (gpu_case, cpu_case, frames) in [
            (PanGpu, PanCpuFallback, 24),
            (ZoomLodSweep, ZoomCpuFallback, 24),
            (DragNode, DragNodeCpuFallback, 20),
        ] {
            let mut gpu_scene = Scene::new(gpu_case, Some(MaterialId(7)), Some(MaterialId(8)));
            let mut cpu_scene = Scene::new(cpu_case, None, None);
            for i in 0..frames {
                gpu_scene.frame(i, fake_gpu);
                cpu_scene.frame(i, fake_gpu);
                let gf = gpu_scene.bridge.frame().expect("gpu frame");
                let cf = cpu_scene.bridge.frame().expect("cpu frame");
                let g_nodes: Vec<_> = gf.foreground_nodes.iter().map(|n| n.id).collect();
                let c_nodes: Vec<_> = cf.foreground_nodes.iter().map(|n| n.id).collect();
                assert_eq!(g_nodes, c_nodes, "{gpu_case:?} frame {i} visible nodes");
                let g_gaps: Vec<_> = gf
                    .edge_plan
                    .resting_edges
                    .iter()
                    .chain(&gf.edge_plan.elevated_edges)
                    .map(|e| (e.view_edge, gf.edge_plan.crossing_gaps(e).to_vec()))
                    .collect();
                let c_gaps: Vec<_> = cf
                    .edge_plan
                    .resting_edges
                    .iter()
                    .chain(&cf.edge_plan.elevated_edges)
                    .map(|e| (e.view_edge, cf.edge_plan.crossing_gaps(e).to_vec()))
                    .collect();
                assert_eq!(
                    g_gaps, c_gaps,
                    "{gpu_case:?} frame {i} crossing gap assignment diverged from fallback"
                );
            }
        }
    }
}
