//! Studio palette colors shared by native and embedded dock painters.
use fret_render::Color;

/// Semantic subset of `@fret_ui/studio` used by dock chrome.
/// Hosts can override individual colors after choosing a preset.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct StudioChromeTokens {
    /// `surface.frame`
    pub surface_frame: Color,
    /// `surface.panel`
    pub surface_panel: Color,
    /// `surface.hover`
    pub surface_hover: Color,
    /// `surface.pressed`
    pub surface_pressed: Color,
    /// `surface.overlay`
    pub surface_overlay: Color,
    /// `text.primary`
    pub text_primary: Color,
    /// `text.secondary`
    pub text_secondary: Color,
    /// `text.on_accent`
    pub text_on_accent: Color,
    /// `accent.primary`
    pub accent_primary: Color,
    /// `accent.text`
    pub accent_text: Color,
    /// `border.strong`
    pub border_strong: Color,
    /// `border.focus`
    pub border_focus: Color,
    /// `border.default`
    pub border_default: Color,
    /// `shadow.overlay`
    pub shadow_overlay: Color,
    /// `dirty.indicator`
    pub dirty_indicator: Color,
}

impl Default for StudioChromeTokens {
    fn default() -> Self {
        Self::dark()
    }
}

impl StudioChromeTokens {
    /// Studio dark palette.
    pub fn dark() -> Self {
        Self {
            surface_frame: Color::from_srgb8(27, 27, 27, 255),
            surface_panel: Color::from_srgb8(33, 33, 33, 255),
            surface_hover: Color::from_srgb8(56, 56, 56, 255),
            surface_pressed: Color::from_srgb8(41, 41, 41, 255),
            surface_overlay: Color::from_srgb8(48, 48, 48, 255),
            text_primary: Color::from_srgb8(236, 236, 236, 255),
            text_secondary: Color::from_srgb8(180, 180, 180, 255),
            text_on_accent: Color::from_srgb8(255, 255, 255, 255),
            accent_primary: Color::from_srgb8(46, 111, 216, 255),
            accent_text: Color::from_srgb8(124, 180, 255, 255),
            border_strong: Color::from_srgb8(140, 140, 140, 255),
            border_focus: Color::from_srgb8(102, 166, 255, 255),
            border_default: Color::from_srgb8(67, 67, 67, 255),
            shadow_overlay: Color::from_srgb8(0, 0, 0, 102),
            dirty_indicator: Color::from_srgb8(255, 170, 144, 255),
        }
    }

    /// Studio slate dark palette.
    pub fn slate_dark() -> Self {
        Self {
            surface_frame: Color::from_srgb8(27, 27, 30, 255),
            surface_panel: Color::from_srgb8(33, 33, 37, 255),
            surface_hover: Color::from_srgb8(56, 56, 61, 255),
            surface_pressed: Color::from_srgb8(41, 41, 46, 255),
            surface_overlay: Color::from_srgb8(48, 48, 53, 255),
            text_primary: Color::from_srgb8(236, 236, 240, 255),
            text_secondary: Color::from_srgb8(178, 180, 190, 255),
            border_strong: Color::from_srgb8(140, 140, 152, 255),
            border_default: Color::from_srgb8(67, 67, 75, 255),
            ..Self::dark()
        }
    }

    /// Studio light palette.
    pub fn light() -> Self {
        Self {
            surface_frame: Color::from_srgb8(223, 223, 227, 255),
            surface_panel: Color::from_srgb8(236, 236, 239, 255),
            surface_hover: Color::from_srgb8(226, 226, 231, 255),
            surface_pressed: Color::from_srgb8(213, 213, 220, 255),
            surface_overlay: Color::from_srgb8(251, 251, 253, 255),
            text_primary: Color::from_srgb8(27, 27, 30, 255),
            text_secondary: Color::from_srgb8(82, 82, 91, 255),
            text_on_accent: Color::from_srgb8(255, 255, 255, 255),
            accent_primary: Color::from_srgb8(37, 99, 209, 255),
            accent_text: Color::from_srgb8(28, 82, 184, 255),
            border_strong: Color::from_srgb8(102, 102, 114, 255),
            border_focus: Color::from_srgb8(31, 111, 235, 255),
            border_default: Color::from_srgb8(194, 194, 204, 255),
            shadow_overlay: Color::from_srgb8(9, 9, 11, 41),
            dirty_indicator: Color::from_srgb8(148, 57, 32, 255),
        }
    }

    /// Studio high contrast palette.
    pub fn high_contrast() -> Self {
        Self {
            surface_frame: Color::from_srgb8(5, 5, 6, 255),
            surface_panel: Color::from_srgb8(17, 17, 20, 255),
            surface_hover: Color::from_srgb8(42, 42, 52, 255),
            surface_pressed: Color::from_srgb8(20, 20, 26, 255),
            surface_overlay: Color::from_srgb8(20, 20, 24, 255),
            text_primary: Color::from_srgb8(255, 255, 255, 255),
            text_secondary: Color::from_srgb8(216, 216, 224, 255),
            text_on_accent: Color::from_srgb8(0, 0, 0, 255),
            accent_primary: Color::from_srgb8(102, 178, 255, 255),
            accent_text: Color::from_srgb8(138, 197, 255, 255),
            border_strong: Color::from_srgb8(220, 220, 232, 255),
            border_focus: Color::from_srgb8(255, 212, 59, 255),
            border_default: Color::from_srgb8(130, 130, 148, 255),
            shadow_overlay: Color::from_srgb8(0, 0, 0, 0),
            dirty_indicator: Color::from_srgb8(255, 173, 146, 255),
        }
    }
}
