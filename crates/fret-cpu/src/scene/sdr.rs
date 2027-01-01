use super::*;
use fret_render::{GradientColorSpace, GradientView, IndexedGradientInterpolation};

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
pub(super) fn eligible(setup: &Setup<'_>, cmd: &DrawCmd) -> bool {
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

pub(super) fn base(setup: &Setup<'_>) -> bool {
    !setup.world && color(setup.clear)
}

// Oversaturation is linear, so convex mixtures of safe colors are safe too.
// Allow a margin for IGN and UNORM rounding, and require independent kernels
// so the saturation matrix is never applied twice. Unknown texels use float.
pub(super) fn saturation_safe(setup: &Setup<'_>, independent: bool) -> bool {
    let list = setup.list;
    let boost = list.commands().iter().fold(1.0f32, |m, c| match c {
        DrawCmd::BackdropBlur { saturation, .. } => m.max(*saturation),
        _ => m,
    });
    if boost <= 1.0 {
        return true;
    }
    let safe = |c: Color| {
        if c.a == 0.0 || (c.r == c.g && c.g == c.b) {
            return true;
        }
        let [r, g, b, _] = crate::pixel::saturate(c.to_array(), boost);
        [r, g, b].into_iter().all(|v| (0.004..=0.996).contains(&v))
    };
    independent
        && boost <= 1.5
        && safe(setup.clear)
        && list.commands().iter().all(|cmd| match *cmd {
            DrawCmd::SdfQuad { fill, .. } => {
                safe(fill)
                    && list.resolve_cmd(cmd).is_some_and(|p| {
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
            DrawCmd::GlyphRun { .. } | DrawCmd::Sprite { .. } | DrawCmd::ExternalTexture { .. } => {
                false
            }
            _ => true,
        })
}

// Repeated faint overlays can accumulate rounding error at the dark end
// of the transfer curve (about 20 UNORM16 steps per sRGB code). Use a
// conservative grid to keep deep stacks on the float path, without
// penalizing long lists of disjoint cards.
#[derive(Default, Debug)]
pub(super) struct Overdraw([[u8; 32]; 32]);

impl Overdraw {
    pub fn include(&mut self, bounds: PixelRect, extent: PixelRect) -> bool {
        let b = bounds.intersection(extent);
        if b.is_empty() {
            return true;
        }
        let w = extent.width().div_ceil(32);
        let h = extent.height().div_ceil(32);
        for row in &mut self.0[b.y0 as usize / h..(b.y1 as usize).div_ceil(h)] {
            for depth in &mut row[b.x0 as usize / w..(b.x1 as usize).div_ceil(w)] {
                *depth += 1;
                if *depth > 12 {
                    return false;
                }
            }
        }
        true
    }
}
