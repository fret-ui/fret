use crate::Rect;

use super::{RasterContent, RasterImage, fit_image};

/// Glyph distance encoded on either side of the contour, in texels.
pub const GLYPH_DISTANCE_SPREAD: u32 = 6;
const FAR: f64 = 1e12;

/// Reusable scratch for converting an outline coverage tile to a signed distance field.
#[derive(Debug, Default)]
pub struct GlyphDistanceField {
    inside: Vec<f64>,
    outside: Vec<f64>,
    line: Vec<f64>,
    sites: Vec<usize>,
    edges: Vec<f64>,
}

impl GlyphDistanceField {
    /// Fits a coverage mask and includes the distance padding in its pen-relative bounds.
    /// Returns `None` for invalid masks or extents too small for the padding.
    pub fn encode(
        &mut self,
        image: &mut RasterImage,
        bounds: Rect,
        extent: u32,
        multi_channel: bool,
    ) -> Option<Rect> {
        self.encode_with_spread(image, bounds, extent, multi_channel, GLYPH_DISTANCE_SPREAD)
    }

    pub(super) fn encode_with_spread(
        &mut self,
        image: &mut RasterImage,
        bounds: Rect,
        extent: u32,
        multi_channel: bool,
        spread: u32,
    ) -> Option<Rect> {
        let usable = extent.checked_sub(2 * spread)?;
        let width = image.placement.width as usize;
        let height = image.placement.height as usize;
        if usable == 0
            || width == 0
            || height == 0
            || image.content != RasterContent::Mask
            || width.checked_mul(height) != Some(image.data.len())
        {
            return None;
        }
        fit_image(image, usable);
        let pad_x = spread as f32 * bounds.width / image.placement.width as f32;
        let pad_y = spread as f32 * bounds.height / image.placement.height as f32;
        self.encode_pixels(image, multi_channel, spread);
        Some(Rect::new(
            bounds.x - pad_x,
            bounds.y - pad_y,
            bounds.width + 2.0 * pad_x,
            bounds.height + 2.0 * pad_y,
        ))
    }

    fn encode_pixels(&mut self, image: &mut RasterImage, multi_channel: bool, spread: u32) {
        let padding = spread as usize;
        let old_width = image.placement.width as usize;
        let old_height = image.placement.height as usize;
        let width = old_width + 2 * padding;
        let height = old_height + 2 * padding;
        let area = width * height;
        self.inside.resize(area, FAR);
        self.inside.fill(FAR);
        self.outside.resize(area, 0.0);
        self.outside.fill(0.0);
        for (row, alpha) in image.data.chunks_exact(old_width).enumerate() {
            let offset = (row + padding) * width + padding;
            for (column, &alpha) in alpha.iter().enumerate() {
                let pixel = offset + column;
                let edge = f64::from(alpha) / 255.0 - 0.5;
                self.inside[pixel] = if alpha == 0 {
                    FAR
                } else {
                    edge.min(0.0).powi(2)
                };
                self.outside[pixel] = if alpha == 255 {
                    FAR
                } else {
                    edge.max(0.0).powi(2)
                };
            }
        }
        let span = width.max(height);
        self.line.resize(span, 0.0);
        self.sites.resize(span, 0);
        self.edges.resize(span + 1, 0.0);
        for field in [&mut self.inside, &mut self.outside] {
            for column in 0..width {
                self.line[..height]
                    .iter_mut()
                    .zip(field[column..].iter().step_by(width))
                    .for_each(|(value, sample)| *value = *sample);
                transform(
                    &self.line[..height],
                    &mut self.sites,
                    &mut self.edges,
                    field[column..].iter_mut().step_by(width),
                );
            }
            for row in field.chunks_exact_mut(width) {
                self.line[..width].copy_from_slice(row);
                transform(
                    &self.line[..width],
                    &mut self.sites,
                    &mut self.edges,
                    row.iter_mut(),
                );
            }
        }
        // Replicate EDT into every MTSDF channel so both median RGB and alpha reconstruct it.
        let channels = if multi_channel { 4 } else { 1 };
        image.data.resize(area * channels, 0);
        for ((pixel, inside), outside) in image
            .data
            .chunks_exact_mut(channels)
            .zip(&self.inside)
            .zip(&self.outside)
        {
            let signed = outside.sqrt() - inside.sqrt();
            pixel.fill((128.0 + signed * (127.0 / f64::from(spread))).round() as u8);
        }
        if multi_channel {
            image.content = RasterContent::Color;
        }
        image.placement.width = width as u32;
        image.placement.height = height as u32;
    }
}

/// Squared Euclidean distance via the lower envelope of sample parabolas.
/// Algorithm from Felzenszwalb and Huttenlocher, *Distance Transforms of Sampled Functions*.
fn transform<'a>(
    line: &[f64],
    sites: &mut [usize],
    edges: &mut [f64],
    output: impl Iterator<Item = &'a mut f64>,
) {
    let mut last = 0;
    sites[0] = 0;
    edges[0] = f64::NEG_INFINITY;
    edges[1] = f64::INFINITY;
    for index in 1..line.len() {
        let intersect = |prior: usize| {
            let delta = (index - prior) as f64;
            (line[index] - line[prior]) / (2.0 * delta) + (index + prior) as f64 * 0.5
        };
        let mut edge = intersect(sites[last]);
        while edge <= edges[last] {
            last -= 1;
            edge = intersect(sites[last]);
        }
        last += 1;
        sites[last] = index;
        edges[last] = edge;
        edges[last + 1] = f64::INFINITY;
    }
    let mut site = 0;
    for (index, result) in output.enumerate() {
        while edges[site + 1] < index as f64 {
            site += 1;
        }
        let source = sites[site];
        *result = (source.abs_diff(index) as f64).powi(2) + line[source];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_fallback_copies_the_single_channel_field_byte_for_byte() {
        let coverage = || RasterImage {
            placement: crate::raster::RasterPlacement {
                width: 3,
                height: 2,
                ..Default::default()
            },
            data: vec![0, 128, 255, 0, 255, 255],
            ..RasterImage::new()
        };
        let mut sdf = coverage();
        let mut rgba = coverage();
        let mut field = GlyphDistanceField::default();
        field.encode_pixels(&mut sdf, false, GLYPH_DISTANCE_SPREAD);
        field.encode_pixels(&mut rgba, true, GLYPH_DISTANCE_SPREAD);
        assert_eq!(sdf.placement, rgba.placement);
        assert_eq!(rgba.content, RasterContent::Color);
        assert_eq!(rgba.data.as_chunks::<4>().0.len(), sdf.data.len());
        for (pixel, &distance) in rgba.data.as_chunks::<4>().0.iter().zip(&sdf.data) {
            assert_eq!(*pixel, [distance; 4]);
        }
    }

    #[test]
    fn envelope_matches_brute_force_for_fractional_and_empty_seeds() {
        for line in [[FAR, 0.16, FAR, FAR, 0.0, 0.01], [FAR; 6]] {
            let mut output = [0.0; 6];
            transform(&line, &mut [0; 6], &mut [0.0; 7], output.iter_mut());
            for (index, actual) in output.into_iter().enumerate() {
                let expected = line
                    .iter()
                    .enumerate()
                    .map(|(source, value)| value + (source.abs_diff(index) as f64).powi(2))
                    .fold(f64::INFINITY, f64::min);
                assert_eq!(actual, expected);
            }
        }
    }
}
