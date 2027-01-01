use std::time::Duration;

use fret_core::behaviors::{
    CollisionPolicy, FloatingSpec, Layer, LayerKind, PlacementPipeline, PlacementSide,
    PlacementStep, PlacementTarget, PortalClip, PortalModal,
};
use fret_core::input::{DispatchOptions, PointerPhase, SafeCorridor};
use fret_core::layout::{AnchorPlacement, LayoutDirection, Overflow};
use fret_core::{InputDeviceId, NodeId, NodeKind, PointerId, Transform2d, UiTree};
use fret_render::Rect;

use super::fixtures::{child, fixed, floating_layer, move_node, overlay, pass, surface};

#[test]
fn four_sided_diagonal_corridor_is_invariant_across_sampling_rates_and_mirrors() {
    for (index, side) in [
        PlacementSide::Right,
        PlacementSide::Below,
        PlacementSide::Left,
        PlacementSide::Above,
    ]
    .into_iter()
    .enumerate()
    {
        for mirror in [false, true] {
            let transform = |[x, y]: [f32; 2]| {
                let y = if mirror { 140.0 - y } else { y };
                match index {
                    0 => [x, y],
                    1 => [y, x],
                    2 => [160.0 - x, y],
                    _ => [y, 160.0 - x],
                }
            };
            let first = transform([54.0, 35.0]);
            let last = transform([90.0, 63.0]);
            let popup = Rect::new(
                first[0].min(last[0]),
                first[1].min(last[1]),
                (last[0] - first[0]).abs(),
                (last[1] - first[1]).abs(),
            );
            let start = transform([30.0, 20.0]);
            for hz in [30, 60, 120, 240] {
                let mut corridor = SafeCorridor::new(start);
                let mut previous = start;
                let samples = hz / 5;
                for sample in 1..=samples {
                    let progress = sample as f32 / samples as f32;
                    let point = transform([30.0 + 24.0 * progress, 20.0 + 25.0 * progress]);
                    corridor.tick(1.0 / hz as f32);
                    assert!(
                        corridor.advance(popup, Some(side), previous, point),
                        "{side:?}, mirror={mirror}, {hz}Hz, sample {sample}"
                    );
                    previous = point;
                }
                assert!(corridor.is_active());
                let mut backtrack = corridor;
                assert!(!backtrack.advance(popup, Some(side), previous, transform([46.0, 40.0])));
                corridor.tick(0.301);
                assert!(!corridor.is_active());
            }
        }
    }
}

const CONTACT: (InputDeviceId, PointerId) = (InputDeviceId::DEFAULT, PointerId::Mouse);

fn pointer(tree: &mut UiTree, root: NodeId, millis: u64, point: [f32; 2]) {
    tree.sample_floating_hover_time(Duration::from_millis(millis));
    let previous = tree
        .pointer_position_in_for_device(root, CONTACT.0, CONTACT.1)
        .unwrap_or(point);
    let delta = [point[0] - previous[0], point[1] - previous[1]];
    let _ = tree.dispatch_surface_pointer(
        root,
        PointerPhase::Move(delta).at(CONTACT.1, point),
        Default::default(),
    );
}

#[test]
fn corridor_rebases_when_scroll_flips_the_open_submenu() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let scroll = tree
            .spawn_child(
                root,
                NodeKind::Box,
                fixed([40.0, 30.0, 150.0, 145.0]).with(|style| style.overflow_y = Overflow::Scroll),
            )
            .unwrap();
        let content = child(&mut tree, scroll, [0.0, 0.0, 150.0, 220.0]);
        let anchor = child(&mut tree, content, [30.0, 90.0, 30.0, 10.0]);
        tree.node_mut(anchor)
            .unwrap()
            .edit_style(|style| style.direction = direction)
            .unwrap();
        let popup = child(&mut tree, root, [0.0, 0.0, 44.0, 40.0]);
        let mut spec = FloatingSpec::new(
            PlacementTarget::Anchor(anchor),
            AnchorPlacement::BottomStart,
        )
        .with_pipeline(
            PlacementPipeline::try_from_steps(&[
                PlacementStep::Offset {
                    main: 12.0,
                    cross: 0.0,
                },
                PlacementStep::Arrow { padding: 4.0 },
            ])
            .unwrap(),
        );
        spec = spec.with_policy(spec.policy().with_collision(CollisionPolicy::Flip));
        let layer = Layer::new(popup, LayerKind::Menu).with(|layer| layer.safe_corridor = true);
        let opening = tree
            .open_presentation(floating_layer(root, layer, spec))
            .unwrap();
        tree.layout(pass(root));
        let before = tree.layer_placement(popup).unwrap();
        assert_eq!(before.side, PlacementSide::Above);
        assert_eq!(
            before.bounds.x,
            if direction == LayoutDirection::Rtl {
                56.0
            } else {
                70.0
            }
        );
        assert_eq!(
            before.arrow.unwrap().offset(),
            if direction == LayoutDirection::Rtl {
                29.0
            } else {
                15.0
            }
        );
        pointer(&mut tree, root, 0, [85.0, 123.0]);
        pointer(&mut tree, root, 16, [86.0, 114.0]);
        assert!(tree.floating_hover_held(opening, CONTACT));

        assert!(tree.set_scroll_offset(scroll, [0.0, 26.0]));
        tree.layout(pass(root));
        let after = tree.layer_placement(popup).unwrap();
        assert_eq!(after.side, PlacementSide::Below);
        assert_eq!(after.bounds.x, before.bounds.x);
        assert_eq!(
            after.arrow.unwrap().offset(),
            before.arrow.unwrap().offset()
        );
        pointer(&mut tree, root, 32, [86.0, 115.0]);
        assert!(tree.floating_hover_held(opening, CONTACT));
        pointer(&mut tree, root, 48, [87.0, 119.0]);
        assert_eq!(
            tree.pointer_hit_in_for_device(root, CONTACT.0, CONTACT.1),
            Some(popup)
        );
        assert!(!tree.floating_hover_held(opening, CONTACT));
        assert_eq!(tree.opening_id(popup), Some(opening));
    }
}

#[test]
fn virtual_rect_hover_card_can_cross_its_anchor_gap() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let popup = child(&mut tree, root, [0.0, 0.0, 38.0, 34.0]);
    let spec = FloatingSpec::new(
        PlacementTarget::Rect(Rect::new(20.0, 40.0, 30.0, 20.0)),
        AnchorPlacement::EndStart,
    )
    .with_pipeline(
        PlacementPipeline::try_from_steps(&[PlacementStep::Offset {
            main: 12.0,
            cross: 0.0,
        }])
        .unwrap(),
    );
    let layer = Layer::new(popup, LayerKind::Popover).with(|layer| layer.safe_corridor = true);
    let opening = tree
        .open_presentation(floating_layer(root, layer, spec))
        .unwrap();
    tree.layout(pass(root));
    assert_eq!(
        tree.visual_bounds(popup),
        Some(Rect::new(62.0, 40.0, 38.0, 34.0))
    );
    pointer(&mut tree, root, 0, [48.0, 50.0]);
    pointer(&mut tree, root, 16, [56.0, 54.0]);
    assert!(tree.floating_hover_held(opening, CONTACT));
    pointer(&mut tree, root, 32, [64.0, 55.0]);
    assert_eq!(
        tree.pointer_hit_in_for_device(root, CONTACT.0, CONTACT.1),
        Some(popup)
    );
    assert!(!tree.floating_hover_held(opening, CONTACT));
}

#[test]
fn virtual_rect_can_start_a_corridor_with_a_surface_hit_filter() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let popup = child(&mut tree, root, [0.0, 0.0, 38.0, 34.0]);
    let spec = right_with_gap(PlacementTarget::Rect(Rect::new(20.0, 40.0, 30.0, 20.0)));
    let layer = Layer::new(popup, LayerKind::Popover).with(|layer| layer.safe_corridor = true);
    let opening = tree
        .open_presentation(floating_layer(root, layer, spec))
        .unwrap();
    tree.layout(pass(root));
    let filter = |node, _| node == root || node == popup;
    for (point, held) in [
        ([48.0, 50.0], false),
        ([56.0, 54.0], true),
        ([64.0, 55.0], false),
    ] {
        let _ = tree.dispatch_surface_pointer(
            root,
            PointerPhase::Move([0.0; 2]).at(CONTACT.1, point),
            DispatchOptions::default().with_hit_filter(&filter),
        );
        assert_eq!(tree.floating_hover_held(opening, CONTACT), held);
    }
    assert_eq!(
        tree.pointer_hit_in_for_device(root, CONTACT.0, CONTACT.1),
        Some(popup)
    );
}

#[test]
fn panel_portal_corridor_follows_the_mirrored_or_rotated_surface_edge() {
    for (transform, vertical) in [
        (
            Transform2d {
                scale: [-1.0, 1.0],
                ..Default::default()
            },
            false,
        ),
        (
            Transform2d {
                rotation: std::f32::consts::FRAC_PI_2,
                ..Default::default()
            },
            true,
        ),
    ] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let panel = child(&mut tree, root, [30.0, 20.0, 120.0, 120.0]);
        tree.node_mut(panel)
            .unwrap()
            .set_transform(transform)
            .unwrap();
        let anchor = child(&mut tree, panel, [26.0, 36.0, 22.0, 16.0]);
        let popup = child(&mut tree, root, [0.0, 0.0, 32.0, 28.0]);
        let host = tree
            .capture_portal_host(root, panel, PortalClip::Panel, PortalModal::Local)
            .unwrap();
        let layer = Layer::new(popup, LayerKind::Popover).with(|layer| layer.safe_corridor = true);
        let request = overlay(&tree, host, layer)
            .with_floating(right_with_gap(PlacementTarget::Anchor(anchor)));
        let opening = tree.open_presentation(request).unwrap();
        tree.layout(pass(root));

        assert_eq!(
            tree.layer_placement(popup).unwrap().side,
            PlacementSide::Right
        );
        let trigger = tree.overlay_anchor_bounds(root, anchor).unwrap();
        let bounds = tree.visual_bounds(popup).unwrap();
        let from = [
            trigger.x + trigger.width / 2.0,
            trigger.y + trigger.height / 2.0,
        ];
        let (across, inside) = if vertical {
            let bottom = trigger.y + trigger.height;
            assert!(bounds.y > bottom);
            (
                [from[0], (bottom + bounds.y) / 2.0],
                [from[0], bounds.y + 2.0],
            )
        } else {
            let right = bounds.x + bounds.width;
            assert!(right < trigger.x);
            ([(trigger.x + right) / 2.0, from[1]], [right - 2.0, from[1]])
        };
        assert_eq!(tree.hit_test(root, from), Some(anchor));
        assert_ne!(tree.hit_test(root, across), Some(popup));
        pointer(&mut tree, root, 0, from);
        pointer(&mut tree, root, 16, across);
        assert!(tree.floating_hover_held(opening, CONTACT), "{transform:?}");
        pointer(&mut tree, root, 32, inside);
        assert_eq!(
            tree.pointer_hit_in_for_device(root, CONTACT.0, CONTACT.1),
            Some(popup)
        );
        assert!(!tree.floating_hover_held(opening, CONTACT));
    }
}

#[test]
fn diagonal_corridor_keeps_target_slack_when_panel_moves_one_pixel() {
    for (start, across, next) in [
        ([49.0, 42.0], [60.0, 37.0], [61.0, 38.0]),
        ([63.0, 42.0], [52.0, 37.0], [51.0, 38.0]),
    ] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let anchor = child(&mut tree, root, [20.0, 40.0, 30.0, 20.0]);
        let popup = child(&mut tree, root, [0.0, 0.0, 38.0, 34.0]);
        let layer = Layer::new(popup, LayerKind::Popover).with(|layer| {
            layer.safe_corridor = true;
            layer.occlude = false;
        });
        let spec = right_with_gap(PlacementTarget::Anchor(anchor));
        let opening = tree
            .open_presentation(floating_layer(root, layer, spec))
            .unwrap();
        tree.layout(pass(root));
        assert_eq!(
            tree.visual_bounds(popup),
            Some(Rect::new(62.0, 40.0, 38.0, 34.0))
        );
        pointer(&mut tree, root, 0, start);
        pointer(&mut tree, root, 16, across);
        assert!(tree.floating_hover_held(opening, CONTACT));
        move_node(&mut tree, popup, [0.0, 1.0]);
        tree.layout(pass(root));
        assert_eq!(
            tree.visual_bounds(popup),
            Some(Rect::new(62.0, 41.0, 38.0, 34.0))
        );
        pointer(&mut tree, root, 32, next);
        assert!(
            tree.floating_hover_held(opening, CONTACT),
            "start={start:?}"
        );
    }
}

fn right_with_gap(target: PlacementTarget) -> FloatingSpec {
    FloatingSpec::new(target, AnchorPlacement::EndStart).with_pipeline(
        PlacementPipeline::try_from_steps(&[PlacementStep::Offset {
            main: 12.0,
            cross: 0.0,
        }])
        .unwrap(),
    )
}

#[test]
fn quantized_exit_and_initial_tremor_can_resume_toward_the_submenu() {
    let popup = Rect::new(120.0, 0.0, 100.0, 100.0);
    let side = Some(PlacementSide::Right);
    let apex = [100.0, 30.0];
    for first in [[100.0, 32.0], [99.0, 30.0]] {
        let mut corridor = SafeCorridor::new(apex);
        corridor.tick(0.2);
        assert!(corridor.advance(popup, side, apex, first));
        assert!(corridor.remaining_seconds() < 0.11);
        assert!(corridor.advance(popup, side, first, [104.0, 34.0]));
        assert_eq!(corridor.remaining_seconds(), 0.3);
    }
}

#[test]
fn resting_over_a_sibling_expires_even_with_subpixel_jitter() {
    let popup = Rect::new(120.0, 0.0, 100.0, 100.0);
    let side = Some(PlacementSide::Right);
    let mut corridor = SafeCorridor::new([100.0, 30.0]);
    corridor.tick(0.25);
    assert!(corridor.advance(popup, side, [100.0, 30.0], [100.5, 32.0]));
    corridor.tick(0.051);
    assert!(!corridor.advance(popup, side, [100.5, 32.0], [101.0, 32.0]));
}

#[test]
fn off_axis_corridor_keeps_the_original_apex_cone() {
    let apex = [100.0, 0.0];
    let mut corridor = SafeCorridor::new(apex);
    assert!(corridor.advance(
        Rect::new(120.0, 100.0, 100.0, 40.0),
        Some(PlacementSide::Right),
        apex,
        [101.0, 6.0]
    ));
}

#[test]
fn horizontal_menubar_slide_does_not_flare_into_sibling_trigger() {
    let apex = [20.0, 14.0];
    let mut corridor = SafeCorridor::new(apex);
    assert!(!corridor.advance(
        Rect::new(0.0, 30.0, 180.0, 60.0),
        Some(PlacementSide::Below),
        apex,
        [56.0, 14.0]
    ));
}
