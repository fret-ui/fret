use super::*;

#[test]
fn invalid_utf8_matches_lossy_decoding_for_every_split() {
    for bytes in [
        b"a\xf0\x9f\x8c\x8d\xe4\xb8\xad\xf0\x9f".as_slice(),
        b"\xc0\x80\xed\xa0\x80\xf0z\x80\xe2\x82",
        b"````\n\x80\xe0\x80\n````\n",
    ] {
        for split in 0..=bytes.len() {
            let limits = DecodeLimits::default();
            let mut stream = StreamRegion::new(limits);
            stream.push_bytes(&bytes[..split]).unwrap();
            stream.push_bytes(&bytes[split..]).unwrap();
            assert_eq!(
                stream.finish().unwrap(),
                import_markdown(&String::from_utf8_lossy(bytes), limits).unwrap()
            );
        }
    }
}
#[test]
fn open_fence_delta_and_authoritative_replacement_preserve_history() {
    let mut d = doc(vec![para("before"), para("after")]);
    let mut stream = StreamRegion::new(DecodeLimits::default());
    let initial = stream.push_str("[x]\n\n  ~~~~rs\n  start").unwrap();
    assert_eq!(initial.stable_len(), 1);
    assert_eq!(initial.blocks(), [para("[x]"), code("start")]);
    let steps = StreamRegion::reconcile_steps(d.state(), Root, 1, &[], initial.blocks());
    d.transact(steps, HistoryPolicy::Skip).unwrap();
    let live = [root(&d, 1), root(&d, 2)];
    let parsed = stream.stats().preview_bytes_parsed;
    for chunk in [
        "🌍\r",
        "\n  ~~~",
        "\n  ```,",
        " more\n   ~~",
        "~~extra\n   ~~",
    ] {
        let preview = stream.push_str(chunk).unwrap();
        if let Some(step) = preview.code_append(live[1]) {
            d.transact([step], HistoryPolicy::Skip).unwrap();
        }
        assert_eq!(d.state().export_blocks()[1..3], *preview.blocks());
        assert_eq!(stream.stats().preview_bytes_parsed, parsed);
    }
    let preview = stream
        .push_str("~~  \r\n\n[x]: https://example.com\n")
        .unwrap();
    assert_eq!(
        preview.blocks()[1],
        code("start🌍\n~~~\n```, more\n ~~~~extra")
    );
    let target = stream.finish().unwrap();
    assert_eq!(
        target[0].content.marks().spans(),
        [MarkSpan::new(
            0..1,
            MarkKind::Link("https://example.com".into())
        )]
    );
    let steps = StreamRegion::reconcile_steps(d.state(), Root, 1, &live, &target);
    d.transact(steps, HistoryPolicy::Skip).unwrap();
    assert_eq!(d.state().export_blocks()[1..3], target);
    assert_eq!(root(&d, 2), live[1]);
    assert_eq!(d.history().undo_len(), 0);
}
#[test]
fn reconcile_minimal_steps_and_root_replacement() {
    let mut d = doc(vec![code("ab")]);
    let id = root(&d, 0);
    let steps = StreamRegion::reconcile_steps(d.state(), Root, 0, &[id], &[code("abc")]);
    assert!(matches!(&steps[..],[Step::ReplaceCodeText(_,c)] if c.inserted_text()=="c"));
    d.transact(steps, HistoryPolicy::Skip).unwrap();
    let flow = [quote("q", vec![para("child")]), para("end")];
    let steps = StreamRegion::reconcile_steps(d.state(), Root, 0, &[id], &flow);
    d.transact(steps, HistoryPolicy::Skip).unwrap();
    assert_eq!(d.state().export_blocks(), flow);
    assert!(
        StreamRegion::reconcile_steps(d.state(), Root, 0, &[root(&d, 0), root(&d, 1)], &flow)
            .is_empty()
    );
}
#[test]
fn geometric_cadence_and_limits() {
    for input in [
        "p".repeat(51200),
        "a\n\n".repeat(1024),
        "```rs\n".to_owned() + &"x".repeat(65536),
    ] {
        let mut region = StreamRegion::new(DecodeLimits::default());
        for b in input.as_bytes().chunks(64) {
            region.push_bytes(b).unwrap();
        }
        let stats = region.stats();
        assert!(stats.preview_bytes_parsed <= 8 * stats.total_bytes + 4096);
        if input.starts_with('`') {
            assert_eq!(stats.fence_fast_bytes, 65536);
            assert_eq!(stats.preview_reparses, 0)
        }
        assert_eq!(
            region.finish().unwrap(),
            import_markdown(&input, DecodeLimits::default()).unwrap()
        );
    }
    let mut limits = DecodeLimits::default();
    limits.max_blocks = 1;
    let mut region = StreamRegion::new(limits);
    region.push_str("text\n\n").unwrap();
    region.push_str("```\n").unwrap();
    assert_eq!(region.finish().unwrap_err(), DocError::Clipboard);
    limits.max_bytes = 2;
    let mut region = StreamRegion::new(limits);
    region.push_bytes(&[0xf0, 0x9f]).unwrap();
    assert_eq!(region.push_bytes(&[0x92]).unwrap_err(), DocError::Clipboard);
}

#[test]
fn unindented_fences_interrupt_lazy_containers() {
    for prefix in ["- list\n", "> quote\n"] {
        let mut stream = StreamRegion::new(DecodeLimits::default());
        stream.push_str(prefix).unwrap();
        stream.push_str("```rs\n").unwrap();
        let reparses = stream.stats().preview_reparses;
        for _ in 0..16 {
            stream.push_str("line\n").unwrap();
        }
        assert_eq!(stream.stats().preview_reparses, reparses);
        assert_eq!(stream.stats().fence_fast_bytes, 80);
    }
}

#[test]
fn speculative_limits_are_chunk_independent() {
    for (input, budget) in [
        ("a\n\n[x]: /url\n", 1),
        ("hello\n===\n", 1),
        ("- one\n- two\n", 2),
        ("a|b\n---|---\nc|d\n", 7),
    ] {
        let mut limits = DecodeLimits::default();
        limits.max_bytes = input.len();
        limits.max_blocks = budget;
        let expected = import_markdown(input, limits).unwrap();
        for width in 1..=input.len() {
            let mut region = StreamRegion::new(limits);
            for b in input.as_bytes().chunks(width) {
                region.push_bytes(b).unwrap();
            }
            assert_eq!(region.finish().unwrap(), expected);
        }
    }
}
#[test]
fn fence_changes_skip_incomplete_scalars_and_ambiguous_closers() {
    let mut r = StreamRegion::new(Default::default());
    r.push_str("```rs").unwrap();
    assert_eq!(r.push_str("\n").unwrap().change(), StreamChange::Unchanged);
    r.push_str("x").unwrap();
    let bytes = "🌍".as_bytes();
    for b in &bytes[..3] {
        assert_eq!(
            r.push_bytes(&[*b]).unwrap().change(),
            StreamChange::Unchanged
        );
    }
    assert_eq!(
        r.push_bytes(&bytes[3..]).unwrap().change(),
        StreamChange::CodeAppend {
            offset: 1,
            delta: "🌍"
        }
    );
    assert_eq!(r.push_str("\n```\t\n").unwrap().stable_len(), 0);
    let closed = r.push_str("ok\n```  \n").unwrap();
    assert_eq!(closed.blocks(), [code("x🌍\n```\t\nok")]);
    assert_eq!(closed.stable_len(), 1);
    let input = "  ```rs\n\tindented\n  ```\n";
    let mut r = StreamRegion::new(Default::default());
    for b in input.as_bytes() {
        assert_eq!(r.push_bytes(&[*b]).unwrap().stable_len(), 0);
    }
    assert_eq!(r.finish(), import_markdown(input, Default::default()));
}
#[test]
fn unchanged_suffix_keeps_rope_and_subtree_ids() {
    let source = [
        para("first"),
        code(&"文".repeat(65536)),
        quote("tail", vec![para("child")]),
    ];
    let mut d = doc(source.to_vec());
    let ids = [0, 1, 2].map(|i| root(&d, i));
    let target = [
        para("first"),
        para("middle"),
        source[1].clone(),
        source[2].clone(),
    ];
    let steps = StreamRegion::reconcile_steps(d.state(), Root, 0, &ids, &target);
    assert_eq!(steps.len(), 1);
    d.transact(steps, HistoryPolicy::Skip).unwrap();
    assert_eq!([root(&d, 2), root(&d, 3)], ids[1..]);
}

#[test]
fn reconcile_rope_code_appends_only_the_suffix_and_detects_changed_prefixes() {
    let prefix = "abc🌍".repeat(3000);
    let d = doc(vec![code(&prefix)]);
    let id = root(&d, 0);
    let changed = format!("x{prefix}");
    for (text, from, insert) in [
        (format!("{prefix}追記"), prefix.len(), "追記"),
        (changed.clone(), 0, changed.as_str()),
    ] {
        let target = code(&text);
        assert!(matches!(target.content.storage(), BlockText::Rope(_)));
        let steps = StreamRegion::reconcile_steps(d.state(), Root, 0, &[id], &[target]);
        let [Step::ReplaceCodeText(block, changes)] = &steps[..] else {
            panic!()
        };
        assert_eq!(*block, id);
        assert_eq!(
            changes.edits().collect::<Vec<_>>(),
            [TextEdit::replace(from, prefix.len(), insert)]
        );
    }
}
