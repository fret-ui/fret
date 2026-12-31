use ParentId::{Block as Owner, Root};
use fret_rich_doc::*;
use std::{num::NonZeroU64, sync::Arc};
mod history;
mod inline;
mod interchange;
mod projection;
mod selection;
#[cfg(feature = "stream")]
mod stream;
mod table;
fn doc(blocks: Vec<Block>) -> RichDocument {
    RichDocument::new(
        DocumentId(NonZeroU64::MIN),
        DocumentSchema::default(),
        blocks,
    )
    .unwrap()
}
fn para(text: &str) -> Block {
    Block::new(BlockKind::Paragraph, text)
}
fn code(text: &str) -> Block {
    Block::new(
        BlockKind::CodeBlock {
            language: "rs".into(),
        },
        text,
    )
}
fn quote(text: &str, children: Vec<Block>) -> Block {
    Block::new(BlockKind::Quote, text).with_children(children)
}
fn root(d: &RichDocument, i: usize) -> RichBlockId {
    d.state().child(Root, i).unwrap()
}
fn txt(d: &RichDocument) -> String {
    d.state().native_text().to_string()
}
fn point(id: RichBlockId, n: usize) -> DocPoint {
    DocPoint::new(id, n)
}
fn cell(d: &RichDocument, t: usize, col: usize) -> RichBlockId {
    let row = d.state().child(Owner(root(d, t)), 0).unwrap();
    d.state().child(Owner(row), col).unwrap()
}
fn table() -> Block {
    Block::table(vec![vec!["ab", "cd"]])
}
fn nest(mut blocks: Vec<Block>, levels: usize) -> Vec<Block> {
    for _ in 0..levels {
        blocks = vec![quote("", blocks)]
    }
    blocks
}
#[test]
fn snapshots_survive_boundary_join_split() {
    let mut d = doc(vec![
        quote("a", vec![para("x"); 32]),
        quote("b", vec![para("y"); 32]),
    ]);
    let a = root(&d, 0);
    let b = root(&d, 1);
    let before = d.snapshot();
    let joined = d.apply(Step::JoinBlock(a, b)).unwrap();
    let split = d.apply(Step::SplitBlock(a, 1, 32)).unwrap();
    let c = root(&d, 1);
    assert_ne!(b, c);
    for s in [joined.state(), split.state()] {
        assert!(s.stats().block_loc_writes <= 32, "{:?}", s.stats())
    }
    for i in 0..64 {
        let child = before
            .child(Owner(if i < 32 { a } else { b }), i % 32)
            .unwrap();
        for (s, p, index) in [
            (&before, if i < 32 { a } else { b }, i % 32),
            (joined.state(), a, i),
            (split.state(), if i < 32 { a } else { c }, i % 32),
        ] {
            assert_eq!(s.parent_of(child), Ok(Owner(p)));
            assert_eq!(s.sibling_index(child), Ok(index));
            let rank = s.structural_rank(child).unwrap();
            assert_eq!(s.block_at_rank(rank), Some(child));
            assert_eq!(s.row_at_visible_index(rank), Some(child))
        }
    }
    d.undo().unwrap();
    d.undo().unwrap();
    assert_eq!(root(&d, 1), b);
    d.redo().unwrap();
    d.redo().unwrap();
    assert_eq!(root(&d, 1), c);
}
#[test]
fn join_retains_both_boundary_records() {
    for (l, r) in [(0, 0), (1, 0), (0, 1), (2, 3)] {
        let mut left = quote("foo", vec![para("left"); l]);
        left.attrs.insert("key".into(), "first".into());
        let mut right = Block::new(BlockKind::Toggle { collapsed: true }, "bar")
            .with_children(vec![para("right"); r]);
        right.attrs.insert("key".into(), "second".into());
        let mut d = doc(vec![left, right]);
        let old = txt(&d);
        let a = root(&d, 0);
        let b = root(&d, 1);
        let c = d.apply(Step::JoinBlock(a, b)).unwrap();
        let j = &c.inverse().joins()[0];
        assert_eq!(j.cuts(), (3, l));
        assert_eq!(j.absorbed().id(), b);
        assert_eq!(j.absorbed().attrs()["key"], "second");
        assert!(d.undo().unwrap());
        assert_eq!(txt(&d), old);
        assert_eq!(root(&d, 1), b);
        assert_eq!(d.state().block_by_id(a).unwrap().attrs()["key"], "first");
        assert!(d.redo().unwrap());
        assert_eq!(d.state().block_by_id(a).unwrap().child_count(), l + r)
    }
}
#[test]
fn checked_depth_and_atomic_rejection() {
    for (height, count) in [(0, 1), (1, 1), (1, 3)] {
        let leaf = nest(vec![para("x")], height).pop().unwrap();
        let mut blocks = nest(vec![leaf.clone(); count], 15 - height);
        blocks.push(leaf);
        let mut d = doc(blocks);
        let parent = d.state().block_at_rank(14 - height as u64).unwrap();
        let id = root(&d, 1);
        let before = d.snapshot();
        for step in [
            Step::WrapInContainer(Owner(parent), 0..count, BlockKind::Quote),
            Step::MoveSubtree(
                id,
                Owner(d.state().block_at_rank(15 - height as u64).unwrap()),
                0,
            ),
        ] {
            assert_eq!(d.apply(step).unwrap_err(), DocError::Depth);
            assert!(Arc::ptr_eq(&before, &d.snapshot()))
        }
        d.apply(Step::MoveSubtree(id, Owner(parent), count))
            .unwrap();
        assert_eq!(
            d.state().block_by_id(root(&d, 0)).unwrap().subtree_height(),
            15
        );
    }
}
#[test]
fn three_orders_and_native_prefixes() {
    let grid = Block::table(vec![vec![
        "אב", "🌱", "", "a", "b", "c", "d", "e", "f", "g",
    ]]);
    let collapsed = Block::new(BlockKind::Toggle { collapsed: true }, "title")
        .with_children(vec![para("hidden")]);
    let d = doc(vec![collapsed, grid, Block::new(BlockKind::Divider, "")]);
    let s = d.state();
    let hidden = s.child(Owner(root(&d, 0)), 0).unwrap();
    assert_eq!(
        s.visible_row_of(hidden),
        Ok(VisibleRowLoc::HiddenInCollapsed)
    );
    assert_eq!(s.visible_row_count(), 3);
    assert_eq!(s.total_blocks(), 15);
    assert_eq!(
        s.visible_row_of(root(&d, 1)),
        Ok(VisibleRowLoc::ZeroRowShell {
            first_row: 1,
            row_count: 1
        })
    );
    assert_eq!(
        s.visible_row_of(cell(&d, 1, 9)),
        Ok(VisibleRowLoc::OwnedByRow { row: 1, col: 9 })
    );
    assert_eq!(
        s.native_text().offsets(point(cell(&d, 1, 1), 4)),
        Ok((15, 11))
    );
    let text = txt(&d);
    assert_eq!(s.native_utf8_len(), text.len() as u64);
    assert_eq!(s.native_utf16_len(), text.encode_utf16().count() as u64);
    assert_eq!(
        s.native_text().offsets(point(root(&d, 2), 1)),
        Ok((s.native_utf8_len(), s.native_utf16_len()))
    );
}
#[test]
fn traversal_and_mutation_fit_one_mib_stack() {
    let run = || {
        let mut d = doc(nest(
            vec![
                quote("a", vec![para("a"); 5000]),
                quote("b", vec![para("b"); 5000]),
            ],
            14,
        ));
        let a = d.state().block_at_rank(14).unwrap();
        let b = d.state().block_at_rank(5015).unwrap();
        let last = d.state().block_at_rank(10015).unwrap();
        let before = d.snapshot();
        for step in [Step::JoinBlock(a, b), Step::SplitBlock(a, 1, 4873)] {
            let c = d.apply(step).unwrap();
            let stats = c.state().stats();
            assert!(
                stats.pages < 100 && stats.block_loc_writes < 128,
                "{stats:?}"
            );
            assert_eq!(
                d.state()
                    .row_at_visible_index(d.state().visible_row_count() - 1),
                Some(last)
            );
            assert_eq!(
                d.state().structural_rank(last).unwrap() + 1,
                d.state().total_blocks()
            );
        }
        assert_eq!(before.parent_of(last), Ok(Owner(b)));
        d.apply(Step::text(last, 0..0, "✅")).unwrap();
        assert_eq!(d.state().stats().block_loc_writes, 0);
        d.undo().unwrap();
        d.redo().unwrap();
        let mut wide = doc(vec![para("x"); 10000]);
        let original = wide.snapshot();
        wide.apply(Step::WrapInContainer(Root, 17..9983, BlockKind::Quote))
            .unwrap();
        assert!(wide.state().stats().pages < 100);
        wide.apply(Step::UnwrapContainer(root(&wide, 17))).unwrap();
        assert!(wide.state().stats().pages < 100);
        for i in (0..10000).step_by(31) {
            let id = root(&wide, i);
            assert_eq!(original.child(Root, i), Some(id));
            assert_eq!(wide.state().sibling_index(id), Ok(i))
        }
    };
    #[cfg(target_arch = "wasm32")]
    run();
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap()
}
#[test]
fn typed_list_attributes_are_checked_and_reversible() {
    let mut d = doc(vec![Block::new(
        BlockKind::TaskListItem { checked: false },
        "task",
    )]);
    let id = root(&d, 0);
    d.apply(Step::ConvertBlock(
        id,
        BlockKind::TaskListItem { checked: true },
    ))
    .unwrap();
    assert_eq!(
        d.state().block_by_id(id).unwrap().kind(),
        &BlockKind::TaskListItem { checked: true }
    );
    d.undo().unwrap();
    assert_eq!(
        d.state().block_by_id(id).unwrap().kind(),
        &BlockKind::TaskListItem { checked: false }
    );
    let invalid = BlockKind::OrderedListItem { start: 0 };
    for step in [
        Step::ConvertBlock(id, invalid.clone()),
        Step::insert(Root, 0, Block::new(invalid, "bad")),
    ] {
        assert_eq!(d.apply(step).unwrap_err(), DocError::Schema)
    }
}
#[cfg(feature = "serde")]
#[test]
fn typed_lists_roundtrip() {
    let slice = DocSlice::Blocks(vec![
        Block::new(BlockKind::OrderedListItem { start: 42 }, "a"),
        Block::new(BlockKind::TaskListItem { checked: true }, "b"),
    ]);
    let bytes = slice.encode().unwrap();
    let decoded = DocSlice::decode(&bytes, DecodeLimits::default()).unwrap();
    assert_eq!(decoded.encode().unwrap(), bytes);
    let invalid = String::from_utf8(bytes).unwrap().replace("42", "0");
    assert!(DocSlice::decode(invalid.as_bytes(), DecodeLimits::default()).is_err())
}

#[test]
fn preflight_and_public_steps_share_body_and_grid_rules() {
    let mut d = doc(vec![
        table(),
        para("text"),
        Block::new(BlockKind::Divider, ""),
        code("a"),
    ]);
    for (i, kind) in [
        (0, BlockKind::Quote),
        (1, table().kind),
        (2, BlockKind::Paragraph),
        (1, BlockKind::Divider),
    ] {
        let id = root(&d, i);
        assert_eq!(
            d.state().check_placement(id, Root, &kind),
            Err(DocError::Schema)
        );
        assert_eq!(
            d.state().check_conversion(id, &kind, false),
            Err(DocError::Schema)
        );
        assert_eq!(
            d.apply(Step::ConvertBlock(id, kind)).unwrap_err(),
            DocError::Schema
        );
    }
    assert!(
        d.state()
            .check_conversion(root(&d, 1), &BlockKind::Divider, true)
            .is_ok()
    );
    let id = root(&d, 3);
    let c = ChangeSet::from_edits(1, [TextEdit::insert(1, "\u{fffc}")]).unwrap();
    assert_eq!(
        d.apply(Step::ReplaceCodeText(id, c)).unwrap_err(),
        DocError::Schema
    );
    assert_eq!(d.state().export_blocks()[3], code("a"));
}
