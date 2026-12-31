use super::*;
use ClipboardPasteSource::*;
#[test]
fn copy_cut_protection_and_negotiation() {
    let mut marked = para("rich");
    marked.content =
        InlineContent::from_parts("rich", vec![], vec![MarkSpan::new(0..4, MarkKind::Bold)])
            .unwrap();
    let mut v = view(vec![marked.clone()]);
    assert!(v.copy_selection().unwrap().is_none());
    v.set_selection(point(&v, 0, 4), point(&v, 0, 0)).unwrap();
    v.set_protected(true);
    assert_eq!(v.copy_selection(), Err(DocError::Clipboard));
    assert_eq!(v.cut_selection(), Err(DocError::Clipboard));
    v.set_protected(false);
    compose(&mut v);
    let offer = v.cut_selection().unwrap().unwrap();
    assert!(!v.is_composing());
    assert_eq!(offer.plain_text(), "rich");
    assert_eq!(v.state().export_blocks(), [para("")]);
    let formats = cfg!(feature = "formats");
    assert_eq!(offer.html().is_some(), formats);
    assert_eq!(offer.rich_json().is_some(), formats);
    v.undo().unwrap();
    assert_eq!(v.state().export_blocks(), [marked.clone()]);
    let limits = DecodeLimits::default();
    assert_eq!(
        v.paste_clipboard(&offer, limits).unwrap(),
        if formats { RichJson } else { PlainText }
    );
    assert_eq!(
        v.state().export_blocks(),
        [if formats { marked } else { para("rich") }]
    );
    for (html, source, expected) in [
        ("<b>safe</b><script>bad()</script>", Html, "safe"),
        ("<script>x</script>", PlainText, "plain"),
        ("", PlainText, "plain"),
    ] {
        for corrupt in [false, true] {
            let mut v = view(vec![para("")]);
            let mut offer = RichClipboardOffer::new("plain").with_html(html);
            if corrupt {
                offer = offer.with_rich_json(b"{bad".to_vec())
            }
            assert_eq!(
                v.paste_clipboard(&offer, limits).unwrap(),
                if formats { source } else { PlainText }
            );
            assert_eq!(
                v.state().editable_at(0).unwrap().text(),
                if formats { expected } else { "plain" }
            );
        }
    }
    let rev = v.state().revision();
    assert_eq!(
        v.paste_clipboard(&RichClipboardOffer::default(), limits)
            .unwrap(),
        Empty
    );
    assert_eq!(rev, v.state().revision());
}
#[test]
fn paste_across_cells_and_live_code() {
    let offer = RichClipboardOffer::new("ab\ncd").with_html("<h2>ab</h2><p>cd</p>");
    let grid = Block::table(vec![vec!["one", "two"], vec!["three", "four"]]);
    let mut v = view(vec![grid.clone(), code("test")]);
    v.set_selection(point(&v, 2, 2), point(&v, 0, 1)).unwrap();
    v.paste_clipboard(&offer, Default::default()).unwrap();
    let text = |v: &RichEditorView, i| v.state().editable_at(i).unwrap().text();
    assert_eq!(text(&v, 0), "oab\ncd");
    assert_eq!(text(&v, 1), "");
    assert_eq!(text(&v, 2), "ree");
    assert!(v.undo().unwrap());
    assert_eq!(v.state().export_blocks()[0], grid);
    let a = point(&v, 4, 1);
    v.set_selection(a, point(&v, 4, 3)).unwrap();
    v.paste_clipboard(&offer, Default::default()).unwrap();
    assert_eq!(v.mounted(a.block()).unwrap().rope().to_string(), "tab\ncdt");
    assert!(v.undo().unwrap());
    assert_eq!(v.mounted(a.block()).unwrap().rope().to_string(), "test");
    assert!(!v.undo().unwrap());
}
#[cfg(feature = "formats")]
#[test]
fn stream_waits_for_native_settlement_and_resolves_references() {
    let prefix = "[site][ref]\n\n```rust\n";
    let rest = "let 名 = 4;\n```\n\n[ref]: https://example.org\n";
    let limits = DecodeLimits::default();
    for finish_early in [true, false] {
        let mut v = view(vec![para("host"), para("after")]);
        v.begin_markdown_stream(ParentId::Root, 1, limits).unwrap();
        v.push_markdown_stream_bytes(prefix.as_bytes()).unwrap();
        let id = point(&v, 2, 0).block();
        v.push_markdown_stream_bytes(b"l").unwrap();
        assert_eq!(v.state().block_by_id(id).unwrap().text(), "l");
        compose(&mut v);
        let stamp = v.input_status().stamp();
        let rev = v.state().revision();
        for chunk in rest.as_bytes()[1..].chunks(2) {
            v.push_markdown_stream_bytes(chunk).unwrap();
            assert_eq!(stamp, v.input_status().stamp());
            assert_eq!(rev, v.state().revision());
        }
        if finish_early {
            v.finish_markdown_stream().unwrap();
            assert_eq!(stamp, v.input_status().stamp());
            v.apply_input(TextInputRequest::CancelComposition { expected: stamp })
                .unwrap();
            v.finish_input_batch();
        } else {
            v.apply_input(TextInputRequest::UnmarkText { expected: stamp })
                .unwrap();
            v.finish_markdown_stream().unwrap();
        }
        assert_eq!(v.take_stream_error(), None);
        let blocks = v.state().export_blocks();
        assert_eq!(
            &blocks[1..blocks.len() - 1],
            import_markdown(&format!("{prefix}{rest}"), limits).unwrap()
        );
        assert_eq!(blocks.last().unwrap(), &para("after"));
        assert_eq!(
            blocks[0],
            para(if finish_early { "host" } else { "字host" })
        );
    }
}

#[cfg(feature = "formats")]
#[test]
fn pending_markdown_and_steps_share_one_budget() {
    let mut v = RichEditorView::new(
        RichDocument::new(
            DocumentId(1.try_into().unwrap()),
            Default::default(),
            vec![para("a")],
        )
        .unwrap(),
        RichEditorConfig::default().with(|c| c.max_pending_bytes = 512),
        Default::default(),
    );
    v.begin_markdown_stream(ParentId::Root, 1, Default::default())
        .unwrap();
    compose(&mut v);
    let stamp = v.input_status().stamp();
    v.push_markdown_stream_bytes(&[b'a'; 512]).unwrap();
    assert_eq!(
        v.push_markdown_stream_bytes(b"x"),
        Err(DocError::CapacityExhausted)
    );
    assert_eq!(
        v.queue_or_apply_stream_steps(vec![Step::text(point(&v, 0, 0).block(), 0..0, "x")]),
        Err(DocError::CapacityExhausted)
    );
    v.finish_markdown_stream().unwrap();
    assert_eq!(stamp, v.input_status().stamp());
    v.set_focused(false);
    assert_eq!(
        v.state().export_blocks(),
        [para("a"), para(&"a".repeat(512))]
    );
}

#[test]
fn atomic_gaps_and_object_payloads() {
    let mut v = view(vec![Block::new(Divider, ""), para("x")]);
    let a = point(&v, 0, 0);
    let b = point(&v, 0, 1);
    for p in [a, b] {
        v.set_selection(p, p).unwrap();
        assert_eq!(v.copy_selection().unwrap(), None);
    }
    v.set_selection(b, a).unwrap();
    let offer = v.cut_selection().unwrap().unwrap();
    assert_eq!(offer.plain_text(), "");
    assert_eq!(v.state().export_blocks(), [para("x")]);
    assert!(v.undo().unwrap());
    #[cfg(feature = "formats")]
    assert_eq!(
        DocSlice::decode(offer.rich_json().unwrap(), Default::default()).unwrap(),
        DocSlice::Blocks(vec![Block::new(Divider, "")])
    );
}
#[cfg(feature = "formats")]
#[test]
fn native_single_paragraph_in_cell_retains_marks_and_objects() {
    let mut block = para("");
    let mut object = InlineObject::default();
    object.kind = "chip".into();
    object.payload = vec![1, 2, 3];
    block.content = InlineContent::from_parts(
        "a\u{fffc}",
        vec![(1, object)],
        vec![MarkSpan::new(0..1, MarkKind::Italic)],
    )
    .unwrap();
    let bytes = DocSlice::Blocks(vec![block.clone()]).encode().unwrap();
    let mut v = view(vec![Block::table(vec![vec![""]])]);
    let offer = RichClipboardOffer::new("fallback")
        .with_html("<b>html</b>")
        .with_rich_json(bytes);
    assert_eq!(
        v.paste_clipboard(&offer, Default::default()).unwrap(),
        ClipboardPasteSource::RichJson
    );
    assert_eq!(
        v.state().editable_at(0).unwrap().inline(),
        Some(&block.content)
    );
    v.undo().unwrap();
    let mut limits = DecodeLimits::default();
    limits.max_bytes = 12;
    assert_eq!(
        v.paste_clipboard(&offer, limits).unwrap(),
        ClipboardPasteSource::Html
    );
    assert_eq!(v.state().editable_at(0).unwrap().text(), "html");
}

#[test]
fn empty_and_over_budget_pastes_preserve_preedit() {
    let mut v = view(vec![para("abc")]);
    compose(&mut v);
    let stamp = v.input_status().stamp();
    let mut limits = DecodeLimits::default();
    limits.max_bytes = 2;
    assert_eq!(
        v.paste_clipboard(&RichClipboardOffer::default(), limits),
        Ok(Empty)
    );
    assert_eq!(
        v.paste_clipboard(&RichClipboardOffer::new("字"), limits),
        Err(DocError::Clipboard)
    );
    assert!(v.is_composing());
    assert_eq!(stamp, v.input_status().stamp());
}
#[cfg(feature = "formats")]
#[test]
fn empty_native_falls_back_and_structural_paste_respects_nested_budget() {
    for empty in [DocSlice::text(""), DocSlice::Blocks(vec![])] {
        let mut v = view(vec![para("")]);
        let offer = RichClipboardOffer::new("fallback")
            .with_html("<b>ok</b>")
            .with_rich_json(empty.encode().unwrap());
        assert_eq!(v.paste_clipboard(&offer, Default::default()), Ok(Html));
        assert_eq!(v.state().editable_at(0).unwrap().text(), "ok");
    }
    for kind in [BulletListItem, Quote] {
        let mut schema = DocumentSchema::default();
        schema.max_depth = 2;
        let d = RichDocument::new(
            DocumentId(1.try_into().unwrap()),
            schema,
            vec![Block::new(kind.clone(), "root").with_children(vec![para("")])],
        )
        .unwrap();
        let mut v = RichEditorView::new(d, Default::default(), Default::default());
        let p = point(&v, 1, 0);
        v.set_selection(p, p).unwrap();
        let html = if kind == Quote {
            "<blockquote>one<p>two</p></blockquote>"
        } else {
            "<h2>one</h2><p>two</p>"
        };
        let offer = RichClipboardOffer::default().with_html(html);
        assert_eq!(v.paste_clipboard(&offer, Default::default()), Ok(Html));
        assert_eq!(v.state().block_by_id(p.block()).unwrap().text(), "one\ntwo");
    }
}
#[cfg(feature = "formats")]
#[test]
fn live_stream_rejects_manual_edits_including_nested_and_stable_blocks() {
    for (source, index) in [
        ("```rs\nhello", 1),
        ("hello\n\nworld", 1),
        ("> hello\n>\n> world\n\nnext\n", 2),
    ] {
        let mut v = view(vec![para("host")]);
        let host = point(&v, 0, 0).block();
        assert_eq!(
            v.begin_markdown_stream(ParentId::Block(host), 0, Default::default()),
            Err(DocError::Schema)
        );
        v.begin_markdown_stream(ParentId::Root, 1, Default::default())
            .unwrap();
        v.push_markdown_stream_bytes(source.as_bytes()).unwrap();
        let p = point(&v, index, 0);
        v.set_selection(p, p).unwrap();
        v.insert_text("!").unwrap();
        let before = v.state().export_blocks();
        assert_eq!(
            v.push_markdown_stream_bytes(b"more"),
            Err(DocError::StalePatch)
        );
        assert_eq!(v.finish_markdown_stream(), Err(DocError::StalePatch));
        assert!(v.is_streaming_markdown());
        assert!(v.cancel_markdown_stream());
        assert!(!v.cancel_markdown_stream());
        assert_eq!(v.state().export_blocks(), before);
    }
}
#[cfg(feature = "formats")]
#[test]
fn empty_gap_survives_neighbor_deletion_and_cancel_drops_deferred_bytes() {
    for i in [0, 1] {
        let mut v = view(vec![para("a"), para("b"), para("c")]);
        v.begin_markdown_stream(ParentId::Root, 1, Default::default())
            .unwrap();
        v.apply(Step::DeleteBlock(point(&v, i, 0).block())).unwrap();
        v.push_markdown_stream_bytes(b"new").unwrap();
        v.finish_markdown_stream().unwrap();
        assert_eq!(v.state().export_blocks()[i as usize], para("new"));
        let before = v.state().export_blocks();
        v.begin_markdown_stream(ParentId::Root, 0, Default::default())
            .unwrap();
        compose(&mut v);
        v.push_markdown_stream_bytes(b"discard").unwrap();
        v.finish_markdown_stream().unwrap();
        assert!(v.cancel_markdown_stream());
        v.apply_input(TextInputRequest::CancelComposition {
            expected: v.input_status().stamp(),
        })
        .unwrap();
        v.finish_input_batch();
        assert_eq!(v.state().export_blocks(), before);
    }
}
#[cfg(feature = "formats")]
#[test]
fn stale_ime_queue_can_be_recovered_before_resuming_or_cancelling() {
    for resume in [true, false] {
        let mut v = view(vec![para("abc")]);
        let a = point(&v, 0, 0);
        v.begin_markdown_stream(ParentId::Root, 1, Default::default())
            .unwrap();
        v.set_selection(a, point(&v, 0, 2)).unwrap();
        compose(&mut v);
        v.push_markdown_stream_bytes(b"held").unwrap();
        if resume {
            v.finish_markdown_stream().unwrap();
        }
        v.queue_or_apply_stream_steps(vec![Step::text(a.block(), 1..2, "bad")])
            .unwrap();
        v.apply_input(TextInputRequest::UnmarkText {
            expected: v.input_status().stamp(),
        })
        .unwrap();
        assert_eq!(v.finish_markdown_stream(), Err(DocError::StalePatch));
        assert_eq!(
            v.push_markdown_stream_bytes(b"ignored"),
            Err(DocError::StalePatch)
        );
        assert!(v.is_streaming_markdown());
        assert_eq!(v.take_pending_stream().len(), 1);
        if resume {
            assert_eq!(v.push_markdown_stream_bytes(b""), Err(DocError::StalePatch));
            v.finish_markdown_stream().unwrap();
            assert_eq!(v.state().export_blocks()[1], para("held"));
        } else {
            assert!(v.cancel_markdown_stream());
            assert_eq!(v.state().editable_count(), 1);
        }
        assert!(!v.is_streaming_markdown());
    }
}

#[cfg(feature = "formats")]
#[test]
fn native_cross_block_paste_preserves_structure_marks_and_mounted_code() {
    let mut bold = para("cd");
    bold.content =
        InlineContent::from_parts("cd", vec![], vec![MarkSpan::new(0..1, MarkKind::Bold)]).unwrap();
    for (blocks, start) in [
        (vec![code("ab"), bold], 0),
        (
            vec![
                Block::new(BulletListItem, "item").with_children(vec![para("first")]),
                Block::new(Heading { level: 2 }, "second"),
            ],
            1,
        ),
        (
            vec![Block::new(Quote, "ab").with_children(vec![para("cd")])],
            0,
        ),
    ] {
        for reversed in [false, true] {
            let mut schema = DocumentSchema::default();
            schema.max_depth = 2;
            let d = RichDocument::new(DocumentId(1.try_into().unwrap()), schema, blocks.clone())
                .unwrap();
            let mut v = RichEditorView::new(d, Default::default(), Default::default());
            let a = point(&v, start, 1);
            let b = point(&v, start + 1, 1);
            let live = matches!(blocks[0].kind, CodeBlock { .. });
            if live {
                v.promote(a.block());
            }
            let [anchor, head] = if reversed { [b, a] } else { [a, b] };
            v.set_selection(anchor, head).unwrap();
            let offer = v.copy_selection().unwrap().unwrap();
            let check = |v: &RichEditorView| {
                assert_eq!(v.state().export_blocks(), blocks);
                if live {
                    assert_eq!(v.mounted(a.block()).unwrap().rope().to_string(), "ab");
                }
            };
            assert_eq!(v.paste_clipboard(&offer, Default::default()), Ok(RichJson));
            check(&v);
            assert!(v.undo().unwrap());
            assert_eq!(v.selection(), Some([anchor, head]));
            check(&v);
            assert!(v.redo().unwrap());
            check(&v);
        }
    }
}

#[cfg(feature = "formats")]
#[test]
fn stable_quote_descendants_survive_unchanged_fence_preview() {
    let mut v = view(vec![para("host")]);
    let host = point(&v, 0, 0).block();
    v.begin_markdown_stream(ParentId::Root, 1, Default::default())
        .unwrap();
    for bytes in ["> hello\n>\n> world\n\n```rs", "\n", "code\n```\n\nnext"] {
        v.push_markdown_stream_bytes(bytes.as_bytes()).unwrap();
    }
    v.apply(Step::text(host, 4..4, "!")).unwrap();
    v.finish_markdown_stream().unwrap();
    assert_eq!(
        v.state().export_blocks(),
        [
            para("host!"),
            Block::new(Quote, "hello").with_children(vec![para("world")]),
            Block::new(
                CodeBlock {
                    language: "rs".into()
                },
                "code"
            ),
            para("next")
        ]
    );
}

#[cfg(feature = "formats")]
#[test]
fn missing_markdown_region_does_not_publish_pending_input() {
    let mut v = view(vec![para("host")]);
    let id = point(&v, 0, 0).block();
    compose(&mut v);
    v.queue_or_apply_stream_steps(vec![Step::text(id, 4..4, "!")])
        .unwrap();
    v.apply_input(TextInputRequest::CancelComposition {
        expected: v.input_status().stamp(),
    })
    .unwrap();
    assert_eq!(v.finish_markdown_stream(), Err(DocError::StalePatch));
    assert_eq!(v.state().export_blocks(), [para("host")]);
    v.finish_input_batch();
    assert_eq!(v.state().export_blocks(), [para("host!")]);
}

#[cfg(feature = "formats")]
#[test]
fn cross_block_paste_updates_the_live_rope_through_history() {
    let mut source = view(vec![code("ab"), para("cd")]);
    source
        .set_selection(point(&source, 0, 1), point(&source, 1, 1))
        .unwrap();
    source.toggle_mark(MarkKind::Bold).unwrap();
    let offer = source.copy_selection().unwrap().unwrap();
    let mut v = view(vec![code("xy"), para("zw")]);
    let a = point(&v, 0, 1);
    v.promote(a.block());
    v.set_selection(a, point(&v, 1, 1)).unwrap();
    let check = |v: &RichEditorView| {
        assert_eq!(v.mounted(a.block()).unwrap().rope().to_string(), "xb");
        let body = v.state().editable_at(1).unwrap().inline().unwrap();
        assert_eq!(body.text(), "cw");
        assert_eq!(body.marks().spans(), [MarkSpan::new(0..1, MarkKind::Bold)]);
    };
    assert_eq!(v.paste_clipboard(&offer, Default::default()), Ok(RichJson));
    check(&v);
    assert!(v.undo().unwrap());
    assert_eq!(v.mounted(a.block()).unwrap().rope().to_string(), "xy");
    assert_eq!(v.state().export_blocks(), [code("xy"), para("zw")]);
    assert!(v.redo().unwrap());
    check(&v);
}
