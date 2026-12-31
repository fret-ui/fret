use fret_canvas::gpu::{
    CANVAS_CURVE_MATERIAL, CANVAS_DOT_GRID_MATERIAL, CANVAS_SEGMENT_MATERIAL,
    CURVE_SDF_SHADER_WGSL, DOT_GRID_SHADER_WGSL, DotGridInstance, SEGMENT_SDF_SHADER_WGSL,
    SdfCurveInstance,
    SegmentCap::{Butt, Miter, Round},
    SegmentInstance,
};
use fret_render::{Color, DrawList, MaterialId, Rect, StrokeLineCap, UiSurface};
use fret_wgpu::{WgpuUiRenderer, ortho_projection};

use super::{
    RED, SIDE, TARGET, at, gpu_harness::capture_parity_artifacts, headless_gpu,
    register_quad_material, render_pixels,
};

fn render(
    name: &str,
    shader: &str,
    scale: f32,
    emit: impl FnOnce(&mut DrawList, MaterialId),
) -> Vec<[u8; 4]> {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let material = register_quad_material(&device, &mut renderer, name, TARGET, true, true, shader);
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    emit(&mut list, material);
    let side = SIDE as f32 / scale;
    let surface = UiSurface::Offscreen {
        width: side,
        height: side,
        scale_factor: scale,
    };
    renderer
        .prepare(&mut state, &queue, &list, TARGET, surface)
        .unwrap();
    render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [ortho_projection(side, side)],
        (TARGET, None),
    )
}

fn compare(name: &str, pixels: &[[u8; 4]], scale: f32, sample: impl Fn([f32; 2]) -> [f32; 4]) {
    let mut expected = Vec::with_capacity(pixels.len());
    let mut diff = Vec::with_capacity(pixels.len());
    let mut worst = (0, 0);
    for (i, actual) in pixels.iter().enumerate() {
        let point = [i as u32 % SIDE, i as u32 / SIDE].map(|n| (n as f32 + 0.5) / scale);
        let rgba = sample(point).map(|v| (v * 255.0).round() as u8);
        let error = actual
            .iter()
            .zip(rgba)
            .map(|(a, b)| a.abs_diff(b))
            .max()
            .unwrap();
        worst = worst.max((error, i));
        expected.push(rgba);
        diff.push([error, error, error, 255]);
    }
    capture_parity_artifacts([SIDE; 2], name, pixels, &expected, &diff);
    let (delta, index) = worst;
    assert!(
        delta <= 1,
        "{name} at ({}, {}) GPU {:?}, CPU {:?}",
        index as u32 % SIDE,
        index as u32 / SIDE,
        pixels[index],
        expected[index]
    );
}

#[test]
fn segment_caps_and_premultiplied_gradient_match_analytic_coverage() {
    let solid =
        SegmentInstance::solid([16.25, 15.5], [104.25, 36.5], 11.0, 1.0, Butt, Round, RED).unwrap();
    let gradient = SegmentInstance::new(
        [12.0, 66.0],
        [116.0, 66.0],
        13.5,
        1.0,
        Round,
        Butt,
        RED,
        Color::from_linear(0.0, 0.0, 1.0, 0.0),
    )
    .unwrap();
    let pixels = render(
        CANVAS_SEGMENT_MATERIAL,
        SEGMENT_SDF_SHADER_WGSL,
        1.0,
        |list, id| {
            assert!(solid.emit(list, id, 1.0));
            assert!(gradient.emit(list, id, 0.75));
        },
    );
    compare("canvas-caps-gradient", &pixels, 1.0, |point| {
        let t = ((point[0] - 12.0) / 104.0).clamp(0.0, 1.0);
        let alpha = solid.coverage(point) + gradient.coverage(point) * (1.0 - t) * 0.75;
        [alpha, 0.0, 0.0, alpha]
    });
    assert!(pixels.iter().all(|rgba| rgba[2] == 0));
}

#[test]
fn translucent_miter_has_one_owner_even_on_the_bisector() {
    let color = Color::from_linear(0.0, 1.0, 0.0, 0.5);
    let a = SegmentInstance::solid(
        [16.0, 48.0],
        [80.0, 48.0],
        14.0,
        1.0,
        Butt,
        Miter(1.0),
        color,
    )
    .unwrap();
    let b = SegmentInstance::solid(
        [80.0, 48.0],
        [80.0, 112.0],
        14.0,
        1.0,
        Miter(-1.0),
        Butt,
        color,
    )
    .unwrap();
    let pixels = render(
        CANVAS_SEGMENT_MATERIAL,
        SEGMENT_SDF_SHADER_WGSL,
        1.0,
        |list, id| {
            assert!(a.emit(list, id, 1.0));
            assert!(b.emit(list, id, 1.0));
        },
    );
    compare("canvas-miter", &pixels, 1.0, |point| {
        let alpha = (a.coverage(point) + b.coverage(point)) * 0.5;
        [0.0, alpha, 0.0, alpha]
    });
    let interior = at(&pixels, 40, 48);
    assert!(interior[3].abs_diff(128) <= 1);
    for y in 41..55 {
        for x in 73..87 {
            assert_eq!(at(&pixels, x, y), interior, "seam at ({x}, {y})");
        }
    }
}

#[test]
fn phased_grid_matches_snapped_centers_and_half_open_viewport_at_both_dprs() {
    for scale in [1.0, 2.0] {
        let minor = Color::from_linear(0.25, 0.0, 1.0, 0.625);
        let major = Color::from_linear(1.0, 0.5, 0.0, 0.875);
        let side = SIDE as f32 / scale;
        // The last row and column lie exactly on the right and bottom edges.
        let edge = side - 8.0;
        let bounds = Rect::new(4.0, 4.0, edge, edge);
        let step = 24.0 * f64::from(1.06_f32);
        let origin = (-61.0 + 3.0 * step) as f32;
        for (case, pitch, center, phase) in
            [("edges", 8.0, 0.0, 1.0), ("fractional", step, origin, 3.0)]
        {
            let grid = DotGridInstance::new(
                bounds,
                [center; 2],
                pitch,
                [phase; 2],
                3.0,
                scale,
                minor,
                major,
            )
            .unwrap();
            let pixels = render(
                CANVAS_DOT_GRID_MATERIAL,
                DOT_GRID_SHADER_WGSL,
                scale,
                |list, id| {
                    assert!(grid.emit(list, id, 1.0));
                },
            );
            compare(
                &format!("canvas-grid-{case}-{scale}x"),
                &pixels,
                scale,
                |[x, y]| {
                    let (coverage, is_major) = grid.sample_local([x - bounds.x, y - bounds.y]);
                    let color = if is_major { major } else { minor };
                    let alpha = coverage * color.a;
                    [color.r * alpha, color.g * alpha, color.b * alpha, alpha]
                },
            );
            assert!(pixels.iter().any(|p| p[0] > p[2]));
            assert!(pixels.iter().any(|p| p[2] > p[0]));
            if case == "edges" {
                let limit = ((edge + 4.0) * scale) as u32;
                assert!(at(&pixels, limit - 1, limit - 1)[3] > 0);
                assert_eq!(at(&pixels, limit, limit - 1), [0; 4]);
                assert_eq!(at(&pixels, limit - 1, limit), [0; 4]);
            }
        }
    }
}

#[test]
fn canvas_stroke_shaders_validate_without_an_adapter() {
    use fret_wgpu::renderer::QUAD_SHADER_PRELUDE;
    use wgpu::naga::{
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
    };
    for shader in [SEGMENT_SDF_SHADER_WGSL, CURVE_SDF_SHADER_WGSL] {
        let source = format!("{QUAD_SHADER_PRELUDE}\n{shader}");
        let module = wgsl::parse_str(&source)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
        Validator::new(ValidationFlags::all(), Capabilities::default())
            .validate(&module)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
    }
}

#[test]
fn subpixel_segments_and_cubics_match_coverage_across_phases_and_dprs() {
    for scale in [1.0, 2.0] {
        // One six-pixel band per width and phase. Linear controls make the two
        // primitives directly comparable, including the round end caps.
        let mut rows = Vec::new();
        for pixels in [0.1, 0.25, 0.5, 0.75, 1.0] {
            for phase in [0.0, 0.25, 0.5, 0.75] {
                let y = (6.0 * rows.len() as f32 + 2.5 + phase) / scale;
                let points = [16., 48., 80., 112.].map(|x| [x / scale, y]);
                let segment = SegmentInstance::solid(
                    points[0],
                    points[3],
                    pixels / scale,
                    scale,
                    Round,
                    Round,
                    RED,
                )
                .unwrap();
                let curve =
                    SdfCurveInstance::new(points, pixels / scale, StrokeLineCap::Round, RED)
                        .unwrap();
                rows.push((segment, curve));
            }
        }
        for (name, shader, label) in [
            (CANVAS_SEGMENT_MATERIAL, SEGMENT_SDF_SHADER_WGSL, "segment"),
            (CANVAS_CURVE_MATERIAL, CURVE_SDF_SHADER_WGSL, "curve"),
        ] {
            let is_curve = name == CANVAS_CURVE_MATERIAL;
            let pixels = render(name, shader, scale, |list, id| {
                for (segment, curve) in &rows {
                    assert!(if is_curve {
                        curve.emit(list, id, scale)
                    } else {
                        segment.emit(list, id, 1.0)
                    });
                }
            });
            compare(
                &format!("canvas-hairline-{label}-{scale}x"),
                &pixels,
                scale,
                |point| {
                    let Some((segment, curve)) = rows.get((point[1] * scale / 6.0) as usize) else {
                        return [0.0; 4];
                    };
                    let alpha = if is_curve {
                        curve.coverage(point, scale)
                    } else {
                        segment.coverage(point)
                    };
                    [alpha, 0.0, 0.0, alpha]
                },
            );
        }
    }
}
