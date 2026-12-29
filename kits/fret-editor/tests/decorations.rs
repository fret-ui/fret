use fret_core::{
    NodeKind, NodeStyle, UiTree,
    layout::{LayoutPass, Length, ViewportMetrics},
    paint::{PaintCache, extract_draw_list},
    text::{TextLayoutCache, TextStyle},
};
use fret_editor::{
    CHUNK_SIZE, ChangeDesc, ChangeError, ChangeSet, ChangeSpec, Decoration, EditOrigin,
    HistoryPolicy, MapAssoc, RangeEntry, RangeSetBuilder, SelectionRange, SelectionSet, TextEdit,
    Transaction, UnderlineStyle, ViewportProjection,
};
use fret_render::{Color, DrawList};

struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0
    }
    fn range(&mut self, max: usize) -> usize {
        if max == 0 {
            0
        } else {
            (self.next_u64() as usize) % max
        }
    }
}

fn random_change_desc(rng: &mut Rng, doc_len: usize) -> ChangeDesc {
    let edit_count = rng.range(5);
    let mut points = Vec::with_capacity(edit_count * 2);
    for _ in 0..edit_count * 2 {
        points.push(rng.range(doc_len + 1));
    }
    points.sort_unstable();
    let mut specs = Vec::new();
    for pair in points.as_chunks::<2>().0 {
        let ins = rng.range(8);
        specs.push(ChangeSpec::replace(pair[0], pair[1], ins));
    }
    ChangeDesc::from_edits(doc_len, specs).unwrap()
}

#[test]
fn change_desc_compose_and_map_pos_laws_hold_across_500_random_triples() {
    let mut rng = Rng(0x5085_C0DE_u64);
    for _ in 0..500 {
        let len0 = rng.range(48);
        let c1 = random_change_desc(&mut rng, len0);
        let c2 = random_change_desc(&mut rng, c1.new_length());
        let c3 = random_change_desc(&mut rng, c2.new_length());

        // 1. Strict monoid associativity of composition: (c1 ∘ c2) ∘ c3 == c1 ∘ (c2 ∘ c3).
        let c12 = c1.compose(&c2).unwrap();
        let c23 = c2.compose(&c3).unwrap();
        assert_eq!(c12.compose(&c3).unwrap(), c1.compose(&c23).unwrap());
        assert_eq!(c12.length(), c1.length());
        assert_eq!(c12.new_length(), c2.new_length());

        // 2. Exact homomorphism for every surviving position + containment envelope for replaced ones.
        for pos in 0..=len0 {
            for (assoc, reset) in [
                (MapAssoc::Before, MapAssoc::Before),
                (MapAssoc::After, MapAssoc::After),
            ] {
                let stepped = c2.map_pos(c1.map_pos(pos, assoc), assoc);
                if let Some(surviving) = c12.map_pos_opt(pos, reset) {
                    assert_eq!(
                        stepped, surviving,
                        "surviving map_pos mismatch at pos={pos}, assoc={assoc:?}"
                    );
                } else {
                    let lo = c12.map_pos(pos, MapAssoc::Before);
                    let hi = c12.map_pos(pos, MapAssoc::After);
                    assert!(
                        (lo..=hi).contains(&stepped),
                        "replaced pos={pos} stepped={stepped} escaped composed bounds [{lo}, {hi}]"
                    );
                }
            }
        }
    }

    // 3. Pure insertions (no deletions) satisfy exact map_pos associativity for every position & bias.
    for _ in 0..200 {
        let len0 = rng.range(40);
        let ins1: Vec<_> = (0..rng.range(4))
            .map(|_| ChangeSpec::insert(rng.range(len0 + 1), rng.range(6)))
            .collect();
        let c1 = ChangeDesc::from_edits(len0, ins1).unwrap();
        let ins2: Vec<_> = (0..rng.range(4))
            .map(|_| ChangeSpec::insert(rng.range(c1.new_length() + 1), rng.range(6)))
            .collect();
        let c2 = ChangeDesc::from_edits(c1.new_length(), ins2).unwrap();
        let composed = c1.compose(&c2).unwrap();
        for pos in 0..=len0 {
            for assoc in [MapAssoc::Before, MapAssoc::After] {
                assert_eq!(
                    c2.map_pos(c1.map_pos(pos, assoc), assoc),
                    composed.map_pos(pos, assoc)
                );
            }
        }
    }
}

#[test]
fn change_desc_map_pos_opt_resets_on_deletion_and_preserves_insertions() {
    // Doc len 10: insert 4 at 3, delete 6..9.
    let desc =
        ChangeDesc::from_edits(10, [ChangeSpec::insert(3, 4), ChangeSpec::delete(6, 9)]).unwrap();
    assert_eq!(desc.new_length(), 11);

    // Pure insertion at 3 is NOT a deletion: Reset modes keep exact mapped offset.
    assert_eq!(desc.map_pos_opt(3, MapAssoc::Before), Some(3));
    assert_eq!(desc.map_pos_opt(3, MapAssoc::After), Some(7));

    // Deletion 6..9 (mapped to offset 10):
    assert_eq!(desc.map_pos_opt(6, MapAssoc::Before), Some(10));
    assert_eq!(desc.map_pos_opt(6, MapAssoc::After), None);
    assert_eq!(desc.map_pos_opt(7, MapAssoc::Before), None);
    assert_eq!(desc.map_pos_opt(8, MapAssoc::After), None);
    assert_eq!(desc.map_pos_opt(9, MapAssoc::Before), None);
    assert_eq!(desc.map_pos_opt(9, MapAssoc::After), Some(10));
    assert_eq!(desc.map_pos_opt(10, MapAssoc::After), Some(11));
}

#[test]
fn change_set_apply_compose_and_invert_round_trip_utf8_and_cjk() {
    let doc0 = "fn main() { let 颜色 = \"oklch(0.7 0.2 142)\"; }\n";
    let start_cjk = doc0.find("颜色").unwrap();
    let end_cjk = start_cjk + "颜色".len();

    let cs1 = ChangeSet::from_edits(
        doc0.len(),
        [
            TextEdit::replace(start_cjk, end_cjk, "gamut_color"),
            TextEdit::insert(doc0.len(), "// tail\n"),
        ],
    )
    .unwrap();
    let doc1 = cs1.apply(doc0).unwrap();
    assert_eq!(
        doc1,
        "fn main() { let gamut_color = \"oklch(0.7 0.2 142)\"; }\n// tail\n"
    );

    let inv1 = cs1.invert(doc0).unwrap();
    assert_eq!(inv1.apply(&doc1).unwrap(), doc0);

    let cs2 = ChangeSet::from_edits(
        doc1.len(),
        [
            TextEdit::delete(0, 3),
            TextEdit::replace(
                doc1.find("0.7").unwrap(),
                doc1.find("0.7").unwrap() + 3,
                "0.82",
            ),
        ],
    )
    .unwrap();
    let doc2 = cs2.apply(&doc1).unwrap();
    let composed = cs1.compose(&cs2).unwrap();
    assert_eq!(composed.apply(doc0).unwrap(), doc2);
    assert_eq!(composed.invert(doc0).unwrap().apply(&doc2).unwrap(), doc0);

    let tx = Transaction::new(composed, EditOrigin::UserInput, 0)
        .with_selection(SelectionSet::single(SelectionRange::new(4, 12)));
    assert_eq!(tx.selection().unwrap().primary().range(), 4..12);
    assert_eq!(tx.origin(), EditOrigin::UserInput);
    assert!(matches!(tx.history_policy(), HistoryPolicy::RecordSeparate));
}

#[test]
fn range_set_structural_arc_sharing_and_viewport_query_parity_at_10k_ranges() {
    const COUNT: usize = 10_000;
    let mut builder = RangeSetBuilder::with_capacity(COUNT);
    for i in 0..COUNT {
        let start = i * 12;
        let dec = match i % 4 {
            0 => Decoration::syntax(fret_editor::palette_color(Color::from_srgb8(
                100, 180, 255, 255,
            ))),
            1 => Decoration::wavy_underline(fret_editor::palette_color(Color::from_srgb8(
                239, 68, 68, 255,
            ))),
            2 => {
                let mut d = Decoration::syntax(fret_editor::palette_color(Color::from_srgb8(
                    245, 158, 11, 255,
                )));
                d.paint.underline = Some(fret_editor::UnderlineStyle::Dotted);
                d
            }
            _ => Decoration::inlay(
                ": u32",
                fret_editor::palette_color(Color::WHITE),
                fret_editor::palette_color(Color::BLACK),
            ),
        };
        if i % 4 == 3 {
            builder.add_point(start, dec);
        } else {
            builder.add(start, start + 8, dec);
        }
    }
    let set = builder.build();
    assert_eq!(set.len(), COUNT);
    assert_eq!(set.chunk_count(), COUNT.div_ceil(CHUNK_SIZE));

    // Verify O(log N + v) `between` matches brute-force full scan identically.
    let q_from = 48_005usize;
    let q_to = 49_210usize;
    let mut sliced = Vec::new();
    set.between(q_from, q_to, |from, to, dec| {
        sliced.push((from, to, dec.clone()));
    });
    let expected: Vec<_> = set
        .iter()
        .filter(|&(from, to, _)| {
            if from == to {
                from >= q_from && from <= q_to
            } else {
                from < q_to && to > q_from
            }
        })
        .map(|(from, to, dec)| (from, to, dec.clone()))
        .collect();
    assert_eq!(sliced, expected);
    assert!(!sliced.is_empty());

    // Single-character insertion near the middle must share >= 98% of Arc chunks (before AND after!).
    let doc_len = COUNT * 12 + 16;
    let edit = ChangeDesc::from_edits(doc_len, [ChangeSpec::insert(60_000, 5)]).unwrap();
    let mapped = set.map(&edit);
    assert_eq!(mapped.len(), COUNT);
    let shared = set.shared_chunk_count(&mapped);
    assert!(
        shared + 2 >= set.chunk_count(),
        "expected almost all chunks structurally shared via Arc: shared={shared}, total={}",
        set.chunk_count()
    );
    // Verify ranges after the insertion shifted by +5.
    let mut after_first = None;
    mapped.between(60_100, 60_200, |from, to, _| {
        after_first.get_or_insert((from, to));
    });
    assert!(after_first.is_some());
    let (f, _) = after_first.unwrap();
    assert_eq!((f - 5) % 12, 0);

    // Incremental update on a small middle window preserves prefix & suffix Arc chunks.
    let updated = set.update(
        24_000,
        24_100,
        |_, _, _| false,
        &[RangeEntry::new(24_010, 24_040, {
            let mut d = Decoration::syntax(fret_editor::palette_color(Color::WHITE));
            d.paint.underline = Some(fret_editor::UnderlineStyle::Dashed);
            d
        })],
    );
    let shared_update = set.shared_chunk_count(&updated);
    assert!(
        shared_update + 3 >= set.chunk_count(),
        "expected untouched prefix/suffix chunks shared: shared={shared_update}, total={}",
        set.chunk_count()
    );
}

#[test]
fn steady_state_viewport_projection_and_paint_incur_zero_heap_allocations() {
    // Build a 400-line document with syntax, diagnostic squiggles, line highlight, and inlays.
    let mut doc = String::new();
    let mut builder = RangeSetBuilder::new();
    for line in 0..400 {
        let line_start = doc.len();
        let text = format!("let item_{line:03} = compute_value({line});\n");
        doc.push_str(&text);
        builder.add(
            line_start,
            line_start + 3,
            Decoration::syntax(fret_editor::palette_color(Color::from_srgb8(
                192, 132, 252, 255,
            ))),
        );
        if line % 10 == 0 {
            builder.add(
                line_start + 15,
                line_start + 28,
                Decoration::wavy_underline(fret_editor::palette_color(Color::from_srgb8(
                    239, 68, 68, 255,
                ))),
            );
            builder.add_point(
                line_start,
                fret_editor::line_highlight(Color::from_srgb8(239, 68, 68, 24)),
            );
        }
        if line % 15 == 0 {
            builder.add_point(
                line_start + 12,
                Decoration::inlay(
                    ": i32",
                    fret_editor::palette_color(Color::WHITE),
                    fret_editor::palette_color(Color::from_srgb8(40, 44, 52, 220)),
                ),
            );
        }
    }
    let decorations = builder.build();

    let mut tree = UiTree::new();
    let editor_node = tree.spawn(NodeKind::Text(doc.as_str().into()), NodeStyle::default());
    tree.node_mut(editor_node)
        .unwrap()
        .set_text_style(Some(TextStyle::default().with(|ts| {
            ts.font_size = Length::Px(13.0);
        })))
        .unwrap();

    let mut text_cache = TextLayoutCache::with_bundled_fonts();
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([640.0, 480.0])).with_text(&mut text_cache, 1.0),
    );

    let mut projector = ViewportProjection::new();
    projector.sync_text(&doc);
    let mut draw_list = DrawList::with_capacity(512, 4096);
    let mut paint_cache = PaintCache::new();

    // Warm up projection, overlay capacities, DrawList, and glyph/keycap caches across two windows.
    for window in [0..30, 5..35, 0..30] {
        projector.project_visible_lines(&mut tree, editor_node, &[&decorations], window);
        draw_list.clear();
        extract_draw_list(
            &tree,
            editor_node,
            &mut text_cache,
            &mut paint_cache,
            1.0,
            &mut draw_list,
        );
    }
    let shapes_after_warmup = text_cache.shape_count();

    // Steady-state measurement: repeated RangeSet slicing + viewport projection + DrawList extraction = 0 B!
    let info = allocation_counter::measure(|| {
        for step in 0..20 {
            let start = step % 6;
            let window = start..start + 25;
            let mut count = 0usize;
            let bytes = projector.line_index().visible_byte_range(window.clone());
            decorations.between(bytes.start, bytes.end, |_, _, _| count += 1);
            assert!(count > 0);
            let mut iter_count = 0usize;
            for _ in decorations.iter_between(bytes.start, bytes.end) {
                iter_count += 1;
            }
            assert_eq!(count, iter_count);
            projector.project_visible_lines(&mut tree, editor_node, &[&decorations], window);
            draw_list.clear();
            extract_draw_list(
                &tree,
                editor_node,
                &mut text_cache,
                &mut paint_cache,
                1.0,
                &mut draw_list,
            );
        }
    });
    assert_eq!(
        text_cache.shape_count(),
        shapes_after_warmup,
        "steady-state decoration scroll/projection must trigger 0 Parley reshapes"
    );
    assert_eq!(
        info.bytes_total, 0,
        "steady-state RangeSet iteration + ViewportProjection + DrawList paint must allocate 0 B, got {info:?}"
    );
    let _ = UnderlineStyle::Wavy;
}

#[test]
fn change_set_compose_rejects_multibyte_utf8_slicing_without_panicking() {
    // 1. CJK insert `"颜色"` (6 bytes) partially deleted/sliced by `other`: returns Err, never panics!
    let cs_cjk = ChangeSet::from_edits(0, [TextEdit::insert(0, "颜色")]).unwrap();
    let mid_delete_first = ChangeSet::from_edits(6, [TextEdit::delete(0, 1)]).unwrap();
    assert_eq!(
        cs_cjk.compose(&mid_delete_first),
        Err(ChangeError::InvalidUtf8Boundary { offset: 1 })
    );
    let mid_delete_second = ChangeSet::from_edits(6, [TextEdit::delete(2, 5)]).unwrap();
    assert_eq!(
        cs_cjk.compose(&mid_delete_second),
        Err(ChangeError::InvalidUtf8Boundary { offset: 2 })
    );
    // Mid-character insertion inside inserted CJK char:
    let mid_insert = ChangeSet::from_edits(6, [TextEdit::insert(1, "x")]).unwrap();
    assert_eq!(
        cs_cjk.compose(&mid_insert),
        Err(ChangeError::InvalidUtf8Boundary { offset: 1 })
    );

    // 2. Emoji insert `"a🦀b"` (6 bytes) with prefix offset 10 in intermediate document:
    let cs_emoji = ChangeSet::from_edits(10, [TextEdit::insert(10, "a🦀b")]).unwrap();
    // `"🦀"` spans intermediate bytes 11..15; deleting 11..13 must report intermediate offset 13!
    let bad_emoji = ChangeSet::from_edits(16, [TextEdit::delete(11, 13)]).unwrap();
    assert_eq!(
        cs_emoji.compose(&bad_emoji),
        Err(ChangeError::InvalidUtf8Boundary { offset: 13 })
    );
    // Valid deletion of whole `"🦀"` (11..15) succeeds and composes cleanly!
    let ok_emoji = ChangeSet::from_edits(16, [TextEdit::delete(11, 15)]).unwrap();
    let composed = cs_emoji.compose(&ok_emoji).unwrap();
    assert_eq!(composed.apply("0123456789").unwrap(), "0123456789ab");

    // 3. Adjacent split deletes `[delete(0, 1), delete(1, 3)]` on `"中"` must be rejected by
    //    `apply`, `invert`, AND `compose`!
    let split_del =
        ChangeSet::from_edits(3, [TextEdit::delete(0, 1), TextEdit::delete(1, 3)]).unwrap();
    assert_eq!(
        split_del.apply("中"),
        Err(ChangeError::InvalidUtf8Boundary { offset: 1 })
    );
    assert_eq!(
        split_del.invert("中"),
        Err(ChangeError::InvalidUtf8Boundary { offset: 1 })
    );
    let ins_zhong = ChangeSet::from_edits(0, [TextEdit::insert(0, "中")]).unwrap();
    assert_eq!(
        ins_zhong.compose(&split_del),
        Err(ChangeError::InvalidUtf8Boundary { offset: 1 })
    );
    let empty3 = ChangeSet::empty(3);
    let composed_split = empty3.compose(&split_del).unwrap();
    assert_eq!(
        composed_split.apply("中"),
        Err(ChangeError::InvalidUtf8Boundary { offset: 1 })
    );
}

#[test]
fn change_desc_merged_replace_envelope_and_length_overflow() {
    // Explicit adjacent-replace envelope regression: (c1: 1..2->1, c2: 0..1->1) -> merged 0..2->2.
    let c1 = ChangeDesc::from_edits(2, [ChangeSpec::replace(1, 2, 1)]).unwrap();
    let c2 = ChangeDesc::from_edits(2, [ChangeSpec::replace(0, 1, 1)]).unwrap();
    let c12 = c1.compose(&c2).unwrap();
    assert_eq!(
        c12,
        ChangeDesc::from_edits(2, [ChangeSpec::replace(0, 2, 2)]).unwrap()
    );
    // At pos=0, After steps to 1 (strictly inside composed envelope [0, 2]).
    let stepped = c2.map_pos(c1.map_pos(0, MapAssoc::After), MapAssoc::After);
    assert_eq!(stepped, 1);
    assert!(
        (c12.map_pos(0, MapAssoc::Before)..=c12.map_pos(0, MapAssoc::After)).contains(&stepped)
    );

    // Checked arithmetic returns Err(ChangeError::LengthOverflow) instead of overflowing.
    assert_eq!(
        ChangeDesc::from_edits(1, [ChangeSpec::insert(0, usize::MAX)]),
        Err(ChangeError::LengthOverflow)
    );
    assert_eq!(
        ChangeDesc::from_edits(
            0,
            [ChangeSpec::insert(0, usize::MAX), ChangeSpec::insert(0, 1),]
        ),
        Err(ChangeError::LengthOverflow)
    );
}

#[test]
fn viewport_projection_clears_empty_or_oob_windows_and_filters_half_open_points() {
    let doc = "line0\nline1\nline2";
    let line1_start = 6usize;
    let line2_start = 12usize;
    let eof = doc.len();

    let mut builder = RangeSetBuilder::new();
    builder.add_point(
        0,
        fret_editor::line_highlight(Color::from_srgb8(10, 20, 30, 255)),
    );
    builder.add_point(
        line1_start,
        fret_editor::line_highlight(Color::from_srgb8(40, 50, 60, 255)),
    );
    builder.add_point(
        line1_start,
        Decoration::inlay(
            ": l1",
            fret_editor::palette_color(Color::WHITE),
            fret_editor::palette_color(Color::BLACK),
        ),
    );
    builder.add_point(
        eof,
        Decoration::inlay(
            ": eof",
            fret_editor::palette_color(Color::WHITE),
            fret_editor::palette_color(Color::BLACK),
        ),
    );
    let set = builder.build();

    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Text(doc.into()), NodeStyle::default());
    let mut projector = ViewportProjection::new();
    projector.sync_text(doc);

    // Window 0..1 covers [0, 6): must include line 0, EXCLUDE line 1 (at byte 6) & EOF!
    projector.project_visible_lines(&mut tree, node, &[&set], 0..1);
    let ov = tree.text_decorations(node).unwrap();
    assert_eq!(ov.lines().len(), 1);
    assert_eq!(ov.lines()[0].byte_offset, 0);
    assert!(
        ov.inlays().is_empty(),
        "byte 6 inlay leaked into window 0..1"
    );

    // Window 1..3 includes last line: includes line 1 + byte 6 inlay + EOF inlay!
    projector.project_visible_lines(&mut tree, node, &[&set], 1..3);
    let ov = tree.text_decorations(node).unwrap();
    assert_eq!(ov.lines().len(), 1);
    assert_eq!(ov.lines()[0].byte_offset, line1_start);
    assert_eq!(ov.inlays().len(), 2);
    assert_eq!(ov.inlays()[0].byte_offset, line1_start);
    assert_eq!(ov.inlays()[1].byte_offset, eof);

    // Empty window (1..1) and out-of-range window (99..105) must CLEAR overlay completely!
    projector.project_visible_lines(&mut tree, node, &[&set], 1..1);
    assert!(tree.text_decorations(node).unwrap().is_empty());

    projector.project_visible_lines(&mut tree, node, &[&set], 0..3);
    assert!(!tree.text_decorations(node).unwrap().is_empty());
    projector.project_visible_lines(&mut tree, node, &[&set], 99..105);
    assert!(tree.text_decorations(node).unwrap().is_empty());

    // Direct byte projection `[0, line1_start)` must ALSO exclude byte `line1_start`!
    projector.project_into_tree(&mut tree, node, &set, 0..line1_start);
    let ov = tree.text_decorations(node).unwrap();
    assert_eq!(ov.lines().len(), 1);
    assert!(ov.inlays().is_empty());
    // And `[line2_start, eof)` includes EOF anchor when synced to doc!
    projector.project_into_tree(&mut tree, node, &set, line2_start..eof);
    let ov = tree.text_decorations(node).unwrap();
    assert_eq!(ov.inlays().len(), 1);
    assert_eq!(ov.inlays()[0].byte_offset, eof);
}

#[test]
fn many_distinct_visible_inlays_stay_zero_alloc_and_zero_reshape_beyond_32_slots() {
    for distinct in [31usize, 32, 33, 64] {
        let mut doc = String::new();
        let mut builder = RangeSetBuilder::new();
        for i in 0..distinct {
            let start = doc.len();
            doc.push_str(&format!("let v{i:02} = {i};\n"));
            builder.add_point(
                start + 7,
                Decoration::inlay(
                    format!(": Type{i:02}"),
                    fret_editor::palette_color(Color::WHITE),
                    fret_editor::palette_color(Color::from_srgb8(40, 44, 52, 220)),
                ),
            );
        }
        let decorations = builder.build();

        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Text(doc.as_str().into()), NodeStyle::default());
        tree.node_mut(node)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|ts| {
                ts.font_size = Length::Px(12.0);
            })))
            .unwrap();
        let mut text_cache = TextLayoutCache::with_bundled_fonts();
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([640.0, 2000.0])).with_text(&mut text_cache, 1.0),
        );

        let mut projector = ViewportProjection::new();
        projector.sync_text(&doc);
        let mut draw_list = DrawList::with_capacity(1024, 8192);
        let mut paint_cache = PaintCache::new();

        // Warmup 2 frames so all `distinct` inlay labels populate the working-set LRU cache.
        for _ in 0..2 {
            projector.project_visible_lines(&mut tree, node, &[&decorations], 0..distinct);
            draw_list.clear();
            extract_draw_list(
                &tree,
                node,
                &mut text_cache,
                &mut paint_cache,
                1.0,
                &mut draw_list,
            );
        }
        let shapes_before = text_cache.shape_count();
        let info = allocation_counter::measure(|| {
            for _ in 0..6 {
                draw_list.clear();
                extract_draw_list(
                    &tree,
                    node,
                    &mut text_cache,
                    &mut paint_cache,
                    1.0,
                    &mut draw_list,
                );
            }
        });
        assert_eq!(
            text_cache.shape_count(),
            shapes_before,
            "distinct={distinct} visible inlays must trigger 0 reshapes"
        );
        assert_eq!(
            info.bytes_total, 0,
            "distinct={distinct} visible inlays must allocate 0 B steady-state, got {info:?}"
        );
    }
}

#[test]
fn point_decoration_roles_agree_across_all_three_projectors() {
    use fret_editor::{EditorView, MetricStyle, Rope, VirtualLineViewport};
    let text = "line";
    let highlight = Color::from_srgb8(10, 90, 60, 255);
    let box_color = Color::from_srgb8(23, 45, 67, 255);
    let mut points = RangeSetBuilder::new();
    points.add_point(0, fret_editor::line_highlight(highlight));
    let mut object = fret_editor::line_highlight(box_color);
    let mut style = MetricStyle::default();
    style.inline_width = Some(12.);
    object.metrics = Some(style);
    assert!(object.is_inline_box() && !object.is_line_highlight());
    points.add_point(1, object);
    points.add_point(
        2,
        Decoration::inlay(
            "hint",
            fret_editor::palette_color(Color::WHITE),
            fret_editor::palette_color(Color::BLACK),
        ),
    );
    let set = points.build();
    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Text(text.into()), NodeStyle::default());
    let mut projection = ViewportProjection::new();
    projection.sync_text(text);
    projection.project_visible_lines(&mut tree, node, &[&set], 0..1);
    let overlay = tree.text_decorations(node).unwrap();
    assert_eq!((overlay.lines().len(), overlay.inlays().len()), (1, 1));
    let mut viewport = VirtualLineViewport::default();
    viewport.project(
        &Rope::from_text(text),
        0,
        0.,
        100.,
        std::slice::from_ref(&set),
        &SelectionSet::caret(0),
    );
    assert_eq!(
        (viewport.line_decorations().len(), viewport.inlays().len()),
        (1, 1)
    );
    let mut view = EditorView::from_text(text);
    view.set_diagnostics(set, vec![]);
    let mut list = DrawList::new();
    view.paint(
        fret_render::Rect::new(0., 0., 400., 120.),
        1.,
        &mut TextLayoutCache::with_bundled_fonts(),
        &mut list,
    );
    let frame = view.snapshot();
    let (_, map, paragraph, _) = frame.display_map().paragraphs().next().unwrap();
    assert!(map.text().unwrap().contains("hint"));
    let mut boxes = 0;
    map.inline_boxes(paragraph, |_, _, _| boxes += 1);
    assert_eq!(boxes, 1);
    let count = |color| {
        list.commands().iter().filter(|cmd| matches!(cmd, fret_render::DrawCmd::SdfQuad{bounds,fill,..} if *fill==color && bounds.width==frame.regions().code_rect.width)).count()
    };
    assert_eq!((count(highlight), count(box_color)), (1, 0));
}
