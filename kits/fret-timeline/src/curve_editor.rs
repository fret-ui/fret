//! Shared time projection, an independent value axis, and direct Canvas curve geometry.

use fret_canvas::{
    AxisTicks, AxisTransform, CurveKey, CurveKeyId, GridAxis, GridTick, MAX_GRID_LINES,
    SelectionMatch, SelectionRect, SnapGrid, TangentMode, TangentSide, ViewGrid,
};
use fret_render::Rect;

use crate::{
    TimeAxisTransform, TimeRange, TimelineController, TimelineSelectId, TimelineTrack, TrackId,
    dopesheet::{bottom, contains, right},
    model::NumericTrack,
    time_axis::{MAX_ZOOM, MIN_ZOOM},
};

/// Rule for deriving curve handles and outgoing interpolation at a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurveTangentMode {
    /// Derive tangents from neighboring keys.
    Auto,
    /// Keep the incoming and outgoing handles collinear.
    Aligned,
    /// Allow the two handles to move independently.
    Broken,
    /// Use straight interpolation toward neighboring keys.
    Linear,
    /// Keeps the outgoing segment at this key's value until the next key.
    Constant,
}

impl CurveTangentMode {
    pub(crate) fn canvas_mode(self) -> Option<TangentMode> {
        match self {
            Self::Auto => Some(TangentMode::Auto),
            Self::Aligned => Some(TangentMode::Linked),
            Self::Broken => Some(TangentMode::Broken),
            Self::Linear => Some(TangentMode::Linear),
            Self::Constant => None,
        }
    }
}

impl From<TangentMode> for CurveTangentMode {
    fn from(mode: TangentMode) -> Self {
        match mode {
            TangentMode::Auto => Self::Auto,
            TangentMode::Linked => Self::Aligned,
            TangentMode::Broken => Self::Broken,
            TangentMode::Linear => Self::Linear,
        }
    }
}

/// Interpolation between adjacent keys in time and value coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CurveSegment {
    /// Cubic segment ordered from the left key through both controls to the right key.
    Bezier([[f64; 2]; 4]),
    /// Hold the left value until the right key is reached.
    Constant {
        /// Time and value where the hold begins.
        start: [f64; 2],
        /// Time and value of the following key.
        end: [f64; 2],
    },
}

/// Editable Bézier control point identified by its owning key and side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TangentHandle {
    pub(crate) track: TrackId,
    pub(crate) key: CurveKeyId,
    pub(crate) side: TangentSide,
    pub(crate) point: [f64; 2],
}

impl TangentHandle {
    /// Creates a tangent handle in time and value coordinates.
    pub const fn new(track: TrackId, key: CurveKeyId, side: TangentSide, point: [f64; 2]) -> Self {
        Self {
            track,
            key,
            side,
            point,
        }
    }

    /// Numeric track containing the curve.
    pub const fn track(&self) -> TrackId {
        self.track
    }

    /// Key to which the handle is attached.
    pub const fn key(&self) -> CurveKeyId {
        self.key
    }

    /// Whether the handle controls the incoming or outgoing segment.
    pub const fn side(&self) -> TangentSide {
        self.side
    }

    /// Absolute control point in seconds and value units.
    pub const fn point(&self) -> [f64; 2] {
        self.point
    }
}

/// Quantization applied along the curve editor's value axis.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub enum ValueSnapMode {
    /// Allow continuous value changes.
    #[default]
    None,
    /// Round to multiples of a positive finite value increment.
    Step(f64),
}

impl ValueSnapMode {
    /// A positive, finite step snaps values to a grid anchored at zero.
    pub fn snap(self, value: f64) -> f64 {
        match self {
            Self::None => value,
            Self::Step(step) => SnapGrid::snap_interval(value, step),
        }
    }
}

/// Value increases upward. The pane's vertical center is independent of the time transform.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ValueAxisTransform(AxisTransform);

impl Default for ValueAxisTransform {
    fn default() -> Self {
        Self(
            AxisTransform::new(0.0, 32.0, MIN_ZOOM..=MAX_ZOOM)
                .expect("valid value axis")
                .reversed(),
        )
    }
}

impl ValueAxisTransform {
    /// Projects a curve value to a vertical surface coordinate in the pane.
    pub fn value_to_screen(self, pane: Rect, value: f64) -> f64 {
        self.in_pane(pane).domain_to_screen(value)
    }

    /// Converts a vertical pixel coordinate to a curve value.
    pub fn screen_to_value(self, pane: Rect, y: f64) -> f64 {
        self.in_pane(pane).screen_to_domain(y)
    }

    /// Pans the value axis by a pixel displacement and reports whether it changed.
    pub fn pan_by(&mut self, pixels: f64) -> bool {
        self.0.pan_by(pixels)
    }

    /// Scales around a vertical anchor inside the pane and reports whether zoom changed.
    pub fn zoom_at(&mut self, pane: Rect, y: f64, factor: f64) -> bool {
        (f64::from(pane.y)..bottom(pane)).contains(&y) && self.0.zoom_at(y - center_y(pane), factor)
    }

    /// Fits the value range, keeping the current transform if either endpoint stays outside
    /// the pane after clamping the center and zoom.
    pub fn fit_values(&mut self, pane: Rect, min: f64, max: f64, padding: f64) -> bool {
        let span = max - min;
        let height = f64::from(pane.height);
        let available = height - 2.0 * padding;
        if !span.is_finite()
            || span < 0.0
            || !available.is_finite()
            || available <= 0.0
            || padding < 0.0
        {
            return false;
        }
        let visible_y = f64::from(pane.y)..bottom(pane);
        let mut fitted = *self;
        let zoom = if span > 0.0 {
            // Leave room for key centers to round to f32 inside the half-open clip.
            let rounding = visible_y.start.abs().max(visible_y.end.abs()) * f64::from(f32::EPSILON);
            available.min(height - 2.0 * rounding) / span
        } else {
            fitted.0.zoom()
        };
        if !fitted.0.set_view(min.midpoint(max), zoom) {
            return false;
        }
        let visible = [min, max].into_iter().all(|value| {
            let y = fitted.value_to_screen(pane, value) as f32;
            visible_y.contains(&f64::from(y))
        });
        if visible {
            *self = fitted;
        }
        visible
    }

    /// Builds value grid spacing for the pane when its extent permits a grid.
    pub fn grid(self, pane: Rect) -> Option<ViewGrid> {
        let ticks = self.ticks(pane)?;
        let minor_step = ticks.minor_step();
        Some(ViewGrid::new(
            minor_step,
            ticks.major_step(),
            ticks
                .map(|tick| GridTick {
                    axis: GridAxis::Y,
                    data: tick.domain,
                    screen: tick.screen,
                    label: tick.label(minor_step),
                    major: tick.major,
                })
                .collect(),
        ))
    }

    pub(crate) fn ticks(self, pane: Rect) -> Option<AxisTicks> {
        let screen = f64::from(pane.y)..bottom(pane);
        (screen.start.is_finite() && screen.end.is_finite() && !screen.is_empty()).then(|| {
            self.in_pane(pane)
                .nice_ticks(screen, 24.0, MAX_GRID_LINES / 2)
        })
    }

    fn in_pane(self, pane: Rect) -> AxisTransform {
        self.0.with_screen_origin(center_y(pane))
    }
}

fn center_y(pane: Rect) -> f64 {
    f64::from(pane.y).midpoint(bottom(pane))
}

/// Borrowed projection of numeric tracks into the time and value plane.
#[derive(Debug)]
pub struct CurveEditor<'a> {
    timeline: &'a TimelineController,
    bounds: Rect,
    rows: &'a [usize],
}

impl<'a> CurveEditor<'a> {
    pub(crate) fn new(timeline: &'a TimelineController, bounds: Rect, row_height: f64) -> Self {
        let snapshot = timeline.snapshot();
        let window = snapshot.row_range(timeline.scroll_offset(), row_height);
        Self {
            timeline,
            bounds,
            rows: &snapshot.rows[window],
        }
    }

    /// Borrows the horizontal projection shared with the dope sheet.
    pub fn time_axis(&self) -> &'a TimeAxisTransform {
        self.timeline.time_axis()
    }

    /// Borrows the vertical projection for numeric values.
    pub fn value_axis(&self) -> &'a ValueAxisTransform {
        self.timeline.value_axis()
    }

    /// Returns the curve pane rectangle in surface coordinates.
    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    // Expanded rows are a sorted subsequence of snapshot indices. Every expanded
    // track between the two endpoints is already present in the visible slice.
    fn indices(&self) -> impl Iterator<Item = usize> + '_ {
        let selected = &self.timeline.selected_tracks;
        let snapshot = self.timeline.snapshot();
        let start = self.rows.first().copied().unwrap_or(0);
        let end = self.rows.last().map_or(0, |index| index + 1);
        selected
            .range(..start)
            .map(|(&index, _)| index)
            .chain(self.rows.iter().copied())
            .chain(selected.range(end..).map(|(&index, _)| index))
            .filter(|&index| {
                snapshot.is_expanded(index) && snapshot.tracks[index].curve().is_some()
            })
    }

    pub(crate) fn track_indices(self) -> Vec<usize> {
        self.indices().collect()
    }

    /// Iterates expanded numeric tracks from visible rows and offscreen selections.
    pub fn tracks(&self) -> impl ExactSizeIterator<Item = &'a TimelineTrack> + '_ {
        let mut indices = self.indices();
        (0..self.indices().count()).map(move |_| {
            &self.timeline.snapshot.tracks[indices.next().expect("immutable track projection")]
        })
    }

    /// Returns the smallest and largest visible key values, if any.
    pub fn value_extent(&self) -> Option<[f64; 2]> {
        let [mut min, mut max] = [f64::INFINITY, f64::NEG_INFINITY];
        for track in self.tracks() {
            for key in visible_keys(track, self.visible_time()?) {
                let value = key.position_f64()[1];
                min = min.min(value);
                max = max.max(value);
            }
        }
        (min <= max).then_some([min, max])
    }

    /// Projects a time in seconds and a value to surface pixels.
    pub fn data_to_screen(&self, [time, value]: [f64; 2]) -> [f64; 2] {
        [
            self.time_axis().time_to_screen(time),
            self.value_axis().value_to_screen(self.bounds, value),
        ]
    }

    pub(crate) fn visible_key_center(&self, key: &CurveKey) -> Option<[f32; 2]> {
        let center = self
            .data_to_screen(key.position_f64())
            .map(|coord| coord as f32);
        contains(self.bounds, center).then_some(center)
    }

    /// Converts a surface point back to seconds and value units.
    pub fn screen_to_data(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        [
            self.time_axis().screen_to_time(x),
            self.value_axis().screen_to_value(self.bounds, y),
        ]
    }

    /// Borrows keys in the visible time span, returning an empty slice for missing curves.
    pub fn keys(&self, track: TrackId) -> &'a [CurveKey] {
        self.timeline
            .snapshot
            .track(track)
            .zip(self.visible_time())
            .map_or(&[], |(track, time)| visible_keys(track, time))
    }

    /// Returns the outgoing segment of a key when a successor exists.
    pub fn segment(&self, track: TrackId, left: CurveKeyId) -> Option<CurveSegment> {
        let track = self.timeline.snapshot.track(track)?.numeric_track()?;
        segment_at(track, track.curve.key_index(left)?)
    }

    /// Iterates curve segments crossing the visible time span.
    pub fn segments(&self, track: TrackId) -> impl Iterator<Item = CurveSegment> + 'a {
        let range = self.visible_time();
        self.timeline
            .snapshot
            .track(track)
            .and_then(TimelineTrack::numeric_track)
            .zip(range)
            .into_iter()
            .flat_map(|(track, range)| {
                let keys = track.curve.keys();
                let start = keys
                    .partition_point(|key| key.x() < range.start())
                    .saturating_sub(1);
                let end = keys
                    .partition_point(|key| key.x() <= range.end())
                    .min(keys.len().saturating_sub(1));
                (start..end).filter_map(|index| segment_at(track, index))
            })
    }

    /// Returns the key's interpolation mode including any constant override.
    pub fn tangent_mode(&self, track: TrackId, key: CurveKeyId) -> Option<CurveTangentMode> {
        let track = self.timeline.snapshot.track(track)?;
        let index = track.key_index(key.into())?;
        let curve = track.numeric_track()?;
        Some(if curve.held.contains(&key) {
            CurveTangentMode::Constant
        } else {
            curve.curve.keys()[index].mode.into()
        })
    }

    /// Finds a control point when the chosen side borders a Bézier segment.
    pub fn tangent_handle(
        &self,
        track: TrackId,
        key: CurveKeyId,
        side: TangentSide,
    ) -> Option<TangentHandle> {
        let model = self.timeline.snapshot.track(track)?;
        let index = model.key_index(key.into())?;
        let curve = model.numeric_track()?;
        let (left, point) = match side {
            TangentSide::In => (index.checked_sub(1)?, 2),
            TangentSide::Out => (index, 1),
        };
        let CurveSegment::Bezier(points) = segment_at(curve, left)? else {
            return None;
        };
        Some(TangentHandle {
            track,
            key,
            side,
            point: points[point],
        })
    }

    /// Picks a visible key within a pixel radius of the supplied surface point.
    pub fn hit_key(&self, point: [f32; 2], radius: f32) -> Option<TimelineSelectId> {
        if !contains(self.bounds, point) || !radius.is_finite() || radius < 0.0 {
            return None;
        }
        let radius = f64::from(radius);
        let [x, y] = point.map(f64::from);
        let left = (x - radius).max(f64::from(self.bounds.x));
        let right = (x + radius).min(right(self.bounds));
        let time = self.time_axis().visible_time(left..right)?;
        self.tracks()
            .flat_map(|track| {
                visible_keys(track, time).iter().filter_map(move |key| {
                    let [kx, ky] = self.visible_key_center(key)?.map(f64::from);
                    Some((
                        (kx - x).hypot(ky - y),
                        TimelineSelectId::Key(track.id, key.id.into()),
                    ))
                })
            })
            .filter(|(distance, _)| *distance <= radius)
            .min_by(|(left, _), (right, _)| left.total_cmp(right))
            .map(|(_, id)| id)
    }

    /// Selects visible key centers using both the time and value bounds of the box.
    pub fn marquee(&self, bounds: Rect) -> Option<Vec<TimelineSelectId>> {
        SelectionRect::new(bounds, SelectionMatch::Contains)?;
        let left = f64::from(bounds.x.max(self.bounds.x));
        let right = right(bounds).min(right(self.bounds).next_down());
        let top = f64::from(bounds.y.max(self.bounds.y));
        let bottom = bottom(bounds).min(bottom(self.bounds).next_down());
        let Some(time) = self.time_axis().visible_time(left..right) else {
            return Some(Vec::new());
        };
        let value = self.value_axis().screen_to_value(self.bounds, bottom)
            ..=self.value_axis().screen_to_value(self.bounds, top);
        Some(
            self.tracks()
                .flat_map(|track| {
                    let value = &value;
                    visible_keys(track, time).iter().filter_map(move |key| {
                        value
                            .contains(&f64::from(key.position[1]))
                            .then_some(TimelineSelectId::Key(track.id, key.id.into()))
                    })
                })
                .collect(),
        )
    }

    /// Tangent picking uses the same effective control points as the drawn Bézier segments.
    pub fn hit_tangent(&self, point: [f32; 2], radius: f32) -> Option<TangentHandle> {
        if !contains(self.bounds, point) || !radius.is_finite() || radius < 0.0 {
            return None;
        }
        let [x, y] = point.map(f64::from);
        self.tangents()
            .filter_map(|handle| {
                let [hx, hy] = self.data_to_screen(handle.point);
                let clipped_x = hx.clamp(f64::from(self.bounds.x), right(self.bounds));
                let clipped_y = hy.clamp(f64::from(self.bounds.y), bottom(self.bounds));
                ((hx - clipped_x).hypot(hy - clipped_y) < f64::from(TANGENT_HANDLE_RADIUS))
                    .then_some(((x - hx).hypot(y - hy), handle))
            })
            .filter(|(distance, _)| *distance <= f64::from(radius))
            .min_by(|(left, _), (right, _)| left.total_cmp(right))
            .map(|(_, handle)| handle)
    }

    /// Yields available handles of selected visible keys on unlocked curves.
    pub fn tangents(&self) -> impl Iterator<Item = TangentHandle> + '_ {
        self.tracks()
            .filter(|track| !track.locked)
            .flat_map(move |track| {
                self.keys(track.id)
                    .iter()
                    .filter(move |key| {
                        self.timeline
                            .selection()
                            .contains(&TimelineSelectId::Key(track.id, key.id.into()))
                    })
                    .flat_map(move |key| {
                        [TangentSide::In, TangentSide::Out]
                            .into_iter()
                            .filter_map(move |side| self.tangent_handle(track.id, key.id, side))
                    })
            })
    }

    fn visible_time(&self) -> Option<TimeRange> {
        self.time_axis()
            .visible_time(f64::from(self.bounds.x)..right(self.bounds))
    }
}

pub(crate) const TANGENT_HANDLE_RADIUS: f32 = 2.6;

impl TimelineTrack {
    /// Samples the numeric track, including its outgoing Constant segments.
    pub fn sample_curve(&self, time_secs: f32) -> Option<f32> {
        self.sample_curve_f64(f64::from(time_secs))
    }

    /// Samples a numeric curve at double-precision timeline seconds, honoring held segments.
    pub fn sample_curve_f64(&self, time_secs: f64) -> Option<f32> {
        let numeric = self.numeric_track()?;
        let keys = numeric.curve.keys();
        let next = keys.partition_point(|key| key.x() < time_secs);
        if let Some((left, right)) = next
            .checked_sub(1)
            .and_then(|index| keys.get(index))
            .zip(keys.get(next))
            && time_secs < right.x()
            && numeric.held.contains(&left.id)
        {
            return Some(left.position[1]);
        }
        Some(numeric.curve.sample_f64(time_secs))
    }
}

fn visible_keys(track: &TimelineTrack, time: TimeRange) -> &[CurveKey] {
    let keys = track.curve().map_or(&[][..], |curve| curve.keys());
    let start = keys.partition_point(|key| key.x() < time.start());
    let end = keys.partition_point(|key| key.x() <= time.end());
    &keys[start..end]
}

fn segment_at(track: &NumericTrack, index: usize) -> Option<CurveSegment> {
    let points = track.curve.segment_at(index)?;
    Some(if track.held.contains(&track.curve.keys()[index].id) {
        CurveSegment::Constant {
            start: points[0],
            end: points[3],
        }
    } else {
        CurveSegment::Bezier(points)
    })
}
