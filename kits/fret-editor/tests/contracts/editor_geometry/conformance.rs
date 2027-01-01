use super::*;
use fret_core::text::RevealLimit;
use fret_core::text::{LineHeight, TextOverflow, TextStyle, VisibleCharsMode, WhiteSpace};

fn styled_node(
    value: &str,
    width: f32,
    style: TextStyle,
) -> (UiTree, fret_core::NodeId, TextLayoutCache) {
    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Text(value.into()), NodeStyle::default());
    tree.node_mut(node)
        .unwrap()
        .set_text_style(Some(style))
        .unwrap();
    let mut cache = TextLayoutCache::with_bundled_fonts();
    tree.layout(LayoutPass::new(ViewportMetrics::new([width, 480.0])).with_text(&mut cache, 1.0));
    (tree, node, cache)
}

fn check_boundary(
    layout: &MountedLeafGeometry,
    key: EditorLeafKey,
    byte: usize,
    line: usize,
    column: usize,
) {
    for affinity in [Upstream, Downstream] {
        let position = EditorPosition::new(key, byte, affinity);
        let point = layout.document_to_display(position).unwrap();
        assert_eq!(
            (point.line(), point.column()),
            (line, column),
            "{position:?}"
        );
        assert_eq!(layout.display_to_document(point), Ok(position));
        assert!(layout.caret_rect(position).unwrap().height > 0.0);
    }
}

#[test]
fn rtl_hard_breaks_keep_the_first_glyph_and_the_trailing_line() {
    for value in ["א\nב", "א\n"] {
        let layout = text_layout(value, 180.0);
        check_boundary(&layout, TITLE, 0, 0, 0);
        check_boundary(&layout, TITLE, 2, 0, 1);
        check_boundary(&layout, TITLE, 3, 1, 0);
        check_boundary(
            &layout,
            TITLE,
            value.len(),
            1,
            usize::from(value.ends_with('ב')),
        );
        let first = layout.caret_rect(pos(TITLE, 0)).unwrap();
        let end = layout
            .caret_rect(EditorPosition::new(TITLE, 2, Upstream))
            .unwrap();
        assert!(first.x > end.x, "{first:?} {end:?}");
        let mut rects = Vec::new();
        layout
            .selection_rects(&EditorRange::new(pos(TITLE, 0), pos(TITLE, 3)), &mut rects)
            .unwrap();
        assert_eq!(
            rects,
            [Rect::new(end.x, first.y, first.x - end.x, first.height)]
        );
        let hit = layout.hit_test([first.x - 0.1, first.y + 1.0]).unwrap();
        assert!(hit.is_inside());
        assert_eq!(hit.position(), pos(TITLE, 0));
        let trailing = layout.caret_rect(pos(TITLE, 3)).unwrap();
        assert!(trailing.y > first.y);
        assert_eq!(
            layout
                .hit_test([trailing.x, trailing.y + 1.0])
                .unwrap()
                .line_index(),
            1
        );
    }
}

#[test]
fn bidi_crlf_cjk_and_unicode_grapheme_boundaries() {
    let bidi = text_layout("ab אב cd", 240.0);
    let start = bidi.caret_rect(pos(TITLE, 3)).unwrap();
    let end = bidi
        .caret_rect(EditorPosition::new(TITLE, 7, Upstream))
        .unwrap();
    assert!(start.x > end.x);
    assert_ne!(
        start.x,
        bidi.caret_rect(EditorPosition::new(TITLE, 3, Upstream))
            .unwrap()
            .x
    );
    for (column, byte) in [0, 1, 2, 3, 5, 7, 8, 9, 10].into_iter().enumerate() {
        check_boundary(&bidi, TITLE, byte, 0, column);
    }
    let crlf = text_layout("a\r\nb\r\n", 180.0);
    for (byte, line, col) in [(0, 0, 0), (1, 0, 1), (3, 1, 0), (4, 1, 1), (6, 2, 0)] {
        check_boundary(&crlf, TITLE, byte, line, col);
    }
    for byte in [2, 5] {
        assert_eq!(
            crlf.utf8_to_utf16(TITLE, byte),
            Err(EditorError::InvalidOffset(TITLE, byte))
        );
    }
    let emoji = text_layout("👩‍💻🇺🇸🇯🇵", 240.0);
    for (col, (byte, units)) in [(0, 0), (11, 5), (19, 9), (27, 13)].into_iter().enumerate() {
        check_boundary(&emoji, TITLE, byte, 0, col);
        assert_eq!(emoji.utf8_to_utf16(TITLE, byte), Ok(units));
        assert_eq!(emoji.utf16_to_utf8(TITLE, units), Ok(byte));
    }
    for byte in [4, 7, 15, 23] {
        assert!(emoji.caret_rect(pos(TITLE, byte)).is_err());
    }
    let cjk = text_layout("中文測試中文測試", 24.0);
    assert!(cjk.document_to_display(pos(TITLE, 24)).unwrap().line() > 0);
    for byte in (0..=24).step_by(3) {
        for affinity in [Upstream, Downstream] {
            let p = EditorPosition::new(TITLE, byte, affinity);
            assert_eq!(
                cjk.display_to_document(cjk.document_to_display(p).unwrap()),
                Ok(p)
            );
        }
    }
}

#[test]
fn tight_lines_and_mixed_height_objects_use_their_own_rows() {
    let mut b = MountedLeafGeometryBuilder::new(REV);
    b.push_inline(TITLE, Rect::new(0., 0., 10., 4.), 3., Direction::Ltr)
        .unwrap();
    b.push_inline(CHIP, Rect::new(10., 0., 20., 20.), 14., Direction::Ltr)
        .unwrap();
    b.push_inline(BODY, Rect::new(0., 8., 10., 22.), 14., Direction::Ltr)
        .unwrap();
    let above = EditorLeafKey::new(4);
    b.push_inline(above, Rect::new(0., -40., 10., 18.), 14., Direction::Ltr)
        .unwrap();
    let layout = b.build();
    check_boundary(&layout, CHIP, 0, 0, 1);
    check_boundary(&layout, BODY, 0, 1, 0);
    for (point, key) in [([15., 2.], CHIP), ([2., 9.], BODY), ([2., -34.], above)] {
        let hit = layout.hit_test(point).unwrap();
        assert!(hit.is_inside());
        assert_eq!(hit.position(), pos(key, 0));
    }
    assert_eq!(
        layout.hit_test([2., -100.]).unwrap().position(),
        pos(above, 0)
    );
    let (tree, node, mut cache) = styled_node(
        "a\nb\nc",
        120.,
        TextStyle::default().with(|s| s.line_height = LineHeight::Absolute(8.)),
    );
    let mut b = MountedLeafGeometryBuilder::new(REV);
    b.push_text(TITLE, &tree, node, &mut cache).unwrap();
    let layout = b.build();
    for line in 0..3 {
        check_boundary(&layout, TITLE, line * 2, line, 0);
        let caret = layout.caret_rect(pos(TITLE, line * 2)).unwrap();
        assert!(caret.height > 8.);
        assert_eq!(
            layout
                .hit_test([caret.x, caret.y + caret.height * 0.5])
                .unwrap()
                .line_index(),
            line
        );
    }
}

#[test]
fn extreme_coordinates_clamp_to_exact_edges_and_reject_lost_extents() {
    let mut b = MountedLeafGeometryBuilder::new(REV);
    for bounds in [
        Rect::new(0., 16_777_216., 2., 1.),
        Rect::new(16_777_216., 0., 1., 2.),
        Rect::new(2e38, 0., 2e38, 2.),
    ] {
        assert_eq!(
            b.push_inline(CHIP, bounds, 1., Direction::Ltr),
            Err(EditorError::InvalidGeometry(CHIP))
        );
    }
    b.push_inline(CHIP, BOX, 12., Direction::Ltr).unwrap();
    b.push_inline(BODY, Rect::new(2e38, 40., 1e37, 20.), 14., Direction::Ltr)
        .unwrap();
    let layout = b.build();
    for (point, key, byte) in [
        ([f32::MAX, 8.], CHIP, 1),
        ([-f32::MAX, 48.], BODY, 0),
        ([2.09e38, 48.], BODY, 1),
    ] {
        let hit = layout.hit_test(point).unwrap();
        assert_eq!(
            (hit.position().leaf(), hit.position().offset()),
            (key, byte)
        );
    }
}

#[test]
fn hidden_source_rejected_before_any_callback_or_mutation() {
    for style in [
        TextStyle::default().with(|s| s.max_lines = std::num::NonZeroU32::new(1)),
        TextStyle::default().with(|s| {
            s.white_space = WhiteSpace::NoWrap;
            s.text_overflow = TextOverflow::Ellipsis;
        }),
        TextStyle::default().with(|s| {
            s.white_space = WhiteSpace::NoWrap;
            s.text_overflow = TextOverflow::MiddleEllipsis;
        }),
        TextStyle::default().with(|s| s.reveal = RevealLimit::Chars(2)),
        TextStyle::default().with(|s| {
            s.reveal = RevealLimit::Chars(2);
            s.visible_chars_mode = VisibleCharsMode::BeforeShaping;
        }),
        TextStyle::default().with(|s| s.reveal = RevealLimit::Ratio(0.5)),
    ] {
        let (tree, node, mut cache) = styled_node("one two three four", 40., style);
        let mut b = MountedLeafGeometryBuilder::new(REV);
        b.push_inline(CHIP, BOX, 14., Direction::Ltr).unwrap();
        let before = b.clone();
        assert_eq!(
            cache.visit_grapheme_carets(&tree, node, |_, _, _, _| panic!("hidden source")),
            None
        );
        assert_eq!(
            b.push_text(TITLE, &tree, node, &mut cache),
            Err(EditorError::InvalidGeometry(TITLE))
        );
        assert_eq!(b, before);
    }
    let (tree, node, mut cache) = styled_node(
        "full",
        140.,
        TextStyle::default().with(|s| {
            s.text_overflow = TextOverflow::Ellipsis;
            s.reveal = RevealLimit::Chars(4);
            s.max_lines = std::num::NonZeroU32::new(1);
        }),
    );
    MountedLeafGeometryBuilder::new(REV)
        .push_text(TITLE, &tree, node, &mut cache)
        .unwrap();
}

#[test]
fn collapsed_spaces_share_a_single_soft_wrap() {
    let (tree, node, mut cache) = styled_node(
        "a    b",
        16.,
        TextStyle::default().with(|s| s.white_space = WhiteSpace::Normal),
    );
    let mut b = MountedLeafGeometryBuilder::new(REV);
    b.push_text(TITLE, &tree, node, &mut cache).unwrap();
    let layout = b.build();
    for byte in 2..=5 {
        for (affinity, line) in [(Upstream, 0), (Downstream, 1)] {
            let p = EditorPosition::new(TITLE, byte, affinity);
            let display = layout.document_to_display(p).unwrap();
            assert_eq!(display.line(), line);
            assert_eq!(layout.display_to_document(display), Ok(p));
        }
    }
    check_boundary(&layout, TITLE, 6, 1, 4);
}

#[test]
fn focused_single_line_and_multiline_ime_match_the_scanned_carets() {
    use fret_core::{
        FocusMode,
        layout::Length,
        text::{Affinity, TextEditConfig},
    };
    for (value, multiline, units, byte) in [
        ("draft", false, 3, 3),
        ("א\nב", true, 0, 0),
        ("א\n", true, 2, 3),
        ("one two three", true, 4, 4),
    ] {
        let mut tree = UiTree::new();
        let node = tree.spawn(
            NodeKind::Text(value.into()),
            NodeStyle::default().with(|s| {
                s.focus_mode = FocusMode::All;
                s.width = Length::Px(60.);
                s.height = Length::Px(160.);
            }),
        );
        tree.set_text_input(
            node,
            Some(TextEditConfig::default().with(|c| c.multiline = multiline)),
        );
        assert!(tree.set_focus_in(node, node));
        let mut cache = TextLayoutCache::with_bundled_fonts();
        tree.layout(LayoutPass::new(ViewportMetrics::new([60., 160.])).with_text(&mut cache, 1.));
        for (affinity, editor) in [
            (Affinity::Upstream, Upstream),
            (Affinity::Downstream, Downstream),
        ] {
            let _ = tree.set_visual_text_selection_utf16(node, [(units, affinity); 2]);
            assert_eq!(
                tree.selected_range_utf16(node),
                Some(fret_core::Utf16Range::new(units, units))
            );
            let query = tree.ime_query(node, &mut cache).unwrap();
            let mut b = MountedLeafGeometryBuilder::new(REV);
            b.push_text(TITLE, &tree, node, &mut cache).unwrap();
            let caret = b
                .build()
                .caret_rect(EditorPosition::new(TITLE, byte, editor))
                .unwrap();
            assert_eq!(query.ime_anchor_rect(), caret, "{value:?} {affinity:?}");
        }
    }
}

#[test]
fn invalid_late_caret_rolls_back_the_joined_row_and_stops() {
    let (mut tree, node, mut cache) = styled_node("abcdefghijklmno", 200., TextStyle::default());
    tree.node_mut(node)
        .unwrap()
        .set_bounds(Rect::new(16_777_200., 0., 200., 36.))
        .unwrap();
    let mut first_valid = false;
    let mut lost_width = false;
    cache
        .visit_grapheme_carets(&tree, node, |byte, _, _, down| {
            let rect = down.caret();
            if byte == 0 {
                first_valid = rect.x + rect.width > rect.x;
            } else if rect.x + rect.width == rect.x {
                lost_width = true;
            }
        })
        .unwrap();
    assert!(first_valid && lost_width);
    let mut builder = MountedLeafGeometryBuilder::new(REV);
    builder.push_inline(CHIP, BOX, 12., Direction::Ltr).unwrap();
    let before = builder.clone();
    assert_eq!(
        builder.push_text(TITLE, &tree, node, &mut cache),
        Err(EditorError::InvalidGeometry(TITLE))
    );
    assert_eq!(builder, before);
    builder
        .push_inline(TITLE, Rect::new(132., 0., 10., 18.), 12., Direction::Ltr)
        .unwrap();
    check_boundary(&builder.build(), TITLE, 0, 0, 1);
}
