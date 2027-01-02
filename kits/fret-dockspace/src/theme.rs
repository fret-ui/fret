//! Hostless dock palette resolution, contrast derivation, and typography metrics.

use dockspace::LayoutDirection;
use fret_core::text::{ResolvedTextStyle, TextStyle};
use fret_render::Color;

use crate::StudioChromeTokens;

/// Replaces non-finite color channels and clamps alpha into `[0.0, 1.0]`.
#[must_use]
pub fn sanitize_color(color: Color) -> Color {
    let channel = |value: f32| if value.is_finite() { value } else { 0.0 };
    let alpha = if color.a.is_finite() {
        color.a.clamp(0.0, 1.0)
    } else {
        0.0
    };
    Color::from_linear(channel(color.r), channel(color.g), channel(color.b), alpha)
}

/// Returns a finite nonnegative extent, collapsing NaN, negative, or infinite values to `0.0`.
#[must_use]
pub fn finite_extent(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn relative_luminance(color: Color) -> f32 {
    0.2126 * color.r.max(0.0) + 0.7152 * color.g.max(0.0) + 0.0722 * color.b.max(0.0)
}

/// WCAG 2.1 contrast ratio between two linear-RGB colors.
#[must_use]
pub fn contrast_ratio(a: Color, b: Color) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn linear_to_srgb_unit(value: f32) -> f32 {
    let value = value.clamp(0.0, 1.0);
    if value <= 0.003_130_8 {
        12.92 * value
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

fn srgb_to_linear_unit(value: f32) -> f32 {
    let value = value.clamp(0.0, 1.0);
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn lerp_linear_rgb(a: Color, b: Color, t: f32, alpha: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color::from_linear(
        a.r + (b.r - a.r) * t,
        a.g + (b.g - a.g) * t,
        a.b + (b.b - a.b) * t,
        alpha,
    )
}

#[derive(Clone, Copy)]
enum SrgbSnapMode {
    Round,
    Lighter,
    Darker,
}

fn snap_sdr_srgb8(color: Color, mode: SrgbSnapMode) -> Color {
    if !(0.0..=1.0).contains(&color.r)
        || !(0.0..=1.0).contains(&color.g)
        || !(0.0..=1.0).contains(&color.b)
    {
        return color;
    }
    let snap = |channel: f32| -> u8 {
        let scaled = linear_to_srgb_unit(channel) * 255.0;
        let snapped = match mode {
            SrgbSnapMode::Round => scaled.round(),
            SrgbSnapMode::Lighter => scaled.ceil(),
            SrgbSnapMode::Darker => scaled.floor(),
        };
        snapped.clamp(0.0, 255.0) as u8
    };
    let srgb = Color::from_srgb8(snap(color.r), snap(color.g), snap(color.b), 255);
    Color::from_linear(srgb.r, srgb.g, srgb.b, color.a)
}

fn derive_inactive_tab_ink(
    active_ink: Color,
    chrome: Color,
    hover: Color,
    pressed: Color,
) -> Color {
    let l_ink = relative_luminance(active_ink);
    let l_chrome = relative_luminance(chrome);
    if (l_ink - l_chrome).abs() < 1e-6 {
        return active_ink;
    }

    let chrome_contrast = contrast_ratio(active_ink, chrome);
    let high_contrast = chrome_contrast >= 14.0;
    let min_contrast = if high_contrast { 7.0 } else { 4.5 };
    if chrome_contrast < min_contrast {
        return active_ink;
    }
    // Headroom keeps 8-bit sRGB quantization safely above the WCAG threshold.
    let target_contrast = min_contrast + 0.15;

    let desired_t = if l_ink <= 1.0 && l_chrome <= 1.0 {
        let desired_srgb_blend = if high_contrast { 0.16 } else { 0.25 };
        let s_ink = linear_to_srgb_unit(l_ink);
        let s_chrome = linear_to_srgb_unit(l_chrome);
        let desired_l = srgb_to_linear_unit(s_ink + (s_chrome - s_ink) * desired_srgb_blend);
        ((desired_l - l_ink) / (l_chrome - l_ink)).clamp(0.0, 1.0)
    } else if high_contrast {
        0.25
    } else {
        0.32
    };

    let backgrounds = [chrome, hover, pressed];
    let mut max_t = 1.0_f32;
    let mut constrained = [false; 3];
    for (index, bg) in backgrounds.into_iter().enumerate() {
        let l_bg = relative_luminance(bg);
        let bg_contrast = contrast_ratio(active_ink, bg);
        if bg_contrast < min_contrast {
            continue;
        }
        let req = target_contrast.min(bg_contrast);
        let bound_t = if l_ink > l_chrome {
            if l_bg >= l_ink {
                continue;
            }
            let min_l = req * (l_bg + 0.05) - 0.05;
            (l_ink - min_l) / (l_ink - l_chrome)
        } else {
            if l_bg <= l_ink {
                continue;
            }
            let max_l = (l_bg + 0.05) / req - 0.05;
            (max_l - l_ink) / (l_chrome - l_ink)
        };
        constrained[index] = true;
        max_t = max_t.min(bound_t.max(0.0));
    }

    let t = desired_t.min(max_t);
    if t <= 0.0 {
        return active_ink;
    }
    let blended = lerp_linear_rgb(active_ink, chrome, t, active_ink.a);
    let rounded = snap_sdr_srgb8(blended, SrgbSnapMode::Round);
    let meets_all = |candidate: Color| {
        backgrounds
            .into_iter()
            .zip(constrained)
            .all(|(bg, active)| !active || contrast_ratio(candidate, bg) >= min_contrast)
    };
    if meets_all(rounded) {
        rounded
    } else {
        let safer = snap_sdr_srgb8(
            blended,
            if l_ink > l_chrome {
                SrgbSnapMode::Lighter
            } else {
                SrgbSnapMode::Darker
            },
        );
        if meets_all(safer) { safer } else { blended }
    }
}

fn derive_splitter(chrome: Color, active_ink: Color) -> Color {
    // Contrast(L, 1.0) == Contrast(L, 0.0) at sqrt(1.05 * 0.05) - 0.05 ~= 0.17913.
    const CONTRAST_MIDPOINT: f32 = 0.179_13;
    const MIN_CONTRAST: f32 = 3.0;

    let l_chrome = relative_luminance(chrome);
    let high_contrast = contrast_ratio(active_ink, chrome) >= 14.0;
    let target_contrast = if high_contrast { 4.5 } else { 3.25 };
    let lighter = l_chrome < CONTRAST_MIDPOINT;
    let (target, t) = if lighter {
        let want_l = target_contrast * (l_chrome + 0.05) - 0.05;
        let denom = 1.0 - l_chrome;
        let t = if denom <= 1e-6 {
            1.0
        } else {
            ((want_l - l_chrome) / denom).clamp(0.0, 1.0)
        };
        (Color::WHITE, t)
    } else {
        let want_l = (l_chrome + 0.05) / target_contrast - 0.05;
        let t = if l_chrome <= 1e-6 {
            1.0
        } else {
            ((l_chrome - want_l) / l_chrome).clamp(0.0, 1.0)
        };
        (Color::BLACK, t)
    };

    let blended = lerp_linear_rgb(chrome, target, t, chrome.a);
    let rounded = snap_sdr_srgb8(blended, SrgbSnapMode::Round);
    if contrast_ratio(rounded, chrome) >= MIN_CONTRAST {
        rounded
    } else {
        let safer = snap_sdr_srgb8(
            blended,
            if lighter {
                SrgbSnapMode::Lighter
            } else {
                SrgbSnapMode::Darker
            },
        );
        if contrast_ratio(safer, chrome) >= MIN_CONTRAST {
            safer
        } else {
            blended
        }
    }
}

/// Edge of the selected tab that carries its accent bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum DockTabIndicatorPlacement {
    /// Draw the indicator above the tab.
    #[default]
    Top,
    /// Draw the indicator below the tab.
    Bottom,
}

/// Palette and decoration metrics for dock groups, tabs, and placement guides.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct DockChromeTheme {
    /// Hover fill for interactive chrome.
    pub hover: Color,
    /// Pressed control fill.
    pub pressed: Color,
    /// Keyboard focus accent.
    pub focus: Color,
    /// Dock chrome background.
    pub chrome: Color,
    /// Selected tab fill.
    pub selected: Color,
    /// Header action tooltip background. Falls back to the selected tab fill.
    pub tooltip_fill: Option<Color>,
    /// Foreground color for labels and symbols.
    pub ink: Color,
    /// Optional override for active tab text and close-icon ink. Inherits `ink` when `None`.
    pub active_tab_ink: Option<Color>,
    /// Optional override for inactive tab text and close-icon ink. Derived from `ink` and tab backgrounds when `None`.
    pub inactive_tab_ink: Option<Color>,
    /// Optional override for unfocused dock splitters. Derived from `chrome` with at least 3:1 contrast when `None`.
    pub splitter: Option<Color>,
    /// Pointer hover and resize overrides, with contrasting defaults.
    pub splitter_hover: Option<Color>,
    /// Optional splitter color during a drag.
    pub splitter_dragging: Option<Color>,
    /// Shadow tint around a group.
    pub group_shadow: Option<Color>,
    /// Border tint for the active group.
    pub active_group_border: Option<Color>,
    /// Edge carrying the selected tab marker.
    pub active_tab_indicator_placement: DockTabIndicatorPlacement,
    /// Logical diameter before clipping to the header, from 0 to 24.
    pub dirty_indicator_size: f32,
    /// Logical pixels before applying the system text scale.
    pub tab_font_size: Option<f32>,
    /// Optional font weight for tab labels.
    pub tab_font_weight: Option<u16>,
    /// CSS family list. Static strings keep theme snapshots copyable.
    pub tab_font_family: Option<&'static str>,
    /// Optional override for the active tab indicator bar. Inherits `focus` when `None`.
    pub active_tab_indicator: Option<Color>,
    /// Thickness of the active tab marker.
    pub active_tab_indicator_height: f32,
    /// Drop preview fill.
    pub preview: Color,
    /// Outline of the proposed drop region.
    pub preview_border: Color,
    /// Inactive placement guide fill.
    pub guide_fill: Color,
    /// Inactive placement guide outline.
    pub guide_border: Color,
    /// Targeted guide fill.
    pub guide_active_fill: Color,
    /// Targeted guide outline.
    pub guide_active_border: Color,
    /// Inactive guide symbol color.
    pub guide_cue: Color,
    /// Targeted guide symbol color.
    pub guide_active_cue: Color,
    /// Placement guide shadow tint.
    pub guide_shadow: Color,
    /// Outer radius of pane cards in logical pixels.
    pub group_corner_radius: f32,
    /// Optional inset stroke around each pane card.
    pub group_border: Option<Color>,
    /// Inset stroke width in logical pixels.
    pub group_border_width: f32,
    /// Work area color visible through layout gaps and surface padding.
    pub canvas_backdrop: Option<Color>,
    /// Unsaved-change dot color. Defaults to contrasting amber.
    pub dirty_indicator: Option<Color>,
    /// Leading tab icon extent in logical pixels.
    pub tab_icon_size: f32,
}

impl DockChromeTheme {
    /// Map one Studio token set to tab, card, splitter, tooltip, and drag colors.
    #[must_use]
    pub fn from_studio_tokens(tokens: StudioChromeTokens) -> Self {
        Self {
            chrome: tokens.surface_frame,
            selected: tokens.surface_panel,
            hover: tokens.surface_hover,
            pressed: tokens.surface_pressed,
            focus: tokens.border_focus,
            ink: tokens.text_primary,
            inactive_tab_ink: Some(tokens.text_secondary),
            active_tab_indicator: Some(tokens.accent_text),
            active_tab_indicator_placement: DockTabIndicatorPlacement::Bottom,
            splitter: Some(tokens.border_strong),
            splitter_hover: Some(tokens.border_focus),
            splitter_dragging: Some(tokens.accent_text),
            group_shadow: Some(tokens.shadow_overlay),
            group_border: Some(tokens.border_default),
            active_group_border: Some(tokens.border_focus),
            canvas_backdrop: Some(tokens.surface_frame),
            dirty_indicator: Some(tokens.dirty_indicator),
            tooltip_fill: Some(tokens.surface_overlay),
            preview: Color {
                a: 0.3,
                ..tokens.accent_primary
            },
            preview_border: tokens.border_focus,
            guide_fill: tokens.surface_overlay,
            guide_border: tokens.border_strong,
            guide_active_fill: tokens.accent_primary,
            guide_active_border: tokens.border_focus,
            guide_cue: tokens.text_primary,
            guide_active_cue: tokens.text_on_accent,
            guide_shadow: tokens.shadow_overlay,
            ..Self::default()
        }
    }

    /// Use the dark studio palette.
    #[must_use]
    pub fn studio_dark() -> Self {
        Self::from_studio_tokens(StudioChromeTokens::dark())
    }

    /// Use the slate variation of the dark studio palette.
    #[must_use]
    pub fn studio_slate_dark() -> Self {
        Self::from_studio_tokens(StudioChromeTokens::slate_dark())
    }

    /// Use the light studio palette.
    #[must_use]
    pub fn studio_light() -> Self {
        Self::from_studio_tokens(StudioChromeTokens::light())
    }

    /// Use the high-contrast studio palette.
    #[must_use]
    pub fn studio_high_contrast() -> Self {
        Self::from_studio_tokens(StudioChromeTokens::high_contrast())
    }

    /// Choose a palette from hostless light-mode and high-contrast flags.
    #[must_use]
    pub fn from_appearance(light: bool, high_contrast: bool) -> Self {
        match (light, high_contrast) {
            (true, false) => Self::light(),
            (true, true) => Self::high_contrast_light(),
            (false, true) => Self::high_contrast_dark(),
            (false, false) => Self::dark(),
        }
    }

    /// Returns the effective active tab ink, falling back to `ink` when unset.
    #[must_use]
    pub fn resolved_active_tab_ink(&self) -> Color {
        sanitize_color(self.active_tab_ink.unwrap_or(self.ink))
    }

    /// Returns the effective inactive tab ink, deriving a WCAG-contrasting muted ink when unset.
    #[must_use]
    pub fn resolved_inactive_tab_ink(&self) -> Color {
        if let Some(color) = self.inactive_tab_ink {
            return sanitize_color(color);
        }
        derive_inactive_tab_ink(
            self.resolved_active_tab_ink(),
            sanitize_color(self.chrome),
            sanitize_color(self.hover),
            sanitize_color(self.pressed),
        )
    }

    /// Returns the effective unfocused splitter color, deriving a 3:1+ divider against `chrome` when unset.
    #[must_use]
    pub fn resolved_splitter(&self) -> Color {
        if let Some(color) = self.splitter {
            return sanitize_color(color);
        }
        derive_splitter(sanitize_color(self.chrome), self.resolved_active_tab_ink())
    }

    /// Returns the hover or active-drag splitter highlight color.
    #[must_use]
    pub fn splitter_highlight(&self, dragging: bool) -> Color {
        let custom = if dragging {
            self.splitter_dragging
        } else {
            self.splitter_hover
        };
        if let Some(color) = custom {
            return sanitize_color(color);
        }
        let background = sanitize_color(self.canvas_backdrop.unwrap_or(self.chrome));
        let focus = sanitize_color(self.focus);
        let ink = self.resolved_active_tab_ink();
        let preferred = if dragging { ink } else { focus };
        if preferred.a == 1.0 && contrast_ratio(preferred, background) >= 3.0 {
            preferred
        } else if contrast_ratio(Color::WHITE, background)
            > contrast_ratio(Color::BLACK, background)
        {
            Color::WHITE
        } else {
            Color::BLACK
        }
    }

    /// Returns the effective active tab indicator color, falling back to `focus` when unset.
    #[must_use]
    pub fn resolved_active_tab_indicator(&self) -> Color {
        sanitize_color(self.active_tab_indicator.unwrap_or(self.focus))
    }

    /// Finite nonnegative outer radius, constrained to the card at paint time.
    #[must_use]
    pub fn resolved_group_corner_radius(&self) -> f32 {
        finite_extent(self.group_corner_radius)
    }

    /// Sanitized optional card outline color.
    #[must_use]
    pub fn resolved_group_border(&self) -> Option<Color> {
        self.group_border.map(sanitize_color)
    }

    /// Finite nonnegative inset border width.
    #[must_use]
    pub fn resolved_group_border_width(&self) -> f32 {
        finite_extent(self.group_border_width)
    }

    /// Sanitized optional work area background.
    #[must_use]
    pub fn resolved_canvas_backdrop(&self) -> Option<Color> {
        self.canvas_backdrop.map(sanitize_color)
    }

    /// Finite leading icon extent in the range 0-24 logical pixels.
    #[must_use]
    pub fn resolved_tab_icon_size(&self) -> f32 {
        finite_extent(self.tab_icon_size).min(24.0)
    }

    /// Resolves the unsaved-change cue against resting and interactive tab fills.
    #[must_use]
    pub fn resolved_dirty_indicator(&self) -> Color {
        if let Some(color) = self.dirty_indicator {
            return sanitize_color(color);
        }
        let backgrounds =
            [self.chrome, self.selected, self.hover, self.pressed].map(sanitize_color);
        let contrast = |ink| {
            backgrounds
                .iter()
                .map(|&bg| contrast_ratio(ink, bg))
                .fold(f32::INFINITY, f32::min)
        };
        let bright = Color::from_srgb8(255, 199, 76, 255);
        let deep = Color::from_srgb8(112, 55, 0, 255);
        let amber = if contrast(bright) >= contrast(deep) {
            bright
        } else {
            deep
        };
        if contrast(amber) >= 3.0 {
            amber
        } else if contrast(Color::WHITE) >= contrast(Color::BLACK) {
            Color::WHITE
        } else {
            Color::BLACK
        }
    }

    /// Resolves the dirty cue against the fill actually painted for this tab state.
    #[must_use]
    pub fn dirty_indicator_for(&self, fill: Color) -> Color {
        let preferred = self.resolved_dirty_indicator();
        let fill = sanitize_color(fill);
        if self.dirty_indicator.is_some() || contrast_ratio(preferred, fill) >= 3.0 {
            preferred
        } else if contrast_ratio(Color::WHITE, fill) >= contrast_ratio(Color::BLACK, fill) {
            Color::WHITE
        } else {
            Color::BLACK
        }
    }

    /// Default dark dock palette.
    #[must_use]
    pub fn dark() -> Self {
        Self {
            hover: Color::from_srgb8(68, 80, 98, 255),
            pressed: Color::from_srgb8(36, 54, 95, 255),
            focus: Color::from_srgb8(96, 165, 250, 255),
            chrome: Color::from_linear(0.035, 0.043, 0.053, 1.0),
            selected: Color::from_linear(0.069, 0.091, 0.116, 1.0),
            ink: Color::from_linear(0.88, 0.91, 0.94, 1.0),
            tooltip_fill: None,
            group_corner_radius: 0.0,
            group_border: None,
            group_border_width: 1.0,
            canvas_backdrop: None,
            dirty_indicator: None,
            tab_icon_size: 15.0,
            active_tab_ink: None,
            inactive_tab_ink: None,
            splitter: None,
            splitter_hover: None,
            splitter_dragging: None,
            group_shadow: None,
            active_group_border: None,
            active_tab_indicator_placement: DockTabIndicatorPlacement::Top,
            dirty_indicator_size: 6.0,
            tab_font_size: None,
            tab_font_weight: None,
            tab_font_family: None,
            active_tab_indicator: None,
            active_tab_indicator_height: 2.0,
            preview: Color::from_linear(0.065, 0.28, 0.66, 0.35),
            preview_border: Color::from_srgb8(96, 165, 250, 220),
            guide_fill: Color::from_srgb8(34, 38, 46, 236),
            guide_border: Color::from_srgb8(130, 146, 170, 225),
            guide_active_fill: Color::from_srgb8(44, 114, 214, 245),
            guide_active_border: Color::from_srgb8(191, 219, 254, 255),
            guide_cue: Color::from_srgb8(216, 226, 240, 240),
            guide_active_cue: Color::from_srgb8(255, 255, 255, 255),
            guide_shadow: Color::from_srgb8(0, 0, 0, 72),
        }
    }

    /// Default light dock palette.
    #[must_use]
    pub fn light() -> Self {
        Self {
            hover: Color::from_srgb8(204, 218, 242, 255),
            pressed: Color::from_srgb8(174, 200, 235, 255),
            focus: Color::from_srgb8(25, 74, 167, 255),
            chrome: Color::from_srgb8(223, 223, 227, 255),
            selected: Color::from_srgb8(244, 244, 246, 255),
            ink: Color::from_srgb8(27, 27, 30, 255),
            tooltip_fill: None,
            group_corner_radius: 0.0,
            group_border: None,
            group_border_width: 1.0,
            canvas_backdrop: None,
            dirty_indicator: None,
            tab_icon_size: 15.0,
            active_tab_ink: None,
            inactive_tab_ink: None,
            splitter: None,
            splitter_hover: None,
            splitter_dragging: None,
            group_shadow: None,
            active_group_border: None,
            active_tab_indicator_placement: DockTabIndicatorPlacement::Top,
            dirty_indicator_size: 6.0,
            tab_font_size: None,
            tab_font_weight: None,
            tab_font_family: None,
            active_tab_indicator: None,
            active_tab_indicator_height: 2.0,
            preview: Color::from_srgb8(37, 99, 209, 64),
            preview_border: Color::from_srgb8(37, 99, 209, 220),
            guide_fill: Color::from_srgb8(248, 249, 252, 242),
            guide_border: Color::from_srgb8(120, 128, 142, 230),
            guide_active_fill: Color::from_srgb8(37, 99, 209, 242),
            guide_active_border: Color::from_srgb8(25, 74, 167, 255),
            guide_cue: Color::from_srgb8(54, 62, 74, 240),
            guide_active_cue: Color::from_srgb8(255, 255, 255, 255),
            guide_shadow: Color::from_srgb8(9, 9, 11, 56),
        }
    }

    /// High-contrast dark dock palette.
    #[must_use]
    pub fn high_contrast_dark() -> Self {
        Self {
            hover: Color::from_srgb8(60, 60, 60, 255),
            pressed: Color::from_srgb8(0, 62, 138, 255),
            focus: Color::from_srgb8(255, 255, 255, 255),
            chrome: Color::from_srgb8(0, 0, 0, 255),
            selected: Color::from_srgb8(24, 24, 30, 255),
            ink: Color::from_srgb8(255, 255, 255, 255),
            tooltip_fill: None,
            group_corner_radius: 0.0,
            group_border: None,
            group_border_width: 1.0,
            canvas_backdrop: None,
            dirty_indicator: None,
            tab_icon_size: 15.0,
            active_tab_ink: None,
            inactive_tab_ink: None,
            splitter: None,
            splitter_hover: None,
            splitter_dragging: None,
            group_shadow: None,
            active_group_border: None,
            active_tab_indicator_placement: DockTabIndicatorPlacement::Top,
            dirty_indicator_size: 6.0,
            tab_font_size: None,
            tab_font_weight: None,
            tab_font_family: None,
            active_tab_indicator: None,
            active_tab_indicator_height: 2.0,
            preview: Color::from_srgb8(56, 189, 248, 96),
            preview_border: Color::from_srgb8(255, 255, 255, 255),
            guide_fill: Color::from_srgb8(12, 12, 16, 250),
            guide_border: Color::from_srgb8(255, 255, 255, 255),
            guide_active_fill: Color::from_srgb8(0, 122, 255, 255),
            guide_active_border: Color::from_srgb8(255, 255, 255, 255),
            guide_cue: Color::from_srgb8(255, 255, 255, 255),
            guide_active_cue: Color::from_srgb8(255, 255, 255, 255),
            guide_shadow: Color::from_srgb8(0, 0, 0, 120),
        }
    }

    /// High-contrast light dock palette.
    #[must_use]
    pub fn high_contrast_light() -> Self {
        Self {
            hover: Color::from_srgb8(215, 229, 252, 255),
            pressed: Color::from_srgb8(155, 195, 255, 255),
            focus: Color::from_srgb8(0, 0, 0, 255),
            chrome: Color::from_srgb8(255, 255, 255, 255),
            selected: Color::from_srgb8(232, 236, 242, 255),
            ink: Color::from_srgb8(0, 0, 0, 255),
            tooltip_fill: None,
            group_corner_radius: 0.0,
            group_border: None,
            group_border_width: 1.0,
            canvas_backdrop: None,
            dirty_indicator: None,
            tab_icon_size: 15.0,
            active_tab_ink: None,
            inactive_tab_ink: None,
            splitter: None,
            splitter_hover: None,
            splitter_dragging: None,
            group_shadow: None,
            active_group_border: None,
            active_tab_indicator_placement: DockTabIndicatorPlacement::Top,
            dirty_indicator_size: 6.0,
            tab_font_size: None,
            tab_font_weight: None,
            tab_font_family: None,
            active_tab_indicator: None,
            active_tab_indicator_height: 2.0,
            preview: Color::from_srgb8(0, 59, 153, 72),
            preview_border: Color::from_srgb8(0, 0, 0, 255),
            guide_fill: Color::from_srgb8(255, 255, 255, 250),
            guide_border: Color::from_srgb8(0, 0, 0, 255),
            guide_active_fill: Color::from_srgb8(0, 59, 153, 255),
            guide_active_border: Color::from_srgb8(0, 0, 0, 255),
            guide_cue: Color::from_srgb8(0, 0, 0, 255),
            guide_active_cue: Color::from_srgb8(255, 255, 255, 255),
            guide_shadow: Color::from_srgb8(0, 0, 0, 72),
        }
    }
}

impl Default for DockChromeTheme {
    fn default() -> Self {
        Self::dark()
    }
}

/// Layout inputs for dock headers and labels.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct DockMetrics {
    /// Reading order for dock controls.
    pub direction: LayoutDirection,
    /// Unscaled root em size in logical pixels.
    pub root_font_size: f32,
    /// Multiplier applied to the base font size.
    pub font_scale: f32,
    /// Base header height in logical pixels.
    pub header_height: f64,
}

impl Default for DockMetrics {
    fn default() -> Self {
        Self {
            direction: LayoutDirection::Ltr,
            root_font_size: 16.0,
            font_scale: 1.0,
            header_height: 32.0,
        }
    }
}

impl DockMetrics {
    /// Combine an explicit text scale multiplier with a layout direction.
    #[must_use]
    pub fn with_text_scale(text_scale: f32, direction: LayoutDirection) -> Self {
        Self {
            direction,
            font_scale: text_scale,
            ..Self::default()
        }
    }

    /// Clamped combined scale factor derived from `root_font_size` and `font_scale`.
    #[must_use]
    pub fn factor(self) -> f32 {
        (self.root_font_size / 16.0 * self.font_scale).clamp(0.5, 8.0)
    }

    /// Resolves a custom [`TextStyle`] with this metrics' reading order and scale factor.
    #[must_use]
    pub fn tab_style<'a>(self, style: &'a TextStyle) -> ResolvedTextStyle<'a> {
        let direction = match self.direction {
            LayoutDirection::Ltr => fret_core::layout::Direction::Ltr,
            LayoutDirection::Rtl => fret_core::layout::Direction::Rtl,
        };
        style.resolve(direction, None, 16.0 * self.factor())
    }

    /// Resolves the default dock header text style (13 px scaled by [`Self::factor`]).
    #[must_use]
    pub fn style(self) -> ResolvedTextStyle<'static> {
        static STYLE: std::sync::LazyLock<TextStyle> = std::sync::LazyLock::new(Default::default);
        let mut style = self.tab_style(&STYLE);
        style.font_size = 13.0 * self.factor();
        style
    }
}
