use fret_core::behaviors::{
    AnchorPlacement, AnchorPlacementSpec, FallbackStrategy, FitStatus, FloatingEngine,
    FloatingSpec, GeometryInput, Layer, LayerKind, OpenPresentation, PlacedLayer, Placement,
    PlacementAdjustments, PlacementAlign, PlacementConfigError, PlacementPipeline, PlacementSide,
    PlacementSize, PlacementStep, PlacementTarget,
};
use fret_core::layout::{ArrowLayout, LayoutDirection, LayoutPass, Length, ViewportMetrics};
use fret_core::{Direction, NodeId, NodeKind, NodeStyle, UiTree};
use fret_render::{Homography2d, Rect};

use AnchorPlacement as A;
use PlacementAdjustments as Adjust;
use PlacementSide::{Above, Below, Left, Right};
use PlacementStep::{Arrow, Flip, Hide, Offset, Shift, Size};

use super::{
    COUNTEREXAMPLE, RECEDING_Y, VIEWPORT, close, inside, pipeline, place, point_input, shift,
    virtual_input,
};

fn place_floating(spec: FloatingSpec, direction: LayoutDirection) -> PlacedLayer {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let popup = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(10.0);
            style.height = Length::Px(10.0);
            style.direction = direction;
        }),
    );
    let mut request = OpenPresentation::surface(surface, Layer::new(popup, LayerKind::Popover));
    request.floating = Some(spec);
    tree.open_presentation(request).unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 160.0])));
    tree.layer_placement(popup).unwrap()
}

#[test]
fn pipeline_validation_is_order_independent_and_compact() {
    use PlacementConfigError::*;
    fn copy_value<Value: Copy>(value: Value) -> Value {
        value
    }
    let steps = [
        Offset {
            main: -2.0,
            cross: 1.0,
        },
        Flip {
            cross_axis: true,
            fallback: FallbackStrategy::Explicit(
                [A::TopEnd, A::StartStart, A::TopEnd, A::TopEnd],
                2,
            ),
        },
        Size(PlacementSize::FIT_AVAILABLE_MAIN),
        Shift {
            padding: 3.0,
            along_edge: true,
            normal_to_edge: false,
            limit_to_anchor: true,
        },
        Arrow { padding: 4.0 },
        Hide,
    ];
    let compiled = pipeline(&steps);
    let mut reordered = steps;
    reordered.reverse();
    assert_eq!(copy_value(compiled), pipeline(&reordered));
    assert!(std::mem::size_of::<PlacementPipeline>() <= 40);
    assert!(compiled.try_with_margin(4.0).is_ok());
    assert_eq!(compiled.try_with_margin(-1.0), Err(NegativeMargin));
    assert_eq!(compiled.try_with_margin(f32::NAN), Err(NonFinite));
    for step in steps {
        assert_eq!(
            PlacementPipeline::try_from_steps(&[step, step]),
            Err(DuplicateStep)
        );
    }
    for (step, error) in [
        (
            Offset {
                main: f32::NAN,
                cross: 0.0,
            },
            NonFinite,
        ),
        (
            Offset {
                main: 0.0,
                cross: f32::NEG_INFINITY,
            },
            NonFinite,
        ),
        (
            Arrow {
                padding: f32::INFINITY,
            },
            NonFinite,
        ),
        (Arrow { padding: -1.0 }, NegativePadding),
        (
            Shift {
                padding: -1.0,
                along_edge: true,
                normal_to_edge: true,
                limit_to_anchor: false,
            },
            NegativePadding,
        ),
        (
            Shift {
                padding: f32::NAN,
                along_edge: true,
                normal_to_edge: false,
                limit_to_anchor: false,
            },
            NonFinite,
        ),
        (
            Flip {
                cross_axis: false,
                fallback: FallbackStrategy::Explicit([A::Top; 4], 0),
            },
            InvalidFallbackLength,
        ),
        (
            Flip {
                cross_axis: false,
                fallback: FallbackStrategy::Explicit([A::Top; 4], 5),
            },
            InvalidFallbackLength,
        ),
        (
            Flip {
                cross_axis: false,
                fallback: FallbackStrategy::Explicit([A::Top; 4], 2),
            },
            DuplicateFallback,
        ),
    ] {
        assert_eq!(
            PlacementPipeline::try_from_steps(&[step]),
            Err(error),
            "{step:?}"
        );
    }
}

#[test]
fn pipeline_margin_and_signed_reference_offset_survive_both_adapters() {
    let anchor_spec = AnchorPlacementSpec {
        target: NodeId::default(),
        placement: A::BottomStart,
        offset: [-3.0, 4.0],
        flip: false,
        clamp_to_viewport: true,
    };
    let stages = PlacementPipeline::from_anchor_spec(anchor_spec)
        .try_with_margin(5.0)
        .unwrap();
    let input = virtual_input(Rect::new(40.0, 20.0, 10.0, 10.0), VIEWPORT, [10.0; 2]);
    let placed = place(input, &stages);
    assert_eq!(placed.bounds, Rect::new(37.0, 34.0, 10.0, 10.0));
    assert_eq!(placed.available_size, [190.0, 121.0]);
    let normalized = PlacementPipeline::from_anchor_spec(AnchorPlacementSpec {
        offset: [f32::NAN, f32::INFINITY],
        ..anchor_spec
    });
    assert_eq!(
        place(input, &normalized).bounds,
        Rect::new(40.0, 30.0, 10.0, 10.0)
    );

    let mut spec = FloatingSpec::new(input.target, A::TopStart);
    spec.policy.pipeline = stages.try_with_reference_offset([3.0, -2.0]).unwrap();
    let placed = place_floating(spec, LayoutDirection::Ltr);
    assert_eq!(placed.side, Above);
    assert_eq!(placed.bounds, Rect::new(43.0, 8.0, 10.0, 10.0));
    assert_eq!(placed.available_size, [190.0, 13.0]);
    for non_finite in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(
            stages.try_with_margin(non_finite),
            Err(PlacementConfigError::NonFinite)
        );
        for offset in [[non_finite, 0.0], [0.0, non_finite]] {
            assert_eq!(
                stages.try_with_reference_offset(offset),
                Err(PlacementConfigError::NonFinite)
            );
        }
    }
    assert_eq!(
        stages.try_with_margin(-1.0),
        Err(PlacementConfigError::NegativeMargin)
    );
}

#[test]
fn typed_rtl_attachment_and_reference_offset_survive_a_legacy_pipeline() {
    let reference = Rect::new(40.0, 20.0, 10.0, 10.0);
    let stages = PlacementPipeline::from_placement(
        Placement {
            side: Right,
            adjustments: Adjust::empty(),
            ..Placement::default()
        },
        PlacementSize::empty(),
        false,
    )
    .try_with_reference_offset([3.0, 0.0])
    .unwrap();
    let mut spec = FloatingSpec::new(PlacementTarget::Rect(reference), A::EndStart);
    spec.policy.pipeline = stages;
    let placed = place_floating(spec, LayoutDirection::Rtl);
    assert_eq!(placed.side, Left);
    assert_eq!(placed.bounds.x, 27.0);

    let mut input = virtual_input(reference, VIEWPORT, [10.0; 2]);
    input.rtl = true;
    let physical = place(input, &stages);
    assert_eq!(physical.side, Right);
    assert_eq!(physical.bounds.x, 47.0);
}

#[test]
fn viewport_attachments_apply_offsets_before_limited_shift() {
    let viewport = Rect::new(0.0, 0.0, 100.0, 100.0);
    let stages = pipeline(&[
        Offset {
            main: 7.0,
            cross: 3.0,
        },
        shift(true, false),
    ]);
    let legacy = PlacementPipeline::from_placement(
        Placement {
            adjustments: Adjust::empty(),
            ..Placement::default()
        },
        PlacementSize::empty(),
        false,
    );
    for (target, expected, legacy_y) in [
        (
            PlacementTarget::ViewportTop(90.0),
            Rect::new(43.0, 97.0, 20.0, 20.0),
            80.0,
        ),
        (
            PlacementTarget::ViewportCenter,
            Rect::new(43.0, 47.0, 20.0, 20.0),
            40.0,
        ),
    ] {
        let input = GeometryInput::new(NodeId::default(), target, viewport, [20.0; 2]);
        assert_eq!(place(input, &stages).bounds, expected);
        assert_eq!(
            place(input, &legacy).bounds,
            Rect::new(40.0, legacy_y, 20.0, 20.0)
        );
    }
    let input = GeometryInput::new(
        NodeId::default(),
        PlacementTarget::ViewportTop(90.0),
        viewport,
        [20.0; 2],
    );
    let stages = pipeline(&[
        Offset {
            main: 7.0,
            cross: 90.0,
        },
        shift(true, false),
    ]);
    assert_eq!(
        place(input, &stages).bounds,
        Rect::new(80.0, 97.0, 20.0, 20.0)
    );
}

#[test]
fn typed_viewport_targets_use_the_tree_surfaces_rtl_direction() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let viewport = Rect::new(0.0, 0.0, 100.0, 100.0);
    let size = [20.0, 12.0];
    let stages = pipeline(&[Offset {
        main: 0.0,
        cross: 10.0,
    }]);
    for target in [
        PlacementTarget::ViewportCenter,
        PlacementTarget::ViewportTop(5.0),
    ] {
        let popup = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(size[0]);
                style.height = Length::Px(size[1]);
            }),
        );
        let mut spec = FloatingSpec::new(target, A::Bottom);
        spec.policy.pipeline = stages;
        let mut request =
            OpenPresentation::surface(surface, Layer::new(popup, LayerKind::Persistent));
        request.floating = Some(spec);
        tree.open_presentation(request).unwrap();
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([100.0, 100.0])).with_direction(Direction::Rtl),
        );

        let mut input = GeometryInput::new(surface, target, viewport, size);
        input.rtl = true;
        assert_eq!(place(input, &stages).bounds.x, 30.0);
        assert_eq!(tree.layer_placement(popup).unwrap().bounds.x, 30.0);
    }
}

#[test]
fn viewport_center_fit_is_symmetric_about_the_offset_on_each_locked_axis() {
    let input = GeometryInput::new(
        NodeId::default(),
        PlacementTarget::ViewportCenter,
        Rect::new(0.0, 0.0, 100.0, 100.0),
        [80.0; 2],
    );
    for (shift_step, expected) in [
        (None, [20.0, 20.0]),
        (Some(shift(true, false)), [100.0, 20.0]),
        (Some(shift(false, true)), [20.0, 100.0]),
    ] {
        let steps = [
            Offset {
                main: 40.0,
                cross: -40.0,
            },
            Size(PlacementSize::FIT_AVAILABLE_MAIN | PlacementSize::FIT_AVAILABLE_CROSS),
            shift_step.unwrap_or(Hide),
        ];
        let plan = FloatingEngine::resolve(input, &pipeline(&steps));
        assert_eq!(plan.available_size(), expected);
        assert_eq!(plan.constraints().max, expected.map(Some));
    }
}

#[test]
fn viewport_center_fit_keeps_the_span_when_the_exact_center_is_between_floats() {
    let input = GeometryInput::new(
        NodeId::default(),
        PlacementTarget::ViewportCenter,
        Rect::new(16_777_216.0, 0.0, 2.0, 10.0),
        [2.0, 4.0],
    );
    let stages = pipeline(&[Size(PlacementSize::FIT_AVAILABLE_CROSS)]);
    let plan = FloatingEngine::resolve(input, &stages);
    assert_eq!(plan.available_size(), [2.0, 10.0]);
    assert_eq!(plan.constraints().max, [Some(2.0), None]);
    let placed = FloatingEngine::finish(&plan, [2.0, 4.0]).placed().unwrap();
    assert_eq!(placed.bounds.x, 16_777_216.0);
    assert!(!placed.overflowed_viewport());

    let wide = 2.0_f32.powi(56);
    let wide_input = GeometryInput::new(
        NodeId::default(),
        PlacementTarget::ViewportCenter,
        Rect::new(1.0, 0.0, wide, 10.0),
        [wide, 4.0],
    );
    let wide_plan = FloatingEngine::resolve(wide_input, &pipeline(&[]));
    let wide_placed = FloatingEngine::finish(&wide_plan, [wide, 4.0])
        .placed()
        .unwrap();
    assert_eq!(wide_placed.bounds.x, 1.0);
    assert!(!wide_placed.overflowed_viewport());

    let stages = pipeline(&[
        Offset {
            main: 0.0,
            cross: 0.25,
        },
        Size(PlacementSize::FIT_AVAILABLE_CROSS),
    ]);
    let plan = FloatingEngine::resolve(input, &stages);
    assert_eq!(plan.available_size(), [1.5, 10.0]);
    assert_eq!(plan.constraints().max, [Some(1.5), None]);
}

#[test]
fn explicit_flip_resolves_outward_offset_before_size_shift_and_arrow() {
    let stages = pipeline(&[
        Arrow { padding: 5.0 },
        shift(true, false),
        Size(PlacementSize::FIT_AVAILABLE_MAIN),
        Flip {
            cross_axis: true,
            fallback: FallbackStrategy::Explicit([A::TopEnd, A::TopStart, A::Start, A::End], 1),
        },
        Offset {
            main: 5.0,
            cross: 2.0,
        },
    ])
    .try_with_margin(4.0)
    .unwrap();
    let viewport = Rect::new(0.0, 0.0, 100.0, 100.0);
    for (rtl, x, popup_x, offset) in [(false, 86.0, 76.0, 15.0), (true, 2.0, 4.0, 5.0)] {
        let mut input = virtual_input(Rect::new(x, 84.0, 12.0, 8.0), viewport, [20.0, 10.0]);
        input.rtl = rtl;
        let plan = FloatingEngine::resolve(input, &stages);
        assert_eq!((plan.side(), plan.align()), (Above, PlacementAlign::End));
        assert_eq!(plan.available_size(), [92.0, 75.0]);
        assert_eq!(plan.constraints().max, [None, Some(75.0)]);
        let placed = FloatingEngine::finish(&plan, input.natural_local)
            .placed()
            .unwrap();
        assert_eq!(placed.bounds, Rect::new(popup_x, 69.0, 20.0, 10.0));
        assert_eq!(
            placed.arrow,
            Some(ArrowLayout {
                edge: Below,
                offset
            })
        );
        assert_eq!(placed.transform_origin(), [offset / 20.0, 1.0]);
        let remeasured = FloatingEngine::finish(&plan, [12.0, 1.0]).placed().unwrap();
        assert_eq!(remeasured.side, Above);
        assert_eq!(remeasured.bounds.y + remeasured.bounds.height, 79.0);
    }
}

#[test]
fn shift_keeps_the_unshifted_axis_and_can_tether_to_the_reference() {
    let view = Rect::new(0.0, 0.0, 100.0, 100.0);
    let input = virtual_input(Rect::new(105.0, 100.0, 0.0, 0.0), view, [20.0, 20.0]);
    let along = place(
        input,
        &pipeline(&[Shift {
            padding: 4.0,
            along_edge: true,
            normal_to_edge: false,
            limit_to_anchor: false,
        }]),
    );
    assert_eq!(along.bounds, Rect::new(76.0, 100.0, 20.0, 20.0));
    assert_eq!(along.available_size, [92.0, 0.0]);
    let normal = place(input, &pipeline(&[shift(false, true)]));
    assert_eq!(normal.bounds, Rect::new(105.0, 80.0, 20.0, 20.0));
    let tethered = place(
        input,
        &pipeline(&[Shift {
            padding: 4.0,
            along_edge: true,
            normal_to_edge: false,
            limit_to_anchor: true,
        }]),
    );
    assert_eq!(tethered.bounds, Rect::new(85.0, 100.0, 20.0, 20.0));
    let nudged = place(
        input,
        &pipeline(&[Offset {
            main: -3.0,
            cross: -2.0,
        }]),
    );
    assert_eq!(nudged.bounds, Rect::new(103.0, 97.0, 20.0, 20.0));
}

#[test]
fn visible_slice_picks_the_side_but_unclipped_layout_width_drives_reflow() {
    let mut input = virtual_input(
        Rect::new(20.0, 20.0, 90.0, 90.0),
        Rect::new(0.0, 0.0, 240.0, 140.0),
        [110.0, 70.0],
    );
    input.reference_clip = Some(Rect::new(20.0, 60.0, 28.0, 50.0));
    for (size_flag, natural_width, width) in [
        (PlacementSize::MATCH_ANCHOR_WIDTH, 110.0, Some(90.0)),
        (PlacementSize::MIN_ANCHOR_WIDTH, 65.0, Some(90.0)),
        (PlacementSize::MIN_ANCHOR_WIDTH, 110.0, None),
    ] {
        input.natural_local[0] = natural_width;
        let stages = pipeline(&[
            Offset {
                main: 5.0,
                cross: 0.0,
            },
            Flip {
                cross_axis: false,
                fallback: FallbackStrategy::OppositeOnly,
            },
            Size(size_flag | PlacementSize::FIT_AVAILABLE_MAIN),
            shift(true, false),
        ]);
        let plan = FloatingEngine::resolve(input, &stages);
        assert_eq!(plan.side(), Above);
        assert_eq!(plan.fit_status(), FitStatus::Applied);
        assert_eq!(plan.available_size(), [240.0, 55.0]);
        assert_eq!(plan.constraints().width, width);
        assert_eq!(plan.constraints().max, [None, Some(55.0)]);
        let width = width.unwrap_or(natural_width);
        let placed = FloatingEngine::finish(&plan, [width, 55.0])
            .placed()
            .unwrap();
        assert_eq!(placed.anchor_point, [20.0, 60.0]);
        assert_eq!(placed.bounds, Rect::new(20.0, 0.0, width, 55.0));
    }
}

#[test]
fn fit_constraints_convert_negative_scale_and_swapped_axes_but_not_skew() {
    let stages = pipeline(&[
        Offset {
            main: 4.0,
            cross: 0.0,
        },
        Size(
            PlacementSize::MATCH_ANCHOR_WIDTH
                | PlacementSize::FIT_AVAILABLE_MAIN
                | PlacementSize::FIT_AVAILABLE_CROSS,
        ),
        Arrow { padding: 0.0 },
        shift(true, false),
    ])
    .try_with_margin(8.0)
    .unwrap();
    let mut input = virtual_input(Rect::new(60.0, 40.0, 50.0, 20.0), VIEWPORT, [30.0, 15.0]);
    input.reference_layout_width = Some(23.0);
    for (matrix, caps, edge) in [
        (
            Homography2d([[-2.0, 0.0, 0.0], [0.0, -4.0, 0.0], [120.0, 60.0, 1.0]]),
            [Some(92.0), Some(22.0)],
            Below,
        ),
        (
            Homography2d([
                [-8.74e-8, 2.0, 0.0],
                [-4.0, -1.748e-7, 0.0],
                [120.0, 0.0, 1.0],
            ]),
            [Some(44.0), Some(46.0)],
            Left,
        ),
    ] {
        input.local_to_collision = Some(matrix);
        let plan = FloatingEngine::resolve(input, &stages);
        assert_eq!(plan.available_size(), [184.0, 88.0]);
        for (cap, expected) in plan.constraints().max.into_iter().zip(caps) {
            close(cap.unwrap(), expected.unwrap());
        }
        assert_eq!(plan.constraints().width, Some(23.0));
        let placed = FloatingEngine::finish(&plan, [23.0, 15.0])
            .placed()
            .unwrap();
        assert_eq!(placed.fit_status(), FitStatus::Applied);
        assert_eq!(placed.arrow.unwrap().edge, edge);
        assert_eq!(placed.local_bounds().width, 23.0);
        assert_eq!(placed.bounds, placed.surface_bounds());
        close(placed.surface_bounds().x, 60.0);
        close(placed.surface_bounds().y, 64.0);
        assert!(inside(placed.surface_bounds(), VIEWPORT));
    }

    let stages = pipeline(&[Size(
        PlacementSize::FIT_AVAILABLE_MAIN | PlacementSize::FIT_AVAILABLE_CROSS,
    )]);
    for matrix in [
        COUNTEREXAMPLE,
        Homography2d([[1.0, 0.2, 0.0], [0.4, 1.0, 0.0], [0.0, 0.0, 1.0]]),
    ] {
        input.local_to_collision = Some(matrix);
        let plan = FloatingEngine::resolve(input, &stages);
        assert_eq!(plan.fit_status(), FitStatus::UnsupportedProjection);
        assert_eq!(plan.constraints().max, [None; 2]);
        let placed = FloatingEngine::finish(&plan, input.natural_local)
            .placed()
            .unwrap();
        assert_eq!(
            [placed.local_bounds().width, placed.local_bounds().height],
            input.natural_local
        );
    }
}

#[test]
fn virtual_reference_width_is_measured_in_the_popup_plane() {
    let reference = Rect::new(20.0, 20.0, 30.0, 10.0);
    let scale = Homography2d([[2.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
    for size in [
        PlacementSize::MATCH_ANCHOR_WIDTH,
        PlacementSize::MIN_ANCHOR_WIDTH,
    ] {
        let stages = pipeline(&[Size(size)]);
        for (transform, expected) in [
            (None, 30.0),
            (Some(Homography2d::IDENTITY), 30.0),
            (Some(scale), 15.0),
        ] {
            let mut input = virtual_input(reference, VIEWPORT, [5.0, 10.0]);
            input.local_to_collision = transform;
            let plan = FloatingEngine::resolve(input, &stages);
            assert_eq!(
                plan.constraints().width,
                Some(expected),
                "{size:?}, {transform:?}"
            );
            let placed = FloatingEngine::finish(&plan, [expected, 10.0])
                .placed()
                .unwrap();
            assert_eq!(placed.bounds.width, 30.0);
        }
    }
}

#[test]
fn perspective_width_matching_unprojects_the_virtual_horizontal_edge() {
    let mut input = virtual_input(Rect::new(0.0, 8.0, 4.0, 0.0), VIEWPORT, [5.0, 10.0]);
    for size in [
        PlacementSize::MATCH_ANCHOR_WIDTH,
        PlacementSize::MIN_ANCHOR_WIDTH,
    ] {
        let stages = pipeline(&[Size(size)]);
        input.local_to_collision = Some(RECEDING_Y);
        let plan = FloatingEngine::resolve(input, &stages);
        assert_eq!(plan.fit_status(), FitStatus::Applied);
        assert_eq!(plan.constraints().width, Some(8.0));
        let placed = FloatingEngine::finish(&plan, [8.0, 10.0]).placed().unwrap();
        assert_eq!(placed.local_bounds().width, 8.0);
        assert_eq!(placed.bounds.width, 4.0);

        for transform in [
            Homography2d([[0.0; 3]; 3]),
            Homography2d([[1.0, 0.0, 0.0], [0.0, 1.0, 1.0 / 8.0], [0.0, 0.0, 1.0]]),
        ] {
            input.local_to_collision = Some(transform);
            let plan = FloatingEngine::resolve(input, &stages);
            assert_eq!(plan.fit_status(), FitStatus::UnsupportedProjection);
            assert_eq!(plan.constraints().width, None);
        }
    }
}

#[test]
fn legacy_resize_maps_collision_axes_and_scale_to_local_caps() {
    let viewport = Rect::new(0.0, 0.0, 100.0, 80.0);
    for (adjustments, transform, max) in [
        (
            Adjust::RESIZE_X,
            Homography2d([[2.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]),
            [Some(50.0), None],
        ),
        (
            Adjust::RESIZE_Y,
            Homography2d([[0.0, 2.0, 0.0], [-4.0, 0.0, 0.0], [80.0, 0.0, 1.0]]),
            [Some(40.0), None],
        ),
    ] {
        let stages = PlacementPipeline::from_placement(
            Placement {
                adjustments,
                ..Placement::default()
            },
            PlacementSize::empty(),
            false,
        );
        let mut input = point_input([0.0, 0.0], viewport, [80.0, 10.0]);
        input.local_to_collision = Some(transform);
        let plan = FloatingEngine::resolve(input, &stages);
        assert_eq!(plan.constraints().max, max);
    }
}

#[test]
fn direct_engine_collision_override_clears_legacy_flip_and_shift_but_keeps_fit() {
    use fret_core::behaviors::{CollisionPolicy, PlacementPolicy};

    let input = virtual_input(Rect::new(180.0, 135.0, 10.0, 10.0), VIEWPORT, [240.0, 24.0]);
    let collision = Adjust::FLIP_Y | Adjust::SLIDE_X | Adjust::SLIDE_Y;
    let placement = |adjustments| Placement {
        adjustments,
        ..Placement::default()
    };
    let pipeline = |adjustments| {
        PlacementPipeline::from_placement(placement(adjustments), PlacementSize::empty(), true)
    };
    let inherited = pipeline(collision | Adjust::RESIZE_X);
    let expected = place(input, &pipeline(Adjust::RESIZE_X));
    assert_ne!(place(input, &inherited).bounds, expected.bounds);
    let policy = PlacementPolicy::default()
        .with(|options| {
            options.pipeline = inherited;
            options.placement = None;
        })
        .with_collision(CollisionPolicy::None);
    assert_eq!(place(input, &policy.pipeline), expected);
    assert_eq!(
        FloatingEngine::resolve(input, &policy.pipeline).constraints(),
        FloatingEngine::resolve(input, &pipeline(Adjust::RESIZE_X)).constraints(),
    );
    assert_ne!(
        FloatingEngine::resolve(input, &policy.pipeline).constraints(),
        FloatingEngine::resolve(input, &pipeline(Adjust::empty())).constraints(),
    );
}

#[test]
fn collision_defaults_flip_alignment_and_preserve_the_anchor_gap() {
    use fret_core::behaviors::{CollisionPolicy, PlacementPolicy};
    let view = Rect::new(0.0, 0.0, 100.0, 100.0);
    let input = virtual_input(Rect::new(80.0, 40.0, 10.0, 10.0), view, [40.0, 20.0]);
    for collision in [CollisionPolicy::Flip, CollisionPolicy::FlipShift] {
        let policy = PlacementPolicy::default().with_collision(collision);
        let placed = place(input, &policy.pipeline);
        assert_eq!((placed.side, placed.align), (Below, PlacementAlign::End));
        assert_eq!(placed.bounds.x, 50.0);
    }
    for collision in [CollisionPolicy::Shift, CollisionPolicy::FlipShift] {
        let input = virtual_input(Rect::new(45.0, 40.0, 10.0, 10.0), view, [90.0, 80.0]);
        let policy = PlacementPolicy::default().with_collision(collision);
        let placed = place(input, &policy.pipeline);
        assert_eq!(placed.bounds, Rect::new(10.0, 50.0, 90.0, 80.0));
        assert!(placed.overflowed_viewport());
        assert_eq!(
            place(input, &policy.with_normal_to_edge(true).pipeline)
                .bounds
                .y,
            20.0
        );
    }
}

#[test]
fn measured_arrow_caps_padding_and_nudges_an_aligned_popup_once() {
    let view = Rect::new(0.0, 0.0, 200.0, 100.0);
    let resolve = |placement, width, padding| {
        let mut input = virtual_input(Rect::new(80.0, 10.0, 4.0, 10.0), view, [width, 20.0]);
        input.placement = placement;
        let plan = FloatingEngine::resolve(input, &pipeline(&[Arrow { padding }]))
            .with_arrow_size([8.0, 8.0]);
        FloatingEngine::finish(&plan, input.natural_local)
            .placed()
            .unwrap()
    };
    for (placement, x, offset) in [
        (A::BottomStart, 72.0, 10.0),
        (A::BottomEnd, 52.0, 30.0),
        (A::Bottom, 62.0, 20.0),
    ] {
        let placed = resolve(placement, 40.0, 6.0);
        assert_eq!(placed.bounds.x, x);
        assert_eq!(placed.arrow.unwrap().offset, offset);
        assert_eq!(x + offset, 82.0);
    }
    let small = resolve(A::BottomStart, 16.0, 50.0);
    assert_eq!(small.arrow.unwrap().offset, 7.0);
    assert_eq!(small.bounds.x, 75.0);
    assert_eq!(resolve(A::Bottom, 16.0, 50.0).arrow.unwrap().offset, 8.0);
}
