use super::*;
use dopesheet::{
    CaptureEffect, ClockBinding, ClockGroupId, CommitDecision, CommitKind, CommitPolicy, EditDelta,
    HistoryPolicy, HoverTarget, RangeBarConfig, SeekCause, TimeBounds, TimelineInput, TimelineKey,
    transaction::EditOp,
};

#[test]
fn hover_and_selection_only_change_sparse_interaction_in_both_views() {
    let mut e = Editor::new(true);
    let peer = e.s.add_pane(viewport()).unwrap();
    e.s.set_view_mode(ViewMode::Split {
        split_ratio: 0.5,
        y_mode: YAxisMode::Raw,
    })
    .unwrap();
    e.s.rebuild_all_panes().unwrap();
    let s = e.s.snapshot();
    let rev = s.layer_revisions;
    let keys = s.dopesheet_keys.as_ptr();
    let curves = s.curve_segments.as_ptr();
    let key = s.dopesheet_keys[0];
    assert!(!s.curve_segments.is_empty());
    for selected in [false, true] {
        if selected {
            e.down(key.x_px, key.row_y_px);
            e.up(key.x_px, key.row_y_px);
        } else {
            e.drag(key.x_px, key.row_y_px);
        }
        let update = e.s.update_snapshot_detailed().unwrap();
        assert!(!update.full_rebuild);
        let l = update.layers;
        assert!(!l.geometry && !l.rows && !l.curves && !l.ruler, "{l:?}");
        assert!(if selected { l.selection } else { l.hover });
        let s = update.snapshot;
        assert_eq!(rev.static_content, s.layer_revisions.static_content);
        assert_eq!(rev.storage, s.layer_revisions.storage);
        assert_eq!(keys, s.dopesheet_keys.as_ptr());
        assert_eq!(curves, s.curve_segments.as_ptr());
        let state = e.s.active_projection().interaction;
        assert_eq!(state.is_dopesheet_key_selected(0), selected);
        assert_eq!(state.is_graph_key_selected(0), selected);
        if !selected {
            assert_eq!(
                state.hovered,
                Some(HoverTarget::Key {
                    track_id: key.track_id,
                    key_id: key.key_id
                })
            );
            assert_eq!(state.hovered_indices.dopesheet_key, Some(0));
            assert_eq!(state.hovered_indices.graph_key, Some(0));
        }
        e.s.rebuild_pane(peer).unwrap();
        let sibling = e.s.pane_projection(peer).unwrap().interaction;
        assert!(sibling.hovered.is_none() && sibling.selected_dopesheet_keys.is_empty());
    }
}

#[test]
fn deferred_split_keeps_the_plan_for_review_until_publication() {
    let mut e = Editor::new(false);
    e.s.set_commit_policy(CommitPolicy::External);
    assert!(e.s.split_clip(e.clip, Tick(160)).unwrap().is_empty());
    let plan = e.s.pending_transaction().unwrap().edit_plan().unwrap();
    assert_eq!(plan.splits.len(), 1);
    assert_eq!(e.s.doc().clip(e.clip).unwrap().duration, Tick(100));
    e.s.reject_pending().unwrap();
    e.s.set_commit_policy(CommitPolicy::Immediate);
    assert_eq!(e.s.split_clip(e.clip, Tick(160)).unwrap().len(), 1);
    assert_eq!(e.s.doc().clip(e.clip).unwrap().duration, Tick(50));
}

#[test]
fn deferred_drag_rejection_and_acceptance_release_capture_and_refresh_peers() {
    let mut e = Editor::new(true);
    let peer = e.s.add_pane(viewport()).unwrap();
    e.s.set_commit_policy(CommitPolicy::External);
    e.s.set_history_policy(HistoryPolicy::External);
    for accept in [false, true] {
        e.down(100., 40.);
        e.drag(130., 40.);
        let proposal = e.up(130., 40.);
        assert!(!proposal.document_changed && proposal.committed.is_none());
        // Pointer capture releases immediately on PointerUp when entering awaiting-commit.
        assert!(proposal.capture_released);
        let tx = e.s.pending_transaction().unwrap();
        assert_eq!(tx.origin(), Some(e.s.active_pane()));
        assert!(tx.preview_stamp().is_some());
        assert_eq!(e.times()[0], Tick(100));
        e.s.rebuild_pane(peer).unwrap();
        assert_eq!(
            e.s.pane_projection(peer).unwrap().snapshot.dopesheet_keys[0].tick,
            Tick(130)
        );
        if accept {
            let published = e.s.accept_pending().unwrap().unwrap();
            assert_eq!(published.summary.kind, CommitKind::Moved);
            assert!(published.undo.is_some());
            assert_eq!(e.s.take_pending_capture_release(), CaptureEffect::NoChange);
        } else {
            let _ = e.s.reject_pending().unwrap();
        }
        assert_eq!(e.s.take_pending_capture_release(), CaptureEffect::NoChange);
        assert!(e.input.captured_pointer(&e.s).is_none());
        assert!(e.s.pending_transaction().is_none());
        assert!(e.s.doc().preview().active_lease().is_none());
        assert_eq!(e.times()[0], Tick(if accept { 130 } else { 100 }));
        e.s.rebuild_pane(peer).unwrap();
        assert_eq!(
            e.s.pane_projection(peer).unwrap().snapshot.dopesheet_keys[0].tick,
            e.times()[0]
        );
    }
    assert!(!e.s.can_undo() && e.s.take_undo_record().is_none());
}

#[test]
fn controlled_input_and_synchronous_gate_keep_approval_separate_from_undo() {
    let mut e = Editor::new(false);
    e.down(100., 40.);
    e.up(100., 40.);
    e.s.set_commit_policy(CommitPolicy::External);
    e.s.set_history_policy(HistoryPolicy::External);
    let delete = || TimelineInput::KeyDown {
        key: TimelineKey::Delete,
        modifiers: Default::default(),
    };
    let mut outcome = e.s.handle_input(delete()).unwrap();
    assert!(outcome.committed.is_none());
    assert!(e.s.apply_input_outcome(&mut outcome).unwrap().is_none());
    assert_eq!(
        e.s.pending_transaction().unwrap().kind(),
        CommitKind::Deleted
    );
    assert_eq!(e.times().len(), 2);
    e.s.reject_pending().unwrap();
    for decision in [CommitDecision::Reject, CommitDecision::Accept] {
        let mut calls = 0;
        let (effect, publication) =
            e.s.dispatch_input_with_gate(delete(), |tx| {
                calls += 1;
                assert_eq!(tx.kind(), CommitKind::Deleted);
                decision
            })
            .unwrap();
        assert_eq!(calls, 1);
        assert!(e.s.pending_transaction().is_none());
        assert_eq!(
            effect.committed.is_some(),
            decision == CommitDecision::Accept
        );
        if let Some(tx) = publication {
            assert_eq!(e.times(), [Tick(200)]);
            let redo = e.s.replay_undo(tx.undo.unwrap()).unwrap().undo.unwrap();
            assert!(redo.is_redo());
        }
        assert_eq!(e.times(), [Tick(100), Tick(200)]);
    }
    assert_eq!(e.s.commit_policy(), CommitPolicy::External);
    assert_eq!(e.s.history_policy(), HistoryPolicy::External);
    assert_eq!(e.s.pending_undo_count(), 0);
}

#[test]
fn external_stack_keeps_fifo_order_and_recovers_out_of_order_undo() {
    let mut e = Editor::new(false);
    let add = |s: &DopesheetSession| {
        EditDelta::new(
            s.doc(),
            vec![EditOp::AddTrack {
                parent: None,
                kind: TrackKind::Group,
            }],
        )
    };
    e.s.set_history_policy(HistoryPolicy::External);
    for label in ["First", "Second", "Third"] {
        e.s.apply_edit(&add(&e.s), label).unwrap();
    }
    let first = e.s.take_undo_record().unwrap();
    assert_eq!(first.label(), "First");
    let mut stack: Vec<_> = e.s.drain_undo_records().collect();
    assert_eq!(stack[0].label(), "Second");
    assert_eq!(stack[1].label(), "Third");
    e.s.set_commit_policy(CommitPolicy::External);
    let tx =
        e.s.apply_external_delta(&add(&e.s), CommitKind::Inserted, "Engine")
            .unwrap()
            .unwrap();
    assert!(e.s.pending_transaction().is_none() && e.s.take_undo_record().is_none());
    let (_, first) = e.s.try_replay_undo(first).unwrap_err();
    assert_eq!(e.s.doc().tracks().count(), 6);
    e.s.replay_undo(tx.undo.unwrap()).unwrap();
    while let Some(record) = stack.pop() {
        e.s.replay_undo(record).unwrap();
    }
    let redo = e.s.try_replay_undo(*first).unwrap().undo.unwrap();
    assert_eq!(e.s.doc().tracks().count(), 2);
    e.s.replay_undo(redo).unwrap();
    assert_eq!(e.s.doc().tracks().count(), 3);
}

#[test]
fn seek_revisions_follow_bound_clocks_even_for_same_tick_seeks() {
    let mut e = Editor::new(true);
    let s = &mut e.s;
    let shared = s.active_pane();
    let a = s.add_pane(viewport()).unwrap();
    let b = s.add_pane(viewport()).unwrap();
    let external = s.add_pane(viewport()).unwrap();
    for id in [a, b] {
        s.set_clock_binding(id, ClockBinding::Group(ClockGroupId(3)))
            .unwrap();
    }
    s.set_clock_binding(external, ClockBinding::External)
        .unwrap();
    s.activate_pane(external).unwrap();
    s.play();
    assert!(!s.needs_tick());
    s.activate_pane(a).unwrap();
    s.play();
    s.set_playhead(Tick(100));
    let revision = s.playhead_seek_revision();
    s.set_playhead(Tick(100));
    assert_eq!(s.playhead_seek_revision(), revision + 1);
    assert_eq!(s.last_seek_cause(), Some(SeekCause::Programmatic));
    s.step_frames(1).unwrap();
    assert_eq!(s.last_seek_cause(), Some(SeekCause::FrameStep));
    let revisions = s.transport_revisions();
    let mut steps = Vec::new();
    s.step_playback_into(0.1, &mut steps).unwrap();
    assert_eq!(steps.len(), 3);
    assert!(steps.iter().all(|step| step.session_id != external));
    assert_eq!(revisions, s.transport_revisions());
    let position = s.playhead();
    s.activate_pane(b).unwrap();
    assert_eq!(s.playhead(), position);
    assert_eq!(s.playhead_seek_revision(), revisions.seek);
    s.activate_pane(shared).unwrap();
    assert_eq!(s.clock_binding(shared).unwrap(), ClockBinding::Shared);
    assert_eq!(s.playhead(), TickReal::ZERO);
    assert!(!s.is_playing() && s.needs_tick());
}

#[test]
fn range_bars_drag_from_the_original_window_and_obey_capture() {
    let mut e = Editor::new(false);
    let cfg = RangeBarConfig {
        track_px: 400.,
        min_thumb_px: 10.,
        handle_hit_px: 4.,
    };
    let time = TimeBounds::new(TickReal::ZERO, Tick(1600).into());
    let values = [-10., 10.];
    let middle = |g: dopesheet::RangeBarGeometry| g.body_hit.0.midpoint(g.body_hit.1);
    let x = middle(e.s.time_range_bar(time, cfg).unwrap());
    let y = middle(e.s.value_range_bar(values, cfg).unwrap());
    let t = e.s.begin_time_range_drag(time, cfg, x).unwrap().unwrap();
    let v = e.s.begin_value_range_drag(values, cfg, y).unwrap().unwrap();
    e.down(100., 40.);
    assert!(
        e.s.apply_time_range_drag(&t, x + 25., Tick(1).into())
            .is_err()
    );
    e.up(100., 40.);
    let start = e.s.viewport().value_min;
    for offset in [25., 50.] {
        assert!(
            e.s.apply_time_range_drag(&t, x + offset, Tick(1).into())
                .unwrap()
        );
        assert!(e.s.apply_value_range_drag(&v, y + offset, 0.01).unwrap());
    }
    assert_eq!(e.s.viewport().time_min, Tick(200).into());
    assert!((e.s.viewport().value_min - start - 2.5).abs() < 1e-6);
    assert!(e.s.jump_time_range_bar(time, cfg, 0.).unwrap());
    assert!(e.s.jump_value_range_bar(values, cfg, 0.).unwrap());
    assert_eq!(e.s.viewport().time_min, TickReal::ZERO);
    assert_eq!(e.s.viewport().value_min, -10.);
}
