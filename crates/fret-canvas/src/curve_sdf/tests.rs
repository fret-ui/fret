use fret_render::{Color, DrawCmd, DrawList, MaterialId, StrokeLineCap};

use super::super::sample_cubic_at_t;
use super::SdfCurveInstance;

#[test]
fn analytic_cubic_matches_dense_centerline_reference_including_cusps_and_loops() {
    for points in [
        [[0.0, 0.0], [40.0, 0.0], [60.0, 80.0], [120.0, 80.0]],
        [[14.0, 25.0], [90.0, -90.0], [-90.0, -90.0], [14.0, 25.0]],
        [[20.0, 40.0], [100.0, 40.0], [-20.0, 40.0], [20.0, 40.0]],
        [[1.0, 1.0]; 4],
    ] {
        let stroke =
            SdfCurveInstance::new(points, 6.0, StrokeLineCap::Round, Color::WHITE).unwrap();
        let samples = (0..=4096)
            .map(|step| sample_cubic_at_t(points, step as f32 / 4096.0).point)
            .collect::<Vec<_>>();
        for query in [
            [0.0, 0.0],
            [20.0, 40.0],
            [62.0, 44.0],
            [60.0, 85.0],
            [1.0, -10.0],
        ] {
            let dense = samples
                .iter()
                .map(|point| (point[0] - query[0]).hypot(point[1] - query[1]))
                .fold(f32::INFINITY, f32::min)
                - 3.0;
            let actual = stroke.signed_distance(query, 2.0);
            assert!(
                (actual - dense).abs() <= 0.03,
                "{points:?} at {query:?}: {actual} vs {dense}"
            );
            assert_eq!(
                stroke.hit_test(query, 2.0, 0.0),
                stroke.coverage(query, 2.0) >= 0.5
            );
        }
    }
}

#[test]
fn folded_quadratic_keeps_interior_ink_past_either_end_cap() {
    // Degree elevation of [(0, 0), (30, 0), (-30, 30)]. At t = 0.8 the curve
    // is 9.6 units behind the start plane, beyond even a square cap's extension.
    let mut points = [[0.0, 0.0], [20.0, 0.0], [10.0, 10.0], [-30.0, 30.0]];
    for _ in 0..2 {
        for cap in [StrokeLineCap::Butt, StrokeLineCap::Square] {
            let stroke = SdfCurveInstance::new(points, 4.0, cap, Color::WHITE).unwrap();
            for scale in [0.75, 1.0, 2.0] {
                let center = [-9.6, 19.2];
                assert!(stroke.hit_test(center, scale, 0.0), "{points:?}, {cap:?}");
                assert!((stroke.signed_distance(center, scale) + 2.0).abs() < 1e-4);
                assert_eq!(stroke.coverage(center, scale), 1.0);
                assert!(!stroke.hit_test([-3.0, 0.0], scale, 0.0));
            }
        }
        points.reverse();
    }
}

#[test]
fn monotone_cubics_with_stationary_ends_respect_both_caps() {
    for (mut points, mut outside) in [
        (
            [[0.0, 0.0], [0.0, 0.0], [0.0, 0.0], [12.0, 0.0]],
            [-1.0, 0.0],
        ),
        ([[0.0, 0.0], [2.0, 0.0], [3.0, 0.0], [3.0, 0.0]], [4.0, 0.0]),
    ] {
        for _ in 0..2 {
            for (cap, expected) in [(StrokeLineCap::Butt, 1.0), (StrokeLineCap::Square, -1.0)] {
                let stroke = SdfCurveInstance::new(points, 4.0, cap, Color::WHITE).unwrap();
                for scale in [0.5, 1.0, 2.0, 4.0] {
                    assert_eq!(
                        stroke.signed_distance(outside, scale),
                        expected,
                        "{points:?}, {cap:?}"
                    );
                }
            }
            // Reflect the shape so the stationary end also goes through the other endpoint test.
            points.reverse();
            for point in &mut points {
                point[0] = -point[0];
            }
            outside[0] = -outside[0];
        }
    }
}

#[test]
fn stationary_non_collinear_cubic_keeps_ink_inside_its_end_caps() {
    let mut points = [[0.0, 0.0], [0.0, 0.0], [1.0, 0.0], [27.0, 1.0]];
    for _ in 0..2 {
        let butt = SdfCurveInstance::new(points, 4.0, StrokeLineCap::Butt, Color::WHITE).unwrap();
        let square =
            SdfCurveInstance::new(points, 4.0, StrokeLineCap::Square, Color::WHITE).unwrap();
        for scale in [0.5, 1.0, 2.0, 4.0] {
            assert_eq!(butt.signed_distance([-1.0, 0.0], scale), 1.0);
            assert_eq!(butt.coverage([-1.0, 0.0], scale), 0.0);
            assert_eq!(square.signed_distance([-1.0, 0.0], scale), -1.0);
        }
        points.reverse();
    }
}

#[test]
fn steep_cubic_with_a_stationary_endpoint_keeps_its_cap_tangent() {
    let mut points = [[0.0, 0.0], [0.0, 0.0], [1.0, 0.0], [27.0, 24.0]];
    for _ in 0..2 {
        for (cap, outside_x) in [(StrokeLineCap::Butt, -0.5), (StrokeLineCap::Square, -2.5)] {
            let stroke = SdfCurveInstance::new(points, 4.0, cap, Color::WHITE).unwrap();
            for scale in [0.5, 1.0, 2.0, 4.0] {
                let inside = stroke.signed_distance([0.5, -1.5], scale);
                let outside = stroke.signed_distance([outside_x, -1.5], scale);
                assert!(
                    (inside - (-0.419_395)).abs() < 0.001,
                    "{points:?}, {cap:?}, {scale}: {inside}"
                );
                assert!(
                    (outside - 0.5).abs() < 0.001,
                    "{points:?}, {cap:?}, {scale}: {outside}"
                );
            }
        }
        points.reverse();
    }
}

#[test]
fn diagonal_collinear_cubic_matches_the_segment_caps() {
    let points = [[0.0, 0.0], [0.0, 0.0], [0.2, 0.2], [24.0, 24.0]];
    let query = [-1.5, -0.5];
    let root_two = std::f32::consts::SQRT_2;
    for (cap, expected) in [
        (StrokeLineCap::Round, 1.5_f32.hypot(0.5) - 2.0),
        (StrokeLineCap::Butt, root_two),
        (StrokeLineCap::Square, root_two - 2.0),
    ] {
        let stroke = SdfCurveInstance::new(points, 4.0, cap, Color::WHITE).unwrap();
        assert!(
            (stroke.signed_distance(query, 1.0) - expected).abs() < 1e-5,
            "{cap:?}"
        );
    }
}

#[test]
fn a_fold_covering_the_butt_face_has_no_aa_seam() {
    let points = [[0.0, 0.0], [20.0, 0.0], [0.0, 1.0], [-60.0, 3.0]];
    let stroke = SdfCurveInstance::new(points, 4.0, StrokeLineCap::Butt, Color::WHITE).unwrap();
    let center = sample_cubic_at_t(points, 0.496).point;
    assert!((stroke.signed_distance(center, 1.0) + 2.0).abs() < 1e-4);
    assert_eq!(stroke.coverage(center, 1.0), 1.0);
}

#[test]
fn short_stroke_caps_do_not_override_the_opposite_end() {
    let points = [[0.0, 0.0], [0.125, 0.0], [0.25, 0.0], [0.375, 0.0]];
    let butt = SdfCurveInstance::new(points, 4.0, StrokeLineCap::Butt, Color::WHITE).unwrap();
    assert_eq!(butt.signed_distance([0.125, 0.0], 1.0), -0.125);
    assert_eq!(butt.signed_distance([-0.125, 0.0], 1.0), 0.125);
    assert_eq!(butt.signed_distance([0.5, 0.0], 1.0), 0.125);

    let square = SdfCurveInstance::new(points, 4.0, StrokeLineCap::Square, Color::WHITE).unwrap();
    assert_eq!(square.signed_distance([0.0, 0.0], 1.0), -2.0);
    assert_eq!(square.signed_distance([-2.125, 0.0], 1.0), 0.125);
}

#[test]
fn material_encoding_and_aa_distinguish_round_square_and_butt_caps() {
    let points = [[0.0, 0.0], [4.0, 0.0], [8.0, 0.0], [12.0, 0.0]];
    let [round, butt, square] = [
        StrokeLineCap::Round,
        StrokeLineCap::Butt,
        StrokeLineCap::Square,
    ]
    .map(|cap| {
        SdfCurveInstance::new(points, 4.0, cap, Color::from_linear(25.0, 0.5, 0.0, 1.0)).unwrap()
    });
    assert_eq!(size_of::<SdfCurveInstance>(), 48);
    assert_eq!(butt.coverage([-0.25, 0.0], 1.0), 0.25);
    assert_eq!(butt.coverage([0.25, 0.0], 1.0), 0.75);
    assert_eq!(square.coverage([-2.25, 0.0], 1.0), 0.25);
    assert!(!round.hit_test([-1.75, -1.75], 1.0, 0.0));
    assert!(square.hit_test([-1.75, -1.75], 1.0, 0.0));
    let mut list = DrawList::new();
    assert!(round.emit(&mut list, MaterialId(23), 2.0));
    let [
        DrawCmd::CustomMaterial {
            payload,
            vertex_count: 4,
            ..
        },
    ] = list.commands()
    else {
        panic!("expected a single material instance");
    };
    let bytes = list.material_payload(*payload).unwrap();
    assert_eq!(bytes.len(), 48);
    assert_eq!(bytes[32..36], 2.0_f32.to_le_bytes());
    assert_eq!(
        bytes[40..48],
        [0x40, 0x4e, 0x00, 0x38, 0x00, 0x00, 0x00, 0x3c]
    );
}

#[test]
fn miter_limit_bevels_the_outer_corner_and_keeps_one_pixel_aa() {
    let join = |limit| {
        SdfCurveInstance::miter_join(
            [-8.0, 0.0],
            [0.0, 0.0],
            [0.0, 8.0],
            4.0,
            limit,
            Color::WHITE,
        )
        .unwrap()
    };
    let miter = join(2.0);
    let bevel = join(1.0);
    assert!(miter.hit_test([1.75, -1.75], 1.0, 0.0));
    assert!(!bevel.hit_test([1.75, -1.75], 1.0, 0.0));
    assert_eq!(miter.coverage([2.25, -1.0], 1.0), 0.25);
    assert_eq!(miter.coverage([1.75, -1.0], 1.0), 0.75);
    assert_eq!(bevel.coverage([1.0, -1.0], 1.0), 0.5);
}

#[test]
fn extrema_bound_strokes_without_painting_the_whole_control_hull() {
    use crate::geometry::{Bounds, cubic_point, wide};
    for (points, hull_area, tight_area) in [
        (
            [[0., 0.], [0., 100.], [100., -100.], [100., 0.]],
            21836.,
            6756.,
        ),
        (
            [[0., 0.], [1000., 1000.], [-1000., -1000.], [100., 0.]],
            4024036.,
            313190.,
        ),
        // Linear derivative in y, constant derivative in x.
        ([[0., 0.], [1., 4.], [2., 4.], [3., 0.]], 90., 81.),
        ([[2., 3.]; 4], 36., 36.),
    ] {
        let curve = SdfCurveInstance::new(points, 2.0, StrokeLineCap::Round, Color::WHITE).unwrap();
        let rect = curve.bounds(1.0).unwrap();
        let controls = points.map(wide);
        let hull = Bounds::points(controls)
            .unwrap()
            .expanded(3.0)
            .rect()
            .unwrap();
        assert_eq!(hull.width * hull.height, hull_area);
        assert!(
            (rect.width * rect.height - tight_area).abs() < 0.5,
            "{rect:?}"
        );
        let bounds = Bounds::from_rect(rect).unwrap();
        for i in 0..=4096 {
            let point = cubic_point(controls, f64::from(i) / 4096.0);
            for pad in [-3.0, 3.0] {
                assert!(
                    bounds.contains(point.map(|v| v + pad)),
                    "{rect:?} {point:?}"
                );
            }
        }
    }
}

#[test]
fn hairline_join_attenuates_its_boundary_like_the_stroke() {
    let join = SdfCurveInstance::miter_join(
        [-8.0, 0.0],
        [0.0, 0.0],
        [0.0, 8.0],
        0.125,
        2.0,
        Color::WHITE,
    )
    .unwrap();
    assert_eq!(join.coverage([0.0, 0.0], 1.0), 0.0625);
}
