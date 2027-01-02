//! Allocation-free normalized geometry for profiler bindings. All intervals are half-open.

use super::{PerfHistory, TimingDevice, TimingSeries};
use crate::skin::{count, list, object};
use fret_data::UiValue;
use std::sync::OnceLock;
use std::{num::NonZeroUsize, ops::Range, time::Duration};

/// A frame tooltip and its normalized column bounds. Missing timings leave a gap.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct FrameBar {
    /// Host frame ordinal associated with the column.
    pub frame: u64,
    /// Measured time before normalization.
    pub duration: Duration,
    /// Half-open horizontal extent as a fraction of the chart width.
    pub x: Range<f64>,
    /// Fraction of the chart's full-scale duration occupied by this bar.
    pub height: f64,
}

/// A horizontal reference line, measured from the bottom of the chart.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct BudgetLine {
    /// Reference duration represented by the line.
    pub budget: Duration,
    /// Vertical position as a fraction of the chart scale.
    pub height: f64,
}

/// Borrows the recording ring, including late GPU updates, without materializing frame maps.
#[derive(Debug)]
pub struct FrameHistoryBarChart<'a> {
    history: &'a PerfHistory,
    series: TimingSeries,
    budgets: &'a [Duration],
    scale: Duration,
    snapshot: OnceLock<UiValue>,
}

impl<'a> FrameHistoryBarChart<'a> {
    /// Scales the chosen series to include both retained samples and supplied time budgets.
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
            snapshot: OnceLock::new(),
        }
    }

    /// Returns the duration at full height, with a minimum of one nanosecond.
    pub fn scale(&self) -> Duration {
        self.scale
    }

    /// Yields normalized reference lines in the supplied budget order.
    pub fn lines(&self) -> impl Iterator<Item = BudgetLine> + '_ {
        self.budgets.iter().copied().map(|budget| BudgetLine {
            budget,
            height: budget.as_secs_f64() / self.scale.as_secs_f64(),
        })
    }

    /// Yields measured frames in history order, preserving gaps for missing samples.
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
        self.snapshot
            .get_or_init(|| {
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
            })
            .clone()
    }

    /// Sample the entire column for hover, including short and zero-duration bars.
    pub fn hit_test(&self, x: f64) -> Option<FrameBar> {
        if !(0.0..1.0).contains(&x) {
            return None;
        }
        let len = self.history.frames.len();
        if len == 0 {
            return None;
        }
        let count = len as f64;
        let mut index = ((x * count) as usize).min(len - 1);
        // Multiplication can round across either of the published boundaries.
        if x < index as f64 / count {
            index -= 1;
        } else if x >= (index + 1) as f64 / count {
            index += 1;
        }
        self.bar(index)
    }
}

fn stage_id(stage: super::TimingStage) -> UiValue {
    use super::TimingStage;
    match stage {
        TimingStage::Input => UiValue::from("input"),
        TimingStage::Bindings => UiValue::from("bindings"),
        TimingStage::Layout => UiValue::from("layout"),
        TimingStage::Paint => UiValue::from("paint"),
        TimingStage::Upload => UiValue::from("upload"),
        TimingStage::Render => UiValue::from("render"),
        TimingStage::Present => UiValue::from("present"),
        TimingStage::Custom(id) => UiValue::from(format!("custom:{id}")),
    }
}

// Each graph construction and reset starts a distinct recording. Sharing the
// serial across instances preserves the existing recording:index wire format.
fn next_recording() -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .expect("profiler recording identity exhausted")
}

/// Index in one recording. A reset invalidates all indices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpanId {
    index: usize,
    recording: usize,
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
    /// Returns the stage and device measured by this span.
    pub fn series(&self) -> TimingSeries {
        self.series
    }
    /// Returns the half-open time interval relative to the recording origin.
    pub fn interval(&self) -> Range<Duration> {
        self.interval.clone()
    }
    /// Returns the span's elapsed time including nested work.
    pub fn duration(&self) -> Duration {
        self.interval.end - self.interval.start
    }
    /// Identifies the enclosing span in this recording, if any.
    pub fn parent(&self) -> Option<SpanId> {
        self.parent
    }
    /// Returns the nesting level, starting at zero for root spans.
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
    /// Returns the recording-scoped handle for the underlying span.
    pub fn id(&self) -> SpanId {
        self.id
    }
    /// Borrows the complete span even when the bar is clipped.
    pub fn span(&self) -> &'a ProfilerSpan {
        self.span
    }
    /// Returns the visible half-open horizontal range normalized to the time window.
    pub fn x(&self) -> Range<f64> {
        self.x.clone()
    }
    /// Returns the zero-based row relative to the first visible depth.
    pub fn row(&self) -> usize {
        self.row
    }
    /// Reports whether this bar represents the selected span.
    pub fn selected(&self) -> bool {
        self.selected
    }
}

/// Single time lane with bounded storage. Supply siblings in chronological order.
#[derive(Debug)]
pub struct ProfilerFlameGraph {
    capacity: NonZeroUsize,
    spans: Vec<ProfilerSpan>,
    recording: usize,
    end: Duration,
    window: Option<Range<Duration>>,
    depths: Range<usize>,
    selected: Option<SpanId>,
    snapshots: [OnceLock<UiValue>; 2],
    captions: Vec<OnceLock<[UiValue; 3]>>,
}

impl ProfilerFlameGraph {
    /// Starts a recording with a fixed maximum number of spans.
    pub fn new(capacity: NonZeroUsize) -> Self {
        Self {
            recording: next_recording(),
            snapshots: Default::default(),
            captions: Vec::with_capacity(capacity.get()),
            capacity,
            spans: Vec::with_capacity(capacity.get()),
            end: Duration::ZERO,
            window: None,
            depths: 0..usize::MAX,
            selected: None,
        }
    }

    /// Start a fresh recording, retaining storage and the depth filter.
    pub fn clear(&mut self) {
        self.snapshots = Default::default();
        self.captions.clear();
        self.spans.clear();
        self.recording = next_recording();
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
            if id.recording != self.recording {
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
            recording: self.recording,
        };
        self.snapshots = Default::default();
        self.captions.push(OnceLock::new());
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

    /// Returns the visible time range, defaulting to the entire recording.
    pub fn window(&self) -> Range<Duration> {
        self.window.clone().unwrap_or(Duration::ZERO..self.end)
    }

    /// Clip to the recording. Reject empty windows without changing the view.
    pub fn set_window(&mut self, mut window: Range<Duration>) -> bool {
        window.end = window.end.min(self.end);
        if window.is_empty() {
            return false;
        }
        if window != self.window() {
            self.snapshots = Default::default();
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

    /// Shifts the visible interval by signed nanoseconds, clamping it to the recording.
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
        self.set_window(start..start + width);
    }

    /// Restricts visible nesting levels to a half-open range.
    pub fn set_depths(&mut self, depths: Range<usize>) {
        if self.depths != depths {
            self.snapshots = Default::default();
            self.depths = depths;
        }
    }

    /// Yields spans clipped to the visible time window and depth range.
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
                    recording: self.recording,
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

    /// Finds the visible bar at a normalized horizontal position and zero-based row.
    pub fn hit_test(&self, x: f64, row: usize) -> Option<FlameBar<'_>> {
        self.bars().find(|bar| bar.row == row && bar.x.contains(&x))
    }

    /// Selects the hit span or clears the selection when the point misses all bars.
    pub fn select_at(&mut self, x: f64, row: usize) -> Option<&ProfilerSpan> {
        let selected = self.hit_test(x, row).map(|bar| bar.id);
        self.select(selected);
        self.selected_span()
    }

    fn select(&mut self, selected: Option<SpanId>) {
        if self.selected != selected {
            self.snapshots = Default::default();
            self.selected = selected;
        }
    }

    /// Snapshot of the clipped bars for Studio's ProfilerFlameGraph. Selection
    /// uses a recording-scoped handle even when a span is partially clipped.
    pub fn studio_view(&self) -> UiValue {
        // The registry's FlameSpan is a closed seven-field record.
        self.snapshot(false)
    }

    /// Publish the same bars with a stable `stage_id` alongside each display
    /// `label` for localized presentations that accept the extended record.
    pub fn studio_view_with_stage_ids(&self) -> UiValue {
        self.snapshot(true)
    }

    fn snapshot(&self, include_stage_id: bool) -> UiValue {
        self.snapshots[usize::from(include_stage_id)]
            .get_or_init(|| {
                let window = self.window();
                object([
                    ("start_ms", UiValue::F64(window.start.as_secs_f64() * 1000.)),
                    ("end_ms", UiValue::F64(window.end.as_secs_f64() * 1000.)),
                    (
                        "bars",
                        list(self.bars().map(|bar| {
                            let [id, label, stage_id] =
                                self.captions[bar.id.index].get_or_init(|| {
                                    let stage = bar.span.series.stage;
                                    [
                                        UiValue::from(format!(
                                            "{}:{}",
                                            bar.id.recording, bar.id.index
                                        )),
                                        UiValue::from(stage.label()),
                                        stage_id(stage),
                                    ]
                                });
                            let mut fields = std::collections::BTreeMap::from([
                                ("id".into(), id.clone()),
                                ("label".into(), label.clone()),
                                (
                                    "ms".into(),
                                    UiValue::F64(bar.span.duration().as_secs_f64() * 1000.),
                                ),
                                ("start".into(), UiValue::F64(bar.x.start)),
                                ("width".into(), UiValue::F64(bar.x.end - bar.x.start)),
                                ("row".into(), count(bar.row)),
                                ("selected".into(), UiValue::Bool(bar.selected)),
                            ]);
                            if include_stage_id {
                                fields.insert("stage_id".into(), stage_id.clone());
                            }
                            UiValue::Object(fields.into())
                        })),
                    ),
                ])
            })
            .clone()
    }

    /// Accept a Studio select request. Stale recordings cannot retarget a span.
    pub fn select_bar(&mut self, handle: &str) -> bool {
        let Some((recording, index)) = handle.split_once(':') else {
            return false;
        };
        let Ok(index) = index.parse::<usize>() else {
            return false;
        };
        if recording.parse() != Ok(self.recording) || index >= self.spans.len() {
            return false;
        }
        self.select(Some(SpanId {
            index,
            recording: self.recording,
        }));
        true
    }

    /// Apply a Studio zoom factor, centered on the selected visible interval.
    /// Zero restores the recording, positive normal values scale the magnification.
    pub fn zoom_by(&mut self, factor: f64) -> bool {
        if factor == 0.0 && factor.is_sign_positive() {
            if self.window() != (Duration::ZERO..self.end) {
                self.snapshots = Default::default();
            }
            self.window = None;
            return true;
        }
        let window = self.window();
        if !factor.is_normal() || factor <= 0.0 || window.is_empty() {
            return false;
        }
        let width_secs = (window.end - window.start).as_secs_f64() / factor;
        let width = if width_secs.is_finite() {
            Duration::try_from_secs_f64(width_secs)
                .map_or(self.end, |duration| duration.min(self.end))
                .max(Duration::from_nanos(1))
        } else {
            self.end
        };
        let center = self.bars().find(|bar| bar.selected).map_or(0.5, |bar| {
            let mid = (bar.x.start + bar.x.end) * 0.5;
            if mid.is_finite() {
                mid.clamp(0.0, 1.0)
            } else {
                0.5
            }
        });
        self.zoom(width, center)
    }

    /// Borrows the selected span from the current recording, even if outside the view.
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
    fn published_columns_are_half_open_at_every_float_boundary() {
        let mut history = PerfHistory::new(NonZeroUsize::new(22).unwrap());
        for frame in 1..=22 {
            history.record_stage(frame, CPU.stage, CPU.device, ms(frame));
        }
        let chart = FrameHistoryBarChart::new(&history, CPU, &[]);
        for bar in chart.bars() {
            for edge in [bar.x.start, bar.x.end] {
                for x in [edge.next_down(), edge, edge.next_up()] {
                    assert_eq!(chart.hit_test(x), chart.bars().find(|b| b.x.contains(&x)));
                }
            }
        }
    }

    #[test]
    fn handles_belong_to_one_graph_and_recording() {
        let cap = NonZeroUsize::new(2).unwrap();
        let mut first = ProfilerFlameGraph::new(cap);
        let mut second = ProfilerFlameGraph::new(cap);
        let foreign = first.push(CPU, ms(0)..ms(10), None).unwrap();
        second.push(CPU, ms(0)..ms(10), None).unwrap();
        let original = first.studio_view();
        let UiValue::Object(view) = first.studio_view_with_stage_ids() else {
            panic!()
        };
        let UiValue::List(bars) = &view["bars"] else {
            panic!()
        };
        let UiValue::Object(bar) = &bars[0] else {
            panic!()
        };
        let handle = bar["id"].as_str().unwrap();
        assert_eq!(bar["stage_id"], UiValue::from("layout"));
        assert_eq!(bar["label"], UiValue::from("Layout"));
        let UiValue::Object(registry) = &original else {
            panic!()
        };
        let UiValue::List(rows) = &registry["bars"] else {
            panic!()
        };
        let mut expected = (**bar).clone();
        expected.remove("stage_id");
        assert_eq!(expected.len(), 7);
        assert_eq!(rows[0], UiValue::Object(expected.into()));
        assert!(!second.select_bar(handle));
        assert!(second.push(CPU, ms(1)..ms(5), Some(foreign)).is_none());
        assert!(first.select_bar(handle));
        assert_ne!(first.studio_view(), original);
        assert_ne!(
            first.studio_view_with_stage_ids(),
            UiValue::Object(view.clone())
        );
        first.clear();
        first.push(CPU, ms(0)..ms(10), None).unwrap();
        assert!(!first.select_bar(handle));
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
