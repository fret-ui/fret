use std::hash::{Hash, Hasher};

use fret_render::{
    BorderWidths, ClipBox, ClipShape, Corners, DrawCmd, DrawList, GlyphKey, GlyphRunFlags,
    PositionedGlyph, QuadPaint, SpriteRadialFill, TexturePaint,
};
use parley::layout::PositionedLayoutItem;
use rustc_hash::FxHasher;
use smol_str::SmolStr;

use super::{CachedTextLayout, TextShaper};
use crate::{
    layout::{Direction, Length},
    text::{MirrorPolicy, ResolvedTextStyle, RichTokenVisual, TextLayout, TextStyle},
};

pub(super) struct KeycapLabel {
    pub(super) hash: u64,
    pub(super) caption: SmolStr,
    pub(super) size: f32,
    pub(super) scale: f32,
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) glyphs: Vec<PositionedGlyph>,
    pub(super) last_tick: u64,
    pub(super) last_frame: u64,
}

#[inline]
fn keycap_hash(caption: &str, size_bits: u32, scale_bits: u32) -> u64 {
    let mut hash = FxHasher::default();
    caption.hash(&mut hash);
    size_bits.hash(&mut hash);
    scale_bits.hash(&mut hash);
    hash.finish()
}

impl TextShaper {
    pub(super) fn begin_keycap_frame(&mut self) {
        self.keycap_frame = self.keycap_frame.wrapping_add(1);
    }

    pub(super) fn keycap_label(&mut self, caption: &str, size: f32, scale: f32) -> &KeycapLabel {
        // Working-set LRU cache: keeps at least 256 hot labels and never evicts an entry already
        // used in the current frame (up to 1,024 entries), eliminating FIFO thrashing when a
        // viewport displays >32 distinct inlay hints.
        const BASE_CAPACITY: usize = 256;
        const MAX_CAPACITY: usize = 1024;

        let size_bits = size.to_bits();
        let scale_bits = scale.to_bits();
        let hash = keycap_hash(caption, size_bits, scale_bits);
        self.keycap_tick = self.keycap_tick.wrapping_add(1);
        let tick = self.keycap_tick;
        let frame = self.keycap_frame;

        if let Some(index) = self.keycaps.iter().position(|label| {
            label.hash == hash
                && label.size.to_bits() == size_bits
                && label.scale.to_bits() == scale_bits
                && label.caption.as_str() == caption
        }) {
            let entry = &mut self.keycaps[index];
            entry.last_tick = tick;
            entry.last_frame = frame;
            return &self.keycaps[index];
        }

        let mut layout = TextLayout::new();
        let style = TextStyle::default().with(|style| {
            style.font_size = Length::Px(size);
            style.wrap = false;
        });
        self.build(
            &mut layout,
            caption,
            None,
            None,
            style.resolve(Direction::Ltr, None, size),
            scale,
        );
        layout.break_all_lines(None);
        let height = layout.height() / scale;
        let width = super::logical_measure_width(layout.width(), scale);

        let evict_slot = if self.keycaps.len() >= BASE_CAPACITY {
            let stale_lru = self
                .keycaps
                .iter()
                .enumerate()
                .filter(|(_, label)| label.last_frame != frame)
                .min_by_key(|(_, label)| label.last_tick)
                .map(|(idx, _)| idx);
            if stale_lru.is_some() {
                stale_lru
            } else if self.keycaps.len() >= MAX_CAPACITY {
                self.keycaps
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, label)| label.last_tick)
                    .map(|(idx, _)| idx)
            } else {
                None
            }
        } else {
            None
        };

        let target_idx = if let Some(slot) = evict_slot {
            let mut glyphs = std::mem::take(&mut self.keycaps[slot].glyphs);
            glyphs.clear();
            for item in layout.lines().flat_map(|line| line.items()) {
                if let PositionedLayoutItem::GlyphRun(run) = item {
                    let font_id = self.intern(run.run());
                    let size_px_q4 = (run.run().font_size() * 16.0).round() as u16;
                    glyphs.extend(run.positioned_glyphs().map(|glyph| PositionedGlyph {
                        key: GlyphKey {
                            font_id,
                            glyph_id: glyph.id as u16,
                            size_px_q4,
                        },
                        x: glyph.x / scale,
                        y: glyph.y / scale,
                    }));
                }
            }
            self.keycaps[slot] = KeycapLabel {
                hash,
                caption: SmolStr::new(caption),
                size,
                scale,
                width,
                height,
                glyphs,
                last_tick: tick,
                last_frame: frame,
            };
            slot
        } else {
            let mut glyphs = Vec::new();
            for item in layout.lines().flat_map(|line| line.items()) {
                if let PositionedLayoutItem::GlyphRun(run) = item {
                    let font_id = self.intern(run.run());
                    let size_px_q4 = (run.run().font_size() * 16.0).round() as u16;
                    glyphs.extend(run.positioned_glyphs().map(|glyph| PositionedGlyph {
                        key: GlyphKey {
                            font_id,
                            glyph_id: glyph.id as u16,
                            size_px_q4,
                        },
                        x: glyph.x / scale,
                        y: glyph.y / scale,
                    }));
                }
            }
            self.keycaps.push(KeycapLabel {
                hash,
                caption: SmolStr::new(caption),
                size,
                scale,
                width,
                height,
                glyphs,
                last_tick: tick,
                last_frame: frame,
            });
            self.keycaps.len() - 1
        };
        &self.keycaps[target_idx]
    }
}

pub(super) fn paint_inline_prompts(
    shaper: &mut TextShaper,
    entry: &CachedTextLayout,
    out: &mut DrawList,
    style: ResolvedTextStyle<'_>,
    origin: [f32; 2],
    opacity: f32,
    (editing, reveal): (bool, Option<usize>),
) {
    for (slot, local) in entry.inline_rects(editing, reveal) {
        let Some(paint) = style
            .inline_token_paints
            .iter()
            .find(|paint| paint.slot == slot)
        else {
            continue;
        };
        let bounds = local.translated(origin);
        let directional = |mirror| mirror == MirrorPolicy::Directional && entry.layout.is_rtl();
        match &paint.visual {
            RichTokenVisual::Sprite {
                texture,
                uv,
                tint,
                mirror,
                hold,
            } => {
                let mut uv = *uv;
                if directional(*mirror) {
                    std::mem::swap(&mut uv.u0, &mut uv.u1);
                }
                out.push_sprite(
                    bounds,
                    *texture,
                    uv,
                    tint.modulate_alpha(opacity),
                    TexturePaint::default(),
                );
                if let Some(hold) =
                    hold.filter(|hold| hold.progress.is_finite() && hold.progress > 0.0)
                {
                    out.push_sprite(
                        bounds,
                        hold.texture,
                        hold.uv,
                        hold.tint.modulate_alpha(opacity),
                        TexturePaint::default().with(|paint| {
                            paint.radial_fill = Some(SpriteRadialFill {
                                amount: hold.progress.clamp(0.0, 1.0),
                                start_angle: 0.0,
                                clockwise: true,
                            })
                        }),
                    );
                }
            }
            RichTokenVisual::Icon { icon, tint, mirror } => {
                let color = tint.modulate_alpha(opacity);
                if directional(*mirror) {
                    out.push_icon(&icon.mirrored_horizontal(), bounds, color);
                } else {
                    out.push_icon(icon, bounds, color);
                }
            }
            RichTokenVisual::Keycap { caption, fill, ink } => {
                let corners = Corners::all(bounds.height * 0.5);
                out.push_quad(
                    bounds,
                    *fill,
                    Default::default(),
                    opacity,
                    QuadPaint::default().with(|paint| paint.corners = corners),
                );
                if caption.is_empty() || ink.a <= 0.0 || bounds.height <= 0.0 {
                    continue;
                }
                let label =
                    shaper.keycap_label(caption.as_str(), bounds.height * 0.62, entry.scale());
                if label.glyphs.is_empty() {
                    continue;
                }
                out.push(DrawCmd::PushClip(ClipShape::Box(ClipBox::new(
                    bounds, corners,
                ))));
                let source = out.append_glyphs_at(
                    &label.glyphs,
                    [
                        bounds.x + (bounds.width - label.width) * 0.5,
                        bounds.y + (bounds.height - label.height) * 0.5,
                    ],
                );
                out.push_glyph_pass_with_flags(
                    source,
                    ink.modulate_alpha(opacity),
                    [0.0; 2],
                    0.0,
                    GlyphRunFlags::new(style.render_mode, false),
                );
                out.push(DrawCmd::PopClip);
            }
            RichTokenVisual::Inlay {
                label,
                fill,
                border,
                ink,
                radius,
            } => {
                let corners = Corners::all(radius.max(0.0).min(bounds.height * 0.5));
                let border_width = if border.a > 0.0 {
                    BorderWidths::all(1.0)
                } else {
                    BorderWidths::default()
                };
                if fill.a > 0.0 || border.a > 0.0 {
                    out.push_quad(
                        bounds,
                        *fill,
                        border_width,
                        opacity,
                        QuadPaint::default().with(|paint| {
                            paint.corners = corners;
                            paint.border_color = *border;
                        }),
                    );
                }
                if label.is_empty() || ink.a <= 0.0 || bounds.height <= 0.0 {
                    continue;
                }
                let shaped =
                    shaper.keycap_label(label.as_str(), bounds.height * 0.72, entry.scale());
                if shaped.glyphs.is_empty() {
                    continue;
                }
                out.push(DrawCmd::PushClip(ClipShape::Box(ClipBox::new(
                    bounds, corners,
                ))));
                let source = out.append_glyphs_at(
                    &shaped.glyphs,
                    [
                        bounds.x + (bounds.width - shaped.width) * 0.5,
                        bounds.y + (bounds.height - shaped.height) * 0.5,
                    ],
                );
                out.push_glyph_pass_with_flags(
                    source,
                    ink.modulate_alpha(opacity),
                    [0.0; 2],
                    0.0,
                    GlyphRunFlags::new(style.render_mode, false),
                );
                out.push(DrawCmd::PopClip);
            }
        }
    }
}
