use super::*;

#[test]
fn composing_a_combining_mark_preserves_the_committed_grapheme() {
    let mut host = Host::new();
    let range = host.compose("\u{301}");
    assert_eq!(range.anchor(), pos(BODY, 4));
    assert_eq!(range.focus().offset(), 7);
    let preview = host.layout().unwrap();
    let mut rects = Vec::new();
    preview.marked_rects(&range, &mut rects).unwrap();
    assert_eq!(rects.len(), 1);
    assert!(rects[0].width > 0.);
    assert!(preview.ime_anchor_rect(Some(&range), range.focus()).is_ok());
    host.commit("\u{301}").unwrap();
    assert_document(&host, "Hello", "draft\u{301}");
    for range in [5..5, 4..5, 5..7] {
        assert_eq!(
            host.edit(BODY, range, "x"),
            Err(EditorError::InvalidOffset(BODY, 5))
        );
    }
    assert!(host.undo());
    assert_document(&host, "Hello", "draft");
    host.compose("pending");
    assert!(host.redo());
    assert_eq!(
        host.layout().unwrap().move_grapheme(pos(BODY, 7), true),
        Ok(pos(BODY, 7))
    );
    host.compose("pending");
    assert!(host.undo());
    assert_eq!(
        host.layout().unwrap().move_grapheme(pos(BODY, 5), true),
        Ok(pos(BODY, 5))
    );
    host.compose("pending");
    host.edit(TITLE, 0..0, "!").unwrap();
    assert_eq!(
        host.layout().unwrap().move_grapheme(pos(BODY, 5), true),
        Ok(pos(BODY, 5))
    );
    assert_document(&host, "!Hello", "draft");
}

#[test]
fn snapped_chip_seams_have_half_open_hits_at_each_scale() {
    for scale in [1., 1.5, 2.] {
        let layout = Host::new().layout_at(480., scale).unwrap();
        let left = layout.caret_rect(pos(CHIP, 0)).unwrap().x;
        let right = layout.caret_rect(pos(CHIP, 1)).unwrap().x;
        let body = layout.caret_rect(pos(BODY, 0)).unwrap();
        assert_eq!(right, body.x);
        assert_eq!(left * scale, (left * scale).round());
        for (x, key, offset) in [
            (left - 0.5 / scale, TITLE, 5),
            (left, CHIP, 0),
            (right - 0.1, CHIP, 1),
            (body.x, BODY, 0),
        ] {
            let hit = layout.hit_test([x, 10.]).unwrap();
            assert!(hit.is_inside(), "{scale} {x} {hit:?}");
            assert_eq!(
                (hit.position().leaf(), hit.position().offset()),
                (key, offset),
                "{scale} {x}"
            );
        }
    }
}

#[test]
fn wrapped_rich_host_round_trips_both_affinities_across_the_chip() {
    let mut host = Host::new();
    let body = "one two three four five six seven eight";
    host.edit(BODY, 0..5, body).unwrap();
    let layout = host.layout_at(160., 1.).unwrap();
    let mut line = 0;
    let mut column = 0;
    for (key, len) in [(TITLE, 5), (CHIP, 1), (BODY, body.len())] {
        for byte in 0..=len {
            let up = EditorPosition::new(key, byte, Upstream);
            let down = pos(key, byte);
            let a = layout.caret_rect(up).unwrap();
            let b = layout.caret_rect(down).unwrap();
            for p in [up, down] {
                if p == down && b.y > a.y {
                    assert_eq!(key, BODY);
                    line += 1;
                    column = 0;
                }
                let point = layout.document_to_display(p).unwrap();
                assert_eq!((point.line(), point.column()), (line, column), "{p:?}");
                assert_eq!(layout.display_to_document(point), Ok(p));
                let caret = layout.caret_rect(p).unwrap();
                assert_eq!(layout.ime_anchor_rect(None, p), Ok(caret));
                let hit = layout
                    .hit_test([caret.x, caret.y + caret.height * 0.5])
                    .unwrap();
                assert_eq!(hit.line_index(), point.line());
                if byte > 0 && byte < len || key == BODY {
                    assert_eq!(
                        (hit.position().leaf(), hit.position().offset()),
                        (key, byte)
                    );
                }
            }
            if byte < len {
                column += 1;
            }
        }
    }
    assert!(line >= 2);
    let range = EditorRange::new(pos(TITLE, 1), pos(BODY, body.len()));
    assert_eq!(
        layout.range_to_document(layout.range_to_display(range).unwrap()),
        Ok(range)
    );
    let mut rects = Vec::new();
    layout.selection_rects(&range, &mut rects).unwrap();
    assert_eq!(rects.len(), line + 3);
    assert_eq!(rects[1].width, 44.);
}

#[test]
fn empty_text_between_objects_preserves_document_steps() {
    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Text("".into()), NodeStyle::default());
    let mut cache = TextLayoutCache::with_bundled_fonts();
    tree.layout(LayoutPass::new(ViewportMetrics::new([100., 40.])).with_text(&mut cache, 1.));
    let mut b = MountedLeafGeometryBuilder::new(REV);
    b.push_inline(TITLE, Rect::new(-20., 0., 20., 16.), 12., Direction::Ltr)
        .unwrap();
    b.push_text(BODY, &tree, node, &mut cache).unwrap();
    b.push_inline(CHIP, Rect::new(0., 0., 20., 16.), 12., Direction::Ltr)
        .unwrap();
    let layout = b.build();
    assert_eq!(
        layout.move_grapheme(pos(TITLE, 1), true),
        Ok(EditorPosition::new(CHIP, 1, Upstream))
    );
    assert_eq!(layout.move_grapheme(pos(CHIP, 0), false), Ok(pos(TITLE, 0)));
    assert_eq!(
        layout.document_to_display(pos(BODY, 0)).unwrap().column(),
        1
    );
    assert_eq!(
        layout.document_to_display(pos(CHIP, 0)).unwrap().column(),
        1
    );
}

#[test]
fn rebuilt_text_and_objects_allocate_nothing_after_both_buffers_warm() {
    let mut tree = UiTree::new();
    let node = tree.spawn(
        NodeKind::Text("a 👩‍💻 ab אב cd 123".into()),
        NodeStyle::default(),
    );
    let mut cache = TextLayoutCache::with_bundled_fonts();
    tree.layout(LayoutPass::new(ViewportMetrics::new([100., 80.])).with_text(&mut cache, 1.));
    let mut layout = MountedLeafGeometryBuilder::new(REV).build();
    let mut b = MountedLeafGeometryBuilder::new(REV);
    let mut rebuild = |generation| {
        b.clear(EditorLayoutRevision::new(generation));
        b.push_text(TITLE, &tree, node, &mut cache).unwrap();
        for n in 0..128 {
            b.push_inline(
                EditorLeafKey::new(100 + n),
                Rect::new(0., 80. + n as f32 * 20., 10., 18.),
                12.,
                Direction::Ltr,
            )
            .unwrap();
        }
        layout.replace_reusing(&mut b).unwrap();
    };
    for revision in 13..=16 {
        rebuild(revision);
    }
    let measured = allocation_counter::measure(|| {
        for revision in 17..=48 {
            rebuild(revision);
        }
    });
    assert_eq!(measured.count_total, 0);
    assert_eq!(measured.bytes_total, 0);
    for revision in [47, 48] {
        b.clear(EditorLayoutRevision::new(revision));
        b.push_inline(CHIP, BOX, 12., Direction::Ltr).unwrap();
        let before = (layout.clone(), b.clone());
        assert!(matches!(
            layout.replace_reusing(&mut b),
            Err(EditorError::StaleRevision { .. })
        ));
        assert_eq!(layout, before.0);
        assert_eq!(b, before.1);
    }
}
