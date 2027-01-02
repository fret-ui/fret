//! End-to-end hostless routing, projection and persistence checks.
#![forbid(unsafe_code)]
use dopesheet::{
    ClipId, DocId, FLICKS_PER_SECOND, FrameRate, PayloadId, Tick, TickRange, TickReal, TrackId,
    binary::DecodeLimits,
    curve::{KeyTangent, TangentMode},
    interaction::{LoopMode, SnapConfig},
    model::{Clip, ClipTrack, CurveKey, CurveTrack, TimelineDoc, TrackKind, TrackProperties},
    view::{ViewMode, Viewport2D, YAxisMode},
};
use fret_base::BaseRuntime;
use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, OccupantId, PointerButton, PointerId,
    PseudoState, UiTree, UiValue,
};
use fret_data::{
    DataStore, blueprint::parse_blueprint_with_tags, patch::mount_blueprint_with_tags,
};
use fret_dopesheet::{
    DOPESHEET_TAGS, DopesheetA11ySummary, DopesheetInput, DopesheetMount, DopesheetOutcome,
    DopesheetPanes, DopesheetSession, tighten_decode_limits,
};
use fret_render::Rect;

fn viewport() -> Viewport2D {
    Viewport2D {
        time_spanned: 400.,
        canvas_px: (400., 160.),
        ..Default::default()
    }
}

fn document() -> (TimelineDoc, TrackId, ClipId) {
    let mut doc = TimelineDoc::new(DocId(43));
    let mut curve = CurveTrack::default();
    for (x, y) in [(100, 0.), (200, 1.)] {
        curve
            .insert_key(CurveKey::new(
                Tick(x),
                y,
                KeyTangent {
                    in_dt: -20.,
                    in_dv: -0.2,
                    out_dt: 20.,
                    out_dv: 0.2,
                    tangent_mode: TangentMode::Free,
                    ..Default::default()
                },
            ))
            .unwrap();
    }
    let track = doc.add_track(None, TrackKind::Curve(curve)).unwrap();
    doc.set_track_properties(
        track,
        TrackProperties {
            name: "Height".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let video = doc
        .add_track(None, TrackKind::Clip(ClipTrack::default()))
        .unwrap();
    let clip = doc
        .add_clip(
            video,
            Clip::new(
                TickRange::try_new(Tick(110), Tick(100)).unwrap(),
                Tick(1000),
                FrameRate::default(),
                PayloadId(1),
            )
            .unwrap(),
        )
        .unwrap();
    (doc, track, clip)
}

struct Editor {
    s: DopesheetSession,
    input: DopesheetInput,
    track: TrackId,
    clip: ClipId,
}

impl Editor {
    fn new(shared: bool) -> Self {
        let (doc, track, clip) = document();
        let mut s = if shared {
            DopesheetSession::multi_view(doc, viewport()).unwrap()
        } else {
            DopesheetSession::from_doc(doc, viewport()).unwrap()
        };
        s.set_snap_config(SnapConfig {
            enabled_time: false,
            ..Default::default()
        });
        Self {
            s,
            input: DopesheetInput::new(),
            track,
            clip,
        }
    }

    fn send(&mut self, event: InputEvent, m: Modifiers) -> DopesheetOutcome {
        self.input
            .handle_event(&mut self.s, Rect::new(10., 20., 400., 160.), &event, m)
            .unwrap()
    }

    fn event(&mut self, event: InputEvent) -> DopesheetOutcome {
        self.send(event, Modifiers::default())
    }

    fn routed(&mut self, tree: &UiTree, pane: OccupantId, event: InputEvent) -> DopesheetOutcome {
        self.input
            .handle_tree_event(&mut self.s, tree, pane, &event)
            .unwrap()
    }

    fn down(&mut self, x: f32, y: f32) -> DopesheetOutcome {
        self.event(down(x, y))
    }

    fn up(&mut self, x: f32, y: f32) -> DopesheetOutcome {
        self.event(up(x, y))
    }

    fn drag(&mut self, x: f32, y: f32) -> DopesheetOutcome {
        self.event(motion(x, y))
    }

    fn key(&mut self, key: KeyCode) -> DopesheetOutcome {
        self.event(press(key, Modifiers::default()))
    }

    fn shortcut(&mut self, k: &str, shift: bool) -> DopesheetOutcome {
        self.event(press(
            KeyCode::Character(k.into()),
            Modifiers {
                ctrl: true,
                shift,
                ..Default::default()
            },
        ))
    }

    fn times(&self) -> &[Tick] {
        self.s.doc().curve_track(self.track).unwrap().times()
    }
}

fn point(x: f32, y: f32) -> [f32; 2] {
    [x + 10., y + 20.]
}

#[test]
fn retime_cage_previews_multiple_tracks_in_siblings_then_cancels_or_commits() {
    use dopesheet::{interaction::CaptureEffect, transaction::CommitKind};
    let mut e = Editor::new(true);
    let mut other = CurveTrack::default();
    other
        .insert_key(CurveKey::new(Tick(150), 0.5, KeyTangent::default()))
        .unwrap();
    let second =
        e.s.doc_mut()
            .unwrap()
            .add_track(None, TrackKind::Curve(other))
            .unwrap();
    e.s.reconcile_external_doc_edit().unwrap();
    let peer =
        e.s.add_pane(Viewport2D {
            canvas_px: (200., 160.),
            mode: ViewMode::GraphEditor {
                y_mode: YAxisMode::Raw,
            },
            ..viewport()
        })
        .unwrap();
    e.shortcut("a", false);
    e.s.set_retime_cage_enabled(true).unwrap();
    e.s.rebuild_all_panes().unwrap();
    let cage = e.s.snapshot().retime_cage_px.unwrap();
    let (top, bottom) = cage.sheet_y_range_px.unwrap();
    let y = top.midpoint(bottom);
    let x = cage.x1;
    let peer_key = |s: &DopesheetSession| {
        let snapshot = s.pane_projection(peer).unwrap().snapshot;
        snapshot
            .graph_keys
            .iter()
            .find(|k| k.track_id == second)
            .unwrap()
            .position_px[0]
    };
    for commit in [false, true] {
        assert!(matches!(e.down(x, y).capture, CaptureEffect::Acquire(_)));
        assert!(e.drag(x + 40., y).needs_redraw);
        e.s.rebuild_all_panes().unwrap();
        assert_eq!(e.s.snapshot().retime_cage_px.unwrap().x1, x + 40.);
        assert_eq!(peer_key(&e.s), 85.);
        assert_eq!(e.times(), [Tick(100), Tick(200)]);
        if commit {
            let outcome = e.up(x + 40., y);
            assert!(matches!(outcome.capture, CaptureEffect::Release(_)));
            let summary = outcome.committed.unwrap();
            assert_eq!(summary.kind, CommitKind::Retimed);
            // The receipt includes all three targets, including the anchored key.
            assert_eq!(summary.counts.keys, 3);
            assert_eq!(e.s.last_commit(), Some(&summary));
            assert_eq!(e.times(), [Tick(100), Tick(240)]);
            assert_eq!(e.s.doc().curve_track(second).unwrap().times(), [Tick(170)]);
            assert!(e.s.undo().unwrap());
        } else {
            let cancelled = e.input.cancel(&mut e.s).unwrap();
            assert!(matches!(cancelled.capture, CaptureEffect::Release(_)));
            assert!(cancelled.committed.is_none());
            assert!(!e.s.can_undo());
        }
        e.s.rebuild_all_panes().unwrap();
        assert_eq!(peer_key(&e.s), 75.);
        assert_eq!(e.times(), [Tick(100), Tick(200)]);
    }
}

#[test]
fn variable_marker_row_projects_range_drag_and_rejects_read_only_mutation() {
    use dopesheet::{
        MarkerFieldEdit,
        interaction::CaptureEffect,
        model::{Marker, MarkerTrack},
        transaction::{CommitKind, CommitPrimary},
        view::{RowHeightPolicy, TrackKindHeights},
    };
    let mut e = Editor::new(true);
    let doc = e.s.doc_mut().unwrap();
    let track = doc
        .add_track(None, TrackKind::Marker(MarkerTrack::default()))
        .unwrap();
    let range = TickRange::try_new(Tick(90), Tick(40)).unwrap();
    let marker = doc
        .add_marker(track, Marker::new(range, PayloadId(2), "Cue".into()))
        .unwrap();
    e.s.reconcile_external_doc_edit().unwrap();
    let peer = e.s.add_pane(viewport()).unwrap();
    e.s.set_row_height_policy(
        RowHeightPolicy::ByKind(TrackKindHeights {
            marker: 34.,
            ..TrackKindHeights::uniform(24.)
        }),
        None,
    )
    .unwrap();
    e.s.set_track_row_height(track, Some(44.), None).unwrap();
    e.s.rebuild_all_panes().unwrap();
    let (row, marker_slice) = (
        e.s.snapshot().visible_rows[2],
        e.s.snapshot().row_markers(2),
    );
    assert_eq!(row.height_px, 44.);
    assert_eq!(row.content_y_px, 48.);
    assert_eq!(marker_slice[0].marker_id, marker);
    let y = row.row_y_px + 0.5 * row.height_px;
    assert!(matches!(e.down(130., y).capture, CaptureEffect::Acquire(_)));
    e.drag(150., y);
    e.s.rebuild_all_panes().unwrap();
    for snapshot in [e.s.snapshot(), e.s.pane_projection(peer).unwrap().snapshot] {
        assert_eq!(snapshot.row_markers(2)[0].range.end(), Tick(150));
    }
    assert_eq!(e.s.doc().marker(marker).unwrap().range, range);
    let summary = e.up(150., y).committed.unwrap();
    assert_eq!(summary.kind, CommitKind::Trimmed);
    assert_eq!(
        summary.primary,
        Some(CommitPrimary::Marker { track, marker })
    );
    assert!(
        e.s.apply_marker_field_edit(marker, MarkerFieldEdit::Label("Beat".into()), None)
            .unwrap()
    );
    assert_eq!(e.s.doc().marker(marker).unwrap().label, "Beat");
    assert!(e.s.undo().unwrap());
    assert!(e.s.undo().unwrap());
    assert_eq!(e.s.doc().marker(marker).unwrap().range, range);

    let (mut tree, pane) = routed_canvas();
    tree.set_pseudo_state(pane.node(), PseudoState::READ_ONLY, true);
    let down = e.routed(&tree, pane, down(130., y));
    assert_eq!(down.capture, CaptureEffect::NoChange);
    e.routed(&tree, pane, motion(150., y));
    assert!(e.routed(&tree, pane, up(150., y)).committed.is_none());
    assert_eq!(e.s.doc().marker(marker).unwrap().range, range);
}

#[test]
fn typed_key_edits_coalesce_and_clip_envelopes_can_be_cleared() {
    use dopesheet::{
        ClipFieldEdit, FadeCurve, FadeEnvelope, KeyFieldEdit, transaction::CoalesceKey,
    };
    let mut e = Editor::new(false);
    let key = e.s.doc().curve_track(e.track).unwrap().dense_to_key()[0];
    let group = Some(CoalesceKey::new(1));
    for value in [0.25, 0.5] {
        assert!(
            e.s.apply_key_field_edit(e.track, key, KeyFieldEdit::Value(value), group)
                .unwrap()
        );
    }
    assert!(
        !e.s.apply_key_field_edit(e.track, key, KeyFieldEdit::Value(0.5), group)
            .unwrap()
    );
    assert_eq!(e.s.history().undo_len(), 1);
    e.s.break_history_coalescing();
    assert!(
        e.s.apply_key_field_edit(e.track, key, KeyFieldEdit::Value(0.75), group)
            .unwrap()
    );
    assert_eq!(e.s.history().undo_len(), 2);
    for value in [0.5, 0.] {
        assert!(e.s.undo().unwrap());
        assert_eq!(
            e.s.doc()
                .curve_track(e.track)
                .unwrap()
                .key(key)
                .unwrap()
                .value,
            value
        );
    }

    let fade = FadeEnvelope {
        start: Tick(0),
        duration: Tick(20),
        curve: FadeCurve::Linear,
    };
    for incoming in [true, false] {
        for envelope in [Some(fade), None] {
            assert!(
                e.s.apply_clip_field_edit(
                    e.clip,
                    ClipFieldEdit::FadeEnvelope { incoming, envelope },
                    None
                )
                .unwrap()
            );
            let fades = e.s.doc().clip(e.clip).unwrap().fades;
            assert_eq!(
                if incoming {
                    fades.incoming
                } else {
                    fades.outgoing
                },
                envelope
            );
        }
        assert!(e.s.undo().unwrap());
        assert!(e.s.undo().unwrap());
    }
}

#[test]
fn keyboard_clipboard_uses_the_active_document_instance() {
    use dopesheet::{
        interaction::{PasteOptions, TrackMapping, plan_copy_keys, plan_paste_keys},
        transaction::CommitKind,
    };
    let mut e = Editor::new(false);
    e.down(100., 40.);
    e.up(100., 40.);
    let clipboard = plan_copy_keys(e.s.doc(), e.s.selection()).unwrap();
    assert_eq!(clipboard.source_instance, e.s.doc().instance_id());
    assert!(e.shortcut("c", false).committed.is_none());
    e.s.set_playhead(Tick(250));
    assert_eq!(
        e.shortcut("v", false).committed.unwrap().kind,
        CommitKind::Inserted
    );
    assert_eq!(e.times(), [Tick(100), Tick(200), Tick(250)]);

    let (doc, _, _) = document();
    assert_eq!(doc.doc_id(), clipboard.source_doc_id);
    assert_ne!(doc.instance_id(), clipboard.source_instance);
    assert!(
        plan_paste_keys(
            &doc,
            &clipboard,
            PasteOptions {
                track_mapping: TrackMapping::SameTracks,
                ..Default::default()
            }
        )
        .is_err()
    );
    e.s.reload(doc).unwrap();
    e.s.set_playhead(Tick(250));
    let modifiers = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    let paste = press(KeyCode::Character("v".into()), modifiers);
    assert!(
        e.input
            .handle_event(&mut e.s, Rect::new(10., 20., 400., 160.), &paste, modifiers)
            .is_err()
    );
    assert!(e.s.last_commit().is_none());
    assert_eq!(e.times(), [Tick(100), Tick(200)]);
}

fn down(x: f32, y: f32) -> InputEvent {
    InputEvent::PointerDown {
        id: PointerId::Mouse,
        point: point(x, y),
        button: PointerButton::Primary,
    }
}

fn motion(x: f32, y: f32) -> InputEvent {
    InputEvent::PointerMove {
        id: PointerId::Mouse,
        point: point(x, y),
        delta: [0., 0.],
    }
}

fn up(x: f32, y: f32) -> InputEvent {
    InputEvent::PointerUp {
        id: PointerId::Mouse,
        point: point(x, y),
        button: PointerButton::Primary,
    }
}

fn press(key: KeyCode, modifiers: Modifiers) -> InputEvent {
    InputEvent::KeyDown {
        stroke: KeyStroke {
            key,
            modifiers,
            physical_key: None,
        },
        repeat: false,
    }
}

#[test]
fn injected_time_is_shared_once_and_invalid_durations_are_atomic() {
    for shared in [false, true] {
        let mut e = Editor::new(shared);
        e.s.advance_playback(1.).unwrap();
        assert_eq!(e.s.playhead(), TickReal::ZERO);
        e.s.play();
        for _ in 0..4 {
            e.s.advance_playback(0.125).unwrap();
        }
        let half = Tick(FLICKS_PER_SECOND / 2);
        assert_eq!(e.s.playhead(), half.into());
        for bad in [f64::NAN, f64::INFINITY, -0.5, f64::MAX] {
            assert!(e.s.advance_playback(bad).is_err());
            assert_eq!(e.s.playhead(), half.into());
        }
        e.s.pause();
        e.s.advance_playback(1.).unwrap();
        assert_eq!(e.s.playhead(), half.into());
        e.s.set_loop_mode(LoopMode::Range(
            TickRange::try_new(Tick::ZERO, Tick(FLICKS_PER_SECOND)).unwrap(),
        ));
        e.s.toggle_playback();
        e.s.advance_playback(0.75).unwrap();
        assert_eq!(e.s.playhead(), Tick(FLICKS_PER_SECOND / 4).into());
    }
}

#[test]
fn sibling_sees_preview_and_history_but_has_independent_view_and_selection() {
    let mut e = Editor::new(true);
    let first = e.s.active_pane();
    let second =
        e.s.add_pane(Viewport2D {
            time_spanned: 800.,
            ..viewport()
        })
        .unwrap();
    e.s.set_playhead(Tick(40));
    e.down(100., 40.);
    e.drag(130., 40.);
    assert!(e.s.activate_pane(second).is_err());
    e.s.rebuild_pane(second).unwrap();
    let snap = e.s.pane_projection(second).unwrap().snapshot;
    assert_eq!(snap.playhead_x_px, 20.);
    assert_eq!(snap.dopesheet_keys[0].tick, Tick(130));
    assert!(e.up(130., 40.).document_changed);
    e.s.activate_pane(second).unwrap();
    assert_eq!(e.s.selection_count(), 0);
    assert_eq!(e.s.viewport().time_spanned, 800.);
    assert!(e.s.undo().unwrap());
    assert_eq!(e.times()[0], Tick(100));
    e.s.activate_pane(first).unwrap();
    assert_eq!(e.s.selection_count(), 1);
    assert!(e.s.redo().unwrap());
    assert_eq!(e.times()[0], Tick(130));
    assert!(e.s.rebuild_pane(dopesheet::SessionId(0)).is_err());
}

#[test]
fn overwrite_rebinds_only_selected_keys_in_every_pane_and_on_redo() {
    use dopesheet::{
        interaction::{QuantizeGrid, plan_quantize_keys},
        model::preview::KeyCollisionPolicy,
    };
    for selected_in_both in [false, true] {
        let mut e = Editor::new(true);
        let mut curve = CurveTrack::default();
        let [only_a, survivor, removed, only_b] = [100, 180, 200, 300].map(|tick| {
            curve
                .insert_key(CurveKey::new(
                    Tick(tick),
                    tick as f64,
                    KeyTangent::default(),
                ))
                .unwrap()
        });
        let mut doc = TimelineDoc::new(DocId(47));
        let track = doc.add_track(None, TrackKind::Curve(curve)).unwrap();
        for _ in 0..6 {
            doc.add_track(None, TrackKind::Group).unwrap();
        }
        e.s.reload(doc).unwrap();
        let a = e.s.active_pane();
        let b = e.s.add_pane(viewport()).unwrap();
        let peer = Viewport2D {
            time_spanned: 800.,
            scroll_y_px: 7.,
            ..viewport()
        };
        let select = |e: &mut Editor, x| {
            e.send(
                down(x, 40.),
                Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            );
            e.up(x, 40.);
        };
        e.s.activate_pane(b).unwrap();
        select(&mut e, 200.);
        select(&mut e, 300.);
        assert_eq!(e.s.selection().keys, [(track, removed), (track, only_b)]);
        e.s.set_viewport(peer).unwrap();
        e.s.activate_pane(a).unwrap();
        select(&mut e, 100.);
        select(&mut e, 180.);
        if selected_in_both {
            select(&mut e, 200.);
        }
        let delta = plan_quantize_keys(
            e.s.doc(),
            e.s.selection(),
            QuantizeGrid::TickStep(Tick(100)),
            KeyCollisionPolicy::OverwriteExisting,
        )
        .unwrap()
        .into_delta()
        .unwrap();
        assert_eq!(delta.selection.replaced_keys, [(track, removed, survivor)]);
        e.s.apply_edit(&delta, "Quantize").unwrap();
        let check = |e: &mut Editor| {
            let curve = e.s.doc().curve_track(track).unwrap();
            assert!(curve.key(removed).is_none());
            assert_eq!(curve.key(survivor).unwrap().tick, Tick(200));
            e.s.activate_pane(a).unwrap();
            assert_eq!(*e.s.viewport(), viewport());
            assert_eq!(e.s.selection().keys, [(track, only_a), (track, survivor)]);
            e.s.activate_pane(b).unwrap();
            assert_eq!(*e.s.viewport(), peer);
            assert_eq!(e.s.selection().keys, [(track, survivor), (track, only_b)]);
        };
        check(&mut e);
        assert!(e.s.undo().unwrap());
        assert!(e.s.doc().curve_track(track).unwrap().key(removed).is_some());
        // Select the restored key again to exercise the redo receipt in a peer.
        e.s.set_viewport(viewport()).unwrap();
        e.key(KeyCode::Escape);
        select(&mut e, 200.);
        select(&mut e, 300.);
        assert_eq!(e.s.selection().keys, [(track, removed), (track, only_b)]);
        e.s.set_viewport(peer).unwrap();
        assert!(e.s.redo().unwrap());
        check(&mut e);

        e.s.rebuild_all_panes().unwrap();
        e.s.doc_mut().unwrap().remove_track(track).unwrap();
        e.s.reconcile_external_doc_edit().unwrap();
        assert!(!e.s.can_undo() && !e.s.can_redo());
        for (id, v) in [(a, viewport()), (b, peer)] {
            e.s.activate_pane(id).unwrap();
            assert_eq!(e.s.selection_count(), 0);
            assert!(e.s.snapshot().dopesheet_keys.is_empty());
            assert_eq!(*e.s.viewport(), v);
        }
    }
}

#[test]
fn duplicate_follows_the_initiator_without_moving_focus_and_reload_keeps_ids() {
    use dopesheet::{interaction::plan_duplicate_keys, model::preview::KeyCollisionPolicy};
    let mut e = Editor::new(true);
    let a = e.s.active_pane();
    let b = e.s.add_pane(viewport()).unwrap();
    for pane in [a, b] {
        e.s.activate_pane(pane).unwrap();
        e.down(100., 40.);
        e.up(100., 40.);
    }
    let original = e.s.selection().keys[0];
    let delta = plan_duplicate_keys(
        e.s.doc(),
        e.s.selection(),
        Tick(50),
        KeyCollisionPolicy::Reject,
    )
    .unwrap()
    .into_delta()
    .unwrap();
    e.s.apply_edit_for_pane(a, &delta, "Duplicate").unwrap();
    assert_eq!(e.s.active_pane(), b);
    assert_eq!(e.s.selection().keys, [original]);
    e.s.activate_pane(a).unwrap();
    let copy = e.s.doc().curve_track(e.track).unwrap().dense_to_key()[1];
    assert_eq!(e.s.selection().keys, [(e.track, copy)]);
    e.s.activate_pane(b).unwrap();
    e.s.play();
    e.s.reload(document().0).unwrap();
    assert_eq!(e.s.pane_count(), 2);
    assert!(e.s.pane_ids().eq([b, a]));
    assert!(!e.s.is_playing() && !e.s.can_undo());
    for pane in [b, a] {
        e.s.activate_pane(pane).unwrap();
        assert_eq!(e.s.selection_count(), 0);
    }
}

#[test]
fn shared_frame_reports_one_advance_and_a_scrub_inline() {
    use dopesheet::eval::TraversalMode;
    let mut e = Editor::new(true);
    let a = e.s.active_pane();
    let b =
        e.s.add_pane(Viewport2D {
            time_spanned: 800.,
            ..viewport()
        })
        .unwrap();
    e.s.play();
    e.s.rebuild_all_panes().unwrap();
    let stats = allocation_counter::measure(|| {
        let mut intervals = e.s.step_playback(40. / FLICKS_PER_SECOND as f64).unwrap();
        e.s.rebuild_all_panes().unwrap();
        assert_eq!(intervals.len(), 1);
        assert_eq!(intervals[0].mode, TraversalMode::Advance);
        assert_eq!(intervals[0].delta.round_tick(), Some(Tick(40)));
        assert_eq!(e.s.pane_projection(a).unwrap().snapshot.playhead_x_px, 40.);
        assert_eq!(e.s.pane_projection(b).unwrap().snapshot.playhead_x_px, 20.);
        intervals.push(e.down(80., 10.).playback_interval.unwrap());
        assert_eq!(intervals.len(), 2);
        assert_eq!(intervals[1].mode, TraversalMode::Seek);
        assert_eq!(intervals[1].start, intervals[0].delta);
        assert_eq!(e.s.playhead(), Tick(80).into());
    });
    assert_eq!(stats.count_total, 0);
    e.up(80., 10.);
    e.s.activate_pane(b).unwrap();
    assert_eq!(e.s.view().playback().playhead(), Tick(80).into());
}

#[test]
fn binary_round_trip_and_all_budgets_are_monotone() {
    let e = Editor::new(false);
    let bytes = e.s.encode_binary().unwrap();
    let limits = DecodeLimits::default();
    let s = DopesheetSession::decode_binary(&bytes, limits).unwrap();
    assert_eq!(s.encode_binary().unwrap(), bytes);
    let small = DecodeLimits {
        max_input_bytes: bytes.len() - 1,
        max_tracks: 1,
        max_total_keys: 1,
        max_total_clips: 0,
        max_total_markers: 0,
        max_modifiers_per_track: 0,
        max_string_bytes: 1,
        max_peak_memory_bytes: 10,
        max_validation_work_units: 1,
    };
    assert_eq!(tighten_decode_limits(limits, small), small);
    assert_eq!(tighten_decode_limits(small, limits), small);
    let mixed = DecodeLimits {
        max_input_bytes: usize::MAX,
        max_tracks: 0,
        ..limits
    };
    assert_eq!(
        tighten_decode_limits(small, mixed),
        DecodeLimits {
            max_tracks: 0,
            ..small
        }
    );
    for rejected in [
        DecodeLimits {
            max_input_bytes: bytes.len() - 1,
            ..limits
        },
        DecodeLimits {
            max_total_keys: 1,
            ..limits
        },
        DecodeLimits {
            max_tracks: 1,
            ..limits
        },
        DecodeLimits {
            max_validation_work_units: 0,
            ..limits
        },
    ] {
        assert!(DopesheetSession::decode_binary(&bytes, rejected).is_err());
    }
    assert!(DopesheetSession::decode_binary(&bytes[..10], limits).is_err());
    let mut corrupt = bytes;
    corrupt[18] ^= 1;
    assert!(DopesheetSession::decode_binary(&corrupt, limits).is_err());
}

#[test]
fn scrub_snap_wheel_pivot_and_pan_use_local_coordinates() {
    let mut e = Editor::new(false);
    assert!(e.down(60., 10.).playhead_changed);
    assert_eq!(e.s.playhead(), Tick(60).into());
    assert!(e.drag(75., 10.).playhead_changed);
    assert!(e.up(80., 10.).capture_released);
    assert_eq!(e.s.playhead(), Tick(80).into());
    e.s.set_snap_config(SnapConfig::default());
    e.down(104., 12.);
    e.up(104., 12.);
    assert_eq!(e.s.playhead(), Tick(100).into());
    let wheel = InputEvent::Wheel {
        id: PointerId::Mouse,
        point: point(120., 50.),
        delta: [0., 40.],
        modifiers: Modifiers::default(),
    };
    let wheel_out = e.event(wheel.clone());
    assert!(wheel_out.consumed && wheel_out.needs_tick);
    assert!(e.s.advance_frame(1.0).unwrap().needs_redraw);
    assert!(e.s.viewport().time_spanned < 400.);
    assert!((e.s.viewport().tick_to_x_f64(Tick(120).into()) - 120.).abs() < 1e-5);
    let before = *e.s.viewport();
    e.send(
        wheel,
        Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    assert_eq!(e.s.viewport().time_spanned, before.time_spanned);
    assert_ne!(e.s.viewport().time_min, before.time_min);
    e.s.set_view_mode(ViewMode::GraphEditor {
        y_mode: YAxisMode::Raw,
    })
    .unwrap();
    let before = *e.s.viewport();
    e.event(InputEvent::PointerDown {
        id: PointerId::Mouse,
        point: point(200., 90.),
        button: PointerButton::Middle,
    });
    assert!(e.drag(240., 100.).viewport_changed);
    assert_ne!(e.s.viewport().time_min, before.time_min);
    assert_ne!(e.s.viewport().value_min, before.value_min);
    assert!(
        e.event(InputEvent::PointerUp {
            id: PointerId::Mouse,
            point: point(240., 100.),
            button: PointerButton::Middle
        })
        .capture_released
    );
    assert!(
        e.send(
            down(240., 90.),
            Modifiers {
                alt: true,
                ..Default::default()
            }
        )
        .capture_requested
    );
    assert!(e.up(250., 90.).viewport_changed);
}

#[test]
fn curve_plans_capture_the_session_policy_at_compile_time() {
    use dopesheet::eval::{BlendMode, CurveEvalRequest, EvalPolicy};

    let (doc, track, _) = document();
    let mut session = DopesheetSession::from_doc(doc, viewport()).unwrap();
    let requests = [CurveEvalRequest {
        track,
        slot: 0,
        weight: 1.0,
        blend: BlendMode::Override,
    }];
    assert_eq!(session.eval_policy(), EvalPolicy::playback());
    let playback = session.compile_curves(&requests, 1).unwrap();
    session.set_eval_policy(EvalPolicy::raw());
    let export = session.compile_curves(&requests, 1).unwrap();
    assert_eq!(playback.policy(), EvalPolicy::playback());
    assert_eq!(export.policy(), EvalPolicy::raw());
    assert!(session.compile_curves(&requests, 0).is_err());
}

#[test]
fn incremental_layers_and_local_drag_reuse_storage() {
    let mut editor = Editor::new(false);
    editor.s.rebuild_snapshot().unwrap();
    editor.s.set_playhead(Tick(50));
    let (layers, _) = editor.s.update_snapshot().unwrap();
    assert!(layers.playhead);
    assert!(!layers.curves && !layers.rows && !layers.geometry);
    editor.down(100., 40.);
    editor.drag(120., 40.);
    let measured = allocation_counter::measure(|| {
        for x in 121..141 {
            assert!(editor.drag(x as f32, 40.).needs_redraw);
        }
    });
    assert_eq!(measured.bytes_total, 0);
    assert_eq!(editor.times()[0], Tick(100));
    assert!(editor.up(140., 40.).document_changed);
    assert_eq!(editor.times()[0], Tick(140));
}

#[test]
fn history_limits_bound_entries_and_drop_oversized_edits() {
    use dopesheet::transaction::{HistoryLimits, OversizedEntryPolicy};
    let mut editor = Editor::new(true);
    editor.s.set_history_limits(HistoryLimits {
        max_entries: 1,
        ..Default::default()
    });
    for x in [100., 120.] {
        editor.down(x, 40.);
        editor.drag(x + 20., 40.);
        assert!(editor.up(x + 20., 40.).document_changed);
    }
    assert_eq!(editor.s.history().undo_len(), 1);
    editor.s.set_history_limits(HistoryLimits {
        max_bytes: 1,
        oversized_entry: OversizedEntryPolicy::DropAndReset,
        ..Default::default()
    });
    assert!(!editor.s.can_undo());
    assert_eq!(editor.times()[0], Tick(140));
}

#[test]
fn key_lease_escape_commit_and_shortcut_history() {
    let mut e = Editor::new(false);
    let begin = e.down(100., 40.);
    assert!(begin.capture_requested && begin.selection_changed);
    assert!(e.drag(135., 40.).needs_redraw);
    assert_eq!(e.times()[0], Tick(100));
    assert!(e.s.doc().preview().active_lease().is_some());
    assert_eq!(
        e.s.rebuild_snapshot().unwrap().dopesheet_keys[0].tick,
        Tick(135)
    );
    assert!(e.key(KeyCode::Escape).capture_released);
    assert!(!e.s.can_undo());
    assert!(e.s.doc().preview().active_lease().is_none());
    assert_eq!(e.times()[0], Tick(100));
    e.down(100., 40.);
    e.drag(125., 40.);
    let done = e.up(140., 40.);
    assert!(done.document_changed && done.capture_released);
    assert_eq!(e.times()[0], Tick(140));
    assert_eq!(e.s.history().undo_len(), 1);
    assert!(e.shortcut("z", false).document_changed);
    assert_eq!(e.times()[0], Tick(100));
    assert!(e.shortcut("Z", true).document_changed);
    assert_eq!(e.times()[0], Tick(140));
    e.event(press(
        KeyCode::Character("z".into()),
        Modifiers {
            meta: true,
            ..Default::default()
        },
    ));
    assert_eq!(e.times()[0], Tick(100));
    assert!(e.shortcut("y", false).document_changed);
}

#[test]
fn cancellation_sanitizes_capture_without_committing() {
    let mut e = Editor::new(false);
    for event in [
        InputEvent::PointerCancel {
            id: PointerId::Mouse,
        },
        InputEvent::WindowFocus(false),
        InputEvent::PointerLeave {
            id: PointerId::Mouse,
        },
        motion(f32::NAN, 40.),
        up(f32::INFINITY, 40.),
        up(400., 40.),
    ] {
        e.down(100., 40.);
        e.drag(160., 40.);
        assert!(
            !e.event(InputEvent::PointerCancel {
                id: PointerId::Touch(7)
            })
            .consumed
        );
        assert!(e.event(event).capture_released);
        assert!(e.s.doc().preview().active_lease().is_none());
        assert!(!e.up(160., 40.).document_changed);
        assert!(!e.s.can_undo());
    }
    e.down(100., 40.);
    e.drag(150., 40.);
    assert!(e.input.cancel(&mut e.s).unwrap().capture_released);
    e.down(100., 40.);
    e.drag(150., 40.);
    assert!(e.s.reload(document().0).unwrap());
    assert_eq!(e.input.captured_pointer(&e.s), None);
    assert!(!e.up(150., 40.).document_changed);
    assert_eq!(e.s.selection_count(), 0);
}

#[test]
fn marquee_restores_baseline_and_mixed_delete_is_atomic() {
    let mut e = Editor::new(false);
    e.down(100., 40.);
    e.up(100., 40.);
    for cancel in [
        press(KeyCode::Escape, Modifiers::default()),
        InputEvent::PointerCancel {
            id: PointerId::Mouse,
        },
    ] {
        e.down(60., 31.);
        e.drag(230., 76.);
        assert_eq!(e.s.marquee().unwrap().bounds(), [[60., 31.], [230., 76.]]);
        assert!(e.s.rebuild_snapshot().unwrap().selection_rect.is_some());
        assert_eq!(e.s.selection_count(), 3);
        assert!(e.event(cancel).selection_changed);
        assert_eq!(e.s.selection_count(), 1);
        assert!(e.s.rebuild_snapshot().unwrap().selection_rect.is_none());
    }
    for count in [2, 1] {
        e.send(
            down(200., 40.),
            Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        e.up(200., 40.);
        assert_eq!(e.s.selection_count(), count);
    }
    e.down(60., 31.);
    e.drag(230., 76.);
    e.up(230., 76.);
    assert_eq!(e.s.selection().keys.len(), 2);
    assert_eq!(e.s.selection().clips, [e.clip]);
    let deleted = e.key(KeyCode::Delete);
    assert!(deleted.document_changed && deleted.selection_changed);
    let mut order = Vec::new();
    DopesheetA11ySummary::emit_input(&e.s, &deleted, |event| {
        use fret_dopesheet::DopesheetA11yEvent::*;
        match event {
            KeysDeleted { count: 2, .. } => order.push("keys"),
            ClipsDeleted { primary, count: 1 } if primary == e.clip => order.push("clip"),
            Selection(_) => order.push("selection"),
            _ => panic!("unexpected deletion {event:?}"),
        }
    });
    assert_eq!(order, ["keys", "clip", "selection"]);
    assert!(e.times().is_empty());
    assert!(e.s.doc().clip(e.clip).is_none());
    assert_eq!(e.s.history().undo_len(), 1);
    e.shortcut("z", false);
    assert_eq!(e.times(), [Tick(100), Tick(200)]);
    assert!(e.s.doc().clip(e.clip).is_some());
}

#[test]
fn keyboard_transport_content_bounds_and_framing() {
    let mut e = Editor::new(false);
    assert!(e.key(KeyCode::Space).needs_tick);
    assert!(e.s.is_playing());
    let ignored = e.key(KeyCode::Tab);
    assert!(ignored.needs_tick && !ignored.consumed);
    assert!(!e.key(KeyCode::Space).needs_tick);
    assert!(!e.s.is_playing());
    e.key(KeyCode::Arrow(NavDirection::Right));
    let frame = e.s.playhead();
    assert!(frame > TickReal::ZERO);
    e.key(KeyCode::Arrow(NavDirection::Left));
    assert_eq!(e.s.playhead(), TickReal::ZERO);
    e.s.step_frames(1).unwrap();
    assert_eq!(e.s.playhead(), frame);
    e.key(KeyCode::Home);
    assert_eq!(e.s.playhead(), Tick(100).into());
    e.key(KeyCode::End);
    assert_eq!(e.s.playhead(), Tick(210).into());
    let framed = e.key(KeyCode::Character("F".into()));
    assert!(framed.consumed && framed.needs_tick);
    while e.s.needs_tick() {
        e.s.advance_frame(0.05).unwrap();
    }
    assert_eq!(e.s.viewport().time_spanned, 137.5);
}

fn assert_clip_edit(e: &Editor, outcome: &DopesheetOutcome) {
    assert!(outcome.document_changed);
    let mut seen = false;
    DopesheetA11ySummary::emit_input(&e.s, outcome, |event| {
        seen |= matches!(event, fret_dopesheet::DopesheetA11yEvent::ClipsEdited { primary, count: 1 } if primary == e.clip);
    });
    assert!(seen);
}

#[test]
fn explicit_key_maps_own_clip_shortcuts_but_escape_still_cancels_capture() {
    use dopesheet::{
        KeyMap, ModifierMask,
        interaction::{TimelineCommand, TimelineKey},
    };

    let mut e = Editor::new(true);
    e.down(150., 64.);
    e.up(150., 64.);
    assert_eq!(e.s.selection().clips.as_slice(), &[e.clip]);
    e.s.set_playhead(Tick(150));
    let right = |shift| {
        press(
            KeyCode::Arrow(NavDirection::Right),
            Modifiers {
                alt: true,
                shift,
                ..Default::default()
            },
        )
    };
    e.s.set_key_map(KeyMap::empty()).unwrap();
    for event in [
        right(false),
        right(true),
        press(KeyCode::Character("s".into()), Modifiers::default()),
    ] {
        assert!(!e.event(event).consumed);
    }
    assert!(!e.key(KeyCode::Escape).consumed);
    assert_eq!(e.s.selection().clips.as_slice(), &[e.clip]);
    let mut map = KeyMap::daw();
    assert!(map.unbind(TimelineKey::KeyS, ModifierMask::NONE));
    map.bind(
        TimelineKey::Right,
        ModifierMask::ALT,
        TimelineCommand::StepForward,
    );
    e.s.set_key_map(map).unwrap();
    assert!(!e.key(KeyCode::Character("S".into())).consumed);
    assert!(e.event(right(false)).consumed);
    assert!(e.s.playhead() > TickReal::from(Tick(150)));
    assert_eq!(e.s.history().undo_len(), 0);

    e.s.set_key_map(KeyMap::empty()).unwrap();
    e.down(150., 64.);
    e.drag(170., 64.);
    assert!(e.key(KeyCode::Escape).capture_released);
    assert_eq!(e.s.doc().clip(e.clip).unwrap().start, Tick(110));
}

#[test]
fn clip_ghost_trim_slip_and_split_use_history() {
    let mut e = Editor::new(true);
    e.down(150., 64.);
    e.drag(170., 64.);
    assert_eq!(e.s.rebuild_snapshot().unwrap().ripple_ghosts_px[0].x0, 130.);
    assert_eq!(e.s.doc().clip(e.clip).unwrap().start, Tick(110));
    let moved = e.up(170., 64.);
    assert_clip_edit(&e, &moved);
    assert_eq!(e.s.doc().clip(e.clip).unwrap().start, Tick(130));
    e.down(130., 64.);
    let trim = e.up(140., 64.);
    assert_clip_edit(&e, &trim);
    assert_eq!(e.s.doc().clip(e.clip).unwrap().duration, Tick(90));
    let source = e.s.doc().clip(e.clip).unwrap().source_in;
    e.s.slip_clip(e.clip, 5).unwrap();
    assert_eq!(
        e.s.doc().clip(e.clip).unwrap().source_in,
        Tick(source.as_i64() + 5)
    );
    e.s.set_playhead(Tick(180));
    assert!(e.key(KeyCode::Character("s".into())).document_changed);
    assert_eq!(e.s.history().undo_len(), 4);
    assert!(e.s.undo().unwrap());
    assert_eq!(e.s.doc().clip(e.clip).unwrap().duration, Tick(90));
}

#[test]
fn tangent_drag_reports_only_the_grabbed_key_across_multi_selections() {
    for (cross_track, locked) in [(false, false), (true, false), (true, true)] {
        let mut e = Editor::new(false);
        if cross_track {
            let (mut doc, _, _) = document();
            let mut curve = CurveTrack::default();
            curve
                .insert_key(CurveKey::new(Tick(200), -0.5, Default::default()))
                .unwrap();
            let other = doc.add_track(None, TrackKind::Curve(curve)).unwrap();
            if locked {
                doc.set_track_properties(
                    other,
                    TrackProperties {
                        flags: dopesheet::model::TrackFlags::LOCKED,
                        ..Default::default()
                    },
                )
                .unwrap();
            }
            e.s.reload(doc).unwrap();
        }
        e.down(100., 40.);
        e.up(100., 40.);
        let row = if cross_track { 88. } else { 40. };
        e.send(
            down(200., row),
            Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        e.up(200., row);
        assert_eq!(e.s.selection().keys.len(), 2);
        let first = e.s.selection().keys[0];
        assert_eq!(first.0 != e.s.selection().keys[1].0, cross_track);
        e.s.set_view_mode(ViewMode::GraphEditor {
            y_mode: YAxisMode::Raw,
        })
        .unwrap();
        let handle =
            e.s.rebuild_snapshot()
                .unwrap()
                .interaction
                .tangent_handles
                .iter()
                .find(|h| (h.track_id, h.key_id) == first && h.handle_px[0] > h.knot_px[0])
                .copied()
                .unwrap();
        let [x, y] = handle.handle_px;
        e.down(x, y);
        e.drag(x + 10., y - 8.);
        let outcome = e.up(x + 10., y - 8.);
        assert!(outcome.document_changed);
        let mut edits = Vec::new();
        DopesheetA11ySummary::emit_input(&e.s, &outcome, |event| {
            if let fret_dopesheet::DopesheetA11yEvent::KeysEdited { primary, count } = event {
                edits.push((primary, count));
            }
        });
        assert_eq!(edits, [(first, 1)]);
    }
}

#[test]
fn tangent_handle_drag_uses_preview_and_undo() {
    let mut e = Editor::new(false);
    e.down(100., 40.);
    e.up(100., 40.);
    e.s.set_view_mode(ViewMode::GraphEditor {
        y_mode: YAxisMode::Raw,
    })
    .unwrap();
    let handle =
        e.s.rebuild_snapshot()
            .unwrap()
            .interaction
            .tangent_handles
            .iter()
            .find(|h| h.handle_px[0] > h.knot_px[0])
            .copied()
            .unwrap();
    let [x, y] = handle.handle_px;
    let original =
        e.s.doc()
            .curve_track(e.track)
            .unwrap()
            .key(handle.key_id)
            .unwrap();
    e.down(x, y);
    e.drag(x + 12., y - 10.);
    assert!(e.s.doc().preview().active_lease().is_some());
    let result = e.up(x + 12., y - 10.);
    assert!(result.document_changed);
    let mut seen = false;
    DopesheetA11ySummary::emit_input(&e.s, &result, |event| {
        seen |= matches!(event, fret_dopesheet::DopesheetA11yEvent::KeysEdited { primary, count: 1 } if primary == (e.track, handle.key_id));
    });
    assert!(seen);
    let edited =
        e.s.doc()
            .curve_track(e.track)
            .unwrap()
            .key(handle.key_id)
            .unwrap();
    assert_eq!(edited.tick, original.tick);
    assert_ne!(edited.tangent, original.tangent);
    e.s.undo().unwrap();
    assert_eq!(
        e.s.doc()
            .curve_track(e.track)
            .unwrap()
            .key(handle.key_id)
            .unwrap(),
        original
    );
}

#[test]
fn keyboard_history_announces_direction_before_selection() {
    use fret_dopesheet::DopesheetA11yEvent as Event;
    let mut e = Editor::new(false);
    e.down(100., 40.);
    e.up(120., 40.);
    for (key, shift, undo) in [
        ("z", false, true),
        ("z", true, false),
        ("z", false, true),
        ("y", false, false),
    ] {
        let outcome = e.shortcut(key, shift);
        let mut announced = false;
        DopesheetA11ySummary::emit_input(&e.s, &outcome, |event| match event {
            Event::Undo("Move keys") if undo => announced = true,
            Event::Redo("Move keys") if !undo => announced = true,
            Event::Selection(_) => assert!(announced),
            _ => panic!("unexpected history {event:?}"),
        });
        assert!(announced);
    }
}

#[test]
fn graph_zoom_reports_the_axis_painted_for_normalized_values() {
    let mut e = Editor::new(false);
    e.s.set_view_mode(ViewMode::GraphEditor {
        y_mode: YAxisMode::Normalized,
    })
    .unwrap();
    let snapshot = e.s.rebuild_snapshot().unwrap();
    let expected = [
        snapshot.y_axis_info.min_label,
        snapshot.y_axis_info.max_label,
    ];
    assert_eq!(expected, [-1., 1.]);
    let fret_dopesheet::DopesheetA11yEvent::Zoom { min, max, .. } =
        DopesheetA11ySummary::zoom(&e.s)
    else {
        panic!()
    };
    assert_eq!([min, max], expected);
}

#[test]
fn announcements_use_handles_and_transport_values_across_input_and_history() {
    use fret_dopesheet::DopesheetA11yEvent as Event;
    let mut e = Editor::new(false);
    let outcome = e.key(KeyCode::Space);
    let mut playing = None;
    DopesheetA11ySummary::emit_input(&e.s, &outcome, |event| {
        if let Event::Playback { playing: state } = event {
            playing = Some(state);
        }
    });
    assert_eq!(playing, Some(true));
    e.s.pause();
    let selection = e.down(100., 40.);
    let mut primary = None;
    DopesheetA11ySummary::emit_input(&e.s, &selection, |event| {
        if let Event::Selection(set) = event {
            primary = set.keys.last().copied();
        }
    });
    let primary = primary.unwrap();
    assert_eq!(primary.0, e.track);
    let edit = e.up(120., 40.);
    let mut edited = false;
    DopesheetA11ySummary::emit_input(&e.s, &edit, |event| {
        edited |= matches!(event, Event::KeysEdited { primary: key, count: 1 } if key == primary);
    });
    assert!(edited);
    let delete = e.key(KeyCode::Delete);
    let mut deleted = false;
    DopesheetA11ySummary::emit_input(&e.s, &delete, |event| {
        deleted |= matches!(event, Event::KeysDeleted { primary: key, count: 1 } if key == primary);
    });
    assert!(deleted);
    assert!(e.s.undo().unwrap());
    assert!(matches!(
        DopesheetA11ySummary::undo_event(&e.s),
        Some(Event::Undo(_))
    ));
    assert!(e.s.redo().unwrap());
    assert!(matches!(
        DopesheetA11ySummary::redo_event(&e.s),
        Some(Event::Redo(_))
    ));
    DopesheetA11ySummary::emit_input(&e.s, &DopesheetOutcome::default(), |_| {
        panic!("idle announcement")
    });
}

#[test]
fn status_summarizes_focus_selection_jumps_and_transactions() {
    let mut e = Editor::new(false);
    e.s.set_playhead(Tick(FLICKS_PER_SECOND));
    e.down(100., 40.);
    e.up(120., 40.);
    let a = DopesheetA11ySummary::new(&e.s, fret_dopesheet::TrackFocus::capture(&e.s, e.track));
    assert_eq!(a.track(), Some("Track Height"));
    assert_eq!(a.selection(), "1 item selected");
    assert_eq!(a.playhead(), "Playhead 00:00:01.000");
    assert_eq!(a.undo(), Some("Undo Move keys"));
    assert_eq!(a.redo(), None);
    e.s.undo().unwrap();
    e.key(KeyCode::Escape);
    let a = DopesheetA11ySummary::new(&e.s, None);
    assert_eq!(a.track(), None);
    assert_eq!(a.selection(), "Selection cleared");
    assert_eq!(a.redo(), Some("Redo Move keys"));
    assert_eq!(
        DopesheetA11ySummary::after_undo(&e.s).as_deref(),
        Some("Undid Move keys")
    );
    assert!(e.s.redo().unwrap());
    assert_eq!(
        DopesheetA11ySummary::after_redo(&e.s).as_deref(),
        Some("Redid Move keys")
    );
}

#[cfg(feature = "gltf")]
#[test]
fn gltf_morph_channel_round_trip() {
    use dopesheet::gltf::{GltfBinding, GltfMetadata, GltfTargetPath, GltfTrackBinding};
    let e = Editor::new(false);
    let mut metadata = GltfMetadata::new(e.s.doc().doc_id());
    metadata.animation_names.push(Some("Motion".into()));
    metadata.node_names.push(Some("Object".into()));
    metadata.bindings.push(GltfBinding {
        animation_index: 0,
        node_index: 0,
        path: GltfTargetPath::Weights,
        morph_index: Some(0),
        target: GltfTrackBinding::Track(e.track),
    });
    let (json, _) = e.s.export_gltf(&metadata).unwrap();
    let (loaded, report) = DopesheetSession::import_gltf(&json, DocId(7)).unwrap();
    assert_eq!(report.metadata.bindings.len(), 1);
    assert_eq!(loaded.doc().tracks().count(), 1);
    assert!(DopesheetSession::import_gltf("{", DocId(8)).is_err());
}

#[cfg(feature = "otio")]
#[test]
fn otio_clip_round_trip() {
    let e = Editor::new(false);
    let (json, _) = e.s.export_otio().unwrap();
    let (loaded, _) = DopesheetSession::import_otio(&json, DocId(9)).unwrap();
    assert!(
        loaded
            .doc()
            .tracks()
            .any(|(_, entry)| matches!(entry.kind(),TrackKind::Clip(t) if t.clips().len()==1))
    );
    assert!(DopesheetSession::import_otio("{", DocId(8)).is_err());
}

const STUDIO: &str = r#"@fret(1)
struct TrackHeader {
 id: String, name: String, kind: String, muted: Bool, locked: Bool, solo: Bool,
 expanded: Bool, selected: Bool, depth: Int, effective_locked: Bool, top_px: Number, height_px: Number,
}
struct SelectedKey {
 kind: String, tick: Int, scalar: Number?, payload_id: Int?,
 quaternion_x: Number?, quaternion_y: Number?, quaternion_z: Number?, quaternion_w: Number?,
 interpolation: String?, tangent_mode: String?, effective_locked: Bool,
}
extern readonly selected_key: SelectedKey? = "ds.selected_key"
extern readonly readout: String = "ds.playhead_readout"
extern readonly tick: Int = "ds.playhead_tick"
extern readonly tracks: List<TrackHeader> = "ds.tracks"
extern readonly selected: Int = "ds.selection_count"
extern readonly undo_available: Bool = "ds.can_undo"
export component Studio() {
 col {
  text &inspector(selected_key?.kind ?? "none", selectable: false)
  text &clock(readout, selectable: false)
  text &status(f"{tick} {selected} {undo_available}", selectable: false)
  for item in tracks key item.id { text(item.name, selectable: false) }
  dopesheet &canvas(w: 400dp, h: 160dp)
 }
}
"#;
#[test]
fn mounted_component_tracks_live_state_skips_clean_writes_and_rejects_stale_owners() {
    let mut e = Editor::new(false);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut projection = DopesheetMount::new(&mut store, "ds");
    e.s.rebuild_snapshot().unwrap();
    assert!(projection.publish(&e.s, &mut store));
    let blueprint = parse_blueprint_with_tags(STUDIO, DOPESHEET_TAGS).unwrap();
    let mut mounted = mount_blueprint_with_tags(
        &mut tree,
        &mut store,
        blueprint,
        "Studio",
        None,
        DOPESHEET_TAGS,
    )
    .unwrap();
    let mut base = BaseRuntime::default();
    let canvas = mounted.named_node("canvas").unwrap();
    let panes = DopesheetPanes::bind(&tree, &mounted, Some(canvas));
    assert_eq!(panes.canvas(&tree), tree.occupant_id(canvas));
    let clock = mounted.named_node("clock").unwrap();
    let status = mounted.named_node("status").unwrap();
    assert!(
        DopesheetPanes::bind(&tree, &mounted, Some(clock))
            .canvas(&tree)
            .is_none()
    );
    assert!(panes.canvas(&UiTree::new()).is_none());
    assert_eq!(tree.text_content(clock).unwrap().as_str(), "00:00:00.000");
    assert_eq!(tree.text_content(status).unwrap().as_str(), "0 0 false");
    let tracks = store.path("ds.tracks");
    let inspector = store.path("ds.selected_key");
    let rows = store.get(tracks).unwrap().as_list().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].as_object().unwrap()["name"].as_str(),
        Some("Height")
    );
    let rows_rev = store.revision(tracks);
    e.s.set_playhead(Tick(FLICKS_PER_SECOND));
    projection
        .flush(&e.s, &mut base, &mut tree, &mut store, &mut mounted)
        .unwrap();
    assert_eq!(store.revision(tracks), rows_rev);
    assert_eq!(tree.text_content(clock).unwrap().as_str(), "00:00:01.000");
    e.down(100., 40.);
    e.drag(120., 40.);
    e.s.rebuild_snapshot().unwrap();
    assert!(projection.publish(&e.s, &mut store));
    assert_eq!(
        store.get(inspector).unwrap().as_object().unwrap()["tick"],
        UiValue::I64(120)
    );
    e.up(135., 40.);
    e.s.rebuild_snapshot().unwrap();
    projection
        .flush(&e.s, &mut base, &mut tree, &mut store, &mut mounted)
        .unwrap();
    assert_eq!(
        tree.text_content(status).unwrap().as_str(),
        "705600000 1 true"
    );
    assert_eq!(
        store.get(inspector).unwrap().as_object().unwrap()["tick"],
        UiValue::I64(135)
    );
    let revs = [tracks, inspector].map(|p| store.revision(p));
    assert!(!projection.publish(&e.s, &mut store));
    assert_eq!(revs, [tracks, inspector].map(|p| store.revision(p)));
    let mut other = DataStore::new();
    let unrelated = other.path("unrelated");
    assert!(other.set(unrelated, true.into()));
    assert!(!projection.publish(&e.s, &mut other));
    assert!(
        projection
            .flush(&e.s, &mut base, &mut tree, &mut other, &mut mounted)
            .is_err()
    );
    assert_eq!(other.get(unrelated), Some(&UiValue::Bool(true)));
    assert!(store.set(inspector, UiValue::Null));
    assert!(projection.publish(&e.s, &mut store));
    assert!(store.get(inspector).unwrap().as_object().is_some());
    tree.retire_occupant(canvas);
    assert!(panes.canvas(&tree).is_none());
}

#[test]
fn trackpad_scroll_and_zoom_update_the_visible_window() {
    let (mut doc, _, _) = document();
    for _ in 0..8 {
        doc.add_track(None, TrackKind::Group).unwrap();
    }
    let mut e = Editor::new(false);
    assert!(!e.s.reload(doc).unwrap());
    let mut store = DataStore::new();
    let mut projection = DopesheetMount::new(&mut store, "ds");
    let tracks = store.path("ds.tracks");
    e.s.rebuild_snapshot().unwrap();
    assert!(projection.publish(&e.s, &mut store));
    let first = store.get(tracks).unwrap().clone();
    let scroll = InputEvent::TrackpadScroll {
        id: PointerId::Mouse,
        point: point(120., 90.),
        delta: [0., 48.],
        modifiers: Modifiers::default(),
        phase: fret_core::ScrollPhase::Moved,
    };
    assert!(e.event(scroll.clone()).viewport_changed);
    assert_eq!(e.s.viewport().scroll_y_px, 48.);
    e.s.rebuild_snapshot().unwrap();
    assert!(projection.publish(&e.s, &mut store));
    assert_ne!(store.get(tracks), Some(&first));
    assert!(
        e.send(
            scroll,
            Modifiers {
                ctrl: true,
                ..Default::default()
            }
        )
        .viewport_changed
    );
    assert!(e.s.viewport().time_spanned < 400.);
    assert_eq!(e.s.viewport().scroll_y_px, 48.);
    let before = *e.s.viewport();
    for split_ratio in [0., 1., f32::NAN, f32::INFINITY] {
        assert!(
            e.s.set_view_mode(ViewMode::Split {
                split_ratio,
                y_mode: YAxisMode::Raw
            })
            .is_err()
        );
        assert_eq!(e.s.viewport(), &before);
    }
    e.s.set_view_mode(ViewMode::Split {
        split_ratio: Viewport2D::clamp_split_ratio(1.),
        y_mode: YAxisMode::Raw,
    })
    .unwrap();
    e.s.rebuild_snapshot().unwrap();
    assert!(projection.publish(&e.s, &mut store));
    let mode = store.path("ds.view_mode");
    assert_eq!(store.get(mode).unwrap().as_str(), Some("split"));
}

#[test]
fn nle_shortcuts_slip_and_slide_by_one_display_frame() {
    let mut e = Editor::new(false);
    let mut doc = TimelineDoc::new(DocId(21));
    let track = doc
        .add_track(None, TrackKind::Clip(ClipTrack::default()))
        .unwrap();
    let second = FLICKS_PER_SECOND;
    let frame = second / 60;
    let [left, middle, right] = [0, 1, 2].map(|i| {
        let range = TickRange::try_new(Tick(i * second), Tick(second)).unwrap();
        let clip = Clip::new(range, Tick(second), FrameRate::FPS_60, PayloadId(7)).unwrap();
        doc.add_clip(track, clip).unwrap()
    });
    assert!(!e.s.reload(doc).unwrap());
    e.s.set_viewport(Viewport2D {
        time_spanned: (4 * second) as f64,
        ..viewport()
    })
    .unwrap();
    e.down(150., 40.);
    e.up(150., 40.);
    assert_eq!(e.s.selection().clips, [middle]);
    for shift in [false, true] {
        let change = e.event(press(
            KeyCode::Arrow(NavDirection::Right),
            Modifiers {
                alt: true,
                shift,
                ..Default::default()
            },
        ));
        assert!(change.document_changed);
        let mut seen = false;
        DopesheetA11ySummary::emit_input(&e.s, &change, |event| {
            seen |= matches!(event, fret_dopesheet::DopesheetA11yEvent::ClipsEdited { primary, count: 1 } if primary == middle);
        });
        assert!(seen);
    }
    let doc = e.s.doc();
    assert_eq!(doc.clip(middle).unwrap().source_in, Tick(second + frame));
    assert_eq!(doc.clip(middle).unwrap().start, Tick(second + frame));
    assert_eq!(doc.clip(left).unwrap().duration, Tick(second + frame));
    assert_eq!(doc.clip(right).unwrap().start, Tick(2 * second + frame));
    let deleted = e.key(KeyCode::Backspace);
    assert!(deleted.document_changed);
    let mut removed = false;
    DopesheetA11ySummary::emit_input(&e.s, &deleted, |event| {
        removed |= matches!(event, fret_dopesheet::DopesheetA11yEvent::ClipsDeleted { primary, count: 1 } if primary == middle);
    });
    assert!(removed);
    assert!(e.s.doc().clip(middle).is_none());
    assert!(e.s.undo().unwrap());
    assert!(e.s.doc().clip(middle).is_some());
}

#[test]
fn warmed_snapshots_and_unchanged_publications_do_not_allocate() {
    let mut e = Editor::new(false);
    e.down(100., 40.);
    e.up(100., 40.);
    let mut store = DataStore::new();
    let mut mount = DopesheetMount::new(&mut store, "ds");
    for _ in 0..3 {
        e.s.rebuild_snapshot().unwrap();
        mount.publish(&e.s, &mut store);
    }
    let measured = allocation_counter::measure(|| {
        for _ in 0..32 {
            e.s.rebuild_snapshot().unwrap();
            assert!(!mount.publish(&e.s, &mut store));
        }
    });
    assert_eq!(measured.bytes_total, 0);
}

#[test]
fn inspector_accepts_every_key_kind_in_one_mounted_component() {
    use dopesheet::{
        curve::QuatInterp,
        model::{DiscreteTrack, QuatTrack},
    };
    let (mut doc, _, _) = document();
    let mut discrete = DiscreteTrack::default();
    discrete.insert_key(Tick(100), PayloadId(77)).unwrap();
    doc.add_track(None, TrackKind::Discrete(discrete)).unwrap();
    let mut quat = QuatTrack::default();
    quat.insert_key(Tick(100), [0., 0., 0., 1.], QuatInterp::Slerp)
        .unwrap();
    doc.add_track(None, TrackKind::Quat(quat)).unwrap();
    let mut e = Editor::new(false);
    e.s.reload(doc).unwrap();
    e.s.rebuild_snapshot().unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = DopesheetMount::new(&mut store, "ds");
    mount.try_publish(&e.s, &mut store).unwrap();
    let mut studio = mount_blueprint_with_tags(
        &mut tree,
        &mut store,
        parse_blueprint_with_tags(STUDIO, DOPESHEET_TAGS).unwrap(),
        "Studio",
        None,
        DOPESHEET_TAGS,
    )
    .unwrap();
    let label = studio.named_node("inspector").unwrap();
    let path = store.path("ds.selected_key");
    let mut base = BaseRuntime::default();
    for (y, kind) in [
        (40., "curve"),
        (88., "discrete"),
        (112., "quat"),
        (0., "none"),
        (40., "curve"),
    ] {
        if y == 0. {
            e.key(KeyCode::Escape);
        } else {
            e.down(100., y);
            e.up(100., y);
        }
        e.s.rebuild_snapshot().unwrap();
        assert!(
            mount
                .flush(&e.s, &mut base, &mut tree, &mut store, &mut studio)
                .unwrap()
        );
        assert_eq!(tree.text_content(label).unwrap().as_str(), kind);
        let value = store.get(path).unwrap();
        if kind == "none" {
            assert_eq!(value, &UiValue::Null);
            continue;
        }
        let row = value.as_object().unwrap();
        assert_eq!(row["tick"], UiValue::I64(100));
        assert_eq!(
            row["scalar"],
            if kind == "curve" {
                UiValue::F64(0.)
            } else {
                UiValue::Null
            }
        );
        assert_eq!(
            row["payload_id"],
            if kind == "discrete" {
                UiValue::I64(77)
            } else {
                UiValue::Null
            }
        );
        for (field, v) in [
            ("quaternion_x", 0.),
            ("quaternion_y", 0.),
            ("quaternion_z", 0.),
            ("quaternion_w", 1.),
        ] {
            assert_eq!(
                row[field],
                if kind == "quat" {
                    UiValue::F64(v)
                } else {
                    UiValue::Null
                }
            );
        }
        assert_eq!(
            row["tangent_mode"].as_str(),
            (kind == "curve").then_some("free")
        );
    }
}

#[test]
fn rejected_inspector_write_reports_path_and_retries_after_unmount() {
    let mut e = Editor::new(false);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = DopesheetMount::new(&mut store, "ds");
    mount.try_publish(&e.s, &mut store).unwrap();
    let source = r#"@fret(1)
extern readonly incompatible: String? = "ds.selected_key"
export component Wrong() { text(incompatible ?? "empty") }
"#;
    let mut wrong = mount_blueprint_with_tags(
        &mut tree,
        &mut store,
        parse_blueprint_with_tags(source, &[]).unwrap(),
        "Wrong",
        None,
        &[],
    )
    .unwrap();
    e.down(100., 40.);
    e.up(100., 40.);
    let path = store.path("ds.selected_key");
    let rev = store.revision(path);
    let err = mount.try_publish(&e.s, &mut store).unwrap_err();
    assert!(err.to_string().contains("ds.selected_key"));
    assert_eq!(store.revision(path), rev);
    assert!(
        mount
            .flush(
                &e.s,
                &mut BaseRuntime::default(),
                &mut tree,
                &mut store,
                &mut wrong
            )
            .is_err()
    );
    wrong.unmount(&mut tree, &mut store);
    assert!(mount.try_publish(&e.s, &mut store).unwrap());
    assert!(!mount.try_publish(&e.s, &mut store).unwrap());
}

#[test]
fn foreign_runtime_tree_or_mounted_store_cannot_change_any_projection() {
    let mut e = Editor::new(false);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = DopesheetMount::new(&mut store, "ds");
    e.s.rebuild_snapshot().unwrap();
    mount.try_publish(&e.s, &mut store).unwrap();
    let fields = [
        "playhead_tick",
        "playhead_readout",
        "fps",
        "ticks_per_second",
        "fps_num",
        "fps_den",
        "playing",
        "loop_enabled",
        "zoom",
        "view_mode",
        "selection_count",
        "can_undo",
        "can_redo",
        "tracks",
        "selected_key",
    ];
    let paths = fields.map(|name| store.path(&format!("ds.{name}")));
    let snapshot =
        |store: &DataStore| paths.map(|path| (store.get(path).cloned(), store.revision(path)));
    let mut other_tree = UiTree::new();
    let mut other_store = DataStore::new();
    let blueprint = || {
        parse_blueprint_with_tags(
            "@fret(1)
export component Empty() { col {} }",
            &[],
        )
        .unwrap()
    };
    let mut foreign = BaseRuntime::default();
    let _bound = foreign
        .mount(
            &mut other_tree,
            &mut other_store,
            blueprint(),
            "Empty",
            Default::default(),
        )
        .unwrap();
    let mut local =
        mount_blueprint_with_tags(&mut tree, &mut store, blueprint(), "Empty", None, &[]).unwrap();
    let mut wrong =
        mount_blueprint_with_tags(&mut tree, &mut other_store, blueprint(), "Empty", None, &[])
            .unwrap();
    let before = snapshot(&store);
    e.s.set_playhead(Tick(FLICKS_PER_SECOND));
    e.s.play();
    e.down(100., 40.);
    e.up(100., 40.);
    e.s.rebuild_snapshot().unwrap();
    assert!(
        mount
            .flush(&e.s, &mut foreign, &mut tree, &mut store, &mut local)
            .is_err()
    );
    assert_eq!(snapshot(&store), before);
    let mut base = BaseRuntime::default();
    assert!(
        mount
            .flush(&e.s, &mut base, &mut tree, &mut store, &mut wrong)
            .is_err()
    );
    assert_eq!(snapshot(&store), before);
    assert!(
        mount
            .flush(&e.s, &mut base, &mut other_tree, &mut store, &mut local)
            .is_err()
    );
    assert_eq!(snapshot(&store), before);
    assert!(
        mount
            .flush(&e.s, &mut base, &mut tree, &mut store, &mut local)
            .unwrap()
    );
}

#[test]
fn same_name_foreign_canvas_contract_is_rejected() {
    use fret_data::patch::TagSpec;
    let tags = &[TagSpec::new("dopesheet", &[]).with_projected_contract("other-kit", 1)];
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let source = "@fret(1)
export component Foreign() { dopesheet &canvas(w: 400dp, h: 160dp) }";
    let mounted = mount_blueprint_with_tags(
        &mut tree,
        &mut store,
        parse_blueprint_with_tags(source, tags).unwrap(),
        "Foreign",
        None,
        tags,
    )
    .unwrap();
    let node = mounted.named_node("canvas").unwrap();
    assert_eq!(mounted.tag(node), Some("dopesheet"));
    assert!(
        DopesheetPanes::bind(&tree, &mounted, Some(node))
            .canvas(&tree)
            .is_none()
    );
}

fn set_timebase(doc: &mut TimelineDoc, ticks: i64, rate: FrameRate) {
    let mut base = doc.timebase().clone();
    base.ticks_per_second = ticks;
    base.tempo_map =
        dopesheet::time::TempoMap::try_new(ticks, base.tempo_map.points().to_vec()).unwrap();
    base.frame_rate = rate;
    doc.set_timebase(base).unwrap();
}

#[test]
fn integer_timebase_and_warmed_numeric_playback() {
    let (mut doc, _, _) = document();
    set_timebase(&mut doc, 48000, FrameRate::try_new(30000, 1001).unwrap());
    let mut s = DopesheetSession::from_doc(doc, viewport()).unwrap();
    let mut store = DataStore::new();
    let mut mount = DopesheetMount::new(&mut store, "ds");
    s.play();
    s.rebuild_snapshot().unwrap();
    mount.try_publish(&s, &mut store).unwrap();
    for (field, value) in [
        ("ticks_per_second", 48000),
        ("fps_num", 30000),
        ("fps_den", 1001),
    ] {
        let path = store.path(&format!("ds.{field}"));
        assert_eq!(store.get(path), Some(&UiValue::I64(value)));
    }
    let fps = store.path("ds.fps");
    assert_eq!(store.get(fps), Some(&UiValue::F64(30000. / 1001.)));
    let readout = store.path("ds.playhead_readout");
    let rev = store.revision(readout);
    let mut frame = || {
        s.advance_playback(1. / 60.).unwrap();
        s.rebuild_snapshot().unwrap();
        assert!(mount.publish_numeric(&s, &mut store).unwrap());
    };
    for _ in 0..4 {
        frame();
    }
    let measured = allocation_counter::measure(|| {
        for _ in 0..60 {
            frame();
        }
    });
    assert_eq!(measured.bytes_total, 0);
    assert_eq!(store.revision(readout), rev);
    assert!(mount.try_publish(&s, &mut store).unwrap());
    assert_ne!(store.revision(readout), rev);
}

#[test]
fn unchanged_row_metadata_survives_continuous_scroll_and_curve_edits() {
    let mut e = Editor::new(false);
    let short = Viewport2D {
        canvas_px: (400., 64.),
        ..viewport()
    };
    e.s.set_viewport(short).unwrap();
    let mut store = DataStore::new();
    let mut mount = DopesheetMount::new(&mut store, "ds");
    let tracks = store.path("ds.tracks");
    e.s.rebuild_snapshot().unwrap();
    mount.try_publish(&e.s, &mut store).unwrap();
    let rev = store.revision(tracks);
    for offset in [0.1, 0.2, 0.0] {
        e.s.set_viewport(Viewport2D {
            scroll_y_px: offset,
            ..short
        })
        .unwrap();
        e.s.rebuild_snapshot().unwrap();
        assert!(mount.try_publish(&e.s, &mut store).unwrap());
    }
    let measured = allocation_counter::measure(|| {
        for i in 1..32 {
            e.s.set_viewport(Viewport2D {
                scroll_y_px: i as f32 * 0.25,
                ..short
            })
            .unwrap();
            e.s.rebuild_snapshot().unwrap();
            assert!(mount.try_publish(&e.s, &mut store).unwrap());
        }
    });
    assert_eq!(measured.bytes_total, 0);
    e.down(100., 32.);
    e.drag(130., 32.);
    e.up(130., 32.);
    assert_eq!(e.times()[0], Tick(130));
    e.key(KeyCode::Escape);
    e.s.rebuild_snapshot().unwrap();
    let measured = allocation_counter::measure(|| {
        mount.try_publish(&e.s, &mut store).unwrap();
    });
    assert_eq!(measured.bytes_total, 0);
    assert_eq!(store.revision(tracks), rev);

    // Changing one name must retain the sibling's record even across a reload.
    let before = store.get(tracks).unwrap().clone();
    let (mut doc, track, _) = document();
    doc.set_track_properties(
        track,
        TrackProperties {
            name: "Renamed".into(),
            ..Default::default()
        },
    )
    .unwrap();
    e.s.reload(doc).unwrap();
    e.s.rebuild_snapshot().unwrap();
    assert!(mount.try_publish(&e.s, &mut store).unwrap());
    let after = store.get(tracks).unwrap().as_list().unwrap();
    assert_eq!(
        after[0].as_object().unwrap()["name"].as_str(),
        Some("Renamed")
    );
    assert!(std::ptr::eq(
        before.as_list().unwrap()[1].as_object().unwrap(),
        after[1].as_object().unwrap()
    ));
}

fn routed_canvas() -> (UiTree, OccupantId) {
    use fret_core::{NodeKind, NodeStyle};
    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.node_mut(node)
        .unwrap()
        .set_bounds(Rect::new(10., 20., 400., 160.))
        .unwrap();
    let pane = tree.occupant_id(node).unwrap();
    (tree, pane)
}

#[test]
fn routed_key_drag_requires_edit_eligibility_through_release() {
    let preview = || {
        let mut e = Editor::new(false);
        let (tree, pane) = routed_canvas();
        assert!(e.routed(&tree, pane, down(100., 40.)).capture_requested);
        e.routed(&tree, pane, motion(130., 40.));
        assert_eq!(
            e.s.rebuild_snapshot().unwrap().dopesheet_keys[0].tick,
            Tick(130)
        );
        (e, tree, pane)
    };
    let (mut e, tree, pane) = preview();
    let committed = e.routed(&tree, pane, up(130., 40.));
    assert!(committed.capture_released && committed.document_changed);
    assert_eq!(e.times()[0], Tick(130));
    assert_eq!(e.s.history().undo_len(), 1);

    for state in [PseudoState::READ_ONLY, PseudoState::DISABLED] {
        for next in [
            up(130., 40.),
            motion(135., 40.),
            InputEvent::PointerMove {
                id: PointerId::Touch(1),
                point: point(140., 40.),
                delta: [0., 0.],
            },
            InputEvent::PointerUp {
                id: PointerId::Mouse,
                point: point(130., 40.),
                button: PointerButton::Middle,
            },
        ] {
            let (mut e, mut tree, pane) = preview();
            tree.set_pseudo_state(pane.node(), state, true);
            let cancelled = e.routed(&tree, pane, next);
            assert!(cancelled.capture_released && !cancelled.document_changed);
            assert!(e.input.captured_pointer(&e.s).is_none());
            assert!(e.s.doc().preview().active_lease().is_none());
            assert_eq!(
                e.s.rebuild_snapshot().unwrap().dopesheet_keys[0].tick,
                Tick(100)
            );
            tree.set_pseudo_state(pane.node(), state, false);
            assert!(!e.routed(&tree, pane, up(135., 40.)).document_changed);
            assert_eq!(e.times()[0], Tick(100));
            assert_eq!(e.s.history().undo_len(), 0);
        }
    }
}

#[test]
fn drag_permissions_follow_the_capture_owner_across_local_traps_and_modals() {
    use fret_core::{
        FocusMode, NodeKind, NodeStyle, SeatId,
        behaviors::{FocusScope, Layer, LayerKind, OpenPresentation},
    };
    let (mut tree, pane) = routed_canvas();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let scope = tree.spawn(NodeKind::Box, NodeStyle::default());
    let local = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
    );
    tree.append_child(root, pane.node()).unwrap();
    tree.append_child(root, scope).unwrap();
    tree.append_child(scope, local).unwrap();
    tree.set_focus_scope(
        scope,
        Some(FocusScope::default().with(|scope| scope.trap = true)),
    );
    let mut e = Editor::new(false);
    let send = |tree: &mut UiTree, e: &mut Editor, event| {
        tree.with_input_origin(root, SeatId(1), |tree| e.routed(tree, pane, event))
    };
    assert!(send(&mut tree, &mut e, down(100., 40.)).capture_requested);
    assert!(tree.set_focus_for_seat(root, SeatId::PRIMARY, local));
    send(&mut tree, &mut e, motion(130., 40.));
    // The same pointer ID on the trapped seat cannot finish or cancel this preview.
    assert_eq!(
        e.routed(&tree, pane, up(150., 40.)),
        DopesheetOutcome::default()
    );
    assert_eq!(
        e.s.rebuild_snapshot().unwrap().dopesheet_keys[0].tick,
        Tick(130)
    );
    assert!(send(&mut tree, &mut e, up(130., 40.)).document_changed);
    assert_eq!(e.times()[0], Tick(130));
    assert!(send(&mut tree, &mut e, down(130., 40.)).capture_requested);
    send(&mut tree, &mut e, motion(160., 40.));
    assert_eq!(
        e.s.rebuild_snapshot().unwrap().dopesheet_keys[0].tick,
        Tick(160)
    );
    let modal = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.open_presentation(OpenPresentation::surface(
        root,
        Layer::new(modal, LayerKind::Modal),
    ))
    .unwrap();
    let cancelled = send(&mut tree, &mut e, up(160., 40.));
    assert!(cancelled.capture_released && !cancelled.document_changed);
    assert!(e.s.doc().preview().active_lease().is_none());
    assert_eq!(e.times()[0], Tick(130));
    assert_eq!(e.s.history().undo_len(), 1);
}

#[test]
fn read_only_canvas_cancels_clip_preview_and_blocks_clip_shortcuts() {
    let mut e = Editor::new(true);
    let (mut tree, pane) = routed_canvas();
    assert!(e.routed(&tree, pane, down(150., 64.)).capture_requested);
    e.routed(&tree, pane, motion(170., 64.));
    assert_eq!(e.s.rebuild_snapshot().unwrap().ripple_ghosts_px[0].x0, 130.);
    tree.set_pseudo_state(pane.node(), PseudoState::READ_ONLY, true);
    let cancelled = e.routed(&tree, pane, up(170., 64.));
    assert!(cancelled.capture_released && !cancelled.document_changed);
    assert!(e.s.rebuild_snapshot().unwrap().ripple_ghosts_px.is_empty());
    assert!(!e.routed(&tree, pane, down(150., 64.)).capture_requested);
    assert_eq!(e.s.selection().clips, [e.clip]);
    e.s.set_playhead(Tick(180));
    for event in [
        press(KeyCode::Character("s".into()), Modifiers::default()),
        press(
            KeyCode::Arrow(NavDirection::Right),
            Modifiers {
                alt: true,
                ..Default::default()
            },
        ),
    ] {
        assert!(!e.routed(&tree, pane, event).document_changed);
    }
    assert_eq!(e.s.doc().clip(e.clip).unwrap().start, Tick(110));
    assert_eq!(e.s.history().undo_len(), 0);
}

#[test]
fn read_only_canvas_allows_inspection_without_editing_or_undoing() {
    let mut e = Editor::new(false);
    let (mut tree, pane) = routed_canvas();
    // Seed undo history so that an accidentally routed Ctrl+Z would change the document.
    e.s.slip_clip(e.clip, 5).unwrap();
    let head = e.s.doc().history_head();
    tree.set_pseudo_state(pane.node(), PseudoState::READ_ONLY, true);
    let mut send = |event| e.routed(&tree, pane, event);
    let hit = send(down(100., 40.));
    assert!(hit.selection_changed && !hit.capture_requested);
    assert!(!send(motion(130., 40.)).document_changed);
    assert!(!send(up(130., 40.)).document_changed);
    for (key, mods) in [
        (KeyCode::Delete, Modifiers::default()),
        (KeyCode::Character("i".into()), Modifiers::default()),
        (KeyCode::Character("v".into()), Modifiers::PRIMARY),
        (KeyCode::Character("z".into()), Modifiers::PRIMARY),
    ] {
        assert!(!send(press(key, mods)).document_changed);
    }
    assert!(send(down(60., 10.)).playhead_changed);
    assert!(send(up(80., 10.)).capture_released);
    assert!(
        send(InputEvent::PointerDown {
            id: PointerId::Mouse,
            point: point(200., 90.),
            button: PointerButton::Middle,
        })
        .capture_requested
    );
    assert!(send(motion(240., 90.)).viewport_changed);
    assert!(
        send(InputEvent::PointerUp {
            id: PointerId::Mouse,
            point: point(240., 90.),
            button: PointerButton::Middle,
        })
        .capture_released
    );
    let wheel_out = send(InputEvent::Wheel {
        id: PointerId::Mouse,
        point: point(120., 50.),
        delta: [0., 40.],
        modifiers: Modifiers::default(),
    });
    assert!(wheel_out.consumed && wheel_out.needs_tick);
    assert!(e.s.advance_frame(1.0).unwrap().needs_redraw);
    assert_eq!(e.s.doc().history_head(), head);
    assert_eq!(e.times(), &[Tick(100), Tick(200)]);
    assert!(e.s.doc().preview().active_lease().is_none());
}

#[test]
fn transformed_canvas_maps_click_drag_zoom_and_cancels_on_transform_change() {
    use fret_core::Transform2d;
    let mut e = Editor::new(false);
    let (mut tree, target) = routed_canvas();
    let node = target.node();
    let transform = Transform2d {
        scale: [2.; 2],
        origin: [0.; 2],
        ..Default::default()
    };
    tree.node_mut(node)
        .unwrap()
        .set_transform(transform)
        .unwrap();
    let send = |e: &mut Editor, tree: &UiTree, event| {
        e.input
            .handle_tree_event(&mut e.s, tree, target, &event)
            .unwrap()
    };
    assert!(send(&mut e, &tree, down(200., 80.)).capture_requested);
    assert_eq!(e.s.selection_count(), 1);
    send(&mut e, &tree, motion(260., 80.));
    assert!(send(&mut e, &tree, up(260., 80.)).document_changed);
    assert_eq!(e.times()[0], Tick(130));
    send(&mut e, &tree, down(260., 80.));
    send(&mut e, &tree, motion(300., 80.));
    tree.node_mut(node)
        .unwrap()
        .set_transform(Transform2d {
            translate: [20., 0.],
            ..transform
        })
        .unwrap();
    assert!(send(&mut e, &tree, up(300., 80.)).capture_released);
    assert_eq!(e.times()[0], Tick(130));
    let wheel_out = send(
        &mut e,
        &tree,
        InputEvent::Wheel {
            id: PointerId::Mouse,
            point: point(280., 80.),
            delta: [0., 40.],
            modifiers: Modifiers::default(),
        },
    );
    assert!(wheel_out.consumed && wheel_out.needs_tick);
    assert!(e.s.advance_frame(1.0).unwrap().needs_redraw);
    assert!((e.s.viewport().tick_to_x_f64(Tick(130).into()) - 130.).abs() < 1e-5);
}

#[test]
fn duplicate_down_and_moved_origin_cancel_without_eating_other_buttons() {
    let mut e = Editor::new(true);
    for duplicate in [true, false] {
        assert!(e.down(100., 40.).capture_requested);
        e.drag(125., 40.);
        let lease = e.s.doc().preview().active_lease().unwrap();
        for (id, button) in [
            (PointerId::Touch(2), PointerButton::Primary),
            (PointerId::Mouse, PointerButton::Middle),
        ] {
            assert!(
                !e.event(InputEvent::PointerDown {
                    id,
                    button,
                    point: [-1., -1.]
                })
                .consumed
            );
            assert_eq!(e.s.doc().preview().active_lease(), Some(lease));
        }
        let outcome = if duplicate {
            e.down(200., 40.)
        } else {
            e.input
                .handle_event(
                    &mut e.s,
                    Rect::new(20., 20., 400., 160.),
                    &up(125., 40.),
                    Modifiers::default(),
                )
                .unwrap()
        };
        assert!(outcome.capture_released && !outcome.document_changed);
        assert!(e.s.doc().preview().active_lease().is_none());
        assert_eq!(e.times()[0], Tick(100));
        assert!(!e.s.can_undo());
    }
}

#[test]
fn pane_removal_releases_only_its_own_gesture() {
    let mut e = Editor::new(true);
    let owner = e.s.active_pane();
    assert!(e.s.remove_pane(owner).is_err());
    let next = e.s.add_pane(viewport()).unwrap();
    e.down(100., 40.);
    e.drag(130., 40.);
    let lease = e.s.doc().preview().active_lease().unwrap();
    for _ in 0..4 {
        let id = e.s.add_pane(viewport()).unwrap();
        assert!(!e.s.remove_pane(id).unwrap());
        assert!(e.s.remove_pane(id).is_err());
        assert_eq!(e.s.doc().preview().active_lease(), Some(lease));
    }
    assert!(e.s.remove_pane(owner).unwrap());
    assert_eq!(e.s.active_pane(), next);
    assert!(e.s.pane_projection(owner).is_err());
    assert!(e.input.captured_pointer(&e.s).is_none());
    assert!(e.s.doc().preview().active_lease().is_none());
    assert!(!e.up(130., 40.).document_changed);
    assert_eq!(e.times()[0], Tick(100));
    assert!(matches!(
        e.s.remove_pane(next),
        Err(fret_dopesheet::DopesheetError::LastPane)
    ));
}

#[test]
fn incoming_preview_leases_are_discarded_before_open_or_reload() {
    let leased = || {
        let (mut doc, track, _) = document();
        doc.begin_lease(dopesheet::SessionId(77), &[track], Default::default())
            .unwrap();
        doc
    };
    for shared in [false, true] {
        let mut e = Editor::new(shared);
        e.s = if shared {
            DopesheetSession::multi_view(leased(), viewport())
        } else {
            DopesheetSession::from_doc(leased(), viewport())
        }
        .unwrap();
        for _ in 0..2 {
            assert!(e.s.doc().preview().active_lease().is_none());
            e.down(100., 40.);
            e.drag(150., 40.);
            assert!(e.s.doc().preview().active_lease().is_some());
            assert!(e.s.reload(leased()).unwrap());
        }
    }
}

#[test]
fn frame_all_ignores_but_preserves_selection_and_shift_f_fits_it() {
    let mut e = Editor::new(false);
    let f = || KeyCode::Character("f".into());
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    e.down(100., 40.);
    e.up(100., 40.);
    for (x, span) in [(100., 1.25), (200., 125.)] {
        if x == 200. {
            e.send(down(x, 40.), shift);
            e.up(x, 40.);
        }
        let selection = e.s.selection().clone();
        e.event(press(f(), shift));
        while e.s.needs_tick() {
            e.s.advance_frame(0.05).unwrap();
        }
        assert_eq!(e.s.viewport().time_spanned, span);
        e.key(f());
        while e.s.needs_tick() {
            e.s.advance_frame(0.05).unwrap();
        }
        assert_eq!(e.s.viewport().time_spanned, 137.5);
        assert_eq!(e.s.selection(), &selection);
        e.s.set_viewport(viewport()).unwrap();
    }
    e.s.reload(TimelineDoc::new(DocId(0))).unwrap();
    assert!(!e.key(f()).viewport_changed);
}

#[test]
fn zero_nle_deltas_validate_without_changing_history_or_redo() {
    use dopesheet::{model::TrackFlags, nle::TrimEdge};
    let mut e = Editor::new(false);
    let (mut doc, _, id) = document();
    set_timebase(&mut doc, 10, FrameRate::FPS_60);
    e.s.reload(doc).unwrap();
    e.down(140., 64.);
    e.up(140., 64.);
    e.s.slip_clip(id, 1).unwrap();
    e.s.undo().unwrap();
    let state = |s: &DopesheetSession| {
        (
            s.doc().history_head(),
            s.history().undo_len(),
            s.history().redo_len(),
        )
    };
    let before = state(&e.s);
    assert_eq!(before.2, 1);
    let measured = allocation_counter::measure(|| {
        e.s.trim_clip(id, TrimEdge::Head, 0).unwrap();
        e.s.slip_clip(id, 0).unwrap();
        e.s.slide_clip(id, 0).unwrap();
    });
    assert_eq!(measured.bytes_total, 0);
    assert_eq!(e.s.selection().clips, [id]);
    for shift in [true, false] {
        assert!(
            !e.event(press(
                KeyCode::Arrow(NavDirection::Right),
                Modifiers {
                    shift,
                    alt: true,
                    ..Default::default()
                }
            ))
            .document_changed
        );
    }
    assert_eq!(state(&e.s), before);
    let (mut doc, _, clip) = document();
    let owner = doc
        .tracks()
        .find(|(_, t)| matches!(t.kind(), TrackKind::Clip(_)))
        .unwrap()
        .0;
    doc.set_track_properties(
        owner,
        TrackProperties {
            flags: TrackFlags::LOCKED,
            ..Default::default()
        },
    )
    .unwrap();
    for doc in [doc, TimelineDoc::new(DocId(0))] {
        e.s.reload(doc).unwrap();
        assert!(e.s.trim_clip(clip, TrimEdge::Tail, 0).is_err());
        assert!(e.s.slip_clip(clip, 0).is_err());
        assert!(e.s.slide_clip(clip, 0).is_err());
    }
}

#[test]
fn primary_modifier_toggles_hovered_tangent_once() {
    for modifiers in [
        Modifiers {
            ctrl: true,
            ..Default::default()
        },
        Modifiers {
            meta: true,
            ..Default::default()
        },
    ] {
        let mut e = Editor::new(false);
        e.down(100., 40.);
        e.up(100., 40.);
        let a = e.s.selection().keys[0];
        e.s.set_view_mode(ViewMode::GraphEditor {
            y_mode: YAxisMode::Raw,
        })
        .unwrap();
        let b =
            e.s.rebuild_snapshot()
                .unwrap()
                .graph_keys
                .iter()
                .find(|k| k.key_id != a.1)
                .copied()
                .unwrap();
        let [x, y] = b.position_px;
        e.drag(x, y);
        let [x, y] =
            e.s.rebuild_snapshot()
                .unwrap()
                .interaction
                .tangent_handles
                .iter()
                .find(|h| h.key_id == b.key_id && h.handle_px[0] < x)
                .unwrap()
                .handle_px;
        e.send(down(x, y), modifiers);
        e.up(x, y);
        assert_eq!(e.s.selection().keys, [a, (e.track, b.key_id)]);
    }
}

#[test]
fn header_credentials_expire_on_pane_switch_and_document_replacement() {
    let mut e = Editor::new(true);
    let original = e.s.active_pane();
    let peer = e.s.add_pane(viewport()).unwrap();
    let mut store = DataStore::new();
    let mut mount = DopesheetMount::new(&mut store, "ds");
    e.s.rebuild_all_panes().unwrap();
    mount.try_publish(&e.s, &mut store).unwrap();
    let id = format!("{}:{}", e.track.index(), e.track.generation());
    assert_eq!(mount.track_id_for(&e.s, &id), Some(e.track));
    e.s.activate_pane(peer).unwrap();
    assert!(!mount.activate_header(&mut e.s, &id, false));
    e.s.activate_pane(original).unwrap();
    let (doc, track, _) = document();
    assert_eq!(track, e.track);
    e.s.reload(doc).unwrap();
    assert!(!mount.activate_header(&mut e.s, &id, false));
    assert_eq!(e.s.selection_count(), 0);
    e.s.rebuild_all_panes().unwrap();
    mount.try_publish(&e.s, &mut store).unwrap();
    assert!(mount.activate_header(&mut e.s, &id, false));
}

#[test]
fn collapsing_a_scrolled_group_clamps_the_header_and_sheet_together() {
    let mut doc = TimelineDoc::new(DocId(1));
    let group = doc.add_track(None, TrackKind::Group).unwrap();
    for _ in 0..40 {
        doc.add_track(Some(group), TrackKind::Group).unwrap();
    }
    let mut s = DopesheetSession::from_doc(doc, viewport()).unwrap();
    let mut store = DataStore::new();
    let mut mount = DopesheetMount::new(&mut store, "ds");
    s.rebuild_snapshot().unwrap();
    mount.try_publish(&s, &mut store).unwrap();
    let id = format!("{}:{}", group.index(), group.generation());
    assert!(s.scroll_tracks(1000.).unwrap());
    assert!(s.viewport().scroll_y_px > 800.);
    assert!(mount.activate_header(&mut s, &id, true));
    assert_eq!(s.viewport().scroll_y_px, 0.);
    assert_eq!(s.rebuild_snapshot().unwrap().visible_rows.len(), 1);
    mount.try_publish(&s, &mut store).unwrap();
    assert_eq!(
        store
            .get(store.find_path("ds.content_height_px").unwrap())
            .unwrap()
            .as_f64(),
        Some(24.)
    );
}

#[test]
fn pinch_zooms_exponentially_at_cursor_and_trackpad_cancelled_is_ignored() {
    let mut e = Editor::new(false);
    let before = *e.s.viewport();
    let cursor = point(120., 50.);

    // Positive pinch zooms in around cursor.
    let zoomed = e.event(InputEvent::Pinch {
        pointer: PointerId::Mouse,
        position: cursor,
        delta: 0.35,
        phase: fret_core::ScrollPhase::Moved,
    });
    assert!(zoomed.consumed && zoomed.viewport_changed && zoomed.zoom_changed);
    assert!(e.s.viewport().time_spanned < before.time_spanned);
    assert!((e.s.viewport().tick_to_x_f64(Tick(120).into()) - 120.).abs() < 1e-4);

    // Equal negative pinch restores exact span (exponential inverse symmetry).
    let restored = e.event(InputEvent::Pinch {
        pointer: PointerId::Mouse,
        position: cursor,
        delta: -0.35,
        phase: fret_core::ScrollPhase::Ended,
    });
    assert!(restored.consumed && restored.zoom_changed);
    assert!((e.s.viewport().time_spanned - before.time_spanned).abs() < 1e-5);
    assert!((e.s.viewport().time_min.to_f64() - before.time_min.to_f64()).abs() < 1e-5);

    // Cancelled pinch and cancelled trackpad scroll must not mutate viewport.
    let snapshot = *e.s.viewport();
    let cancel_pinch = e.event(InputEvent::Pinch {
        pointer: PointerId::Mouse,
        position: cursor,
        delta: 0.5,
        phase: fret_core::ScrollPhase::Cancelled,
    });
    assert!(!cancel_pinch.viewport_changed);
    assert_eq!(e.s.viewport(), &snapshot);

    let cancel_scroll = e.event(InputEvent::TrackpadScroll {
        id: PointerId::Mouse,
        point: cursor,
        delta: [24., 48.],
        modifiers: Modifiers::default(),
        phase: fret_core::ScrollPhase::Cancelled,
    });
    assert!(!cancel_scroll.viewport_changed);
    assert_eq!(e.s.viewport(), &snapshot);

    // Extreme negative pinch spike stays positive and finite.
    let spike = e.event(InputEvent::Pinch {
        pointer: PointerId::Mouse,
        position: cursor,
        delta: -5.0,
        phase: fret_core::ScrollPhase::Moved,
    });
    assert!(spike.consumed && e.s.viewport().time_spanned.is_finite());
    assert!(e.s.viewport().time_spanned > 0.0);
}

#[test]
fn pinch_during_active_keyframe_drag_is_ignored_without_aborting_edit_commit() {
    let mut e = Editor::new(false);
    let before_vp = *e.s.viewport();
    assert_eq!(e.times(), [Tick(100), Tick(200)]);

    // Start dragging keyframe at x=100, y=40.
    let pressed = e.down(100., 40.);
    assert!(pressed.capture_requested);
    let moved1 = e.event(motion(120., 40.));
    assert!(moved1.consumed);

    // Send Pinch mid-drag (both inside and outside pane): MUST NOT error, blur, or release capture!
    for pos in [point(120., 40.), point(900., 900.)] {
        let pinched = e.event(InputEvent::Pinch {
            pointer: PointerId::Mouse,
            position: pos,
            delta: 0.35,
            phase: fret_core::ScrollPhase::Moved,
        });
        assert!(pinched.consumed);
        assert!(!pinched.capture_released);
        assert!(!pinched.viewport_changed);
        assert_eq!(e.s.viewport(), &before_vp);
    }

    // Continue dragging and commit normally!
    let moved2 = e.event(motion(140., 40.));
    assert!(moved2.consumed);
    let released = e.up(140., 40.);
    assert!(released.capture_released);
    assert!(released.document_changed);
    assert!(released.committed.is_some());
    assert_eq!(e.times(), [Tick(140), Tick(200)]);
}

#[test]
fn setting_default_key_map_preserves_adapter_clip_and_escape_shortcuts() {
    use dopesheet::KeyMap;

    let mut e = Editor::new(false);
    e.s.set_key_map(KeyMap::empty()).unwrap();
    // Custom empty map disables adapter default Escape clear & S split.
    e.down(150., 64.);
    e.up(150., 64.);
    assert_eq!(e.s.selection().clips.as_slice(), &[e.clip]);
    assert!(!e.key(KeyCode::Escape).consumed);
    assert_eq!(e.s.selection_count(), 1);

    // Restoring KeyMap::default() must re-enable adapter Escape clear & clip S split!
    e.s.set_key_map(KeyMap::default()).unwrap();
    assert!(e.key(KeyCode::Escape).selection_changed);
    assert_eq!(e.s.selection_count(), 0);

    e.down(150., 64.);
    e.up(150., 64.);
    e.s.set_playhead(Tick(150));
    let split = e.key(KeyCode::Character("s".into()));
    assert!(split.document_changed);
    assert_eq!(e.s.doc().clip(e.clip).unwrap().duration, Tick(40));
}

#[test]
fn secondary_click_context_hit_double_click_clip_activation_and_2d_graph_pinch() {
    use dopesheet::interaction::HitTarget;

    let mut e = Editor::new(false);
    e.s.rebuild_snapshot().unwrap();

    // Right-clicking a key resolves `context_hit` and locks a ContextMenuModel cleanly.
    let ctx = e.event(InputEvent::PointerDown {
        id: PointerId::Mouse,
        point: point(100., 40.),
        button: PointerButton::Secondary,
    });
    assert!(ctx.consumed);
    assert!(matches!(ctx.context_hit, Some(HitTarget::Key { .. })));
    let model = e.s.context_menu_model((100., 40.)).unwrap();
    assert!(!e.s.context_menu_entries(&model).is_empty());

    // Double-clicking a clip body emits `activated_clip`.
    let activated = e
        .input
        .handle_double_click(
            &mut e.s,
            Rect::new(10., 20., 400., 160.),
            point(150., 64.),
            PointerButton::Primary,
            Modifiers::default(),
        )
        .unwrap();
    assert!(activated.consumed);
    assert_eq!(
        activated
            .activated_clip
            .map(|(_, clip, payload)| (clip, payload)),
        Some((e.clip, PayloadId(1)))
    );

    // DoubleTap also routes to PointerDoubleClick.
    let tap = e.event(InputEvent::DoubleTap {
        pointer: PointerId::Touch(1),
        position: point(150., 64.),
    });
    assert_eq!(tap.activated_clip.map(|(_, clip, _)| clip), Some(e.clip));

    // 2D pinch zoom in GraphEditor zooms both time and vertical value axes.
    e.s.set_view_mode(ViewMode::GraphEditor {
        y_mode: YAxisMode::Raw,
    })
    .unwrap();
    let before = *e.s.viewport();
    let pinch = e.event(InputEvent::Pinch {
        pointer: PointerId::Mouse,
        position: point(200., 96.),
        delta: 0.4,
        phase: fret_core::ScrollPhase::Moved,
    });
    assert!(pinch.consumed && pinch.zoom_changed && pinch.viewport_changed);
    assert!(e.s.viewport().time_spanned < before.time_spanned);
    let before_vspan = before.value_max - before.value_min;
    let after_vspan = e.s.viewport().value_max - e.s.viewport().value_min;
    assert!(after_vspan < before_vspan);
}

#[test]
fn v07_session_authoring_processing_studio_queries_and_mount_projections() {
    use dopesheet::{
        BoundsScope, CurveIsolationMode, CurveSculptMode, EditToolMode, LinkGroupId,
        OutlinerCommand, PaneLinkPolicy, PlaybackIntervals, ScrollAlignment,
        curve::{BakeOptions, BakeStep, SimplifyOptions, SmoothFilter, SmoothOptions},
        interaction::{
            EulerFilterOptions, MirrorAxis, PasteOptions, QuantizeGrid, SoftSelectionConfig,
        },
        model::preview::KeyCollisionPolicy,
        studio::SelectionInspection,
        time::ruler::RulerMode,
    };

    let mut e = Editor::new(true);
    let peer = e.s.add_pane(viewport()).unwrap();
    let link_group = LinkGroupId::from_raw(1, 0);
    e.s.set_pane_link(
        e.s.active_pane(),
        Some(link_group),
        PaneLinkPolicy::TIME_WINDOW | PaneLinkPolicy::SELECTION,
    )
    .unwrap();
    e.s.set_pane_link(
        peer,
        Some(link_group),
        PaneLinkPolicy::TIME_WINDOW | PaneLinkPolicy::SELECTION,
    )
    .unwrap();

    // Tool, range, ruler, speed, loop, and frame stepping.
    e.s.set_tool_mode(EditToolMode::Razor).unwrap();
    assert_eq!(e.s.tool_mode(), EditToolMode::Razor);
    e.s.set_tool_mode(EditToolMode::Select).unwrap();
    let work = TickRange::try_new(Tick(50), Tick(250)).unwrap();
    e.s.set_work_range(Some(work)).unwrap();
    assert_eq!(e.s.work_range(), Some(work));
    e.s.set_context_range(Some(work)).unwrap();
    assert_eq!(e.s.context_range(), Some(work));
    e.s.set_loop_mode(LoopMode::Range(work));
    e.s.set_loop_enabled(true).unwrap();
    e.s.set_speed(2.0).unwrap();
    e.s.set_ruler_mode(RulerMode::Frames).unwrap();
    assert!(e.s.time_bounds(BoundsScope::Document).unwrap().is_some());
    let tw = e.s.time_window().unwrap();
    assert!(e.s.set_time_window(tw).is_ok());
    assert!(e.s.value_window().is_ok());
    e.s.sync_links(e.s.active_pane()).unwrap();
    e.s.play();
    let mut intervals = PlaybackIntervals::default();
    let frame = e.s.advance_frame_into(1.0 / 60.0, &mut intervals).unwrap();
    assert!(frame.needs_tick);
    assert!(!intervals.is_empty());
    e.s.pause();

    // Outliner & hit_test_point.
    e.s.rebuild_snapshot().unwrap();
    assert!(e.s.hit_test_point((100., 40.)).unwrap().is_some());
    let outliner_res =
        e.s.execute_outliner_command(OutlinerCommand::SelectTrack {
            track: e.track,
            intent: dopesheet::interaction::SelectionIntent::Replace,
        })
        .unwrap();
    assert!(outliner_res.consumed);
    assert!(
        e.s.scroll_to_track(e.track, ScrollAlignment::Nearest)
            .is_ok()
    );
    assert!(e.s.move_sibling(e.track, true).unwrap());
    assert!(e.s.move_sibling(e.track, false).unwrap());

    // Ghost curves, pinning, isolation, sculpt, breakdown, soft selection, clipboard.
    assert_eq!(e.s.capture_ghost_curves(&[e.track]).unwrap(), 1);
    assert!(e.s.toolbar_state().has_ghost_curves);
    assert!(!e.s.toggle_ghost_curves().unwrap());
    assert!(e.s.toggle_ghost_curves().unwrap());
    assert!(e.s.toggle_pin_curve(e.track).unwrap());
    e.s.set_curve_isolation(CurveIsolationMode::DimUnpinned)
        .unwrap();
    e.s.set_soft_selection(SoftSelectionConfig {
        enabled: true,
        radius_ticks: 50,
        ..Default::default()
    })
    .unwrap();

    let keys: Vec<_> =
        e.s.doc()
            .curve_track(e.track)
            .unwrap()
            .dense_to_key()
            .iter()
            .map(|&k| (e.track, k))
            .collect();
    e.s.begin_curve_sculpt(&keys, CurveSculptMode::BlendToDefault)
        .unwrap();
    assert!(e.s.update_curve_sculpt(0.5).unwrap());
    assert!(e.s.drag_feedback_capsule().is_some());
    assert!(e.s.cancel_curve_sculpt().unwrap());

    // Offline curve processing + history jump.
    e.s.bake_curve(e.track, BakeOptions::new(BakeStep::FixedTickStep(Tick(25))))
        .unwrap();
    assert!(e.s.doc().curve_track(e.track).unwrap().times().len() >= 5);
    e.s.smooth_curve(
        e.track,
        None,
        SmoothOptions {
            filter: SmoothFilter::MovingAverage { window_radius: 1 },
            pin_endpoints: true,
        },
    )
    .unwrap();
    e.s.simplify_curve(e.track, None, &[], SimplifyOptions::default())
        .unwrap();
    let _ = e.s.clean_redundant_keys(e.track, None, 1e-6).unwrap();
    let _ =
        e.s.resample_curve(e.track, BakeOptions::new(BakeStep::FixedTickStep(Tick(50))))
            .unwrap();

    let hist = e.s.history_panel_model(10);
    assert!(hist.can_undo());
    if let Some(stamp) = hist.jump_stamp {
        assert!(e.s.jump_history_stamped(stamp, 0).unwrap());
    }

    // Selection + mirror + quantize + copy/paste + Euler filter.
    e.shortcut("a", false);
    assert!(matches!(
        e.s.inspect_selection(),
        SelectionInspection::Keys(_) | SelectionInspection::MixedKind { .. }
    ));
    let copied = e.s.copy_selection().unwrap();
    assert!(!copied.tracks.is_empty());
    assert!(e.s.clipboard().is_some());
    let _ = e.s.paste_keys(None, PasteOptions::default()).unwrap();
    let _ = e.s.mirror_keys(MirrorAxis::Value(0.5)).unwrap();
    let _ =
        e.s.quantize_keys(
            QuantizeGrid::TickStep(Tick(10)),
            KeyCollisionPolicy::OverwriteExisting,
        )
        .unwrap();

    // Euler filter on 3 distinct tracks.
    let mut euler_tracks = [TrackId::from_raw(0, 0); 3];
    {
        let doc = e.s.doc_mut().unwrap();
        for slot in &mut euler_tracks {
            let mut c = CurveTrack::default();
            c.insert_key(CurveKey::new(Tick(0), 170.0, KeyTangent::default()))
                .unwrap();
            c.insert_key(CurveKey::new(Tick(100), -170.0, KeyTangent::default()))
                .unwrap();
            *slot = doc.add_track(None, TrackKind::Curve(c)).unwrap();
        }
    }
    e.s.reconcile_external_doc_edit().unwrap();
    assert!(
        e.s.euler_filter(euler_tracks, EulerFilterOptions::default())
            .unwrap()
    );

    // Mount publishes all 0.7.0 read-only paths and keeps steady-state `publish_numeric` at 0 B.
    let mut store = DataStore::new();
    let mut mount = DopesheetMount::new(&mut store, "ds");
    e.s.rebuild_snapshot().unwrap();
    mount.try_publish(&e.s, &mut store).unwrap();
    let tool_path = store.path("ds.tool_mode");
    let ruler_path = store.path("ds.ruler_mode");
    let speed_path = store.path("ds.speed");
    let iso_path = store.path("ds.curve_isolation");
    let work_path = store.path("ds.work_range");
    assert_eq!(
        store.get(tool_path).and_then(UiValue::as_str),
        Some("select")
    );
    assert_eq!(
        store.get(ruler_path).and_then(UiValue::as_str),
        Some("frames")
    );
    assert_eq!(store.get(speed_path), Some(&UiValue::F64(2.0)));
    assert_eq!(
        store.get(iso_path).and_then(UiValue::as_str),
        Some("dim_unpinned")
    );
    assert!(store.get(work_path).and_then(UiValue::as_object).is_some());
    assert!(mount.visible_row_index(e.track).is_some());

    // Warmed numeric publication allocates 0 bytes!
    let changed_again = mount.publish_numeric(&e.s, &mut store).unwrap();
    let stats = allocation_counter::measure(|| {
        assert!(!mount.publish_numeric(&e.s, &mut store).unwrap());
    });
    assert!(!changed_again, "second publish should not change store");
    assert_eq!(stats.count_total, 0);
}

#[path = "interaction/host.rs"]
mod host;
