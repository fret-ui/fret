use fret_render::{
    BorderWidths, ClipPolygon, Color, Corners, DrawCmd, DrawList, Icon, IconMaskIdentity, IconPath,
    IconStyle, MaterialId, QuadPaint, Rect,
};
use std::{fmt::Write as _, ops::ControlFlow, sync::PoisonError};

use crate::{
    VectorPath,
    geometry::{Bounds, Point, lerp, narrow, tolerance_or_default},
    path::{arc_steps, flatten_arc_into, flatten_cubic_into, visit_cubic},
};

use super::{
    CanvasCmd, CanvasTriangle, Painter2D, Stroke,
    commands::{Segment, Shape, visible},
    geometry::{
        bounds, circle_point, dashed, grid_axis, point_bounds, polygon_outline, polygon_triangles,
        turn, valid_rect,
    },
    path_cache::{PathGeometry, PolylineScratch, StrokeScratch},
    stroke::StrokeUnion,
};

impl Painter2D {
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
        let mut join = |start, out: &mut DrawList| {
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
        };
        let mut subpath = 0;
        let mut first = None;
        let mut previous = None;
        let closing = |index, first: Option<Point>, last| {
            first
                .filter(|&point| last == Some(point) && path.subpath_is_closed(index) == Some(true))
        };
        path.flatten(tolerance, |edge| {
            if subpath != edge.subpath_index {
                if let Some(point) = closing(subpath, first, previous) {
                    join(point, out);
                }
                subpath = edge.subpath_index;
                first = None;
                previous = None;
            }
            let [start, end] = edge.points;
            let Some(segment) = Segment::new(start, end, stroke) else {
                return;
            };
            first.get_or_insert(start);
            if previous == Some(start) {
                join(start, out);
            }
            segment.emit(out);
            previous = Some(end);
        });
        if let Some(point) = closing(subpath, first, previous) {
            join(point, out);
        }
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
                    if !valid_rect(*rect) || !line_width.is_finite() || *line_width <= 0.0 {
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
                                let stroke = Stroke {
                                    width: *line_width,
                                    color,
                                };
                                if stroke.visible()
                                    && let Some(mut segment) = Segment::new(start, end, stroke)
                                {
                                    // Both stock quads and triangles consume these axis-aligned corners.
                                    for corner in &mut segment.corners {
                                        corner[axis] = corner[axis].clamp(min, max);
                                    }
                                    visit(Shape::Line(segment));
                                }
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
                            if let Some(segment) = Segment::new(start, end, stroke) {
                                visit(Shape::Line(segment));
                            }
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
        // A single sweep trapezoid needs just one mask contour, without its diagonal.
        if let [[a, b, c], [start, end, d]] = triangles
            && a == start
            && c == end
        {
            return path_mask(std::iter::once([*a, *b, *c, *d].as_slice()), previous);
        }
        path_mask(
            triangles.iter().map(|triangle| triangle.as_slice()),
            previous,
        )
    } else {
        union.fallback_mask(points, stroke, closed, previous)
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

pub(super) fn write_contour(data: &mut String, contour: &[Point]) {
    if let Some(([x, y], rest)) = contour.split_first() {
        let _ = write!(data, "M {x} {y} ");
        for [x, y] in rest {
            let _ = write!(data, "L {x} {y} ");
        }
        data.push_str("Z ");
    }
}

pub(super) fn clipped_fill(out: &mut DrawList, clip: ClipPolygon, color: Color) {
    let bounds = clip.bounds();
    out.push_clip_polygon(clip);
    solid_quad(out, bounds, color);
    out.push(DrawCmd::PopClip);
}

pub(super) fn solid_quad(out: &mut DrawList, bounds: Rect, color: Color) {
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
