use super::*;
fn changes(len: usize, items: &[(usize, usize, &str)]) -> ChangeSet {
    ChangeSet::from_edits(
        len,
        items.iter().map(|&(a, b, s)| TextEdit::replace(a, b, s)),
    )
    .unwrap()
}
#[test]
fn deletion_truth_table_and_prefix_mirror() {
    let id = root(&doc(vec![]), 0);
    for len in 1..=6 {
        for a in 0..=len {
            for b in a..=len {
                let c = changes(len, &[(a, b, "X")]);
                let step = StepMap::Text(id, c.desc().clone());
                let mut m = Mapping::default();
                m.push(step.clone());
                m.push(StepMap::Text(id, c.desc().invert()));
                assert!(m.link_mirror(0, 1));
                for pos in 0..=len {
                    for side in [MapAssoc::Before, MapAssoc::After] {
                        let p = point(id, pos);
                        let out = step.map(p, side);
                        let left = a < pos && pos <= b;
                        let right = a <= pos && pos < b;
                        assert_eq!(
                            (
                                out.flags().deleted_before,
                                out.flags().deleted_after,
                                out.flags().deleted_across,
                                out.flags().deleted
                            ),
                            (
                                left,
                                right,
                                left && right,
                                if side == MapAssoc::Before {
                                    left
                                } else {
                                    right
                                }
                            )
                        );
                        if a == b && pos == a {
                            assert_eq!(
                                out.point().offset(),
                                a + usize::from(side == MapAssoc::After)
                            )
                        }
                        assert_eq!(m.map(p, side).point(), p)
                    }
                }
            }
        }
    }
    let mut m = Mapping::default();
    for c in [
        changes(6, &[(2, 5, "")]),
        changes(3, &[(0, 0, "!")]),
        changes(4, &[(3, 3, "cde")]),
    ] {
        m.push(StepMap::Text(id, c.desc().clone()));
    }
    assert!(m.link_mirror(0, 2));
    assert_eq!(m.map(point(id, 3), MapAssoc::After).point().offset(), 4);
}
#[test]
fn coalesced_mirror_and_skip() {
    let mut d = doc(vec![code("abcXfgz")]);
    let id = root(&d, 0);
    let del = changes(7, &[(1, 3, ""), (4, 6, "")]);
    let skip = changes(3, &[(1, 2, "")]);
    let restore = changes(2, &[(1, 1, "bcfg")]);
    let mut m = Mapping::default();
    for c in [&del, &skip, &restore] {
        m.push(StepMap::Text(id, c.desc().clone()));
    }
    assert!(m.link_mirror(0, 2));
    let result = m.map(point(id, 5), MapAssoc::After);
    assert_eq!(result.point().offset(), 4);
    assert!(!result.flags().deleted);
    let mut broken = Mapping::default();
    for c in [&del, &changes(3, &[(1, 1, "!")]), &restore] {
        broken.push(StepMap::Text(id, c.desc().clone()));
    }
    assert!(!broken.link_mirror(0, 2));
    assert!(broken.map(point(id, 5), MapAssoc::After).flags().deleted);
    d.apply(Step::ReplaceCodeText(id, del)).unwrap();
    d.transact([Step::ReplaceCodeText(id, skip)], HistoryPolicy::Skip)
        .unwrap();
    assert_eq!(txt(&d), "az");
    assert!(d.undo().unwrap());
    assert_eq!(txt(&d), "abcfgz");
    assert!(d.redo().unwrap());
    assert_eq!(txt(&d), "az");
}
#[test]
fn skip_rebases_both_stacks_and_barriers() {
    let mut d = doc(vec![code("abc"), para("p")]);
    let id = root(&d, 0);
    let other = root(&d, 1);
    d.apply(Step::ReplaceCodeText(id, changes(3, &[(1, 2, "xyz")])))
        .unwrap();
    d.apply(Step::text(other, 0..0, "!")).unwrap();
    d.undo().unwrap();
    d.transact(
        [Step::ReplaceCodeText(id, changes(5, &[(5, 5, "?")]))],
        HistoryPolicy::Skip,
    )
    .unwrap();
    assert!(d.undo().unwrap());
    assert_eq!(txt(&d), "abc?\np");
    d.transact(
        [Step::ReplaceCodeText(id, changes(4, &[(0, 0, "@")]))],
        HistoryPolicy::Skip,
    )
    .unwrap();
    assert!(d.redo().unwrap());
    assert!(d.redo().unwrap());
    assert_eq!(txt(&d), "@axyzc?\n!p");
    d.transact(
        [Step::ReplaceCodeText(id, changes(7, &[(3, 4, "B")]))],
        HistoryPolicy::Skip,
    )
    .unwrap();
    assert_eq!(d.history().barriers(), 1);
    assert!(d.undo().unwrap());
    assert!(!d.undo().unwrap());
    assert_eq!(txt(&d), "@axBzc?\np");
}
#[test]
fn limits_conflicts_stamps_and_stale_patch() {
    let mut d = doc(vec![para("abc")]);
    let a = root(&d, 0);
    let c = d
        .apply(Step::AddMark(a, MarkSpan::new(0..2, MarkKind::Bold)))
        .unwrap();
    d.transact([Step::text(a, 1..1, "x")], HistoryPolicy::Skip)
        .unwrap();
    assert_eq!(d.history().barriers(), 1);
    assert_eq!(
        c.inverse().apply(&d.snapshot()).unwrap_err(),
        DocError::StalePatch
    );
    d.apply(Step::insert(Root, 1, para("xyz"))).unwrap();
    let b = root(&d, 1);
    d.undo().unwrap();
    d.apply(Step::insert(Root, 1, para("n"))).unwrap();
    assert!(root(&d, 1) > b);
    d.transact([Step::insert(Root, 1, para("s"))], HistoryPolicy::Skip)
        .unwrap();
    assert_eq!(d.history().barriers(), 2);
    let mut limits = HistoryLimits::default();
    limits.max_entries = 1;
    d.set_limits(limits);
    for _ in 0..3 {
        d.apply(Step::text(a, 0..0, "a")).unwrap();
    }
    assert_eq!(d.history().undo_len(), 1);
    let stamp = d.state().block_by_id(a).unwrap().content_stamp();
    d.undo().unwrap();
    assert!(d.state().block_by_id(a).unwrap().content_stamp() > stamp);
    limits.max_retained_bytes = 1;
    d.set_limits(limits);
    assert_eq!(d.history().retained_bytes(), 0)
}

#[test]
fn patch_replay_and_interleaved_generations() {
    let mut d = doc(vec![para("a"), para("b")]);
    let a = root(&d, 0);
    let b = root(&d, 1);
    let first = d.apply(Step::text(a, 0..0, "x")).unwrap();
    let second = d.apply(Step::text(b, 0..0, "y")).unwrap();
    assert!(first.inverse().apply(second.state()).is_err());
    let before = second.inverse().apply(second.state()).unwrap();
    let again = second.forward().apply(&before).unwrap();
    assert_eq!(again.native_text().to_string(), "xa\nyb");
    d.undo().unwrap();
    let generation = d.state().block_by_id(b).unwrap().content_stamp();
    d.undo().unwrap();
    assert_eq!(
        generation,
        d.state().block_by_id(b).unwrap().content_stamp()
    );
    d.redo().unwrap();
    assert_eq!(
        generation,
        d.state().block_by_id(b).unwrap().content_stamp()
    );
    d.redo().unwrap();
    assert!(generation < d.state().block_by_id(b).unwrap().content_stamp());
}

#[test]
fn skipped_insertion_stays_on_its_original_side() {
    for (gap, expected) in [(1, "a!bc"), (3, "ab!c")] {
        let mut d = doc(vec![para("abc")]);
        let id = root(&d, 0);
        d.apply(Step::text(id, 1..2, "xx")).unwrap();
        d.transact([Step::text(id, gap..gap, "!")], HistoryPolicy::Skip)
            .unwrap();
        let live = txt(&d);
        assert!(d.undo().unwrap());
        assert_eq!(txt(&d), expected);
        d.redo().unwrap();
        assert_eq!(txt(&d), live);
    }
    let mut d = doc(vec![para("a"), para("b")]);
    d.apply(Step::insert(Root, 0, para("local"))).unwrap();
    d.transact([Step::insert(Root, 3, para("tail"))], HistoryPolicy::Skip)
        .unwrap();
    let tail = root(&d, 3);
    assert!(d.undo().unwrap());
    assert_eq!(root(&d, 2), tail);
    assert_eq!(txt(&d), "a\nb\ntail");
    d.redo().unwrap();
    assert_eq!(root(&d, 3), tail);
}

#[test]
fn skip_structural_steps_use_the_preceding_step_on_both_stacks() {
    for wrap in [false, true] {
        let mut d = doc(vec![para("A"), para("B")]);
        let a = root(&d, 0);
        let b = root(&d, 1);
        d.apply(Step::text(a, 1..1, "!")).unwrap();
        d.apply(Step::text(b, 1..1, "?")).unwrap();
        d.undo().unwrap();
        let second = if wrap {
            Step::WrapInContainer(Root, 1..2, BlockKind::Quote)
        } else {
            Step::insert(Root, 1, para("D"))
        };
        d.transact(
            [Step::insert(Root, 0, para("C")), second],
            HistoryPolicy::Skip,
        )
        .unwrap();
        let prefix = if wrap { "C\n\n" } else { "C\nD\n" };
        let c = root(&d, 0);
        let second = root(&d, 1);
        assert_eq!(d.history().barriers(), 0);
        assert_eq!(txt(&d), format!("{prefix}A!\nB"));
        for (undo, suffix) in [
            (true, "A\nB"),
            (false, "A!\nB"),
            (false, "A!\nB?"),
            (true, "A!\nB"),
        ] {
            assert!(if undo { d.undo() } else { d.redo() }.unwrap());
            assert_eq!(txt(&d), format!("{prefix}{suffix}"));
            assert_eq!((root(&d, 0), root(&d, 1)), (c, second));
            assert_eq!(
                d.state().parent_of(a),
                Ok(if wrap { Owner(second) } else { Root })
            );
        }
        let before = d.snapshot();
        let len = (d.history().undo_len(), d.history().redo_len());
        assert!(
            d.transact(
                [
                    Step::insert(Root, 0, para("x")),
                    Step::insert(Root, 99, para("y"))
                ],
                HistoryPolicy::Skip
            )
            .is_err()
        );
        assert!(Arc::ptr_eq(&before, &d.snapshot()));
        assert_eq!(len, (d.history().undo_len(), d.history().redo_len()));
        assert_eq!(d.history().barriers(), 0);
    }
}
#[test]
fn skipped_join_conflicts_with_descendant_edits_on_either_side() {
    for side in 0..2 {
        for redo in [true, false] {
            let mut d = doc(vec![
                quote("A", vec![para("a")]),
                quote("B", vec![para("b")]),
            ]);
            let a = root(&d, 0);
            let b = root(&d, 1);
            let child = d.state().child(Owner(root(&d, side)), 0).unwrap();
            d.apply(Step::text(child, 0..0, "!")).unwrap();
            if redo {
                d.undo().unwrap();
            }
            d.transact([Step::JoinBlock(a, b)], HistoryPolicy::Skip)
                .unwrap();
            assert_eq!(d.history().barriers(), 1);
            assert!(!d.undo().unwrap());
            assert!(!d.redo().unwrap());
            assert_eq!(d.state().parent_of(child), Ok(Owner(a)));
        }
    }
}
#[test]
fn skip_preserves_generations_through_history_travel() {
    for same in [true, false] {
        let mut d = doc(vec![para("abc"), para("xyz"), para("untouched")]);
        let ids = [root(&d, 0), root(&d, 1), root(&d, 2)];
        let mut prev = d.snapshot();
        let mut check = |d: &RichDocument, changed| {
            for id in ids {
                let old = prev.block_by_id(id).unwrap().content_stamp();
                let new = d.state().block_by_id(id).unwrap().content_stamp();
                if id == changed {
                    assert!(new > old)
                } else {
                    assert_eq!(new, old)
                }
            }
            prev = d.snapshot()
        };
        let a = ids[0];
        let skipped = ids[usize::from(!same)];
        d.apply(Step::text(a, 0..1, "A")).unwrap();
        check(&d, a);
        d.transact([Step::text(skipped, 3..3, "!")], HistoryPolicy::Skip)
            .unwrap();
        check(&d, skipped);
        for _ in 0..2 {
            assert!(d.undo().unwrap());
            check(&d, a);
            assert!(d.redo().unwrap());
            check(&d, a);
        }
    }
}
#[test]
fn mirrors_reject_inverted_gaps_and_retired_id_reuse() {
    let d = doc(vec![para("a"), para("b"), para("c")]);
    let a = root(&d, 0);
    let b = root(&d, 1);
    let c = root(&d, 2);
    let mut m = Mapping::default();
    for change in [
        changes(4, &[(1, 2, "")]),
        changes(3, &[(1, 2, "Z")]),
        changes(3, &[(1, 2, "")]),
        changes(2, &[(1, 1, "b")]),
    ] {
        m.push(StepMap::Text(a, change.desc().clone()));
    }
    assert!(!m.link_mirror(0, 3));
    for middle in [
        StepMap::DeleteSubtree(c, vec![b].into(), point(c, 0)),
        StepMap::InsertSubtree(a, Root, 0),
        StepMap::Join(c, b, 0, 0),
        StepMap::Split(c, 0, b, 0),
        StepMap::Convert(b, ChangeDesc::empty(0)),
    ] {
        let mut m = Mapping::default();
        m.push(StepMap::DeleteSubtree(a, vec![a, b].into(), point(c, 0)));
        m.push(middle);
        m.push(StepMap::InsertSubtree(a, Root, 0));
        assert!(!m.link_mirror(0, 2));
        assert!(m.map(point(b, 1), MapAssoc::After).flags().deleted);
    }
}
#[test]
fn successful_recovery_clears_earlier_token_and_unwrap_deletes_both_sides() {
    let mut d = doc(vec![quote("x", vec![para("y")]), para("b")]);
    let a = root(&d, 0);
    let b = root(&d, 1);
    let mut m = Mapping::default();
    m.push(StepMap::DeleteSubtree(a, vec![a].into(), point(b, 0)));
    m.push(StepMap::DeleteSubtree(b, vec![b].into(), point(a, 0)));
    m.push(StepMap::InsertSubtree(b, Root, 1));
    assert!(m.link_mirror(1, 2));
    let result = m.map(point(a, 0), MapAssoc::After);
    assert_eq!(result.point(), point(b, 0));
    assert_eq!(result.recover(), None);
    let c = d.apply(Step::UnwrapContainer(a)).unwrap();
    let flags = c.mapping().map(point(a, 0), MapAssoc::Before).flags();
    assert!(flags.deleted && flags.deleted_before && flags.deleted_after && flags.deleted_across);
}

#[test]
fn skipped_edit_carries_prior_undo_stamps_across_multiple_frames() {
    let mut d = doc(vec![para("a"), para("b"), para("c")]);
    let a = root(&d, 0);
    let b = root(&d, 1);
    let c = root(&d, 2);
    for id in [a, a, b] {
        d.apply(Step::text(id, 0..0, "!")).unwrap();
    }
    assert!(d.undo().unwrap());
    let stamp = d.state().block_by_id(b).unwrap().content_stamp();
    d.transact([Step::text(c, 0..0, "?")], HistoryPolicy::Skip)
        .unwrap();
    for undo in [true, true, false, false] {
        assert!(if undo { d.undo() } else { d.redo() }.unwrap());
        assert_eq!(d.state().block_by_id(b).unwrap().content_stamp(), stamp);
    }
}

#[test]
fn split_cuts_require_surviving_child_neighbours_on_both_stacks() {
    for redo in [false, true] {
        for multi in [false, true] {
            let mut d = doc(vec![quote("", vec![para("B")]), para("tail")]);
            let parent = root(&d, 0);
            let tail = root(&d, 1);
            let b = d.state().child(Owner(parent), 0).unwrap();
            d.apply(Step::insert(Owner(parent), 0, para("A"))).unwrap();
            if redo {
                assert!(d.undo().unwrap());
            }
            let mut steps = vec![];
            if multi {
                steps.push(Step::text(tail, 0..0, "!"));
            }
            steps.push(Step::SplitBlock(parent, 0, usize::from(!redo)));
            d.transact(steps, HistoryPolicy::Skip).unwrap();
            let suffix = root(&d, 1);
            assert_eq!(d.history().barriers(), 1);
            assert!(!d.undo().unwrap());
            assert!(!d.redo().unwrap());
            assert_eq!(d.state().parent_of(b), Ok(Owner(suffix)));
        }
    }
    let mut d = doc(vec![quote("", vec![para("B"), para("C")])]);
    let parent = root(&d, 0);
    d.apply(Step::insert(Owner(parent), 0, para("A"))).unwrap();
    d.transact([Step::SplitBlock(parent, 0, 2)], HistoryPolicy::Skip)
        .unwrap();
    let suffix = root(&d, 1);
    let c = d.state().child(Owner(suffix), 0).unwrap();
    assert_eq!(d.history().barriers(), 0);
    assert!(d.undo().unwrap());
    assert_eq!(txt(&d), "\nB\n\nC");
    assert_eq!(d.state().parent_of(c), Ok(Owner(suffix)));
    assert!(d.redo().unwrap());
    assert_eq!(txt(&d), "\nA\nB\n\nC");
}
#[test]
fn retained_intermediate_payloads_are_charged_and_evictable() {
    let len = 8 * 1024 * 1024;
    let payload = "a".repeat(len);
    for join in [true, false] {
        let mut d = doc(vec![para(""), para("")]);
        let a = root(&d, 0);
        let b = root(&d, 1);
        let steps = if join {
            vec![
                Step::text(b, 0..0, &payload),
                Step::JoinBlock(a, b),
                Step::text(a, 0..len, ""),
            ]
        } else {
            vec![
                Step::text(b, 0..0, &payload),
                Step::WrapInContainer(Root, 1..2, BlockKind::Quote),
                Step::text(b, 0..len, ""),
            ]
        };
        d.transact(steps, HistoryPolicy::Record).unwrap();
        assert!(txt(&d).len() < 10);
        assert!(d.history().retained_bytes() >= len);
        let mut limits = HistoryLimits::default();
        limits.max_retained_bytes = len / 2;
        d.set_limits(limits);
        assert_eq!(d.history().retained_bytes(), 0);
        assert!(!d.undo().unwrap());
    }
}
#[test]
fn mirror_claims_are_exclusive_and_failed_links_are_atomic() {
    let id = root(&doc(vec![]), 0);
    // AABBx -> BBx -> x -> AAx. Both deletions point at the same gap.
    for source in [0, 1] {
        let mut m = Mapping::default();
        for change in [
            changes(5, &[(0, 2, "")]),
            changes(3, &[(0, 2, "")]),
            changes(1, &[(0, 0, "AA")]),
        ] {
            m.push(StepMap::Text(id, change.desc().clone()));
        }
        assert!(m.link_mirror(source, 2));
        assert!(!m.link_mirror(1 - source, 2));
        assert!(m.link_mirror(source, 2));
    }
    let mut m = Mapping::default();
    for change in [
        changes(5, &[(0, 1, ""), (3, 4, "")]),
        changes(3, &[(0, 0, "a")]),
    ] {
        m.push(StepMap::Text(id, change.desc().clone()));
    }
    assert!(!m.link_mirror(0, 1));
    let mapped = m.map(point(id, 0), MapAssoc::After);
    assert!(mapped.flags().deleted);
    assert!(mapped.recover().is_some());
}
#[test]
fn block_selections_follow_identity_across_text_and_joins() {
    let mut d = doc(vec![para("a"), para("b")]);
    let a = root(&d, 0);
    let b = root(&d, 1);
    d.replace_selection(DocSelection::Blocks(vec![b, b]), DocSlice::text(""))
        .unwrap();
    d.undo().unwrap();
    d.apply(Step::text(b, 0..1, "Z")).unwrap();
    assert_eq!(d.selection(), Some(&DocSelection::Blocks(vec![b])));
    d.apply(Step::JoinBlock(a, b)).unwrap();
    assert_eq!(d.selection(), None);
    d.undo().unwrap();
    assert_eq!(d.selection(), Some(&DocSelection::Blocks(vec![b])));
    d.redo().unwrap();
    assert_eq!(d.selection(), None);
}
#[test]
fn no_op_edits_validate_and_preserve_redo_and_snapshot() {
    let mut d = doc(vec![
        para("e\u{301}"),
        code("\r\n"),
        Block::new(BlockKind::Divider, ""),
    ]);
    let a = root(&d, 0);
    let b = root(&d, 1);
    let divider = root(&d, 2);
    d.apply(Step::text(a, 0..0, "!")).unwrap();
    d.undo().unwrap();
    let old = d.snapshot();
    for policy in [HistoryPolicy::Record, HistoryPolicy::Skip] {
        let c = d
            .transact(
                [
                    Step::text(a, 0..0, ""),
                    Step::ReplaceCodeText(b, changes(2, &[])),
                ],
                policy,
            )
            .unwrap();
        assert!(Arc::ptr_eq(&old, c.state()));
        assert!(Arc::ptr_eq(&old, &c.inverse().apply(&old).unwrap()));
    }
    for p in [
        point(a, 0),
        point(b, 2),
        point(divider, 0),
        point(divider, 1),
    ] {
        for slice in [DocSlice::Blocks(vec![]), DocSlice::text("")] {
            let c = d
                .replace_selection(DocSelection::Text(p, p), slice)
                .unwrap();
            assert_eq!(c.caret(), Some(p));
            assert_eq!(d.selection(), Some(&DocSelection::Text(p, p)));
            assert!(Arc::ptr_eq(&old, c.state()));
        }
    }
    for invalid in [
        Step::text(a, 1..1, ""),
        Step::text(divider, 0..0, ""),
        Step::ReplaceCodeText(b, changes(3, &[])),
        Step::ReplaceCodeText(a, changes(3, &[])),
    ] {
        assert!(d.apply(invalid).is_err());
    }
    assert!(Arc::ptr_eq(&old, &d.snapshot()));
    assert_eq!(d.history().undo_len(), 0);
    assert_eq!(d.history().redo_len(), 1);
    assert!(d.redo().unwrap());
    assert!(txt(&d).starts_with('!'));
}

#[test]
fn rebased_payloads_are_shared_and_budgeted_on_both_stacks() {
    const SIZE: usize = 8 * 1024 * 1024;
    for host in [true, false] {
        let mut d = doc(vec![para("a")]);
        let a = root(&d, 0);
        for text in ["b", "c"] {
            d.apply(Step::text(a, 0..0, text)).unwrap();
        }
        assert!(d.undo().unwrap());
        let large = if host {
            Block::new(
                BlockKind::CustomHostBlock {
                    kind: "widget".into(),
                    payload: vec![42; SIZE],
                },
                "",
            )
        } else {
            para(&"x".repeat(SIZE))
        };
        let original = match &large.kind {
            BlockKind::CustomHostBlock { payload, .. } => Some(payload.as_ptr()),
            _ => None,
        };
        let mut children = vec![large];
        children.extend((0..48).map(|_| para("child")));
        d.transact(
            [
                Step::insert(Root, 1, quote("q", children)),
                Step::insert(Root, 2, para("end")),
            ],
            HistoryPolicy::Skip,
        )
        .unwrap();
        let live = d.snapshot();
        let parent = root(&d, 1);
        let id = live.child(Owner(parent), 0).unwrap();
        if let BlockKind::CustomHostBlock { payload, .. } = live.block_by_id(id).unwrap().kind() {
            assert_eq!(Some(payload.as_ptr()), original);
        }
        assert_eq!((d.history().undo_len(), d.history().redo_len()), (1, 1));
        assert!(d.history().retained_bytes() >= 2 * SIZE);
        for undo in [true, false, false, true] {
            assert!(if undo { d.undo() } else { d.redo() }.unwrap());
            for node in [parent, id, root(&d, 2)] {
                assert!(std::ptr::eq(
                    live.block_by_id(node).unwrap(),
                    d.state().block_by_id(node).unwrap()
                ));
            }
            for i in 0..49 {
                let child = live.child(Owner(parent), i).unwrap();
                assert_eq!(d.state().parent_of(child), Ok(Owner(parent)));
                assert_eq!(d.state().sibling_index(child), Ok(i));
            }
        }
        let mut limits = HistoryLimits::default();
        limits.max_retained_bytes = SIZE / 8;
        d.set_limits(limits);
        assert_eq!(d.history().retained_bytes(), 0);
        assert!(!d.undo().unwrap());
        assert!(!d.redo().unwrap());
        assert!(std::ptr::eq(
            live.block_by_id(id).unwrap(),
            d.state().block_by_id(id).unwrap()
        ));
    }
}
#[test]
fn skipped_insert_obeys_an_existing_budget_and_convert_checks_the_far_parent() {
    let mut d = doc(vec![para("a")]);
    let mut limits = HistoryLimits::default();
    limits.max_retained_bytes = 1024 * 1024;
    d.set_limits(limits);
    d.apply(Step::text(root(&d, 0), 0..0, "b")).unwrap();
    d.transact(
        [Step::insert(
            Root,
            1,
            Block::new(
                BlockKind::CustomHostBlock {
                    kind: "host".into(),
                    payload: vec![1; 8 * 1024 * 1024],
                },
                "",
            ),
        )],
        HistoryPolicy::Skip,
    )
    .unwrap();
    assert!(!d.undo().unwrap());
    assert_eq!(d.history().retained_bytes(), 0);
    let mut d = doc(vec![
        Block::new(BlockKind::BulletListItem, "item").with_children(vec![para("x")]),
    ]);
    let list = root(&d, 0);
    let child = d.state().child(Owner(list), 0).unwrap();
    d.apply(Step::ConvertBlock(list, BlockKind::Quote)).unwrap();
    d.transact(
        [Step::ConvertBlock(child, BlockKind::Heading { level: 2 })],
        HistoryPolicy::Skip,
    )
    .unwrap();
    assert_eq!(d.history().barriers(), 1);
    assert!(!d.undo().unwrap());
}
#[test]
fn replayed_content_shares_records_but_preserves_far_descendants() {
    let mut d = doc(vec![
        para("a"),
        para("b"),
        code("c"),
        quote("h", vec![para("old")]),
    ]);
    let a = root(&d, 0);
    let b = root(&d, 1);
    let c = root(&d, 2);
    let header = root(&d, 3);
    let child = d.state().child(Owner(header), 0).unwrap();
    d.transact(
        [Step::text(a, 0..0, "!"), Step::text(child, 0..3, "new")],
        HistoryPolicy::Record,
    )
    .unwrap();
    let span = MarkSpan::new(0..1, MarkKind::Bold);
    for (id, step) in [
        (b, Step::text(b, 0..0, "!")),
        (c, Step::ReplaceCodeText(c, changes(1, &[(0, 0, "!")]))),
        (b, Step::AddMark(b, span.clone())),
        (b, Step::RemoveMark(b, span)),
        (b, Step::ConvertBlock(b, BlockKind::Heading { level: 2 })),
        (header, Step::text(header, 0..0, "!")),
    ] {
        d.transact([step], HistoryPolicy::Skip).unwrap();
        let live = d.snapshot();
        assert!(d.undo().unwrap());
        if id != header {
            assert!(std::ptr::eq(
                live.block_by_id(id).unwrap(),
                d.state().block_by_id(id).unwrap()
            ));
        }
        assert_eq!(
            live.block_by_id(id).unwrap().content_stamp(),
            d.state().block_by_id(id).unwrap().content_stamp()
        );
        assert_eq!(d.state().block_by_id(child).unwrap().text(), "old");
        assert!(d.redo().unwrap());
        assert_eq!(d.state().block_by_id(child).unwrap().text(), "new");
    }
}
#[test]
fn failed_mirror_rebinding_keeps_prior_recovery() {
    let id = root(&doc(vec![para("abc")]), 0);
    let mut m = Mapping::default();
    for c in [changes(3, &[(0, 2, "")]), changes(1, &[(0, 0, "ab")])] {
        m.push(StepMap::Text(id, c.desc().clone()));
    }
    assert!(m.link_mirror(0, 1));
    assert!(m.link_mirror(0, 1));
    let p = point(id, 1);
    assert!(!m.link_mirror(0, 2));
    assert_eq!(m.map(p, MapAssoc::After).point(), p);
    m.push(StepMap::Text(id, changes(3, &[(0, 0, "x")]).desc().clone()));
    let prior = m.map(p, MapAssoc::After);
    assert!(!m.link_mirror(0, 2));
    assert_eq!(m.map(p, MapAssoc::After), prior);
    let mut m = Mapping::default();
    m.push(StepMap::DeleteSubtree(id, vec![id].into(), point(id, 0)));
    m.push(StepMap::InsertSubtree(id, Root, 0));
    m.push(StepMap::InsertSubtree(id, Root, 0));
    assert!(m.link_mirror(0, 1));
    assert!(!m.link_mirror(0, 2));
    assert_eq!(m.map(p, MapAssoc::After).point(), p);
}
