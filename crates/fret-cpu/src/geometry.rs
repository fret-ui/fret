use fret_render::{Affine2d, Corners, PixelSnap, Rect, SnapMode};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PixelRect {
    pub x0: i64,
    pub y0: i64,
    pub x1: i64,
    pub y1: i64,
}

impl PixelRect {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            x0: 0,
            y0: 0,
            x1: width as i64,
            y1: height as i64,
        }
    }

    pub fn cover(rect: Rect, extent: Self, scale: f32, pad: f32) -> Self {
        let right = rect.x + rect.width;
        let bottom = rect.y + rect.height;
        if !(rect.width > 0.0 && rect.height > 0.0)
            || ![rect.x, rect.y, right, bottom]
                .into_iter()
                .all(f32::is_finite)
        {
            return Self::default();
        }
        let edge = |v: f32| f64::from(v) * f64::from(scale);
        Self {
            x0: (edge(rect.x) - f64::from(pad)).floor() as i64,
            y0: (edge(rect.y) - f64::from(pad)).floor() as i64,
            x1: (edge(right) + f64::from(pad)).ceil() as i64,
            y1: (edge(bottom) + f64::from(pad)).ceil() as i64,
        }
        .intersection(extent)
    }

    pub fn from_edges([[x0, y0], [x1, y1]]: [[i64; 2]; 2]) -> Self {
        Self { x0, y0, x1, y1 }
    }

    pub fn checked_width(self) -> Option<usize> {
        usize::try_from(self.x1.checked_sub(self.x0)?.max(0)).ok()
    }

    pub fn checked_height(self) -> Option<usize> {
        usize::try_from(self.y1.checked_sub(self.y0)?.max(0)).ok()
    }

    pub fn checked_canvas_area(self) -> Result<usize, crate::CpuRenderError> {
        // Canvas sides share the u32 surface domain, even on 64-bit hosts.
        if self.checked_width().is_none_or(|v| v > u32::MAX as usize)
            || self.checked_height().is_none_or(|v| v > u32::MAX as usize)
        {
            return Err(crate::CpuRenderError::AllocationLimit);
        }
        self.checked_area()
            .ok_or(crate::CpuRenderError::AllocationLimit)
    }

    pub fn checked_area(self) -> Option<usize> {
        self.checked_area_with_limit(usize::MAX)
    }

    fn checked_area_with_limit(self, limit: usize) -> Option<usize> {
        let width = self.checked_width()?;
        let height = self.checked_height()?;
        let area = width.checked_mul(height)?;
        (width <= limit && height <= limit && area <= limit).then_some(area)
    }

    pub fn width(self) -> usize {
        self.checked_width().unwrap_or(usize::MAX)
    }

    pub fn height(self) -> usize {
        self.checked_height().unwrap_or(usize::MAX)
    }

    pub fn area(self) -> usize {
        self.width().saturating_mul(self.height())
    }

    pub fn is_empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    pub fn index(self, x: i64, y: i64) -> usize {
        (y - self.y0) as usize * self.width() + (x - self.x0) as usize
    }

    pub fn contains(self, x: i64, y: i64) -> bool {
        self.x0 <= x && x < self.x1 && self.y0 <= y && y < self.y1
    }

    pub fn intersection(self, other: Self) -> Self {
        Self {
            x0: self.x0.max(other.x0),
            y0: self.y0.max(other.y0),
            x1: self.x1.min(other.x1),
            y1: self.y1.min(other.y1),
        }
    }

    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    pub fn expand(self, pad: usize, extent: Self) -> Self {
        let pad = pad as i64;
        Self {
            x0: self.x0.saturating_sub(pad),
            y0: self.y0.saturating_sub(pad),
            x1: self.x1.saturating_add(pad),
            y1: self.y1.saturating_add(pad),
        }
        .intersection(extent)
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Space {
    pub world: Affine2d,
    pub inverse: Affine2d,
    pub derivative: [[f32; 2]; 2],
    pub snap: SnapMode,
}

impl Space {
    pub fn new(world: Affine2d, scale: f32, snap: SnapMode) -> Option<Self> {
        let inverse = world.inverse(0.0)?;
        let [a, b, c, d, ..] = inverse.to_cols_array();
        Some(Self {
            world,
            inverse,
            derivative: [[a / scale, b / scale], [c / scale, d / scale]],
            snap,
        })
    }

    pub fn pixel_snap(self, scale: f32, origin: [f32; 2]) -> Option<PixelSnap> {
        (self.snap == SnapMode::Pixel).then(|| PixelSnap::with_origin(scale, self.world, origin))?
    }

    pub fn antialias_texture_edges(self, corners: Corners) -> bool {
        corners == Corners::default() && !axis_aligned(self.derivative)
    }

    pub fn bounds(self, rect: Rect, extent: PixelRect, scale: f32, pad: f32) -> PixelRect {
        if rect.width > 0.0 && rect.height > 0.0 {
            PixelRect::cover(self.world.bounds(rect), extent, scale, pad)
        } else {
            PixelRect::default()
        }
    }
}

pub(crate) fn affine([x, y, z, t]: [[f32; 4]; 4]) -> Option<Affine2d> {
    (x[2..] == [0.0, 0.0]
        && y[2..] == [0.0, 0.0]
        && z == [0.0, 0.0, 1.0, 0.0]
        && t[2..] == [0.0, 1.0])
    .then(|| Affine2d::from_cols([x[0], x[1]], [y[0], y[1]], [t[0], t[1]]))
}

pub(crate) fn contains(rect: Rect, [x, y]: [f32; 2]) -> bool {
    x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
}

pub(crate) fn axis_aligned([[xx, xy], [yx, yy]]: [[f32; 2]; 2]) -> bool {
    (xy == 0.0 && yx == 0.0) || (xx == 0.0 && yy == 0.0)
}

/// A horizontal row of local coordinates. Accumulate the X column in f64
/// so an arbitrary dirty start reproduces the same f32 multiply, then add
/// the Y column and translation in the same order as `Affine2d::point`.
pub(crate) fn scanline(space: Space, scale: f32, x: i64, y: i64) -> impl FnMut() -> [f32; 2] {
    let [a, b, c, d, e, f] = space.inverse.to_cols_array();
    let y = (y as f32 + 0.5) / scale;
    let step = space.derivative[0].map(f64::from);
    let mut local = step.map(|s| (x as f64 + 0.5) * s);
    let mut px = x;
    // At fractional DPI the division rounds *before* the affine multiply.
    // Preserve it for hard gradient stops, dashed edges and half-open clips.
    let exact = x.unsigned_abs() < (1 << 23)
        && scale.to_bits() & 0x7fffff == 0
        && (1e-28..=1e28).contains(&scale)
        && [a, b]
            .into_iter()
            .zip(step)
            .all(|(v, dx)| f64::from(v) == dx * f64::from(scale));
    move || {
        let [u, v] = if exact && px.unsigned_abs() < (1 << 23) {
            let point = local.map(|n| n as f32);
            local[0] += step[0];
            local[1] += step[1];
            point
        } else {
            let x = (px as f32 + 0.5) / scale;
            [a * x, b * x]
        };
        px += 1;
        [u + c * y + e, v + d * y + f]
    }
}

#[cfg(test)]
#[test]
fn scanline_restarts_match_independent_inverse_mapping() {
    let world = Affine2d::from_cols([0.75, -0.08], [0.207, 1.12], [572.3, -18.75]);
    for scale in [0.5, 1.0, 1.25, 1.5, 2.0, 4.0] {
        let space = Space::new(world, scale, SnapMode::Preserve).unwrap();
        for start in [-93, 0, 512, 4097, (1 << 23) - 13] {
            let mut next = scanline(space, scale, start, 723);
            for x in start..start + 1024 {
                assert_eq!(
                    next(),
                    space
                        .inverse
                        .point([(x as f32 + 0.5) / scale, 723.5 / scale])
                );
            }
        }
    }
}

#[cfg(test)]
#[test]
fn spatial_dimensions_reject_signed_and_32_bit_overflow() {
    let limit = u32::MAX as usize;
    let area = |edges| PixelRect::from_edges(edges).checked_area_with_limit(limit);
    assert_eq!(area([[-1, 0], [i64::from(u32::MAX), 1]]), None);
    assert_eq!(area([[0, -(1 << 32)], [1, 1]]), None);
    assert_eq!(area([[0, 0], [65536, 65536]]), None);
    assert_eq!(area([[i64::MIN, 0], [i64::MAX, 1]]), None);
    assert_eq!(area([[0, 0], [i64::from(u32::MAX), 1]]), Some(limit));
    assert_eq!(
        PixelRect::from_edges([[0, 0], [i64::MAX, 3]]).checked_area(),
        None
    );
}
