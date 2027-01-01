use super::common::fixed;

use fret_core::layout::{
    AvailableSpace, Display, FlexDirection, LayoutPass, Length, Size, ViewportMetrics,
};
use fret_core::paint::{PaintCache, extract_draw_list};
use fret_core::text::{ResolvedTextStyle, TextLayoutCache, TextStyle};
use fret_core::{NodeKind, NodeStyle, UiTree, UiValue};
use fret_render::{Color, DrawCmd, DrawList, Rect};

fn pass<'a>() -> LayoutPass<'a> {
    LayoutPass::new(ViewportMetrics::new([400.0, 200.0]))
}

#[test]
fn contents_splices_nested_groups_in_flex_and_grid_without_reparenting() {
    assert!(size_of::<NodeKind>() <= 48);
    for display in [Display::Flex, Display::Grid] {
        let mut tree = UiTree::new();
        let mut style = fixed(125.0, 40.0);
        style.display = display;
        style.gap = Length::Px(5.0);
        assert!(style.apply_property("grid-template-columns", &UiValue::from("20px 20px 20px")));
        let root = tree.spawn(NodeKind::Box, style);
        let before = tree
            .spawn_child(root, NodeKind::Box, fixed(20.0, 20.0))
            .unwrap();
        let mut group_style = fixed(80.0, 30.0);
        assert!(group_style.apply_property("display", &UiValue::from("contents")));
        group_style.background = Color::WHITE;
        group_style.clip_children = true;
        let group = tree
            .spawn_child(root, NodeKind::Box, group_style.clone())
            .unwrap();
        let nested = tree.spawn_child(group, NodeKind::Box, group_style).unwrap();
        let child = tree
            .spawn_child(
                nested,
                NodeKind::Box,
                fixed(20.0, 20.0).with(|style| {
                    style.background = Color::BLACK;
                }),
            )
            .unwrap();
        let after = tree
            .spawn_child(root, NodeKind::Box, fixed(20.0, 20.0))
            .unwrap();

        tree.layout(pass());
        assert_eq!(tree.children(root), &[before, group, after]);
        assert_eq!(tree.parent(child), Some(nested));
        assert_eq!(tree.local_bounds(group), Some(Rect::default()));
        assert_eq!(tree.local_bounds(nested), Some(Rect::default()));
        assert_eq!(tree.box_model(group), None);
        assert_eq!(tree.bounds(child), Some(Rect::new(25.0, 0.0, 20.0, 20.0)));
        assert_eq!(tree.bounds(after), Some(Rect::new(50.0, 0.0, 20.0, 20.0)));
        assert_eq!(tree.hit_test(root, [30.0, 10.0]), Some(child));
        assert_ne!(tree.hit_test(root, [22.0, 10.0]), Some(group));
        let mut list = DrawList::new();
        extract_draw_list(
            &tree,
            root,
            &mut TextLayoutCache::new(),
            &mut PaintCache::new(),
            1.0,
            &mut list,
        );
        assert!(
            matches!(list.commands(), [DrawCmd::SdfQuad { bounds, fill, .. }]
            if *bounds == Rect::new(25.0, 0.0, 20.0, 20.0) && *fill == Color::BLACK)
        );

        tree.reorder_children(root, &[after, before, group])
            .unwrap();
        tree.layout(pass());
        assert_eq!(tree.bounds(child).unwrap().x, 50.0);
        assert_eq!(tree.hit_test(root, [55.0, 10.0]), Some(child));
        assert_eq!(tree.parent(child), Some(nested));

        tree.append_child(group, before).unwrap();
        tree.layout(pass());
        assert_eq!(tree.bounds(child).unwrap().x, 25.0);
        assert_eq!(tree.bounds(before).unwrap().x, 50.0);
        assert_eq!(tree.parent(before), Some(group));
    }
}

#[test]
fn composite_lengths_keep_the_property_basis_and_refresh_viewport_units() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        fixed(200.0, 100.0).with(|style| {
            style.flex_direction = FlexDirection::Column;
        }),
    );
    let mut style = fixed(0.0, 10.0);
    assert!(style.apply_property("width", &UiValue::from("100% - 24px")));
    let wide = tree
        .spawn_child(root, NodeKind::Box, style.clone())
        .unwrap();
    assert!(style.apply_property("width", &UiValue::from("min(100% - 16px, 420px)")));
    let capped = tree
        .spawn_child(root, NodeKind::Box, style.clone())
        .unwrap();
    assert!(style.apply_property(
        "width",
        &UiValue::from("clamp(50px, max(20px, 25% + 1rem + 2vw + 3vh + 1vmin + 1vmax), 120px)"),
    ));
    let mixed = tree.spawn_child(root, NodeKind::Box, style).unwrap();

    tree.layout(pass());
    assert_eq!(tree.bounds(wide).unwrap().width, 176.0);
    assert_eq!(tree.bounds(capped).unwrap().width, 184.0);
    assert_eq!(tree.bounds(mixed).unwrap().width, 86.0);
    let mut metrics = ViewportMetrics::new([300.0, 100.0]);
    metrics.root_font_size = 24.0;
    tree.layout(LayoutPass::new(metrics));
    assert_eq!(tree.bounds(mixed).unwrap().width, 87.0);
}

#[test]
fn inverted_composite_clamp_has_a_finite_fault_fallback() {
    let mut style = fixed(0.0, 10.0);
    assert!(style.apply_property("width", &UiValue::from("clamp(50px, 10px, 20px)")));
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, style);
    tree.layout(pass());
    assert_eq!(tree.bounds(root).unwrap().width, 0.0);
}

#[test]
fn composite_lengths_reject_dimension_changing_operations() {
    let mut style = NodeStyle::default();
    for invalid in [
        "calc(25% + 2)",
        "min(16px, 2)",
        "clamp(0px, 1, 20px)",
        "calc(2rem * 10vw)",
        "calc(2 / 10px)",
    ] {
        assert!(
            !style.apply_property("width", &UiValue::from(invalid)),
            "{invalid}"
        );
    }
    assert!(style.apply_property("width", &UiValue::from("calc(2 * (25% + 1rem) / 4)")));
}

#[test]
fn explicit_grid_auto_repeats_expand_and_only_auto_fit_collapses_empty_tracks() {
    use fret_core::layout::{
        AxisSizing, ContainerTopology, GridMax, GridMin, GridTrack, RepetitionCount, TrackSize,
    };

    for (count, wide_column) in [
        (RepetitionCount::AutoFill, 50.),
        (RepetitionCount::AutoFit, 75.),
    ] {
        let mut tree = UiTree::new();
        let grid = tree.spawn(
            NodeKind::Box,
            fixed(150., 40.).with(|style| {
                style.topology = Some(ContainerTopology::Grid);
                style.grid_template_columns = vec![GridTrack::Repeat {
                    count,
                    tracks: vec![TrackSize {
                        min: GridMin::Length(Length::Px(40.)),
                        max: GridMax::Fraction(1.),
                    }],
                    line_names: Vec::new(),
                }];
                style.grid_auto_rows = vec![TrackSize {
                    min: GridMin::Length(Length::Px(20.)),
                    max: GridMax::Length(Length::Px(20.)),
                }];
            }),
        );
        let [first, second] = [(); 2].map(|()| {
            tree.spawn_child(grid, NodeKind::Box, fixed(10., 10.))
                .unwrap()
        });
        tree.layout(pass());
        assert_eq!(tree.bounds(first), Some(Rect::new(0., 0., 10., 10.)));
        assert_eq!(
            tree.bounds(second),
            Some(Rect::new(wide_column, 0., 10., 10.)),
            "{count:?}"
        );

        tree.node_mut(grid)
            .unwrap()
            .edit_style(|style| style.w = Some(AxisSizing::Length(Length::Px(70.))))
            .unwrap();
        tree.layout(pass());
        assert_eq!(
            tree.bounds(second),
            Some(Rect::new(0., 20., 10., 10.)),
            "{count:?}"
        );
    }
}

#[test]
fn wide_explicit_auto_repeat_wraps_at_track_64_and_auto_fit_collapses_empty_tracks() {
    use fret_core::layout::{
        AlignItems, ContainerTopology, GridMax, GridMin, GridTrack, RepetitionCount, TrackSize,
    };

    for topology in [ContainerTopology::Grid, ContainerTopology::GridLanes] {
        for count in [RepetitionCount::AutoFill, RepetitionCount::AutoFit] {
            let mut tree = UiTree::new();
            let grid = tree.spawn(
                NodeKind::Box,
                fixed(2_560.0, 80.0).with(|style| {
                    style.topology = Some(topology);
                    style.justify_items = Some(AlignItems::STRETCH);
                    style.grid_template_columns = vec![GridTrack::Repeat {
                        count,
                        tracks: vec![TrackSize {
                            min: GridMin::Length(Length::Px(2.0)),
                            max: GridMax::Fraction(1.0),
                        }],
                        line_names: Vec::new(),
                    }];
                    style.grid_auto_rows = vec![TrackSize {
                        min: GridMin::Length(Length::Px(20.0)),
                        max: GridMax::Length(Length::Px(20.0)),
                    }];
                }),
            );
            let children: Vec<_> = (0..65)
                .map(|_| {
                    let card = fixed(1., 10.).with(|style| style.width = Length::Auto);
                    tree.spawn_child(grid, NodeKind::Box, card).unwrap()
                })
                .collect();
            tree.layout(pass());
            assert_eq!(
                tree.local_bounds(children[63]).unwrap().x,
                2_520.0,
                "{count:?}"
            );
            let wrapped = tree.local_bounds(children[64]).unwrap();
            assert_eq!(
                [wrapped.x, wrapped.y],
                [
                    0.0,
                    if topology == ContainerTopology::Grid {
                        20.
                    } else {
                        10.
                    }
                ],
                "{count:?}"
            );

            for &child in &children[2..] {
                assert!(tree.remove_subtree(child));
            }
            tree.layout(pass());
            let second_x = if count == RepetitionCount::AutoFit {
                1_280.0
            } else {
                40.0
            };
            let first = tree.local_bounds(children[0]).unwrap();
            let second = tree.local_bounds(children[1]).unwrap();
            assert_eq!(
                [first.width, second.width, second.x],
                [second_x; 3],
                "{topology:?} {count:?}"
            );
        }
    }
}

#[test]
fn capped_auto_fit_preserves_fixed_lengths_fraction_weights_and_gaps() {
    use fret_core::layout::{
        ContainerTopology, GridMax, GridMin, GridTrack, RepetitionCount, TrackSize,
    };

    for (tail, full_second_x, sparse_second_x) in [
        (GridMax::Length(Length::Px(6.0)), 6.0, 6.0),
        (GridMax::Fraction(3.0), 28.0, 834.0),
    ] {
        let mut tree = UiTree::new();
        let grid = tree.spawn(
            NodeKind::Box,
            fixed(3_324.0, 80.0).with(|style| {
                style.topology = Some(ContainerTopology::Grid);
                style.column_gap = Some(Length::Px(4.0));
                style.grid_template_columns = vec![GridTrack::Repeat {
                    count: RepetitionCount::AutoFit,
                    tracks: vec![
                        TrackSize {
                            min: GridMin::Length(Length::Px(2.0)),
                            max: if matches!(tail, GridMax::Fraction(_)) {
                                GridMax::Fraction(1.0)
                            } else {
                                GridMax::Length(Length::Px(2.0))
                            },
                        },
                        TrackSize {
                            min: GridMin::Length(Length::Px(6.0)),
                            max: tail,
                        },
                    ],
                    line_names: Vec::new(),
                }];
                style.grid_auto_rows = vec![TrackSize {
                    min: GridMin::Length(Length::Px(20.0)),
                    max: GridMax::Length(Length::Px(20.0)),
                }];
            }),
        );
        let children: Vec<_> = (0..65)
            .map(|_| {
                tree.spawn_child(grid, NodeKind::Box, fixed(1.0, 10.0))
                    .unwrap()
            })
            .collect();
        tree.layout(pass());
        assert_eq!(tree.local_bounds(children[64]).unwrap().y, 20.0);
        assert_eq!(tree.local_bounds(children[1]).unwrap().x, full_second_x);

        for &child in &children[2..] {
            assert!(tree.remove_subtree(child));
        }
        tree.layout(pass());
        assert_eq!(tree.local_bounds(children[1]).unwrap().x, sparse_second_x);
    }
}

#[test]
fn mixed_auto_repeat_keeps_intrinsic_prefix_and_fixed_suffix_tracks() {
    use fret_core::layout::{
        ContainerTopology, GridMax, GridMin, GridTrack, RepetitionCount, TrackSize,
    };

    for count in [RepetitionCount::AutoFill, RepetitionCount::AutoFit] {
        let mut tree = UiTree::new();
        let grid = tree.spawn(
            NodeKind::Box,
            fixed(300.0, 60.0).with(|style| {
                style.topology = Some(ContainerTopology::Grid);
                style.grid_template_columns = vec![
                    GridTrack::length(Length::MaxContent),
                    GridTrack::Repeat {
                        count,
                        tracks: vec![TrackSize {
                            min: GridMin::Length(Length::Px(12.0)),
                            max: GridMax::Length(Length::Px(12.0)),
                        }],
                        line_names: Vec::new(),
                    },
                    GridTrack::length(Length::Px(24.0)),
                ];
            }),
        );
        let children = [32.0, 6.0, 8.0].map(|w| {
            tree.spawn_child(grid, NodeKind::Box, fixed(w, 10.0))
                .unwrap()
        });
        tree.layout(pass());
        let xs = children.map(|child| tree.local_bounds(child).unwrap().x);
        assert_eq!(xs, [0.0, 32.0, 44.0], "{count:?}");
    }
}

#[test]
fn composite_grid_tracks_use_the_corresponding_axis_for_percentages() {
    let mut tree = UiTree::new();
    let mut style = fixed(200.0, 100.0);
    style.display = Display::Grid;
    assert!(style.apply_property(
        "grid-template-columns",
        &UiValue::from("minmax(min(25% + 1rem, 80px), max(10vw, 40%))"),
    ));
    assert!(style.apply_property(
        "grid-template-rows",
        &UiValue::from("clamp(20px, 50% - 5px, 60px)"),
    ));
    let root = tree.spawn(NodeKind::Box, style);
    let child = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.layout(pass());
    assert_eq!(tree.bounds(child), Some(Rect::new(0.0, 0.0, 80.0, 45.0)));
}

#[test]
fn overflow_auto_converges_across_the_one_pixel_boundary() {
    let mut style = fixed(100.0, 100.0);
    style.flex_direction = FlexDirection::Column;
    assert!(style.apply_property("overflow-y", &UiValue::from("auto")));
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, style);
    let child = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    for (iteration, step) in (-4..=4).chain((-4..4).rev()).enumerate() {
        let mut widths = Vec::new();
        let mut measure = |id,
                           _: &NodeKind,
                           _: ResolvedTextStyle<'_>,
                           _: Size<Option<f32>>,
                           available: Size<AvailableSpace>| {
            assert_eq!(id, child);
            let width = available.width.into_option().unwrap_or(100.0);
            if !widths.contains(&width) {
                widths.push(width);
            }
            Size {
                width,
                height: 100.0 + step as f32 * 0.5 - if width < 100.0 { 1.0 } else { 0.0 },
            }
        };
        tree.mark_dirty(child, fret_core::DirtyFlags::LAYOUT);
        tree.layout(pass().with_measure(&mut measure));
        let bounds = tree.content_bounds(root).unwrap();
        assert!(widths.len() <= 2, "{widths:?}");
        if iteration == 5 {
            assert_eq!(widths, [100.0, 88.0]);
            assert_eq!(bounds.width, 88.0);
            assert_eq!(tree.scroll_limit(root)[1], 0.0);
        }
        if step == 4 {
            assert_eq!(bounds.width, 88.0);
            assert_eq!(tree.scroll_limit(root)[1], 1.0);
        }
        if step == -4 {
            assert_eq!(bounds.width, 100.0);
        }
        assert!(!tree.needs_layout(&pass()));
        tree.layout(pass());
        assert_eq!(tree.content_bounds(root), Some(bounds));
    }
}

#[test]
fn equal_leaf_measurements_skip_the_enclosing_layout_pass() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use fret_core::observe::{CoreFrameStats, UiObserver};

    #[derive(Default)]
    struct Passes(AtomicUsize);

    impl UiObserver for Passes {
        fn on_frame(&self, stats: CoreFrameStats) {
            self.0.store(stats.layout_passes, Ordering::Relaxed);
        }
    }

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, fixed(200.0, 80.0));
    let row = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let label = tree
        .spawn_child(row, NodeKind::Text("11".into()), NodeStyle::default())
        .unwrap();
    let marker = tree
        .spawn_child(row, NodeKind::Box, fixed(10.0, 10.0))
        .unwrap();
    let passes = Arc::new(Passes::default());
    tree.set_observer(Some(passes.clone()));
    let mut measure = |_, kind: &NodeKind, _: ResolvedTextStyle<'_>, _, _| match kind {
        NodeKind::Text(text) => Size {
            width: text.len() as f32 * 10.0,
            height: 12.0,
        },
        _ => Size::ZERO,
    };
    for (value, x, expected_passes) in [("11", 20.0, 1), ("22", 20.0, 0), ("333", 30.0, 1)] {
        tree.set_text_authoritative(label, value).unwrap();
        tree.layout(pass().with_measure(&mut measure));
        tree.observe_frame(&DrawList::new());
        assert_eq!(tree.local_bounds(marker).unwrap().x, x);
        let actual = passes.0.load(Ordering::Relaxed);
        assert_eq!(actual, expected_passes, "layout passes for {value}");
        assert!(!tree.needs_layout(&pass()));
        tree.clear_dirty();
    }
}

#[test]
fn equal_percent_width_leaf_probe_skips_enclosing_solve() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        fixed(200., 400.).with(|s| s.flex_direction = FlexDirection::Column),
    );
    let row = fixed(200., 40.).with(|s| {
        s.width = Length::Percent(100.);
        s.flex_shrink = 0.;
        s.min_height = Length::Px(0.);
    });
    for _ in 0..100 {
        tree.spawn_child(root, NodeKind::Box, row.clone()).unwrap();
    }
    let leaf = tree.children(root)[50];
    let mut probes = Vec::new();
    let mut measure = |id, _: &NodeKind, _: ResolvedTextStyle<'_>, _, _| {
        probes.push(id);
        Size {
            width: 10.,
            height: 12.,
        }
    };
    tree.layout(pass().with_measure(&mut measure));
    assert_eq!(tree.local_bounds(leaf).unwrap().width, 200.);
    tree.clear_dirty();
    tree.track_layout_solves(true);
    tree.mark_dirty(leaf, fret_core::DirtyFlags::LAYOUT);
    tree.layout(pass().with_measure(&mut measure));
    assert_eq!(tree.layout_root_solve_count(root), 0);
    assert_eq!(tree.layout_solve_count(), 0);
    assert_eq!(probes.iter().filter(|&&id| id == leaf).count(), 2);
    assert_eq!(probes.len(), 101);

    // Even with unchanged border dimensions, new overflow invalidates the final.
    tree.clear_dirty();
    tree.mark_dirty(leaf, fret_core::DirtyFlags::LAYOUT);
    tree.layout(pass().with_measure(&mut |id, _, _, _, _| Size {
        width: if id == leaf { 240. } else { 10. },
        height: 12.,
    }));
    assert_eq!(tree.layout_root_solve_count(root), 1);
    assert_eq!(tree.layout_metrics(leaf)[2], 240.);
}

#[test]
fn fixed_leaf_reuses_measurement_across_an_unread_parent_axis_change() {
    use std::cell::Cell;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, fixed(200.0, 40.0));
    let independent = tree
        .spawn_child(root, NodeKind::Box, fixed(20.0, 20.0))
        .unwrap();
    let dependent = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(30.0);
                style.height = Length::Percent(50.0);
                style.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    let probes = Cell::new(0);
    let mut measure = |id, _: &NodeKind, _: ResolvedTextStyle<'_>, _, _| {
        if id == independent {
            probes.set(probes.get() + 1);
        }
        Size::ZERO
    };
    tree.layout(pass().with_measure(&mut measure));
    assert_eq!(tree.bounds(dependent).unwrap().height, 20.0);
    assert!(probes.replace(0) > 0);
    tree.node_mut(root)
        .unwrap()
        .edit_style(|style| style.height = Length::Px(80.0))
        .unwrap();
    tree.layout(pass().with_measure(&mut measure));
    assert_eq!(tree.bounds(dependent).unwrap().height, 40.0);
    assert_eq!(probes.get(), 0);
}

#[test]
fn a_growing_zero_basis_item_keeps_its_intrinsic_height_in_a_shrink_to_fit_column() {
    use fret_core::layout::{AlignItems, RootSizing};

    let mut tree = UiTree::new();
    let column = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.flex_direction = FlexDirection::Column;
            style.width = Length::Px(100.0);
            style.align_items = AlignItems::START;
        }),
    );
    let child = tree
        .spawn_child(
            column,
            NodeKind::Text("label".into()),
            NodeStyle::default().with(|style| {
                style.flex_grow = 1.0;
                style.flex_basis = Length::Px(0.0);
                style.min_height = Length::Px(0.0);
            }),
        )
        .unwrap();
    tree.layout(
        pass()
            .for_root(
                column,
                RootSizing::Intrinsic {
                    max: Some([100.0, 80.0]),
                },
            )
            .with_measure(&mut |_, _, _, _, _| Size {
                width: 30.0,
                height: 22.0,
            }),
    );
    assert_eq!(tree.local_bounds(column).unwrap().height, 22.0);
    assert_eq!(tree.local_bounds(child).unwrap().height, 22.0);
}

#[test]
fn a_min_width_widened_column_measures_wrapped_labels_at_the_used_width() {
    let mut tree = UiTree::new();
    let column = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.flex_direction = FlexDirection::Column;
            style.min_width = Length::Px(160.0);
        }),
    );
    let label = tree
        .spawn_child(
            column,
            NodeKind::Text("aa aa aa".into()),
            NodeStyle::default(),
        )
        .unwrap();
    tree.node_mut(label)
        .unwrap()
        .set_text_style(Some(TextStyle::default().with(|style| {
            style.wrap = true;
            style.font_family = "Ahem".into();
            style.line_height = fret_core::text::LineHeight::Absolute(16.0);
        })))
        .unwrap();
    let mut text = TextLayoutCache::new();
    assert_eq!(text.register_font_bytes(font_test_data::AHEM), 1);
    for width in [200.0, 65.0, 200.0] {
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([width, 200.0])).with_text(&mut text, 1.0),
        );
        assert_eq!(tree.local_bounds(column).unwrap().width, 160.0);
        assert_eq!(tree.local_bounds(column).unwrap().height, 16.0);
        assert_eq!(tree.local_bounds(label).unwrap().height, 16.0);
    }
}

#[test]
fn fixed_layout_boundaries_republish_overflow_that_escapes_the_box() {
    use fret_core::layout::{AlignItems, EdgeInsets, Overflow, Position};

    for absolute in [false, true] {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            fixed(200.0, 80.0).with(|style| {
                style.overflow_x = Overflow::Scroll;
            }),
        );
        let panel = tree
            .spawn_child(
                root,
                NodeKind::Box,
                fixed(60.0, 40.0).with(|style| {
                    style.align_items = AlignItems::START;
                    if absolute {
                        style.position = Position::Absolute;
                        style.inset = EdgeInsets {
                            start: Length::Px(10.0),
                            ..EdgeInsets::default()
                        };
                    }
                }),
            )
            .unwrap();
        let label = tree
            .spawn_child(
                panel,
                NodeKind::Text("a".into()),
                NodeStyle::default().with(|style| {
                    style.flex_shrink = 0.0;
                }),
            )
            .unwrap();
        let mut measure = |_, kind: &NodeKind, _: ResolvedTextStyle<'_>, _, _| match kind {
            NodeKind::Text(text) => Size {
                width: text.len() as f32 * 20.0,
                height: 12.0,
            },
            _ => Size::ZERO,
        };
        let mut previous = None;
        for (content, width, scroll) in [
            ("a", 20.0, false),
            ("ab", 40.0, false),
            ("abcdefghijklm", 260.0, true),
            ("a", 20.0, false),
        ] {
            tree.set_text_authoritative(label, content).unwrap();
            tree.layout(pass().with_measure(&mut measure));
            assert_eq!(tree.local_bounds(label).unwrap().width, width);
            let bounds = tree.local_bounds(panel).unwrap();
            assert_eq!(*previous.get_or_insert(bounds), bounds);
            assert_eq!(
                tree.scroll_limit(root)[0] > 0.0,
                scroll,
                "absolute={absolute}"
            );
        }
    }
}

mod masonry {
    use super::*;
    use fret_core::layout::{
        ContainerTopology, FitTolerance, FlexWrap, GridAutoFlow, GridLanesDirection, GridMax,
        GridMin, GridPlacement, GridTrack, Line, Position, RepetitionCount, TrackSize,
    };

    fn lanes(rows: bool) -> NodeStyle {
        fixed(100., 100.).with(|style| {
            style.topology = Some(ContainerTopology::GridLanes);
            let tracks = vec![GridTrack::length(Length::Px(50.)); 2];
            if rows {
                style.grid_template_rows = tracks;
            } else {
                style.grid_template_columns = tracks;
            }
        })
    }

    fn positions<const N: usize>(style: NodeStyle, children: [NodeStyle; N]) -> [Rect; N] {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, style);
        let ids = children.map(|child| tree.spawn_child(root, NodeKind::Box, child).unwrap());
        tree.layout(pass());
        ids.map(|id| tree.bounds(id).unwrap())
    }

    #[test]
    fn orientation_and_tolerance_choose_the_shortest_lane_or_cursor() {
        for (rows, direction) in [
            (false, GridLanesDirection::Normal),
            (true, GridLanesDirection::Normal),
            (false, GridLanesDirection::Column),
            (true, GridLanesDirection::Row),
        ] {
            let mut style = lanes(rows);
            style.grid_lanes_direction = direction;
            if direction != GridLanesDirection::Normal {
                style.grid_template_rows = lanes(true).grid_template_rows;
                style.grid_template_columns = lanes(false).grid_template_columns;
            }
            let calc = style.calc_length("calc(5% + 5px)").unwrap();
            for (tolerance, cursor) in [
                (FitTolerance::default(), false),
                (FitTolerance::Length(Length::Px(9.)), false),
                (FitTolerance::Length(Length::Px(10.)), true),
                (FitTolerance::Length(Length::Percent(10.)), true),
                (FitTolerance::Length(calc), true),
                (FitTolerance::Infinite, true),
            ] {
                style.fit_tolerance = tolerance;
                let children = [30., 20., 10.].map(|size| {
                    if rows {
                        fixed(size, 10.)
                    } else {
                        fixed(10., size)
                    }
                });
                let boxes = positions(style.clone(), children);
                let (lane, offset) = if cursor { (0., 30.) } else { (50., 20.) };
                let expected = if rows { (offset, lane) } else { (lane, offset) };
                assert_eq!(
                    (boxes[2].x, boxes[2].y),
                    expected,
                    "{direction:?} {tolerance:?}"
                );
            }
        }
    }

    #[test]
    fn dense_backfills_a_hole_before_a_span_and_absolute_items_follow_grid_lines() {
        for rows in [false, true] {
            for dense in [false, true] {
                let mut style = lanes(rows);
                if dense {
                    style.grid_auto_flow = if rows {
                        GridAutoFlow::ColumnDense
                    } else {
                        GridAutoFlow::RowDense
                    };
                }
                let place = |style: &mut NodeStyle, line| {
                    if rows {
                        style.grid_row = Some(line);
                    } else {
                        style.grid_column = Some(line);
                    }
                };
                let mut span = fixed(10., 10.);
                place(
                    &mut span,
                    Line {
                        start: GridPlacement::Auto,
                        end: GridPlacement::Span(2),
                    },
                );
                let absolute = fixed(8., 8.).with(|style| {
                    style.position = Position::Absolute;
                    place(style, Line::from_line_index(2));
                });
                let boxes = positions(style, [fixed(30., 30.), span, fixed(10., 10.), absolute]);
                let axes = |rect: Rect| {
                    if rows {
                        (rect.y, rect.x)
                    } else {
                        (rect.x, rect.y)
                    }
                };
                assert_eq!(axes(boxes[1]), (0., 30.));
                assert_eq!(axes(boxes[2]), if dense { (50., 0.) } else { (0., 40.) });
                assert_eq!(axes(boxes[3]), (50., 0.));
            }
        }
    }

    #[test]
    fn automatic_repetitions_measure_intrinsic_lanes() {
        for count in [RepetitionCount::AutoFill, RepetitionCount::AutoFit] {
            for (min, max) in [
                (GridMin::Length(Length::Auto), GridMax::Length(Length::Auto)),
                (GridMin::MinContent, GridMax::MinContent),
                (GridMin::MaxContent, GridMax::MaxContent),
                (
                    GridMin::Length(Length::Auto),
                    GridMax::FitContent(Length::Px(60.)),
                ),
                (GridMin::Length(Length::Px(40.)), GridMax::Fraction(1.)),
            ] {
                let mut style = lanes(false);
                style.grid_template_columns = vec![GridTrack::Repeat {
                    count,
                    tracks: vec![TrackSize { min, max }],
                    line_names: Vec::new(),
                }];
                let boxes = positions(style, [(); 3].map(|()| fixed(40., 10.)));
                assert!(boxes[1].x >= 40., "{count:?} {max:?} {boxes:?}");
                assert_eq!(boxes[2].y, 10., "{count:?} {max:?} {boxes:?}");
            }
        }
    }

    fn intrinsic_pattern(count: RepetitionCount) -> GridTrack {
        GridTrack::Repeat {
            count,
            tracks: vec![TrackSize {
                min: GridMin::MinContent,
                max: GridMax::MaxContent,
            }],
            line_names: Vec::new(),
        }
    }

    #[test]
    fn spanning_intrinsic_lanes_charge_each_track_its_share_on_both_axes() {
        for rows in [false, true] {
            let style = fixed(1000., 1000.).with(|style| {
                style.topology = Some(ContainerTopology::GridLanes);
                let pattern = vec![intrinsic_pattern(RepetitionCount::AutoFill)];
                if rows {
                    style.grid_template_rows = pattern;
                } else {
                    style.grid_template_columns = pattern;
                }
            });
            let children = [(); 33].map(|()| {
                fixed(20., 20.).with(|style| {
                    let placement = Some(Line {
                        start: GridPlacement::Auto,
                        end: GridPlacement::Span(2),
                    });
                    if rows {
                        style.grid_row = placement;
                    } else {
                        style.grid_column = placement;
                    }
                })
            });
            let boxes = positions(style, children);
            let stacking = |rect: Rect| if rows { rect.x } else { rect.y };
            assert_eq!(stacking(boxes[31]), 0.);
            assert_eq!(stacking(boxes[32]), 20.);
        }
    }

    #[test]
    fn intrinsic_fit_caps_and_margins_bound_the_pattern_before_counting() {
        use fret_core::layout::EdgeInsets;
        let fit = TrackSize {
            min: GridMin::MinContent,
            max: GridMax::MaxContent,
        };
        let capped = TrackSize {
            min: GridMin::Length(Length::Auto),
            max: GridMax::FitContent(Length::Px(4.)),
        };
        for (tracks, margin) in [
            (vec![fit], -8.),
            (vec![capped], 0.),
            (vec![fit, capped], 0.),
        ] {
            let style = fixed(1000., 200.).with(|style| {
                style.topology = Some(ContainerTopology::GridLanes);
                style.grid_template_columns = vec![GridTrack::Repeat {
                    count: RepetitionCount::AutoFill,
                    tracks,
                    line_names: Vec::new(),
                }];
            });
            let children = [(); 65].map(|()| {
                fixed(20., 10.).with(|style| {
                    style.margin = EdgeInsets {
                        end: Length::Px(margin),
                        ..EdgeInsets::ZERO
                    };
                })
            });
            let boxes = positions(style, children);
            assert_eq!(boxes[63].y, 0.);
            assert_eq!(boxes[64].y, 10.);
        }
    }

    #[test]
    fn capped_intrinsic_auto_fit_restores_authored_sizing_and_collapses_empty_lanes() {
        use fret_core::layout::JustifyContent;
        let style = fixed(2560., 100.).with(|style| {
            style.topology = Some(ContainerTopology::GridLanes);
            style.justify_content = JustifyContent::STRETCH;
            style.grid_template_columns = vec![GridTrack::Repeat {
                count: RepetitionCount::AutoFit,
                tracks: vec![TrackSize {
                    min: GridMin::Length(Length::Auto),
                    max: GridMax::Length(Length::Auto),
                }],
                line_names: Vec::new(),
            }];
        });
        let boxes = positions(style, [fixed(2., 10.), fixed(2., 10.)]);
        assert_eq!(boxes[1].x, 1280.);
    }

    #[test]
    fn layout_enum_discriminants_preserve_existing_values() {
        assert_eq!(
            [
                FlexWrap::NoWrap,
                FlexWrap::Wrap,
                FlexWrap::WrapReverse,
                FlexWrap::Auto,
                FlexWrap::Balance,
                FlexWrap::BalanceReverse
            ]
            .map(|v| v as u8),
            [0, 1, 2, 3, 4, 5]
        );
        use ContainerTopology::*;
        assert_eq!(
            [Frame, Row, Col, Flow, Grid, Stack, GridLanes].map(|v| v as u8),
            [0, 1, 2, 3, 4, 5, 6]
        );
    }

    #[test]
    fn intrinsic_lane_probe_adds_no_scratch_allocations_during_resize() {
        fn resize_bytes(count: RepetitionCount) -> u64 {
            let mut tree = UiTree::new();
            let root = tree.spawn(
                NodeKind::Box,
                fixed(1000., 100.).with(|style| {
                    style.width = Length::Vw(100.);
                    style.topology = Some(ContainerTopology::GridLanes);
                    style.grid_template_columns = vec![intrinsic_pattern(count)];
                }),
            );
            for _ in 0..20 {
                tree.spawn_child(root, NodeKind::Box, fixed(2., 10.))
                    .unwrap();
            }
            let mut resize = || {
                for width in [1000., 1024., 1050.] {
                    tree.layout(LayoutPass::new(ViewportMetrics::new([width, 100.])));
                    assert_eq!(tree.bounds(root).unwrap().width, width);
                }
            };
            resize();
            let bytes = allocation_counter::measure(resize).bytes_total;
            assert_eq!(
                allocation_counter::measure(|| {
                    tree.layout(LayoutPass::new(ViewportMetrics::new([1050., 100.])));
                })
                .bytes_total,
                0
            );
            bytes
        }
        // Both solves initialize the same 64 tracks. Account for the solver's
        // own per-layout allocations independently of the adapter's probe.
        assert_eq!(
            resize_bytes(RepetitionCount::AutoFill),
            resize_bytes(RepetitionCount::Count(64))
        );
    }

    #[test]
    fn dynamic_invalid_auto_repeat_keeps_the_valid_suffix() {
        for topology in [ContainerTopology::Grid, ContainerTopology::GridLanes] {
            let mut style = fixed(400., 200.).with(|style| {
                style.topology = Some(topology);
                style.grid_template_columns = vec![
                    GridTrack::Repeat {
                        count: RepetitionCount::AutoFill,
                        tracks: vec![TrackSize {
                            min: GridMin::Length(Length::Px(0.)),
                            max: GridMax::Fraction(1.),
                        }],
                        line_names: Vec::new(),
                    },
                    GridTrack::length(Length::Px(80.)),
                    GridTrack::length(Length::Px(60.)),
                ];
            });
            if topology == ContainerTopology::Grid {
                style.grid_template_columns[0] = intrinsic_pattern(RepetitionCount::AutoFit);
            }
            let boxes = positions(style, [fixed(10., 10.), fixed(10., 10.)]);
            assert_eq!(boxes[1].x, 80.);
        }
    }

    #[test]
    fn intrinsic_auto_repeat_lanes_respect_explicit_track_limit() {
        // Normal wide container with 200px intrinsic items stays well under 64 tracks (exact 5 tracks).
        let mut normal = fixed(1000., 400.).with(|style| {
            style.topology = Some(ContainerTopology::GridLanes);
            style.grid_template_columns = vec![GridTrack::Repeat {
                count: RepetitionCount::AutoFill,
                tracks: vec![TrackSize {
                    min: GridMin::MinContent,
                    max: GridMax::MaxContent,
                }],
                line_names: Vec::new(),
            }];
        });
        let normal_boxes = positions(normal.clone(), [(); 6].map(|()| fixed(200., 20.)));
        assert_eq!(normal_boxes[4].x, 800.);
        assert_eq!(normal_boxes[5].x, 0.);
        assert_eq!(normal_boxes[5].y, 20.);

        // Pathological 10,000px container with 2px items must clamp to <= 64 tracks instead of 5,000.
        normal.width = Length::Px(10_000.);
        let clamped_boxes = positions(normal, [(); 65].map(|()| fixed(2., 10.)));
        assert_eq!(clamped_boxes[63].y, 0.);
        assert_eq!(clamped_boxes[64].x, 0.);
        assert_eq!(clamped_boxes[64].y, 10.);
    }

    #[test]
    fn balance_reverses_the_cross_axis_and_honors_minimum_lines() {
        for wrap in [FlexWrap::Balance, FlexWrap::BalanceReverse] {
            for lines in [0, 3] {
                let style = fixed(60., 60.).with(|style| {
                    style.topology = Some(ContainerTopology::Row);
                    style.flex_wrap = wrap;
                    style.flex_line_count = lines;
                });
                let boxes = positions(style, [(); 7].map(|()| fixed(10., 10.)));
                let starts = boxes.iter().filter(|rect| rect.x == 0.).count();
                assert_eq!(starts, if lines == 0 { 2 } else { 3 });
                assert_eq!(boxes[0].y > boxes[6].y, wrap == FlexWrap::BalanceReverse);
                assert_eq!(
                    boxes.iter().map(|rect| rect.x as i32).max(),
                    Some(if lines == 0 { 30 } else { 20 })
                );
            }
        }
    }
}

#[test]
fn non_overflowing_scroll_view_clip_covers_flush_child_across_fractional_dpi() {
    use fret_core::layout::{Overflow, Position};
    use fret_render::UiSurface;

    for scale in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
        for offset_y in [0.0_f32, 16.0, 16.2, 16.4, 16.6, 16.8, 17.3] {
            let mut tree = UiTree::new();
            let root = tree.spawn(NodeKind::Box, fixed(400.0, 480.0));
            let sv = tree
                .spawn_child(
                    root,
                    NodeKind::Box,
                    NodeStyle::default().with(|style| {
                        style.position = Position::Absolute;
                        style.inset.start = Length::Px(16.0);
                        style.inset.top = Length::Px(offset_y);
                        style.width = Length::Px(304.0);
                        style.height = Length::Auto;
                        style.max_height = Length::Px(448.0);
                        style.flex_direction = FlexDirection::Column;
                        style.overflow_y = Overflow::Auto;
                    }),
                )
                .unwrap();
            let _body = tree
                .spawn_child(
                    sv,
                    NodeKind::Box,
                    NodeStyle::default().with(|style| {
                        style.width = Length::Percent(100.0);
                        style.height = Length::Px(285.80002);
                        style.flex_shrink = 0.0;
                    }),
                )
                .unwrap();
            let badge = tree
                .spawn_child(
                    sv,
                    NodeKind::Box,
                    NodeStyle::default().with(|style| {
                        style.width = Length::Percent(100.0);
                        style.height = Length::Px(22.8);
                        style.flex_shrink = 0.0;
                        style.border_width = 1.0;
                    }),
                )
                .unwrap();

            let surface = UiSurface::ScreenOverlay {
                width: 400.0,
                height: 480.0,
                scale_factor: scale,
            };
            tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 480.0])).for_surface(surface));
            assert_eq!(
                tree.scroll_limit(sv),
                [0.0, 0.0],
                "scale={scale} offset_y={offset_y}"
            );

            let outer = tree.snapped_paint_bounds(sv).unwrap();
            let clip = tree.snapped_child_clip_rect(sv).unwrap();
            let child = tree.snapped_paint_bounds(badge).unwrap();
            let eps = 1e-4 / scale;
            assert!(
                clip.x + eps >= outer.x
                    && clip.y + eps >= outer.y
                    && clip.x + clip.width <= outer.x + outer.width + eps
                    && clip.y + clip.height <= outer.y + outer.height + eps,
                "scale={scale} offset_y={offset_y}: clip={clip:?} exceeded container outer={outer:?}"
            );
            assert!(
                clip.x <= child.x + eps
                    && clip.y <= child.y + eps
                    && (clip.x + clip.width) + eps >= child.x + child.width
                    && (clip.y + clip.height) + eps >= child.y + child.height,
                "scale={scale} offset_y={offset_y}: clip={clip:?} chopped flush child={child:?}"
            );
        }
    }
}

#[test]
fn non_overflowing_scroll_clip_never_exceeds_snapped_container_bounds() {
    use fret_core::layout::{Overflow, Position};
    use fret_render::UiSurface;

    // Exact 1.25x counterexample: 100.25dp borderless container (snaps to 125px = 100.0dp)
    // hosting a 100.5dp child (0.25dp < 0.4dp deadzone, snaps to 126px = 100.8dp).
    // Clip MUST NOT expand to 126px or leak hit testing outside the container's 125px box.
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, fixed(200.0, 200.0));
    let sv = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(100.0);
                style.height = Length::Px(100.25);
                style.flex_direction = FlexDirection::Column;
                style.overflow_y = Overflow::Auto;
            }),
        )
        .unwrap();
    let child = tree
        .spawn_child(
            sv,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(100.0);
                style.height = Length::Px(100.5);
                style.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    let surface = UiSurface::ScreenOverlay {
        width: 200.0,
        height: 200.0,
        scale_factor: 1.25,
    };
    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 200.0])).for_surface(surface));
    assert_eq!(tree.scroll_limit(sv), [0.0, 0.0]);
    let outer = tree.snapped_paint_bounds(sv).unwrap();
    let clip = tree.snapped_child_clip_rect(sv).unwrap();
    assert_eq!(outer.height, 100.0, "100.25dp at 1.25x snaps to 125px");
    assert!(
        clip.y + clip.height <= outer.y + outer.height + 1e-5,
        "clip {clip:?} must never exceed snapped container outer box {outer:?}"
    );
    assert!(
        !tree.point_passes_clips(child, [50.0, 100.4]),
        "clip must not leak hit testing past the container's bottom edge"
    );

    // Zero-height axis must never become positive.
    let mut zero_tree = UiTree::new();
    let zero_root = zero_tree.spawn(NodeKind::Box, fixed(200.0, 200.0));
    let zero_sv = zero_tree
        .spawn_child(
            zero_root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(100.0);
                style.height = Length::Px(0.0);
                style.overflow_y = Overflow::Auto;
            }),
        )
        .unwrap();
    let zero_child = zero_tree
        .spawn_child(
            zero_sv,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(100.0);
                style.height = Length::Px(0.00005);
                style.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    zero_tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 200.0])).for_surface(surface));
    assert!(
        zero_tree
            .snapped_child_clip_rect(zero_sv)
            .is_none_or(|clip| clip.height == 0.0),
        "zero-height scroll clip must stay empty"
    );
    assert!(!zero_tree.point_passes_clips(zero_child, [50.0, 0.00001]));

    // Dual-axis scroll: X actively scrolls while Y fits; each axis stays bounded independently.
    let mut dual_tree = UiTree::new();
    let dual_root = dual_tree.spawn(NodeKind::Box, fixed(200.0, 200.0));
    let dual_sv = dual_tree
        .spawn_child(
            dual_root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(100.0);
                style.height = Length::Px(100.25);
                style.overflow_x = Overflow::Auto;
                style.overflow_y = Overflow::Auto;
            }),
        )
        .unwrap();
    dual_tree
        .spawn_child(
            dual_sv,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(160.0);
                style.height = Length::Px(100.5);
                style.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    dual_tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 200.0])).for_surface(surface));
    assert!(dual_tree.scroll_limit(dual_sv)[0] > 0.0);
    let dual_outer = dual_tree.snapped_paint_bounds(dual_sv).unwrap();
    let dual_clip = dual_tree.snapped_child_clip_rect(dual_sv).unwrap();
    assert!(dual_clip.x + dual_clip.width <= dual_outer.x + dual_outer.width + 1e-5);
    assert!(dual_clip.y + dual_clip.height <= dual_outer.y + dual_outer.height + 1e-5);

    // Large coordinates (100_000.0) must never allow unbounded f32 ULP slack past the snapped box.
    let mut far_tree = UiTree::new();
    let far_root = far_tree.spawn(NodeKind::Box, fixed(200_000.0, 200_000.0));
    let far_sv = far_tree
        .spawn_child(
            far_root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.position = Position::Absolute;
                style.inset.start = Length::Px(100_000.0);
                style.inset.top = Length::Px(100_000.0);
                style.width = Length::Px(100.0);
                style.height = Length::Px(100.25);
                style.overflow_y = Overflow::Auto;
            }),
        )
        .unwrap();
    far_tree
        .spawn_child(
            far_sv,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(100.0);
                style.height = Length::Px(100.5);
                style.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    let far_surface = UiSurface::ScreenOverlay {
        width: 200_000.0,
        height: 200_000.0,
        scale_factor: 1.25,
    };
    far_tree.layout(
        LayoutPass::new(ViewportMetrics::new([200_000.0, 200_000.0])).for_surface(far_surface),
    );
    let far_outer = far_tree.snapped_paint_bounds(far_sv).unwrap();
    let far_clip = far_tree.snapped_child_clip_rect(far_sv).unwrap();
    assert!(
        far_clip.y + far_clip.height <= far_outer.y + far_outer.height + 1e-4,
        "large-coord clip {far_clip:?} exceeded outer {far_outer:?}"
    );
}

#[test]
fn dynamic_dpi_switch_syncs_auto_gutters_scroll_limits_offsets_and_leases() {
    use fret_core::layout::{Overflow, ScrollMode};
    use fret_render::UiSurface;

    let surface_at = |scale: f32| UiSurface::ScreenOverlay {
        width: 200.0,
        height: 200.0,
        scale_factor: scale,
    };

    // 1) Same-logical-size 1x -> 2x -> 1x with zero text nodes and 0.375dp overflow:
    //    deadzone is 0.5dp at 1x (inactive) and 0.25dp at 2x (active).
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, fixed(200.0, 200.0));
    let auto_sv = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(100.0);
                style.height = Length::Px(100.0);
                style.flex_direction = FlexDirection::Column;
                style.overflow_y = Overflow::Auto;
            }),
        )
        .unwrap();
    tree.spawn_child(
        auto_sv,
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Percent(100.0);
            style.height = Length::Px(100.375);
            style.flex_shrink = 0.0;
        }),
    )
    .unwrap();
    let overlay_sv = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(100.0);
                style.height = Length::Px(100.0);
                style.flex_direction = FlexDirection::Column;
                style.overflow_y = Overflow::Scroll;
                style.scroll_mode = ScrollMode::Auto;
            }),
        )
        .unwrap();
    tree.spawn_child(
        overlay_sv,
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Percent(100.0);
            style.height = Length::Px(100.375);
            style.flex_shrink = 0.0;
        }),
    )
    .unwrap();

    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 200.0])).for_surface(surface_at(1.0)));
    assert_eq!(tree.scroll_limit(auto_sv), [0.0, 0.0]);
    assert_eq!(tree.content_bounds(auto_sv).unwrap().width, 100.0);
    assert_eq!(tree.scroll_limit(overlay_sv), [0.0, 0.0]);

    let pass_2x =
        LayoutPass::new(ViewportMetrics::new([200.0, 200.0])).for_surface(surface_at(2.0));
    assert!(tree.needs_layout(&pass_2x));
    let rev_before = tree.scroll_revision();
    tree.layout(pass_2x);
    assert_eq!(tree.scroll_limit(auto_sv), [0.0, 0.375]);
    assert!(
        tree.content_bounds(auto_sv).unwrap().width < 100.0,
        "2x scale must activate auto gutter for 0.375dp overflow"
    );
    assert_eq!(tree.scroll_limit(overlay_sv), [0.0, 0.375]);
    assert!(tree.scroll_revision() > rev_before);

    // Commit scroll offset and hold active leases (including a lease at offset 0 on overlay_sv).
    assert!(tree.set_scroll_offset(auto_sv, [0.0, 0.375]));
    let auto_lease = tree.acquire_scroll_write_lease(root, auto_sv, 1).unwrap();
    let overlay_lease = tree
        .acquire_scroll_write_lease(root, overlay_sv, 1)
        .unwrap();

    // Switch 2x -> 1x at identical logical size: must reclamp offsets, deactivate auto gutter,
    // re-publish scroll limits, and retire both leases.
    let pass_1x =
        LayoutPass::new(ViewportMetrics::new([200.0, 200.0])).for_surface(surface_at(1.0));
    assert!(tree.needs_layout(&pass_1x));
    let rev_2x = tree.scroll_revision();
    tree.layout(pass_1x);
    assert_eq!(tree.scroll_limit(auto_sv), [0.0, 0.0]);
    assert_eq!(tree.scroll_offset(auto_sv), [0.0, 0.0]);
    assert_eq!(tree.content_bounds(auto_sv).unwrap().width, 100.0);
    assert_eq!(tree.scroll_limit(overlay_sv), [0.0, 0.0]);
    assert!(tree.scroll_revision() > rev_2x);
    assert!(!tree.write_leased_scroll(auto_lease, 0.25));
    assert!(!tree.write_leased_scroll(overlay_lease, 0.25));

    // 2) Reversed (ColumnReverse) negative extent + set_screen_pixel_grid without relayout.
    let mut rev_tree = UiTree::new();
    let rev_root = rev_tree.spawn(NodeKind::Box, fixed(200.0, 200.0));
    let rev_sv = rev_tree
        .spawn_child(
            rev_root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(100.0);
                style.height = Length::Px(100.0);
                style.flex_direction = FlexDirection::ColumnReverse;
                style.overflow_y = Overflow::Scroll;
                style.scroll_mode = ScrollMode::Auto;
            }),
        )
        .unwrap();
    rev_tree
        .spawn_child(
            rev_sv,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Percent(100.0);
                style.height = Length::Px(100.375);
                style.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    rev_tree
        .layout(LayoutPass::new(ViewportMetrics::new([200.0, 200.0])).for_surface(surface_at(2.0)));
    assert_eq!(rev_tree.scroll_limit(rev_sv), [0.0, -0.375]);
    assert!(rev_tree.set_scroll_offset(rev_sv, [0.0, -0.375]));
    let rev_lease = rev_tree
        .acquire_scroll_write_lease(rev_root, rev_sv, 1)
        .unwrap();

    // Update grid density directly via set_screen_pixel_grid -> 1.0x (no layout call needed).
    assert!(rev_tree.set_screen_pixel_grid(rev_root, 1.0, [0.0; 2]));
    assert_eq!(rev_tree.scroll_limit(rev_sv), [0.0, 0.0]);
    assert_eq!(rev_tree.scroll_offset(rev_sv), [0.0, 0.0]);
    assert!(!rev_tree.write_leased_scroll(rev_lease, -0.2));
}

#[test]
fn reversed_scroll_axes_unify_scroll_limit_and_auto_gutters_including_non_flush_start() {
    use fret_core::layout::{Overflow, Position};
    use fret_render::UiSurface;

    let surface = UiSurface::ScreenOverlay {
        width: 240.0,
        height: 240.0,
        scale_factor: 1.25,
    };

    // ColumnReverse sub-deadzone (-0.2dp < 0.4dp) vs genuine overflow (-10dp).
    for (child_h, expect_overflow) in [(100.2_f32, false), (110.0_f32, true)] {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, fixed(240.0, 240.0));
        let sv = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(100.0);
                    style.height = Length::Px(100.0);
                    style.flex_direction = FlexDirection::ColumnReverse;
                    style.overflow_y = Overflow::Auto;
                }),
            )
            .unwrap();
        tree.spawn_child(
            sv,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Percent(100.0);
                style.height = Length::Px(child_h);
                style.flex_shrink = 0.0;
            }),
        )
        .unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 240.0])).for_surface(surface));
        if expect_overflow {
            assert!(tree.scroll_limit(sv)[1] < -9.0);
            assert!(tree.content_bounds(sv).unwrap().width < 100.0);
        } else {
            assert_eq!(tree.scroll_limit(sv), [0.0, 0.0]);
            assert_eq!(tree.content_bounds(sv).unwrap().width, 100.0);
        }
    }

    // RowReverse with non-flush start: child is only 80dp wide (< 100dp viewport) but
    // positioned at x = -10dp..70dp so Taffy's scrollable_overflow_rect.left() == -10dp
    // while (rect.right - rect.left) == 80dp < 100dp. Both scroll_limit and auto_gutters
    // must agree that horizontal overflow is active.
    let mut row_tree = UiTree::new();
    let row_root = row_tree.spawn(NodeKind::Box, fixed(240.0, 240.0));
    let row_sv = row_tree
        .spawn_child(
            row_root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(100.0);
                style.height = Length::Px(100.0);
                style.flex_direction = FlexDirection::RowReverse;
                style.overflow_x = Overflow::Auto;
            }),
        )
        .unwrap();
    row_tree
        .spawn_child(
            row_sv,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.position = Position::Absolute;
                style.inset.start = Length::Px(-10.0);
                style.inset.top = Length::Px(0.0);
                style.width = Length::Px(80.0);
                style.height = Length::Px(40.0);
            }),
        )
        .unwrap();
    row_tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 240.0])).for_surface(surface));
    assert_eq!(row_tree.scroll_limit(row_sv)[0], -10.0);
    assert!(
        row_tree.content_bounds(row_sv).unwrap().height < 100.0,
        "RowReverse non-flush-start negative overflow must activate horizontal auto gutter"
    );
}

#[test]
fn offscreen_and_world_space_surfaces_use_explicit_scroll_overflow_scale_policy() {
    use fret_core::layout::{Overflow, ScrollMode};
    use fret_render::UiSurface;

    let build_scene = |child_h: f32| {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, fixed(200.0, 200.0));
        let sv = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(100.0);
                    style.height = Length::Px(100.0);
                    style.flex_direction = FlexDirection::Column;
                    style.overflow_y = Overflow::Scroll;
                    style.scroll_mode = ScrollMode::Auto;
                }),
            )
            .unwrap();
        tree.spawn_child(
            sv,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Percent(100.0);
                style.height = Length::Px(child_h);
                style.flex_shrink = 0.0;
            }),
        )
        .unwrap();
        (tree, sv)
    };

    // Offscreen { scale_factor: 4.0 } has deadzone 0.5 / 4.0 = 0.125dp, matching ScreenOverlay 4x
    // without enabling screen geometric pixel snapping.
    let (mut offscreen, sv) = build_scene(100.2);
    let off_1x = UiSurface::Offscreen {
        width: 200.0,
        height: 200.0,
        scale_factor: 1.0,
    };
    let off_4x = UiSurface::Offscreen {
        width: 200.0,
        height: 200.0,
        scale_factor: 4.0,
    };
    offscreen.layout(LayoutPass::new(ViewportMetrics::new([200.0, 200.0])).for_surface(off_1x));
    assert_eq!(offscreen.scroll_limit(sv), [0.0, 0.0]);
    let pass_4x = LayoutPass::new(ViewportMetrics::new([200.0, 200.0])).for_surface(off_4x);
    assert!(offscreen.needs_layout(&pass_4x));
    offscreen.layout(pass_4x);
    assert!((offscreen.scroll_limit(sv)[1] - 0.2).abs() < 1e-4);

    // WorldSpace3D uses 1.0 logical unit density (0.5dp deadzone).
    let (mut world_sub, world_sub_sv) = build_scene(100.2);
    let world_surface = UiSurface::WorldSpace3D {
        width: 200.0,
        height: 200.0,
        pixels_per_unit: 100.0,
        raster_scale: 1.0,
        model_matrix: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };
    world_sub
        .layout(LayoutPass::new(ViewportMetrics::new([200.0, 200.0])).for_surface(world_surface));
    assert_eq!(world_sub.scroll_limit(world_sub_sv), [0.0, 0.0]);

    let (mut world_real, world_real_sv) = build_scene(100.6);
    world_real
        .layout(LayoutPass::new(ViewportMetrics::new([200.0, 200.0])).for_surface(world_surface));
    assert!((world_real.scroll_limit(world_real_sv)[1] - 0.6).abs() < 1e-4);
}

#[test]
fn overflow_clip_and_scrolled_containers_preserve_strict_clip_bounds() {
    use fret_core::layout::Overflow;
    use fret_render::UiSurface;

    for overflow in [Overflow::Clip, Overflow::Hidden] {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, fixed(400.0, 480.0));
        let clipped = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(200.0);
                    style.height = Length::Px(100.0);
                    style.overflow_y = overflow;
                }),
            )
            .unwrap();
        tree.spawn_child(
            clipped,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(200.0);
                style.height = Length::Px(100.2);
                style.flex_shrink = 0.0;
            }),
        )
        .unwrap();
        let surface = UiSurface::ScreenOverlay {
            width: 400.0,
            height: 480.0,
            scale_factor: 1.25,
        };
        tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 480.0])).for_surface(surface));
        let clip = tree.snapped_child_clip_rect(clipped).unwrap();
        assert_eq!(
            clip.height, 100.0,
            "overflow={overflow:?} must not expand clip bounds"
        );
    }

    // Scrolled container with real overflow keeps strict padding-box clip.
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, fixed(400.0, 480.0));
    let scroller = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(200.0);
                style.height = Length::Px(100.0);
                style.overflow_y = Overflow::Auto;
            }),
        )
        .unwrap();
    tree.spawn_child(
        scroller,
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(200.0);
            style.height = Length::Px(240.0);
            style.flex_shrink = 0.0;
        }),
    )
    .unwrap();
    let surface = UiSurface::ScreenOverlay {
        width: 400.0,
        height: 480.0,
        scale_factor: 1.25,
    };
    tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 480.0])).for_surface(surface));
    assert_eq!(tree.scroll_limit(scroller), [0.0, 140.0]);
    let clip = tree.snapped_child_clip_rect(scroller).unwrap();
    assert_eq!(clip.height, 100.0);
}

#[test]
fn pending_layout_tracks_deep_row_content_and_ancestors() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, fixed(400., 200.));
    let row = tree
        .spawn_child(root, NodeKind::Box, fixed(100., 40.))
        .unwrap();
    let early = tree
        .spawn_child(row, NodeKind::Box, fixed(20., 20.))
        .unwrap();
    let inner = tree
        .spawn_child(early, NodeKind::Box, fixed(2., 2.))
        .unwrap();
    for _ in 0..300 {
        tree.spawn_child(row, NodeKind::Box, fixed(1., 1.)).unwrap();
    }
    tree.layout(pass());
    assert!(!tree.subtree_layout_pending(row));
    tree.node_mut(inner)
        .unwrap()
        .edit_style(|s| s.height = Length::Px(4.))
        .unwrap();
    assert!(!tree.node_layout_pending(row));
    assert!(tree.subtree_layout_pending(row));
    tree.layout(pass());
    assert!(!tree.subtree_layout_pending(row));
    tree.node_mut(root)
        .unwrap()
        .edit_style(|s| s.gap = Length::Px(1.))
        .unwrap();
    assert!(tree.subtree_layout_pending(inner));
}

#[test]
fn unrelated_baseline_toolbar_keeps_sibling_relayout_boundary() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, fixed(400., 200.));
    let mut toolbar = fixed(100., 80.);
    assert!(toolbar.apply_property("align-items", &UiValue::from("baseline")));
    let toolbar = tree.spawn_child(root, NodeKind::Box, toolbar).unwrap();
    tree.spawn_child(toolbar, NodeKind::Text("File".into()), NodeStyle::default())
        .unwrap();
    let panel = tree
        .spawn_child(
            root,
            NodeKind::Box,
            fixed(100., 80.).with(|s| s.flex_shrink = 0.),
        )
        .unwrap();
    let inner = tree
        .spawn_child(panel, NodeKind::Box, fixed(12., 12.))
        .unwrap();
    tree.layout(pass());
    tree.track_layout_solves(true);
    tree.node_mut(inner)
        .unwrap()
        .edit_style(|s| s.width = Length::Px(24.))
        .unwrap();
    tree.layout(pass());
    assert_eq!(tree.bounds(inner).unwrap().width, 24.);
    assert_eq!(tree.layout_root_solve_count(panel), 1);
    assert_eq!(tree.layout_root_solve_count(root), 0);
}

#[test]
fn custom_text_measurement_keeps_definite_available_height() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(200.);
            s.height = Length::Percent(100.);
            s.align_items = fret_core::layout::AlignItems::START;
        }),
    );
    let leaf = tree
        .spawn_child(root, NodeKind::Text("custom".into()), NodeStyle::default())
        .unwrap();
    for height in [80., 120., 80.] {
        let mut seen = false;
        let mut measure = |id,
                           _: &NodeKind,
                           _: ResolvedTextStyle<'_>,
                           _: Size<Option<f32>>,
                           available: Size<AvailableSpace>| {
            assert_eq!(id, leaf);
            seen |= available.height == AvailableSpace::Definite(height);
            Size {
                width: 20.,
                height: available.height.into_option().unwrap_or(2.) / 2.,
            }
        };
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([200., height])).with_measure(&mut measure),
        );
        assert!(seen || height == 80.);
        assert_eq!(tree.bounds(leaf).unwrap().height, height / 2.);
    }
}

#[test]
fn reveal_leaf_restores_natural_height_after_toggle_resize() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Percent(100.);
            s.height = Length::Px(300.);
            s.flex_direction = FlexDirection::Column;
        }),
    );
    let leaf = tree
        .spawn_child(
            root,
            NodeKind::Text("aa aa aa aa".into()),
            NodeStyle::default().with(|s| {
                s.reveal_height = Some(0.5);
                s.flex_shrink = 0.;
            }),
        )
        .unwrap();
    let mut text = TextLayoutCache::new();
    text.register_font_bytes(font_test_data::AHEM);
    tree.node_mut(leaf)
        .unwrap()
        .set_text_style(Some(TextStyle::default().with(|s| {
            s.font_family = "Ahem".into();
            s.line_height = fret_core::text::LineHeight::Absolute(16.);
        })))
        .unwrap();
    let sizes = [240., 48., 240.].map(|width| {
        tree.layout(LayoutPass::new(ViewportMetrics::new([width, 300.])).with_text(&mut text, 1.));
        let natural = tree.reveal_natural_extent(leaf, 1).unwrap();
        assert_eq!(tree.bounds(leaf).unwrap().height, natural * 0.5);
        natural
    });
    assert!(sizes[1] > sizes[0]);
    assert_eq!(sizes[0], sizes[2]);
}
