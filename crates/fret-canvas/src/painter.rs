//! Vector recording in surface-local logical pixels, with positive Y down.

use crate::geometry::Point;
use fret_render::{Color, Icon};
use std::sync::{Mutex, PoisonError};

mod commands;
mod emit;
mod geometry;
mod path_cache;
mod stroke;

pub use commands::{CanvasCmd, Stroke};
pub use emit::visit_clipped_cubic;
use emit::write_contour;
use path_cache::StrokeScratch;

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

const RECYCLED_POLYLINE_BYTES: usize = 128 * 1024;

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
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_render::DrawList;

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
        assert_eq!(mask.data()[2 * 32 + 16], 255);
        assert_eq!(icon.paths().len(), 1);
        assert_eq!(icon.paths()[0].data().matches('M').count(), 1);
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
        assert_eq!(mask.placement().width, 528);
        let middle = &mask.data()[2 * 528..3 * 528];
        assert_eq!(middle[16], 255, "coverage at x = 16.5");
        assert!(middle.iter().all(|&coverage| coverage == 255));
    }
}
