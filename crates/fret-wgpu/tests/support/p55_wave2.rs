use fret_cpu::{CpuPixelFormat, CpuTarget, CpuTexture, CpuUiRenderer};
use fret_render::{
    Affine2d, BackgroundClip, BorderColors, BorderStyle, BorderWidths, BoxShadow, ClipBox,
    ClipShape, Color, Corners, DamageRegion, DrawCmd, DrawList, FontResolver, GradientColorSpace,
    GradientStop, GradientView, QuadDecorationView, QuadPaint, Rect, TextureId, TexturePaint,
    UvRect, font_resolver, test_support::linear_to_rgba8,
};
use fret_wgpu::{FrameStats, PassTargetKey, UiPassState, WgpuUiRenderer};

use super::{
    SIDE, SURFACE, at,
    gpu_harness::{GpuContext, capture_artifact, channel_deltas, parity::positive_half_to_f32},
    headless_gpu, positioned_glyph, put, read_pixels, record_pixels, regular_font, texture,
    texture_desc,
};

const TARGET: PassTargetKey = PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb);
const LINEAR_TARGET: PassTargetKey = PassTargetKey::new(wgpu::TextureFormat::Rgba16Float);
const FONT: &[u8] = include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf");
const GROUND: Color = Color::from_linear(0.018, 0.024, 0.044, 1.0);
const GOLD: Color = Color::from_linear(0.90, 0.45, 0.14, 1.0);
const CYAN: Color = Color::from_linear(0.05, 0.64, 0.55, 1.0);
const PURPLE: Color = Color::from_linear(0.42, 0.18, 0.75, 1.0);
const STOPS: [GradientStop; 3] = [
    GradientStop {
        offset: 0.0,
        color: GOLD,
    },
    GradientStop {
        offset: 0.52,
        color: PURPLE,
    },
    GradientStop {
        offset: 1.0,
        color: CYAN,
    },
];

struct Fixture {
    gpu: GpuContext,
    renderer: WgpuUiRenderer,
    state: UiPassState,
    cpu: CpuUiRenderer,
    software: Vec<[u8; 4]>,
}

impl Fixture {
    fn new() -> Self {
        let gpu = headless_gpu();
        let renderer = WgpuUiRenderer::new(&gpu.1, &gpu.0).unwrap();
        let state = renderer.create_pass_state();
        Self {
            gpu,
            renderer,
            state,
            cpu: CpuUiRenderer::new(),
            software: vec![[0; 4]; (SIDE * SIDE) as usize],
        }
    }

    fn register_texture(&mut self) -> TextureId {
        let texels = [
            245, 197, 127, 255, 98, 176, 203, 255, 150, 105, 236, 255, 37, 226, 156, 255,
        ];
        let image = texture(
            &self.gpu.1,
            2,
            2,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        put(&self.gpu.2, &image, &texels);
        let id = TextureId(55);
        self.renderer
            .register_external_texture(id, texture_desc(&image))
            .unwrap();
        self.cpu
            .register_texture(id, CpuTexture::from_rgba8(2, 2, &texels).unwrap());
        id
    }

    fn prepare(
        &mut self,
        list: &DrawList,
        fonts: &impl FontResolver,
        target: PassTargetKey,
    ) -> FrameStats {
        let stats = self
            .renderer
            .prepare_with_resolver(&mut self.state, &self.gpu.2, list, target, SURFACE, fonts)
            .unwrap();
        assert_eq!(self.state.layer_count(), 0);
        assert_eq!(
            (
                stats.layer_pass_count,
                stats.peak_offscreen_attachment_bytes
            ),
            (0, 0)
        );
        stats
    }

    fn render_cpu(&mut self, list: &DrawList, fonts: &impl FontResolver) {
        let stats = self
            .cpu
            .render(
                list,
                CpuTarget {
                    pixels: self.software.as_flattened_mut(),
                    width: SIDE,
                    height: SIDE,
                    stride: SIDE as usize * 4,
                    format: CpuPixelFormat::Rgba8Srgb,
                    scale_factor: 1.0,
                },
                DamageRegion::FULL,
                fonts,
            )
            .unwrap();
        assert_eq!(
            (
                stats.missing_glyphs,
                stats.missing_textures,
                stats.unsupported_commands
            ),
            (0, 0, 0)
        );
    }

    fn compare(
        &mut self,
        name: &str,
        list: &DrawList,
        fonts: &impl FontResolver,
        target: PassTargetKey,
    ) -> (FrameStats, Vec<[u8; 4]>) {
        let stats = self.prepare(list, fonts, target);
        let (_, device, queue) = &self.gpu;
        let mut encoder = device.create_command_encoder(&Default::default());
        let readback = record_pixels(device, &mut encoder, target, None, |pass| {
            let mut pass = fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]);
            self.renderer.render_screen(&self.state, &mut pass).unwrap();
        });
        let submission = queue.submit([encoder.finish()]);
        let gpu = if target == LINEAR_TARGET {
            let linear: Vec<[u16; 4]> = read_pixels(device, submission, &readback);
            linear
                .into_iter()
                .map(|pixel| linear_to_rgba8(pixel.map(positive_half_to_f32)))
                .collect::<Vec<_>>()
        } else {
            read_pixels(device, submission, &readback)
        };
        self.render_cpu(list, fonts);
        let diff: Vec<_> = gpu
            .iter()
            .zip(&self.software)
            .map(|(&a, &b)| channel_deltas(a, b))
            .collect();
        let max = diff.iter().flatten().copied().max().unwrap();
        for (suffix, pixels) in [
            ("gpu", gpu.as_slice()),
            ("cpu", &self.software),
            ("diff", &diff),
        ] {
            capture_artifact(&format!("p55-w2-{name}-{suffix}.png"), [SIDE; 2], pixels);
        }
        eprintln!("P55-W2 {name}: max channel delta {max} LSB");
        if max > 1 {
            for (i, delta) in diff
                .iter()
                .enumerate()
                .filter(|(_, d)| d.iter().any(|&c| c > 1))
                .take(10)
            {
                eprintln!(
                    "({},{}) GPU {:?}, CPU {:?}, difference {delta:?}",
                    i % SIDE as usize,
                    i / SIDE as usize,
                    gpu[i],
                    self.software[i]
                );
            }
        }
        assert!(max <= 1, "{name}: maximum channel delta {max} LSB");
        (stats, gpu)
    }
}

fn ground() -> DrawList {
    let mut list = DrawList::new();
    list.push_quad(
        Rect::new(0.0, 0.0, SIDE as f32, SIDE as f32),
        GROUND,
        BorderWidths::default(),
        1.0,
        QuadPaint::default(),
    );
    list
}

#[test]
fn p55_w2_smooth_corners_quads_clips_sprites_viewports_and_rings_match_cpu() {
    let mut fixture = Fixture::new();
    let image = fixture.register_texture();
    let mut outputs = Vec::new();
    for (name, smoothing) in [("0", 0.0), ("06", 0.6), ("1", 1.0)] {
        let corners = Corners::all(16.0);
        let shape = |x, y| Rect::new(x, y, 32.0, 36.0);
        let quad = QuadPaint::default().with(|paint| {
            paint.corners = corners;
            paint.corner_smoothing = smoothing;
        });
        let paint = TexturePaint::default().with(|paint| {
            paint.corners = corners;
            paint.corner_smoothing = smoothing;
        });
        let mut list = ground();
        list.push_quad(shape(6.0, 12.0), GOLD, BorderWidths::default(), 1.0, quad);

        let child = shape(48.0, 12.0);
        list.push(DrawCmd::PushClip(
            ClipShape::new(child, corners).with_corner_smoothing(smoothing),
        ));
        list.push_quad(
            child,
            CYAN,
            BorderWidths::default(),
            1.0,
            QuadPaint::default(),
        );
        list.push(DrawCmd::PopClip);
        list.push_sprite(shape(90.0, 12.0), image, UvRect::FULL, Color::WHITE, paint);
        list.push_external_texture_paint(
            shape(6.0, 72.0),
            image,
            UvRect::FULL,
            Color::WHITE,
            paint,
        );

        let shadows = [BoxShadow {
            offset: [1.0, 3.0],
            blur: 1.5,
            color: Color::BLACK,
            ..Default::default()
        }];
        let ring = list.push_decoration_view(QuadDecorationView::default().with(|decoration| {
            decoration.ring_width = 2.0;
            decoration.ring_offset = 2.0;
            decoration.ring_color = CYAN;
            decoration.shadows = &shadows;
        }));
        list.push_quad(
            shape(48.0, 72.0),
            PURPLE,
            BorderWidths([3.0, 4.0, 2.0, 4.0]),
            1.0,
            quad.with(|paint| {
                paint.border_color = GOLD;
                paint.decoration = Some(ring);
            }),
        );
        let padding = shape(90.0, 72.0);
        list.push(DrawCmd::PushClip(ClipShape::Box(
            ClipBox::padding_box(
                padding,
                corners,
                BorderWidths([2.0, 3.0, 4.0, 4.0]),
                [true; 2],
            )
            .with_corner_smoothing(smoothing),
        )));
        list.push_quad(
            padding,
            PURPLE,
            BorderWidths::default(),
            1.0,
            QuadPaint::default(),
        );
        list.push(DrawCmd::PopClip);

        let (stats, pixels) = fixture.compare(
            &format!("corners-{name}"),
            &list,
            &font_resolver(|_| None),
            TARGET,
        );
        assert_eq!(
            (
                stats.quad_instances,
                stats.sprite_instances,
                stats.external_textures
            ),
            (5, 1, 1)
        );
        outputs.push(pixels);
    }
    let [circle, continuous, full] = outputs.as_slice() else {
        unreachable!()
    };
    assert!(
        channel_deltas(at(circle, 9, 15), at(circle, 0, 0))
            .into_iter()
            .all(|delta| delta <= 1),
        "the circular shoulder is outside the arc"
    );
    assert_eq!(
        at(continuous, 9, 15),
        at(continuous, 20, 28),
        "the continuous shoulder is inside the contour"
    );
    for (x, y) in [(6, 12), (48, 12), (90, 12), (6, 72), (48, 72), (90, 72)] {
        let changes = |a: &[[u8; 4]], b: &[[u8; 4]]| {
            (y..y + 36).any(|row| {
                (x..x + 32).any(|col| {
                    channel_deltas(at(a, col, row), at(b, col, row))
                        .into_iter()
                        .any(|delta| delta > 5)
                })
            })
        };
        assert!(
            changes(circle, continuous) && changes(continuous, full),
            "smoothing changes both contours at ({x},{y})"
        );
    }
}

fn linear() -> GradientView<'static> {
    GradientView::Linear {
        angle: 0.0,
        stops: &STOPS,
        color_space: GradientColorSpace::Oklab,
    }
}

fn radial() -> GradientView<'static> {
    GradientView::Radial {
        center: [0.32, 0.4],
        radius: [0.67, 0.7],
        stops: &STOPS,
        color_space: GradientColorSpace::Oklab,
    }
}

fn conic() -> GradientView<'static> {
    GradientView::Conic {
        center: [0.43, 0.55],
        start_angle: 0.46,
        stops: &STOPS,
        color_space: GradientColorSpace::Oklab,
    }
}

#[test]
fn p55_w2_text_gradients_share_glyph_batches_and_match_cpu_with_shadow_and_stroke() {
    let mut fixture = Fixture::new();
    let fonts = font_resolver(|_| Some(regular_font(FONT)));
    let glyphs = [
        positioned_glyph(FONT, 'W', 29, 20.0, 49.0),
        positioned_glyph(FONT, 'a', 29, 48.0, 49.0),
        positioned_glyph(FONT, 'v', 29, 66.0, 49.0),
        positioned_glyph(FONT, 'e', 29, 84.0, 49.0),
        positioned_glyph(FONT, 'T', 29, 26.0, 92.0),
        positioned_glyph(FONT, 'w', 29, 47.0, 92.0),
        positioned_glyph(FONT, 'o', 29, 73.0, 92.0),
    ];
    let bounds = Rect::new(20.0, 26.0, 82.0, 68.0);
    for (name, gradient) in [
        ("linear", linear()),
        ("radial", radial()),
        ("conic", conic()),
    ] {
        let mut list = ground();
        if let DrawCmd::SdfQuad { fill, .. } = &mut list.commands_mut()[0] {
            *fill = Color::from_srgb8(37, 43, 59, 255);
        }
        list.push(DrawCmd::PushClip(
            ClipShape::new(Rect::new(14.0, 19.0, 98.0, 88.0), Corners::all(12.0))
                .with_corner_smoothing(0.6),
        ));
        let source = list.append_glyphs_at(&glyphs, [0.0; 2]);
        list.push_glyph_shadow_pass(
            source,
            Color::from_linear(0.008, 0.012, 0.03, 0.76),
            [2.0, 3.0],
        );
        list.push_glyph_pass(
            source,
            Color::from_linear(0.055, 0.072, 0.11, 0.76),
            [0.0; 2],
            2.0,
        );
        let fill = list.push_glyph_gradient(gradient, bounds);
        list.push_glyph_gradient_pass(source, Color::WHITE.modulate_alpha(0.76), fill);
        list.push(DrawCmd::PopClip);
        // The CPU blends overlapping masks in linear scratch. A floating-point
        // attachment keeps intermediate GPU writes linear before sRGB8 encoding.
        let (stats, pixels) =
            fixture.compare(&format!("text-{name}"), &list, &fonts, LINEAR_TARGET);
        assert_eq!(
            (stats.glyph_instances, stats.draw_calls),
            (3 * glyphs.len() as u32, 2)
        );
        assert_ne!(
            at(&pixels, 24, 32),
            at(&pixels, 95, 41),
            "the glyphs sample different parts of the ramp"
        );

        // Exercise each ramp with native SDR attachment blending in a single glyph pass.
        for command in &mut list.commands_mut()[2..4] {
            let DrawCmd::GlyphRun { color, .. } = command else {
                unreachable!();
            };
            *color = Color::TRANSPARENT;
        }
        let (stats, _) = fixture.compare(&format!("text-{name}-srgb8"), &list, &fonts, TARGET);
        assert_eq!(
            (stats.glyph_instances, stats.draw_calls),
            (glyphs.len() as u32, 2)
        );
    }
}

#[test]
fn p55_w2_transformed_text_samples_the_gradient_in_the_distance_pass() {
    let mut fixture = Fixture::new();
    let fonts = font_resolver(|_| Some(regular_font(FONT)));
    let mut list = ground();
    let transform = Affine2d::from_cols([0.96, 0.28], [-0.28, 0.96], [18.0, 1.0]);
    list.push_transform(transform.matrix());
    let glyphs = [
        positioned_glyph(FONT, 'A', 39, 14.0, 62.0),
        positioned_glyph(FONT, 'W', 39, 43.0, 62.0),
    ];
    let run = list.append_glyphs_at(&glyphs, [0.0; 2]);
    let gradient = list.push_glyph_gradient(radial(), Rect::new(14.0, 32.0, 70.0, 33.0));
    list.push_glyph_gradient_pass(run, Color::WHITE.modulate_alpha(0.85), gradient);
    list.push(DrawCmd::PopTransform);
    let (stats, _) = fixture.compare("text-distance", &list, &fonts, TARGET);
    assert_eq!((stats.glyph_instances, stats.draw_calls), (2, 2));
}

fn border_scene() -> DrawList {
    let mut list = ground();
    let shadows = [
        BoxShadow {
            offset: [1.0, 3.0],
            blur: 2.0,
            color: Color::BLACK,
            ..Default::default()
        },
        BoxShadow {
            offset: [1.0, 1.0],
            spread: 2.0,
            color: Color::from_linear(0.07, 0.02, 0.12, 0.65),
            inset: true,
            ..Default::default()
        },
    ];
    for (row, style) in [BorderStyle::Solid, BorderStyle::Dashed]
        .into_iter()
        .enumerate()
    {
        for (col, clip) in [BackgroundClip::BorderBox, BackgroundClip::PaddingBox]
            .into_iter()
            .enumerate()
        {
            let decoration =
                list.push_decoration_view(QuadDecorationView::default().with(|decoration| {
                    decoration.border_gradient = Some(if row == 0 { conic() } else { linear() });
                    decoration.border_colors = Some(BorderColors::uniform(Color::WHITE));
                    decoration.gradient = (col == 0).then(radial);
                    decoration.border_style = style;
                    decoration.background_clip = clip;
                    decoration.shadows = &shadows;
                }));
            list.push_quad(
                Rect::new(
                    9.0 + 62.0 * col as f32,
                    10.0 + 60.0 * row as f32,
                    48.0,
                    44.0,
                ),
                Color::from_linear(0.07, 0.08, 0.16, 1.0),
                BorderWidths([4.0, 3.0, 4.0, 5.0]),
                1.0,
                QuadPaint::default().with(|paint| {
                    paint.corners = Corners::all(18.0);
                    paint.corner_smoothing = 0.6;
                    paint.border_color = Color::WHITE;
                    paint.decoration = Some(decoration);
                }),
            );
        }
    }
    list
}

#[test]
fn p55_w2_border_gradients_match_cpu_with_solid_dashed_and_padding_clip() {
    let mut fixture = Fixture::new();
    let (stats, pixels) = fixture.compare(
        "border-gradients",
        &border_scene(),
        &font_resolver(|_| None),
        TARGET,
    );
    assert_eq!((stats.quad_instances, stats.draw_calls), (5, 2));
    assert_ne!(
        at(&pixels, 22, 12),
        at(&pixels, 40, 12),
        "the gradient wins over the solid edge colors"
    );
    let [dash, gap, background] = [
        at(&pixels, 93, 72),
        at(&pixels, 99, 72),
        at(&pixels, 99, 63),
    ];
    assert!(dash[0] > 150 && gap[0] <= background[0] + 1);
}

#[test]
fn p55_w2_warmed_frames_replay_and_render_without_allocating() {
    let mut fixture = Fixture::new();
    let fonts = font_resolver(|_| Some(regular_font(FONT)));
    let mut source = border_scene();
    let glyph = positioned_glyph(FONT, 'W', 18, 51.0, 69.0);
    let run = source.append_glyphs_at(&[glyph], [0.0; 2]);
    let gradient = source.push_glyph_gradient(linear(), Rect::new(51.0, 53.0, 20.0, 17.0));
    source.push_glyph_gradient_pass(run, Color::WHITE, gradient);
    let mut list = DrawList::new();
    list.set_font_scope(source.font_scope());
    let mut replay = |fixture: &mut Fixture| {
        list.recycle_frame();
        list.append_remapped(&source, None, |slot| slot).unwrap();
        fixture.render_cpu(&list, &fonts);
    };
    replay(&mut fixture);
    let counts = allocation_counter::measure(|| {
        for _ in 0..32 {
            replay(&mut fixture);
        }
    });
    assert_eq!((counts.count_total, counts.bytes_total), (0, 0));
    fixture.prepare(&list, &fonts, TARGET);
    fixture.prepare(&list, &fonts, TARGET);
    let counts = allocation_counter::measure(|| {
        for _ in 0..32 {
            let stats = fixture.prepare(&list, &fonts, TARGET);
            assert_eq!(
                (stats.instance_upload_bytes, stats.atlas_upload_bytes),
                (0, 0)
            );
        }
    });
    assert_eq!((counts.count_total, counts.bytes_total), (0, 0));
}
