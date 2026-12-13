use fret_core::{AlphaHitMask, AlphaMaskHitFilter, Ray3, UiAction};
use fret_render::{TextureFit, TextureId, UvRect, map_sprite_local_to_uv};

use fret_core::input::PointerPhase;
use fret_core::{
    ActionId, InputDeviceId, NodeKind, NodeStyle, PhysicalSequenceId, PointerFilter, PseudoState,
};
use fret_core::{
    DispatchOptions, InputEvent, Modifiers, PointerButton, PointerId, PointerVerdict, ScrollPhase,
    ScrollSample, ScrollSourceId, SurfaceMapping, UiTree, WorldPointerRouter, WorldPointerTarget,
    WorldUiFace, WorldUiPanel, WorldUiQuad,
};
use fret_render::Rect;

#[test]
fn panel_occlusion_projection_agrees_with_fresh_pick_and_preserves_capture() {
    use WorldPointerTarget::{Panel, Scene};

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.node_mut(root)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 100.0, 80.0))
        .unwrap();
    let panel = WorldUiPanel {
        id: (),
        quad: WorldUiQuad {
            origin: [0.0; 3],
            right: [1.0, 0.0, 0.0],
            down: [0.0, -1.0, 0.0],
            width_px: 100.0,
            height_px: 80.0,
            pixels_per_unit: 100.0,
        },
        cull: Some(WorldUiFace::Back),
    };
    let ray = Ray3 {
        origin: [0.0, 0.0, 4.0],
        dir: [0.0, 0.0, -2.0],
    };
    let mut router = WorldPointerRouter::new(PointerId::Mouse, 3);
    let route = |tree: &mut UiTree, router: &mut WorldPointerRouter<()>, phase, ray, depth| {
        router.route(phase, [0.0; 2], ray, depth, &[panel], |target, event| {
            target == Panel(())
                && tree
                    .dispatch_surface_pointer(root, event, Default::default())
                    .consumed
        })
    };
    let down = PointerPhase::Down(PointerButton::Primary);
    let up = PointerPhase::Up(PointerButton::Primary);
    assert!(panel.project_occlusion(&mut tree, root, ray, Some(2.0)));
    assert_eq!(tree.state_attr(root, "data-occluded"), Some("true"));
    assert!(!panel.project_occlusion(&mut tree, root, ray, Some(1.0)));
    assert_eq!(
        route(&mut tree, &mut router, down, ray, Some(2.0)),
        Some(Scene)
    );
    assert_eq!(
        route(&mut tree, &mut router, up, ray, Some(2.0)),
        Some(Scene)
    );
    assert!(panel.project_occlusion(&mut tree, root, ray, Some(f32::NAN)));
    assert_eq!(tree.state_attr(root, "data-occluded"), None);
    assert_eq!(
        route(&mut tree, &mut router, down, ray, Some(3.0)),
        Some(Panel(()))
    );

    assert!(panel.project_occlusion(&mut tree, root, ray, Some(1.0)));
    assert_eq!(
        route(&mut tree, &mut router, up, ray, Some(1.0)),
        Some(Panel(()))
    );
    assert!(tree.pointer_capture(PointerId::Ray(3)).is_none());
    let miss = Ray3 {
        origin: [1.0, 0.0, 4.0],
        ..ray
    };
    assert!(panel.project_occlusion(&mut tree, root, miss, Some(1.0)));
    assert_eq!(tree.state_attr(root, "data-occluded"), None);
    assert_eq!(
        route(&mut tree, &mut router, down, miss, Some(1.0)),
        Some(Scene)
    );
}

#[test]
fn pointer_verdict_uses_press_owner_through_a_scene_orbit() {
    use WorldPointerTarget::{Hud, Scene};

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.pointer_filter = PointerFilter::IgnoreSelf;
        }),
    );
    let hud = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.node_mut(root)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 100.0, 80.0))
        .unwrap();
    tree.node_mut(hud)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 50.0, 80.0))
        .unwrap();
    tree.set_click_action(hud, Some(ActionId(1)));
    let ray = Ray3 {
        origin: [0.0; 3],
        dir: [0.0, 0.0, -1.0],
    };
    let mut router = WorldPointerRouter::<()>::new(PointerId::Mouse, 3);
    let attempted_hud_events = std::cell::Cell::new(0);
    let route = |tree: &mut UiTree, router: &mut WorldPointerRouter<()>, phase, x| {
        router.route(phase, [x, 30.0], ray, None, &[], |target, event| {
            target == Hud && {
                if !matches!(event, InputEvent::PointerLeave { .. }) {
                    attempted_hud_events.set(attempted_hud_events.get() + 1);
                }
                tree.dispatch_surface_pointer(root, event, Default::default())
                    .consumed
            }
        })
    };
    let motion = PointerPhase::Move([0.0; 2]);
    assert_eq!(router.pointer_verdict(), PointerVerdict::PassThrough);
    assert_eq!(route(&mut tree, &mut router, motion, 25.0), Some(Hud));
    assert_eq!(router.pointer_verdict(), PointerVerdict::HoverPassive);
    assert!(tree.pseudo_state(hud).contains(PseudoState::HOVERED));
    assert_eq!(
        route(
            &mut tree,
            &mut router,
            PointerPhase::Down(PointerButton::Secondary),
            75.0
        ),
        Some(Scene)
    );
    assert_eq!(router.pointer_verdict(), PointerVerdict::PassThrough);
    let fresh_hud_events = attempted_hud_events.get();
    assert_eq!(route(&mut tree, &mut router, motion, 25.0), Some(Scene));
    assert!(
        !tree
            .pseudo_state(hud)
            .intersects(PseudoState::HOVERED | PseudoState::ACTIVE)
    );
    assert_eq!(
        route(
            &mut tree,
            &mut router,
            PointerPhase::Up(PointerButton::Secondary),
            25.0
        ),
        Some(Scene)
    );
    assert_eq!(attempted_hud_events.get(), fresh_hud_events);
    assert!(tree.drain_actions().next().is_none());
    assert_eq!(router.pointer_verdict(), PointerVerdict::PassThrough);
    assert_eq!(
        route(
            &mut tree,
            &mut router,
            PointerPhase::Down(PointerButton::Primary),
            25.0
        ),
        Some(Hud)
    );
    assert_eq!(
        router.pointer_verdict(),
        PointerVerdict::CapturedInteractive
    );
    assert_eq!(route(&mut tree, &mut router, motion, 75.0), Some(Hud));
    assert_eq!(
        router.pointer_verdict(),
        PointerVerdict::CapturedInteractive
    );
    assert_eq!(
        route(
            &mut tree,
            &mut router,
            PointerPhase::Up(PointerButton::Primary),
            75.0
        ),
        Some(Hud)
    );
    assert_ne!(
        router.pointer_verdict(),
        PointerVerdict::CapturedInteractive
    );
}

#[test]
fn physical_scroll_ends_on_each_visited_panel_without_ending_another_device() {
    use WorldPointerTarget::{Hud, Panel, Scene};

    let panels = [-1.0, 1.0].map(|x| WorldUiPanel {
        id: if x < 0.0 { 1 } else { 2 },
        quad: WorldUiQuad {
            origin: [x, 0.0, 0.0],
            right: [1.0, 0.0, 0.0],
            down: [0.0, -1.0, 0.0],
            width_px: 100.0,
            height_px: 100.0,
            pixels_per_unit: 100.0,
        },
        cull: None,
    });
    let source = |device| ScrollSourceId {
        device: InputDeviceId(device),
        pointer: PointerId::Mouse,
        sequence: PhysicalSequenceId(1),
    };
    let first = source(1);
    let second = source(2);
    let mut router = WorldPointerRouter::new(PointerId::Mouse, 7);
    let mut events = Vec::new();
    let mut route = |source, phase, x, time_ns| {
        router.route_scroll_sample(
            ScrollSample {
                source,
                phase,
                time_ns,
                point: [30.0; 2],
                delta: [0.0, 10.0],
            },
            Modifiers::default(),
            Ray3 {
                origin: [x, 0.0, 2.0],
                dir: [0.0, 0.0, -1.0],
            },
            None,
            &panels,
            |target, event, sample| {
                let sample = sample.unwrap();
                assert_eq!(sample.source, source);
                assert_eq!(sample.time_ns, time_ns);
                if matches!(target, Panel(_)) {
                    assert_eq!(event.pointer_id(), Some(PointerId::Ray(7)));
                    assert_eq!(sample.point, [50.0; 2]);
                }
                events.push((target, sample));
                matches!(target, Panel(_))
            },
        )
    };
    assert_eq!(route(first, ScrollPhase::Started, -1.0, 1), Some(Panel(1)));
    assert_eq!(route(second, ScrollPhase::Started, 1.0, 2), Some(Panel(2)));
    assert_eq!(route(first, ScrollPhase::Moved, 1.0, 3), Some(Panel(2)));
    assert_eq!(route(first, ScrollPhase::Ended, 3.0, 4), Some(Scene));
    assert_eq!(route(first, ScrollPhase::Moved, -1.0, 5), Some(Panel(1)));
    assert_eq!(route(first, ScrollPhase::Ended, 3.0, 6), Some(Scene));
    for time_ns in [4, 6] {
        for target in [Hud, Panel(1), Panel(2)] {
            assert_eq!(
                events
                    .iter()
                    .filter(|&&(recipient, sample)| {
                        recipient == target
                            && sample.source == first
                            && sample.phase == ScrollPhase::Ended
                            && sample.time_ns == time_ns
                    })
                    .count(),
                1
            );
        }
    }
    assert!(
        events
            .iter()
            .all(|&(_, sample)| sample.source != second || sample.phase == ScrollPhase::Started)
    );
    let mut cancelled = Vec::new();
    router.cancel_scroll_samples(None, 7, |target, sample| {
        assert_eq!(sample.source, second);
        assert_eq!(sample.phase, ScrollPhase::Cancelled);
        cancelled.push(target);
    });
    assert_eq!(cancelled, [Hud, Panel(2)]);
}

#[test]
fn alpha_mask_passes_transparent_hud_clicks_and_panel_rays_to_scene() {
    use WorldPointerTarget::{Hud, Panel, Scene};

    let mask = AlphaHitMask::from_alpha8(4, 1, &[255, 0, 255, 0], 128).unwrap();
    let atlas_region = UvRect {
        u0: 0.25,
        v0: 0.0,
        u1: 0.75,
        v1: 1.0,
    };
    let bounds = Rect::new(0.0, 0.0, 80.0, 80.0);
    for world in [false, true] {
        let mut tree = UiTree::new();
        let sprite = tree.spawn(
            NodeKind::Sprite {
                texture: TextureId(1),
                uv: atlas_region,
                nine_slice: None,
            },
            NodeStyle::default(),
        );
        tree.node_mut(sprite).unwrap().set_bounds(bounds).unwrap();
        tree.set_click_action(sprite, Some(ActionId(1)));
        let filter = AlphaMaskHitFilter::new(sprite, &mask).with_uv(|point| {
            map_sprite_local_to_uv(
                point,
                bounds,
                atlas_region,
                TextureFit::Fill,
                [4.0, 1.0],
                Default::default(),
                false,
            )
        });
        let options = DispatchOptions {
            hit_filter: Some(&filter),
            ..Default::default()
        };
        let mapping = SurfaceMapping::new(
            [160.0; 2],
            Rect::new(0.0, 0.0, 160.0, 160.0),
            2.0,
            2.0,
            [0.0; 4],
        );
        let panels = [WorldUiPanel {
            id: (),
            quad: WorldUiQuad {
                origin: [0.0; 3],
                right: [1.0, 0.0, 0.0],
                down: [0.0, -1.0, 0.0],
                width_px: 80.0,
                height_px: 80.0,
                pixels_per_unit: 80.0,
            },
            cull: None,
        }];
        let mut router = WorldPointerRouter::new(PointerId::Mouse, 1);
        let sprite_target = if world { Panel(()) } else { Hud };
        for (x, expected) in [(20.0, Scene), (60.0, sprite_target)] {
            let ray = Ray3 {
                origin: [(x - 40.0) / 80.0, 0.0, 1.0],
                dir: [0.0, 0.0, -1.0],
            };
            for phase in [
                PointerPhase::Down(PointerButton::Primary),
                PointerPhase::Up(PointerButton::Primary),
            ] {
                assert_eq!(
                    router.route(
                        phase,
                        [2.0 * x, 80.0],
                        ray,
                        None,
                        if world { &panels } else { &[] },
                        |target, event| match target {
                            Hud if !world =>
                                tree.dispatch_mapped_surface_pointer(
                                    sprite, mapping, event, options
                                )
                                .consumed,
                            Panel(()) =>
                                tree.dispatch_surface_pointer(sprite, event, options)
                                    .consumed,
                            _ => false,
                        }
                    ),
                    Some(expected),
                );
            }
            let clicks = tree
                .drain_actions()
                .filter(|action| {
                    matches!(
                        action,
                        UiAction::Trigger {
                            action: ActionId(1),
                            ..
                        }
                    )
                })
                .count();
            assert_eq!(clicks, usize::from(expected == sprite_target));
        }
    }
}
