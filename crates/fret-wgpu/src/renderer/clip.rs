//! Retain clip chains in their own storage buffer, materializing only referenced clips.

use bytemuck::{Pod, Zeroable};
use fret_render::{ClipBox, ClipContour, Corners, Homography2d, Rect};

use super::{
    Bounds, Geometry, GpuAdmissionResource, IDENTITY, Matrix, RenderError, affine_xy,
    snap::{planar_affine, projected_bounds, transformed_bounds},
};

const ELLIPTICAL: u32 = 1 << 3;
const POLYGON: u32 = 1 << 4;
const PLANAR: u32 = 1 << 5;
const AFFINE_BOX: u32 = 1 << 6;
const BOUNDED_AA: u32 = 1 << 7;
const HARD_BOX: u32 = 1 << 8;
const CLIP_NONE: u32 = 0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ClipState {
    pub(super) rect: Bounds,
    pub(super) chain: u32,
    pub(super) shaped_chain: u32,
    pub(super) path_depth: u32,
    safe: Bounds,
}

impl ClipState {
    const EMPTY: Self = Self::new(Bounds {
        min: [0.0; 2],
        max: [0.0; 2],
    });

    pub(super) const fn new(rect: Bounds) -> Self {
        Self {
            rect,
            chain: CLIP_NONE,
            shaped_chain: CLIP_NONE,
            path_depth: 0,
            safe: rect,
        }
    }

    pub(super) fn with_path_depth(self, path_depth: u32) -> Self {
        Self { path_depth, ..self }
    }

    #[inline]
    fn strictly_contains(self, bounds: Bounds) -> bool {
        self.safe.min[0] < bounds.min[0]
            && self.safe.min[1] < bounds.min[1]
            && self.safe.max[0] > bounds.max[0]
            && self.safe.max[1] > bounds.max[1]
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub(crate) struct GpuClip {
    rect: [f32; 4],
    bounds: Rect,
    inverse: [[f32; 4]; 3],
    radii: [f32; 4],
    // Parent, contour/axis flags, and packed left/right, top/bottom insets.
    meta: [u32; 4],
}

const _: () = assert!(size_of::<GpuClip>() == 112);

impl GpuClip {
    pub(super) fn is_rect(&self) -> bool {
        // The head already contains the intersection of all axis-aligned rectangles.
        self.meta[0] == 0 && self.meta[1] & 1 == 0
    }

    pub(super) fn is_simple_clip(&self) -> bool {
        self.meta[1] & 1 == 0
            || (self.meta[1] & (POLYGON | ELLIPTICAL) == 0
                && self.radii.iter().any(|&radius| radius >= f32::MIN_POSITIVE))
    }
}

pub(super) fn clip_is_rect(handle: u32, clips: &[GpuClip]) -> bool {
    handle == CLIP_NONE || clips[handle as usize - 1].is_rect()
}

pub(super) fn clip_chain_is_simple(mut handle: u32, clips: &[GpuClip]) -> bool {
    while let Some(index) = handle.checked_sub(1) {
        let clip = &clips[index as usize];
        if !clip.is_simple_clip() {
            return false;
        }
        handle = clip.meta[0];
    }
    true
}

#[derive(Debug)]
pub(super) struct ClipRecord {
    gpu: GpuClip,
    packed: u32,
    transform: Option<usize>,
}

impl Geometry {
    pub(super) fn clip_shape(
        &mut self,
        parent: ClipState,
        shape: ClipContour<'_>,
        matrix: Matrix,
        transform: Option<usize>,
        screen_scale: Option<f32>,
        max_paths: u32,
    ) -> Result<ClipState, RenderError> {
        let [mut clip_x, mut clip_y] = shape.axes;
        if !clip_x && !clip_y {
            return Ok(parent);
        }
        if parent.rect.is_empty()
            || shape.is_empty()
            || !finite_bounds(Bounds::from_rect(shape.bounds))
        {
            return Ok(ClipState::EMPTY);
        }
        let [_, _, z, _] = matrix;
        let polygon = shape.polygon();
        let planar = screen_scale.is_some();
        let transformed = if planar || [z[0], z[1], z[3]] == [0.0; 3] {
            if let Some(polygon) = polygon {
                projected_bounds(polygon.vertices().iter().copied(), matrix)
            } else if let Some(affine) = planar_affine(matrix) {
                Some(Bounds::from_rect(shape.coarse_bounds(affine)))
            } else if shape.axes == [true; 2] {
                transformed_bounds(Bounds::from_rect(shape.bounds), matrix)
            } else {
                None
            }
        } else {
            None
        }
        .filter(|&bounds| finite_bounds(bounds));
        let radii = shape.radii;
        let aligned = axis_aligned(matrix);
        let rounded = radii != [0.0; 4];
        let shaped = polygon.is_some() || rounded || transformed.is_none() || !aligned;
        let transformed = if shaped && !shape.hard {
            transformed.zip(screen_scale).map(|(bounds, scale)| {
                let pad = scale.recip();
                Bounds {
                    min: bounds.min.map(|edge| edge - pad),
                    max: bounds.max.map(|edge| edge + pad),
                }
            })
        } else {
            transformed
        };
        let rect = transformed.map_or(parent.rect, |bounds| parent.rect.intersection(bounds));
        if rect.is_empty() {
            return Ok(ClipState::EMPTY);
        }
        if !shaped && rect == parent.rect {
            return Ok(parent);
        }
        let inverse = if shaped {
            let Some(rows) = clip_inverse_rows(matrix, planar) else {
                return Ok(ClipState::EMPTY);
            };
            rows
        } else {
            [[0.0; 4]; 3]
        };
        let path_depth = parent.path_depth + u32::from(polygon.is_some() || rounded);
        GpuAdmissionResource::ClipPaths.check(u64::from(path_depth), max_paths)?;
        let safe = if !shaped {
            parent.safe.intersection(rect)
        } else if aligned && rounded && !parent.safe.is_empty() {
            axis_aligned_inner_rect(shape, matrix, inverse, screen_scale)
                .map_or(ClipState::EMPTY.safe, |inner| {
                    parent.safe.intersection(inner)
                })
        } else {
            ClipState::EMPTY.safe
        };
        let bounded_aa = shaped && !safe.is_empty();
        let flags = (u32::from(planar) * PLANAR)
            | (u32::from(bounded_aa) * BOUNDED_AA)
            | if rounded {
                super::instances::corner_exponent_bits(shape.corner_smoothing)
            } else {
                // Only square host boundaries use the shader's hard box test.
                u32::from(shape.hard) * HARD_BOX
            };

        let mut shaped_parent = parent.shaped_chain;
        let affine_box =
            shaped && !shape.hard && planar && !rounded && polygon.is_none() && affine_xy(matrix);
        let mut bounds = shape.bounds;
        if affine_box && let Some(index) = shaped_parent.checked_sub(1) {
            let previous = &self.clip_records[index as usize];
            if previous.gpu.meta[1] & AFFINE_BOX != 0
                && previous.transform.is_some()
                && previous.transform == transform
                && let Some((merged, axes)) = fold_boxes(&previous.gpu, bounds, shape.axes)
            {
                bounds = merged;
                [clip_x, clip_y] = axes;
                shaped_parent = previous.gpu.meta[0];
            }
        }
        if let Some(outer) = shape.outer_boundary() {
            self.clip_records.push(ClipRecord {
                gpu: GpuClip {
                    rect: rect.as_array(),
                    bounds: outer.bounds,
                    inverse,
                    radii: outer.radii,
                    meta: [shaped_parent, 0b111 | flags, 0, 0],
                },
                packed: 0,
                transform,
            });
            shaped_parent = self.clip_records.len() as u32;
        }
        let (kind, data) = if let Some(polygon) = polygon {
            let planes = polygon.planes();
            let mut floats = [0.0; 24];
            floats[..planes.len() * 3].copy_from_slice(planes.as_flattened());
            let [rect, bounds, inverse_x, inverse_y, inverse_w, radii] = bytemuck::cast(floats);
            self.polygon_planes.push(GpuClip {
                rect,
                bounds: bytemuck::cast(bounds),
                inverse: [inverse_x, inverse_y, inverse_w],
                radii,
                meta: [0; 4],
            });
            (
                POLYGON,
                [self.polygon_planes.len() as u32, planes.len() as u32],
            )
        } else {
            (u32::from(shape.is_elliptical()) * ELLIPTICAL, shape.insets)
        };
        // The head holds the cumulative rectangle. Ancestors contribute only contour tests.
        self.clip_records.push(ClipRecord {
            gpu: GpuClip {
                rect: rect.as_array(),
                bounds,
                inverse,
                radii,
                meta: [
                    shaped_parent,
                    u32::from(shaped)
                        | (u32::from(clip_x) << 1)
                        | (u32::from(clip_y) << 2)
                        | flags
                        | (u32::from(affine_box) * AFFINE_BOX)
                        | kind,
                    data[0],
                    data[1],
                ],
            },
            packed: 0,
            transform,
        });
        let chain = self.clip_records.len() as u32;
        Ok(ClipState {
            rect,
            chain,
            shaped_chain: if shaped { chain } else { parent.shaped_chain },
            path_depth,
            safe,
        })
    }

    pub(super) fn texture_aa_padding(
        &self,
        corners: Corners,
        matrix: Matrix,
        screen_scale: Option<f32>,
    ) -> f32 {
        if corners == Corners::default() && affine_xy(matrix) && !axis_aligned(matrix) {
            screen_scale.map_or(0.0, f32::recip)
        } else {
            0.0
        }
    }

    pub(super) fn texture_clip(
        &mut self,
        parent: ClipState,
        shape: ClipBox,
        matrix: Matrix,
        transform: Option<usize>,
        screen_scale: Option<f32>,
        max_paths: u32,
    ) -> Result<ClipState, RenderError> {
        if shape.corners == Corners::default() && axis_aligned(matrix) {
            return Ok(parent);
        }
        self.clip_shape(
            parent,
            shape.resolve(None),
            matrix,
            transform,
            screen_scale,
            max_paths,
        )
    }

    #[inline]
    pub(super) fn materialize_clip_for_bounds(&mut self, clip: ClipState, bounds: Bounds) -> u32 {
        if clip.chain == CLIP_NONE || clip.strictly_contains(bounds) {
            CLIP_NONE
        } else {
            self.materialize_clip(clip.chain)
        }
    }

    #[inline]
    pub(super) fn materialize_clip(&mut self, chain: u32) -> u32 {
        if chain == CLIP_NONE {
            return CLIP_NONE;
        }
        let start = self.gpu_clips.len();
        let mut index = chain;
        while index != 0 {
            let record = &mut self.clip_records[(index - 1) as usize];
            if record.packed != 0 {
                break;
            }
            let mut gpu = record.gpu;
            if gpu.meta[1] & POLYGON != 0 {
                self.gpu_clips
                    .push(self.polygon_planes[(gpu.meta[2] - 1) as usize]);
                gpu.meta[2] = self.gpu_clips.len() as u32;
            }
            self.gpu_clips.push(gpu);
            record.packed = self.gpu_clips.len() as u32;
            index = record.gpu.meta[0];
        }
        for clip in &mut self.gpu_clips[start..] {
            if let Some(parent) = clip.meta[0].checked_sub(1) {
                clip.meta[0] = self.clip_records[parent as usize].packed;
            }
        }
        self.clip_records[(chain - 1) as usize].packed
    }
}

fn axis_aligned_inner_rect(
    shape: ClipContour<'_>,
    matrix: Matrix,
    [x, y, _]: [[f32; 4]; 3],
    scale: Option<f32>,
) -> Option<Bounds> {
    let local_per_surface = x[0].abs().max(x[1].abs()).max(y[0].abs()).max(y[1].abs());
    // Match the shader's cap of two nominal pixels for the full AA band, even
    // when the caller replays this screen surface with a smaller viewport.
    let margin = (local_per_surface / scale?).max(0.000005);
    let inner = shape.safe_inner_rect(margin)?;
    let bounds = transformed_bounds(Bounds::from_rect(inner), matrix)?;
    finite_bounds(bounds).then_some(bounds)
}

fn fold_boxes(previous: &GpuClip, bounds: Rect, axes: [bool; 2]) -> Option<(Rect, [bool; 2])> {
    let mut merged = Bounds::from_rect(bounds);
    let prior = Bounds::from_rect(previous.bounds);
    let mut active = axes;
    for axis in 0..2 {
        if previous.meta[1] & (2 << axis) != 0 {
            if active[axis] {
                merged.min[axis] = merged.min[axis].max(prior.min[axis]);
                merged.max[axis] = merged.max[axis].min(prior.max[axis]);
            } else {
                merged.min[axis] = prior.min[axis];
                merged.max[axis] = prior.max[axis];
                active[axis] = true;
            }
        }
    }
    // Negative spans still carry coverage where opposing edges' AA fringes overlap.
    let rect = merged.as_rect();
    (rect.width.is_finite() && rect.height.is_finite()).then_some((rect, active))
}

fn finite_bounds(bounds: Bounds) -> bool {
    bounds.as_array().into_iter().all(f32::is_finite)
}

fn axis_aligned(matrix: Matrix) -> bool {
    let [x, y, ..] = matrix;
    affine_xy(matrix) && (x[1] == 0.0 && y[0] == 0.0 || x[0] == 0.0 && y[1] == 0.0)
}

fn clip_inverse_rows(mut matrix: Matrix, planar: bool) -> Option<[[f32; 4]; 3]> {
    if matrix == IDENTITY {
        return Some([IDENTITY[0], IDENTITY[1], IDENTITY[3]]);
    }
    if planar {
        let [x, y, offset] = Homography2d::from_mat4_z0(matrix).inverse()?.0;
        return Some(std::array::from_fn(|row| {
            [x[row], y[row], 0.0, offset[row]]
        }));
    }
    if matrix[2][0] == 0.0 && matrix[2][1] == 0.0 && matrix[2][3] == 0.0 {
        // A planar transform can collapse z and still have invertible clip coordinates.
        matrix[2][2] = 1.0;
    }
    if !matrix.into_iter().flatten().all(f32::is_finite) {
        return None;
    }
    let mut rows: [[f64; 8]; 4] = std::array::from_fn(|row| {
        std::array::from_fn(|column| {
            if column < 4 {
                f64::from(matrix[column][row])
            } else {
                f64::from(u8::from(column - 4 == row))
            }
        })
    });
    for column in 0..4 {
        let pivot =
            (column..4).max_by(|&a, &b| rows[a][column].abs().total_cmp(&rows[b][column].abs()))?;
        rows.swap(column, pivot);
        let divisor = rows[column][column];
        if divisor == 0.0 {
            return None;
        }
        rows[column].iter_mut().for_each(|value| *value /= divisor);
        let basis = rows[column];
        for (row, entries) in rows.iter_mut().enumerate() {
            if row != column {
                let factor = entries[column];
                for (value, term) in entries.iter_mut().zip(basis) {
                    *value -= factor * term;
                }
            }
        }
    }
    let inverse = [0, 1, 3].map(|row| std::array::from_fn(|col| rows[row][4 + col] as f32));
    inverse
        .into_iter()
        .flatten()
        .all(f32::is_finite)
        .then_some(inverse)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_render::{BorderWidths, ClipPolygon};

    #[test]
    fn affine_strips_with_the_same_local_axes_share_a_contour() {
        let mut tilted = IDENTITY;
        tilted[1][0] = 0.25;
        let mut geometry = Geometry::default();
        geometry.transforms.extend([IDENTITY, tilted]);
        let root = ClipState::new(Bounds::from_rect(Rect::new(0.0, 0.0, 64.0, 64.0)));
        let x = ClipBox::padding_box(
            Rect::new(8.0, 0.0, 32.0, 64.0),
            Corners::default(),
            BorderWidths::default(),
            [true, false],
        );
        let y = ClipBox::padding_box(
            Rect::new(0.0, 6.0, 64.0, 20.0),
            Corners::default(),
            BorderWidths::default(),
            [false, true],
        );
        let parent = geometry
            .clip_shape(root, x.resolve(None), tilted, Some(1), Some(1.0), 0)
            .unwrap();
        let child = geometry
            .clip_shape(parent, y.resolve(None), tilted, Some(1), Some(1.0), 0)
            .unwrap();
        let handle = geometry.materialize_clip(child.chain);
        assert_eq!(handle, 1);
        let folded = geometry.gpu_clips[0];
        assert_eq!(folded.bounds, Rect::new(8.0, 6.0, 32.0, 20.0));
        assert_eq!(folded.meta[0], CLIP_NONE);
        assert_eq!(folded.meta[1], AFFINE_BOX | PLANAR | 0b111);
        let handle = geometry.materialize_clip(parent.chain);
        assert_eq!(handle, 2);
        assert_eq!(geometry.gpu_clips[1].meta[1], AFFINE_BOX | PLANAR | 0b011);
    }

    #[test]
    fn clip_elision_requires_strict_containment_in_every_ancestor() {
        let mut geometry = Geometry::default();
        geometry.transforms.push(IDENTITY);
        let make = |x, y, width, height| Bounds::from_rect(Rect::new(x, y, width, height));
        let root = ClipState::new(make(0.0, 0.0, 128.0, 128.0));
        let rounded = ClipBox::new(Rect::new(8.0, 8.0, 64.0, 64.0), Corners::all(12.0));
        let parent = geometry
            .clip_shape(root, rounded.resolve(None), IDENTITY, Some(0), Some(1.0), 2)
            .unwrap();
        let sharp = ClipBox::rect(Rect::new(0.0, 22.0, 40.0, 64.0));
        let clip = geometry
            .clip_shape(parent, sharp.resolve(None), IDENTITY, Some(0), Some(1.0), 2)
            .unwrap();
        assert_eq!(clip.safe, make(21.0, 22.0, 19.0, 37.0));
        assert_eq!(
            geometry.materialize_clip_for_bounds(clip, make(22.0, 23.0, 16.0, 35.0)),
            CLIP_NONE
        );
        assert!(geometry.gpu_clips.is_empty());
        for bounds in [
            make(21.0, 25.0, 4.0, 4.0),
            make(28.0, 22.0, 4.0, 4.0),
            make(36.0, 25.0, 4.0, 4.0),
            make(28.0, 55.0, 4.0, 4.0),
        ] {
            assert_ne!(
                geometry.materialize_clip_for_bounds(clip, bounds),
                CLIP_NONE
            );
        }
        assert_eq!(geometry.gpu_clips.len(), 2);
    }

    #[test]
    fn w2a_polygon_payload_preserves_the_box_and_clip_handle_abi() {
        let polygon = ClipPolygon::new(&[
            [6.0, 4.0],
            [10.0, 4.0],
            [12.0, 6.0],
            [12.0, 10.0],
            [10.0, 12.0],
            [6.0, 12.0],
            [4.0, 10.0],
            [4.0, 6.0],
        ])
        .unwrap();
        let mut geometry = Geometry::default();
        geometry.transforms.push(IDENTITY);
        let root = ClipState::new(Bounds::from_rect(Rect::new(0.0, 0.0, 32.0, 32.0)));
        let box_contour =
            ClipBox::new(Rect::new(0.0, 0.0, 24.0, 24.0), Corners::all(3.0)).resolve(None);
        let parent = geometry
            .clip_shape(root, box_contour, IDENTITY, Some(0), Some(2.0), u32::MAX)
            .unwrap();
        let child = geometry
            .clip_shape(
                parent,
                polygon.contour(),
                IDENTITY,
                Some(0),
                Some(2.0),
                u32::MAX,
            )
            .unwrap();
        assert!(geometry.gpu_clips.is_empty());
        assert_eq!(child.rect.as_array(), [3.5, 3.5, 12.5, 12.5]);

        let box_handle = geometry.materialize_clip(parent.chain);
        let polygon_handle = geometry.materialize_clip(child.chain);
        assert_eq!(geometry.materialize_clip(child.chain), polygon_handle);
        assert_eq!(geometry.gpu_clips.len(), 3);
        assert_eq!(size_of::<GpuClip>(), 112);
        assert_eq!(box_handle, 1);
        let gpu = geometry.gpu_clips[(polygon_handle - 1) as usize];
        assert_eq!(gpu.meta[0], box_handle);
        assert_eq!(gpu.meta[1] & (POLYGON | PLANAR), POLYGON | PLANAR);
        assert_eq!(gpu.meta[3], 8);
        let data = &geometry.gpu_clips[(gpu.meta[2] - 1) as usize];
        let data: &[f32] = bytemuck::cast_slice(std::slice::from_ref(data));
        assert_eq!(&data[..24], polygon.planes().as_flattened());
    }

    #[test]
    fn w2a_screen_contours_use_the_ancestor_plane_not_the_descendant_z() {
        let matrix = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 0.8, 0.6, 0.0],
            [0.0, -0.6, 0.8, 0.0],
            [10.0, 12.0, 4.0, 1.0],
        ];
        let bounds = Rect::new(0.0, 3.0, 20.0, 10.0);
        let box_clip = ClipBox::new(bounds, Corners::all(1.0)).resolve(None);
        let polygon = ClipPolygon::new(&[[0.0, 3.0], [20.0, 3.0], [10.0, 13.0]]).unwrap();
        let mut geometry = Geometry::default();
        geometry.transforms.extend([IDENTITY, matrix]);
        let root = ClipState::new(Bounds::from_rect(Rect::new(0.0, 0.0, 64.0, 64.0)));
        let position = [20.0, 14.0, 18.0, 1.0];
        let surface = [position[0], position[1]];
        let expected = Homography2d::from_mat4_z0(matrix)
            .unproject(surface)
            .unwrap();
        let point = |rows: [[f32; 4]; 3]| {
            let [x, y, w] = rows.map(|row| {
                row.into_iter()
                    .zip(position)
                    .map(|(lhs, rhs)| lhs * rhs)
                    .sum::<f32>()
            });
            [x / w, y / w]
        };
        let in_world = point(clip_inverse_rows(matrix, false).unwrap());
        for contour in [box_clip, polygon.contour()] {
            let clip = geometry
                .clip_shape(root, contour, matrix, Some(1), Some(1.0), u32::MAX)
                .unwrap();
            let rows = geometry.clip_records[(clip.chain - 1) as usize].gpu.inverse;
            assert!(rows.iter().all(|row| row[2] == 0.0));
            let local = point(rows);
            assert!((local[0] - expected[0]).abs() < 1e-5 && (local[1] - expected[1]).abs() < 1e-5);
            assert!(!contour.contains(local));
            assert!(contour.contains(in_world));
        }
    }

    #[test]
    fn simple_clip_classification_allows_rect_and_rounded_chains_only() {
        let mut geometry = Geometry::default();
        geometry.transforms.push(IDENTITY);
        let root = ClipState::new(Bounds::from_rect(Rect::new(0.0, 0.0, 128.0, 128.0)));

        assert!(clip_is_rect(CLIP_NONE, &geometry.gpu_clips));
        assert!(clip_chain_is_simple(CLIP_NONE, &geometry.gpu_clips));

        let rect = geometry
            .clip_shape(
                root,
                ClipBox::rect(Rect::new(8.0, 8.0, 96.0, 96.0)).resolve(None),
                IDENTITY,
                Some(0),
                Some(1.0),
                8,
            )
            .unwrap();
        let rect_handle = geometry.materialize_clip(rect.chain);
        assert!(clip_is_rect(rect_handle, &geometry.gpu_clips));
        assert!(clip_chain_is_simple(rect_handle, &geometry.gpu_clips));

        let rounded = geometry
            .clip_shape(
                rect,
                ClipBox::new(Rect::new(12.0, 12.0, 80.0, 80.0), Corners::all(8.0)).resolve(None),
                IDENTITY,
                Some(0),
                Some(1.0),
                8,
            )
            .unwrap();
        let rounded_handle = geometry.materialize_clip(rounded.chain);
        assert!(!clip_is_rect(rounded_handle, &geometry.gpu_clips));
        assert!(clip_chain_is_simple(rounded_handle, &geometry.gpu_clips));

        let nested_rounded = geometry
            .clip_shape(
                rounded,
                ClipBox::new(Rect::new(16.0, 16.0, 64.0, 64.0), Corners::all(4.0)).resolve(None),
                IDENTITY,
                Some(0),
                Some(1.0),
                8,
            )
            .unwrap();
        let nested_handle = geometry.materialize_clip(nested_rounded.chain);
        assert!(clip_chain_is_simple(nested_handle, &geometry.gpu_clips));

        let elliptical = geometry
            .clip_shape(
                root,
                ClipBox::padding_box(
                    Rect::new(8.0, 8.0, 80.0, 80.0),
                    Corners::all(12.0),
                    BorderWidths([2.0, 6.0, 2.0, 6.0]),
                    [true, true],
                )
                .resolve(None),
                IDENTITY,
                Some(0),
                Some(1.0),
                8,
            )
            .unwrap();
        let elliptical_handle = geometry.materialize_clip(elliptical.chain);
        assert!(!clip_chain_is_simple(
            elliptical_handle,
            &geometry.gpu_clips
        ));

        let polygon = ClipPolygon::new(&[[10.0, 10.0], [70.0, 10.0], [40.0, 70.0]]).unwrap();
        let poly = geometry
            .clip_shape(rounded, polygon.contour(), IDENTITY, Some(0), Some(1.0), 8)
            .unwrap();
        let poly_handle = geometry.materialize_clip(poly.chain);
        assert!(!clip_chain_is_simple(poly_handle, &geometry.gpu_clips));

        let mut rotated = IDENTITY;
        rotated[0][0] = 0.8;
        rotated[0][1] = 0.6;
        rotated[1][0] = -0.6;
        rotated[1][1] = 0.8;
        geometry.transforms.push(rotated);
        let affine = geometry
            .clip_shape(
                root,
                ClipBox::rect(Rect::new(8.0, 8.0, 48.0, 48.0)).resolve(None),
                rotated,
                Some(1),
                Some(1.0),
                8,
            )
            .unwrap();
        let affine_handle = geometry.materialize_clip(affine.chain);
        assert!(!clip_chain_is_simple(affine_handle, &geometry.gpu_clips));

        // Subnormal positive radii can flush to zero on FTZ GPUs; route them to full clip shading.
        let subnormal = geometry
            .clip_shape(
                root,
                ClipBox::new(
                    Rect::new(12.0, 12.0, 80.0, 80.0),
                    Corners::all(f32::from_bits(1)),
                )
                .resolve(None),
                IDENTITY,
                Some(0),
                Some(1.0),
                8,
            )
            .unwrap();
        let subnormal_handle = geometry.materialize_clip(subnormal.chain);
        assert!(!geometry.gpu_clips[subnormal_handle as usize - 1].is_simple_clip());
        assert!(!clip_chain_is_simple(subnormal_handle, &geometry.gpu_clips));
    }
}
