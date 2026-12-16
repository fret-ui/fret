use super::*;

fn snap() -> SnapConfig {
    SnapConfig {
        snap_enabled: true,
        ..Default::default()
    }
}

#[test]
fn b08_axial_matches_stable_brute_force_including_ties() {
    let mut seed = 17_u32;
    let mut random = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        ((seed >> 16) % 801) as f32 - 400.0
    };
    let mut index = AnchorIndex::default();
    let mut nodes = Vec::new();
    for id in 0..256 {
        let rect = Rect::new(
            random(),
            random(),
            random().abs() + 1.0,
            random().abs() + 1.0,
        );
        nodes.push((GraphNodeId(id), rect));
        index.update(GraphNodeId(id), None, rect);
    }
    for zoom in [0.1, 1.0, 4.0, 16.0] {
        for _ in 0..128 {
            let rect = Rect::new(random(), random(), 60.0, 40.0);
            for axis in 0..2 {
                let moving = anchors(rect, axis);
                let skip = |id: GraphNodeId| id.0.is_multiple_of(5);
                let mut expected = None::<Match>;
                for &(node, fixed_rect) in &nodes {
                    if skip(node) {
                        continue;
                    }
                    for (slot, from) in moving.into_iter().enumerate() {
                        for (fixed, to) in anchors(fixed_rect, axis).into_iter().enumerate() {
                            let offset = to - from;
                            if (slot == 1) == (fixed == 1)
                                && f64::from(offset.abs()) <= 5.0 / zoom
                                && expected.is_none_or(|old| offset.abs() < old.offset.abs())
                            {
                                expected = Some(Match {
                                    offset,
                                    node,
                                    moving: slot,
                                    fixed,
                                });
                            }
                        }
                    }
                }
                assert_eq!(
                    index.nearest(axis, moving.into_iter().enumerate(), snap(), zoom, skip),
                    expected
                );
            }
        }
    }
    let mut index = AnchorIndex::default();
    for (id, x) in [(2, 99.0), (1, 101.0)] {
        index.update(GraphNodeId(id), None, Rect::new(x, 0.0, 50.0, 50.0));
    }
    assert_eq!(
        index
            .nearest(0, [(0, 100.0)], snap(), 1.0, |_| false)
            .unwrap()
            .node,
        GraphNodeId(1)
    );
}

#[test]
fn b09_only_local_bands_visit_candidates_at_all_scales() {
    let mut index = AnchorIndex::default();
    for n in 1..=100_000 {
        let pos = n as f32 * 128.0;
        index.update(GraphNodeId(n), None, Rect::new(pos, pos, 40.0, 40.0));
        if [1_000, 10_000, 100_000].contains(&n) {
            for axis in 0..2 {
                let mut visits = 0;
                let result = index.nearest(
                    axis,
                    [(0, 129.0), (1, 149.0), (2, 169.0)],
                    snap(),
                    1.0,
                    |_| {
                        visits += 1;
                        false
                    },
                );
                assert_eq!(result.unwrap().node, GraphNodeId(1));
                assert_eq!(visits, 3);
            }
        }
    }
}

#[test]
fn coaxial_anchors_only_visit_the_lowest_eligible_id_per_kind() {
    let mut index = AnchorIndex::default();
    for id in (1..=100_000).rev() {
        index.update(
            GraphNodeId(id),
            None,
            Rect::new(128.0, id as f32, 40.0, 40.0),
        );
    }
    let mut visits = 0;
    let result = index.nearest(0, [(0, 129.0), (1, 149.0), (2, 169.0)], snap(), 1.0, |id| {
        visits += 1;
        id.0 == 1
    });
    assert_eq!(result.unwrap().node, GraphNodeId(2));
    assert_eq!(visits, 6);
}

#[test]
fn resize_rounds_once_and_preserves_each_opposite_edge() {
    let index = AnchorIndex::default();
    let snapshot = GraphSnapshot::default();
    for base in [16_777_216.0, -16_777_216.0, 99.375] {
        let before = Rect::new(base, base, 60.0, 40.0);
        let baseline = ResizeBaseline {
            target: ResizeTarget::Node(GraphNodeId(1)),
            before,
            limit: Some(Rect::new(base - 32.0, base - 32.0, 128.0, 128.0)),
            children: None,
            padding: 0.0,
        };
        for handle in ResizeHandle::ALL {
            let (after, _) = baseline
                .resized(
                    handle,
                    [5.125; 2],
                    SnapConfig::default(),
                    1.0,
                    &index,
                    &snapshot,
                )
                .unwrap();
            assert_ne!(before, after);
            for (axis, edge) in handle.axes().into_iter().enumerate() {
                let edges = |r: Rect| {
                    let start = f64::from([r.x, r.y][axis]);
                    [start, start + f64::from([r.width, r.height][axis])]
                };
                if edge != 0 {
                    assert_eq!(edges(before)[0], edges(after)[0]);
                }
                if edge != 2 {
                    assert_eq!(edges(before)[1], edges(after)[1]);
                }
            }
        }
        if base.abs() > 1e6 {
            let (after, guides) = baseline
                .resized(
                    ResizeHandle::TopLeft,
                    [0.1; 2],
                    SnapConfig::default(),
                    1.0,
                    &index,
                    &snapshot,
                )
                .unwrap();
            assert_eq!(after, before);
            assert!(guides.is_empty());
        }
    }
}
