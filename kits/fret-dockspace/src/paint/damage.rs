//! Hostless incremental chrome damage tracking shared by CPU/offscreen and native hosts.

use std::ops::Range;

use fret_render::{
    BorderWidths, BoxShadow, Color, DamageRegion, Icon, IconId, PositionedGlyph, QuadPaint, Rect,
};

/// Recorded dock chrome draw commands for one frame, diffed against the previous frame
/// to produce minimal partial-redraw [`DamageRegion`]s.
#[derive(Debug, Default)]
pub struct ChromeFrame {
    draws: Vec<ChromeDraw>,
    glyphs: Vec<PositionedGlyph>,
    pane_count: usize,
    /// Active clip rectangle applied to subsequent recorded chrome draws.
    pub clip: Option<Rect>,
}

#[derive(Debug, PartialEq)]
struct ChromeDraw {
    bounds: Rect,
    clip: Option<Rect>,
    pane_count: usize,
    paint: ChromePaint,
}

/// One recorded chrome primitive for frame-to-frame damage diffing.
#[derive(Debug, PartialEq)]
pub enum ChromePaint {
    /// Filled/stroked rounded quad with optional box shadow.
    Quad(Rect, Color, BorderWidths, QuadPaint, Option<BoxShadow>),
    /// Shaped glyph run positioned at `(origin, color)` over a slice of `ChromeFrame::glyphs`.
    Label([f32; 2], Color, Range<usize>),
    /// Monochrome vector icon.
    Icon(IconId, Color, Rect),
}

impl ChromeFrame {
    /// Clears recorded draws and glyphs while preserving backing allocations.
    pub fn clear(&mut self) {
        self.draws.clear();
        self.glyphs.clear();
        self.pane_count = 0;
        self.clip = None;
    }

    /// Marks that one pane has been painted between preceding and following chrome draws.
    pub fn advance_pane(&mut self) {
        self.pane_count += 1;
    }

    /// Records a chrome primitive with its paint bounds.
    pub fn draw(&mut self, bounds: Rect, paint: ChromePaint) {
        self.draws.push(ChromeDraw {
            bounds,
            clip: self.clip,
            pane_count: self.pane_count,
            paint,
        });
    }

    /// Records a vector icon clipped against `clip`.
    pub fn icon(&mut self, icon: &Icon, bounds: Rect, ink: Color, clip: Rect) {
        if let Some(visible) = icon.paint_bounds(bounds, None).intersection(clip) {
            self.draw(visible, ChromePaint::Icon(icon.id(), ink, bounds));
        }
    }

    /// Records a shaped glyph run.
    pub fn label(
        &mut self,
        bounds: Rect,
        origin: [f32; 2],
        color: Color,
        glyphs: &[PositionedGlyph],
    ) {
        let start = self.glyphs.len();
        self.glyphs.extend_from_slice(glyphs);
        self.draw(
            bounds,
            ChromePaint::Label(origin, color, start..self.glyphs.len()),
        );
    }

    /// Accumulates rectangles where `self` (previous frame) and `next` (current frame) differ.
    pub fn accumulate(&self, next: &Self, damage: &mut DamageRegion) {
        let same = |old: &ChromeDraw, new: &ChromeDraw| {
            old.bounds == new.bounds
                && old.clip == new.clip
                && old.pane_count == new.pane_count
                && match (&old.paint, &new.paint) {
                    (ChromePaint::Label(a, ac, ar), ChromePaint::Label(b, bc, br)) => {
                        a == b && ac == bc && self.glyphs[ar.clone()] == next.glyphs[br.clone()]
                    }
                    (a, b) => a == b,
                }
        };
        // Inserting a dot or removing an icon shifts later draw indices. Keep the
        // unchanged suffix (including other cards) out of the damage region.
        let suffix = if self.draws.len() != next.draws.len() {
            self.draws
                .iter()
                .rev()
                .zip(next.draws.iter().rev())
                .take_while(|(a, b)| same(a, b))
                .count()
        } else {
            0
        };
        let old_draws = &self.draws[..self.draws.len() - suffix];
        let new_draws = &next.draws[..next.draws.len() - suffix];
        for index in 0..old_draws.len().max(new_draws.len()) {
            let old = old_draws.get(index);
            let new = new_draws.get(index);
            if old.zip(new).is_some_and(|(a, b)| same(a, b)) {
                continue;
            }
            for draw in old.into_iter().chain(new) {
                if let Some(bounds) = draw.bounds.intersection(draw.clip.unwrap_or(draw.bounds)) {
                    damage.add(bounds);
                }
            }
        }
    }
}
