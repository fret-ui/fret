use super::*;
use unicode_segmentation::UnicodeSegmentation;
#[test]
fn native_offsets_are_bijective_only_at_editable_boundaries() {
    let mut blocks = vec![
        para(""),
        quote(
            "a\u{301}",
            vec![
                para(""),
                code("\r\n🙂אב"),
                Block::table(vec![vec!["👨‍👩‍👧", ""], vec!["漢", "b"]]),
            ],
        ),
        Block::new(BlockKind::Divider, ""),
        Block::new(
            BlockKind::CustomHostBlock {
                kind: "x".into(),
                payload: vec![],
            },
            "",
        ),
        Block::new(BlockKind::Toggle { collapsed: true }, "🌱")
            .with_children(vec![para("invisible")]),
    ];
    blocks.extend((0..80).map(|i| para(if i % 2 == 0 { "" } else { "a🌱b" })));
    let d = doc(blocks);
    let s = d.state();
    let projection = s.native_text();
    let mut bytes = std::collections::BTreeMap::new();
    let mut units = std::collections::BTreeMap::new();
    let mut prefix = String::new();
    for i in 0..s.editable_count() {
        let n = s.editable_at(i).unwrap();
        if i != 0 {
            prefix.push('\n')
        }
        let text = if n.kind().atomic() {
            OBJECT.to_string()
        } else {
            n.text()
        };
        for byte in text.grapheme_indices(true).map(|x| x.0).chain([text.len()]) {
            let p = point(
                n.id(),
                if n.kind().atomic() {
                    usize::from(byte > 0)
                } else {
                    byte
                },
            );
            let b = (prefix.len() + byte) as u64;
            let u = (prefix.encode_utf16().count() + text[..byte].encode_utf16().count()) as u64;
            assert_eq!(projection.offsets(p), Ok((b, u)));
            assert!(bytes.insert(b, p).is_none());
            assert!(units.insert(u, p).is_none());
        }
        prefix.push_str(&text);
    }
    for byte in 0..=s.native_utf8_len() + 1 {
        assert_eq!(
            projection.point_at_utf8(byte),
            bytes.get(&byte).copied().ok_or(DocError::InvalidBoundary),
            "byte {byte}"
        )
    }
    for unit in 0..=s.native_utf16_len() + 1 {
        assert_eq!(
            projection.point_at_utf16(unit),
            units.get(&unit).copied().ok_or(DocError::InvalidBoundary),
            "unit {unit}"
        )
    }
}
#[test]
fn rope_and_sentinel_boundaries() {
    let mut rich = para("");
    rich.content = InlineContent::from_parts(
        "\u{fffc}\u{301}",
        vec![(0, InlineObject::default())],
        vec![],
    )
    .unwrap();
    let text = "🌱".repeat(5000);
    let d = doc(vec![rich, para(&text), code(&text)]);
    let p = d.state().native_text();
    assert_eq!(p.point_at_utf8(3), Ok(point(root(&d, 0), 3)));
    for i in [1, 2] {
        let id = root(&d, i);
        for byte in [0, 4, 8192, 16384, 20000] {
            let expected = point(id, byte);
            let (b, u) = p.offsets(expected).unwrap();
            assert_eq!(p.point_at_utf8(b), Ok(expected));
            assert_eq!(p.point_at_utf16(u), Ok(expected));
            if byte > 0 {
                assert_eq!(p.point_at_utf16(u - 1), Err(DocError::InvalidBoundary));
                assert_eq!(p.point_at_utf8(b - 1), Err(DocError::InvalidBoundary));
            }
        }
    }
}
