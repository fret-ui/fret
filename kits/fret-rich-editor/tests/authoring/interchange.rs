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

#[cfg(feature = "formats")]
#[test]
fn bounded_cut_validates_before_settlement_and_drops_only_oversized_html() {
    let text = "&".repeat(1024 * 1024);
    let mut v = view(vec![para(&text)]);
    v.set_selection(point(&v, 0, 0), point(&v, 0, text.len()))
        .unwrap();
    let mut limits = DecodeLimits::default();
    let offer = v.copy_selection_with_limits(limits).unwrap().unwrap();
    assert_eq!(offer.plain_text(), text);
    assert!(offer.html().is_none());
    let bytes = offer.rich_json().unwrap();
    assert_eq!(DocSlice::decode(bytes, limits).unwrap().plain_text(), text);
    limits.max_bytes = bytes.len() - 1;
    compose(&mut v);
    let before = (v.input_status().stamp(), v.selection());
    assert_eq!(
        v.cut_selection_with_limits(limits),
        Err(DocError::Clipboard)
    );
    assert_eq!((v.input_status().stamp(), v.selection()), before);
    assert!(v.is_composing());
}

#[cfg(feature = "formats")]
#[test]
fn textless_structural_paste_cannot_erase_a_cell_or_source_selection() {
    for kind in [
        Divider,
        CustomHostBlock {
            kind: "card".into(),
            payload: vec![7],
        },
    ] {
        let bytes = DocSlice::Blocks(vec![Block::new(kind, "")])
            .encode()
            .unwrap();
        let offer = RichClipboardOffer::default().with_rich_json(bytes);
        for block in [code("abcd"), Block::table(vec![vec!["abcd"]])] {
            let mut v = view(vec![block.clone()]);
            v.set_selection(point(&v, 0, 3), point(&v, 0, 1)).unwrap();
            let before = (v.state().revision(), v.selection());
            assert_eq!(
                v.paste_clipboard(&offer, Default::default()),
                Err(DocError::Schema)
            );
            assert_eq!((v.state().revision(), v.selection()), before);
            assert_eq!(v.state().export_blocks(), [block]);
            assert!(!v.undo().unwrap());
        }
    }
}

#[cfg(feature = "formats")]
#[test]
fn whole_document_cut_preserves_shells_and_directed_history() {
    for first in [
        para(""),
        Block::new(Divider, ""),
        Block::new(
            CustomHostBlock {
                kind: "card".into(),
                payload: vec![42],
            },
            "",
        ),
    ] {
        let mut v = view(vec![first, para("last")]);
        if v.state().editable_at(0).unwrap().kind() == &Paragraph {
            v.type_text("/code").unwrap();
            v.execute_slash_command().unwrap();
            v.type_text("source").unwrap();
            v.set_selection(point(&v, 0, 1), point(&v, 0, 3)).unwrap();
            v.cut_selection().unwrap();
            assert_eq!(v.state().editable_at(0).unwrap().text(), "srce");
            assert!(matches!(
                v.state().editable_at(0).unwrap().kind(),
                CodeBlock { .. }
            ));
            assert!(v.undo().unwrap());
        }
        let original = v.state().export_blocks();
        v.select_all().unwrap();
        let selection = v.selection();
        let offer = v
            .cut_selection_with_limits(Default::default())
            .unwrap()
            .unwrap();
        assert_eq!(v.state().export_blocks(), [para("")]);
        assert_eq!(v.paste_clipboard(&offer, Default::default()), Ok(RichJson));
        assert_eq!(v.state().export_blocks(), original);
        assert!(v.undo().unwrap());
        assert_eq!(v.state().export_blocks(), [para("")]);
        assert!(v.undo().unwrap());
        assert_eq!(v.selection(), selection);
        assert_eq!(v.state().export_blocks(), original);
    }
}

#[cfg(feature = "formats")]
#[test]
fn in_place_paste_preserves_both_boundary_blocks_and_direction() {
    for count in [2, 10_000] {
        let mut original = vec![Block::new(Heading { level: 1 }, "Title")];
        original.extend((1..count).map(|i| para(&i.to_string())));
        for reverse in [None, Some(false), Some(true)] {
            let mut v = view(original.clone());
            v.select_all().unwrap();
            let [a, b] = v.selection().unwrap();
            if let Some(reverse) = reverse {
                let [a, b] = if reverse { [b, a] } else { [a, b] };
                v.set_selection(a, b).unwrap();
            }
            let before = v.selection();
            let clip = v.copy_selection().unwrap().unwrap();
            let slice = DocSlice::decode(clip.rich_json().unwrap(), Default::default()).unwrap();
            assert_eq!(matches!(slice, DocSlice::Blocks(_)), reverse.is_none());
            assert_eq!(v.paste_clipboard(&clip, Default::default()), Ok(RichJson));
            assert_eq!(v.state().export_blocks(), original);
            assert_eq!(
                v.state().editable_at(0).unwrap().id() != a.block(),
                reverse.is_none()
            );
            assert!(v.undo().unwrap());
            assert_eq!(v.selection(), before);
            assert_eq!(v.state().export_blocks(), original);
            assert!(v.redo().unwrap());
            assert_eq!(v.state().export_blocks(), original);
        }
    }
}

#[test]
fn full_text_coverage_keeps_the_owner_and_hidden_content() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let toggle =
        |text| Block::new(Toggle { collapsed: true }, text).with_children(vec![para("secret")]);
    for (block, cleared) in [
        (toggle("Title"), toggle("")),
        (
            Block::table(vec![vec!["Title"]]),
            Block::table(vec![vec![""]]),
        ),
        (code("Title"), code("")),
    ] {
        for key in [RichKey::Backspace, RichKey::Delete] {
            let mut v = view(vec![block.clone()]);
            let id = point(&v, 0, 0).block();
            v.select_all().unwrap();
            if matches!(block.kind, Toggle { .. }) && key == RichKey::Delete {
                v.prepare_frame(Rect::new(0., 0., 640., 400.), &mut cache);
                let caret = v.query().caret_rect().unwrap();
                v.click([caret.x - 4., caret.y + caret.height / 2.], true)
                    .unwrap();
            } else {
                v.set_selection(point(&v, 0, 0), point(&v, 0, 5)).unwrap();
            }
            let clip = v.copy_selection().unwrap().unwrap();
            assert_eq!(clip.plain_text(), "Title");
            #[cfg(feature = "formats")]
            assert!(matches!(
                DocSlice::decode(clip.rich_json().unwrap(), Default::default()).unwrap(),
                DocSlice::Inline(_)
            ));
            v.key(key, false, &mut cache).unwrap();
            assert_eq!(v.state().export_blocks(), std::slice::from_ref(&cleared));
            assert_eq!(point(&v, 0, 0).block(), id);
            assert!(v.undo().unwrap());
            assert_eq!(v.state().export_blocks(), std::slice::from_ref(&block));
        }
    }
}

#[test]
fn oversized_text_ranges_are_rejected_before_cut() {
    let max = DecodeLimits::default().max_bytes;
    for blocks in [
        vec![para(&"x".repeat(max + 1))],
        vec![para(&"x".repeat(max / 2)), para(&"y".repeat(max / 2 + 1))],
    ] {
        let mut v = view(blocks);
        v.select_all().unwrap();
        let rev = v.state().revision();
        let [a, b] = v.selection().unwrap();
        let allocations = allocation_counter::measure(|| {
            assert_eq!(v.copy_selection(), Err(DocError::Clipboard));
        });
        assert!(allocations.bytes_max < 64 * 1024, "{allocations:?}");
        v.set_selection(b, a).unwrap();
        let allocations = allocation_counter::measure(|| {
            assert_eq!(v.cut_selection(), Err(DocError::Clipboard));
        });
        assert!(allocations.bytes_max < 64 * 1024, "{allocations:?}");
        assert_eq!(v.state().revision(), rev);
    }
}

#[cfg(feature = "formats")]
#[test]
fn whole_selection_intent_expires_even_when_endpoints_stay_put() {
    let original =
        Block::new(Toggle { collapsed: true }, "Title").with_children(vec![para("hidden")]);
    let mut v = view(vec![original.clone()]);
    let inline = |v: &RichEditorView| {
        let item = v.copy_selection().unwrap().unwrap();
        assert_eq!(item.plain_text(), "Title");
        assert!(matches!(
            DocSlice::decode(item.rich_json().unwrap(), Default::default()).unwrap(),
            DocSlice::Inline(_)
        ));
    };
    v.select_all().unwrap();
    let stamp = v.input_status().stamp();
    v.apply_input(TextInputRequest::SetSelection {
        expected_target: stamp.target,
        expected_content: stamp.content,
        selection_utf16: [0, 5],
    })
    .unwrap();
    inline(&v);
    v.select_all().unwrap();
    compose(&mut v);
    inline(&v);
    v.apply_input(TextInputRequest::CancelComposition {
        expected: v.input_status().stamp(),
    })
    .unwrap();
    inline(&v);
    v.select_all().unwrap();
    let clip = v.copy_selection().unwrap().unwrap();
    assert_eq!(clip.plain_text(), "Title\nhidden");
    v.paste_clipboard(&clip, Default::default()).unwrap();
    assert_eq!(v.state().export_blocks(), [original]);
    assert!(v.undo().unwrap());
    inline(&v);
}

#[test]
fn hidden_payloads_and_fragment_records_consume_the_export_budget() {
    let mut limits = DecodeLimits::default();
    limits.max_bytes = 256;
    let folded =
        Block::new(Toggle { collapsed: true }, "Title").with_children(vec![para(&"x".repeat(257))]);
    let mut v = view(vec![folded]);
    v.select_all().unwrap();
    assert_eq!(
        v.cut_selection_with_limits(limits),
        Err(DocError::Clipboard)
    );
    let mut v = view(vec![para("a"), para("b"), para("c")]);
    v.set_selection(point(&v, 2, 1), point(&v, 0, 0)).unwrap();
    limits.max_bytes = 4096;
    limits.max_blocks = 2;
    assert_eq!(
        v.copy_selection_with_limits(limits),
        Err(DocError::Clipboard)
    );
    limits.max_blocks = 3;
    assert_eq!(
        v.copy_selection_with_limits(limits)
            .unwrap()
            .unwrap()
            .plain_text(),
        "a\nb\nc"
    );
}

#[cfg(feature = "formats")]
#[test]
fn escaped_output_stops_growing_at_the_clipboard_limit() {
    let limits = DecodeLimits::default();
    let json = DocSlice::text(&"\0".repeat(1024 * 1024));
    let html = DocSlice::text(&"&".repeat(1024 * 1024));
    // Allow the source text and output buffer to coexist during encoding.
    for allocations in [
        allocation_counter::measure(|| {
            assert_eq!(json.encode_bounded(limits), Err(DocError::Clipboard));
        }),
        allocation_counter::measure(|| {
            assert!(html.to_html_bounded(limits.max_bytes).is_none());
        }),
    ] {
        assert!(allocations.bytes_max < 8 * 1024 * 1024, "{allocations:?}");
    }
}

#[cfg(feature = "formats")]
#[test]
fn noop_ime_preserves_select_all_and_paste_handles_plain_paragraph_code_and_depth() {
    use fret_core::text::{TextInputOutcome, TextInputRequest, TextInputTarget};
    use fret_rich_doc::{DocumentId, DocumentSchema, RichDocument};

    // 1. Zero-byte DeleteSurrounding returns Unchanged without dropping select_all intent.
    let original =
        Block::new(Toggle { collapsed: true }, "Title").with_children(vec![para("hidden")]);
    let mut v = view(vec![original]);
    v.select_all().unwrap();
    let expected = v.input_status().stamp();
    assert_eq!(
        v.apply_input(TextInputRequest::DeleteSurrounding {
            expected_target: expected.target,
            expected_content: expected.content,
            expected_composition: expected.composition,
            before_bytes: 0,
            after_bytes: 0,
        }),
        Ok(TextInputOutcome::Unchanged)
    );
    assert_eq!(
        v.copy_selection().unwrap().unwrap().plain_text(),
        "Title\nhidden"
    );

    // 2. SelectAll on a single plain paragraph pastes inline into middle of another paragraph.
    let mut src = view(vec![para("x")]);
    src.select_all().unwrap();
    let plain_para_offer = src.copy_selection().unwrap().unwrap();
    let mut dst = view(vec![para("ab")]);
    let mid = point(&dst, 0, 1);
    dst.set_selection(mid, mid).unwrap();
    dst.paste_clipboard(&plain_para_offer, Default::default())
        .unwrap();
    assert_eq!(dst.state().total_blocks(), 1);
    assert_eq!(
        DocSlice::Blocks(dst.state().export_blocks()).plain_text(),
        "axb"
    );

    // 3. SelectAll on a single CodeBlock accepts marked HTML/Inline by degrading to plain text.
    let mut code = view(vec![Block::new(
        BlockKind::CodeBlock {
            language: "rust".into(),
        },
        "old",
    )]);
    code.select_all().unwrap();
    let marked = RichClipboardOffer::default().with_html("<b>fresh</b>");
    code.paste_clipboard(&marked, Default::default()).unwrap();
    assert_eq!(code.state().total_blocks(), 1);
    assert_eq!(
        DocSlice::Blocks(code.state().export_blocks()).plain_text(),
        "fresh"
    );
    assert!(code.undo().unwrap());
    assert_eq!(
        DocSlice::Blocks(code.state().export_blocks()).plain_text(),
        "old"
    );

    // 4. Empty document with max_depth = 1 falls back to plain text on nested Quote paste.
    let mut schema = DocumentSchema::default();
    schema.max_depth = 1;
    let doc = RichDocument::new(
        DocumentId(std::num::NonZeroU64::MIN),
        schema,
        vec![para("")],
    )
    .unwrap();
    let mut shallow = RichEditorView::new(doc, Default::default(), Default::default());
    let nested = DocSlice::Blocks(vec![
        Block::new(BlockKind::Quote, "lead").with_children(vec![para("quoted")]),
    ]);
    let expected_plain = nested.plain_text();
    let offer = RichClipboardOffer::default().with_rich_json(nested.encode().unwrap());
    shallow.paste_clipboard(&offer, Default::default()).unwrap();
    assert_eq!(shallow.state().total_blocks(), 1);
    assert_eq!(
        DocSlice::Blocks(shallow.state().export_blocks()).plain_text(),
        expected_plain
    );

    // 5. Host block query reports the widget's own measured height even with IME gap preedit.
    let mut card_view = view(vec![Block::new(
        BlockKind::CustomHostBlock {
            kind: "metric".into(),
            payload: Default::default(),
        },
        "",
    )]);
    let mut text_cache = fret_core::text::TextLayoutCache::new();
    let bounds = fret_render::Rect::new(0., 0., 640., 400.);
    card_view.prepare_frame(bounds, &mut text_cache);
    let (card_id, _) = card_view.query().host_blocks().next().unwrap();
    let receipt = card_view.request_height(card_id).unwrap();
    assert!(card_view.accept_height(receipt.with_height(80.)));
    card_view.prepare_frame(bounds, &mut text_cache);
    let gap_start = DocPoint::new(card_id, 0);
    card_view.set_selection(gap_start, gap_start).unwrap();
    let expected = card_view.input_status().stamp();
    card_view
        .apply_input(TextInputRequest::SetMarkedText {
            expected_target: expected.target,
            expected_content: expected.content,
            expected_composition: expected.composition,
            replace_range_utf16: None,
            text: "preedit".into(),
            relative_selection_utf16: [7, 7],
            clauses: vec![],
        })
        .unwrap();
    card_view.prepare_frame(bounds, &mut text_cache);
    let (_, rect_with_preedit) = card_view.query().host_blocks().next().unwrap();
    assert_eq!(rect_with_preedit.height, 80.);

    // 6. SelectAll plain paragraph with Bold + InlineObject pasted across CodeBlock -> Paragraph
    // keeps its inline object and mark losslessly in both selection directions.
    let mut object = InlineObject::default();
    object.kind = "chip".into();
    object.payload = b"ok".to_vec();
    let mut rich_para = para("");
    rich_para.content = InlineContent::from_parts(
        "h\u{fffc}i",
        vec![(1, object)],
        vec![MarkSpan::new(0..1, MarkKind::Bold)],
    )
    .unwrap();
    let expected_rich = rich_para.content.clone();
    let mut rich_src = view(vec![rich_para]);
    rich_src.select_all().unwrap();
    let rich_offer = rich_src.copy_selection().unwrap().unwrap();
    let has_rich = |blocks: &[Block]| blocks.iter().any(|b| b.content == expected_rich);
    for reverse in [false, true] {
        let mut mixed = view(vec![
            Block::new(
                BlockKind::CodeBlock {
                    language: "rust".into(),
                },
                "let a = 1;",
            ),
            para("tail end"),
        ]);
        let start = point(&mixed, 0, 4);
        let end = point(&mixed, 1, 4);
        if reverse {
            mixed.set_selection(end, start).unwrap();
        } else {
            mixed.set_selection(start, end).unwrap();
        }
        mixed
            .paste_clipboard(&rich_offer, Default::default())
            .unwrap();
        assert!(has_rich(&mixed.state().export_blocks()));
        assert!(mixed.undo().unwrap());
        assert!(!has_rich(&mixed.state().export_blocks()));
        assert!(mixed.redo().unwrap());
        assert!(has_rich(&mixed.state().export_blocks()));
    }
}
