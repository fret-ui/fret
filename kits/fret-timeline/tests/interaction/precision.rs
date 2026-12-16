use super::*;
use fret_render::DrawList;
use fret_timeline::{
    MarkerId, TimeExtend, TimeExtendSide, TimelineMarker, TimelineRenderer, TimelineSnapTargets,
};

fn curve_snapshot(tracks: u64, keys: u32) -> TimelineSnapshot {
    let mut rows = Vec::new();
    for n in 0..tracks {
        let mut curve = BezierCurve::new(0.0..=8.0, -2.0..=2.0).unwrap();
        curve
            .insert_keys_f64((0..keys).map(|i| {
                [
                    f64::from(i) * 7.0 / f64::from(keys) + 0.25,
                    (f64::from(i) * 0.1).sin(),
                ]
            }))
            .unwrap();
        rows.push(TimelineTrack::numeric(TrackId(n), "Curve", curve));
    }
    TimelineSnapshot::new(rows).unwrap()
}

fn curves(tracks: u64, keys: u32, selected: bool) -> TimelineController {
    let mut timeline = TimelineController::new(curve_snapshot(tracks, keys));
    if selected {
        timeline.select_marquee(
            SeatId::PRIMARY,
            TimelinePane::CurveEditor,
            CURVES,
            CURVES,
            Modifiers::default(),
        );
        assert_eq!(timeline.selection().len(), keys as usize);
    }
    timeline
}

fn warmed(mut timeline: TimelineController, tracks: usize, handles: usize) {
    let mut renderer = TimelineRenderer::default();
    let mut out = DrawList::new();
    let height = 1600.0;
    let editor = timeline.curve_editor(CURVES, height);
    assert_eq!(editor.tracks().len(), tracks);
    assert_eq!(editor.tangents().count(), handles);
    for _ in 0..2 {
        out.clear();
        renderer.paint_curve_editor(&timeline, CURVES, height, 1.0, &mut out);
        assert!(
            !renderer
                .curve_strokes(&timeline, CURVES, height, 1.0)
                .1
                .is_empty()
        );
    }
    let count = out.commands().len();
    let icons: Vec<_> = out.icons().iter().map(|icon| icon.id()).collect();
    assert!(!icons.is_empty());
    let scrub = timeline.begin_scrub(50.0).unwrap();
    let (_, allocations) = fret_test::measure_allocations(|| {
        for i in 0..8 {
            timeline.scrub_to(scrub.id, 100.0 + f64::from(i)).unwrap();
            assert_eq!(
                timeline.curve_editor(CURVES, height).tracks().count(),
                tracks
            );
            out.clear();
            renderer.paint_curve_editor(&timeline, CURVES, height, 1.0, &mut out);
            assert!(out.is_balanced());
            assert!(
                out.icons()
                    .iter()
                    .map(|icon| icon.id())
                    .eq(icons.iter().copied())
            );
            assert_eq!(out.commands().len(), count);
            assert!(
                !renderer
                    .curve_strokes(&timeline, CURVES, height, 1.0)
                    .1
                    .is_empty()
            );
        }
    });
    assert_eq!(allocations, 0);
}

#[test]
fn b11_warmed_32_curves_reuse_both_outputs() {
    warmed(curves(32, 12, false), 32, 0);
}

#[test]
fn b12_ten_thousand_selected_keys_share_one_track() {
    warmed(curves(1, 10_000, true), 1, 19_998);
}

#[test]
fn b13_warmed_256_tangents_and_scrub_allocate_nothing() {
    warmed(curves(1, 129, true), 1, 256);
}

#[test]
fn b14_offscreen_projection_follows_selection_and_rollback() {
    let mut timeline = curves(32, 3, false);
    let id = TrackId(31);
    let key = timeline
        .snapshot()
        .track(id)
        .unwrap()
        .curve()
        .unwrap()
        .keys()[1]
        .id;
    let target = TimelineSelectId::Key(id, key.into());
    select_keys(&mut timeline, &[target]);
    let projected = |timeline: &TimelineController| {
        timeline
            .curve_editor(CURVES, 1.0)
            .tracks()
            .map(|t| t.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(projected(&timeline), [TrackId(0), id]);
    let mut renderer = TimelineRenderer::default();
    let mut out = DrawList::new();
    let mut paint = |timeline: &TimelineController| {
        out.clear();
        renderer.paint_curve_editor(timeline, CURVES, 1.0, 1.0, &mut out);
        out.commands().len()
    };
    let before = paint(&timeline);
    let tx = timeline.begin_key_drag(target, 200.0).unwrap();
    assert!(timeline.drag_keys(tx, [215.0, 0.0]));
    assert!(timeline.cancel(tx).is_some());
    timeline.set_mode(TimelineMode::Split);
    assert_eq!(paint(&timeline), before);
    timeline.clear_selection();
    timeline.set_mode(TimelineMode::CurveEditor);
    assert_eq!(projected(&timeline), [TrackId(0)]);
    assert!(paint(&timeline) < before);
    select_keys(&mut timeline, &[target]);
    let mut host = Document {
        snapshot: curve_snapshot(32, 3),
        ..Document::default()
    };
    timeline.delete_selected_keys(&mut host).unwrap().unwrap();
    assert_eq!(projected(&timeline), [TrackId(0)]);
    timeline
        .apply_transaction(&host.undo[0], TimelineDirection::Reverse)
        .unwrap();
    assert_eq!(projected(&timeline), [TrackId(0)]);
    select_keys(&mut timeline, &[target]);
    assert_eq!(projected(&timeline), [TrackId(0), id]);
    timeline
        .apply_transaction(&host.undo[0], TimelineDirection::Forward)
        .unwrap();
    assert_eq!(projected(&timeline), [TrackId(0)]);
    assert!(paint(&timeline) < before);
}

#[test]
fn b15_pixel_magnets_and_b16_multi_key_translation() {
    for zoom in [25.0, 100.0, 1600.0] {
        let (snapshot, [a, b, _]) = snapshot();
        let marker = TimelineMarker {
            id: MarkerId(1),
            label: "Beat".into(),
            time: 1.5,
        };
        let mut timeline = TimelineController::new(snapshot.with_markers([marker]).unwrap());
        *timeline.time_axis_mut() = TimeAxisTransform::new(0.0, zoom);
        let mut targets = TimelineSnapTargets::default();
        targets.markers = true;
        targets.tolerance_px = 5.0;
        assert!(timeline.set_snap_targets(targets));
        let anchor = TimelineSelectId::Key(NUMERIC, a.into());
        select_keys(
            &mut timeline,
            &[anchor, TimelineSelectId::Key(NUMERIC, b.into())],
        );
        let id = timeline.begin_key_drag(anchor, zoom).unwrap();
        for (offset, expected) in [(4.0, 1.5), (6.0, 1.5 + 6.0 / zoom), (-4.0, 1.5)] {
            assert!(timeline.drag_keys(id, [1.5 * zoom + offset, 0.0]));
            let x = position(timeline.snapshot(), NUMERIC, a)[0];
            let y = position(timeline.snapshot(), NUMERIC, b)[0];
            assert!((x - expected).abs() < 1e-12);
            assert!((y - x - 1.0).abs() < 1e-12);
        }
        assert!(timeline.cancel(id).is_some());
        let tx = timeline.begin_marker_drag(MarkerId(1), 1.5 * zoom).unwrap();
        timeline.drag_transport(tx.id, 1.5 * zoom + 3.0).unwrap();
        assert_ne!(timeline.snapshot().marker(MarkerId(1)).unwrap().time, 1.5);
        assert!(timeline.cancel(tx.id).is_some());
    }
}

#[test]
fn playhead_grid_and_other_keys_exclude_moving_targets() {
    let (snapshot, [a, _, _]) = snapshot();
    let mut timeline = TimelineController::new(snapshot);
    timeline.set_playhead(1.25);
    let mut targets = TimelineSnapTargets::default();
    targets.playhead = true;
    targets.neighboring_keys = true;
    targets.grid = TimeSnapMode::Seconds(1.0);
    assert!(timeline.set_snap_targets(targets));
    let id = timeline
        .begin_key_drag(TimelineSelectId::Key(NUMERIC, a.into()), 100.0)
        .unwrap();
    for (x, expected) in [
        (122.0, 1.25),
        (126.0, 1.25),
        (148.0, 1.5),
        (105.0, 1.0),
        (114.0, 1.14),
        (116.0, 1.16),
    ] {
        assert!(timeline.drag_keys(id, [x, 0.0]));
        assert!((position(timeline.snapshot(), NUMERIC, a)[0] - expected).abs() < 1e-12);
    }
}

#[test]
fn b17_fractional_frame_rates_keep_absolute_frame_numbers() {
    for fps in [23.976, 29.97, 59.94] {
        let mut time = 0.0;
        for frame in 1..=100_000 {
            time = TimeSnapMode::WholeFrames.snap(time + 1.0 / fps, FrameRate::Custom(fps));
            assert_eq!(time, f64::from(frame) / fps);
        }
    }
}

#[test]
fn b18_time_extend_preview_cancel_veto_undo_redo_and_bounds() {
    let (snapshot, [a, b, c]) = snapshot();
    let mut timeline = TimelineController::new(snapshot);
    let mut doc = Document::default();
    let times = |t: &TimelineController| {
        [
            position(t.snapshot(), NUMERIC, a)[0],
            position(t.snapshot(), NUMERIC, b)[0],
            position(t.snapshot(), NUMERIC, c)[0],
            position(t.snapshot(), EVENTS, KeyId::Event(8))[0],
            position(t.snapshot(), EVENTS, KeyId::Event(9))[0],
        ]
    };
    let before = times(&timeline);
    let right = TimeExtend::new(2.0, TimeExtendSide::Right, 1.0);
    let id = timeline.begin_time_extend(right).unwrap();
    assert_eq!(times(&timeline), [1.0, 2.0, 5.0, 1.5, 4.0]);
    assert!(timeline.preview_time_extend(id, 2.0));
    for delta in [-2.0, 5.0, f64::NAN] {
        assert!(!timeline.preview_time_extend(id, delta));
        assert_eq!(times(&timeline), [1.0, 2.0, 6.0, 1.5, 5.0]);
    }
    assert!(timeline.cancel(id).is_some());
    assert_eq!(times(&timeline), before);
    let id = timeline.begin_time_extend(right).unwrap();
    doc.reject = true;
    assert_eq!(timeline.commit_edit(id, &mut doc), Err("rejected"));
    assert_eq!(times(&timeline), before);
    doc.reject = false;
    let id = timeline
        .begin_time_extend_for_seat(SECONDARY, TimeExtend::new(2.0, TimeExtendSide::Left, -0.5))
        .unwrap();
    assert_eq!(timeline.commit_edit(id, &mut doc), Ok(Some(id)));
    assert_eq!(doc.undo.len(), 1);
    assert_eq!(doc.undo[0].seat(), SECONDARY);
    assert_eq!(doc.undo[0].changes().len(), 2);
    timeline
        .apply_transaction(&doc.undo[0], TimelineDirection::Reverse)
        .unwrap();
    assert_eq!(times(&timeline), before);
    timeline
        .apply_transaction(&doc.undo[0], TimelineDirection::Forward)
        .unwrap();
    assert_eq!(times(&timeline), [0.5, 2.0, 4.0, 1.0, 3.0]);
    let mut locked = TimelineController::new(snapshot_with_locks(false, true).0);
    locked.begin_time_extend(right).unwrap();
    assert_eq!(times(&locked), [1.0, 2.0, 5.0, 1.5, 3.0]);
}
