#![forbid(unsafe_code)]
use fret_core::{paint::EditorPaintContext, text::TextLayoutCache};
use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_render::{Color, DamageRegion, DrawList, Rect};
use fret_rich_doc::*;
use fret_rich_editor::*;
const W: u32 = 640;
const H: u32 = 540;
const B: Rect = Rect::new(0., 0., W as f32, H as f32);
fn view(blocks: Vec<Block>, theme: RichEditorTheme) -> RichEditorView {
    RichEditorView::new(
        RichDocument::new(
            DocumentId(1.try_into().unwrap()),
            Default::default(),
            blocks,
        )
        .unwrap(),
        Default::default(),
        theme,
    )
}
#[test]
fn versioned_backfill() {
    let make = || {
        view(
            vec![
                Block::new(
                    BlockKind::CustomHostBlock {
                        kind: "chart".into(),
                        payload: vec![],
                    },
                    "",
                ),
                Block::default(),
            ],
            Default::default(),
        )
    };
    let mut c = TextLayoutCache::with_bundled_fonts();
    let mut a = make();
    let mut b = make();
    let id = a.state().editable_at(0).unwrap().id();
    a.prepare_frame(B, &mut c);
    b.prepare_frame(B, &mut c);
    let first = a.request_height(id).unwrap().with_height(100.);
    assert!(!b.accept_height(first));
    let second = a.request_height(id).unwrap().with_height(120.);
    assert!(!a.accept_height(first));
    for h in [f32::NAN, -1., 0., f32::INFINITY] {
        assert!(!a.accept_height(second.with_height(h)))
    }
    assert!(a.accept_height(second));
    assert!(!a.accept_height(second));
    a.reprepare_geometry(B, &mut c);
    for h in [121., 122.] {
        let r = a.request_height(id).unwrap();
        assert!(a.accept_height(r.with_height(h)));
        a.reprepare_geometry(B, &mut c);
    }
    let pending = a.request_height(id).unwrap().with_height(123.);
    assert!(!a.accept_height(pending));
    a.prepare_frame(B, &mut c);
    assert_eq!(a.query().block_rect(id).unwrap().height, 122.);
    assert!(a.accept_height(pending));
    let old = a.request_height(id).unwrap().with_height(111.);
    a.prepare_frame(Rect::new(0., 0., 300., 100.), &mut c);
    assert_ne!(
        old.mount_lease_id(),
        a.request_height(id).unwrap().mount_lease_id()
    );
    assert!(!a.accept_height(old));
    let prior = a.request_height(id).unwrap().with_height(111.);
    a.apply(Step::ConvertBlock(
        id,
        BlockKind::CustomHostBlock {
            kind: "new".into(),
            payload: vec![1],
        },
    ))
    .unwrap();
    assert!(!a.accept_height(prior))
}
fn render(list: &DrawList, cache: &TextLayoutCache) -> (Vec<u8>, fret_cpu::CpuFrameStats) {
    render_at(list, cache, [W, H], 1.)
}
fn render_at(
    list: &DrawList,
    cache: &TextLayoutCache,
    [width, height]: [u32; 2],
    scale_factor: f32,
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
                scale_factor,
            },
            DamageRegion::FULL,
            cache,
        )
        .unwrap();
    (pixels, stats)
}
struct Layer(RichLayerStage);
impl RichEditorLayer for Layer {
    fn stage(&self) -> RichLayerStage {
        self.0
    }
    fn paint(&self, _: &RichLayoutQuery<'_>, ctx: &mut EditorPaintContext<'_>) {
        let (x, color) = match self.0 {
            RichLayerStage::Underlay => (0., Color::from_srgb8(255, 0, 0, 255)),
            RichLayerStage::Overlay => (200., Color::from_srgb8(0, 0, 255, 255)),
        };
        ctx.fill_rect(Rect::new(x, 0., 300., 30.), color)
    }
}
fn pixel_color(pixel: &[u8]) -> Color {
    Color::from_srgb8(pixel[0], pixel[1], pixel[2], 255)
}
#[test]
fn layer_order() {
    let mut v = view(
        vec![Block::new(
            BlockKind::Callout {
                tone: "info".into(),
                icon: "".into(),
            },
            "paint",
        )],
        Default::default(),
    );
    v.add_layer(Layer(RichLayerStage::Overlay));
    v.add_layer(Layer(RichLayerStage::Underlay));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(B, &mut cache);
    let mut list = DrawList::new();
    v.paint(&mut list);
    let (p, _) = render(&list, &cache);
    let sample = |x: usize| &p[(10 * W as usize + x) * 4..][..3];
    assert_eq!(sample(3), [255, 0, 0]);
    assert_eq!(pixel_color(sample(140)), RichEditorTheme::light().callout);
    assert_eq!(sample(240), [0, 0, 255]);
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Variant {
    Light,
    Dark,
    Contrast,
    Rtl,
    Hidpi,
}
impl Variant {
    fn scale(self) -> f32 {
        if self == Self::Hidpi { 2. } else { 1. }
    }
    fn size(self) -> [u32; 2] {
        match self {
            Self::Hidpi => [1280, 1280],
            Self::Rtl => [640, 460],
            _ => [640, 640],
        }
    }
}
fn scene(variant: Variant) -> (DrawList, TextLayoutCache, Rect) {
    use BlockKind::*;
    let text = "Release candidate   \u{fffc}    Open changelog    Review draft";
    let review = text.find("Review").unwrap();
    let link = text.find("Open").unwrap();
    let mut rich = Block::default();
    rich.content = InlineContent::from_parts(
        text,
        vec![(text.find(OBJECT).unwrap(), InlineObject::default())],
        vec![
            MarkSpan::new(link..link + 14, MarkKind::Link("notes".into())),
            MarkSpan::new(review..review + 6, MarkKind::Bold),
            MarkSpan::new(review + 7..text.len(), MarkKind::Strike),
        ],
    )
    .unwrap();
    let mixed = "Language preview    שלום 123";
    let mut rtl = Block::default();
    rtl.content = InlineContent::from_parts(
        mixed,
        vec![],
        vec![MarkSpan::new(mixed.len() - 3..mixed.len(), MarkKind::Bold)],
    )
    .unwrap();
    #[cfg(feature = "formats")]
    let mut blocks = import_markdown("# Release notes", DecodeLimits::default()).unwrap();
    #[cfg(not(feature = "formats"))]
    let mut blocks = vec![Block::new(Heading { level: 1 }, "Release notes")];
    let rtl_scene = variant == Variant::Rtl;
    if rtl_scene {
        blocks[0] = Block::new(Heading { level: 1 }, "עדכוני גרסה 2.4");
    }
    blocks.extend([
        rich,
        rtl,
        Block::new(
            Callout {
                tone: "info".into(),
                icon: String::new(),
            },
            if rtl_scene {
                "תצוגה מקדימה לפני פרסום"
            } else {
                "Preview changes before publishing."
            },
        ),
        Block::new(
            Quote,
            if rtl_scene {
                "הערות מתוך Design Review"
            } else {
                "Check every example against the new API."
            },
        ),
        Block::new(Toggle { collapsed: true }, "Earlier revisions"),
        Block::new(
            TaskListItem { checked: true },
            if rtl_scene {
                "עדכון דוגמאות"
            } else {
                "Update examples"
            },
        ),
        Block::new(OrderedListItem { start: 2 }, "Check compatibility"),
        Block::table(vec![
            vec!["Platform", "State"],
            vec!["Desktop", if rtl_scene { "מוכן" } else { "Ready" }],
        ]),
        Block::new(
            CodeBlock {
                language: "rust".into(),
            },
            "let total = items.len();",
        ),
        Block::new(Divider, ""),
    ]);
    if !rtl_scene {
        blocks.push(Block::new(Heading { level: 3 }, "Next steps"));
        blocks.push(Block::new(
            BulletListItem,
            "Share the draft with the release team.",
        ));
    }
    let theme = match variant {
        Variant::Dark => RichEditorTheme::dark(),
        Variant::Contrast => RichEditorTheme::high_contrast(),
        _ => RichEditorTheme::light(),
    };
    let config = RichEditorConfig::default().with(|c| {
        c.scale_factor = variant.scale();
        c.show_authoring_chrome = true;
        if rtl_scene {
            c.direction = fret_core::text::TextDirection::Rtl;
            c.block_spacing = 5.;
        } else {
            c.block_spacing = 12.;
        }
    });
    let mut v = RichEditorView::new(
        RichDocument::new(
            DocumentId(1.try_into().unwrap()),
            Default::default(),
            blocks,
        )
        .unwrap(),
        config,
        theme,
    );
    let mut cache = TextLayoutCache::with_bundled_fonts();
    cache.register_font_bytes(include_bytes!("../../../examples/NotoSansHebrew.ttf"));
    cache.register_font_bytes(include_bytes!(
        "../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf"
    ));
    let bounds = Rect::new(0., 0., 640., if rtl_scene { 460. } else { 640. });
    let id = v.state().editable_at(1).unwrap().id();
    match variant {
        Variant::Light | Variant::Hidpi => v
            .set_selection(DocPoint::new(id, review), DocPoint::new(id, review + 6))
            .unwrap(),
        Variant::Dark => {
            let p = DocPoint::new(id, text.len());
            v.set_selection(p, p).unwrap();
            v.type_text("  /").unwrap();
            v.slash_menu_key(RichKey::Down).unwrap();
        }
        _ => v.set_focused(false),
    }
    let stats = v.prepare_frame(bounds, &mut cache);
    let task = v.state().editable_at(6).unwrap().id();
    let r = v.query().block_rect(task).unwrap();
    let pos = [r.x + 5., r.y + 6.];
    match variant {
        Variant::Light | Variant::Hidpi => {
            let card = v.selection_toolbar().unwrap().anchor_rect;
            let query = v.query();
            let title = query
                .paragraph(v.state().editable_at(0).unwrap().id())
                .unwrap();
            assert!(card.x > 12. + title.width());
            assert_eq!(v.hover_block_at(pos).unwrap().block_id, task);
        }
        Variant::Dark => assert_eq!(v.slash_menu().unwrap().highlighted, 1),
        Variant::Contrast => {
            assert!(v.begin_block_drag(task, pos));
            let target = v.query().block_rect(id).unwrap();
            assert!(
                v.update_block_drag([30., target.y + target.height - 1.])
                    .is_some()
            );
        }
        Variant::Rtl => {
            for i in 0..v.state().editable_count() {
                if let Some(p) = v.query().paragraph(v.state().editable_at(i).unwrap().id()) {
                    assert!(p.missing_glyphs().is_empty(), "leaf {i}");
                }
            }
        }
    }
    v.prepare_frame(bounds, &mut cache);
    assert!(stats.visited_rows >= 12);
    let query = v.query();
    let rtl = query
        .paragraph(v.state().editable_at(2).unwrap().id())
        .unwrap();
    assert!(rtl.missing_glyphs().is_empty());
    assert!(rtl.runs().iter().any(|r| r.is_rtl));
    assert!(
        rtl.runs()
            .iter()
            .any(|r| !r.is_rtl && r.byte_range.end >= mixed.len())
    );
    let mut count = 0;
    v.query()
        .inline_boxes(v.state().editable_at(1).unwrap().id(), |_, r| {
            assert!(r.width > 30.);
            count += 1
        });
    assert_eq!(count, 1);
    let mut list = DrawList::new();
    v.paint(&mut list);
    let callout = v.state().editable_at(3).unwrap().id();
    (list, cache, v.query().block_rect(callout).unwrap())
}
#[test]
fn code_fill_follows_the_theme_without_reshaping_or_overriding_highlights() {
    let mut v = view(
        vec![Block::new(BlockKind::Paragraph, "abc def")],
        RichEditorTheme::light(),
    );
    let id = v.state().editable_at(0).unwrap().id();
    for span in [
        MarkSpan::new(0..7, MarkKind::Code),
        MarkSpan::new(4..7, MarkKind::Highlight(0xfbf3dbff)),
    ] {
        v.apply(Step::AddMark(id, span)).unwrap();
    }
    v.set_focused(false);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(B, &mut cache);
    let shaped = cache.shape_count();
    for t in [
        RichEditorTheme::light(),
        RichEditorTheme::dark(),
        RichEditorTheme::high_contrast(),
    ] {
        assert_eq!(t.editor.background, t.code_card);
        assert_eq!(t.editor.gutter_background, t.code_card);
        assert_eq!(t.editor.active_line_bg, Color::TRANSPARENT);
        assert_eq!(t.editor.gutter_divider, Color::TRANSPARENT);
        v.set_theme(t.clone());
        assert_eq!(v.prepare_frame(B, &mut cache).shape_count, 0);
        assert_eq!(cache.shape_count(), shaped);
        let mut list = DrawList::new();
        v.paint(&mut list);
        let (pixels, _) = render(&list, &cache);
        for color in [t.inline_code_bg, Color::from_srgb8(251, 243, 219, 255)] {
            assert!(
                pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|p| pixel_color(*p) == color)
                    .count()
                    > 100
            );
        }
    }
}
#[test]
fn rich_palettes() {
    for (name, variant) in [
        ("light", Variant::Light),
        ("dark", Variant::Dark),
        ("contrast", Variant::Contrast),
        ("rtl", Variant::Rtl),
        ("hidpi_2x", Variant::Hidpi),
    ] {
        let (list, cache, callout) = scene(variant);
        let [width, height] = variant.size();
        let (p, _) = render_at(&list, &cache, variant.size(), variant.scale());
        assert_eq!(p.len(), (width * height * 4) as usize);
        assert!(
            p.as_chunks::<4>()
                .0
                .iter()
                .filter(|c| c[..3] != p[..3])
                .count()
                > (width * height / 30) as usize
        );
        // Sample the straight middle of the actual callout, clear of its rounded caps.
        if matches!(variant, Variant::Light | Variant::Hidpi) {
            let theme = RichEditorTheme::light();
            let scale = variant.scale() as usize;
            let x = (callout.x * variant.scale()).round() as usize;
            let y = ((callout.y + callout.height * 0.5) * variant.scale()).round() as usize;
            let row = &p.as_chunks::<4>().0[y * width as usize + x..][..12 * scale];
            let run = |start: usize, color| {
                row[start..]
                    .iter()
                    .take_while(|pixel| pixel_color(*pixel) == color)
                    .count()
            };
            assert_eq!(run(0, theme.grid), scale);
            assert_eq!(run(scale, theme.callout), scale);
            assert_eq!(run(2 * scale, theme.accent), 3 * scale);
        }
        dump_pixels(name, [width, height], &p);
    }
}
fn dump_pixels(name: &str, [width, height]: [u32; 2], p: &[u8]) {
    if let Some(dir) = std::env::var_os("FRET_RICH_EDITOR_DUMP_PNG_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        let file = std::fs::File::create(std::path::PathBuf::from(dir).join(format!("{name}.png")))
            .unwrap();
        let mut enc = png::Encoder::new(file, width, height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(p).unwrap()
    }
}
// The bundled face has no standard ligature lookup. Install a small, deterministic
// OpenType lookup on a private test copy so this exercises a real three-stop glyph.
fn ligature_cache() -> TextLayoutCache {
    use fret_core::text::{ParagraphShapeRequest, ShapedParagraph, TextStyle};
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut probe = ShapedParagraph::default();
    cache.shape_paragraph(
        &ParagraphShapeRequest::new("fim\u{fb03}", TextStyle::default()),
        &mut probe,
    );
    let glyph = |i: usize| probe.glyphs()[i].key.glyph_id;
    let (f, i) = (glyph(0), glyph(1));
    let ligature = if glyph(3) != 0 { glyph(3) } else { glyph(2) };
    let mut bytes = cache
        .font(probe.glyphs()[0].key.font_id)
        .unwrap()
        .face
        .data
        .data()
        .to_vec();
    let table = bytes[12..]
        .as_chunks::<16>()
        .0
        .iter()
        .find(|t| &t[..4] == b"GSUB")
        .unwrap();
    let offset = u32::from_be_bytes(table[8..12].try_into().unwrap()) as usize;
    let words = [
        1, 0, 10, 30, 44, // Header
        1, 0x4446, 0x4c54, 6, 4, 0, 0, 0xffff, 1, 0, // DFLT script
        1, 0x6c69, 0x6761, 8, 0, 1, 0, // liga feature
        1, 4, 4, 0, 1, 8, // Ligature substitution lookup
        1, 20, 1, 8, 1, 4, ligature, 3, f, i, 1, 1, f,
    ];
    for (dst, value) in bytes[offset..].as_chunks_mut::<2>().0.iter_mut().zip(words) {
        *dst = value.to_be_bytes()
    }
    let mut result = TextLayoutCache::new();
    assert_eq!(result.register_font_bytes(&bytes), 1);
    result
}
#[test]
fn paint_only_does_not_shape() {
    let mut v = view(
        vec![Block::new(BlockKind::Paragraph, "office")],
        Default::default(),
    );
    let id = v.state().editable_at(0).unwrap().id();
    let mut c = ligature_cache();
    v.prepare_frame(B, &mut c);
    let query = v.query();
    let p = query.paragraph(id).unwrap();
    assert!(
        p.clusters().iter().any(|c| c.byte_range == (1..4)),
        "{:?}",
        p.clusters()
    );
    let rev = v.paint_rev();
    v.set_theme(RichEditorTheme::dark());
    v.set_selection(DocPoint::new(id, 2), DocPoint::new(id, 3))
        .unwrap();
    v.apply(Step::AddMark(
        id,
        MarkSpan::new(2..3, MarkKind::Highlight(0xff0000ff)),
    ))
    .unwrap();
    assert!(v.paint_rev() > rev);
    assert_eq!(v.prepare_frame(B, &mut c).shape_count, 0);
    let r = v.query().selection_rects()[0];
    assert!(r.width > 0.);
    v.set_focused(false);
    let end = DocPoint::new(id, 6);
    v.set_selection(end, end).unwrap();
    let before = c.shape_count();
    for mark in [
        MarkKind::TextColor(0x00ff00ff),
        MarkKind::Underline,
        MarkKind::Strike,
    ] {
        v.apply(Step::AddMark(id, MarkSpan::new(2..3, mark)))
            .unwrap();
    }
    assert_eq!(v.prepare_frame(B, &mut c).shape_count, 0);
    assert_eq!(before, c.shape_count());
    let mut list = DrawList::new();
    v.paint(&mut list);
    let (p, _) = render(&list, &c);
    let mut red = 0;
    let mut green = 0;
    for (index, &[a, b, _, _]) in p.as_chunks::<4>().0.iter().enumerate() {
        let x = (index % W as usize) as f32;
        if a.abs_diff(b) > 100 {
            assert!(x >= r.x.floor() && x < (r.x + r.width).ceil());
            if a > b { red += 1 } else { green += 1 }
        }
    }
    assert!(red > 0 && green > 0);
    v.apply(Step::AddMark(id, MarkSpan::new(1..4, MarkKind::Bold)))
        .unwrap();
    assert_eq!(v.prepare_frame(B, &mut c).shape_count, 1)
}
#[cfg(feature = "gpu-tests")]
#[test]
fn gpu_rich_editor_parity() {
    use fret_test::golden::{CpuCapture, GoldenRenderer, GoldenTolerance, RgbaImage};
    let mut renderer = GoldenRenderer::new().unwrap();
    for (name, variant) in [
        ("rich-editor.png", Variant::Dark),
        ("rich-editor-2x.png", Variant::Hidpi),
    ] {
        let (list, cache, _) = scene(variant);
        let [w, h] = variant.size();
        let (pixels, stats) = render_at(&list, &cache, variant.size(), variant.scale());
        let cpu = CpuCapture {
            image: RgbaImage::from_rgba8([w, h], pixels).unwrap(),
            stats,
        };
        let gpu = renderer
            .capture_draw_list_with_resolver(&list, [w, h], variant.scale(), &cache)
            .unwrap();
        gpu.assert_cpu_parity(
            name,
            &cpu,
            GoldenTolerance {
                max_channel_delta: 24,
                max_differing_pixels: (w * h / 100) as usize,
            },
        )
        .unwrap()
    }
}

#[test]
fn host_move_and_fold_revoke_pending_height_immediately() {
    let mut v = view(
        vec![
            Block::new(BlockKind::Toggle { collapsed: false }, "more"),
            Block::new(
                BlockKind::CustomHostBlock {
                    kind: "chart".into(),
                    payload: vec![],
                },
                "",
            ),
        ],
        Default::default(),
    );
    let mut c = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(B, &mut c);
    let t = v.state().editable_at(0).unwrap().id();
    let id = v.state().editable_at(1).unwrap().id();
    let before = v.request_height(id).unwrap();
    v.apply(Step::MoveSubtree(id, ParentId::Block(t), 0))
        .unwrap();
    assert!(!v.accept_height(before.with_height(91.)));
    assert!(v.request_height(id).is_none());
    v.prepare_frame(B, &mut c);
    let moved = v.request_height(id).unwrap();
    assert!(before.width() > moved.width());
    assert_ne!(before.mount_lease_id(), moved.mount_lease_id());
    v.apply(Step::ConvertBlock(t, BlockKind::Toggle { collapsed: true }))
        .unwrap();
    assert!(!v.accept_height(moved.with_height(200.)));
    assert!(v.request_height(id).is_none());
}
#[test]
fn inline_measurement_tracks_surviving_object_only() {
    let mut block = Block::default();
    block.content =
        InlineContent::from_parts("a\u{fffc}b", vec![(1, InlineObject::default())], vec![])
            .unwrap();
    let mut v = view(vec![block; 3], Default::default());
    let mut c = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(B, &mut c);
    let id = v.state().editable_at(0).unwrap().id();
    assert!(v.set_inline_size(id, 1, [64., 45.]));
    let stats = v.prepare_frame(B, &mut c);
    assert_eq!(stats.shape_misses, 1);
    assert_eq!(stats.height_memo_hits, 2);
    let width = |v: &RichEditorView| {
        let mut found = None;
        v.query()
            .inline_boxes(id, |at, r| found = Some((at, r.width)));
        found
    };
    v.apply(Step::text(id, 0..0, "文")).unwrap();
    v.prepare_frame(B, &mut c);
    assert_eq!(width(&v), Some((4, 64.)));
    v.undo().unwrap();
    v.prepare_frame(B, &mut c);
    assert_eq!(width(&v), Some((1, 64.)));
    v.apply(Step::text(id, 1..4, "")).unwrap();
    v.prepare_frame(B, &mut c);
    assert_eq!(width(&v), None);
    v.undo().unwrap();
    v.prepare_frame(B, &mut c);
    assert_ne!(width(&v), Some((1, 64.)));
}
#[test]
fn table_spacing_only_follows_final_row() {
    let mut v = view(
        vec![
            Block::table(vec![vec!["1"], vec!["2"]]),
            Block::new(
                BlockKind::CodeBlock {
                    language: "rs".into(),
                },
                "x",
            ),
        ],
        Default::default(),
    );
    let mut c = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(B, &mut c);
    let [a, b, code] = [0, 1, 2].map(|i| {
        v.query()
            .block_rect(v.state().editable_at(i).unwrap().id())
            .unwrap()
    });
    assert_eq!(a.y + a.height, b.y);
    assert_eq!(
        code.y - b.y - b.height,
        RichEditorConfig::default().block_spacing
    );
}

#[test]
fn split_ligature_pixels_match_individually_colored_glyphs() {
    let mut c = ligature_cache();
    let mut draw = |styles: &[(std::ops::Range<usize>, u32)]| {
        let mut v = view(
            vec![Block::new(BlockKind::Paragraph, "office")],
            Default::default(),
        );
        let id = v.state().editable_at(0).unwrap().id();
        v.set_focused(false);
        for (range, color) in styles {
            v.apply(Step::AddMark(
                id,
                MarkSpan::new(range.clone(), MarkKind::TextColor(*color)),
            ))
            .unwrap();
        }
        v.prepare_frame(B, &mut c);
        let mut list = DrawList::new();
        v.paint(&mut list);
        let mut strips = Vec::new();
        for i in 1..4 {
            v.set_selection(DocPoint::new(id, i), DocPoint::new(id, i + 1))
                .unwrap();
            v.prepare_frame(B, &mut c);
            let r = v.query().selection_rects()[0];
            strips.push(r.x.round() as usize..(r.x + r.width).round() as usize);
        }
        (render(&list, &c).0, strips)
    };
    let (plain, strips) = draw(&[]);
    let clear = 0x00ff0000;
    let half = 0xff000080;
    let solid = 0x0000ffff;
    let refs = [
        plain,
        draw(&[(0..6, clear)]).0,
        draw(&[(0..6, half)]).0,
        draw(&[(0..6, solid)]).0,
    ];
    for (styles, colors) in [
        (vec![(2..3, clear)], [0, 1, 0]),
        (vec![(2..3, half)], [0, 2, 0]),
        (vec![(1..2, half), (2..3, clear), (3..4, solid)], [2, 1, 3]),
    ] {
        let (pixels, _) = draw(&styles);
        for (strip, reference) in strips.iter().zip(colors) {
            let mut covered = false;
            for x in strip.clone() {
                for y in 0..24 {
                    let at = 4 * (y * W as usize + x);
                    let pixel = at..at + 4;
                    covered |= refs[0][pixel.clone()] != refs[1][pixel.clone()];
                    assert_eq!(
                        pixels[pixel.clone()],
                        refs[reference][pixel],
                        "({x}, {y}) {styles:?}"
                    );
                }
            }
            assert!(covered);
        }
    }
}

#[test]
fn object_remapping_is_local_and_follows_split_and_join() {
    let mut block = Block::default();
    block.content =
        InlineContent::from_parts("a\u{fffc}b", vec![(1, InlineObject::default())], vec![])
            .unwrap();
    let mut v = view(vec![block; 3000], Default::default());
    for i in 0..3000 {
        assert!(v.set_inline_size(v.state().editable_at(i).unwrap().id(), 1, [64., 32.]));
    }
    let mut c = TextLayoutCache::with_bundled_fonts();
    let id = v.state().editable_at(0).unwrap().id();
    v.apply(Step::text(id, 0..0, "x")).unwrap();
    assert_eq!(v.prepare_frame(B, &mut c).inline_bucket_visits, 1);
    v.apply(Step::SplitBlock(id, 2, 0)).unwrap();
    let right = v.state().editable_at(1).unwrap().id();
    let check = |v: &mut RichEditorView, c: &mut TextLayoutCache, id, at| {
        assert_eq!(v.prepare_frame(B, c).inline_bucket_visits, 2);
        let mut size = None;
        v.query()
            .inline_boxes(id, |offset, r| size = Some((offset, r.width)));
        assert_eq!(size, Some((at, 64.)));
    };
    check(&mut v, &mut c, right, 0);
    v.apply(Step::JoinBlock(id, right)).unwrap();
    check(&mut v, &mut c, id, 2);
    v.undo().unwrap();
    check(&mut v, &mut c, right, 0);
    v.undo().unwrap();
    check(&mut v, &mut c, id, 2);
}

#[test]
fn split_cluster_replays_only_its_own_glyphs() {
    let mut c = ligature_cache();
    let text = format!("office {}", "colored text ".repeat(80));
    let mut v = view(
        vec![Block::new(BlockKind::Paragraph, &text)],
        Default::default(),
    );
    let id = v.selection().unwrap()[0].block();
    for (i, at) in std::iter::once(2)
        .chain((7..text.len()).step_by(13))
        .enumerate()
    {
        v.apply(Step::AddMark(
            id,
            MarkSpan::new(
                at..at + 1,
                MarkKind::TextColor(if i % 2 == 0 { 0xff0000ff } else { 0x0000ffff }),
            ),
        ))
        .unwrap();
    }
    v.prepare_frame(B, &mut c);
    let query = v.query();
    let p = query.paragraph(id).unwrap();
    let ligature = p
        .clusters()
        .iter()
        .find(|c| c.byte_range == (1..4))
        .unwrap();
    let mut list = DrawList::new();
    v.paint(&mut list);
    assert_eq!(
        list.glyphs().len(),
        p.glyphs().len() + 2 * ligature.glyph_range.len()
    );
    assert!(list.is_balanced());
}

#[test]
fn marked_clause_ink_matches_across_plain_and_mounted_text() {
    use fret_core::text::{TextDecorationStyle, Utf16Range, target::*};
    let mut c = TextLayoutCache::with_bundled_fonts();
    let theme = RichEditorTheme::light();
    let mut draw = |kind| {
        let mut v = view(vec![Block::new(kind, "text")], theme.clone());
        let stamp = v.input_status().stamp();
        v.apply_input(TextInputRequest::SetMarkedText {
            expected_target: stamp.target,
            expected_content: stamp.content,
            expected_composition: stamp.composition,
            replace_range_utf16: None,
            text: "abcd".into(),
            relative_selection_utf16: [4; 2],
            clauses: vec![
                PreeditClause::new(
                    Utf16Range::new(0, 2),
                    PreeditClauseStyle::Converted,
                    TextDecorationStyle::Dashed,
                ),
                PreeditClause::new(
                    Utf16Range::new(2, 4),
                    PreeditClauseStyle::TargetSelected,
                    TextDecorationStyle::Solid,
                ),
            ],
        })
        .unwrap();
        v.prepare_frame(B, &mut c);
        let mut list = DrawList::new();
        v.paint(&mut list);
        list.commands()
            .iter()
            .filter_map(|cmd| match cmd {
                fret_render::DrawCmd::SdfQuad {
                    bounds,
                    fill,
                    paint,
                    ..
                } if *fill == theme.ime || *fill == theme.ime_active => {
                    Some((*fill, bounds.height, paint.is_some()))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let plain = draw(BlockKind::Paragraph);
    assert_eq!(plain.len(), 2);
    assert!(plain[0].2);
    assert_eq!(plain[1], (theme.ime_active, 2., false));
    assert_eq!(
        plain,
        draw(BlockKind::CodeBlock {
            language: "rs".into()
        })
    );
}

#[test]
fn clause_resolution_is_complete_order_independent_for_selected_targets() {
    use fret_core::text::{
        PreeditClause, PreeditClauseStyle::*, TextDecorationStyle::*, Utf16Range,
    };
    let clause = |a, b, kind, style| PreeditClause::new(Utf16Range::new(a, b), kind, style);
    let target = clause(1, 3, TargetSelected, Solid);
    let converted = clause(0, 4, Converted, Dashed);
    let empty = clause(2, 2, TargetSelected, Dashed);
    let resolve = |clauses: &[_]| fret_editor::preedit_underlines("abcd", clauses).unwrap();
    assert_eq!(
        resolve(&[target, empty]),
        vec![(0..1, Solid, 1.), (1..3, Solid, 2.), (3..4, Solid, 1.)]
    );
    for clauses in [[converted, target], [target, converted]] {
        assert_eq!(
            resolve(&clauses),
            vec![(0..1, Dashed, 1.), (1..3, Solid, 2.), (3..4, Dashed, 1.)]
        );
    }
    assert_eq!(resolve(&[empty]), vec![(0..4, Solid, 1.)]);
}

#[test]
fn rtl_chrome_repaints_selection_without_layout_and_caps_the_right_edge() {
    let config = RichEditorConfig::default().with(|c| {
        c.direction = fret_core::text::TextDirection::Rtl;
        c.show_authoring_chrome = true;
        c.block_spacing = 16.;
    });
    let mut v = RichEditorView::new(
        RichDocument::new(
            DocumentId(1.try_into().unwrap()),
            Default::default(),
            vec![
                Block::new(BlockKind::Paragraph, ""),
                Block::new(BlockKind::Paragraph, "Destination"),
                Block::new(BlockKind::Paragraph, "Source"),
            ],
        )
        .unwrap(),
        config,
        RichEditorTheme::light(),
    );
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.type_text("/head").unwrap();
    v.prepare_frame(B, &mut cache);
    let paint = |v: &RichEditorView| {
        let mut list = DrawList::new();
        v.paint(&mut list);
        render(&list, &cache).0
    };
    let first = paint(&v);
    let menu = v.slash_menu().unwrap().anchor_rect;
    let pixel = |pixels: &[u8], x: f32, y: f32| {
        let start = 4 * (y as usize * W as usize + x as usize);
        <[u8; 4]>::try_from(&pixels[start..start + 4]).unwrap()
    };
    v.slash_menu_key(RichKey::Down).unwrap();
    let next = paint(&v);
    let sample = |pixels: &[u8], row: f32| pixel(pixels, menu.x + 20., menu.y + 18. + row * 30.);
    assert_ne!(sample(&first, 0.), sample(&next, 0.));
    assert_eq!(sample(&first, 0.), sample(&next, 1.));
    let ink = |start: f32| {
        (0..72).any(|dx| {
            (0..18).any(|dy| {
                pixel(&next, start + dx as f32, menu.y + 9. + dy as f32) != sample(&next, 0.)
            })
        })
    };
    assert!(!ink(menu.x + 12.) && ink(menu.x + menu.width - 86.));
    v.dismiss_slash_menu();
    let id = v.state().editable_at(2).unwrap().id();
    let r = v
        .query()
        .block_rect(v.state().editable_at(1).unwrap().id())
        .unwrap();
    assert!(v.begin_block_drag(id, [30., r.y + 1.]));
    let line = v.block_drag().unwrap().target.unwrap().indicator_rect;
    let drag = paint(&v);
    assert_eq!(
        pixel(&drag, line.x + line.width + 1., line.y),
        pixel(&drag, line.x + 12., line.y)
    );
    assert_ne!(
        pixel(&drag, line.x - 2., line.y),
        pixel(&drag, line.x + 12., line.y)
    );
    dump_pixels("rtl_menu", [W, H], &next);
    dump_pixels("rtl_drag", [W, H], &drag);
}

#[test]
fn theme_palettes_meet_wcag_contrast_floors() {
    // `Color` stores linear sRGB channels, so relative luminance is a direct dot product.
    let luminance = |c: Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
    let ratio = |a: Color, b: Color| {
        let (hi, lo) = match (luminance(a), luminance(b)) {
            (x, y) if x >= y => (x, y),
            (x, y) => (y, x),
        };
        (hi + 0.05) / (lo + 0.05)
    };
    for (name, t, text_floor, ui_floor) in [
        ("light", RichEditorTheme::light(), 4.5, 3.0),
        ("dark", RichEditorTheme::dark(), 4.5, 3.0),
        ("high_contrast", RichEditorTheme::high_contrast(), 7.0, 7.0),
    ] {
        for (pair, fg, bg) in [
            ("body/surface", t.body, t.surface),
            ("heading/surface", t.heading, t.surface),
            ("muted/surface", t.muted, t.surface),
            ("muted/code_card", t.muted, t.code_card),
            ("muted/callout", t.muted, t.callout),
            ("badge/code_card", t.badge, t.code_card),
            ("badge/chrome_surface", t.badge, t.chrome_surface),
            ("link/surface", t.link, t.surface),
            ("link/callout", t.link, t.callout),
            ("quote/surface", t.quote, t.surface),
            ("body/callout", t.body, t.callout),
            ("body/warning", t.body, t.warning),
            ("body/chrome", t.body, t.chrome_surface),
            ("body/chrome_highlight", t.body, t.chrome_highlight),
            ("accent/chrome_highlight", t.accent, t.chrome_highlight),
            ("inline_code/pill", t.inline_code, t.inline_code_bg),
            (
                "code_comment/code_card",
                t.editor.syntax_comment,
                t.code_card,
            ),
            ("ime/surface", t.ime, t.surface),
            ("ime_active/surface", t.ime_active, t.surface),
        ] {
            let r = ratio(fg, bg);
            assert!(
                r >= text_floor,
                "{name} {pair} contrast {r:.2}:1 < {text_floor}:1"
            );
        }
        for (pair, fg, bg) in [
            ("checkbox_border/surface", t.checkbox_border, t.surface),
            ("accent/callout", t.accent, t.callout),
            ("accent/chrome_surface", t.accent, t.chrome_surface),
            ("warning_accent/warning", t.warning_accent, t.warning),
            ("drop_indicator/surface", t.drop_indicator, t.surface),
        ] {
            let r = ratio(fg, bg);
            assert!(
                r >= ui_floor,
                "{name} {pair} UI contrast {r:.2}:1 < {ui_floor}:1"
            );
        }
    }
}

#[test]
fn chrome_hit_bounds_active_indicator_and_highlight_legibility() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let chrome_view = |blocks: Vec<Block>, theme: RichEditorTheme| {
        RichEditorView::new(
            RichDocument::new(
                DocumentId(1.try_into().unwrap()),
                Default::default(),
                blocks,
            )
            .unwrap(),
            RichEditorConfig::default().with(|c| c.show_authoring_chrome = true),
            theme,
        )
    };
    // 1. Slash menu half-open shared boundary, 3px padding containment, and 3-theme active bar.
    for theme in [
        RichEditorTheme::light(),
        RichEditorTheme::dark(),
        RichEditorTheme::high_contrast(),
    ] {
        let mut v = chrome_view(vec![Block::default()], theme.clone());
        v.type_text("/").unwrap();
        v.prepare_frame(B, &mut cache);
        let menu = v.slash_menu().unwrap();
        let r = menu.anchor_rect;
        assert!(menu.contains([r.x + 1., r.y + 1.]));
        assert_eq!(menu.item_at([r.x + 1., r.y + 1.]), None);
        assert_eq!(menu.item_at([r.x + 12., r.y + 3.]), Some(0));
        assert_eq!(menu.item_at([r.x + 12., r.y + 33.]), Some(1));
        assert!(!menu.contains([r.x + r.width, r.y + 10.]));
        let mut list = DrawList::new();
        v.paint(&mut list);
        let (pixels, _) = render(&list, &cache);
        let bar_x = (r.x + 4.).round() as usize;
        let bar_y = (r.y + 18.).round() as usize;
        let sample = &pixels[(bar_y * W as usize + bar_x) * 4..][..4];
        assert_eq!(pixel_color(sample), theme.accent);
    }
    // 2. Floating toolbar 1px group dividers sit outside button hits without drifting.
    let mut v = chrome_view(
        vec![Block::new(BlockKind::Paragraph, "Format selection")],
        RichEditorTheme::light(),
    );
    let id = v.state().editable_at(0).unwrap().id();
    v.set_selection(DocPoint::new(id, 0), DocPoint::new(id, 6))
        .unwrap();
    v.prepare_frame(B, &mut cache);
    let bar = v.selection_toolbar().unwrap();
    let r = bar.anchor_rect;
    let mid_y = r.y + r.height * 0.5;
    assert!(bar.contains([r.x + 1., mid_y]));
    assert_eq!(bar.button_at([r.x + 1., mid_y]), None);
    let mut gaps = Vec::new();
    for dx in 3..(r.width as i32 - 3) {
        let x = r.x + dx as f32 + 0.5;
        if bar.button_at([x, mid_y]).is_none() {
            gaps.push(x);
        }
    }
    assert_eq!(gaps.len(), 2);
    assert_eq!(bar.button_at([gaps[0] - 1., mid_y]), Some(3));
    assert_eq!(bar.button_at([gaps[0] + 1., mid_y]), Some(4));
    assert_eq!(bar.button_at([gaps[1] - 1., mid_y]), Some(4));
    assert_eq!(bar.button_at([gaps[1] + 1., mid_y]), Some(5));
    // 3. Explicit highlights composite over the real block surface before choosing ink:
    //    - transparent / translucent highlights keep readable theme ink (never white-on-white);
    //    - opaque bright highlights over dark/HC adapt inline code to >= 4.5:1;
    //    - mid-gray `#777777` picks pure black (4.69:1) over white (4.48:1).
    let first_glyph_color = |v: &RichEditorView| {
        let mut list = DrawList::new();
        v.paint(&mut list);
        list.commands()
            .iter()
            .find_map(|cmd| match cmd {
                fret_render::DrawCmd::GlyphRun { color, .. } => Some(*color),
                _ => None,
            })
            .unwrap()
    };
    let ratio = |fg, bg, surface| {
        fret_render::color::measure_contrast(fg, bg, Some(surface))
            .unwrap()
            .wcag_ratio
    };
    for (theme, mark_code, rgba, min_ratio) in [
        (RichEditorTheme::light(), false, 0x00000000, 4.5),
        (RichEditorTheme::light(), false, 0x00000020, 4.5),
        (RichEditorTheme::dark(), false, 0xffffff00, 4.5),
        (RichEditorTheme::light(), false, 0x777777ff, 4.5),
        (RichEditorTheme::dark(), true, 0xfbf3dbff, 4.5),
        (RichEditorTheme::high_contrast(), true, 0xfbf3dbff, 7.0),
    ] {
        let mut v = view(
            vec![Block::new(BlockKind::Paragraph, "code")],
            theme.clone(),
        );
        let id = v.state().editable_at(0).unwrap().id();
        if mark_code {
            v.apply(Step::AddMark(id, MarkSpan::new(0..4, MarkKind::Code)))
                .unwrap();
        }
        v.apply(Step::AddMark(
            id,
            MarkSpan::new(0..4, MarkKind::Highlight(rgba)),
        ))
        .unwrap();
        v.set_focused(false);
        v.prepare_frame(B, &mut cache);
        let fg = first_glyph_color(&v);
        let [r, g, b, a] = rgba.to_be_bytes();
        let bg = Color::from_srgb8(r, g, b, a);
        let contrast = ratio(fg, bg, theme.surface);
        assert!(
            contrast >= min_ratio,
            "highlight {rgba:#010x} produced fg {fg:?} with contrast {contrast:.2}:1 < {min_ratio}:1"
        );
    }
}
