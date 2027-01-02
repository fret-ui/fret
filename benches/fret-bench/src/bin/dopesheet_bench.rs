//! Paired stock and canvas-material rendering of a multi-channel animation timeline.
//! `--capture-dir <path>` writes matched offscreen frames outside the timed loop.
#![forbid(unsafe_code)]

use fret_bench::{
    Report,
    fret_support::{FrameOutput, offscreen::Offscreen},
    print_reports,
    profile::{ChromeTraceRecorder, FrameTimeline, measure_frame, profile_with},
    quantile, samples_or, wanted, warmup,
};
use fret_canvas::{
    CANVAS_CURVE_MATERIAL, CANVAS_SEGMENT_MATERIAL, CURVE_SDF_SHADER_WGSL, CanvasMaterials,
    SEGMENT_SDF_SHADER_WGSL, SdfCurveInstance,
};
use fret_dopesheet::{
    DopesheetGpuConfig, DopesheetRenderer, DopesheetSession, DopesheetStyle,
    dopesheet::{
        DocId, FLICKS_PER_SECOND, Tick,
        curve::{CurveModifier, Interpolation, KeyTangent, TangentMode, WaveBlend, WaveShape},
        model::{CurveKey, CurveTrack, TimelineDoc, TrackKind},
        view::{ViewMode, Viewport2D, VisibleCurveSegment, YAxisMode},
    },
};
use fret_render::{Color, DrawCmd, Rect, StrokeLineCap};
use serde::Serialize;
use serde_json::json;
use std::{
    env,
    path::{Path, PathBuf},
    time::Instant,
};

const PANE: Rect = Rect::new(0., 0., 1280., 720.);
const SCALE: f32 = 2.;
const SIZE: [u32; 2] = [(PANE.width * SCALE) as u32, (PANE.height * SCALE) as u32];
const RICH: usize = 48;

fn tick(seconds: f64) -> Tick {
    Tick((seconds * FLICKS_PER_SECOND as f64).round() as i64)
}

// A 14-second take. Stagger the rig channels so controls do not form vertical
// stacks. The two sampled channels stay above two spans per pixel at every zoom.
fn document() -> TimelineDoc {
    let mut doc = TimelineDoc::new(DocId(1));
    for channel in 0..RICH + 6 {
        let mut curve = CurveTrack::default();
        let lane = channel as f64;
        let rate = match channel {
            0..RICH => 10,
            48 | 49 => 512,
            _ => 4,
        };
        for i in 0..=14 * rate {
            let t = (i as f64 + (lane * 0.381966).fract()) / rate as f64;
            let phase = t * (2.0 + lane % 7.0 * 0.4) + lane;
            let (value, interpolation) = match channel {
                0..RICH => (
                    (lane - 23.5) * 0.039 + 0.085 * phase.sin() + 0.035 * (2.7 * phase).cos(),
                    Interpolation::CubicBezier,
                ),
                // A two-second square-wave burst gives many adjacent M4 bins
                // identical extrema without flattening the rest of the signal.
                48 if (4.0..6.0).contains(&t) => (
                    -1.38 + if i % 4 < 2 { 0.055 } else { -0.055 },
                    Interpolation::Linear,
                ),
                48 | 49 => (
                    -1.38 + 0.17 * (lane - 48.) + 0.055 * (t * 660.).sin() + 0.019 * phase.cos(),
                    Interpolation::Linear,
                ),
                50 | 51 => (
                    1.18 + 0.17 * (lane - 50.) + 0.042 * phase.sin(),
                    Interpolation::CubicBezier,
                ),
                52 => (0.22 * (t * 1.6).cos(), Interpolation::Linear),
                _ => (
                    0.55 + 0.09 * (phase.sin() * 2.).round(),
                    Interpolation::Constant,
                ),
            };
            let dt = tick(0.35 / rate as f64).0 as f64;
            let dv = 0.042 * (phase * 1.7).cos();
            curve
                .insert_key(CurveKey::new(
                    tick(t),
                    value,
                    KeyTangent {
                        interpolation,
                        tangent_mode: TangentMode::Free,
                        in_dt: -dt,
                        out_dt: dt,
                        in_dv: -dv,
                        out_dv: dv,
                        ..Default::default()
                    },
                ))
                .unwrap();
        }
        if matches!(channel, 50 | 51) {
            curve
                .add_modifier(CurveModifier::Wave {
                    shape: WaveShape::Sine,
                    blend: WaveBlend::Additive,
                    period_ticks: tick(0.42).0 as f64,
                    amplitude: 0.028,
                    phase: 0.,
                    offset: 0.,
                    range: None,
                })
                .unwrap();
        }
        doc.add_track(None, TrackKind::Curve(curve)).unwrap();
    }
    doc
}

fn viewport(i: usize) -> Viewport2D {
    let phase = i as f64 * std::f64::consts::TAU / 64.;
    Viewport2D {
        dense_curve_output: fret_dopesheet::dopesheet::DenseCurveOutput::Envelope,
        mode: ViewMode::Split {
            split_ratio: 0.22,
            y_mode: YAxisMode::Raw,
        },
        canvas_px: (PANE.width, PANE.height),
        time_min: tick(1.5 + phase.sin()).into(),
        time_spanned: tick(10. + phase.cos()).0 as f64,
        ..Default::default()
    }
}

struct Scene {
    session: DopesheetSession,
    renderer: DopesheetRenderer,
    output: FrameOutput,
}

impl Scene {
    fn new(materials: CanvasMaterials) -> Self {
        let mut renderer = DopesheetRenderer::default();
        renderer.gpu = DopesheetGpuConfig::default()
            .with_materials(materials)
            .with_scale_factor(SCALE);
        let mut session = DopesheetSession::from_doc(document(), viewport(0)).unwrap();
        session.set_playhead(tick(5.));
        session.rebuild_snapshot().unwrap();
        let mut scene = Self {
            session,
            renderer,
            output: FrameOutput::default(),
        };
        scene.paint();
        scene
    }

    fn update(&mut self, scrub: bool, i: usize) {
        if scrub {
            self.session.set_playhead(tick(2. + (i % 240) as f64 / 24.));
            let (updated, _) = self.session.update_snapshot().unwrap();
            assert_eq!(
                updated,
                fret_dopesheet::dopesheet::view::UpdatedLayers {
                    playhead: true,
                    ..Default::default()
                }
            );
        } else {
            self.session.set_viewport(viewport(i + 1)).unwrap();
            self.session.rebuild_snapshot().unwrap();
        }
    }

    fn paint(&mut self) {
        self.output.list.clear();
        let p = self.session.active_projection();
        self.renderer.render_snapshot(
            p.snapshot,
            p.doc,
            p.viewport,
            PANE,
            1.,
            &mut self.output.list,
        );
    }

    // Inspect one complete frame outside the sampling window. Match both bounds
    // to the same stroke, AA fringe and graph clip in physical pixels.
    fn observe(&self) -> Geometry {
        let snapshot = self.session.snapshot();
        let style = self.renderer.style;
        let (top, bottom) = self.session.viewport().pane_y_ranges().graph.unwrap();
        let clip = Rect::new(0., top, PANE.width, bottom - top);
        let area = |bounds: Rect| {
            bounds
                .intersection(clip)
                .map_or(0., |r| f64::from(r.width * r.height * SCALE * SCALE))
        };
        let mut counts = Geometry {
            m4_spans: snapshot.m4_spans.len(),
            coalesced_columns: snapshot
                .m4_spans
                .iter()
                .map(|span| ((span.x1 - span.x0) as usize).saturating_sub(1))
                .sum(),
            ..Default::default()
        };
        assert!(snapshot.m4_strips.is_empty() && snapshot.m4_points.is_empty());
        for (i, &segment) in snapshot.curve_segments.iter().enumerate() {
            match segment {
                VisibleCurveSegment::CubicBezier { p0, p1, p2, p3, .. } => {
                    counts.cubic += 1;
                    let points = [p0, p1, p2, p3];
                    let selected = snapshot.interaction.is_curve_segment_selected(i);
                    let width = style.curve_width * if selected { 1.35 } else { 1. };
                    let ends = segment.endpoints();
                    let cap = if ends.start.is_authored_cap() && ends.end.is_authored_cap() {
                        StrokeLineCap::Round
                    } else {
                        StrokeLineCap::Butt
                    };
                    let curve = SdfCurveInstance::new(points, width, cap, Color::WHITE).unwrap();
                    counts.tight_px += area(curve.bounds(SCALE).unwrap());
                    let pad = (width * 0.5).max(0.5 / SCALE) + 2. / SCALE;
                    let extent = |axis: usize| {
                        let coords = points.map(|p| p[axis]);
                        let lo = coords.into_iter().fold(f32::INFINITY, f32::min) - pad;
                        let hi = coords.into_iter().fold(f32::NEG_INFINITY, f32::max) + pad;
                        (lo, hi - lo)
                    };
                    let (x, w) = extent(0);
                    let (y, h) = extent(1);
                    counts.hull_px += area(Rect::new(x, y, w, h));
                }
                VisibleCurveSegment::Line { .. } => counts.line += 1,
                VisibleCurveSegment::Step { .. } => counts.step += 1,
                VisibleCurveSegment::Polyline { track_id, .. } => {
                    counts.polyline += 1;
                    if !self
                        .session
                        .doc()
                        .curve_track(track_id)
                        .unwrap()
                        .modifiers()
                        .is_empty()
                    {
                        counts.modified_polylines += 1;
                    }
                }
            }
        }
        for cmd in self.output.list.commands() {
            counts.commands += 1;
            match cmd {
                DrawCmd::CustomMaterial { material, .. } => {
                    counts.custom_materials += 1;
                    if Some(*material) == self.renderer.gpu.materials.curve {
                        counts.curve_instances += 1;
                    }
                }
                DrawCmd::SdfQuad { fill, .. } if *fill == style.modifier_fill => {
                    counts.envelope_quads += 1;
                }
                DrawCmd::PushTransform(_) => counts.transforms += 1,
                _ => (),
            }
        }
        assert!(
            counts.cubic >= RICH * 80 && counts.line > 0 && counts.step > 0,
            "{counts:?}"
        );
        assert!(
            counts.modified_polylines >= 2
                && counts.m4_spans >= 2
                && counts.envelope_quads >= counts.m4_spans
                && counts.coalesced_columns > 0,
            "{counts:?}"
        );
        assert!(counts.tight_px > 0. && counts.tight_px < counts.hull_px);
        if self.renderer.gpu.materials.is_empty() {
            assert_eq!(counts.custom_materials, 0);
        } else {
            assert_eq!(counts.curve_instances, counts.cubic);
            assert!(counts.custom_materials > counts.cubic);
            assert_eq!(counts.transforms, 1);
        }
        counts
    }
}

#[derive(Default, Debug, Serialize)]
struct Geometry {
    cubic: usize,
    line: usize,
    step: usize,
    polyline: usize,
    modified_polylines: usize,
    m4_spans: usize,
    envelope_quads: usize,
    coalesced_columns: usize,
    curve_instances: usize,
    commands: usize,
    custom_materials: usize,
    transforms: usize,
    tight_px: f64,
    hull_px: f64,
}

fn capture(gpu: &mut Offscreen, scene: &mut Scene, dir: &Path, id: &str) {
    for (name, style) in [
        ("dark", DopesheetStyle::dark()),
        ("light", DopesheetStyle::light()),
        ("high-contrast", DopesheetStyle::high_contrast_dark()),
    ] {
        scene.renderer.style = style;
        scene.paint();
        gpu.render(&scene.output);
        gpu.capture(dir, &format!("{id}.{name}"));
    }
}

fn run(
    gpu: &mut Offscreen,
    trace: &mut ChromeTraceRecorder,
    id: &'static str,
    scrub: bool,
    materials: CanvasMaterials,
    dir: Option<&Path>,
) -> Report {
    let mut scene = Scene::new(materials);
    let warm = warmup();
    let count = samples_or(64);
    let mut encode = Vec::with_capacity(count);
    let mut wait = Vec::with_capacity(count);
    let report = profile_with(id, warm, count, None, trace, |i| {
        let mut timings = (0., 0.);
        let measured = measure_frame(|| {
            let start = Instant::now();
            let mut projected = start;
            let alloc = allocation_counter::measure(|| {
                scene.update(scrub, i);
                projected = Instant::now();
                scene.paint();
            });
            let painted = Instant::now();
            let (metrics, prepared, submitted, completed) =
                gpu.render_with_submission(&scene.output);
            timings = (
                (submitted - prepared).as_secs_f64() * 1000.,
                (completed - submitted).as_secs_f64() * 1000.,
            );
            (
                metrics,
                FrameTimeline {
                    setup: None,
                    input: start..projected,
                    controls: projected..projected,
                    vm_flush: projected..projected,
                    layout_text: projected..projected,
                    paint_extract: projected..painted,
                    wgpu_prepare: painted..prepared,
                    wgpu_render: prepared..completed,
                },
                alloc.bytes_total,
            )
        });
        if i >= warm {
            encode.push(timings.0);
            wait.push(timings.1);
        }
        measured
    });
    let profile = report.profile().unwrap();
    if scrub {
        assert_eq!(
            profile.cpu_max_allocated_bytes, 0,
            "{id}: warmed projection and retained replay"
        );
    }
    let geometry = scene.observe();
    let stats = profile.gpu_metrics;
    assert_eq!(stats.custom_materials == 0, materials.is_empty());
    let stages = &profile.stage_breakdown;
    let submit_ms = quantile(&mut encode, 500).unwrap();
    let wait_ms = quantile(&mut wait, 500).unwrap();
    eprintln!(
        "{id:<36} {:>8.3} {:>8.3} {:>8.3} {:>8.3} {:>8.3} {:>8.3} {:>6} {:>8} {:>8} {:>8}",
        stages.input.p50_ms,
        stages.paint_extract.p50_ms,
        stages.wgpu_prepare.p50_ms,
        submit_ms,
        wait_ms,
        stages.total.p50_ms,
        stats.draw_calls,
        geometry.commands,
        geometry.custom_materials,
        profile.cpu_max_allocated_bytes
    );
    eprintln!("  Last frame {geometry:?}");
    if let Some(dir) = dir {
        capture(gpu, &mut scene, dir, id);
    }
    report.with_details(json!({
        "gpu": gpu.receipt(),
        "logical_size": [PANE.width,PANE.height],
        "physical_size": SIZE,
        "dpr": SCALE,
        "last_frame": geometry,
        "input_stage":"session update and snapshot projection",
        "paint_stage":if scrub {"cached layer replay including payload copy"} else {"layer rebuild and draw list extraction"},
        "encode_submit_ms":{"p50":submit_ms,"p95":quantile(&mut encode,950)},
        "wait_and_recall_ms":{"p50":wait_ms,"p95":quantile(&mut wait,950)},
    }))
}

fn main() {
    let mut args = env::args_os().skip(1);
    let mut dir = None;
    while let Some(arg) = args.next() {
        assert_eq!(
            arg, "--capture-dir",
            "usage: dopesheet-bench [--capture-dir <path>]"
        );
        let path = PathBuf::from(args.next().expect("missing capture directory"));
        std::fs::create_dir_all(&path).expect("create capture directory");
        dir = Some(path);
    }
    let mut gpu = Offscreen::new(SIZE, false)
        .expect("offscreen wgpu adapter")
        .with_scale_factor(SCALE);
    let materials = CanvasMaterials::default()
        .with_curve(
            gpu.register_quad_material(CANVAS_CURVE_MATERIAL, CURVE_SDF_SHADER_WGSL)
                .expect("canvas curve"),
        )
        .with_segment(
            gpu.register_quad_material(CANVAS_SEGMENT_MATERIAL, SEGMENT_SDF_SHADER_WGSL)
                .expect("canvas segment"),
        );
    let mut trace = ChromeTraceRecorder::from_env();
    let mut reports = Vec::new();
    eprintln!(
        "Host p50 ms (paint includes payload copy), max draws and CPU bytes, last-frame commands and materials"
    );
    eprintln!(
        "{:<36}  project    paint  prepare   submit     wait    total  draws     cmds      mat    bytes",
        "Case"
    );
    for (case, scrub, ids) in [
        (
            "DopesheetDenseCurves",
            false,
            ["DopesheetDenseCurves.stock", "DopesheetDenseCurves.gpu"],
        ),
        (
            "DopesheetScrubReplay",
            true,
            ["DopesheetScrubReplay.stock", "DopesheetScrubReplay.gpu"],
        ),
    ] {
        for (id, materials) in ids.into_iter().zip([CanvasMaterials::default(), materials]) {
            if wanted(case) || wanted(id) {
                reports.push(run(
                    &mut gpu,
                    &mut trace,
                    id,
                    scrub,
                    materials,
                    dir.as_deref(),
                ));
            }
        }
    }
    assert!(!reports.is_empty(), "unknown FRET_BENCH_WORKLOAD");
    trace.write().expect("write Chrome trace");
    print_reports("dopesheet-bench", &reports);
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_render::MaterialId;

    #[test]
    fn paired_projections_are_dense_and_scrub_replays_do_not_allocate() {
        let mut stock = Scene::new(CanvasMaterials::default());
        let mut gpu = Scene::new(
            CanvasMaterials::default()
                .with_curve(MaterialId(1))
                .with_segment(MaterialId(2)),
        );
        for scene in [&mut stock, &mut gpu] {
            let alloc = allocation_counter::measure(|| {
                for i in 0..16 {
                    scene.update(true, i);
                    scene.paint();
                }
            });
            assert_eq!(alloc.bytes_total, 0);
        }
        for i in [0, 15, 31, 47, 63] {
            for scene in [&mut stock, &mut gpu] {
                scene.update(false, i);
                scene.paint();
            }
            let a = stock.observe();
            let b = gpu.observe();
            eprintln!("{a:?}\n{b:?}");
            assert_eq!(
                stock.session.snapshot().curve_segments,
                gpu.session.snapshot().curve_segments
            );
            assert_eq!(
                stock.session.snapshot().m4_spans,
                gpu.session.snapshot().m4_spans
            );
            assert_eq!(
                stock.session.snapshot().polyline_points,
                gpu.session.snapshot().polyline_points
            );
            assert_eq!(a.envelope_quads, b.envelope_quads);
            assert!(a.commands > b.commands);
        }
    }
}
