use super::*;
fn drag(
    blocks: Vec<Block>,
    start: impl Fn(&RichDocument) -> RichBlockId,
    end: impl Fn(&RichDocument) -> RichBlockId,
    expected: &str,
) {
    for backwards in [false, true] {
        let mut d = doc(blocks.clone());
        let old = txt(&d);
        let a = point(start(&d), 1);
        let b = point(end(&d), 1);
        let selection = if backwards {
            DocSelection::Text(b, a)
        } else {
            DocSelection::Text(a, b)
        };
        let c = d
            .replace_selection(selection.clone(), DocSlice::text("X"))
            .unwrap();
        assert_eq!(txt(&d), expected);
        assert_eq!(c.caret(), Some(point(a.block(), 2)));
        assert_eq!(d.history().undo_len(), 1);
        d.undo().unwrap();
        assert_eq!(txt(&d), old);
        assert_eq!(d.selection(), Some(&selection));
        d.redo().unwrap();
        assert_eq!(txt(&d), expected)
    }
}
#[test]
fn independent_grid_intersections() {
    drag(vec![table()], |d| cell(d, 0, 0), |d| cell(d, 0, 1), "aX\nd");
    drag(
        vec![para("12"), table()],
        |d| root(d, 0),
        |d| cell(d, 1, 1),
        "1X\n\nd",
    );
    drag(
        vec![table(), para("12")],
        |d| cell(d, 0, 0),
        |d| root(d, 1),
        "aX\n\n2",
    );
    drag(
        vec![table(), para("gone"), table()],
        |d| cell(d, 0, 0),
        |d| cell(d, 2, 1),
        "aX\n\n\nd",
    );
    drag(
        vec![para("ab"), table(), para("yz")],
        |d| root(d, 0),
        |d| root(d, 2),
        "aXz",
    );
    drag(
        vec![
            Block::new(BlockKind::Heading { level: 2 }, "ab"),
            code("yz"),
        ],
        |d| root(d, 0),
        |d| root(d, 1),
        "aX\nz",
    );
}
#[test]
fn grid_rejection_preserves_state() {
    let mut d = doc(vec![table()]);
    let a = cell(&d, 0, 0);
    let b = cell(&d, 0, 1);
    let old = d.snapshot();
    assert!(
        d.replace_selection(
            DocSelection::Text(point(a, 1), point(b, 1)),
            DocSlice::Blocks(vec![para("x")])
        )
        .is_err()
    );
    for step in [
        Step::JoinBlock(a, b),
        Step::SplitBlock(a, 1, 0),
        Step::MoveSubtree(a, Root, 0),
        Step::DeleteBlock(b),
        Step::TableStructurePatch(
            root(&d, 0),
            TableMutation::ReplaceGrid(Box::new(Block::table(vec![vec!["a"], vec![]]))),
        ),
    ] {
        assert_eq!(d.apply(step).unwrap_err(), DocError::Schema);
        assert!(Arc::ptr_eq(&old, &d.snapshot()))
    }
}
#[test]
fn atomic_gaps_and_coverage() {
    for (a, b, expected) in [(0, 0, "X\n\u{fffc}"), (1, 1, "\u{fffc}\nX"), (0, 1, "X")] {
        let mut d = doc(vec![Block::new(BlockKind::Divider, "")]);
        let id = root(&d, 0);
        d.replace_selection(
            DocSelection::Text(point(id, a), point(id, b)),
            DocSlice::text("X"),
        )
        .unwrap();
        assert_eq!(txt(&d), expected);
        d.undo().unwrap();
        assert_eq!(root(&d, 0), id)
    }
}
#[test]
fn structured_paste_and_maximal_block_deletion() {
    let mut d = doc(vec![para("ab")]);
    let p = point(root(&d, 0), 1);
    let c = d
        .replace_selection(DocSelection::Text(p, p), DocSlice::Blocks(vec![table()]))
        .unwrap();
    assert_eq!(txt(&d), "a\nab\ncd\nb");
    assert_eq!(c.caret(), Some(point(cell(&d, 1, 1), 2)));
    let ids = vec![
        root(&d, 2),
        root(&d, 0),
        cell(&d, 1, 0),
        root(&d, 1),
        root(&d, 2),
    ];
    d.replace_selection(DocSelection::Blocks(ids.clone()), DocSlice::text(""))
        .unwrap();
    assert_eq!(txt(&d), "");
    let fresh = root(&d, 0);
    assert!(!ids.contains(&fresh));
    d.undo().unwrap();
    assert_eq!(txt(&d), "a\nab\ncd\nb");
    d.redo().unwrap();
    assert_eq!(root(&d, 0), fresh);
}
#[test]
fn hidden_grid_deletion_maps_to_visible_header() {
    let mut d = doc(vec![
        Block::new(BlockKind::Toggle { collapsed: true }, "head")
            .with_children(vec![para("x"), table()]),
    ]);
    let header = root(&d, 0);
    let id = d.state().child(Owner(header), 0).unwrap();
    let c = d.apply(Step::DeleteBlock(id)).unwrap();
    assert_eq!(
        c.mapping().map(point(id, 0), MapAssoc::After).point(),
        point(header, 4)
    );
    assert_eq!(txt(&d), "head");
}
#[test]
fn empty_structured_slice_deletes_in_place() {
    for b in [para("abcd"), code("abcd"), table()] {
        let mut d = doc(vec![b]);
        let id = d.state().editable_at(0).unwrap().id();
        let count = d.state().total_blocks();
        d.replace_selection(
            DocSelection::Text(point(id, 0), point(id, 1)),
            DocSlice::Blocks(vec![]),
        )
        .unwrap();
        assert_eq!(d.state().total_blocks(), count);
        assert!(d.state().block_by_id(id).unwrap().text().starts_with('b'));
    }
}
#[test]
fn structured_paste_into_ancestor_precedes_retained_child() {
    let mut d = doc(vec![
        quote("ab", vec![para("gone"), quote("cd", vec![para("ef")])]),
        para("g"),
    ]);
    let a = root(&d, 0);
    let b = d.state().block_at_rank(3).unwrap();
    let selection = DocSelection::Text(point(a, 1), point(b, 1));
    let c = d
        .replace_selection(selection, DocSlice::Blocks(vec![para("X"), para("Y")]))
        .unwrap();
    assert_eq!(txt(&d), "a\nX\nY\n\nf\ng");
    assert_eq!(
        d.state().parent_of(c.caret().unwrap().block()),
        Ok(Owner(a))
    );
    d.undo().unwrap();
    assert_eq!(txt(&d), "ab\ngone\ncd\nef\ng");
}

#[test]
fn folded_header_keeps_hidden_children_unless_fully_enclosed() {
    for hidden in [para("secret"), Block::table(vec![vec!["secret"]])] {
        for backwards in [false, true] {
            for enclosed in [false, true] {
                let folded = Block::new(BlockKind::Toggle { collapsed: true }, "h")
                    .with_children(vec![hidden.clone()]);
                let mut d = doc(vec![para("a"), folded, para("x")]);
                let header = root(&d, 1);
                let secret = d
                    .state()
                    .block_at_rank(d.state().total_blocks() - 2)
                    .unwrap();
                let a = point(if enclosed { root(&d, 0) } else { header }, 1);
                let b = point(root(&d, 2), 0);
                let selection = if backwards {
                    DocSelection::Text(b, a)
                } else {
                    DocSelection::Text(a, b)
                };
                d.replace_selection(selection.clone(), DocSlice::text(""))
                    .unwrap();
                for redo in [false, true] {
                    if redo {
                        assert!(d.redo().unwrap());
                    }
                    if enclosed {
                        assert_eq!(txt(&d), "ax");
                        assert!(d.state().block_by_id(secret).is_err());
                        assert!(d.state().block_by_id(header).is_err());
                    } else {
                        assert_eq!(txt(&d), "a\nhx");
                        assert_eq!(d.state().block_by_id(secret).unwrap().text(), "secret");
                        assert_eq!(
                            d.state().visible_row_of(secret),
                            Ok(VisibleRowLoc::HiddenInCollapsed)
                        );
                    }
                    assert!(d.undo().unwrap());
                    assert_eq!(d.selection(), Some(&selection));
                    assert_eq!(txt(&d), "a\nh\nx");
                    assert_eq!(d.state().block_by_id(secret).unwrap().text(), "secret");
                }
            }
        }
    }
}
#[test]
fn header_paste_moves_children_to_suffix() {
    for kind in [
        BlockKind::Quote,
        BlockKind::Toggle { collapsed: false },
        BlockKind::BulletListItem,
        BlockKind::OrderedListItem { start: 2 },
        BlockKind::TaskListItem { checked: true },
    ] {
        let mut d = doc(vec![
            Block::new(kind.clone(), "ab").with_children(vec![para("C")]),
        ]);
        let id = root(&d, 0);
        let child = d.state().child(Owner(id), 0).unwrap();
        let p = point(id, 1);
        d.replace_selection(DocSelection::Text(p, p), DocSlice::Blocks(vec![para("X")]))
            .unwrap();
        let suffix = root(&d, 2);
        assert_eq!(txt(&d), "a\nX\nb\nC");
        assert_eq!(d.state().child_count(Owner(id)), Ok(0));
        assert_eq!(d.state().parent_of(child), Ok(Owner(suffix)));
        assert_eq!(d.state().block_by_id(suffix).unwrap().kind(), &kind);
        d.undo().unwrap();
        assert_eq!(d.state().parent_of(child), Ok(Owner(id)));
        d.redo().unwrap();
        assert_eq!(d.state().parent_of(child), Ok(Owner(suffix)));
    }
}
#[test]
fn empty_block_slice_obeys_each_table_wall() {
    for backwards in [false, true] {
        for (end_index, expected) in [
            (1, "a\nd\nxy\nab\ncd"),
            (2, "a\n\ny\nab\ncd"),
            (4, "a\n\n\nd"),
        ] {
            let mut d = doc(vec![table(), para("xy"), table()]);
            let a = point(cell(&d, 0, 0), 1);
            let b = point(d.state().editable_at(end_index).unwrap().id(), 1);
            let sel = if backwards {
                DocSelection::Text(b, a)
            } else {
                DocSelection::Text(a, b)
            };
            let empty = replace_selection(&d.snapshot(), &sel, DocSlice::text("")).unwrap();
            let commit = d.replace_selection(sel, DocSlice::Blocks(vec![])).unwrap();
            assert_eq!(txt(&d), expected);
            assert_eq!(commit.caret(), empty.caret());
            assert_eq!(empty.state().native_text().to_string(), expected);
            assert_eq!(empty.state().total_blocks(), d.state().total_blocks());
            assert!(d.undo().unwrap());
            assert_eq!(txt(&d), "ab\ncd\nxy\nab\ncd");
        }
    }
}
fn check_landing(mut d: RichDocument, start: DocPoint, end: DocPoint, insert: &str, floor: usize) {
    let old = txt(&d);
    let c = d
        .replace_selection(DocSelection::Text(start, end), DocSlice::text(insert))
        .unwrap();
    let p = point(start.block(), floor);
    let landing = DocSelection::Text(p, p);
    assert_eq!(c.caret(), Some(p));
    assert_eq!(d.selection(), Some(&landing));
    assert!(d.state().native_text().offsets(p).is_ok());
    let changed = txt(&d);
    d.replace_selection(landing.clone(), DocSlice::text("!"))
        .unwrap();
    let typed = txt(&d);
    assert!(typed[floor..].starts_with('!'));
    assert!(d.undo().unwrap());
    assert_eq!(txt(&d), changed);
    assert_eq!(d.selection(), Some(&landing));
    assert!(d.undo().unwrap());
    assert_eq!(txt(&d), old);
    assert!(d.redo().unwrap());
    assert_eq!(d.selection(), Some(&landing));
    assert!(d.redo().unwrap());
    assert_eq!(txt(&d), typed);
}
#[test]
fn replacement_lands_on_a_visible_grapheme() {
    for build in [para, code] {
        for prefix in [String::new(), "a".repeat(17000)] {
            let d = doc(vec![build(&format!("{prefix}\rX\n"))]);
            let id = root(&d, 0);
            let n = prefix.len();
            check_landing(d, point(id, n + 1), point(id, n + 2), "", n);
        }
        for (a, b) in [("\r", "\n"), ("e", "\u{301}"), ("👩\u{200d}", "💻")] {
            let d = doc(vec![build(a), build(b)]);
            let start = point(root(&d, 0), a.len());
            let end = point(root(&d, 1), 0);
            check_landing(d, start, end, "", 0);
        }
        let mut d = doc(vec![build("eX\u{301}")]);
        let id = root(&d, 0);
        // X and the following accent are already one public grapheme.
        assert_eq!(
            d.replace_selection(
                DocSelection::Text(point(id, 1), point(id, 2)),
                DocSlice::text("")
            )
            .unwrap_err(),
            DocError::InvalidBoundary
        );
        check_landing(d, point(id, 1), point(id, 4), "\r", 2);
        let d = doc(vec![build("👩💻")]);
        let p = point(root(&d, 0), 4);
        check_landing(d, p, p, "\u{200d}", 0);
    }
    let mut rich = para("");
    rich.content =
        InlineContent::from_parts("\u{fffc}", vec![(0, InlineObject::default())], vec![]).unwrap();
    let d = doc(vec![rich, para("\u{301}")]);
    let a = point(root(&d, 0), 3);
    let b = point(root(&d, 1), 0);
    check_landing(d, a, b, "", 3);
}

#[test]
fn mapped_selection_snaps_to_outer_fold_and_new_grapheme() {
    let mut d = doc(vec![quote("header", vec![para("\rX\n")])]);
    let header = root(&d, 0);
    let child = d.state().child(Owner(header), 0).unwrap();
    let p = point(child, 1);
    d.replace_selection(DocSelection::Text(p, p), DocSlice::text(""))
        .unwrap();
    d.apply(Step::text(child, 1..2, "")).unwrap();
    let p = point(child, 0);
    assert_eq!(d.selection(), Some(&DocSelection::Text(p, p)));
    d.apply(Step::ConvertBlock(
        header,
        BlockKind::Toggle { collapsed: true },
    ))
    .unwrap();
    let h = point(header, 6);
    assert_eq!(d.selection(), Some(&DocSelection::Text(h, h)));
    d.undo().unwrap();
    assert_eq!(d.selection(), Some(&DocSelection::Text(p, p)));
}
#[test]
fn combined_object_cluster_keeps_its_hard_edge() {
    for prefix in [String::new(), "x".repeat(17000)] {
        let mut rich = para("");
        rich.content = InlineContent::from_parts(
            &format!("{prefix}\u{fffc}\u{301}"),
            vec![(prefix.len(), InlineObject::default())],
            vec![],
        )
        .unwrap();
        let d = doc(vec![rich, para("\u{302}")]);
        let a = point(root(&d, 0), prefix.len() + 5);
        let b = point(root(&d, 1), 0);
        check_landing(d, a, b, "", prefix.len() + 3);
    }
}

#[test]
fn editable_stops_match_across_inline_storage_and_native_validation() {
    for prefix in [String::new(), "x".repeat(17000)] {
        let mut rich = para("");
        let base = prefix.len();
        let tail = "\u{600}\u{fffc}\u{301}\r\n👩‍🚀";
        rich.content = InlineContent::from_parts(
            &format!("{prefix}{tail}"),
            vec![(base + 2, InlineObject::default())],
            vec![],
        )
        .unwrap();
        let d = doc(vec![rich]);
        let node = d.state().editable_at(0).unwrap();
        let stops = [0, 2, 5, 7, 9, tail.len()];
        for pair in stops.windows(2) {
            let (a, b) = (base + pair[0], base + pair[1]);
            assert_eq!(node.next_editable_offset(a), b);
            assert_eq!(node.prev_editable_offset(b), a);
            for i in a..b {
                assert_eq!(node.snap_editable_offset(i), a);
                assert_eq!(
                    d.state().native_text().offsets(point(node.id(), i)).is_ok(),
                    i == a
                );
            }
        }
    }
}
