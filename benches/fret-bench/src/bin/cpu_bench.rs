#![forbid(unsafe_code)]

use std::time::Instant;

use fret_core::text::{ParagraphShapeRequest, ShapedParagraph, TextLayoutCache, TextStyle};
use fret_cpu::{CpuFrameStats, CpuPixelFormat, CpuTarget, CpuUiRenderer, scroll_pixels};
use fret_render::{
    BlendMode, BorderWidths, BoxShadow, ClipShape, Color, Corners, DamageRegion, DrawCmd, DrawList,
    DropShadow, FontResolver, LayerEffect, QuadDecoration, QuadPaint, Rect, UiSurface,
    font_resolver,
};
use serde::Serialize;

const WARMUP_FRAMES: usize = 6;
const SAMPLE_FRAMES: usize = 24;

#[derive(Serialize)]
struct CpuBenchRow {
    workload: &'static str,
    width: u32,
    height: u32,
    scale: f32,
    threads: usize,
    median_ms: f64,
    p95_ms: f64,
    min_ms: f64,
    mpx_per_sec: f64,
    pixels_touched: usize,
    commands_drawn: usize,
    steady_max_alloc_bytes: u64,
    steady_max_alloc_count: u64,
    checksum_fnv64: String,
}

fn fnv1a_64(bytes: impl IntoIterator<Item = u8>) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn percentile(sorted: &[f64], pct: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * pct).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn color_srgb(r: u8, g: u8, b: u8, a: f32) -> Color {
    Color::from_srgb8(r, g, b, (a * 255.0).round().clamp(0.0, 255.0) as u8)
}

fn push_card(
    list: &mut DrawList,
    bounds: Rect,
    fill: Color,
    corners: Corners,
    border: f32,
    border_color: Color,
) {
    let mut paint = QuadPaint::default();
    paint.corners = corners;
    paint.border_color = border_color;
    list.push_quad(bounds, fill, BorderWidths::all(border), 1.0, paint);
}

fn build_solid_cards_200(width: f32, height: f32) -> DrawList {
    let mut list = DrawList::new();
    // Full-screen opaque background
    list.push(DrawCmd::SdfQuad {
        bounds: Rect::new(0.0, 0.0, width, height),
        fill: color_srgb(24, 27, 34, 1.0),
        border_width: BorderWidths::default(),
        paint: None,
        opacity: 1.0,
    });
    // Outer rounded viewport clip (exercises clip chain)
    list.push(DrawCmd::PushClip(ClipShape::new(
        Rect::new(16.0, 16.0, width - 32.0, height - 32.0),
        Corners::all(12.0),
    )));
    let cols = 10;
    let rows = 20;
    let gap = 10.0;
    let card_w = (width - 64.0 - gap * (cols as f32 - 1.0)) / cols as f32;
    let card_h = (height - 64.0 - gap * (rows as f32 - 1.0)) / rows as f32;
    for r in 0..rows {
        for c in 0..cols {
            let x = 32.0 + c as f32 * (card_w + gap);
            let y = 32.0 + r as f32 * (card_h + gap);
            let fill = if (r + c) % 3 == 0 {
                color_srgb(38, 44, 58, 1.0)
            } else if (r + c) % 3 == 1 {
                color_srgb(44, 52, 68, 0.92)
            } else {
                color_srgb(52, 66, 94, 1.0)
            };
            push_card(
                &mut list,
                Rect::new(x, y, card_w, card_h),
                fill,
                Corners::all(8.0),
                1.0,
                color_srgb(68, 78, 98, 1.0),
            );
        }
    }
    list.push(DrawCmd::PopClip);
    list
}

fn build_dense_text_page(width: f32, height: f32, scale: f32) -> (DrawList, TextLayoutCache) {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(ttf_noto_sans::REGULAR);
    let mut list = DrawList::new();
    list.set_font_scope(cache.font_scope());
    list.push(DrawCmd::SdfQuad {
        bounds: Rect::new(0.0, 0.0, width, height),
        fill: color_srgb(20, 22, 27, 1.0),
        border_width: BorderWidths::default(),
        paint: None,
        opacity: 1.0,
    });
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        24.0,
        24.0,
        width - 48.0,
        height - 48.0,
    ))));
    let style = TextStyle::default().with(|s| {
        s.font_size = fret_core::layout::Length::Px(14.0);
    });
    let sample_lines = [
        "fn render_span(dst: &mut [Pixel], src: Pixel, clip: Rect) -> usize { // hot software raster loop",
        "    let inner = clip.intersection(bounds); // zero-alloc linear premultiplied compositing",
        "    for row in inner.y0..inner.y1 { paint_row_span(dst, row, src); } // auto-vectorized",
        "    // Fret CPU rasterizer benchmark: 1,500+ snapped monochrome glyphs across clipped rows",
    ];
    let mut paragraph = ShapedParagraph::default();
    for row in 0..42 {
        let y = 32.0 + row as f32 * 24.0;
        let line = format!("{:03}  {}", row + 1, sample_lines[row % sample_lines.len()]);
        cache.shape_paragraph(
            &ParagraphShapeRequest::new(&line, style.clone()).with_scale_factor(scale),
            &mut paragraph,
        );
        let color = if row % 4 == 0 {
            color_srgb(152, 195, 121, 1.0)
        } else if row % 4 == 1 {
            color_srgb(97, 175, 239, 1.0)
        } else {
            color_srgb(220, 224, 232, 1.0)
        };
        paragraph
            .emit_draw_list([32.0, y], color, &mut list)
            .expect("emit glyphs");
    }
    list.push(DrawCmd::PopClip);
    assert_eq!(
        list.glyphs()[0].key.size_px_q4,
        (14.0 * scale * 16.0) as u16
    );
    (list, cache)
}

fn build_cursor_damage_with_shadow(width: f32, height: f32) -> DrawList {
    let mut list = build_solid_cards_200(width, height);
    // Unrelated shadowed toast in top-right corner
    let effect = list.push_layer_effect(LayerEffect::default().with_drop_shadow(DropShadow::new(
        [0.0, 8.0],
        14.0,
        color_srgb(0, 0, 0, 0.45),
    )));
    let toast = Rect::new(width - 340.0, 24.0, 316.0, 72.0);
    list.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::SrcOver,
        bounds: toast,
        effect: Some(effect),
    });
    push_card(
        &mut list,
        toast,
        color_srgb(48, 56, 72, 1.0),
        Corners::all(10.0),
        0.0,
        Color::TRANSPARENT,
    );
    list.push(DrawCmd::PopLayer);

    list
}

fn add_cursor(list: &mut DrawList, height: f32) -> DamageRegion {
    // Blinking 2x18 cursor in bottom-left area (far from toast)
    let cursor = Rect::new(64.0, height - 120.0, 2.0, 18.0);
    list.push(DrawCmd::SdfQuad {
        bounds: cursor,
        fill: color_srgb(255, 255, 255, 1.0),
        border_width: BorderWidths::default(),
        paint: None,
        opacity: 1.0,
    });
    DamageRegion::from(cursor)
}

fn build_backdrop_blur_cards(width: f32, height: f32) -> DrawList {
    let mut list = build_solid_cards_200(width, height);
    for i in 0..6 {
        let col = (i % 3) as f32;
        let row = (i / 3) as f32;
        let bounds = Rect::new(120.0 + col * 540.0, 140.0 + row * 420.0, 440.0, 320.0);
        list.push(DrawCmd::BackdropBlur {
            bounds,
            corners: Corners::all(16.0),
            radius: 12.0,
            opacity: 0.92,
            saturation: 1.2,
        });
        push_card(
            &mut list,
            bounds,
            color_srgb(28, 34, 48, 0.45),
            Corners::all(16.0),
            1.0,
            color_srgb(255, 255, 255, 0.24),
        );
    }
    list
}

fn build_layer_gaussian_drop_shadow(width: f32, height: f32) -> DrawList {
    let mut list = DrawList::new();
    list.push(DrawCmd::SdfQuad {
        bounds: Rect::new(0.0, 0.0, width, height),
        fill: color_srgb(24, 27, 34, 1.0),
        border_width: BorderWidths::default(),
        paint: None,
        opacity: 1.0,
    });
    for i in 0..8 {
        let col = (i % 4) as f32;
        let row = (i / 4) as f32;
        let bounds = Rect::new(80.0 + col * 440.0, 100.0 + row * 440.0, 360.0, 320.0);
        let effect = list.push_layer_effect(
            LayerEffect::default()
                .with_blur(if i % 2 == 0 { 6.0 } else { 0.0 })
                .with_drop_shadow(DropShadow::new(
                    [0.0, 10.0],
                    14.0,
                    color_srgb(0, 0, 0, 0.45),
                )),
        );
        list.push(DrawCmd::PushLayer {
            opacity: 1.0,
            blend_mode: BlendMode::SrcOver,
            bounds,
            effect: Some(effect),
        });
        push_card(
            &mut list,
            bounds,
            color_srgb(58, 72, 104, 1.0),
            Corners::all(14.0),
            0.0,
            Color::TRANSPARENT,
        );
        list.push(DrawCmd::PopLayer);
    }
    list
}

fn build_world_panel() -> (DrawList, UiSurface, [[f32; 4]; 4]) {
    let mut list = DrawList::new();
    push_card(
        &mut list,
        Rect::new(0.0, 0.0, 512.0, 288.0),
        color_srgb(24, 34, 54, 0.92),
        Corners::all(16.0),
        2.0,
        color_srgb(120, 190, 255, 0.8),
    );
    for i in 0..8 {
        push_card(
            &mut list,
            Rect::new(28.0, 28.0 + i as f32 * 30.0, 456.0 - i as f32 * 24.0, 20.0),
            color_srgb(74, 152, 240, 1.0),
            Corners::all(6.0),
            0.0,
            Color::TRANSPARENT,
        );
    }
    let surface = UiSurface::WorldSpace3D {
        width: 512.0,
        height: 288.0,
        pixels_per_unit: 256.0,
        raster_scale: 1.0,
        model_matrix: [
            [0.92, 0.0, 0.39, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [-0.39, 0.0, 0.92, 0.0],
            [-1.0, -0.55, -2.6, 1.0],
        ],
    };
    let aspect = 1280.0 / 720.0;
    let fov_y = 60.0_f32.to_radians();
    let f = 1.0 / (fov_y * 0.5).tan();
    let near = 0.1_f32;
    let far = 100.0_f32;
    let view_projection = [
        [f / aspect, 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, far / (near - far), -1.0],
        [0.0, 0.0, (near * far) / (near - far), 0.0],
    ];
    (list, surface, view_projection)
}

fn build_cpui_hello_800x600(scale: f32) -> (DrawList, TextLayoutCache) {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(ttf_noto_sans::REGULAR);
    let mut list = DrawList::new();
    list.set_font_scope(cache.font_scope());
    let width = 800.0;
    let height = 600.0;
    list.push(DrawCmd::SdfQuad {
        bounds: Rect::new(0.0, 0.0, width, height),
        fill: color_srgb(255, 255, 255, 1.0),
        border_width: BorderWidths::default(),
        paint: None,
        opacity: 1.0,
    });
    let mut paragraph = ShapedParagraph::default();
    let emit = |cache: &mut TextLayoutCache,
                paragraph: &mut ShapedParagraph,
                list: &mut DrawList,
                text: &str,
                size: f32,
                pos: [f32; 2],
                color: Color| {
        let style = TextStyle::default().with(|s| {
            s.font_size = fret_core::layout::Length::Px(size);
        });
        cache.shape_paragraph(
            &ParagraphShapeRequest::new(text, style).with_scale_factor(scale),
            paragraph,
        );
        paragraph
            .emit_draw_list(pos, color, list)
            .expect("emit hello text");
    };
    let ink = color_srgb(24, 24, 27, 1.0);
    let muted = color_srgb(113, 113, 122, 1.0);
    emit(
        &mut cache,
        &mut paragraph,
        &mut list,
        "Hello, Fret CPU",
        22.0,
        [24.0, 24.0],
        ink,
    );
    emit(
        &mut cache,
        &mut paragraph,
        &mut list,
        "Pure CPU software UI rendering without creating a GPU context.",
        14.0,
        [24.0, 62.0],
        muted,
    );
    push_card(
        &mut list,
        Rect::new(24.0, 96.0, 112.0, 34.0),
        color_srgb(37, 99, 235, 1.0),
        Corners::all(6.0),
        0.0,
        Color::TRANSPARENT,
    );
    emit(
        &mut cache,
        &mut paragraph,
        &mut list,
        "Click 42",
        14.0,
        [48.0, 104.0],
        color_srgb(255, 255, 255, 1.0),
    );
    push_card(
        &mut list,
        Rect::new(144.0, 96.0, 132.0, 34.0),
        color_srgb(244, 244, 245, 1.0),
        Corners::all(6.0),
        1.0,
        color_srgb(228, 228, 231, 1.0),
    );
    emit(
        &mut cache,
        &mut paragraph,
        &mut list,
        "Secondary",
        14.0,
        [170.0, 104.0],
        ink,
    );
    push_card(
        &mut list,
        Rect::new(288.0, 104.0, 18.0, 18.0),
        color_srgb(255, 255, 255, 1.0),
        Corners::all(4.0),
        1.0,
        color_srgb(161, 161, 170, 1.0),
    );
    emit(
        &mut cache,
        &mut paragraph,
        &mut list,
        "I understand",
        14.0,
        [314.0, 104.0],
        ink,
    );
    push_card(
        &mut list,
        Rect::new(24.0, 144.0, 336.0, 34.0),
        color_srgb(255, 255, 255, 1.0),
        Corners::all(6.0),
        1.0,
        color_srgb(212, 212, 216, 1.0),
    );
    emit(
        &mut cache,
        &mut paragraph,
        &mut list,
        "Type text here...",
        14.0,
        [34.0, 152.0],
        muted,
    );
    push_card(
        &mut list,
        Rect::new(368.0, 144.0, 76.0, 34.0),
        color_srgb(244, 244, 245, 1.0),
        Corners::all(6.0),
        1.0,
        color_srgb(228, 228, 231, 1.0),
    );
    emit(
        &mut cache,
        &mut paragraph,
        &mut list,
        "Send",
        14.0,
        [388.0, 152.0],
        ink,
    );
    emit(
        &mut cache,
        &mut paragraph,
        &mut list,
        "Content: deterministic CPU layout & linear rasterization",
        14.0,
        [24.0, 194.0],
        muted,
    );
    (list, cache)
}

const LIST_TOP: f32 = 48.0;

fn build_cpui_list_6k(scale: f32, scroll: Option<f32>) -> (DrawList, TextLayoutCache) {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(ttf_noto_sans::REGULAR);
    let mut list = DrawList::new();
    list.set_font_scope(cache.font_scope());
    let width = 2764.0;
    let height = 1660.0;
    list.push(DrawCmd::SdfQuad {
        bounds: Rect::new(0.0, 0.0, width, height),
        fill: color_srgb(255, 255, 255, 1.0),
        border_width: BorderWidths::default(),
        paint: None,
        opacity: 1.0,
    });
    let mut paragraph = ShapedParagraph::default();
    let heading_style = TextStyle::default().with(|s| {
        s.font_size = fret_core::layout::Length::Px(20.0);
    });
    cache.shape_paragraph(
        &ParagraphShapeRequest::new("100000 rows", heading_style).with_scale_factor(scale),
        &mut paragraph,
    );
    paragraph
        .emit_draw_list([16.0, 12.0], color_srgb(24, 24, 27, 1.0), &mut list)
        .expect("emit list header");
    let row_style = TextStyle::default().with(|s| {
        s.font_size = fret_core::layout::Length::Px(13.0);
    });
    let row_h = 28.0;
    // Fractional coverage of a colored edge would receive screen-space dithering.
    let badge = if scroll.is_some() {
        Color::from_srgb8(0, 0, 255, 255)
    } else {
        color_srgb(53, 116, 240, 1.0)
    };
    let scroll = scroll.unwrap_or_default();
    let top = LIST_TOP;
    let visible_rows = ((height - top + scroll) / row_h).ceil() as usize;
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        0.0,
        top,
        width,
        height - top,
    ))));
    for i in 0..visible_rows {
        let y = top + i as f32 * row_h - scroll;
        if i % 2 == 1 {
            list.push(DrawCmd::SdfQuad {
                bounds: Rect::new(0.0, y, width, row_h),
                fill: color_srgb(246, 248, 250, 1.0),
                border_width: BorderWidths::default(),
                paint: None,
                opacity: 1.0,
            });
        }
        let line = format!(
            "{:>6}  Row {}: CPU compositing, rasterize only visible rows",
            i + 1,
            i + 1
        );
        cache.shape_paragraph(
            &ParagraphShapeRequest::new(&line, row_style.clone()).with_scale_factor(scale),
            &mut paragraph,
        );
        paragraph
            .emit_draw_list([16.0, y + 6.0], color_srgb(36, 41, 47, 1.0), &mut list)
            .expect("emit list row");
        push_card(
            &mut list,
            Rect::new(width - 76.0, y + 9.0, 60.0, 10.0),
            badge,
            Corners::all(3.0),
            0.0,
            Color::TRANSPARENT,
        );
    }
    list.push(DrawCmd::PopClip);
    (list, cache)
}

fn build_cpui_shadowed_cards_6k(scale: f32, scroll: Option<f32>) -> (DrawList, TextLayoutCache) {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(ttf_noto_sans::REGULAR);
    let mut list = DrawList::new();
    list.set_font_scope(cache.font_scope());
    let width = 2764.0;
    let height = 1660.0;
    list.push(DrawCmd::SdfQuad {
        bounds: Rect::new(0.0, 0.0, width, height),
        fill: color_srgb(244, 244, 245, 1.0),
        border_width: BorderWidths::default(),
        paint: None,
        opacity: 1.0,
    });
    let mut paragraph = ShapedParagraph::default();
    let title_style = TextStyle::default().with(|s| {
        s.font_size = fret_core::layout::Length::Px(16.0);
    });
    let body_style = TextStyle::default().with(|s| {
        s.font_size = fret_core::layout::Length::Px(13.0);
    });
    let card_h = 84.0;
    let gap = 12.0;
    // Include the partially visible bottom card in both scrolling states.
    let inset = if scroll.is_some() { 16.0 } else { 32.0 };
    let visible = ((height - inset + scroll.unwrap_or_default()) / (card_h + gap)).ceil() as usize;
    let mut deco = QuadDecoration::default();
    deco.shadows.push(BoxShadow::new(
        [0.0, 3.0],
        8.0,
        0.0,
        color_srgb(0, 0, 0, 0.10),
        false,
    ));
    let deco_id = list.push_decoration(&deco);
    let mut paint = QuadPaint::default();
    paint.corners = Corners::all(8.0);
    paint.border_color = color_srgb(228, 228, 231, 1.0);
    paint.decoration = Some(deco_id);
    for i in 0..visible {
        let y = 16.0 + i as f32 * (card_h + gap) - scroll.unwrap_or_default();
        let bounds = Rect::new(16.0, y, width - 32.0, card_h);
        if scroll.is_some() {
            // Separate the black shadow and outline from the white face so that
            // antialiased edges remain independent of screen-space dithering.
            list.push_quad(
                bounds,
                color_srgb(0, 0, 0, 0.14),
                BorderWidths::default(),
                1.0,
                paint,
            );
            push_card(
                &mut list,
                Rect::new(17.0, y + 1.0, width - 34.0, card_h - 2.0),
                Color::WHITE,
                Corners::all(7.0),
                0.0,
                Color::TRANSPARENT,
            );
        } else {
            list.push_quad(
                bounds,
                color_srgb(255, 255, 255, 1.0),
                BorderWidths::all(1.0),
                1.0,
                paint,
            );
        }
        let title = format!("Card {}", i + 1);
        cache.shape_paragraph(
            &ParagraphShapeRequest::new(&title, title_style.clone()).with_scale_factor(scale),
            &mut paragraph,
        );
        paragraph
            .emit_draw_list([28.0, y + 12.0], color_srgb(24, 24, 27, 1.0), &mut list)
            .expect("emit card title");
        cache.shape_paragraph(
            &ParagraphShapeRequest::new(
                "CPU compositing with rounded cards, borders and soft elevation shadows",
                body_style.clone(),
            )
            .with_scale_factor(scale),
            &mut paragraph,
        );
        paragraph
            .emit_draw_list([28.0, y + 42.0], color_srgb(113, 113, 122, 1.0), &mut list)
            .expect("emit card body");
    }
    (list, cache)
}

#[allow(clippy::too_many_arguments)]
fn bench_2d(
    workload: &'static str,
    list: &DrawList,
    width: u32,
    height: u32,
    scale: f32,
    threads: usize,
    blink: Option<(&DrawList, DamageRegion)>,
    fonts: &dyn FontResolver,
) -> CpuBenchRow {
    let mut renderer = CpuUiRenderer::new();
    renderer.set_threads(threads);
    renderer.set_clear_color(color_srgb(16, 18, 22, 1.0));
    let stride = width as usize * 4;
    let mut pixels = vec![0u8; stride * height as usize];

    let damage = blink.map_or(DamageRegion::FULL, |(_, damage)| damage);
    let frame = |i: usize| match blink {
        Some((hidden, _)) if i % 2 == 1 => hidden,
        _ => list,
    };
    let mut draw = |pixels: &mut [u8], list: &DrawList, damage| {
        renderer
            .render(
                list,
                CpuTarget::new(
                    pixels,
                    width,
                    height,
                    stride,
                    CpuPixelFormat::Rgba8Srgb,
                    scale,
                ),
                damage,
                fonts,
            )
            .expect("2D render")
    };
    if let Some((hidden, _)) = blink {
        draw(&mut pixels, hidden, DamageRegion::FULL);
    }
    let samples = sample_frames(|i| draw(&mut pixels, frame(i), damage));
    if blink.is_some() {
        let mut expected = vec![0; pixels.len()];
        let next = WARMUP_FRAMES + SAMPLE_FRAMES;
        draw(&mut expected, frame(next - 1), DamageRegion::FULL);
        assert!(
            pixels == expected,
            "last measured cursor frame differs from full repaint"
        );
        draw(&mut pixels, frame(next), damage);
        draw(&mut expected, frame(next), DamageRegion::FULL);
        assert!(
            pixels == expected,
            "opposite cursor state differs from full repaint"
        );
    }
    samples.row(workload, [width, height], scale, threads, fnv1a_64(pixels))
}

struct Samples {
    times_ms: Vec<f64>,
    max_alloc_bytes: u64,
    max_alloc_count: u64,
    last_stats: CpuFrameStats,
}

fn sample_frames(mut draw: impl FnMut(usize) -> CpuFrameStats) -> Samples {
    let mut last_stats = Default::default();
    for i in 0..WARMUP_FRAMES {
        last_stats = draw(i);
    }

    let mut times_ms = Vec::with_capacity(SAMPLE_FRAMES);
    let mut max_alloc_bytes = 0u64;
    let mut max_alloc_count = 0u64;
    for i in 0..SAMPLE_FRAMES {
        let start = Instant::now();
        let info = allocation_counter::measure(|| {
            last_stats = draw(WARMUP_FRAMES + i);
        });
        times_ms.push(start.elapsed().as_secs_f64() * 1_000.0);
        max_alloc_bytes = max_alloc_bytes.max(info.bytes_total);
        max_alloc_count = max_alloc_count.max(info.count_total);
    }
    Samples {
        times_ms,
        max_alloc_bytes,
        max_alloc_count,
        last_stats,
    }
}

impl Samples {
    fn assert_no_allocations(&self, workload: &str) {
        assert_eq!(
            (self.max_alloc_bytes, self.max_alloc_count),
            (0, 0),
            "{workload} allocated on the caller during steady state"
        );
    }

    fn row(
        self,
        workload: &'static str,
        [width, height]: [u32; 2],
        scale: f32,
        threads: usize,
        checksum: u64,
    ) -> CpuBenchRow {
        let Self {
            mut times_ms,
            max_alloc_bytes,
            max_alloc_count,
            last_stats,
        } = self;
        times_ms.sort_by(f64::total_cmp);
        let median_ms = percentile(&times_ms, 0.50);
        let p95_ms = percentile(&times_ms, 0.95);
        let min_ms = times_ms[0];
        let mpx_per_sec = if median_ms > 0.0 {
            (last_stats.pixels_touched as f64 / 1_000_000.0) / (median_ms / 1_000.0)
        } else {
            0.0
        };
        CpuBenchRow {
            workload,
            width,
            height,
            scale,
            threads,
            median_ms,
            p95_ms,
            min_ms,
            mpx_per_sec,
            pixels_touched: last_stats.pixels_touched,
            commands_drawn: last_stats.commands_drawn,
            steady_max_alloc_bytes: max_alloc_bytes,
            steady_max_alloc_count: max_alloc_count,
            checksum_fnv64: format!("{checksum:016x}"),
        }
    }
}

fn bench_scroll(
    workload: &'static str,
    top: f32,
    build: impl Fn(f32) -> (DrawList, TextLayoutCache),
) -> CpuBenchRow {
    const WIDTH: u32 = 5528;
    const HEIGHT: u32 = 3320;
    const SCALE: f32 = 2.0;
    const THREADS: usize = 4;
    const STEP_PX: i32 = 14;
    let viewport = Rect::new(0.0, top, WIDTH as f32 / SCALE, HEIGHT as f32 / SCALE - top);
    let frames = [build(0.0), build(STEP_PX as f32 / SCALE)];
    let mut renderer = CpuUiRenderer::new();
    renderer.set_threads(THREADS);
    let stride = WIDTH as usize * 4;
    let mut pixels = vec![0u8; stride * HEIGHT as usize];
    let mut draw = |pixels: &mut [u8], i: usize, scroll: bool| {
        let (list, fonts) = &frames[i % 2];
        let mut target = CpuTarget::new(
            pixels,
            WIDTH,
            HEIGHT,
            stride,
            CpuPixelFormat::Rgba8Srgb,
            SCALE,
        );
        let damage = if scroll {
            let dy = if i % 2 == 1 { -STEP_PX } else { STEP_PX };
            scroll_pixels(&mut target, viewport, [0, dy]).expect("scroll viewport")
        } else {
            DamageRegion::FULL
        };
        renderer
            .render(list, target, damage, fonts)
            .expect("render scroll frame")
    };
    // Start at the scrolled offset so the final measured step moves up by 7 logical pixels.
    draw(&mut pixels, 1, false);
    let samples = sample_frames(|i| draw(&mut pixels, i, true));
    samples.assert_no_allocations(workload);
    assert_eq!(
        samples.last_stats.pixels_touched,
        WIDTH as usize * STEP_PX as usize
    );
    let mut expected = vec![0; pixels.len()];
    let last = WARMUP_FRAMES + SAMPLE_FRAMES - 1;
    let checksum = fnv1a_64(pixels.iter().copied());
    for i in [last, last + 1] {
        if i != last {
            draw(&mut pixels, i, true);
        }
        draw(&mut expected, i, false);
        if let Some(index) = pixels.iter().zip(&expected).position(|(a, b)| a != b) {
            panic!(
                "{workload} frame {i} differs from full repaint at ({}, {}): {} vs {}",
                index % stride / 4,
                index / stride,
                pixels[index],
                expected[index]
            );
        }
    }
    samples.row(workload, [WIDTH, HEIGHT], SCALE, THREADS, checksum)
}

fn bench_xrgb(list: &DrawList, fonts: &dyn FontResolver) -> CpuBenchRow {
    const WORKLOAD: &str = "CpuiHello800x600_2x_Xrgb32";
    let [width, height] = [1600, 1200];
    let mut renderer = CpuUiRenderer::new();
    let mut pixels = vec![0u32; (width * height) as usize];
    let samples = sample_frames(|_| {
        let target = CpuTarget::from_xrgb32(&mut pixels, width, height, width as usize, 2.0);
        renderer
            .render(list, target, DamageRegion::FULL, fonts)
            .expect("render XRGB frame")
    });
    samples.assert_no_allocations(WORKLOAD);
    let mut expected = vec![0u8; pixels.len() * 4];
    let target = CpuTarget::new(
        &mut expected,
        width,
        height,
        width as usize * 4,
        CpuPixelFormat::Rgba8Srgb,
        2.0,
    );
    renderer
        .render(list, target, DamageRegion::FULL, fonts)
        .expect("render reference frame");
    assert!(
        pixels
            .iter()
            .zip(expected.as_chunks::<4>().0)
            .all(|(&word, rgba)| word == u32::from_be_bytes([0, rgba[0], rgba[1], rgba[2]])),
        "opaque XRGB frame differs from RGBA repaint"
    );
    let checksum = fnv1a_64(pixels.into_iter().flat_map(u32::to_le_bytes));
    samples.row(WORKLOAD, [width, height], 2.0, 1, checksum)
}

fn bench_world(
    workload: &'static str,
    list: &DrawList,
    surface: UiSurface,
    view_projection: [[f32; 4]; 4],
    width: u32,
    height: u32,
    fonts: &dyn FontResolver,
) -> CpuBenchRow {
    let mut renderer = CpuUiRenderer::new();
    renderer.set_clear_color(color_srgb(16, 18, 22, 1.0));
    let stride = width as usize * 4;
    let mut pixels = vec![0u8; stride * height as usize];
    let mut last_stats = Default::default();
    for _ in 0..WARMUP_FRAMES {
        last_stats = renderer
            .render_world(
                list,
                CpuTarget::new(
                    &mut pixels,
                    width,
                    height,
                    stride,
                    CpuPixelFormat::Rgba8Srgb,
                    1.0,
                ),
                surface,
                view_projection,
                fonts,
            )
            .expect("warmup world render");
    }
    let mut times_ms = Vec::with_capacity(SAMPLE_FRAMES);
    let mut max_alloc_bytes = 0u64;
    let mut max_alloc_count = 0u64;
    for _ in 0..SAMPLE_FRAMES {
        let start = Instant::now();
        let info = allocation_counter::measure(|| {
            last_stats = renderer
                .render_world(
                    list,
                    CpuTarget::new(
                        &mut pixels,
                        width,
                        height,
                        stride,
                        CpuPixelFormat::Rgba8Srgb,
                        1.0,
                    ),
                    surface,
                    view_projection,
                    fonts,
                )
                .expect("measured world render");
        });
        times_ms.push(start.elapsed().as_secs_f64() * 1_000.0);
        max_alloc_bytes = max_alloc_bytes.max(info.bytes_total);
        max_alloc_count = max_alloc_count.max(info.count_total);
    }
    times_ms.sort_by(f64::total_cmp);
    let median_ms = percentile(&times_ms, 0.50);
    let p95_ms = percentile(&times_ms, 0.95);
    let min_ms = times_ms[0];
    let mpx_per_sec = if median_ms > 0.0 {
        (last_stats.pixels_touched as f64 / 1_000_000.0) / (median_ms / 1_000.0)
    } else {
        0.0
    };
    CpuBenchRow {
        workload,
        width,
        height,
        scale: 1.0,
        threads: 1,
        median_ms,
        p95_ms,
        min_ms,
        mpx_per_sec,
        pixels_touched: last_stats.pixels_touched,
        commands_drawn: last_stats.commands_drawn,
        steady_max_alloc_bytes: max_alloc_bytes,
        steady_max_alloc_count: max_alloc_count,
        checksum_fnv64: format!("{:016x}", fnv1a_64(pixels)),
    }
}

fn main() {
    let empty_fonts = font_resolver(|_| None);
    let solid_200 = build_solid_cards_200(1920.0, 1080.0);
    let (text_page, text_cache) = build_dense_text_page(1920.0, 1080.0, 1.0);
    let solid_2x = build_solid_cards_200(960.0, 540.0);
    let (text_2x, cache_2x) = build_dense_text_page(960.0, 540.0, 2.0);
    let hidden = build_cursor_damage_with_shadow(1920.0, 1080.0);
    let mut cursor_list = build_cursor_damage_with_shadow(1920.0, 1080.0);
    let cursor_damage = add_cursor(&mut cursor_list, 1080.0);
    let backdrop_list = build_backdrop_blur_cards(1920.0, 1080.0);
    let gaussian_list = build_layer_gaussian_drop_shadow(1920.0, 1080.0);
    let (world_list, world_surface, world_vp) = build_world_panel();
    let (cpui_hello, cpui_hello_cache) = build_cpui_hello_800x600(2.0);
    let (cpui_list_6k, cpui_list_6k_cache) = build_cpui_list_6k(2.0, None);
    let (cpui_cards_6k, cpui_cards_6k_cache) = build_cpui_shadowed_cards_6k(2.0, None);

    let rows = vec![
        bench_2d(
            "SolidCards200",
            &solid_200,
            1920,
            1080,
            1.0,
            1,
            None,
            &empty_fonts,
        ),
        bench_2d(
            "SolidCards200_MT4",
            &solid_200,
            1920,
            1080,
            1.0,
            4,
            None,
            &empty_fonts,
        ),
        bench_2d(
            "DenseTextPage",
            &text_page,
            1920,
            1080,
            1.0,
            1,
            None,
            &text_cache,
        ),
        bench_2d(
            "SolidCards200_2x",
            &solid_2x,
            1920,
            1080,
            2.0,
            1,
            None,
            &empty_fonts,
        ),
        bench_2d(
            "DenseTextPage_2x",
            &text_2x,
            1920,
            1080,
            2.0,
            1,
            None,
            &cache_2x,
        ),
        bench_2d(
            "CursorDamageWithShadow",
            &cursor_list,
            1920,
            1080,
            1.0,
            1,
            Some((&hidden, cursor_damage)),
            &empty_fonts,
        ),
        bench_2d(
            "BackdropBlurCards",
            &backdrop_list,
            1920,
            1080,
            1.0,
            1,
            None,
            &empty_fonts,
        ),
        bench_2d(
            "LayerGaussianDropShadow",
            &gaussian_list,
            1920,
            1080,
            1.0,
            1,
            None,
            &empty_fonts,
        ),
        bench_world(
            "WorldSpacePanel3D",
            &world_list,
            world_surface,
            world_vp,
            1280,
            720,
            &empty_fonts,
        ),
        bench_2d(
            "CpuiHello800x600_2x",
            &cpui_hello,
            1600,
            1200,
            2.0,
            1,
            None,
            &cpui_hello_cache,
        ),
        bench_2d(
            "CpuiList6K_2x",
            &cpui_list_6k,
            5528,
            3320,
            2.0,
            1,
            None,
            &cpui_list_6k_cache,
        ),
        bench_2d(
            "CpuiList6K_2x_MT4",
            &cpui_list_6k,
            5528,
            3320,
            2.0,
            4,
            None,
            &cpui_list_6k_cache,
        ),
        bench_2d(
            "CpuiShadowedCards6K_2x_MT4",
            &cpui_cards_6k,
            5528,
            3320,
            2.0,
            4,
            None,
            &cpui_cards_6k_cache,
        ),
        bench_scroll("CpuiListScroll6K_2x", LIST_TOP, |scroll| {
            build_cpui_list_6k(2.0, Some(scroll))
        }),
        bench_scroll("CpuiShadowedCardsScroll6K_2x", 0.0, |scroll| {
            build_cpui_shadowed_cards_6k(2.0, Some(scroll))
        }),
        bench_xrgb(&cpui_hello, &cpui_hello_cache),
    ];

    if std::env::args().any(|a| a == "--json") {
        println!("{}", serde_json::to_string_pretty(&rows).unwrap());
        return;
    }

    println!(
        "| Workload | Res | Scale | T | p50 (ms) | p95 (ms) | Mpx/s | Touched | Caller Alloc (max bytes / count) | FNV64 |"
    );
    println!("| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |");
    for r in &rows {
        println!(
            "| `{}` | {}×{} | {:.1}× | {} | {:.3} | {:.3} | {:.1} | {} | {} B ({}) | `{}` |",
            r.workload,
            r.width,
            r.height,
            r.scale,
            r.threads,
            r.median_ms,
            r.p95_ms,
            r.mpx_per_sec,
            r.pixels_touched,
            r.steady_max_alloc_bytes,
            r.steady_max_alloc_count,
            r.checksum_fnv64,
        );
    }
}
