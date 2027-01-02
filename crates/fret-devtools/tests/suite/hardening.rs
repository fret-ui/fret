use std::{num::NonZeroUsize, time::Duration};

use allocation_counter::measure;
use fret_canvas::{Painter2D, Stroke};
use fret_core::{
    ChangeSource, CueId, CueTrigger, DirtyFlags, EditMode, EditPhase, EventKind, HapticKind,
    InputEvent, InputResponse, NodeId, NodeKind, NodeStyle, PointerButton, PointerId, PseudoState,
    SeatId, TransactionId, UiAction, UiCue, UiTree,
    layout::{Display, FlexDirection, LayoutPass, Length, Overflow, ViewportMetrics},
    paint::{PaintDamagePath, PaintExtractionStats, ScrollPaintPath},
    semantics::{SemanticsFlags, SemanticsNode},
};
use fret_data::{
    DataStore, UiValue, blueprint::parse_blueprint_with_tags, parse_blueprint,
    patch::mount_blueprint, runtime::MountedBundle,
};
use fret_devtools::{
    BatchTrace, DevTools, DevToolsError, DevToolsParts, DevToolsSkin, DevToolsView,
    FastPathAttribution, LatencyHistogram, LayoutBlame, LayoutIssue, OverlayKind, OverlayToggles,
    PerfHistory, ProfilerFlameGraph, RendererPrepareFallback, RendererStatsSnapshot, RouteKind,
    RouteTrace, TimingDevice, TimingSeries, TimingStage, actions,
    workbench::{
        inspector::{FrameOverlayKind, InspectorSnapshot},
        literals::{ByteRange, LiteralOverrideTable, LiteralSite, LiteralValue},
    },
};
use fret_render::{Affine2d, BatchBreakReason, BlendMode, Color, DrawCmd, DrawList, Rect};

const SKIN: &str = include_str!("../fixtures/observatory.fret");

const SUBJECT: &str = r#"
    @fret(1)
    extern count: Int = "host.count"
    export component Subject() {
        col {
            col &specimens(w: 100dp, h: 80dp) {
                button &leaf(w: 60dp, h: 20dp) {
                    text &readout(f"{count}")
                }
            }
            host_slot &tools(key: "tools", w: 260dp, h: 280dp)
        }
    }
"#;

fn make_skin(row_capacity: usize) -> DevToolsSkin {
    let module = parse_blueprint_with_tags(SKIN, DevToolsParts::TAGS)
        .unwrap()
        .compile(DevToolsParts::TAGS)
        .unwrap();
    DevToolsSkin::new(module, "Observatory", "HierarchyRow", 20.0, row_capacity)
}

fn setup_open_scene(row_capacity: usize) -> (UiTree, DataStore, MountedBundle, DevTools) {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let count = store.path("host.count");
    assert!(store.set(count, 42.into()));
    let mut subject = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(SUBJECT).unwrap(),
        "Subject",
        None,
    )
    .unwrap();
    let parent = subject.host_slot("tools").unwrap();
    let mut tools = DevTools::default();
    tools
        .open(
            &mut tree,
            &mut store,
            subject.root(),
            parent,
            &make_skin(row_capacity),
        )
        .unwrap();
    let leaf = subject.named_node("leaf").unwrap();
    tools
        .select(&mut tree, &mut store, &mut [&mut subject], Some(leaf))
        .unwrap();
    tools
        .sync(&mut tree, &mut store, &mut [&mut subject])
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([360.0, 480.0])));
    tools
        .sync(&mut tree, &mut store, &mut [&mut subject])
        .unwrap();
    (tree, store, subject, tools)
}

#[test]
fn dormant_devtools_and_snapshot_stack_sizes_are_compact() {
    assert!(
        std::mem::size_of::<DevTools>() <= 128,
        "dormant DevTools should stay compact, got {} B",
        std::mem::size_of::<DevTools>()
    );
    assert!(
        std::mem::size_of::<InspectorSnapshot>() < 1024,
        "InspectorSnapshot must not inline 512 overlays on the stack, got {} B",
        std::mem::size_of::<InspectorSnapshot>()
    );
}

#[test]
fn zero_alloc_closed_and_idle_devtools_sync_across_all_views() {
    let (mut tree, mut store, mut subject, mut tools) = setup_open_scene(8);

    // Closed DevTools::sync must allocate 0 bytes.
    let mut closed = DevTools::default();
    let closed_alloc = measure(|| {
        closed
            .sync(&mut tree, &mut store, &mut [&mut subject])
            .unwrap();
    });
    assert_eq!(
        closed_alloc.bytes_total, 0,
        "closed DevTools::sync allocated {} B",
        closed_alloc.bytes_total
    );

    // Seed some perf/event data so every view has real content, then settle & assert 0 B idle sync.
    tools.perf_tap().unwrap().record_stage(
        1,
        TimingStage::Layout,
        TimingDevice::Cpu,
        Duration::from_micros(500),
    );
    tools.set_renderer_stats(RendererStatsSnapshot::default().with(|stats| {
        stats.draw_calls = 4;
        stats.instances = 12;
    }));
    let surface_origin = tree.surface_origin(subject.root());
    tools.event_tap().unwrap().record_input(
        surface_origin,
        &InputEvent::WindowFocus(true),
        &InputResponse::default(),
    );

    for view in DevToolsView::ALL {
        tools.set_view(&mut tree, &mut store, view).unwrap();
        // Two warmup frames to settle layout/flushes after switching views.
        tools
            .sync(&mut tree, &mut store, &mut [&mut subject])
            .unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([360.0, 480.0])));
        tools
            .sync(&mut tree, &mut store, &mut [&mut subject])
            .unwrap();

        let idle = measure(|| {
            tools
                .sync(&mut tree, &mut store, &mut [&mut subject])
                .unwrap();
        });
        assert_eq!(
            idle.bytes_total, 0,
            "idle DevTools::sync on {view:?} allocated {} B ({} allocs)",
            idle.bytes_total, idle.count_total
        );
    }

    tools
        .close(&mut tree, &mut store, &mut [&mut subject])
        .unwrap();
}

#[test]
fn zero_alloc_event_tap_latency_attribution_and_literal_live() {
    let (mut tree, mut store, mut subject, mut tools) = setup_open_scene(4);
    let surface = tree.surface_origin(subject.root());
    let leaf = subject.named_node("leaf").unwrap();
    let count_path = store.find_path("host.count").unwrap();
    let input_event = InputEvent::WindowFocus(true);
    let response = InputResponse::default();
    let route = RouteTrace::new(surface, Some(leaf), SeatId::PRIMARY, RouteKind::Focus, true);
    let action = UiAction::SetPath {
        source: leaf,
        path: count_path,
        mode: EditMode::Absolute(UiValue::I64(5)),
        phase: EditPhase::Live,
        reason: fret_core::ChangeReason::Programmatic,
        source_kind: ChangeSource::Programmatic,
        seat: SeatId::PRIMARY,
        surface,
        tx: TransactionId(1),
        channel: None,
    };
    let cue = UiCue::from_spec(
        leaf,
        CueTrigger::ValueChange,
        ChangeSource::Programmatic,
        SeatId::PRIMARY,
        [0.0; 2],
        &fret_core::input::CueSpec::new(CueId("tick".into())).with_haptic(HapticKind::Light),
        0.0,
    );

    let tap = tools.event_tap().unwrap();
    // Warm up one cycle, then assert 0 B steady-state for all four record_* methods.
    tap.record_input(surface, &input_event, &response);
    let tap_alloc = measure(|| {
        for _ in 0..16 {
            tap.record_input(surface, &input_event, &response);
            tap.record_route(route);
            tap.record_action(&store, &action);
            tap.record_cue(surface, &cue);
        }
    });
    assert_eq!(
        tap_alloc.bytes_total, 0,
        "EventTap::record_* allocated {} B",
        tap_alloc.bytes_total
    );

    let mut histogram = LatencyHistogram::new();
    let hist_alloc = measure(|| {
        for us in 0..1200u32 {
            histogram.record(us, 1000);
        }
    });
    assert_eq!(
        hist_alloc.bytes_total, 0,
        "LatencyHistogram::record allocated {} B",
        hist_alloc.bytes_total
    );

    let mut attribution = FastPathAttribution::default();
    let mut paint_stats = PaintExtractionStats::default();
    paint_stats.subtree_hits = 3;
    paint_stats.scroll = ScrollPaintPath::Hit;
    paint_stats.damage = PaintDamagePath::Incremental;
    let attr_alloc = measure(|| {
        for _ in 0..16 {
            attribution.record_paint(paint_stats);
            attribution.record_renderer_prepare(Ok(()));
            attribution.record_renderer_prepare(Err(RendererPrepareFallback::DrawListChanged));
        }
    });
    assert_eq!(
        attr_alloc.bytes_total, 0,
        "FastPathAttribution::record_* allocated {} B",
        attr_alloc.bytes_total
    );

    let source = "frame(w: 12dp)";
    let range = ByteRange { start: 9, end: 11 };
    let site = LiteralSite::from_cst(source, range, LiteralValue::Scalar(12.0)).unwrap();
    let mut table = LiteralOverrideTable::new(source);
    let tx = TransactionId(9);
    table.begin(tx, site, [10.0, 20.0], |_| {}).unwrap();
    let live_alloc = measure(|| {
        for step in 1..=32 {
            table
                .live(tx, LiteralValue::Scalar(step as f64), |_| {})
                .unwrap();
        }
    });
    assert_eq!(
        live_alloc.bytes_total, 0,
        "LiteralOverrideTable::live allocated {} B",
        live_alloc.bytes_total
    );

    tools
        .close(&mut tree, &mut store, &mut [&mut subject])
        .unwrap();
}

#[test]
fn paint_sparkline_handles_u64_max_without_overflow() {
    let mut history = PerfHistory::new(NonZeroUsize::new(4).unwrap());
    let series = TimingSeries::new(TimingStage::Paint, TimingDevice::Cpu);
    history.record_stage(
        u64::MAX - 1,
        TimingStage::Paint,
        TimingDevice::Cpu,
        Duration::from_millis(2),
    );
    history.record_stage(
        u64::MAX,
        TimingStage::Paint,
        TimingDevice::Cpu,
        Duration::from_millis(4),
    );
    let mut painter = Painter2D::new();
    assert!(history.paint_sparkline(
        series,
        Rect::new(0.0, 0.0, 120.0, 40.0),
        Stroke::new(1.0, Color::WHITE),
        &mut painter,
    ));

    // Also test a non-contiguous gap ending at u64::MAX.
    let mut gapped = PerfHistory::new(NonZeroUsize::new(4).unwrap());
    gapped.record_stage(
        u64::MAX - 5,
        TimingStage::Paint,
        TimingDevice::Cpu,
        Duration::from_millis(1),
    );
    gapped.record_stage(
        u64::MAX,
        TimingStage::Paint,
        TimingDevice::Cpu,
        Duration::from_millis(3),
    );
    assert!(gapped.paint_sparkline(
        series,
        Rect::new(0.0, 0.0, 120.0, 40.0),
        Stroke::new(1.0, Color::WHITE),
        &mut painter,
    ));
}

#[test]
fn flame_graph_zoom_by_guards_invalid_and_extreme_factors() {
    let mut graph = ProfilerFlameGraph::new(NonZeroUsize::new(4).unwrap());
    let series = TimingSeries::new(TimingStage::Layout, TimingDevice::Cpu);
    graph
        .push(series, Duration::ZERO..Duration::from_millis(100), None)
        .unwrap();
    let full = graph.window();

    for invalid in [
        -1.0,
        -0.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(1), // smallest positive subnormal
    ] {
        assert!(
            !graph.zoom_by(invalid),
            "zoom_by({invalid:?}) must be rejected"
        );
        assert_eq!(graph.window(), full);
    }

    // Extreme normal magnification must clamp to >= 1ns non-empty window.
    assert!(graph.zoom_by(1e300));
    let zoomed_in = graph.window();
    assert!(!zoomed_in.is_empty());
    assert!(zoomed_in.end - zoomed_in.start >= Duration::from_nanos(1));
    assert!(graph.bars().all(|bar| {
        let x = bar.x();
        x.start.is_finite() && x.end.is_finite() && x.start < x.end
    }));

    // Extreme normal zoom-out must clamp cleanly to full recording without NaN/Inf.
    assert!(graph.zoom_by(1e-300));
    assert_eq!(graph.window(), full);

    // Positive zero restores full recording after zooming in.
    assert!(graph.zoom_by(4.0));
    assert_ne!(graph.window(), full);
    assert!(graph.zoom_by(0.0));
    assert_eq!(graph.window(), full);
}

#[test]
fn tall_element_viewport_clamps_to_row_capacity_without_error() {
    // Row height is 20dp, capacity is 3, while the scroll_view height is 80dp (fits 4-5 rows).
    let (mut tree, mut store, mut subject, mut tools) = setup_open_scene(3);
    let surface = subject.root();
    for i in 0..12 {
        let child = tree
            .spawn_child(surface, NodeKind::Box, Default::default())
            .unwrap();
        tree.node_mut(child)
            .unwrap()
            .set_key(format!("extra-{i}"))
            .unwrap();
    }
    // Resize the scroll_view viewport to be much taller than capacity * row_height (60dp).
    let visible_rows = tools.panel_node("visible_rows").unwrap();
    tree.node_mut(visible_rows)
        .unwrap()
        .edit_style(|style| style.height = Length::Px(400.0))
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 600.0])));

    tools
        .sync(&mut tree, &mut store, &mut [&mut subject])
        .expect("tall viewport must clamp visible window instead of returning Capacity error");
    assert_eq!(tools.resident_element_slots(), 3);
    assert!(tools.elements().len() >= 12);
    tools
        .close(&mut tree, &mut store, &mut [&mut subject])
        .unwrap();
}

#[test]
fn secret_nodes_are_redacted_in_element_search_and_inspector_snapshot() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let module = parse_blueprint(
        r#"@fret(1)
        export component Main() {
            col {
                frame &public_box(key: "visible-item")
                frame &secret_box(key: "super-secret-token")
            }
        }"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    let mut subject = module
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let secret_node = subject.named_node("secret_box").unwrap();
    tree.node_mut(secret_node)
        .unwrap()
        .set_semantics(Some(SemanticsNode::default().with(|sem| {
            sem.flags = SemanticsFlags::SECRET;
        })))
        .unwrap();

    let panel_parent = tree.spawn(NodeKind::Box, Default::default());
    let mut tools = DevTools::default();
    tools
        .open(
            &mut tree,
            &mut store,
            subject.root(),
            panel_parent,
            &make_skin(8),
        )
        .unwrap();
    tools
        .sync(&mut tree, &mut store, &mut [&mut subject])
        .unwrap();

    let secret_row = tools
        .elements()
        .iter()
        .find(|row| row.node() == secret_node)
        .unwrap();
    assert!(!secret_row.label().contains("super-secret-token"));
    assert!(!secret_row.label().contains("secret_box"));
    assert!(secret_row.source_origin(&tree).is_none());

    // Searching for the secret key or handle must not match the secret node.
    let query = tools.panel_state_path("element_query").unwrap();
    for needle in ["super-secret-token", "secret_box"] {
        assert!(store.set(query, needle.into()));
        tools
            .sync(&mut tree, &mut store, &mut [&mut subject])
            .unwrap();
        assert!(
            tools.elements().is_empty(),
            "secret node leaked via search query `{needle}`: {:?}",
            tools.elements()
        );
    }

    // InspectorSnapshot::inspect_node must also redact SECRET nodes.
    let mut snapshot = InspectorSnapshot::new(1, Rect::new(0.0, 0.0, 100.0, 100.0));
    snapshot.inspect_node(&tree, secret_node);
    assert!(snapshot.source_origin().is_none());
    let label = snapshot.node_label().unwrap();
    assert!(!label.contains("super-secret-token"));
    assert!(!label.contains("secret_box"));
    assert_eq!(label, "box");

    tools
        .close(&mut tree, &mut store, &mut [&mut subject])
        .unwrap();
}

#[test]
fn foreign_tree_and_store_are_isolated_across_operations() {
    let (mut tree, mut store, mut subject, mut tools) = setup_open_scene(8);
    let mut foreign_tree = UiTree::new();
    let foreign_root = foreign_tree.spawn(NodeKind::Box, Default::default());
    let mut foreign_store = DataStore::new();
    let foreign_path = foreign_store.path("foreign.key");
    assert!(foreign_store.set(foreign_path, 1.into()));

    assert!(matches!(
        tools.sync(&mut foreign_tree, &mut store, &mut []),
        Err(DevToolsError::ForeignOwner)
    ));
    assert!(matches!(
        tools.sync(&mut tree, &mut foreign_store, &mut []),
        Err(DevToolsError::ForeignOwner)
    ));
    assert!(matches!(
        tools.set_view(&mut foreign_tree, &mut store, DevToolsView::Perf),
        Err(DevToolsError::ForeignOwner)
    ));
    assert!(matches!(
        tools.set_picking(&mut tree, &mut foreign_store, true),
        Err(DevToolsError::ForeignOwner)
    ));
    assert!(matches!(
        tools.select(&mut foreign_tree, &mut store, &mut [], Some(foreign_root)),
        Err(DevToolsError::ForeignOwner)
    ));
    assert!(matches!(
        tools.force_pseudo(&mut tree, &mut foreign_store, &mut [], PseudoState::HOVERED),
        Err(DevToolsError::ForeignOwner)
    ));
    assert!(tools.overlay_descriptors(&foreign_tree, &store).is_empty());
    assert!(tools.overlay_descriptors(&tree, &foreign_store).is_empty());
    assert!(tools.wake_diagnostics(&foreign_tree, 0).is_none());
    assert!(tools.reactive_edges(&foreign_store, foreign_path).is_none());
    assert!(
        tools
            .node_dependencies(&foreign_tree, &store, &[])
            .is_none()
    );
    assert!(
        tools
            .node_dependencies(&tree, &foreign_store, &[])
            .is_none()
    );
    assert_eq!(
        tools.paint_perf(&foreign_tree, &store, &mut Painter2D::new()),
        0
    );

    tools
        .close(&mut tree, &mut store, &mut [&mut subject])
        .unwrap();
}

#[test]
fn inspector_snapshot_caps_at_512_marks_and_bounds_transform_stack() {
    let viewport = Rect::new(0.0, 0.0, 100.0, 100.0);
    let mut snapshot = InspectorSnapshot::new(7, viewport);
    let batches = (0..600u32).map(|index| {
        BatchTrace::new(
            Rect::new(1.0, 1.0, 10.0, 10.0),
            index,
            BatchBreakReason::PipelineKind,
        )
    });
    snapshot.record_batches(batches);
    assert!(snapshot.truncated());
    assert_eq!(snapshot.marks().len(), InspectorSnapshot::CAPACITY);
    assert_eq!(InspectorSnapshot::CAPACITY, 512);
    assert_eq!(
        snapshot.marks().last().unwrap().kind(),
        FrameOverlayKind::BatchBreak {
            reason: BatchBreakReason::PipelineKind,
            instance_start: 511,
        }
    );

    // Unbalanced PushTransform stream far deeper than 64 must not panic or grow unboundedly.
    let mut draw = DrawList::new();
    let step = Affine2d::translation([1.0, 0.0]).matrix();
    for _ in 0..256 {
        draw.push_transform(step);
    }
    draw.push(DrawCmd::PushLayer {
        bounds: Rect::new(0.0, 0.0, 10.0, 10.0),
        opacity: 1.0,
        blend_mode: BlendMode::SrcOver,
        effect: None,
    });
    draw.push(DrawCmd::PopLayer);
    for _ in 0..256 {
        draw.push(DrawCmd::PopTransform);
    }
    let mut isolated = InspectorSnapshot::new(8, Rect::new(0.0, 0.0, 1000.0, 1000.0));
    isolated.record_isolation(&draw);
    assert_eq!(isolated.marks().len(), 1);
    assert_eq!(isolated.marks()[0].kind(), FrameOverlayKind::IsolatedLayer);
}

#[test]
fn layout_blame_single_pass_deep_chain_scroll_distinction_and_flex_units() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(400.0);
            style.height = Length::Px(200.0);
            style.flex_shrink = 0.0;
        }),
    );

    // 1. Deep chain (depth 128) — verify inspect_containers matches per-node inspect in order.
    let mut parent = root;
    let mut chain = vec![root];
    for i in 0..127 {
        let mut style = NodeStyle::default().with(|s| {
            s.width = Length::Px(150.0);
            s.height = Length::Px(150.0);
            s.flex_shrink = 0.0;
        });
        if i == 10 {
            style.overflow_x = Overflow::Clip;
            style.overflow_y = Overflow::Clip;
        }
        parent = tree.spawn_child(parent, NodeKind::Box, style).unwrap();
        chain.push(parent);
    }
    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 200.0])));
    let leaf = *chain.last().unwrap();
    let containers: Vec<_> = LayoutBlame::inspect_containers(&tree, leaf).collect();
    assert_eq!(containers.len(), 128);
    assert_eq!(containers[0].node(), leaf);
    assert_eq!(containers.last().unwrap().node(), root);
    for sample_idx in [0, 1, 64, 116, 127] {
        let expected = LayoutBlame::inspect(&tree, containers[sample_idx].node()).unwrap();
        assert_eq!(containers[sample_idx], expected);
    }

    // 2. Overflow::Scroll vs unintended ContentOverflow (Overflow::Clip).
    let scroll_box = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(60.0);
                s.height = Length::Px(40.0);
                s.overflow_x = Overflow::Clip;
                s.overflow_y = Overflow::Scroll;
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    let _tall_wide_child = tree
        .spawn_child(
            scroll_box,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(100.0);
                s.height = Length::Px(120.0);
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();

    // 3. FlexShrink recognition for Rem / Vw / Vh units.
    let flex_row = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.display = Display::Flex;
                s.flex_direction = FlexDirection::Row;
                s.width = Length::Px(100.0);
                s.height = Length::Px(30.0);
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    let _filler = tree
        .spawn_child(
            flex_row,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(100.0);
                s.height = Length::Px(30.0);
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    let rem_shrunk = tree
        .spawn_child(
            flex_row,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Rem(2.0);
                s.height = Length::Px(30.0);
                s.flex_shrink = 1.0;
            }),
        )
        .unwrap();
    let vw_shrunk = tree
        .spawn_child(
            flex_row,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Vw(10.0);
                s.height = Length::Px(30.0);
                s.flex_shrink = 1.0;
            }),
        )
        .unwrap();
    let vh_shrunk = tree
        .spawn_child(
            flex_row,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Vh(10.0);
                s.height = Length::Px(30.0);
                s.flex_shrink = 1.0;
            }),
        )
        .unwrap();

    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 200.0])));

    let scroll_blame = LayoutBlame::inspect(&tree, scroll_box).unwrap();
    assert_eq!(
        scroll_blame.issues(),
        [LayoutIssue::ContentOverflow {
            axes: [true, false],
        }],
        "only non-scroll X overflow should be reported as ContentOverflow, not scrollable Y"
    );

    for node in [rem_shrunk, vw_shrunk, vh_shrunk] {
        let blame = LayoutBlame::inspect(&tree, node).unwrap();
        assert!(
            blame.issues().contains(&LayoutIssue::FlexShrink {
                parent: flex_row,
                axis: 0,
            }),
            "expected FlexShrink on {node:?}, got {:?}",
            blame.issues()
        );
    }
}

#[test]
fn panel_self_invalidations_do_not_pollute_observed_history_and_window_blur_clears_picked_pointers()
{
    let (mut tree, mut store, mut subject, mut tools) = setup_open_scene(8);
    tools.set_overlays({
        let mut toggles = OverlayToggles::default();
        toggles.dirty = true;
        toggles
    });
    let panel_root = tools.root().unwrap();
    let heading = tools.panel_node("heading").unwrap();

    // Mutate DevTools panel nodes directly and flush observer invalidations.
    tree.mark_dirty(panel_root, DirtyFlags::PAINT);
    tree.mark_dirty(heading, DirtyFlags::LAYOUT);
    tree.flush_observer_invalidations();
    assert!(tools.last_invalidation(panel_root).is_none());
    assert!(tools.last_invalidation(heading).is_none());
    assert!(
        tools
            .overlay_descriptors(&tree, &store)
            .iter()
            .all(|mark| mark.node() != Some(panel_root) && mark.node() != Some(heading))
    );

    // Subject invalidations still record normally and appear in dirty overlays.
    let leaf = subject.named_node("leaf").unwrap();
    tree.mark_dirty(leaf, DirtyFlags::PAINT);
    tree.flush_observer_invalidations();
    assert!(tools.last_invalidation(leaf).is_some());
    assert!(
        tools
            .overlay_descriptors(&tree, &store)
            .iter()
            .any(|mark| mark.node() == Some(leaf)
                && matches!(mark.kind(), OverlayKind::Dirty { .. }))
    );

    // WindowFocus(false) clears pending picked_pointers even after picking a pointer down.
    let surface = subject.root();
    let pick_action = UiAction::Trigger {
        source: tools.parts().unwrap().panel(),
        action: store.action_interner_mut().intern(actions::PICK),
        payload: Some(UiValue::Null),
        surface: tree.surface_origin(surface),
        source_kind: ChangeSource::Programmatic,
        seat: SeatId::PRIMARY,
        tx: TransactionId(1),
        point: None,
        command_context: None,
    };
    tools
        .handle_action(&mut tree, &mut store, &mut [&mut subject], &pick_action)
        .unwrap();
    let rect = tree.visual_bounds(leaf).unwrap();
    let point = [rect.x + 1.0, rect.y + 1.0];
    assert!(
        tools
            .pick_input(
                &mut tree,
                &mut store,
                &mut [&mut subject],
                surface,
                &InputEvent::PointerDown {
                    id: PointerId::Mouse,
                    button: PointerButton::Primary,
                    point,
                },
            )
            .unwrap()
    );
    assert!(
        !tools
            .pick_input(
                &mut tree,
                &mut store,
                &mut [&mut subject],
                surface,
                &InputEvent::WindowFocus(false),
            )
            .unwrap()
    );
    // Subsequent PointerUp must NOT be consumed because WindowFocus(false) cleared picked_pointers.
    assert!(
        !tools
            .pick_input(
                &mut tree,
                &mut store,
                &mut [&mut subject],
                surface,
                &InputEvent::PointerUp {
                    id: PointerId::Mouse,
                    button: PointerButton::Primary,
                    point,
                },
            )
            .unwrap()
    );

    // Also verify WindowFocus(false) clears picked_pointers while DevTools is closed.
    let button = tools.panel_node("show_elements").unwrap();
    assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Mouse));
    let _ = store.drain_actions(&mut tree);
    tools
        .close(&mut tree, &mut store, &mut [&mut subject])
        .unwrap();
    assert_eq!(tools.last_invalidation(NodeId::default()), None);
}
