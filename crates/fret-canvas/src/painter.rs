//! Vector recording in surface-local logical pixels, with positive Y down.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    ops::ControlFlow,
    sync::{Mutex, PoisonError},
};

use fret_render::{
    BorderWidths, ClipPolygon, Color, Corners, DrawCmd, DrawList, Icon, IconMaskIdentity, IconPath,
    IconStyle, MaterialId, QuadPaint, Rect,
};

use super::{
    VectorPath,
    geometry::{Bounds, Point, lerp, narrow, tolerance_or_default},
    path::{arc_steps, flatten_arc_into, flatten_cubic_into, visit_cubic},
};

mod geometry;
mod stroke;
use geometry::{
    Segment, bounds, circle_point, dashed, grid_axis, point_bounds, polygon_outline,
    polygon_triangles, turn, valid_rect,
};
use stroke::StrokeUnion;

/// Stroke width and tint for vector paint commands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stroke {
    /// Width of the stroke in logical pixels.
    pub width: f32,
    /// Linear RGBA tint.
    pub color: Color,
}

impl Stroke {
    fn visible(self) -> bool {
        self.width.is_finite() && self.width > 0.0 && visible(self.color)
    }
}

/// A recorded paint operation in surface-local logical pixels.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum CanvasCmd {
    /// Connected straight segments with bevel joins.
    Polyline {
        /// Vertices in traversal order.
        points: Vec<Point>,
        /// Full width of the centered stroke.
        stroke_width: f32,
        /// Straight linear RGBA tint.
        color: Color,
        /// Connects the last vertex back to the first.
        closed: bool,
    },
    /// A single cubic Bézier stroke.
    CubicBezier {
        /// Start of the curve.
        p0: Point,
        /// Interior control point nearest the start.
        p1: Point,
        /// Interior control point nearest the end.
        p2: Point,
        /// End of the curve.
        p3: Point,
        /// Full width of the centered stroke.
        stroke_width: f32,
        /// Straight linear RGBA tint.
        color: Color,
    },
    /// A shared path stroked with the stock painter's bevel joins and butt caps.
    Path {
        /// Centerline, possibly containing multiple subpaths.
        path: VectorPath,
        /// Full width of the centered stroke.
        stroke_width: f32,
        /// Straight linear RGBA tint.
        color: Color,
    },
    /// A simple polygon in either winding, optionally with a centered outline.
    Polygon {
        /// Boundary vertices. The painter closes the final edge.
        points: Vec<Point>,
        /// Straight linear RGBA used inside the boundary.
        fill_color: Color,
        /// Optional outline drawn over the fill.
        stroke: Option<Stroke>,
    },
    /// An axis-aligned grid restricted to a rectangle.
    Grid {
        /// Extent of the grid in surface coordinates.
        rect: Rect,
        /// Distance between vertical lines.
        spacing_x: f32,
        /// Distance between horizontal lines.
        spacing_y: f32,
        /// Reference intersection from which all steps are counted.
        origin: Point,
        /// A major line every N steps, anchored at `origin`. Zero disables major lines.
        major_every: u32,
        /// Tint for ordinary grid lines.
        minor_color: Color,
        /// Tint for every major line.
        major_color: Color,
        /// Width shared by major and minor lines.
        line_width: f32,
    },
    /// An open polyline with a repeating dash pattern.
    DashedStroke {
        /// Vertices in the order along which the dash phase advances.
        points: Vec<Point>,
        /// Length of the on portion of each repeat.
        dash_len: f32,
        /// Length of the off portion of each repeat.
        gap_len: f32,
        /// Distance already traversed in the pattern at the first point.
        phase: f32,
        /// Full width of each dash.
        stroke_width: f32,
        /// Straight linear RGBA tint.
        color: Color,
    },
    /// A circular centerline with a starting angle and signed sweep.
    Arc {
        /// Center of the circle containing the arc.
        center: Point,
        /// Distance from the center to the line of the stroke.
        radius: f32,
        /// Starting angle in radians from the positive X axis.
        start_angle: f32,
        /// Radians, clockwise when positive. Sweep is clamped to one revolution.
        sweep_angle: f32,
        /// Full width of the centered arc stroke.
        stroke_width: f32,
        /// Straight linear RGBA tint.
        color: Color,
    },
    /// A filled circle with an optional centered outline.
    Circle {
        /// Center of the circle.
        center: Point,
        /// Radius of the filled region, before stroking.
        radius: f32,
        /// Straight linear RGBA fill.
        fill_color: Color,
        /// Optional outline centered on the circle edge.
        stroke: Option<Stroke>,
    },
}

/// A tessellated triangle in clockwise surface-space order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CanvasTriangle {
    /// Vertex positions in logical pixels.
    pub points: [Point; 3],
    /// Straight linear RGBA shared by all three vertices.
    pub color: Color,
}

impl CanvasTriangle {
    /// Ten little-endian `f32`s. Six surface-local XY coordinates followed by straight linear RGBA.
    pub fn material_payload(self) -> [u8; 40] {
        let mut bytes = [0; 40];
        for (dest, value) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(
            self.points
                .into_iter()
                .flatten()
                .chain(self.color.to_array()),
        ) {
            *dest = value.to_le_bytes();
        }
        bytes
    }
}

/// A reusable command recorder. Commands and their output are in paint order.
#[derive(Debug, Default)]
pub struct Painter2D {
    commands: Vec<CanvasCmd>,
    round_join: Option<Icon>,
    recycled_polylines: Vec<Vec<Point>>,
    stroke: Mutex<StrokeScratch>,
}

#[derive(Debug, Default)]
struct StrokeScratch {
    points: Vec<Point>,
    polyline: PolylineScratch,
    paths: PathCache,
    polygon: PolygonScratch,
}

#[derive(Debug, Default)]
struct PolygonScratch {
    outline: Vec<Point>,
    triangles: Vec<[Point; 3]>,
}

#[derive(Debug, Default)]
struct PolylineScratch {
    run: Vec<Point>,
    union: StrokeUnion,
}

enum Shape<'points> {
    Line(Segment),
    Polygon(&'points [Point], Color),
    JoinedStroke {
        points: &'points [Point],
        stroke: Stroke,
        closed: bool,
        union: &'points mut StrokeUnion,
    },
    Circle(Point, f32, Color, Option<Stroke>),
}

#[derive(Debug, Default)]
struct PathCache {
    tolerance: f64,
    entries: Vec<PathCacheEntry>,
    geometry_bytes: usize,
    uncached_masks: BTreeMap<usize, IconMaskIdentity>,
}

const PATH_CACHE_ENTRIES: usize = 2048;
const PATH_CACHE_BYTES: usize = 4 * 1024 * 1024;
const PATH_CACHE_RETAINED_SLOTS: usize = 128;
const RECYCLED_POLYLINE_BYTES: usize = 128 * 1024;

#[derive(Debug)]
enum PathCacheEntry {
    Uncached,
    Cached(Option<PathGeometry>),
}

#[derive(Debug)]
enum PathGeometry {
    Clip(ClipPolygon),
    Mask(Icon),
}

impl PathGeometry {
    fn emit(&self, out: &mut DrawList, color: Color) {
        match self {
            Self::Clip(clip) => clipped_fill(out, clip.clone(), color),
            Self::Mask(icon) => out.push_icon(icon, icon.view_box(), color),
        }
    }

    fn heap_bytes(&self) -> usize {
        match self {
            Self::Clip(_) => 0,
            Self::Mask(icon) => icon.estimated_heap_bytes(),
        }
    }
}

impl PathCache {
    fn clear(&mut self) {
        self.entries.clear();
        self.entries.shrink_to(PATH_CACHE_RETAINED_SLOTS);
        self.geometry_bytes = 0;
        self.uncached_masks.clear();
    }

    fn emit(
        &mut self,
        next: &mut usize,
        out: &mut DrawList,
        color: Color,
        build: impl FnOnce(Option<IconMaskIdentity>) -> Option<PathGeometry>,
    ) {
        // At a fixed tolerance, existing commands visit the same slots even after a push.
        let index = *next;
        *next += 1;
        if let Some(PathCacheEntry::Cached(geometry)) = self.entries.get(index) {
            if let Some(geometry) = geometry {
                geometry.emit(out, color);
            }
            return;
        }
        let geometry = build(self.uncached_masks.get(&index).copied());
        let bytes = self
            .geometry_bytes
            .saturating_add(geometry.as_ref().map_or(0, PathGeometry::heap_bytes));
        // Reserve the bounded slot array in the estimate, allowing later cheap slots to
        // enter the cache even when an earlier expensive path bypasses it.
        let cache_payload = index < PATH_CACHE_ENTRIES
            && bytes <= PATH_CACHE_BYTES - PATH_CACHE_ENTRIES * size_of::<PathCacheEntry>();
        if !cache_payload && let Some(PathGeometry::Mask(icon)) = &geometry {
            self.uncached_masks.insert(index, icon.mask_identity());
        }
        if let Some(geometry) = &geometry {
            geometry.emit(out, color);
        }
        if index < PATH_CACHE_ENTRIES {
            if index == self.entries.len() {
                self.entries.push(PathCacheEntry::Uncached);
            }
            if cache_payload {
                self.geometry_bytes = bytes;
                self.entries[index] = PathCacheEntry::Cached(geometry);
            }
        }
    }
}

impl Painter2D {
    /// Creates an empty command recorder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a command at the end of the current paint order.
    pub fn push(&mut self, command: CanvasCmd) {
        self.commands.push(command);
    }

    /// Records a polyline using point storage retained from the previous frame when available.
    pub fn push_polyline(
        &mut self,
        points: impl IntoIterator<Item = Point>,
        stroke: Stroke,
        closed: bool,
    ) {
        let mut storage = self.recycled_polylines.pop().unwrap_or_default();
        storage.extend(points);
        self.push(CanvasCmd::Polyline {
            points: storage,
            stroke_width: stroke.width,
            color: stroke.color,
            closed,
        });
    }

    /// Recorded commands in paint order.
    pub fn commands(&self) -> &[CanvasCmd] {
        &self.commands
    }

    /// Removes all commands and retains storage for typical strokes. Unusually large
    /// stroke-union scratch buffers are trimmed.
    pub fn clear(&mut self) {
        self.recycled_polylines.clear();
        let mut remaining = RECYCLED_POLYLINE_BYTES;
        for command in self.commands.drain(..).rev() {
            if let CanvasCmd::Polyline { mut points, .. } = command {
                let bytes = points.capacity() * size_of::<Point>() + size_of::<Vec<Point>>();
                if points.is_empty()
                    || points.capacity() > points.len().max(4).saturating_mul(4)
                    || bytes > remaining
                {
                    continue;
                }
                remaining -= bytes;
                points.clear();
                self.recycled_polylines.push(points);
            }
        }
        let scratch = self
            .stroke
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        scratch.paths.clear();
        scratch.polyline.union.trim_idle();
    }

    /// Appends nondegenerate clockwise triangles to caller-owned storage.
    /// Polylines have bevel joins and butt caps. Tolerance is measured in logical pixels.
    /// Use [`Self::emit_draw_list`] to include stroked subpaths that exceed the union work budget.
    pub fn tessellate(&self, tolerance: f32, out: &mut Vec<CanvasTriangle>) {
        self.visit_triangles(tolerance, |triangle, _| out.push(triangle));
    }

    /// Emits one three-vertex `CustomMaterial` draw per triangle. The caller's vertex-pulling
    /// pipeline reads `CanvasTriangle::material_payload` and applies the Fret frame and clip ABI.
    /// Stroked subpaths that exceed the union work budget are skipped.
    pub fn emit_material(&self, out: &mut DrawList, material: MaterialId, tolerance: f32) {
        self.visit_triangles(tolerance, |triangle, bounds| {
            out.push_material(bounds, material, &triangle.material_payload(), 1.0, 3);
        });
    }

    /// Emits independent butt-capped segments from caller-owned points without recording commands.
    pub fn emit_segments(
        out: &mut DrawList,
        segments: impl IntoIterator<Item = [Point; 2]>,
        stroke: Stroke,
    ) {
        if !stroke.visible() {
            return;
        }
        for [start, end] in segments {
            if let Some(segment) = Segment::new(start, end, stroke) {
                segment.emit(out);
            }
        }
    }

    /// Streams a changing centerline as butt-capped chords with round joins. All joins
    /// share a single immutable mask, independent of the coordinates and stroke width.
    /// Chords and joins composite in order. Use [`Self::emit_path`] for single coverage.
    pub fn emit_dynamic_path(
        &mut self,
        path: &VectorPath,
        stroke: Stroke,
        tolerance: f32,
        out: &mut DrawList,
    ) {
        if !stroke.visible() {
            return;
        }
        let mut previous = None;
        path.flatten(tolerance, |edge| {
            let [start, end] = edge.points;
            let Some(segment) = Segment::new(start, end, stroke) else {
                return;
            };
            if previous == Some((edge.subpath_index, start)) {
                let join = self.round_join.get_or_insert_with(|| {
                    Icon::new_with_mask_identity(
                        [IconPath::new(
                            "M1 0 A1 1 0 1 1 1 2 A1 1 0 1 1 1 0 Z",
                            IconStyle::Fill,
                        )],
                        Rect::new(0.0, 0.0, 2.0, 2.0),
                        None,
                    )
                });
                if let Some(bounds) = circle_bounds(start, stroke.width * 0.5) {
                    out.push_icon(join, bounds, stroke.color);
                }
            }
            segment.emit(out);
            previous = Some((edge.subpath_index, end));
        });
    }

    /// Immediately emits a borrowed centerline using the recorder's stroke scratch.
    /// The caller can retain the resulting draw list across frames and reuse the
    /// same path builder for the next stroke. Recorded commands are untouched.
    pub fn emit_path(
        &mut self,
        path: &VectorPath,
        stroke: Stroke,
        tolerance: f32,
        out: &mut DrawList,
    ) {
        if !stroke.visible() {
            return;
        }
        let scratch = self
            .stroke
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        stroke_path(
            path,
            tolerance,
            stroke,
            &mut scratch.points,
            &mut scratch.polyline,
            &mut |shape| match shape {
                Shape::Line(segment) => segment.emit(out),
                Shape::JoinedStroke {
                    points,
                    stroke,
                    closed,
                    union,
                } => {
                    if let Some(icon) = joined_mask(union, points, stroke, closed, None) {
                        out.push_icon(&icon, icon.view_box(), stroke.color);
                    }
                }
                Shape::Polygon(..) | Shape::Circle(..) => unreachable!("centerline stroke"),
            },
        );
    }

    /// Emits stock SDF quads, polygon clips, and single-coverage path masks. Wrap the call in a
    /// pane clip if the strokes must stay within the viewport.
    /// Repeated calls at the same tolerance reuse path mask identities until [`Self::clear`].
    pub fn emit_draw_list(&self, out: &mut DrawList, tolerance: f32) {
        let mut scratch = self.stroke.lock().unwrap_or_else(PoisonError::into_inner);
        let StrokeScratch {
            points,
            polyline,
            paths,
            polygon,
        } = &mut *scratch;
        let effective_tolerance = tolerance_or_default(tolerance);
        if paths.tolerance != effective_tolerance {
            paths.clear();
            paths.tolerance = effective_tolerance;
        }
        let mut next = 0;
        self.walk(tolerance, points, polyline, |shape| match shape {
            Shape::Line(segment) => segment.emit(out),
            Shape::Polygon(points, color) => {
                if let Some(clip) = ClipPolygon::new(points) {
                    clipped_fill(out, clip, color);
                } else {
                    paths.emit(&mut next, out, color, |previous| {
                        let outline = &mut polygon.outline;
                        polygon_outline(points, outline);
                        if let Some(clip) = ClipPolygon::new(outline) {
                            Some(PathGeometry::Clip(clip))
                        } else if outline.len() >= 3 {
                            path_mask(std::iter::once(outline.as_slice()), previous)
                                .map(PathGeometry::Mask)
                        } else {
                            None
                        }
                    });
                }
            }
            Shape::JoinedStroke {
                points,
                stroke,
                closed,
                union,
            } => {
                paths.emit(&mut next, out, stroke.color, |previous| {
                    joined_mask(union, points, stroke, closed, previous).map(PathGeometry::Mask)
                });
            }
            Shape::Circle(center, radius, color, stroke) => {
                let outer = radius + stroke.map_or(0.0, |stroke| stroke.width * 0.5);
                let Some(bounds) = circle_bounds(center, outer) else {
                    return;
                };
                let width = stroke.map_or(0.0, |stroke| stroke.width.min(outer));
                out.push_quad(
                    bounds,
                    color,
                    BorderWidths::all(width),
                    1.0,
                    QuadPaint::default().with(|paint| {
                        paint.border_color =
                            stroke.map_or(Color::TRANSPARENT, |stroke| stroke.color);
                        paint.corners = Corners::all(outer);
                        paint.decoration = None;
                    }),
                );
            }
        });
    }

    fn visit_triangles(&self, tolerance: f32, mut visit: impl FnMut(CanvasTriangle, Rect)) {
        let mut scratch = self.stroke.lock().unwrap_or_else(PoisonError::into_inner);
        let StrokeScratch {
            points,
            polyline,
            polygon,
            ..
        } = &mut *scratch;
        self.walk(tolerance, points, polyline, |shape| {
            let mut emit = |mut points: [Point; 3], color| {
                let winding = turn(points[0], points[1], points[2]);
                if winding == 0.0 {
                    return;
                }
                if winding < 0.0 {
                    points.swap(1, 2);
                }
                if let Some(bounds) = bounds(&points) {
                    visit(CanvasTriangle { points, color }, bounds);
                }
            };
            match shape {
                Shape::Line(segment) => {
                    let [first, second, third, fourth] = segment.corners;
                    emit([first, second, third], segment.color);
                    emit([first, third, fourth], segment.color);
                }
                Shape::Polygon(points, color) => {
                    polygon_outline(points, &mut polygon.outline);
                    polygon_triangles(&mut polygon.outline, &mut polygon.triangles);
                    for &triangle in &polygon.triangles {
                        emit(triangle, color);
                    }
                }
                Shape::JoinedStroke {
                    points,
                    stroke,
                    closed,
                    union,
                } => {
                    if let Some(triangles) = union.joined_triangles(points, stroke, closed) {
                        for &triangle in triangles {
                            emit(triangle, stroke.color);
                        }
                    }
                }
                Shape::Circle(center, radius, fill, stroke) => {
                    let outer = radius + stroke.map_or(0.0, |stroke| stroke.width * 0.5);
                    if circle_bounds(center, outer).is_none() {
                        return;
                    }
                    let count = arc_steps(
                        f64::from(outer),
                        std::f64::consts::TAU,
                        tolerance_or_default(tolerance),
                    )
                    .max(3);
                    let inner = stroke.map_or(outer, |stroke| (outer - stroke.width).max(0.0));
                    for index in 0..count {
                        let pair = [index, (index + 1) % count]
                            .map(|index| std::f64::consts::TAU * index as f64 / count as f64);
                        let [outer_a, outer_b] =
                            pair.map(|angle| circle_point(center, outer, angle));
                        if visible(fill) {
                            emit([center, outer_a, outer_b], fill);
                        }
                        if let Some(stroke) = stroke {
                            let [inner_a, inner_b] =
                                pair.map(|angle| circle_point(center, inner, angle));
                            emit([inner_a, outer_a, outer_b], stroke.color);
                            emit([inner_a, outer_b, inner_b], stroke.color);
                        }
                    }
                }
            }
        });
    }

    fn walk(
        &self,
        tolerance: f32,
        flattened: &mut Vec<Point>,
        scratch: &mut PolylineScratch,
        mut visit: impl FnMut(Shape<'_>),
    ) {
        for command in self.commands() {
            let mut line = |start, end, stroke| {
                if let Some(segment) = Segment::new(start, end, stroke) {
                    visit(Shape::Line(segment));
                }
            };
            match command {
                CanvasCmd::Polyline {
                    points,
                    stroke_width,
                    color,
                    closed,
                } => {
                    polyline(
                        points,
                        Stroke {
                            width: *stroke_width,
                            color: *color,
                        },
                        *closed,
                        scratch,
                        &mut visit,
                    );
                }
                CanvasCmd::CubicBezier {
                    p0,
                    p1,
                    p2,
                    p3,
                    stroke_width,
                    color,
                } => {
                    let stroke = Stroke {
                        width: *stroke_width,
                        color: *color,
                    };
                    if stroke.visible() {
                        flatten_cubic_into([*p0, *p1, *p2, *p3], tolerance, flattened);
                        polyline(flattened, stroke, false, scratch, &mut visit);
                    }
                }
                CanvasCmd::Path {
                    path,
                    stroke_width,
                    color,
                } => {
                    let stroke = Stroke {
                        width: *stroke_width,
                        color: *color,
                    };
                    if stroke.visible() {
                        stroke_path(path, tolerance, stroke, flattened, scratch, &mut visit);
                    }
                }
                CanvasCmd::Polygon {
                    points,
                    fill_color,
                    stroke,
                } => {
                    if visible(*fill_color) {
                        visit(Shape::Polygon(points, *fill_color));
                    }
                    if let Some(stroke) = stroke {
                        polyline(points, *stroke, true, scratch, &mut visit);
                    }
                }
                CanvasCmd::Grid {
                    rect,
                    spacing_x,
                    spacing_y,
                    origin,
                    major_every,
                    minor_color,
                    major_color,
                    line_width,
                } => {
                    if !valid_rect(*rect) {
                        continue;
                    }
                    let right = rect.x + rect.width;
                    let bottom = rect.y + rect.height;
                    for (axis, (min, max, spacing)) in
                        [(rect.x, right, *spacing_x), (rect.y, bottom, *spacing_y)]
                            .into_iter()
                            .enumerate()
                    {
                        grid_axis(
                            min,
                            max,
                            origin[axis],
                            spacing,
                            *major_every,
                            |tick, major| {
                                let color = if major { *major_color } else { *minor_color };
                                let (start, end) = if axis == 0 {
                                    ([tick, rect.y], [tick, bottom])
                                } else {
                                    ([rect.x, tick], [right, tick])
                                };
                                line(
                                    start,
                                    end,
                                    Stroke {
                                        width: *line_width,
                                        color,
                                    },
                                );
                            },
                        );
                    }
                }
                CanvasCmd::DashedStroke {
                    points,
                    dash_len,
                    gap_len,
                    phase,
                    stroke_width,
                    color,
                } => {
                    let stroke = Stroke {
                        width: *stroke_width,
                        color: *color,
                    };
                    if stroke.visible() {
                        dashed(points, *dash_len, *gap_len, *phase, |start, end| {
                            line(start, end, stroke)
                        });
                    }
                }
                CanvasCmd::Arc {
                    center,
                    radius,
                    start_angle,
                    sweep_angle,
                    stroke_width,
                    color,
                } => {
                    let stroke = Stroke {
                        width: *stroke_width,
                        color: *color,
                    };
                    if stroke.visible() {
                        flatten_arc_into(
                            *center,
                            *radius,
                            *start_angle,
                            *sweep_angle,
                            tolerance,
                            flattened,
                        );
                        let closed = flattened.len() > 2 && flattened.first() == flattened.last();
                        polyline(flattened, stroke, closed, scratch, &mut visit);
                    }
                }
                CanvasCmd::Circle {
                    center,
                    radius,
                    fill_color,
                    stroke,
                } => {
                    let stroke = stroke.filter(|stroke| stroke.visible());
                    if radius.is_finite()
                        && *radius > 0.0
                        && (visible(*fill_color) || stroke.is_some())
                    {
                        let fill = if visible(*fill_color) {
                            *fill_color
                        } else {
                            Color::TRANSPARENT
                        };
                        visit(Shape::Circle(*center, *radius, fill, stroke));
                    }
                }
            }
        }
    }
}

/// Visits the visible chords of a cubic in order. The visitor can stop at any chord.
/// Coordinates and tolerance use the same units as `clip`.
pub fn visit_clipped_cubic<B>(
    cubic: [Point; 4],
    tolerance: f32,
    clip: Rect,
    mut visit: impl FnMut([Point; 2]) -> ControlFlow<B>,
) -> ControlFlow<B> {
    let Some(clip) = Bounds::from_rect(clip) else {
        return ControlFlow::Continue(());
    };
    visit_cubic(cubic, tolerance, |edge| match clip.clip_line(edge) {
        Some(range) => visit(range.map(|t| narrow(lerp(edge[0], edge[1], t)))),
        None => ControlFlow::Continue(()),
    })
}

fn stroke_path(
    path: &VectorPath,
    tolerance: f32,
    stroke: Stroke,
    points: &mut Vec<Point>,
    scratch: &mut PolylineScratch,
    visit: &mut impl FnMut(Shape<'_>),
) {
    points.clear();
    let mut previous = 0;
    path.flatten(tolerance, |edge| {
        if edge.subpath_index != previous {
            polyline(
                points,
                stroke,
                path.subpath_is_closed(previous).unwrap_or(false),
                scratch,
                visit,
            );
            points.clear();
            previous = edge.subpath_index;
        }
        if points.is_empty() {
            points.push(edge.points[0]);
        }
        points.push(edge.points[1]);
    });
    polyline(
        points,
        stroke,
        path.subpath_is_closed(previous).unwrap_or(false),
        scratch,
        visit,
    );
}

fn visible(color: Color) -> bool {
    color.a > 0.0 && color.to_array().into_iter().all(f32::is_finite)
}

fn polyline(
    points: &[Point],
    stroke: Stroke,
    closed: bool,
    scratch: &mut PolylineScratch,
    visit: &mut impl FnMut(Shape<'_>),
) {
    if !stroke.visible() {
        return;
    }
    for run in points.split(|point| !point.iter().all(|coord| coord.is_finite())) {
        let path = &mut scratch.run;
        path.clear();
        path.extend_from_slice(run);
        path.dedup();
        let closed = closed && run.len() == points.len();
        if closed && path.len() > 2 && path.first() == path.last() {
            path.pop();
        }
        match path.as_slice() {
            [start, end] => {
                if let Some(segment) = Segment::new(*start, *end, stroke) {
                    visit(Shape::Line(segment));
                }
            }
            [_, _, _, ..] => {
                visit(Shape::JoinedStroke {
                    points: path,
                    stroke,
                    closed,
                    union: &mut scratch.union,
                });
            }
            _ => (),
        }
    }
}

fn joined_mask(
    union: &mut StrokeUnion,
    points: &[Point],
    stroke: Stroke,
    closed: bool,
    previous: Option<IconMaskIdentity>,
) -> Option<Icon> {
    if let Some(triangles) = union.joined_triangles(points, stroke, closed) {
        path_mask(
            triangles.iter().map(|triangle| triangle.as_slice()),
            previous,
        )
    } else {
        union.fallback_mask(points, closed, previous)
    }
}

/// A single nonzero fill accumulates geometric coverage before applying the tint. Shared mesh
/// edges cancel within the compound path, including where multiple triangles meet one edge.
fn path_mask<'points>(
    contours: impl Iterator<Item = &'points [Point]> + Clone,
    previous: Option<IconMaskIdentity>,
) -> Option<Icon> {
    let bounds = point_bounds(contours.clone().flatten().copied())?;
    let mut data = String::new();
    for contour in contours {
        write_contour(&mut data, contour);
    }
    Some(Icon::new_with_mask_identity(
        [IconPath::new(data, IconStyle::Fill)],
        bounds,
        previous,
    ))
}

fn write_contour(data: &mut String, contour: &[Point]) {
    if let Some(([x, y], rest)) = contour.split_first() {
        let _ = write!(data, "M {x} {y} ");
        for [x, y] in rest {
            let _ = write!(data, "L {x} {y} ");
        }
        data.push_str("Z ");
    }
}

fn clipped_fill(out: &mut DrawList, clip: ClipPolygon, color: Color) {
    let bounds = clip.bounds();
    out.push_clip_polygon(clip);
    solid_quad(out, bounds, color);
    out.push(DrawCmd::PopClip);
}

fn solid_quad(out: &mut DrawList, bounds: Rect, color: Color) {
    out.push_quad(
        bounds,
        color,
        BorderWidths::default(),
        1.0,
        QuadPaint::default(),
    );
}

fn circle_bounds(center: Point, radius: f32) -> Option<Rect> {
    let [x, y] = center;
    bounds(&[[x - radius, y - radius], [x + radius, y + radius]])
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_render::IconId;

    #[test]
    fn legacy_polylines_only_recycle_within_budget_and_last_frame_demand() {
        let mut painter = Painter2D::new();
        let push_legacy = |painter: &mut Painter2D, points| {
            painter.push(CanvasCmd::Polyline {
                points,
                stroke_width: 1.0,
                color: Color::WHITE,
                closed: false,
            });
        };
        let large = RECYCLED_POLYLINE_BYTES / size_of::<Point>();
        for _ in 0..3 {
            for _ in 0..8 {
                push_legacy(&mut painter, vec![[0.0, 0.0]; large / 2]);
            }
            push_legacy(&mut painter, vec![[0.0, 0.0]; large]);
            painter.clear();
            let bytes: usize = painter
                .recycled_polylines
                .iter()
                .map(|points| points.capacity() * size_of::<Point>() + size_of::<Vec<Point>>())
                .sum();
            assert!(bytes > 0 && bytes <= RECYCLED_POLYLINE_BYTES);
        }
        push_legacy(&mut painter, vec![[0.0, 0.0]; 2]);
        painter.clear();
        assert_eq!(painter.recycled_polylines.len(), 1);
        assert_eq!(painter.recycled_polylines[0].capacity(), 2);
        painter.clear();
        assert!(painter.recycled_polylines.is_empty());
    }

    fn icon_ids(list: &DrawList) -> Vec<IconId> {
        list.icons().iter().map(Icon::id).collect()
    }

    #[test]
    fn over_budget_repeated_stroke_rasterizes_opaque_ink() {
        use fret_render::raster::{IconRasterSize, IconRasterizer, RasterImage};

        let mut painter = Painter2D::new();
        painter.push(CanvasCmd::Polyline {
            points: (0..=32_768)
                .map(|i| [if i % 2 == 0 { 0.0 } else { 32.0 }, 4.0])
                .collect(),
            stroke_width: 4.0,
            color: Color::WHITE,
            closed: false,
        });
        let mut list = DrawList::new();
        painter.emit_draw_list(&mut list, 0.25);
        let [icon] = list.icons() else {
            panic!("expected a single stroke mask");
        };
        let mut mask = RasterImage::default();
        let size = IconRasterSize::new(icon, icon.view_box(), [1.0; 2], 64).unwrap();
        assert!(IconRasterizer::default().render(icon, size, &mut mask));
        assert_eq!(mask.data[2 * 32 + 16], 255);
        assert_eq!(icon.paths().len(), 1);
        assert_eq!(icon.paths()[0].data.matches('M').count(), 1);
    }

    #[test]
    fn over_budget_straight_stroke_has_no_raster_seams() {
        use fret_render::raster::{IconRasterSize, IconRasterizer, RasterImage};

        let mut painter = Painter2D::new();
        painter.push(CanvasCmd::Polyline {
            points: (0..=32_768)
                .map(|i| [i as f32 * (528.0 / 32_768.0), 4.0])
                .collect(),
            stroke_width: 4.0,
            color: Color::WHITE,
            closed: false,
        });
        let mut list = DrawList::new();
        painter.emit_draw_list(&mut list, 0.25);
        let [icon] = list.icons() else {
            panic!("expected a single stroke mask");
        };
        let mut mask = RasterImage::default();
        let size = IconRasterSize::new(icon, icon.view_box(), [1.0; 2], 1024).unwrap();
        assert!(IconRasterizer::default().render(icon, size, &mut mask));
        assert_eq!(mask.placement.width, 528);
        let middle = &mask.data[2 * 528..3 * 528];
        assert_eq!(middle[16], 255, "coverage at x = 16.5");
        assert!(middle.iter().all(|&coverage| coverage == 255));
    }

    #[test]
    fn path_cache_limits_entries_and_bytes_and_releases_peak_slots() {
        let mut cache = PathCache::default();
        let mut list = DrawList::new();
        let mut next = 0;
        let too_large = "M0 0H1V1H0Z ".repeat(PATH_CACHE_BYTES / 12 + 1);
        cache.emit(&mut next, &mut list, Color::WHITE, |_| {
            Some(PathGeometry::Mask(Icon::new([IconPath::new(
                too_large,
                IconStyle::Fill,
            )])))
        });
        assert!(matches!(cache.entries[0], PathCacheEntry::Uncached));
        assert_eq!(list.icons().len(), 1);
        let icon = Icon::new([IconPath::new("M0 0H1V1H0Z", IconStyle::Fill)]);
        cache.emit(&mut next, &mut list, Color::WHITE, |_| {
            Some(PathGeometry::Mask(icon.clone()))
        });
        while next <= PATH_CACHE_ENTRIES {
            cache.emit(&mut next, &mut list, Color::WHITE, |_| None);
        }
        assert_eq!(cache.entries.len(), PATH_CACHE_ENTRIES);
        assert_eq!(cache.geometry_bytes, icon.estimated_heap_bytes());
        next = 1;
        list.clear();
        cache.emit(&mut next, &mut list, Color::BLACK, |_| {
            panic!("rebuild of cached path")
        });
        assert_eq!(icon_ids(&list), [icon.id()]);
        cache.clear();
        assert_eq!(cache.geometry_bytes, 0);
        assert!(cache.entries.capacity() <= PATH_CACHE_RETAINED_SLOTS);
    }

    #[test]
    fn painter_reuses_mask_ids_beyond_the_payload_cache() {
        let mut painter = Painter2D::new();
        for index in 0..2101 {
            let x = index as f32 * 8.0;
            painter.push(CanvasCmd::Polyline {
                points: vec![[x, 0.0], [x + 4.0, 0.0], [x + 4.0, 4.0]],
                stroke_width: 1.0,
                color: Color::WHITE,
                closed: false,
            });
        }
        let mut list = DrawList::new();
        painter.emit_draw_list(&mut list, 0.25);
        let expected = icon_ids(&list);
        assert_eq!(expected.len(), 2101);
        assert!(expected.windows(2).all(|pair| pair[0] != pair[1]));
        for _ in 0..2 {
            list.clear();
            painter.emit_draw_list(&mut list, 0.25);
            assert_eq!(icon_ids(&list), expected);
        }
        let scratch = painter.stroke.lock().unwrap();
        assert_eq!(scratch.paths.entries.len(), PATH_CACHE_ENTRIES);
        assert_eq!(
            scratch.paths.uncached_masks.len(),
            2101 - PATH_CACHE_ENTRIES
        );
    }

    #[test]
    fn painter_reuses_static_path_mask_ids_and_keeps_draw_tints() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Painter2D>();

        let mut builder = super::super::PathBuilder::new();
        builder
            .move_to([0.0, 0.0])
            .cubic_to([0.0, 20.0], [20.0, 20.0], [20.0, 0.0]);
        let path = CanvasCmd::Path {
            path: builder.build(),
            stroke_width: 2.0,
            color: Color::WHITE,
        };
        let polygon = CanvasCmd::Polygon {
            points: vec![
                [0.0, 0.0],
                [8.0, 0.0],
                [8.0, 4.0],
                [4.0, 4.0],
                [4.0, 8.0],
                [0.0, 8.0],
            ],
            fill_color: Color::BLACK,
            stroke: None,
        };
        let mut painter = Painter2D::new();
        painter.push(path.clone());
        painter.push(polygon.clone());
        let mut list = DrawList::new();
        painter.emit_draw_list(&mut list, 0.25);
        let expected = icon_ids(&list);
        assert_eq!(expected.len(), 2);
        assert!(
            matches!(list.commands(), [DrawCmd::GlyphRun { color: first, .. }, DrawCmd::GlyphRun { color: second, .. }]
            if *first == Color::WHITE && *second == Color::BLACK)
        );
        for tolerance in [0.25, f32::NAN] {
            list.clear();
            painter.emit_draw_list(&mut list, tolerance);
            assert_eq!(icon_ids(&list), expected);
        }

        painter.push(polygon);
        list.clear();
        painter.emit_draw_list(&mut list, 0.25);
        assert_eq!(&icon_ids(&list)[..2], expected.as_slice());
        assert_eq!(list.icons().len(), 3);

        list.clear();
        painter.emit_draw_list(&mut list, 2.0);
        let coarse = icon_ids(&list);
        assert_ne!(coarse[0], expected[0]);
        list.clear();
        painter.emit_draw_list(&mut list, 2.0);
        assert_eq!(icon_ids(&list), coarse);

        painter.clear();
        painter.push(path);
        list.clear();
        painter.emit_draw_list(&mut list, 2.0);
        assert_eq!(list.icons().len(), 1);
        assert_ne!(list.icons()[0].id(), coarse[0]);
    }
}
