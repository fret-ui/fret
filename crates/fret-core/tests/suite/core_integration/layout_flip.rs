use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use allocation_counter::measure;
use fret_core::{
    NodeId, NodeKind, NodeStyle, Transform2d, UiTree,
    behaviors::{Curve, TransitionSpec},
    layout::{LayoutPass, Length, Position, ViewportMetrics},
    observe::{CoreFrameStats, UiObserver},
};
use fret_render::DrawList;

fn layout(tree: &mut UiTree) {
    tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 300.0])));
}

fn place(tree: &mut UiTree, node: NodeId, [x, y, w, h]: [f32; 4]) {
    tree.node_mut(node)
        .unwrap()
        .edit_style(|style| {
            style.position = Position::Absolute;
            style.inset.left = Some(Length::Px(x));
            style.inset.top = Length::Px(y);
            style.width = Length::Px(w);
            style.height = Length::Px(h);
        })
        .unwrap();
}

fn displayed(tree: &UiTree, node: NodeId) -> [f32; 4] {
    let rect = tree.visual_bounds(node).unwrap();
    [rect.x, rect.y, rect.width, rect.height]
}

fn displayed_corners(tree: &UiTree, node: NodeId) -> [[f32; 2]; 3] {
    let bounds = tree.local_bounds(node).unwrap();
    let transform = tree.world_affine(node).unwrap();
    [[0.0, 0.0], [bounds.width, 0.0], [0.0, bounds.height]].map(|point| transform.point(point))
}

#[test]
fn a_rotated_flip_preserves_corners_and_tangents_across_nonuniform_resizes() {
    for curve in [
        Curve::Linear,
        Curve::Spring {
            response: 0.4,
            damping: 0.8,
        },
    ] {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let node = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        tree.node_mut(node)
            .unwrap()
            .set_transform(Transform2d {
                rotation: std::f32::consts::FRAC_PI_2,
                ..Default::default()
            })
            .unwrap();
        place(&mut tree, node, [30.0, 60.0, 20.0, 20.0]);
        layout(&mut tree);
        tree.set_layout_transition(
            node,
            Some(TransitionSpec {
                duration: 0.4,
                curve,
            }),
        );

        let original = displayed_corners(&tree, node);
        place(&mut tree, node, [100.0, 40.0, 40.0, 20.0]);
        layout(&mut tree);
        for (before, after) in original
            .into_iter()
            .flatten()
            .zip(displayed_corners(&tree, node).into_iter().flatten())
        {
            assert!((before - after).abs() < 0.0001, "{before} -> {after}");
        }

        let dt = 0.0002;
        assert!(tree.tick_animations(0.08));
        let before = displayed_corners(&tree, node);
        assert!(tree.tick_animations(dt));
        let interrupted = displayed_corners(&tree, node);
        place(&mut tree, node, [80.0, 90.0, 24.0, 58.0]);
        layout(&mut tree);
        let rebased = displayed_corners(&tree, node);
        assert!(tree.tick_animations(dt));
        let after = displayed_corners(&tree, node);
        for (((before, interrupted), rebased), after) in before
            .into_iter()
            .flatten()
            .zip(interrupted.into_iter().flatten())
            .zip(rebased.into_iter().flatten())
            .zip(after.into_iter().flatten())
        {
            assert!((interrupted - rebased).abs() < 0.0001);
            let incoming = (interrupted - before) / dt;
            let outgoing = (after - rebased) / dt;
            assert!(
                (incoming - outgoing).abs() < 5.0,
                "{curve:?}: {incoming} -> {outgoing}"
            );
        }
    }
}

#[test]
fn retarget_preserves_displayed_position_and_velocity_under_an_affine_parent() {
    for curve in [
        Curve::Spring {
            response: 0.4,
            damping: 0.8,
        },
        Curve::Linear,
        Curve::CubicBezier(0.0, 0.0, 0.58, 1.0),
    ] {
        for rotation in [0.0, 0.35] {
            let mut tree = UiTree::new();
            let root = tree.spawn(NodeKind::Box, NodeStyle::default());
            let node = tree
                .spawn_child(root, NodeKind::Box, NodeStyle::default())
                .unwrap();
            tree.node_mut(root)
                .unwrap()
                .set_transform(Transform2d {
                    scale: [1.5, 1.5],
                    translate: [40.0, 20.0],
                    rotation,
                    ..Transform2d::default()
                })
                .unwrap();
            place(&mut tree, node, [20.0, 20.0, 30.0, 40.0]);
            layout(&mut tree);
            tree.set_layout_transition(
                node,
                Some(TransitionSpec {
                    duration: 0.4,
                    curve,
                }),
            );
            place(&mut tree, node, [100.0, 80.0, 70.0, 55.0]);
            layout(&mut tree);
            assert!(tree.tick_animations(0.08));

            let dt = 0.0002;
            let before = displayed(&tree, node);
            assert!(tree.tick_animations(dt));
            let at_retarget = displayed(&tree, node);
            let initial = tree.flip_state(node).unwrap();
            place(&mut tree, node, [35.0, 25.0, 22.0, 30.0]);
            layout(&mut tree);
            let rebased = displayed(&tree, node);
            let resumed = tree.flip_state(node).unwrap();
            assert_eq!(resumed.velocity, initial.velocity);
            for (old, new) in [
                initial.bounds.x,
                initial.bounds.y,
                initial.bounds.width,
                initial.bounds.height,
            ]
            .into_iter()
            .zip([
                resumed.bounds.x,
                resumed.bounds.y,
                resumed.bounds.width,
                resumed.bounds.height,
            ]) {
                assert!((old - new).abs() < 0.0001);
            }
            assert!(tree.tick_animations(dt));
            let after = displayed(&tree, node);
            for i in 0..4 {
                assert!((rebased[i] - at_retarget[i]).abs() < 0.0001);
                let incoming = (at_retarget[i] - before[i]) / dt;
                let outgoing = (after[i] - rebased[i]) / dt;
                assert!(incoming.abs() > 10.0, "channel {i} must be moving");
                assert!(
                    (incoming - outgoing).abs() < 8.0,
                    "{curve:?}, rotation {rotation}, channel {i}: {incoming} -> {outgoing}"
                );
            }
        }
    }
}

#[derive(Default)]
struct LayoutPasses(AtomicUsize);

impl UiObserver for LayoutPasses {
    fn on_frame(&self, stats: CoreFrameStats) {
        self.0.store(stats.layout_passes, Ordering::Relaxed);
    }
}

#[test]
fn nine_flips_move_and_complete_without_warmed_allocations_or_layout() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let nodes = [(); 9].map(|_| {
        tree.spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap()
    });
    for &node in &nodes {
        tree.set_layout_transition(
            node,
            Some(TransitionSpec {
                duration: 0.5,
                curve: Curve::Linear,
            }),
        );
        place(&mut tree, node, [0.0, 0.0, 10.0, 10.0]);
    }
    layout(&mut tree);
    let observer = Arc::new(LayoutPasses::default());
    tree.set_observer(Some(observer.clone()));
    let draw = DrawList::default();

    let start = |tree: &mut UiTree, x| {
        for &node in &nodes {
            place(tree, node, [x, 0.0, 10.0, 10.0]);
        }
        layout(tree);
        tree.observe_frame(&draw);
        assert_eq!(observer.0.load(Ordering::Relaxed), 1);
        tree.clear_dirty();
    };
    start(&mut tree, 40.0);
    for dt in [0.25, 0.25] {
        assert!(tree.tick_animations(dt));
        layout(&mut tree);
        tree.observe_frame(&draw);
        tree.clear_dirty();
    }

    start(&mut tree, 80.0);
    for x in [60.0, 80.0] {
        let stats = measure(|| {
            assert!(tree.tick_animations(0.25));
            layout(&mut tree);
            tree.observe_frame(&draw);
            tree.clear_dirty();
        });
        assert_eq!(observer.0.load(Ordering::Relaxed), 0);
        for &node in &nodes {
            assert_eq!(tree.visual_bounds(node).unwrap().x, x);
            assert_eq!(tree.bounds(node).unwrap().x, 80.0);
        }
        assert_eq!(stats.count_total, 0, "FLIP sample at {x}: {stats:?}");
    }
    assert!(!tree.has_active_animations());
}

#[test]
fn scroll_into_view_targets_resting_layout_during_active_flip() {
    use fret_core::layout::Overflow;

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(100.0);
            s.height = Length::Px(40.0);
            s.overflow_x = Overflow::Scroll;
        }),
    );
    let content = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(400.0);
                s.height = Length::Px(40.0);
            }),
        )
        .unwrap();
    let item = tree
        .spawn_child(content, NodeKind::Box, NodeStyle::default())
        .unwrap();
    place(&mut tree, item, [120.0, 0.0, 80.0, 40.0]);
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 40.0])));
    tree.set_layout_transition(
        item,
        Some(TransitionSpec {
            duration: 0.4,
            curve: Curve::Linear,
        }),
    );

    // Move item further right so a FLIP starts from x=120 toward resting x=300.
    place(&mut tree, item, [300.0, 0.0, 80.0, 40.0]);
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 40.0])));
    assert!(tree.flip_state(item).is_some());
    assert!((tree.visual_bounds(item).unwrap().x - 120.0).abs() < 0.01);

    // Revealing while FLIP is mid-flight must scroll to the resting box (300..380 -> scroll 280).
    assert!(tree.scroll_into_view(root, item));
    assert!((tree.scroll_offset(root)[0] - 280.0).abs() < 0.01);

    // Once FLIP settles, the revealed item lands cleanly inside the [0..100] viewport.
    assert!(tree.tick_animations(0.4));
    assert!(tree.flip_state(item).is_none());
    let settled = tree.visual_bounds(item).unwrap();
    assert!((settled.x - 20.0).abs() < 0.01, "{settled:?}");
    assert!((settled.width - 80.0).abs() < 0.01, "{settled:?}");
}

#[test]
fn deferred_first_layout_feedback_suppresses_provisional_flip_then_allows_subsequent_flip() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let node = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.set_layout_transition(
        node,
        Some(TransitionSpec {
            duration: 0.3,
            curve: Curve::Linear,
        }),
    );

    // Coupled initial layout + container-query feedback pass before first paint must not FLIP.
    tree.with_deferred_pointer_hover(|tree| {
        place(tree, node, [10.0, 10.0, 120.0, 30.0]);
        layout(tree);
        assert!(tree.flip_state(node).is_none());
        place(tree, node, [10.0, 10.0, 90.0, 30.0]);
        layout(tree);
        assert!(tree.flip_state(node).is_none());
    });
    assert!(tree.flip_state(node).is_none());
    assert_eq!(displayed(&tree, node), [10.0, 10.0, 90.0, 30.0]);

    // Subsequent layout changes after the initial settle must FLIP normally.
    tree.with_deferred_pointer_hover(|tree| {
        place(tree, node, [50.0, 10.0, 90.0, 30.0]);
        layout(tree);
    });
    assert!(tree.flip_state(node).is_some());
    assert_eq!(displayed(&tree, node), [10.0, 10.0, 90.0, 30.0]);
}

#[test]
fn direction_flip_retires_active_flip_and_snaps_mirrored_layout() {
    use fret_core::layout::{Direction, FlexDirection};

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(200.0);
            s.height = Length::Px(40.0);
            s.flex_direction = FlexDirection::Row;
        }),
    );
    let first = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(60.0);
                s.height = Length::Px(40.0);
            }),
        )
        .unwrap();
    let second = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(80.0);
                s.height = Length::Px(40.0);
            }),
        )
        .unwrap();
    for id in [first, second] {
        tree.set_layout_transition(
            id,
            Some(TransitionSpec {
                duration: 0.4,
                curve: Curve::Linear,
            }),
        );
    }

    let metrics = ViewportMetrics::new([200.0, 40.0]);
    tree.layout(LayoutPass::new(metrics).with_direction(Direction::Ltr));
    assert_eq!(tree.bounds(first).unwrap().x, 0.0);
    assert_eq!(tree.bounds(second).unwrap().x, 60.0);

    // Start an active FLIP in LTR first.
    tree.node_mut(first)
        .unwrap()
        .edit_style(|s| s.width = Length::Px(40.0))
        .unwrap();
    tree.layout(LayoutPass::new(metrics).with_direction(Direction::Ltr));
    assert!(tree.flip_state(first).is_some());
    assert!(tree.flip_state(second).is_some());

    // Flipping layout direction to RTL must retire active FLIPs and snap directly to RTL boxes.
    tree.layout(LayoutPass::new(metrics).with_direction(Direction::Rtl));
    assert!(tree.flip_state(first).is_none());
    assert!(tree.flip_state(second).is_none());
    assert_eq!(
        tree.visual_bounds(first).unwrap().x,
        tree.bounds(first).unwrap().x
    );
    assert_eq!(
        tree.visual_bounds(second).unwrap().x,
        tree.bounds(second).unwrap().x
    );
}
