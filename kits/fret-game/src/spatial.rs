//! World marker projection, edge indicators, and screen-space clustering.

use fret_core::input::ray_depth_occluded;
use fret_render::Rect;
use smallvec::SmallVec;

use crate::valid_rect;

/// Host-supplied world point to project into a HUD viewport.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldMarker {
    id: u64,
    position: [f32; 3],
}

impl WorldMarker {
    /// Creates a marker in world coordinates.
    pub const fn new(id: u64, position: [f32; 3]) -> Self {
        Self { id, position }
    }

    /// Stable identity preserved by projection and clustering.
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Three-dimensional point in the host's world coordinates.
    pub const fn position(&self) -> [f32; 3] {
        self.position
    }
}

/// Parameters along the same host ray, using its original direction and scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarkerRayDepth {
    marker_t: f32,
    scene_t: Option<f32>,
}

impl MarkerRayDepth {
    /// Creates a depth comparison on a single ray.
    pub const fn new(marker_t: f32, scene_t: Option<f32>) -> Self {
        Self { marker_t, scene_t }
    }

    /// Ray parameter at the marker using the host's direction scale.
    pub const fn marker_t(&self) -> f32 {
        self.marker_t
    }

    /// Parameter of the scene hit, or `None` for an unobstructed ray.
    pub const fn scene_t(&self) -> Option<f32> {
        self.scene_t
    }

    fn occluded(self) -> bool {
        ray_depth_occluded(self.marker_t, self.scene_t)
    }
}

/// Directional cue pinned to the safe rectangle for a point outside the view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OffscreenIndicator {
    position: [f32; 2],
    angle_rad: f32,
    behind_camera: bool,
}

impl OffscreenIndicator {
    /// Creates a directional cue at the viewport edge.
    pub const fn new(position: [f32; 2], angle_rad: f32, behind_camera: bool) -> Self {
        Self {
            position,
            angle_rad,
            behind_camera,
        }
    }

    /// Edge anchor in logical screen pixels.
    pub const fn position(&self) -> [f32; 2] {
        self.position
    }

    /// Screen-space bearing in radians, clockwise from +X (right).
    pub const fn angle_rad(&self) -> f32 {
        self.angle_rad
    }

    /// True at or behind the camera plane (`w <= 0`).
    pub const fn behind_camera(&self) -> bool {
        self.behind_camera
    }

    fn pin(safe_rect: Rect, direction: [f64; 2], behind_camera: bool) -> Self {
        // An axial point outside the clip volume has no lateral bearing.
        let [dx, dy] = if direction == [0.0; 2] {
            [0.0, 1.0]
        } else {
            direction
        };
        let [rx, ry] = half_extent(safe_rect);
        let extent = (dx / rx).hypot(dy / ry);
        Self {
            position: [
                (f64::from(safe_rect.x) + rx + dx / extent) as f32,
                (f64::from(safe_rect.y) + ry + dy / extent) as f32,
            ],
            angle_rad: dy.atan2(dx) as f32,
            behind_camera,
        }
    }
}

/// Screen representation chosen after projecting a world marker.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WorldMarkerPlacement {
    /// Place the icon directly at the projected logical coordinates.
    Onscreen([f32; 2]),
    /// Pin a directional cue to the edge of the safe area.
    Offscreen(OffscreenIndicator),
}

/// Projected position, visibility cue and depth result for one world point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldMarkerProjection {
    id: u64,
    placement: WorldMarkerPlacement,
    occluded: bool,
}

impl WorldMarkerProjection {
    /// Creates a projection of a world marker.
    pub const fn new(id: u64, placement: WorldMarkerPlacement, occluded: bool) -> Self {
        Self {
            id,
            placement,
            occluded,
        }
    }

    /// Identity copied from the source world marker.
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Direct screen point or pinned directional indicator.
    pub const fn placement(&self) -> WorldMarkerPlacement {
        self.placement
    }

    /// True when a valid scene hit is nearer than or tied with the marker.
    pub const fn occluded(&self) -> bool {
        self.occluded
    }

    /// Returns the logical icon anchor for either placement.
    pub fn position(self) -> [f32; 2] {
        match self.placement {
            WorldMarkerPlacement::Onscreen(position) => position,
            WorldMarkerPlacement::Offscreen(indicator) => indicator.position,
        }
    }
}

impl WorldMarker {
    /// Projects a world point using the renderer's column-major `projection * view`
    /// matrix (`matrix[column][row]`), applied to the column vector `[x, y, z, 1]`.
    /// The visible clip volume has `w > 0`, x/y NDC in `[-1, 1]`, and depth in
    /// `[0, 1]` for both standard and reverse Z. Results use top-left logical
    /// pixels with +Y down.
    ///
    /// Outside the clip volume, the bearing from the viewport center is pinned
    /// to the ellipse inscribed in `safe_rect`, which must be inside `viewport`.
    /// A marker on the camera axis outside the clip volume points down.
    pub fn project(
        self,
        view_projection: &[[f32; 4]; 4],
        viewport: Rect,
        safe_rect: Rect,
        ray_depth: Option<MarkerRayDepth>,
    ) -> Option<WorldMarkerProjection> {
        if !valid_rect(viewport)
            || !valid_rect(safe_rect)
            || viewport.width == 0.0
            || viewport.height == 0.0
            || safe_rect.width == 0.0
            || safe_rect.height == 0.0
            || !viewport.contains(safe_rect.x, safe_rect.y)
            || !viewport.contains(
                safe_rect.x + safe_rect.width,
                safe_rect.y + safe_rect.height,
            )
        {
            return None;
        }

        let [x, y, z] = self.position.map(f64::from);
        let clip = std::array::from_fn(|row| {
            view_projection
                .iter()
                .zip([x, y, z, 1.0])
                .map(|(column, component)| f64::from(column[row]) * component)
                .sum::<f64>()
        });
        let [x, y, z, w] = clip;
        if !clip.into_iter().all(f64::is_finite) {
            return None;
        }

        let [half_width, half_height] = half_extent(viewport);
        let direction = [x * half_width, -y * half_height];
        let behind_camera = w <= 0.0;
        let placement = if !behind_camera && x.abs() <= w && y.abs() <= w && (0.0..=w).contains(&z)
        {
            WorldMarkerPlacement::Onscreen([
                (f64::from(viewport.x) + half_width + direction[0] / w) as f32,
                (f64::from(viewport.y) + half_height + direction[1] / w) as f32,
            ])
        } else {
            // For w < 0, flip the signed perspective divide by using 1/abs(w).
            // That positive factor cancels when pinning, including at w == 0.
            WorldMarkerPlacement::Offscreen(OffscreenIndicator::pin(
                safe_rect,
                direction,
                behind_camera,
            ))
        };
        Some(WorldMarkerProjection {
            id: self.id,
            placement,
            occluded: ray_depth.is_some_and(MarkerRayDepth::occluded),
        })
    }
}

fn half_extent(rect: Rect) -> [f64; 2] {
    [f64::from(rect.width) * 0.5, f64::from(rect.height) * 0.5]
}

/// Connected group of projected markers returned by [`cluster_markers`].
#[derive(Debug, Clone, PartialEq)]
pub struct MarkerCluster {
    id: u64,
    position: [f32; 2],
    members: SmallVec<[u64; 4]>,
}

impl MarkerCluster {
    /// The smallest member ID, independent of input order and position.
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Arithmetic mean of member positions in logical screen pixels.
    pub const fn position(&self) -> [f32; 2] {
        self.position
    }

    /// Stable marker identities sorted in ascending order.
    pub fn members(&self) -> &[u64] {
        &self.members
    }
}

/// Groups connected markers at most `radius` logical pixels apart. The caller
/// supplies the projections eligible for clustering. Clusters and their members
/// are returned in ID order. `None` indicates invalid coordinates, radius, or
/// duplicate marker IDs. A zero radius groups coincident positions.
pub fn cluster_markers(
    markers: &[WorldMarkerProjection],
    radius: f32,
) -> Option<Vec<MarkerCluster>> {
    if !radius.is_finite() || radius < 0.0 {
        return None;
    }
    let mut points: Vec<_> = markers
        .iter()
        .map(|marker| (marker.id, marker.position().map(f64::from)))
        .collect();
    points.sort_unstable_by_key(|&(id, _)| id);
    if points.windows(2).any(|pair| pair[0].0 == pair[1].0)
        || points
            .iter()
            .any(|(_, point)| !point.iter().all(|v| v.is_finite()))
    {
        return None;
    }

    let mut parents: Vec<_> = (0..points.len()).collect();
    let mut by_x = parents.clone();
    by_x.sort_unstable_by(|&a, &b| points[a].1[0].total_cmp(&points[b].1[0]));
    let radius = f64::from(radius);
    for (i, &a) in by_x.iter().enumerate() {
        let [ax, ay] = points[a].1;
        for &b in &by_x[i + 1..] {
            let [bx, by] = points[b].1;
            let dx = bx - ax;
            if dx > radius {
                break;
            }
            let dy = by - ay;
            if dx * dx + dy * dy <= radius * radius {
                let a_root = root(&mut parents, a);
                let b_root = root(&mut parents, b);
                parents[a_root.max(b_root)] = a_root.min(b_root);
            }
        }
    }

    let mut grouped: Vec<_> = (0..points.len())
        .map(|index| (root(&mut parents, index), index))
        .collect();
    grouped.sort_unstable();
    Some(
        grouped
            .chunk_by(|a, b| a.0 == b.0)
            .map(|group| {
                let mut sum = [0.0; 2];
                let members = group
                    .iter()
                    .map(|&(_, index)| {
                        let (id, [x, y]) = points[index];
                        sum[0] += x;
                        sum[1] += y;
                        id
                    })
                    .collect();
                MarkerCluster {
                    id: points[group[0].0].0,
                    position: sum.map(|value| (value / group.len() as f64) as f32),
                    members,
                }
            })
            .collect(),
    )
}

fn root(parents: &mut [usize], mut index: usize) -> usize {
    while index != parents[index] {
        let parent = parents[index];
        parents[index] = parents[parent];
        index = parents[index];
    }
    index
}
