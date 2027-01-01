use super::{
    Point,
    emit::solid_quad,
    geometry::{bounds, difference, valid_rect},
    stroke::StrokeUnion,
};
use crate::VectorPath;
use fret_render::{Affine2d, Color, DrawCmd, DrawList, Rect};

/// Stroke width and tint for vector paint commands.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Stroke {
    /// Width of the stroke in logical pixels.
    pub width: f32,
    /// Linear RGBA tint.
    pub color: Color,
}

impl Default for Stroke {
    fn default() -> Self {
        Self {
            width: 1.0,
            color: Color::WHITE,
        }
    }
}

impl Stroke {
    /// Sets the full width in logical pixels and the linear RGBA tint.
    pub const fn new(width: f32, color: Color) -> Self {
        Self { width, color }
    }

    pub(super) fn visible(self) -> bool {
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

pub(super) fn visible(color: Color) -> bool {
    color.a > 0.0 && color.to_array().into_iter().all(f32::is_finite)
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Segment {
    pub corners: [Point; 4],
    pub color: Color,
    start: Point,
    end: Point,
    size: Point,
    direction: Point,
}

impl Segment {
    pub fn new(start: Point, end: Point, stroke: Stroke) -> Option<Self> {
        let [dx, dy] = difference(start, end);
        let length = dx.hypot(dy);
        if !length.is_finite() || length == 0.0 || length > f64::from(f32::MAX) {
            return None;
        }
        let direction = [dx / length, dy / length];
        let half_width = f64::from(stroke.width) * 0.5;
        let normal = [-direction[1] * half_width, direction[0] * half_width];
        let offset = |point: Point, sign: f64| {
            std::array::from_fn(|axis| (f64::from(point[axis]) + sign * normal[axis]) as f32)
        };
        let corners = [
            offset(start, -1.0),
            offset(end, -1.0),
            offset(end, 1.0),
            offset(start, 1.0),
        ];
        bounds(&corners)?;
        Some(Self {
            corners,
            color: stroke.color,
            start,
            end,
            size: [length as f32, stroke.width],
            direction: direction.map(|value| value as f32),
        })
    }

    pub fn emit(self, out: &mut DrawList) {
        if self.start[0] == self.end[0] || self.start[1] == self.end[1] {
            if let Some(bounds) = bounds(&self.corners) {
                solid_quad(out, bounds, self.color);
            }
            return;
        }
        let [cos, sin] = self.direction;
        let transform = Affine2d::from_cols([cos, sin], [-sin, cos], self.start);
        let local = Rect::new(0.0, -self.size[1] * 0.5, self.size[0], self.size[1]);
        if valid_rect(transform.bounds(local)) {
            out.push_transform(transform.matrix());
            solid_quad(out, local, self.color);
            out.push(DrawCmd::PopTransform);
        }
    }
}

pub(super) enum Shape<'points> {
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
