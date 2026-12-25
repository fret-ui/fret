//! Decoration specifications for syntax marks, diagnostic squiggles, line highlights, and inlays.

use std::sync::{Arc, LazyLock};

static EMPTY_ARC_STR: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from(""));

use fret_core::text::{InlayDecoration, LineDecoration, MarkDecoration, TextDecorationStyle};
use fret_render::Color;

use crate::change::{ChangeDesc, MapAssoc};

/// Underline stroke pattern for mark decorations.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum UnderlineStyle {
    /// Flat solid underline.
    #[default]
    Solid,
    /// Procedural anti-aliased sine-wave diagnostic squiggle.
    Wavy,
    /// Procedural anti-aliased circular-dot underline.
    Dotted,
    /// Procedural anti-aliased dashed underline.
    Dashed,
}

impl From<UnderlineStyle> for TextDecorationStyle {
    fn from(style: UnderlineStyle) -> Self {
        match style {
            UnderlineStyle::Solid => Self::Solid,
            UnderlineStyle::Wavy => Self::Wavy,
            UnderlineStyle::Dotted => Self::Dotted,
            UnderlineStyle::Dashed => Self::Dashed,
        }
    }
}

/// Trait implemented by range values stored inside [`crate::RangeSet`].
pub trait RangeValue: Clone {
    /// Whether an insertion right at `from` stays inside the range.
    fn inclusive_start(&self) -> bool {
        false
    }

    /// Whether an insertion right at `to` stays inside the range.
    fn inclusive_end(&self) -> bool {
        false
    }

    /// Whether this value represents a zero-length point range (`from == to`).
    fn is_point(&self) -> bool {
        false
    }

    /// Sort/bias tie-breaker at equal start offsets (`< 0` before, `>= 0` after).
    fn start_side(&self) -> i32 {
        0
    }

    /// Maps `[from, to]` through `changes`, returning `None` if the entry should be dropped.
    fn map_range(&self, from: usize, to: usize, changes: &ChangeDesc) -> Option<(usize, usize)> {
        if self.is_point() {
            let assoc = if self.start_side() < 0 {
                MapAssoc::BeforeReset
            } else {
                MapAssoc::AfterReset
            };
            let pos = changes.map_pos_opt(from, assoc)?;
            Some((pos, pos))
        } else {
            changes.map_range(from, to, self.inclusive_start(), self.inclusive_end())
        }
    }
}

/// Visual specification for a syntax or diagnostic mark spanning a byte range.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct MarkDecorationSpec {
    /// Optional foreground ink override.
    pub foreground: Option<Color>,
    /// Optional background highlight color.
    pub background: Option<Color>,
    /// Optional underline pattern (solid, wavy, dotted, dashed).
    pub underline: Option<UnderlineStyle>,
    /// Optional underline color (defaults to `foreground` or node foreground).
    pub underline_color: Option<Color>,
    /// Optional underline stroke thickness in logical pixels.
    pub underline_thickness: Option<f32>,
    /// Optional wave wavelength or dot/dash period in logical pixels.
    pub underline_wavelength: Option<f32>,
    /// Whether edits inserted right at `from` expand the mark leftward.
    pub inclusive_start: bool,
    /// Whether edits inserted right at `to` expand the mark rightward.
    pub inclusive_end: bool,
}

impl MarkDecorationSpec {
    /// Configures the mark specification using a builder closure.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Converts into a `fret-core` [`MarkDecoration`] covering `from..to`.
    #[must_use]
    pub fn to_core_mark(&self, from: usize, to: usize) -> MarkDecoration {
        MarkDecoration::new(from..to).with(|mark| {
            mark.foreground = self.foreground;
            mark.background = self.background;
            mark.underline = self.underline.map(TextDecorationStyle::from);
            mark.underline_color = self.underline_color;
            mark.underline_thickness = self.underline_thickness;
            mark.underline_wavelength = self.underline_wavelength;
        })
    }
}

/// Visual specification for a full-width line highlight and optional gutter stripe.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct LineDecorationSpec {
    /// Full-width line background tint.
    pub background: Option<Color>,
    /// Optional leading-edge gutter accent color.
    pub gutter_accent: Option<Color>,
    /// Accent stripe width in logical pixels (non-positive defaults to `2.0`).
    pub gutter_accent_width: f32,
}

impl LineDecorationSpec {
    /// Configures the line specification using a builder closure.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Converts into a `fret-core` [`LineDecoration`] anchored at source `byte_offset`.
    #[must_use]
    pub fn to_core_line(self, byte_offset: usize) -> LineDecoration {
        LineDecoration::new(byte_offset).with(|line| {
            line.background = self.background;
            line.gutter_accent = self.gutter_accent;
            line.gutter_accent_width = self.gutter_accent_width;
        })
    }

    /// Converts into a `fret-core` [`LineDecoration`] covering an explicit logical line byte `range`.
    #[must_use]
    pub fn to_core_line_range(self, range: std::ops::Range<usize>) -> LineDecoration {
        LineDecoration::for_range(range).with(|line| {
            line.background = self.background;
            line.gutter_accent = self.gutter_accent;
            line.gutter_accent_width = self.gutter_accent_width;
        })
    }
}

/// Visual appearance of an inline inlay hint pill.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct InlayVisual {
    /// Shared UTF-8 label text (`Arc<str>` ensures `0 B` cloning during projection).
    pub label: Arc<str>,
    /// Muted pill background fill.
    pub fill: Color,
    /// Subtle pill border color (`a == 0` omits border).
    pub border: Color,
    /// Label foreground ink.
    pub ink: Color,
    /// Pill corner radius in logical pixels.
    pub radius: f32,
}

impl Default for InlayVisual {
    fn default() -> Self {
        Self {
            label: Arc::clone(&EMPTY_ARC_STR),
            fill: Color::TRANSPARENT,
            border: Color::TRANSPARENT,
            ink: Color::WHITE,
            radius: 3.0,
        }
    }
}

impl InlayVisual {
    /// Creates an inlay visual with shared `label`, `fill`, and `ink`.
    #[must_use]
    pub fn new(label: impl Into<Arc<str>>, fill: Color, ink: Color) -> Self {
        Self {
            label: label.into(),
            fill,
            border: Color::TRANSPARENT,
            ink,
            radius: 3.0,
        }
    }

    /// Configures the inlay visual using a builder closure.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
}

/// Point-anchored inline widget/inlay specification.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct WidgetDecorationSpec {
    /// Anchor side (`< 0` before the byte offset, `>= 0` after the byte offset).
    pub side: i8,
    /// Visual inlay pill parameters.
    pub visual: InlayVisual,
}

impl WidgetDecorationSpec {
    /// Converts into a `fret-core` [`InlayDecoration`] anchored at `byte_offset` (`0 B` clone).
    #[must_use]
    pub fn to_core_inlay(&self, byte_offset: usize) -> InlayDecoration {
        InlayDecoration::new(byte_offset, Arc::clone(&self.visual.label)).with(|inlay| {
            inlay.fill = self.visual.fill;
            inlay.border = self.visual.border;
            inlay.ink = self.visual.ink;
            inlay.radius = self.visual.radius;
            inlay.side = self.side;
        })
    }
}

/// CodeMirror-style editor decoration stored inside a [`crate::RangeSet`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Decoration {
    /// Span-level foreground/background/underline mark.
    Mark(MarkDecorationSpec),
    /// Line-level background highlight and optional gutter accent (point anchored on the line).
    Line(LineDecorationSpec),
    /// Inline ghost/inlay hint pill (point anchored at a UTF-8 byte offset).
    Widget(WidgetDecorationSpec),
}

impl Decoration {
    /// Creates a syntax foreground color mark.
    #[must_use]
    pub fn syntax(foreground: Color) -> Self {
        Self::Mark(MarkDecorationSpec::default().with(|m| m.foreground = Some(foreground)))
    }

    /// Creates a wavy diagnostic underline mark (e.g. compiler error squiggle).
    #[must_use]
    pub fn wavy_underline(color: Color) -> Self {
        Self::Mark(MarkDecorationSpec::default().with(|m| {
            m.underline = Some(UnderlineStyle::Wavy);
            m.underline_color = Some(color);
        }))
    }

    /// Creates a dotted diagnostic underline mark (e.g. warning or hint).
    #[must_use]
    pub fn dotted_underline(color: Color) -> Self {
        Self::Mark(MarkDecorationSpec::default().with(|m| {
            m.underline = Some(UnderlineStyle::Dotted);
            m.underline_color = Some(color);
        }))
    }

    /// Creates a dashed underline mark.
    #[must_use]
    pub fn dashed_underline(color: Color) -> Self {
        Self::Mark(MarkDecorationSpec::default().with(|m| {
            m.underline = Some(UnderlineStyle::Dashed);
            m.underline_color = Some(color);
        }))
    }

    /// Creates a full-width line highlight decoration.
    #[must_use]
    pub fn line_highlight(background: Color) -> Self {
        Self::Line(LineDecorationSpec::default().with(|l| l.background = Some(background)))
    }

    /// Creates an inline inlay hint pill positioned after (`side = 1`) its byte anchor.
    #[must_use]
    pub fn inlay(label: impl Into<Arc<str>>, fill: Color, ink: Color) -> Self {
        Self::Widget(WidgetDecorationSpec {
            side: 1,
            visual: InlayVisual::new(label, fill, ink),
        })
    }
}

impl RangeValue for Decoration {
    fn inclusive_start(&self) -> bool {
        match self {
            Self::Mark(spec) => spec.inclusive_start,
            Self::Line(_) | Self::Widget(_) => false,
        }
    }

    fn inclusive_end(&self) -> bool {
        match self {
            Self::Mark(spec) => spec.inclusive_end,
            Self::Line(_) | Self::Widget(_) => false,
        }
    }

    fn is_point(&self) -> bool {
        matches!(self, Self::Line(_) | Self::Widget(_))
    }

    fn start_side(&self) -> i32 {
        match self {
            Self::Mark(_) => 0,
            Self::Line(_) => -1,
            Self::Widget(spec) => i32::from(spec.side),
        }
    }
}
