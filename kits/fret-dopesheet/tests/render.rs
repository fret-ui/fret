//! Shared draw stream, CPU captures and warmed allocation gates.
#![forbid(unsafe_code)]

use dopesheet::{
    DocId, DopesheetWorkspace, FLICKS_PER_SECOND, FrameRate, PayloadId, Tick, TickRange,
    curve::{CurveModifier, Interpolation, KeyTangent, TangentMode, WaveBlend, WaveShape},
    interaction::{Modifiers, PointerButton, TimelineInput},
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
            ..Default::default()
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
                        ..Default::default()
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
    ws.seek(ms(5220).into());
    ws.set_loop_range(Some(range(1400, 5600)));
    let session = ws.session_mut();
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
            CpuTarget::new(
                &mut buf,
                W as u32,
                H as u32,
                W * 4,
                CpuPixelFormat::Rgba8Srgb,
                1.0,
            ),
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
        let stroke = fret_canvas::Stroke::new(2.0, self.0);
        for i in 0..72 {
            let x = r.x + 6.0 + i as f32 * (r.width - 12.0) / 71.0;
            let t = (x - clip.x0) * 0.09;
            let h = 1.5 + 8.0 * (t.sin() * (t * 0.37).cos() * (t * 2.5).sin()).abs();
            p.push_polyline([[x, y - h], [x, y + h]], stroke, false);
        }
    }
}

fn save_capture(dir: std::ffi::OsString, name: &str, buf: &[u8]) {
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = std::fs::File::create(dir.join(name)).unwrap();
    let mut png = png::Encoder::new(file, W as u32, H as u32);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header().unwrap().write_image_data(buf).unwrap();
}

#[test]
fn shared_sheet_and_curve_render_one_clock_and_unit_labels() {
    use dopesheet::model::UnitTag;
    use fret_dopesheet::{DopesheetA11ySummary, DopesheetSession};
    let ws = scene(ViewMode::DopeSheet);
    let mut doc = ws.doc().clone();
    let tracks: Vec<_> = doc
        .tracks()
        .filter_map(|(id, t)| matches!(t.kind(), TrackKind::Curve(_)).then_some(id))
        .collect();
    for &id in &tracks {
        let mut properties = doc.track(id).unwrap().properties().clone();
        properties.unit = UnitTag::Degrees;
        doc.set_track_properties(id, properties).unwrap();
    }
    let top = 284.;
    let sheet = Viewport2D {
        canvas_px: (W as f32, top),
        ..ws.session().viewport
    };
    let mut session = DopesheetSession::multi_view(doc, sheet).unwrap();
    let a = session.active_pane();
    let b = session
        .add_pane(Viewport2D {
            mode: GRAPH,
            canvas_px: (W as f32, H as f32 - top),
            value_min: -1.8,
            value_max: 1.8,
            ..sheet
        })
        .unwrap();
    session.set_loop_mode(ws.playback().loop_mode());
    session.set_playhead(ms(5220));
    let summary = DopesheetA11ySummary::new(
        &session,
        fret_dopesheet::TrackFocus::capture(&session, tracks[0]),
    );
    assert_eq!(summary.track(), Some("Unnamed track, deg"));
    let mut list = DrawList::new();
    let mut renderers = [DopesheetRenderer::default(), DopesheetRenderer::default()];
    let style = renderers[0].style;
    renderers[0].set_clip_painter(Some(Box::new(Peaks(style.loop_tick))));
    let mut frame = || {
        session.rebuild_all_panes().unwrap();
        assert_eq!(session.readout().as_str(), "00:00:05.220");
        assert_eq!(session.ruler_label(ms(5220)).as_str(), "5.22s");
        list.clear();
        for ((id, y), renderer) in [(a, 0.), (b, top)].into_iter().zip(&mut renderers) {
            let p = session.pane_projection(id).unwrap();
            let (w, h) = p.viewport.canvas_px;
            assert_eq!(p.snapshot.playhead_x_px, 522.);
            if id == b {
                assert_eq!(p.snapshot.y_axis_info.unit, Some(UnitTag::Degrees));
            }
            renderer.render_snapshot(
                p.snapshot,
                p.doc,
                p.viewport,
                Rect::new(0., y, w, h),
                1.,
                &mut list,
            );
        }
    };
    frame();
    frame();
    assert_eq!(allocation_counter::measure(frame).bytes_total, 0);
    let buf = pixels(&list);
    assert!(count(&buf, 32, top as usize, style.bezier_key) > 40);
    assert!(count(&buf, top as usize + 32, H, style.curves[1]) > 100);
    let graph = session.pane_projection(b).unwrap();
    let axis = graph.snapshot.value_axis(graph.viewport).unwrap();
    let zero = (top + axis.value_to_y_f32(0.0).round()) as usize;
    assert!(matches_color(&pixel(&buf, W - 1, zero), style.divider));
    // Check both the leading zero and the degree suffix above the zero grid line.
    for x in [8, 28] {
        assert!(matches_color(&pixel(&buf, x, zero - 13), style.label));
    }
    for y in [100, 400] {
        assert!(matches_color(&pixel(&buf, 522, y), style.playhead));
    }
    if let Some(dir) = std::env::var_os("FRET_P47_PNG_DIR") {
        save_capture(dir, "dopesheet-03-multipane.png", &buf);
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
    assert!(s.interaction.tangent_handles.len() >= 2);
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
            save_capture(dir, &format!("dopesheet-split-{name}.png"), &buf);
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
fn split_gpu_replaces_per_edge_transforms_and_cpu_fallback_restores_pixels() {
    use fret_canvas::{CanvasMaterials, SdfCurveInstance, SegmentInstance};
    use fret_render::{DrawCmd, MaterialId};
    let ws = scene(SPLIT);
    let mut renderer = DopesheetRenderer::default();
    let mut list = DrawList::new();
    render(&ws, &mut renderer, &mut list);
    let stock = pixels(&list);
    renderer.gpu.materials = CanvasMaterials::default()
        .with_curve(MaterialId(1))
        .with_segment(MaterialId(2));
    render(&ws, &mut renderer, &mut list);
    assert!(list.is_balanced());
    let mut transforms = 0;
    let mut curves = 0;
    let mut segments = 0;
    for cmd in list.commands() {
        match cmd {
            DrawCmd::PushTransform(_) => transforms += 1,
            DrawCmd::CustomMaterial {
                material, payload, ..
            } => {
                let size = list.material_payload(*payload).unwrap().len();
                match *material {
                    MaterialId(1) => {
                        assert_eq!(size, SdfCurveInstance::BYTE_SIZE);
                        curves += 1;
                    }
                    MaterialId(2) => {
                        assert_eq!(size, SegmentInstance::BYTE_SIZE);
                        segments += 1;
                    }
                    _ => panic!("unexpected material"),
                }
            }
            _ => (),
        }
    }
    assert_eq!(transforms, 1, "only the enclosing pane translates");
    assert!(curves > 0 && segments > ws.snapshot().interaction.tangent_handles.len());
    renderer.gpu.materials = CanvasMaterials::default();
    render(&ws, &mut renderer, &mut list);
    assert!(
        !list
            .commands()
            .iter()
            .any(|cmd| matches!(cmd, DrawCmd::CustomMaterial { .. }))
    );
    assert!(pixels(&list) == stock);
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
                    ws.seek(ms(1200 + i * 50).into());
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
    use dopesheet::{DenseCurveOutput, VisibleM4Span};
    use fret_canvas::CanvasMaterials;
    use fret_render::{DrawCmd, MaterialId};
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
    let key = curve.dense_to_key()[250];
    let track = ws
        .doc_mut()
        .add_track(None, TrackKind::Curve(curve))
        .unwrap();
    assert_eq!(size_of::<VisibleM4Span>(), 16);
    let mut list = DrawList::new();
    let mut r = DopesheetRenderer::default();
    r.style.modifier_fill = Color::WHITE;
    r.style.curve_width = 0.0;
    let mut envelopes = Vec::new();
    for mode in [
        DenseCurveOutput::Polyline,
        DenseCurveOutput::Envelope,
        DenseCurveOutput::Both,
    ] {
        ws.set_dense_curve_output(mode).unwrap();
        let s = ws.rebuild_snapshot().unwrap();
        assert_eq!(s.m4_strips.is_empty(), mode == DenseCurveOutput::Envelope);
        assert_eq!(s.m4_points.is_empty(), mode == DenseCurveOutput::Envelope);
        let spans = s.m4_spans_for(0);
        assert_eq!(spans, s.m4_spans_for_track(track));
        assert_eq!(spans.is_empty(), mode == DenseCurveOutput::Polyline);
        let expected: Vec<_> = spans
            .iter()
            .map(|s| Rect::new(s.x0, s.min_y, s.x1 - s.x0, s.max_y - s.min_y))
            .collect();
        for materials in [
            CanvasMaterials::default(),
            CanvasMaterials::default()
                .with_segment(MaterialId(1))
                .with_curve(MaterialId(2)),
        ] {
            r.gpu.materials = materials;
            render(&ws, &mut r, &mut list);
            let buf = pixels(&list);
            assert!(count(&buf, 60, 128, Color::WHITE) > 3000);
            if mode != DenseCurveOutput::Polyline {
                let quads: Vec<_> = list
                    .commands()
                    .iter()
                    .filter_map(|cmd| match cmd {
                        DrawCmd::SdfQuad { bounds, fill, .. } if *fill == Color::WHITE => {
                            Some(*bounds)
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(quads, expected);
                envelopes.push(buf);
            }
            if mode == DenseCurveOutput::Envelope {
                // Invalidate retained paint each time to measure span emission as well as replay.
                let stats = allocation_counter::measure(|| {
                    for i in 0..16 {
                        ws.seek(ms(i * 10).into());
                        ws.rebuild_snapshot().unwrap();
                        r.gpu.generation += 1;
                        render(&ws, &mut r, &mut list);
                    }
                });
                assert_eq!((stats.bytes_total, stats.count_total), (0, 0));
                ws.seek(ms(0).into());
                ws.rebuild_snapshot().unwrap();
            }
        }
    }
    assert!(envelopes.windows(2).all(|pair| pair[0] == pair[1]));
    ws.set_dense_curve_output(DenseCurveOutput::Envelope)
        .unwrap();
    let rev = ws
        .rebuild_snapshot()
        .unwrap()
        .layer_revisions
        .static_content;
    ws.session_mut().selection.keys.push((track, key));
    let update = ws.update_snapshot_detailed().unwrap();
    assert!(!update.full_rebuild && update.layers.selection);
    let s = update.snapshot;
    assert_eq!(s.layer_revisions.static_content, rev);
    assert!(s.graph_keys.is_empty());
    assert_eq!(s.interaction.selected_dense_graph_keys, [0]);
    let [x, y] = s.interaction.dense_graph_keys[0].position_px;
    render(&ws, &mut r, &mut list);
    assert!(matches_color(
        &pixel(&pixels(&list), x as usize, y as usize),
        r.style.selected_key
    ));
    ws.handle_input(TimelineInput::PointerMove {
        pointer_px: (x + 24., y),
        modifiers: Default::default(),
    })
    .unwrap();
    let update = ws.update_snapshot_detailed().unwrap();
    assert!(update.layers.hover && !update.layers.selection);
    assert_eq!(update.snapshot.layer_revisions.static_content, rev);
    let state = &update.snapshot.interaction;
    let hovered = state.hovered_indices.dense_graph_key.unwrap() as usize;
    assert!(!state.is_dense_graph_key_selected(hovered));
    let pos = state.dense_graph_keys[hovered].position_px;
    render(&ws, &mut r, &mut list);
    let buf = pixels(&list);
    for [x, y] in [[x, y], pos] {
        assert!(matches_color(
            &pixel(&buf, x as usize, y as usize),
            r.style.selected_key
        ));
    }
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
    use dopesheet::interaction::{CaptureEffect, SnapConfig};

    let mut ws = scene(SPLIT);
    let (track, key) = ws.session().selection.keys[0];
    let position = |ws: &DopesheetWorkspace| {
        ws.snapshot()
            .graph_keys
            .iter()
            .find(|k| (k.track_id, k.key_id) == (track, key))
            .unwrap()
            .position_px
    };
    let [x, y] = position(&ws);
    let axis = ws.snapshot().value_axis(&ws.session().viewport).unwrap();
    let new_y = axis.value_to_y_f32(0.5);
    ws.session_mut().snap_config = SnapConfig {
        enabled_time: false,
        ..Default::default()
    };
    let start = ws
        .handle_input(TimelineInput::PointerDown {
            button: PointerButton::Primary,
            pointer_px: (x, y),
            modifiers: Modifiers::default(),
        })
        .unwrap();
    assert!(matches!(start.capture, CaptureEffect::Acquire(_)));
    ws.handle_input(TimelineInput::PointerMove {
        pointer_px: (x + 50.0, new_y),
        modifiers: Modifiers::default(),
    })
    .unwrap();
    ws.rebuild_snapshot().unwrap();
    assert_eq!(position(&ws)[0], x + 50.0);
    assert_eq!(
        ws.doc().curve_track(track).unwrap().key(key).unwrap().tick,
        ms(2000)
    );
    let mut r = DopesheetRenderer::default();
    r.style.ghost = Color::WHITE;
    let mut list = DrawList::new();
    render(&ws, &mut r, &mut list);
    let buf = pixels(&list);
    let [red, green, blue, _] = r.style.selected_key.to_array();
    let highlighted = Color::from_linear(
        0.65 * red + 0.35,
        0.65 * green + 0.35,
        0.65 * blue + 0.35,
        1.0,
    );
    for (old_y, new_y) in [(86, 86), (y.round() as usize, new_y.round() as usize)] {
        assert_eq!(pixel(&buf, x as usize, old_y), [255; 4]);
        assert!(matches_color(
            &pixel(&buf, (x + 50.0) as usize, new_y),
            highlighted
        ));
    }
    ws.cancel_gesture().unwrap();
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
    let guides = [SnapGuide::new(ms(6600), SnapTargetKind::ClipEdge)];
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

fn editing_scene(mode: ViewMode) -> fret_dopesheet::DopesheetSession {
    use dopesheet::{interaction::SnapConfig, model::TimelineDoc};
    let mut doc = TimelineDoc::new(DocId(43));
    let mut curve = CurveTrack::default();
    for tick in [100, 200, 320] {
        curve
            .insert_key(CurveKey::new(
                Tick(tick),
                0.,
                KeyTangent {
                    interpolation: Interpolation::Linear,
                    ..Default::default()
                },
            ))
            .unwrap();
    }
    doc.add_track(None, TrackKind::Curve(curve)).unwrap();
    let mut s = fret_dopesheet::DopesheetSession::multi_view(
        doc,
        Viewport2D {
            mode,
            time_spanned: 400.,
            ..Default::default()
        },
    )
    .unwrap();
    s.set_viewport_size(400., 300.).unwrap();
    s.set_snap_config(SnapConfig {
        enabled_time: false,
        ..Default::default()
    });
    s.rebuild_snapshot().unwrap();
    s
}

fn pointer(point: [f32; 2], down: bool) -> fret_core::InputEvent {
    use fret_core::{InputEvent, PointerButton, PointerId};
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    if down {
        InputEvent::PointerDown { id, button, point }
    } else {
        InputEvent::PointerUp { id, button, point }
    }
}

#[test]
fn cropped_cpu_pixels_and_hits_use_the_same_full_canvas() {
    for mode in [ViewMode::DopeSheet, SPLIT] {
        let mut s = editing_scene(mode);
        let mut input = fret_dopesheet::DopesheetInput::new();
        let mut renderer = DopesheetRenderer::default();
        let mut list = DrawList::new();
        let projection = s.active_projection();
        let key = projection.snapshot.dopesheet_keys[0];
        let [x, y] = if mode == SPLIT {
            projection.snapshot.graph_keys[0].position_px
        } else {
            [key.x_px, key.row_y_px]
        };
        let pane = if mode == SPLIT {
            Rect::new(51., 37., 400., y + 10.)
        } else {
            Rect::new(51., 37., 200., 300.)
        };
        let point = [pane.x + x, pane.y + y];
        renderer.render_snapshot(
            projection.snapshot,
            projection.doc,
            projection.viewport,
            pane,
            1.,
            &mut list,
        );
        let buf = pixels(&list);
        assert!(matches_color(
            &pixel(&buf, point[0] as usize, point[1] as usize),
            renderer.style.linear_key
        ));
        assert_eq!(
            pixel(&buf, (pane.x + pane.width + 1.) as usize, point[1] as usize)[3],
            0
        );
        assert_eq!(
            pixel(
                &buf,
                point[0] as usize,
                (pane.y + pane.height + 1.) as usize
            )[3],
            0
        );
        let clip = Rect::new(point[0] + 1., pane.y, 80., pane.height);
        let blocked = input
            .handle_clipped_event(
                &mut s,
                pane,
                Some(clip),
                &pointer(point, true),
                Default::default(),
            )
            .unwrap();
        assert!(!blocked.capture_requested);
        assert_eq!(s.selection_count(), 0);
        for down in [true, false] {
            let outcome = input
                .handle_event(&mut s, pane, &pointer(point, down), Default::default())
                .unwrap();
            assert!(!outcome.viewport_changed);
        }
        assert_eq!(s.viewport().canvas_px, (400., 300.));
        assert_eq!(s.selection().keys, [(key.track_id, key.key_id)]);
        let p = {
            s.rebuild_snapshot().unwrap();
            s.active_projection()
        };
        list.clear();
        renderer.render_snapshot(p.snapshot, p.doc, p.viewport, pane, 1., &mut list);
        assert!(matches_color(
            &pixel(&pixels(&list), point[0] as usize, point[1] as usize),
            renderer.style.selected_key
        ));
    }
}

#[test]
fn simultaneous_panes_paint_live_commit_cancel_and_undo_at_distinct_zooms() {
    use fret_core::{InputEvent, PointerId};
    use fret_dopesheet::{DopesheetInput, DopesheetSession};
    let mut s = editing_scene(ViewMode::DopeSheet);
    let a = s.active_pane();
    let b = s
        .add_pane(Viewport2D {
            time_spanned: 800.,
            ..*s.viewport()
        })
        .unwrap();
    let left = Rect::new(20., 40., 400., 300.);
    let right = Rect::new(500., 40., 400., 300.);
    let mut input = DopesheetInput::new();
    let mut renderer = DopesheetRenderer::default();
    let mut check = |s: &mut DopesheetSession, tick: usize| {
        s.set_viewport_size(left.width, left.height).unwrap();
        s.rebuild_all_panes().unwrap();
        let pa = s.pane_projection(a).unwrap();
        let pb = s.pane_projection(b).unwrap();
        let mut list = DrawList::new();
        for (p, bounds) in [(pa, left), (pb, right)] {
            assert_eq!(p.snapshot.dopesheet_keys[0].tick, Tick(tick as i64));
            renderer.render_snapshot(p.snapshot, p.doc, p.viewport, bounds, 1., &mut list);
        }
        let buf = pixels(&list);
        let style = renderer.style;
        for (x, ink) in [
            (20 + tick, style.selected_key),
            (500 + tick / 2, style.linear_key),
        ] {
            let mut expected = ink;
            if s.doc().preview().active_lease().is_some() {
                // The live feedback halo tints the marker at its new center.
                let a = style.ghost.a * 0.35;
                expected.r += (style.ghost.r - ink.r) * a;
                expected.g += (style.ghost.g - ink.g) * a;
                expected.b += (style.ghost.b - ink.b) * a;
            }
            let actual = pixel(&buf, x, 80);
            assert!(
                matches_color(&actual, expected),
                "tick {tick} at {x} got {actual:?}, expected {expected:?}"
            );
        }
    };
    let send = |s: &mut DopesheetSession, input: &mut DopesheetInput, event| {
        input
            .handle_event(s, left, &event, Default::default())
            .unwrap()
    };
    for commit in [false, true] {
        send(&mut s, &mut input, pointer([120., 80.], true));
        send(
            &mut s,
            &mut input,
            InputEvent::PointerMove {
                id: PointerId::Mouse,
                point: [160., 80.],
                delta: [40., 0.],
            },
        );
        check(&mut s, 140);
        if commit {
            assert!(send(&mut s, &mut input, pointer([160., 80.], false)).document_changed);
            check(&mut s, 140);
            assert!(s.undo().unwrap());
        } else {
            assert!(input.cancel(&mut s).unwrap().capture_released);
        }
        check(&mut s, 100);
    }
}

#[test]
fn linear_light_contrast_survives_ruler_fades_and_editor_overlays() {
    fn luminance(c: Color) -> f32 {
        0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
    }
    fn contrast(ink: Color, base: Color) -> f32 {
        let bg = luminance(base);
        let fg = bg + (luminance(ink) - bg) * ink.a;
        (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05)
    }
    let ws = scene(SPLIT);
    let mut renderer = DopesheetRenderer::default();
    let mut list = DrawList::new();
    for s in [
        DopesheetStyle::dark(),
        DopesheetStyle::light(),
        DopesheetStyle::high_contrast_dark(),
        DopesheetStyle::high_contrast_light(),
    ] {
        renderer.style = s;
        render(&ws, &mut renderer, &mut list);
        let buf = pixels(&list);
        // Check the actual two-pixel selection edge and the cased playhead
        // crossing the selected clip, including both high-contrast variants.
        assert!(matches_color(&pixel(&buf, 73, 68), s.selected_key));
        assert!(matches_color(&pixel(&buf, 73, 69), s.selected_key));
        assert!(matches_color(&pixel(&buf, 522, 225), s.playhead));
        assert!(matches_color(&pixel(&buf, 520, 225), s.key_stroke));
        assert!(matches_color(&pixel(&buf, 518, 225), s.clip_selected));
        for tier in [0., 0.25, 0.5, 0.75, 1.] {
            assert!(contrast(s.ruler_label(tier), s.ruler) >= 4.5);
        }
        for row in [s.background, s.alternate_row, s.header, s.selected_row] {
            // The selected row has a two-pixel edge in selected_key ink.
            for key in [
                s.linear_key,
                s.bezier_key,
                s.stepped_key,
                s.summary_key,
                s.selected_key,
            ] {
                assert!(contrast(key, row) >= 3.);
                assert!(contrast(key, s.key_stroke) >= 3.);
            }
            assert!(contrast(s.playhead, row) >= 3.);
        }
        for clip in [s.clip_body, s.clip_selected] {
            assert!(contrast(s.playhead, clip) >= 3., "playhead on {clip:?}");
            assert!(contrast(s.playhead, s.key_stroke) >= 3.);
        }
    }
}

#[test]
fn invalid_layout_spans_and_colors_cannot_enter_the_render_cache() {
    let mut s = editing_scene(SPLIT);
    let original = *s.viewport();
    let mut r = DopesheetRenderer::default();
    let mut list = DrawList::new();
    for i in 0..10 {
        let mut v = original;
        match i {
            0 => v.layout.header_width_px = f32::NAN,
            1 => v.layout.ruler_height_px = f32::INFINITY,
            2 => v.layout.row_height_px = 0.,
            3 => v.scroll_y_px = f32::NEG_INFINITY,
            4 => v.time_spanned = f64::MIN_POSITIVE,
            5 => v.time_spanned = f64::NAN,
            6 => v.value_max = f64::INFINITY,
            7 => v.layout.header_width_px = -1.,
            8 => v.scroll_y_px = -1.,
            _ => v.canvas_px.1 = 0.,
        }
        assert!(fret_dopesheet::DopesheetSession::new(DocId(43), v).is_err());
        assert!(
            fret_dopesheet::DopesheetSession::multi_view(
                dopesheet::model::TimelineDoc::new(DocId(43)),
                v
            )
            .is_err()
        );
        assert!(s.add_pane(v).is_err());
        assert!(s.set_viewport(v).is_err());
        assert_eq!(s.viewport(), &original);
        r.render_snapshot(s.snapshot(), s.doc(), &v, PANE, 1., &mut list);
        assert!(list.commands().is_empty());
    }
    r.style.playhead.r = f32::NAN;
    r.style.selected_key.g = f32::NEG_INFINITY;
    r.style.label.a = f32::INFINITY;
    r.style.curves[3].b = f32::NAN;
    let fixed = r.style.sanitized();
    assert_eq!(fixed, fixed.sanitized());
    assert_eq!(
        [
            fixed.playhead.r,
            fixed.selected_key.g,
            fixed.label.a,
            fixed.curves[3].b
        ],
        [0.; 4]
    );
    r.render_snapshot(s.snapshot(), s.doc(), s.viewport(), PANE, 1., &mut list);
    assert!(!list.commands().is_empty());
    pixels(&list);
}

#[test]
fn paint_with_text_shapes_glyphs_tracks_font_scope_and_allocates_zero_warmed() {
    use fret_core::text::TextLayoutCache;

    const FONT: &[u8] = include_bytes!("../../fret-test/tests/fixtures/FiraMono-subset.ttf");

    let ws = scene(SPLIT);
    let mut text = TextLayoutCache::new();
    let mut r = DopesheetRenderer::default();
    let mut list = DrawList::new();

    // Without fonts registered, shaping produces 0 glyphs and falls back to bitmap digits cleanly.
    r.render_snapshot_with_text(
        ws.snapshot(),
        ws.doc(),
        &ws.session().viewport,
        PANE,
        1.0,
        Some(&mut text),
        1.0,
        &mut list,
    );
    assert!(list.is_balanced());
    assert!(list.glyphs().is_empty());

    // Register a real font: ruler & Y-axis labels emit shaped glyphs stamped with `text.font_scope()`.
    assert!(text.register_font_bytes(FONT) > 0);
    let scope1 = text.font_scope();
    list.clear();
    r.render_snapshot_with_text(
        ws.snapshot(),
        ws.doc(),
        &ws.session().viewport,
        PANE,
        1.0,
        Some(&mut text),
        1.0,
        &mut list,
    );
    assert!(list.is_balanced());
    assert!(!list.glyphs().is_empty());
    assert_eq!(list.font_scope(), scope1);
    let glyphs_1x = list.glyphs().len();

    // Warmed steady-state frame with `text_cache` must allocate 0 bytes!
    let stats = allocation_counter::measure(|| {
        list.clear();
        r.render_snapshot_with_text(
            ws.snapshot(),
            ws.doc(),
            &ws.session().viewport,
            PANE,
            1.0,
            Some(&mut text),
            1.0,
            &mut list,
        );
    });
    assert_eq!(stats.count_total, 0);
    assert_eq!(list.glyphs().len(), glyphs_1x);

    // Changing scale_factor or registering a second font updates font_scope and rebuilds cleanly.
    list.clear();
    r.render_snapshot_with_text(
        ws.snapshot(),
        ws.doc(),
        &ws.session().viewport,
        PANE,
        1.0,
        Some(&mut text),
        2.0,
        &mut list,
    );
    assert!(list.is_balanced() && !list.glyphs().is_empty());
    assert!(text.register_font_bytes(FONT) > 0);
    let scope2 = text.font_scope();
    assert_ne!(scope1, scope2);
    list.clear();
    r.render_snapshot_with_text(
        ws.snapshot(),
        ws.doc(),
        &ws.session().viewport,
        PANE,
        1.0,
        Some(&mut text),
        2.0,
        &mut list,
    );
    assert!(list.is_balanced() && !list.glyphs().is_empty());
    assert_eq!(list.font_scope(), scope2);
}

#[test]
fn render_v07_visual_payloads_key_types_color_ramp_discrete_quat_razor_ghosts_fades_and_hud() {
    use dopesheet::{
        CurveIsolationMode, EditToolMode, FadeCurve, FadeEnvelope, KeyframeType,
        curve::QuatInterp,
        model::{
            ChannelGroup, ClipFades, DiscreteKind, PayloadMeta, PayloadMetaKey, QuatTrack,
            TimelineDoc, TrackFlags, TrackProperties,
        },
        view::QuatGraphMode,
    };
    use fret_core::text::TextLayoutCache;
    use fret_dopesheet::DopesheetSession;

    const FONT: &[u8] = include_bytes!("../../fret-test/tests/fixtures/FiraMono-subset.ttf");

    let mut doc = TimelineDoc::new(DocId(707));

    // 1. Curve with all 5 KeyframeType variants + Constant hold span.
    let mut curve = CurveTrack::default();
    let k0 = curve
        .insert_key(CurveKey::new(
            ms(500),
            0.2,
            KeyTangent {
                interpolation: Interpolation::Constant,
                ..Default::default()
            },
        ))
        .unwrap();
    let k1 = curve
        .insert_key(CurveKey::new(ms(1500), 0.8, KeyTangent::default()))
        .unwrap();
    let k2 = curve
        .insert_key(CurveKey::new(ms(2500), -0.4, KeyTangent::default()))
        .unwrap();
    let k3 = curve
        .insert_key(CurveKey::new(ms(3500), 0.5, KeyTangent::default()))
        .unwrap();
    let k4 = curve
        .insert_key(CurveKey::new(ms(4500), 0.5, KeyTangent::default()))
        .unwrap();
    curve.set_key_type(k0, KeyframeType::Keyframe).unwrap();
    curve.set_key_type(k1, KeyframeType::Breakdown).unwrap();
    curve.set_key_type(k2, KeyframeType::Extreme).unwrap();
    curve.set_key_type(k3, KeyframeType::Jitter).unwrap();
    curve.set_key_type(k4, KeyframeType::MovingHold).unwrap();
    let curve_track = doc.add_track(None, TrackKind::Curve(curve)).unwrap();

    // 2. ColorRgba HDR gradient strip (ChannelGroup::ColorRgba).
    let color_group = doc.add_track(None, TrackKind::Group).unwrap();
    let mut rgba_tracks = [dopesheet::TrackId::from_raw(0, 0); 4];
    for (idx, (v0, v1)) in [(1.5, 0.2), (0.2, 0.9), (0.1, 0.8), (1.0, 1.0)]
        .into_iter()
        .enumerate()
    {
        let mut c = CurveTrack::default();
        c.insert_key(CurveKey::new(ms(500), v0, KeyTangent::default()))
            .unwrap();
        c.insert_key(CurveKey::new(ms(4500), v1, KeyTangent::default()))
            .unwrap();
        rgba_tracks[idx] = doc
            .add_track(Some(color_group), TrackKind::Curve(c))
            .unwrap();
    }
    doc.add_channel_group(ChannelGroup::ColorRgba(rgba_tracks))
        .unwrap();

    // 3. DiscreteTrack state bands with PayloadMeta label.
    let mut disc = DiscreteTrack::default();
    disc.set_kind(DiscreteKind::Enum);
    disc.insert_key(ms(800), PayloadId(10)).unwrap();
    disc.insert_key(ms(2800), PayloadId(20)).unwrap();
    let disc_track = doc.add_track(None, TrackKind::Discrete(disc)).unwrap();
    doc.upsert_payload_meta(
        PayloadMetaKey::Track(disc_track, PayloadId(10)),
        PayloadMeta {
            label: "Idle".into(),
            color_token: 1,
        },
    )
    .unwrap();
    doc.upsert_payload_meta(
        PayloadMetaKey::Track(disc_track, PayloadId(20)),
        PayloadMeta {
            label: "Run".into(),
            color_token: 2,
        },
    )
    .unwrap();

    // 4. QuatTrack with hemisphere flip discontinuity (CubicHermite).
    let mut quat = QuatTrack::default();
    quat.insert_key(ms(1000), [0.0, 0.0, 0.0, 1.0], QuatInterp::CubicHermite)
        .unwrap();
    quat.insert_key(ms(3000), [0.0, 0.0, 0.0, -1.0], QuatInterp::CubicHermite)
        .unwrap();
    let _quat_track = doc.add_track(None, TrackKind::Quat(quat)).unwrap();

    // 5. Clip with fade_in and fade_out envelopes.
    let clip_track = doc
        .add_track(None, TrackKind::Clip(ClipTrack::default()))
        .unwrap();
    let mut clip = Clip::new(
        range(1000, 3500),
        Tick::ZERO,
        FrameRate::try_new(24, 1).unwrap(),
        PayloadId(77),
    )
    .unwrap();
    clip.fades = ClipFades {
        incoming: Some(FadeEnvelope {
            start: Tick::ZERO,
            duration: ms(600),
            curve: FadeCurve::SmoothStep,
        }),
        outgoing: Some(FadeEnvelope {
            start: ms(2900),
            duration: ms(600),
            curve: FadeCurve::Linear,
        }),
    };
    let _clip_id = doc.add_clip(clip_track, clip).unwrap();

    // 6. RULER_PINNED marker track ribbon.
    let pinned_markers = doc
        .add_track(None, TrackKind::Marker(MarkerTrack::default()))
        .unwrap();
    doc.set_track_properties(
        pinned_markers,
        TrackProperties {
            name: "Sections".into(),
            flags: TrackFlags::RULER_PINNED,
            ..Default::default()
        },
    )
    .unwrap();
    doc.add_marker(
        pinned_markers,
        Marker::new(range(1200, 1800), PayloadId(1), "Chorus".into()),
    )
    .unwrap();

    let viewport = Viewport2D {
        mode: SPLIT,
        canvas_px: (W as f32, H as f32),
        time_spanned: ms(6000).0 as f64,
        quat_graph_mode: QuatGraphMode::ComponentsXyzw,
        layout: RowLayoutConfig {
            row_height_px: 30.0,
            ruler_height_px: 32.0,
            header_width_px: 0.0,
            ..Default::default()
        },
        ..Viewport2D::default()
    };
    let mut session = DopesheetSession::from_doc(doc, viewport).unwrap();
    // Collapse the RGBA group so its color-ramp strip projects on the group row and every
    // remaining track (discrete, quat, clip) sits inside the split dopesheet pane.
    session.toggle_collapsed(color_group).unwrap();
    session.set_work_range(Some(range(500, 4500))).unwrap();
    session.set_context_range(Some(range(400, 5000))).unwrap();
    session.capture_ghost_curves(&[curve_track]).unwrap();
    session.toggle_pin_curve(curve_track).unwrap();
    session
        .set_curve_isolation(CurveIsolationMode::DimUnpinned)
        .unwrap();
    session.set_tool_mode(EditToolMode::Razor).unwrap();
    session.rebuild_snapshot().unwrap();
    let clip_y = session
        .snapshot()
        .clips
        .first()
        .map_or(80.0, |c| c.row_y + c.height * 0.5);
    let clip_x = session
        .snapshot()
        .clips
        .first()
        .map_or(320.0, |c| c.x0.midpoint(c.x1));
    session
        .dispatch_input(TimelineInput::PointerMove {
            pointer_px: (clip_x, clip_y),
            modifiers: Modifiers::default(),
        })
        .unwrap();
    session.rebuild_snapshot().unwrap();

    let snap = session.snapshot();
    assert!(!snap.ruler_markers.is_empty(), "expected ruler_markers");
    assert!(!snap.discrete_spans.is_empty(), "expected discrete_spans");
    assert!(!snap.hold_spans.is_empty(), "expected hold_spans");
    assert!(
        !snap.quat_discontinuities.is_empty(),
        "expected quat_discontinuities"
    );
    assert!(
        !snap.ghost_curve_segments.is_empty(),
        "expected ghost_curve_segments"
    );
    let razor = snap.interaction.razor_guide.expect("expected razor_guide");
    assert!(razor.allowed, "expected allowed razor_guide over clip");
    assert!(snap.work_range_x_px.is_some(), "expected work_range_x_px");
    assert!(
        snap.context_range_x_px.is_some(),
        "expected context_range_x_px"
    );

    let mut text = TextLayoutCache::new();
    assert!(text.register_font_bytes(FONT) > 0);
    let mut r = DopesheetRenderer::default();
    r.style.razor_guide.a = 1.0;
    r.style.quat_discontinuity_warn.a = 1.0;
    let mut list = DrawList::new();
    r.render_snapshot_with_text(
        session.snapshot(),
        session.doc(),
        session.viewport(),
        PANE,
        1.0,
        Some(&mut text),
        1.0,
        &mut list,
    );
    assert!(list.is_balanced());
    let without_hud = list.commands().len();
    let buf = pixels(&list);
    assert!(
        count(&buf, 32, H, r.style.breakdown_key) > 5,
        "breakdown key"
    );
    assert!(count(&buf, 32, H, r.style.extreme_key) > 5, "extreme key");
    assert!(count(&buf, 32, H, r.style.razor_guide) > 10, "razor guide");
    assert!(
        count(&buf, 285, H, r.style.quat_discontinuity_warn) > 5,
        "quat discontinuity warning badge"
    );

    // Attach a live DragFeedbackCapsule HUD without invalidating retained layers.
    let capsule = dopesheet::studio::format_drag_feedback(
        session.doc(),
        session.viewport(),
        dopesheet::ActiveDragFeedback {
            anchor_px: [320.0, 140.0],
            kind: dopesheet::DragFeedbackKind::MoveKeys {
                delta_ticks: ms(250).0 as i128,
                delta_value: Some(0.25),
            },
        },
    );
    r.set_drag_feedback(Some(capsule));
    list.clear();
    r.render_snapshot_with_text(
        session.snapshot(),
        session.doc(),
        session.viewport(),
        PANE,
        1.0,
        Some(&mut text),
        1.0,
        &mut list,
    );
    assert!(list.is_balanced());
    assert!(list.commands().len() > without_hud);
}

#[test]
fn v08_dual_ruler_pan_scrub_and_render_zero_alloc() {
    use dopesheet::time::ruler::RulerMode;
    use fret_dopesheet::DopesheetSession;

    let ws = scene(SPLIT);
    let mut vp = ws.session().viewport;
    vp.ruler_mode = RulerMode::Frames;
    vp.secondary_ruler_mode = Some(RulerMode::Seconds);
    let mut session = DopesheetSession::from_doc(ws.doc().clone(), vp).unwrap();
    assert_eq!(session.secondary_ruler_mode(), Some(RulerMode::Seconds));
    let primary_h = session.viewport().layout.ruler_height_px;
    let eff_h = session.viewport().effective_ruler_height_px();
    assert_eq!(eff_h, primary_h + Viewport2D::SECONDARY_RULER_HEIGHT_PX);

    let snap = session.rebuild_snapshot().unwrap();
    assert!(!snap.secondary_ruler_ticks.is_empty());
    assert!((snap.visible_rows[0].row_y_px - eff_h).abs() < 1e-3);

    let mut r = DopesheetRenderer::default();
    let style = r.style;
    let mut list = DrawList::new();
    let step =
        |s: &mut DopesheetSession, r: &mut DopesheetRenderer, list: &mut DrawList, i: i64| {
            let mut next = *s.viewport();
            next.time_min = ms(i * 15).into();
            s.set_viewport(next).unwrap();
            s.set_playhead(ms(1000 + i * 25));
            s.update_snapshot().unwrap();
            list.clear();
            r.render_snapshot(s.snapshot(), s.doc(), s.viewport(), PANE, 1.0, list);
        };
    step(&mut session, &mut r, &mut list, 0);
    step(&mut session, &mut r, &mut list, 1);
    let buf = pixels(&list);
    assert!(
        count(&buf, primary_h as usize, eff_h as usize, style.label) > 10,
        "expected secondary ruler labels in [{primary_h}, {eff_h})"
    );
    assert!(
        count(&buf, primary_h as usize, eff_h as usize, style.divider) > 50,
        "expected secondary ruler divider hairline"
    );

    let stats = allocation_counter::measure(|| {
        for i in 2..26 {
            step(&mut session, &mut r, &mut list, i);
        }
    });
    assert_eq!(
        (stats.count_total, stats.bytes_total),
        (0, 0),
        "dual-ruler pan/scrub + render must allocate 0 B"
    );
}

#[test]
fn v08_sticky_pinned_rows_scroll_hover_and_dual_clip_zero_alloc() {
    use fret_dopesheet::DopesheetSession;

    let mut doc = dopesheet::model::TimelineDoc::new(DocId(801));
    let mut tracks = Vec::new();
    for i in 0..12 {
        let mut curve = CurveTrack::default();
        for k in 0..5 {
            curve
                .insert_key(CurveKey::new(
                    ms(600 + k * 1500 + i * 80),
                    (k as f64) * 0.25,
                    KeyTangent::default(),
                ))
                .unwrap();
        }
        let id = doc.add_track(None, TrackKind::Curve(curve)).unwrap();
        tracks.push(id);
    }
    let vp = Viewport2D {
        mode: ViewMode::DopeSheet,
        canvas_px: (W as f32, 260.0),
        time_spanned: ms(8000).0 as f64,
        layout: RowLayoutConfig {
            row_height_px: 32.0,
            ruler_height_px: 32.0,
            header_width_px: 0.0,
            ..Default::default()
        },
        ..Viewport2D::default()
    };
    let pane = Rect::new(0.0, 0.0, W as f32, 260.0);
    let mut session = DopesheetSession::from_doc(doc, vp).unwrap();
    // Pin non-first rows in reverse order to exercise pinned-prefix linear scan + scrollable binary search.
    session.set_pinned_rows(&[tracks[7], tracks[2]]).unwrap();
    assert_eq!(session.pinned_rows(), &[tracks[7], tracks[2]]);
    assert!(session.is_row_pinned(tracks[7]));
    assert!(!session.is_row_pinned(tracks[0]));
    session.scroll_tracks(80.0).unwrap();
    session.rebuild_snapshot().unwrap();
    assert_eq!(session.sticky_layout().visible_pinned_count(), 2);
    let pinned_h = session.snapshot().pinned_rows_height_px;
    assert!((pinned_h - 64.0).abs() < 1e-3);

    let pinned_key = session
        .snapshot()
        .dopesheet_keys
        .iter()
        .find(|k| k.track_id == tracks[7])
        .copied()
        .expect("pinned key");
    let scroll_key = session
        .snapshot()
        .dopesheet_keys
        .iter()
        .find(|k| k.track_id != tracks[7] && k.track_id != tracks[2] && k.row_y_px > 96.0)
        .copied()
        .expect("scrollable key");

    let mut r = DopesheetRenderer::default();
    let style = r.style;
    let mut list = DrawList::new();
    let frame = |s: &mut DopesheetSession,
                 r: &mut DopesheetRenderer,
                 list: &mut DrawList,
                 scroll_delta: f32,
                 hover_pt: (f32, f32)| {
        s.scroll_tracks(scroll_delta).unwrap();
        s.dispatch_input(TimelineInput::PointerMove {
            pointer_px: hover_pt,
            modifiers: Modifiers::default(),
        })
        .unwrap();
        s.update_snapshot().unwrap();
        list.clear();
        r.render_snapshot(s.snapshot(), s.doc(), s.viewport(), pane, 1.0, list);
    };

    // Warm both hover targets and scroll deltas.
    frame(
        &mut session,
        &mut r,
        &mut list,
        4.0,
        (pinned_key.x_px, pinned_key.row_y_px),
    );
    frame(
        &mut session,
        &mut r,
        &mut list,
        -4.0,
        (scroll_key.x_px, scroll_key.row_y_px),
    );

    // Verify dual-clip divider hairline at eff_ruler + pinned_h (y = 96).
    let buf = pixels(&list);
    let divider_y = (vp.effective_ruler_height_px() + pinned_h) as usize;
    assert!(
        matches_color(&pixel(&buf, 200, divider_y), style.divider),
        "expected sticky divider hairline at y={divider_y}"
    );

    let stats = allocation_counter::measure(|| {
        for i in 0..24 {
            let (delta, pt) = if i % 2 == 0 {
                (6.0, (pinned_key.x_px, pinned_key.row_y_px))
            } else {
                (-6.0, (scroll_key.x_px, scroll_key.row_y_px))
            };
            frame(&mut session, &mut r, &mut list, delta, pt);
        }
    });
    assert_eq!(
        (stats.count_total, stats.bytes_total),
        (0, 0),
        "sticky pinned_rows scroll + hover + render must allocate 0 B"
    );
}

#[test]
fn v08_live_time_extend_snapshot_hud_and_render_zero_alloc() {
    use dopesheet::{TimeExtend, TimeExtendSide};
    use fret_dopesheet::DopesheetSession;

    let ws = scene(SPLIT);
    let mut session = DopesheetSession::from_doc(ws.doc().clone(), ws.session().viewport).unwrap();
    session.rebuild_snapshot().unwrap();

    let pivot = ms(3000);
    assert!(
        session
            .begin_time_extend(TimeExtendSide::Right, pivot)
            .unwrap()
    );

    let mut r = DopesheetRenderer::default();
    let mut list = DrawList::new();
    let mut step = |delta_ms: i64| {
        session.update_time_extend(ms(delta_ms).0).unwrap();
        session.update_snapshot().unwrap();
        let capsule = session.drag_feedback_capsule();
        assert!(capsule.is_some(), "expected live TimeExtend HUD capsule");
        r.set_drag_feedback(capsule);
        list.clear();
        r.render_snapshot(
            session.snapshot(),
            session.doc(),
            session.viewport(),
            PANE,
            1.0,
            &mut list,
        );
    };
    step(100);
    step(150);

    let stats = allocation_counter::measure(|| {
        for i in 0..24 {
            step(150 + i * 10);
        }
    });
    assert_eq!(
        (stats.count_total, stats.bytes_total),
        (0, 0),
        "live update_time_extend + update_snapshot + drag_feedback_capsule + render must allocate 0 B"
    );

    assert!(session.commit_time_extend().unwrap());
    assert!(session.can_undo());
    assert!(session.undo().unwrap());

    // Also verify cancel_time_extend and one-shot time_extend.
    assert!(
        session
            .begin_time_extend(TimeExtendSide::Left, pivot)
            .unwrap()
    );
    assert!(session.update_time_extend(ms(-120).0).unwrap());
    assert!(session.cancel_time_extend().unwrap());
    let curves: Vec<_> = session
        .doc()
        .tracks()
        .filter_map(|(id, t)| matches!(t.kind(), TrackKind::Curve(_)).then_some(id))
        .collect();
    assert!(
        session
            .time_extend(
                TimeExtend::new(pivot, TimeExtendSide::Right, ms(250)),
                &curves
            )
            .unwrap()
    );
}

#[test]
fn v08_work_range_ribbon_hover_and_drag_zero_alloc() {
    use dopesheet::HoverTarget;
    use dopesheet::interaction::LoopMode;
    use fret_dopesheet::DopesheetSession;

    let ws = scene(SPLIT);
    let mut session = DopesheetSession::from_doc(ws.doc().clone(), ws.session().viewport).unwrap();
    session.set_loop_mode(LoopMode::None);
    session.set_work_range(Some(range(1500, 4000))).unwrap();
    session.rebuild_snapshot().unwrap();

    let (x0, x1) = session.snapshot().work_range_x_px.expect("work_range_x_px");
    let ribbon_y = session.viewport().layout.loop_bar_height_px() * 0.5;
    assert!(ribbon_y > 0.0);

    let mut r = DopesheetRenderer::default();
    let mut list = DrawList::new();

    // Hover WorkRangeEdge and verify highlight pixels inside `[0, loop_bar_height_px)`.
    session
        .dispatch_input(TimelineInput::PointerMove {
            pointer_px: (x0, ribbon_y),
            modifiers: Modifiers::default(),
        })
        .unwrap();
    session.update_snapshot().unwrap();
    assert_eq!(
        session.snapshot().interaction.hovered,
        Some(HoverTarget::WorkRangeEdge { is_end: false })
    );
    list.clear();
    r.render_snapshot(
        session.snapshot(),
        session.doc(),
        session.viewport(),
        PANE,
        1.0,
        &mut list,
    );
    let buf = pixels(&list);
    let loop_h = session.viewport().layout.loop_bar_height_px().ceil() as usize;
    assert!(
        count(&buf, 0, loop_h.max(1), r.style.selected_key) > 5,
        "expected WorkRangeEdge hover highlight in [0, {loop_h})"
    );

    // Drag WorkRangeEdge live at 0 B steady state.
    session
        .dispatch_input(TimelineInput::PointerDown {
            button: PointerButton::Primary,
            pointer_px: (x1, ribbon_y),
            modifiers: Modifiers::default(),
        })
        .unwrap();
    let drag_step =
        |s: &mut DopesheetSession, r: &mut DopesheetRenderer, list: &mut DrawList, x: f32| {
            s.dispatch_input(TimelineInput::PointerMove {
                pointer_px: (x, ribbon_y),
                modifiers: Modifiers::default(),
            })
            .unwrap();
            s.update_snapshot().unwrap();
            list.clear();
            r.render_snapshot(s.snapshot(), s.doc(), s.viewport(), PANE, 1.0, list);
        };
    drag_step(&mut session, &mut r, &mut list, x1 + 20.0);
    drag_step(&mut session, &mut r, &mut list, x1 + 30.0);
    let edge_stats = allocation_counter::measure(|| {
        for i in 0..20 {
            drag_step(
                &mut session,
                &mut r,
                &mut list,
                x1 + 30.0 + (i as f32) * 3.0,
            );
        }
    });
    assert_eq!(
        (edge_stats.count_total, edge_stats.bytes_total),
        (0, 0),
        "live WorkRangeEdge drag + render must allocate 0 B"
    );
    session
        .dispatch_input(TimelineInput::PointerUp {
            button: PointerButton::Primary,
            pointer_px: (x1 + 90.0, ribbon_y),
            modifiers: Modifiers::default(),
        })
        .unwrap();
    session.update_snapshot().unwrap();
    assert_ne!(session.work_range(), Some(range(1500, 4000)));

    // Drag WorkRangeBody live at 0 B steady state.
    let (bx0, bx1) = session.snapshot().work_range_x_px.unwrap();
    let mid_x = bx0.midpoint(bx1);
    session
        .dispatch_input(TimelineInput::PointerMove {
            pointer_px: (mid_x, ribbon_y),
            modifiers: Modifiers::default(),
        })
        .unwrap();
    session.update_snapshot().unwrap();
    assert_eq!(
        session.snapshot().interaction.hovered,
        Some(HoverTarget::WorkRangeBody)
    );
    session
        .dispatch_input(TimelineInput::PointerDown {
            button: PointerButton::Primary,
            pointer_px: (mid_x, ribbon_y),
            modifiers: Modifiers::default(),
        })
        .unwrap();
    drag_step(&mut session, &mut r, &mut list, mid_x + 12.0);
    drag_step(&mut session, &mut r, &mut list, mid_x + 24.0);
    let body_stats = allocation_counter::measure(|| {
        for i in 0..16 {
            drag_step(
                &mut session,
                &mut r,
                &mut list,
                mid_x + 24.0 + (i as f32) * 2.0,
            );
        }
    });
    assert_eq!(
        (body_stats.count_total, body_stats.bytes_total),
        (0, 0),
        "live WorkRangeBody drag + render must allocate 0 B"
    );
    session
        .dispatch_input(TimelineInput::PointerUp {
            button: PointerButton::Primary,
            pointer_px: (mid_x + 56.0, ribbon_y),
            modifiers: Modifiers::default(),
        })
        .unwrap();
}

#[test]
fn v08_dense_graph_spatial_index_hover_parity_and_zero_alloc() {
    use fret_dopesheet::DopesheetSession;

    let mut doc = dopesheet::model::TimelineDoc::new(DocId(805));
    let step_ms = 100;
    for lane in 0..20 {
        let mut curve = CurveTrack::default();
        for i in 0..80 {
            let t = ms(i * step_ms + (lane * 17) % step_ms);
            let phase = (i as f64) * 0.25 + (lane as f64) * 0.4;
            let val = ((lane as f64) - 9.5) * 0.12 + 0.18 * phase.sin();
            curve
                .insert_key(CurveKey::new(
                    t,
                    val,
                    KeyTangent {
                        interpolation: Interpolation::CubicBezier,
                        tangent_mode: TangentMode::Free,
                        in_dt: -(ms(35).0 as f64),
                        out_dt: ms(35).0 as f64,
                        in_dv: -0.04,
                        out_dv: 0.04,
                        ..Default::default()
                    },
                ))
                .unwrap();
        }
        doc.add_track(None, TrackKind::Curve(curve)).unwrap();
    }
    let vp = Viewport2D {
        mode: GRAPH,
        canvas_px: (W as f32, H as f32),
        time_spanned: ms(8000).0 as f64,
        value_min: -1.6,
        value_max: 1.6,
        ..Viewport2D::default()
    };
    let mut session = DopesheetSession::from_doc(doc, vp).unwrap();
    session.rebuild_snapshot().unwrap();
    assert_eq!(session.snapshot().graph_keys.len(), 1600);

    // Collect sample points on keys, slight offsets, and a regular canvas grid.
    let mut probes: Vec<(f32, f32)> = session
        .snapshot()
        .graph_keys
        .iter()
        .step_by(37)
        .map(|k| (k.position_px[0], k.position_px[1]))
        .collect();
    for gx in 0..10 {
        for gy in 0..8 {
            probes.push((50.0 + gx as f32 * 95.0, 50.0 + gy as f32 * 65.0));
        }
    }
    assert!(probes.len() >= 120);

    // Bit-for-bit parity between GraphSpatialIndex hit_test_point and hit_test_point_brute_force.
    for &pt in &probes {
        let fast = session.hit_test_point(pt).unwrap();
        let brute = session.hit_test_point_brute_force(pt).unwrap();
        assert_eq!(fast, brute, "spatial index parity mismatch at {pt:?}");
    }

    let mut r = DopesheetRenderer::default();
    let mut list = DrawList::new();
    let mut hover = |pt: (f32, f32)| {
        session
            .dispatch_input(TimelineInput::PointerMove {
                pointer_px: pt,
                modifiers: Modifiers::default(),
            })
            .unwrap();
        session.update_snapshot().unwrap();
        list.clear();
        r.render_snapshot(
            session.snapshot(),
            session.doc(),
            session.viewport(),
            PANE,
            1.0,
            &mut list,
        );
    };
    hover(probes[0]);
    hover(probes[1]);

    let stats = allocation_counter::measure(|| {
        for &pt in probes.iter().take(32) {
            hover(pt);
        }
    });
    assert_eq!(
        (stats.count_total, stats.bytes_total),
        (0, 0),
        "dense Graph Editor spatial-index hover + render must allocate 0 B"
    );
}
