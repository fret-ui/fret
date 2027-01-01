use bitflags::bitflags;
use fret_render::Color;
use smallvec::SmallVec;

use super::{FontStyle, TextStyle};
use crate::{UiValue, value::update};

/// OpenType feature tags paired with their unsigned setting values.
pub type FontFeatureSettings = SmallVec<[([u8; 4], u16); 2]>;
/// OpenType variable font axis tags paired with their design-space coordinates.
pub type FontVariationSettings = SmallVec<[([u8; 4], f32); 2]>;

/// An offset copy of glyph ink painted underneath the text.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct TextShadow {
    /// Horizontal and vertical displacement in logical pixels.
    pub offset: [f32; 2],
    /// Ink of the offset glyphs.
    pub color: Color,
}

impl TextShadow {
    /// Pairs a logical shadow offset with its ink.
    pub const fn new(offset: [f32; 2], color: Color) -> Self {
        Self { offset, color }
    }
}

impl Default for TextShadow {
    fn default() -> Self {
        Self {
            offset: [0.0; 2],
            color: Color::TRANSPARENT,
        }
    }
}

/// Outline drawn around the shaped glyphs.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct TextStroke {
    /// Full outline thickness in logical pixels.
    pub width: f32,
    /// Ink of the glyph outline.
    pub color: Color,
}

impl TextStroke {
    /// Pairs a logical stroke width with its ink.
    pub const fn new(width: f32, color: Color) -> Self {
        Self { width, color }
    }
}

impl Default for TextStroke {
    fn default() -> Self {
        Self {
            width: 0.0,
            color: Color::BLACK,
        }
    }
}

bitflags! {
    /// Lines that can be painted together as text decoration.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
    pub struct TextDecorationLine: u8 {
        /// Line below the text baseline.
        const UNDERLINE = 1 << 0;
        /// Line through the body of the glyphs.
        const LINE_THROUGH = 1 << 1;
        /// Line above the glyphs near the top of the ascenders.
        const OVERLINE = 1 << 2;
    }
}

/// Pattern used to render underline text decorations and diagnostic squiggles.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum TextDecorationStyle {
    /// Standard flat solid stroke.
    #[default]
    Solid,
    /// Procedural anti-aliased sine-wave squiggle.
    Wavy,
    /// Procedural anti-aliased circular dots.
    Dotted,
    /// Procedural anti-aliased horizontal dashes.
    Dashed,
}

impl TextDecorationStyle {
    pub(crate) fn pattern_for_line(self, line: &mut fret_render::Rect) -> fret_render::QuadPattern {
        let thickness = line.height.max(1.0);
        line.height = match self {
            TextDecorationStyle::Wavy => (thickness * 3.0).max(3.5),
            TextDecorationStyle::Dotted | TextDecorationStyle::Dashed => (thickness * 1.5).max(2.0),
            TextDecorationStyle::Solid => thickness,
        };
        self.to_quad_pattern(None, Some(thickness))
    }

    /// Converts this underline style into a backend-neutral [`fret_render::QuadPattern`].
    #[must_use]
    pub fn to_quad_pattern(
        self,
        wavelength_or_period: Option<f32>,
        thickness: Option<f32>,
    ) -> fret_render::QuadPattern {
        use fret_render::QuadPattern;
        let period = wavelength_or_period.unwrap_or(0.0);
        let thickness = thickness.unwrap_or(0.0);
        match self {
            Self::Solid => QuadPattern::Solid,
            Self::Wavy => QuadPattern::WavyUnderline {
                wavelength: period,
                thickness,
            },
            Self::Dotted => QuadPattern::DottedUnderline { period, thickness },
            Self::Dashed => QuadPattern::DashedUnderline { period, thickness },
        }
    }
}

/// Decoration lines and optional overrides for their paint and font metrics.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct TextDecoration {
    /// Set of lines to draw along the text.
    pub line: TextDecorationLine,
    /// Visual pattern used for underline strokes (`Solid`, `Wavy`, `Dotted`, `Dashed`).
    pub style: TextDecorationStyle,
    /// Decoration ink. `None` follows the foreground color.
    pub color: Option<Color>,
    /// Line thickness in logical pixels. `None` uses the font metrics.
    pub thickness: Option<f32>,
    /// Distance from the baseline, below for underline and above for line-through.
    /// Overline follows the top of the line's ascenders.
    pub offset: Option<f32>,
}

impl TextDecoration {
    /// Creates a decoration with `line` flags and default style/metrics.
    #[must_use]
    pub const fn new(line: TextDecorationLine) -> Self {
        Self {
            line,
            style: TextDecorationStyle::Solid,
            color: None,
            thickness: None,
            offset: None,
        }
    }

    /// Creates an underline decoration with the given [`TextDecorationStyle`].
    #[must_use]
    pub const fn underline(style: TextDecorationStyle) -> Self {
        Self {
            line: TextDecorationLine::UNDERLINE,
            style,
            color: None,
            thickness: None,
            offset: None,
        }
    }

    /// Configures this decoration using a builder closure.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Sets the underline stroke pattern (`Solid`, `Wavy`, `Dotted`, or `Dashed`).
    #[must_use]
    pub const fn with_style(mut self, style: TextDecorationStyle) -> Self {
        self.style = style;
        self
    }

    /// Sets an explicit decoration ink override.
    #[must_use]
    pub const fn with_color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    /// Sets an explicit decoration thickness in logical pixels.
    #[must_use]
    pub const fn with_thickness(mut self, thickness: f32) -> Self {
        self.thickness = Some(thickness);
        self
    }

    /// Sets an explicit baseline offset in logical pixels.
    #[must_use]
    pub const fn with_offset(mut self, offset: f32) -> Self {
        self.offset = Some(offset);
        self
    }
}

/// Sparse per-node decoration overrides that inherit from containers to descendant text leaves.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TextDecorationOverride {
    /// Explicit line mask (`Some(TextDecorationLine::empty())` clears inherited lines).
    pub line: Option<TextDecorationLine>,
    /// Explicit underline stroke pattern.
    pub style: Option<TextDecorationStyle>,
    /// Explicit decoration ink override.
    pub color: Option<Color>,
    /// Explicit line thickness in logical pixels.
    pub thickness: Option<f32>,
    /// Explicit baseline offset in logical pixels.
    pub offset: Option<f32>,
}

impl TextDecorationOverride {
    /// Reports whether every override field is unset.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.line.is_none()
            && self.style.is_none()
            && self.color.is_none()
            && self.thickness.is_none()
            && self.offset.is_none()
    }

    /// Sanitizes non-finite and negative thickness values into valid paint parameters.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.thickness = self.thickness.filter(|v| v.is_finite()).map(|v| v.max(0.0));
        self.offset = self.offset.filter(|v| v.is_finite());
        self
    }
}

impl TextStyle {
    pub(super) fn update_effect(&mut self, name: &str, value: &UiValue) -> Option<bool> {
        let reset = *value == UiValue::Null;
        let color = || value.as_color();
        let pixels = || value.pixel_scalar();
        let nonnegative = || pixels().filter(|&px| px >= 0.0);
        Some(match name {
            "text-shadow-offset-x" | "text-shadow-offset-y" | "text-shadow-color" => {
                let mut shadow = self.shadow.unwrap_or_default();
                if name == "text-shadow-color" {
                    shadow.color = if reset { Color::TRANSPARENT } else { color()? };
                } else {
                    let axis = usize::from(name == "text-shadow-offset-y");
                    shadow.offset[axis] = if reset { 0.0 } else { pixels()? };
                }
                update(
                    &mut self.shadow,
                    (shadow != TextShadow::default()).then_some(shadow),
                )
            }
            "text-stroke-width" | "text-stroke-color" => {
                let mut stroke = self.stroke.unwrap_or_default();
                if name == "text-stroke-width" {
                    stroke.width = if reset { 0.0 } else { nonnegative()? };
                } else {
                    stroke.color = if reset { Color::BLACK } else { color()? };
                }
                update(
                    &mut self.stroke,
                    (stroke != TextStroke::default()).then_some(stroke),
                )
            }
            "text-decoration" => update(
                &mut self.decoration.line,
                if reset {
                    TextDecorationLine::empty()
                } else {
                    decoration_line(value.as_str()?)?
                },
            ),
            "text-decoration-color" => update(
                &mut self.decoration.color,
                if reset { None } else { Some(color()?) },
            ),
            "text-decoration-style" => update(
                &mut self.decoration.style,
                if reset {
                    TextDecorationStyle::Solid
                } else {
                    decoration_style(value.as_str()?)?
                },
            ),
            "text-decoration-thickness" => update(
                &mut self.decoration.thickness,
                if reset { None } else { Some(nonnegative()?) },
            ),
            "text-underline-offset" => update(
                &mut self.decoration.offset,
                if reset { None } else { Some(pixels()?) },
            ),
            _ => return None,
        })
    }
}

fn decoration_style(value: &str) -> Option<TextDecorationStyle> {
    match value.trim() {
        "solid" => Some(TextDecorationStyle::Solid),
        "wavy" => Some(TextDecorationStyle::Wavy),
        "dotted" => Some(TextDecorationStyle::Dotted),
        "dashed" => Some(TextDecorationStyle::Dashed),
        _ => None,
    }
}

fn decoration_line(value: &str) -> Option<TextDecorationLine> {
    use TextDecorationLine as Line;
    if value.trim() == "none" {
        return Some(Line::empty());
    }
    let mut lines = Line::empty();
    for line in value.split_whitespace() {
        lines |= match line {
            "underline" => Line::UNDERLINE,
            "line-through" => Line::LINE_THROUGH,
            "overline" => Line::OVERLINE,
            _ => return None,
        };
    }
    (!lines.is_empty()).then_some(lines)
}

pub(super) fn font_style(value: &UiValue) -> Option<FontStyle> {
    let mut words = value.as_str()?.split_whitespace();
    let style = match words.next()? {
        "normal" => FontStyle::Normal,
        "italic" => FontStyle::Italic,
        "oblique" => {
            let angle = if let Some(degrees) = words.next() {
                Some(finite(degrees.strip_suffix("deg")?)?)
            } else {
                None
            };
            FontStyle::Oblique(angle)
        }
        _ => return None,
    };
    words.next().is_none().then_some(style)
}

pub(super) fn font_features(value: &UiValue) -> Option<FontFeatureSettings> {
    parse_settings(value, |setting| {
        if let Some((key, value)) = setting.split_once('=') {
            Some((tag(key.trim())?, value.trim().parse().ok()?))
        } else {
            Some((tag(setting)?, 1))
        }
    })
}

pub(super) fn font_variations(value: &UiValue) -> Option<FontVariationSettings> {
    parse_settings(value, |setting| {
        let mut words = setting.split_whitespace();
        let axis = tag(words.next()?)?;
        let value = finite(words.next()?)?;
        words.next().is_none().then_some((axis, value))
    })
}

fn parse_settings<T, A: smallvec::Array<Item = ([u8; 4], T)>>(
    value: &UiValue,
    parse: impl Fn(&str) -> Option<([u8; 4], T)>,
) -> Option<SmallVec<A>> {
    let source = value.as_str()?.trim();
    let mut settings = SmallVec::<A>::new();
    if !matches!(source, "" | "normal") {
        for setting in source.split(',') {
            let (tag, value) = parse(setting.trim())?;
            if let Some(existing) = settings.iter_mut().find(|entry| entry.0 == tag) {
                existing.1 = value;
            } else {
                settings.push((tag, value));
            }
        }
    }
    Some(settings)
}

fn tag(tag: &str) -> Option<[u8; 4]> {
    let tag: [u8; 4] = tag.as_bytes().try_into().ok()?;
    tag.iter().all(u8::is_ascii_graphic).then_some(tag)
}

fn finite(value: &str) -> Option<f32> {
    let value: f32 = value.parse().ok()?;
    value.is_finite().then_some(value)
}
