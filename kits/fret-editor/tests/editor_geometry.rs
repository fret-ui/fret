#![forbid(unsafe_code)]

#[path = "../examples/rich_document/host.rs"]
mod host;

#[path = "editor_geometry/binding.rs"]
mod binding;
#[path = "editor_geometry/conformance.rs"]
mod conformance;
#[path = "editor_geometry/host_and_reuse.rs"]
mod host_and_reuse;

use fret_core::{
    Direction, NodeKind, NodeStyle, UiTree,
    layout::{LayoutPass, ViewportMetrics},
    text::{FontStyle, FontWeight, TextLayoutCache, TextSpan},
};
use fret_editor::mounted_leaf::{
    EditorAffinity::{Downstream, Upstream},
    EditorDisplayPoint, EditorError, EditorHit, EditorLayoutRevision, EditorLeafKey,
    EditorLeafKind, EditorPosition, EditorRange, MountedLeafGeometry, MountedLeafGeometryBuilder,
};
use fret_render::Rect;
use host::{BODY, Host, TITLE};

const REV: EditorLayoutRevision = EditorLayoutRevision::new(12);
const CHIP: EditorLeafKey = EditorLeafKey::new(99);
const BOX: Rect = Rect::new(100.0, 0.0, 32.0, 18.0);

fn pos(leaf: EditorLeafKey, offset: usize) -> EditorPosition {
    EditorPosition::new(leaf, offset, Downstream)
}

fn text_layout(value: &str, width: f32) -> MountedLeafGeometry {
    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Text(value.into()), NodeStyle::default());
    let mut cache = TextLayoutCache::with_bundled_fonts();
    tree.layout(LayoutPass::new(ViewportMetrics::new([width, 480.0])).with_text(&mut cache, 1.0));
    let mut builder = MountedLeafGeometryBuilder::new(REV);
    builder.push_text(TITLE, &tree, node, &mut cache).unwrap();
    builder.build()
}

fn assert_document(host: &Host, title: &str, body: &str) {
    let doc = &host.document;
    assert_eq!(doc.title.text, title);
    assert_eq!(doc.body.text, body);
    assert_eq!(doc.mention, CHIP);
    assert_eq!(
        doc.title.spans,
        [TextSpan {
            range: 0..title.len(),
            weight: Some(FontWeight::BOLD),
            ..Default::default()
        }]
    );
    assert_eq!(
        doc.body.spans,
        [TextSpan {
            range: 0..body.len(),
            font_style: Some(FontStyle::Italic),
            ..Default::default()
        }]
    );
}

#[test]
fn host_edits_preedit_and_history_preserve_rich_leaves() {
    let mut host = Host::new();
    assert_document(&host, "Hello", "draft");
    host.edit(TITLE, 5..5, "!").unwrap();
    host.edit(BODY, 0..1, "").unwrap();
    assert_document(&host, "Hello!", "raft");
    let layout = host.layout().unwrap();
    let forward = EditorRange::new(pos(TITLE, 1), pos(BODY, 2));
    let backward = EditorRange::new(forward.focus(), forward.anchor());
    assert!(!forward.is_backward(&layout).unwrap());
    assert!(backward.is_backward(&layout).unwrap());
    assert_eq!(
        forward.ordered(&layout).unwrap(),
        backward.ordered(&layout).unwrap()
    );
    assert!(!backward.is_collapsed());
    let mut rects = Vec::new();
    layout.selection_rects(&forward, &mut rects).unwrap();
    assert_eq!(rects.len(), 3, "{rects:?}");
    assert_eq!(rects[1].width, 44.0);
    assert_eq!(
        layout
            .hit_test([rects[1].x + 5.0, 10.0])
            .unwrap()
            .position()
            .leaf(),
        CHIP
    );
    let after_chip = layout.hit_test([rects[2].x + 0.5, 10.0]).unwrap();
    assert_eq!(after_chip.position(), pos(BODY, 0));
    assert_eq!(after_chip.leaf_kind(), EditorLeafKind::Text);
    assert!(after_chip.is_inside());
    let mut reversed = Vec::new();
    layout.selection_rects(&backward, &mut reversed).unwrap();
    assert_eq!(rects, reversed);
    for range in [forward, backward] {
        let display = layout.range_to_display(range).unwrap();
        assert_eq!(layout.range_to_document(display), Ok(range));
    }
    assert_eq!(
        layout.ime_anchor_rect(Some(&backward), backward.focus()),
        layout.caret_rect(backward.focus())
    );
    let collapsed = EditorRange::new(forward.focus(), forward.focus());
    assert!(collapsed.is_collapsed());
    layout.selection_rects(&collapsed, &mut reversed).unwrap();
    assert!(reversed.is_empty());

    let marked = host.compose("ni");
    let preview = host.layout().unwrap();
    assert_document(&host, "Hello!", "raft");
    assert!(preview.revision() > layout.revision());
    preview.marked_rects(&marked, &mut rects).unwrap();
    assert_eq!(rects.len(), 1);
    assert!(rects[0].width > 0.0);
    let anchor = preview
        .ime_anchor_rect(Some(&marked), marked.focus())
        .unwrap();
    assert_eq!(anchor, preview.caret_rect(marked.focus()).unwrap());
    host.commit("你").unwrap();
    assert_document(&host, "Hello!", "raft你");
    let committed = host.layout().unwrap();
    assert!(matches!(
        committed.validate_revision(preview.revision()),
        Err(EditorError::StaleRevision { .. })
    ));
    assert!(host.undo());
    assert_document(&host, "Hello!", "raft");
    assert!(host.undo());
    assert_document(&host, "Hello!", "draft");
    assert!(host.undo());
    assert_document(&host, "Hello", "draft");
    assert!(!host.undo());
    assert!(host.redo());
    assert_document(&host, "Hello!", "draft");
    assert!(host.redo());
    assert_document(&host, "Hello!", "raft");
    assert!(host.redo());
    assert_document(&host, "Hello!", "raft你");
    assert!(!host.redo());
}

#[test]
fn wrapped_affinities_round_trip_and_ime_follows_only_the_active_line() {
    let text = "one two three four five six seven eight nine ten";
    let layout = text_layout(text, 68.0);
    let marked = EditorRange::new(pos(TITLE, 0), pos(TITLE, text.len()));
    let mut rects = Vec::new();
    layout.marked_rects(&marked, &mut rects).unwrap();
    assert!(rects.len() >= 3, "{rects:?}");
    let mut wraps = 0;
    for byte in 0..=text.len() {
        let before = EditorPosition::new(TITLE, byte, Upstream);
        let after = pos(TITLE, byte);
        let a = layout.document_to_display(before).unwrap();
        let b = layout.document_to_display(after).unwrap();
        assert_eq!(layout.display_to_document(a), Ok(before));
        assert_eq!(layout.display_to_document(b), Ok(after));
        if a.line() != b.line() {
            wraps += 1;
            assert_eq!(a.line() + 1, b.line());
            assert_eq!(b.column(), 0);
            assert_eq!(a.offset(), b.offset());
            assert!(EditorRange::new(before, after).is_collapsed());
            let up = layout.ime_anchor_rect(Some(&marked), before).unwrap();
            let down = layout.ime_anchor_rect(Some(&marked), after).unwrap();
            assert_eq!(up, layout.caret_rect(before).unwrap());
            assert_eq!(down, layout.caret_rect(after).unwrap());
            assert!(up.y < down.y);
            assert_eq!(layout.hit_test([down.x, down.y]).unwrap().position(), after);
            assert_eq!(up.height, rects[a.line()].height);
            assert_eq!(down.height, rects[b.line()].height);
            for (caret, expected) in [(up, before), (down, after)] {
                let hit = layout
                    .hit_test([caret.x, caret.y + caret.height * 0.5])
                    .unwrap();
                assert_eq!(hit.position(), expected);
                assert_eq!(
                    hit.line_index(),
                    layout.document_to_display(expected).unwrap().line()
                );
            }
        }
    }
    assert!(wraps >= 2);
    let first = layout.hit_test([-100.0, -50.0]).unwrap();
    let last = layout.hit_test([900.0, 1200.0]).unwrap();
    assert_eq!(first.position().offset(), 0);
    assert_eq!(last.position().offset(), text.len());
    assert!(!first.is_inside() && !last.is_inside());
    assert_eq!(last.line_index(), wraps);
    assert_eq!(last.leaf_kind(), EditorLeafKind::Text);
}

#[test]
fn atomic_inline_edges_mirror_and_invalid_bounds_do_not_mount() {
    for direction in [Direction::Ltr, Direction::Rtl] {
        let mut builder = MountedLeafGeometryBuilder::new(REV);
        assert_eq!(
            builder.push_inline(CHIP, BOX, f32::NAN, direction),
            Err(EditorError::InvalidGeometry(CHIP))
        );
        builder.push_inline(CHIP, BOX, 12.0, direction).unwrap();
        assert_eq!(
            builder.push_inline(CHIP, BOX, 12.0, direction),
            Err(EditorError::DuplicateLeaf(CHIP))
        );
        let layout = builder.build();
        for (x, right) in [(102.0, false), (130.0, true)] {
            let hit = layout.hit_test([x, 8.0]).unwrap();
            let after = right != direction.is_rtl();
            assert_eq!(hit.position().leaf(), CHIP);
            assert_eq!(hit.position().offset(), usize::from(after));
            assert_eq!(hit.leaf_kind(), EditorLeafKind::InlineObject);
            assert!(hit.is_inside());
            assert_eq!(hit.revision(), REV);
            assert_eq!(
                layout.caret_rect(hit.position()).unwrap().x,
                if right { 132.0 } else { 100.0 }
            );
        }
        assert_eq!(layout.utf8_to_utf16(CHIP, 1), Ok(1));
        assert_eq!(layout.utf16_to_utf8(CHIP, 0), Ok(0));
        assert_eq!(
            layout.caret_rect(pos(CHIP, 2)),
            Err(EditorError::InvalidOffset(CHIP, 2))
        );
        assert!(layout.hit_test([f32::NAN, 2.0]).is_none());
    }
}

#[test]
fn grapheme_steps_cross_leaves_and_utf16_rejects_partial_clusters() {
    let mut host = Host::new();
    let first = "中e\u{301}";
    let last = "👩‍💻文";
    host.edit(TITLE, 0..5, first).unwrap();
    host.edit(BODY, 0..5, last).unwrap();
    let layout = host.layout().unwrap();
    let mut cursor = pos(TITLE, 0);
    for (key, byte, units) in [
        (TITLE, 3, 1),
        (TITLE, first.len(), 3),
        (CHIP, 1, 1),
        (BODY, 11, 5),
        (BODY, last.len(), 6),
    ] {
        cursor = layout.move_grapheme(cursor, true).unwrap();
        assert_eq!((cursor.leaf(), cursor.offset()), (key, byte));
        assert_eq!(layout.utf8_to_utf16(key, byte), Ok(units));
        assert_eq!(layout.utf16_to_utf8(key, units), Ok(byte));
    }
    assert_eq!(layout.move_grapheme(cursor, true), Ok(cursor));
    for expected in [
        pos(BODY, 11),
        pos(BODY, 0),
        pos(CHIP, 0),
        pos(TITLE, 3),
        pos(TITLE, 0),
    ] {
        cursor = layout.move_grapheme(cursor, false).unwrap();
        assert_eq!(cursor, expected);
    }
    assert_eq!(layout.move_grapheme(cursor, false), Ok(cursor));
    for bad in [
        pos(TITLE, 1),
        pos(TITLE, 4),
        pos(BODY, 4),
        pos(BODY, usize::MAX),
    ] {
        let error = EditorError::InvalidOffset(bad.leaf(), bad.offset());
        assert_eq!(layout.document_to_display(bad), Err(error));
        assert_eq!(layout.caret_rect(bad), Err(error));
        assert_eq!(
            layout.ime_anchor_rect(Some(&EditorRange::new(bad, cursor)), cursor),
            Err(error)
        );
        assert_eq!(layout.move_grapheme(bad, true), Err(error));
        assert_eq!(layout.utf8_to_utf16(bad.leaf(), bad.offset()), Err(error));
    }
    for units in [1, 2, 4, usize::MAX] {
        assert_eq!(
            layout.utf16_to_utf8(BODY, units),
            Err(EditorError::InvalidOffset(BODY, units))
        );
    }
}

#[test]
fn rejected_revisions_and_bad_display_points_preserve_the_snapshot() {
    let mut layout = text_layout("old", 120.0);
    let hit = layout.hit_test([3.0, 3.0]).unwrap();
    let point = layout.document_to_display(hit.position()).unwrap();
    let malformed = EditorDisplayPoint::new(0, 0, usize::MAX, Downstream, REV);
    assert_eq!(
        layout.display_to_document(malformed),
        Err(EditorError::InvalidDisplayPoint)
    );
    for raw in [11, 12] {
        assert!(matches!(
            layout.replace(MountedLeafGeometryBuilder::new(EditorLayoutRevision::new(
                raw
            ))),
            Err(EditorError::StaleRevision { .. })
        ));
        assert_eq!(layout.display_to_document(point), Ok(hit.position()));
    }
    layout
        .replace(MountedLeafGeometryBuilder::new(EditorLayoutRevision::new(
            13,
        )))
        .unwrap();
    assert!(matches!(
        layout.validate_revision(hit.revision()),
        Err(EditorError::StaleRevision { .. })
    ));
    assert!(matches!(
        layout.display_to_document(point),
        Err(EditorError::StaleRevision { .. })
    ));
    assert!(layout.hit_test([0.0; 2]).is_none());
    assert_eq!(
        layout.caret_rect(hit.position()),
        Err(EditorError::UnknownLeaf(TITLE))
    );
}

#[test]
fn empty_and_hard_break_lines_have_carets() {
    let empty = text_layout("", 80.0);
    let caret = empty.caret_rect(pos(TITLE, 0)).unwrap();
    assert!(caret.height > 0.0);
    assert_eq!(empty.hit_test([0.0; 2]).unwrap().position(), pos(TITLE, 0));
    let layout = text_layout("a\n\nb\n", 80.0);
    for (byte, line) in [(0, 0), (2, 1), (3, 2), (5, 3)] {
        let point = layout.document_to_display(pos(TITLE, byte)).unwrap();
        assert_eq!((point.line(), point.column()), (line, 0));
    }
}

#[test]
fn mounted_preedit_matches_core_and_masked_text_exposes_no_stops() {
    use fret_core::{
        FocusMode, InputEvent, Utf16Range,
        layout::Length,
        semantics::{SemanticsFlags, SemanticsNode},
        text::TextEditConfig,
    };
    let mut tree = UiTree::new();
    let node = tree.spawn(
        NodeKind::Text("".into()),
        NodeStyle::default().with(|style| {
            style.focus_mode = FocusMode::All;
            style.width = Length::Px(70.0);
            style.height = Length::Px(240.0);
        }),
    );
    tree.set_text_input(
        node,
        Some(TextEditConfig::default().with(|config| config.multiline = true)),
    );
    assert!(tree.set_focus_in(node, node));
    let value = "one two three four five six seven eight";
    let active = 16;
    assert!(
        tree.dispatch(
            node,
            InputEvent::ImePreedit {
                text: value.into(),
                selection_utf16: Some(Utf16Range::new(active, active)),
            },
            Default::default()
        )
        .consumed
    );
    let mut cache = TextLayoutCache::with_bundled_fonts();
    tree.layout(LayoutPass::new(ViewportMetrics::new([70.0, 240.0])).with_text(&mut cache, 1.0));
    let query = tree.ime_query(node, &mut cache).unwrap();
    assert_eq!(
        query.marked_range_utf16,
        Some(Utf16Range::new(0, value.len()))
    );
    let mut builder = MountedLeafGeometryBuilder::new(REV);
    builder.push_text(TITLE, &tree, node, &mut cache).unwrap();
    let layout = builder.build();
    let mark = EditorRange::new(pos(TITLE, 0), pos(TITLE, value.len()));
    let anchor = layout
        .ime_anchor_rect(Some(&mark), pos(TITLE, active))
        .unwrap();
    assert_eq!(anchor, query.ime_anchor_rect());

    tree.node_mut(node)
        .unwrap()
        .set_semantics(Some(
            SemanticsNode::default().with(|node| node.flags = SemanticsFlags::SECRET),
        ))
        .unwrap();
    let mut builder = MountedLeafGeometryBuilder::new(EditorLayoutRevision::new(13));
    assert_eq!(
        builder.push_text(TITLE, &tree, node, &mut cache),
        Err(EditorError::InvalidGeometry(TITLE))
    );
    assert!(builder.build().hit_test([0.0; 2]).is_none());
}

#[test]
fn warmed_geometry_queries_allocate_nothing() {
    fn shared<T: Send + Sync + Clone + PartialEq + std::fmt::Debug>() {}
    shared::<MountedLeafGeometry>();
    shared::<EditorHit>();
    let layout = Host::new().layout().unwrap();
    let range = EditorRange::new(pos(TITLE, 1), pos(BODY, 3));
    let mut rects = Vec::with_capacity(8);
    let mut query = || {
        let caret = layout.caret_rect(range.focus()).unwrap();
        assert_eq!(
            layout.ime_anchor_rect(Some(&range), range.focus()),
            Ok(caret)
        );
        layout.selection_rects(&range, &mut rects).unwrap();
        assert_eq!(rects.len(), 3);
        layout.marked_rects(&range, &mut rects).unwrap();
        let hit = layout.hit_test([rects[1].x + 2.0, 6.0]).unwrap();
        assert_eq!(hit.position().leaf(), CHIP);
        let display = layout.document_to_display(hit.position()).unwrap();
        assert_eq!(layout.display_to_document(display), Ok(hit.position()));
        assert_eq!(
            layout.range_to_document(layout.range_to_display(range).unwrap()),
            Ok(range)
        );
    };
    query();
    let allocations = allocation_counter::measure(|| {
        for _ in 0..100 {
            query();
        }
    });
    assert_eq!(allocations.count_total, 0);
    assert_eq!(allocations.bytes_total, 0);
}
