use crate::tree::NodeCapabilities as Caps;
use std::{f64::consts::TAU, ops::Range, sync::Arc, time::Duration};

use fret_render::Color;

use super::{ResolvedTextStyle, TextPresentation};
use crate::{DirtyFlags, NodeId, UiTree};

/// Visual glyph position and source coordinates for a paint callback.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct GlyphModifierContext {
    /// Zero-based visual ordinal across the whole shaped text.
    pub glyph_ordinal: usize,
    /// Total number of shaped glyphs before paint-only reveal.
    pub glyph_count: usize,
    /// Visual cluster ordinal, shared by all glyphs in the cluster.
    /// UiTree counts glyph-bearing clusters only. ShapedParagraph counts every
    /// shaped cluster, including those with no glyphs.
    pub cluster_index: usize,
    /// Total clusters in the same visual sequence used for the cluster index.
    pub cluster_count: usize,
    /// Zero-based visual line.
    pub line_index: usize,
    /// Original UTF-8 byte range of the cluster.
    pub byte_range: Range<usize>,
    /// Caller-supplied animation time in seconds.
    pub time_seconds: f64,
}

/// Paint adjustments applied to a glyph without changing layout.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct GlyphModifierOutput {
    /// Additional translation in logical pixels.
    pub offset: [f32; 2],
    /// Multipliers for linear red, green, blue and alpha.
    pub color_scale: [f32; 4],
}

impl GlyphModifierOutput {
    /// Leaves the shaped position and paint unchanged.
    pub const IDENTITY: Self = Self {
        offset: [0.; 2],
        color_scale: [1.; 4],
    };

    pub(super) fn sanitized(self) -> Self {
        Self {
            offset: self.offset.map(|v| if v.is_finite() { v } else { 0. }),
            color_scale: self
                .color_scale
                .map(|v| if v.is_finite() { v.max(0.) } else { 1. }),
        }
    }
}

impl Default for GlyphModifierOutput {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// A shared paint callback. Clones retain callback identity.
#[derive(Clone)]
pub struct TextGlyphModifier {
    callback: Arc<dyn Fn(&GlyphModifierContext) -> GlyphModifierOutput + Send + Sync>,
    animated: bool,
    max_displacement: f32,
}

impl TextGlyphModifier {
    /// Creates a progress-driven modifier with no declared displacement.
    pub fn new(
        callback: impl Fn(&GlyphModifierContext) -> GlyphModifierOutput + Send + Sync + 'static,
    ) -> Self {
        Self {
            callback: Arc::new(callback),
            animated: false,
            max_displacement: 0.,
        }
    }

    /// Requests animation ticks while visible. Reduced motion skips animated callbacks.
    pub fn with_animated(mut self, animated: bool) -> Self {
        self.animated = animated;
        self
    }

    /// Declares a conservative bound on each translation axis for ink culling.
    /// Finite values are limited to 16,384 logical pixels to keep bounds finite.
    pub fn with_max_displacement(mut self, pixels: f32) -> Self {
        self.max_displacement = if pixels.is_finite() {
            pixels.clamp(0., 16_384.)
        } else {
            0.
        };
        self
    }

    /// Samples the callback and normalizes invalid components independently.
    pub fn evaluate(&self, ctx: &GlyphModifierContext) -> GlyphModifierOutput {
        (self.callback)(ctx).sanitized()
    }

    /// Whether this callback depends on the animation clock.
    pub fn is_animated(&self) -> bool {
        self.animated
    }

    /// Maximum declared displacement per axis in logical pixels.
    pub fn max_displacement(&self) -> f32 {
        self.max_displacement
    }
}

impl std::fmt::Debug for TextGlyphModifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextGlyphModifier")
            .field("animated", &self.animated)
            .field("max_displacement", &self.max_displacement)
            .finish_non_exhaustive()
    }
}

impl PartialEq for TextGlyphModifier {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.callback, &other.callback)
            && self.animated == other.animated
            && self.max_displacement == other.max_displacement
    }
}

/// Units used to locate a modifier in logical reading order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TextModifierUnit {
    /// Extended grapheme clusters. A ligature samples its leading cluster.
    #[default]
    Char,
    /// Unicode words in logical reading order.
    Word,
    /// Lines after wrapping, including explicit line breaks.
    Line,
}

/// Reveals the selected interval without changing shaping, wrapping, or semantics.
/// Positions are normalized to the text extent in the selected unit. `falloff` is the
/// width of the alpha ramp in that same space. Units outside `[start, end]` are unaffected.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextModifierRange {
    pub(crate) start: f32,
    pub(crate) end: f32,
    pub(crate) falloff: f32,
    pub(crate) progress: f32,
    pub(crate) unit: TextModifierUnit,
}

impl TextModifierRange {
    /// Specifies the affected interval, fade and reveal in the selected unit.
    pub const fn new(
        start: f32,
        end: f32,
        falloff: f32,
        progress: f32,
        unit: TextModifierUnit,
    ) -> Self {
        Self {
            start,
            end,
            falloff,
            progress,
            unit,
        }
    }

    /// Starting position of the affected interval in normalized text coordinates.
    pub const fn start(&self) -> f32 {
        self.start
    }

    /// Ending position of the affected interval in normalized text coordinates.
    pub const fn end(&self) -> f32 {
        self.end
    }

    /// Width of the fading edge in the same normalized coordinate space.
    pub const fn falloff(&self) -> f32 {
        self.falloff
    }

    /// Reveal progress, from fully hidden at zero to fully visible at one.
    pub const fn progress(&self) -> f32 {
        self.progress
    }

    /// Unit used to locate glyphs within the normalized interval.
    pub const fn unit(&self) -> TextModifierUnit {
        self.unit
    }

    /// Sets the progress.
    #[must_use]
    pub const fn with_progress(mut self, progress: f32) -> Self {
        self.progress = progress;
        self
    }

    pub(super) fn alpha(self, position: f32) -> f32 {
        let Self {
            start,
            end,
            falloff,
            progress,
            ..
        } = self;
        if ![start, end, falloff, progress, position]
            .into_iter()
            .all(f32::is_finite)
            || end <= start
            || position < start
            || position > end
            || progress >= 1.0
        {
            return 1.0;
        }
        if progress <= 0.0 {
            return 0.0;
        }
        let front = start + (end - start + falloff.max(0.0)) * progress;
        if falloff <= 0.0 {
            if position <= front { 1.0 } else { 0.0 }
        } else {
            ((front - position) / falloff).clamp(0.0, 1.0)
        }
    }
}

/// A paint-only effect sampled at deterministic caller-driven time.
/// Displacements are in logical pixels. Wave and rainbow frequencies are cycles per glyph.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TextEffect {
    /// Vertically oscillates glyphs with a phase that varies across the run.
    Wave {
        /// Maximum vertical displacement in logical pixels.
        amplitude: f32,
        /// Phase change in cycles per glyph.
        frequency: f32,
        /// Motion rate in cycles per second.
        speed: f32,
    },
    /// Oscillates glyphs on both axes, using a faster oscillation vertically.
    Shake {
        /// Maximum displacement per axis in logical pixels.
        amplitude: f32,
        /// Phase change in cycles per glyph for the horizontal component.
        frequency: f32,
        /// Horizontal oscillation rate in cycles per second.
        speed: f32,
    },
    /// Oscillates the opacity of the entire run.
    Pulse {
        /// Lowest opacity multiplier, clamped to `0..=1`.
        min_alpha: f32,
        /// Pulse rate in cycles per second.
        speed: f32,
    },
    /// A repeating fade-in sweep. Speed is glyphs per second, and `span_chars` controls its ramp.
    Fade {
        /// Travel in glyphs per second. Negative values reverse the sweep.
        speed: f32,
        /// Positive width of the alpha ramp in glyphs.
        span_chars: f32,
    },
    /// Cycles glyph ink through the hue wheel while preserving its alpha.
    Rainbow {
        /// Time-dependent hue shift in cycles per second.
        speed: f32,
        /// Hue shift between glyphs in cycles per glyph.
        frequency: f32,
    },
    /// Picks deterministic pseudo-random offsets at discrete time steps.
    Jitter {
        /// Maximum displacement per axis in logical pixels.
        amplitude: f32,
        /// Number of new offset samples per second.
        rate_hz: f32,
    },
}

impl TextEffect {
    fn valid(self) -> bool {
        match self {
            Self::Wave {
                amplitude,
                frequency,
                speed,
            }
            | Self::Shake {
                amplitude,
                frequency,
                speed,
            } => amplitude.is_finite() && frequency.is_finite() && speed.is_finite(),
            Self::Pulse { min_alpha, speed } => min_alpha.is_finite() && speed.is_finite(),
            Self::Fade { speed, span_chars } => {
                speed.is_finite() && span_chars.is_finite() && span_chars > 0.0
            }
            Self::Rainbow { speed, frequency } => speed.is_finite() && frequency.is_finite(),
            Self::Jitter { amplitude, rate_hz } => {
                amplitude.is_finite() && rate_hz.is_finite() && rate_hz >= 0.0
            }
        }
    }

    fn animated(self) -> bool {
        self.valid()
            && match self {
                Self::Wave {
                    amplitude, speed, ..
                }
                | Self::Shake {
                    amplitude, speed, ..
                } => amplitude != 0.0 && speed != 0.0,
                Self::Pulse { min_alpha, speed } => min_alpha < 1.0 && speed != 0.0,
                Self::Fade { speed, .. } | Self::Rainbow { speed, .. } => speed != 0.0,
                Self::Jitter { amplitude, rate_hz } => amplitude != 0.0 && rate_hz > 0.0,
            }
    }

    pub(super) fn displacement(self) -> f32 {
        match self {
            Self::Wave { amplitude, .. }
            | Self::Shake { amplitude, .. }
            | Self::Jitter { amplitude, .. }
                if amplitude.is_finite() =>
            {
                amplitude.abs()
            }
            _ => 0.0,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct EffectSample {
    pub(super) effect: TextEffect,
    seconds: f64,
}

impl EffectSample {
    pub(super) fn new(effect: TextEffect, time: Duration) -> Option<Self> {
        effect.valid().then_some(Self {
            effect,
            seconds: time.as_secs_f64(),
        })
    }

    pub(super) fn offset(self, index: usize) -> [f32; 2] {
        match self.effect {
            TextEffect::Wave {
                amplitude,
                frequency,
                speed,
            } => {
                let phase = self.phase(index, speed, frequency);
                [0.0, amplitude * (phase * TAU).sin() as f32]
            }
            TextEffect::Shake {
                amplitude,
                frequency,
                speed,
            } => {
                let phase = self.phase(index, speed, frequency) * TAU;
                [
                    amplitude * phase.sin() as f32,
                    amplitude * (phase * 2.0).cos() as f32,
                ]
            }
            TextEffect::Jitter { amplitude, rate_hz } => {
                let step = (self.seconds * f64::from(rate_hz)).floor() as u64;
                let sample = jitter_hash(index as u64, step);
                [sample as u32, (sample >> 32) as u32]
                    .map(|bits| amplitude * ((bits >> 8) as f32 / 8_388_608.0 - 1.0))
            }
            _ => [0.0; 2],
        }
    }

    pub(super) fn ink(self, index: usize, count: usize, fill: Color) -> (Color, f32) {
        match self.effect {
            TextEffect::Pulse { min_alpha, speed } => {
                let phase = self.phase(0, speed, 0.0) * TAU;
                let min_alpha = min_alpha.clamp(0.0, 1.0);
                (
                    fill,
                    min_alpha + (1.0 - min_alpha) * (0.5 + 0.5 * phase.cos() as f32),
                )
            }
            TextEffect::Fade { speed, span_chars } if speed != 0.0 => {
                let span = f64::from(span_chars);
                let period = count as f64 + span;
                let elapsed = self.seconds * f64::from(speed.abs());
                let travel = if elapsed.is_finite() && period.is_finite() && period > 0.0 {
                    elapsed.rem_euclid(period)
                } else {
                    0.0
                };
                let distance = if speed < 0.0 {
                    count.saturating_sub(1).saturating_sub(index)
                } else {
                    index
                };
                (
                    fill,
                    ((travel - distance as f64) / span).clamp(0.0, 1.0) as f32,
                )
            }
            TextEffect::Rainbow { speed, frequency } => {
                let hue = self.phase(index, speed, frequency) as f32;
                let [red, green, blue] = [0.0, 4.0, 2.0]
                    .map(|shift| (((hue * 6.0 + shift) % 6.0 - 3.0).abs() - 1.0).clamp(0.0, 1.0));
                (Color::from_srgb(red, green, blue, fill.a), 1.0)
            }
            _ => (fill, 1.0),
        }
    }

    pub(super) fn run_ink(
        self,
        range: &std::ops::Range<usize>,
        count: usize,
        fill: Color,
    ) -> (Color, f32) {
        match self.effect {
            TextEffect::Fade { speed, .. } => {
                let leading = if speed < 0.0 {
                    range.end.saturating_sub(1)
                } else {
                    range.start
                };
                self.ink(leading, count, fill)
            }
            TextEffect::Rainbow { .. } => {
                let [red, green, blue, _] = self.ink(range.start, count, fill).0.to_array();
                (
                    Color::from_linear(red.max(0.25), green.max(0.25), blue.max(0.25), fill.a),
                    1.0,
                )
            }
            _ => self.ink(range.start, count, fill),
        }
    }

    fn phase(self, index: usize, speed: f32, frequency: f32) -> f64 {
        let raw = self.seconds * f64::from(speed) + index as f64 * f64::from(frequency);
        if raw.is_finite() {
            raw.rem_euclid(1.0)
        } else {
            0.0
        }
    }
}

fn jitter_hash(index: u64, step: u64) -> u64 {
    let bits = index.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(step);
    let bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    bits ^ (bits >> 31)
}

impl UiTree {
    /// Installs or removes a paint callback without invalidating shaping.
    /// Returns an error for a stale node ID.
    pub fn set_text_glyph_modifier(
        &mut self,
        id: NodeId,
        modifier: Option<TextGlyphModifier>,
    ) -> Result<bool, crate::TreeError> {
        self.kind(id).ok_or(crate::TreeError::MissingNode)?;
        self.note(id, Caps::TEXT);
        if !crate::tree::update_sparse(&mut self.text_glyph_modifiers, id, modifier) {
            return Ok(false);
        }
        self.track_text_effect(
            id,
            self.text_style(id)
                .is_some_and(|style| style.text_effect.is_some()),
        );
        self.layout.invalidate_text_envelope(id);
        self.ink_extent_changed(id);
        self.mark_dirty(id, DirtyFlags::PAINT);
        Ok(true)
    }

    pub(crate) fn glyph_modifier_displacement(&self, id: NodeId) -> f32 {
        self.text_glyph_modifier(id)
            .map_or(0., TextGlyphModifier::max_displacement)
    }

    /// Updates a paint-only range without touching text geometry or animation scheduling.
    pub fn set_text_modifier_range(
        &mut self,
        id: NodeId,
        modifier: Option<TextModifierRange>,
    ) -> bool {
        if self.text_content(id).is_none()
            || self
                .text_style(id)
                .and_then(|style| style.text_modifier_range)
                == modifier
        {
            return false;
        }
        self.note(id, Caps::TEXT);
        let Some(entry) = self.text_styles.entry(id) else {
            return false;
        };
        entry.or_default().text_modifier_range = modifier;
        self.mark_dirty(id, DirtyFlags::PAINT);
        true
    }

    pub(crate) fn has_text_effect_work(&self) -> bool {
        !self.reduced_motion()
            && self
                .text_effect_nodes
                .iter()
                .any(|&id| self.text_effect_visible(id, true))
    }

    pub(crate) fn invalidate_visible_text_effects(&mut self, animated_only: bool) -> bool {
        let nodes = std::mem::take(&mut self.text_effect_nodes);
        let mut changed = false;
        for &id in &nodes {
            if self.text_effect_visible(id, animated_only) {
                self.mark_dirty(id, DirtyFlags::PAINT);
                changed = true;
            }
        }
        self.text_effect_nodes = nodes;
        changed
    }

    pub(crate) fn text_effect_visible(&self, id: NodeId, animated_only: bool) -> bool {
        let presentation = self.display_presentation(id);
        let active_effect = self
            .text_style(id)
            .and_then(|style| style.text_effect)
            .is_some_and(|effect| !animated_only || effect.animated());
        let active_modifier = self
            .text_glyph_modifier(id)
            .is_some_and(TextGlyphModifier::is_animated)
            && !presentation.is_private();
        if !(active_effect || active_modifier) || !self.has_painted_text_branch(id) {
            return false;
        }
        let Some(content) = self.shaping_text_content(id) else {
            return false;
        };
        let (text, rich) = match content {
            super::TextContent::Plain(text) => (text, None),
            super::TextContent::Rich(rich) => (rich.text.as_str(), Some(rich)),
        };
        let Some(bounds) = self.bounds(id) else {
            return false;
        };
        if bounds.width <= 0.0 || bounds.height <= 0.0 {
            return false;
        }
        let style = self.text_layout_inputs(id).1;
        let foreground = self.node_foreground(id);
        let bounds = bounds.outset(Default::default(), self.glyph_modifier_displacement(id));
        let limit = presentation
            .reveal_allowed()
            .then(|| style.reveal_limit(text))
            .flatten();
        let has_ink = if let Some(hint) =
            TextPresentation::placeholder(self.text_edit(id), self.authored_semantics(id))
        {
            !hint.trim().is_empty()
                && visible_ink(style, style.placeholder_color.unwrap_or(foreground))
        } else {
            !text[..limit.unwrap_or(text.len())].trim().is_empty()
                && (visible_ink(style, foreground)
                    || rich.is_some_and(|rich| {
                        rich.spans
                            .iter()
                            .any(|span| span.color.is_some_and(|color| color.a > 0.0))
                    }))
        };
        has_ink
            && self
                .placement_viewport(self.interaction_root(id))
                .is_some_and(|viewport| self.visible_anchor_rect(id, bounds, viewport).is_some())
    }

    pub(super) fn has_painted_text_branch(&self, id: NodeId) -> bool {
        self.surface_ancestors(id).all(|node| {
            self.eligibility(node).is_painted() && self.styles.flags[node].opacity > 0.0
        })
    }

    pub(super) fn glyph_effect(&self, style: ResolvedTextStyle<'_>) -> Option<EffectSample> {
        if self.reduced_motion() {
            return None;
        }
        EffectSample::new(style.text_effect?, self.motion.text_effect_time)
    }
}

fn visible_ink(style: ResolvedTextStyle<'_>, color: Color) -> bool {
    color.a > 0.0
        || style.shadow.is_some_and(|shadow| shadow.color.a > 0.0)
        || style
            .stroke
            .is_some_and(|stroke| stroke.color.a > 0.0 && stroke.width > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_effect_reverse_fade_and_extreme_time_stay_finite_without_underflow() {
        let white = Color::from_srgb(1.0, 1.0, 1.0, 1.0);
        let reverse_fade = EffectSample::new(
            TextEffect::Fade {
                speed: -8.0,
                span_chars: 2.0,
            },
            Duration::from_secs(1),
        )
        .unwrap();
        let (color, alpha) = reverse_fade.ink(5, 0, white);
        assert!(color.a.is_finite() && alpha.is_finite());
        let (color, alpha) = reverse_fade.run_ink(&(0..0), 0, white);
        assert!(color.a.is_finite() && alpha.is_finite());

        let rainbow = EffectSample::new(
            TextEffect::Rainbow {
                speed: f32::MAX,
                frequency: 0.25,
            },
            Duration::MAX,
        )
        .unwrap();
        let (color, alpha) = rainbow.ink(0, 4, white);
        assert!(color.to_array().into_iter().all(f32::is_finite));
        assert!(alpha.is_finite());

        let wave = EffectSample::new(
            TextEffect::Wave {
                amplitude: 4.0,
                frequency: 0.2,
                speed: f32::MAX,
            },
            Duration::MAX,
        )
        .unwrap();
        assert!(wave.offset(0).into_iter().all(f32::is_finite));
    }
}
