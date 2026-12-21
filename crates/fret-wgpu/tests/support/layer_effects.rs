use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_render::{
    BlendMode, ClipShape, Color, ColorMatrix, Corners, DamageRegion, DrawCmd, DrawList, DropShadow,
    LayerEffect, Rect, font_resolver,
};
use fret_wgpu::{UiPassState, WgpuUiRenderer};

use super::gpu_harness::{GpuContext, capture_artifact};
use super::{BLUE, GREEN, RED, SIDE, SURFACE, TARGET, at, headless_gpu, quad, read_layers};

fn push_group(list: &mut DrawList, bounds: Rect, mode: BlendMode, opacity: f32) {
    list.push(DrawCmd::PushLayer {
        opacity,
        blend_mode: mode,
        bounds,
        effect: None,
    });
}

fn compare(
    gpu: &GpuContext,
    renderer: &mut WgpuUiRenderer,
    state: &mut UiPassState,
    list: &DrawList,
    name: &str,
) -> Vec<[u8; 4]> {
    let (_, device, queue) = gpu;
    renderer
        .prepare(state, queue, list, TARGET, SURFACE)
        .unwrap();
    let actual: Vec<[u8; 4]> = read_layers(device, queue, renderer, state, TARGET);
    let mut bytes = vec![0; (SIDE * SIDE * 4) as usize];
    CpuUiRenderer::new()
        .render(
            list,
            CpuTarget {
                pixels: &mut bytes,
                width: SIDE,
                height: SIDE,
                stride: SIDE as usize * 4,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor: 1.0,
            },
            DamageRegion::FULL,
            &font_resolver(|_| None),
        )
        .unwrap();
    // Software publishes straight sRGB8. The GPU fixture stores premultiplied linear RGBA8.
    let expected: Vec<_> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&[r, g, b, a]| {
            let linear = Color::from_srgb8(r, g, b, a);
            let [r, g, b] = [linear.r, linear.g, linear.b]
                .map(|channel| (channel * f32::from(a)).round() as u8);
            [r, g, b, a]
        })
        .collect();
    let diff: Vec<[u8; 4]> = actual
        .iter()
        .zip(&expected)
        .map(|(actual, expected)| std::array::from_fn(|i| actual[i].abs_diff(expected[i])))
        .collect();
    for (label, image) in [("gpu", &actual), ("cpu", &expected)] {
        let preview: Vec<_> = image
            .iter()
            .map(|&[r, g, b, a]| {
                // Preview on a dark opaque background to expose low-alpha filter tails.
                let channel = |value| {
                    let linear = (f32::from(value) + (255.0 - f32::from(a)) * 0.02) / 255.0;
                    (255.0 * (1.055 * linear.powf(1.0 / 2.4) - 0.055).max(0.0)).round() as u8
                };
                [channel(r), channel(g), channel(b), 255]
            })
            .collect();
        capture_artifact(&format!("{name}-{label}.png"), [SIDE; 2], &preview);
    }
    let preview: Vec<_> = diff
        .iter()
        .map(|&[r, g, b, a]| {
            [
                r.max(a).saturating_mul(32),
                g.max(a).saturating_mul(32),
                b.max(a).saturating_mul(32),
                255,
            ]
        })
        .collect();
    capture_artifact(&format!("{name}-diff.png"), [SIDE; 2], &preview);
    for (index, row) in diff.iter().enumerate() {
        // The two attachment encodings round at different stages of blending.
        assert!(
            row.iter().all(|&delta| delta <= 1),
            "{name} pixel ({}, {}): {:?} != {:?}",
            index % SIDE as usize,
            index / SIDE as usize,
            actual[index],
            expected[index]
        );
    }
    actual
}

#[test]
fn porter_duff_and_contrast_layers_match_cpu_through_a_rounded_clip() {
    let gpu = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&gpu.1, &gpu.0).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let dest = Color::from_linear(0.25, 0.75, 0.5, 192.0 / 255.0);
    let source = Color::from_linear(0.75, 0.25, 0.5, 0.5);
    for (mode, x, y) in [
        (BlendMode::DstOut, 0.0, 0.0),
        (BlendMode::SrcIn, 64.0, 0.0),
        (BlendMode::Difference, 0.0, 64.0),
        (BlendMode::Exclusion, 64.0, 64.0),
    ] {
        let bounds = Rect::new(x + 1.0, y + 1.0, 62.0, 62.0);
        let clip = Rect::new(x + 5.0, y + 5.0, 54.0, 54.0);
        list.push(quad(bounds, dest));
        list.push(DrawCmd::PushClip(ClipShape::new(clip, Corners::all(11.0))));
        push_group(&mut list, bounds, mode, 0.5);
        list.push(quad(Rect::new(x + 4.0, y + 4.0, 32.0, 56.0), source));
        list.extend_commands([DrawCmd::PopLayer, DrawCmd::PopClip]);
    }
    let actual = compare(&gpu, &mut renderer, &mut state, &list, "p55-w1-blend-modes");
    assert_eq!(at(&actual, 5, 5), at(&actual, 2, 2));
    assert_eq!(at(&actual, 16, 16)[3], 144);
    assert_eq!(at(&actual, 80, 16)[3], 48);
    assert_eq!(at(&actual, 106, 16), [0; 4]);
    assert_eq!(at(&actual, 16, 80)[3], 208);
    assert_eq!(at(&actual, 80, 80)[3], 208);
    assert!(at(&actual, 16, 80)[0] < at(&actual, 80, 80)[0]);
}

#[test]
fn destination_out_restores_the_scene_underlay_and_ignores_zero_opacity() {
    let gpu = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&gpu.1, &gpu.0).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let full = Rect::new(0.0, 0.0, SIDE as f32, SIDE as f32);
    let panel = Rect::new(16.0, 16.0, 96.0, 96.0);
    list.push(quad(full, BLUE));
    push_group(&mut list, panel, BlendMode::SrcOver, 1.0);
    list.push(DrawCmd::BackdropBlur {
        bounds: panel,
        corners: Corners::default(),
        radius: 4.0,
        opacity: 1.0,
        saturation: 1.0,
    });
    list.push(quad(panel, RED));
    let cut = Rect::new(24.0, 24.0, 80.0, 40.0);
    list.push(DrawCmd::PushClip(ClipShape::new(cut, Corners::all(12.0))));
    push_group(&mut list, cut, BlendMode::DstOut, 1.0);
    list.push(quad(cut, Color::WHITE));
    list.extend_commands([DrawCmd::PopLayer, DrawCmd::PopClip]);
    push_group(&mut list, panel, BlendMode::DstOut, 0.0);
    list.push(quad(panel, Color::WHITE));
    list.push(DrawCmd::PopLayer);
    let ink = Rect::new(72.0, 76.0, 24.0, 24.0);
    list.push(DrawCmd::PushClip(ClipShape::new(ink, Corners::all(7.0))));
    push_group(&mut list, ink, BlendMode::SrcIn, 1.0);
    list.push(quad(Rect::new(68.0, 72.0, 16.0, 32.0), GREEN));
    list.extend_commands([DrawCmd::PopLayer, DrawCmd::PopClip, DrawCmd::PopLayer]);
    let pixels = compare(&gpu, &mut renderer, &mut state, &list, "p55-w1-scene-mask");
    assert_eq!(at(&pixels, 32, 40), [0, 0, 255, 255]);
    assert_eq!(at(&pixels, 32, 80), [255, 0, 0, 255]);
    assert_eq!(at(&pixels, 24, 24), [255, 0, 0, 255]);
    assert_eq!(at(&pixels, 80, 88), [0, 255, 0, 255]);
    assert_eq!(at(&pixels, 88, 88), [0; 4]);
}

#[test]
fn foreground_blur_and_shadow_follow_the_contour_and_apply_opacity_once() {
    let gpu = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&gpu.1, &gpu.0).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let bounds = Rect::new(40.0, 38.0, 40.0, 42.0);
    for (name, effect) in [
        ("p55-w1-foreground", LayerEffect::default().with_blur(5.0)),
        (
            "p55-w1-shadow",
            LayerEffect::default().with_drop_shadow(DropShadow::new([12.5, 7.0], 2.0, GREEN)),
        ),
        (
            "p55-w1-combined",
            LayerEffect::default()
                .with_blur(5.0)
                .with_drop_shadow(DropShadow::new([12.5, 7.0], 2.0, GREEN))
                .with_color_matrix(ColorMatrix::grayscale(1.0)),
        ),
    ] {
        list.clear();
        let id = list.push_layer_effect(effect);
        list.push(DrawCmd::PushLayer {
            opacity: 128.0 / 255.0,
            blend_mode: BlendMode::SrcOver,
            bounds,
            effect: Some(id),
        });
        list.push(DrawCmd::PushClip(ClipShape::new(
            bounds,
            Corners::all(20.0),
        )));
        list.push(quad(bounds, RED));
        list.extend_commands([DrawCmd::PopClip, DrawCmd::PopLayer]);
        let pixels = compare(&gpu, &mut renderer, &mut state, &list, name);
        assert_eq!(at(&pixels, 60, 58)[3], 128);
        assert_eq!(at(&pixels, 25, 22), [0; 4]);
        if effect.blur > 0.0 {
            assert!(at(&pixels, 37, 58)[3] > 10);
        }
        if effect.drop_shadow.is_some() {
            let shadow = at(&pixels, 87, 64)[1];
            let corner = at(&pixels, 87, 42)[1];
            assert!(shadow > 40 && corner < shadow / 4);
        }
        if effect.color_matrix.is_some() {
            let [r, g, b, _] = at(&pixels, 60, 58);
            assert_eq!([r, g, b], [r; 3]);
        } else {
            assert_eq!(at(&pixels, 60, 58), [128, 0, 0, 128]);
        }
    }
}
