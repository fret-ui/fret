//! Shared draw stream, CPU captures and warmed allocation gates.
#![forbid(unsafe_code)]

use dopesheet::{
    DocId, DopesheetWorkspace, FLICKS_PER_SECOND, FrameRate, PayloadId, Tick, TickRange,
    curve::{CurveModifier, Interpolation, KeyTangent, TangentMode, WaveBlend, WaveShape},
    interaction::{LoopMode, Modifiers, PointerButton, TimelineInput},
    model::{
        Clip, ClipLoopMode, ClipPlacementPolicy, ClipTimeWarp, ClipTrack, CurveKey, CurveTrack,
        DiscreteTrack, Marker, MarkerTrack, TrackKind,
    },
    view::{
        RowLayoutConfig, ViewMode, Viewport2D, VisibleClip, VisibleClipMediaSegment,
        VisibleCurveSegment, YAxisMode,
    },
};
use fret_canvas::{CanvasCmd, Painter2D};
use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_dopesheet::{DopesheetClipPainter, DopesheetRenderer, DopesheetStyle};
use fret_render::{Color, DamageRegion, DrawList, Rect, font_resolver};

const W: usize = 1000;
const H: usize = 592;
const PANE: Rect = Rect::new(0.0, 0.0, W as f32, H as f32);
const SPLIT: ViewMode = ViewMode::Split {
    split_ratio: 0.45,
    y_mode: YAxisMode::Raw,
};
const GRAPH: ViewMode = ViewMode::GraphEditor {
    y_mode: YAxisMode::Raw,
};

fn ms(t: i64) -> Tick {
    Tick(t * (FLICKS_PER_SECOND / 1000))
}
fn range(start: i64, len: i64) -> TickRange {
    TickRange::try_new(ms(start), ms(len)).unwrap()
}
fn scene(mode: ViewMode) -> DopesheetWorkspace {
    let viewport = Viewport2D {
        mode,
        canvas_px: (W as f32, H as f32),
        time_spanned: ms(10000).0 as f64,
        layout: RowLayoutConfig {
            row_height_px: 36.0,
            ruler_height_px: 32.0,
            header_width_px: 0.0,
        },
        ..Viewport2D::default()
    };
    let mut ws = DopesheetWorkspace::new(DocId(43), viewport);
    let doc = ws.doc_mut();
    let group = doc.add_track(None, TrackKind::Group).unwrap();
    let mut selected = None;
    for (i, values) in [
        [-0.2, 1.0, 0.1, 0.65, -0.3, 0.95, 0.2],
        [0.75, 0.1, 0.5, -0.5, 0.2, -0.2, 0.65],
        [-0.8, -0.6, -1.0, -0.75, -1.15, -0.8, -0.6],
    ]
    .into_iter()
    .enumerate()
    {
        let mut curve = CurveTrack::default();
        for (j, (time, value)) in [500, 2000, 3400, 4800, 6400, 7900, 9400]
            .into_iter()
            .zip(values)
            .enumerate()
        {
            let interpolation = match (i, j) {
                (0, 3) | (1, 1) => Interpolation::Constant,
                (1, 2..=5) | (0, 2) => Interpolation::Linear,
                _ => Interpolation::CubicBezier,
            };
            let dv = if j % 2 == 0 { 0.35 } else { -0.25 };
            curve
                .insert_key(CurveKey::new(
                    ms(time + i as i64 * 140),
                    value,
                    KeyTangent {
                        interpolation,
                        tangent_mode: TangentMode::Free,
                        in_dt: -(ms(520).0 as f64),
                        out_dt: ms(520).0 as f64,
                        in_dv: -dv,
                        out_dv: dv,
                    },
                ))
                .unwrap();
        }
        if i == 2 {
            curve
                .add_modifier(CurveModifier::Wave {
                    shape: WaveShape::Sine,
                    blend: WaveBlend::Additive,
                    period_ticks: ms(780).0 as f64,
                    amplitude: 0.12,
                    phase: 0.0,
                    offset: 0.0,
                    range: None,
                })
                .unwrap();
        }
        let id = curve.dense_to_key()[1];
        let track = doc.add_track(Some(group), TrackKind::Curve(curve)).unwrap();
        if i == 0 {
            selected = Some((track, id));
        }
    }
    let mut events = DiscreteTrack::default();
    for t in [850, 1250, 2450, 4100, 5750, 7700, 8850, 9200] {
        events.insert_key(ms(t), PayloadId(t as u64)).unwrap();
    }
    doc.add_track(None, TrackKind::Discrete(events)).unwrap();
    let media = doc
        .add_track(
            None,
            TrackKind::Clip(ClipTrack::new(ClipPlacementPolicy::AllowCrossfadeOverlap)),
        )
        .unwrap();
    let mut selected_clip = None;
    for (start, len) in [(350, 3600), (3300, 3250), (6800, 3000)] {
        let mut clip = Clip::new(
            range(start, len),
            Tick::ZERO,
            FrameRate::try_new(24, 1).unwrap(),
            PayloadId(start as u64),
        )
        .unwrap();
        if start == 3300 {
            clip.available_range = Some(range(0, 900));
            clip.loop_mode = ClipLoopMode::PingPong;
        }
        if start == 6800 {
            clip.source_in = ms(5000);
            clip.time_warp = ClipTimeWarp::Linear(-1.5);
        }
        let id = doc.add_clip(media, clip).unwrap();
        if start == 3300 {
            selected_clip = Some(id);
        }
    }
    let cues = doc
        .add_track(None, TrackKind::Marker(MarkerTrack::default()))
        .unwrap();
    for (start, len) in [(750, 0), (2750, 650), (5800, 0), (8150, 1100)] {
        doc.add_marker(
            cues,
            Marker::new(range(start, len), PayloadId(start as u64), "Cue".into()),
        )
        .unwrap();
    }
    ws.sync_session().unwrap();
    let session = ws.session_mut();
    session.playback.playhead = ms(5220).into();
    session.playback.loop_mode = LoopMode::Range(range(1400, 5600));
    let key = selected.unwrap();
    session.selection.keys.push(key);
    session.selection.tracks.push(key.0);
    session.selection.clips.push(selected_clip.unwrap());
    ws.rebuild_snapshot().unwrap();
    ws
}

fn marquee(ws: &mut DopesheetWorkspace) {
    let modifiers = Modifiers {
        shift: true,
        ..Default::default()
    };
    ws.handle_input(TimelineInput::PointerDown {
        button: PointerButton::Primary,
        pointer_px: (606.0, 74.0),
        modifiers,
    })
    .unwrap();
    ws.handle_input(TimelineInput::PointerMove {
        pointer_px: (751.0, 155.0),
        modifiers,
    })
    .unwrap();
    assert!(ws.rebuild_snapshot().unwrap().selection_rect.is_some());
}

fn render(ws: &DopesheetWorkspace, r: &mut DopesheetRenderer, out: &mut DrawList) {
    out.clear();
    r.render_snapshot(
        ws.snapshot(),
        ws.doc(),
        &ws.session().viewport,
        PANE,
        1.0,
        out,
    );
}

fn pixels(list: &DrawList) -> Vec<u8> {
    assert!(list.is_balanced());
    let mut buf = vec![0; W * H * 4];
    CpuUiRenderer::new()
        .render(
            list,
            CpuTarget {
                pixels: &mut buf,
                width: W as u32,
                height: H as u32,
                stride: W * 4,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor: 1.0,
            },
            DamageRegion::FULL,
            &font_resolver(|_| None),
        )
        .unwrap();
    buf
}

fn pixel(buf: &[u8], x: usize, y: usize) -> [u8; 4] {
    let i = (y * W + x) * 4;
    buf[i..i + 4].try_into().unwrap()
}

fn matches_color(p: &[u8], color: Color) -> bool {
    let c = Color::from_srgb8(p[0], p[1], p[2], p[3]);
    c.to_array()
        .into_iter()
        .zip(color.to_array())
        .all(|(a, b)| (a - b).abs() < 0.009)
}

fn count(buf: &[u8], top: usize, bottom: usize, c: Color) -> usize {
    buf[top * W * 4..bottom * W * 4]
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| matches_color(*p, c))
        .count()
}

struct Peaks(Color);
impl DopesheetClipPainter for Peaks {
    fn paint_clip(
        &mut self,
        p: &mut Painter2D,
        clip: &VisibleClip,
        _: &[VisibleClipMediaSegment],
        r: Rect,
    ) {
        let y = r.y + r.height * 0.5;
        let stroke = fret_canvas::Stroke {
            width: 2.0,
            color: self.0,
        };
        for i in 0..72 {
            let x = r.x + 6.0 + i as f32 * (r.width - 12.0) / 71.0;
            let t = (x - clip.x0) * 0.09;
            let h = 1.5 + 8.0 * (t.sin() * (t * 0.37).cos() * (t * 2.5).sin()).abs();
            p.push_polyline([[x, y - h], [x, y + h]], stroke, false);
        }
    }
}

#[test]
fn split_captures() {
    let mut ws = scene(SPLIT);
    marquee(&mut ws);
    let s = ws.snapshot();
    assert!(!s.summary_keys.is_empty() && !s.markers.is_empty());
    assert_eq!(s.clips.len(), 3);
    assert_eq!(s.crossfades.len(), 1);
    assert!(
        s.clip_media_segments
            .iter()
            .any(|seg| seg.reversed && seg.lap != 0)
    );
    assert!(s.tangent_handles.len() >= 2);
    assert!(
        s.curve_segments
            .iter()
            .any(|c| matches!(c, VisibleCurveSegment::Step { .. }))
    );
    assert!(
        s.curve_segments
            .iter()
            .any(|c| matches!(c, VisibleCurveSegment::CubicBezier { .. }))
    );
    assert!(
        s.curve_segments
            .iter()
            .any(|c| matches!(c, VisibleCurveSegment::Polyline { .. }))
    );
    let mut r = DopesheetRenderer::default();
    r.work_range = Some(range(350, 9450));
    let mut list = DrawList::new();
    for (name, style) in [
        ("dark", DopesheetStyle::dark()),
        ("light", DopesheetStyle::light()),
    ] {
        r.style = style;
        r.set_clip_painter(Some(Box::new(Peaks(style.loop_tick.modulate_alpha(0.78)))));
        render(&ws, &mut r, &mut list);
        let buf = pixels(&list);
        if let Some(dir) = std::env::var_os("FRET_CAPTURE_P43_PNG_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            let file =
                std::fs::File::create(dir.join(format!("dopesheet-split-{name}.png"))).unwrap();
            let mut png = png::Encoder::new(file, W as u32, H as u32);
            png.set_color(png::ColorType::Rgba);
            png.set_depth(png::BitDepth::Eight);
            png.write_header().unwrap().write_image_data(&buf).unwrap();
        }
        assert!(count(&buf, 0, 32, style.label) > 15, "ruler");
        assert!(count(&buf, 32, 212, style.bezier_key) > 40, "keys");
        assert!(count(&buf, 212, 248, style.clip_body) > 100, "clips");
        assert!(count(&buf, 212, 248, style.crossfade) > 20, "crossfade");
        assert!(count(&buf, 248, 284, style.marker) > 10, "markers");
        assert!(count(&buf, 285, H, style.curves[1]) > 100, "curves");
        assert!(count(&buf, 285, H, style.tangent_handle) > 5, "handles");
        assert!(count(&buf, 32, H, style.playhead) > 500, "playhead");
        assert!(count(&buf, 32, 212, style.marquee_border) > 80, "marquee");
    }
}

#[test]
fn warmed_projection_and_replay_allocate_nothing() {
    for mode in [SPLIT, ViewMode::DopeSheet, GRAPH] {
        let mut ws = scene(mode);
        if mode == SPLIT {
            marquee(&mut ws);
        }
        let mut r = DopesheetRenderer::default();
        r.set_clip_painter(Some(Box::new(Peaks(r.style.loop_tick))));
        let mut list = DrawList::new();
        for scrub in [false, true] {
            let mut frame = |i: i64| {
                if scrub {
                    ws.session_mut().playback.playhead = ms(1200 + i * 50).into();
                }
                ws.rebuild_snapshot().unwrap();
                render(&ws, &mut r, &mut list);
                std::hint::black_box(&list);
            };
            frame(0);
            frame(1);
            let stats = allocation_counter::measure(|| {
                for i in 0..32 {
                    frame(i);
                }
            });
            eprintln!("{mode:?} scrub={scrub} 32 frames {stats:?}");
            assert_eq!((stats.count_total, stats.bytes_total), (0, 0));
        }
    }
}
#[test]
fn host_media_is_local_cropped_and_refreshed_on_replay() {
    use std::{cell::RefCell, rc::Rc};
    #[derive(Default)]
    struct Probe(Vec<(VisibleClip, Vec<VisibleClipMediaSegment>, Rect)>);
    struct Host(Rc<RefCell<Probe>>);
    impl DopesheetClipPainter for Host {
        fn paint_clip(
            &mut self,
            p: &mut Painter2D,
            c: &VisibleClip,
            segments: &[VisibleClipMediaSegment],
            rect: Rect,
        ) {
            self.0.borrow_mut().0.push((*c, segments.to_vec(), rect));
            // Deliberately overflow the clip on every side.
            p.push(CanvasCmd::Circle {
                center: [200.0, 220.0],
                radius: 800.0,
                fill_color: Color::WHITE,
                stroke: None,
            });
        }
    }
    let ws = scene(SPLIT);
    let mut r = DopesheetRenderer::default();
    let calls = Rc::new(RefCell::new(Probe::default()));
    r.set_clip_painter(Some(Box::new(Host(calls.clone()))));
    let mut list = DrawList::new();
    for _ in 0..2 {
        list.clear();
        r.render_snapshot(
            ws.snapshot(),
            ws.doc(),
            &ws.session().viewport,
            Rect::new(20.0, 10.0, 450.0, 230.0),
            1.0,
            &mut list,
        );
        let mut calls = calls.borrow_mut();
        assert_eq!(calls.0.len(), 2);
        for (i, (c, segments, rect)) in calls.0.drain(..).enumerate() {
            assert_eq!(c, ws.snapshot().clips[i]);
            assert_eq!(segments, ws.snapshot().clip_media_segments(&c));
            assert_eq!(rect, Rect::new(c.x0, 216.0, c.x1.min(450.0) - c.x0, 14.0));
        }
    }
    let buf = pixels(&list);
    assert_eq!(pixel(&buf, 120, 235), [255; 4]);
    assert_ne!(pixel(&buf, 120, 223), [255; 4]);
    assert_ne!(pixel(&buf, 45, 235), [255; 4]);
    assert_eq!(pixel(&buf, 470, 235)[3], 0);
    assert_eq!(pixel(&buf, 120, 240)[3], 0);
    assert_eq!(pixel(&buf, 19, 160)[3], 0);
}

#[test]
fn shared_overlay_skips_recycled_occupants() {
    use fret_core::{
        NodeKind, NodeStyle, UiTree,
        paint::{PaintCache, extract_draw_list_with_overlay},
        text::TextLayoutCache,
    };
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.node_mut(root).unwrap().set_bounds(PANE).unwrap();
    let target = tree.occupant_id(root).unwrap();
    let mut r = DopesheetRenderer::default();
    let ws = scene(SPLIT);
    let mut overlay = r.overlay(target, ws.snapshot(), ws.doc(), &ws.session().viewport);
    let mut list = DrawList::new();
    let mut paint = PaintCache::new();
    let mut text = TextLayoutCache::new();
    let mut extract = |tree: &UiTree| {
        extract_draw_list_with_overlay(
            tree,
            root,
            &mut text,
            &mut paint,
            1.0,
            &mut list,
            &mut overlay,
        );
        assert!(list.is_balanced());
        list.commands().len()
    };
    assert!(extract(&tree) > 100);
    tree.retire_occupant(root).unwrap();
    assert!(extract(&tree) < 10);
}

#[test]
fn view_local_changes_invalidate_same_publication() {
    let mut ws = scene(ViewMode::DopeSheet);
    let mut list = DrawList::new();
    let mut r = DopesheetRenderer::default();
    render(&ws, &mut r, &mut list);
    let before = pixels(&list);
    assert!(matches_color(
        &pixel(&before, 200, 86),
        r.style.selected_key
    ));
    let identity = ws.snapshot().identity;
    ws.session_mut().selection.clear();
    ws.rebuild_snapshot().unwrap();
    assert_eq!(identity, ws.snapshot().identity);
    render(&ws, &mut r, &mut list);
    assert!(matches_color(
        &pixel(&pixels(&list), 200, 86),
        r.style.bezier_key
    ));
    ws.session_mut().viewport.mode = GRAPH;
    ws.rebuild_snapshot().unwrap();
    render(&ws, &mut r, &mut list);
    let graph = pixels(&list);
    assert!(count(&graph, 32, H, r.style.curves[1]) > 100);
    assert_eq!(count(&graph, 32, H, r.style.clip_body), 0);
    list.clear();
    r.render_snapshot(
        ws.snapshot(),
        ws.doc(),
        &ws.session().viewport,
        PANE,
        0.5,
        &mut list,
    );
    assert!((127..=128).contains(&pixel(&pixels(&list), 522, 180)[3]));
}

#[test]
fn dense_m4_bins_cover_extrema() {
    let mut ws = DopesheetWorkspace::new(
        DocId(44),
        Viewport2D {
            mode: GRAPH,
            canvas_px: (120.0, 160.0),
            time_spanned: ms(1000).0 as f64,
            ..Default::default()
        },
    );
    let mut curve = CurveTrack::default();
    for i in 0..=500 {
        curve
            .insert_key(CurveKey::new(
                ms(2 * i),
                if i % 2 == 0 { 1.0 } else { -1.0 },
                KeyTangent {
                    interpolation: Interpolation::Linear,
                    ..Default::default()
                },
            ))
            .unwrap();
    }
    ws.doc_mut()
        .add_track(None, TrackKind::Curve(curve))
        .unwrap();
    assert!(!ws.rebuild_snapshot().unwrap().m4_strips.is_empty());
    let mut list = DrawList::new();
    let mut r = DopesheetRenderer::default();
    r.style.modifier_fill = Color::WHITE;
    r.style.curve_width = 0.0;
    render(&ws, &mut r, &mut list);
    let buf = pixels(&list);
    assert!(count(&buf, 60, 128, Color::WHITE) > 3000);
}

#[test]
fn palette_and_invalid_geometry() {
    assert_eq!(DopesheetStyle::default(), DopesheetStyle::dark());
    for mut style in [
        DopesheetStyle::high_contrast_dark(),
        DopesheetStyle::high_contrast_light(),
    ] {
        assert_ne!(style.background, style.label);
        style.curve_width = f32::NAN;
        style.key_radius = -3.0;
        style.clip_radius = f32::INFINITY;
        let sanitized = style.sanitized();
        assert_eq!(
            [
                sanitized.curve_width,
                sanitized.key_radius,
                sanitized.clip_radius
            ],
            [0.0; 3]
        );
        assert_eq!(sanitized.sanitized(), sanitized);
    }
    let ws = scene(SPLIT);
    let mut r = DopesheetRenderer::default();
    let mut list = DrawList::new();
    for width in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        r.render_snapshot(
            ws.snapshot(),
            ws.doc(),
            &ws.session().viewport,
            Rect::new(0.0, 0.0, width, 100.0),
            1.0,
            &mut list,
        );
    }
    assert!(list.commands().is_empty());
}

#[test]
fn leased_keys_show_origins_and_live_positions_in_both_panes() {
    let mut ws = scene(SPLIT);
    let (track, key) = ws.session().selection.keys[0];
    let owner = ws.session().id();
    let lease = ws
        .doc_mut()
        .begin_lease(owner, &[track], Default::default())
        .unwrap();
    ws.doc_mut()
        .update_lease_curve(lease, track, |k| {
            let mut moved = k.begin;
            if k.id == key {
                moved.tick = ms(2500);
                moved.value = 0.5;
            }
            Ok(moved)
        })
        .unwrap();
    ws.rebuild_snapshot().unwrap();
    let mut r = DopesheetRenderer::default();
    r.style.ghost = Color::WHITE;
    let mut list = DrawList::new();
    render(&ws, &mut r, &mut list);
    let buf = pixels(&list);
    for (y, new_y) in [(86, 86), (335, 387)] {
        assert_eq!(pixel(&buf, 200, y), [255; 4]);
        assert_ne!(pixel(&buf, 250, new_y), pixel(&buf, 260, new_y + 2));
    }
    ws.doc_mut().cancel_lease(lease).unwrap();
    ws.rebuild_snapshot().unwrap();
    render(&ws, &mut r, &mut list);
    assert!(matches_color(
        &pixel(&pixels(&list), 200, 86),
        r.style.selected_key
    ));
}

#[test]
fn ripple_ghost_and_snap_guides_are_dynamic() {
    use dopesheet::{
        model::preview::ReadView,
        view::{
            RippleGhostClip, SnapGuide, SnapTargetKind, TimelineViewSnapshot, ViewOverlayInput,
            build_view_snapshot,
        },
    };
    let mut ws = scene(SPLIT);
    let clip = ws.snapshot().clips[2];
    let viewport = ws.session().viewport;
    let mut s = TimelineViewSnapshot::default();
    let mut r = DopesheetRenderer::default();
    let mut list = DrawList::new();
    r.style.ghost = Color::WHITE;
    let ghosts = [RippleGhostClip {
        track_id: clip.track_id,
        clip_id: clip.clip_id,
        range: range(6600, 3000),
    }];
    let guides = [SnapGuide {
        tick: ms(6600),
        kind: SnapTargetKind::ClipEdge,
    }];
    let input = ViewOverlayInput {
        ripple_ghosts: &ghosts,
        snap_guides: &guides,
        ..Default::default()
    };
    for (overlay, shown) in [(input, true), (ViewOverlayInput::default(), false)] {
        build_view_snapshot(
            ws.doc_mut(),
            ReadView::Committed,
            &viewport,
            &overlay,
            &mut s,
        )
        .unwrap();
        list.clear();
        r.render_snapshot(&s, ws.doc(), &viewport, PANE, 1.0, &mut list);
        let buf = pixels(&list);
        assert_eq!(pixel(&buf, 670, 230) == [255; 4], shown);
        assert_eq!(
            matches_color(&pixel(&buf, 660, 500), r.style.snap_guide),
            shown
        );
    }
}
