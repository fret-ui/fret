use allocation_counter::measure;
use fret_core::UiTree;
use fret_core::behaviors::{
    CollisionPolicy, Layer, LayerKind, MeasurementPolicy, OpenPresentation, Placement,
    PlacementAdjustments, PlacementPipeline, PlacementSide, PlacementSize, PlacementStatus,
    PlacementStep,
};
use fret_core::layout::{AnchorPlacement, LayoutDirection};
use fret_render::Rect;

use super::fixtures::{child, floating, host, move_node, overlay, pass, surface};

#[test]
fn typed_portal_and_legacy_policies_agree_on_rtl_attachment_and_sizing() {
    for (sizing, width, height, fitted_width) in [
        (
            PlacementSize::MATCH_ANCHOR_WIDTH | PlacementSize::FIT_AVAILABLE_MAIN,
            90.0,
            70.0,
            42.0,
        ),
        (
            PlacementSize::FIT_AVAILABLE_CROSS | PlacementSize::FIT_AVAILABLE_MAIN,
            230.0,
            70.0,
            203.0,
        ),
        (
            PlacementSize::MIN_ANCHOR_WIDTH | PlacementSize::FIT_AVAILABLE_MAIN,
            18.0,
            70.0,
            42.0,
        ),
    ] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let anchor = child(&mut tree, root, [168.0, 126.0, 42.0, 18.0]);
        tree.node_mut(anchor)
            .unwrap()
            .edit_style(|style| style.direction = LayoutDirection::Rtl)
            .unwrap();
        let legacy = Placement::default().with(|placement| {
            placement.gap = 5.0;
            placement.margin = 7.0;
            placement.adjustments = PlacementAdjustments::empty();
        });
        let mut outcomes = Vec::new();
        for entry in ["typed", "portal", "legacy"] {
            let popup = child(&mut tree, root, [0.0, 0.0, width, height]);
            let mut layer = Layer::new(popup, LayerKind::Persistent);
            let mut spec = floating(anchor).with_measurement(MeasurementPolicy::FitAvailable);
            let request = match entry {
                "typed" => {
                    spec = spec.with_pipeline(
                        PlacementPipeline::try_from_steps(&[
                            PlacementStep::Offset {
                                main: legacy.gap,
                                cross: 0.0,
                            },
                            PlacementStep::Size(sizing),
                            PlacementStep::Arrow { padding: 0.0 },
                        ])
                        .unwrap()
                        .try_with_margin(legacy.margin)
                        .unwrap(),
                    );
                    super::fixtures::floating_layer(root, layer, spec)
                }
                "portal" => {
                    layer.placement = Some(legacy);
                    layer.placement_size = sizing;
                    spec = spec.with_policy(spec.policy().with_collision(CollisionPolicy::None));
                    overlay(&tree, host(&tree, root, root), layer).with_floating(spec)
                }
                _ => {
                    layer.anchor = Some(anchor);
                    layer.placement = Some(legacy);
                    layer.placement_size = sizing;
                    OpenPresentation::surface(root, layer)
                }
            };
            tree.open_presentation(request).unwrap();
            assert_eq!(tree.placement_status(popup), Some(PlacementStatus::Pending));
            tree.track_layout_solves(true);
            tree.layout(pass(root));
            let solves = tree.layout_root_solve_count(popup);
            assert!((1..=2).contains(&solves), "{entry}: {solves}");
            let placed = tree.layer_placement(popup).unwrap();
            assert_eq!(placed.side, PlacementSide::Below, "{entry}");
            assert_eq!(
                placed.surface_bounds(),
                Rect::new(210.0 - fitted_width, 149.0, fitted_width, 24.0),
                "{entry}"
            );
            assert_eq!(tree.visual_bounds(popup), Some(placed.surface_bounds()));
            outcomes.push((
                placed.side,
                placed.align,
                placed.surface_bounds(),
                placed.available_size,
                placed.arrow,
            ));
        }
        assert_eq!(outcomes[0], outcomes[1]);
        assert_eq!(outcomes[1], outcomes[2]);
    }
}

#[test]
fn controlled_portal_commits_fit_on_first_frame_and_reuses_warmed_measurements() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let anchor = child(&mut tree, root, [30.0, 126.0, 42.0, 18.0]);
    let popup = child(&mut tree, root, [0.0, 0.0, 80.0, 110.0]);
    let spec = floating(anchor)
        .with_measurement(MeasurementPolicy::FitAvailable)
        .with_placement(Some(AnchorPlacement::BottomStart));
    let layer = Layer::new(popup, LayerKind::Persistent).with(|layer| {
        layer.placement = Some(Placement::default().with(|placement| {
            placement.gap = 5.0;
            placement.margin = 7.0;
            placement.adjustments = PlacementAdjustments::empty();
        }));
        layer.placement_size =
            PlacementSize::MATCH_ANCHOR_WIDTH | PlacementSize::FIT_AVAILABLE_MAIN;
    });
    let request = overlay(&tree, host(&tree, root, root), layer).with_floating(spec);
    let opening = tree.open_presentation(request).unwrap();
    assert_eq!(tree.placement_status(popup), Some(PlacementStatus::Pending));
    tree.track_layout_solves(true);
    tree.layout(pass(root));
    assert_eq!(tree.layout_root_solve_count(popup), 2);
    let expected = Rect::new(30.0, 149.0, 42.0, 24.0);
    assert_eq!(tree.visual_bounds(popup), Some(expected));

    let update = |tree: &mut UiTree, x| {
        move_node(tree, anchor, [x, 0.0]);
        tree.layout(pass(root));
        assert_eq!(
            tree.visual_bounds(popup),
            Some(expected.translated([x, 0.0]))
        );
        assert_eq!(tree.opening_id(popup), Some(opening));
        tree.clear_dirty();
    };
    update(&mut tree, 4.0);
    tree.track_layout_solves(true);
    let allocations = measure(|| {
        for x in [8.0, 4.0].into_iter().cycle().take(16) {
            update(&mut tree, x);
        }
    });
    assert_eq!(tree.layout_solve_count(), 0);
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    assert_eq!(allocations.bytes_total, 0, "{allocations:?}");
}
