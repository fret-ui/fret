use std::hint::black_box;

use allocation_counter::measure;
use fret_core::behaviors::{
    AnchorPlacement, AnchorPlacementSpec, FallbackStrategy, FloatingEngine, FloatingSpec,
    GeometryInput, Layer, LayerKind, OpenPresentation, Placement, PlacementAdjustments,
    PlacementAlign, PlacementPipeline, PlacementSide, PlacementSize, PlacementStatus,
    PlacementStep, PlacementTarget, PlacementVisibility,
};
use fret_core::layout::{ArrowLayout, LayoutPass, Length, ViewportMetrics};
use fret_core::{NodeId, NodeKind, NodeStyle, UiTree};
use fret_render::{Affine2d, Homography2d, Rect};

use AnchorPlacement as A;
use PlacementAdjustments as Adjust;
use PlacementSide::{Above, Below, Left};
use PlacementStep::{Arrow, Flip, Hide, Offset, Shift};

use super::{
    COUNTEREXAMPLE, RECEDING_Y, VIEWPORT, assert_finite, close, corners, inside, pipeline, place,
    point_input, shift, virtual_input,
};

const SQUARE_VIEW: Rect = Rect::new(0.0, 0.0, 128.0, 128.0);

const X_PERSPECTIVE: Homography2d =
    Homography2d([[1.0, 0.0, -1.0 / 64.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
const Y_PERSPECTIVE: Homography2d =
    Homography2d([[1.0, 0.0, 0.0], [0.0, 1.0, -1.0 / 64.0], [0.0, 0.0, 1.0]]);

const THIN_FIT: Homography2d =
    Homography2d([[7168.0, 0.0, 0.0], [13312.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
const LARGE_SHEAR: Homography2d = Homography2d([
    [257.0, 0.0, 0.0],
    [263.0, 16.0, 0.0],
    [0.0, -6_316_012.0, 1.0],
]);

fn assert_projected_inside(transform: Homography2d, rect: Rect, viewport: Rect) {
    for corner in corners(rect) {
        let [x, y] = transform.point(corner).unwrap();
        assert!(
            viewport.contains(x, y),
            "{rect:?}: {corner:?} maps to {x}, {y}"
        );
    }
}

fn projective_input() -> GeometryInput {
    let mut input = virtual_input(Rect::new(36.0, 120.0, 0.0, 0.0), VIEWPORT, [20.0, 12.0]);
    input.local_to_collision = Some(COUNTEREXAMPLE);
    input
}

#[test]
fn projective_flip_scores_the_corners_at_each_attachment() {
    let mut input = point_input([0.0, 64.0], SQUARE_VIEW, [8.0, 32.0]);
    input.local_to_collision = Some(Y_PERSPECTIVE);
    let stages = pipeline(&[Flip {
        cross_axis: false,
        fallback: FallbackStrategy::OppositeOnly,
    }]);
    let plan = FloatingEngine::resolve(input, &stages);
    assert_eq!((plan.side(), plan.align()), (Above, PlacementAlign::Start));
    let placed = FloatingEngine::finish(&plan, input.natural_local)
        .placed()
        .unwrap();
    assert_eq!(placed.local_bounds(), Rect::new(0.0, 0.0, 8.0, 32.0));
    assert_eq!(placed.bounds, Rect::new(0.0, 0.0, 16.0, 64.0));
    assert_projected_inside(Y_PERSPECTIVE, placed.local_bounds(), SQUARE_VIEW);

    input.target = PlacementTarget::Point([0.0, 60.0]);
    input.natural_local = [8.0, 16.0];
    assert!(place(input, &pipeline(&[])).overflowed_viewport());
    let placed = place(input, &stages);
    assert_eq!(placed.side, Above);
    assert_projected_inside(Y_PERSPECTIVE, placed.local_bounds(), SQUARE_VIEW);
}

#[test]
fn perspective_flip_keeps_a_fitting_top_start_flush_with_the_anchor() {
    let viewport = Rect::new(0.0, 10.0, 64.0, 5.0);
    let mut input = point_input([0.0, 12.0], viewport, [4.0, 16.0]);
    input.placement = A::TopStart;
    input.local_to_collision = Some(RECEDING_Y);
    let stages = pipeline(&[Flip {
        cross_axis: false,
        fallback: FallbackStrategy::OppositeOnly,
    }]);
    let plan = FloatingEngine::resolve(input, &stages);
    assert_eq!((plan.side(), plan.align()), (Above, PlacementAlign::Start));
    let placed = FloatingEngine::finish(&plan, input.natural_local)
        .placed()
        .unwrap();
    assert_eq!(placed.side, Above);
    assert_eq!(placed.local_bounds(), Rect::new(0.0, 32.0, 4.0, 16.0));
    assert_projected_inside(RECEDING_Y, placed.local_bounds(), viewport);
    assert_eq!(RECEDING_Y.point([0.0, 48.0]), Some([0.0, 12.0]));
    assert_eq!(RECEDING_Y.point([4.0, 48.0]), Some([1.0, 12.0]));
    assert!(!placed.overflowed_viewport());
}

#[test]
fn perspective_cross_axis_flip_scores_exact_projected_alignment() {
    let viewport = Rect::new(6.0, 10.0, 4.0, 5.0);
    let mut input = point_input([6.0, 12.0], viewport, [4.0, 16.0]);
    input.placement = A::TopStart;
    input.local_to_collision = Some(RECEDING_Y);
    let stages = pipeline(&[Flip {
        cross_axis: true,
        fallback: FallbackStrategy::OppositeOnly,
    }]);
    let plan = FloatingEngine::resolve(input, &stages);
    assert_eq!((plan.side(), plan.align()), (Above, PlacementAlign::Start));
    let placed = FloatingEngine::finish(&plan, input.natural_local)
        .placed()
        .unwrap();
    assert_eq!(placed.side, Above);
    assert_eq!(placed.local_bounds(), Rect::new(24.0, 32.0, 4.0, 16.0));
    assert_eq!(placed.bounds.x, 6.0);
    assert_eq!(RECEDING_Y.point([24.0, 48.0]), Some([6.0, 12.0]));
    assert_projected_inside(RECEDING_Y, placed.local_bounds(), viewport);
    assert!(!placed.overflowed_viewport());

    input.viewport = Rect::new(5.0, 10.0, 4.0, 5.0);
    for (placement, x) in [(A::TopEnd, 8.0), (A::Top, 6.5)] {
        input.placement = placement;
        input.target = PlacementTarget::Point([x, 12.0]);
        let placed = place(input, &stages);
        assert_eq!(placed.side, Above);
        assert_eq!(placed.local_bounds(), Rect::new(20.0, 32.0, 4.0, 16.0));
        assert_eq!(placed.bounds.x, 5.0);
        assert_eq!(placed.bounds.width, 3.0);
        assert_projected_inside(RECEDING_Y, placed.local_bounds(), input.viewport);
    }

    let receding_x = Homography2d([[1.0, 0.0, 1.0 / 16.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
    let viewport = Rect::new(8.0, 2.0, 4.0, 10.0);
    let mut input = point_input([10.0, 12.0], viewport, [32.0, 16.0]);
    input.placement = A::Top;
    input.local_to_collision = Some(receding_x);
    let placed = place(input, &stages);
    assert_eq!(placed.side, Above);
    assert_eq!(placed.local_bounds(), Rect::new(16.0, 8.0, 32.0, 16.0));
    assert_eq!(placed.bounds, viewport);
    assert_projected_inside(receding_x, placed.local_bounds(), viewport);
}

#[test]
fn projective_shift_can_fit_along_only_the_permitted_axis() {
    let mut input = point_input([100.0, 0.0], SQUARE_VIEW, [32.0, 8.0]);
    input.local_to_collision = Some(X_PERSPECTIVE);
    let placed = place(input, &pipeline(&[shift(true, false)]));
    assert_eq!(placed.local_bounds().y, 0.0);
    assert_eq!(placed.bounds.y, 0.0);
    assert_projected_inside(X_PERSPECTIVE, placed.local_bounds(), SQUARE_VIEW);
}

#[test]
fn single_axis_shift_finds_a_representable_origin_on_the_collision_lock() {
    let viewport = Rect::new(-10.0, 80.0, 540.0, 160.0);
    let mut input = point_input([0.0, 20.0], viewport, [1.0; 2]);
    input.local_to_collision = Some(LARGE_SHEAR);
    let witness = [-403_976.22, 394_760.03];
    assert_eq!(LARGE_SHEAR.point(witness), Some([0.0, 148.5]));

    let placed = place(input, &pipeline(&[shift(false, true)]));
    let local = placed.local_bounds();
    assert_eq!(LARGE_SHEAR.point([local.x, local.y]), Some([0.0, 148.5]));
    assert_eq!(placed.bounds.x, 0.0);
    assert_projected_inside(LARGE_SHEAR, local, viewport);
    assert!(!placed.overflowed_viewport());
}

#[test]
fn single_axis_shift_recovers_a_seed_on_the_view_plane() {
    let mut input = point_input([0.0, 0.0], SQUARE_VIEW, [32.0, 8.0]);
    input.local_to_collision = Some(X_PERSPECTIVE);
    input.local_origin = [64.0, 0.0];
    assert_eq!(X_PERSPECTIVE.point(input.local_origin), None);

    let stages = pipeline(&[shift(true, false)]);
    let placed = place(input, &stages);
    assert_eq!(placed.bounds, Rect::new(0.0, 0.0, 64.0, 16.0));
    assert_eq!(placed.bounds.y, 0.0);
    assert_projected_inside(X_PERSPECTIVE, placed.local_bounds(), SQUARE_VIEW);
    assert!(!placed.overflowed_viewport());

    input.natural_local[1] = 200.0;
    let overflow = place(input, &stages);
    assert_eq!(overflow.bounds.y, 0.0);
    assert_eq!(overflow.local_bounds().height, 200.0);
    assert!(overflow.overflowed_viewport());
}

#[test]
fn single_axis_shift_locks_collision_y_through_a_quarter_turn() {
    let viewport = Rect::new(0.0, 0.0, 100.0, 100.0);
    let rotation = Homography2d([[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [100.0, 0.0, 1.0]]);
    let mut input = point_input([95.0, 50.0], viewport, [20.0, 10.0]);
    input.local_to_collision = Some(rotation);
    let before = place(input, &pipeline(&[]));
    assert_eq!(before.bounds, Rect::new(95.0, 50.0, 10.0, 20.0));
    let placed = place(input, &pipeline(&[shift(true, false)]));
    assert_eq!(placed.local_bounds(), Rect::new(50.0, 0.0, 20.0, 10.0));
    assert_eq!(placed.bounds, Rect::new(90.0, 50.0, 10.0, 20.0));
    assert_projected_inside(rotation, placed.local_bounds(), viewport);
}

#[test]
fn untethered_shift_keeps_a_projectable_box_when_full_containment_is_impossible() {
    let mut input = point_input([100.0, 0.0], SQUARE_VIEW, [32.0, 200.0]);
    input.local_to_collision = Some(X_PERSPECTIVE);
    assert_eq!(
        X_PERSPECTIVE.bounds(Rect::new(0.0, 0.0, 32.0, 200.0)),
        Some(Rect::new(0.0, 0.0, 64.0, 400.0))
    );
    let placed = place(input, &pipeline(&[shift(true, true)]));
    assert_finite(placed);
    assert!(placed.overflowed_viewport());
    assert_eq!(placed.local_bounds().height, 200.0);
    for corner in corners(placed.local_bounds()) {
        assert!(X_PERSPECTIVE.point(corner).is_some(), "{corner:?}");
    }
}

#[test]
fn projective_two_axis_shift_fits_with_the_tether_enabled() {
    let mut input = point_input([100.0, 0.0], SQUARE_VIEW, [32.0, 8.0]);
    input.local_to_collision = Some(X_PERSPECTIVE);
    let stages = pipeline(&[Shift {
        padding: 0.0,
        along_edge: true,
        normal_to_edge: true,
        limit_to_anchor: true,
    }]);
    let placed = place(input, &stages);
    assert!(placed.bounds.contains(100.0, 0.0));
    assert_projected_inside(X_PERSPECTIVE, placed.local_bounds(), SQUARE_VIEW);

    input.target = PlacementTarget::Point([120.0; 2]);
    let untethered = place(input, &pipeline(&[shift(true, true)]));
    assert!(!untethered.bounds.contains(120.0, 120.0));
    let tethered = place(input, &stages);
    assert!(tethered.bounds.contains(120.0, 120.0));
    assert_projected_inside(X_PERSPECTIVE, tethered.local_bounds(), SQUARE_VIEW);
}

#[test]
fn legacy_slide_axes_can_recover_an_unprojectable_seed() {
    for (point, size, transform, seed, adjustments, locked_axis) in [
        (
            [100.0, 0.0],
            [32.0, 8.0],
            X_PERSPECTIVE,
            [40.0, 0.0],
            Adjust::SLIDE_X,
            1,
        ),
        (
            [0.0, 100.0],
            [8.0, 32.0],
            Y_PERSPECTIVE,
            [0.0, 40.0],
            Adjust::SLIDE_Y,
            0,
        ),
    ] {
        let mut input = point_input(point, SQUARE_VIEW, size);
        input.local_origin = seed;
        input.local_to_collision = Some(transform);
        let stages = PlacementPipeline::from_legacy_placement(
            Placement {
                adjustments,
                ..Placement::default()
            },
            PlacementSize::empty(),
            false,
        );
        let placed = place(input, &stages);
        let local = placed.local_bounds();
        assert_eq!([local.x, local.y][locked_axis], 0.0);
        assert_projected_inside(transform, local, SQUARE_VIEW);
    }
}

#[test]
fn projected_arrow_uses_the_edge_actually_facing_the_reference() {
    let mut input = virtual_input(Rect::new(0.0, 0.0, 16.0, 0.0), VIEWPORT, [32.0; 2]);
    input.local_to_collision = Some(Homography2d([
        [1.0, 0.0, 1.0 / 32.0],
        [2.0, 1.0, 0.0],
        [0.0, 0.0, 1.0],
    ]));
    let arrow = place(input, &pipeline(&[Arrow { padding: 0.0 }]))
        .arrow
        .unwrap();
    assert_eq!(arrow.edge, Above);
    assert!((arrow.offset - 32.0 / 3.0).abs() < 1e-3, "{arrow:?}");
}

#[test]
fn identity_projection_uses_the_same_arrow_as_untransformed_placement() {
    let mut input = virtual_input(Rect::new(40.0, 50.0, 20.0, 0.0), VIEWPORT, [20.0, 10.0]);
    let stages = pipeline(&[
        Offset {
            main: -20.0,
            cross: 0.0,
        },
        Arrow { padding: 0.0 },
    ]);
    let untransformed = place(input, &stages);
    input.local_to_collision = Some(Homography2d::IDENTITY);
    let projected = place(input, &stages);
    assert_eq!(untransformed.arrow, projected.arrow);
    assert_eq!(
        untransformed.arrow,
        Some(ArrowLayout {
            edge: Below,
            offset: 10.0
        })
    );
}

fn diamond_input() -> GeometryInput {
    let mut input = point_input([0.0, 0.0], VIEWPORT, [10.0; 2]);
    input.local_to_collision = Some(Homography2d([
        [1.0, 1.0, 0.0],
        [-1.0, 1.0, 0.0],
        [10.0, 0.0, 1.0],
    ]));
    input
}

#[test]
fn hide_rejects_a_clip_in_the_empty_corner_of_a_projected_bounds() {
    let mut input = diamond_input();
    input.reference_clip = Some(Rect::new(0.0, 0.0, 2.0, 2.0));
    let placed = place(input, &pipeline(&[Hide]));
    assert_eq!(placed.bounds, Rect::new(0.0, 0.0, 20.0, 20.0));
    assert_eq!(
        placed.visibility(),
        PlacementVisibility {
            reference_hidden: false,
            escaped: true
        }
    );
    input.reference_clip = Some(Rect::new(9.0, 0.0, 2.0, 2.0));
    assert!(!place(input, &pipeline(&[Hide])).visibility().escaped);
}

#[test]
fn tree_adapter_distinguishes_disjoint_ancestor_clips_from_no_clip() {
    use fret_core::layout::{AxisSizing, ContainerTopology};

    let mut tree = UiTree::new();
    let box_style = |left, top, width, height| {
        NodeStyle::default().with(|style| {
            style.topology = Some(ContainerTopology::Stack);
            style.offset_x = Some(Length::Px(left));
            style.offset_y = Some(Length::Px(top));
            style.w = Some(AxisSizing::Fixed(Length::Px(width)));
            style.h = Some(AxisSizing::Fixed(Length::Px(height)));
        })
    };
    let surface = tree.spawn(NodeKind::Box, box_style(0.0, 0.0, 100.0, 100.0));
    let left = tree
        .spawn_child(
            surface,
            NodeKind::Box,
            box_style(0.0, 0.0, 30.0, 80.0).with(|style| style.clip_children = true),
        )
        .unwrap();
    let right = tree
        .spawn_child(
            left,
            NodeKind::Box,
            box_style(40.0, 0.0, 30.0, 80.0).with(|style| style.clip_children = true),
        )
        .unwrap();
    let caret = tree
        .spawn_child(right, NodeKind::Box, box_style(5.0, 15.0, 0.0, 10.0))
        .unwrap();
    let popup = tree.spawn(NodeKind::Box, box_style(0.0, 0.0, 16.0, 10.0));
    let mut request = OpenPresentation::surface(surface, Layer::new(popup, LayerKind::Persistent));
    let mut spec = FloatingSpec::new(PlacementTarget::Anchor(caret), A::BottomStart);
    spec.policy.pipeline = pipeline(&[Hide]);
    request.floating = Some(spec);
    tree.open_presentation(request).unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0; 2])));

    assert_eq!(
        tree.visual_bounds(caret),
        Some(Rect::new(45.0, 15.0, 0.0, 10.0))
    );
    let placed = tree.layer_placement(popup).unwrap();
    assert!(placed.visibility().reference_hidden);
    assert!(placed.visibility().escaped);
    assert!(!placed.overflowed_viewport());
}

#[test]
fn surface_projection_uses_only_the_four_true_collision_corners() {
    let mut input = diamond_input();
    input.collision_to_surface = Some(Homography2d([
        [1.0, 0.0, 1.0],
        [0.0, 1.0, 1.0],
        [0.0, 0.0, -5.0],
    ]));
    let placed = place(input, &pipeline(&[]));
    assert_eq!(placed.bounds, Rect::new(0.0, 0.0, 20.0, 20.0));
    assert_eq!(placed.surface_bounds(), Rect::new(0.0, 0.0, 2.0, 2.0));
    assert!(!placed.overflowed_viewport());
}

#[test]
fn composed_depth_must_be_in_front_of_the_near_plane() {
    let mut input = point_input([0.0, 0.0], VIEWPORT, [20.0, 10.0]);
    let scaled_identity = Homography2d(
        Homography2d::IDENTITY
            .0
            .map(|column| column.map(|value| value / 128.0)),
    );
    let stages = pipeline(&[]);
    for (local, surface) in [(Some(scaled_identity), None), (None, Some(scaled_identity))] {
        input.local_to_collision = local;
        input.collision_to_surface = surface;
        assert_eq!(
            place(input, &stages).surface_bounds(),
            Rect::new(0.0, 0.0, 20.0, 10.0)
        );
    }
    input.local_to_collision = Some(scaled_identity);
    input.collision_to_surface = Some(scaled_identity);
    let plan = FloatingEngine::resolve(input, &stages);
    assert_eq!(
        FloatingEngine::finish(&plan, input.natural_local).status,
        PlacementStatus::Unprojectable
    );
}

#[test]
fn projection_and_shift_preserve_small_extents_at_large_local_origins() {
    let viewport = Rect::new(0.0, 0.0, 100.0, 100.0);
    let left = 16_777_216.0;
    let transform = Homography2d([
        [128.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [-128.0 * left, 0.0, 1.0],
    ]);
    let mut input = point_input([0.0, 0.0], viewport, [1.0, 10.0]);
    input.local_to_collision = Some(transform);
    for stages in [pipeline(&[]), pipeline(&[shift(true, true)])] {
        let placed = place(input, &stages);
        assert_eq!(placed.bounds.width, 128.0);
        assert_eq!(transform.bounds(placed.local_bounds()), Some(placed.bounds));
        assert!(placed.overflowed_viewport());
    }
}

fn thin_fit_input() -> GeometryInput {
    let mut input = point_input(
        [0.0, 3170.0],
        Rect::new(0.0, 0.0, 320.0, 4096.0),
        [1.0 / 64.0; 2],
    );
    input.local_to_collision = Some(THIN_FIT);
    input
}

#[test]
fn projective_shift_finds_a_representable_origin_on_a_thin_fit() {
    let input = thin_fit_input();
    assert_projected_inside(
        THIN_FIT,
        Rect::new(-5889.0, 3171.0, 1.0 / 64.0, 1.0 / 64.0),
        input.viewport,
    );
    let placed = place(input, &pipeline(&[shift(true, true)]));
    assert_projected_inside(THIN_FIT, placed.local_bounds(), input.viewport);
    assert!(!placed.overflowed_viewport());
}

#[test]
fn thin_fit_search_reaches_representable_slices_beyond_the_nearest_vertices() {
    let transform = LARGE_SHEAR;
    let viewport = Rect::new(0.0, 0.0, 520.0, 126.0);
    let witness = Rect::new(-403_968.0, 394_752.0, 1.0, 1.0);
    assert_eq!(
        transform.bounds(witness),
        Some(Rect::new(0.0, 20.0, 520.0, 16.0))
    );
    let mut input = point_input([0.0, 80.0], viewport, [1.0; 2]);
    input.local_to_collision = Some(transform);
    let stages = pipeline(&[shift(true, true)]);
    let allocations = measure(|| {
        let placed = black_box(place(black_box(input), &stages));
        assert_projected_inside(transform, placed.local_bounds(), viewport);
        assert!(!placed.overflowed_viewport());
    });
    assert_eq!((allocations.count_total, allocations.bytes_total), (0, 0));
}

#[test]
fn widening_a_thin_fit_retains_an_exact_representable_origin_without_allocating() {
    let stages = pipeline(&[shift(true, true)]);
    for (viewport, witness, projection) in [
        (
            Rect::new(0.0, 0.0, 520.0, 2200.0),
            Rect::new(-403_968.0, 394_752.0, 1.0, 1.0),
            Rect::new(0.0, 20.0, 520.0, 16.0),
        ),
        (
            Rect::new(1.0 / 64.0, 0.0, 520.0 + 1.0 / 32.0, 2200.0),
            Rect::new(-403_969.38, 394_753.34, 1.0, 1.0),
            Rect::new(1.0 / 32.0, 41.5, 520.0, 16.0),
        ),
        (
            Rect::new(-f32::MIN_POSITIVE, 0.0, 520.0_f32.next_up(), 2200.0),
            Rect::new(-403_968.0, 394_752.0, 1.0, 1.0),
            Rect::new(0.0, 20.0, 520.0, 16.0),
        ),
    ] {
        assert_eq!(LARGE_SHEAR.bounds(witness), Some(projection));
        let mut input = point_input([0.0, 80.0], viewport, [1.0; 2]);
        input.local_to_collision = Some(LARGE_SHEAR);
        let allocations = measure(|| {
            let placed = black_box(place(black_box(input), &stages));
            assert_projected_inside(LARGE_SHEAR, placed.local_bounds(), viewport);
            assert_eq!(
                (placed.bounds.x, placed.bounds.width),
                (projection.x, 520.0)
            );
            assert!(!placed.overflowed_viewport());
        });
        assert_eq!((allocations.count_total, allocations.bytes_total), (0, 0));
    }
}

#[test]
fn perspective_single_axis_shift_preserves_centered_projection_across_depth() {
    let viewport = Rect::new(20.0, 8.0, 12.0, 4.0);
    let mut input = point_input([26.0, 0.0], viewport, [4.0, 16.0]);
    input.placement = A::Bottom;
    input.local_to_collision = Some(RECEDING_Y);
    let stages = pipeline(&[shift(false, true)]);
    let placed = place(input, &stages);
    assert!(!placed.overflowed_viewport(), "{placed:?}");
    let projected = RECEDING_Y.bounds(placed.local_bounds()).unwrap();
    close(projected.x + projected.width * 0.5, 26.0);
    assert_projected_inside(RECEDING_Y, placed.local_bounds(), viewport);

    // Near-affine perspective depth coefficient still finds exact representable centered lattice point.
    let tiny_depth = Homography2d([
        [257.0, 0.0, 0.0],
        [263.0, 16.0, 2.0_f32.powi(-90)],
        [0.0, -6_316_012.0, 1.0],
    ]);
    let tall_view = Rect::new(0.0, 80.0, 520.0, 2120.0);
    let mut lattice_input = point_input([260.0, 80.0], tall_view, [1.0, 1.0]);
    lattice_input.placement = A::Bottom;
    lattice_input.local_to_collision = Some(tiny_depth);
    let lattice_placed = place(lattice_input, &stages);
    assert!(!lattice_placed.overflowed_viewport(), "{lattice_placed:?}");
    let lattice_proj = tiny_depth.bounds(lattice_placed.local_bounds()).unwrap();
    close(lattice_proj.x + lattice_proj.width * 0.5, 260.0);
    assert_projected_inside(tiny_depth, lattice_placed.local_bounds(), tall_view);
}

#[test]
fn projective_shift_rounds_the_far_endpoint_away_from_the_near_plane() {
    let transform = Homography2d([[1e-6, 0.0, -1.0 / 64.0], [0.0, 1e-6, 0.0], [0.0, 0.0, 0.5]]);
    let width = 31.993_6;
    let viewport = Rect::new(-1.0, 0.0, 2.0, 1.0);
    assert!(transform.point([width, 0.0]).is_none());
    assert_projected_inside(transform, Rect::new(-2e-6, 0.0, width, 1.0), viewport);
    let mut input = point_input([0.0, 0.0], viewport, [width, 1.0]);
    input.local_to_collision = Some(transform);
    let placed = place(input, &pipeline(&[shift(true, true)]));
    let local = placed.local_bounds();
    assert_eq!(local.width, width);
    assert!(local.x + local.width < width, "{local:?}");
    assert_projected_inside(transform, local, viewport);
}

#[test]
fn exact_projective_clamp_finds_the_nearest_local_origin_on_the_feasible_edge() {
    let mut input = projective_input();
    // At local (75, 70) the projected left edge is 28.8 and the arrow still aims at x = 36.
    input.target = PlacementTarget::Rect(Rect::new(28.8, 120.0, 14.4, 0.0));
    let unclamped = place(input, &pipeline(&[]));
    close(unclamped.local_bounds().x, 75.0);
    close(unclamped.local_bounds().y, 70.0);
    assert!(unclamped.overflowed_viewport());
    let placed = place(
        input,
        &pipeline(&[shift(true, true), Arrow { padding: 2.0 }, Hide]),
    );
    let local = placed.local_bounds();
    close(local.x, 160.0 / 1.8 - 20.0);
    close(local.y, 70.0);
    assert_eq!(placed.available_size, [200.0, 40.0]);
    assert_eq!(placed.bounds, placed.surface_bounds());
    assert!(!placed.overflowed_viewport());
    for corner in corners(local) {
        let [x, y] = COUNTEREXAMPLE.point(corner).unwrap();
        assert!(
            VIEWPORT.contains(x, y),
            "{local:?} maps outside the viewport at {x}, {y}"
        );
    }
    let arrow = placed.arrow.unwrap();
    assert_eq!(arrow.edge, Left);
    assert!((2.0..=10.0).contains(&arrow.offset));
    close(
        COUNTEREXAMPLE
            .point([local.x, local.y + arrow.offset])
            .unwrap()[0],
        36.0,
    );
    assert_eq!(
        placed.transform_origin(),
        [0.0, arrow.offset / local.height]
    );
}

#[test]
fn seeded_projective_fits_keep_every_corner_inside_after_surface_translation() {
    let stages = pipeline(&[shift(true, true), Hide]);
    let mut seed = 0xd19a_e60f_u32;
    for _ in 0..128 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let distance = 128.0 + (seed >> 24) as f32;
        let size = [20.0 + (seed & 15) as f32, 7.0 + ((seed >> 8) & 7) as f32];
        let reference = Rect::new(36.0 + ((seed >> 16) & 7) as f32, 118.0, 0.0, 12.0);
        let transform = Homography2d([
            [0.0, 1.0, -distance.recip()],
            [-1.0, 0.0, 0.0],
            [100.0, 0.0, 1.0],
        ]);
        let witness = Rect::new(0.0, 60.0, size[0], size[1]);
        for corner in corners(witness) {
            let [x, y] = transform.point(corner).unwrap();
            assert!(VIEWPORT.contains(x, y));
        }
        let mut input = virtual_input(reference, VIEWPORT, size);
        input.local_to_collision = Some(transform);
        let original = place(input, &stages);
        let translation = [-321.0, 65.0];
        let transform =
            Homography2d::from_affine(Affine2d::translation(translation)).compose(transform);
        input.target = PlacementTarget::Rect(reference.translated(translation));
        input.viewport = VIEWPORT.translated(translation);
        input.local_to_collision = Some(transform);
        let translated = place(input, &stages);
        close(translated.local_bounds().x, original.local_bounds().x);
        close(translated.local_bounds().y, original.local_bounds().y);
        assert!(
            !translated.overflowed_viewport(),
            "{input:?} -> {translated:?}"
        );
        assert_eq!(translated.visibility(), PlacementVisibility::default());
        for corner in corners(translated.local_bounds()) {
            let [x, y] = transform.point(corner).unwrap();
            assert!(
                input.viewport.contains(x, y),
                "{input:?} at {corner:?} maps to {x}, {y}"
            );
        }
    }
}

#[test]
fn projection_status_distinguishes_pending_crossing_and_valid_overflow() {
    let empty = pipeline(&[]);
    let input = GeometryInput::new(
        NodeId::default(),
        PlacementTarget::Anchor(NodeId::default()),
        VIEWPORT,
        [20.0, 12.0],
    );
    assert_eq!(
        FloatingEngine::finish(&FloatingEngine::resolve(input, &empty), input.natural_local).status,
        PlacementStatus::Pending
    );
    for (transform, seed) in [
        (COUNTEREXAMPLE, [190.0, 0.0]),
        (Homography2d([[0.0; 3]; 3]), [0.0; 2]),
        (
            Homography2d([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]]),
            [0.0; 2],
        ),
        (
            Homography2d([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, f32::NAN, 1.0]]),
            [0.0; 2],
        ),
    ] {
        let mut input = projective_input();
        input.local_to_collision = Some(transform);
        input.local_origin = seed;
        assert_eq!(
            FloatingEngine::finish(&FloatingEngine::resolve(input, &empty), input.natural_local)
                .status,
            PlacementStatus::Unprojectable
        );
    }
    let mut input = projective_input();
    input.natural_local = [120.0, 12.0];
    let placed = place(input, &pipeline(&[shift(true, true)]));
    assert!(placed.overflowed_viewport());
    assert_eq!(placed.local_bounds().width, 120.0);
    for corner in corners(placed.local_bounds()) {
        assert!(COUNTEREXAMPLE.point(corner).is_some());
    }
    input.natural_local = [20.0, 12.0];
    input.local_origin = [190.0, 0.0];
    let recovered = place(input, &pipeline(&[shift(true, true)]));
    assert!(inside(recovered.surface_bounds(), VIEWPORT));
}

#[test]
fn hide_uses_closed_overlap_for_carets_and_points_and_keeps_three_signals_distinct() {
    let clip = Rect::new(20.0, 20.0, 20.0, 20.0);
    let stages = pipeline(&[Hide, Arrow { padding: 200.0 }]);
    for (reference, hidden) in [
        (Rect::new(40.0, 40.0, 0.0, 0.0), false),
        (Rect::new(40.0, 17.0, 0.0, 12.0), false),
        (Rect::new(30.0, 10.0, 0.0, 10.0), false),
        (Rect::new(8.0, 40.0, 20.0, 0.0), false),
        (Rect::new(40.01, 17.0, 0.0, 12.0), true),
        (Rect::new(30.0, 1.0, 0.0, 10.0), true),
        (Rect::new(40.0, 30.0, 2.0, 2.0), true),
    ] {
        let mut input = virtual_input(reference, VIEWPORT, [0.0, 0.0]);
        input.reference_clip = Some(clip);
        let placed = place(input, &stages);
        assert_eq!(
            placed.visibility().reference_hidden,
            hidden,
            "{reference:?}"
        );
        assert_eq!(placed.arrow.unwrap().offset, 0.0);
        assert_eq!(placed.transform_origin(), [0.5; 2]);
    }
    let mut input = virtual_input(Rect::new(20.0, 30.0, 10.0, 10.0), VIEWPORT, [20.0, 8.0]);
    input.reference_clip = Some(clip);
    let popup = place(input, &stages);
    assert_eq!(
        popup.visibility(),
        PlacementVisibility {
            reference_hidden: false,
            escaped: true
        }
    );
    assert!(!popup.overflowed_viewport());
    assert_eq!(popup.arrow.unwrap().offset, 10.0);
    input.surface_viewport = Some(Rect::new(0.0, 0.0, 25.0, 160.0));
    input.placement = A::TopStart;
    let popup = place(input, &stages);
    assert_eq!(popup.visibility(), PlacementVisibility::default());
    assert!(popup.overflowed_viewport());
    input.natural_local = [0.0, 8.0];
    input.placement = A::BottomStart;
    assert!(!place(input, &stages).visibility().escaped);
}

#[test]
fn resolving_finishing_and_exact_projective_clamp_are_heap_free() {
    let input = projective_input();
    let spec = AnchorPlacementSpec {
        target: NodeId::default(),
        placement: A::BottomStart,
        offset: [0.0; 2],
        flip: false,
        clamp_to_viewport: true,
    };
    let stages = PlacementPipeline::from_anchor_spec(spec);
    assert!(place(input, &stages).local_bounds().x < 70.0);
    let generic = [shift(true, true), Arrow { padding: 2.0 }, Hide];
    let thin = thin_fit_input();
    let allocations = measure(|| {
        for _ in 0..128 {
            let stages = black_box(PlacementPipeline::from_anchor_spec(black_box(spec)));
            let plan = black_box(FloatingEngine::resolve(black_box(input), &stages));
            black_box(FloatingEngine::finish(&plan, black_box([20.0, 12.0])));
            let point = GeometryInput {
                local_to_collision: None,
                ..input
            };
            let normal = pipeline(black_box(&generic));
            black_box(place(black_box(point), &normal));
            black_box(place(black_box(thin), &normal));
        }
    });
    assert_eq!((allocations.count_total, allocations.bytes_total), (0, 0));
}
