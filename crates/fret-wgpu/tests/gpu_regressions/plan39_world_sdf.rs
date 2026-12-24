//! World-space single-channel SDF text, coverage/bitmap fallback, back-face-culled
//! directional inline icons, backdrop-blur skip parity, and CPU/GPU parity tests.
//!
//! `fret-wgpu` stores single-channel signed distance fields (`.r`) in its glyph atlas
//! rather than 3-channel MSDF. Optional PNG captures (`FRET_P39_W3_PNG_DIR`) use
//! `world_sdf_*.png` filenames.

#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

use std::{fs, io::BufWriter, path::Path};

use fret_core::{
    NodeKind, NodeStyle, UiTree,
    layout::Length,
    paint::{PaintCache, extract_draw_list},
    text::{
        Alignment, HoldAction, MirrorPolicy, RichInlineBinding, RichInlineCatalog, RichInlinePart,
        RichTokenVisual, TextDirection, TextLayoutCache, TextStyle,
    },
};
use fret_cpu::{CpuPixelFormat, CpuTarget, CpuTexture, CpuUiRenderer};
use fret_render::{
    Affine2d, Color, Corners, DrawCmd, DrawList, FontResolver, FontSource, GlyphKey,
    GlyphRunSource, Homography2d, Icon, IconPath, IconStyle, PositionedGlyph, Rect, TextureId,
    UiSurface, UvRect, font_resolver, test_support::linear_to_rgba8,
};
use fret_wgpu::{
    AlphaMode, ColorTransfer, ExternalTextureDesc, PassTargetKey, TextureSamplerDesc, UiPassState,
    UiRenderPass, WgpuUiRenderer,
    atlas::GlyphAtlasBudget,
    test_support::{
        GpuContext, OffscreenTarget, headless_gpu, read_pixels, record_offscreen, texture,
        write_rgba_png, write_texture,
    },
};
use skrifa::{FontRef, MetadataProvider};

type Matrix = [[f32; 4]; 4];

const SIZE: [u32; 2] = [448, 320];
const PANEL: [f32; 2] = [96.0, 64.0];
const PPU: f32 = 32.0;
const TARGET: PassTargetKey = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
const FONT: &[u8] = include_bytes!("../../../fret-core/tests/fixtures/InterVariable-subset.ttf");
const SPRITE: TextureId = TextureId(1);
const HOLD: TextureId = TextureId(2);

fn surface(raster_scale: f32, tilt: f32) -> UiSurface {
    let mut model_matrix = Affine2d::IDENTITY.matrix();
    model_matrix[0][2] = tilt;
    UiSurface::WorldSpace3D {
        width: PANEL[0],
        height: PANEL[1],
        pixels_per_unit: PPU,
        raster_scale,
        model_matrix,
    }
}

fn camera(density: f32) -> Matrix {
    let [x, y] = SIZE.map(|extent| 2.0 * PPU * density / extent as f32);
    [
        [x, 0.0, 0.0, 0.0],
        [0.0, y, 0.0, 0.0],
        [0.0, 0.0, 0.25, 1.0],
        [0.0, 0.0, 0.5, 1.0],
    ]
}

fn font_source(data: &[u8]) -> FontSource<'_> {
    FontSource {
        data,
        index: 0,
        normalized_coords: &[],
        embolden: false,
        skew_degrees: None,
    }
}

fn glyph(font: &[u8], font_id: u32, ch: char, ppem: f32, [x, y]: [f32; 2]) -> PositionedGlyph {
    let glyph = FontRef::from_index(font, 0)
        .unwrap()
        .charmap()
        .map(ch)
        .unwrap();
    PositionedGlyph {
        key: GlyphKey {
            font_id,
            glyph_id: glyph.to_u32() as u16,
            size_px_q4: (ppem * 16.0).round() as u16,
        },
        x,
        y,
    }
}

fn render_gpu(
    gpu: &GpuContext,
    renderer: &WgpuUiRenderer,
    state: &UiPassState,
    projection: Option<Matrix>,
) -> Vec<[u8; 4]> {
    render_gpu_target(gpu, renderer, state, TARGET, projection)
}

fn render_gpu_target(
    gpu: &GpuContext,
    renderer: &WgpuUiRenderer,
    state: &UiPassState,
    target: PassTargetKey,
    projection: Option<Matrix>,
) -> Vec<[u8; 4]> {
    let (_, device, queue) = gpu;
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("fret.test.plan39_world_readback"),
    });
    let readback = record_offscreen(
        device,
        &mut encoder,
        OffscreenTarget::new(SIZE, target),
        |pass| {
            let mut pass = UiRenderPass::new(pass, SIZE);
            match projection {
                Some(projection) => renderer.render_with_projection(state, &mut pass, projection),
                None => renderer.render_screen(state, &mut pass),
            }
        },
    )
    .unwrap();
    read_pixels(device, queue.submit([encoder.finish()]), &readback)
}

fn render_cpu(
    cpu: &mut CpuUiRenderer,
    list: &DrawList,
    surface: UiSurface,
    projection: Matrix,
    fonts: &dyn FontResolver,
) -> Vec<[u8; 4]> {
    let [width, height] = SIZE;
    let mut pixels = vec![[0; 4]; (width * height) as usize];
    let stats = cpu
        .render_world(
            list,
            CpuTarget {
                pixels: pixels.as_flattened_mut(),
                width,
                height,
                stride: (width * 4) as usize,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor: 1.0,
            },
            surface,
            projection,
            fonts,
        )
        .unwrap();
    assert_eq!(
        stats.missing_glyphs + stats.missing_textures + stats.unsupported_transforms,
        0
    );
    pixels
}

fn capture(name: &str, pixels: &[[u8; 4]], premultiplied: bool) {
    let Some(directory) = std::env::var_os("FRET_P39_W3_PNG_DIR") else {
        return;
    };
    let directory = Path::new(&directory);
    fs::create_dir_all(directory).unwrap();
    let output = BufWriter::new(fs::File::create(directory.join(name)).unwrap());
    let straight;
    let pixels = if premultiplied {
        straight = pixels
            .iter()
            .map(|&[r, g, b, a]| {
                if a == 0 {
                    return [0; 4];
                }
                let [r, g, b] = [r, g, b].map(|channel| f32::from(channel) / f32::from(a));
                linear_to_rgba8([r, g, b, f32::from(a) / 255.0])
            })
            .collect::<Vec<_>>();
        &straight
    } else {
        pixels
    };
    write_rgba_png(output, SIZE, pixels, true).unwrap();
}

#[track_caller]
fn ink(pixels: &[[u8; 4]], name: &str) -> ([usize; 4], u64) {
    let [width, height] = SIZE.map(|value| value as usize);
    let mut bounds = [width, height, 0, 0];
    let mut weight = 0;
    let mut edges = 0;
    let mut solid = 0;
    for (index, &[.., alpha]) in pixels.iter().enumerate() {
        weight += u64::from(alpha);
        edges += usize::from((24..192).contains(&alpha));
        solid += usize::from(alpha >= 192);
        if alpha >= 24 {
            let (x, y) = (index % width, index / width);
            bounds = [
                bounds[0].min(x),
                bounds[1].min(y),
                bounds[2].max(x),
                bounds[3].max(y),
            ];
        }
    }
    assert!(
        solid > 4 && edges > 8,
        "{name}: {solid} solid, {edges} edge pixels"
    );
    assert!(
        bounds[0] > 2 && bounds[1] > 2 && bounds[2] + 3 < width && bounds[3] + 3 < height,
        "{name}: {bounds:?}"
    );
    (bounds, weight)
}

#[test]
fn world_distance_field_quality_matches_software_coverage() {
    let gpu = headless_gpu();
    let (adapter, device, queue) = &gpu;
    let mut renderer = WgpuUiRenderer::new(device, adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut cpu = CpuUiRenderer::new();
    let fonts = font_resolver(|_| Some(font_source(FONT)));
    let mut list = DrawList::new();
    let mut previous_weight = 0;
    for (name, density, tilt, raster) in [
        ("far", 0.5, 0.0, 1.0),
        ("nominal", 1.0, 0.0, 1.0),
        ("near", 2.5, 0.0, 2.5),
        ("zoomed", 4.0, 0.0, 4.0),
        ("tilted", 1.5, 0.35, 1.5),
        ("half_raster", 0.5, 0.0, 0.5),
    ] {
        list.clear();
        let glyphs = [('3', 14.375), ('8', 40.125), ('0', 66.625)]
            .map(|(ch, x)| glyph(FONT, 0, ch, 28.0 * raster, [x, 43.625]));
        list.push_glyph_run(&glyphs, Color::WHITE);
        let surface = surface(raster, tilt);
        let projection = camera(density);
        let stats = renderer
            .prepare_with_resolver(&mut state, queue, &list, TARGET, surface, &fonts)
            .unwrap();
        assert_eq!(stats.glyph_instances, 3, "{name}");
        assert_eq!(stats.deferred_glyph_rasters, 0, "{name}");
        if matches!(name, "nominal" | "half_raster") {
            assert_eq!(
                stats.atlas_rasterizations, 0,
                "same 48 ppem single-channel SDF tile for {name}"
            );
        }
        let pixels = render_gpu(&gpu, &renderer, &state, Some(projection));
        let reference = render_cpu(&mut cpu, &list, surface, projection, &fonts);
        let (bounds, weight) = ink(&pixels, name);
        let (cpu_bounds, cpu_weight) = ink(&reference, name);
        assert!(
            bounds
                .into_iter()
                .zip(cpu_bounds)
                .all(|(a, b)| a.abs_diff(b) <= 5),
            "{name}: GPU {bounds:?}, CPU {cpu_bounds:?}"
        );
        assert!(
            weight.min(cpu_weight) * 3 > weight.max(cpu_weight) * 2,
            "{name}: GPU ink {weight}, CPU ink {cpu_weight}"
        );
        if density >= 1.0 {
            for image in [&pixels, &reference] {
                assert!(
                    image.iter().any(|pixel| pixel[3] >= 250),
                    "no opaque stroke in {name}"
                );
            }
        }
        let clip = Homography2d::from_mat4_z0(surface.world_clip_matrix(projection).unwrap());
        let width = SIZE[0] as usize;
        let boundaries = [0.0, 35.0, 61.0, PANEL[0]].map(|x| {
            let nx = clip.point([x, 0.0]).unwrap()[0];
            ((nx + 1.0) * SIZE[0] as f32 * 0.5) as usize
        });
        for stripe in boundaries.windows(2) {
            assert!(
                pixels
                    .chunks_exact(width)
                    .any(|row| row[stripe[0]..stripe[1]]
                        .iter()
                        .any(|pixel| pixel[3] >= 160)),
                "no glyph in {name} at {stripe:?}"
            );
        }
        if tilt == 0.0 && raster >= 1.0 {
            assert!(
                weight > previous_weight,
                "{name}: {weight} <= {previous_weight}"
            );
            previous_weight = weight;
        }
        capture(&format!("world_sdf_{name}.png"), &pixels, true);
        capture(&format!("world_sdf_{name}_cpu.png"), &reference, false);
    }
}

#[test]
fn world_outlines_and_bitmap_fallback_cross_the_coverage_boundary() {
    let gpu = headless_gpu();
    let (adapter, device, queue) = &gpu;
    let mut renderer = WgpuUiRenderer::new(device, adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let bitmap_font = font_test_data::CBDT;
    let fonts = font_resolver(|id| Some(font_source(if id == 0 { FONT } else { bitmap_font })));
    let screen = UiSurface::Offscreen {
        width: SIZE[0] as f32,
        height: SIZE[1] as f32,
        scale_factor: 1.0,
    };
    let mut list = DrawList::new();
    for (step, ppem) in [24.0, 24.0625].into_iter().enumerate() {
        list.clear();
        let zoom = Affine2d::from_cols([2.0, 0.0], [0.0, 2.0], [0.0; 2]);
        list.push_transform(zoom.matrix());
        list.push_glyph_run(&[glyph(FONT, 0, '8', ppem, [40.0, 40.0])], Color::WHITE);
        list.push(DrawCmd::PopTransform);
        renderer
            .prepare_with_resolver(&mut state, queue, &list, TARGET, screen, &fonts)
            .unwrap();
        assert_eq!(
            renderer.glyph_atlas_page_count(),
            step + 1,
            "{ppem} ppem at 2x"
        );
        ink(
            &render_gpu(&gpu, &renderer, &state, None),
            "screen coverage crossover",
        );
    }
    list.clear();
    list.push_glyph_run(
        &[glyph(bitmap_font, 1, '😀', 24.0, [36.0, 44.0])],
        Color::WHITE,
    );
    renderer
        .prepare_with_resolver(&mut state, queue, &list, TARGET, screen, &fonts)
        .unwrap();
    assert_eq!(renderer.glyph_atlas_page_count(), 3, "color bitmap page");
    list.push_glyph_run(&[glyph(FONT, 0, '8', 24.0, [16.25, 43.625])], Color::WHITE);
    let surface = surface(1.0, 0.2);
    let projection = camera(1.0);
    let stats = renderer
        .prepare_with_resolver(&mut state, queue, &list, TARGET, surface, &fonts)
        .unwrap();
    assert_eq!(stats.glyph_instances, 2);
    assert_eq!(
        stats.atlas_rasterizations, 0,
        "world reuses distance and bitmap tiles"
    );
    let pixels = render_gpu(&gpu, &renderer, &state, Some(projection));
    let reference = render_cpu(
        &mut CpuUiRenderer::new(),
        &list,
        surface,
        projection,
        &fonts,
    );
    ink(&pixels, "world bitmap fallback");
    for image in [&pixels, &reference] {
        assert!(
            image
                .iter()
                .any(|&[r, g, b, a]| a > 200 && r.max(g).max(b) - r.min(g).min(b) > 40)
        );
    }
    capture("world_sdf_bitmap_fallback.png", &pixels, true);
}

#[test]
fn world_outline_falls_back_to_coverage_when_distance_padding_cannot_fit() {
    let gpu = headless_gpu();
    let (adapter, device, queue) = &gpu;
    let mut renderer = WgpuUiRenderer::new(device, adapter).unwrap();
    let mut state = renderer.create_pass_state();
    // Four distance-field layers fit at most 14 texels per side, all consumed by their
    // spread and filter padding. The single-layer coverage page has room for the glyph.
    renderer.set_glyph_atlas_budget(GlyphAtlasBudget {
        max_pages: 1,
        max_bytes: 4 * 14 * 14,
    });
    let mut list = DrawList::new();
    list.push_glyph_run(&[glyph(FONT, 0, '8', 24.0, [35.25, 43.625])], Color::WHITE);
    let fonts = font_resolver(|_| Some(font_source(FONT)));
    let surface = surface(1.0, 0.35);
    let projection = camera(1.5);
    let stats = renderer
        .prepare_with_resolver(&mut state, queue, &list, TARGET, surface, &fonts)
        .unwrap();
    assert_eq!(
        (
            stats.glyph_instances,
            stats.deferred_glyph_rasters,
            stats.atlas_pages
        ),
        (1, 0, 1)
    );
    let pixels = render_gpu(&gpu, &renderer, &state, Some(projection));
    let reference = render_cpu(
        &mut CpuUiRenderer::new(),
        &list,
        surface,
        projection,
        &fonts,
    );
    let (bounds, weight) = ink(&pixels, "world coverage fallback");
    let (cpu_bounds, cpu_weight) = ink(&reference, "CPU coverage");
    assert!(
        bounds
            .into_iter()
            .zip(cpu_bounds)
            .all(|(a, b)| a.abs_diff(b) <= 5)
    );
    assert!(weight.min(cpu_weight) * 3 > weight.max(cpu_weight) * 2);
    capture("world_sdf_coverage_fallback.png", &pixels, true);
}

#[test]
fn world_rich_inline_rtl_matches_cpu_sprite_icon_and_hold_pixels() {
    let gpu = headless_gpu();
    let (adapter, device, queue) = &gpu;
    let mut renderer = WgpuUiRenderer::new(device, adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut cpu = CpuUiRenderer::new();
    for (id, width, bytes) in [
        (SPRITE, 2, &[255, 0, 0, 255, 0, 0, 255, 255][..]),
        (HOLD, 1, &[0, 255, 0, 255][..]),
    ] {
        let texture = texture(
            device,
            width,
            1,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        );
        write_texture(queue, &texture, bytes);
        renderer
            .register_external_texture(
                id,
                ExternalTextureDesc::from_texture(
                    texture,
                    ColorTransfer::Linear,
                    AlphaMode::Straight,
                    TextureSamplerDesc::LINEAR,
                ),
            )
            .unwrap();
        cpu.register_texture(id, CpuTexture::from_rgba8(width, 1, bytes).unwrap());
    }
    let mut catalog = RichInlineCatalog::default();
    catalog.register(
        "map",
        RichInlineBinding::new(
            [22.0; 2],
            "Map",
            RichTokenVisual::Sprite {
                texture: SPRITE,
                uv: UvRect::FULL,
                tint: Color::WHITE,
                mirror: MirrorPolicy::Directional,
                hold: Some(HoldAction {
                    texture: HOLD,
                    uv: UvRect::FULL,
                    tint: Color::WHITE,
                    progress: 0.25,
                }),
            },
        )
        .unwrap(),
    );
    catalog.register(
        "next",
        RichInlineBinding::new(
            [22.0; 2],
            "Next",
            RichTokenVisual::Icon {
                icon: Icon::new([IconPath::new("M2 2H10V22H2Z", IconStyle::Fill)]),
                tint: Color::from_linear(1.0, 1.0, 0.0, 1.0),
                mirror: MirrorPolicy::Directional,
            },
        )
        .unwrap(),
    );
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.node_mut(root)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, PANEL[0], PANEL[1]))
        .unwrap();
    let mut text = TextLayoutCache::new();
    assert!(text.register_font_bytes(ttf_noto_sans::REGULAR) > 0);
    for (direction, y) in [(TextDirection::Ltr, 1.0), (TextDirection::Rtl, 33.0)] {
        let node = tree.spawn(NodeKind::Text(Default::default()), NodeStyle::default());
        tree.append_child(root, node).unwrap();
        tree.node_mut(node)
            .unwrap()
            .set_bounds(Rect::new(8.0, y, 80.0, 30.0))
            .unwrap();
        tree.node_mut(node)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|style| {
                style.alignment = Alignment::Center;
                style.direction = direction;
                style.font_size = Length::Px(16.0);
            })))
            .unwrap();
        let (rich, alt, paints) = catalog
            .assemble([
                RichInlinePart::Inline("map"),
                RichInlinePart::Text(" "),
                RichInlinePart::Inline("next"),
            ])
            .unwrap();
        tree.set_rich_inline_text(node, rich, alt, paints).unwrap();
    }
    let mut list = DrawList::new();
    extract_draw_list(
        &tree,
        root,
        &mut text,
        &mut PaintCache::new(),
        1.0,
        &mut list,
    );
    let surface = surface(1.0, 0.0);
    let projection = camera(1.0);
    let stats = renderer
        .prepare_with_resolver(&mut state, queue, &list, TARGET, surface, &text)
        .unwrap();
    assert_eq!(stats.sprite_instances, 4);
    let gpu_pixels = render_gpu(&gpu, &renderer, &state, Some(projection));
    let cpu_pixels = render_cpu(&mut cpu, &list, surface, projection, &text);
    let clip = Homography2d::from_mat4_z0(surface.world_clip_matrix(projection).unwrap());
    let sample = |pixels: &[[u8; 4]], bounds: Rect, [x, y]: [f32; 2]| {
        let [nx, ny] = clip
            .point([bounds.x + x * bounds.width, bounds.y + y * bounds.height])
            .unwrap();
        let x = ((nx + 1.0) * SIZE[0] as f32 * 0.5) as usize;
        let y = ((1.0 - ny) * SIZE[1] as f32 * 0.5) as usize;
        pixels[y * SIZE[0] as usize + x]
    };
    let sprites = list
        .commands()
        .iter()
        .filter_map(|cmd| match *cmd {
            DrawCmd::Sprite {
                texture: SPRITE,
                bounds,
                ..
            } => Some(bounds),
            _ => None,
        })
        .collect::<Vec<_>>();
    let icons = list
        .commands()
        .iter()
        .filter_map(|cmd| match *cmd {
            DrawCmd::GlyphRun {
                source: GlyphRunSource::Icon { bounds, .. },
                ..
            } => Some(bounds),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!((sprites.len(), icons.len()), (2, 2));
    let red = [255, 0, 0, 255];
    let blue = [0, 0, 255, 255];
    for (index, (sprite, icon)) in sprites.into_iter().zip(icons).enumerate() {
        let rtl = index == 1;
        assert_eq!(sprite.x > icon.x, rtl);
        for (bounds, unit, expected) in [
            (sprite, [0.2, 0.75], if rtl { blue } else { red }),
            (sprite, [0.8, 0.75], if rtl { red } else { blue }),
            (sprite, [0.8, 0.25], [0, 255, 0, 255]),
            (
                icon,
                [if rtl { 0.75 } else { 0.25 }, 0.5],
                [255, 255, 0, 255],
            ),
            (icon, [if rtl { 0.25 } else { 0.75 }, 0.5], [0, 0, 0, 0]),
        ] {
            let actual = sample(&gpu_pixels, bounds, unit);
            let reference = sample(&cpu_pixels, bounds, unit);
            assert!(
                actual
                    .into_iter()
                    .zip(expected)
                    .all(|(a, b)| a.abs_diff(b) <= 2),
                "GPU {actual:?}, expected {expected:?}"
            );
            assert!(
                reference
                    .into_iter()
                    .zip(expected)
                    .all(|(a, b)| a.abs_diff(b) <= 2),
                "CPU {reference:?}, expected {expected:?}"
            );
        }
    }
    capture("rich_inline_ltr_rtl.png", &gpu_pixels, true);
    capture("rich_inline_ltr_rtl_cpu.png", &cpu_pixels, false);
}

#[test]
fn world_rtl_directional_inline_icon_survives_backface_culling_with_cpu_parity() {
    let gpu = headless_gpu();
    let (adapter, device, queue) = &gpu;
    let mut renderer = WgpuUiRenderer::new(device, adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut cpu = CpuUiRenderer::new();
    let culled_target = TARGET.with_cull_mode(Some(wgpu::Face::Back));

    let mut catalog = RichInlineCatalog::default();
    catalog.register(
        "arrow",
        RichInlineBinding::new(
            [24.0; 2],
            "Next",
            RichTokenVisual::Icon {
                icon: Icon::new([IconPath::new("M2 2H10V22H2Z", IconStyle::Fill)]),
                tint: Color::from_linear(1.0, 1.0, 0.0, 1.0),
                mirror: MirrorPolicy::Directional,
            },
        )
        .unwrap(),
    );
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.node_mut(root)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, PANEL[0], PANEL[1]))
        .unwrap();
    let mut text = TextLayoutCache::new();
    assert!(text.register_font_bytes(ttf_noto_sans::REGULAR) > 0);
    for (direction, y) in [(TextDirection::Ltr, 2.0), (TextDirection::Rtl, 34.0)] {
        let node = tree.spawn(NodeKind::Text(Default::default()), NodeStyle::default());
        tree.append_child(root, node).unwrap();
        tree.node_mut(node)
            .unwrap()
            .set_bounds(Rect::new(8.0, y, 80.0, 28.0))
            .unwrap();
        tree.node_mut(node)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|style| {
                style.alignment = Alignment::Center;
                style.direction = direction;
                style.font_size = Length::Px(16.0);
            })))
            .unwrap();
        let (rich, alt, paints) = catalog.assemble([RichInlinePart::Inline("arrow")]).unwrap();
        tree.set_rich_inline_text(node, rich, alt, paints).unwrap();
    }
    let mut list = DrawList::new();
    extract_draw_list(
        &tree,
        root,
        &mut text,
        &mut PaintCache::new(),
        1.0,
        &mut list,
    );
    assert!(
        !list
            .commands()
            .iter()
            .any(|cmd| matches!(cmd, DrawCmd::PushTransform(_))),
        "directional RTL icon mirroring must preserve front-face winding"
    );

    let surface = surface(1.0, 0.0);
    let projection = camera(1.0);
    renderer
        .prepare_with_resolver(&mut state, queue, &list, culled_target, surface, &text)
        .unwrap();
    let gpu_pixels = render_gpu_target(&gpu, &renderer, &state, culled_target, Some(projection));
    let cpu_pixels = render_cpu(&mut cpu, &list, surface, projection, &text);
    let clip = Homography2d::from_mat4_z0(surface.world_clip_matrix(projection).unwrap());
    let sample = |pixels: &[[u8; 4]], bounds: Rect, [x, y]: [f32; 2]| {
        let [nx, ny] = clip
            .point([bounds.x + x * bounds.width, bounds.y + y * bounds.height])
            .unwrap();
        let x = ((nx + 1.0) * SIZE[0] as f32 * 0.5) as usize;
        let y = ((1.0 - ny) * SIZE[1] as f32 * 0.5) as usize;
        pixels[y * SIZE[0] as usize + x]
    };
    let icons = list
        .commands()
        .iter()
        .filter_map(|cmd| match *cmd {
            DrawCmd::GlyphRun {
                source: GlyphRunSource::Icon { bounds, .. },
                ..
            } => Some(bounds),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(icons.len(), 2);
    for (index, bounds) in icons.into_iter().enumerate() {
        let rtl = index == 1;
        for (unit, expected) in [
            ([if rtl { 0.75 } else { 0.25 }, 0.5], [255, 255, 0, 255]),
            ([if rtl { 0.25 } else { 0.75 }, 0.5], [0, 0, 0, 0]),
        ] {
            let actual = sample(&gpu_pixels, bounds, unit);
            let reference = sample(&cpu_pixels, bounds, unit);
            assert!(
                actual
                    .into_iter()
                    .zip(expected)
                    .all(|(a, b)| a.abs_diff(b) <= 2),
                "culled GPU rtl={rtl} {actual:?}, expected {expected:?}"
            );
            assert!(
                reference
                    .into_iter()
                    .zip(expected)
                    .all(|(a, b)| a.abs_diff(b) <= 2),
                "CPU rtl={rtl} {reference:?}, expected {expected:?}"
            );
        }
    }
    capture("world_sdf_rtl_icon_culled.png", &gpu_pixels, true);
}

#[test]
fn world_backdrop_blur_is_skipped_with_cpu_gpu_parity() {
    let gpu = headless_gpu();
    let (adapter, device, queue) = &gpu;
    let mut renderer = WgpuUiRenderer::new(device, adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut cpu = CpuUiRenderer::new();
    let fonts = font_resolver(|_| None);

    let build = |with_blur: bool| {
        let mut list = DrawList::new();
        list.push_quad(
            Rect::new(0.0, 0.0, PANEL[0] * 0.5, PANEL[1]),
            Color::from_linear(1.0, 0.0, 0.0, 1.0),
            Default::default(),
            1.0,
            Default::default(),
        );
        list.push_quad(
            Rect::new(PANEL[0] * 0.5, 0.0, PANEL[0] * 0.5, PANEL[1]),
            Color::from_linear(0.0, 0.0, 1.0, 1.0),
            Default::default(),
            1.0,
            Default::default(),
        );
        if with_blur {
            list.push(DrawCmd::BackdropBlur {
                bounds: Rect::new(0.0, 0.0, PANEL[0], PANEL[1]),
                corners: Corners::default(),
                radius: 8.0,
                opacity: 1.0,
                saturation: 1.0,
            });
        }
        list
    };
    let reference_list = build(false);
    let blur_list = build(true);
    let surface = surface(1.0, 0.0);
    let projection = camera(1.0);

    renderer
        .prepare_with_resolver(&mut state, queue, &reference_list, TARGET, surface, &fonts)
        .unwrap();
    let gpu_reference = render_gpu(&gpu, &renderer, &state, Some(projection));
    renderer
        .prepare_with_resolver(&mut state, queue, &blur_list, TARGET, surface, &fonts)
        .unwrap();
    let gpu_blur = render_gpu(&gpu, &renderer, &state, Some(projection));

    let cpu_reference = render_cpu(&mut cpu, &reference_list, surface, projection, &fonts);
    let cpu_blur = render_cpu(&mut cpu, &blur_list, surface, projection, &fonts);

    assert_eq!(gpu_blur, gpu_reference);
    assert_eq!(cpu_blur, cpu_reference);

    let clip = Homography2d::from_mat4_z0(surface.world_clip_matrix(projection).unwrap());
    let sample = |pixels: &[[u8; 4]], [px, py]: [f32; 2]| {
        let [nx, ny] = clip.point([px, py]).unwrap();
        let x = ((nx + 1.0) * SIZE[0] as f32 * 0.5) as usize;
        let y = ((1.0 - ny) * SIZE[1] as f32 * 0.5) as usize;
        pixels[y * SIZE[0] as usize + x]
    };
    for (point, expected) in [
        ([PANEL[0] * 0.5 - 2.0, PANEL[1] * 0.5], [255, 0, 0, 255]),
        ([PANEL[0] * 0.5 + 2.0, PANEL[1] * 0.5], [0, 0, 255, 255]),
    ] {
        for (backend, image) in [("GPU", &gpu_blur), ("CPU", &cpu_blur)] {
            let actual = sample(image, point);
            assert!(
                actual
                    .into_iter()
                    .zip(expected)
                    .all(|(a, b)| a.abs_diff(b) <= 2),
                "{backend} at {point:?}: {actual:?}, expected {expected:?}"
            );
        }
    }
}
