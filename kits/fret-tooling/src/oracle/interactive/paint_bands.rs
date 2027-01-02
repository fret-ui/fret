use fret_render::{ClipPolygon, ClipShape, Color, DrawCmd, DrawList, Rect};

use super::geometry::{
    close_color, close_rect, identity_matrix, inflate_rect, mul_mat4, transform_rect,
    visible_frame_strips,
};

#[derive(Debug, Clone, PartialEq)]
pub(super) struct FocusPaintBand {
    pub(super) color: Color,
    pub(super) quad_rect: Rect,
    pub(super) strips: Vec<Rect>,
    pub(super) inset: bool,
    pub(super) clipped: bool,
    pub(super) imprecise: bool,
    pub(super) occluded_translucent: bool,
}

impl FocusPaintBand {
    pub(super) fn visible(&self) -> Option<Rect> {
        self.strips
            .iter()
            .copied()
            .filter(|rect| rect.width > 0.0 && rect.height > 0.0)
            .reduce(|a, b| a.bounding_union(b).unwrap_or(a))
    }
}

#[derive(Clone, Copy)]
struct ActiveClip {
    rect: Option<Rect>,
    /// Safe inner region guaranteed inside any rounded clip; `None` if clip is a polygon or fully rounded.
    safe_inner: Option<Rect>,
    has_non_rect: bool,
}

pub(super) fn extract_paint_bands(list: &DrawList, surface: Rect) -> Vec<FocusPaintBand> {
    let mut out: Vec<FocusPaintBand> = Vec::new();
    let mut clips: Vec<ActiveClip> = vec![ActiveClip {
        rect: Some(surface),
        safe_inner: Some(surface),
        has_non_rect: false,
    }];
    let mut transforms: Vec<[[f32; 4]; 4]> = vec![identity_matrix()];
    let mut layer_opacities: Vec<f32> = vec![1.0];

    for cmd in list.commands() {
        match *cmd {
            DrawCmd::PushClip(shape) => {
                let current = *clips.last().unwrap();
                let matrix = *transforms.last().unwrap();
                let next = match (current.rect, shape) {
                    (None, _) => ActiveClip {
                        rect: None,
                        safe_inner: None,
                        has_non_rect: current.has_non_rect,
                    },
                    (Some(active), ClipShape::Box(clip_box)) => {
                        let contour = clip_box.resolve(None);
                        let transformed = transform_rect(matrix, contour.bounds);
                        let (x, w) = if contour.axes[0] {
                            (transformed.x, transformed.width)
                        } else {
                            (active.x, active.width)
                        };
                        let (y, h) = if contour.axes[1] {
                            (transformed.y, transformed.height)
                        } else {
                            (active.y, active.height)
                        };
                        let box_rect = Rect::new(x, y, w, h);
                        let intersected = active.intersection(box_rect);
                        let max_r = contour.radii.into_iter().fold(0.0_f32, f32::max);
                        let is_rounded = max_r > 0.0 && contour.axes == [true; 2];
                        let safe_inner = if !is_rounded {
                            current
                                .safe_inner
                                .and_then(|inner| inner.intersection(box_rect))
                        } else {
                            let local_safe = Rect::new(
                                contour.bounds.x + max_r,
                                contour.bounds.y + max_r,
                                (contour.bounds.width - 2.0 * max_r).max(0.0),
                                (contour.bounds.height - 2.0 * max_r).max(0.0),
                            );
                            let safe = transform_rect(matrix, local_safe);
                            current
                                .safe_inner
                                .and_then(|inner| inner.intersection(safe))
                        };
                        ActiveClip {
                            rect: intersected,
                            safe_inner,
                            has_non_rect: current.has_non_rect || is_rounded,
                        }
                    }
                    (Some(active), ClipShape::Polygon(poly_id)) => {
                        let poly_rect = list
                            .clip_polygon(poly_id)
                            .map(ClipPolygon::contour)
                            .map(|contour| transform_rect(matrix, contour.bounds));
                        let intersected = match poly_rect {
                            Some(bounds) => active.intersection(bounds),
                            None => Some(active),
                        };
                        ActiveClip {
                            rect: intersected,
                            safe_inner: None,
                            has_non_rect: true,
                        }
                    }
                };
                clips.push(next);
            }
            DrawCmd::PopClip => {
                if clips.len() > 1 {
                    clips.pop();
                }
            }
            DrawCmd::PushTransform(id) => {
                let next = list.transform(id).map_or(*transforms.last().unwrap(), |m| {
                    mul_mat4(*transforms.last().unwrap(), *m)
                });
                transforms.push(next);
            }
            DrawCmd::PopTransform => {
                if transforms.len() > 1 {
                    transforms.pop();
                }
            }
            DrawCmd::PushLayer { opacity, .. } => {
                let parent = *layer_opacities.last().unwrap();
                layer_opacities.push((parent * opacity.clamp(0.0, 1.0)).clamp(0.0, 1.0));
            }
            DrawCmd::PopLayer => {
                if layer_opacities.len() > 1 {
                    layer_opacities.pop();
                }
            }
            DrawCmd::SdfQuad {
                bounds,
                fill,
                border_width,
                paint,
                opacity,
            } => {
                let eff_opacity = opacity.clamp(0.0, 1.0) * *layer_opacities.last().unwrap();
                if eff_opacity <= 0.0 {
                    continue;
                }
                let matrix = *transforms.last().unwrap();
                let rect = transform_rect(matrix, bounds);
                let active_clip_state = *clips.last().unwrap();
                let active_clip = active_clip_state.rect;

                // Apply paint-order occlusion from this quad's fill against all earlier bands.
                let fill_alpha = fill.a * eff_opacity;
                if fill_alpha > 0.0
                    && let Some(clip) = active_clip
                    && let Some(occluder) = rect.intersection(clip)
                    && occluder.width > 0.0
                    && occluder.height > 0.0
                {
                    if fill_alpha >= 0.99 {
                        let r = paint.and_then(|id| list.quad_paint(id)).map_or(0.0, |p| {
                            [
                                p.corners.top_left,
                                p.corners.top_right,
                                p.corners.bottom_right,
                                p.corners.bottom_left,
                            ]
                            .into_iter()
                            .filter(|v| v.is_finite())
                            .fold(0.0_f32, f32::max)
                        });
                        if r <= 0.0 {
                            for earlier in &mut out {
                                earlier.strips =
                                    subtract_rect_from_strips(&earlier.strips, occluder);
                            }
                            out.retain(|band| !band.strips.is_empty());
                        } else {
                            let inner_occ = transform_rect(
                                matrix,
                                Rect::new(
                                    bounds.x + r,
                                    bounds.y + r,
                                    (bounds.width - 2.0 * r).max(0.0),
                                    (bounds.height - 2.0 * r).max(0.0),
                                ),
                            );
                            if let Some(solid_core) = inner_occ.intersection(clip)
                                && solid_core.width > 0.0
                                && solid_core.height > 0.0
                            {
                                for earlier in &mut out {
                                    earlier.strips =
                                        subtract_rect_from_strips(&earlier.strips, solid_core);
                                }
                                out.retain(|band| !band.strips.is_empty());
                            }
                            for earlier in &mut out {
                                if earlier
                                    .strips
                                    .iter()
                                    .any(|s| s.intersection(occluder).is_some())
                                {
                                    earlier.occluded_translucent = true;
                                }
                            }
                        }
                    } else {
                        for earlier in &mut out {
                            if earlier
                                .strips
                                .iter()
                                .any(|s| s.intersection(occluder).is_some())
                            {
                                earlier.occluded_translucent = true;
                            }
                        }
                    }
                }

                let Some(paint_data) = paint.and_then(|id| list.quad_paint(id)) else {
                    continue;
                };
                let Some(clip) = active_clip else {
                    continue;
                };

                // 1. Border bands (constructed in local space before transform, then clipped).
                let widths = border_width.sanitized().0;
                if paint_data.border_color.a > 0.0 && widths.iter().any(|&w| w > 0.0) {
                    let local_inner = Rect::new(
                        bounds.x + widths[0],
                        bounds.y + widths[2],
                        (bounds.width - widths[0] - widths[1]).max(0.0),
                        (bounds.height - widths[2] - widths[3]).max(0.0),
                    );
                    let inner = transform_rect(matrix, local_inner);
                    let (strips, clipped) = visible_frame_strips(rect, inner, clip);
                    if !strips.is_empty() {
                        let imprecise = active_clip_state.has_non_rect
                            && !strips_proven_in_safe_clip(&strips, active_clip_state.safe_inner);
                        out.push(FocusPaintBand {
                            color: paint_data.border_color.modulate_alpha(eff_opacity),
                            quad_rect: rect,
                            strips,
                            inset: true,
                            clipped,
                            imprecise,
                            occluded_translucent: false,
                        });
                    }
                }

                // 2. Focus ring and inset shadows (always bounded by active clip stack).
                if let Some(dec) = paint_data.decoration.and_then(|id| list.decoration(id)) {
                    if dec.ring_width > 0.0 && dec.ring_color.a > 0.0 {
                        let local_outer = inflate_rect(bounds, dec.ring_offset + dec.ring_width);
                        let local_inner = inflate_rect(bounds, dec.ring_offset);
                        let outer = transform_rect(matrix, local_outer);
                        let inner = transform_rect(matrix, local_inner);
                        let (strips, clipped) = visible_frame_strips(outer, inner, clip);
                        if !strips.is_empty() {
                            let imprecise = active_clip_state.has_non_rect
                                && !strips_proven_in_safe_clip(
                                    &strips,
                                    active_clip_state.safe_inner,
                                );
                            out.push(FocusPaintBand {
                                color: dec.ring_color.modulate_alpha(eff_opacity),
                                quad_rect: rect,
                                strips,
                                inset: dec.ring_offset < 0.0,
                                clipped,
                                imprecise,
                                occluded_translucent: false,
                            });
                        }
                    }
                    for shadow in dec
                        .shadows
                        .iter()
                        .filter(|s| s.inset() && s.color().a > 0.0)
                    {
                        if (shadow.spread() > 0.0
                            || shadow.blur() > 0.0
                            || shadow.offset() != [0.0; 2])
                            && let Some(visible) = rect.intersection(clip)
                        {
                            let strips = vec![visible];
                            let imprecise = active_clip_state.has_non_rect
                                && !strips_proven_in_safe_clip(
                                    &strips,
                                    active_clip_state.safe_inner,
                                );
                            out.push(FocusPaintBand {
                                color: shadow.color().modulate_alpha(eff_opacity),
                                quad_rect: rect,
                                strips,
                                inset: true,
                                clipped: !close_rect(rect, visible),
                                imprecise,
                                occluded_translucent: false,
                            });
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out
}

pub(super) fn same_band(a: &FocusPaintBand, b: &FocusPaintBand) -> bool {
    let (Some(av), Some(bv)) = (a.visible(), b.visible()) else {
        return false;
    };
    a.inset == b.inset
        && close_color(a.color, b.color)
        && close_rect(a.quad_rect, b.quad_rect)
        && close_rect(av, bv)
}

fn strips_proven_in_safe_clip(strips: &[Rect], safe_inner: Option<Rect>) -> bool {
    let Some(safe) = safe_inner else {
        return false;
    };
    strips.iter().any(|strip| {
        strip
            .intersection(safe)
            .is_some_and(|inside| inside.width > 0.5 && inside.height > 0.5)
    })
}

fn subtract_rect_from_strips(strips: &[Rect], occluder: Rect) -> Vec<Rect> {
    let mut next = Vec::with_capacity(strips.len());
    for &strip in strips {
        let Some(hit) = strip.intersection(occluder) else {
            next.push(strip);
            continue;
        };
        if hit.width <= 0.0 || hit.height <= 0.0 {
            next.push(strip);
            continue;
        }
        let s_right = strip.x + strip.width;
        let s_bottom = strip.y + strip.height;
        let h_right = hit.x + hit.width;
        let h_bottom = hit.y + hit.height;
        // Top remainder
        if hit.y > strip.y {
            next.push(Rect::new(strip.x, strip.y, strip.width, hit.y - strip.y));
        }
        // Bottom remainder
        if s_bottom > h_bottom {
            next.push(Rect::new(
                strip.x,
                h_bottom,
                strip.width,
                s_bottom - h_bottom,
            ));
        }
        // Left remainder
        if hit.x > strip.x {
            next.push(Rect::new(strip.x, hit.y, hit.x - strip.x, hit.height));
        }
        // Right remainder
        if s_right > h_right {
            next.push(Rect::new(h_right, hit.y, s_right - h_right, hit.height));
        }
    }
    next.retain(|r| r.width > 0.25 && r.height > 0.25);
    next
}
