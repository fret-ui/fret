use zeno::{Cap, Command, Fill, Join, Mask, Point, Scratch, Stroke, Style, Transform};

use crate::{Icon, IconStyle, Rect, StrokeLineCap, StrokeLineJoin, StrokeScaleMode};

use super::{RasterImage, RasterPlacement, svg};

/// Raster dimensions for a fitted view box and its stroke overhang.
#[derive(Debug, Clone, Copy)]
pub struct IconRasterSize {
    pixels: [u32; 2],
    padding: [u32; 2],
    logical_scale: f32,
}

impl IconRasterSize {
    /// Chooses texel extents for the fitted, optionally snapped view box.
    /// `usable` limits the extent including stroke padding.
    pub fn new(icon: &Icon, bounds: Rect, density: [f32; 2], usable: u32) -> Option<Self> {
        if icon.paths().is_empty()
            || bounds.width <= 0.0
            || bounds.height <= 0.0
            || ![bounds.x, bounds.y, bounds.width, bounds.height]
                .into_iter()
                .all(f32::is_finite)
            || !density.into_iter().all(|v| v.is_finite() && v > 0.0)
        {
            return None;
        }
        let usable = usable.min(super::MAX_MASK_EXTENT);
        let Rect { width, height, .. } = icon.view_box();
        let vb_outset = f64::from(icon.view_box_stroke_outset());
        let logical_outset = f64::from(icon.logical_stroke_outset());
        let has_outset = vb_outset > 0.0 || logical_outset > 0.0;
        let requested = [
            f64::from(bounds.width) * f64::from(density[0]),
            f64::from(bounds.height) * f64::from(density[1]),
        ]
        .map(|span| span.round().max(1.0));
        let density_geom = (f64::from(density[0]) * f64::from(density[1])).sqrt();
        let vb_margins = [width, height].map(|span| vb_outset / f64::from(span));
        let margins =
            [0, 1].map(|i| vb_margins[i].max(logical_outset * density_geom / requested[i]));
        // Reserve rounding room and one transparent texel beyond the stroke on each edge.
        let drawable = f64::from(usable.checked_sub(if has_outset { 4 } else { 0 })?);
        let scale = (0..2)
            .map(|i| drawable / (requested[i] * (1.0 + 2.0 * margins[i])))
            .fold(1.0_f64, f64::min);
        let pixels = requested.map(|span| ((span * scale).floor() as u32).max(1));
        let logical_scale = density_geom * scale;
        let padding = if has_outset {
            let padding = |i: usize| {
                let vb_pad = f64::from(pixels[i]) * vb_margins[i];
                let logical_pad = logical_outset * logical_scale;
                (vb_pad.max(logical_pad).ceil() as u32).checked_add(1)
            };
            [padding(0)?, padding(1)?]
        } else {
            [0; 2]
        };
        (0..2)
            .all(|i| u64::from(pixels[i]) + 2 * u64::from(padding[i]) <= u64::from(usable))
            .then_some(Self {
                pixels,
                padding,
                logical_scale: logical_scale as f32,
            })
    }

    /// The unpadded view-box dimensions in texels. Together with the icon ID,
    /// these identify a mask and its stroke padding.
    pub fn pixels(self) -> [u32; 2] {
        self.pixels
    }

    /// Expands the fitted view box to the bounds of the complete padded mask.
    pub fn paint_bounds(self, bounds: Rect) -> Rect {
        let pad_x = bounds.width * (self.padding[0] as f32 / self.pixels[0] as f32);
        let pad_y = bounds.height * (self.padding[1] as f32 / self.pixels[1] as f32);
        Rect::new(
            bounds.x - pad_x,
            bounds.y - pad_y,
            bounds.width + 2.0 * pad_x,
            bounds.height + 2.0 * pad_y,
        )
    }
}

/// Reusable scratch for producing a linear R8 mask from SVG path data.
#[derive(Default)]
pub struct IconRasterizer {
    scratch: Scratch,
    commands: Vec<Command>,
    layer: Vec<u8>,
}

impl std::fmt::Debug for IconRasterizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IconRasterizer").finish_non_exhaustive()
    }
}

impl IconRasterizer {
    /// Writes the mask into reusable image storage and reports whether it contains ink.
    pub fn render(&mut self, icon: &Icon, size: IconRasterSize, image: &mut RasterImage) -> bool {
        let view_box = icon.view_box();
        let origin = Transform::translation(-view_box.x, -view_box.y);
        let scale = [
            size.pixels[0] as f32 / view_box.width,
            size.pixels[1] as f32 / view_box.height,
        ];
        if !scale
            .into_iter()
            .all(|scale| scale.is_finite() && scale > 0.0)
        {
            return false;
        }
        let transform = Some(Transform::scale(scale[0], scale[1]));
        // Bound the coordinates fed to Zeno's signed 24.8 rasterizer.
        let limit = scale.map(|scale| 4096.0 / scale);
        let [pad_x, pad_y] = size.padding;
        let width = size.pixels[0] + 2 * pad_x;
        let height = size.pixels[1] + 2 * pad_y;
        let stride = width as usize;
        let len = stride * height as usize;
        let gutter = u32::from(pad_x > 0);
        image.clear();
        image.data.resize(len, 0);
        image.placement = RasterPlacement {
            width,
            height,
            ..Default::default()
        };
        let mut painted = false;
        for path in icon.paths() {
            let style = match path.style {
                IconStyle::Fill => Style::Fill(Fill::NonZero),
                IconStyle::EvenOddFill => Style::Fill(Fill::EvenOdd),
                IconStyle::Stroke { width } if width.is_finite() && width > 0.0 => {
                    let cap = match path.line_cap {
                        StrokeLineCap::Butt => Cap::Butt,
                        StrokeLineCap::Round => Cap::Round,
                        StrokeLineCap::Square => Cap::Square,
                    };
                    let (stroke_width, scale_stroke) = match path.stroke_scale_mode {
                        StrokeScaleMode::ViewBox => (width, true),
                        StrokeScaleMode::NonScaling => (width * size.logical_scale, false),
                    };
                    if !stroke_width.is_finite() || stroke_width <= 0.0 {
                        continue;
                    }
                    Style::Stroke(Stroke {
                        width: stroke_width,
                        join: match path.line_join {
                            StrokeLineJoin::Miter => Join::Miter,
                            StrokeLineJoin::Round => Join::Round,
                            StrokeLineJoin::Bevel => Join::Bevel,
                        },
                        miter_limit: StrokeLineJoin::MITER_LIMIT,
                        start_cap: cap,
                        end_cap: cap,
                        scale: scale_stroke,
                        ..Stroke::default()
                    })
                }
                IconStyle::Stroke { .. } => continue,
            };
            if svg::parse(&path.data, &mut self.commands).is_none() || self.commands.is_empty() {
                continue;
            }
            for command in &mut self.commands {
                *command = command.transform(&origin);
            }
            let outset = match path.stroke_scale_mode {
                StrokeScaleMode::ViewBox => [path.stroke_outset(); 2],
                StrokeScaleMode::NonScaling => {
                    let phys_outset = path.stroke_outset() * size.logical_scale;
                    [phys_outset / scale[0], phys_outset / scale[1]]
                }
            };
            let limit = [limit[0] - outset[0], limit[1] - outset[1]];
            if !self
                .commands
                .iter()
                .all(|&command| command_in_range(command, limit))
            {
                continue;
            }
            let target = if painted {
                self.layer.clear();
                self.layer.resize(len, 0);
                &mut self.layer
            } else {
                &mut image.data
            };
            let [inset_x, inset_y] = if style.is_stroke() {
                [gutter; 2]
            } else {
                size.padding
            };
            let start = inset_y as usize * stride + inset_x as usize;
            Mask::with_scratch(self.commands.as_slice(), &mut self.scratch)
                .style(style)
                .transform(transform)
                .offset([(pad_x - inset_x) as f32, (pad_y - inset_y) as f32])
                .size(width - 2 * inset_x, height - 2 * inset_y)
                .render_into(&mut target[start..], Some(stride));
            if painted {
                for (dst, &src) in image.data.iter_mut().zip(&self.layer) {
                    let remaining = u16::from(*dst) * u16::from(255 - src);
                    *dst = src + ((remaining + 127) / 255) as u8;
                }
            }
            painted = true;
        }
        if painted && icon.is_mirrored_horizontal() {
            for row in image.data.chunks_exact_mut(stride) {
                row.reverse();
            }
        }
        painted && image.data.iter().any(|&alpha| alpha != 0)
    }
}

fn command_in_range(command: Command, [x, y]: [f32; 2]) -> bool {
    let point = |p: Point| p.x.abs() <= x && p.y.abs() <= y;
    match command {
        Command::MoveTo(p) | Command::LineTo(p) => point(p),
        Command::QuadTo(a, b) => point(a) && point(b),
        Command::CurveTo(a, b, c) => point(a) && point(b) && point(c),
        Command::Close => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IconPath;

    #[test]
    fn stroke_caps_and_joins_keep_their_coverage_inside_transparent_padding() {
        let view_box = Rect::new(8.0, 16.0, 24.0, 12.0);
        let mut raster = IconRasterizer::default();
        let mut image = RasterImage::default();
        let mut render = |data, cap, join, [x, y]: [i32; 2]| {
            let icon =
                Icon::new([IconPath::new(data, IconStyle::Stroke { width: 8.0 })
                    .with_stroke_style(cap, join)])
                .with_view_box(view_box);
            let size = IconRasterSize::new(&icon, view_box, [1.0; 2], 128).unwrap();
            assert!(raster.render(&icon, size, &mut image));
            let stride = image.placement.width as usize;
            let rows = image.data.chunks_exact(stride);
            assert!(rows.clone().all(|row| row[0] == 0 && row[stride - 1] == 0));
            assert!(rows.clone().next().unwrap().iter().all(|&alpha| alpha == 0));
            assert!(rows.last().unwrap().iter().all(|&alpha| alpha == 0));
            let [pad_x, pad_y] = size.padding.map(|pad| pad as i32);
            image.data[(y + pad_y) as usize * stride + (x + pad_x) as usize]
        };
        let line = "M8 20H32";
        assert_eq!(
            render(line, StrokeLineCap::Butt, StrokeLineJoin::Round, [-1, 4]),
            0
        );
        assert_eq!(
            render(line, StrokeLineCap::Square, StrokeLineJoin::Round, [-1, 4]),
            255
        );
        let cusp = "M8 20L16 16L24 20";
        assert_eq!(
            render(cusp, StrokeLineCap::Butt, StrokeLineJoin::Bevel, [8, -5]),
            0
        );
        assert!(render(cusp, StrokeLineCap::Butt, StrokeLineJoin::Miter, [8, -5]) > 0);
    }

    #[test]
    fn non_scaling_stroke_keeps_constant_logical_thickness_across_bounds_and_aspect_ratios() {
        let mut raster = IconRasterizer::default();
        let mut image = RasterImage::default();
        let horizontal = Icon::new([IconPath::new("M2 12H22", IconStyle::Stroke { width: 2.0 })
            .with_stroke_style(StrokeLineCap::Butt, StrokeLineJoin::Round)
            .with_stroke_scale_mode(StrokeScaleMode::NonScaling)]);

        // Measure vertical ink thickness (in physical pixels) at the horizontal midpoint.
        let mut measure_thickness = |bounds: Rect, density: [f32; 2]| -> f32 {
            let size = IconRasterSize::new(&horizontal, bounds, density, 256).unwrap();
            assert!(raster.render(&horizontal, size, &mut image));
            let stride = image.placement.width as usize;
            let height = image.placement.height as usize;
            // Transparent 1px gutter must remain intact on all edges.
            let rows = image.data.chunks_exact(stride);
            assert!(rows.clone().all(|row| row[0] == 0 && row[stride - 1] == 0));
            assert!(rows.clone().next().unwrap().iter().all(|&a| a == 0));
            assert!(rows.last().unwrap().iter().all(|&a| a == 0));
            let mid_x = stride / 2;
            (0..height)
                .map(|y| f32::from(image.data[y * stride + mid_x]) / 255.0)
                .sum()
        };

        // At 1x density, 12x12, 24x24, and 48x48 bounds must all produce a 2px stroke.
        for extent in [12.0, 24.0, 48.0] {
            let thickness = measure_thickness(Rect::new(0.0, 0.0, extent, extent), [1.0, 1.0]);
            assert!(
                (thickness - 2.0).abs() <= 0.15,
                "expected ~2.0px stroke at {extent}x{extent} @1x, got {thickness}"
            );
        }
        // At 2x density, 12x12 and 48x48 bounds must produce a 4px physical (= 2dp logical) stroke.
        for extent in [12.0, 48.0] {
            let thickness = measure_thickness(Rect::new(0.0, 0.0, extent, extent), [2.0, 2.0]);
            assert!(
                (thickness - 4.0).abs() <= 0.2,
                "expected ~4.0px stroke at {extent}x{extent} @2x, got {thickness}"
            );
        }
        // Non-uniform aspect ratio (300x100 plot rendered at 150x50 or stretched 120x30) keeps 2px stroke.
        let wide_icon = Icon::new([
            IconPath::new("M10 50H290", IconStyle::Stroke { width: 2.0 })
                .with_stroke_style(StrokeLineCap::Butt, StrokeLineJoin::Round)
                .with_stroke_scale_mode(StrokeScaleMode::NonScaling),
        ])
        .with_view_box(Rect::new(0.0, 0.0, 300.0, 100.0));
        for bounds in [
            Rect::new(0.0, 0.0, 150.0, 50.0),
            Rect::new(0.0, 0.0, 120.0, 30.0),
        ] {
            let size = IconRasterSize::new(&wide_icon, bounds, [1.0, 1.0], 256).unwrap();
            assert!(raster.render(&wide_icon, size, &mut image));
            let stride = image.placement.width as usize;
            let height = image.placement.height as usize;
            let mid_x = stride / 2;
            let thickness: f32 = (0..height)
                .map(|y| f32::from(image.data[y * stride + mid_x]) / 255.0)
                .sum();
            assert!(
                (thickness - 2.0).abs() <= 0.15,
                "expected ~2.0px stroke for wide bounds {bounds:?}, got {thickness}"
            );
        }
    }

    #[test]
    fn mirrored_horizontal_reflects_filled_and_stroked_masks_across_view_box() {
        let view_box = Rect::new(8.0, 16.0, 24.0, 12.0);
        let mut raster = IconRasterizer::default();
        let mut normal_img = RasterImage::default();
        let mut mirrored_img = RasterImage::default();
        for path in [
            IconPath::new("M10 18H18V26H10Z", IconStyle::Fill),
            IconPath::new("M10 18H16V24", IconStyle::Stroke { width: 2.0 }),
        ] {
            let icon = Icon::new([path]).with_view_box(view_box);
            let mirrored = icon.mirrored_horizontal();
            let size = IconRasterSize::new(&icon, view_box, [1.0; 2], 128).unwrap();
            assert!(raster.render(&icon, size, &mut normal_img));
            assert!(raster.render(&mirrored, size, &mut mirrored_img));
            assert_eq!(normal_img.placement, mirrored_img.placement);
            let width = normal_img.placement.width as usize;
            let height = normal_img.placement.height as usize;
            assert_ne!(normal_img.data, mirrored_img.data);
            for y in 0..height {
                for x in 0..width {
                    let lhs = normal_img.data[y * width + x];
                    let rhs = mirrored_img.data[y * width + (width - 1 - x)];
                    assert_eq!(
                        lhs, rhs,
                        "mismatch at ({x}, {y}): normal={lhs}, mirrored={rhs}"
                    );
                }
            }
        }
    }
}
