use std::{
    f64::consts::{PI, TAU},
    sync::Arc,
};

use fret_render::UiSurface;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use super::{
    DispatchOptions, HoverTracking, InputDeviceId, InputEvent, InputResponse, InputSample,
    Modifiers, PointerButton, PointerId, PointerPhase, ScrollPhase, ScrollSample,
    ScrollSessionState, ScrollSourceId, TransferDragHandoff,
};
use crate::{NodeId, SurfaceMapping, UiTree};

/// Sets the overlay boundary of a presenting root.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OverlayHostScope {
    /// Ordinary screen or offscreen presentation.
    #[default]
    Surface,
    /// Keep overlays and their input shields within the world panel's logical viewport.
    WorldSpace3D,
}

/// A world ray. The direction need not be normalized, provided scene hits use the same ray.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ray3 {
    /// World-space point at ray parameter zero.
    pub origin: [f32; 3],
    /// World-space change per unit of the ray parameter.
    pub dir: [f32; 3],
}

/// A centered panel with world-space basis vectors per model unit (including scale and shear).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldUiQuad {
    /// World-space center of the panel.
    pub origin: [f32; 3],
    /// World-space vector for one model unit to the panel's right.
    pub right: [f32; 3],
    /// World-space vector for one model unit toward the panel's bottom.
    pub down: [f32; 3],
    /// Logical width used for rendering and hit testing.
    pub width_px: f32,
    /// Logical height used for rendering and hit testing.
    pub height_px: f32,
    /// Number of logical pixels per model unit before applying the world transform.
    pub pixels_per_unit: f32,
}

/// Ray intersection expressed in the panel's logical input coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldUiHit {
    /// Horizontal position from the panel's left edge in logical pixels.
    pub x: f32,
    /// Vertical position from the panel's top edge in logical pixels.
    pub y: f32,
    /// Ray parameter `t`. With a unit ray direction this is a world-space distance.
    pub distance: f32,
    /// Whether the ray approached from the panel's front after applying its transform.
    pub front_facing: bool,
}

/// The face culled by the caller's render pass. An unmirrored panel faces model +Z.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorldUiFace {
    /// The front face defined by the transformed panel basis.
    Front,
    /// The reverse face of the panel.
    Back,
}

impl WorldUiQuad {
    /// Takes the same affine column-major model matrix and logical pixel extent used to render.
    pub fn from_surface(surface: UiSurface) -> Option<Self> {
        let UiSurface::WorldSpace3D {
            width,
            height,
            pixels_per_unit,
            model_matrix: m,
            ..
        } = surface
        else {
            return None;
        };
        if !m.iter().flatten().all(|v| v.is_finite())
            || [m[0][3], m[1][3], m[2][3], m[3][3]] != [0.0, 0.0, 0.0, 1.0]
            || ![width, height, pixels_per_unit].into_iter().all(positive)
        {
            return None;
        }
        let quad = Self {
            origin: [m[3][0], m[3][1], m[3][2]],
            right: [m[0][0], m[0][1], m[0][2]],
            down: [-m[1][0], -m[1][1], -m[1][2]],
            width_px: width,
            height_px: height,
            pixels_per_unit,
        };
        let normal = cross(quad.right, quad.down);
        positive(dot(normal, normal)).then_some(quad)
    }

    /// Fresh pick against the finite, optionally culled quad.
    pub fn pick(self, ray: Ray3, cull: Option<WorldUiFace>) -> Option<WorldUiHit> {
        let hit = self.project_capture(ray)?;
        let face = if hit.front_facing {
            WorldUiFace::Front
        } else {
            WorldUiFace::Back
        };
        (cull != Some(face)
            && (0.0..=self.width_px).contains(&hit.x)
            && (0.0..=self.height_px).contains(&hit.y))
        .then_some(hit)
    }

    /// Projects onto the infinite panel plane, including back faces and positions outside the UI.
    /// A parallel, degenerate or backward intersection cannot continue a captured gesture.
    pub fn project_capture(self, ray: Ray3) -> Option<WorldUiHit> {
        if ![self.width_px, self.height_px, self.pixels_per_unit]
            .into_iter()
            .all(positive)
        {
            return None;
        }
        let normal = cross(self.right, self.down);
        let normal_sq = dot(normal, normal);
        let denom = dot(ray.dir, normal);
        let epsilon = 1e-6 * normal_sq.sqrt() * dot(ray.dir, ray.dir).sqrt();
        if !denom.is_finite() || denom.abs() <= epsilon {
            return None;
        }
        let offset = std::array::from_fn(|i| ray.origin[i] - self.origin[i]);
        let distance = -dot(offset, normal) / denom;
        if !distance.is_finite() || distance < 0.0 {
            return None;
        }
        let distance = normalize_zero_f32(distance);
        let local = std::array::from_fn(|i| offset[i] + ray.dir[i] * distance);
        let project =
            |axis, extent| dot(axis, normal) / normal_sq * self.pixels_per_unit + extent * 0.5;
        let x: f32 = project(cross(local, self.down), self.width_px);
        let y: f32 = project(cross(self.right, local), self.height_px);
        (x.is_finite() && y.is_finite()).then_some(WorldUiHit {
            x,
            y,
            distance,
            front_facing: denom > 0.0,
        })
    }
}

/// Chooses which side of a cylindrical UI is its front.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CylinderFacing {
    /// Face the cylinder axis, as on the inside of a cockpit visor.
    Inward,
    /// Face away from the axis, as on a convex kiosk or pillar.
    Outward,
}

/// A finite UI arc on the lateral surface of a cylinder, with a logical pixel extent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldUiCylinder {
    origin: [f32; 3],
    right: [f64; 3],
    up: [f64; 3],
    forward: [f64; 3],
    radius: f32,
    arc_radians: f64,
    height: f32,
    width_px: f32,
    height_px: f32,
    facing: CylinderFacing,
}

impl WorldUiCylinder {
    /// Centers the cylinder axis vertically at `origin` and the UI arc on `forward`.
    /// Normalizes `axis_up` and projects `forward` perpendicular to it. The local right axis
    /// is `axis_up × forward`. Logical X follows positive azimuth for inward-facing arcs and
    /// negative azimuth for outward-facing arcs. Logical Y increases down the axis.
    ///
    /// Returns `None` for non-finite inputs, a degenerate basis, non-positive extents, or a
    /// sweep outside `(0, TAU]`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        origin: [f32; 3],
        axis_up: [f32; 3],
        forward: [f32; 3],
        radius: f32,
        arc_radians: f32,
        height: f32,
        width_px: f32,
        height_px: f32,
        facing: CylinderFacing,
    ) -> Option<Self> {
        if ![origin, axis_up, forward]
            .into_iter()
            .flatten()
            .all(f32::is_finite)
            || ![radius, arc_radians, height, width_px, height_px]
                .into_iter()
                .all(positive)
            || arc_radians > std::f32::consts::TAU
        {
            return None;
        }
        let axis_up = axis_up.map(f64::from);
        let right = unit64(cross64(axis_up, forward.map(f64::from)))?;
        let up = unit64(axis_up)?;
        let forward = unit64(cross64(right, up))?;
        let arc_radians = if arc_radians == std::f32::consts::TAU {
            TAU
        } else {
            f64::from(arc_radians)
        };
        Some(Self {
            origin,
            right,
            up,
            forward,
            radius,
            arc_radians,
            height,
            width_px,
            height_px,
            facing,
        })
    }

    /// Returns the center of the cylinder axis at its vertical midpoint.
    pub fn origin(&self) -> [f32; 3] {
        self.origin
    }

    /// Returns the unit axis pointing toward the top edge.
    pub fn axis_up(&self) -> [f32; 3] {
        self.up.map(|value| value as f32)
    }

    /// Returns the unit radial direction toward the center of the UI arc.
    pub fn forward(&self) -> [f32; 3] {
        self.forward.map(|value| value as f32)
    }

    /// Returns the radius in world units.
    pub fn radius(&self) -> f32 {
        self.radius
    }

    /// Returns the angular sweep in radians.
    pub fn arc_radians(&self) -> f32 {
        self.arc_radians as f32
    }

    /// Returns the height in world units.
    pub fn height(&self) -> f32 {
        self.height
    }

    /// Returns the width in logical pixels.
    pub fn width_px(&self) -> f32 {
        self.width_px
    }

    /// Returns the height in logical pixels.
    pub fn height_px(&self) -> f32 {
        self.height_px
    }

    /// Returns which side of the cylinder forms the front of the UI.
    pub fn facing(&self) -> CylinderFacing {
        self.facing
    }

    /// Returns the nearest forward intersection within the arc and height, skipping culled faces.
    /// At a full turn, the exact coincident seam is picked at positive pi azimuth.
    pub fn pick(&self, ray: Ray3, cull: Option<WorldUiFace>) -> Option<WorldUiHit> {
        self.pick_with_branch(ray, cull).map(|(hit, _)| hit)
    }

    fn pick_with_branch(
        &self,
        ray: Ray3,
        cull: Option<WorldUiFace>,
    ) -> Option<(WorldUiHit, CylinderCaptureBranch)> {
        // Admit edge roundoff from rays and world positions supplied as f32.
        const EDGE_EPSILON: f64 = 8.0 * f32::EPSILON as f64;
        let [near, far] = self
            .local_ray(ray)?
            .intersections(f64::from(self.radius), self.facing);
        [
            (CylinderCaptureBranch::Near, near),
            (CylinderCaptureBranch::Far, far),
        ]
        .into_iter()
        .find_map(|(branch, hit)| {
            let hit = hit?;
            let uv = self.uv(hit);
            if cull == Some(hit.face())
                || !uv
                    .into_iter()
                    .all(|v| (-EDGE_EPSILON..=1.0 + EDGE_EPSILON).contains(&v))
            {
                return None;
            }
            Some((
                self.logical_hit(hit, uv.map(|v| v.clamp(0.0, 1.0)))?,
                branch,
            ))
        })
    }

    /// Projects a captured ray onto the unbounded cylinder, including both faces.
    /// With two forward intersections, uses the one closest to the arc center. A ray grazing
    /// past the silhouette extrapolates from the corresponding silhouette edge in its tangent
    /// frame. Returned coordinates may extend past the UI bounds within the principal azimuth
    /// turn. [WorldPointerRouter::dispatch_world_surfaces] tracks capture across its seam.
    pub fn project_capture(&self, ray: Ray3) -> Option<WorldUiHit> {
        self.capture_hit(ray, None)
    }

    /// Converts an in-bounds logical pixel position to a world point and unit front normal.
    /// Returns `None` if the coordinates or world point are outside their representable bounds.
    pub fn surface_point_and_normal(&self, x_px: f32, y_px: f32) -> Option<([f32; 3], [f32; 3])> {
        if !(0.0..=self.width_px).contains(&x_px) || !(0.0..=self.height_px).contains(&y_px) {
            return None;
        }
        self.surface_at_uv(
            f64::from(x_px) / f64::from(self.width_px),
            f64::from(y_px) / f64::from(self.height_px),
        )
    }

    /// Replaces the buffers with a row-major grid of world positions, top-left-origin UVs,
    /// and counterclockwise front-facing triangle indices. Existing capacity is reused.
    /// A full turn duplicates the seam positions at U = 0 and U = 1.
    ///
    /// Returns false for a zero dimension, more than 65,535 vertices, or when any column would
    /// span at least pi radians (for example, fewer than 2 columns for a half turn or fewer than
    /// 3 columns for a full turn). Invalid dimensions leave the buffers intact. An unrepresentable
    /// world point clears all outputs.
    pub fn mesh_grid(
        &self,
        cols: u32,
        rows: u32,
        out_positions: &mut Vec<[f32; 3]>,
        out_uvs: &mut Vec<[f32; 2]>,
        out_indices: &mut Vec<u32>,
    ) -> bool {
        let vertices = (u64::from(cols) + 1).saturating_mul(u64::from(rows) + 1);
        if cols == 0 || rows == 0 || vertices > 65_535 || self.arc_radians >= PI * f64::from(cols) {
            return false;
        }
        out_positions.clear();
        out_uvs.clear();
        out_indices.clear();
        out_positions.reserve(vertices as usize);
        out_uvs.reserve(vertices as usize);
        out_indices.reserve((cols * rows * 6) as usize);
        for row in 0..=rows {
            let v = f64::from(row) / f64::from(rows);
            for col in 0..=cols {
                let u = f64::from(col) / f64::from(cols);
                let Some((point, _)) = self.surface_at_uv(u, v) else {
                    out_positions.clear();
                    out_uvs.clear();
                    return false;
                };
                out_positions.push(point);
                out_uvs.push([u as f32, v as f32]);
            }
        }
        let stride = cols + 1;
        for row in 0..rows {
            for col in 0..cols {
                let top_left = row * stride + col;
                let top_right = top_left + 1;
                let bottom_left = top_left + stride;
                let bottom_right = bottom_left + 1;
                out_indices.extend_from_slice(&[
                    top_left,
                    top_right,
                    bottom_left,
                    top_right,
                    bottom_right,
                    bottom_left,
                ]);
            }
        }
        true
    }

    fn azimuth_sign(&self) -> f64 {
        match self.facing {
            CylinderFacing::Inward => 1.0,
            CylinderFacing::Outward => -1.0,
        }
    }

    fn surface_at_uv(&self, u: f64, v: f64) -> Option<([f32; 3], [f32; 3])> {
        let sign = self.azimuth_sign();
        let theta = sign * (u - 0.5) * self.arc_radians;
        let (sin, cos) = if theta.abs() == PI {
            (0.0, -1.0)
        } else {
            theta.sin_cos()
        };
        let y = (0.5 - v) * f64::from(self.height);
        let outward: [f64; 3] =
            std::array::from_fn(|i| sin * self.right[i] + cos * self.forward[i]);
        let point = std::array::from_fn(|i| {
            (f64::from(self.origin[i]) + y * self.up[i] + f64::from(self.radius) * outward[i])
                as f32
        });
        let front = outward.map(|value| (-sign * value) as f32);
        point
            .into_iter()
            .all(f32::is_finite)
            .then_some((point, front))
    }

    fn local_ray(&self, ray: Ray3) -> Option<CylinderRay> {
        if ![ray.origin, ray.dir]
            .into_iter()
            .flatten()
            .all(f32::is_finite)
        {
            return None;
        }
        let offset = std::array::from_fn(|i| f64::from(ray.origin[i]) - f64::from(self.origin[i]));
        let to_local = |v| {
            [
                dot64(v, self.right),
                dot64(v, self.up),
                dot64(v, self.forward),
            ]
        };
        CylinderRay::new(to_local(offset), to_local(ray.dir.map(f64::from)))
    }

    fn uv(&self, hit: CylinderHit) -> [f64; 2] {
        [
            0.5 + self.azimuth_sign() * hit.theta / self.arc_radians,
            0.5 - hit.y / f64::from(self.height),
        ]
    }

    fn logical_hit(&self, hit: CylinderHit, [u, v]: [f64; 2]) -> Option<WorldUiHit> {
        let x = (u * f64::from(self.width_px)) as f32;
        let y = (v * f64::from(self.height_px)) as f32;
        let distance = normalize_zero_f32(hit.distance as f32);
        [x, y, distance]
            .into_iter()
            .all(f32::is_finite)
            .then_some(WorldUiHit {
                x,
                y,
                distance,
                front_facing: hit.front_facing,
            })
    }

    fn theta_for_x(&self, x: f32) -> f64 {
        self.azimuth_sign() * (f64::from(x) / f64::from(self.width_px) - 0.5) * self.arc_radians
    }

    fn normalize_x(&self, x: f32) -> f32 {
        if !x.is_finite() {
            return x;
        }
        let wrapped = wrap_principal_angle(self.theta_for_x(x));
        let u = 0.5 + self.azimuth_sign() * wrapped / self.arc_radians;
        let normalized = (u * f64::from(self.width_px)) as f32;
        if normalized.is_finite() {
            normalized
        } else {
            x
        }
    }

    fn capture_hit(&self, ray: Ray3, previous: Option<CylinderCaptureState>) -> Option<WorldUiHit> {
        let ray = self.local_ray(ray)?;
        let radius = f64::from(self.radius);
        let hit = match previous {
            Some(prev) => {
                let prev_theta = self.theta_for_x(prev.x);
                let mut hit = if ray.offset.abs() <= radius {
                    let [near, far] = ray.intersections(radius, self.facing);
                    let branch_hit = match prev.branch {
                        CylinderCaptureBranch::Near => near,
                        CylinderCaptureBranch::Far => far,
                    };
                    match branch_hit {
                        Some(hit) => hit,
                        None => ray.project_tangent_plane(radius, self.facing, prev_theta)?,
                    }
                } else {
                    ray.project_silhouette(radius, self.facing, Some(prev.branch))?
                };
                // Keep accumulated motion continuous across the atan2 branch cut.
                hit.theta += ((prev_theta - hit.theta) / TAU).round() * TAU;
                hit
            }
            None => match ray.intersections(radius, self.facing) {
                [Some(near), Some(far)] => {
                    if near.theta.abs() <= far.theta.abs() {
                        near
                    } else {
                        far
                    }
                }
                [Some(hit), None] | [None, Some(hit)] => hit,
                [None, None] => ray.project_silhouette(radius, self.facing, None)?,
            },
        };
        self.logical_hit(hit, self.uv(hit))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CylinderCaptureBranch {
    Near,
    Far,
}

#[derive(Debug, Clone, Copy)]
struct CylinderCaptureState {
    x: f32,
    branch: CylinderCaptureBranch,
}

#[derive(Clone, Copy)]
struct CylinderHit {
    theta: f64,
    y: f64,
    distance: f64,
    front_facing: bool,
}

impl CylinderHit {
    fn face(self) -> WorldUiFace {
        if self.front_facing {
            WorldUiFace::Front
        } else {
            WorldUiFace::Back
        }
    }
}

struct CylinderRay {
    origin: [f64; 3],
    dir: [f64; 3],
    radial_speed: f64,
    offset: f64,
}

impl CylinderRay {
    fn new(origin: [f64; 3], dir: [f64; 3]) -> Option<Self> {
        let [ox, _, oz] = origin;
        let [dx, dy, dz] = dir;
        let radial_sq = dx * dx + dz * dz;
        let dir_sq = radial_sq + dy * dy;
        if !dir_sq.is_finite() || dir_sq <= 0.0 || radial_sq <= 1e-12 * dir_sq {
            return None;
        }
        let radial_speed = dx.hypot(dz);
        if !radial_speed.is_finite() || radial_speed <= 0.0 {
            return None;
        }
        // Preserve the difference of products for nearly radial rays from distant origins.
        let product = oz * dx;
        let offset = (ox.mul_add(dz, -product) + (-oz).mul_add(dx, product)) / radial_speed;
        if !offset.is_finite() {
            return None;
        }
        Some(Self {
            origin,
            dir,
            radial_speed,
            offset,
        })
    }

    fn intersections(&self, radius: f64, facing: CylinderFacing) -> [Option<CylinderHit>; 2] {
        let [ox, oy, oz] = self.origin;
        let [dx, dy, dz] = self.dir;
        let offset = self.offset.abs();
        if offset > radius {
            return [None, None];
        }
        // Solve the quadratic in radial travel units. The discriminant form avoids
        // subtracting squared distances to the ray origin. Vieta's formula protects
        // the short root when the origin is close to the cylinder wall.
        let closest = -(ox * dx + oz * dz) / self.radial_speed;
        let half_chord = ((radius - offset) * (radius + offset)).sqrt();
        let distant_root = closest + half_chord.copysign(closest);
        let short_root = if half_chord == 0.0 {
            closest
        } else {
            let origin_radius = ox.hypot(oz);
            (origin_radius - radius) * (origin_radius + radius) / distant_root
        };
        let (near, far) = if closest.is_sign_negative() {
            (distant_root, short_root)
        } else {
            (short_root, distant_root)
        };
        let rx = dx / self.radial_speed;
        let rz = dz / self.radial_speed;
        [
            (near, -half_chord, CylinderFacing::Outward),
            (far, half_chord, CylinderFacing::Inward),
        ]
        .map(|(travel, along, front)| {
            let distance = travel / self.radial_speed;
            if !distance.is_finite() || distance < 0.0 {
                return None;
            }
            let distance = normalize_zero_f64(distance);
            // Reconstruct the radial point around closest approach. The radial dot
            // product with the outward normal has the sign of along, including zero
            // at a tangent. Using that sign avoids cancellation at grazing angles.
            let x = self.offset * rz + along * rx;
            let z = -self.offset * rx + along * rz;
            Some(CylinderHit {
                theta: principal_angle(x.atan2(z)),
                y: dy.mul_add(distance, oy),
                distance,
                front_facing: half_chord > 0.0 && facing == front,
            })
        })
    }

    fn project_silhouette(
        &self,
        radius: f64,
        facing: CylinderFacing,
        branch: Option<CylinderCaptureBranch>,
    ) -> Option<CylinderHit> {
        let [ox, oy, oz] = self.origin;
        let [dx, dy, dz] = self.dir;
        let origin_radius = ox.hypot(oz);
        if self.offset.abs() <= radius || origin_radius <= radius {
            return None;
        }
        let side = self.offset.signum();
        let edge = principal_angle(ox.atan2(oz) - side * (radius / origin_radius).acos());
        let (sin, cos) = edge.sin_cos();
        // The tangent plane contains the ray origin. Sample at the silhouette depth in
        // the tangent frame, and use the signed gap from that plane to extend azimuth.
        let along = side * (sin * dz - cos * dx);
        if !along.is_finite() || along <= 1e-6 * self.radial_speed {
            return None;
        }
        let tangent_travel = ((origin_radius - radius) * (origin_radius + radius)).sqrt();
        let distance = normalize_zero_f64(tangent_travel / along);
        if !distance.is_finite() {
            return None;
        }
        let normal_dot = sin * dx + cos * dz;
        let angle_past_edge = (tangent_travel * normal_dot).atan2(radius * along);
        // Entry and exit hits approach the edge from opposite sides.
        let near = branch.map_or(side * edge <= 0.0, |branch| {
            branch == CylinderCaptureBranch::Near
        });
        let theta = if near {
            edge - side * angle_past_edge
        } else {
            edge + side * angle_past_edge
        };
        Some(CylinderHit {
            theta: principal_angle(theta),
            y: dy.mul_add(distance, oy),
            distance,
            front_facing: match facing {
                CylinderFacing::Inward => normal_dot > 0.0,
                CylinderFacing::Outward => normal_dot < 0.0,
            },
        })
    }

    fn project_tangent_plane(
        &self,
        radius: f64,
        facing: CylinderFacing,
        reference_theta: f64,
    ) -> Option<CylinderHit> {
        let [ox, oy, oz] = self.origin;
        let [dx, dy, dz] = self.dir;
        let (sin, cos) = reference_theta.sin_cos();
        let denom = dx * sin + dz * cos;
        let dir_len = dot64(self.dir, self.dir).sqrt();
        if !denom.is_finite() || !dir_len.is_finite() || denom.abs() <= 1e-6 * dir_len {
            return None;
        }
        let distance = (radius - (ox * sin + oz * cos)) / denom;
        if !distance.is_finite() || distance < 0.0 {
            return None;
        }
        let distance = normalize_zero_f64(distance);
        let px = dx.mul_add(distance, ox);
        let pz = dz.mul_add(distance, oz);
        let tangent_offset = px * cos - pz * sin;
        let delta_theta = tangent_offset.atan2(radius);
        Some(CylinderHit {
            theta: reference_theta + delta_theta,
            y: dy.mul_add(distance, oy),
            distance,
            front_facing: match facing {
                CylinderFacing::Inward => denom > 0.0,
                CylinderFacing::Outward => denom < 0.0,
            },
        })
    }
}

fn principal_angle(theta: f64) -> f64 {
    if theta <= -PI {
        theta + TAU
    } else if theta > PI {
        theta - TAU
    } else {
        theta
    }
}

fn wrap_principal_angle(theta: f64) -> f64 {
    let mut wrapped = (theta + PI).rem_euclid(TAU) - PI;
    if wrapped <= -PI {
        wrapped += TAU;
    }
    wrapped
}

fn normalize_zero_f64(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

fn normalize_zero_f32(value: f32) -> f32 {
    if value == 0.0 { 0.0 } else { value }
}

fn unit64(vector: [f64; 3]) -> Option<[f64; 3]> {
    let length = dot64(vector, vector).sqrt();
    (length > 0.0).then(|| vector.map(|v| v / length))
}

fn dot64(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross64(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn positive(x: f32) -> bool {
    x.is_finite() && x > 0.0
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Geometry of a presented world-space UI surface.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum WorldUiGeometry {
    /// A planar surface with an affine basis.
    Quad(WorldUiQuad),
    /// A cylindrical surface with a finite arc and height.
    Cylinder(WorldUiCylinder),
}

impl WorldUiGeometry {
    /// Returns the nearest finite, unculled hit.
    pub fn pick(&self, ray: Ray3, cull: Option<WorldUiFace>) -> Option<WorldUiHit> {
        match self {
            Self::Quad(quad) => quad.pick(ray, cull),
            Self::Cylinder(cylinder) => cylinder.pick(ray, cull),
        }
    }

    /// Projects a captured ray with the geometry's unbounded capture mapping.
    pub fn project_capture(&self, ray: Ray3) -> Option<WorldUiHit> {
        self.capture_hit(ray, None)
    }

    /// Returns the logical width in pixels.
    pub fn width_px(&self) -> f32 {
        match self {
            Self::Quad(quad) => quad.width_px,
            Self::Cylinder(cylinder) => cylinder.width_px(),
        }
    }

    /// Returns the logical height in pixels.
    pub fn height_px(&self) -> f32 {
        match self {
            Self::Quad(quad) => quad.height_px,
            Self::Cylinder(cylinder) => cylinder.height_px(),
        }
    }

    fn pick_with_branch(
        &self,
        ray: Ray3,
        cull: Option<WorldUiFace>,
    ) -> Option<(WorldUiHit, Option<CylinderCaptureBranch>)> {
        match self {
            Self::Quad(quad) => quad.pick(ray, cull).map(|hit| (hit, None)),
            Self::Cylinder(cylinder) => cylinder
                .pick_with_branch(ray, cull)
                .map(|(hit, branch)| (hit, Some(branch))),
        }
    }

    fn capture_hit(
        &self,
        ray: Ray3,
        previous: Option<(f32, Option<CylinderCaptureBranch>)>,
    ) -> Option<WorldUiHit> {
        match self {
            Self::Quad(quad) => quad.project_capture(ray),
            Self::Cylinder(cylinder) => cylinder.capture_hit(
                ray,
                previous.and_then(|(x, branch)| {
                    branch.map(|branch| CylinderCaptureState { x, branch })
                }),
            ),
        }
    }

    fn normalize_hover_point(&self, point: [f32; 2]) -> [f32; 2] {
        match self {
            Self::Quad(_) => point,
            Self::Cylinder(cylinder) => [cylinder.normalize_x(point[0]), point[1]],
        }
    }
}

impl From<WorldUiQuad> for WorldUiGeometry {
    fn from(quad: WorldUiQuad) -> Self {
        Self::Quad(quad)
    }
}

impl From<WorldUiCylinder> for WorldUiGeometry {
    fn from(cylinder: WorldUiCylinder) -> Self {
        Self::Cylinder(cylinder)
    }
}

/// A presented panel and its stable, caller-owned surface key.
#[derive(Debug, Clone, Copy)]
pub struct WorldUiPanel<S> {
    /// Stable surface key used to route the hit back to the caller's panel.
    pub id: S,
    /// Geometry corresponding to the presented panel.
    pub quad: WorldUiQuad,
    /// Face to exclude from fresh picking, or `None` for two-sided hits.
    pub cull: Option<WorldUiFace>,
}

/// A presented planar or cylindrical UI surface and its stable, caller-owned key.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldUiSurface<S> {
    id: S,
    geometry: WorldUiGeometry,
    cull: Option<WorldUiFace>,
}

impl<S> From<WorldUiPanel<S>> for WorldUiSurface<S> {
    fn from(panel: WorldUiPanel<S>) -> Self {
        let WorldUiPanel { id, quad, cull } = panel;
        Self {
            id,
            geometry: quad.into(),
            cull,
        }
    }
}

impl<S> WorldUiSurface<S> {
    /// Creates a two-sided world surface from a caller-owned key and geometry.
    pub fn new(id: S, geometry: impl Into<WorldUiGeometry>) -> Self {
        Self {
            id,
            geometry: geometry.into(),
            cull: None,
        }
    }

    /// Sets the face excluded from fresh picks, or `None` for two-sided hits.
    pub const fn with_cull(mut self, cull: Option<WorldUiFace>) -> Self {
        self.cull = cull;
        self
    }

    /// Returns the caller-owned surface key.
    pub const fn id(&self) -> &S {
        &self.id
    }

    /// Returns the presented geometry and logical pixel extent.
    pub const fn geometry(&self) -> WorldUiGeometry {
        self.geometry
    }

    /// Returns the face excluded from fresh picks, if any.
    pub const fn cull(&self) -> Option<WorldUiFace> {
        self.cull
    }

    /// Returns the nearest hit that survives this surface's culling rule and finite bounds.
    pub fn pick(&self, ray: Ray3) -> Option<WorldUiHit> {
        self.geometry.pick(ray, self.cull)
    }

    /// Projects a ray using the surface's unbounded capture mapping.
    pub fn project_capture(&self, ray: Ray3) -> Option<WorldUiHit> {
        self.geometry.project_capture(ray)
    }

    /// Projects or clears `data-occluded` on the UI root from the nearest unculled hit and
    /// the host's scene depth. Both depths use the same ray parameter. Returns whether the
    /// projection changed.
    pub fn project_occlusion(
        &self,
        tree: &mut UiTree,
        root: NodeId,
        ray: Ray3,
        scene_distance: Option<f32>,
    ) -> bool {
        project_surface_occlusion(tree, root, self.pick(ray), scene_distance)
    }
}

/// Whether a scene hit is nearer than or coincident with a UI hit along the same ray.
/// Both distances use the ray's original direction and scale.
pub fn ray_depth_occluded(hit_distance: f32, scene_distance: Option<f32>) -> bool {
    hit_distance.is_finite()
        && hit_distance >= 0.0
        && scene_distance.is_some_and(|depth| depth >= 0.0 && depth <= hit_distance)
}

impl<S> WorldUiPanel<S> {
    fn pick(&self, ray: Ray3) -> Option<WorldUiHit> {
        self.quad.pick(ray, self.cull)
    }

    /// Projects `[data-occluded="true"]` onto this panel's UI root using the host's ray
    /// sample. A miss, culled hit, or visible hit clears this projection.
    /// Express `scene_distance` as a parameter along the same ray. Returns whether the
    /// projection changed. Routing and capture still use their own ray sample.
    pub fn project_occlusion(
        &self,
        tree: &mut UiTree,
        root: NodeId,
        ray: Ray3,
        scene_distance: Option<f32>,
    ) -> bool {
        project_surface_occlusion(tree, root, self.pick(ray), scene_distance)
    }
}

fn project_surface_occlusion(
    tree: &mut UiTree,
    root: NodeId,
    hit: Option<WorldUiHit>,
    scene_distance: Option<f32>,
) -> bool {
    let occluded = hit.is_some_and(|hit| ray_depth_occluded(hit.distance, scene_distance));
    let channel = tree.intern_state_attr_channel("fret.world-panel-occlusion");
    tree.set_state_attr(root, channel, "data-occluded", occluded.then_some("true"))
}

trait RoutedWorldSurface<S> {
    fn id(&self) -> S;
    fn pick_routed(&self, ray: Ray3) -> Option<(WorldUiHit, Option<CylinderCaptureBranch>)>;
    fn capture_hit(
        &self,
        ray: Ray3,
        previous: (f32, Option<CylinderCaptureBranch>),
    ) -> Option<WorldUiHit>;
    fn normalize_hover_point(&self, point: [f32; 2]) -> [f32; 2];
}

impl<S: Copy> RoutedWorldSurface<S> for WorldUiPanel<S> {
    fn id(&self) -> S {
        self.id
    }

    fn pick_routed(&self, ray: Ray3) -> Option<(WorldUiHit, Option<CylinderCaptureBranch>)> {
        self.pick(ray).map(|hit| (hit, None))
    }

    fn capture_hit(
        &self,
        ray: Ray3,
        _previous: (f32, Option<CylinderCaptureBranch>),
    ) -> Option<WorldUiHit> {
        self.quad.project_capture(ray)
    }

    fn normalize_hover_point(&self, point: [f32; 2]) -> [f32; 2] {
        point
    }
}

impl<S: Copy> RoutedWorldSurface<S> for WorldUiSurface<S> {
    fn id(&self) -> S {
        self.id
    }

    fn pick_routed(&self, ray: Ray3) -> Option<(WorldUiHit, Option<CylinderCaptureBranch>)> {
        self.geometry.pick_with_branch(ray, self.cull)
    }

    fn capture_hit(
        &self,
        ray: Ray3,
        previous: (f32, Option<CylinderCaptureBranch>),
    ) -> Option<WorldUiHit> {
        self.geometry.capture_hit(ray, Some(previous))
    }

    fn normalize_hover_point(&self, point: [f32; 2]) -> [f32; 2] {
        self.geometry.normalize_hover_point(point)
    }
}

/// Host destination of an arbitrated world-pointer route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorldPointerTarget<S> {
    /// Screen-space HUD routed ahead of world picks.
    Hud,
    /// World-space UI panel identified by its host surface key.
    Panel(S),
    /// Scene input handled by the host.
    Scene,
}

/// UI ownership for motion of a physical pointer after world-surface arbitration.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PointerVerdict {
    /// The scene owns pointer motion, or there is no current UI route.
    #[default]
    PassThrough,
    /// Fret is receiving hover without an active press.
    HoverPassive,
    /// The first held button routes pointer motion to Fret until it ends.
    CapturedInteractive,
}

impl UiTree {
    /// Offers a physical overlay event to the HUD. Letterbox bars pass fresh gestures through;
    /// owned moves, releases and terminal scroll phases retain logical coordinates even
    /// outside the content.
    #[must_use]
    pub fn dispatch_mapped_surface_pointer(
        &mut self,
        root: NodeId,
        mapping: SurfaceMapping,
        sample: impl Into<InputSample>,
        options: DispatchOptions<'_>,
    ) -> InputResponse {
        self.input.keymap_claimed = false;
        let mut sample = sample.into();
        if self.suppress_emulated_input(&sample.event, sample.origin) {
            self.start_number_wheel_dispatch();
            return self.finish_input_dispatch(
                root,
                self.seat_for_input(&sample.event, InputDeviceId::DEFAULT),
                super::suppressed_input(),
            );
        }
        if let InputEvent::KeyedScrollCancel { sample, .. } = &mut sample.event {
            sample.point = mapping.logical_point(sample.point);
        }
        let Some((id, phase, physical_point)) = sample
            .event
            .pointer()
            .map(|pointer| (pointer.id, pointer.phase, pointer.point))
        else {
            return self.dispatch_classified_surface_pointer(root, sample.event, options);
        };
        let owned = match phase {
            PointerPhase::Move(_) | PointerPhase::Up(_) => self.input.buttons.iter().any(|press| {
                press.device == InputDeviceId::DEFAULT
                    && press.key.0 == id
                    && press.surface == Some(root)
            }),
            PointerPhase::Down(PointerButton::Secondary) => {
                self.capture(id)
                    .is_some_and(|capture| capture.surface == root)
                    || self
                        .pointer_transfer(id)
                        .is_some_and(|(_, transfer)| transfer.root == root)
            }
            PointerPhase::TrackpadScroll(_, _, ScrollPhase::Ended | ScrollPhase::Cancelled) => true,
            _ => false,
        };
        let point = if owned {
            mapping.logical_point(physical_point)
        } else if let Some(point) = mapping.hit_point(physical_point) {
            point
        } else {
            if matches!(phase, PointerPhase::Move(_)) {
                self.forget_pointer_in(root, id);
            }
            self.start_number_wheel_dispatch();
            return self.finish_input_dispatch(
                root,
                self.seat_for_input(&sample.event, InputDeviceId::DEFAULT),
                InputResponse::default(),
            );
        };
        if let InputEvent::Pen(pen) = &mut sample.event {
            Arc::make_mut(pen).map_surface(mapping, point);
            return self.dispatch_classified_surface_pointer(root, sample.event, options);
        }
        let phase = match phase {
            PointerPhase::Move(delta) => PointerPhase::Move(delta.map(|px| px / mapping.scale())),
            PointerPhase::Wheel(delta, modifiers) => {
                PointerPhase::Wheel(delta.map(|px| px / mapping.scale()), modifiers)
            }
            PointerPhase::TrackpadScroll(delta, modifiers, phase) => {
                PointerPhase::TrackpadScroll(delta.map(|px| px / mapping.scale()), modifiers, phase)
            }
            other => other,
        };
        self.dispatch_classified_surface_pointer(root, phase.at(id, point), options)
    }

    /// Dispatch on one candidate surface during HUD/world/scene arbitration. A surface that
    /// passes a press through relinquishes its button bookkeeping immediately. Only the owner
    /// will receive a matching release or cancellation from [`WorldPointerRouter`]. Wheels and
    /// non-primary buttons can visit several surfaces while hover follows the pointer route.
    #[must_use]
    pub fn dispatch_surface_pointer(
        &mut self,
        root: NodeId,
        sample: impl Into<InputSample>,
        options: DispatchOptions<'_>,
    ) -> InputResponse {
        self.input.keymap_claimed = false;
        let sample = sample.into();
        if self.suppress_emulated_input(&sample.event, sample.origin) {
            self.start_number_wheel_dispatch();
            return self.finish_input_dispatch(
                root,
                self.seat_for_input(&sample.event, InputDeviceId::DEFAULT),
                super::suppressed_input(),
            );
        }
        self.dispatch_classified_surface_pointer(root, sample.event, options)
    }

    fn dispatch_classified_surface_pointer(
        &mut self,
        root: NodeId,
        event: InputEvent,
        options: DispatchOptions<'_>,
    ) -> InputResponse {
        let pointer = event.pointer().map(|pointer| (pointer.id, pointer.phase));
        let hover = match pointer.map(|(_, phase)| phase) {
            Some(
                PointerPhase::Move(_)
                | PointerPhase::Down(PointerButton::Primary)
                | PointerPhase::Up(PointerButton::Primary),
            ) => HoverTracking::Candidate,
            _ => HoverTracking::Preserve,
        };
        let response = self.dispatch_classified_input(root, event, options, hover);
        if !response.consumed
            && let Some((id, phase)) = pointer
        {
            match phase {
                PointerPhase::Down(button) => {
                    if let Some(key) =
                        self.dispatched_press_key(root, InputDeviceId::DEFAULT, id, button)
                    {
                        let _ = self.cancel_dispatched_press(root, key);
                    } else if button == PointerButton::Primary {
                        self.forget_pointer_in(root, id);
                    }
                    self.clear_outside_press(root, id, button);
                }
                PointerPhase::Move(_) => self.forget_pointer_in(root, id),
                _ => {}
            }
        }
        response
    }
}

#[derive(Debug, Clone, Copy)]
struct WorldPress<S> {
    button: PointerButton,
    owner: WorldPointerTarget<S>,
    // Capture deltas start at the press even when a different surface owns hover.
    point: [f32; 2],
    // Cylinders keep the entry or exit root branch selected at the press.
    branch: Option<CylinderCaptureBranch>,
}

/// Press ownership for one physical pointer in one presenting window. Keep it through button-up.
#[derive(Debug)]
pub struct WorldPointerRouter<S> {
    pointer: PointerId,
    ray_id: u32,
    buttons: SmallVec<[WorldPress<S>; 2]>,
    last: Option<(WorldPointerTarget<S>, [f32; 2])>,
    phased_scroll: Option<ScrollRecipients<S>>,
    scroll_sources: FxHashMap<ScrollSourceId, WorldScroll<S>>,
    visible_hits: WorldHits,
}

type ScrollRecipients<S> = SmallVec<[(WorldPointerTarget<S>, [f32; 2]); 2]>;
type WorldHits = SmallVec<[(usize, WorldUiHit, Option<CylinderCaptureBranch>); 4]>;

#[derive(Debug)]
struct WorldScroll<S> {
    recipients: ScrollRecipients<S>,
    state: ScrollSessionState,
    last_input_ns: u64,
}

enum RouteFailure {
    MissingPress,
    Unprojectable,
}

impl<S: Copy + Eq> WorldPointerRouter<S> {
    /// `ray_id` identifies this pointer on world panels, including during simultaneous touches.
    pub fn new(pointer: PointerId, ray_id: u32) -> Self {
        Self {
            pointer,
            ray_id,
            buttons: SmallVec::new(),
            last: None,
            phased_scroll: None,
            scroll_sources: FxHashMap::default(),
            visible_hits: SmallVec::new(),
        }
    }

    /// Returns the physical pointer represented by this router.
    pub fn pointer(&self) -> PointerId {
        self.pointer
    }
    /// Returns the motion owner of the first held button, or `None` with no pressed button.
    pub fn owner(&self) -> Option<WorldPointerTarget<S>> {
        self.buttons.first().map(|press| press.owner)
    }

    /// Reads the first held button's motion owner, or the current unpressed hover route.
    /// This query is O(1) and performs no additional picking or dispatch.
    pub fn pointer_verdict(&self) -> PointerVerdict {
        use WorldPointerTarget::Scene;
        match self.owner() {
            Some(Scene) => PointerVerdict::PassThrough,
            Some(_) => PointerVerdict::CapturedInteractive,
            None if !matches!(self.pointer, PointerId::Touch(_))
                && self.last.is_some_and(|(target, _)| target != Scene) =>
            {
                PointerVerdict::HoverPassive
            }
            None => PointerVerdict::PassThrough,
        }
    }

    fn id(&self, target: WorldPointerTarget<S>) -> PointerId {
        match target {
            WorldPointerTarget::Panel(_) => PointerId::Ray(self.ray_id),
            _ => self.pointer,
        }
    }

    /// Routes a transported drag through HUD, visible panels, then the scene. The pointer's
    /// original press remains owned by its current recipient until the host accepts the handoff.
    pub fn route_transfer_handoff(
        &self,
        handoff: TransferDragHandoff,
        screen: [f32; 2],
        ray: Ray3,
        scene_distance: Option<f32>,
        panels: &[WorldUiPanel<S>],
        mut offer: impl FnMut(WorldPointerTarget<S>, TransferDragHandoff, [f32; 2]) -> bool,
    ) -> WorldPointerTarget<S> {
        use WorldPointerTarget::{Hud, Panel, Scene};
        if offer(Hud, handoff, screen) {
            return Hud;
        }
        let mut hits = SmallVec::new();
        collect_visible_hits(ray, scene_distance, panels, &mut hits);
        for (index, hit, _) in hits {
            let id = panels[index].id;
            if offer(Panel(id), handoff, [hit.x, hit.y]) {
                return Panel(id);
            }
        }
        offer(Scene, handoff, screen);
        Scene
    }

    /// Offers a scroll with its physical source and timestamp intact. The callback receives
    /// the mapped event and its keyed sample. A projection failure cancels only this source
    /// at the last known points of the surfaces that received it.
    /// Start each source with `Started`. Momentum can continue with `Moved` after the first `Ended`.
    pub fn route_scroll_sample(
        &mut self,
        sample: ScrollSample,
        modifiers: Modifiers,
        ray: Ray3,
        scene_distance: Option<f32>,
        panels: &[WorldUiPanel<S>],
        mut dispatch: impl FnMut(WorldPointerTarget<S>, InputEvent, Option<ScrollSample>) -> bool,
    ) -> Option<WorldPointerTarget<S>> {
        use ScrollSessionState::{AwaitMomentum, Direct, NativeMomentum};

        self.scroll_sources.retain(|_, scroll| {
            scroll.state != AwaitMomentum
                || UiTree::scroll_handoff_open(scroll.last_input_ns, sample.time_ns)
        });
        let active = self.scroll_sources.remove(&sample.source);
        let (recipients, state) = match (sample.phase, active) {
            (ScrollPhase::Started, None) => (None, Direct),
            (ScrollPhase::Started, Some(active)) => {
                self.scroll_sources.insert(sample.source, active);
                return None;
            }
            (_, Some(active)) => (Some(active.recipients), active.state),
            (_, None) => return None,
        };
        let finger_ended = sample.phase == ScrollPhase::Ended && state == Direct;
        // Keep the finger-phase recipients through the native momentum handoff.
        let ended = if finger_ended {
            recipients.clone()
        } else {
            None
        };
        let mut recipients = recipients.unwrap_or_default();
        let mut forward = |target, event| {
            let local_sample = match event {
                InputEvent::TrackpadScroll {
                    point,
                    delta,
                    phase,
                    ..
                } => Some(ScrollSample {
                    point,
                    delta,
                    phase,
                    ..sample
                }),
                InputEvent::KeyedScrollCancel { sample, .. } => Some(sample),
                _ => None,
            };
            dispatch(target, event, local_sample)
        };
        let phase = PointerPhase::TrackpadScroll(sample.delta, modifiers, sample.phase);
        let result = self.route_pointer(
            phase,
            sample.point,
            ray,
            scene_distance,
            panels,
            track_scroll_recipients(&mut recipients, &mut forward),
        );
        let Ok(result) = result else {
            for (target, point) in recipients {
                forward(
                    target,
                    InputEvent::KeyedScrollCancel {
                        id: self.id(target),
                        sample: ScrollSample {
                            point,
                            phase: ScrollPhase::Cancelled,
                            delta: [0.0; 2],
                            ..sample
                        },
                    },
                );
            }
            return None;
        };
        let recipients =
            self.finish_scroll_route(Some(result), recipients, sample.phase, modifiers, forward);
        if let Some(recipients) = recipients.or(ended) {
            let state = if finger_ended {
                AwaitMomentum
            } else if state == AwaitMomentum {
                NativeMomentum
            } else {
                state
            };
            self.scroll_sources.insert(
                sample.source,
                WorldScroll {
                    recipients,
                    state,
                    last_input_ns: sample.time_ns,
                },
            );
        }
        Some(result)
    }

    /// Settles the keyed scroll streams of a retiring world surface or window.
    pub fn cancel_scroll_samples(
        &mut self,
        surface: Option<WorldPointerTarget<S>>,
        time_ns: u64,
        dispatch: impl FnMut(WorldPointerTarget<S>, ScrollSample),
    ) {
        self.cancel_keyed_scroll(surface, Some(time_ns), dispatch);
    }

    fn cancel_keyed_scroll(
        &mut self,
        surface: Option<WorldPointerTarget<S>>,
        time_ns: Option<u64>,
        mut dispatch: impl FnMut(WorldPointerTarget<S>, ScrollSample),
    ) {
        self.scroll_sources.retain(|&source, scroll| {
            let time_ns = time_ns.unwrap_or(scroll.last_input_ns);
            let previous_count = scroll.recipients.len();
            scroll.recipients.retain(|entry| {
                let (target, point) = *entry;
                if surface.is_some_and(|surface| surface != target) {
                    return true;
                }
                dispatch(
                    target,
                    ScrollSample {
                        source,
                        point,
                        phase: ScrollPhase::Cancelled,
                        delta: [0.0; 2],
                        time_ns,
                    },
                );
                false
            });
            surface.is_some()
                && (scroll.recipients.len() == previous_count || !scroll.recipients.is_empty())
        });
    }

    /// The HUD and scene use `screen` in logical pixels. Panel events use panel-local pixels.
    /// Return `InputResponse::consumed` from [`UiTree::dispatch_surface_pointer`]. Scene occluders win exact depth ties.
    /// Coincident panels are tried in slice order. Only a fresh down can acquire ownership.
    /// Motion follows the first held button, and each release follows its own press. Unclaimed
    /// chord presses and wheels can pass to the scene without changing the original owner.
    /// An explicitly phased scroll settles every UI surface it visited, even after the ray leaves it.
    pub fn route(
        &mut self,
        phase: PointerPhase,
        screen: [f32; 2],
        ray: Ray3,
        scene_distance: Option<f32>,
        panels: &[WorldUiPanel<S>],
        dispatch: impl FnMut(WorldPointerTarget<S>, InputEvent) -> bool,
    ) -> Option<WorldPointerTarget<S>> {
        self.route_with_surfaces(phase, screen, ray, scene_distance, panels, dispatch)
    }

    /// Routes HUD, mixed planar and cylindrical surfaces, and scene through retained pointer
    /// ownership. See [Self::route] for ordering, depth ties, and dispatch semantics.
    /// A captured cylinder keeps its pressed root branch (entry or exit) and tracks motion
    /// across the azimuth seam.
    pub fn dispatch_world_surfaces(
        &mut self,
        phase: PointerPhase,
        screen: [f32; 2],
        ray: Ray3,
        scene_distance: Option<f32>,
        surfaces: &[WorldUiSurface<S>],
        dispatch: impl FnMut(WorldPointerTarget<S>, InputEvent) -> bool,
    ) -> Option<WorldPointerTarget<S>> {
        self.route_with_surfaces(phase, screen, ray, scene_distance, surfaces, dispatch)
    }

    fn route_with_surfaces(
        &mut self,
        phase: PointerPhase,
        screen: [f32; 2],
        ray: Ray3,
        scene_distance: Option<f32>,
        surfaces: &[impl RoutedWorldSurface<S>],
        mut dispatch: impl FnMut(WorldPointerTarget<S>, InputEvent) -> bool,
    ) -> Option<WorldPointerTarget<S>> {
        if matches!(
            phase,
            PointerPhase::TrackpadScroll(_, _, ScrollPhase::Started)
        ) {
            self.cancel_phased_scroll(&mut dispatch);
            self.phased_scroll = Some(SmallVec::new());
        }
        if let PointerPhase::TrackpadScroll(_, modifiers, scroll_phase) = phase
            && let Some(mut recipients) = self.phased_scroll.take()
        {
            let result = self.route_pointer(
                phase,
                screen,
                ray,
                scene_distance,
                surfaces,
                track_scroll_recipients(&mut recipients, &mut dispatch),
            );
            let result = self.finish_pointer_route(result, &mut dispatch);
            self.phased_scroll =
                self.finish_scroll_route(result, recipients, scroll_phase, modifiers, dispatch);
            result
        } else {
            let result =
                self.route_pointer(phase, screen, ray, scene_distance, surfaces, &mut dispatch);
            self.finish_pointer_route(result, dispatch)
        }
    }

    fn finish_pointer_route(
        &mut self,
        result: Result<WorldPointerTarget<S>, RouteFailure>,
        mut dispatch: impl FnMut(WorldPointerTarget<S>, InputEvent) -> bool,
    ) -> Option<WorldPointerTarget<S>> {
        if matches!(result, Err(RouteFailure::Unprojectable)) {
            self.cancel_phased_scroll(&mut dispatch);
            self.cancel_pointer_contacts(dispatch);
        }
        result.ok()
    }

    fn finish_scroll_route(
        &self,
        result: Option<WorldPointerTarget<S>>,
        recipients: ScrollRecipients<S>,
        phase: ScrollPhase,
        modifiers: Modifiers,
        mut dispatch: impl FnMut(WorldPointerTarget<S>, InputEvent) -> bool,
    ) -> Option<ScrollRecipients<S>> {
        if result.is_none() {
            self.finish_scroll(recipients, ScrollPhase::Cancelled, modifiers, &mut dispatch);
        } else if matches!(phase, ScrollPhase::Ended | ScrollPhase::Cancelled) {
            self.finish_scroll(recipients, phase, modifiers, &mut dispatch);
        } else {
            return Some(recipients);
        }
        None
    }

    fn route_pointer(
        &mut self,
        phase: PointerPhase,
        screen: [f32; 2],
        ray: Ray3,
        scene_distance: Option<f32>,
        surfaces: &[impl RoutedWorldSurface<S>],
        mut dispatch: impl FnMut(WorldPointerTarget<S>, InputEvent) -> bool,
    ) -> Result<WorldPointerTarget<S>, RouteFailure> {
        use WorldPointerTarget::{Hud, Panel, Scene};
        let previous = self.owner();
        if previous == Some(Scene)
            && matches!(
                phase,
                PointerPhase::Wheel(..) | PointerPhase::TrackpadScroll(..)
            )
            && dispatch(Hud, self.event(Hud, phase, screen))
        {
            return Ok(Hud);
        }
        let released = match phase {
            PointerPhase::Up(button) => Some(
                self.buttons
                    .iter()
                    .position(|press| press.button == button)
                    .ok_or(RouteFailure::MissingPress)?,
            ),
            PointerPhase::Down(button)
                if self.buttons.iter().any(|press| press.button == button) =>
            {
                return previous.ok_or(RouteFailure::MissingPress);
            }
            _ => None,
        };
        let routed_press = released
            .map(|index| self.buttons[index])
            .or_else(|| self.buttons.first().copied());
        if let Some(press) = routed_press {
            let target = press.owner;
            let point = match target {
                Panel(id) => surfaces
                    .iter()
                    .find(|surface| surface.id() == id)
                    .and_then(|surface| surface.capture_hit(ray, (press.point[0], press.branch)))
                    .map(|hit| [hit.x, hit.y])
                    .ok_or(RouteFailure::Unprojectable)?,
                Hud | Scene => screen,
            };
            let consumed = dispatch(target, self.event(target, phase, point));
            let (recipient, press_point) = if !consumed
                && target != Scene
                && matches!(
                    phase,
                    PointerPhase::Wheel(..)
                        | PointerPhase::TrackpadScroll(..)
                        | PointerPhase::Down(_)
                ) {
                dispatch(Scene, phase.at(self.pointer, screen));
                (Scene, screen)
            } else {
                (target, point)
            };
            if !matches!(
                phase,
                PointerPhase::Wheel(..) | PointerPhase::TrackpadScroll(..)
            ) {
                for press in self
                    .buttons
                    .iter_mut()
                    .filter(|press| press.owner == target)
                {
                    press.point = point;
                }
            }
            if let PointerPhase::Down(button) = phase {
                self.buttons.push(WorldPress {
                    button,
                    owner: recipient,
                    point: press_point,
                    branch: if recipient == target {
                        press.branch
                    } else {
                        None
                    },
                });
            }
            if let Some(index) = released {
                self.buttons.remove(index);
            }
            let released_last_on_target =
                released.is_some() && !self.buttons.iter().any(|press| press.owner == target);
            let hover_point = if released_last_on_target {
                match target {
                    Panel(id) => surfaces
                        .iter()
                        .find(|surface| surface.id() == id)
                        .map_or(point, |surface| surface.normalize_hover_point(point)),
                    Hud | Scene => point,
                }
            } else {
                point
            };
            if previous == Some(target) {
                self.update_hover(target, phase, hover_point, &mut dispatch);
            }
            if released_last_on_target
                && self
                    .last
                    .is_some_and(|(last_target, _)| last_target == target)
            {
                self.last = Some((target, hover_point));
            }
            return Ok(recipient);
        }

        if self.offer_pointer(Hud, phase, screen, None, &mut dispatch) {
            return Ok(Hud);
        }
        collect_visible_hits(ray, scene_distance, surfaces, &mut self.visible_hits);
        for i in 0..self.visible_hits.len() {
            let (index, hit, branch) = self.visible_hits[i];
            let target = Panel(surfaces[index].id());
            if self.offer_pointer(target, phase, [hit.x, hit.y], branch, &mut dispatch) {
                return Ok(target);
            }
        }
        self.offer_pointer(Scene, phase, screen, None, &mut dispatch);
        Ok(Scene)
    }

    fn offer_pointer(
        &mut self,
        target: WorldPointerTarget<S>,
        phase: PointerPhase,
        point: [f32; 2],
        branch: Option<CylinderCaptureBranch>,
        dispatch: &mut impl FnMut(WorldPointerTarget<S>, InputEvent) -> bool,
    ) -> bool {
        if dispatch(target, self.event(target, phase, point)) || target == WorldPointerTarget::Scene
        {
            self.update_hover(target, phase, point, dispatch);
            if let PointerPhase::Down(button) = phase {
                self.buttons.push(WorldPress {
                    button,
                    owner: target,
                    point,
                    branch,
                });
            }
            true
        } else {
            if matches!(phase, PointerPhase::Move(_))
                && self.last.is_some_and(|(previous, _)| previous == target)
            {
                self.clear_hover(dispatch);
            }
            false
        }
    }

    fn update_hover(
        &mut self,
        target: WorldPointerTarget<S>,
        phase: PointerPhase,
        point: [f32; 2],
        dispatch: &mut impl FnMut(WorldPointerTarget<S>, InputEvent) -> bool,
    ) {
        if matches!(
            phase,
            PointerPhase::Move(_) | PointerPhase::Down(PointerButton::Primary)
        ) {
            if self.last.is_some_and(|(previous, _)| previous != target) {
                self.clear_hover(dispatch);
            }
            self.last = Some((target, point));
        } else if matches!(phase, PointerPhase::Up(PointerButton::Primary))
            && self.last.is_some_and(|(previous, _)| previous == target)
        {
            self.last = Some((target, point));
        }
    }

    fn event(
        &self,
        target: WorldPointerTarget<S>,
        phase: PointerPhase,
        point: [f32; 2],
    ) -> InputEvent {
        let phase = match phase {
            PointerPhase::Move(_) => {
                let previous = self
                    .buttons
                    .first()
                    .filter(|press| press.owner == target)
                    .map(|press| press.point)
                    .or_else(|| {
                        self.last
                            .filter(|(owner, _)| *owner == target)
                            .map(|(_, point)| point)
                    })
                    .unwrap_or(point);
                PointerPhase::Move([point[0] - previous[0], point[1] - previous[1]])
            }
            other => other,
        };
        phase.at(self.id(target), point)
    }

    /// Clear hover on ordinary pointer exit. A captured gesture can continue outside the window.
    pub fn leave(&mut self, mut dispatch: impl FnMut(WorldPointerTarget<S>, InputEvent) -> bool) {
        if self.owner() != self.last.map(|(target, _)| target) {
            self.clear_hover(&mut dispatch);
        }
    }

    fn clear_hover(
        &mut self,
        dispatch: &mut impl FnMut(WorldPointerTarget<S>, InputEvent) -> bool,
    ) {
        if let Some((last, _)) = self.last.take() {
            dispatch(last, InputEvent::PointerLeave { id: self.id(last) });
        }
    }

    fn finish_scroll(
        &self,
        recipients: ScrollRecipients<S>,
        phase: ScrollPhase,
        modifiers: Modifiers,
        dispatch: &mut impl FnMut(WorldPointerTarget<S>, InputEvent) -> bool,
    ) {
        let event = PointerPhase::TrackpadScroll([0.0; 2], modifiers, phase);
        for (target, point) in recipients {
            dispatch(target, self.event(target, event, point));
        }
    }

    fn cancel_phased_scroll(
        &mut self,
        dispatch: &mut impl FnMut(WorldPointerTarget<S>, InputEvent) -> bool,
    ) {
        if let Some(recipients) = self.phased_scroll.take() {
            self.finish_scroll(
                recipients,
                ScrollPhase::Cancelled,
                Modifiers::default(),
                dispatch,
            );
        }
    }

    fn dispatch_keyed_scroll_cancels(
        &mut self,
        surface: Option<WorldPointerTarget<S>>,
        dispatch: &mut impl FnMut(WorldPointerTarget<S>, InputEvent) -> bool,
    ) {
        let (pointer, ray_id) = (self.pointer, self.ray_id);
        self.cancel_keyed_scroll(surface, None, |target, sample| {
            let id = if matches!(target, WorldPointerTarget::Panel(_)) {
                PointerId::Ray(ray_id)
            } else {
                pointer
            };
            dispatch(target, InputEvent::KeyedScrollCancel { id, sample });
        });
    }

    /// End all gestures on focus loss or platform capture loss.
    /// Keyed scrolls receive `KeyedScrollCancel` with their original source and last sample time.
    pub fn cancel(&mut self, mut dispatch: impl FnMut(WorldPointerTarget<S>, InputEvent) -> bool) {
        self.cancel_phased_scroll(&mut dispatch);
        self.dispatch_keyed_scroll_cancels(None, &mut dispatch);
        self.cancel_pointer_contacts(dispatch);
    }

    fn cancel_pointer_contacts(
        &mut self,
        mut dispatch: impl FnMut(WorldPointerTarget<S>, InputEvent) -> bool,
    ) {
        if self.buttons.is_empty() {
            self.leave(dispatch);
            return;
        }
        if self
            .last
            .is_some_and(|(target, _)| !self.buttons.iter().any(|press| press.owner == target))
        {
            self.clear_hover(&mut dispatch);
        }
        self.last = None;
        for (index, press) in self.buttons.iter().enumerate() {
            let target = press.owner;
            if !self.buttons[..index]
                .iter()
                .any(|prior| prior.owner == target)
            {
                dispatch(
                    target,
                    InputEvent::PointerCancel {
                        id: self.id(target),
                    },
                );
            }
        }
        self.buttons.clear();
    }

    /// Call while the retiring surface and its controllers can still receive their terminal event.
    /// Other surfaces that received the same scroll source remain active.
    pub fn remove_surface(
        &mut self,
        surface: WorldPointerTarget<S>,
        mut dispatch: impl FnMut(WorldPointerTarget<S>, InputEvent) -> bool,
    ) {
        if let Some(recipients) = &mut self.phased_scroll
            && let Some(index) = recipients.iter().position(|(target, _)| *target == surface)
        {
            let (_, point) = recipients.swap_remove(index);
            let phase = PointerPhase::TrackpadScroll(
                [0.0; 2],
                Modifiers::default(),
                ScrollPhase::Cancelled,
            );
            dispatch(surface, self.event(surface, phase, point));
        }
        self.dispatch_keyed_scroll_cancels(Some(surface), &mut dispatch);
        let hovered = self.last.is_some_and(|(target, _)| target == surface);
        let pressed = self.buttons.len();
        self.buttons.retain(|press| press.owner != surface);
        if self.buttons.len() != pressed {
            self.last = self.last.filter(|(target, _)| *target != surface);
            dispatch(
                surface,
                InputEvent::PointerCancel {
                    id: self.id(surface),
                },
            );
        } else if hovered {
            self.clear_hover(&mut dispatch);
        }
    }
}

fn track_scroll_recipients<S: Copy + Eq>(
    recipients: &mut ScrollRecipients<S>,
    mut dispatch: impl FnMut(WorldPointerTarget<S>, InputEvent) -> bool,
) -> impl FnMut(WorldPointerTarget<S>, InputEvent) -> bool {
    move |target, event| {
        if target != WorldPointerTarget::Scene
            && let Some(pointer) = event.pointer()
            && let PointerPhase::TrackpadScroll(_, modifiers, phase) = pointer.phase
        {
            let known = recipients.iter().position(|(prior, _)| *prior == target);
            let terminal = matches!(phase, ScrollPhase::Ended | ScrollPhase::Cancelled);
            match (terminal, known) {
                (true, Some(index)) => {
                    recipients.swap_remove(index);
                }
                (false, Some(index)) => recipients[index].1 = pointer.point,
                (false, None) => {
                    recipients.push((target, pointer.point));
                    if phase == ScrollPhase::Moved {
                        let started =
                            PointerPhase::TrackpadScroll([0.0; 2], modifiers, ScrollPhase::Started);
                        dispatch(target, started.at(pointer.id, pointer.point));
                    }
                }
                (true, None) => {}
            }
        }
        dispatch(target, event)
    }
}

fn collect_visible_hits<S>(
    ray: Ray3,
    scene_distance: Option<f32>,
    surfaces: &[impl RoutedWorldSurface<S>],
    hits: &mut WorldHits,
) {
    hits.clear();
    for (index, surface) in surfaces.iter().enumerate() {
        if let Some((hit, branch)) = surface.pick_routed(ray)
            && !ray_depth_occluded(hit.distance, scene_distance)
        {
            hits.push((index, hit, branch));
        }
    }
    hits.sort_unstable_by(|a, b| {
        let depth = if a.1.distance == b.1.distance {
            std::cmp::Ordering::Equal
        } else {
            a.1.distance.total_cmp(&b.1.distance)
        };
        depth.then(a.0.cmp(&b.0))
    });
}
