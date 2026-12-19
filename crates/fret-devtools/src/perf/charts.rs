//! Allocation-free normalized geometry for profiler bindings. All intervals are half-open.

use super::{PerfHistory, TimingDevice, TimingSeries};
use crate::skin::{count, list, object};
use fret_data::UiValue;
use std::{num::NonZeroUsize, ops::Range, time::Duration};

/// A frame tooltip and its normalized column bounds. Missing timings leave a gap.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct FrameBar {
    pub frame: u64,
    pub duration: Duration,
    pub x: Range<f64>,
    pub height: f64,
}

/// A horizontal reference line, measured from the bottom of the chart.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct BudgetLine {
    pub budget: Duration,
    pub height: f64,
}

/// Borrows the recording ring, including late GPU updates, without materializing frame maps.
#[derive(Debug)]
pub struct FrameHistoryBarChart<'a> {
    history: &'a PerfHistory,
    series: TimingSeries,
    budgets: &'a [Duration],
    scale: Duration,
}

impl<'a> FrameHistoryBarChart<'a> {
    pub fn new(history: &'a PerfHistory, series: TimingSeries, budgets: &'a [Duration]) -> Self {
        let scale = history
            .frames
            .iter()
            .filter_map(|frame| frame.duration(series))
            .chain(budgets.iter().copied())
            .max()
            .unwrap_or_default()
            .max(Duration::from_nanos(1));
        Self {
            history,
            series,
            budgets,
            scale,
        }
    }

    pub fn scale(&self) -> Duration {
        self.scale
    }

    pub fn lines(&self) -> impl Iterator<Item = BudgetLine> + '_ {
        self.budgets.iter().copied().map(|budget| BudgetLine {
            budget,
            height: budget.as_secs_f64() / self.scale.as_secs_f64(),
        })
    }

    pub fn bars(&self) -> impl Iterator<Item = FrameBar> + '_ {
        (0..self.history.frames.len()).filter_map(|index| self.bar(index))
    }

    fn bar(&self, index: usize) -> Option<FrameBar> {
        let sample = self.history.frames.get(index)?;
        let duration = sample.duration(self.series)?;
        let count = self.history.frames.len() as f64;
        Some(FrameBar {
            frame: sample.frame,
            duration,
            x: index as f64 / count..(index + 1) as f64 / count,
            height: duration.as_secs_f64() / self.scale.as_secs_f64(),
        })
    }

    /// Snapshot for Studio's FrameHistoryBarChart. Publish only on recording or
    /// budget changes. Explicit x coordinates preserve holes in sparse series.
    pub fn studio_view(&self) -> UiValue {
        object([
            (
                "bars",
                list(self.bars().map(|bar| {
                    object([
                        ("frame", UiValue::U64(bar.frame)),
                        ("ms", UiValue::F64(bar.duration.as_secs_f64() * 1000.)),
                        ("start", UiValue::F64(bar.x.start)),
                        ("width", UiValue::F64(bar.x.end - bar.x.start)),
                        ("height", UiValue::F64(bar.height)),
                        (
                            "over",
                            UiValue::Bool(self.budgets.iter().any(|&b| bar.duration > b)),
                        ),
                    ])
                })),
            ),
            (
                "lines",
                list(self.lines().map(|line| {
                    object([
                        ("ms", UiValue::F64(line.budget.as_secs_f64() * 1000.)),
                        ("height", UiValue::F64(line.height)),
                    ])
                })),
            ),
        ])
    }

    /// Sample the entire column for hover, including short and zero-duration bars.
    pub fn hit_test(&self, x: f64) -> Option<FrameBar> {
        if !(0.0..1.0).contains(&x) {
            return None;
        }
        let index = (x * self.history.frames.len() as f64) as usize;
        self.bar(index)
    }
}

/// Index in one recording. A reset invalidates all indices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpanId {
    index: usize,
    generation: u64,
}

/// Original timing and hierarchy, also available when the selected span is offscreen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfilerSpan {
    series: TimingSeries,
    interval: Range<Duration>,
    parent: Option<SpanId>,
    depth: usize,
    children_end: Duration,
}

impl ProfilerSpan {
    pub fn series(&self) -> TimingSeries {
        self.series
    }
    pub fn interval(&self) -> Range<Duration> {
        self.interval.clone()
    }
    pub fn duration(&self) -> Duration {
        self.interval.end - self.interval.start
    }
    pub fn parent(&self) -> Option<SpanId> {
        self.parent
    }
    pub fn depth(&self) -> usize {
        self.depth
    }
}

/// Visible slice of a span. Row zero is the first included depth.
#[derive(Clone, Debug, PartialEq)]
pub struct FlameBar<'a> {
    id: SpanId,
    span: &'a ProfilerSpan,
    x: Range<f64>,
    row: usize,
    selected: bool,
}

impl<'a> FlameBar<'a> {
    pub fn id(&self) -> SpanId {
        self.id
    }
    pub fn span(&self) -> &'a ProfilerSpan {
        self.span
    }
    pub fn x(&self) -> Range<f64> {
        self.x.clone()
    }
    pub fn row(&self) -> usize {
        self.row
    }
    pub fn selected(&self) -> bool {
        self.selected
    }
}

/// Single time lane with bounded storage. Supply siblings in chronological order.
#[derive(Debug)]
pub struct ProfilerFlameGraph {
    capacity: NonZeroUsize,
    spans: Vec<ProfilerSpan>,
    generation: u64,
    end: Duration,
    window: Option<Range<Duration>>,
    depths: Range<usize>,
    selected: Option<SpanId>,
}

impl ProfilerFlameGraph {
    pub fn new(capacity: NonZeroUsize) -> Self {
        Self {
            capacity,
            spans: Vec::with_capacity(capacity.get()),
            generation: 0,
            end: Duration::ZERO,
            window: None,
            depths: 0..usize::MAX,
            selected: None,
        }
    }

    /// Start a fresh recording, retaining storage and the depth filter.
    pub fn clear(&mut self) {
        self.spans.clear();
        self.generation = self.generation.wrapping_add(1);
        self.end = Duration::ZERO;
        self.window = None;
        self.selected = None;
    }

    /// Reject overflow, empty spans, overlap and out-of-parent samples atomically.
    pub fn push(
        &mut self,
        series: TimingSeries,
        interval: Range<Duration>,
        parent: Option<SpanId>,
    ) -> Option<SpanId> {
        if self.spans.len() == self.capacity.get() || interval.is_empty() {
            return None;
        }
        let depth = if let Some(id) = parent {
            if id.generation != self.generation {
                return None;
            }
            let owner = self.spans.get_mut(id.index)?;
            if interval.start < owner.children_end || interval.end > owner.interval.end {
                return None;
            }
            owner.children_end = interval.end;
            owner.depth + 1
        } else {
            if interval.start < self.end {
                return None;
            }
            self.end = interval.end;
            0
        };
        let id = SpanId {
            index: self.spans.len(),
            generation: self.generation,
        };
        self.spans.push(ProfilerSpan {
            series,
            children_end: interval.start,
            interval,
            parent,
            depth,
        });
        Some(id)
    }

    /// Project duration-only samples sequentially in stage order. These totals
    /// contain no timestamps or nesting. Use push for measured intervals.
    /// Returns false for a missing frame or a truncated recording.
    pub fn load_frame(&mut self, history: &PerfHistory, frame: u64, device: TimingDevice) -> bool {
        self.clear();
        let Ok(index) = history
            .frames
            .binary_search_by_key(&frame, |sample| sample.frame)
        else {
            return false;
        };
        for (stage, timing) in history.frames[index].stages() {
            if let Some(duration) = timing.duration(device).filter(|d| !d.is_zero()) {
                let Some(end) = self.end.checked_add(duration) else {
                    return false;
                };
                if self
                    .push(TimingSeries { stage, device }, self.end..end, None)
                    .is_none()
                {
                    return false;
                }
            }
        }
        true
    }

    pub fn window(&self) -> Range<Duration> {
        self.window.clone().unwrap_or(Duration::ZERO..self.end)
    }

    /// Clip to the recording. Reject empty windows without changing the view.
    pub fn set_window(&mut self, mut window: Range<Duration>) -> bool {
        window.end = window.end.min(self.end);
        if window.is_empty() {
            return false;
        }
        self.window = Some(window);
        true
    }

    /// Preserve the time under the normalized anchor unless clamped at an edge.
    pub fn zoom(&mut self, width: Duration, anchor: f64) -> bool {
        if width.is_zero() || self.end.is_zero() || !(0.0..=1.0).contains(&anchor) {
            return false;
        }
        let current = self.window();
        let width = width.min(self.end);
        let delta = (current.end - current.start).as_nanos() as i128 - width.as_nanos() as i128;
        self.move_window(
            current.start,
            width,
            (delta as f64 * anchor).round() as i128,
        );
        true
    }

    pub fn pan_nanos(&mut self, delta: i128) {
        let current = self.window();
        if !current.is_empty() {
            self.move_window(current.start, current.end - current.start, delta);
        }
    }

    fn move_window(&mut self, start: Duration, width: Duration, delta: i128) {
        let offset = (start.as_nanos() as i128)
            .saturating_add(delta)
            .clamp(0, (self.end - width).as_nanos() as i128);
        let start = Duration::new(
            (offset / 1_000_000_000) as u64,
            (offset % 1_000_000_000) as u32,
        );
        self.window = Some(start..start + width);
    }

    pub fn set_depths(&mut self, depths: Range<usize>) {
        self.depths = depths;
    }

    pub fn bars(&self) -> impl Iterator<Item = FlameBar<'_>> {
        let window = self.window();
        let width = (window.end - window.start).as_secs_f64();
        self.spans
            .iter()
            .enumerate()
            .filter_map(move |(index, span)| {
                if !self.depths.contains(&span.depth) {
                    return None;
                }
                let start = span.interval.start.max(window.start);
                let end = span.interval.end.min(window.end);
                if start >= end {
                    return None;
                }
                let x = |time: Duration| (time - window.start).as_secs_f64() / width;
                let id = SpanId {
                    index,
                    generation: self.generation,
                };
                Some(FlameBar {
                    id,
                    span,
                    x: x(start)..x(end),
                    row: span.depth - self.depths.start,
                    selected: self.selected == Some(id),
                })
            })
    }

    pub fn hit_test(&self, x: f64, row: usize) -> Option<FlameBar<'_>> {
        self.bars().find(|bar| bar.row == row && bar.x.contains(&x))
    }

    pub fn select_at(&mut self, x: f64, row: usize) -> Option<&ProfilerSpan> {
        self.selected = self.hit_test(x, row).map(|bar| bar.id);
        self.selected_span()
    }

    /// Snapshot of the clipped bars for Studio's ProfilerFlameGraph. Selection
    /// uses a recording-scoped handle even when a span is partially clipped.
    pub fn studio_view(&self) -> UiValue {
        let window = self.window();
        object([
            ("start_ms", UiValue::F64(window.start.as_secs_f64() * 1000.)),
            ("end_ms", UiValue::F64(window.end.as_secs_f64() * 1000.)),
            (
                "bars",
                list(self.bars().map(|bar| {
                    object([
                        (
                            "id",
                            UiValue::from(format!("{}:{}", bar.id.generation, bar.id.index)),
                        ),
                        (
                            "label",
                            UiValue::from(format!("{:?}", bar.span.series.stage)),
                        ),
                        (
                            "ms",
                            UiValue::F64(bar.span.duration().as_secs_f64() * 1000.),
                        ),
                        ("start", UiValue::F64(bar.x.start)),
                        ("width", UiValue::F64(bar.x.end - bar.x.start)),
                        ("row", count(bar.row)),
                        ("selected", UiValue::Bool(bar.selected)),
                    ])
                })),
            ),
        ])
    }

    /// Accept a Studio select request. Stale recordings cannot retarget a span.
    pub fn select_bar(&mut self, handle: &str) -> bool {
        let Some((generation, index)) = handle.split_once(':') else {
            return false;
        };
        let Ok(index) = index.parse::<usize>() else {
            return false;
        };
        if generation.parse() != Ok(self.generation) || index >= self.spans.len() {
            return false;
        }
        self.selected = Some(SpanId {
            index,
            generation: self.generation,
        });
        true
    }

    /// Apply a Studio zoom factor, centered on the selected visible interval.
    /// Zero restores the recording, positive values scale the magnification.
    pub fn zoom_by(&mut self, factor: f64) -> bool {
        if factor == 0. {
            self.window = None;
            return true;
        }
        let window = self.window();
        if !factor.is_finite() || factor < 0. || window.is_empty() {
            return false;
        }
        let width = (window.end - window.start).as_secs_f64() / factor;
        let width = Duration::try_from_secs_f64(width)
            .unwrap_or(self.end)
            .max(Duration::from_nanos(1));
        let center = self
            .bars()
            .find(|bar| bar.selected)
            .map_or(0.5, |bar| (bar.x.start + bar.x.end) * 0.5);
        self.zoom(width, center)
    }

    pub fn selected_span(&self) -> Option<&ProfilerSpan> {
        self.spans.get(self.selected?.index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TimingStage;
    const CPU: TimingSeries = TimingSeries {
        stage: TimingStage::Layout,
        device: TimingDevice::Cpu,
    };
    const GPU: TimingSeries = TimingSeries {
        device: TimingDevice::Gpu,
        ..CPU
    };
    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn columns_preserve_gaps_late_timings_and_ring_order() {
        let mut history = PerfHistory::new(NonZeroUsize::new(3).unwrap());
        assert!(
            FrameHistoryBarChart::new(&history, CPU, &[])
                .hit_test(0.)
                .is_none()
        );
        for frame in [1, 4, 2, 3, 1] {
            history.record_stage(frame, CPU.stage, CPU.device, ms(frame));
        }
        history.record_stage(3, GPU.stage, GPU.device, ms(8));
        let budgets = [8333, 16667, 33333].map(Duration::from_micros);
        let chart = FrameHistoryBarChart::new(&history, GPU, &budgets);
        assert_eq!(chart.scale(), budgets[2]);
        assert_eq!(chart.lines().last().unwrap().height, 1.);
        assert_eq!(chart.bars().count(), 1);
        let bar = chart.hit_test(1. / 3.).unwrap();
        assert_eq!((bar.frame, bar.duration), (3, ms(8)));
        for x in [-0.1, 0., 2. / 3., 1., f64::NAN] {
            assert!(chart.hit_test(x).is_none());
        }
        let cpu = FrameHistoryBarChart::new(&history, CPU, &[]);
        assert!(cpu.bars().map(|b| b.frame).eq([2, 3, 4]));
        assert_eq!(cpu.hit_test(0.99).unwrap().height, 1.);
    }

    #[test]
    fn nested_recording_rejects_invalid_children_and_clips_without_losing_selection() {
        let mut graph = ProfilerFlameGraph::new(NonZeroUsize::new(3).unwrap());
        let root = graph.push(CPU, ms(1)..ms(11), None).unwrap();
        for range in [ms(0)..ms(2), ms(2)..ms(2), ms(2)..ms(12)] {
            assert!(graph.push(CPU, range, Some(root)).is_none());
        }
        graph.push(CPU, ms(1)..ms(6), Some(root)).unwrap();
        assert!(graph.push(CPU, ms(4)..ms(7), Some(root)).is_none());
        graph.push(GPU, ms(6)..ms(9), Some(root)).unwrap();
        assert!(graph.push(CPU, ms(11)..ms(12), None).is_none());
        assert!(graph.set_window(ms(4)..ms(8)));
        assert_eq!(graph.hit_test(0., 1).unwrap().x(), 0.0..0.5);
        let span = graph.select_at(0.5, 1).unwrap();
        assert_eq!(span.parent(), Some(root));
        assert_eq!(span.duration(), ms(3));
        assert_eq!(span.series(), GPU);
        graph.set_depths(1..2);
        assert!(graph.hit_test(0.5, 0).unwrap().selected());
        graph.set_depths(0..1);
        assert_eq!(graph.bars().count(), 1);
        assert_eq!(graph.selected_span().unwrap().depth(), 1);
        assert!(graph.select_at(1., 0).is_none());
        assert!(graph.hit_test(f64::NAN, 0).is_none());
    }

    #[test]
    fn recycled_slots_reject_old_parents_and_selection() {
        let mut graph = ProfilerFlameGraph::new(NonZeroUsize::new(2).unwrap());
        let old = graph.push(CPU, ms(0)..ms(3), None).unwrap();
        graph.select_at(0., 0).unwrap();
        graph.clear();
        let current = graph.push(CPU, ms(0)..ms(3), None).unwrap();
        assert!(graph.selected_span().is_none());
        assert!(graph.push(CPU, ms(0)..ms(2), Some(old)).is_none());
        assert!(graph.push(CPU, ms(0)..ms(2), Some(current)).is_some());
    }

    #[test]
    fn tighter_time_and_depth_filters_never_add_spans() {
        let mut graph = ProfilerFlameGraph::new(NonZeroUsize::new(8).unwrap());
        let mut parent = None;
        for i in 0..8 {
            parent = graph.push(CPU, ms(i)..ms(16 - i), parent);
        }
        for depth in (0..=8).rev() {
            graph.set_depths(0..depth);
            assert!(graph.zoom(ms(16), 0.));
            let mut count = graph.bars().count();
            assert_eq!(count, depth);
            for width in (1..16).rev() {
                assert!(graph.zoom(ms(width), 0.));
                let next = graph.bars().count();
                assert!(next <= count);
                count = next;
            }
        }
        assert!(!graph.zoom(Duration::ZERO, 0.));
        assert!(!graph.zoom(ms(2), f64::NAN));
        graph.pan_nanos(i128::MAX);
        assert_eq!(graph.window(), ms(15)..ms(16));
        graph.pan_nanos(i128::MIN);
        assert_eq!(graph.window(), ms(0)..ms(1));
        graph.zoom(ms(16), 0.);
        graph.zoom(ms(4), 0.5);
        assert_eq!(graph.window(), ms(6)..ms(10));
    }

    #[test]
    fn history_projection_limits_device_and_clears_previous_recording() {
        let mut history = PerfHistory::new(NonZeroUsize::MIN);
        history.record_stage(42, CPU.stage, CPU.device, ms(10));
        history.record_stage(42, TimingStage::Custom(4), CPU.device, ms(20));
        history.record_stage(42, GPU.stage, GPU.device, ms(3));
        let mut graph = ProfilerFlameGraph::new(NonZeroUsize::MIN);
        assert!(!graph.load_frame(&history, 42, CPU.device));
        assert_eq!(graph.select_at(0., 0).unwrap().duration(), ms(10));
        assert!(graph.load_frame(&history, 42, GPU.device));
        assert!(graph.selected_span().is_none());
        assert_eq!(graph.window(), ms(0)..ms(3));
        assert!(!graph.load_frame(&history, 43, CPU.device));
        assert_eq!(graph.bars().count(), 0);
    }
}
