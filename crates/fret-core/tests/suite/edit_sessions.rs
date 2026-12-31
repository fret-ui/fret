use fret_core::behaviors::edit_session::{
    ControlledValue, CoreEditProposal, EditSession, TransactionBatch, TransactionEntry,
    TransactionReceipt, TransactionSink, TransactionTargetReceipt, TransactionTargetStatus,
};
use fret_core::{
    ChangeReason, ChangeSource, EditMode, EditPhase, NodeKind, NodeStyle, SeatId, TransactionId,
    UiTree, UiValue,
};

#[test]
fn phase_changes_preserve_the_proposal_and_all_writer_credentials() {
    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Box, NodeStyle::default());
    let proposal = CoreEditProposal::relative(
        TransactionId::allocate(),
        EditPhase::Commit,
        2.5,
        ChangeReason::Drag,
        SeatId(4),
        tree.surface_origin(node),
    )
    .with_occupant(tree.occupant_id(node).unwrap())
    .with_writer(fret_core::WriterAuthority::ControlledRequest)
    .with_address_revision(17)
    .with_readback_prop("value");
    let begin = proposal.clone().with_phase(EditPhase::Begin);
    assert_eq!(begin.phase(), EditPhase::Begin);
    assert_eq!(begin.with_phase(EditPhase::Commit), proposal);
}

#[test]
fn focused_raw_drafts_survive_external_observation_and_rejected_commits() {
    for raw in ["-", "0.", "0.0"] {
        let mut value = ControlledValue::new("12", ChangeSource::Programmatic);
        value.stage_draft(raw);
        assert!(value.observe_external("31", 1, ChangeSource::Agent));
        assert_eq!((value.accepted, *value.displayed()), ("31", raw));
        let first = TransactionId(1);
        let retry = TransactionId(2);
        assert!(value.begin_commit(first, raw));
        assert!(!value.begin_commit(retry, "other commit"));
        assert!(value.observe_external("32", 2, ChangeSource::Agent));
        assert_eq!(*value.displayed(), raw);
        assert!(value.settle_rejected(first));
        let rejected = value.clone();
        assert!(!value.settle_rejected(first));
        assert!(!value.settle_accepted(first, "stale", 10, ChangeSource::Mouse));
        assert!(!value.begin_commit(first, "replayed"));
        assert_eq!(value, rejected);
        assert!(value.begin_commit(retry, raw));
        assert!(value.settle_accepted(retry, "0", 3, ChangeSource::Keyboard));
        assert_eq!(
            (*value.displayed(), value.revision, value.source),
            ("0", 3, ChangeSource::Keyboard)
        );
        assert!(value.draft.is_none());
        let accepted = value.clone();
        assert!(!value.settle_rejected(retry));
        assert!(!value.settle_accepted(retry, "replayed", 10, ChangeSource::Mouse));
        assert!(!value.begin_commit(first, raw));
        assert_eq!(value, accepted);
    }
}

#[test]
fn a_late_receipt_retires_only_its_commit() {
    for stage_newer in [false, true] {
        let mut value = ControlledValue::new("10", ChangeSource::Programmatic);
        assert!(value.begin_commit(TransactionId(1), "0."));
        if stage_newer {
            value.stage_draft("-");
        }
        assert!(value.observe_external("40", 4, ChangeSource::Agent));
        assert!(!value.observe_external("30", 3, ChangeSource::Programmatic));
        assert!(value.settle_accepted(TransactionId(1), "0", 2, ChangeSource::Keyboard));
        assert_eq!(value.accepted, "40");
        assert_eq!(value.source, ChangeSource::Agent);
        assert_eq!(*value.displayed(), if stage_newer { "-" } else { "40" });
        assert!(value.begin_commit(TransactionId(2), "0.0"));
        value.cancel_draft();
        assert!(!value.settle_accepted(TransactionId(2), "0", 5, ChangeSource::Keyboard));
        assert_eq!(*value.displayed(), "40");
    }
}

#[test]
fn a_session_needs_no_default_or_clone_for_its_values() {
    struct Baseline(u32);
    struct Draft(u32);

    let mut session = EditSession::<Baseline, Draft>::default();
    let tx = TransactionId(1);
    assert!(session.begin(tx, Baseline(10), Draft(0)));
    assert!(session.update_live(tx, Draft(5)));
    let (baseline, draft) = session.commit(tx).unwrap();
    assert_eq!((baseline.0, draft.0), (10, 5));
    assert!(session.cancel(tx).is_none());
}

#[test]
fn all_short_edit_session_traces_settle_each_begin_at_most_once() {
    // Every five-command history over two IDs and all four lifecycle operations.
    for mut trace in 0..8u32.pow(5) {
        let mut session = EditSession::default();
        let mut starts = Vec::new();
        let mut terminals = Vec::new();
        let mut active = None;
        for step in 0..5 {
            let tx = TransactionId(u64::from(trace % 2));
            let op = trace / 2 % 4;
            trace /= 8;
            let matching = active.filter(|&(current, _, _, _)| current == tx);
            match op {
                0 => {
                    let start = active.is_none()
                        && starts
                            .last()
                            .is_none_or(|last: &TransactionId| last.0 < tx.0);
                    assert_eq!(session.begin(tx, 10 + step, 0), start);
                    if start {
                        starts.push(tx);
                        active = Some((tx, 10 + step, 0, EditPhase::Begin));
                    }
                }
                1 => {
                    assert_eq!(session.update_live(tx, step + 1), matching.is_some());
                    if let Some((_, baseline, _, _)) = matching {
                        active = Some((tx, baseline, step + 1, EditPhase::Live));
                    }
                }
                2 => assert_eq!(
                    session.commit(tx),
                    matching.map(|(_, baseline, draft, _)| (baseline, draft))
                ),
                _ => assert_eq!(
                    session.cancel(tx),
                    matching.map(|(_, baseline, _, _)| baseline)
                ),
            }
            if op >= 2 && matching.is_some() {
                assert!(!terminals.contains(&tx));
                terminals.push(tx);
                active = None;
            }
            assert_eq!(session.is_active(), active.is_some());
            assert_eq!(session.active_tx(), active.map(|(tx, _, _, _)| tx));
            assert_eq!(
                session.baseline().copied(),
                active.map(|(_, baseline, _, _)| baseline)
            );
            assert_eq!(
                session.draft().copied(),
                active.map(|(_, _, draft, _)| draft)
            );
            assert_eq!(session.phase(), active.map(|(_, _, _, phase)| phase));
        }
        if let Some((tx, baseline, _, _)) = active {
            assert_eq!(session.cancel(tx), Some(baseline));
            terminals.push(tx);
            assert!(session.commit(tx).is_none());
        }
        assert_eq!(starts, terminals);
    }
}

#[derive(Debug)]
struct NumericDocument {
    values: [f64; 2],
    preview: Option<[f64; 2]>,
    undo: Vec<[f64; 2]>,
    edit: EditSession<[f64; 2], [f64; 2]>,
    receipt: Option<TransactionReceipt<usize, f64>>,
    reject_second: bool,
    staged_targets: usize,
}

impl TransactionSink<TransactionBatch<usize, f64>> for NumericDocument {
    type Receipt = TransactionReceipt<usize, f64>;
    type Rejection = ();

    fn apply(
        &mut self,
        batch: TransactionBatch<usize, f64>,
    ) -> Result<Self::Receipt, Self::Rejection> {
        let phase = batch.entries()[0].phase();
        let terminal = matches!(phase, EditPhase::Commit | EditPhase::Cancel);
        let baseline = match phase {
            EditPhase::Begin => self
                .edit
                .begin(batch.tx(), self.values, self.values)
                .then_some(self.values),
            EditPhase::Live => self
                .edit
                .baseline()
                .copied()
                .filter(|_| self.edit.active_tx() == Some(batch.tx())),
            EditPhase::Commit => self.edit.commit(batch.tx()).map(|(baseline, _)| baseline),
            EditPhase::Cancel => self.edit.cancel(batch.tx()),
        };
        let Some(baseline) = baseline else {
            return self
                .receipt
                .as_ref()
                .filter(|receipt| receipt.tx() == batch.tx())
                .map(|receipt| {
                    TransactionReceipt::new(
                        receipt.tx(),
                        receipt.targets().iter().cloned().collect(),
                        false,
                    )
                })
                .ok_or(());
        };
        for entry in batch.entries() {
            assert_eq!(*entry.expected_baseline(), baseline[*entry.address()]);
        }
        let mut staged = self.values;
        self.staged_targets = 0;
        let prepared = batch.prepare(
            |&address| self.values.get(address).copied(),
            |entry| {
                if phase == EditPhase::Commit && self.reject_second && *entry.address() == 1 {
                    return None;
                }
                let proposed = match entry.mode() {
                    EditMode::RelativeDelta(delta) => entry.expected_baseline() + delta,
                    EditMode::Absolute(UiValue::F64(value)) => *value,
                    _ => return None,
                };
                staged[*entry.address()] = proposed;
                self.staged_targets += 1;
                Some(proposed)
            },
        );
        self.preview = None;
        let receipt = match prepared {
            Ok(preview) => {
                let undo_recorded = phase == EditPhase::Commit && staged != self.values;
                if undo_recorded {
                    self.undo.push(std::mem::replace(&mut self.values, staged));
                }
                if phase == EditPhase::Live {
                    assert!(self.edit.update_live(batch.tx(), staged));
                    self.preview = Some(staged);
                }
                TransactionReceipt::new(
                    batch.tx(),
                    batch
                        .entries()
                        .iter()
                        .zip(preview)
                        .map(|(entry, canonical)| {
                            TransactionTargetReceipt::new(
                                *entry.address(),
                                Some(canonical),
                                TransactionTargetStatus::Accepted,
                            )
                        })
                        .collect(),
                    undo_recorded,
                )
            }
            Err(rejected) => rejected,
        };
        if terminal {
            self.receipt = Some(receipt.clone());
        }
        Ok(receipt)
    }
}

#[test]
fn multi_target_scrub_commits_once_or_discards_all_provisional_writes() {
    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Box, NodeStyle::default());
    let tx = TransactionId(1);
    let batch = |phase, baselines: [f64; 2], delta| {
        let origin = CoreEditProposal::relative(
            tx,
            phase,
            delta,
            ChangeReason::Drag,
            SeatId(4),
            tree.surface_origin(node),
        )
        .with_occupant(tree.occupant_id(node).unwrap());
        assert_eq!(origin.relative_delta(), Some(delta));
        assert_eq!(
            origin.is_terminal(),
            matches!(phase, EditPhase::Commit | EditPhase::Cancel)
        );
        TransactionBatch::new(
            &origin,
            baselines
                .into_iter()
                .enumerate()
                .map(|(address, expected_baseline)| {
                    TransactionEntry::new(
                        address,
                        expected_baseline,
                        origin.mode().clone(),
                        origin.phase(),
                    )
                }),
        )
    };

    for (phase, external, reject_second, expected, expected_undo) in [
        (EditPhase::Commit, None, false, [15.0, 35.0], 1),
        (EditPhase::Commit, Some(40.0), false, [10.0, 40.0], 0),
        (EditPhase::Commit, None, true, [10.0, 30.0], 0),
        (EditPhase::Cancel, None, false, [10.0, 30.0], 0),
    ] {
        let mut document = NumericDocument {
            values: [10.0, 30.0],
            preview: None,
            undo: Vec::new(),
            edit: EditSession::default(),
            receipt: None,
            reject_second,
            staged_targets: 0,
        };
        let mut session = EditSession::default();
        assert!(session.begin(tx, document.values, 0.0));
        let begin = batch(
            EditPhase::Begin,
            *session.baseline().unwrap(),
            *session.draft().unwrap(),
        );
        let inline_check = batch(
            EditPhase::Begin,
            *session.baseline().unwrap(),
            *session.draft().unwrap(),
        );
        assert!(!inline_check.into_parts().4.spilled());
        assert!(!document.apply(begin).unwrap().undo_recorded());
        for (delta, expected_preview) in [(2.0, [12.0, 32.0]), (5.0, [15.0, 35.0])] {
            assert!(session.update_live(tx, delta));
            let live = batch(
                EditPhase::Live,
                *session.baseline().unwrap(),
                *session.draft().unwrap(),
            );
            assert!(!document.apply(live).unwrap().undo_recorded());
            assert_eq!(document.preview, Some(expected_preview));
            assert_eq!(document.values, [10.0, 30.0]);
        }
        if let Some(external) = external {
            document.values[1] = external;
        }
        let (baseline, delta) = if phase == EditPhase::Commit {
            session.commit(tx).unwrap()
        } else {
            (session.cancel(tx).unwrap(), 0.0)
        };
        let terminal = batch(phase, baseline, delta);
        assert_eq!(
            (
                terminal.tx(),
                terminal.seat(),
                terminal.surface(),
                terminal.reason()
            ),
            (tx, SeatId(4), tree.surface_origin(node), ChangeReason::Drag)
        );
        let receipt = document.apply(terminal.clone()).unwrap();
        assert_eq!(receipt.tx(), tx);
        assert_eq!(document.values, expected);
        assert_eq!(document.preview, None);
        assert_eq!(document.undo.len(), expected_undo);
        assert_eq!(receipt.undo_recorded(), expected_undo == 1);
        for target in receipt.targets() {
            assert_eq!(target.canonical(), Some(&expected[*target.address()]));
            let status = match (external.is_some(), reject_second, *target.address()) {
                (true, _, 1) => TransactionTargetStatus::Conflict,
                (true, _, _) | (_, true, _) => TransactionTargetStatus::Rejected,
                _ => TransactionTargetStatus::Accepted,
            };
            assert_eq!(target.status(), status);
        }
        if reject_second {
            assert_eq!(document.staged_targets, 1);
        }
        if external.is_some() {
            assert_eq!(document.staged_targets, 0);
        }
        if expected_undo == 1 {
            assert_eq!(document.undo, [[10.0, 30.0]]);
        }
        assert!(!document.apply(terminal).unwrap().undo_recorded());
        assert_eq!(document.undo.len(), expected_undo);
        assert!(session.commit(tx).is_none());
    }
}

#[test]
fn batch_preflight_checks_addresses_and_supports_mixed_modes() {
    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Box, NodeStyle::default());
    let proposal = CoreEditProposal::absolute(
        TransactionId(1),
        EditPhase::Commit,
        UiValue::F64(17.0),
        ChangeReason::Typing,
        SeatId::PRIMARY,
        tree.surface_origin(node),
    );
    assert_eq!(proposal.absolute_value(), Some(&UiValue::F64(17.0)));
    assert_eq!(proposal.relative_delta(), None);
    let batch = TransactionBatch::new(
        &proposal,
        [
            TransactionEntry::new(0, 10.0, proposal.mode().clone(), proposal.phase()),
            TransactionEntry::new(1, 10.0, EditMode::RelativeDelta(2.0), proposal.phase()),
        ],
    );
    let values = batch
        .prepare(
            |_| Some(10.0),
            |entry| match entry.mode() {
                EditMode::Absolute(UiValue::F64(value)) => Some(*value),
                EditMode::RelativeDelta(delta) => Some(entry.expected_baseline() + delta),
                _ => None,
            },
        )
        .unwrap();
    assert_eq!(values.as_slice(), [17.0, 12.0]);
    let (_, _, _, _, mut entries) = batch.into_parts();
    entries[1] = TransactionEntry::new(0, 10.0, EditMode::RelativeDelta(2.0), proposal.phase());
    let batch = TransactionBatch::new(&proposal, entries);
    let rejection = batch
        .prepare(
            |_| Some(10.0),
            |_| panic!("a duplicate address must fail preflight"),
        )
        .unwrap_err();
    assert!(
        rejection
            .targets()
            .iter()
            .all(|target| target.status() == TransactionTargetStatus::Rejected)
    );
    let unavailable = batch
        .prepare(
            |_| None,
            |_| panic!("a missing address must fail preflight"),
        )
        .unwrap_err();
    assert!(unavailable.targets().iter().all(|target| target.status()
        == TransactionTargetStatus::Conflict
        && target.canonical().is_none()));
}
