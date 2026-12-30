use super::*;
#[test]
fn exclusive_families_split_and_restore() {
    let mut d = doc(vec![para("abcdef")]);
    let id = root(&d, 0);
    let span = |range, mark| MarkSpan::new(range, mark);
    let red = MarkKind::TextColor(1);
    let blue = MarkKind::TextColor(2);
    let original = span(0..6, red.clone());
    d.apply(Step::AddMark(id, original.clone())).unwrap();
    d.apply(Step::AddMark(id, span(1..4, blue.clone())))
        .unwrap();
    let marks = |d: &RichDocument| {
        d.state()
            .block_by_id(id)
            .unwrap()
            .inline()
            .unwrap()
            .marks()
            .spans()
            .to_vec()
    };
    assert_eq!(
        marks(&d),
        [span(0..1, red.clone()), span(1..4, blue), span(4..6, red)]
    );
    d.undo().unwrap();
    assert_eq!(marks(&d), [original]);
    assert!(!MarkKind::Underline.is_metric_affecting());
    assert!(MarkKind::Bold.is_metric_affecting());
}
#[test]
fn relative_objects_and_sanitization() {
    let s = OBJECT.to_string().repeat(256);
    let mut block = para("");
    block.content = InlineContent::from_parts(
        &s,
        (0..256).map(|i| (i * 3, InlineObject::default())).collect(),
        vec![],
    )
    .unwrap();
    let mut d = doc(vec![block]);
    let old = d.snapshot();
    let id = root(&d, 0);
    d.apply(Step::text(id, 0..0, "α")).unwrap();
    let entries = |s: &DocState| {
        s.block_by_id(id)
            .unwrap()
            .inline()
            .unwrap()
            .objects()
            .entries()
    };
    for (i, (p, _)) in entries(d.state()).iter().enumerate() {
        assert_eq!(*p, i * 3 + 2)
    }
    assert_eq!(entries(&old)[255].0, 765);
    d.apply(Step::text(id, 5..8, "")).unwrap();
    assert_eq!(entries(d.state()).len(), 255);
    d.undo().unwrap();
    assert_eq!(entries(d.state()).len(), 256);
    let (clean, map) = sanitize_paste("a\u{fffc}b");
    assert_eq!(clean, "a�b");
    assert_eq!(map, [0, 1, 2, 3, 4, 5]);
    assert!(InlineContent::from_parts(&s, vec![], vec![]).is_err())
}
#[test]
fn grapheme_crlf_and_trusted_undo() {
    for b in [para("a\u{301}\r\nx"), code("a\u{301}\r\nx")] {
        let mut d = doc(vec![b]);
        let id = root(&d, 0);
        for offset in [1, 4] {
            let p = point(id, offset);
            assert_eq!(
                d.replace_selection(DocSelection::Text(p, p), DocSlice::text("!"))
                    .unwrap_err(),
                DocError::InvalidBoundary
            )
        }
    }
    for s in ["\rX\n", "eX\u{301}"] {
        let mut d = doc(vec![para(s)]);
        let id = root(&d, 0);
        let result = d.apply(Step::text(id, 1..2, ""));
        if s.starts_with('e') {
            assert!(result.is_err())
        } else {
            result.unwrap();
            assert_eq!(txt(&d), "\r\n");
            d.undo().unwrap();
            assert_eq!(txt(&d), s)
        }
    }
}
#[test]
fn rope_hysteresis() {
    let mut d = doc(vec![para(&"x".repeat(16384))]);
    let id = root(&d, 0);
    let rope = |d: &RichDocument| {
        matches!(
            d.state()
                .block_by_id(id)
                .unwrap()
                .inline()
                .unwrap()
                .storage(),
            BlockText::Rope(_)
        )
    };
    assert!(!rope(&d));
    d.apply(Step::text(id, 0..0, "x")).unwrap();
    assert!(rope(&d));
    d.apply(Step::text(id, 8192..16385, "")).unwrap();
    assert!(rope(&d));
    d.apply(Step::text(id, 0..1, "")).unwrap();
    assert!(!rope(&d))
}
#[cfg(feature = "serde")]
#[test]
fn clipboard_roundtrip_and_limits() {
    let s = DocSlice::Blocks(vec![table(), code("🦀")]);
    let bytes = s.encode().unwrap();
    let limits = DecodeLimits::default();
    assert_eq!(
        DocSlice::decode(&bytes, limits).unwrap().encode().unwrap(),
        bytes
    );
    for i in 0..3 {
        let mut l = limits;
        match i {
            0 => l.max_depth = 2,
            1 => l.max_blocks = 4,
            _ => l.max_bytes = bytes.len() - 1,
        }
        assert!(DocSlice::decode(&bytes, l).is_err())
    }
    let j = String::from_utf8(bytes).unwrap();
    for bad in [
        "{".into(),
        j.replace("\"version\":1", "\"version\":2"),
        j.replace("TableCell", "TableRow"),
        j.replace("ab", "\u{fffc}"),
        j.replace("\"children\":1", "\"children\":999999999"),
    ] {
        assert!(DocSlice::decode(bad.as_bytes(), limits).is_err(), "{bad}")
    }
}

#[test]
fn join_and_split_keep_objects_and_coalesced_marks_invertible() {
    let mut left = para("");
    let mut right = para("");
    let object = InlineObject::default();
    left.content = InlineContent::from_parts(
        "a\u{fffc}",
        vec![(1, object.clone())],
        vec![MarkSpan::new(0..4, MarkKind::Bold)],
    )
    .unwrap();
    right.content = InlineContent::from_parts(
        "\u{fffc}b",
        vec![(0, object.clone())],
        vec![MarkSpan::new(0..4, MarkKind::Bold)],
    )
    .unwrap();
    let mut d = doc(vec![left, right]);
    let a = root(&d, 0);
    let b = root(&d, 1);
    let join = d.apply(Step::JoinBlock(a, b)).unwrap();
    let joined = join.state().block_by_id(a).unwrap().inline().unwrap();
    assert_eq!(
        joined.objects().entries(),
        [(1, object.clone()), (4, object.clone())]
    );
    assert_eq!(
        joined.marks().spans(),
        [MarkSpan::new(0..8, MarkKind::Bold)]
    );
    d.apply(Step::SplitBlock(a, 4, 0)).unwrap();
    let verify = |d: &RichDocument| {
        for (i, pos) in [(0, 1), (1, 0)] {
            let c = d.state().block_by_id(root(d, i)).unwrap().inline().unwrap();
            assert_eq!(c.objects().entries(), [(pos, object.clone())]);
            assert_eq!(c.marks().spans(), [MarkSpan::new(0..4, MarkKind::Bold)])
        }
    };
    verify(&d);
    d.undo().unwrap();
    d.undo().unwrap();
    verify(&d);
    assert_eq!(root(&d, 1), b);
}
