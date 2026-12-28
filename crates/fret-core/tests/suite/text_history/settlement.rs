use super::*;
use fret_core::{SeatId, TextEditReceipt, TextEditSeq, TextSettlementStatus::*, TextValueOrigin};

fn editor(policy: CommitPolicy) -> (UiTree, NodeId) {
    let mut tree = UiTree::new();
    let id = field(&mut tree, "", false);
    bind_value(&mut tree, id, policy);
    assert!(tree.set_focus_in(id, id));
    (tree, id)
}

fn receipts(tree: &UiTree, id: NodeId) -> Vec<TextEditReceipt> {
    tree.pending_text_edits(id)
        .map(|p| {
            p.receipt(
                tree.occupant_id(id).unwrap(),
                Applied {
                    accepted_rev: p.seq().0 + 10,
                },
            )
        })
        .collect()
}

#[test]
fn all_public_stamp_paths_are_identical() {
    let _: fn(fret_core::TextInputStamp) -> fret_core::text::TextInputStamp =
        std::convert::identity::<fret_core::text::target::TextInputStamp>;
}

#[test]
fn rapid_edits_keep_every_tx_and_older_readbacks_preserve_preedit_and_undo() {
    let (mut tree, id) = editor(CommitPolicy::Change);
    for _ in 0..160 {
        commit(&mut tree, id, "a");
    }
    let pending = receipts(&tree, id);
    assert_eq!(pending.len(), 160);
    for (receipt, action) in pending.iter().zip(tree.pending_actions()) {
        assert!(matches!(action, UiAction::SetPath { tx, .. } if *tx == receipt.tx()));
    }
    preedit(&mut tree, id, "漢");
    let stamp = tree.capture_ime_commit(id).unwrap();
    for (i, receipt) in pending.into_iter().enumerate() {
        let tx = receipt.tx();
        let value = "a".repeat(i + 1);
        assert!(tree.settle_text_edit(receipt.with_canonical(value.as_str())));
        assert_eq!(tree.pending_text_edits(id).len(), 159 - i);
        assert!(!tree.apply_bound_text_value(
            id,
            &UiValue::from(value.as_str()),
            TextValueOrigin::new(PathId(7), 11 + i as u64).with_settled_tx(tx)
        ));
        assert_eq!(tree.capture_ime_commit(id), Some(stamp));
    }
    assert!(!tree.has_deferred_text_update(id));
    assert!(tree.commit_ime_text(id, stamp, "字", ChangeSource::Keyboard));
    undo(&mut tree, id);
    assert_eq!(draft(&tree, id), "a".repeat(160));
    undo(&mut tree, id);
    assert_eq!(draft(&tree, id), "");
}

#[test]
fn standalone_long_backlog_and_explicit_receipts_have_distinct_authority() {
    let (mut tree, id) = editor(CommitPolicy::Change);
    for _ in 0..130 {
        commit(&mut tree, id, "x");
    }
    assert!(
        !tree
            .node_mut(id)
            .unwrap()
            .apply_property("value", &"x".into())
    );
    assert_eq!(tree.pending_text_edits(id).len(), 129);
    assert!(tree.settle_text_edit(receipts(&tree, id).pop().unwrap()));
    commit(&mut tree, id, "y");
    let raw = draft(&tree, id).to_owned();
    assert!(
        tree.node_mut(id)
            .unwrap()
            .apply_property("value", &raw.as_str().into())
    );
    undo(&mut tree, id);
    assert_eq!(draft(&tree, id), raw);
}

#[test]
fn identities_reject_late_foreign_and_rebound_receipts() {
    let (mut tree, id) = editor(CommitPolicy::Change);
    commit(&mut tree, id, "a");
    commit(&mut tree, id, "b");
    let pending = receipts(&tree, id);
    let first = pending[0].clone();
    let second = pending[1].clone();
    assert!(!tree.settle_text_edit(second.clone().with_seat(tree.seat_stamp(SeatId(9)))));
    assert!(!tree.settle_text_edit(second.clone().with_seq(TextEditSeq(1))));
    assert!(!tree.settle_text_edit(second.clone().with_binding_generation(0)));
    assert!(tree.settle_text_edit(second.clone()));
    assert!(!tree.settle_text_edit(first.clone()));
    assert!(!tree.settle_text_edit(TextEditReceipt::new(
        first.path(),
        first.occupant(),
        first.tx(),
        Rejected
    )));
    assert_eq!(tree.accepted_text_revision(id), Some(12));
    assert_eq!(draft(&tree, id), "ab");
    assert!(!tree.apply_bound_text_value(
        id,
        &"stale".into(),
        TextValueOrigin::new(first.path(), 11).with_settled_tx(first.tx())
    ));
    assert!(!tree.apply_bound_text_value(
        id,
        &"stale".into(),
        TextValueOrigin::new(first.path(), 15).with_binding_generation(0)
    ));
    let mut generation = tree.text_value_binding_generation(id).unwrap();
    for (path, commit_policy) in [
        (8, CommitPolicy::Change),
        (8, CommitPolicy::Enter),
        (8, CommitPolicy::Change),
    ] {
        tree.set_write_bindings(
            id,
            &[(
                "value".into(),
                WriteBinding {
                    path: PathId(path),
                    commit: commit_policy,
                },
            )],
        );
        let next = tree.text_value_binding_generation(id).unwrap();
        assert!(next > generation);
        generation = next;
        assert!(!tree.settle_text_edit(second.clone()));
        assert_eq!(tree.accepted_text_revision(id), None);
    }
    commit(&mut tree, id, "c");
    let third = receipts(&tree, id).pop().unwrap();
    assert_eq!(third.seq(), Some(TextEditSeq(3)));
    tree.set_write_bindings(id, &[]);
    assert!(tree.text_value_binding_generation(id).unwrap() > generation);
    assert!(!tree.settle_text_edit(third));
    bind_value(&mut tree, id, CommitPolicy::Change);
    commit(&mut tree, id, "d");
    let retired = receipts(&tree, id).pop().unwrap();
    tree.retire_occupant(id).unwrap();
    assert!(!tree.settle_text_edit(retired));
    assert_eq!(tree.pending_text_edits(id).len(), 0);
}

#[test]
fn canonical_commit_rebases_at_the_mark_and_cancellation_flushes_authority() {
    for route in ["receipt", "binding", "external"] {
        for finish in ["stamp", "commit", "blur", "escape", "discard"] {
            let (mut tree, id) = editor(CommitPolicy::Change);
            commit(&mut tree, id, " foo ");
            let receipt = receipts(&tree, id).pop().unwrap();
            let tx = receipt.tx();
            preedit(&mut tree, id, "漢");
            let stamp = tree.capture_ime_commit(id);
            let marked = tree.marked_range_utf16(id);
            if route == "receipt" {
                assert!(tree.settle_text_edit(receipt.with_canonical("foo")));
            } else {
                let origin = TextValueOrigin::new(PathId(7), 11);
                let origin = if route == "binding" {
                    assert!(tree.settle_text_edit(receipt));
                    origin.with_settled_tx(tx)
                } else {
                    origin.with_external(true)
                };
                if route == "external" {
                    assert!(tree.apply_bound_text_value(id, &"foo".into(), origin));
                    assert!(!tree.has_deferred_text_update(id));
                    assert!(!tree.commit_ime_text(
                        id,
                        stamp.unwrap(),
                        "late",
                        ChangeSource::Keyboard
                    ));
                    assert_eq!(draft(&tree, id), "foo");
                    continue;
                }
                assert!(!tree.apply_bound_text_value(id, &"foo".into(), origin));
            }
            assert_eq!(draft(&tree, id), " foo 漢");
            assert_eq!(tree.capture_ime_commit(id), stamp);
            assert_eq!(tree.marked_range_utf16(id), marked);
            assert!(tree.has_deferred_text_update(id));
            preedit(&mut tree, id, "漢字");
            match finish {
                "stamp" => {
                    let stamp = tree.capture_ime_commit(id).unwrap();
                    assert!(tree.commit_ime_text(id, stamp, "漢字", ChangeSource::Keyboard));
                }
                "commit" => commit(&mut tree, id, "漢字"),
                "escape" => press(&mut tree, id, KeyCode::Escape),
                "discard" => assert!(tree.cancel_text_editing(id)),
                _ => tree.set_text_editing(id, false),
            }
            assert!(!tree.has_deferred_text_update(id));
            if matches!(finish, "discard" | "escape") {
                assert_eq!(draft(&tree, id), "foo");
                continue;
            }
            assert_eq!(draft(&tree, id), "foo漢字", "{route} {finish}");
            assert_eq!(tree.text_edit(id).unwrap().selection(), 9..9);
            assert!(
                matches!(tree.pending_actions().last(),Some(UiAction::SetPath { mode: EditMode::Absolute(UiValue::Str(s)),..}) if s.as_ref()=="foo漢字")
            );
            if finish != "blur" {
                undo(&mut tree, id);
                assert_eq!(draft(&tree, id), "foo");
            }
        }
    }
}

#[test]
fn deferred_policy_actions_survive_close_and_settle_as_one_transaction() {
    for policy in [
        CommitPolicy::Blur,
        CommitPolicy::Enter,
        CommitPolicy::Session,
    ] {
        let (mut tree, id) = editor(policy);
        commit(&mut tree, id, "abc");
        if policy == CommitPolicy::Enter {
            press(&mut tree, id, KeyCode::Enter);
        } else {
            tree.set_text_editing(id, false);
        }
        let item = tree.pending_text_edits(id).next_back().unwrap();
        assert_eq!(item.phase(), EditPhase::Commit);
        assert_eq!(item.commit_policy(), policy);
        assert_eq!(
            tree.pending_text_edits(id).len(),
            if policy == CommitPolicy::Session {
                3
            } else {
                1
            }
        );
        let receipt = TextEditReceipt::new(
            item.path(),
            tree.occupant_id(id).unwrap(),
            item.tx(),
            Applied { accepted_rev: 0 },
        );
        assert!(tree.settle_text_edit(receipt));
        assert_eq!(tree.pending_text_edits(id).len(), 0);
        assert_eq!(tree.accepted_text_revision(id), Some(0));
    }
}

#[test]
fn secret_text_stays_out_of_actions_metadata_and_receipt_debug() {
    use fret_core::semantics::{SemanticsFlags, SemanticsNode};
    let (mut tree, id) = editor(CommitPolicy::Change);
    tree.node_mut(id)
        .unwrap()
        .set_semantics(Some(
            SemanticsNode::default().with(|s| s.flags = SemanticsFlags::SECRET),
        ))
        .unwrap();
    commit(&mut tree, id, "private payload");
    assert!(tree.pending_actions().is_empty());
    assert_eq!(tree.pending_text_edits(id).len(), 0);
    let receipt = TextEditReceipt::new(
        PathId(7),
        tree.occupant_id(id).unwrap(),
        fret_core::TransactionId::allocate(),
        Applied { accepted_rev: 1 },
    )
    .with_canonical("private payload");
    assert!(!format!("{receipt:?}").contains("private payload"));
    assert!(!tree.settle_text_edit(receipt));
    preedit(&mut tree, id, "漢");
    assert!(tree.apply_bound_editor_text(id, "updated secret", TextValueOrigin::new(PathId(7), 2)));
    assert!(!tree.has_deferred_text_update(id));
    assert!(!format!("{:?}", tree.text_edit(id)).contains("updated secret"));
    press(&mut tree, id, KeyCode::Escape);
    assert_eq!(draft(&tree, id), "updated secret");
    assert!(tree.pending_actions().is_empty());
    assert_eq!(tree.kind(id), Some(&NodeKind::Text(Default::default())));
}

#[test]
fn retired_seat_rejects_receipts_without_seat_credentials() {
    let (mut tree, id) = editor(CommitPolicy::Change);
    commit(&mut tree, id, "a");
    let p = tree.pending_text_edits(id).next().unwrap();
    let receipt = TextEditReceipt::new(
        p.path(),
        tree.occupant_id(id).unwrap(),
        p.tx(),
        Applied { accepted_rev: 3 },
    );
    tree.retire_input_seat(SeatId::PRIMARY);
    assert_eq!(tree.pending_text_edits(id).len(), 0);
    assert!(!tree.settle_text_edit(receipt));
}

#[test]
fn rebind_revokes_composition_history_and_proposals_for_every_policy() {
    for policy in [
        CommitPolicy::Change,
        CommitPolicy::Session,
        CommitPolicy::Blur,
        CommitPolicy::Enter,
    ] {
        let (mut tree, id) = editor(policy);
        commit(&mut tree, id, "A");
        if policy == CommitPolicy::Blur {
            tree.set_text_editing(id, false);
        }
        if policy == CommitPolicy::Enter {
            press(&mut tree, id, KeyCode::Enter);
        }
        tree.set_text_editing(id, true);
        let old = receipts(&tree, id);
        assert!(!old.is_empty());
        assert!(tree.paste_text(id, "!", ChangeSource::Keyboard));
        preedit(&mut tree, id, "字");
        let stamp = tree.capture_ime_commit(id).unwrap();
        let generation = tree.text_value_binding_generation(id);
        tree.set_write_bindings(
            id,
            &[(
                "value".into(),
                WriteBinding {
                    path: PathId(9),
                    commit: policy,
                },
            )],
        );
        assert_ne!(tree.text_value_binding_generation(id), generation);
        assert_eq!(tree.marked_range_utf16(id), None);
        assert_eq!(draft(&tree, id), "");
        assert!(tree.apply_bound_editor_text(id, "B", TextValueOrigin::new(PathId(9), 1)));
        assert!(!tree.commit_ime_text(id, stamp, "stale", ChangeSource::Keyboard));
        assert!(
            !tree
                .dispatch(
                    id,
                    InputEvent::TextCommit("stale".into()),
                    Default::default()
                )
                .consumed
        );
        for receipt in old {
            assert!(!tree.settle_text_edit(receipt));
        }
        undo(&mut tree, id);
        assert_eq!(draft(&tree, id), "B");
        if policy == CommitPolicy::Session {
            assert!(matches!(
                tree.pending_actions().last(),
                Some(UiAction::SetPath {
                    path: PathId(7),
                    phase: EditPhase::Cancel,
                    ..
                })
            ));
        }
    }
}

#[test]
fn late_deferred_receipt_only_settles_metadata_in_the_next_session() {
    for policy in [CommitPolicy::Blur, CommitPolicy::Enter] {
        for composing in [true, false] {
            let (mut tree, id) = editor(policy);
            commit(&mut tree, id, "A");
            if policy == CommitPolicy::Blur {
                tree.set_text_editing(id, false);
            } else {
                press(&mut tree, id, KeyCode::Enter);
            }
            let receipt = receipts(&tree, id).pop().unwrap();
            let tx = receipt.tx();
            tree.set_text_editing(id, true);
            if composing {
                preedit(&mut tree, id, "B");
            } else {
                assert!(tree.paste_text(id, "B", ChangeSource::Keyboard));
            }
            let stamp = tree.capture_ime_commit(id);
            assert!(tree.settle_text_edit(receipt.with_canonical("A")));
            assert_eq!(tree.accepted_text_revision(id), Some(11));
            assert!(!tree.apply_bound_editor_text(
                id,
                "A",
                TextValueOrigin::new(PathId(7), 11).with_settled_tx(tx)
            ));
            assert_eq!(draft(&tree, id), "AB");
            assert_eq!(tree.capture_ime_commit(id), stamp);
            if composing {
                assert!(tree.discard_text_preedit(id, id));
            } else {
                undo(&mut tree, id);
            }
            assert_eq!(draft(&tree, id), "A");
        }
    }
}

#[test]
fn out_of_order_decisions_keep_independent_revision_and_sequence_clocks() {
    for (later, early, accept) in [
        (Rejected, Applied { accepted_rev: 2 }, true),
        (Applied { accepted_rev: 12 }, Rejected, false),
        (
            Applied { accepted_rev: 12 },
            Applied { accepted_rev: 11 },
            false,
        ),
        (Superseded, Applied { accepted_rev: 2 }, true),
    ] {
        let (mut tree, id) = editor(CommitPolicy::Change);
        commit(&mut tree, id, "a");
        commit(&mut tree, id, "b");
        let owner = tree.occupant_id(id).unwrap();
        let mut pending = tree.pending_text_edits(id).collect::<Vec<_>>();
        let b = pending.pop().unwrap();
        let a = pending.pop().unwrap();
        assert_ne!(a.tx(), b.tx());
        assert!(tree.settle_text_edit(b.receipt(owner, later)));
        assert_eq!(
            tree.settle_text_edit(a.receipt(owner, early).with_canonical("A")),
            accept
        );
        assert_eq!(draft(&tree, id), "ab");
        assert_eq!(
            tree.last_text_settlement(id),
            Some((b.seq(), b.tx(), later))
        );
        assert_eq!(
            tree.accepted_text_revision(id),
            Some(if accept { 2 } else { 12 })
        );
        assert_eq!(tree.pending_text_edits(id).len(), 0);
    }
}

#[test]
fn external_revision_never_rolls_back() {
    let (mut tree, id) = editor(CommitPolicy::Change);
    for (revision, expected) in [(10, true), (9, false)] {
        assert_eq!(
            tree.apply_bound_editor_text(
                id,
                &revision.to_string(),
                TextValueOrigin::new(PathId(7), revision).with_external(true)
            ),
            expected
        );
    }
    assert_eq!(draft(&tree, id), "10");
    assert_eq!(tree.accepted_text_revision(id), Some(10));
}

fn canonical_mark(
    base: &str,
    canonical: &str,
    selection: [usize; 2],
    mark: &str,
) -> (UiTree, NodeId) {
    let (mut tree, id) = editor(CommitPolicy::Change);
    commit(&mut tree, id, base);
    assert!(tree.set_visual_text_selection_utf16(
        id,
        [
            (selection[0], Affinity::Upstream),
            (selection[1], Affinity::Downstream)
        ]
    ));
    preedit(&mut tree, id, mark);
    let receipt = receipts(&tree, id).pop().unwrap();
    assert!(tree.settle_text_edit(receipt.with_canonical(canonical)));
    (tree, id)
}

#[test]
fn canonical_rebase_preserves_directed_selection_cancel_and_undo() {
    for cancel in [false, true] {
        let (mut tree, id) = canonical_mark(" abc", "abc", [3, 2], "文");
        assert!(tree.has_deferred_text_update(id));
        if cancel {
            assert!(tree.discard_text_preedit(id, id));
        } else {
            assert!(tree.replace_and_select_utf16(id, id, Utf16Range::new(2, 3), "X", [3, 2]));
            assert_eq!(draft(&tree, id), "aXc");
            assert_eq!(tree.text_edit(id).unwrap().caret(), 1);
            undo(&mut tree, id);
        }
        assert_eq!(draft(&tree, id), "abc");
        let [a, b] = tree.text_edit(id).unwrap().visual_selection();
        assert_eq!(
            (a.byte, b.byte, a.affinity, b.affinity),
            (2, 1, Affinity::Upstream, Affinity::Downstream)
        );
    }
    let (mut tree, id) = canonical_mark("abc ", "abc", [0, 1], "文");
    commit(&mut tree, id, "X");
    assert_eq!(draft(&tree, id), "Xbc");
    let (mut tree, id) = canonical_mark("abc", "aZc", [1, 2], "文");
    assert_eq!(tree.marked_range_utf16(id), None);
    assert!(
        !tree
            .dispatch(
                id,
                InputEvent::TextCommit("late".into()),
                Default::default()
            )
            .consumed
    );
    assert_eq!(draft(&tree, id), "aZc");
}

#[test]
fn deferred_ime_validates_the_canonical_document_on_every_commit_route() {
    use fret_core::text::{BeforeInputPolicy, FilterMode, InputCharset};
    for policy in [
        BeforeInputPolicy::charset(InputCharset::Decimal, FilterMode::Reject),
        BeforeInputPolicy::max_scalars(3, FilterMode::Reject),
    ] {
        for route in 0..4 {
            let (mut tree, id) = canonical_mark("1", "1.0", [1, 1], ".");
            assert!(tree.set_text_before_input(id, Some(policy.clone())));
            let stamp = tree.capture_ime_commit(id).unwrap();
            match route {
                0 => assert!(!tree.commit_ime_text(id, stamp, ".", ChangeSource::Keyboard)),
                1 => assert!(
                    !tree
                        .dispatch(id, InputEvent::TextCommit(".".into()), Default::default())
                        .consumed
                ),
                2 => assert!(!tree.replace_and_select_utf16(
                    id,
                    id,
                    Utf16Range::new(1, 2),
                    ".",
                    [2, 2]
                )),
                _ => tree.set_text_editing(id, false),
            }
            assert_eq!(draft(&tree, id), "1.0");
            assert_eq!(tree.marked_range_utf16(id), None);
            assert_eq!(tree.pending_text_edits(id).len(), 0);
        }
    }
}

#[test]
fn policy_only_rebind_and_removal_invalidate_an_unchanged_clipboard_request() {
    for remove in [false, true] {
        let (mut tree, id) = editor(CommitPolicy::Change);
        let stroke = KeyStroke::logical(
            KeyCode::Character("v".into()),
            tree.shortcut_platform().primary_modifiers(),
        );
        let request = tree
            .dispatch(
                id,
                InputEvent::KeyDown {
                    stroke,
                    repeat: false,
                },
                Default::default(),
            )
            .clipboard
            .unwrap();
        if remove {
            tree.set_write_bindings(id, &[]);
        } else {
            bind_value(&mut tree, id, CommitPolicy::Blur);
        }
        assert!(!tree.apply_clipboard_paste(request, "stale"));
        assert_eq!(draft(&tree, id), "");
    }
}

#[test]
fn failed_publication_discards_rebind_authority_and_receipts_together() {
    let (mut tree, id) = editor(CommitPolicy::Change);
    commit(&mut tree, id, "A");
    let receipt = receipts(&tree, id).pop().unwrap();
    let before = tree.text_value_binding_generation(id);
    for success in [false, true] {
        tree.begin_editor_publication();
        assert!(tree.settle_text_edit(receipt.clone()));
        tree.set_text_authoritative(id, "uncommitted").unwrap();
        tree.set_write_bindings(
            id,
            &[(
                "value".into(),
                WriteBinding {
                    path: PathId(9),
                    commit: CommitPolicy::Change,
                },
            )],
        );
        let gen_b = tree.text_value_binding_generation(id).unwrap();
        assert!(!tree.apply_bound_editor_text(
            id,
            "B",
            TextValueOrigin::new(PathId(9), 1).with_binding_generation(gen_b)
        ));
        assert_eq!(draft(&tree, id), "A");
        assert_eq!(tree.pending_text_edits(id).len(), 1);
        assert_eq!(tree.accepted_text_revision(id), None);
        tree.finish_editor_publication(success);
        if success {
            assert_eq!(tree.text_value_binding_generation(id), Some(gen_b));
            assert_eq!(draft(&tree, id), "B");
            assert_eq!(tree.accepted_text_revision(id), Some(1));
            assert_eq!(tree.pending_text_edits(id).len(), 0);
        } else {
            assert_eq!(tree.text_value_binding_generation(id), before);
            assert_eq!(tree.text_value_binding(id).unwrap().path, PathId(7));
            assert_eq!(draft(&tree, id), "A");
            assert_eq!(tree.pending_text_edits(id).len(), 1);
            assert_eq!(tree.accepted_text_revision(id), None);
        }
    }
}
