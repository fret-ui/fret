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
    InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, PointerButton, PointerId, UiTree,
    UiValue,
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
            DopesheetSession::multi_view(doc, viewport())
        } else {
            DopesheetSession::from_doc(doc, viewport())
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
    let snap = e.s.rebuild_pane(second).unwrap();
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
    assert!(e.event(wheel.clone()).viewport_changed);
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
    assert!(e.s.reload(document().0));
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
    e.key(KeyCode::Space);
    assert!(e.s.is_playing());
    e.key(KeyCode::Space);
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
    assert!(e.key(KeyCode::Character("F".into())).viewport_changed);
    assert_eq!(e.s.viewport().time_spanned, 137.5);
}

#[test]
fn clip_ghost_trim_slip_and_split_use_history() {
    let mut e = Editor::new(true);
    e.down(150., 64.);
    e.drag(170., 64.);
    assert_eq!(e.s.rebuild_snapshot().unwrap().ripple_ghosts_px[0].x0, 130.);
    assert_eq!(e.s.doc().clip(e.clip).unwrap().start, Tick(110));
    assert!(e.up(170., 64.).document_changed);
    assert_eq!(e.s.doc().clip(e.clip).unwrap().start, Tick(130));
    e.down(130., 64.);
    assert!(e.up(140., 64.).document_changed);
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
    assert!(e.up(x + 12., y - 10.).document_changed);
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
fn status_summarizes_focus_selection_jumps_and_transactions() {
    let mut e = Editor::new(false);
    e.s.set_playhead(Tick(FLICKS_PER_SECOND));
    e.down(100., 40.);
    e.up(120., 40.);
    let a = DopesheetA11ySummary::new(&e.s, Some(e.track));
    assert_eq!(a.track(), Some("Track Height"));
    assert_eq!(a.selection(), "1 item selected");
    assert_eq!(a.playhead(), "Playhead 00:00:01.000");
    assert_eq!(a.undo(), Some("Undo Edit keys"));
    assert_eq!(a.redo(), None);
    e.s.undo().unwrap();
    e.key(KeyCode::Escape);
    let a = DopesheetA11ySummary::new(&e.s, None);
    assert_eq!(a.track(), None);
    assert_eq!(a.selection(), "Selection cleared");
    assert_eq!(a.redo(), Some("Redo Edit keys"));
    assert_eq!(
        DopesheetA11ySummary::after_undo(&e.s).as_deref(),
        Some("Undid Edit keys")
    );
    assert!(e.s.redo().unwrap());
    assert_eq!(
        DopesheetA11ySummary::after_redo(&e.s).as_deref(),
        Some("Redid Edit keys")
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
 expanded: Bool, selected: Bool, depth: Int,
}
extern readonly readout: String = "ds.playhead_readout"
extern readonly tick: Int = "ds.playhead_tick"
extern readonly tracks: List<TrackHeader> = "ds.tracks"
extern readonly selected: Int = "ds.selection_count"
extern readonly undo_available: Bool = "ds.can_undo"
export component Studio() {
 col {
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
    assert!(!e.s.reload(doc));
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
    assert!(
        e.s.set_view_mode(ViewMode::Split {
            split_ratio: f32::NAN,
            y_mode: YAxisMode::Raw
        })
        .is_err()
    );
    assert_eq!(e.s.viewport(), &before);
    e.s.set_view_mode(ViewMode::Split {
        split_ratio: 0.5,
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
    assert!(!e.s.reload(doc));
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
    }
    let doc = e.s.doc();
    assert_eq!(doc.clip(middle).unwrap().source_in, Tick(second + frame));
    assert_eq!(doc.clip(middle).unwrap().start, Tick(second + frame));
    assert_eq!(doc.clip(left).unwrap().duration, Tick(second + frame));
    assert_eq!(doc.clip(right).unwrap().start, Tick(2 * second + frame));
    assert!(e.key(KeyCode::Backspace).document_changed);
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
