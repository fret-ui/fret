#![cfg(feature = "editor-view")]
#![forbid(unsafe_code)]
use fret_core::text::TextLayoutCache;
use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_editor::*;
use fret_editor_diff::*;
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
fn divider(list: &mut DrawList, right: Rect, light: bool) -> (Rect, u32) {
    let rgb: u32 = if light { 0xD6DCE6 } else { 0x2E3440 };
    let [_, r, g, b] = rgb.to_be_bytes();
    let rect = Rect::new(right.x, right.y, 1., right.height);
    list.push_quad(
        rect,
        fret_render::Color::from_srgb8(r, g, b, 255),
        Default::default(),
        1.,
        Default::default(),
    );
    (rect, rgb)
}

const BASE: &str = r#"use crate::geometry::{Point, Trail};

const SPACING: f32 = 8.0;

pub fn sample(path: &[Point]) -> Trail {
    let mut trail = Trail::new();
    let mut cursor = 0.0;

    for pair in path.windows(2) {
        let edge = pair[1] - pair[0];
        trace!("segment: {:?}", edge);
        let length = edge.length();

        while cursor < length {
            let t = cursor / length;
            trail.push(pair[0] + edge * t);
            cursor += SPACING;
        }
        cursor -= length;
    }
    trail
}"#;
const TARGET: &str = r#"use crate::geometry::{Point, Trail};

const SPACING: f32 = 4.0;

pub fn sample(path: &[Point]) -> Trail {
    let mut trail = Trail::new();
    let mut cursor = 0.0;

    for pair in path.windows(2) {
        let edge = pair[1] - pair[0];
        let length = edge.length();
        if length < f32::EPSILON {
            continue;
        }

        while cursor < length {
            let t = cursor / length;
            trail.push(pair[0].lerp(pair[1], t));
            cursor += SPACING;
        }
        cursor -= length;
    }
    trail
}"#;
fn editor(text: &str) -> EditorView {
    let config = EditorViewConfig::default().with(|c| {
        c.font_size = 16.;
        c.highlight_active_line = false;
        c.minimap.width = 68.;
    });
    EditorView::with_grammar(text, Box::new(RustGrammar), config, EditorTheme::dark())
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
    if let Some(dir) = std::env::var_os("FRET_DIFF_PNG") {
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

struct Scene {
    name: &'static str,
    size: [u32; 2],
    list: DrawList,
    cache: TextLayoutCache,
    probes: Vec<(Rect, u32)>,
    buttons: Vec<(Rect, bool)>,
}
impl Scene {
    fn cpu(&self) -> (Vec<u8>, fret_cpu::CpuFrameStats) {
        render(
            self.name,
            self.size[0],
            self.size[1],
            &self.list,
            &self.cache,
        )
    }
    fn verify(&self, pixels: &[u8]) {
        let [w, h] = self.size;
        let matches = |r: Rect, color: u32, delta: u8| {
            let [_, red, green, blue] = color.to_be_bytes();
            let mut count = 0;
            for y in r.y.ceil() as u32..((r.y + r.height).floor() as u32).min(h) {
                for x in r.x.ceil() as u32..((r.x + r.width).floor() as u32).min(w) {
                    let i = ((y * w + x) * 4) as usize;
                    count += usize::from(
                        pixels[i..i + 4]
                            .iter()
                            .zip([red, green, blue, 255])
                            .all(|(&a, b)| a.abs_diff(b) <= delta),
                    );
                }
            }
            count
        };
        if self.buttons.is_empty() {
            let edge = Rect::new((w / 2) as f32, 0., 1., h as f32);
            let color = if self.name == "side_by_side_light.png" {
                0xD6DCE6
            } else {
                0x2E3440
            };
            assert_eq!(
                matches(edge, color, 2),
                h as usize,
                "continuous pane divider"
            );
        }
        for &(r, color) in &self.probes {
            assert!(
                matches(r, color, 2) >= 4,
                "{} missing #{color:06X} in {r:?}",
                self.name
            );
        }
        for &(r, accept) in &self.buttons {
            let [fill, border, text] = if accept {
                [0x283A30, 0x4B7A5A, 0xA8D6B4]
            } else {
                [0x3B292B, 0x7B4A4F, 0xE2B3B8]
            };
            assert!(matches(r, fill, 2) > 100, "pill fill {r:?}");
            assert!(
                matches(Rect::new(r.x + 6., r.y, r.width - 12., 1.), border, 3) > 10,
                "pill border {r:?}"
            );
            assert!(
                matches(
                    Rect::new(r.x + 6., r.y + 2., r.width - 12., r.height - 4.),
                    text,
                    24
                ) > 5,
                "pill text {r:?}"
            );
        }
    }
}
fn caret(v: &EditorView, text: &str, token: &str) -> Rect {
    v.snapshot()
        .byte_rect(text.find(token).unwrap(), VisualAffinity::Downstream)
        .unwrap()
}
fn row(v: &EditorView, text: &str, token: &str) -> Rect {
    let c = caret(v, text, token);
    let code = v.snapshot().regions().code_rect;
    Rect::new(code.x + code.width - 200., c.y, 22., c.height)
}
fn build_side_by_side_diff_scene() -> Scene {
    let (mut l, mut r) = (editor(BASE), editor(TARGET));
    let mut cache = scene_cache();
    let mut list = DrawList::new();
    let doc = diff(l.rope(), r.rope(), DiffOptions::default());
    let mut pair = SideBySideDiffCoordinator::attach(doc, &mut l, &mut r).unwrap();
    let bounds = [
        Rect::new(0., 0., 680., 624.),
        Rect::new(680., 0., 680., 624.),
    ];
    pair.prepare_frame(DiffPane::Left, &mut l, &mut r, bounds, &mut cache)
        .unwrap();
    l.paint_prepared(bounds[0], 1., &mut list);
    r.paint_prepared(bounds[1], 1., &mut list);
    let mut probes = vec![
        divider(&mut list, bounds[1], false),
        (row(&l, BASE, "trace!"), 0x3D292C),
        (row(&r, TARGET, "if length"), 0x253B2E),
    ];
    for (v, text, token) in [(&l, BASE, "8.0"), (&r, TARGET, "4.0")] {
        let c = caret(v, text, token);
        probes.push((row(v, text, token), 0x26384C));
        probes.push((Rect::new(c.x, c.y, 8., c.height), 0x385570));
        probes.push((
            Rect::new(v.snapshot().regions().code_rect.x - 2., c.y, 2., c.height),
            0x4A88C7,
        ));
        assert_eq!(
            v.snapshot().overview_markers()[0].color(),
            Some(DiffTheme::dark().modified.gutter)
        );
        let metrics = v.snapshot().minimap();
        let ruler = metrics.ruler_rect;
        let tick_y = metrics.y_for_doc_line(2, v.rope().line_count());
        probes.push((
            Rect::new(ruler.x + ruler.width * 0.5, tick_y, ruler.width * 0.5, 2.5),
            0x4A88C7,
        ));
        assert!(!v.snapshot().bands().is_empty());
        let bands = v.snapshot().bands();
        for band in bands {
            probes.push((band.rect(), 0x23262C));
        }
        let first = bands[0].rect();
        let last = bands.last().unwrap().rect();
        for y in [first.y, last.y + last.height - 1.] {
            probes.push((Rect::new(first.x, y, first.width, 1.), 0x383C45));
        }
        for pair in bands.windows(2) {
            let seam = pair[1].rect().y;
            assert_eq!(pair[0].rect().y + pair[0].rect().height, seam);
            for y in [seam - 1., seam] {
                probes.push((Rect::new(first.x, y, first.width, 1.), 0x23262C));
            }
        }
    }
    assert!(pair.detach(&mut l, &mut r));
    Scene {
        name: "side_by_side_diff.png",
        size: [1360, 624],
        list,
        cache,
        probes,
        buttons: Vec::new(),
    }
}
fn build_unified_inline_diff_scene() -> Scene {
    let mut v = editor(TARGET);
    let mut cache = scene_cache();
    let mut list = DrawList::new();
    let doc = diff(&Rope::from(BASE), v.rope(), DiffOptions::default());
    let mut inline = UnifiedInlineDiffView::attach(doc, &mut v, &mut cache).unwrap();
    v.paint(Rect::new(0., 0., 850., 696.), 1., &mut cache, &mut list);
    let c = caret(&v, TARGET, "4.0");
    let b = v.snapshot().bands()[0].rect();
    let probes = vec![
        (Rect::new(b.x + 350., b.y, 30., b.height), 0x3D292C),
        (Rect::new(c.x, b.y, 8., b.height), 0x63383E),
        (row(&v, TARGET, "4.0"), 0x253B2E),
        (Rect::new(c.x, c.y, 8., c.height), 0x355E44),
    ];
    let buttons: Vec<_> = v
        .snapshot()
        .overlay_hits()
        .iter()
        .map(|h| {
            (
                h.bounds(),
                matches!(inline.action(h.action()).unwrap(), HunkAction::Accept(_)),
            )
        })
        .collect();
    assert_eq!(buttons.len(), inline.document().hunks().len() * 2);
    assert!(!buttons.is_empty());
    assert!(inline.detach(&mut v));
    Scene {
        name: "unified_inline_diff.png",
        size: [850, 696],
        list,
        cache,
        probes,
        buttons,
    }
}
#[test]
fn editor_captures() {
    for scene in [
        build_side_by_side_diff_scene(),
        build_unified_inline_diff_scene(),
    ] {
        scene.verify(&scene.cpu().0);
    }
}
#[cfg(feature = "gpu-tests")]
#[test]
fn gpu_diff_parity() {
    use fret_test::golden::{CpuCapture, GoldenRenderer, GoldenTolerance, RgbaImage};
    let mut renderer = GoldenRenderer::new().unwrap();
    for scene in [
        build_side_by_side_diff_scene(),
        build_unified_inline_diff_scene(),
    ] {
        let (pixels, stats) = scene.cpu();
        scene.verify(&pixels);
        let cpu = CpuCapture {
            image: RgbaImage::from_rgba8(scene.size, pixels).unwrap(),
            stats,
        };
        let gpu = renderer
            .capture_draw_list_with_resolver(&scene.list, scene.size, 1., &scene.cache)
            .unwrap();
        // A probe can fail before the parity helper has a chance to write its diff.
        if let Some(dir) = std::env::var_os("FRET_GOLDEN_ARTIFACT_DIR") {
            let path = std::path::PathBuf::from(dir).join(format!("gpu-{}", scene.name));
            gpu.image.save_png(&path).unwrap();
        }
        scene.verify(gpu.image.bytes());
        gpu.assert_cpu_parity(
            scene.name,
            &cpu,
            GoldenTolerance {
                max_channel_delta: 24,
                max_differing_pixels: scene.size[0] as usize * scene.size[1] as usize / 100,
            },
        )
        .unwrap();
    }
}

#[test]
fn light_palette_and_conflict_tokens() {
    use fret_render::Color;
    let rgb = |hex: u32| {
        let [_, r, g, b] = hex.to_be_bytes();
        Color::from_srgb8(r, g, b, 255)
    };
    let light = DiffTheme::light();
    for (category, expected) in [
        (light.modified, [0xDAE9FA, 0xB3D4F5, 0x467CD2]),
        (light.inserted, [0xE2F4E3, 0xB0DFB4, 0x55A76A]),
        (light.deleted, [0xF5E1E2, 0xE8B8BC, 0xD6635E]),
        (light.conflict, [0xF6E4D5, 0xF4C9A9, 0xD97742]),
        (DiffTheme::dark().conflict, [0x473227, 0x674733, 0xD17B49]),
    ] {
        assert_eq!(
            [category.line, category.word, category.gutter],
            expected.map(rgb)
        );
    }
    assert_eq!(
        [light.padding, light.separator],
        [0xEEF1F5, 0xD3D8E0].map(rgb)
    );
    let (mut l, mut r) = (editor(BASE), editor(TARGET));
    let mut cache = scene_cache();
    let mut list = DrawList::new();
    let doc = diff(l.rope(), r.rope(), DiffOptions::default());
    let mut pair = SideBySideDiffCoordinator::attach(doc, &mut l, &mut r).unwrap();
    let bounds = [
        Rect::new(0., 0., 680., 624.),
        Rect::new(680., 0., 680., 624.),
    ];
    pair.prepare_frame(DiffPane::Left, &mut l, &mut r, bounds, &mut cache)
        .unwrap();
    l.set_theme(EditorTheme::light());
    r.set_theme(EditorTheme::light());
    pair.prepare_frame(DiffPane::Left, &mut l, &mut r, bounds, &mut cache)
        .unwrap();
    l.paint_prepared(bounds[0], 1., &mut list);
    r.paint_prepared(bounds[1], 1., &mut list);
    assert_eq!(
        l.snapshot().overview_markers()[0].color(),
        Some(light.modified.gutter)
    );
    let c = caret(&l, BASE, "8.0");
    let pad = l.snapshot().bands()[0].rect();
    let edge = divider(&mut list, bounds[1], true);
    let scene = Scene {
        name: "side_by_side_light.png",
        size: [1360, 624],
        list,
        cache,
        probes: vec![
            edge,
            (row(&l, BASE, "trace!"), 0xF5E1E2),
            (row(&r, TARGET, "if length"), 0xE2F4E3),
            (row(&l, BASE, "8.0"), 0xDAE9FA),
            (Rect::new(c.x, c.y, 8., c.height), 0xB3D4F5),
            (pad, 0xEEF1F5),
            (Rect::new(pad.x, pad.y, pad.width, 1.), 0xD3D8E0),
        ],
        buttons: Vec::new(),
    };
    scene.verify(&scene.cpu().0);
}

#[test]
fn code_and_labels_use_registered_faces() {
    assert_eq!(
        EditorViewConfig::default().font_family,
        "JetBrains Mono, SF Mono, Cascadia Mono, Menlo, Consolas, monospace"
    );
    for scene in [
        build_side_by_side_diff_scene(),
        build_unified_inline_diff_scene(),
    ] {
        for (size, font) in [(256, MONO), (184, INTER)] {
            if size == 184 && scene.buttons.is_empty() {
                continue;
            }
            let glyphs = scene
                .list
                .glyphs()
                .iter()
                .filter(|g| g.key.size_px_q4 == size);
            assert!(glyphs.clone().count() > 10);
            for id in glyphs
                .map(|g| g.key.font_id)
                .collect::<std::collections::BTreeSet<_>>()
            {
                assert!(
                    scene.cache.font(id).unwrap().face.data.data() == font,
                    "{} size {size} fell back",
                    scene.name
                );
            }
        }
    }
}
#[test]
fn resting_minimap_and_intellij_light_syntax() {
    use fret_render::Color;
    for (theme, fill, border) in [
        (MinimapTheme::dark(), 22u8, 48u8),
        (MinimapTheme::light(), 20, 44),
    ] {
        assert_eq!(theme.slider_fill.a, f32::from(fill) / 255.);
        assert_eq!(theme.slider_border.a, f32::from(border) / 255.);
    }
    let light = EditorTheme::light();
    assert_eq!(
        [
            light.syntax_keyword,
            light.syntax_string,
            light.syntax_number,
            light.syntax_type,
            light.syntax_token_ref
        ],
        [0x0033B3u32, 0x067D17, 0x1750EB, 0x00627A, 0x0E7490].map(|hex| {
            let [_, r, g, b] = hex.to_be_bytes();
            Color::from_srgb8(r, g, b, 255)
        })
    );
}
