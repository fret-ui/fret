//! A sequential LSP mirror independent of Rope's line and UTF-16 indices.
#![forbid(unsafe_code)]
use fret_editor_core::{ChangeSet, Rope, TextEdit};
use fret_editor_lsp::{
    ls_types::{Position, TextDocumentSyncKind as Sync},
    *,
};
use serde_json::{from_value, json};

fn offset(s: &str, p: Position) -> usize {
    let mut it = s.char_indices().peekable();
    let (mut line, mut col) = (0, 0);
    while let Some((i, c)) = it.next() {
        if line == p.line && (matches!(c, '\r' | '\n') || col + c.len_utf16() as u32 > p.character)
        {
            return i;
        }
        if matches!(c, '\r' | '\n') {
            if c == '\r' {
                it.next_if(|(_, c)| *c == '\n');
            }
            line += 1;
            col = 0;
        } else {
            col += c.len_utf16() as u32;
        }
    }
    s.len()
}
fn differential(s: &str, edits: Vec<TextEdit>) {
    let mut mirror = s.to_owned();
    let mut rope = Rope::from_text(s);
    let mut changes = ChangeSet::from_edits(s.len(), edits).unwrap();
    for step in 0..3 {
        let old = rope.clone();
        let inverse = rope.apply_change_set(&changes).unwrap();
        let events = encode_did_change(&old, &rope, &changes, Sync::INCREMENTAL);
        for e in events {
            if let Some(r) = e.range {
                let a = offset(&mirror, r.start);
                let b = offset(&mirror, r.end);
                mirror.replace_range(a..b, &e.text);
            } else {
                mirror = e.text;
            }
        }
        assert_eq!(rope, mirror.as_str(), "step {step} for {s:?} {changes:?}");
        if step == 1 {
            assert_eq!(mirror, s);
        }
        changes = inverse;
    }
}
#[test]
fn all_scalar_seams_and_inverse_edits() {
    for s in ["", "🦀\r\n中\r🙂\nx", "\r\r\n\n\r", "a\rb\nc", "e\u{301}😃"] {
        let rope = Rope::from_text(s);
        for line in 0..7 {
            for col in [0, 1, 2, 3, 4, u32::MAX] {
                let p = Position::new(line, col);
                assert_eq!(lsp_position_to_byte(&rope, p), offset(s, p));
            }
        }
        for i in 0..=s.len() {
            assert_eq!(
                offset(s, byte_to_lsp_position(&rope, i)),
                rope.snap_boundary_floor(i)
            );
            if !s.is_char_boundary(i) {
                continue;
            }
            for j in (i..=s.len()).filter(|j| s.is_char_boundary(*j)) {
                for text in ["", "\r", "\n", "\r\n", "😀\nx"] {
                    differential(s, vec![TextEdit::replace(i, j, text)]);
                }
            }
            for j in (i + 1..=s.len()).filter(|j| s.is_char_boundary(*j)) {
                differential(
                    s,
                    vec![TextEdit::insert(i, "\r"), TextEdit::insert(j, "\n😀")],
                );
            }
        }
    }
}
#[test]
fn incremental_uses_reverse_ranges_and_seams_use_full() {
    let s = "😀X\r\nY";
    let old = Rope::from_text(s);
    let mut new = old.clone();
    let c = ChangeSet::from_edits(
        s.len(),
        [TextEdit::replace(4, 5, "one"), TextEdit::insert(7, "two")],
    )
    .unwrap();
    new.apply_change_set(&c).unwrap();
    let events = encode_did_change(&old, &new, &c, Sync::INCREMENTAL);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].range.unwrap().start, Position::new(1, 0));
    assert_eq!(events[0].text, "two");
    assert_eq!(events[1].range.unwrap().start, Position::new(0, 2));
    assert_eq!(events[1].text, "one");
    assert!(encode_did_change(&old, &new, &c, Sync::NONE).is_empty());
    let mut new = old.clone();
    let c = ChangeSet::from_edits(s.len(), [TextEdit::replace(6, 7, "")]).unwrap();
    new.apply_change_set(&c).unwrap();
    let events = encode_did_change(&old, &new, &c, Sync::INCREMENTAL);
    assert_eq!(events.len(), 1);
    assert!(events[0].range.is_none());
    assert_eq!(events[0].text, "😀X\rY");
}
#[test]
fn diagnostic_points_widen_only_for_paint() {
    let old = Rope::from_text("ae\u{301}\r\n😀");
    let mut store = DiagnosticStore::new();
    store.replace_lsp(
        &old,
        [1, 10].map(|i| {
            from_value(
                json!({"range":byte_range_to_lsp_range(&old,i..i),"message":"missing","data":42}),
            )
            .unwrap()
        }),
        Some(1),
    );
    let markers: Vec<fret_editor_lsp::OverviewMarker> = store.to_overview_markers(&old);
    assert_eq!(
        markers[0].severity,
        Some(ls_types::DiagnosticSeverity::ERROR)
    );
    assert_eq!(markers.iter().map(|m| m.line).collect::<Vec<_>>(), [0, 1]);
    let paint = store.to_decorations(&old, |_| Default::default());
    assert_eq!(
        paint.iter().map(|(a, b, _)| a..b).collect::<Vec<_>>(),
        [1..4, 6..10]
    );
    for i in [1, 10] {
        let d = store.diagnostics_at(i).next().unwrap();
        assert_eq!(d.range, i..i);
        assert_eq!(d.data, Some(json!(42)));
    }
    let mut new = old.clone();
    let c = ChangeSet::from_edits(10, [TextEdit::insert(0, "😀")]).unwrap();
    new.apply_change_set(&c).unwrap();
    store.remap(&old, &new, c.desc());
    assert_eq!(store.diagnostics_at(5).next().unwrap().range, 5..5);
    assert_eq!(store.diagnostics_at(14).count(), 1);
}
#[test]
fn framing_streams_and_recovers() {
    let m: JsonRpcMessage =
        from_value(json!({"jsonrpc":"2.0","method":"hello","id":"😀"})).unwrap();
    let mut b = vec![];
    encode_frame(&m, &mut b).unwrap();
    b[..14].make_ascii_lowercase();
    for split in 0..b.len() {
        let mut f = LspFramer::default();
        f.push_bytes(&b[..split]);
        assert!(f.next_message().unwrap().is_none());
        f.push_bytes(&b[split..]);
        f.push_bytes(&b);
        for _ in 0..2 {
            assert_eq!(f.next_message().unwrap().as_ref(), Some(&m));
        }
        assert!(f.next_message().unwrap().is_none());
    }
    let mut f = LspFramer::new(64, 128);
    for bad in [
        &format!("Content-Length: 129\r\n\r\n{}", "a".repeat(129)),
        "Content-Length: 1\r\nContent-Length: 1\r\n\r\n",
        "Content-Length: -1\r\n\r\n",
        "Content-Length: 2\r\n\r\n{}",
    ] {
        f.push_bytes(bad.as_bytes());
        assert!(f.next_message().is_err());
        f.push_bytes(&b);
        assert_eq!(f.next_message().unwrap().as_ref(), Some(&m));
    }
    f.push_bytes(&[b'x'; 64]);
    assert_eq!(f.next_message(), Err(LspFramingError::HeaderTooLarge));
    f.push_bytes(&[0; 256]);
    for _ in 0..4 {
        assert_eq!(f.next_message(), Err(LspFramingError::HeaderTooLarge));
    }
    f.push_bytes(b"Content-Length: 256\r\n\r\n");
    assert_eq!(f.next_message(), Err(LspFramingError::MessageTooLarge));
    let null = json!({"jsonrpc":"2.0","id":9,"result":null});
    assert_eq!(
        serde_json::to_value(from_value::<JsonRpcMessage>(null.clone()).unwrap()).unwrap(),
        null
    );
}

#[test]
fn near_limit_frames_are_chunk_invariant() {
    let m: JsonRpcMessage =
        from_value(json!({"jsonrpc":"2.0","method":"hello","params":["x".repeat(400)]})).unwrap();
    let mut wire = vec![];
    encode_frame(&m, &mut wire).unwrap();
    let body = serde_json::to_vec(&m).unwrap().len();
    let header = wire.len() - body;
    let wire = wire.repeat(3);
    for step in [1, header / 2, header + body / 2, wire.len()] {
        for bounded in [false, true] {
            let mut f = LspFramer::new(header, body);
            let mut count = 0;
            for mut chunk in wire.chunks(step) {
                while !chunk.is_empty() {
                    let n = if bounded {
                        f.feed(chunk).unwrap()
                    } else {
                        f.push_bytes(chunk);
                        chunk.len()
                    };
                    assert!(n > 0);
                    chunk = &chunk[n..];
                    while let Some(msg) = f.next_message().unwrap() {
                        assert_eq!(msg, m);
                        count += 1;
                    }
                }
            }
            assert_eq!(count, 3);
        }
    }
}
#[test]
fn remap_retires_covered_spans_and_preserves_native_points() {
    let old = Rope::from_text("a\rx\nb");
    for text in ["", "new"] {
        let mut store = DiagnosticStore::new();
        store.replace_lsp(
            &old,
            [2..3, 2..2, 4..5].map(|r| {
                from_value(json!({"range":byte_range_to_lsp_range(&old,r),"message":"issue"}))
                    .unwrap()
            }),
            None,
        );
        let c = ChangeSet::from_edits(5, [TextEdit::replace(2, 3, text)]).unwrap();
        let mut new = old.clone();
        new.apply_change_set(&c).unwrap();
        store.remap(&old, &new, c.desc());
        assert_eq!(store.entries().len(), 2);
        let point = &store.entries()[0];
        assert!(point.origin_zero_width && point.range.is_empty());
        assert!(new.is_valid_cursor_boundary(point.range.start));
        assert_eq!(store.entries()[1].range, 3 + text.len()..4 + text.len());
    }
}
#[test]
fn reversed_diagnostics_sweep_thousands_of_sections() {
    let old = Rope::from_text(&"ab".repeat(8192));
    let mut store = DiagnosticStore::new();
    store.replace((0..8192).rev().map(|i| {
        let mut e = DiagnosticEntry::default();
        e.range = 2 * i..2 * i + 1;
        e.origin_zero_width = false;
        e
    }));
    let c = ChangeSet::from_edits(
        old.len_bytes(),
        (0..8192).map(|i| TextEdit::insert(i * 2, "x")),
    )
    .unwrap();
    let mut new = old.clone();
    new.apply_change_set(&c).unwrap();
    store.remap(&old, &new, c.desc());
    assert_eq!(store.entries().len(), 8192);
    for (i, e) in store.entries().iter().rev().enumerate() {
        assert_eq!(e.range, 3 * i + 1..3 * i + 2);
    }
}

#[test]
fn arbitrary_chunks_preserve_interleaved_messages_and_exact_errors() {
    let m: JsonRpcMessage =
        from_value(json!({"jsonrpc":"2.0","method":"ok","params":["abc"]})).unwrap();
    let mut wire = Vec::new();
    encode_frame(&m, &mut wire).unwrap();
    wire.extend_from_slice(&[b'x'; 64]);
    wire.extend_from_slice(b"Content-Length: 129\r\n\r\n");
    wire.extend_from_slice(&[b'x'; 129]);
    wire.extend_from_slice(b"Content-Length: 2\r\n\r\n{}Bad\r\n\r\nContent-Length: -2\r\n\r\n");
    encode_frame(&m, &mut wire).unwrap();
    let wire = wire.repeat(512);
    let decode = |step| {
        let mut f = LspFramer::new(64, 128);
        let mut result = Vec::new();
        for chunk in wire.chunks(step) {
            f.push_bytes(chunk);
            loop {
                match f.next_message() {
                    Ok(None) => break,
                    Ok(Some(m)) => result.push(Ok(m)),
                    Err(e) => result.push(Err(e)),
                }
            }
        }
        result
    };
    let reference = decode(1);
    use LspFramingError::*;
    assert_eq!(reference.len(), 512 * 7);
    assert!(
        matches!(&reference[..7],[Ok(a),Err(HeaderTooLarge),Err(MessageTooLarge),Err(InvalidJson(_)),Err(InvalidHeader),Err(InvalidContentLength),Ok(b)] if *a==m && *b==m)
    );
    for step in [9, 45, 4096, wire.len()] {
        assert_eq!(decode(step), reference);
    }
}

#[test]
fn oversized_body_is_discarded_exactly_even_when_it_contains_frames() {
    let response: JsonRpcMessage =
        from_value(json!({"jsonrpc":"2.0","id":7,"result":"ok"})).unwrap();
    let fake: JsonRpcMessage = from_value(json!({"jsonrpc":"2.0","id":8,"result":null})).unwrap();
    let mut wire = b"Content-Length: 4096\r\n\r\n".to_vec();
    let end = wire.len() + 4096;
    encode_frame(&fake, &mut wire).unwrap();
    wire.resize(end, b'x');
    encode_frame(&response, &mut wire).unwrap();
    for step in [1, 9, 48, 300, end - 3, wire.len()] {
        for bounded in [true, false] {
            let mut f = LspFramer::new(64, 128);
            let mut received = Vec::new();
            for mut chunk in wire.chunks(step) {
                while !chunk.is_empty() {
                    let n = if bounded {
                        f.feed(chunk).unwrap()
                    } else {
                        f.push_bytes(chunk);
                        chunk.len()
                    };
                    assert!(n > 0);
                    chunk = &chunk[n..];
                    while let Some(event) = f.next_message().transpose() {
                        received.push(event);
                    }
                }
            }
            assert_eq!(
                received,
                [Err(LspFramingError::MessageTooLarge), Ok(response.clone())]
            );
        }
    }
}

#[cfg(feature = "editor-view")]
#[test]
fn hover_crlf_and_unknown_diagnostic_severity_use_editor_defaults() {
    let hover = from_value(json!({"contents":"title\r\nbody\r\nnext"})).unwrap();
    let card = hover_card(&hover);
    assert_eq!(card.title.as_str(), "title");
    assert_eq!(card.documentation.as_str(), "body\r\nnext");
    let rope = Rope::from_text("foo");
    let mut store = DiagnosticStore::new();
    store.replace_lsp(
        &rope,
        [from_value(
            json!({"range":byte_range_to_lsp_range(&rope,0..2),"message":"unknown","severity":99}),
        )
        .unwrap()],
        None,
    );
    assert_eq!(
        store.to_editor_overview_markers(&rope)[0].severity,
        editor::DiagnosticSeverity::Error
    );
}
