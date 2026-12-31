//! Host wall-clock stage measurements. Aggregation and tracing run outside the timed closure.
use crate::{FramePacer, Gpu, Measurement, Outcome, Report, measure_interval, sample_with};
use fret_render::BatchBreakReason;
use fret_wgpu::FrameStats;
use serde::Serialize;
use std::{
    fs::File,
    io::{self, BufWriter, Write},
    ops::Range,
    path::PathBuf,
    time::Instant,
};

/// Thread-local totals. Nested counters also contribute to the enclosing frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct StageAllocations {
    pub count: u64,
    pub bytes: u64,
}

impl StageAllocations {
    pub fn measure<T>(&mut self, work: impl FnOnce() -> T) -> T {
        let mut result = None;
        let info = allocation_counter::measure(|| result = Some(work()));
        self.count += info.count_total;
        self.bytes += info.bytes_total;
        result.unwrap()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FrameAllocations {
    pub setup: StageAllocations,
    pub input: StageAllocations,
    pub controls: StageAllocations,
    pub vm_flush: StageAllocations,
    pub layout_text: StageAllocations,
    pub paint_extract: StageAllocations,
    pub wgpu_prepare: StageAllocations,
    pub wgpu_render: StageAllocations,
}

impl FrameAllocations {
    pub fn cpu_bytes(&self) -> u64 {
        self.setup.bytes
            + self.input.bytes
            + self.controls.bytes
            + self.vm_flush.bytes
            + self.layout_text.bytes
            + self.paint_extract.bytes
    }

    fn summarize(frames: &[Self]) -> serde_json::Value {
        let mut scratch = Vec::with_capacity(frames.len());
        let mut ranks = |stage: fn(&Self) -> StageAllocations| {
            let mut totals = |field: fn(StageAllocations) -> u64| {
                scratch.clear();
                scratch.extend(frames.iter().map(stage).map(field));
                scratch.sort_unstable();
                (scratch[(frames.len() - 1) / 2], scratch[frames.len() - 1])
            };
            let (median_count, max_count) = totals(|a| a.count);
            let (median_bytes, max_bytes) = totals(|a| a.bytes);
            serde_json::json!({
                "median": StageAllocations { count: median_count, bytes: median_bytes },
                "max": StageAllocations { count: max_count, bytes: max_bytes },
            })
        };
        serde_json::json!({
            "setup": ranks(|f| f.setup),
            "input": ranks(|f| f.input), "controls": ranks(|f| f.controls),
            "vm_flush": ranks(|f| f.vm_flush), "layout_text": ranks(|f| f.layout_text),
            "paint_extract": ranks(|f| f.paint_extract), "wgpu_prepare": ranks(|f| f.wgpu_prepare),
            "wgpu_render": ranks(|f| f.wgpu_render),
        })
    }
}

/// Clock readings shared by the statistics and the trace. Adjacent stages may share
/// a boundary. Gaps (e.g. ending the CPU allocation counter) stay unassigned.
#[derive(Debug)]
pub struct FrameTimeline {
    pub setup: Option<Range<Instant>>,
    pub input: Range<Instant>,
    pub controls: Range<Instant>,
    pub vm_flush: Range<Instant>,
    pub layout_text: Range<Instant>,
    pub paint_extract: Range<Instant>,
    pub wgpu_prepare: Range<Instant>,
    pub wgpu_render: Range<Instant>,
}

fn milliseconds(interval: &Range<Instant>) -> f64 {
    (interval.end - interval.start).as_secs_f64() * 1000.0
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct StageTimings {
    pub setup_ms: f64,
    pub input_ms: f64,
    pub controls_ms: f64,
    pub vm_flush_ms: f64,
    pub layout_text_ms: f64,
    pub paint_extract_ms: f64,
    pub wgpu_prepare_ms: f64,
    pub wgpu_render_ms: f64,
    pub total_ms: f64,
    pub allocations: u64,
    pub allocated_bytes: u64,
    pub cpu_allocated_bytes: u64,
}
#[derive(Clone, Copy, Debug, Serialize)]
pub struct StageQuantiles {
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
}
#[derive(Debug, Serialize)]
pub struct StageBreakdown {
    pub setup: StageQuantiles,
    pub input: StageQuantiles,
    pub controls: StageQuantiles,
    pub vm_flush: StageQuantiles,
    pub layout_text: StageQuantiles,
    pub paint_extract: StageQuantiles,
    pub wgpu_prepare: StageQuantiles,
    pub wgpu_render: StageQuantiles,
    pub total: StageQuantiles,
    pub cpu_through_extract: StageQuantiles,
    pub cpu_through_prepare: StageQuantiles,
}
impl StageBreakdown {
    /// Nearest ranks over measured frames. Sum correlated stages before ranking.
    pub fn summarize(frames: &[StageTimings]) -> Self {
        assert!(!frames.is_empty());
        let mut scratch = Vec::with_capacity(frames.len());
        let mut stats = |field: fn(&StageTimings) -> f64| {
            scratch.clear();
            scratch.extend(frames.iter().map(field));
            scratch.sort_unstable_by(f64::total_cmp);
            let at = |p: usize| scratch[(frames.len() * p).div_ceil(100) - 1];
            StageQuantiles {
                p50_ms: at(50),
                p95_ms: at(95),
                p99_ms: at(99),
                max_ms: at(100),
            }
        };
        Self {
            setup: stats(|f| f.setup_ms),
            input: stats(|f| f.input_ms),
            controls: stats(|f| f.controls_ms),
            vm_flush: stats(|f| f.vm_flush_ms),
            layout_text: stats(|f| f.layout_text_ms),
            paint_extract: stats(|f| f.paint_extract_ms),
            wgpu_prepare: stats(|f| f.wgpu_prepare_ms),
            wgpu_render: stats(|f| f.wgpu_render_ms),
            total: stats(|f| f.total_ms),
            cpu_through_extract: stats(|f| f.total_ms - f.wgpu_render_ms - f.wgpu_prepare_ms),
            cpu_through_prepare: stats(|f| f.total_ms - f.wgpu_render_ms),
        }
    }
}
// Keep conversion and independent counter maxima in lockstep.
macro_rules! metrics {
    ($($name:ident: $ty:ty),+ ; $($reason:ident => $variant:ident),+) => {
        #[derive(Clone, Copy, Debug, Default, Serialize)]
        pub struct BatchBreaks { $(pub $reason: u32,)+ }
        #[derive(Clone, Copy, Debug, Default, Serialize)]
        pub struct GpuMetrics { $(pub $name: $ty,)+ pub batch_breaks: BatchBreaks }
        impl From<FrameStats> for GpuMetrics {
            fn from(s: FrameStats) -> Self {
                Self { $($name: s.$name,)+ batch_breaks: BatchBreaks {
                    $($reason: s.batch_breaks.count(BatchBreakReason::$variant),)+
                }}
            }
        }
        impl GpuMetrics {
            fn accumulate(&mut self, other: Self) {
                $(self.$name = self.$name.max(other.$name);)+
                $(self.batch_breaks.$reason = self.batch_breaks.$reason.max(other.batch_breaks.$reason);)+
            }
        }
    }
}
metrics! {
    quad_instances: u32,
    sprite_instances: u32,
    glyph_instances: u32,
    external_textures: u32,
    custom_materials: u32,
    clip_changes: u32,
    draw_calls: u32,
    instance_upload_bytes: u64,
    viewport_pixels: u64,
    estimated_shaded_pixels: u64,
    estimated_overdraw_thousandths: u32,
    pass_pixel_traffic: u64,
    atlas_rasterizations: u32,
    atlas_upload_bytes: u64,
    atlas_uploads: u32,
    layer_pass_count: u32,
    filter_pass_count: u32,
    backdrop_copy_bytes: u64,
    peak_offscreen_attachment_bytes: u64,
    layer_attachment_bytes: u64,
    backdrop_attachment_bytes: u64,
    peak_vram_estimate_bytes: u64,
    glyph_evictions: u32,
    reclaimed_tiles: u32,
    atlas_pages: usize,
    atlas_bytes: u64,
    deferred_glyph_rasters: u32;
    pipeline_kind => PipelineKind, texture_or_atlas_page => TextureOrAtlasPage,
    overlap_order => OverlapOrder, transform_change => TransformChange,
    barrier => Barrier, hardware_scissor => HardwareScissor
}
#[derive(Debug, Serialize)]
struct Event {
    name: &'static str,
    cat: &'static str,
    ph: &'static str,
    pid: u32,
    tid: u32,
    ts: f64,
    dur: f64,
    args: FrameIndex,
}
#[derive(Debug, Clone, Copy, Serialize)]
struct FrameIndex {
    frame_index: usize,
    frame_start_us: f64,
    frame_end_us: f64,
}
#[derive(Debug, Default)]
pub struct ChromeTraceRecorder {
    path: Option<PathBuf>,
    origin: Option<Instant>,
    events: Vec<Event>,
}
impl ChromeTraceRecorder {
    pub fn from_env() -> Self {
        Self {
            path: std::env::var_os("FRET_BENCH_TRACE_PATH")
                .filter(|p| !p.is_empty())
                .map(Into::into),
            ..Self::default()
        }
    }
    pub fn record(
        &mut self,
        scenario: &'static str,
        frame_index: usize,
        stage_name: &'static str,
        start_us: f64,
        dur_us: f64,
    ) {
        let args = FrameIndex {
            frame_index,
            frame_start_us: start_us,
            frame_end_us: start_us + dur_us.max(0.),
        };
        self.push(scenario, args, stage_name, start_us, dur_us);
    }
    fn push(
        &mut self,
        scenario: &'static str,
        args: FrameIndex,
        stage_name: &'static str,
        start_us: f64,
        dur_us: f64,
    ) {
        if self.path.is_some() {
            self.events.push(Event {
                name: stage_name,
                cat: scenario,
                ph: "X",
                pid: 1,
                tid: 1,
                ts: start_us,
                dur: dur_us.max(0.),
                args,
            });
        }
    }
    fn frame(
        &mut self,
        id: &'static str,
        index: usize,
        bounds: &Range<Instant>,
        f: &FrameTimeline,
    ) {
        if self.path.is_none() {
            return;
        }
        let origin = *self.origin.get_or_insert(bounds.start);
        let us = |stamp: Instant| (stamp - origin).as_nanos() as f64 / 1000.;
        let args = FrameIndex {
            frame_index: index,
            frame_start_us: us(bounds.start),
            frame_end_us: us(bounds.end),
        };
        let mut previous = bounds.start;
        for (name, span) in [
            ("setup", f.setup.as_ref()),
            ("input", Some(&f.input)),
            ("controls", Some(&f.controls)),
            ("vm_flush", Some(&f.vm_flush)),
            ("layout_text", Some(&f.layout_text)),
            ("paint_extract", Some(&f.paint_extract)),
            ("wgpu_prepare", Some(&f.wgpu_prepare)),
            ("wgpu_render", Some(&f.wgpu_render)),
        ] {
            let Some(span) = span else { continue };
            assert!(
                previous <= span.start && span.start <= span.end && span.end <= bounds.end,
                "invalid {id} frame {index} stage {name}"
            );
            previous = span.end;
            let start = us(span.start);
            let end = us(span.end);
            // Avoid expanding a stage by one floating-point step at a shared boundary.
            let mut duration = end - start;
            if start + duration > end {
                duration = duration.next_down();
            }
            self.push(id, args, name, start, duration);
        }
    }
    fn encode(&self, out: impl Write) -> io::Result<()> {
        #[derive(Serialize)]
        struct Trace<'a> {
            #[serde(rename = "traceEvents")]
            events: &'a [Event],
        }
        serde_json::to_writer(
            out,
            &Trace {
                events: &self.events,
            },
        )
        .map_err(io::Error::other)
    }
    pub fn write(&self) -> io::Result<()> {
        if let Some(path) = &self.path {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let mut out = BufWriter::new(File::create(path)?);
            self.encode(&mut out)?;
            out.flush()?;
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct Profile {
    pub stage_breakdown: StageBreakdown,
    pub gpu_metrics: GpuMetrics,
    pub allocations: u64,
    pub allocated_bytes: u64,
    pub cpu_max_allocated_bytes: u64,
    pub zero_allocation_frames: usize,
    pub pacing: Option<serde_json::Value>,
}

#[derive(Debug)]
pub struct ProfiledFrame {
    measurement: Measurement,
    bounds: Range<Instant>,
    timeline: FrameTimeline,
    gpu: GpuMetrics,
    cpu_allocated_bytes: u64,
    stages: Option<FrameAllocations>,
    direction: Option<&'static str>,
}

/// Keep fixture validation outside the measured interval and allocation counter.
pub fn measure_frame(frame: impl FnOnce() -> (GpuMetrics, FrameTimeline, u64)) -> ProfiledFrame {
    let mut result = None;
    let (measurement, bounds) = measure_interval(|| {
        let (gpu, timeline, cpu_bytes) = frame();
        result = Some((gpu, timeline, cpu_bytes));
        Some(Gpu {
            draw_calls: gpu.draw_calls,
            instance_upload_bytes: gpu.instance_upload_bytes,
            uploaded_bytes: gpu.instance_upload_bytes + gpu.atlas_upload_bytes,
        })
    });
    let (gpu, timeline, cpu_allocated_bytes) = result.unwrap();
    ProfiledFrame {
        measurement,
        bounds,
        timeline,
        gpu,
        cpu_allocated_bytes,
        stages: None,
        direction: None,
    }
}

/// Opt in without changing the clock-only profile used by other binaries.
pub fn measure_stages(
    direction: Option<&'static str>,
    frame: impl FnOnce(&mut FrameAllocations) -> (GpuMetrics, FrameTimeline),
) -> ProfiledFrame {
    let mut stages = FrameAllocations::default();
    let mut measured = measure_frame(|| {
        let (gpu, timeline) = frame(&mut stages);
        (gpu, timeline, stages.cpu_bytes())
    });
    measured.stages = Some(stages);
    measured.direction = direction;
    measured
}

pub fn profile_with(
    id: &'static str,
    warmup: usize,
    samples: usize,
    hz: Option<u32>,
    trace: &mut ChromeTraceRecorder,
    mut frame: impl FnMut(usize) -> ProfiledFrame,
) -> Report {
    let mut frames = Vec::with_capacity(samples);
    let mut allocations = Vec::with_capacity(samples);
    let mut directions = Vec::with_capacity(samples);
    let mut gpu_metrics = GpuMetrics::default();
    let mut pacer = hz.map(|hz| FramePacer::new_with_warmup(hz, warmup));
    let mut report = sample_with(
        id,
        "ABI v1 input through offscreen completion",
        warmup,
        samples,
        |i| {
            let deadline = pacer.as_mut().and_then(|p| p.start_frame(i));
            let ProfiledFrame {
                measurement: m,
                bounds,
                timeline: t,
                gpu,
                cpu_allocated_bytes,
                stages,
                direction,
            } = frame(i);
            if let Some(p) = &mut pacer {
                p.finish_at(deadline, bounds.end);
            }
            if let Some(index) = i.checked_sub(warmup) {
                frames.push(StageTimings {
                    setup_ms: t.setup.as_ref().map_or(0., milliseconds),
                    input_ms: milliseconds(&t.input),
                    controls_ms: milliseconds(&t.controls),
                    vm_flush_ms: milliseconds(&t.vm_flush),
                    layout_text_ms: milliseconds(&t.layout_text),
                    paint_extract_ms: milliseconds(&t.paint_extract),
                    wgpu_prepare_ms: milliseconds(&t.wgpu_prepare),
                    wgpu_render_ms: milliseconds(&t.wgpu_render),
                    total_ms: m.elapsed_ms(),
                    allocations: m.allocations,
                    allocated_bytes: m.bytes,
                    cpu_allocated_bytes,
                });
                if let Some(stages) = stages {
                    allocations.push(stages);
                    directions.push(direction);
                }
                gpu_metrics.accumulate(gpu);
                trace.frame(id, index, &bounds, &t);
            }
            m
        },
    );
    let Outcome::Measured(stats) = &report.result else {
        unreachable!()
    };
    if !allocations.is_empty() {
        assert_eq!(allocations.len(), frames.len());
        report.details["stage_allocations"] = FrameAllocations::summarize(&allocations);
        for &name in directions.iter().flatten() {
            if !report.details["directions"][name].is_null() {
                continue;
            }
            let (times, counts): (Vec<_>, Vec<_>) = frames
                .iter()
                .copied()
                .zip(allocations.iter().copied())
                .zip(&directions)
                .filter_map(|(sample, &label)| (label == Some(name)).then_some(sample))
                .unzip();
            report.details["directions"][name] = serde_json::json!({
                "samples": times.len(),
                "stage_breakdown": StageBreakdown::summarize(&times),
                "stage_allocations": FrameAllocations::summarize(&counts),
            });
        }
    }
    report.profile = Some(Box::new(Profile {
        stage_breakdown: StageBreakdown::summarize(&frames),
        gpu_metrics,
        allocations: stats.median_allocations,
        allocated_bytes: stats.median_allocated_bytes,
        cpu_max_allocated_bytes: frames.iter().map(|f| f.cpu_allocated_bytes).max().unwrap(),
        zero_allocation_frames: frames.iter().filter(|f| f.allocated_bytes == 0).count(),
        pacing: pacer.map(|p| p.receipt()),
    }));
    report
}
impl Report {
    /// Keep measured stage details when the workload adds its validation receipt.
    pub fn with_profile_details(self, details: serde_json::Value) -> Self {
        self.with_details(details)
    }

    pub fn profile(&self) -> Option<&Profile> {
        self.profile.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deadlines_and_percentiles_use_the_same_sample_window() {
        for warmup in [0, 1, 16, 17] {
            let mut trace = ChromeTraceRecorder::default();
            let report = profile_with("test", warmup, 3, Some(10000), &mut trace, |i| {
                // Synthetic completion makes every paced frame late, independent of OS scheduling.
                let start = Instant::now() + std::time::Duration::from_secs(60);
                let timeline = timeline(start);
                ProfiledFrame {
                    measurement: Measurement {
                        ms: i as f64,
                        gpu: None,
                        allocations: 0,
                        bytes: 0,
                    },
                    bounds: start..timeline.wgpu_render.end,
                    timeline,
                    gpu: GpuMetrics::default(),
                    cpu_allocated_bytes: 0,
                    stages: None,
                    direction: None,
                }
            });
            let profile = report.profile().unwrap();
            assert_eq!(profile.pacing.as_ref().unwrap()["missed_deadlines"], 3);
            assert_eq!(profile.stage_breakdown.total.p50_ms, (warmup + 1) as f64);
        }
    }

    #[test]
    fn setup_and_render_allocations_reconcile_with_the_frame() {
        let frame = measure_stages(None, |stages| {
            let start = Instant::now();
            stages.setup.measure(|| {
                std::hint::black_box(Box::new(1_u64));
            });
            stages.wgpu_prepare.measure(|| {
                std::hint::black_box(Box::new(1_u32));
            });
            (GpuMetrics::default(), timeline(start))
        });
        let stages = frame.stages.unwrap();
        assert_eq!(stages.setup, StageAllocations { count: 1, bytes: 8 });
        assert_eq!(frame.cpu_allocated_bytes, 8);
        assert_eq!(
            frame.measurement.bytes,
            stages.cpu_bytes() + stages.wgpu_prepare.bytes
        );
        assert_eq!(
            frame.measurement.allocations,
            stages.setup.count + stages.wgpu_prepare.count
        );
        let summary = FrameAllocations::summarize(&[stages]);
        assert_eq!(summary["setup"]["median"]["bytes"], 8);
        assert_eq!(summary["setup"]["max"]["count"], 1);
    }

    #[test]
    fn receipts_merge_explicit_keys_and_preserve_measurements_across_non_objects() {
        use serde_json::json;
        let report = Report::skip("test", "fixture").with_details(json!(42));
        assert_eq!(report.details, 42);
        let report = report
            .with_details(json!({
                "stage_allocations": {"setup": 1}, "directions": {"up": 2}, "verified": false
            }))
            .with_details(json!({"name": "scene"}))
            .with_profile_details(json!({"verified": true}))
            .with_profile_details(json!([1]))
            .with_details(json!(null));
        assert_eq!(
            report.details,
            json!({
                "stage_allocations": {"setup": 1}, "directions": {"up": 2},
                "name": "scene", "verified": true
            })
        );
    }

    #[test]
    fn stage_counters_nest_without_overhead_and_split_after_odd_warmup() {
        let mut stages = FrameAllocations::default();
        let empty = allocation_counter::measure(|| {
            stages.input.measure(|| ());
            stages.wgpu_prepare.measure(|| ());
        });
        assert_eq!((empty.count_total, empty.bytes_total), (0, 0));
        let mut trace = ChromeTraceRecorder::default();
        let report = profile_with("toggle", 1, 3, None, &mut trace, |i| {
            let frame = measure_stages(Some(["down", "up"][i % 2]), |stages| {
                let start = Instant::now();
                stages.vm_flush.measure(|| {
                    for _ in 0..[20, 1, 5, 3][i] {
                        std::hint::black_box(Box::new(1_u64));
                    }
                });
                stages.wgpu_render.measure(|| {
                    std::hint::black_box(Box::new(1_u32));
                });
                (GpuMetrics::default(), timeline(start))
            });
            let stages = frame.stages.unwrap();
            assert_eq!(frame.measurement.bytes, stages.cpu_bytes() + 4);
            assert_eq!(frame.measurement.allocations, stages.vm_flush.count + 1);
            frame
        })
        .with_profile_details(serde_json::json!({"verified": true}));
        let details = &report.details;
        assert_eq!(details["verified"], true);
        assert_eq!(
            details["stage_allocations"]["vm_flush"]["median"]["count"],
            3
        );
        assert_eq!(details["stage_allocations"]["vm_flush"]["max"]["bytes"], 40);
        let directions = &details["directions"];
        assert_eq!(directions["down"]["samples"], 1);
        assert_eq!(directions["up"]["samples"], 2);
        assert_eq!(
            directions["up"]["stage_allocations"]["vm_flush"]["median"]["bytes"],
            8
        );
        assert_eq!(
            directions["down"]["stage_allocations"]["vm_flush"]["max"]["bytes"],
            40
        );
    }
    #[test]
    fn nearest_ranks_exclude_warmup() {
        let origin = Instant::now();
        let mut trace = ChromeTraceRecorder {
            path: Some("trace.json".into()),
            ..Default::default()
        };
        let report = profile_with("test", 1, 100, None, &mut trace, |i| {
            let start = origin + std::time::Duration::from_secs(i as u64);
            let mut timeline = timeline(start);
            let duration = std::time::Duration::from_millis((101 - i) as u64);
            timeline.wgpu_render.end = timeline.wgpu_render.start + duration;
            let bounds = start..timeline.wgpu_render.end;
            ProfiledFrame {
                measurement: Measurement {
                    ms: milliseconds(&bounds),
                    gpu: None,
                    allocations: 0,
                    bytes: 0,
                },
                bounds,
                timeline,
                gpu: GpuMetrics::default(),
                cpu_allocated_bytes: 0,
                stages: None,
                direction: None,
            }
        });
        assert_eq!(trace.events.len(), 700);
        let q = report.profile().unwrap().stage_breakdown.wgpu_render;
        assert_eq!(
            [q.p50_ms, q.p95_ms, q.p99_ms, q.max_ms],
            [50., 95., 99., 100.]
        );
    }
    fn timeline(start: Instant) -> FrameTimeline {
        let us = |n| start + std::time::Duration::from_micros(n);
        FrameTimeline {
            setup: None,
            input: us(1)..us(3),
            controls: us(3)..us(4),
            vm_flush: us(5)..us(7),
            layout_text: us(7)..us(9),
            paint_extract: us(9)..us(11),
            wgpu_prepare: us(15)..us(16),
            wgpu_render: us(16)..us(18),
        }
    }
    #[test]
    fn trace_uses_actual_boundaries_including_gaps() {
        let mut trace = ChromeTraceRecorder {
            path: Some("trace.json".into()),
            ..Default::default()
        };
        let origin = Instant::now();
        for i in 0..2 {
            let start = origin + std::time::Duration::from_micros(i * 30);
            let bounds = start..start + std::time::Duration::from_micros(20);
            let mut t = timeline(start);
            if i == 0 {
                t.setup = Some(start..t.input.start);
            }
            trace.frame("test", i as usize, &bounds, &t);
        }
        let mut previous = 0.;
        assert_eq!(trace.events.len(), 15);
        for event in &trace.events {
            let frame_start_us = event.args.frame_index as f64 * 30.;
            let frame_end_us = frame_start_us + 20.;
            assert_eq!(event.args.frame_start_us, frame_start_us);
            assert_eq!(event.args.frame_end_us, frame_end_us);
            assert!(event.ts >= previous && event.ts >= frame_start_us);
            previous = event.ts + event.dur;
            assert!(event.dur >= 0. && previous <= frame_end_us);
            if event.name == "wgpu_prepare" {
                assert_eq!(event.ts, frame_start_us + 15.);
            }
        }
    }
    #[test]
    fn trace_is_optional_and_has_complete_events() {
        let mut t = ChromeTraceRecorder::default();
        t.record("ignored", 1, "a", 0., 1.);
        assert!(t.events.is_empty());
        t.path = Some("trace.json".into());
        t.record("quoted\"", 3, "layout", 4., -1.);
        let mut bytes = Vec::new();
        t.encode(&mut bytes).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let e = &v["traceEvents"][0];
        assert_eq!(e["ph"], "X");
        assert_eq!(e["args"]["frame_index"], 3);
        assert_eq!(e["dur"], 0.0);
    }
    #[test]
    fn gpu_receipt_keeps_boundaries_and_uploads() {
        let mut stats = FrameStats::default();
        stats.batch_breaks.record(BatchBreakReason::HardwareScissor);
        stats.atlas_upload_bytes = 42;
        let v = serde_json::to_value(GpuMetrics::from(stats)).unwrap();
        assert_eq!(v["atlas_upload_bytes"], 42);
        assert_eq!(v["batch_breaks"].as_object().unwrap().len(), 6);
        assert_eq!(v["batch_breaks"]["hardware_scissor"], 1);
    }
}
