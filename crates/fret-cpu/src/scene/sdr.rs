#![cfg_attr(target_arch = "wasm32", allow(dead_code))]

use super::*;
#[cfg(not(target_arch = "wasm32"))]
use fret_render::{GradientColorSpace, GradientView, IndexedGradientInterpolation};

#[cfg(target_arch = "wasm32")]
#[derive(Clone, Copy)]
pub(super) struct Range;

#[cfg(target_arch = "wasm32")]
#[derive(Default, Debug)]
pub(super) struct Overdraw;

#[cfg(target_arch = "wasm32")]
impl Overdraw {
    pub fn reset(&mut self, _setup: &Setup<'_>) -> Result<(), CpuRenderError> {
        Ok(())
    }
    pub fn exclude(&mut self, _bounds: PixelRect) {}
    pub fn classify(&self, _setup: &Setup<'_>, _cmd: &DrawCmd) -> Range {
        Range
    }
    pub fn check_blur(
        &mut self,
        _output: PixelRect,
        _sample: PixelRect,
        _saturation: f32,
        _independent: bool,
    ) {
    }
    pub fn include(&mut self, _b: PixelRect, _range: Range) {}
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use super::*;

    fn unit_range(x: f32) -> bool {
        (0.0..=1.0).contains(&x)
    }
    fn color(c: Color) -> bool {
        c.to_array().into_iter().all(unit_range)
    }
    fn premultiplied([r, g, b, a]: [f32; 4]) -> bool {
        unit_range(a) && [r, g, b].into_iter().all(|v| (0.0..=a).contains(&v))
    }
    fn gradient(g: GradientView<'_>) -> bool {
        // Perceptual interpolation can leave the RGB gamut between valid stops.
        matches!(
            g.color_space(),
            GradientColorSpace::Linear | GradientColorSpace::Srgb
        ) && g.stops().iter().all(|s| color(s.color))
    }

    // Classify original commands, including those culled by damage. Otherwise an
    // off-tile HDR draw could change the precision of untouched SDR content.
    fn eligible(setup: &Setup<'_>, cmd: &DrawCmd) -> bool {
        let list = setup.list;
        match *cmd {
            DrawCmd::PushLayer { .. } | DrawCmd::CustomMaterial { .. } => false,
            DrawCmd::SdfQuad {
                fill,
                paint,
                opacity,
                ..
            } => {
                if !color(fill) || !unit_range(opacity) {
                    return false;
                }
                if paint.is_none() {
                    return true;
                }
                let Some(p) = list.resolve_cmd(cmd) else {
                    return false;
                };
                color(p.quad.border_color)
                    && p.decoration.is_none_or(|d| {
                        color(d.ring_color)
                            && d.shadows.iter().all(|s| color(s.color()))
                            && d.border_colors
                                .is_none_or(|c| c.to_array().into_iter().all(color))
                            && d.gradient.is_none_or(gradient)
                            && d.border_gradient.is_none_or(gradient)
                    })
                    && p.gradient.is_none_or(|(_, g)| {
                        matches!(
                            g.interpolation(),
                            Some(
                                IndexedGradientInterpolation::Linear
                                    | IndexedGradientInterpolation::Srgb
                            )
                        ) && g.stop_colors.iter().copied().all(premultiplied)
                    })
            }
            DrawCmd::Sprite { tint, .. } | DrawCmd::ExternalTexture { tint, .. } => {
                color(tint)
                    && list.resolve_cmd(cmd).is_some_and(|p| {
                        p.background.is_none_or(|(img, row)| {
                            unit_range(img.opacity()) && premultiplied(row.tint_rgba)
                        })
                    })
            }
            DrawCmd::GlyphRun {
                color: ink,
                gradient: id,
                source,
                ..
            } => {
                color(ink)
                    && id.is_none_or(|id| list.glyph_gradient(id).is_some_and(|(g, _)| gradient(g)))
                    && list
                        .glyph_modulations(source)
                        .is_none_or(|m| m.iter().all(|v| v.color_scale.into_iter().all(unit_range)))
            }
            DrawCmd::BackdropBlur {
                opacity,
                saturation,
                ..
            } => {
                unit_range(opacity)
                    && saturation.is_finite()
                    && match setup.backdrop {
                        BackdropPolicy::Blur => true,
                        BackdropPolicy::TintedFallback { tint } => color(tint),
                    }
            }
            _ => true,
        }
    }

    fn base(setup: &Setup<'_>) -> bool {
        !setup.world && color(setup.clear)
    }

    // Oversaturation is linear, so convex mixtures of safe colors are safe too.
    // Allow a margin for IGN and UNORM rounding, and require independent kernels
    // so the saturation matrix is never applied twice. Unknown texels use float.
    const MAX_BOOST: f32 = 1.5;
    fn saturation_safe(setup: &Setup<'_>, cmd: &DrawCmd) -> bool {
        let safe = |c: Color| {
            if c.a == 0.0 || (c.r == c.g && c.g == c.b) {
                return true;
            }
            let [r, g, b, _] = crate::pixel::saturate(c.to_array(), MAX_BOOST);
            [r, g, b].into_iter().all(|v| (0.004..=0.996).contains(&v))
        };
        safe(setup.clear)
            && match *cmd {
                DrawCmd::SdfQuad { fill, .. } => {
                    safe(fill)
                        && setup.list.resolve_cmd(cmd).is_some_and(|p| {
                            safe(p.quad.border_color)
                                && p.gradient.is_none()
                                && p.decoration.is_none_or(|d| {
                                    d.gradient.is_none()
                                        && d.border_gradient.is_none()
                                        && safe(d.ring_color)
                                        && d.shadows.iter().all(|s| safe(s.color()))
                                        && d.border_colors
                                            .is_none_or(|c| c.to_array().into_iter().all(safe))
                                })
                        })
                }
                DrawCmd::GlyphRun { .. }
                | DrawCmd::Sprite { .. }
                | DrawCmd::ExternalTexture { .. } => false,
                _ => true,
            }
    }

    #[derive(Clone, Copy)]
    pub(in crate::scene) enum Range {
        Float,
        Sdr,
        Boostable,
    }

    // Repeated faint overlays can accumulate rounding error at the dark end
    // of the transfer curve (about 20 UNORM16 steps per sRGB code). Use a
    // conservative grid to keep deep stacks on the float path, without
    // penalizing long lists of disjoint cards.
    #[derive(Default, Debug)]
    pub(in crate::scene) struct Overdraw {
        strips: Vec<Strip>,
        rows: usize,
        column_width: usize,
        check_boost: bool,
    }

    #[derive(Default, Debug, Clone)]
    struct Strip {
        depth: [[u8; 32]; 4],
        float: bool,
        boost_may_clip: bool,
    }

    impl Overdraw {
        pub fn reset(&mut self, setup: &Setup<'_>) -> Result<(), CpuRenderError> {
            self.rows = bins::Bins::strip_rows(setup.extent);
            self.column_width = setup.extent.width().div_ceil(32);
            self.strips.clear();
            self.check_boost = setup.list.summary().is_none_or(|s| s.has_layers_or_blurs())
            && setup.list.commands().iter().any(
                |cmd| matches!(cmd, DrawCmd::BackdropBlur { saturation, .. } if *saturation > 1.0),
            );
            let count = setup.extent.height().div_ceil(self.rows);
            // Match the binning cap. An absent grid always selects float.
            if base(setup) && count <= 65536 {
                crate::raster::reserve_vec(&mut self.strips, count)?;
                self.strips.resize(count, Strip::default());
            }
            Ok(())
        }

        fn range(&self, bounds: PixelRect) -> std::ops::Range<usize> {
            bounds.y0 as usize / self.rows..(bounds.y1 as usize).div_ceil(self.rows)
        }

        pub fn eligible(&self, bounds: PixelRect) -> bool {
            !self.strips.is_empty() && self.strips[self.range(bounds)].iter().all(|s| !s.float)
        }

        pub fn exclude(&mut self, bounds: PixelRect) {
            if !self.strips.is_empty() && !bounds.is_empty() {
                let range = self.range(bounds);
                for strip in &mut self.strips[range] {
                    strip.float = true;
                }
            }
        }

        pub fn classify(&self, setup: &Setup<'_>, cmd: &DrawCmd) -> Range {
            if self.strips.is_empty() || !eligible(setup, cmd) {
                Range::Float
            } else if self.check_boost && !saturation_safe(setup, cmd) {
                Range::Sdr
            } else {
                Range::Boostable
            }
        }

        pub fn check_blur(
            &mut self,
            output: PixelRect,
            sample: PixelRect,
            saturation: f32,
            independent: bool,
        ) {
            if saturation > 1.0
                && !self.strips.is_empty()
                && !sample.is_empty()
                && (!independent
                    || saturation > MAX_BOOST
                    || self.strips[self.range(sample)]
                        .iter()
                        .any(|s| s.boost_may_clip))
            {
                self.exclude(output);
            }
        }

        pub fn include(&mut self, b: PixelRect, range: Range) {
            if self.strips.is_empty() || b.is_empty() {
                return;
            }
            if matches!(range, Range::Float) {
                self.exclude(b);
                return;
            }
            let cols =
                b.x0 as usize / self.column_width..(b.x1 as usize).div_ceil(self.column_width);
            for i in self.range(b) {
                let strip = &mut self.strips[i];
                strip.boost_may_clip |= matches!(range, Range::Sdr);
                if strip.float {
                    continue;
                }
                let top = i * self.rows;
                let h = self.rows.div_ceil(4);
                let first = (b.y0 as usize).saturating_sub(top) / h;
                let end = (b.y1 as usize - top).min(self.rows).div_ceil(h);
                'cells: for row in &mut strip.depth[first..end] {
                    for depth in &mut row[cols.clone()] {
                        *depth += 1;
                        if *depth > 12 {
                            strip.float = true;
                            break 'cells;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) use imp::Overdraw;
