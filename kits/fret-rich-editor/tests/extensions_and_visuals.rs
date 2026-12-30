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
    for h in [121., 122.] {
        let r = a.request_height(id).unwrap();
        assert!(a.accept_height(r.with_height(h)))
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
    assert!(list.is_balanced());
    let stride = W as usize * 4;
    let mut pixels = vec![0; stride * H as usize];
    let stats = CpuUiRenderer::default()
        .render(
            list,
            CpuTarget {
                pixels: &mut pixels,
                width: W,
                height: H,
                stride,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor: 1.,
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
    assert_eq!(sample(140), [233, 243, 255]);
    assert_eq!(sample(240), [0, 0, 255]);
}
fn scene(theme: RichEditorTheme) -> (DrawList, TextLayoutCache) {
    use BlockKind::*;
    let mut rich = Block::default();
    rich.content = InlineContent::from_parts(
        "office   Review the draft   \u{fffc}    open notes",
        vec![(28, InlineObject::default())],
        vec![
            MarkSpan::new(2..3, MarkKind::Underline),
            MarkSpan::new(2..3, MarkKind::TextColor(0xe93631ff)),
            MarkSpan::new(2..3, MarkKind::Highlight(0xffdf88ff)),
            MarkSpan::new(9..15, MarkKind::Bold),
            MarkSpan::new(20..25, MarkKind::Strike),
            MarkSpan::new(35..45, MarkKind::Link("notes".into())),
        ],
    )
    .unwrap();
    let mut rtl = Block::default();
    rtl.content = InlineContent::from_parts(
        "שלום 123",
        vec![],
        vec![MarkSpan::new(9..12, MarkKind::Bold)],
    )
    .unwrap();
    let mut v = view(
        vec![
            Block::new(Heading { level: 1 }, "Release notes"),
            rich,
            rtl,
            Block::new(
                Callout {
                    tone: "info".into(),
                    icon: "".into(),
                },
                "Preview changes before publishing.",
            ),
            Block::new(Quote, "A short quote from the design review."),
            Block::new(Toggle { collapsed: true }, "Earlier revisions"),
            Block::new(TaskListItem { checked: true }, "Update examples"),
            Block::new(OrderedListItem { start: 2 }, "Check compatibility"),
            Block::table(vec![vec!["Platform", "State"], vec!["Desktop", "Ready"]]),
            Block::new(
                CodeBlock {
                    language: "rust".into(),
                },
                "let total = items.len();",
            ),
            Block::new(Divider, ""),
        ],
        theme,
    );
    let mut cache = TextLayoutCache::with_bundled_fonts();
    cache.register_font_bytes(include_bytes!("../../../examples/NotoSansHebrew.ttf"));
    cache.register_font_bytes(include_bytes!(
        "../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf"
    ));
    v.set_focused(false);
    let stats = v.prepare_frame(B, &mut cache);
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
            .any(|r| !r.is_rtl && r.byte_range.end >= 12)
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
    (list, cache)
}
#[test]
fn rich_palettes() {
    for (name, theme) in [
        ("light", RichEditorTheme::light()),
        ("dark", RichEditorTheme::dark()),
        ("contrast", RichEditorTheme::high_contrast()),
    ] {
        let (list, cache) = scene(theme);
        let (p, _) = render(&list, &cache);
        assert!(
            p.as_chunks::<4>()
                .0
                .iter()
                .filter(|c| c[..3] != p[..3])
                .count()
                > 10000
        );
        if let Some(dir) = std::env::var_os("FRET_RICH_EDITOR_DUMP_PNG_DIR") {
            let file =
                std::fs::File::create(std::path::PathBuf::from(dir).join(format!("{name}.png")))
                    .unwrap();
            let mut enc = png::Encoder::new(file, W, H);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().unwrap().write_image_data(&p).unwrap()
        }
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
    let (list, cache) = scene(RichEditorTheme::dark());
    let (pixels, stats) = render(&list, &cache);
    let cpu = CpuCapture {
        image: RgbaImage::from_rgba8([W, H], pixels).unwrap(),
        stats,
    };
    let gpu = renderer
        .capture_draw_list_with_resolver(&list, [W, H], 1., &cache)
        .unwrap();
    gpu.assert_cpu_parity(
        "rich-editor.png",
        &cpu,
        GoldenTolerance {
            max_channel_delta: 24,
            max_differing_pixels: (W * H / 100) as usize,
        },
    )
    .unwrap()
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
