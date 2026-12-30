use super::*;
use TableMutation::*;
fn entry(s: &str) -> Block {
    Block::new(BlockKind::TableCell, s)
}
fn ids(s: &DocState, table: RichBlockId) -> Vec<Vec<RichBlockId>> {
    (0..s.child_count(Owner(table)).unwrap())
        .map(|i| {
            let row = s.child(Owner(table), i).unwrap();
            std::iter::once(row)
                .chain(
                    (0..s.child_count(Owner(row)).unwrap())
                        .map(|j| s.child(Owner(row), j).unwrap()),
                )
                .collect()
        })
        .collect()
}
fn stable(old: &DocState, new: &DocState, table: RichBlockId) {
    for id in ids(old, table).into_iter().flatten() {
        if let Ok(now) = new.block_by_id(id) {
            let was = old.block_by_id(id).unwrap();
            assert_eq!(now.content_stamp(), was.content_stamp());
            assert_eq!(now.text(), was.text());
            assert_eq!(now.kind(), was.kind());
            assert_eq!(new.parent_of(id), old.parent_of(id));
        }
    }
}
#[test]
fn incremental_grid_mutations_keep_surviving_records() {
    let mut d = doc(vec![Block::table(vec![vec!["a", "b"], vec!["c", "d"]])]);
    let t = root(&d, 0);
    for mutation in [
        InsertRow {
            index: 1,
            cells: vec![entry("X"), entry("Y")],
        },
        InsertColumn {
            index: 1,
            column: "extra".into(),
            cells: vec![entry("u"), entry("v"), entry("w")],
        },
        DeleteRow { index: 1 },
        DeleteColumn { index: 1 },
    ] {
        let before = d.snapshot();
        let mut expected = ids(&before, t);
        let commit = d
            .apply(Step::TableStructurePatch(t, mutation.clone()))
            .unwrap();
        let after = d.snapshot();
        let actual = ids(&after, t);
        let maps = commit.mapping().steps();
        match mutation {
            InsertRow { index, .. } => {
                expected.insert(index, actual[index].clone());
                assert!(
                    matches!(maps,[StepMap::InsertSubtree(id,Owner(p),1)] if *id==actual[index][0]&&*p==t)
                );
                assert_eq!(txt(&d), "a\nb\nX\nY\nc\nd")
            }
            DeleteRow { index } => {
                let removed = expected.remove(index);
                assert!(
                    matches!(maps,[StepMap::DeleteSubtree(id,ids,_)] if *id==removed[0]&&**ids==removed)
                );
                assert_eq!(txt(&d), "a\nu\nb\nc\nw\nd")
            }
            InsertColumn { index, .. } => {
                assert_eq!(maps.len(), expected.len());
                for (i, row) in expected.iter_mut().enumerate() {
                    let cell = actual[i][index + 1];
                    row.insert(index + 1, cell);
                    assert!(
                        matches!(maps[i],StepMap::InsertSubtree(id,Owner(p),1) if id==cell&&p==row[0])
                    )
                }
                assert_eq!(txt(&d), "a\nu\nb\nX\nv\nY\nc\nw\nd")
            }
            DeleteColumn { index } => {
                assert_eq!(maps.len(), expected.len());
                for (i, row) in expected.iter_mut().enumerate() {
                    let cell = row.remove(index + 1);
                    assert!(
                        matches!(&maps[i],StepMap::DeleteSubtree(id,ids,_) if *id==cell&&**ids==[cell])
                    );
                }
                assert_eq!(txt(&d), "a\nb\nc\nd")
            }
            ReplaceGrid(_) => unreachable!(),
        }
        assert_eq!(actual, expected);
        stable(&before, &after, t);
        assert!(d.undo().unwrap());
        let restored = d.snapshot();
        assert_eq!(ids(&restored, t), ids(&before, t));
        stable(&after, &restored, t);
        assert!(d.redo().unwrap());
        assert_eq!(ids(d.state(), t), actual);
        stable(&restored, d.state(), t);
    }
}
#[test]
fn malformed_grid_changes_are_atomic() {
    let mut d = doc(vec![Block::table(vec![vec!["x"]])]);
    let t = root(&d, 0);
    let old = d.snapshot();
    for mutation in [
        InsertRow {
            index: 0,
            cells: vec![],
        },
        InsertRow {
            index: 2,
            cells: vec![entry("a")],
        },
        InsertColumn {
            index: 0,
            column: "x".into(),
            cells: vec![para("a")],
        },
        InsertColumn {
            index: 3,
            column: "x".into(),
            cells: vec![entry("a")],
        },
        DeleteRow { index: 0 },
        DeleteColumn { index: 0 },
        ReplaceGrid(Box::new(para("a"))),
    ] {
        assert!(d.apply(Step::TableStructurePatch(t, mutation)).is_err());
        assert!(Arc::ptr_eq(&old, &d.snapshot()));
        assert_eq!(d.history().undo_len(), 0);
    }
}
#[test]
fn skipped_grid_edit_conflicts_with_descendant() {
    let mut d = doc(vec![table()]);
    let t = root(&d, 0);
    let c = cell(&d, 0, 1);
    d.apply(Step::text(c, 0..1, "!")).unwrap();
    d.transact(
        [Step::TableStructurePatch(t, DeleteColumn { index: 0 })],
        HistoryPolicy::Skip,
    )
    .unwrap();
    assert_eq!(d.history().barriers(), 1);
    assert!(!d.undo().unwrap());
    assert_eq!(txt(&d), "!d");
}
#[test]
fn whole_table_moves_preserve_the_grid_and_obey_depth_and_schema() {
    let mut d = doc(vec![
        table(),
        quote("here", vec![]),
        Block::new(BlockKind::BulletListItem, "list"),
    ]);
    let t = root(&d, 0);
    let q = root(&d, 1);
    let list = root(&d, 2);
    let old = d.snapshot();
    assert_eq!(d.state().block_by_id(t).unwrap().subtree_height(), 2);
    assert_eq!(
        d.apply(Step::MoveSubtree(t, Owner(list), 0)).unwrap_err(),
        DocError::Schema
    );
    d.apply(Step::MoveSubtree(t, Owner(q), 0)).unwrap();
    for (undo, parent) in [(true, Root), (false, Owner(q))] {
        assert_eq!(ids(d.state(), t), ids(&old, t));
        stable(&old, d.state(), t);
        assert!(if undo { d.undo() } else { d.redo() }.unwrap());
        assert_eq!(d.state().parent_of(t), Ok(parent))
    }
    let mut blocks = nest(vec![quote("", vec![])], 13);
    blocks.push(table());
    let mut d = doc(blocks);
    let t = root(&d, 1);
    let owner = d.state().block_at_rank(13).unwrap();
    assert_eq!(
        d.apply(Step::MoveSubtree(t, Owner(owner), 0)).unwrap_err(),
        DocError::Depth
    );
    let parent = d.state().parent_of(owner).unwrap();
    d.apply(Step::MoveSubtree(t, parent, 0)).unwrap();
}
