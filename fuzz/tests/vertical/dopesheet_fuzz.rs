use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, NodeKind, PointerButton, PointerId,
    ScrollPhase, UiTree, behaviors::MotionProperty, text::TextLayoutCache,
};
use fret_data::DataStore;
use fret_dopesheet::{
    DopesheetInput, DopesheetMotionDriver, DopesheetMount, DopesheetRenderer, DopesheetSession,
    dopesheet::{
        AutoKeyChange, AutoKeyMode, AutoKeyValue, CommitPolicy, CurveIsolationMode, DocId,
        EditToolMode, FadeCurve, FadeEnvelope, FrameRate, HistoryPolicy, KeyframeType, LinkGroupId,
        OutlinerCommand, PaneLinkPolicy, PayloadId, PlaybackIntervals, RetimePivotMode, Tick,
        TickRange, TimeExtendSide, TimelineUndoRecord, TrackId,
        curve::{Interpolation, KeyTangent, QuatInterp, TangentFlags, TangentMode},
        eval::PlaybackScratch,
        interaction::{LoopMode, SelectionIntent},
        model::{
            ChannelGroup, Clip, ClipFades, ClipTrack, CurveKey, CurveTrack, DiscreteKind,
            DiscreteTrack, Marker, MarkerTrack, PayloadMeta, PayloadMetaKey, QuatTrack,
            TimelineDoc, TrackFlags, TrackKind, TrackProperties, preview::ReadView,
        },
        time::ruler::RulerMode,
        transaction::HistoryLimits,
        view::{RowLayoutConfig, TrackFilter, TrackKindFilter, ViewMode, Viewport2D, YAxisMode},
    },
};
use fret_fuzz::audit_draw_list_geometry;
use fret_render::{DrawList, Rect};

const PANE_A: Rect = Rect::new(0.0, 0.0, 640.0, 260.0);
const PANE_B: Rect = Rect::new(0.0, 260.0, 640.0, 200.0);

fn ms(millis: i64) -> Tick {
    // Default timebase is 24_000 ticks/sec => 24 ticks per ms.
    Tick(millis * 24)
}

fn tick_range(start_ms: i64, end_ms: i64) -> TickRange {
    TickRange::try_new(ms(start_ms), ms(end_ms - start_ms)).expect("valid non-empty tick range")
}

struct DopesheetScene {
    doc: TimelineDoc,
    group: TrackId,
    primary_curve: TrackId,
    rgba_group: TrackId,
    rgba_tracks: [TrackId; 4],
    discrete: TrackId,
    quat: TrackId,
    clip_track: TrackId,
    markers: TrackId,
}

fn build_scene() -> DopesheetScene {
    let mut doc = TimelineDoc::new(DocId(4207));

    // Group + primary curve track exercising all 5 KeyframeType variants & TangentFlags.
    let group = doc.add_track(None, TrackKind::Group).unwrap();
    doc.set_track_properties(
        group,
        TrackProperties {
            name: "Transform".into(),
            ..Default::default()
        },
    )
    .unwrap();

    let mut curve = CurveTrack::default();
    let k0 = curve
        .insert_key(CurveKey::new(
            ms(400),
            0.25,
            KeyTangent {
                interpolation: Interpolation::Constant,
                tangent_mode: TangentMode::Auto,
                ..Default::default()
            },
        ))
        .unwrap();
    let mut t1 = KeyTangent {
        interpolation: Interpolation::CubicBezier,
        tangent_mode: TangentMode::Free,
        ..Default::default()
    };
    t1.flags = TangentFlags::WEIGHTED;
    let k1 = curve.insert_key(CurveKey::new(ms(1200), 1.4, t1)).unwrap();

    let mut t2 = KeyTangent {
        interpolation: Interpolation::CubicBezier,
        tangent_mode: TangentMode::Aligned,
        ..Default::default()
    };
    t2.flags = TangentFlags::WEIGHTED | TangentFlags::MIRRORED_WEIGHT;
    let k2 = curve.insert_key(CurveKey::new(ms(2200), -0.6, t2)).unwrap();

    let k3 = curve
        .insert_key(CurveKey::new(
            ms(3100),
            0.85,
            KeyTangent {
                interpolation: Interpolation::Linear,
                ..Default::default()
            },
        ))
        .unwrap();
    let k4 = curve
        .insert_key(CurveKey::new(ms(4200), 0.85, KeyTangent::default()))
        .unwrap();

    curve.set_key_type(k0, KeyframeType::Keyframe).unwrap();
    curve.set_key_type(k1, KeyframeType::Breakdown).unwrap();
    curve.set_key_type(k2, KeyframeType::Extreme).unwrap();
    curve.set_key_type(k3, KeyframeType::Jitter).unwrap();
    curve.set_key_type(k4, KeyframeType::MovingHold).unwrap();

    let primary_curve = doc.add_track(Some(group), TrackKind::Curve(curve)).unwrap();
    doc.set_track_properties(
        primary_curve,
        TrackProperties {
            name: "Translate X".into(),
            ..Default::default()
        },
    )
    .unwrap();

    // RGBA channel group for motion driver binding & color-ramp projection.
    let rgba_group = doc.add_track(None, TrackKind::Group).unwrap();
    doc.set_track_properties(
        rgba_group,
        TrackProperties {
            name: "Tint".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let mut rgba_tracks = [TrackId::from_raw(0, 0); 4];
    for (idx, (v0, v1)) in [(0.9, 0.2), (0.3, 0.8), (0.2, 0.9), (1.0, 0.75)]
        .into_iter()
        .enumerate()
    {
        let mut c = CurveTrack::default();
        c.insert_key(CurveKey::new(ms(500), v0, KeyTangent::default()))
            .unwrap();
        c.insert_key(CurveKey::new(ms(4000), v1, KeyTangent::default()))
            .unwrap();
        rgba_tracks[idx] = doc
            .add_track(Some(rgba_group), TrackKind::Curve(c))
            .unwrap();
    }
    doc.add_channel_group(ChannelGroup::ColorRgba(rgba_tracks))
        .unwrap();

    // Discrete state track with PayloadMetaTable entries.
    let mut disc = DiscreteTrack::default();
    disc.set_kind(DiscreteKind::Enum);
    disc.insert_key(ms(600), PayloadId(10)).unwrap();
    disc.insert_key(ms(2400), PayloadId(20)).unwrap();
    let discrete = doc.add_track(None, TrackKind::Discrete(disc)).unwrap();
    doc.set_track_properties(
        discrete,
        TrackProperties {
            name: "State".into(),
            ..Default::default()
        },
    )
    .unwrap();
    doc.upsert_payload_meta(
        PayloadMetaKey::Track(discrete, PayloadId(10)),
        PayloadMeta {
            label: "Idle".into(),
            color_token: 1,
        },
    )
    .unwrap();
    doc.upsert_payload_meta(
        PayloadMetaKey::Track(discrete, PayloadId(20)),
        PayloadMeta {
            label: "Sprint".into(),
            color_token: 2,
        },
    )
    .unwrap();

    // Quat track.
    let mut q = QuatTrack::default();
    q.insert_key(ms(800), [0.0, 0.0, 0.0, 1.0], QuatInterp::Slerp)
        .unwrap();
    q.insert_key(
        ms(3200),
        [
            0.0,
            std::f64::consts::FRAC_1_SQRT_2,
            0.0,
            std::f64::consts::FRAC_1_SQRT_2,
        ],
        QuatInterp::CubicHermite,
    )
    .unwrap();
    let quat = doc.add_track(None, TrackKind::Quat(q)).unwrap();

    // Clip track with two clips carrying incoming/outgoing FadeEnvelopes.
    let clip_track = doc
        .add_track(None, TrackKind::Clip(ClipTrack::default()))
        .unwrap();
    doc.set_track_properties(
        clip_track,
        TrackProperties {
            name: "Shots".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let mut clip_a = Clip::new(
        tick_range(500, 2200),
        Tick::ZERO,
        FrameRate::try_new(24, 1).unwrap(),
        PayloadId(101),
    )
    .unwrap();
    clip_a.fades = ClipFades {
        incoming: Some(FadeEnvelope {
            start: Tick::ZERO,
            duration: ms(300),
            curve: FadeCurve::SmoothStep,
        }),
        outgoing: Some(FadeEnvelope {
            start: ms(1400),
            duration: ms(300),
            curve: FadeCurve::Linear,
        }),
    };
    let mut clip_b = Clip::new(
        tick_range(2400, 4400),
        Tick::ZERO,
        FrameRate::try_new(24, 1).unwrap(),
        PayloadId(102),
    )
    .unwrap();
    clip_b.fades = ClipFades {
        incoming: Some(FadeEnvelope {
            start: Tick::ZERO,
            duration: ms(250),
            curve: FadeCurve::Exponential { exponent: 2.0 },
        }),
        outgoing: None,
    };
    let _ = doc.add_clip(clip_track, clip_a).unwrap();
    let _ = doc.add_clip(clip_track, clip_b).unwrap();

    // RULER_PINNED marker track.
    let markers = doc
        .add_track(None, TrackKind::Marker(MarkerTrack::default()))
        .unwrap();
    doc.set_track_properties(
        markers,
        TrackProperties {
            name: "Cues".into(),
            flags: TrackFlags::RULER_PINNED,
            ..Default::default()
        },
    )
    .unwrap();
    doc.add_marker(
        markers,
        Marker::new(tick_range(1000, 1800), PayloadId(1), "Intro".into()),
    )
    .unwrap();

    DopesheetScene {
        doc,
        group,
        primary_curve,
        rgba_group,
        rgba_tracks,
        discrete,
        quat,
        clip_track,
        markers,
    }
}

fn assert_viewport_finite(session: &DopesheetSession) {
    let vp = session.viewport();
    assert!(vp.time_min.to_f64().is_finite(), "non-finite time_min");
    assert!(
        vp.time_spanned.is_finite() && vp.time_spanned > 0.0,
        "invalid time_spanned: {}",
        vp.time_spanned
    );
    assert!(
        vp.value_min.is_finite() && vp.value_max.is_finite() && vp.value_max > vp.value_min,
        "invalid value range: {}..{}",
        vp.value_min,
        vp.value_max
    );
    assert!(
        vp.scroll_y_px.is_finite() && vp.scroll_y_px >= 0.0,
        "invalid scroll_y_px: {}",
        vp.scroll_y_px
    );
    assert!(
        vp.canvas_px.0.is_finite()
            && vp.canvas_px.1.is_finite()
            && vp.canvas_px.0 > 0.0
            && vp.canvas_px.1 > 0.0,
        "invalid canvas_px: {:?}",
        vp.canvas_px
    );
    assert!(
        session.playhead().to_f64().is_finite(),
        "non-finite playhead"
    );
}

fn drain_or_settle_pending(
    session: &mut DopesheetSession,
    accept: bool,
    host_undo: &mut Vec<TimelineUndoRecord>,
) {
    if session.pending_transaction().is_some() {
        if accept {
            if let Ok(Some(published)) = session.accept_pending()
                && let Some(undo) = published.undo
            {
                host_undo.push(undo);
            }
            let _ = session.take_pending_capture_release();
        } else {
            let _ = session.reject_pending();
        }
    }
    if session.history_policy() == HistoryPolicy::External {
        host_undo.extend(session.drain_undo_records());
    }
}

fn key_event(key: KeyCode, modifiers: Modifiers) -> InputEvent {
    InputEvent::KeyDown {
        stroke: KeyStroke {
            key,
            modifiers,
            physical_key: None,
        },
        repeat: false,
    }
}

/// Fuzzes multi-pane `DopesheetSession`, `DopesheetInput`, `DopesheetMount`,
/// `DopesheetRenderer`, and `DopesheetMotionDriver` across pointer/wheel/pinch/keyboard
/// interactions, tools, ruler modes, ghosts, isolation, filters, outliner commands,
/// work/loop/frame stepping, and all CommitPolicy x HistoryPolicy combinations.
pub(super) fn fuzz_dopesheet(stream: &[u8]) {
    let scene = build_scene();
    let all_tracks = [
        scene.group,
        scene.primary_curve,
        scene.rgba_group,
        scene.discrete,
        scene.quat,
        scene.clip_track,
        scene.markers,
    ];

    let viewport_a = Viewport2D {
        mode: ViewMode::Split {
            split_ratio: 0.55,
            y_mode: YAxisMode::Raw,
        },
        canvas_px: (PANE_A.width, PANE_A.height),
        time_spanned: ms(5000).0 as f64,
        layout: RowLayoutConfig {
            row_height_px: 26.0,
            ruler_height_px: 28.0,
            header_width_px: 0.0,
            ..Default::default()
        },
        ..Viewport2D::default()
    };
    let viewport_b = Viewport2D {
        mode: ViewMode::GraphEditor {
            y_mode: YAxisMode::Normalized,
        },
        canvas_px: (PANE_B.width, PANE_B.height),
        time_spanned: ms(5000).0 as f64,
        ..Viewport2D::default()
    };

    let mut session = DopesheetSession::multi_view(scene.doc, viewport_a).unwrap();
    let pane_a = session.active_pane();
    let pane_b = session.add_pane(viewport_b).unwrap();
    let link_group = LinkGroupId::from_raw(1, 0);
    session
        .set_pane_link(
            pane_a,
            Some(link_group),
            PaneLinkPolicy::TIME_WINDOW | PaneLinkPolicy::SELECTION,
        )
        .unwrap();
    session
        .set_pane_link(
            pane_b,
            Some(link_group),
            PaneLinkPolicy::TIME_WINDOW | PaneLinkPolicy::SELECTION,
        )
        .unwrap();
    // Collapse RGBA group initially so color-ramp strip & remaining tracks all project.
    let _ = session.toggle_collapsed(scene.rgba_group);
    session.rebuild_all_panes().unwrap();

    let mut input = DopesheetInput::new();
    let mut store = DataStore::new();
    let mut mount = DopesheetMount::new(&mut store, "ds");
    let mut renderer_a = DopesheetRenderer::default();
    let mut renderer_b = DopesheetRenderer::default();
    let mut text_cache = TextLayoutCache::new();
    let _ = text_cache.register_font_bytes(font_test_data::TINOS_SUBSET);
    let mut draw_list = DrawList::new();
    let mut intervals = PlaybackIntervals::default();
    let mut host_undo: Vec<TimelineUndoRecord> = Vec::new();

    // Motion driver wired to a live UiTree node for scalar + RGBA tracks.
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, Default::default());
    let target_node = tree
        .spawn_child(root, NodeKind::Box, Default::default())
        .unwrap();
    let mut driver = DopesheetMotionDriver::new();
    assert!(driver.bind_scalar(
        &mut tree,
        scene.primary_curve,
        target_node,
        MotionProperty::TranslateX,
    ));
    assert!(driver.bind_rgba(
        &mut tree,
        scene.rgba_tracks,
        target_node,
        MotionProperty::Background,
    ));
    assert_eq!(driver.active_count(), 2);
    let mut scratch = PlaybackScratch::default();

    let active_rect = |s: &DopesheetSession| {
        if s.active_pane() == pane_a {
            PANE_A
        } else {
            PANE_B
        }
    };

    for (step, chunk) in stream.chunks(4).take(24).enumerate() {
        let op = chunk[0] % 19;
        let a = chunk.get(1).copied().unwrap_or(0);
        let b = chunk.get(2).copied().unwrap_or(0);
        let c = chunk.get(3).copied().unwrap_or(0);
        let rect = active_rect(&session);
        let rand_px = [
            rect.x + 8.0 + (f32::from(a) / 255.0) * (rect.width - 16.0),
            rect.y + 8.0 + (f32::from(b) / 255.0) * (rect.height - 16.0),
        ];
        // Aim half of pointer interactions at real projected entities (keys, clips, markers)
        // so tool-mode drags, secondary-click context_hit, and pending commits fire reliably.
        let guided_px = if (a & 1) == 0 {
            let snap = session.snapshot();
            match (a >> 1) % 3 {
                0 => snap
                    .dopesheet_keys
                    .get(usize::from(b) % snap.dopesheet_keys.len().max(1))
                    .map(|k| [rect.x + k.x_px, rect.y + k.row_y_px]),
                1 => snap
                    .clips
                    .get(usize::from(b) % snap.clips.len().max(1))
                    .map(|clip| {
                        [
                            rect.x + (clip.x0 + clip.x1) * 0.5,
                            rect.y + clip.row_y + clip.height * 0.5,
                        ]
                    }),
                _ => snap
                    .markers
                    .get(usize::from(b) % snap.markers.len().max(1))
                    .map(|m| [rect.x + m.x0, rect.y + m.row_y + 6.0]),
            }
            .unwrap_or(rand_px)
        } else {
            rand_px
        };
        let px = [
            guided_px[0].clamp(rect.x + 2.0, rect.x + rect.width - 2.0),
            guided_px[1].clamp(rect.y + 2.0, rect.y + rect.height - 2.0),
        ];
        let drag_to = [
            (px[0] + f32::from(c as i8) * 0.75).clamp(rect.x + 2.0, rect.x + rect.width - 2.0),
            (px[1] + f32::from((a ^ c) as i8) * 0.5)
                .clamp(rect.y + 2.0, rect.y + rect.height - 2.0),
        ];
        let mods = Modifiers {
            shift: (c & 1) != 0,
            ctrl: (c & 2) != 0,
            alt: (c & 4) != 0,
            ..Modifiers::default()
        };

        match op {
            0 => {
                // Primary pointer click / drag / release or cancel (including mid-drag pinch).
                let _ = input.handle_event(
                    &mut session,
                    rect,
                    &InputEvent::PointerDown {
                        id: PointerId::Mouse,
                        point: px,
                        button: PointerButton::Primary,
                    },
                    mods,
                );
                let _ = input.handle_event(
                    &mut session,
                    rect,
                    &InputEvent::PointerMove {
                        id: PointerId::Mouse,
                        point: drag_to,
                        delta: [drag_to[0] - px[0], drag_to[1] - px[1]],
                    },
                    mods,
                );
                if (c & 8) != 0 {
                    // Mid-drag pinch must not panic or corrupt capture.
                    let _ = input.handle_event(
                        &mut session,
                        rect,
                        &InputEvent::Pinch {
                            pointer: PointerId::Mouse,
                            position: drag_to,
                            delta: 0.25,
                            phase: ScrollPhase::Moved,
                        },
                        Modifiers::default(),
                    );
                }
                if (c & 16) != 0 {
                    let _ = input.cancel(&mut session);
                } else if (c & 32) != 0 {
                    let _ = input.handle_event(
                        &mut session,
                        rect,
                        &InputEvent::PointerCancel {
                            id: PointerId::Mouse,
                        },
                        Modifiers::default(),
                    );
                } else {
                    let _ = input.handle_event(
                        &mut session,
                        rect,
                        &InputEvent::PointerUp {
                            id: PointerId::Mouse,
                            point: drag_to,
                            button: PointerButton::Primary,
                        },
                        mods,
                    );
                }
                drain_or_settle_pending(&mut session, (c & 64) != 0, &mut host_undo);
                assert!(input.captured_pointer(&session).is_none());
            }
            1 => {
                // Secondary-click context_hit + ContextMenuModel lock & entries.
                let outcome = input
                    .handle_event(
                        &mut session,
                        rect,
                        &InputEvent::PointerDown {
                            id: PointerId::Mouse,
                            point: px,
                            button: PointerButton::Secondary,
                        },
                        mods,
                    )
                    .unwrap();
                let _ = outcome.context_hit;
                let local = (px[0] - rect.x, px[1] - rect.y);
                if let Ok(model) = session.context_menu_model(local) {
                    let _ = session.context_menu_entries(&model);
                }
            }
            2 => {
                // Double-click and DoubleTap clip activation (targeting both a real visible clip
                // when available and arbitrary stream coordinates).
                let target_pt = session
                    .snapshot()
                    .clips
                    .first()
                    .map(|clip| {
                        [
                            rect.x + (clip.x0 + clip.x1) * 0.5,
                            rect.y + clip.row_y + clip.height * 0.5,
                        ]
                    })
                    .unwrap_or(px);
                let pt = if (a & 1) == 0 { target_pt } else { px };
                let out_dc = input
                    .handle_double_click(&mut session, rect, pt, PointerButton::Primary, mods)
                    .unwrap();
                let _ = out_dc.activated_clip;
                let out_dt = input
                    .handle_event(
                        &mut session,
                        rect,
                        &InputEvent::DoubleTap {
                            pointer: PointerId::Touch(1),
                            position: pt,
                        },
                        Modifiers::default(),
                    )
                    .unwrap();
                let _ = out_dt.activated_clip;
            }
            3 => {
                // Wheel (Line granularity) & TrackpadScroll (Pixel granularity).
                let dx = f32::from(a as i8) * 0.5;
                let dy = f32::from(b as i8) * 0.5;
                let _ = input.handle_event(
                    &mut session,
                    rect,
                    &InputEvent::Wheel {
                        id: PointerId::Mouse,
                        point: px,
                        delta: [dx, dy],
                        modifiers: mods,
                    },
                    mods,
                );
                let phase = match c % 4 {
                    0 => ScrollPhase::Started,
                    1 => ScrollPhase::Moved,
                    2 => ScrollPhase::Ended,
                    _ => ScrollPhase::Cancelled,
                };
                let _ = input.handle_event(
                    &mut session,
                    rect,
                    &InputEvent::TrackpadScroll {
                        id: PointerId::Mouse,
                        point: px,
                        delta: [dx * 2.0, dy * 2.0],
                        modifiers: mods,
                        phase,
                    },
                    mods,
                );
            }
            4 => {
                // 2D pinch zoom across DopeSheet, Split, and GraphEditor modes.
                let mode = match a % 3 {
                    0 => ViewMode::DopeSheet,
                    1 => ViewMode::GraphEditor {
                        y_mode: YAxisMode::Raw,
                    },
                    _ => ViewMode::Split {
                        split_ratio: 0.5,
                        y_mode: YAxisMode::Raw,
                    },
                };
                let _ = session.set_view_mode(mode);
                let delta = match b % 5 {
                    0 => 0.35,
                    1 => -0.35,
                    2 => 2.5,
                    3 => -3.5,
                    _ => f64::from(b as i8) * 0.02,
                };
                let phase = if (c & 1) == 0 {
                    ScrollPhase::Moved
                } else {
                    ScrollPhase::Cancelled
                };
                let _ = input.handle_event(
                    &mut session,
                    rect,
                    &InputEvent::Pinch {
                        pointer: PointerId::Mouse,
                        position: px,
                        delta,
                        phase,
                    },
                    Modifiers::default(),
                );
            }
            5 => {
                // Keyboard shortcuts: Space, F, Shift+F, I, M, Tab, Arrows, Undo/Redo.
                let (key, kmods) = match a % 12 {
                    0 => (KeyCode::Space, Modifiers::default()),
                    1 => (KeyCode::Character("f".into()), Modifiers::default()),
                    2 => (
                        KeyCode::Character("f".into()),
                        Modifiers {
                            shift: true,
                            ..Default::default()
                        },
                    ),
                    3 => (KeyCode::Character("i".into()), Modifiers::default()),
                    4 => (KeyCode::Character("m".into()), Modifiers::default()),
                    5 => (KeyCode::Tab, Modifiers::default()),
                    6 => (KeyCode::Arrow(NavDirection::Left), mods),
                    7 => (KeyCode::Arrow(NavDirection::Right), mods),
                    8 => (KeyCode::Arrow(NavDirection::Up), mods),
                    9 => (KeyCode::Arrow(NavDirection::Down), mods),
                    10 => (
                        KeyCode::Character("z".into()),
                        Modifiers {
                            ctrl: true,
                            shift: (b & 1) != 0,
                            ..Default::default()
                        },
                    ),
                    _ => (
                        KeyCode::Character("y".into()),
                        Modifiers {
                            ctrl: true,
                            ..Default::default()
                        },
                    ),
                };
                let _ = input.handle_event(&mut session, rect, &key_event(key, kmods), kmods);
                drain_or_settle_pending(&mut session, (c & 1) != 0, &mut host_undo);
            }
            6 => {
                // Tool mode switches covering all 7 EditToolMode variants.
                let tool = match a % 7 {
                    0 => EditToolMode::Select,
                    1 => EditToolMode::Trim,
                    2 => EditToolMode::Roll,
                    3 => EditToolMode::Slip,
                    4 => EditToolMode::Slide,
                    5 => EditToolMode::Razor,
                    _ => EditToolMode::Ripple,
                };
                session.set_tool_mode(tool).unwrap();
                assert_eq!(session.tool_mode(), tool);
            }
            7 => {
                // RulerMode switches & zero-alloc readout formatting.
                let mode = match a % 5 {
                    0 => RulerMode::Seconds,
                    1 => RulerMode::Frames,
                    2 => RulerMode::Smpte { drop_frame: false },
                    3 => RulerMode::Smpte { drop_frame: true },
                    _ => RulerMode::Musical,
                };
                let _ = session.set_ruler_mode(mode).unwrap();
                let _ = session.readout();
                let _ = session.ruler_label(ms(i64::from(b) * 10));
            }
            8 => {
                // GhostCurveBank capture / toggle / restore / clear.
                match a % 4 {
                    0 => {
                        let _ = session.capture_ghost_curves(&[scene.primary_curve]);
                    }
                    1 => {
                        let _ = session.toggle_ghost_curves();
                    }
                    2 => {
                        let _ = session.restore_ghost_curve(scene.primary_curve);
                        drain_or_settle_pending(&mut session, (c & 1) != 0, &mut host_undo);
                    }
                    _ => {
                        let _ = session.clear_ghost_curves();
                    }
                }
            }
            9 => {
                // CurveIsolationMode & curve pinning.
                let _ = session.toggle_pin_curve(scene.primary_curve);
                let iso = match a % 3 {
                    0 => CurveIsolationMode::Off,
                    1 => CurveIsolationMode::SoloPinned,
                    _ => CurveIsolationMode::DimUnpinned,
                };
                session.set_curve_isolation(iso).unwrap();
                if (b & 1) != 0 {
                    session.clear_pinned_curves().unwrap();
                }
            }
            10 => {
                // TrackFilter toggling.
                let filter = match a % 5 {
                    0 => TrackFilter::default(),
                    1 => TrackFilter {
                        name_query: "trans".into(),
                        ..TrackFilter::default()
                    },
                    2 => TrackFilter {
                        animated_only: true,
                        ..TrackFilter::default()
                    },
                    3 => TrackFilter {
                        selected_only: true,
                        ..TrackFilter::default()
                    },
                    _ => TrackFilter {
                        kind_mask: TrackKindFilter::CURVE | TrackKindFilter::CLIP,
                        locked_filter: Some(false),
                        ..TrackFilter::default()
                    },
                };
                let _ = session.set_track_filter(filter).unwrap();
            }
            11 => {
                // OutlinerCommand execution.
                let track = all_tracks[usize::from(a) % all_tracks.len()];
                let cmd = match b % 4 {
                    0 => OutlinerCommand::SelectTrack {
                        track,
                        intent: if (c & 1) == 0 {
                            SelectionIntent::Replace
                        } else {
                            SelectionIntent::Toggle
                        },
                    },
                    1 => OutlinerCommand::ToggleCollapsed(track),
                    2 => OutlinerCommand::ToggleFlag {
                        track,
                        flag: if (c & 1) == 0 {
                            TrackFlags::MUTE
                        } else {
                            TrackFlags::SOLO
                        },
                    },
                    _ => OutlinerCommand::MoveSibling {
                        track,
                        forward: (c & 1) != 0,
                    },
                };
                let _ = session.execute_outliner_command(cmd);
                drain_or_settle_pending(&mut session, (c & 2) != 0, &mut host_undo);
            }
            12 => {
                // set_work_range, set_loop_enabled, playback, advance_frame_into.
                if (a & 1) == 0 {
                    let start = 200 + i64::from(b % 40) * 50;
                    let end = start + 600 + i64::from(c % 30) * 50;
                    session
                        .set_work_range(Some(tick_range(start, end)))
                        .unwrap();
                    session.set_loop_mode(LoopMode::Range(tick_range(start, end)));
                } else {
                    session.set_work_range(None).unwrap();
                }
                session.set_loop_enabled((a & 2) != 0).unwrap();
                if (a & 4) != 0 {
                    session.play();
                } else {
                    session.pause();
                }
                intervals.clear();
                let dt = 1.0 / 60.0 + f64::from(b % 8) * 0.004;
                let _ = session.advance_frame_into(dt, &mut intervals).unwrap();
            }
            13 => {
                // CommitPolicy::{Immediate, External} x HistoryPolicy::{Internal, External}
                // switching + accept/reject + internal & external undo replay.
                drain_or_settle_pending(&mut session, true, &mut host_undo);
                let commit_policy = if (a & 1) == 0 {
                    CommitPolicy::Immediate
                } else {
                    CommitPolicy::External
                };
                let history_policy = if (a & 2) == 0 {
                    HistoryPolicy::Internal(HistoryLimits::default())
                } else {
                    HistoryPolicy::External
                };
                session.set_commit_policy(commit_policy);
                if session.history_policy() != history_policy {
                    // Drain any external records before switching policy.
                    host_undo.extend(session.drain_undo_records());
                    session.set_history_policy(history_policy);
                    host_undo.clear();
                }
                // Trigger a real history-producing edit (insert key via 'I' shortcut).
                let _ = input.handle_event(
                    &mut session,
                    rect,
                    &key_event(KeyCode::Character("i".into()), Modifiers::default()),
                    Modifiers::default(),
                );
                drain_or_settle_pending(&mut session, (b & 1) != 0, &mut host_undo);

                if history_policy == HistoryPolicy::External {
                    if let Some(rec) = host_undo.pop() {
                        match session.try_replay_undo(rec) {
                            Ok(published) => {
                                if let Some(redo) = published.undo
                                    && (c & 1) != 0
                                {
                                    let _ = session.try_replay_undo(redo);
                                }
                            }
                            Err((_, _stale)) => {}
                        }
                    }
                } else if (b & 2) != 0 {
                    let _ = session.undo();
                    if (c & 1) != 0 {
                        let _ = session.redo();
                    }
                }
            }
            14 => {
                // Multi-pane focus switching + mount publish.
                let next = if session.active_pane() == pane_a {
                    pane_b
                } else {
                    pane_a
                };
                session.activate_pane(next).unwrap();
                session.rebuild_all_panes().unwrap();
                let _ = mount.try_publish(&session, &mut store).unwrap();
                let _ = mount.publish_numeric(&session, &mut store).unwrap();
            }
            15 => {
                // 0.8.0 Sticky top-row pinning + dual ruler mode switching.
                let track = match a % 4 {
                    0 => scene.primary_curve,
                    1 => scene.discrete,
                    2 => scene.clip_track,
                    _ => scene.quat,
                };
                if (b & 1) == 0 {
                    let _ = session.toggle_pin_row(track);
                } else {
                    let _ = session.clear_pinned_rows();
                }
                let secondary = match c % 4 {
                    0 => None,
                    1 => Some(RulerMode::Frames),
                    2 => Some(RulerMode::Seconds),
                    _ => Some(RulerMode::Smpte {
                        drop_frame: (a & 1) != 0,
                    }),
                };
                let _ = session.set_secondary_ruler_mode(secondary);
            }
            16 => {
                // 0.8.0 AutoKey, multi-track InsertKeyAtTick, and RetimePivotMode::Custom.
                let mode = match a % 3 {
                    0 => AutoKeyMode::Off,
                    1 => AutoKeyMode::ReplaceOnly,
                    _ => AutoKeyMode::InsertOrReplace,
                };
                let _ = session.set_auto_key_mode(mode);
                let tick = ms(500 + i64::from(b) * 10);
                let _ = session.set_retime_pivot_mode(match c % 3 {
                    0 => RetimePivotMode::Playhead,
                    1 => RetimePivotMode::SelectionCenter,
                    _ => RetimePivotMode::Custom(tick),
                });
                let _ = session.insert_keys_at_tick(&[scene.primary_curve, scene.discrete], tick);
                let _ = session.apply_auto_key(&[AutoKeyChange {
                    track: scene.primary_curve,
                    value: AutoKeyValue::Scalar(f64::from(c as i8) * 0.05),
                }]);
                drain_or_settle_pending(&mut session, (c & 1) != 0, &mut host_undo);
            }
            17 => {
                // 0.8.0 Live TimeExtend + FrameEditGate + WorkRange top-ribbon drag.
                let mut gate = session.frame_edit_gate();
                let side = if (a & 1) == 0 {
                    TimeExtendSide::Right
                } else {
                    TimeExtendSide::Left
                };
                let pivot = ms(1200 + i64::from(b) * 4);
                let _ = session.try_submit_gated(&mut gate, |s| {
                    if s.begin_time_extend(side, pivot)? {
                        let _ = s.update_time_extend(i64::from(c as i8) * 48)?;
                        if (c & 1) == 0 {
                            let _ = s.commit_time_extend()?;
                        } else {
                            let _ = s.cancel_time_extend()?;
                        }
                    }
                    Ok(())
                });
                drain_or_settle_pending(&mut session, (b & 1) != 0, &mut host_undo);
                // Top-ribbon WorkRange drag (y inside [0, loop_bar_height_px)).
                let ribbon_y = rect.y + 3.0;
                let x0 = rect.x + 8.0 + (f32::from(a) / 255.0) * (rect.width - 16.0);
                let x1 =
                    (x0 + f32::from(c as i8) * 0.6).clamp(rect.x + 4.0, rect.x + rect.width - 4.0);
                let _ = input.handle_event(
                    &mut session,
                    rect,
                    &InputEvent::PointerDown {
                        id: PointerId::Mouse,
                        point: [x0, ribbon_y],
                        button: PointerButton::Primary,
                    },
                    Modifiers::default(),
                );
                let _ = input.handle_event(
                    &mut session,
                    rect,
                    &InputEvent::PointerMove {
                        id: PointerId::Mouse,
                        point: [x1, ribbon_y],
                        delta: [x1 - x0, 0.0],
                    },
                    Modifiers::default(),
                );
                let _ = input.handle_event(
                    &mut session,
                    rect,
                    &InputEvent::PointerUp {
                        id: PointerId::Mouse,
                        point: [x1, ribbon_y],
                        button: PointerButton::Primary,
                    },
                    Modifiers::default(),
                );
                drain_or_settle_pending(&mut session, false, &mut host_undo);
            }
            _ => {
                // Reset track filter and verify hit_test_point vs brute-force parity + numeric publish.
                let _ = session.set_track_filter(TrackFilter::default());
                let local = (px[0] - rect.x, px[1] - rect.y);
                let fast = session.hit_test_point(local);
                let brute = session.hit_test_point_brute_force(local);
                assert_eq!(
                    fast.is_ok(),
                    brute.is_ok(),
                    "hit_test_point and hit_test_point_brute_force result status diverged"
                );
                if let (Ok(f_hit), Ok(b_hit)) = (fast, brute) {
                    assert_eq!(
                        f_hit, b_hit,
                        "GraphSpatialIndex hit_test diverged from brute-force"
                    );
                }
                let _ = mount.publish_numeric(&session, &mut store).unwrap();
            }
        }

        // --- Per-step structural invariants ---
        assert_viewport_finite(&session);

        session.rebuild_all_panes().unwrap();
        let _ = mount.try_publish(&session, &mut store).unwrap();

        // Render both panes and audit clip/layer balance & finite geometry on every step.
        let opacity = if step % 3 == 0 { 0.85 } else { 1.0 };
        let scale = if step % 2 == 0 { 1.0 } else { 2.0 };
        let proj_a = session.pane_projection(pane_a).unwrap();
        draw_list.clear();
        if step % 2 == 0 {
            renderer_a.render_snapshot(
                proj_a.snapshot,
                proj_a.doc,
                proj_a.viewport,
                PANE_A,
                opacity,
                &mut draw_list,
            );
        } else {
            renderer_a.render_snapshot_with_text(
                proj_a.snapshot,
                proj_a.doc,
                proj_a.viewport,
                PANE_A,
                opacity,
                Some(&mut text_cache),
                scale,
                &mut draw_list,
            );
        }
        let _ = audit_draw_list_geometry(&draw_list);

        let proj_b = session.pane_projection(pane_b).unwrap();
        draw_list.clear();
        renderer_b.render_snapshot_with_text(
            proj_b.snapshot,
            proj_b.doc,
            proj_b.viewport,
            PANE_B,
            opacity,
            Some(&mut text_cache),
            scale,
            &mut draw_list,
        );
        let _ = audit_draw_list_geometry(&draw_list);

        // Motion driver must evaluate cleanly at the live playhead (both Committed and Live views).
        let playhead = session.playhead();
        let view = if step % 2 == 0 {
            ReadView::Committed
        } else {
            ReadView::ActivePreview
        };
        let applied = driver
            .apply_at_view(session.doc(), playhead, view, &mut scratch, &mut tree)
            .expect("DopesheetMotionDriver::apply_at_view must succeed");
        assert_eq!(applied, 2);
        let applied_committed = driver
            .apply_at(session.doc(), playhead, &mut scratch, &mut tree)
            .expect("DopesheetMotionDriver::apply_at must succeed");
        assert_eq!(applied_committed, 2);
    }

    // Settle any lingering capture/pending state and verify zero leaked motion leases.
    let _ = input.cancel(&mut session);
    drain_or_settle_pending(&mut session, false, &mut host_undo);
    assert!(input.captured_pointer(&session).is_none());
    assert!(session.pending_transaction().is_none());
    assert_viewport_finite(&session);

    driver.release_all(&mut tree);
    assert_eq!(driver.active_count(), 0);
    assert!(
        !tree.motion_sample_leased(target_node, MotionProperty::TranslateX),
        "scalar motion lease leaked after release_all"
    );
    assert!(
        !tree.motion_sample_leased(target_node, MotionProperty::Background),
        "RGBA motion lease leaked after release_all"
    );
}
