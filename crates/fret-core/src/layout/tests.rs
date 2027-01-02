use super::solve::style::ContainerStyle;
use super::solve::{Solve, taffy_id};
use super::surface::layout_surface;
use super::*;
use crate::behaviors::PlacementStatus;
use crate::runtime::SplitScopeConfig;
use crate::text::TextStyle;
use crate::{
    NodeStyle, Transform2d,
    behaviors::{Layer, LayerKind, Placement, PlacementSize},
};
use taffy::compute_leaf_layout;
use taffy::prelude::length;

#[test]
fn viewport_builders_normalize_invalid_dimensions_and_font_sizes() {
    let metrics = ViewportMetrics::new([10., 20.])
        .with_size([f32::NAN, -1.])
        .with_safe_area(Edges {
            left: -2.,
            right: f32::INFINITY,
            top: f32::NAN,
            bottom: 3.,
        });
    assert_eq!(metrics.size(), [0., 0.]);
    assert_eq!(
        metrics.safe_area(),
        Edges {
            bottom: 3.,
            ..Default::default()
        }
    );
    for invalid in [0., -1., f32::NAN, f32::INFINITY] {
        assert_eq!(
            metrics
                .with_root_font_size(24.)
                .with_root_font_size(invalid),
            metrics
        );
    }
}

#[test]
fn auto_width_column_item_only_contains_edits_when_stretched() {
    for (align, own, auto_margin, stretched) in [
        (AlignItems::START, None, false, false),
        (AlignItems::STRETCH, Some(AlignSelf::CENTER), false, false),
        (AlignItems::STRETCH, None, true, false),
        (AlignItems::END, Some(AlignSelf::STRETCH), false, true),
    ] {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.flex_direction = FlexDirection::Column;
                s.width = Length::Percent(100.);
                s.height = Length::Percent(100.);
                s.align_items = align;
            }),
        );
        let panel = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.h = Some(AxisSizing::Fr(1.));
                    s.align_self = own;
                    if auto_margin {
                        s.margin.start = Length::Auto;
                    }
                    s.overflow_x = Overflow::Clip;
                    s.overflow_y = Overflow::Clip;
                }),
            )
            .unwrap();
        let child = tree
            .spawn_child(
                panel,
                NodeKind::Box,
                NodeStyle::default().with(|s| s.width = Length::Px(40.)),
            )
            .unwrap();
        let metrics = ViewportMetrics::new([300., 100.]);
        for width in [40., 200.] {
            tree.style_mut(child, |s| s.width = Length::Px(width))
                .unwrap();
            tree.layout(LayoutPass::new(metrics));
            assert_eq!(
                tree.layout.caches.contained.contains_key(panel),
                stretched,
                "{align:?} {own:?} {auto_margin}"
            );
            assert_eq!(
                tree.bounds(panel).unwrap().width,
                if stretched { 300. } else { width }
            );
            tree.clear_dirty();
        }
    }
}

#[test]
fn max_content_flex_basis_item_does_not_contain_child_edits() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.flex_direction = FlexDirection::Row;
            s.width = Length::Px(300.);
            s.height = Length::Px(100.);
        }),
    );
    let panel = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(80.);
                s.height = Length::Px(24.);
                s.flex_basis = Length::MaxContent;
                s.overflow_x = Overflow::Hidden;
                s.overflow_y = Overflow::Hidden;
            }),
        )
        .unwrap();
    let child = tree
        .spawn_child(
            panel,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(40.);
                s.height = Length::Px(16.);
            }),
        )
        .unwrap();
    let metrics = ViewportMetrics::new([300., 100.]);
    for width in [40., 160.] {
        tree.style_mut(child, |s| s.width = Length::Px(width))
            .unwrap();
        tree.layout(LayoutPass::new(metrics));
        assert!(!tree.layout.caches.contained.contains_key(panel));
        assert_eq!(tree.bounds(panel).unwrap().width, width);
        tree.clear_dirty();
    }
}

#[test]
fn fraction_panel_with_no_intrinsic_minimum_contains_child_edits() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.flex_direction = FlexDirection::Row;
            s.width = Length::Percent(100.);
            s.height = Length::Percent(100.);
            s.align_items = AlignItems::STRETCH;
        }),
    );
    let panel = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.w = Some(AxisSizing::Fr(1.));
                s.overflow_x = Overflow::Hidden;
                s.overflow_y = Overflow::Hidden;
            }),
        )
        .unwrap();
    let child = tree
        .spawn_child(panel, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let metrics = ViewportMetrics::new([300., 100.]);
    tree.layout(LayoutPass::new(metrics));
    assert!(tree.layout.caches.contained.contains_key(panel));
    tree.style_mut(child, |s| s.width = Length::Px(500.))
        .unwrap();
    tree.layout(LayoutPass::new(metrics));
    for (id, bounds) in
        tree.clean_layout_rects(Some(root), metrics, &mut TextLayoutCache::new(), 1.)
    {
        assert_eq!(tree.bounds(id), Some(bounds));
    }
}

#[test]
fn query_reprojection_updates_baseline_dependency_both_ways() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Percent(100.);
            s.height = Length::Px(60.);
        }),
    );
    let row = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(80.);
                s.height = Length::Px(50.);
            }),
        )
        .unwrap();
    let child = tree
        .spawn_child(row, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let layout = ContainerQueryLayout {
        align_items: Some(AlignItems::BASELINE),
        ..Default::default()
    };
    tree.set_container_query_scope(
        root,
        Some(ContainerQueryScope {
            breakpoints: vec![ContainerBreakpoint {
                predicate: ContainerPredicate {
                    axis: LayoutAxis::X,
                    comparison: ContainerComparison::AtLeast,
                    threshold: 200.,
                },
                and: None,
            }],
            rules: vec![ContainerQueryRule {
                breakpoint: 0,
                target: row,
                priority: 0,
                layout,
            }],
        }),
    )
    .unwrap();
    for width in [120., 240., 120.] {
        tree.layout(LayoutPass::new(ViewportMetrics::new([width, 60.])));
        assert_eq!(
            tree.container_query_matches(root),
            Some(u8::from(width >= 200.))
        );
        assert_eq!(tree.layout.nodes.baseline_dependency(child), width >= 200.);
    }
}

#[test]
fn scratch_multiline_and_line_limits_exclude_natural_width_reuse() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| s.flex_direction = FlexDirection::Column),
    );
    let node = tree
        .spawn_child(root, NodeKind::Text("label".into()), NodeStyle::default())
        .unwrap();
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(font_test_data::AHEM);
    tree.set_text_style(
        node,
        Some(TextStyle::default().with(|s| s.font_family = "Ahem".into())),
    )
    .unwrap();
    let mut layout = |tree: &mut UiTree, width| {
        tree.layout(LayoutPass::new(ViewportMetrics::new([width, 240.])).with_text(&mut cache, 1.))
    };
    layout(&mut tree, 120.);
    assert!(tree.layout.caches.single_lines.contains_key(node));
    let next = tree.push_scratch_str("a\nlong long long").unwrap();
    assert!(tree.set_node_text_from_scratch(node, next));
    for limit in [Some(1), None] {
        tree.set_node_text_leaf_options(
            node,
            crate::runtime::TextLeafPayload {
                max_lines: limit.and_then(std::num::NonZeroU16::new),
                ..Default::default()
            },
        );
        for width in [60., 320., 60.] {
            layout(&mut tree, width);
            assert!(!tree.layout.caches.single_lines.contains_key(node));
        }
    }
}

#[test]
fn a_clean_overlay_pass_does_not_order_the_placement_graph() {
    use crate::behaviors::PlacementTarget;

    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    for _ in 0..100 {
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.open_presentation(crate::behaviors::OpenPresentation::surface(
            surface,
            Layer::new(root, LayerKind::Persistent)
                .with(|layer| layer.placement_target = Some(PlacementTarget::ViewportCenter)),
        ))
        .unwrap();
    }
    let pass = || LayoutPass::new(ViewportMetrics::new([240.0, 180.0]));
    tree.layout(pass());
    let ordered = tree.layout.placement_graph.order_count;
    tree.layout(pass());
    assert_eq!(tree.layout.placement_graph.order_count, ordered);
}

#[test]
fn wrapping_overlay_publishes_only_its_final_layout() -> Result<(), Box<dyn std::error::Error>> {
    use crate::behaviors::{
        Curve, FloatingSpec, MeasurementPolicy, OpenPresentation, PlacementPipeline, PlacementStep,
        PlacementTarget, TransitionSpec,
    };

    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let popup = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(120.0);
            style.flex_wrap = FlexWrap::Wrap;
        }),
    );
    let [first, second] = [(); 2].map(|()| {
        tree.spawn_child(
            popup,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(60.0);
                style.height = Length::Px(10.0);
                style.flex_shrink = 0.0;
            }),
        )
    });
    let (first, second) = (first?, second?);
    let mut request = OpenPresentation::surface(surface, Layer::new(popup, LayerKind::Persistent));
    let mut floating = FloatingSpec::new(
        PlacementTarget::Point([0.0; 2]),
        AnchorPlacement::BottomStart,
    );
    floating.policy.pipeline = PlacementPipeline::try_from_steps(&[PlacementStep::Size(
        PlacementSize::FIT_AVAILABLE_CROSS,
    )])?;
    floating.measurement = MeasurementPolicy::FitAvailable;
    request.floating = Some(floating);
    tree.open_presentation(request)?;
    let overlay_nodes = [popup, first, second];
    for id in overlay_nodes {
        tree.set_resize_observer(id, true)?;
    }
    let layout = |tree: &mut UiTree, size| {
        let scope = LayoutScope::new(tree, None);
        let mut callbacks = Vec::new();
        tree.track_layout_solves(true);
        tree.with_layout_publication(|tree| {
            layout_surface(
                tree,
                (ViewportMetrics::new(size), None),
                &scope,
                |_| (SolverSize::ZERO, None),
                |tree, id| {
                    if overlay_nodes.contains(&id) {
                        callbacks.push((id, tree.local_bounds(id)));
                    }
                },
            );
        });
        assert_eq!(tree.layout_root_solve_count(popup), 2);
        callbacks.sort_unstable_by_key(|&(id, _)| id);
        callbacks
    };
    let wrapped = Rect::new(0.0, 10.0, 60.0, 10.0);
    let fitted = Rect::new(0.0, 0.0, 80.0, 20.0);

    let first_bounds = Rect::new(0.0, 0.0, 60.0, 10.0);
    let fitted_bounds = [(popup, fitted), (first, first_bounds), (second, wrapped)];
    assert_eq!(
        layout(&mut tree, [80.0, 100.0]),
        fitted_bounds.map(|(id, bounds)| (id, Some(bounds)))
    );
    assert_eq!(tree.local_bounds(second), Some(wrapped));
    assert_eq!(tree.visual_bounds(popup), Some(fitted));
    assert_eq!(tree.drain_resized_nodes(), fitted_bounds);

    tree.set_layout_transition(
        second,
        Some(TransitionSpec {
            duration: 0.2,
            curve: Curve::Linear,
        }),
    );
    tree.clear_dirty();
    let callbacks = layout(&mut tree, [80.0, 120.0]);
    assert!(callbacks.contains(&(second, Some(wrapped))));
    assert_eq!(tree.local_bounds(second), Some(wrapped));
    assert!(tree.flip_state(second).is_none());
    assert!(!tree.dirty_nodes().contains(&second));
    assert!(tree.drain_resized_nodes().is_empty());

    let callbacks = layout(&mut tree, [130.0, 120.0]);
    let unwrapped = Rect::new(60.0, 0.0, 60.0, 10.0);
    assert_eq!(
        callbacks
            .iter()
            .copied()
            .filter(|&(id, _)| id == second)
            .collect::<Vec<_>>(),
        [(second, Some(unwrapped))]
    );
    assert_eq!(tree.local_bounds(second), Some(unwrapped));
    assert_eq!(
        tree.drain_resized_nodes(),
        vec![
            (popup, Rect::new(0.0, 0.0, 120.0, 10.0)),
            (second, unwrapped)
        ]
    );
    Ok(())
}

#[test]
fn clean_layout_preserves_the_raw_placement_of_a_revoked_domain_hit() {
    use crate::{
        SeatId,
        behaviors::{PortalClip, PortalModal},
    };

    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let style = NodeStyle::default().with(|style| {
        style.width = Length::Px(80.0);
        style.height = Length::Px(30.0);
    });
    let panel = tree
        .spawn_child(surface, NodeKind::Box, style.clone())
        .unwrap();
    let popup = tree.spawn_child(panel, NodeKind::Box, style).unwrap();
    let metrics = ViewportMetrics::new([240.0, 180.0]);
    tree.layout(LayoutPass::new(metrics));
    let host = tree
        .capture_portal_host(surface, panel, PortalClip::Panel, PortalModal::Local)
        .unwrap();
    let registration = tree
        .register_domain_hit(host, panel, 1_i64.into(), 1, Rect::new(9.0, 5.0, 7.0, 3.0))
        .unwrap();
    tree.open_presentation(
        crate::behaviors::OpenPresentation::portal_panel(
            host,
            Layer::new(popup, LayerKind::Persistent),
            tree.capture_presentation_seat(SeatId::PRIMARY),
        )
        .with_source(crate::behaviors::PresentationSource::DomainHit(
            &registration.hit(),
        )),
    )
    .unwrap();
    tree.layout(LayoutPass::new(metrics));
    let placed = tree.layer_placement(popup).unwrap();
    assert_eq!(
        tree.stored_placement_status(popup),
        Some(PlacementStatus::Placed(placed))
    );
    drop(registration);
    assert_eq!(tree.opening_id(popup), None);
    assert!(!tree.portal_is_live(popup));

    let snapshot = |tree: &UiTree| {
        (
            tree.layer_placement(popup),
            tree.stored_placement_status(popup),
            tree.layer_projections.get(popup).copied(),
            tree.visual_bounds(popup),
        )
    };
    let before = snapshot(&tree);
    assert_eq!(before.0, Some(placed));
    assert!(before.2.is_some());
    tree.clean_layout_rects(Some(surface), metrics, &mut TextLayoutCache::new(), 1.0);
    assert_eq!(snapshot(&tree), before);
    tree.layout(LayoutPass::new(metrics));
    assert!(!tree.layers.contains(popup));
}

#[test]
fn split_scope_revisits_an_old_probe_after_the_lead_width_changes() {
    use taffy::{LayoutInput, LayoutPartialTree, RequestedAxis, RunMode, SizingMode};

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let lead = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.set_split_scope(
        root,
        Some(SplitScopeConfig::new(0.5, 0.0, f32::INFINITY, 0.0, 0.0)),
    )
    .unwrap();
    tree.set_split_lead(lead, true).unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([80.0, 40.0])));

    let layout = &mut tree.layout;
    let mut measure = |input,
                       _: LeafProbe<'_>,
                       style: &ContainerStyle<'_>,
                       calc: &dyn Fn(CalcHandle, f32) -> f32| {
        compute_leaf_layout(input, style, calc, |_, _| SolverSize {
            width: 3.0,
            height: 8.0,
        })
    };
    let mut solve = Solve {
        native_text: false,
        nodes: &mut layout.nodes,
        children: &layout.children,
        flattened: &layout.flattened,
        styles: &mut layout.styles,
        root,
        split: &mut layout.split,
        queries: &mut layout.queries,
        relative: &mut layout.relative,
        viewport: ViewportMetrics::new([80.0, 40.0]),
        scale_factor: 1.0,
        root_sizing: &layout.root_sizing,
        active_split_frame: None,
        kinds: &tree.kinds,
        flags: &tree.styles.flags,
        authored: &tree.styles,
        active_axes: [true; 2],
        active_cell: None,
        active_grid_auto_fit: false,
        grid_repeat_budgets: Default::default(),
        layout_calcs: &tree.styles.calcs,
        natural_node: None,
        natural_boxes: &mut layout.reveal_natural_boxes,
        query_boxes: &mut layout.query_boxes,
        caches: &mut layout.caches,
        changed: &mut layout.changed,
        scroll_modes: &tree.styles.scroll_modes,
        scroll_content_extents: &tree.scroll_content_extents,
        gutter_changes: None,
        measure: &mut measure,
        a11y_changes: &mut tree.a11y_changes,
        overlay_scroll_geometry: None,
        work: solve::LayoutWork::default(),
    };
    let probe_input = |width, run_mode| LayoutInput {
        known_dimensions: SolverSize {
            width: Some(width),
            height: None,
        },
        known_dimensions_are_definite: SolverSize {
            width: true,
            height: true,
        },
        available_space: SolverSize {
            width: SolverSpace::Definite(width),
            height: SolverSpace::MaxContent,
        },
        sizing_mode: SizingMode::InherentSize,
        axis: RequestedAxis::Both,
        run_mode,
        ..LayoutInput::HIDDEN
    };
    for width in [
        80.0, 160.0, 80.0, 90.0, 100.0, 110.0, 120.0, 130.0, 140.0, 150.0, 160.0, 80.0,
    ] {
        let output =
            solve.compute_child_layout(taffy_id(root), probe_input(width, RunMode::ComputeSize));
        assert_eq!(output.size.width, width);
        assert_eq!(
            solve
                .styles
                .split_lead_style(lead)
                .unwrap()
                .size
                .width
                .dimension(),
            length(width / 2.0)
        );
    }
    let allocations = allocation_counter::measure(|| {
        solve.compute_child_layout(taffy_id(root), probe_input(80.0, RunMode::ComputeSize));
    });
    assert_eq!(allocations.count_total, 0);
    solve.compute_child_layout(taffy_id(root), probe_input(80.0, RunMode::PerformLayout));
    assert_eq!(solve.nodes[lead].measured.size.width, 40.0);
}

#[test]
fn layout_exclusion_keeps_snapshot_geometry_and_removes_its_split_prefix() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(200.0);
            style.height = Length::Px(40.0);
        }),
    );
    let bridge = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.display = Display::Contents;
            }),
        )
        .unwrap();
    let snapshot = tree
        .spawn_child(
            bridge,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(40.0);
                style.height = Length::Px(20.0);
            }),
        )
        .unwrap();
    let lead = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let field = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.set_split_scope(
        root,
        Some(SplitScopeConfig::new(0.5, 0.0, f32::INFINITY, 0.0, 0.0)),
    )
    .unwrap();
    tree.set_split_lead(lead, true).unwrap();
    let metrics = ViewportMetrics::new([200.0, 40.0]);
    tree.layout(LayoutPass::new(metrics));
    let frozen = tree.local_bounds(snapshot);
    assert_eq!(tree.bounds(lead).unwrap().width, 60.0);

    tree.exclude_exiting_snapshot_from_layout(bridge);
    tree.exclude_exiting_snapshot_from_layout(snapshot);
    tree.reorder_children(root, &[bridge, field, lead]).unwrap();
    tree.style_mut(snapshot, |style| style.width = Length::Px(70.0))
        .unwrap();
    tree.layout(LayoutPass::new(metrics));
    assert_eq!(tree.local_bounds(snapshot), frozen);
    assert_eq!(tree.bounds(lead).unwrap().width, 100.0);
    assert_eq!(tree.bounds(lead).unwrap().x, 0.0);

    tree.restore_exiting_snapshot_to_layout(bridge);
    tree.restore_exiting_snapshot_to_layout(snapshot);
    tree.layout(LayoutPass::new(metrics));
    assert_eq!(tree.bounds(snapshot).unwrap().width, 70.0);
    assert_eq!(tree.bounds(lead).unwrap().width, 30.0);
}

#[test]
fn post_walk_skips_stable_branches_and_updates_descendants_of_moved_nodes() {
    let mut tree = UiTree::new();
    let fixed = |width, height| {
        NodeStyle::default().with(|style| {
            style.width = Length::Px(width);
            style.height = Length::Px(height);
        })
    };
    let root = tree.spawn(NodeKind::Box, fixed(200.0, 100.0));
    let stable = tree
        .spawn_child(root, NodeKind::Box, fixed(80.0, 20.0))
        .unwrap();
    for _ in 0..32 {
        tree.spawn_child(stable, NodeKind::Box, fixed(2.0, 2.0))
            .unwrap();
    }
    let moved = tree
        .spawn_child(root, NodeKind::Box, fixed(50.0, 30.0))
        .unwrap();
    let descendant = tree
        .spawn_child(moved, NodeKind::Box, fixed(5.0, 8.0))
        .unwrap();
    let metrics = ViewportMetrics::new([200.0, 100.0]);
    tree.layout(LayoutPass::new(metrics));
    assert_eq!(tree.bounds(descendant).unwrap().x, 80.0);

    tree.style_mut(moved, |style| style.inset.start = Length::Px(7.0))
        .unwrap();
    let mut visited = Vec::new();
    let scope = LayoutScope::new(&tree, None);
    layout_surface(
        &mut tree,
        (metrics, None),
        &scope,
        |_| (SolverSize::ZERO, None),
        |_, id| visited.push(id),
    );
    assert_eq!(
        tree.bounds(descendant),
        Some(Rect::new(87.0, 0.0, 5.0, 8.0))
    );
    visited.sort_unstable();
    assert_eq!(visited, [root, moved]);

    tree.set_text(descendant, "edited").unwrap();
    visited.clear();
    layout_surface(
        &mut tree,
        (metrics, None),
        &scope,
        |_| (SolverSize::ZERO, None),
        |_, id| visited.push(id),
    );
    assert_eq!(visited, [descendant]);
}

#[test]
fn clean_layout_measures_anchor_width_before_the_live_layout_catches_up() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let anchor = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(16.0);
                style.height = Length::Px(16.0);
            }),
        )
        .unwrap();
    tree.node_mut(anchor)
        .unwrap()
        .set_transform(Transform2d {
            scale: [2.0, 1.0],
            ..Default::default()
        })
        .unwrap();
    let popup = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.open_presentation(crate::behaviors::OpenPresentation::surface(
        root,
        Layer::new(popup, LayerKind::Popover).with(|layer| {
            layer.anchor = Some(anchor);
            layer.placement = Some(Placement::default());
            layer.placement_size = PlacementSize::MATCH_ANCHOR_WIDTH;
        }),
    ))
    .unwrap();
    let metrics = ViewportMetrics::new([160.0, 80.0]);
    tree.layout(LayoutPass::new(metrics));
    let previous = tree.local_bounds(popup).unwrap();
    assert_eq!(previous.width, 32.0);

    tree.style_mut(anchor, |style| style.width = Length::Px(40.0))
        .unwrap();
    let mut text = TextLayoutCache::new();
    let clean = tree.clean_layout_rects(Some(root), metrics, &mut text, 1.0);
    let expected = clean.into_iter().find(|(id, _)| *id == popup).unwrap().1;
    assert_eq!(expected.width, 80.0);
    assert_eq!(tree.local_bounds(popup), Some(previous));

    tree.layout(LayoutPass::new(metrics));
    assert_eq!(tree.local_bounds(popup), Some(expected));
}

#[test]
fn same_vertical_text_metrics_rejects_trim_baseline_and_margin_changes_at_equal_height() {
    use crate::text::{TextBoxTrim, TextStyle};
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Percent(100.);
            s.height = Length::Percent(100.);
        }),
    );
    let label = tree
        .spawn_child(
            root,
            NodeKind::Text("Hello world".into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.);
            }),
        )
        .unwrap();
    tree.set_text_style(
        label,
        Some(TextStyle::default().with(|s| {
            s.font_size = Length::Px(16.);
            s.text_box_trim = TextBoxTrim::None;
        })),
    )
    .unwrap();
    let mut text = TextLayoutCache::new();
    text.register_font_bytes(ttf_noto_sans::REGULAR);

    // Lay out at two distinct widths that keep identical vertical metrics.
    tree.layout(LayoutPass::new(ViewportMetrics::new([240., 120.])).with_text(&mut text, 1.));
    let old = tree.local_bounds(label).unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([200., 120.])).with_text(&mut text, 1.));
    let new = tree.local_bounds(label).unwrap();
    assert_ne!(old.width, new.width);
    assert_eq!(old.height, new.height);
    assert!(tree.same_vertical_text_metrics(label, old, new));

    // 1. Changing top_trim (text_box_trim) at equal box height must be rejected.
    let saved = tree.layout.measured_text_envelopes[&label].0;
    tree.layout
        .measured_text_envelopes
        .get_mut(&label)
        .unwrap()
        .0[1]
        .block
        .top_trim += 2.0;
    assert!(!tree.same_vertical_text_metrics(label, old, new));
    tree.layout
        .measured_text_envelopes
        .get_mut(&label)
        .unwrap()
        .0 = saved;
    assert!(tree.same_vertical_text_metrics(label, old, new));

    // 2. Changing margin (shadow/stroke ink margin) at equal box height must be rejected.
    tree.layout
        .measured_text_envelopes
        .get_mut(&label)
        .unwrap()
        .0[1]
        .margin += 4.0;
    assert!(!tree.same_vertical_text_metrics(label, old, new));
    tree.layout
        .measured_text_envelopes
        .get_mut(&label)
        .unwrap()
        .0 = saved;
    assert!(tree.same_vertical_text_metrics(label, old, new));

    // 3. Changing first_baseline at equal box height must be rejected.
    assert!(tree.layout.caches.entries.shift_final_baseline(
        tree.layout.nodes[label].cache_id,
        new.width,
        new.height,
        1.5,
    ));
    assert!(!tree.same_vertical_text_metrics(label, old, new));
}
