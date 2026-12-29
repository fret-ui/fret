use crate::*;
use fret_render::Color;
use std::sync::{Arc, LazyLock};
/// Complete visual palette for [`EditorView`], including syntax tokens and minimap.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct EditorTheme {
    /// Pinned scope background.
    pub sticky_scroll_bg: Color,
    /// Hovered header background.
    pub sticky_scroll_hover_bg: Color,
    /// Hairline under the final header.
    pub sticky_scroll_border: Color,
    /// Leading edge of the soft shadow.
    pub sticky_scroll_shadow: Color,
    /// Main code viewport background.
    pub background: Color,
    /// Default code foreground color.
    pub foreground: Color,
    /// Gutter background fill.
    pub gutter_background: Color,
    /// Vertical 1dp separator between gutter and code area.
    pub gutter_divider: Color,
    /// Resting line number ink.
    pub line_number: Color,
    /// Active-line number ink.
    pub line_number_active: Color,
    /// Resting fold chevron icon ink.
    pub fold_chevron: Color,
    /// Collapsed or active-line fold chevron icon ink.
    pub fold_chevron_active: Color,
    /// Fold placeholder pill (`…`) background.
    pub fold_placeholder_bg: Color,
    /// Fold placeholder pill (`…`) glyph ink.
    pub fold_placeholder_ink: Color,
    /// Active logical line highlight band in the code viewport.
    pub active_line_bg: Color,
    /// Active logical line emphasis tint in the gutter.
    pub active_line_gutter_bg: Color,
    /// Vertical indent guide hairline ink.
    pub indent_guide: Color,
    /// Primary selection range fill.
    pub selection_bg: Color,
    /// Secondary multi-cursor selection range fill.
    pub secondary_selection_bg: Color,
    /// Primary caret bar fill.
    pub caret_primary: Color,
    /// Secondary multi-cursor caret bar fill.
    pub caret_secondary: Color,
    /// Matching bracket background highlight.
    pub matching_bracket_bg: Color,
    /// Matching bracket subtle border.
    pub matching_bracket_border: Color,
    /// Non-active search match highlight fill.
    pub search_match_bg: Color,
    /// Active search match highlight fill.
    pub search_active_match_bg: Color,
    /// Active search match highlight border.
    pub search_active_match_border: Color,
    /// IME preedit composition underline ink.
    pub ime_preedit_underline: Color,
    /// Muted inline suggestion ink.
    pub ghost_text: Color,
    /// Background of a theme-aware inlay pill.
    pub inlay_fill: Color,
    /// Foreground of a theme-aware inlay pill.
    pub inlay_ink: Color,
    /// Git added gutter bar color.
    pub git_added: Color,
    /// Git modified gutter bar color.
    pub git_modified: Color,
    /// Git deleted gutter bar color.
    pub git_deleted: Color,
    /// Syntax color for keywords.
    pub syntax_keyword: Color,
    /// Syntax color for directives / attributes / macros.
    pub syntax_directive: Color,
    /// Syntax color for types / components.
    pub syntax_type: Color,
    /// Syntax color for token paths / JSON keys.
    pub syntax_token_ref: Color,
    /// Syntax color for strings / chars.
    pub syntax_string: Color,
    /// Syntax color for numbers / dimensions / hex colors.
    pub syntax_number: Color,
    /// Syntax color for comments.
    pub syntax_comment: Color,
    /// Syntax color for operators.
    pub syntax_operator: Color,
    /// Syntax color for punctuation / delimiters.
    pub syntax_punctuation: Color,
    /// Syntax color for ordinary identifiers.
    pub syntax_identifier: Color,
    /// Diagnostic error ink.
    pub syntax_error: Color,
    /// Diagnostic warning ink.
    pub syntax_warning: Color,
    /// Embedded minimap & overview ruler palette.
    pub minimap: MinimapTheme,
}

impl Default for EditorTheme {
    fn default() -> Self {
        Self::dark()
    }
}

impl EditorTheme {
    /// Default dark Studio editor theme.
    #[must_use]
    pub fn dark() -> Self {
        Self {
            sticky_scroll_bg: Color::from_srgb8(35, 37, 42, 255),
            sticky_scroll_hover_bg: Color::from_srgb8(46, 48, 54, 255),
            sticky_scroll_border: Color::from_srgb8(57, 59, 64, 255),
            sticky_scroll_shadow: Color::from_linear(0., 0., 0., 0.28),
            background: Color::from_srgb8(16, 19, 26, 255),
            foreground: Color::from_srgb8(226, 232, 242, 255),
            gutter_background: Color::from_srgb8(20, 24, 32, 255),
            gutter_divider: Color::from_srgb8(38, 44, 56, 255),
            line_number: Color::from_srgb8(102, 114, 134, 255),
            line_number_active: Color::from_srgb8(214, 224, 240, 255),
            fold_chevron: Color::from_srgb8(116, 128, 150, 255),
            fold_chevron_active: Color::from_srgb8(178, 198, 232, 255),
            fold_placeholder_bg: Color::from_srgb8(42, 50, 66, 255),
            fold_placeholder_ink: Color::from_srgb8(184, 200, 226, 255),
            active_line_bg: Color::from_srgb8(26, 32, 44, 255),
            active_line_gutter_bg: Color::from_srgb8(28, 35, 48, 255),
            indent_guide: Color::from_srgb8(42, 49, 64, 180),
            selection_bg: Color::from_srgb8(64, 118, 212, 92),
            secondary_selection_bg: Color::from_srgb8(82, 132, 204, 62),
            caret_primary: Color::from_srgb8(130, 188, 255, 255),
            caret_secondary: Color::from_srgb8(168, 148, 248, 230),
            matching_bracket_bg: Color::from_srgb8(82, 138, 220, 56),
            matching_bracket_border: Color::from_srgb8(120, 174, 245, 165),
            search_match_bg: Color::from_srgb8(230, 164, 62, 68),
            search_active_match_bg: Color::from_srgb8(245, 178, 66, 128),
            search_active_match_border: Color::from_srgb8(255, 208, 110, 230),
            inlay_fill: Color::from_srgb8(44, 58, 82, 255),
            inlay_ink: Color::from_srgb8(170, 202, 253, 255),
            ghost_text: Color::from_srgb8(144, 158, 182, 185),
            ime_preedit_underline: Color::from_srgb8(152, 204, 255, 255),
            git_added: Color::from_srgb8(92, 196, 130, 230),
            git_modified: Color::from_srgb8(98, 166, 246, 230),
            git_deleted: Color::from_srgb8(240, 102, 116, 230),
            syntax_keyword: Color::from_srgb8(213, 160, 255, 255),
            syntax_directive: Color::from_srgb8(196, 148, 255, 255),
            syntax_type: Color::from_srgb8(115, 205, 255, 255),
            syntax_token_ref: Color::from_srgb8(117, 224, 215, 255),
            syntax_string: Color::from_srgb8(171, 219, 137, 255),
            syntax_number: Color::from_srgb8(255, 190, 128, 255),
            syntax_comment: Color::from_srgb8(136, 150, 168, 255),
            syntax_operator: Color::from_srgb8(186, 202, 226, 255),
            syntax_punctuation: Color::from_srgb8(174, 188, 210, 255),
            syntax_identifier: Color::from_srgb8(226, 232, 242, 255),
            syntax_error: Color::from_srgb8(255, 100, 110, 255),
            syntax_warning: Color::from_srgb8(255, 199, 90, 255),
            minimap: MinimapTheme::dark(),
        }
    }

    /// Light Studio editor theme.
    #[must_use]
    pub fn light() -> Self {
        Self {
            sticky_scroll_bg: Color::from_srgb8(247, 248, 250, 255),
            sticky_scroll_hover_bg: Color::from_srgb8(233, 236, 242, 255),
            sticky_scroll_border: Color::from_srgb8(211, 213, 219, 255),
            sticky_scroll_shadow: Color {
                a: 0.10,
                ..Color::from_srgb8(15, 23, 42, 255)
            },
            background: Color::from_srgb8(252, 253, 255, 255),
            foreground: Color::from_srgb8(28, 34, 46, 255),
            gutter_background: Color::from_srgb8(245, 247, 251, 255),
            gutter_divider: Color::from_srgb8(218, 224, 234, 255),
            line_number: Color::from_srgb8(128, 138, 156, 255),
            line_number_active: Color::from_srgb8(36, 44, 60, 255),
            fold_chevron: Color::from_srgb8(112, 122, 140, 255),
            fold_chevron_active: Color::from_srgb8(36, 52, 82, 255),
            fold_placeholder_bg: Color::from_srgb8(228, 234, 244, 255),
            fold_placeholder_ink: Color::from_srgb8(64, 78, 102, 255),
            active_line_bg: Color::from_srgb8(238, 243, 252, 255),
            active_line_gutter_bg: Color::from_srgb8(232, 238, 249, 255),
            indent_guide: Color::from_srgb8(216, 222, 234, 210),
            selection_bg: Color::from_srgb8(56, 116, 224, 62),
            secondary_selection_bg: Color::from_srgb8(82, 134, 224, 42),
            caret_primary: Color::from_srgb8(24, 92, 214, 255),
            caret_secondary: Color::from_srgb8(112, 64, 206, 230),
            matching_bracket_bg: Color::from_srgb8(60, 120, 224, 42),
            matching_bracket_border: Color::from_srgb8(42, 100, 206, 155),
            search_match_bg: Color::from_srgb8(245, 186, 62, 82),
            search_active_match_bg: Color::from_srgb8(238, 148, 36, 138),
            search_active_match_border: Color::from_srgb8(186, 102, 10, 235),
            inlay_fill: Color::from_srgb8(230, 237, 247, 255),
            inlay_ink: Color::from_srgb8(51, 65, 85, 255),
            ghost_text: Color::from_srgb8(80, 95, 120, 180),
            ime_preedit_underline: Color::from_srgb8(24, 92, 214, 255),
            git_added: Color::from_srgb8(42, 156, 88, 230),
            git_modified: Color::from_srgb8(42, 118, 218, 230),
            git_deleted: Color::from_srgb8(212, 54, 68, 230),
            syntax_keyword: Color::from_srgb8(0, 51, 179, 255),
            syntax_directive: Color::from_srgb8(120, 52, 174, 255),
            syntax_type: Color::from_srgb8(0, 98, 122, 255),
            syntax_token_ref: Color::from_srgb8(14, 116, 144, 255),
            syntax_string: Color::from_srgb8(6, 125, 23, 255),
            syntax_number: Color::from_srgb8(23, 80, 235, 255),
            syntax_comment: Color::from_srgb8(112, 124, 142, 255),
            syntax_operator: Color::from_srgb8(66, 78, 98, 255),
            syntax_punctuation: Color::from_srgb8(82, 94, 114, 255),
            syntax_identifier: Color::from_srgb8(28, 34, 46, 255),
            syntax_error: Color::from_srgb8(214, 42, 56, 255),
            syntax_warning: Color::from_srgb8(194, 124, 14, 255),
            minimap: MinimapTheme::light(),
        }
    }

    /// High-contrast accessible editor theme.
    #[must_use]
    pub fn high_contrast() -> Self {
        Self::dark().with(|t| {
            t.background = Color::from_srgb8(0, 0, 0, 255);
            t.foreground = Color::from_srgb8(255, 255, 255, 255);
            t.gutter_background = Color::from_srgb8(8, 10, 14, 255);
            t.gutter_divider = Color::from_srgb8(140, 164, 200, 255);
            t.line_number = Color::from_srgb8(198, 212, 235, 255);
            t.line_number_active = Color::from_srgb8(255, 255, 255, 255);
            t.caret_primary = Color::from_srgb8(255, 232, 92, 255);
            t.selection_bg = Color::from_srgb8(82, 152, 255, 136);
            t.syntax_comment = Color::from_srgb8(176, 194, 214, 255);
        })
    }

    /// Edits theme colors via a builder closure.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Resolves the foreground color for a syntax token class.
    #[must_use]
    pub const fn syntax_color(&self, kind: HighlightTokenKind) -> Color {
        match kind {
            HighlightTokenKind::Keyword => self.syntax_keyword,
            HighlightTokenKind::Directive => self.syntax_directive,
            HighlightTokenKind::Type => self.syntax_type,
            HighlightTokenKind::TokenRef => self.syntax_token_ref,
            HighlightTokenKind::String => self.syntax_string,
            HighlightTokenKind::Number => self.syntax_number,
            HighlightTokenKind::Comment => self.syntax_comment,
            HighlightTokenKind::Operator => self.syntax_operator,
            HighlightTokenKind::Punctuation => self.syntax_punctuation,
            HighlightTokenKind::Identifier => self.syntax_identifier,
            HighlightTokenKind::DiagnosticError => self.syntax_error,
            HighlightTokenKind::DiagnosticWarning => self.syntax_warning,
            _ => self.foreground,
        }
    }

    /// Builds the [`Decoration`] for a syntax token class.
    #[must_use]
    pub fn syntax_decoration(&self, kind: HighlightTokenKind) -> Decoration {
        match kind {
            HighlightTokenKind::DiagnosticError => {
                Decoration::wavy_underline(palette_color(self.syntax_error))
            }
            HighlightTokenKind::DiagnosticWarning => {
                Decoration::wavy_underline(palette_color(self.syntax_warning))
            }
            other => Decoration::syntax(palette_color(self.syntax_color(other))),
        }
    }
}
/// A zero-width point with a full-line background and optional gutter accent.
pub fn line_highlight(color: Color) -> Decoration {
    let mut d = Decoration::default();
    let mut m = MetricStyle::default();
    m.inline_width = Some(0.);
    d.metrics = Some(m);
    d.paint.background = Some(palette_color(color));
    d
}
/// Encodes linear render ink as a headless sRGB palette value.
pub fn palette_color(c: Color) -> Rgba8 {
    let encode = |v: f32| {
        if v <= 0.0031308 {
            v * 12.92
        } else {
            1.055 * v.powf(1. / 2.4) - 0.055
        }
    };
    Rgba8::new([encode(c.r), encode(c.g), encode(c.b), c.a].map(|x| (x * 255.).round() as u8))
}
pub(crate) fn ink(color: Rgba8) -> Color {
    let [r, g, b, a] = color.0;
    Color::from_srgb8(r, g, b, a)
}
static EMPTY_ARC_STR: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from(""));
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
    /// Inside stroke width in logical pixels.
    pub border_width: f32,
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
            border_width: 1.,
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
            border_width: 1.,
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
