//! Integration coverage for cylindrical world UI geometry and pointer routing.

use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, TAU};

use fret_core::input::{
    CylinderFacing, InputEvent, PointerButton, PointerId, PointerPhase, PointerVerdict, Ray3,
    WorldPointerRouter, WorldPointerTarget, WorldUiCylinder, WorldUiFace, WorldUiGeometry,
    WorldUiHit, WorldUiPanel, WorldUiQuad, WorldUiSurface, ray_depth_occluded,
};
use fret_core::{NodeKind, NodeStyle, UiTree};

const ORIGIN: [f32; 3] = [0.0; 3];
const UP: [f32; 3] = [0.0, 1.0, 0.0];
const FORWARD: [f32; 3] = [0.0, 0.0, 1.0];
const RADIUS: f32 = 2.0;
const HEIGHT: f32 = 2.0;
const WIDTH_PX: f32 = 800.0;
const HEIGHT_PX: f32 = 400.0;
const OUTSIDE: [f32; 3] = [0.0, 0.0, 2.0 * RADIUS];
const MOVE: PointerPhase = PointerPhase::Move([0.0; 2]);
const DOWN: PointerPhase = PointerPhase::Down(PointerButton::Primary);
const UP_EVENT: PointerPhase = PointerPhase::Up(PointerButton::Primary);

fn cylinder(facing: CylinderFacing, arc: f32) -> WorldUiCylinder {
    WorldUiCylinder::new(
        ORIGIN, UP, FORWARD, RADIUS, arc, HEIGHT, WIDTH_PX, HEIGHT_PX, facing,
    )
    .unwrap()
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3).map(|i| a[i] * b[i]).sum()
}

fn cross([ax, ay, az]: [f32; 3], [bx, by, bz]: [f32; 3]) -> [f32; 3] {
    [ay * bz - az * by, az * bx - ax * bz, ax * by - ay * bx]
}

fn ray_to(origin: [f32; 3], point: [f32; 3]) -> Ray3 {
    Ray3 {
        origin,
        dir: sub(point, origin),
    }
}

fn outside_ray(horizontal: f32, vertical: f32) -> Ray3 {
    Ray3 {
        origin: OUTSIDE,
        dir: [-horizontal, vertical, -1.0],
    }
}

fn near(actual: f32, expected: f32, tolerance: f32) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} differs from {expected} by more than {tolerance}"
    );
}

fn front_pick(cylinder: &WorldUiCylinder, ray: Ray3) -> WorldUiHit {
    let hit = cylinder.pick(ray, Some(WorldUiFace::Back)).unwrap();
    assert!(hit.front_facing);
    hit
}

#[test]
fn both_faces_follow_the_viewers_horizontal_and_vertical_axes() {
    for (facing, viewer, viewer_right) in [
        (CylinderFacing::Inward, ORIGIN, 1.0),
        (CylinderFacing::Outward, OUTSIDE, -1.0),
    ] {
        let cylinder = cylinder(facing, FRAC_PI_2);
        let mut last_y = f32::NEG_INFINITY;
        for row in 0..=8 {
            let v = row as f32 / 8.0;
            let y = (0.5 - v) * HEIGHT;
            let mut last_x = f32::NEG_INFINITY;
            for col in 0..=8 {
                let u = col as f32 / 8.0;
                let angle = viewer_right * (2.0 * u - 1.0) * FRAC_PI_4;
                let point = [RADIUS * angle.sin(), y, RADIUS * angle.cos()];
                let hit = front_pick(&cylinder, ray_to(viewer, point));
                near(hit.x, u * WIDTH_PX, 1e-3);
                near(hit.y, v * HEIGHT_PX, 1e-3);
                near(hit.distance, 1.0, 1e-6);
                assert!(hit.x > last_x);
                last_x = hit.x;
                if col == 4 {
                    assert!(hit.y > last_y);
                    last_y = hit.y;
                }
            }
        }
    }
}

#[test]
fn inward_pick_skips_the_near_back_face_or_a_near_hit_outside_the_height() {
    let cylinder = cylinder(CylinderFacing::Inward, TAU);
    let ray = Ray3 {
        origin: OUTSIDE,
        dir: [0.0, 0.0, -2.0],
    };
    let near_hit = cylinder.pick(ray, None).unwrap();
    assert_eq!(near_hit.distance, 1.0);
    assert_eq!(near_hit.x, WIDTH_PX / 2.0);
    assert!(!near_hit.front_facing);
    assert_eq!(cylinder.pick(ray, Some(WorldUiFace::Front)), Some(near_hit));
    let far_hit = front_pick(&cylinder, ray);
    assert_eq!(far_hit.distance, 3.0);
    assert_eq!(far_hit.x, WIDTH_PX);

    let above = Ray3 {
        origin: [0.0, 3.0, OUTSIDE[2]],
        dir: [0.0, -0.5, -1.0],
    };
    let hit = cylinder.pick(above, None).unwrap();
    assert_eq!(hit.distance, 6.0);
    assert_eq!(hit.y, HEIGHT_PX / 2.0);
    assert!(hit.front_facing);
}

#[test]
fn inverse_projection_round_trips_on_a_tilted_and_rotated_axis() {
    let origin = [3.0, -4.0, 5.0];
    for (facing, viewer) in [
        (CylinderFacing::Inward, origin),
        (
            CylinderFacing::Outward,
            [origin[0] + 2.0 * RADIUS, origin[1], origin[2]],
        ),
    ] {
        let cylinder = WorldUiCylinder::new(
            origin,
            [0.0, 3.0, 4.0],
            [2.0, 3.0, 4.0],
            RADIUS,
            FRAC_PI_2,
            HEIGHT,
            WIDTH_PX,
            HEIGHT_PX,
            facing,
        )
        .unwrap();
        assert_eq!(cylinder.origin(), origin);
        assert_eq!(cylinder.axis_up(), [0.0, 0.6, 0.8]);
        assert_eq!(cylinder.forward(), [1.0, 0.0, 0.0]);
        for (u, v) in [
            (0.0, 0.0),
            (0.0, 1.0),
            (1.0, 0.0),
            (1.0, 1.0),
            (0.5, 0.5),
            (0.23, 0.71),
        ] {
            let (x, y) = (u * WIDTH_PX, v * HEIGHT_PX);
            let (point, normal) = cylinder.surface_point_and_normal(x, y).unwrap();
            let ray = ray_to(viewer, point);
            let hit = front_pick(&cylinder, ray);
            near(hit.x, x, 1e-3);
            near(hit.y, y, 1e-3);
            near(dot(normal, normal), 1.0, 1e-6);
            near(dot(normal, cylinder.axis_up()), 0.0, 1e-6);
            near(
                dot(sub(point, origin), cylinder.axis_up()),
                (0.5 - v) * HEIGHT,
                1e-6,
            );
            assert!(dot(normal, ray.dir) < 0.0);
        }
    }
}

#[test]
fn grazing_hits_keep_depth_and_facing_with_an_unnormalized_ray() {
    let cylinder = cylinder(CylinderFacing::Outward, TAU);
    let x = RADIUS - f32::EPSILON;
    let grazing = Ray3 {
        origin: [x, 0.0, 4.0],
        dir: [0.0, 0.0, -0.125],
    };
    let chord = (f64::from(RADIUS).powi(2) - f64::from(x).powi(2)).sqrt();
    let hit = front_pick(&cylinder, grazing);
    near(hit.distance, ((4.0 - chord) / 0.125) as f32, 1e-6);
    let tangent = Ray3 {
        origin: [RADIUS, 0.0, 4.0],
        ..grazing
    };
    assert_eq!(cylinder.pick(tangent, None).unwrap().distance, 32.0);
    assert!(cylinder.pick(tangent, Some(WorldUiFace::Back)).is_none());
}

#[test]
fn mesh_grid_uses_logical_uvs_front_winding_and_reuses_buffers() {
    for facing in [CylinderFacing::Inward, CylinderFacing::Outward] {
        let cylinder = cylinder(facing, FRAC_PI_2);
        let mut positions = Vec::with_capacity(15);
        let mut uvs = Vec::with_capacity(15);
        let mut indices = Vec::with_capacity(48);
        let buffers = (positions.as_ptr(), uvs.as_ptr(), indices.as_ptr());
        for _ in 0..2 {
            assert!(cylinder.mesh_grid(4, 2, &mut positions, &mut uvs, &mut indices));
            assert_eq!((positions.len(), uvs.len(), indices.len()), (15, 15, 48));
            assert_eq!(
                (positions.as_ptr(), uvs.as_ptr(), indices.as_ptr()),
                buffers
            );
            for (i, (&point, &uv)) in positions.iter().zip(&uvs).enumerate() {
                assert_eq!(uv, [(i % 5) as f32 / 4.0, (i / 5) as f32 / 2.0]);
                let (expected, _) = cylinder
                    .surface_point_and_normal(uv[0] * WIDTH_PX, uv[1] * HEIGHT_PX)
                    .unwrap();
                assert_eq!(point, expected);
            }
            for triangle in indices.as_chunks::<3>().0 {
                let (a, b, c) = (
                    triangle[0] as usize,
                    triangle[1] as usize,
                    triangle[2] as usize,
                );
                let u = (uvs[a][0] + uvs[b][0] + uvs[c][0]) / 3.0;
                let (_, normal) = cylinder
                    .surface_point_and_normal(u * WIDTH_PX, HEIGHT_PX / 2.0)
                    .unwrap();
                let winding = cross(
                    sub(positions[b], positions[a]),
                    sub(positions[c], positions[a]),
                );
                assert!(dot(winding, normal) > 0.0);
            }
        }
        for (cols, rows) in [(0, 2), (4, 0), (255, 255), (u32::MAX, u32::MAX)] {
            assert!(!cylinder.mesh_grid(cols, rows, &mut positions, &mut uvs, &mut indices));
            assert_eq!((positions.len(), uvs.len(), indices.len()), (15, 15, 48));
        }
    }
}

#[test]
fn full_turn_mesh_duplicates_the_uv_seam() {
    let cylinder = cylinder(CylinderFacing::Outward, TAU);
    let (mut positions, mut uvs, mut indices) = (Vec::new(), Vec::new(), Vec::new());
    assert!(!cylinder.mesh_grid(1, 1, &mut positions, &mut uvs, &mut indices));
    assert!(cylinder.mesh_grid(8, 1, &mut positions, &mut uvs, &mut indices));
    for row in 0..=1 {
        let first = row * 9;
        assert_eq!(positions[first], positions[first + 8]);
        assert_eq!(uvs[first], [0.0, row as f32]);
        assert_eq!(uvs[first + 8], [1.0, row as f32]);
    }
}

#[test]
fn capture_extends_both_axes_and_crosses_the_silhouette_continuously() {
    let cylinder = cylinder(CylinderFacing::Outward, FRAC_PI_2);
    let tangent = 1.0 / 3.0_f32.sqrt();
    let mut last_x = 0.0;
    for horizontal in [
        0.0,
        0.5,
        0.55,
        0.57,
        tangent - 1e-7,
        tangent + 1e-7,
        0.6,
        0.8,
    ] {
        let ray = outside_ray(horizontal, 0.1);
        let hit = cylinder.project_capture(ray).unwrap();
        assert!(hit.x.is_finite() && hit.y.is_finite() && hit.distance.is_finite());
        assert!(hit.x > last_x);
        last_x = hit.x;
        if horizontal >= 0.55 {
            assert!(hit.x > WIDTH_PX);
            assert!(cylinder.pick(ray, None).is_none());
        }
        let opposite = cylinder
            .project_capture(outside_ray(-horizontal, 0.1))
            .unwrap();
        near(opposite.x + hit.x, WIDTH_PX, 1e-3);
        near(opposite.y, hit.y, 1e-3);
    }
    let before = cylinder
        .project_capture(outside_ray(tangent - 1e-7, 0.1))
        .unwrap();
    let after = cylinder
        .project_capture(outside_ray(tangent + 1e-7, 0.1))
        .unwrap();
    near(after.x, before.x, 1.0);
    near(after.y, before.y, 0.1);

    for (vertical, expected_y) in [(1.0, -200.0), (0.5, 0.0), (-0.5, HEIGHT_PX), (-1.0, 600.0)] {
        let ray = outside_ray(0.0, vertical);
        let hit = cylinder.project_capture(ray).unwrap();
        near(hit.x, WIDTH_PX / 2.0, 1e-3);
        near(hit.y, expected_y, 1e-3);
        assert_eq!(cylinder.pick(ray, None).is_some(), vertical.abs() <= 0.5);
    }
}

const FLAT: u8 = 1;
const CURVED: u8 = 2;

fn planar_panel(id: u8, depth: f32) -> WorldUiPanel<u8> {
    WorldUiPanel {
        id,
        quad: WorldUiQuad {
            origin: [0.0, 0.0, depth],
            right: [1.0, 0.0, 0.0],
            down: [0.0, -1.0, 0.0],
            width_px: 120.0,
            height_px: 80.0,
            pixels_per_unit: 10.0,
        },
        cull: Some(WorldUiFace::Back),
    }
}

fn curved_surface(id: u8, facing: CylinderFacing, arc: f32) -> WorldUiSurface<u8> {
    WorldUiSurface {
        id,
        geometry: cylinder(facing, arc).into(),
        cull: Some(WorldUiFace::Back),
    }
}

type RouteResult = (
    Option<WorldPointerTarget<u8>>,
    Vec<(WorldPointerTarget<u8>, InputEvent)>,
);

fn record_route(
    router: &mut WorldPointerRouter<u8>,
    surfaces: &[WorldUiSurface<u8>],
    phase: PointerPhase,
    ray: Ray3,
    depth: Option<f32>,
) -> RouteResult {
    use WorldPointerTarget::Hud;
    let mut events = Vec::new();
    let owner =
        router.dispatch_world_surfaces(phase, [6.0, 9.0], ray, depth, surfaces, |target, event| {
            events.push((target, event));
            target != Hud
        });
    (owner, events)
}

#[test]
fn mixed_surfaces_depth_order_and_transition_hover_between_targets() {
    use WorldPointerTarget::{Hud, Panel, Scene};
    let flat = planar_panel(FLAT, 0.0);
    let curved = curved_surface(CURVED, CylinderFacing::Outward, FRAC_PI_2);
    let surfaces = [flat.into(), curved];
    let center = outside_ray(0.0, 0.0);
    let planar_only = outside_ray(0.6, 0.0);
    assert_eq!(surfaces[0].geometry, WorldUiGeometry::from(flat.quad));
    assert_eq!(
        (
            surfaces[0].geometry.width_px(),
            surfaces[0].geometry.height_px()
        ),
        (120.0, 80.0)
    );
    assert_eq!(
        (curved.geometry.width_px(), curved.geometry.height_px()),
        (WIDTH_PX, HEIGHT_PX)
    );
    assert_eq!(surfaces[0].pick(center).unwrap().distance, 4.0);
    assert_eq!(curved.pick(center).unwrap().distance, 2.0);
    assert_eq!(curved.project_capture(center), curved.pick(center));
    assert!(curved.pick(planar_only).is_none());
    let mut router = WorldPointerRouter::new(PointerId::Mouse, 7);

    let (owner, events) = record_route(&mut router, &surfaces, MOVE, center, Some(3.0));
    assert_eq!(owner, Some(Panel(CURVED)));
    assert_eq!(router.pointer_verdict(), PointerVerdict::HoverPassive);
    assert!(matches!(
        events.as_slice(),
        [
            (
                Hud,
                InputEvent::PointerMove {
                    id: PointerId::Mouse,
                    ..
                }
            ),
            (
                Panel(CURVED),
                InputEvent::PointerMove {
                    id: PointerId::Ray(7),
                    ..
                }
            ),
        ]
    ));

    let (owner, events) = record_route(&mut router, &surfaces, MOVE, planar_only, None);
    assert_eq!(owner, Some(Panel(FLAT)));
    assert!(matches!(
        events.as_slice(),
        [
            (Hud, InputEvent::PointerMove { .. }),
            (Panel(FLAT), InputEvent::PointerMove { .. }),
            (
                Panel(CURVED),
                InputEvent::PointerLeave {
                    id: PointerId::Ray(7)
                }
            ),
        ]
    ));

    let (owner, events) = record_route(&mut router, &surfaces, MOVE, center, None);
    assert_eq!(owner, Some(Panel(CURVED)));
    assert!(matches!(
        events.last(),
        Some((Panel(FLAT), InputEvent::PointerLeave { .. }))
    ));

    let (owner, events) = record_route(&mut router, &surfaces, MOVE, center, Some(2.0));
    assert_eq!(owner, Some(Scene));
    assert_eq!(router.pointer_verdict(), PointerVerdict::PassThrough);
    assert!(matches!(
        events.as_slice(),
        [
            (Hud, InputEvent::PointerMove { .. }),
            (
                Scene,
                InputEvent::PointerMove {
                    id: PointerId::Mouse,
                    ..
                }
            ),
            (Panel(CURVED), InputEvent::PointerLeave { .. }),
        ]
    ));
}

#[test]
fn coincident_surfaces_keep_slice_order_when_earlier_surfaces_pass_through() {
    use WorldPointerTarget::{Hud, Panel};
    let surfaces: [_; 6] = std::array::from_fn(|index| {
        let id = index as u8;
        if id == 3 {
            curved_surface(id, CylinderFacing::Outward, FRAC_PI_2)
        } else {
            planar_panel(id, RADIUS).into()
        }
    });
    let mut router = WorldPointerRouter::new(PointerId::Mouse, 1);
    for _ in 0..2 {
        let mut offered = Vec::new();
        let owner = router.dispatch_world_surfaces(
            MOVE,
            [0.0; 2],
            outside_ray(0.0, 0.0),
            None,
            &surfaces,
            |target, _| {
                offered.push(target);
                target == Panel(5)
            },
        );
        assert_eq!(owner, Some(Panel(5)));
        assert_eq!(
            offered,
            [
                Hud,
                Panel(0),
                Panel(1),
                Panel(2),
                Panel(3),
                Panel(4),
                Panel(5)
            ]
        );
    }
}

#[test]
fn occlusion_projects_from_the_nearest_valid_ray_hit_and_clears_on_a_miss() {
    let curved = curved_surface(CURVED, CylinderFacing::Outward, FRAC_PI_2);
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let ray = Ray3 {
        origin: OUTSIDE,
        dir: [0.0, 0.0, -2.0],
    };
    let hit = curved.pick(ray).unwrap();
    assert_eq!(hit.distance, 1.0);
    assert!(ray_depth_occluded(hit.distance, Some(1.0)));
    assert!(ray_depth_occluded(hit.distance, Some(0.5)));
    for depth in [None, Some(-1.0), Some(2.0), Some(f32::NAN)] {
        assert!(!ray_depth_occluded(hit.distance, depth));
    }
    assert!(curved.project_occlusion(&mut tree, root, ray, Some(1.0)));
    assert_eq!(tree.state_attr(root, "data-occluded"), Some("true"));
    assert!(!curved.project_occlusion(&mut tree, root, ray, Some(0.5)));
    assert!(curved.project_occlusion(&mut tree, root, ray, Some(1.01)));
    assert_eq!(tree.state_attr(root, "data-occluded"), None);
    assert!(curved.project_occlusion(&mut tree, root, ray, Some(0.9)));
    assert!(curved.project_occlusion(&mut tree, root, outside_ray(0.6, 0.0), Some(0.9)));
    assert_eq!(tree.state_attr(root, "data-occluded"), None);

    let inward = curved_surface(CURVED, CylinderFacing::Inward, TAU);
    assert_eq!(inward.pick(ray).unwrap().distance, 3.0);
    // An occluder beyond the far front-face (t = 3.0) leaves the panel visible, while an
    // occluder between the culled near back-face (t = 1.0) and the far front-face occludes it.
    assert!(!inward.project_occlusion(&mut tree, root, ray, Some(3.5)));
    assert_eq!(tree.state_attr(root, "data-occluded"), None);
    assert!(inward.project_occlusion(&mut tree, root, ray, Some(2.0)));
    assert_eq!(tree.state_attr(root, "data-occluded"), Some("true"));
    assert!(!inward.project_occlusion(&mut tree, root, ray, Some(3.0)));
    assert_eq!(tree.state_attr(root, "data-occluded"), Some("true"));
}

#[test]
fn captured_drag_survives_arc_height_and_silhouette_misses_with_an_occluder() {
    use WorldPointerTarget::Panel;
    let surfaces = [
        planar_panel(FLAT, 0.0).into(),
        curved_surface(CURVED, CylinderFacing::Outward, FRAC_PI_2),
    ];
    let mut router = WorldPointerRouter::new(PointerId::Mouse, 7);
    let center = outside_ray(0.0, 0.0);
    assert_eq!(
        record_route(&mut router, &surfaces, DOWN, center, None).0,
        Some(Panel(CURVED))
    );
    assert_eq!(router.owner(), Some(Panel(CURVED)));
    assert_eq!(
        router.pointer_verdict(),
        PointerVerdict::CapturedInteractive
    );
    let mut last_x = WIDTH_PX / 2.0;
    for horizontal in [0.55, 0.57, 0.58, 0.7] {
        let ray = outside_ray(horizontal, -0.8);
        let (owner, events) = record_route(&mut router, &surfaces, MOVE, ray, Some(0.1));
        assert_eq!(owner, Some(Panel(CURVED)));
        let [
            (
                Panel(CURVED),
                InputEvent::PointerMove {
                    id: PointerId::Ray(7),
                    point,
                    delta,
                },
            ),
        ] = events.as_slice()
        else {
            panic!("expected captured motion, got {events:?}");
        };
        assert!(point[0] > WIDTH_PX && point[1] > HEIGHT_PX);
        assert!(point[0] > last_x);
        near(delta[0], point[0] - last_x, 1e-3);
        last_x = point[0];
    }
    let (owner, events) = record_route(
        &mut router,
        &surfaces,
        UP_EVENT,
        outside_ray(0.7, -0.8),
        Some(0.1),
    );
    assert_eq!(owner, Some(Panel(CURVED)));
    assert!(matches!(
        events.as_slice(),
        [(
            Panel(CURVED),
            InputEvent::PointerUp {
                id: PointerId::Ray(7),
                button: PointerButton::Primary,
                ..
            }
        ),]
    ));
    assert_eq!(router.owner(), None);
    assert_eq!(
        record_route(&mut router, &surfaces, MOVE, outside_ray(0.7, 0.0), None).0,
        Some(Panel(FLAT))
    );
}

#[test]
fn captured_inward_far_face_stays_continuous_through_the_seam_and_tangent() {
    use WorldPointerTarget::Panel;
    let surfaces = [curved_surface(CURVED, CylinderFacing::Inward, TAU)];
    let mut router = WorldPointerRouter::new(PointerId::Mouse, 7);
    let (owner, events) = record_route(&mut router, &surfaces, DOWN, outside_ray(0.0, 0.0), None);
    assert_eq!(owner, Some(Panel(CURVED)));
    let Some((_, InputEvent::PointerDown { point, .. })) = events.last() else {
        panic!("expected a press on the far face");
    };
    assert_eq!(point[0], WIDTH_PX);

    let tangent = 1.0 / 3.0_f32.sqrt();
    let mut last_x = WIDTH_PX;
    for horizontal in [0.05, 0.55, tangent - 1e-7, tangent + 1e-7, 0.6] {
        let (owner, events) = record_route(
            &mut router,
            &surfaces,
            MOVE,
            outside_ray(horizontal, 0.0),
            None,
        );
        assert_eq!(owner, Some(Panel(CURVED)));
        let [(_, InputEvent::PointerMove { point, delta, .. })] = events.as_slice() else {
            panic!("expected captured motion on the far face, got {events:?}");
        };
        assert!(point[0] > last_x);
        near(delta[0], point[0] - last_x, 1e-3);
        if horizontal == tangent + 1e-7 {
            assert!(delta[0] < 1.0);
        }
        last_x = point[0];
    }
    assert_eq!(
        record_route(
            &mut router,
            &surfaces,
            UP_EVENT,
            outside_ray(0.6, 0.0),
            None
        )
        .0,
        Some(Panel(CURVED))
    );
    assert_eq!(router.owner(), None);
}

#[test]
fn rejects_nonfinite_extents_degenerate_bases_and_unprojectable_rays() {
    let build = |origin, up, forward, [radius, arc, height, width_px, height_px]: [f32; 5]| {
        WorldUiCylinder::new(
            origin,
            up,
            forward,
            radius,
            arc,
            height,
            width_px,
            height_px,
            CylinderFacing::Inward,
        )
    };
    let extents = [RADIUS, FRAC_PI_2, HEIGHT, WIDTH_PX, HEIGHT_PX];
    for index in 0..extents.len() {
        for invalid in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let mut invalid_extents = extents;
            invalid_extents[index] = invalid;
            assert!(build(ORIGIN, UP, FORWARD, invalid_extents).is_none());
        }
    }
    let mut overfull = extents;
    overfull[1] = f32::from_bits(TAU.to_bits() + 1);
    assert!(build(ORIGIN, UP, FORWARD, overfull).is_none());
    assert!(build(ORIGIN, ORIGIN, FORWARD, extents).is_none());
    assert!(build(ORIGIN, [1.0, 2.0, 3.0], [-2.0, -4.0, -6.0], extents).is_none());
    assert!(build([f32::NAN, 0.0, 0.0], UP, FORWARD, extents).is_none());
    assert!(build(ORIGIN, [0.0, 1.0, f32::INFINITY], FORWARD, extents).is_none());
    assert!(build(ORIGIN, UP, [0.0, 1.0, f32::NAN], extents).is_none());
    let cylinder = build(ORIGIN, UP, [0.0, 1.0, 1e-25], extents).unwrap();
    assert_eq!(cylinder.forward(), FORWARD);
    for dir in [ORIGIN, UP, [f32::INFINITY, 0.0, 1.0], [0.0, 0.0, 1.0]] {
        let ray = Ray3 {
            origin: OUTSIDE,
            dir,
        };
        assert!(cylinder.pick(ray, None).is_none());
        assert!(cylinder.project_capture(ray).is_none());
    }
    assert!(cylinder.surface_point_and_normal(f32::NAN, 0.0).is_none());
    assert!(cylinder.surface_point_and_normal(0.0, -1.0).is_none());
    assert!(
        cylinder
            .surface_point_and_normal(WIDTH_PX + 1.0, 0.0)
            .is_none()
    );
}
