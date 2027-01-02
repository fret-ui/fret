//! Parent-relative layout geometry and its forward surface projection.

use crate::tree::NodeCapabilities as Caps;
use fret_render::{
    Affine2d, BorderWidths, ClipBox, ClipContour, ClipPolygon, Corners, Homography2d, PixelSnap,
    Rect,
};
use rustc_hash::FxHashMap;
use slotmap::SparseSecondaryMap;

use crate::{
    DirtyFlags, FlipMode, NodeId, UiTree,
    layout::Overflow,
    tree::{DenseColumn, release_column, update_sparse},
    value::update,
};

pub(crate) type Matrix4 = [[f32; 4]; 4];

const NEAR_W: f64 = 1.0e-4_f32 as f64;

pub(crate) fn multiply_matrices(left: Matrix4, right: Matrix4) -> Matrix4 {
    right.map(|[x, y, z, w]| {
        std::array::from_fn(|row| {
            left[0][row] * x + left[1][row] * y + left[2][row] * z + left[3][row] * w
        })
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum TransformSpace {
    Affine(Affine2d),
    Projective(Matrix4),
}

impl TransformSpace {
    pub(crate) const IDENTITY: Self = Self::Affine(Affine2d::IDENTITY);

    pub(crate) fn compose(self, rhs: Self) -> Self {
        match (self, rhs) {
            (Self::Affine(left), Self::Affine(right)) => Self::Affine(left.compose(right)),
            _ => Self::Projective(multiply_matrices(self.matrix(), rhs.matrix())),
        }
    }

    pub(crate) fn matrix(self) -> Matrix4 {
        match self {
            Self::Affine(affine) => affine.matrix(),
            Self::Projective(matrix) => matrix,
        }
    }

    pub(crate) fn affine(self) -> Option<Affine2d> {
        match self {
            Self::Affine(value) => Some(value),
            Self::Projective(_) => None,
        }
    }

    pub(crate) fn snap_affine(self) -> Option<Affine2d> {
        match self {
            Self::Affine(affine) => Some(affine),
            Self::Projective([x, y, _, offset])
                if x[3] == 0.0 && y[3] == 0.0 && offset[3] == 1.0 =>
            {
                Some(Affine2d::from_cols(
                    [x[0], x[1]],
                    [y[0], y[1]],
                    [offset[0], offset[1]],
                ))
            }
            Self::Projective(_) => None,
        }
    }

    pub(crate) fn axis_aligned_affine(self) -> Option<Affine2d> {
        let affine = self.snap_affine()?;
        let [a, b, c, d, e, f] = affine.to_cols_array();
        if ![a, b, c, d, e, f].into_iter().all(f32::is_finite) {
            return None;
        }
        let det = a * d - b * c;
        let scale = a.abs().max(d.abs()).max(1.0);
        (det.is_finite()
            && det.abs() >= 1e-6
            && a.abs() >= 1e-5
            && d.abs() >= 1e-5
            && b.abs() <= 1e-5 * scale
            && c.abs() <= 1e-5 * scale)
            .then_some(affine)
    }

    pub(crate) fn homography(self) -> Homography2d {
        match self {
            Self::Affine(affine) => Homography2d::from_affine(affine),
            Self::Projective(matrix) => Homography2d::from_mat4_z0(matrix),
        }
    }

    pub(crate) fn bounds(self, bounds: Rect) -> Option<Rect> {
        match self {
            Self::Affine(affine) => Some(affine.bounds(bounds)),
            Self::Projective(_) => self.homography().bounds(bounds),
        }
    }

    pub(crate) fn point(self, point: [f32; 2]) -> Option<[f32; 2]> {
        match self {
            Self::Affine(affine) => Some(affine.point(point)),
            Self::Projective(_) => self.homography().point(point),
        }
    }

    pub(crate) fn unproject(self, point: [f32; 2]) -> Option<[f32; 2]> {
        match self {
            Self::Affine(affine) => Some(affine.inverse(1e-6)?.point(point)),
            Self::Projective(_) => self.homography().unproject(point),
        }
    }

    pub(crate) fn contour_bounds(self, contour: ClipContour<'_>) -> Option<Rect> {
        if contour.is_empty() {
            return None;
        }
        match self {
            Self::Affine(affine) => Some(contour.coarse_bounds(affine)),
            Self::Projective(_) if contour.axes == [true; 2] => self.bounds(contour.bounds),
            Self::Projective(_) => Some(ClipContour::UNBOUNDED),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct FlipProjection {
    pub(crate) bounds: Rect,
    pub(crate) mode: FlipMode,
}

/// Identifies corresponding layout boxes within one presenting surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SharedElementKey(u64);

impl SharedElementKey {
    /// Creates a key from a caller-assigned number.
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Hashes a name's UTF-8 bytes with deterministic 64-bit FNV-1a.
    pub const fn from_str_hash(name: &str) -> Self {
        let bytes = name.as_bytes();
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let mut index = 0;
        while index < bytes.len() {
            hash = (hash ^ bytes[index] as u64).wrapping_mul(0x0100_0000_01b3);
            index += 1;
        }
        Self(hash)
    }

    /// Returns the underlying key value.
    pub const fn raw(self) -> u64 {
        self.0
    }
}

impl FlipProjection {
    fn redraw_bounds(self, layout: Rect) -> Rect {
        if self.mode == FlipMode::Redraw {
            Rect::new(layout.x, layout.y, self.bounds.width, self.bounds.height)
        } else {
            layout
        }
    }

    pub(crate) fn affine(self, layout: Rect, redraw: bool) -> Affine2d {
        let [x, y] = [layout.x, layout.y];
        let [sx, sy] = if redraw && self.mode == FlipMode::Redraw {
            [1.0; 2]
        } else {
            [
                self.bounds.width / layout.width,
                self.bounds.height / layout.height,
            ]
        };
        Affine2d::from_cols(
            [sx, 0.0],
            [0.0, sy],
            [self.bounds.x - x * sx, self.bounds.y - y * sy],
        )
    }
}

pub(crate) type PaintProjection = (Rect, Option<TransformSpace>);

#[derive(Debug, Clone, Copy)]
pub(crate) struct ProjectionSpace {
    pub(crate) world: TransformSpace,
    pub(crate) preserve_pixel_edges: bool,
    endpoints: Option<[TransformSpace; 2]>,
}

impl ProjectionSpace {
    pub(crate) const fn new(world: TransformSpace) -> Self {
        Self {
            world,
            preserve_pixel_edges: false,
            endpoints: None,
        }
    }

    pub(crate) const fn has_endpoints(self) -> bool {
        self.endpoints.is_some()
    }

    pub(crate) fn compose(self, local: TransformSpace) -> Self {
        Self {
            world: self.world.compose(local),
            endpoints: self
                .endpoints
                .map(|worlds| worlds.map(|world| world.compose(local))),
            ..self
        }
    }

    pub(crate) fn translated(self, offset: [f32; 2]) -> Self {
        let shift = TransformSpace::Affine(Affine2d::translation(offset));
        Self {
            world: shift.compose(self.world),
            endpoints: self
                .endpoints
                .map(|worlds| worlds.map(|world| shift.compose(world))),
            ..self
        }
    }
}

pub(crate) type PixelGrid = (f32, [f32; 2]);

#[derive(Debug, Clone, Copy)]
pub(crate) struct GlideStart {
    grid: PixelGrid,
    edges: [f32; 4],
}

impl GlideStart {
    pub(crate) fn bits(self) -> ([u32; 3], [u32; 4]) {
        let (scale, [x, y]) = self.grid;
        (
            [scale, x, y].map(f32::to_bits),
            self.edges.map(f32::to_bits),
        )
    }

    fn apply(self, bounds: Rect) -> Rect {
        let [left, right, top, bottom] = self.edges;
        Rect::new(
            bounds.x + left,
            bounds.y + top,
            bounds.width + right - left,
            bounds.height + bottom - top,
        )
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Glide {
    pub(crate) current: PixelSnap,
    start: (PixelSnap, Rect),
    rest: (PixelSnap, Rect),
    displayed_start: Option<Rect>,
}

impl Glide {
    pub(crate) fn outer(self, bounds: Rect) -> Rect {
        self.current
            .glide_rect_from(bounds, self.start, self.rest, self.displayed_start)
    }

    pub(crate) fn rect(self, bounds: Rect, endpoints: [Rect; 2]) -> Rect {
        self.current.glide_rect(
            bounds,
            (self.start.0, endpoints[0]),
            (self.rest.0, endpoints[1]),
        )
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ProjectedBox {
    pub(crate) outer: Rect,
    pub(crate) local: Option<TransformSpace>,
    pub(crate) space: ProjectionSpace,
    pub(crate) glide: Option<Glide>,
    pub(crate) snap: Option<PixelSnap>,
    pub(crate) endpoints: [Rect; 2],
}

impl ProjectedBox {
    pub(crate) fn draw_bounds(self) -> Rect {
        self.glide
            .map_or(self.outer, |glide| glide.outer(self.outer))
    }

    pub(crate) fn clip(self, shape: ClipBox) -> ClipBox {
        self.glide.map_or(shape, |glide| {
            shape.with_snapped_bounds(self.draw_bounds(), glide.current)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProjectionDomain {
    Border,
    Content,
    Paint,
}

pub(crate) fn snap_world((scale, origin): PixelGrid, world: Affine2d) -> Option<PixelSnap> {
    PixelSnap::with_origin(scale, world, origin)
}

fn clip_overlap(subject: Rect, clip: Rect, closed: bool) -> Option<Rect> {
    if !closed {
        return subject.intersection(clip);
    }
    if ![
        subject.x,
        subject.y,
        subject.width,
        subject.height,
        clip.x,
        clip.y,
        clip.width,
        clip.height,
    ]
    .into_iter()
    .all(f32::is_finite)
    {
        return None;
    }
    let left = subject.x.max(clip.x);
    let top = subject.y.max(clip.y);
    let width = (subject.x + subject.width).min(clip.x + clip.width) - left;
    let height = (subject.y + subject.height).min(clip.y + clip.height) - top;
    (width >= 0.0 && height >= 0.0).then_some(Rect::new(left, top, width, height))
}

fn rounded_corner_geometry(contour: ClipContour<'_>) -> Option<([f64; 4], [f64; 4], [f64; 4])> {
    if contour.radii == [0.0; 4] {
        return None;
    }
    let decode_inset = |bits: u32| {
        let bits = bits & 0xffff;
        let value = if bits == 0 {
            0
        } else if bits < 0x0400 {
            let shift = bits.leading_zeros() - 21;
            ((113 - shift) << 23) | (((bits << shift) & 0x03ff) << 13)
        } else {
            (bits << 13) + (112 << 23)
        };
        f32::from_bits(value)
    };
    let [lr, tb] = contour.insets;
    let [left_in, right_in, top_in, bottom_in] = [lr, lr >> 16, tb, tb >> 16].map(decode_inset);
    let horiz = [left_in, right_in, right_in, left_in];
    let vert = [top_in, top_in, bottom_in, bottom_in];
    let rx_raw: [f32; 4] = std::array::from_fn(|i| (contour.radii[i] - horiz[i]).max(0.0));
    let ry_raw: [f32; 4] = std::array::from_fn(|i| (contour.radii[i] - vert[i]).max(0.0));
    let scale = (contour.bounds.width
        / (rx_raw[0] + rx_raw[1])
            .max(rx_raw[2] + rx_raw[3])
            .max(1e-20))
    .min(
        contour.bounds.height
            / (ry_raw[0] + ry_raw[3])
                .max(ry_raw[1] + ry_raw[2])
                .max(1e-20),
    )
    .min(1.0);
    let rx = std::array::from_fn(|i| f64::from(rx_raw[i] * scale));
    let ry = std::array::from_fn(|i| f64::from(ry_raw[i] * scale));
    let x0 = f64::from(contour.bounds.x);
    let y0 = f64::from(contour.bounds.y);
    let x1 = x0 + f64::from(contour.bounds.width);
    let y1 = y0 + f64::from(contour.bounds.height);
    Some((rx, ry, [x0, y0, x1, y1]))
}

fn map_homography_point(relative: Homography2d, [x, y]: [f64; 2]) -> Option<[f64; 2]> {
    let [c0, c1, c2] = relative.0;
    let px = f64::from(c0[0]) * x + f64::from(c1[0]) * y + f64::from(c2[0]);
    let py = f64::from(c0[1]) * x + f64::from(c1[1]) * y + f64::from(c2[1]);
    let pw = f64::from(c0[2]) * x + f64::from(c1[2]) * y + f64::from(c2[2]);
    if !pw.is_finite() || pw == 0.0 {
        return None;
    }
    let mapped = [px / pw, py / pw];
    mapped.into_iter().all(f64::is_finite).then_some(mapped)
}

fn corner_power(value: f64, exponent: f64) -> f64 {
    if exponent == 2.0 {
        value * value
    } else {
        value.abs().powf(exponent)
    }
}

fn corner_slope(value: f64, exponent: f64) -> f64 {
    if exponent == 2.0 {
        value
    } else {
        value.abs().powf(exponent - 1.0).copysign(value)
    }
}

fn outside_corner(power: f64, closed: bool) -> bool {
    if closed {
        power > 1.0 + 1e-12
    } else {
        power >= 1.0 - 1e-12
    }
}

/// Returns a separating half-plane in anchor-local coordinates through a corner tangent.
fn separating_rounded_plane(
    point: [f64; 2],
    relative: Homography2d,
    contour: ClipContour<'_>,
    closed: bool,
) -> Option<[f64; 3]> {
    let local = map_homography_point(relative, point)?;
    let check_boundary = |boundary: ClipContour<'_>| -> Option<[f64; 3]> {
        let (rx_arr, ry_arr, [x0, y0, x1, y1]) = rounded_corner_geometry(boundary)?;
        let exponent = f64::from(fret_render::corner_exponent(boundary.corner_smoothing));
        for corner in 0..4 {
            let (rx, ry) = (rx_arr[corner], ry_arr[corner]);
            if rx <= 0.0 || ry <= 0.0 {
                continue;
            }
            let (cx, cy, sign_x, sign_y) = match corner {
                0 => (x0 + rx, y0 + ry, -1.0, -1.0),
                1 => (x1 - rx, y0 + ry, 1.0, -1.0),
                2 => (x1 - rx, y1 - ry, 1.0, 1.0),
                _ => (x0 + rx, y1 - ry, -1.0, 1.0),
            };
            if (local[0] - cx) * sign_x <= 0.0 || (local[1] - cy) * sign_y <= 0.0 {
                continue;
            }
            let qx = (local[0] - cx) / rx;
            let qy = (local[1] - cy) / ry;
            let power = corner_power(qx, exponent) + corner_power(qy, exponent);
            if !outside_corner(power, closed) {
                continue;
            }
            let norm = power.powf(exponent.recip());
            let nx = -corner_slope(qx / norm, exponent) / rx;
            let ny = -corner_slope(qy / norm, exponent) / ry;
            let offset = 1.0 - nx * cx - ny * cy;
            let [c0, c1, c2] = relative.0;
            let pw = f64::from(c0[2]) * point[0] + f64::from(c1[2]) * point[1] + f64::from(c2[2]);
            let sign = if pw < 0.0 { -1.0 } else { 1.0 };
            let pull = |col: [f32; 3]| {
                sign * (nx * f64::from(col[0])
                    + ny * f64::from(col[1])
                    + offset * f64::from(col[2]))
            };
            return Some([pull(c0), pull(c1), pull(c2)]);
        }
        None
    };
    check_boundary(contour).or_else(|| contour.outer_boundary().and_then(check_boundary))
}

fn convex_region_overlaps_rounded(
    region: &ConvexRegion<ANCHOR_CLIP_VERTICES>,
    relative: Homography2d,
    contour: ClipContour<'_>,
    closed: bool,
) -> bool {
    let points = region.points();
    if points.is_empty() {
        return false;
    }
    let mut local = [[0.0_f64; 2]; ANCHOR_CLIP_VERTICES];
    let mut len = 0;
    for &point in points {
        let Some(mapped) = map_homography_point(relative, point) else {
            return false;
        };
        local[len] = mapped;
        len += 1;
    }
    let mapped = &local[..len];
    rounded_boundary_overlaps(mapped, contour, closed)
        && contour
            .outer_boundary()
            .is_none_or(|outer| rounded_boundary_overlaps(mapped, outer, closed))
}

fn rounded_boundary_overlaps(points: &[[f64; 2]], contour: ClipContour<'_>, closed: bool) -> bool {
    let Some((rx_arr, ry_arr, [x0, y0, x1, y1])) = rounded_corner_geometry(contour) else {
        return true;
    };
    let exponent = f64::from(fret_render::corner_exponent(contour.corner_smoothing));
    for corner in 0..4 {
        let rx = rx_arr[corner];
        let ry = ry_arr[corner];
        if rx <= 0.0 || ry <= 0.0 {
            continue;
        }
        let (cx, cy, sign_x, sign_y) = match corner {
            0 => (x0 + rx, y0 + ry, -1.0, -1.0),
            1 => (x1 - rx, y0 + ry, 1.0, -1.0),
            2 => (x1 - rx, y1 - ry, 1.0, 1.0),
            _ => (x0 + rx, y1 - ry, -1.0, 1.0),
        };
        let in_quadrant =
            |&[px, py]: &[f64; 2]| (px - cx) * sign_x >= 0.0 && (py - cy) * sign_y >= 0.0;
        if !points.iter().all(in_quadrant) {
            continue;
        }
        let mut min_power = f64::INFINITY;
        for index in 0..points.len() {
            let a = points[index];
            let b = points[(index + 1) % points.len()];
            let qa = [(a[0] - cx) / rx, (a[1] - cy) / ry];
            let qb = [(b[0] - cx) / rx, (b[1] - cy) / ry];
            let dx = qb[0] - qa[0];
            let dy = qb[1] - qa[1];
            let t = if exponent == 2.0 {
                let len_sq = dx * dx + dy * dy;
                if len_sq > 0.0 {
                    ((-qa[0] * dx - qa[1] * dy) / len_sq).clamp(0.0, 1.0)
                } else {
                    0.0
                }
            } else {
                // The power sum is convex along the segment. Find its minimum by
                // bisecting the derivative, including minima at either endpoint.
                let slope = |t| {
                    corner_slope(qa[0] + t * dx, exponent) * dx
                        + corner_slope(qa[1] + t * dy, exponent) * dy
                };
                if slope(0.0) >= 0.0 {
                    0.0
                } else if slope(1.0) <= 0.0 {
                    1.0
                } else {
                    let (mut lo, mut hi) = (0.0, 1.0);
                    for _ in 0..32 {
                        let mid = (lo + hi) * 0.5;
                        if slope(mid) < 0.0 {
                            lo = mid;
                        } else {
                            hi = mid;
                        }
                    }
                    (lo + hi) * 0.5
                }
            };
            let px = qa[0] + t * dx;
            let py = qa[1] + t * dy;
            min_power = min_power.min(corner_power(px, exponent) + corner_power(py, exponent));
        }
        if outside_corner(min_power, closed) {
            return false;
        }
    }
    true
}

fn contour_overlaps(contour: ClipContour<'_>, part: Rect, closed: bool) -> bool {
    if !closed || part.width > 0.0 && part.height > 0.0 {
        return contour.intersects_rect(part);
    }
    let start = [part.x, part.y];
    let end = [part.x + part.width, part.y + part.height];
    if contour.contains(start) || contour.contains(end) {
        return true;
    }
    if start == end {
        return false;
    }
    let expand = |start: f32, extent: f32| {
        if extent == 0.0 {
            (start.next_down(), start.next_up() - start.next_down())
        } else {
            (start, extent)
        }
    };
    let (left, width) = expand(part.x, part.width);
    let (top, height) = expand(part.y, part.height);
    contour.intersects_rect(Rect::new(left, top, width, height))
}

fn projected_clip(view: Rect, contour: ClipContour<'_>, space: TransformSpace) -> Option<Rect> {
    if contour.is_empty() {
        return None;
    }
    if contour.axes == [true; 2] {
        return view.intersection(space.contour_bounds(contour)?);
    }
    if let Some(affine) = space.snap_affine() {
        let bounds = contour.coarse_bounds(affine);
        if bounds != ClipContour::UNBOUNDED {
            return view.intersection(bounds);
        }
    }

    view.intersection(clip_plane_to_contour(
        view,
        Homography2d::IDENTITY,
        contour,
        space,
    )?)
}

fn clip_plane_to_contour(
    rect: Rect,
    plane: Homography2d,
    contour: ClipContour<'_>,
    space: TransformSpace,
) -> Option<Rect> {
    if contour.is_empty() {
        return None;
    }
    let into_contour = space.homography().inverse()?.compose(plane);
    clip_mapped_rect(
        rect,
        into_contour,
        contour.bounds,
        contour.axes,
        &mapped_depth_planes(plane, into_contour),
    )
}

fn mapped_depth_planes(source: Homography2d, relative: Homography2d) -> [[f64; 3]; 3] {
    let divisor = relative.0.map(|column| f64::from(column[2]));
    let source_depth = source.0.map(|column| f64::from(column[2]));
    let [x, y, w] = source_depth;
    // The contour's forward w is surface_depth / divisor. The divisor can be
    // arbitrarily small on the visible side of the contour's plane.
    [
        [x, y, w - NEAR_W],
        divisor,
        std::array::from_fn(|i| source_depth[i] - NEAR_W * divisor[i]),
    ]
}

/// Bounds the part of a local rectangle that projects into a surface rectangle.
/// Clipping in the local plane keeps the forward near plane and handles views that cross a horizon.
pub(crate) fn clip_projected_rect(rect: Rect, plane: Homography2d, view: Rect) -> Option<Rect> {
    let [x, y, w] = plane.0.map(|column| f64::from(column[2]));
    clip_mapped_rect(rect, plane, view, [true; 2], &[[x, y, w - NEAR_W]])
}

pub(crate) fn map_rect_between_planes(
    rect: Rect,
    source: Homography2d,
    destination: Homography2d,
) -> Option<Rect> {
    let relative = destination.inverse()?.compose(source);
    let [source_near, _, destination_near] = mapped_depth_planes(source, relative);
    let mut region = ConvexRegion::<6>::from_rect(rect)?;
    let near_planes = [source_near, destination_near];
    for plane in near_planes {
        region.clip(plane).ok()?;
    }
    if !region.inside_depths(&near_planes) {
        return None;
    }
    let matrix = relative.0.map(|column| column.map(f64::from));
    region.bounds(|[x, y]| {
        let [horizontal, vertical, w] =
            std::array::from_fn(|axis| matrix[0][axis] * x + matrix[1][axis] * y + matrix[2][axis]);
        // A positive divisor keeps points on the visible side of both planes.
        if w.is_finite() && w > 0.0 {
            Some([horizontal / w, vertical / w])
        } else {
            None
        }
    })
}

fn clip_mapped_rect(
    rect: Rect,
    projection: Homography2d,
    clip: Rect,
    axes: [bool; 2],
    depths: &[[f64; 3]],
) -> Option<Rect> {
    let mut region = ConvexRegion::<11>::from_rect(rect)?;
    for plane in depths
        .iter()
        .copied()
        .chain(rect_planes(projection, clip, axes))
    {
        region.clip(plane).ok()?;
    }
    if !region.inside_depths(depths) {
        return None;
    }
    region.bounds(Some)
}

fn rect_planes(
    projection: Homography2d,
    clip: Rect,
    axes: [bool; 2],
) -> impl Iterator<Item = [f64; 3]> {
    let divisor = projection.0.map(|column| f64::from(column[2]));
    let edges = [[clip.x, clip.width], [clip.y, clip.height]];
    axes.into_iter()
        .enumerate()
        .filter(|&(_, clips)| clips)
        .flat_map(move |(axis, _)| {
            let [min, size] = edges[axis].map(f64::from);
            let pos = projection.0.map(|column| f64::from(column[axis]));
            [
                std::array::from_fn(|i| pos[i] - min * divisor[i]),
                std::array::from_fn(|i| (min + size) * divisor[i] - pos[i]),
            ]
        })
}

fn plane_distance([nx, ny, offset]: [f64; 3], [x, y]: [f64; 2]) -> f64 {
    nx * x + ny * y + offset
}

struct ConvexRegion<const CAPACITY: usize> {
    vertices: [[f64; 2]; CAPACITY],
    len: usize,
}

enum ClipPlaneError {
    NonFinite,
    Capacity,
}

impl<const CAPACITY: usize> ConvexRegion<CAPACITY> {
    fn from_rect(rect: Rect) -> Option<Self> {
        let [left, top, width, height] = [rect.x, rect.y, rect.width, rect.height].map(f64::from);
        if ![left, top, width, height].into_iter().all(f64::is_finite)
            || width < 0.0
            || height < 0.0
        {
            return None;
        }
        let (right, bottom) = (left + width, top + height);
        let mut vertices = [[0.0; 2]; CAPACITY];
        vertices.get_mut(..4)?.copy_from_slice(&[
            [left, top],
            [right, top],
            [right, bottom],
            [left, bottom],
        ]);
        Some(Self { vertices, len: 4 })
    }

    fn points(&self) -> &[[f64; 2]] {
        &self.vertices[..self.len]
    }

    fn clip(&mut self, plane: [f64; 3]) -> Result<(), ClipPlaneError> {
        let Some(&last) = self.points().last() else {
            return Ok(());
        };
        if !plane.into_iter().all(f64::is_finite) {
            return Err(ClipPlaneError::NonFinite);
        }
        let distance = |point| plane_distance(plane, point);
        let mut from = last;
        let mut start = distance(from);
        let mut clipped = [[0.0; 2]; CAPACITY];
        let mut count = 0;
        for &to in self.points() {
            let end = distance(to);
            if start < 0.0 && end > 0.0 || start > 0.0 && end < 0.0 {
                let weight = start / (start - end);
                *clipped.get_mut(count).ok_or(ClipPlaneError::Capacity)? = [
                    from[0] + weight * (to[0] - from[0]),
                    from[1] + weight * (to[1] - from[1]),
                ];
                count += 1;
            }
            if end >= 0.0 {
                *clipped.get_mut(count).ok_or(ClipPlaneError::Capacity)? = to;
                count += 1;
            }
            from = to;
            start = end;
        }
        self.vertices = clipped;
        self.len = count;
        Ok(())
    }

    fn fan_section(&self, vertices: &[[f64; 2]]) -> Option<Self> {
        let len = 1 + vertices.len();
        let mut section = [[0.0; 2]; CAPACITY];
        *section.first_mut()? = *self.points().first()?;
        section.get_mut(1..len)?.copy_from_slice(vertices);
        Some(Self {
            vertices: section,
            len,
        })
    }

    fn inside_depths(&self, depths: &[[f64; 3]]) -> bool {
        depths.iter().all(|&plane| {
            self.points()
                .iter()
                .any(|&vertex| plane_distance(plane, vertex) > 0.0)
        })
    }

    fn overlaps(&self, closed: bool) -> bool {
        let Some((&[x, y], rest)) = self.points().split_first() else {
            return false;
        };
        closed
            || rest.windows(2).any(|pair| {
                let [[ax, ay], [bx, by]] = [pair[0], pair[1]];
                (ax - x) * (by - y) != (ay - y) * (bx - x)
            })
    }

    fn bounds(&self, mut map: impl FnMut([f64; 2]) -> Option<[f64; 2]>) -> Option<Rect> {
        let mut min = [f64::INFINITY; 2];
        let mut max = [f64::NEG_INFINITY; 2];
        for &vertex in self.points() {
            for (axis, value) in map(vertex)?.into_iter().enumerate() {
                if !value.is_finite() {
                    return None;
                }
                min[axis] = min[axis].min(value);
                max[axis] = max[axis].max(value);
            }
        }
        let [x, y, width, height] =
            [min[0], min[1], max[0] - min[0], max[1] - min[1]].map(|value| value as f32);
        [x, y, width, height, x + width, y + height]
            .into_iter()
            .all(f32::is_finite)
            .then_some(Rect::new(x, y, width, height))
    }
}

fn contour_planes(
    projection: Homography2d,
    contour: ClipContour<'_>,
) -> impl Iterator<Item = [f64; 3]> {
    let polygon = contour.polygon();
    let linear_box = polygon
        .is_none()
        .then(|| rect_planes(projection, contour.bounds, contour.axes));
    let polygon_edges = polygon.into_iter().flat_map(move |polygon| {
        polygon.planes().iter().map(move |plane| {
            let [nx, ny, offset] = plane.map(f64::from);
            projection.0.map(|column| {
                let [x, y, w] = column.map(f64::from);
                -(nx * x + ny * y + offset * w)
            })
        })
    });
    linear_box.into_iter().flatten().chain(polygon_edges)
}

const ANCHOR_CLIP_VERTICES: usize = 64;

pub(crate) const BAND_THRESHOLD: usize = 32;

/// Conservative sibling intervals in traversal order. Exceptional subtrees are
/// kept separately so a moving child cannot widen every subsequent prefix.
#[derive(Debug, Default)]
#[cfg_attr(test, derive(Clone, PartialEq))]
pub(crate) struct ChildBands {
    edges: Vec<[f32; 2]>,
    always: Vec<usize>,
}

impl ChildBands {
    pub(crate) fn clear(&mut self) {
        self.edges.clear();
        self.always.clear();
    }

    pub(crate) fn push(&mut self, envelope: Option<[f32; 2]>) {
        let [top, bottom] = envelope
            .filter(|[a, b]| a.is_finite() && b.is_finite())
            .unwrap_or_else(|| {
                self.always.push(self.edges.len());
                [f32::INFINITY, f32::NEG_INFINITY]
            });
        let previous = self.edges.last().map_or(f32::NEG_INFINITY, |e| e[1]);
        self.edges.push([top, previous.max(bottom)]);
    }

    pub(crate) fn finish(&mut self) {
        shrink_sparse(&mut self.edges);
        shrink_sparse(&mut self.always);
        let mut top = f32::INFINITY;
        for edge in self.edges.iter_mut().rev() {
            top = top.min(edge[0]);
            edge[0] = top;
        }
    }

    pub(crate) fn window(&self, top: f32, bottom: f32) -> std::ops::Range<usize> {
        let first = self.edges.partition_point(|edge| edge[1] < top);
        let last = self.edges.partition_point(|edge| edge[0] <= bottom);
        first..last.max(first)
    }

    pub(crate) fn exceptions(&self) -> &[usize] {
        &self.always
    }
}

pub(crate) fn shrink_sparse<T>(items: &mut Vec<T>) {
    if items.capacity() > items.len().max(8).saturating_mul(4) {
        items.shrink_to_fit();
    }
}

/// Coordinates are relative to the parent. Accumulate in f64 so large opposing
/// offsets cancel without inward f32 rounding before outward quantization.
#[derive(Debug, Clone, Copy)]
struct Envelope {
    y: f64,
    edges: Option<[f64; 2]>,
}

impl Envelope {
    fn include(&mut self, child: Self) {
        self.edges = self
            .edges
            .zip(child.edges)
            .map(|([a, b], [c, d])| [a.min(self.y + c), b.max(self.y + d)]);
    }
}

#[inline]
fn floor_f32(value: f64) -> f32 {
    let rounded = value as f32;
    if rounded.is_finite() && f64::from(rounded) > value {
        rounded.next_down()
    } else {
        rounded
    }
}

#[inline]
fn ceil_f32(value: f64) -> f32 {
    let rounded = value as f32;
    if rounded.is_finite() && f64::from(rounded) < value {
        rounded.next_up()
    } else {
        rounded
    }
}

#[inline]
fn widen_f32([top, bottom]: [f64; 2]) -> [f32; 2] {
    [floor_f32(top), ceil_f32(bottom)]
}

/// Direct children and nested reusable sibling branches of an indexed group
/// pay for these two slots. Edges stay unquantized in f64 at y=0, never
/// recovered by subtracting a large scroll offset, and are widened to f32 once
/// when written to `ChildBands`.
#[derive(Debug, Default)]
pub(crate) struct LocalBands<K> {
    slots: [Option<(K, [f64; 2])>; 2],
}

impl<K: PartialEq> LocalBands<K> {
    fn get(&self, key: &K) -> Option<[f64; 2]> {
        self.slots
            .iter()
            .flatten()
            .find(|(k, _)| k == key)
            .map(|(_, edges)| *edges)
    }
    fn remember(&mut self, key: K, edges: Option<[f64; 2]>) {
        if let Some(edges) = edges.filter(|e| e.iter().all(|v| v.is_finite()))
            && self.get(&key).is_none()
        {
            self.slots[1] = self.slots[0].take();
            self.slots[0] = Some((key, edges));
        }
    }
}

/// A cached row is accumulated in its own coordinates. A nested group
/// must be visited even if all its descendants have bounded ink.
#[derive(Debug)]
pub(crate) struct BandFrame<K> {
    local: Option<(K, f32)>,
    pub(crate) nested: bool,
    envelope: Envelope,
}

impl<K: Default + PartialEq> BandFrame<K> {
    pub(crate) fn begin(
        cache: &FxHashMap<NodeId, LocalBands<K>>,
        id: NodeId,
        indexed: bool,
        key: Option<K>,
        mut rect: Rect,
        evaluate: impl FnOnce(Rect) -> Option<[f64; 2]>,
    ) -> (Self, bool) {
        let local = key.map(|key| (key, std::mem::take(&mut rect.y)));
        // A hit is already complete. Translate it once and avoid looking up
        // the same row again to remember it when the frame closes.
        if let Some((key, y)) = &local
            && let Some(edges) = cache.get(&id).and_then(|bands| bands.get(key))
        {
            let shift = f64::from(*y);
            return (
                Self {
                    local: None,
                    nested: indexed,
                    envelope: Envelope {
                        y: shift,
                        edges: Some([edges[0] + shift, edges[1] + shift]),
                    },
                },
                true,
            );
        }
        let edges = evaluate(rect);
        (
            Self {
                local,
                nested: indexed,
                envelope: Envelope {
                    y: f64::from(rect.y),
                    edges,
                },
            },
            false,
        )
    }

    pub(crate) fn finish(
        mut self,
        cache: &mut FxHashMap<NodeId, LocalBands<K>>,
        id: NodeId,
        parent: Option<&mut Self>,
    ) -> Option<[f32; 2]> {
        if let Some((key, y)) = self.local {
            if !self.nested
                && let Some(edges) = self.envelope.edges
            {
                cache.entry(id).or_default().remember(key, Some(edges));
            }
            let shift = f64::from(y);
            self.envelope.edges = self.envelope.edges.map(|[a, b]| [a + shift, b + shift]);
        }
        if let Some(parent) = parent {
            parent.nested |= self.nested;
            parent.envelope.include(self.envelope);
        }
        self.envelope.edges.map(widen_f32)
    }
}

#[derive(Debug)]
struct HitFrame {
    band: BandFrame<[f32; 2]>,
    id: NodeId,
    next: usize,
    clipped: bool,
    indexed: bool,
}

#[derive(Debug, Default)]
struct HitGroup {
    intervals: ChildBands,
    // Empty for ordinary siblings, whose retained child list is already ordered.
    ordered: Vec<NodeId>,
}

#[derive(Debug, Default)]
struct HitBands {
    local: FxHashMap<NodeId, LocalBands<[f32; 2]>>,
    #[cfg(test)]
    evaluations: usize,
    order: Option<u64>,
    groups: SparseSecondaryMap<NodeId, HitGroup>,
    stack: Vec<HitFrame>,
    sort: Vec<(NodeId, usize)>,
    peak_sort: usize,
    dirty_root: Option<NodeId>,
}

impl HitBands {
    fn enter(&mut self, tree: &UiTree, id: NodeId, clipped: bool) {
        let clipped = clipped || tree.styles.clip_axes(id).contains(&true) || tree.node_scrolls(id);
        let children = tree.children(id);
        let slot = (clipped && children.len() >= BAND_THRESHOLD)
            .then(|| self.groups.entry(id))
            .flatten();
        let indexed = slot.is_some();
        if let Some(slot) = slot {
            let group = slot.or_default();
            group.intervals.clear();
            group.ordered.clear();
            if tree.has_non_zero_z(id) {
                self.peak_sort = self.peak_sort.max(children.len());
                self.sort.clear();
                self.sort.extend(children.iter().copied().zip(0..));
                self.sort
                    .sort_unstable_by_key(|&(child, idx)| (tree.styles.flags[child].z_index, idx));
                group
                    .ordered
                    .extend(self.sort.iter().map(|&(child, _)| child));
            }
            shrink_sparse(&mut group.ordered);
        } else if children.len() >= BAND_THRESHOLD {
            self.groups.remove(id);
        }
        let rect = tree.spatial.bounds[id];
        let local =
            !indexed && !children.is_empty() && self.stack.last().is_some_and(|p| p.indexed);
        let key = local.then(|| tree.local_band_size(id, rect));
        let (band, cached) = BandFrame::begin(&self.local, id, indexed, key, rect, |rect| {
            #[cfg(test)]
            {
                self.evaluations += 1;
            }
            (!tree.dynamic_band_node(id) && !tree.styles.hit_slops.contains_key(id)).then_some([
                f64::from(rect.y),
                f64::from(rect.y) + f64::from(rect.height),
            ])
        });
        self.stack.push(HitFrame {
            band,
            id,
            next: if cached { children.len() } else { 0 },
            clipped,
            indexed,
        });
    }

    fn rebuild(&mut self, tree: &UiTree, root: NodeId) {
        self.enter(tree, root, false);
        while let Some(frame) = self.stack.last_mut() {
            let children = if frame.indexed && !self.groups[frame.id].ordered.is_empty() {
                self.groups[frame.id].ordered.as_slice()
            } else {
                tree.children(frame.id)
            };
            if let Some(&child) = children.get(frame.next) {
                frame.next += 1;
                let clipped = frame.clipped;
                if tree.layers().is_layer_root(child) {
                    frame.band.nested = true;
                    if frame.indexed {
                        self.groups[frame.id].intervals.push(None);
                    }
                } else {
                    self.enter(tree, child, clipped);
                }
                continue;
            }
            let Some(frame) = self.stack.pop() else {
                break;
            };
            if frame.indexed {
                self.groups[frame.id].intervals.finish();
            }
            let edges = frame.band.finish(
                &mut self.local,
                frame.id,
                self.stack.last_mut().map(|p| &mut p.band),
            );
            if let Some(parent) = self.stack.last().filter(|p| p.indexed) {
                self.groups[parent.id].intervals.push(edges);
            }
        }
    }
}

impl UiTree {
    #[cfg(test)]
    pub(crate) fn hit_band_evaluations(&self) -> usize {
        self.spatial.hit.evaluations
    }

    // Paint extraction borrows the tree immutably. Register only indexed rows,
    // once per refresh, independently of whether a hit index was ever built.
    pub(crate) fn paint_band_revisions(&self) -> std::sync::MutexGuard<'_, FxHashMap<NodeId, u64>> {
        // A layout observer can repopulate bands between two sibling writes.
        self.paint_mutation_revision();
        self.spatial
            .paint_bands
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn invalidate_paint_band_path(&mut self, id: NodeId) {
        let revisions = self
            .spatial
            .paint_bands
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if revisions.is_empty() {
            return;
        }
        let mut cursor = Some(id);
        while let Some(node) = cursor {
            revisions.remove(&node);
            cursor = self.links.get(node).and_then(|links| links.parent);
        }
    }

    pub(crate) fn invalidate_hit_band_path(&mut self, id: NodeId) {
        if self.spatial.hit.local.is_empty() {
            return;
        }
        let mut cursor = Some(id);
        while let Some(node) = cursor {
            self.spatial.hit.local.remove(&node);
            cursor = self.parent(node);
        }
    }

    // Geometry changes invalidate the same ancestor paths for hits and paint.
    // Stop at a path already cleared in this publication and paint generation.
    pub(crate) fn invalidate_layout_bands(
        &mut self,
        parent: NodeId,
        own: Option<NodeId>,
        stop: Option<NodeId>,
    ) {
        let revisions = self
            .spatial
            .paint_bands
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(id) = own
            && !revisions.is_empty()
        {
            revisions.remove(&id);
        }
        let local = &mut self.spatial.hit.local;
        let mut cursor = Some(parent);
        while cursor != stop && (!local.is_empty() || !revisions.is_empty()) {
            let Some(node) = cursor else { break };
            local.remove(&node);
            revisions.remove(&node);
            cursor = self.links.get(node).and_then(|links| links.parent);
        }
    }

    // A row key covers its own size. Descendant changes are checked separately
    // at publication, including fixed-width text moving along the inline axis.
    pub(crate) fn local_band_size(&self, id: NodeId, rect: Rect) -> [f32; 2] {
        let width = if self.stable_horizontal_band(id, true) && self.stable_band_units(id) {
            0.
        } else {
            rect.width
        };
        [width, rect.height]
    }

    pub(crate) fn stable_band_units(&self, id: NodeId) -> bool {
        !self.layout.has_relative_units(id) && self.layout.stable_band_insets(id)
    }

    pub(crate) fn stable_horizontal_band(&self, id: NodeId, resized: bool) -> bool {
        if resized
            && (!matches!(self.kinds[id], crate::NodeKind::Box) || self.text_content(id).is_some())
        {
            return false;
        }
        !self.dynamic_band_node(id)
            && !self.styles.hit_slops.contains_key(id)
            && !self.styles.clip_axes(id).contains(&true)
            // Resolved shadow and ring outsets are pixels. Changes to this
            // exact ink key invalidate the path via ink_extent_changed.
            && matches!(self.band_ink_key(id), (false, outset) if outset.is_finite())
    }

    pub(crate) fn dynamic_band_node(&self, id: NodeId) -> bool {
        self.transforms.contains_key(id)
            || self.layer_projections.contains_key(id)
            || self.spatial.paint_transforms.contains_key(id)
            || self.is_exiting_snapshot(id)
            || self.styles.layout[id].position == crate::layout::Position::Sticky
            || self.portal_host(id).is_some()
            || self.layers().is_layer_root(id)
            || self.motion.flips.contains(id)
            || self.translation_motion_endpoints(id).is_some()
            || self.node_scrolls(id)
            || self.scroll_scene_origins.contains_key(id)
    }

    pub(crate) fn band_geometry_changed(&mut self, id: NodeId) {
        self.invalidate_hit_band_path(id);
        self.invalidate_paint_band_path(id);
        if self
            .ancestors(id)
            .skip(1)
            .any(|p| self.children(p).len() >= BAND_THRESHOLD)
        {
            self.dirty_hit_branch(id);
            self.publish_manual_geometry(id);
        }
    }

    pub(crate) fn dirty_hit_bands(&mut self) {
        self.spatial.hit.order = None;
    }

    pub(crate) fn dirty_hit_branch(&mut self, id: NodeId) {
        self.dirty_hit_branch_with_root(id, None);
    }

    pub(crate) fn dirty_hit_branch_with_root(&mut self, id: NodeId, single_root: Option<NodeId>) {
        if self.spatial.hit.groups.is_empty()
            || self.spatial.hit.order != Some(self.paint_order_revision())
        {
            return;
        }
        if let Some(root) = single_root
            && self.spatial.hit.dirty_root == Some(root)
            && !self.is_exiting_snapshot(id)
        {
            return;
        }
        let root = self.ancestors(id).last().unwrap_or(id);
        if self
            .spatial
            .hit
            .dirty_root
            .is_some_and(|other| other != root)
        {
            self.dirty_hit_bands();
        } else {
            self.spatial.hit.dirty_root = Some(root);
        }
    }

    pub(crate) fn refresh_hit_bands(&mut self) {
        let order = Some(self.paint_order_revision());
        let full = self.spatial.hit.order != order;
        if !full && self.spatial.hit.dirty_root.is_none() {
            return;
        }
        let mut hit = std::mem::take(&mut self.spatial.hit);
        #[cfg(test)]
        {
            hit.evaluations = 0;
        }
        let dirty = hit.dirty_root.take();
        hit.peak_sort = 0;
        if full {
            hit.local.retain(|&id, _| {
                self.parent(id)
                    .is_some_and(|p| self.children(p).len() >= BAND_THRESHOLD)
            });
            if hit.local.capacity() > hit.local.len().max(8) * 4 {
                hit.local.shrink_to_fit();
            }
            hit.groups
                .retain(|id, _| self.children(id).len() >= BAND_THRESHOLD);
        }
        if full {
            if self.child_lists.values().any(|c| c.len() >= BAND_THRESHOLD)
                && self
                    .child_lists
                    .keys()
                    .any(|id| self.styles.clip_axes(id).contains(&true) || self.node_scrolls(id))
            {
                for root in self
                    .links
                    .keys()
                    .filter(|&id| self.route_parent(id).is_none())
                {
                    hit.rebuild(self, root);
                }
            } else {
                hit.groups.clear();
            }
        } else if let Some(root) = dirty {
            hit.rebuild(self, root);
        }
        if hit.groups.is_empty() {
            hit = HitBands::default();
        } else if full && hit.sort.capacity() > hit.peak_sort.saturating_mul(4) {
            hit.sort.clear();
            hit.sort.shrink_to(hit.peak_sort);
        }
        hit.order = order;
        self.spatial.hit = hit;
    }

    pub(crate) fn hit_bands(&self, id: NodeId) -> Option<(&ChildBands, &[NodeId])> {
        let hit = &self.spatial.hit;
        if hit.order != Some(self.paint_order_revision()) || hit.dirty_root.is_some() {
            return None;
        }
        let group = hit.groups.get(id)?;
        let children = if group.ordered.is_empty() {
            self.children(id)
        } else {
            &group.ordered
        };
        Some((&group.intervals, children))
    }
}

#[derive(Debug, Default)]
pub(crate) struct SpatialCache {
    hit: HitBands,
    paint_bands: std::sync::Mutex<FxHashMap<NodeId, u64>>,
    bounds: DenseColumn<Rect>,
    transformed: SparseSecondaryMap<NodeId, TransformSpace>,
    paint_transforms: SparseSecondaryMap<NodeId, Affine2d>,
    dirty_transforms: bool,
    // Dirty with no roots denotes a full invalidation (topology or layout).
    dirty_affine_roots: smallvec::SmallVec<[NodeId; 16]>,
    affine_work: Vec<NodeId>,
}

impl SpatialCache {
    pub(crate) fn insert(&mut self, id: NodeId) {
        self.bounds.insert(id, Rect::default());
    }

    pub(crate) fn remove(&mut self, id: NodeId) {
        if !self.hit.local.is_empty() {
            self.hit.local.remove(&id);
        }
        let bands = self
            .paint_bands
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !bands.is_empty() {
            bands.remove(&id);
        }
        if !self.transformed.is_empty() {
            self.transformed.remove(id);
        }
        if !self.paint_transforms.is_empty() {
            self.paint_transforms.remove(id);
        }
    }

    pub(crate) fn write(&mut self, id: NodeId, local: Rect) -> bool {
        update(&mut self.bounds[id], local)
    }

    pub(crate) fn release_heap_columns(
        self,
        record: &mut dyn FnMut(&'static str, &mut dyn FnMut()),
    ) {
        release_column(record, "spatial.hit", self.hit);
        release_column(record, "spatial.paint_bands", self.paint_bands);
        release_column(record, "spatial.bounds", self.bounds);
        release_column(record, "spatial.transformed", self.transformed);
        release_column(record, "spatial.paint_transforms", self.paint_transforms);
    }
}

/// One resolved clip contour along a node's paint/hit route in its owning transform space.
pub(crate) enum RouteClip<'a> {
    Box(ClipBox, Option<PixelSnap>),
    Polygon(&'a ClipPolygon),
}

impl RouteClip<'_> {
    pub(crate) fn is_axis_aligned_rect(&self, world: TransformSpace) -> bool {
        let Self::Box(clip, _) = self else {
            return false;
        };
        if clip.corners != fret_render::Corners::default() {
            return false;
        }
        world.affine().is_some_and(|affine| {
            let [sx, b, c, sy, _, _] = affine.to_cols_array();
            b == 0.0 && c == 0.0 && sx > 0.0 && sy > 0.0
        })
    }
}

fn walk_ancestors_rev(
    iter: &mut impl Iterator<Item = NodeId>,
    visit: &mut dyn FnMut(NodeId) -> Option<()>,
) -> Option<()> {
    let mut chunk = [NodeId::default(); 32];
    let mut len = 0;
    while len < chunk.len() {
        let Some(node) = iter.next() else {
            break;
        };
        chunk[len] = node;
        len += 1;
    }
    if len == chunk.len() {
        walk_ancestors_rev(iter, visit)?;
    }
    for &node in chunk[..len].iter().rev() {
        visit(node)?;
    }
    Some(())
}

#[derive(Clone, Copy)]
struct PortalRouteLink {
    panel: NodeId,
    portal_root: NodeId,
    surface: NodeId,
}

#[derive(Clone, Copy)]
enum PortalWalkStep {
    Outermost(NodeId),
    Link(PortalRouteLink),
}

fn walk_portal_links_rev(
    tree: &UiTree,
    mut cur: NodeId,
    remaining: usize,
    visit: &mut dyn FnMut(PortalWalkStep, TransformSpace) -> Option<TransformSpace>,
) -> Option<TransformSpace> {
    let mut chunk = [PortalRouteLink {
        panel: NodeId::default(),
        portal_root: NodeId::default(),
        surface: NodeId::default(),
    }; 16];
    let mut len = 0;
    let mut budget = remaining;
    while len < chunk.len() {
        let root = tree.routed_root(cur);
        let Some((panel, surface)) = tree.panel_clipped_portal_link(root) else {
            let mut base = visit(PortalWalkStep::Outermost(cur), TransformSpace::IDENTITY)?;
            for &link in chunk[..len].iter().rev() {
                base = visit(PortalWalkStep::Link(link), base)?;
            }
            return Some(base);
        };
        budget = budget.checked_sub(1)?;
        chunk[len] = PortalRouteLink {
            panel,
            portal_root: root,
            surface,
        };
        len += 1;
        cur = panel;
    }
    let mut base = walk_portal_links_rev(tree, cur, budget, visit)?;
    for &link in chunk[..len].iter().rev() {
        base = visit(PortalWalkStep::Link(link), base)?;
    }
    Some(base)
}

impl UiTree {
    /// Overrides a decorative node's paint in border-box coordinates. Hit testing,
    /// semantics, and layout continue to use the geometry without this transform.
    pub fn set_paint_transform(&mut self, id: NodeId, transform: Option<Affine2d>) {
        if self.kind(id).is_some()
            && update_sparse(
                &mut self.spatial.paint_transforms,
                id,
                transform.filter(|&t| t != Affine2d::IDENTITY),
            )
        {
            self.band_geometry_changed(id);
            self.mark_dirty(id, DirtyFlags::PAINT);
        }
    }

    pub(crate) fn has_paint_transforms(&self) -> bool {
        !self.spatial.paint_transforms.is_empty()
    }

    pub(crate) fn project_box(
        &self,
        id: NodeId,
        bounds: Rect,
        parent: ProjectionSpace,
        grid: Option<PixelGrid>,
        domain: Option<ProjectionDomain>,
    ) -> ProjectedBox {
        let mut parent = parent;
        parent.preserve_pixel_edges |= self.styles.preserves_pixel_edges(id);
        let grid = grid.filter(|_| !parent.preserve_pixel_edges);
        let project = |flip, translation| {
            domain.map_or((bounds, None), |domain| {
                self.project_sample(id, bounds, flip, translation, domain)
            })
        };
        let (outer, local) = project(self.effective_flip_projection(id, bounds), [0.0; 2]);
        let world = local.map_or(parent.world, |local| parent.world.compose(local));
        let flips = domain.and_then(|_| self.motion.flips.endpoints(id, bounds));
        let translation = domain.and_then(|_| self.translation_motion_endpoints(id));
        let endpoints = (flips.is_some() || translation.is_some() || parent.endpoints.is_some())
            .then(|| {
                let parents = parent.endpoints.unwrap_or([parent.world; 2]);
                let flips = flips.map_or([self.effective_flip_projection(id, bounds); 2], |ends| {
                    ends.map(Some)
                });
                let translation = translation.unwrap_or_default();
                std::array::from_fn(|i| {
                    let (bounds, local) = project(flips[i], translation[i]);
                    (
                        bounds,
                        local.map_or(parents[i], |local| parents[i].compose(local)),
                    )
                })
            });
        let snap_at = |world: TransformSpace| snap_world(grid?, world.snap_affine()?);
        let pixel = snap_at(world);
        let glide = endpoints.and_then(|[(start, from), (rest, to)]| {
            let displayed_start = (flips.is_some() || translation.is_some())
                .then(|| {
                    self.motion
                        .glide_starts
                        .get(&id)
                        .filter(|snapshot| Some(snapshot.grid) == grid)
                        .map(|snapshot| snapshot.apply(start))
                })
                .flatten();
            Some(Glide {
                current: pixel?,
                start: (snap_at(from)?, start),
                rest: (snap_at(to)?, rest),
                displayed_start,
            })
        });
        ProjectedBox {
            outer,
            local,
            space: ProjectionSpace {
                world,
                endpoints: endpoints.map(|ends| ends.map(|(_, world)| world)),
                ..parent
            },
            glide,
            snap: pixel.filter(|_| glide.is_none()),
            endpoints: endpoints.map_or([outer; 2], |ends| ends.map(|(bounds, _)| bounds)),
        }
    }

    fn project_sample(
        &self,
        id: NodeId,
        bounds: Rect,
        flip: Option<FlipProjection>,
        translation: [f32; 2],
        domain: ProjectionDomain,
    ) -> PaintProjection {
        let geometry = self.project_bounds(
            id,
            bounds,
            self.layer_projections.get(id),
            flip,
            translation,
            domain,
        );
        let space = if domain == ProjectionDomain::Paint {
            self.with_paint_transform(id, bounds, geometry)
        } else {
            geometry
        };
        (
            flip.map_or(bounds, |flip| flip.redraw_bounds(bounds)),
            space,
        )
    }

    fn with_paint_transform(
        &self,
        id: NodeId,
        bounds: Rect,
        geometry: Option<TransformSpace>,
    ) -> Option<TransformSpace> {
        let Some(&transform) = self.spatial.paint_transforms.get(id) else {
            return geometry;
        };
        let origin = [bounds.x, bounds.y];
        let paint = TransformSpace::Affine(
            Affine2d::translation(origin)
                .compose(transform)
                .compose(Affine2d::translation(origin.map(|px| -px))),
        );
        Some(geometry.map_or(paint, |geometry| paint.compose(geometry)))
    }

    /// The border box projected with the paint-only effects of this node and its ancestors.
    pub fn paint_bounds(&self, id: NodeId) -> Option<Rect> {
        let (sample, _) =
            self.projected_surface_box(id, ProjectionDomain::Paint, self.screen_snap(id))?;
        sample.space.world.bounds(sample.draw_bounds())
    }

    /// The border box projected with paint-only effects and the surface's physical pixel snap.
    pub fn snapped_paint_bounds(&self, id: NodeId) -> Option<Rect> {
        let (sample, _) =
            self.projected_surface_box(id, ProjectionDomain::Paint, self.screen_snap(id))?;
        let draw = sample.draw_bounds();
        let snapped = if sample.space.preserve_pixel_edges || sample.glide.is_some() {
            draw
        } else {
            sample.snap.map_or(draw, |snap| snap.rect(draw))
        };
        sample.space.world.bounds(snapped)
    }

    /// The resolved child clip box in surface coordinates using the active pixel snap.
    pub fn snapped_child_clip_rect(&self, id: NodeId) -> Option<Rect> {
        let axes = self.styles.clip_axes(id);
        if axes == [false; 2] {
            return None;
        }
        let (sample, _) =
            self.projected_surface_box(id, ProjectionDomain::Paint, self.screen_snap(id))?;
        let snap = if sample.space.preserve_pixel_edges || sample.glide.is_some() {
            None
        } else {
            sample.snap
        };
        let shape = sample.clip(self.padding_clip(id, sample.outer, axes));
        let contour = shape.resolve(snap);
        sample.space.world.contour_bounds(contour)
    }

    /// The untransformed border box relative to its Taffy parent.
    pub fn local_bounds(&self, id: NodeId) -> Option<Rect> {
        self.links.contains_key(id).then(|| self.spatial.bounds[id])
    }

    /// The untransformed border box in surface layout coordinates.
    pub fn bounds(&self, id: NodeId) -> Option<Rect> {
        if let Some(bounds) = self.exit_snapshot_bounds(id) {
            return Some(bounds);
        }
        let local = self.local_bounds(id)?;
        let [x, y] = self.layout_origin_f64(self.layout.parent(id), None);
        Some(Rect {
            x: (x + f64::from(local.x)) as f32,
            y: (y + f64::from(local.y)) as f32,
            ..local
        })
    }

    // Stop before a shared ancestor so its translation cannot swallow small offsets.
    fn layout_origin_f64(&self, mut node: Option<NodeId>, relative_to: Option<NodeId>) -> [f64; 2] {
        let mut sum = [0.0; 2];
        while let Some(id) = node {
            if node == relative_to {
                return sum;
            }
            let snapshot = self.exit_snapshot_bounds(id);
            let rect = snapshot.unwrap_or(self.spatial.bounds[id]);
            sum[0] += f64::from(rect.x);
            sum[1] += f64::from(rect.y);
            if snapshot.is_some() {
                break;
            }
            node = self.layout.parent(id);
        }
        if let Some(other) = relative_to.filter(|id| self.links.contains_key(*id)) {
            let [x, y] = self.layout_origin_f64(Some(other), None);
            sum[0] -= x;
            sum[1] -= y;
        }
        sum
    }

    pub(crate) fn bounds_with_origin(&self, id: NodeId) -> Option<(Rect, [f64; 2])> {
        if let Some(bounds) = self.exit_snapshot_bounds(id) {
            return Some((bounds, [f64::from(bounds.x), f64::from(bounds.y)]));
        }
        let local = self.local_bounds(id)?;
        let [ox, oy] = self.layout_origin_f64(self.layout.parent(id), None);
        let origin = [ox + f64::from(local.x), oy + f64::from(local.y)];
        Some((
            Rect {
                x: origin[0] as f32,
                y: origin[1] as f32,
                ..local
            },
            origin,
        ))
    }

    pub(crate) fn natural_to_display_bounds(&self, id: NodeId, natural: Rect) -> Rect {
        natural.translated([self.reveal_child_offset_x(id), 0.0])
    }

    pub(crate) fn relative_bounds(&self, id: NodeId, bounds: Rect) -> Rect {
        let [x, y] = self.layout_origin_f64(self.layout.parent(id), None);
        Rect {
            x: (f64::from(bounds.x) - x) as f32,
            y: (f64::from(bounds.y) - y) as f32,
            ..bounds
        }
    }

    /// Converts surface coordinates back to parent-local coordinates, preserving an axis's
    /// exact local value when the supplied surface coordinate equals its f32 projection.
    pub(crate) fn relative_bounds_preserving_round_trip(&self, id: NodeId, bounds: Rect) -> Rect {
        let [ox, oy] = self.layout_origin_f64(self.layout.parent(id), None);
        let current = self.local_bounds(id);
        let x = match current {
            Some(local) if (ox + f64::from(local.x)) as f32 == bounds.x => local.x,
            _ => (f64::from(bounds.x) - ox) as f32,
        };
        let y = match current {
            Some(local) if (oy + f64::from(local.y)) as f32 == bounds.y => local.y,
            _ => (f64::from(bounds.y) - oy) as f32,
        };
        Rect { x, y, ..bounds }
    }

    pub(crate) fn write_local_bounds(&mut self, id: NodeId, local: Rect) -> bool {
        let changed = self.write_local_bounds_in_layout(id, local, false, &mut None, None);
        if changed {
            self.invalidate_affines();
        }
        self.settle_shared_element_arrival_for(id);
        changed
    }

    pub(crate) fn write_local_bounds_in_layout(
        &mut self,
        id: NodeId,
        local: Rect,
        defer_flip: bool,
        invalidated: &mut Option<(NodeId, u64)>,
        single_root: Option<NodeId>,
    ) -> bool {
        let Some(old) = self.local_bounds(id) else {
            return false;
        };
        if old != local {
            self.capture_collapsing_shared_element(id, local);
            if self.motion.flips.contains(id) {
                self.retain_glide_start(id);
            } else if !self.motion.glide_starts.is_empty()
                && self.translation_motion_endpoints(id).is_none()
            {
                self.motion.glide_starts.remove(&id);
            }
        }
        self.note(id, Caps::LAID_OUT);
        let changed = self.spatial.write(id, local);
        if changed {
            self.dirty_hit_branch_with_root(id, single_root);
            // Normalize only the comparison passed to the vertical index.
            // The published bounds and all geometry observers keep both widths.
            let mut prior_band = old;
            if old.width != local.width
                && old.height == local.height
                && old.y == local.y
                && matches!(self.kinds[id], crate::NodeKind::Text(_))
                && self.same_vertical_text_metrics(id, old, local)
            {
                prior_band.width = local.width;
            }
            self.mark_layout_paint(id, prior_band, local, invalidated);
        }
        self.note_shared_element_layout(id, old, local);
        if !changed {
            return false;
        }
        if !defer_flip {
            self.layout_transition_changed(id, old, local, [0.0; 2]);
        }
        if (old.width, old.height) == (local.width, local.height) {
            self.mark_semantic_geometry(id);
        } else {
            self.mark_semantics(id);
        }
        true
    }

    pub(crate) fn retain_glide_start(&mut self, id: NodeId) {
        let snapshot = self.screen_snap(id).and_then(|grid| {
            let (sample, _) =
                self.projected_surface_box(id, ProjectionDomain::Paint, Some(grid))?;
            let shown = sample.glide?.outer(sample.outer);
            let raw = sample.outer;
            let [dx, dy] = [shown.x - raw.x, shown.y - raw.y];
            Some(GlideStart {
                grid,
                edges: [
                    dx,
                    dx + shown.width - raw.width,
                    dy,
                    dy + shown.height - raw.height,
                ],
            })
        });
        if let Some(snapshot) = snapshot {
            self.note(id, Caps::MOTION);
            self.motion.glide_starts.insert(id, snapshot);
        } else {
            self.motion.glide_starts.remove(&id);
        }
    }

    /// Maps a node to its projected parent's coordinates before scroll when the mapping is affine.
    /// Use `None` as the parent for a surface root or a detached overlay.
    pub fn parent_affine(&self, id: NodeId, parent: Option<NodeId>) -> Option<Affine2d> {
        self.parent_space(id, parent)?.affine()
    }

    /// Projects a node's plane into the parent's coordinates before scroll.
    pub fn parent_homography(&self, id: NodeId, parent: Option<NodeId>) -> Option<Homography2d> {
        Some(self.parent_space(id, parent)?.homography())
    }

    pub(crate) fn parent_space(
        &self,
        id: NodeId,
        parent: Option<NodeId>,
    ) -> Option<TransformSpace> {
        self.parent_space_with(id, parent, Self::space_for_bounds)
    }

    fn parent_space_with(
        &self,
        id: NodeId,
        parent: Option<NodeId>,
        effect: impl FnOnce(&Self, NodeId, Rect) -> Option<TransformSpace>,
    ) -> Option<TransformSpace> {
        #[cfg(test)]
        tests::PARENT_SPACE_VISITS.set(tests::PARENT_SPACE_VISITS.get() + 1);
        let local = self.local_bounds(id)?;
        let origin = if parent == self.layout.parent(id) {
            [local.x, local.y]
        } else {
            self.layout_origin_f64(Some(id), parent).map(|v| v as f32)
        };
        let local = Rect::new(0.0, 0.0, local.width, local.height);
        Some(
            TransformSpace::Affine(Affine2d::translation(origin))
                .compose(effect(self, id, local).unwrap_or(TransformSpace::IDENTITY)),
        )
    }

    pub(crate) fn content_parent_space(
        &self,
        id: NodeId,
        parent: Option<NodeId>,
    ) -> Option<TransformSpace> {
        self.parent_space_with(id, parent, |tree, node, bounds| {
            tree.project_sample(
                node,
                bounds,
                tree.effective_flip_projection(node, bounds),
                [0.0; 2],
                ProjectionDomain::Content,
            )
            .1
        })
    }

    pub(crate) fn scrolled_space(&self, id: NodeId, world: TransformSpace) -> TransformSpace {
        let scroll = self.visual_scroll_offset(id);
        if scroll == [0.0; 2] {
            world
        } else {
            world.compose(TransformSpace::Affine(Affine2d::translation(
                scroll.map(|px| -px),
            )))
        }
    }

    /// Projects a node's child coordinates to the surface, including visual scroll overshoot.
    pub fn child_homography(&self, id: NodeId) -> Option<Homography2d> {
        Some(
            self.scrolled_space(id, self.compute_world_space(id, ProjectionDomain::Content)?)
                .homography(),
        )
    }

    /// Projects node-local points to the surface when all inherited transforms are affine.
    /// Use [`Self::world_homography`] when the tree uses depth or perspective.
    pub fn world_affine(&self, id: NodeId) -> Option<Affine2d> {
        self.world_space(id)?.affine()
    }

    /// Projects the node-local Z=0 plane to the surface, including inherited scroll and transforms.
    pub fn world_homography(&self, id: NodeId) -> Option<Homography2d> {
        Some(self.world_space(id)?.homography())
    }

    /// Physical pixels per local unit on the node's snapped axes, including portal host scaling.
    /// `scale` is the density of the presenting surface before local transforms.
    pub fn presentation_pixel_density(&self, id: NodeId, scale: f32) -> Option<[f32; 2]> {
        PixelSnap::new(scale, self.world_space(id)?.snap_affine()?).map(PixelSnap::density)
    }

    pub(crate) fn world_space(&self, id: NodeId) -> Option<TransformSpace> {
        self.cached_world_space(id)
            .or_else(|| self.compute_world_space(id, ProjectionDomain::Border))
    }

    fn cached_world_space(&self, id: NodeId) -> Option<TransformSpace> {
        let world = self.spatial.transformed.get(id).copied()?;
        let roots = &self.spatial.dirty_affine_roots;
        if self.spatial.dirty_transforms && (roots.is_empty() || self.affected_by_affines(id)) {
            return None;
        }
        Some(world)
    }

    fn affected_by_affines(&self, id: NodeId) -> bool {
        let mut next = Some(id);
        for _ in 0..self.len() {
            let Some(node) = next else { return false };
            if self.spatial.dirty_affine_roots.contains(&node) {
                return true;
            }
            next = self.route_parent(node).or_else(|| self.portal_parent(node));
        }
        next.is_some()
    }

    fn compute_world_space(&self, id: NodeId, domain: ProjectionDomain) -> Option<TransformSpace> {
        let mut world = TransformSpace::IDENTITY;
        let mut node = id;
        let mut remaining = self.len();
        loop {
            remaining = remaining.checked_sub(1)?;
            let parent = self.route_parent(node);
            let edge = if node == id && domain == ProjectionDomain::Border {
                self.parent_space(node, parent)?
            } else {
                self.content_parent_space(node, parent)?
            };
            world = edge.compose(world);
            if let Some(parent) = parent {
                world = self
                    .scrolled_space(parent, TransformSpace::IDENTITY)
                    .compose(world);
                node = parent;
            } else if let Some(panel) = self.portal_parent(node) {
                node = panel;
            } else {
                return Some(world);
            }
        }
    }

    pub(crate) fn portal_base_space(&self, root: NodeId) -> TransformSpace {
        self.portal_space(root).map_or_else(
            || {
                self.portal_parent(root)
                    .and_then(|panel| self.world_space(panel))
                    .unwrap_or(TransformSpace::IDENTITY)
            },
            |(world, _)| world,
        )
    }

    pub(crate) fn projected_surface_box(
        &self,
        id: NodeId,
        domain: ProjectionDomain,
        grid: Option<PixelGrid>,
    ) -> Option<(ProjectedBox, ProjectionSpace)> {
        let root = self.routed_root(id);
        let base = self.portal_base_space(root);
        let mut result = None;
        self.visit_projected_ancestry(
            id,
            ProjectionSpace::new(base),
            grid,
            domain,
            |node, sample, parent| {
                if node == id {
                    result = Some((sample, parent));
                }
                Some(())
            },
        )?;
        result
    }

    fn visit_projected_ancestry(
        &self,
        id: NodeId,
        base: ProjectionSpace,
        grid: Option<PixelGrid>,
        domain: ProjectionDomain,
        mut visit: impl FnMut(NodeId, ProjectedBox, ProjectionSpace) -> Option<()>,
    ) -> Option<()> {
        self.visit_projected_ancestry_with_leaf(id, base, grid, domain, domain, &mut visit)
    }

    fn visit_projected_ancestry_with_leaf(
        &self,
        id: NodeId,
        base: ProjectionSpace,
        grid: Option<PixelGrid>,
        ancestor_domain: ProjectionDomain,
        leaf_domain: ProjectionDomain,
        visit: &mut dyn FnMut(NodeId, ProjectedBox, ProjectionSpace) -> Option<()>,
    ) -> Option<()> {
        let mut parent = base;
        let mut origin: Option<[f32; 2]> = None;
        let mut iter = self.ancestors(id);
        walk_ancestors_rev(&mut iter, &mut |node| {
            #[cfg(test)]
            tests::PARENT_SPACE_VISITS.set(tests::PARENT_SPACE_VISITS.get() + 1);
            let bounds = match origin {
                Some(origin) => self
                    .exit_snapshot_bounds(node)
                    .or_else(|| Some(self.local_bounds(node)?.translated(origin)))?,
                None => self.bounds(node)?,
            };
            let domain = if node == id {
                leaf_domain
            } else {
                ancestor_domain
            };
            let sample = self.project_box(node, bounds, parent, grid, Some(domain));
            visit(node, sample, parent)?;
            origin = Some([bounds.x, bounds.y]);
            parent = self.scroll_projection(node, sample.space);
            Some(())
        })
    }

    pub(crate) fn scroll_projection(&self, id: NodeId, space: ProjectionSpace) -> ProjectionSpace {
        let scroll = self.visual_scroll_offset(id);
        if scroll == [0.0; 2] {
            space
        } else {
            space.compose(TransformSpace::Affine(Affine2d::translation(
                scroll.map(|px| -px),
            )))
        }
    }

    pub(crate) fn invalidate_affines(&mut self) {
        self.spatial.dirty_affine_roots.clear();
        self.spatial.dirty_transforms = !self.transforms.is_empty();
    }

    pub(crate) fn invalidate_affine_branch(&mut self, id: NodeId) {
        if self.transforms.is_empty() {
            self.invalidate_affines();
            return;
        }
        if self.spatial.dirty_transforms
            && (self.spatial.dirty_affine_roots.is_empty() || self.affected_by_affines(id))
        {
            return;
        }
        let roots = &mut self.spatial.dirty_affine_roots;
        if roots.len() == roots.inline_size() {
            self.invalidate_affines();
        } else {
            roots.push(id);
            self.spatial.dirty_transforms = true;
        }
    }

    pub(crate) fn refresh_affines(&mut self) {
        if !self.spatial.dirty_transforms {
            return;
        }
        let mut work = std::mem::take(&mut self.spatial.affine_work);
        let full = self.spatial.dirty_affine_roots.is_empty();
        let budget = self.transforms.len();
        let mut scan = full || budget <= 32 || self.layers().len() > budget;
        if !scan {
            // Keep the roots intact for a possible switch to the sparse index.
            // Portals inherit transforms through their host, outside its subtree.
            work.extend(self.spatial.dirty_affine_roots.iter().copied());
            work.extend(self.layers().paint_order().filter_map(|layer| {
                let panel = self.portal_parent(layer.root)?;
                self.affected_by_affines(panel).then_some(layer.root)
            }));
            let mut visited = 0;
            while let Some(id) = work.pop() {
                visited += 1;
                let children = self.children(id);
                // Charge the frontier before pushing it: a wide list should
                // neither walk nor allocate space for all its children.
                if visited + work.len() + children.len() > budget {
                    scan = true;
                    work.clear();
                    break;
                }
                work.extend(
                    children
                        .iter()
                        .copied()
                        .filter(|&child| !self.layers().is_layer_root(child)),
                );
                if self.transforms.contains_key(id) {
                    self.refresh_affine(id);
                }
            }
        }
        if scan {
            work.extend(
                self.transforms
                    .keys()
                    .filter(|&id| full || self.affected_by_affines(id)),
            );
            for id in work.drain(..) {
                self.refresh_affine(id);
            }
        }
        self.spatial.dirty_affine_roots.clear();
        self.spatial.affine_work = work;
        self.spatial.dirty_transforms = false;
        self.track_observation(|stats| stats.affine_refreshes += 1);
    }

    fn refresh_affine(&mut self, id: NodeId) {
        if let Some(world) = self.compute_world_space(id, ProjectionDomain::Border) {
            self.spatial.transformed.insert(id, world);
        } else {
            self.spatial.transformed.remove(id);
        }
    }

    pub(crate) fn clear_affine(&mut self, id: NodeId) {
        self.spatial.transformed.remove(id);
    }

    pub(crate) fn space_for_bounds(&self, id: NodeId, bounds: Rect) -> Option<TransformSpace> {
        self.space_with_layer_projection(id, bounds, self.layer_projections.get(id))
    }

    /// Projects `bounds` using resting transforms, sticky offsets, and layer projections,
    /// omitting transient FLIP interpolation so scroll reveal targets the settled layout box.
    pub(crate) fn resting_space_for_bounds(
        &self,
        id: NodeId,
        bounds: Rect,
    ) -> Option<TransformSpace> {
        self.project_bounds(
            id,
            bounds,
            self.layer_projections.get(id),
            None,
            [0.0; 2],
            ProjectionDomain::Border,
        )
    }

    pub(crate) fn effective_flip_projection(
        &self,
        id: NodeId,
        bounds: Rect,
    ) -> Option<FlipProjection> {
        self.motion
            .flips
            .projection(id, bounds)
            .or_else(|| self.frozen_exit_flip(id, bounds))
    }

    pub(crate) fn space_with_layer_projection(
        &self,
        id: NodeId,
        bounds: Rect,
        projection: Option<&crate::tree::LayerProjection>,
    ) -> Option<TransformSpace> {
        self.project_bounds(
            id,
            bounds,
            projection,
            self.effective_flip_projection(id, bounds),
            [0.0; 2],
            ProjectionDomain::Border,
        )
    }

    pub(crate) fn ancestor_flip_affine(&self, id: NodeId) -> Option<Affine2d> {
        if !self.motion.flips.running() {
            return None;
        }
        let mut composed: Option<Affine2d> = None;
        for ancestor in self.ancestors(id).skip(1) {
            if self.layers.is_layer_root(ancestor) {
                break;
            }
            if let Some(bounds) = self.bounds(ancestor)
                && let Some(flip) = self.motion.flips.projection(ancestor, bounds)
            {
                let step = flip.affine(bounds, true);
                composed = Some(composed.map_or(step, |inner| step.compose(inner)));
            }
        }
        composed
    }

    fn exit_ancestor_flip_compensation(&self, id: NodeId) -> Option<Affine2d> {
        let captured = self.exit_snapshot_ancestor_flip(id);
        let current_inv = self
            .ancestor_flip_affine(id)
            .and_then(|affine| affine.inverse(1e-6));
        match (current_inv, captured) {
            (Some(inv), Some(cap)) => Some(inv.compose(cap)),
            (Some(inv), None) => Some(inv),
            (None, Some(cap)) => Some(cap),
            (None, None) => None,
        }
    }

    pub(crate) fn parent_flip_visual_origin(&self, parent: NodeId) -> Option<[f32; 2]> {
        let rect = self.bounds(parent)?;
        if !(rect.width > 0.0 && rect.height > 0.0) {
            return None;
        }
        let mut point = [rect.x, rect.y];
        if self.motion.flips.running() {
            for ancestor in self.ancestors(parent) {
                if let Some(anc_bounds) = self.bounds(ancestor)
                    && let Some(flip) = self.motion.flips.projection(ancestor, anc_bounds)
                {
                    point = flip.affine(anc_bounds, true).point(point);
                }
                if self.layers.is_layer_root(ancestor) {
                    break;
                }
            }
        }
        point.into_iter().all(f32::is_finite).then_some(point)
    }

    // A paint sample adds endpoint translation before the optional paint-only effect.
    // Spatial border mappings retain the final layout box as their input domain.
    fn project_bounds(
        &self,
        id: NodeId,
        bounds: Rect,
        projection: Option<&crate::tree::LayerProjection>,
        flip: Option<FlipProjection>,
        translation: [f32; 2],
        domain: ProjectionDomain,
    ) -> Option<TransformSpace> {
        let sticky = self.sticky_offset(id);
        let offset = projection.map_or([0.0; 2], |projection| projection.offset);
        let slide = if domain == ProjectionDomain::Paint {
            self.layer_entrance_slide_offset(id)
        } else {
            [0.0; 2]
        };
        let offset = std::array::from_fn(|axis| {
            offset[axis] + sticky[axis] + translation[axis] + slide[axis]
        });
        let placement =
            (offset != [0.0; 2]).then(|| TransformSpace::Affine(Affine2d::translation(offset)));
        let displayed = flip.map_or(bounds, |flip| flip.bounds);
        let local = self
            .presentation_transform(id, projection)
            .map(|transform| {
                if transform.is_affine() {
                    TransformSpace::Affine(transform.affine(displayed))
                } else {
                    TransformSpace::Projective(transform.matrix4(displayed))
                }
            });
        let local = flip.map_or(local, |flip| {
            let resize =
                TransformSpace::Affine(flip.affine(bounds, domain != ProjectionDomain::Border));
            Some(local.map_or(resize, |local| local.compose(resize)))
        });
        let mut combined = match (placement, local) {
            (Some(placement), Some(local)) => Some(placement.compose(local)),
            (placement, local) => placement.or(local),
        };
        if self.is_exit_snapshot_root(id)
            && let Some(mut cancel) = self.exit_ancestor_flip_compensation(id)
        {
            if let Some(surface) = self.bounds(id) {
                let shift = [surface.x - bounds.x, surface.y - bounds.y];
                if shift[0].abs() > 1e-5 || shift[1].abs() > 1e-5 {
                    cancel = Affine2d::translation([-shift[0], -shift[1]])
                        .compose(cancel)
                        .compose(Affine2d::translation(shift));
                }
            }
            let cancel = TransformSpace::Affine(cancel);
            combined = Some(combined.map_or(cancel, |local| cancel.compose(local)));
        }
        combined
    }

    /// The node's local visual effect in draw space, when present and affine.
    pub fn local_affine(&self, id: NodeId) -> Option<Affine2d> {
        self.space_for_bounds(id, self.bounds(id)?)?.affine()
    }

    pub(crate) fn node_to_surface(&self, id: NodeId) -> Option<TransformSpace> {
        let bounds = self.bounds(id)?;
        Some(
            self.world_space(id)?
                .compose(TransformSpace::Affine(Affine2d::translation([
                    -bounds.x, -bounds.y,
                ]))),
        )
    }

    pub(crate) fn content_to_surface(&self, id: NodeId) -> Option<TransformSpace> {
        if !self.has_visual_transforms() {
            return Some(TransformSpace::IDENTITY);
        }
        let bounds = self.bounds(id)?;
        Some(
            self.compute_world_space(id, ProjectionDomain::Content)?
                .compose(TransformSpace::Affine(Affine2d::translation([
                    -bounds.x, -bounds.y,
                ]))),
        )
    }

    /// Converts a surface point to the coordinate space returned by [`Self::bounds`].
    pub fn layout_point(&self, id: NodeId, point: [f32; 2]) -> Option<[f32; 2]> {
        self.node_to_surface(id)?.unproject(point)
    }

    /// The projected border box in surface coordinates, clipped to the camera's front half-space.
    pub fn visual_bounds(&self, id: NodeId) -> Option<Rect> {
        let bounds = self.local_bounds(id)?;
        self.visual_rect(id, Rect::new(0.0, 0.0, bounds.width, bounds.height))
    }

    /// Projects a node-local rectangle into surface coordinates, clipped to the camera's front half-space.
    pub fn visual_rect(&self, id: NodeId, local: Rect) -> Option<Rect> {
        if self
            .surface_ancestors(id)
            .any(|node| self.layers.is_placement_hidden(node))
        {
            return None;
        }
        self.world_space(id)?.bounds(local)
    }

    pub(crate) fn child_clip_shape(&self, id: NodeId, bounds: Rect) -> Option<ClipBox> {
        let axes = self.styles.clip_axes(id);
        (axes != [false; 2]).then(|| self.padding_clip(id, bounds, axes))
    }

    pub(crate) fn padding_clip(&self, id: NodeId, bounds: Rect, axes: [bool; 2]) -> ClipBox {
        self.padding_clip_with_corners(id, bounds, axes, self.resolved_corners(id))
    }

    pub(crate) fn padding_clip_with_corners(
        &self,
        id: NodeId,
        bounds: Rect,
        axes: [bool; 2],
        corners: Corners,
    ) -> ClipBox {
        self.padding_clip_with_corners_and_smoothing(
            id,
            bounds,
            axes,
            corners,
            self.resolved_corner_smoothing(id),
        )
    }

    pub(crate) fn padding_clip_with_corners_and_smoothing(
        &self,
        id: NodeId,
        bounds: Rect,
        axes: [bool; 2],
        corners: Corners,
        corner_smoothing: f32,
    ) -> ClipBox {
        let gutter = self.scrollbar_insets(id);
        let direction = self.layout.direction(id);
        let mut border = self.styles.painted_border(id, direction);
        for (border, gutter) in
            border
                .0
                .iter_mut()
                .zip([gutter.left, gutter.right, gutter.top, gutter.bottom])
        {
            *border += gutter;
        }
        let bounds = self.align_non_overflowing_scroll_clip(id, bounds, axes, border);
        ClipBox::padding_box(bounds, corners, border, axes).with_corner_smoothing(corner_smoothing)
    }

    /// Aligns the clip box of a non-overflowing, un-scrolled scroll container for sub-pixel
    /// `f32` accumulation residue without ever expanding past the container's own snapped
    /// padding box, turning a zero-area axis positive, or relaxing `overflow: .clip` / `.hidden`
    /// or scrolled containers.
    fn align_non_overflowing_scroll_clip(
        &self,
        id: NodeId,
        mut bounds: Rect,
        axes: [bool; 2],
        border: BorderWidths,
    ) -> Rect {
        const MAX_ULP_SLACK_DP: f32 = 1.0e-4;

        let Some(&flags) = self.styles.flags.get(id) else {
            return bounds;
        };
        if !flags.scrolls() || flags.clip_children() {
            return bounds;
        }
        let Some(measured) = self.layout.measured_scroll_overflow(id, bounds) else {
            return bounds;
        };
        let rect = measured.rect;
        let reversed = measured.reversed;
        let raw_signed = measured.raw_signed;
        let scale = self.scroll_overflow_scale(id);
        let max_slack = (0.125 / scale).min(MAX_ULP_SLACK_DP);
        let limit = self.scroll_limit(id);
        let offset = self.visual_scroll_offset(id);
        let overflow_policy = [flags.overflow_x, flags.overflow_y];
        let border = border.sanitized().0;
        let snap = self
            .world_space(id)
            .and_then(|world| self.space_snap(id, world));
        let orig_snapped = snap.map(|snap| snap.rect(bounds));

        for axis in 0..2 {
            if !axes[axis]
                || matches!(overflow_policy[axis], Overflow::Clip | Overflow::Hidden)
                || limit[axis] != 0.0
                || offset[axis] != 0.0
            {
                continue;
            }
            let (origin, length) = if axis == 0 {
                (bounds.x, bounds.width)
            } else {
                (bounds.y, bounds.height)
            };
            let (start_border, end_border) = if axis == 0 {
                (border[0], border[1])
            } else {
                (border[2], border[3])
            };
            // Never expand a zero-area or degenerate padding axis into a positive clip.
            if !origin.is_finite()
                || !length.is_finite()
                || length <= 0.0
                || length - (start_border + end_border) <= 0.0
            {
                continue;
            }
            let raw_overflow = raw_signed[axis].abs();
            if !raw_overflow.is_finite() || raw_overflow > max_slack {
                continue;
            }
            let is_rev = reversed[axis];
            let (mut pad_start, mut pad_end) = (0.0_f32, 0.0_f32);
            if is_rev {
                if start_border == 0.0 && raw_signed[axis] < 0.0 {
                    pad_start = raw_overflow;
                }
            } else {
                if end_border == 0.0 && raw_signed[axis] > 0.0 {
                    pad_end = raw_overflow;
                }
                let rect_start = if axis == 0 { rect[0] } else { rect[2] };
                if start_border == 0.0 && rect_start < 0.0 && -rect_start <= max_slack {
                    pad_start = -rect_start;
                }
            }
            if pad_start == 0.0 && pad_end == 0.0 {
                continue;
            }

            let mut candidate = bounds;
            if axis == 0 {
                candidate.x -= pad_start;
                candidate.width += pad_start + pad_end;
            } else {
                candidate.y -= pad_start;
                candidate.height += pad_start + pad_end;
            }

            // Hard containment invariant: never expand the clip past the scroll container's
            // own snapped outer/padding box.
            if let (Some(snap), Some(orig_snapped)) = (snap, orig_snapped) {
                let cand_snapped = snap.rect(candidate);
                let eps = (1.0e-5 / scale).min(1.0e-5);
                let within_snapped = if axis == 0 {
                    cand_snapped.x + eps >= orig_snapped.x
                        && cand_snapped.x + cand_snapped.width
                            <= orig_snapped.x + orig_snapped.width + eps
                } else {
                    cand_snapped.y + eps >= orig_snapped.y
                        && cand_snapped.y + cand_snapped.height
                            <= orig_snapped.y + orig_snapped.height + eps
                };
                if !within_snapped {
                    continue;
                }
            }
            bounds = candidate;
        }
        bounds
    }

    pub(crate) fn space_snap(&self, id: NodeId, world: TransformSpace) -> Option<PixelSnap> {
        self.clip_snap(id, world.snap_affine()?)
    }

    pub(crate) fn clip_snap(&self, id: NodeId, world: Affine2d) -> Option<PixelSnap> {
        let grid = self.screen_snap(id)?;
        if !self.styles.pixel_snaps.is_empty()
            && self
                .ancestors(id)
                .any(|node| self.styles.preserves_pixel_edges(node))
        {
            return None;
        }
        snap_world(grid, world)
    }

    pub(crate) fn clip_in_surface(&self, id: NodeId) -> Option<Rect> {
        self.clip_in_surface_except(id, |_| false)
    }

    /// Tests a surface point against the clips applied along a live node's paint route.
    pub fn point_passes_clips(&self, id: NodeId, point: [f32; 2]) -> bool {
        self.visit_clip_contours(
            id,
            true,
            |_| false,
            |contour, world| contour.contains(world.unproject(point)?).then_some(()),
        )
        .is_some()
    }

    pub(crate) fn clip_in_surface_except(
        &self,
        id: NodeId,
        except: impl Fn(NodeId) -> bool,
    ) -> Option<Rect> {
        self.clip_surface_rect(id, ClipContour::UNBOUNDED, false, except, |_, _| true)
    }

    /// Bounds the collision viewport after projecting each ancestor contour into its plane.
    /// A missing transform uses surface coordinates. A missing result indicates no visible area.
    pub(crate) fn clip_in_plane(
        &self,
        id: NodeId,
        viewport: Rect,
        plane_to_surface: Option<Homography2d>,
    ) -> Option<Rect> {
        viewport.intersection(viewport)?;
        let mut clip = viewport;
        self.visit_clip_contours(
            id,
            false,
            |_| false,
            |contour, world| {
                clip = if let Some(plane) = plane_to_surface {
                    clip_plane_to_contour(clip, plane, contour, world)?.intersection(clip)?
                } else {
                    projected_clip(clip, contour, world)?
                };
                Some(())
            },
        )?;
        Some(clip)
    }

    fn clip_surface_rect(
        &self,
        id: NodeId,
        mut clip: Rect,
        closed: bool,
        except: impl Fn(NodeId) -> bool,
        mut intersects: impl FnMut(ClipContour<'_>, TransformSpace) -> bool,
    ) -> Option<Rect> {
        self.visit_clip_contours(id, true, except, |contour, world| {
            clip = clip_overlap(clip, world.contour_bounds(contour)?, closed)?;
            intersects(contour, world).then_some(())
        })?;
        Some(clip)
    }

    /// Clips a local-space rectangle against every contour along `id`'s paint/hit route
    /// (surface viewport, rounded/rotated/polygon ancestors, and enclosing panel-clipped portals).
    pub(crate) fn clip_local_rect_to_route_clips(
        &self,
        id: NodeId,
        local: Rect,
        plane: Homography2d,
    ) -> Option<Rect> {
        local.intersection(local)?;
        let mut clip = local;
        self.visit_clip_contours(
            id,
            true,
            |_| false,
            |contour, world| {
                clip = clip_plane_to_contour(clip, plane, contour, world)?.intersection(clip)?;
                if contour.polygon().is_some() {
                    let relative = world.homography().inverse()?.compose(plane);
                    let depths = mapped_depth_planes(plane, relative);
                    let mut region = ConvexRegion::<16>::from_rect(clip)?;
                    for depth in depths {
                        region.clip(depth).ok()?;
                    }
                    for edge in contour_planes(relative, contour) {
                        region.clip(edge).ok()?;
                    }
                    if !region.overlaps(false) || !region.inside_depths(&depths) {
                        return None;
                    }
                    let poly_bounds = region.bounds(Some)?;
                    clip = clip.intersection(poly_bounds)?;
                }
                Some(())
            },
        )?;
        Some(clip)
    }

    pub(crate) fn visit_route_clips(
        &self,
        id: NodeId,
        clip_to_portal_viewport: bool,
        except: &dyn Fn(NodeId) -> bool,
        visit: &mut dyn FnMut(RouteClip<'_>, TransformSpace) -> Option<()>,
    ) -> Option<()> {
        self.local_bounds(id)?;
        let emit_letterbox =
            |node: NodeId,
             visit: &mut dyn FnMut(RouteClip<'_>, TransformSpace) -> Option<()>|
             -> Option<()> {
                if let Some(map) = self.surface_mapping(node).filter(|map| map.has_letterbox()) {
                    let [width, height] = map.logical_size();
                    let view = ClipBox::rect(Rect::new(0.0, 0.0, width, height));
                    visit(RouteClip::Box(view, None), TransformSpace::IDENTITY)?;
                }
                Some(())
            };

        let visit_panel_segment =
            |panel: NodeId,
             base: TransformSpace,
             next_portal_root: NodeId,
             next_surface: NodeId,
             visit: &mut dyn FnMut(RouteClip<'_>, TransformSpace) -> Option<()>|
             -> Option<TransformSpace> {
                self.local_bounds(panel)?;
                emit_letterbox(panel, visit)?;
                let mut panel_world = None;
                self.visit_projected_ancestry_with_leaf(
                    panel,
                    ProjectionSpace::new(base),
                    self.screen_snap(panel),
                    ProjectionDomain::Content,
                    ProjectionDomain::Border,
                    &mut |node, sample, _| {
                        let world = sample.space.world;
                        if !except(node) {
                            if let Some(authored) = self.styles.box_clip_path(node) {
                                let polygon = authored.resolve(sample.draw_bounds())?;
                                visit(RouteClip::Polygon(&polygon), world)?;
                            }
                            if node != panel
                                && let Some(shape) = self.child_clip_shape(node, sample.outer)
                            {
                                visit(RouteClip::Box(sample.clip(shape), sample.snap), world)?;
                            }
                        }
                        if node == panel {
                            panel_world = Some(world.compose(TransformSpace::Affine(
                                Affine2d::translation([sample.outer.x, sample.outer.y]),
                            )));
                        }
                        Some(())
                    },
                )?;
                let panel_world = panel_world?;
                if clip_to_portal_viewport {
                    let viewport = self.placement_viewport(next_surface)?;
                    visit(
                        RouteClip::Box(ClipBox::rect(viewport), None),
                        TransformSpace::IDENTITY,
                    )?;
                }
                let panel_clip = self.panel_padding_clip(panel)?;
                visit(
                    RouteClip::Box(panel_clip, self.space_snap(next_portal_root, panel_world)),
                    panel_world,
                )?;
                Some(panel_world)
            };

        let root_of_id = self.routed_root(id);
        let depth_budget = self.layers.len().saturating_add(1);
        let base = if self.panel_clipped_portal_link(root_of_id).is_some() {
            walk_portal_links_rev(self, id, depth_budget, &mut |step, cur_base| match step {
                PortalWalkStep::Outermost(outermost_panel) => {
                    let outer_root = self.routed_root(outermost_panel);
                    if let Some((world, _)) = self.portal_space(outer_root) {
                        if clip_to_portal_viewport
                            && let Some(surface) = self.layer_surface(outer_root)
                        {
                            let viewport = self.placement_viewport(surface)?;
                            visit(
                                RouteClip::Box(ClipBox::rect(viewport), None),
                                TransformSpace::IDENTITY,
                            )?;
                        }
                        Some(world)
                    } else if let Some(parent_panel) = self.portal_parent(outer_root) {
                        self.world_space(parent_panel)
                    } else {
                        Some(TransformSpace::IDENTITY)
                    }
                }
                PortalWalkStep::Link(link) => {
                    visit_panel_segment(link.panel, cur_base, link.portal_root, link.surface, visit)
                }
            })?
        } else {
            emit_letterbox(id, visit)?;
            if let Some((world, _)) = self.portal_space(root_of_id) {
                if clip_to_portal_viewport && let Some(surface) = self.layer_surface(root_of_id) {
                    let viewport = self.placement_viewport(surface)?;
                    visit(
                        RouteClip::Box(ClipBox::rect(viewport), None),
                        TransformSpace::IDENTITY,
                    )?;
                }
                world
            } else if let Some(panel) = self.portal_parent(root_of_id) {
                self.world_space(panel)?
            } else {
                TransformSpace::IDENTITY
            }
        };

        if self.panel_clipped_portal_link(root_of_id).is_some() {
            emit_letterbox(id, visit)?;
        }
        let Some(deepest_clip) = self.ancestors(id).find(|&node| {
            self.styles.box_clip_path(node).is_some()
                || node != id && self.styles.clip_axes(node) != [false; 2]
        }) else {
            return Some(());
        };
        self.visit_projected_ancestry(
            deepest_clip,
            ProjectionSpace::new(base),
            self.screen_snap(id),
            ProjectionDomain::Content,
            |node, sample, _| {
                if except(node) {
                    return Some(());
                }
                let world = sample.space.world;
                if let Some(authored) = self.styles.box_clip_path(node) {
                    let polygon = authored.resolve(sample.draw_bounds())?;
                    visit(RouteClip::Polygon(&polygon), world)?;
                }
                if node != id
                    && let Some(shape) = self.child_clip_shape(node, sample.outer)
                {
                    visit(RouteClip::Box(sample.clip(shape), sample.snap), world)?;
                }
                Some(())
            },
        )?;
        Some(())
    }

    fn visit_clip_contours(
        &self,
        id: NodeId,
        clip_to_portal_viewport: bool,
        except: impl Fn(NodeId) -> bool,
        mut visit: impl FnMut(ClipContour<'_>, TransformSpace) -> Option<()>,
    ) -> Option<()> {
        self.visit_route_clips(
            id,
            clip_to_portal_viewport,
            &except,
            &mut |clip, world| match clip {
                RouteClip::Box(box_clip, snap) => visit(box_clip.resolve(snap), world),
                RouteClip::Polygon(polygon) => visit(polygon.contour(), world),
            },
        )
    }

    pub(crate) fn visible_anchor_rect(
        &self,
        id: NodeId,
        bounds: Rect,
        viewport: Rect,
    ) -> Option<Rect> {
        let transform = self.node_to_surface(id)?;
        let closed = bounds.width == 0.0 || bounds.height == 0.0;
        if closed {
            viewport.intersection(viewport)?;
        }
        let point = bounds.width == 0.0 && bounds.height == 0.0;
        let projected = if point {
            let [left, top] = transform.point([bounds.x, bounds.y])?;
            Rect::new(left, top, 0.0, 0.0)
        } else {
            transform.bounds(bounds)?
        };
        let bounds_in_view = clip_overlap(projected, viewport, closed)?;
        let shaped = |contour: ClipContour<'_>, world| {
            world != TransformSpace::IDENTITY
                || contour.radii != [0.0; 4]
                || contour.polygon().is_some()
        };
        let mut needs_precision = false;
        let mut has_polygon = false;
        let mut has_rounding = false;
        let clipped = self.clip_surface_rect(
            id,
            bounds_in_view,
            closed,
            |_| false,
            |contour, world| {
                needs_precision |= shaped(contour, world);
                has_polygon |= contour.polygon().is_some();
                has_rounding |= contour.radii != [0.0; 4];
                true
            },
        )?;
        if !needs_precision {
            return Some(clipped);
        }
        if has_polygon && !point {
            let projection = transform.homography();
            let [x, y, w] = projection.0.map(|column| f64::from(column[2]));
            let near = [x, y, w - NEAR_W];
            let mut region = ConvexRegion::from_rect(bounds)?;
            for plane in std::iter::once(near).chain(rect_planes(projection, clipped, [true; 2])) {
                region.clip(plane).ok()?;
            }
            return (region.inside_depths(&[near])
                && self.polygonal_anchor_overlap(id, projection, region, 0, closed, has_rounding))
            .then_some(clipped);
        }
        self.clip_surface_rect(
            id,
            clipped,
            closed,
            |_| false,
            |contour, world| {
                if !shaped(contour, world) {
                    return true;
                }
                if point {
                    return world
                        .unproject([projected.x, projected.y])
                        .is_some_and(|local| contour.contains(local));
                }
                let part = match (world.affine(), transform.affine()) {
                    (Some(world), Some(transform)) => world.inverse(1e-6).and_then(|inverse| {
                        clip_overlap(
                            inverse.bounds(clipped),
                            inverse.compose(transform).bounds(bounds),
                            closed,
                        )
                    }),
                    _ => {
                        let world = world.homography();
                        map_rect_between_planes(bounds, transform.homography(), world)
                            .and_then(|local| clip_projected_rect(local, world, clipped))
                    }
                };
                part.is_some_and(|part| contour_overlaps(contour, part, closed))
            },
        )
    }

    fn polygonal_anchor_overlap(
        &self,
        id: NodeId,
        projection: Homography2d,
        mut region: ConvexRegion<ANCHOR_CLIP_VERTICES>,
        skip: usize,
        closed: bool,
        has_rounding: bool,
    ) -> bool {
        let mut index = 0;
        let mut overflow = None;
        let visible = self.visit_clip_contours(
            id,
            true,
            |_| false,
            |contour, world| {
                let relative = world.homography().inverse()?.compose(projection);
                let depths = mapped_depth_planes(projection, relative);
                for plane in depths.into_iter().chain(contour_planes(relative, contour)) {
                    if index >= skip {
                        match region.clip(plane) {
                            Ok(()) => {}
                            Err(ClipPlaneError::Capacity) => {
                                overflow = Some(index);
                                return None;
                            }
                            Err(ClipPlaneError::NonFinite) => return None,
                        }
                    }
                    index += 1;
                }
                (region.overlaps(closed) && region.inside_depths(&depths)).then_some(())
            },
        );
        if visible.is_some() {
            if !has_rounding {
                return true;
            }
            // Fast single-contour reject, followed by convex cutting-plane refinement so
            // multiple rounded ancestors must share a single common visible point.
            let mut active = region;
            for _ in 0..16 {
                let mut rounded_count = 0usize;
                let all_overlap = self
                    .visit_clip_contours(
                        id,
                        true,
                        |_| false,
                        |contour, world| {
                            if contour.polygon().is_some() || contour.radii == [0.0; 4] {
                                return Some(());
                            }
                            rounded_count += 1;
                            let relative = world.homography().inverse()?.compose(projection);
                            convex_region_overlaps_rounded(&active, relative, contour, closed)
                                .then_some(())
                        },
                    )
                    .is_some();
                if !all_overlap {
                    return false;
                }
                if rounded_count <= 1 {
                    return true;
                }
                let pts = active.points();
                if pts.is_empty() {
                    return false;
                }
                let inv_n = 1.0 / (pts.len() as f64);
                let centroid = [
                    pts.iter().map(|p| p[0]).sum::<f64>() * inv_n,
                    pts.iter().map(|p| p[1]).sum::<f64>() * inv_n,
                ];
                let mut separator = None;
                let _ = self.visit_clip_contours(
                    id,
                    true,
                    |_| false,
                    |contour, world| {
                        if contour.polygon().is_some() || contour.radii == [0.0; 4] {
                            return Some(());
                        }
                        let relative = world.homography().inverse()?.compose(projection);
                        if let Some(plane) =
                            separating_rounded_plane(centroid, relative, contour, closed)
                        {
                            separator = Some(plane);
                            return None;
                        }
                        Some(())
                    },
                );
                let Some(plane) = separator else {
                    return true;
                };
                if active.clip(plane).is_err() || !active.overlaps(closed) {
                    return false;
                }
            }
            return true;
        }
        let Some(skip) = overflow else {
            return false;
        };
        let points = region.points();
        let middle = points.len() / 2;
        [&points[1..=middle], &points[middle..]]
            .into_iter()
            .any(|section| {
                region.fan_section(section).is_some_and(|region| {
                    self.polygonal_anchor_overlap(
                        id,
                        projection,
                        region,
                        skip,
                        closed,
                        has_rounding,
                    )
                })
            })
    }

    pub(crate) fn visible_rect(&self, id: NodeId, bounds: Rect) -> Option<Rect> {
        self.node_to_surface(id)?
            .bounds(bounds)?
            .intersection(self.clip_in_surface(id)?)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::{NodeKind, NodeStyle, Transform2d, layout::Overflow};

    thread_local! {
        pub(super) static PARENT_SPACE_VISITS: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn affine_refresh_only_visits_changed_routes_and_their_sticky_descendants() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let branch = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let child = tree
            .spawn_child(branch, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let sibling = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let sticky = tree
            .spawn_child(
                sibling,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.position = crate::layout::Position::Sticky;
                }),
            )
            .unwrap();
        let translation = |x| Transform2d {
            translate: [x, 0.],
            ..Default::default()
        };
        for node in [root, branch, child, sibling, sticky] {
            tree.set_bounds(node, Rect::new(0., 0., 20., 20.));
            tree.set_transform(node, translation(1.)).unwrap();
        }
        tree.refresh_affines();
        let old = tree.cached_world_space(child).unwrap();
        let passes = tree.sticky_pass_count();
        tree.set_transform(branch, translation(5.)).unwrap();
        assert_eq!(tree.sticky_pass_count(), passes);
        assert_eq!(&tree.spatial.dirty_affine_roots[..], &[branch]);
        assert!(tree.cached_world_space(child).is_none());
        assert!(tree.cached_world_space(sibling).is_some());
        let updated = tree.world_space(child).unwrap();
        assert_ne!(updated, old);
        tree.refresh_affines();
        assert_eq!(tree.cached_world_space(child), Some(updated));
        tree.set_transform(sibling, translation(6.)).unwrap();
        assert_eq!(tree.sticky_pass_count(), passes + 1);
    }

    #[test]
    fn sparse_affine_refresh_bounds_the_frontier_and_clears_the_last_transform() {
        for count in [1, 33] {
            let mut tree = UiTree::new();
            let list = tree.spawn(NodeKind::Box, NodeStyle::default());
            for _ in 0..1024 {
                tree.spawn_child(list, NodeKind::Box, NodeStyle::default())
                    .unwrap();
            }
            let mut spinners = Vec::new();
            for _ in 0..count {
                let id = tree.spawn(NodeKind::Box, NodeStyle::default());
                tree.set_transform(
                    id,
                    Transform2d {
                        translate: [1., 0.],
                        ..Default::default()
                    },
                )
                .unwrap();
                spinners.push(id);
            }
            tree.refresh_affines();
            let capacity = tree.spatial.affine_work.capacity();
            tree.invalidate_affine_branch(list);
            tree.refresh_affines();
            assert_eq!(tree.spatial.affine_work.capacity(), capacity);
            tree.invalidate_affine_branch(list);
            for id in spinners {
                tree.set_transform(id, Transform2d::default()).unwrap();
            }
            assert!(!tree.spatial.dirty_transforms);
            assert!(tree.spatial.dirty_affine_roots.is_empty());
        }
    }

    #[test]
    fn hit_slop_invalidates_cached_scroll_rows_but_colors_do_not() {
        use crate::layout::{EdgeInsets, FlexDirection, LayoutPass, Length, ViewportMetrics};
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.overflow_y = Overflow::Scroll;
                s.flex_direction = FlexDirection::Column;
            }),
        );
        for _ in 0..BAND_THRESHOLD {
            tree.spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.height = Length::Px(20.);
                    s.flex_shrink = 0.;
                }),
            )
            .unwrap();
        }
        let row = tree.children(root)[2];
        let child = tree
            .spawn_child(
                row,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(40.);
                    s.height = Length::Px(20.);
                }),
            )
            .unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([100., 60.])));
        let point = [10., 34.];
        assert_eq!(tree.hit_test(root, point), Some(tree.children(root)[1]));
        tree.set_background(child, fret_render::Color::WHITE)
            .unwrap();
        tree.set_text_color(row, fret_render::Color::BLACK).unwrap();
        assert!(tree.spatial.hit.local.contains_key(&row));
        for slop in [10., 0.] {
            tree.node_mut(child)
                .unwrap()
                .edit_style(|s| s.hit_slop = EdgeInsets::all(Length::Px(slop)))
                .unwrap();
            assert!(tree.hit_bands(root).is_none());
            let linear = tree.hit_test(root, point);
            assert_eq!(
                linear,
                Some(if slop > 0. {
                    child
                } else {
                    tree.children(root)[1]
                })
            );
            tree.refresh_hit_bands();
            assert!(tree.hit_bands(root).is_some());
            assert_eq!(tree.hit_test(root, point), linear);
        }
    }

    #[test]
    fn hit_bands_release_peak_storage_and_defer_hover_work() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| s.clip_children = true),
        );
        for i in 0..1024 {
            tree.spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| s.z_index = (i % 2) + 1),
            )
            .unwrap();
        }
        tree.refresh_hit_bands();
        assert!(tree.spatial.hit.groups[root].ordered.capacity() >= 1024);
        while let Some(&child) = tree.children(root).get(32) {
            assert!(tree.remove_subtree(child));
        }
        tree.with_deferred_pointer_hover(|tree| {
            tree.reconcile_active_pointer_hover();
            assert!(tree.hit_bands(root).is_none());
        });
        tree.refresh_hit_bands();
        let group = &tree.spatial.hit.groups[root];
        assert!(group.intervals.edges.capacity() <= 128);
        assert!(group.ordered.capacity() <= 128);
        assert!(tree.spatial.hit.sort.capacity() <= 128);
    }

    #[test]
    fn deep_clips_compose_uncached_ancestor_spaces_linearly() {
        for depth in [20, 70] {
            let mut tree = UiTree::new();
            let clip_style = NodeStyle::default().with(|style| style.clip_children = true);
            let root = tree.spawn(NodeKind::Box, clip_style.clone());
            let extent = 3.0 * depth as f32 + 4.0;
            tree.set_bounds(root, Rect::new(0.0, 0.0, extent, extent));
            let mut ancestor = root;
            for level in 1..depth {
                ancestor = tree
                    .spawn_child(ancestor, NodeKind::Box, clip_style.clone())
                    .unwrap();
                let origin = 2.0 * level as f32;
                tree.set_bounds(ancestor, Rect::new(origin, origin, extent, extent));
                tree.set_transform(
                    ancestor,
                    Transform2d {
                        translate: [1.0; 2],
                        ..Default::default()
                    },
                )
                .unwrap();
            }
            let anchor = tree
                .spawn_child(ancestor, NodeKind::Box, NodeStyle::default())
                .unwrap();
            let origin = 2.0 * depth as f32;
            let bounds = Rect::new(origin, origin, 40.0, 40.0);
            tree.set_bounds(anchor, bounds);
            tree.refresh_affines();
            tree.set_transform(
                root,
                Transform2d {
                    translate: [2.0; 2],
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(tree.spatial.dirty_transforms);

            PARENT_SPACE_VISITS.set(0);
            let viewport = Rect::new(0.0, 0.0, 400.0, 400.0);
            let offset = 3.0 * depth as f32 + 1.0;
            assert_eq!(
                tree.visible_anchor_rect(anchor, bounds, viewport),
                Some(Rect::new(offset, offset, 5.0, 5.0)),
            );
            let visits = PARENT_SPACE_VISITS.get();
            assert!(
                (depth..=3 * (depth + 1)).contains(&visits),
                "{visits} visits"
            );
        }
    }

    #[test]
    fn visible_anchor_accepts_carets_but_not_area_only_touching_an_edge() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| style.clip_children = true),
        );
        tree.set_bounds(root, Rect::new(0.0, 0.0, 50.0, 40.0));
        tree.set_transform(
            root,
            Transform2d {
                translate: [5.0, 0.0],
                ..Default::default()
            },
        )
        .unwrap();
        let anchor = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let viewport = Rect::new(0.0, 0.0, 55.0, 80.0);
        for (bounds, visible) in [
            (
                Rect::new(20.0, 12.0, 0.0, 8.0),
                Some(Rect::new(25.0, 12.0, 0.0, 8.0)),
            ),
            (
                Rect::new(50.0, 38.0, 0.0, 4.0),
                Some(Rect::new(55.0, 38.0, 0.0, 2.0)),
            ),
            (
                Rect::new(50.0, 40.0, 0.0, 0.0),
                Some(Rect::new(55.0, 40.0, 0.0, 0.0)),
            ),
            (Rect::new(50.0, 38.0, 2.0, 2.0), None),
            (Rect::new(51.0, 38.0, 0.0, 1.0), None),
        ] {
            tree.set_bounds(anchor, bounds);
            assert_eq!(tree.visible_anchor_rect(anchor, bounds, viewport), visible);
        }
    }

    #[test]
    fn clip_in_plane_projects_the_strip_before_intersecting_the_viewport() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| style.overflow_x = Overflow::Clip),
        );
        tree.set_bounds(root, Rect::new(0.0, 0.0, 40.0, 30.0));
        tree.set_transform(
            root,
            Transform2d {
                origin: [0.0; 2],
                rotation: std::f32::consts::FRAC_PI_4,
                ..Default::default()
            },
        )
        .unwrap();
        let anchor = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let plane = tree.world_homography(root).unwrap();
        let viewport = Rect::new(-10.0, -100.0, 80.0, 200.0);
        assert_eq!(tree.clip_in_surface(anchor), Some(ClipContour::UNBOUNDED));
        let surface_clip = tree
            .clip_in_plane(anchor, Rect::new(0.0, 0.0, 100.0, 100.0), None)
            .unwrap();
        let diagonal = 40.0 * std::f32::consts::SQRT_2;
        assert_eq!((surface_clip.x, surface_clip.y), (0.0, 0.0));
        assert!(
            (surface_clip.width - diagonal).abs() < 1e-4,
            "{surface_clip:?}"
        );
        assert!(
            (surface_clip.height - diagonal).abs() < 1e-4,
            "{surface_clip:?}"
        );
        assert_eq!(
            tree.clip_in_plane(root, viewport, Some(plane)),
            Some(viewport),
        );
        let clip = tree.clip_in_plane(anchor, viewport, Some(plane)).unwrap();
        assert!(clip.x.abs() < 1e-4, "{clip:?}");
        assert!((clip.width - 40.0).abs() < 1e-4, "{clip:?}");
        assert_eq!((clip.y, clip.height), (viewport.y, viewport.height));
        assert_eq!(
            tree.clip_in_plane(anchor, Rect::new(-20.0, -100.0, 10.0, 200.0), Some(plane),),
            None,
        );
    }

    #[test]
    fn nested_local_portals_traverse_ancestor_clips_linearly() {
        use crate::{
            SeatId,
            behaviors::{Layer, LayerKind, OpenPresentation, PortalClip, PortalModal},
        };

        for depth in [1usize, 4, 8, 16] {
            let mut tree = UiTree::new();
            let clip_style = NodeStyle::default().with(|s| s.clip_children = true);
            let root = tree.spawn(NodeKind::Box, clip_style.clone());
            tree.set_bounds(root, Rect::new(0.0, 0.0, 400.0, 400.0));
            let seat = tree.capture_presentation_seat(SeatId::PRIMARY);
            let mut cur_parent = root;
            let mut last_portal = root;
            for level in 0..depth {
                let panel = tree
                    .spawn_child(cur_parent, NodeKind::Box, clip_style.clone())
                    .unwrap();
                let size = 380.0 - (level as f32) * 4.0;
                tree.set_bounds(panel, Rect::new(0.0, 0.0, size, size));
                let portal = tree
                    .spawn_child(panel, NodeKind::Box, NodeStyle::default())
                    .unwrap();
                tree.set_bounds(portal, Rect::new(0.0, 0.0, size, size));
                let host = tree
                    .capture_portal_host(root, panel, PortalClip::Panel, PortalModal::Local)
                    .unwrap();
                tree.open_presentation(OpenPresentation::portal_panel(
                    host,
                    Layer::new(portal, LayerKind::Popover),
                    seat,
                ))
                .unwrap();
                cur_parent = portal;
                last_portal = portal;
            }
            let leaf = tree
                .spawn_child(last_portal, NodeKind::Box, NodeStyle::default())
                .unwrap();
            tree.set_bounds(leaf, Rect::new(0.0, 0.0, 60.0, 60.0));

            PARENT_SPACE_VISITS.set(0);
            assert!(tree.point_passes_clips(leaf, [20.0, 20.0]));
            let visits = PARENT_SPACE_VISITS.get();
            // Linear O(depth): each level visits at most 2-3 nodes once (never exponential 2^depth).
            let max_linear = 4 * depth + 8;
            assert!(
                visits <= max_linear,
                "nested local portal depth={depth} must traverse linearly (<= {max_linear}), got {visits}"
            );
        }
    }

    #[test]
    fn dirty_hit_branch_with_exiting_root_snapshot_invalidates_hit_bands() {
        let mut tree = UiTree::new();
        let clip_style = NodeStyle::default().with(|s| s.clip_children = true);
        let live_root = tree.spawn(NodeKind::Box, clip_style.clone());
        tree.set_bounds(live_root, Rect::new(0.0, 0.0, 200.0, 400.0));
        for i in 0..super::BAND_THRESHOLD {
            let child = tree
                .spawn_child(live_root, NodeKind::Box, NodeStyle::default())
                .unwrap();
            tree.set_bounds(child, Rect::new(0.0, i as f32 * 4.0, 100.0, 4.0));
        }

        let exiting_root = tree.spawn(NodeKind::Box, clip_style);
        tree.set_bounds(exiting_root, Rect::new(0.0, 0.0, 200.0, 400.0));
        let exiting_child = tree
            .spawn_child(exiting_root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        tree.set_bounds(exiting_child, Rect::new(0.0, 0.0, 100.0, 20.0));

        // Freeze exiting_root as an exit snapshot so live_root is the only remaining
        // active layout root, while exiting_child still belongs to exiting_root lexically.
        assert!(tree.reserve_exit_snapshots(4));
        assert!(tree.begin_exit_snapshot(exiting_root, 1).is_some());
        tree.refresh_hit_bands();
        assert!(!tree.spatial.hit.groups.is_empty());
        assert_eq!(tree.spatial.hit.order, Some(tree.paint_order_revision()));

        // Marking live_root dirty first sets dirty_root = Some(live_root).
        tree.dirty_hit_branch_with_root(live_root, Some(live_root));
        assert_eq!(tree.spatial.hit.dirty_root, Some(live_root));
        assert!(tree.spatial.hit.order.is_some());

        // Marking a descendant of the exiting root snapshot must NOT short-circuit on
        // single_root == live_root; it must detect a second root and invalidate hit bands.
        tree.dirty_hit_branch_with_root(exiting_child, Some(live_root));
        assert!(
            tree.spatial.hit.order.is_none(),
            "dirtying an exiting root snapshot descendant must invalidate hit bands"
        );
    }
}
#[test]
fn viewport_crossing_an_inverse_horizon_keeps_the_visible_local_slice() {
    let plane = Homography2d([[1.0, 0.0, 1.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
    let local = Rect::new(0.0, 0.0, 4.0, 2.0);
    let view = Rect::new(0.5, 0.0, 1.0, 1.0);
    assert_eq!(
        clip_projected_rect(local, plane, view),
        Some(Rect::new(1.0, 0.0, 3.0, 2.0))
    );
}
