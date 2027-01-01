use fret_core::text::TextLayoutCache;
use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_editor::*;
use fret_render::{DamageRegion, DrawList, Rect};

const MONO: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf"
));
const INTER: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../registries/fret-ui-app/fonts/InterVariable.ttf"
));
fn scene_cache() -> TextLayoutCache {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for font in [MONO, INTER] {
        assert_eq!(cache.register_font_bytes(font), 1);
    }
    cache
}
fn render(
    name: &str,
    width: u32,
    height: u32,
    list: &DrawList,
    cache: &TextLayoutCache,
) -> (Vec<u8>, fret_cpu::CpuFrameStats) {
    assert!(list.is_balanced());
    let stride = width as usize * 4;
    let mut pixels = vec![0; stride * height as usize];
    let stats = CpuUiRenderer::default()
        .render(
            list,
            CpuTarget {
                pixels: &mut pixels,
                width,
                height,
                stride,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor: 1.,
            },
            DamageRegion::FULL,
            cache,
        )
        .unwrap();
    if !name.is_empty()
        && let Some(dir) = std::env::var_os("FRET_STICKY_SCROLL_ARTIFACT_DIR")
    {
        std::fs::create_dir_all(&dir).unwrap();
        let file = std::fs::File::create(std::path::PathBuf::from(dir).join(name)).unwrap();
        let mut png = png::Encoder::new(file, width, height);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
    }
    (pixels, stats)
}
const SIZE: [u32; 2] = [700, 340];
fn bounds() -> Rect {
    Rect::new(0., 0., SIZE[0] as f32, SIZE[1] as f32)
}
fn scene(light: bool) -> (EditorView, TextLayoutCache, StickyScrollHandle, LayerHandle) {
    let mut theme = if light {
        EditorTheme::light()
    } else {
        EditorTheme::dark()
    };
    theme.background = if light {
        fret_render::Color::WHITE
    } else {
        fret_render::Color::from_srgb8(30, 31, 34, 255)
    };
    let mut source = String::from("mod workspace {\n\tpub fn collect_symbols(input: &str) {\n");
    for i in 0..64 {
        source.push_str(&format!(
            "\t\tlet item_{i} = index.lookup(\"scope_{i}\");\n"
        ));
    }
    source.push_str("\t}\n");
    source.push_str(&"\t// Next declaration\n".repeat(24));
    source.push_str("}\n");
    let config = EditorViewConfig::default().with(|c| {
        c.show_minimap = false;
        c.font_size = 16.;
    });
    let mut view = EditorView::with_grammar(&source, Box::new(RustGrammar), config, theme);
    let layer = StickyScrollLayer::default();
    let observer = layer.handle();
    let handle = view.add_layer(layer);
    let layer = observer;
    let mut cache = scene_cache();
    view.prepare_frame(bounds(), &mut cache);
    view.scroll_line_to_viewport_y(20, 0.);
    view.prepare_frame(bounds(), &mut cache);
    assert_eq!(view.snapshot().first_visible_line(), Some(20));
    assert_eq!(view.snapshot().overlay_hits().len(), 2);
    (view, cache, layer, handle)
}
fn verify(pixels: &[u8], v: &EditorView, light: bool) {
    let f = v.snapshot();
    let r = f.overlay_hits()[1].bounds();
    let y = (r.y + r.height).round() as usize;
    let pixel = |x: usize, y: usize| {
        let i = (y * SIZE[0] as usize + x) * 4;
        &pixels[i..i + 3]
    };
    let bg = if light { [247, 248, 250] } else { [35, 37, 42] };
    assert_eq!(pixel(640, 2), bg);
    assert_eq!(
        pixel(640, y - 1),
        if light { [211, 213, 219] } else { [57, 59, 64] }
    );
    assert!(pixel(640, y)[0] < pixel(640, y + 8)[0]);
    let g = f.regions().gutter_rect;
    let divider = if light { [218, 224, 234] } else { [38, 44, 56] };
    for row in 0..y - 1 {
        assert_eq!(pixel((g.x + g.width - 1.) as usize, row), divider);
    }
    let num = f.regions().line_number_rect;
    let has_ink = |x: std::ops::Range<usize>, top: usize, end: usize| {
        (top..end).any(|i| x.clone().any(|j| pixel(j, i)[0].abs_diff(bg[0]) > 50))
    };
    for row in 0..2 {
        let start = row * y / 2;
        let end = start + y / 2 - 1;
        assert!(has_ink(
            num.x as usize..(num.x + num.width - 5.) as usize,
            start,
            end
        ));
        assert!(has_ink(f.regions().code_rect.x as usize..480, start, end));
    }
}
#[test]
fn dark_and_light_cpu_headers() {
    for light in [false, true] {
        let (mut v, mut cache, _, _) = scene(light);
        let mut list = DrawList::new();
        v.paint(bounds(), 1., &mut cache, &mut list);
        let (pixels, _) = render(
            if light { "light.png" } else { "dark.png" },
            SIZE[0],
            SIZE[1],
            &list,
            &cache,
        );
        verify(&pixels, &v, light);
    }
}
#[cfg(feature = "gpu-tests")]
#[test]
fn gpu_sticky_scroll_parity() {
    use fret_test::golden::{CpuCapture, GoldenRenderer, GoldenTolerance, RgbaImage};
    let mut renderer = GoldenRenderer::new().unwrap();
    for light in [false, true] {
        let (mut v, mut cache, _, _) = scene(light);
        let mut list = DrawList::new();
        v.paint(bounds(), 1., &mut cache, &mut list);
        let name = if light { "light.png" } else { "dark.png" };
        let (pixels, stats) = render(name, SIZE[0], SIZE[1], &list, &cache);
        let cpu = CpuCapture {
            image: RgbaImage::from_rgba8(SIZE, pixels).unwrap(),
            stats,
        };
        let gpu = renderer
            .capture_draw_list_with_resolver(&list, SIZE, 1., &cache)
            .unwrap();
        gpu.assert_cpu_parity(
            name,
            &cpu,
            GoldenTolerance {
                max_channel_delta: 24,
                max_differing_pixels: SIZE[0] as usize * SIZE[1] as usize / 100,
            },
        )
        .unwrap();
    }
}
#[test]
fn warm_scroll_push_up_jump_and_remove() {
    let (mut v, mut cache, layer, handle) = scene(false);
    let mut draw = DrawList::new();
    let narrow = Rect::new(0., 0., 300., 340.);
    v.prepare_frame(narrow, &mut cache);
    let mut scroll = || {
        for i in 0..8 {
            v.set_scroll(i as f64, 480. + i as f64 * 5.);
            draw.clear();
            v.paint(narrow, 1., &mut cache, &mut draw);
            assert_eq!(v.snapshot().overlay_hits().len(), 2);
        }
    };
    scroll();
    scroll();
    assert_eq!(allocation_counter::measure(scroll).bytes_total, 0);
    assert_eq!(v.snapshot().scroll_offset().0, 7.);
    let before = v.snapshot().scroll_offset().1;
    assert_eq!(v.scroll_at([10., 10.], [0., 6.]), [0., 0.]);
    v.prepare_frame(narrow, &mut cache);
    assert_eq!(v.snapshot().scroll_offset().1, before + 6.);
    let h = v.snapshot().overlay_hits()[0].bounds().height;
    v.scroll_line_to_viewport_y(66, f64::from(h) * 0.5);
    v.prepare_frame(bounds(), &mut cache);
    assert!((v.snapshot().overlay_hits()[1].bounds().height - h * 0.5).abs() < 0.1);
    let pos = v.rope().line_start_byte(20).unwrap();
    v.set_selection(SelectionSet::caret(pos));
    super::snippets::offer(&mut v, "${1:x} $1$0");
    super::snippets::key(&mut v, IdeKey::Tab);
    v.ime_set_preedit(Some(ActivePreedit::new(pos, "拼", 3..3)))
        .unwrap();
    let selection = v.selection().clone();
    v.scroll_line_to_viewport_y(20, 0.);
    v.prepare_frame(bounds(), &mut cache);
    let hit = v.snapshot().overlay_hits()[1];
    let decoded = layer.decode_hit_action(hit.action()).unwrap();
    assert_eq!((decoded.header_line, decoded.stack_index), (1, 1));
    v.jump_to_sticky_header(decoded, &mut cache);
    assert_eq!(v.selection(), &selection);
    assert!(v.snippet_active() && v.active_preedit().is_some());
    assert_eq!(v.snapshot().line_screen_y_range(1).unwrap().start, h);
    v.scroll_line_to_viewport_y(20, 0.);
    v.prepare_frame(bounds(), &mut cache);
    assert!(v.remove_layer(handle));
    assert_eq!(layer.cached_header_count(), 0);
    assert!(layer.decode_hit_action(hit.action()).is_none());
    assert!(v.snapshot().overlay_hits().is_empty());
    draw.clear();
    v.paint(bounds(), 1., &mut cache, &mut draw);
    assert!(v.snapshot().overlay_hits().is_empty());
}

#[test]
fn evicts_sibling_headers_and_skips_folded_declarations() {
    let mut source = String::from("mod workspace {\n");
    for i in 0..8 {
        source.push_str(&format!("    fn sibling_{i}() {{\n"));
        source.push_str(&"        work();\n".repeat(30));
        source.push_str("    }\n");
    }
    source.push_str("}\n");
    let mut v = EditorView::with_grammar(
        &source,
        Box::new(RustGrammar),
        Default::default(),
        EditorTheme::dark(),
    );
    let mut cfg = StickyScrollConfig::default();
    cfg.max_cached_headers = 2;
    let layer = StickyScrollLayer::new(cfg);
    let observer = layer.handle();
    v.add_layer(layer);
    let layer = observer;
    let mut cache = scene_cache();
    v.prepare_frame(bounds(), &mut cache);
    for i in [0, 1, 2, 3, 4, 5, 6, 7, 0] {
        let header = 1 + i * 32;
        v.scroll_line_to_viewport_y(header + 4, 0.);
        v.prepare_frame(bounds(), &mut cache);
        let hits = v.snapshot().overlay_hits();
        assert_eq!(hits.len(), 2);
        assert_eq!(
            layer
                .decode_hit_action(hits[1].action())
                .unwrap()
                .header_line,
            header
        );
        assert_eq!(layer.cached_header_count(), 2);
    }
    assert!(v.toggle_fold_at(1));
    v.scroll_line_to_viewport_y(1, 0.);
    v.prepare_frame(bounds(), &mut cache);
    assert!(v.snapshot().is_line_folded(1));
    assert_eq!(v.snapshot().overlay_hits().len(), 1);
}

#[test]
fn horizontal_motion_moves_code_but_keeps_gutter_fixed_and_restyles_cached_rows() {
    let (mut v, mut cache, layer, _) = scene(false);
    let narrow = Rect::new(0., 0., 300., 340.);
    v.prepare_frame(narrow, &mut cache);
    let mut draw = DrawList::new();
    let mut capture = |view: &mut EditorView, x: f64| {
        view.set_scroll(x, 480.);
        draw.clear();
        view.paint(narrow, 1., &mut cache, &mut draw);
        assert_eq!(view.snapshot().scroll_offset().0, x);
        // Measure translation in the retained glyph stream, before the CPU
        // rasterizer converts fractional positions to coverage and sRGB.
        use fret_render::{DrawCmd, GlyphRunSource};
        let mut header = false;
        let mut glyphs = Vec::new();
        for cmd in draw.commands() {
            match *cmd {
                DrawCmd::SdfQuad { fill, .. } => header = fill == view.theme().sticky_scroll_bg,
                DrawCmd::GlyphRun {
                    source: GlyphRunSource::Text { start, count },
                    ..
                } if header => {
                    glyphs.extend_from_slice(
                        &draw.glyphs()[start as usize..(start + count) as usize],
                    );
                }
                _ => (),
            }
        }
        (render("", 300, 340, &draw, &cache).0, glyphs)
    };
    let (first, original) = capture(&mut v, 0.);
    let (second, translated) = capture(&mut v, 12.);
    let gutter = v.snapshot().regions().code_rect.x as usize;
    let h = v.snapshot().overlay_hits()[0].bounds().height as usize;
    assert!(original.len() > 20);
    assert_eq!(original.len(), translated.len());
    for (a, b) in original.iter().zip(&translated) {
        assert_eq!((a.key, a.y), (b.key, b.y));
        let shift = if a.x >= gutter as f32 { 12. } else { 0. };
        assert_eq!(a.x - shift, b.x);
    }
    for y in 0..(2 * h - 1) {
        let offset = y * 300 * 4;
        let row = |x: usize| offset + x * 4;
        assert_eq!(first[row(0)..row(gutter)], second[row(0)..row(gutter)]);
    }
    let mut config = v.config().clone();
    config.tab_width = 2;
    v.set_config(config);
    let (retabbed, _) = capture(&mut v, 0.);
    assert_ne!(
        first[h * 1200..(2 * h - 1) * 1200],
        retabbed[h * 1200..(2 * h - 1) * 1200]
    );
    v.set_theme(EditorTheme::light());
    let (light, _) = capture(&mut v, 0.);
    assert_eq!(&light[..3], &[247, 248, 250]);
    v.set_sticky_hover(Some(v.snapshot().overlay_hits()[0].action()));
    let (hover, _) = capture(&mut v, 0.);
    assert_eq!(&hover[..3], &[233, 236, 242]);
    assert_eq!(layer.cached_header_count(), 2);
}
#[test]
fn publication_identity_and_pointer_capture() {
    let source = format!(
        "fn a() {{\n{0}}}\nfn b() {{\n{0}}}\n",
        "work();\n".repeat(40)
    );
    let mut v = EditorView::with_grammar(
        &source,
        Box::new(RustGrammar),
        Default::default(),
        Default::default(),
    );
    let layer = StickyScrollLayer::default();
    let h = layer.handle();
    let reg = v.add_layer(layer);
    let mut cache = scene_cache();
    v.prepare_frame(bounds(), &mut cache);
    v.scroll_line_to_viewport_y(10, 0.);
    v.prepare_frame(bounds(), &mut cache);
    let a = v.snapshot().overlay_hits()[0];
    let hit = h.decode_hit_action(a.action()).unwrap();
    v.pointer_down([20., 5.], 1, Default::default(), 1, &mut cache);
    assert!(v.captured_overlay().is_some());
    v.scroll_line_to_viewport_y(52, 0.);
    v.prepare_frame(bounds(), &mut cache);
    let b = v.snapshot().overlay_hits()[0];
    assert_ne!(a.id(), b.id());
    assert_ne!(a.action(), b.action());
    assert!(v.captured_overlay().is_none());
    v.pointer_up();
    assert!(!v.jump_to_sticky_header(hit, &mut cache));
    let hit = h.decode_hit_action(b.action()).unwrap();
    assert_eq!(hit.header_line, 42);
    assert!(v.remove_layer(reg));
    assert!(!v.jump_to_sticky_header(hit, &mut cache));
    assert_eq!(h.pinned_count(), 0);
    let (mut other, mut other_cache, handle, _) = scene(false);
    let fresh = handle
        .decode_hit_action(other.snapshot().overlay_hits()[0].action())
        .unwrap();
    assert!(!other.jump_to_sticky_header(hit, &mut other_cache));
    other
        .insert_text("x", fret_core::text::BeforeInputKind::InsertText, 1)
        .unwrap();
    assert!(!other.jump_to_sticky_header(fresh, &mut other_cache));
}
#[test]
fn tall_bands_resolve_both_anchors_and_wrapped_headers_wait() {
    let mut cache = scene_cache();
    for placement in [
        BlockPlacement::BeforeLine(20),
        BlockPlacement::AfterLine(20),
    ] {
        let (mut v, mut c, layer, _) = scene(false);
        assert!(v.upsert_block_band(
            BlockBand::new(BlockId::new(1), BlockOwnerId::new(1), placement, 1600.).unwrap()
        ));
        v.scroll_line_to_viewport_y(20, 0.);
        v.prepare_frame(bounds(), &mut c);
        v.scroll_by(
            0.,
            if matches!(placement, BlockPlacement::AfterLine(_)) {
                400.
            } else {
                -400.
            },
        );
        let f = v.prepare_frame(bounds(), &mut c);
        assert_eq!(f.top_scope_anchor_line(0.), Some(20));
        assert_eq!(layer.pinned_count(), 2);
    }
    for scale in [1., 2.] {
        let source = format!(
            "fn example({}) {{\n{}}}\n",
            "arg: i32, ".repeat(12),
            " x();\n".repeat(80)
        );
        let mut v = EditorView::with_grammar(
            &source,
            Box::new(RustGrammar),
            EditorViewConfig::default().with(|c| {
                c.scale_factor = scale;
                c.word_wrap = true;
                c.show_minimap = false;
            }),
            Default::default(),
        );
        v.add_layer(StickyScrollLayer::default());
        let rect = Rect::new(0., 0., 380., 340.);
        let f = v.prepare_frame(rect, &mut cache);
        let h = f.line_screen_y_range(0).unwrap().end;
        let row = f.row_height(1).unwrap().natural_content();
        assert!(h >= row * 3. - 0.01);
        for dy in [row, 2. * row, h - 1.] {
            v.set_scroll(0., dy.into());
            assert!(v.prepare_frame(rect, &mut cache).overlay_hits().is_empty());
        }
        v.set_scroll(0., (h + 1.).into());
        let f = v.prepare_frame(rect, &mut cache);
        assert_eq!(f.overlay_hits().len(), 1);
        assert!(f.top_occlusion_px() <= row + 0.1);
    }
}
#[test]
fn sticky_occlusion_drives_caret_and_ime() {
    use fret_core::text::{TextInputProjection, TextInputTarget};
    let (mut v, mut cache, _, _) = scene(false);
    let pos = v.rope().line_start_byte(20).unwrap();
    v.set_selection(SelectionSet::caret(pos));
    v.prepare_frame(bounds(), &mut cache);
    assert!(v.snapshot().top_occlusion_px() > 0.);
    assert!(matches!(v.input_projection(),TextInputProjection::Public(p) if p.clipped()));
    v.ensure_primary_caret_visible(&mut cache);
    let y = v.primary_caret_rect(&mut cache).unwrap().y;
    assert!(y >= v.snapshot().top_occlusion_px());
    assert!(matches!(v.input_projection(),TextInputProjection::Public(p) if !p.clipped()));
}
#[test]
fn budgeted_headers_and_paint_only_refresh() {
    let source = format!(
        "mod outer {{\nfn {}() {{\n{}}}\n}}",
        "e\u{301}".repeat(5000),
        " work();\n".repeat(80)
    );
    let mut v = EditorView::with_grammar(
        &source,
        Box::new(RustGrammar),
        Default::default(),
        Default::default(),
    );
    let mut cache = scene_cache();
    let mut config = StickyScrollConfig::default();
    config.max_header_bytes = 30;
    config.max_cache_bytes = 31;
    let layer = StickyScrollLayer::new(config);
    let h = layer.handle();
    v.add_layer(layer);
    v.prepare_frame(bounds(), &mut cache);
    v.scroll_line_to_viewport_y(40, 0.);
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(h.pinned_count(), 2);
    assert_eq!(h.cached_bytes(), 11 + 3 + 12 + 3);
    let shapes = cache.shape_count();
    v.set_theme(EditorTheme::light());
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(cache.shape_count(), shapes);
    v.set_grammar(Box::new(RustGrammar));
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(cache.shape_count(), shapes);
    assert_eq!(h.pinned_count(), 2);
}
#[test]
fn stale_painted_header_never_transfers_press_to_text_or_another_scope() {
    for reschedule in [true, false] {
        let source = format!(
            "fn a() {{\n{0}}}\nfn b() {{\n{0}}}\n",
            "work();\n".repeat(40)
        );
        let mut v = EditorView::with_grammar(
            &source,
            Box::new(RustGrammar),
            Default::default(),
            Default::default(),
        );
        v.add_layer(StickyScrollLayer::default());
        let mut cache = scene_cache();
        let pos = v.rope().line_start_byte(10).unwrap();
        v.set_selection(SelectionSet::caret(pos));
        super::snippets::offer(&mut v, "${1:x} $1$0");
        super::snippets::key(&mut v, IdeKey::Tab);
        v.ime_begin_or_update(ActivePreedit::new(pos, "拼", 3..3))
            .unwrap();
        v.prepare_frame(bounds(), &mut cache);
        v.scroll_line_to_viewport_y(10, 0.);
        v.paint(bounds(), 1., &mut cache, &mut DrawList::new());
        let point = [20., 5.];
        assert!(v.hit_test_overlay(point).is_some());
        let selection = v.selection().clone();
        if reschedule {
            v.schedule_syntax(&RustGrammar);
        } else {
            v.scroll_line_to_viewport_y(52, 0.);
        }
        let outcome = v.pointer_down(point, 1, Default::default(), 1, &mut cache);
        assert!(outcome.handled && outcome.needs_repaint);
        assert_eq!(outcome.press_owner, PointerPressOwner::None);
        assert_eq!(outcome.overlay_action, None);
        assert_eq!(v.selection(), &selection);
        assert!(v.active_preedit().is_some() && v.snippet_active());
    }
}
