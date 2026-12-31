use allocation_counter::measure;
use fret_core::layout::{
    ContainerTopology, EdgeInsets, FlexDirection, GridTrack, LayoutPass, Length, Overflow,
    RepetitionCount, RootSizing, ScrollMode, ViewportMetrics,
};
use fret_core::{DirtyFlags, NodeId, NodeKind, NodeStyle, UiTree, UiValue};
use fret_render::{BoxShadow, Color, Corners, QuadDecoration};

const NODE_COUNT: usize = 10_000;

fn authored_tree() -> (UiTree, NodeId) {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| style.flex_direction = FlexDirection::Column),
    );
    let cell = NodeStyle::default().with(|style| {
        style.width = Length::Px(24.0);
        style.height = Length::Px(16.0);
        style.padding = EdgeInsets::all(Length::Px(2.0));
        style.background = Color::WHITE;
    });
    // One root, 99 rows, and 100 authored cells per row.
    for _ in 0..99 {
        let row = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        for _ in 0..100 {
            tree.spawn_child(row, NodeKind::Box, cell.clone()).unwrap();
        }
    }
    tree.clear_dirty();
    (tree, root)
}

#[test]
fn authored_tree_retains_measurable_heap_before_and_after_layout() {
    let mut fixture = None;
    let authored = measure(|| fixture = Some(authored_tree()));
    let (mut tree, root) = fixture.unwrap();
    assert_eq!(tree.len(), NODE_COUNT);
    let node_kind_bytes = std::mem::size_of::<NodeKind>();
    assert!(node_kind_bytes <= 48, "NodeKind is {node_kind_bytes} bytes");

    let first_layout = measure(|| {
        tree.layout(LayoutPass::new(ViewportMetrics::new([2_400.0, 1_600.0])));
        tree.clear_dirty();
    });
    assert!(tree.bounds(root).is_some_and(|bounds| bounds.height > 0.0));

    // Each phase reports signed net bytes while the tree is still alive.
    // Measure destruction separately to check that all retained allocations balance.
    let laid_out_bytes = authored.bytes_current + first_layout.bytes_current;
    let teardown = measure(|| drop(tree));
    assert!(authored.bytes_current > 0);
    assert!(laid_out_bytes > 0);
    if cfg!(target_pointer_width = "64") {
        assert!(
            authored.bytes_current <= 8_350_000,
            "authored tree retains {} bytes",
            authored.bytes_current
        );
        assert!(
            laid_out_bytes <= 8_600_000,
            "laid out tree retains {laid_out_bytes} bytes"
        );
    }
    assert_eq!(laid_out_bytes + teardown.bytes_current, 0);
    assert_eq!(
        authored.count_current + first_layout.count_current + teardown.count_current,
        0
    );
    println!(
        "{NODE_COUNT} nodes: authored_live_bytes={}, laid_out_live_bytes={laid_out_bytes}, node_kind_bytes={node_kind_bytes}",
        authored.bytes_current
    );
}

#[test]
fn layout_styles_follow_the_tree_across_threads_and_drop_with_it() {
    let mut fixture = None;
    let viewport = ViewportMetrics::new([2_400.0, 1_600.0]);
    let warmed = measure(|| {
        let (mut tree, root) = authored_tree();
        let cell = tree.children(tree.children(root)[0])[0];
        let mut style = tree.style(cell).unwrap();
        style.width = style.calc_length("calc(20% + 12px)").unwrap();
        tree.node_mut(cell).unwrap().set_style(style).unwrap();
        tree.track_layout_solves(true);
        tree.layout(LayoutPass::new(viewport));
        tree.clear_dirty();
        fixture = Some((tree, root, cell));
    });
    let (mut tree, root, cell) = fixture.unwrap();
    let cell_bounds = tree.bounds(cell);
    let solve = move |tree: &mut UiTree| {
        tree.track_layout_solves(true);
        let allocation = measure(|| {
            tree.mark_dirty(root, DirtyFlags::LAYOUT);
            tree.layout(LayoutPass::new(viewport));
            tree.clear_dirty();
        });
        assert!(tree.layout_root_solve_count(root) > 0);
        assert_eq!(tree.bounds(cell), cell_bounds);
        allocation
    };
    let before_move = solve(&mut tree);
    let (after_move, dropped) = std::thread::spawn(move || {
        tree.track_layout_solves(true);
        let steady = measure(|| tree.layout(LayoutPass::new(viewport)));
        assert_eq!(steady.bytes_total, 0, "{steady:?}");
        assert_eq!(tree.layout_solve_count(), 0);
        let solved = solve(&mut tree);
        let dropped = measure(|| drop(tree));
        (solved, dropped)
    })
    .join()
    .unwrap();
    assert_eq!(after_move.bytes_total, before_move.bytes_total);
    assert_eq!(after_move.count_total, before_move.count_total);
    assert_eq!(
        warmed.bytes_current
            + before_move.bytes_current
            + after_move.bytes_current
            + dropped.bytes_current,
        0
    );
    assert_eq!(
        warmed.count_current
            + before_move.count_current
            + after_move.count_current
            + dropped.count_current,
        0
    );
}

#[test]
fn hot_style_setters_do_not_clone_authored_grid_tracks_or_decoration() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.grid_template_columns = vec![GridTrack::fr(1.0); 64];
            style.decoration = Some(QuadDecoration::default().with(|decoration| {
                decoration.shadows = (0..3)
                    .map(|_| {
                        BoxShadow::default()
                            .with_color(Color::WHITE)
                            .with_inset(true)
                    })
                    .collect();
            }));
        }),
    );
    assert!(tree.node_mut(root).is_ok_and(|mut node| {
        node.apply_property("margin-left", &UiValue::Length(Length::Px(0.0)))
    }));
    assert!(
        tree.node_mut(root)
            .is_ok_and(|mut node| node.apply_property("margin-left", &UiValue::Null))
    );

    let setter_allocations = measure(|| {
        tree.node_mut(root)
            .and_then(|mut node| node.set_opacity(0.5))
            .unwrap();
        tree.node_mut(root)
            .and_then(|mut node| node.set_corners(Corners::all(2.0)))
            .unwrap();
        tree.node_mut(root)
            .and_then(|mut node| node.set_border(1.0, Color::BLACK))
            .unwrap();
        assert!(tree.node_mut(root).is_ok_and(|mut node| {
            node.apply_property("background", &UiValue::Color(Color::WHITE))
        }));
        assert!(tree.node_mut(root).is_ok_and(|mut node| {
            node.apply_property("margin-left", &UiValue::Length(Length::Px(0.0)))
        }));
        assert!(
            tree.node_mut(root)
                .is_ok_and(|mut node| node.apply_property("margin-left", &UiValue::Null))
        );
    });
    let style = tree.style(root).unwrap();
    assert_eq!(style.grid_template_columns.len(), 64);
    let decoration = style.decoration.unwrap();
    assert_eq!(decoration.shadows.len(), 3);
    assert_eq!(decoration.shadows[0].color(), Color::WHITE);
    assert_eq!(style.opacity, 0.5);
    assert_eq!(style.corners, Corners::all(2.0));
    assert_eq!(style.border_width, 1.0);
    assert_eq!(style.background, Color::WHITE);
    assert_eq!(style.margin, EdgeInsets::ZERO);
    assert_eq!(setter_allocations.count_total, 0);
}

#[test]
fn grid_width_and_gap_sync_reuses_warmed_explicit_tracks_without_allocations() {
    let mut tree = UiTree::new();
    let grid = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.topology = Some(ContainerTopology::Grid);
            let GridTrack::Single(track) = GridTrack::length(Length::Rem(2.0)) else {
                unreachable!()
            };
            style.grid_template_columns = vec![GridTrack::Repeat {
                count: RepetitionCount::Count(3),
                tracks: vec![track],
                line_names: vec![vec!["cell".into()], vec!["end".into()]],
            }];
            style.grid_template_rows = vec![GridTrack::length(Length::Px(16.0))];
            style.grid_auto_rows = vec![track];
            style.grid_auto_columns = vec![track];
            style.height = Length::Px(40.0);
        }),
    );
    let update = |tree: &mut UiTree, width, gap| {
        {
            let mut node = tree.node_mut(grid).unwrap();
            assert!(node.apply_property("width", &UiValue::Length(Length::Px(width))));
            assert!(node.apply_property("gap", &UiValue::Length(Length::Px(gap))));
        }
        let metrics = ViewportMetrics::new([320.0, 200.0]);
        tree.layout(LayoutPass::new(metrics).for_root(grid, RootSizing::Pane));
        tree.clear_dirty();
    };
    for (width, gap) in [(120.0, 4.0), (160.0, 8.0), (120.0, 4.0)] {
        update(&mut tree, width, gap);
    }
    for (width, gap) in [(160.0, 8.0), (120.0, 4.0)].into_iter().cycle().take(32) {
        let allocations = measure(|| update(&mut tree, width, gap));
        assert_eq!(allocations.bytes_total, 0, "{allocations:?}");
        assert_eq!(tree.bounds(grid).unwrap().width, width);
        assert_eq!(tree.style(grid).unwrap().gap, Length::Px(gap));
    }
}

#[test]
fn explicit_grid_track_reuse_preserves_viewport_dependencies() {
    let mut tree = UiTree::new();
    let grid = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.topology = Some(ContainerTopology::Grid);
            style.width = Length::Px(150.0);
            style.height = Length::Px(40.0);
            style.grid_template_columns = vec![
                GridTrack::length(Length::Vw(10.0)),
                GridTrack::length(Length::Px(20.0)),
            ];
            style.grid_template_rows = vec![GridTrack::length(Length::Px(20.0))];
        }),
    );
    let cell = NodeStyle::default().with(|style| {
        style.width = Length::Px(10.0);
        style.height = Length::Px(10.0);
    });
    tree.spawn_child(grid, NodeKind::Box, cell.clone()).unwrap();
    let second = tree.spawn_child(grid, NodeKind::Box, cell).unwrap();
    let layout = |tree: &mut UiTree, width| {
        let viewport = ViewportMetrics::new([width, 200.0]);
        tree.layout(LayoutPass::new(viewport).for_root(grid, RootSizing::Pane));
        tree.bounds(second).unwrap().x
    };
    assert_eq!(layout(&mut tree, 300.0), 30.0);
    assert!(
        tree.node_mut(grid)
            .unwrap()
            .apply_property("gap", &UiValue::Length(Length::Px(5.0)))
    );
    assert_eq!(layout(&mut tree, 300.0), 35.0);
    assert_eq!(layout(&mut tree, 400.0), 45.0);
}

#[test]
fn scroll_and_clip_queries_allocate_nothing_for_heap_backed_styles() {
    let mut tree = UiTree::new();
    let style = NodeStyle::default().with(|style| {
        style.grid_template_columns = vec![GridTrack::fr(1.0); 64];
    });
    let visible = tree.spawn(NodeKind::Box, style.clone());
    let overflow = style
        .clone()
        .with(|style| style.overflow_x = Overflow::Scroll);
    let scrolling = tree.spawn(NodeKind::Box, overflow.clone());
    let clipped = tree.spawn(
        NodeKind::Box,
        overflow.with(|style| style.scroll_mode = ScrollMode::Never),
    );
    let reveal = tree.spawn(
        NodeKind::Box,
        style.with(|style| style.reveal_height = Some(0.5)),
    );
    let removed = tree.spawn(NodeKind::Box, NodeStyle::default());
    assert!(tree.remove_subtree(removed));

    let allocations = measure(|| {
        for (id, scrolls, clips) in [
            (visible, false, false),
            (scrolling, true, true),
            (clipped, false, true),
            (reveal, false, true),
            (removed, false, false),
        ] {
            assert_eq!(tree.node_scrolls(id), scrolls);
            assert_eq!(tree.node_clips_children(id), clips);
        }
    });
    assert_eq!(allocations.count_total, 0);
}
