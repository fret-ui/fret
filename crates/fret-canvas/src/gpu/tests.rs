use super::*;
use SegmentCap::{Butt, Miter, Round};
use fret_render::{DrawCmd, DrawList, StrokeLineCap};

const VIEW: Rect = Rect::new(2.0, 3.0, 300.0, 240.0);
const A: Color = Color::from_linear(1.5, -0.25, 0.75, 0.125);
const B: Color = Color::from_linear(0.0, 0.5, 1.0, 0.875);

fn words(bytes: [u8; 64]) -> [f32; 16] {
    std::array::from_fn(|i| f32::from_le_bytes(bytes.as_chunks::<4>().0[i]))
}

#[test]
fn segment_payload_encodes_caps_and_clamps_only_alpha_and_scale() {
    let make = |start, end, scale| {
        SegmentInstance::new(
            [-2.0, 3.0],
            [7.5, 5.0],
            4.0,
            scale,
            start,
            end,
            Color { a: 2.0, ..A },
            Color { a: -0.5, ..B },
        )
        .unwrap()
    };
    let segment = make(Butt, Round, f32::NAN);
    assert_eq!(
        words(segment.material_payload()),
        [
            -2.0, 3.0, 7.5, 5.0, 2.0, 1.0, 0.0, 1.0, 1.5, -0.25, 0.75, 1.0, 0.0, 0.5, 1.0, 0.0
        ]
    );
    let miter = make(Miter(-4.0), Miter(2.0), 10.0);
    assert_eq!(&words(miter.material_payload())[5..8], &[8.0, 8.75, 11.25]);
    assert_eq!(miter.bounds(), Rect::new(-6.625, -1.625, 18.75, 11.25));
}

#[test]
fn distances_and_half_open_bisector_have_one_owner() {
    let line = |start, end, a, b| SegmentInstance::solid(start, end, 4.0, 1.0, a, b, A).unwrap();
    let first = line([0.0, 0.0], [8.0, 0.0], Butt, Miter(1.0));
    let second = line([8.0, 0.0], [8.0, 8.0], Miter(-1.0), Round);
    assert_eq!(first.signed_distance([-3.0, 6.0]), 5.0);
    assert_eq!(first.coverage([0.0, 0.0]), 0.5);
    assert_eq!(second.signed_distance([11.0, 12.0]), 3.0);
    assert_eq!(second.coverage([8.0, 10.0]), 0.5);
    for i in -8..=8 {
        let y = i as f32 * 0.25;
        for offset in [-0.125, 0.0, 0.125] {
            let point = [8.0 - y + offset, y];
            let distance = if offset < 0.0 {
                y.abs()
            } else {
                (y - offset).abs()
            };
            let expected = (2.5 - distance).clamp(0.0, 1.0);
            assert_eq!(first.coverage(point) + second.coverage(point), expected);
            assert_eq!(first.coverage(point) > 0.0, offset < 0.0);
        }
        assert_eq!(first.signed_distance([8.0 - y, y]), 1e4);
        assert_eq!(second.signed_distance([8.0 - y, y]), y.abs() - 2.0);
    }
}

#[test]
fn grid_payload_keeps_both_colors_and_fractional_pitch() {
    let step = 24.0 * 1.06;
    let grid = DotGridInstance::new(VIEW, [3.0, 5.0], step, [2.0, 1.0], 2.5, 0.0, A, B).unwrap();
    let params = words(grid.material_payload());
    assert_eq!(
        params,
        [
            3.0, 5.0, 25.0, 2.5, 2.0, 1.0, 0.25, 0.44, 1.5, -0.25, 0.75, 0.125, 0.0, 0.5, 1.0,
            0.875
        ]
    );
    let split = f64::from(params[2]) + f64::from(params[7]);
    assert!((split - step).abs() < (f64::from(step as f32) - step).abs());
}

#[test]
fn grid_phase_includes_negative_indices_and_clips_at_viewport() {
    let grid = DotGridInstance::new(
        VIEW,
        [32.0, 32.0],
        8.0,
        [1.0, 2.0],
        2.0,
        f32::INFINITY,
        A,
        B,
    )
    .unwrap();
    assert_eq!(words(grid.material_payload())[6], 1.0);
    for y in -4..=8 {
        for x in -4..=8 {
            let point = [x, y].map(|i| 32.0 + i as f32 * 8.0);
            assert_eq!(
                grid.sample_local(point),
                (1.0, (x + 1) % 4 == 0 && (y + 2) % 4 == 0)
            );
        }
    }
    assert_eq!(grid.sample_local([0.0, 239.5]).0, 1.0);
    assert_eq!(grid.sample_local([0.0, 240.0]).0, 0.0);
}

#[test]
fn split_step_preserves_a_distant_dot_when_single_precision_pitch_drifts() {
    let step = 24.0 * 1.06;
    let origin = (-61.0 + 3.0 * step) as f32;
    let grid = DotGridInstance::new(
        Rect::new(0.0, 0.0, 70_000.0, 32.0),
        [origin; 2],
        step,
        [3.0; 2],
        1.5,
        4.0,
        A,
        B,
    )
    .unwrap();
    let tick = f64::from(origin) + 2595.0 * step;
    let cpu_left = ((tick - 0.75) * 4.0).round() as f32 / 4.0;
    let naive_left = ((origin + 2595.0 * step as f32 - 0.75) * 4.0).round() / 4.0;
    assert_eq!(naive_left - cpu_left, 0.25);
    assert_eq!(grid.sample_local([cpu_left, 15.25]).0, 0.5);
}

#[test]
fn fractional_grid_half_pixel_tie_can_shift_one_physical_pixel() {
    let step = 24.0 * 1.06;
    let pan = -61.0;
    let origin = (pan + 3.0 * step) as f32;
    let grid = DotGridInstance::new(VIEW, [origin; 2], step, [3.0; 2], 1.42, 2.0, A, B).unwrap();
    // The ninth tick's top left lands on 334.5 physical pixels in f64.
    let cpu = (pan + 9.0 * step - 0.71) * 2.0;
    assert_eq!(cpu, 334.5);
    let gpu = (332..=336)
        .find(|&px| grid.sample_local([px as f32 * 0.5, 167.71]).0 > 0.0)
        .unwrap();
    assert_eq!(cpu.round() as i32 - gpu, 1);
}

#[test]
fn invalid_inputs_are_rejected_before_emission() {
    let nan = f32::NAN;
    let bad = Color { r: nan, ..A };
    let line = |x, width, cap, color| {
        SegmentInstance::solid([0.0; 2], [x, 0.0], width, 1.0, Butt, cap, color)
    };
    for x in [0.0, 0.00001, nan, f32::INFINITY, f32::MAX] {
        assert!(line(x, 1.0, Butt, A).is_none());
    }
    let grid = |bounds, origin, step, phase, size, color| {
        DotGridInstance::new(bounds, [origin; 2], step, [phase; 2], size, 1.0, A, color)
    };
    for value in [0.0, -1.0, nan, f32::INFINITY] {
        assert!(line(1.0, value, Round, A).is_none());
        assert!(grid(VIEW, 0.0, 8.0, 0.0, value, B).is_none());
        assert!(
            grid(
                Rect {
                    width: value,
                    ..VIEW
                },
                0.0,
                8.0,
                0.0,
                1.0,
                B
            )
            .is_none()
        );
    }
    for step in [0.999, f64::NAN, f64::INFINITY, f64::MAX] {
        assert!(grid(VIEW, 0.0, step, 0.0, 1.0, B).is_none());
    }
    assert!(line(1.0, 1.0, Miter(nan), A).is_none());
    assert!(line(1.0, 1.0, Miter(f32::INFINITY), A).is_none());
    assert!(line(1.0, 1.0, Round, bad).is_none());
    assert!(grid(VIEW, nan, 8.0, 0.0, 1.0, B).is_none());
    assert!(grid(VIEW, 0.0, 8.0, nan, 1.0, B).is_none());
    assert!(grid(VIEW, 0.0, 8.0, 0.0, 1.0, bad).is_none());
}

#[test]
fn inline_materials_skip_invalid_opacity_and_emit_four_vertices() {
    let mut list = DrawList::new();
    let ids = CanvasMaterials::default();
    assert!(ids.is_empty());
    let ids = ids
        .with_segment(MaterialId(1))
        .with_dot_grid(MaterialId(2))
        .with_curve(MaterialId(3));
    assert!(!ids.is_empty());
    let segment = SegmentInstance::solid([0.0; 2], [5.0; 2], 2.0, 1.0, Round, Butt, A).unwrap();
    let grid = DotGridInstance::new(VIEW, [0.0; 2], 8.0, [0.0; 2], 1.0, 1.0, A, B).unwrap();
    let curve = SdfCurveInstance::new([[1.0; 2]; 4], 2.0, StrokeLineCap::Round, B).unwrap();
    for opacity in [0.0, -1.0, f32::NAN, f32::INFINITY, 0.5, 1.5] {
        let valid = opacity.is_finite() && opacity > 0.0;
        list.clear();
        assert_eq!(
            segment.emit(&mut list, ids.segment.unwrap(), opacity),
            valid
        );
        assert_eq!(grid.emit(&mut list, ids.dot_grid.unwrap(), opacity), valid);
        assert_eq!(
            curve.emit_with_opacity(&mut list, ids.curve.unwrap(), 1.0, opacity),
            valid
        );
        assert_eq!(list.commands().len(), if valid { 3 } else { 0 });
        for cmd in list.commands() {
            assert!(
                matches!(cmd, DrawCmd::CustomMaterial { opacity: a, vertex_count: 4, .. } if *a == opacity.min(1.0))
            );
        }
    }
}

#[test]
fn hairlines_conserve_coverage_without_widening_hit_geometry_or_doubling_seams() {
    for scale in [1.0, 2.0] {
        for pixels in [0.01, 0.1, 0.25, 0.5, 0.75, 1.0, 2.0] {
            let width = pixels / scale;
            let line = |a, b| {
                SegmentInstance::solid([a, 0.0], [b, 0.0], width, scale, Miter(0.0), Miter(0.0), A)
                    .unwrap()
            };
            let (left, right) = (line(0.0, 6.0), line(6.0, 12.0));
            let curve = SdfCurveInstance::new(
                [[0., 0.], [4., 0.], [8., 0.], [12., 0.]],
                width,
                StrokeLineCap::Round,
                A,
            )
            .unwrap();
            assert_eq!(right.signed_distance([7.0, 0.0]), -width * 0.5);
            assert_eq!(curve.signed_distance([6.0, 0.0], scale), -width * 0.5);
            assert_eq!(right.bounds().height, (pixels.max(1.0) + 2.0) / scale);
            assert_eq!(
                curve.bounds(scale).unwrap().height,
                (pixels.max(1.0) + 4.0) / scale
            );
            for phase in [0., 0.25, 0.5, 0.75, 1.] {
                let point = [6., phase / scale];
                let expected = if pixels < 1.0 {
                    pixels * (1.0 - phase)
                } else {
                    (0.5 + pixels * 0.5 - phase).clamp(0.0, 1.0)
                };
                assert_eq!(left.coverage(point), 0.0);
                assert_eq!(right.coverage(point), expected);
                assert_eq!(curve.coverage(point, scale), expected);
            }
        }
    }
}

#[test]
fn diagonal_chain_assigns_the_shared_endpoint_to_the_outgoing_segment() {
    let joint = [9.5, 9.5];
    let segment = |a, b| SegmentInstance::solid(a, b, 2.0, 1.0, Miter(0.0), Miter(0.0), A).unwrap();
    assert_eq!(segment([0.5, 0.5], joint).coverage(joint), 0.0);
    assert_eq!(segment(joint, [18.5, 18.5]).coverage(joint), 1.0);
}
