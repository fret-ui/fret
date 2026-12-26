use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    sync::Arc,
    time::Instant,
};

use dockspace::LayoutDirection;
use dockspace::{
    CloseOutcome, ClosePolicy, CloseRequestId, CloseResolution, CloseScope, DockDocument,
    DockLayout, DockPolicy, Dockspace, DragSource, DropZone, ExternalKey, ItemId, ItemKeyMap,
    LogicalPoint, LogicalRect, LogicalSize, SurfaceId as DockSurfaceId, TabKey, UnknownKeyPolicy,
};
use fret_core::text::ResolvedTextStyle;
use fret_core::{PointerButton, PointerId, input::InputDeviceId, text::TextLayoutCache};
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_dockspace::TabLabelMeasurer;
use fret_dockspace::dockspace_host::prelude::{
    CloseAuthority, CloseConflictPolicy, CloseCoordinator, ExplicitMainRootClosePolicy,
    PopOutCloseBehavior,
};
use fret_dockspace::{
    DockChromeState, DockInputController, PaneCapture, PanePlacement, SolvedSurface, StaticMetrics,
};
use fret_dockspace::{
    TabTextNodes, WorkspaceManager,
    dockspace_chrome::{HeaderActionId, HeaderActionSlot},
};
use fret_render::Color;
use fret_render::{DrawList, SurfaceMapping};
use winit::window::Theme;

use super::{
    CloseDecision, HostApp, HostError, HostSession, HostWindowId, SurfaceId, Surfaces,
    input::PhysicalPress, window::sample_accessibility_scroll,
};

#[path = "window_chrome.rs"]
mod window_chrome;
use window_chrome::ChromeBindings;
pub(super) use window_chrome::SolvedWindow;
pub use window_chrome::WindowChromeSlots;

#[path = "native_dock.rs"]
pub(super) mod native_dock;

pub(super) const DOCK_SURFACE: DockSurfaceId = DockSurfaceId::const_new::<1>();
pub(super) type DockContact = (InputDeviceId, PointerId);

pub(super) struct DockPaneCapture {
    pub(super) pane: PaneCapture,
    primary: bool,
    middle: bool,
}

impl DockPaneCapture {
    fn new(pane: PaneCapture, button: PointerButton) -> Self {
        Self {
            pane,
            primary: button == PointerButton::Primary,
            middle: button == PointerButton::Middle,
        }
    }

    pub(super) fn owns(&self, button: PointerButton) -> bool {
        match button {
            PointerButton::Primary => self.primary,
            PointerButton::Middle => self.middle,
            _ => false,
        }
    }

    fn set_pressed(&mut self, button: PointerButton, pressed: bool) {
        match button {
            PointerButton::Primary => self.primary = pressed,
            PointerButton::Middle => self.middle = pressed,
            _ => {}
        }
    }
}

pub(super) fn sanitize_color(color: Color) -> Color {
    let channel = |value: f32| if value.is_finite() { value } else { 0.0 };
    let alpha = if color.a.is_finite() {
        color.a.clamp(0.0, 1.0)
    } else {
        0.0
    };
    Color::from_linear(channel(color.r), channel(color.g), channel(color.b), alpha)
}

fn relative_luminance(color: Color) -> f32 {
    0.2126 * color.r.max(0.0) + 0.7152 * color.g.max(0.0) + 0.0722 * color.b.max(0.0)
}

fn contrast_ratio(a: Color, b: Color) -> f32 {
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
    #[default]
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct DockChromeTheme {
    pub hover: Color,
    pub pressed: Color,
    pub focus: Color,
    pub chrome: Color,
    pub selected: Color,
    /// Header action tooltip background. Falls back to the selected tab fill.
    pub tooltip_fill: Option<Color>,
    pub ink: Color,
    /// Optional override for active tab text and close-icon ink. Inherits `ink` when `None`.
    pub active_tab_ink: Option<Color>,
    /// Optional override for inactive tab text and close-icon ink. Derived from `ink` and tab backgrounds when `None`.
    pub inactive_tab_ink: Option<Color>,
    /// Optional override for unfocused dock splitters. Derived from `chrome` with at least 3:1 contrast when `None`.
    pub splitter: Option<Color>,
    /// Pointer hover and resize overrides, with contrasting defaults.
    pub splitter_hover: Option<Color>,
    pub splitter_dragging: Option<Color>,
    pub group_shadow: Option<Color>,
    pub active_group_border: Option<Color>,
    pub active_tab_indicator_placement: DockTabIndicatorPlacement,
    /// Logical diameter before clipping to the header, from 0 to 24.
    pub dirty_indicator_size: f32,
    /// Logical pixels before applying the system text scale.
    pub tab_font_size: Option<f32>,
    pub tab_font_weight: Option<u16>,
    /// CSS family list. Static strings keep theme snapshots copyable.
    pub tab_font_family: Option<&'static str>,
    /// Optional override for the active tab indicator bar. Inherits `focus` when `None`.
    pub active_tab_indicator: Option<Color>,
    pub active_tab_indicator_height: f32,
    pub preview: Color,
    pub preview_border: Color,
    pub guide_fill: Color,
    pub guide_border: Color,
    pub guide_active_fill: Color,
    pub guide_active_border: Color,
    pub guide_cue: Color,
    pub guide_active_cue: Color,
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
    /// Map one Studio token set to tab, card, splitter, tooltip and drag colors.
    pub fn from_studio_tokens(tokens: fret_dockspace::StudioChromeTokens) -> Self {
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

    pub fn studio_dark() -> Self {
        Self::from_studio_tokens(fret_dockspace::StudioChromeTokens::dark())
    }

    pub fn studio_slate_dark() -> Self {
        Self::from_studio_tokens(fret_dockspace::StudioChromeTokens::slate_dark())
    }

    pub fn studio_light() -> Self {
        Self::from_studio_tokens(fret_dockspace::StudioChromeTokens::light())
    }

    pub fn studio_high_contrast() -> Self {
        Self::from_studio_tokens(fret_dockspace::StudioChromeTokens::high_contrast())
    }

    pub fn from_environment(theme: Option<Theme>, high_contrast: bool) -> Self {
        match (theme, high_contrast) {
            (Some(Theme::Light), false) => Self::light(),
            (Some(Theme::Light), true) => Self::high_contrast_light(),
            (_, true) => Self::high_contrast_dark(),
            (_, false) => Self::dark(),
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

    #[allow(dead_code)]
    pub(super) fn splitter_highlight(&self, dragging: bool) -> Color {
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
        if preferred.a == 1. && contrast_ratio(preferred, background) >= 3. {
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

    /// Finite leading icon extent in the range 0–24 logical pixels.
    #[must_use]
    pub fn resolved_tab_icon_size(&self) -> f32 {
        finite_extent(self.tab_icon_size).min(24.)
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
        if self.dirty_indicator.is_some() || contrast_ratio(preferred, fill) >= 3. {
            preferred
        } else if contrast_ratio(Color::WHITE, fill) >= contrast_ratio(Color::BLACK, fill) {
            Color::WHITE
        } else {
            Color::BLACK
        }
    }

    pub fn dark() -> Self {
        Self {
            hover: Color::from_srgb8(68, 80, 98, 255),
            pressed: Color::from_srgb8(36, 54, 95, 255),
            focus: Color::from_srgb8(96, 165, 250, 255),
            chrome: Color::from_linear(0.035, 0.043, 0.053, 1.0),
            selected: Color::from_linear(0.069, 0.091, 0.116, 1.0),
            ink: Color::from_linear(0.88, 0.91, 0.94, 1.0),
            tooltip_fill: None,
            group_corner_radius: 0.,
            group_border: None,
            group_border_width: 1.,
            canvas_backdrop: None,
            dirty_indicator: None,
            tab_icon_size: 15.,
            active_tab_ink: None,
            inactive_tab_ink: None,
            splitter: None,
            splitter_hover: None,
            splitter_dragging: None,
            group_shadow: None,
            active_group_border: None,
            active_tab_indicator_placement: DockTabIndicatorPlacement::Top,
            dirty_indicator_size: 6.,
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

    pub fn light() -> Self {
        Self {
            hover: Color::from_srgb8(204, 218, 242, 255),
            pressed: Color::from_srgb8(174, 200, 235, 255),
            focus: Color::from_srgb8(25, 74, 167, 255),
            chrome: Color::from_srgb8(223, 223, 227, 255),
            selected: Color::from_srgb8(244, 244, 246, 255),
            ink: Color::from_srgb8(27, 27, 30, 255),
            tooltip_fill: None,
            group_corner_radius: 0.,
            group_border: None,
            group_border_width: 1.,
            canvas_backdrop: None,
            dirty_indicator: None,
            tab_icon_size: 15.,
            active_tab_ink: None,
            inactive_tab_ink: None,
            splitter: None,
            splitter_hover: None,
            splitter_dragging: None,
            group_shadow: None,
            active_group_border: None,
            active_tab_indicator_placement: DockTabIndicatorPlacement::Top,
            dirty_indicator_size: 6.,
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

    fn high_contrast_dark() -> Self {
        Self {
            hover: Color::from_srgb8(60, 60, 60, 255),
            pressed: Color::from_srgb8(0, 62, 138, 255),
            focus: Color::from_srgb8(255, 255, 255, 255),
            chrome: Color::from_srgb8(0, 0, 0, 255),
            selected: Color::from_srgb8(24, 24, 30, 255),
            ink: Color::from_srgb8(255, 255, 255, 255),
            tooltip_fill: None,
            group_corner_radius: 0.,
            group_border: None,
            group_border_width: 1.,
            canvas_backdrop: None,
            dirty_indicator: None,
            tab_icon_size: 15.,
            active_tab_ink: None,
            inactive_tab_ink: None,
            splitter: None,
            splitter_hover: None,
            splitter_dragging: None,
            group_shadow: None,
            active_group_border: None,
            active_tab_indicator_placement: DockTabIndicatorPlacement::Top,
            dirty_indicator_size: 6.,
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

    fn high_contrast_light() -> Self {
        Self {
            hover: Color::from_srgb8(215, 229, 252, 255),
            pressed: Color::from_srgb8(155, 195, 255, 255),
            focus: Color::from_srgb8(0, 0, 0, 255),
            chrome: Color::from_srgb8(255, 255, 255, 255),
            selected: Color::from_srgb8(232, 236, 242, 255),
            ink: Color::from_srgb8(0, 0, 0, 255),
            tooltip_fill: None,
            group_corner_radius: 0.,
            group_border: None,
            group_border_width: 1.,
            canvas_backdrop: None,
            dirty_indicator: None,
            tab_icon_size: 15.,
            active_tab_ink: None,
            inactive_tab_ink: None,
            splitter: None,
            splitter_hover: None,
            splitter_dragging: None,
            group_shadow: None,
            active_group_border: None,
            active_tab_indicator_placement: DockTabIndicatorPlacement::Top,
            dirty_indicator_size: 6.,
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

fn finite_extent(value: f32) -> f32 {
    if value.is_finite() { value.max(0.) } else { 0. }
}

impl Default for DockChromeTheme {
    fn default() -> Self {
        Self::dark()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct DockMetrics {
    pub direction: LayoutDirection,
    /// Unscaled root em size in logical pixels.
    pub root_font_size: f32,
    pub font_scale: f32,
    pub header_height: f64,
}
impl Default for DockMetrics {
    fn default() -> Self {
        Self {
            direction: LayoutDirection::Ltr,
            root_font_size: 16.,
            font_scale: 1.,
            header_height: 32.,
        }
    }
}
impl DockMetrics {
    pub fn from_system(environment: &super::HostEnvironment, direction: LayoutDirection) -> Self {
        Self {
            direction,
            font_scale: environment.text_scale_factor,
            ..Self::default()
        }
    }
    pub(super) fn factor(self) -> f32 {
        (self.root_font_size / 16. * self.font_scale).clamp(0.5, 8.)
    }
    pub(super) fn tab_style(self, style: &fret_core::text::TextStyle) -> ResolvedTextStyle<'_> {
        let direction = match self.direction {
            LayoutDirection::Ltr => fret_core::layout::Direction::Ltr,
            LayoutDirection::Rtl => fret_core::layout::Direction::Rtl,
        };
        style.resolve(direction, None, 16. * self.factor())
    }
    pub(super) fn style(self) -> ResolvedTextStyle<'static> {
        static STYLE: std::sync::LazyLock<fret_core::text::TextStyle> =
            std::sync::LazyLock::new(Default::default);
        ResolvedTextStyle {
            font_size: 13. * self.factor(),
            ..self.tab_style(&STYLE)
        }
    }
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum UnknownPanePolicy {
    Reject,
    #[default]
    PruneAndReport,
}

/// Presentation metadata independent of a pane's title and close affordance.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DockTabDecoration {
    icon: Option<fret_render::Icon>,
    dirty: bool,
}

impl DockTabDecoration {
    /// Sets or removes the leading monochrome icon.
    #[must_use]
    pub fn with_icon(mut self, icon: Option<fret_render::Icon>) -> Self {
        self.icon = icon;
        self
    }

    /// Shows or hides the unsaved-change dot.
    #[must_use]
    pub fn with_dirty(mut self, dirty: bool) -> Self {
        self.dirty = dirty;
        self
    }

    /// Returns the leading icon, if configured.
    pub fn icon(&self) -> Option<&fret_render::Icon> {
        self.icon.as_ref()
    }

    /// Whether the pane has unsaved changes.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }
}

/// Icon and accessible name shared by header slots with the same action ID.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DockHeaderActionVisual {
    icon: Option<fret_render::Icon>,
    label: String,
    tooltip: Option<String>,
}

impl DockHeaderActionVisual {
    /// Sets a monochrome icon or restores the built-in glyph.
    #[must_use]
    pub fn with_icon(mut self, icon: Option<fret_render::Icon>) -> Self {
        self.icon = icon;
        self
    }

    /// Sets the accessible button name. Empty labels use the built-in name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// Provides a description for the header button.
    #[must_use]
    pub fn with_tooltip(mut self, tooltip: impl Into<String>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    /// Returns the optional header button description.
    pub fn tooltip(&self) -> Option<&str> {
        self.tooltip.as_deref()
    }

    /// Returns the custom icon, if configured.
    pub fn icon(&self) -> Option<&fret_render::Icon> {
        self.icon.as_ref()
    }

    /// Returns the custom accessible name.
    pub fn label(&self) -> &str {
        &self.label
    }
}

fn strip_config(factor: f64) -> fret_dockspace::dockspace_chrome::TabStripConfig {
    use fret_dockspace::dockspace_chrome::{TabStripConfig, TabStripConfigPatch};
    let base = TabStripConfig::default();
    base.with_patch(&TabStripConfigPatch {
        min_tab_width: Some(base.min_tab_width * factor),
        max_tab_width: Some(base.max_tab_width * factor),
        close_button_extent: Some(base.close_button_extent * factor),
        overflow_button_extent: Some(base.overflow_button_extent * factor),
        leading_slot_spacing: Some(5. * factor),
        status_slot_spacing: Some(6. * factor),
        ..Default::default()
    })
}

#[derive(Clone, Default)]
pub(super) struct DockVisuals {
    pub(super) tabs: HashMap<ItemId, DockTabDecoration>,
    actions: Arc<HeaderVisuals>,
    changed_tabs: HashSet<ItemId>,
}

#[derive(Clone, Default)]
struct HeaderVisuals {
    global: HashMap<HeaderActionId, DockHeaderActionVisual>,
    groups: HashMap<(dockspace::NodeId, HeaderActionId), DockHeaderActionVisual>,
}

impl HeaderVisuals {
    fn get(
        &self,
        node: dockspace::NodeId,
        action: HeaderActionId,
    ) -> Option<&DockHeaderActionVisual> {
        self.groups
            .get(&(node, action))
            .or_else(|| self.global.get(&action))
    }
}

impl DockVisuals {
    pub(super) fn action(
        &self,
        node: dockspace::NodeId,
        action: HeaderActionId,
    ) -> Option<&DockHeaderActionVisual> {
        self.actions.get(node, action)
    }

    fn set_tab(&mut self, item: ItemId, decoration: DockTabDecoration) {
        self.changed_tabs.insert(item);
        if decoration == DockTabDecoration::default() {
            self.tabs.remove(&item);
        } else {
            self.tabs.insert(item, decoration);
        }
    }
}

type ChromeHit = (
    dockspace::NodeId,
    fret_dockspace::dockspace_chrome::TabStripHit,
);
pub(super) struct DockTitles {
    pub(super) nodes: TabTextNodes,
    pub(super) visuals: Arc<DockVisuals>,
    #[allow(dead_code)]
    pub(super) card_bounds: HashMap<ItemId, LogicalRect>,
    pub(super) metrics: DockMetrics,
    pub(super) popup_id: Option<u64>,
    pub(super) popup_hover: Option<(u64, TabKey)>,
    pub(super) popup_pressed: Option<(u64, TabKey)>,
    pub(super) hover: Option<ChromeHit>,
    pub(super) pressed: Option<ChromeHit>,
    pub(super) focus: Option<ChromeHit>,
    pub(super) splitter_focus: Option<dockspace::SplitterId>,
    pub(super) splitter_hover: Option<dockspace::SplitterId>,
    #[allow(dead_code)]
    pub(super) splitter_dragging: Option<dockspace::SplitterId>,
    #[allow(dead_code)]
    pub(super) active_item: Option<ItemId>,
    pub(super) tooltip_deadline: Option<std::time::Duration>,
    pub(super) tooltip_visible: bool,
    #[allow(dead_code)]
    pub(super) tab_style: fret_core::text::TextStyle,
    pub(super) popup: Option<dockspace::NodeId>,
    pub(super) highlight: Option<TabKey>,
}
impl Default for DockTitles {
    fn default() -> Self {
        // Native composition temporarily takes the title cache every frame.
        static EMPTY: std::sync::LazyLock<Arc<DockVisuals>> =
            std::sync::LazyLock::new(Arc::default);
        Self {
            nodes: TabTextNodes::default(),
            visuals: Arc::clone(&EMPTY),
            card_bounds: HashMap::new(),
            metrics: DockMetrics::default(),
            popup_id: None,
            popup_hover: None,
            popup_pressed: None,
            hover: None,
            pressed: None,
            focus: None,
            splitter_focus: None,
            splitter_hover: None,
            splitter_dragging: None,
            active_item: None,
            tooltip_deadline: None,
            tooltip_visible: false,
            tab_style: fret_core::text::TextStyle::default()
                .with(|s| s.font_size = fret_core::layout::Length::Px(13.)),
            popup: None,
            highlight: None,
        }
    }
}

impl DockTitles {
    #[allow(dead_code)]
    fn update_typography(&mut self, palette: DockChromeTheme) -> bool {
        let family = palette
            .tab_font_family
            .filter(|f| !f.is_empty())
            .unwrap_or("sans-serif");
        let size = palette
            .tab_font_size
            .filter(|size| size.is_finite())
            .unwrap_or(13.)
            .clamp(6., 96.);
        let weight = fret_core::text::FontWeight::new(f32::from(
            palette.tab_font_weight.unwrap_or(400).clamp(1, 1000),
        ));
        let style = &mut self.tab_style;
        let size = fret_core::layout::Length::Px(size * self.metrics.factor());
        if style.font_size == size && style.font_weight == weight && style.font_family == family {
            return false;
        }
        style.font_size = size;
        style.font_weight = weight;
        style.font_family = family.into();
        true
    }

    pub(super) fn dismiss_tooltip(&mut self) -> bool {
        self.tooltip_deadline = None;
        std::mem::take(&mut self.tooltip_visible)
    }

    pub(super) fn update_popup_close(
        &mut self,
        hover: Option<(u64, TabKey)>,
        pressed: Option<bool>,
    ) -> bool {
        let changed = self.popup_hover != hover;
        self.popup_hover = hover;
        if let Some(down) = pressed {
            self.popup_pressed = if down { hover } else { None };
        }
        changed || pressed.is_some()
    }

    pub(super) fn cancel_buttons(&mut self) {
        self.popup_pressed = None;
        self.pressed = None;
    }

    pub(super) fn clear_hover(&mut self) -> bool {
        let popup = self.popup_hover.take().is_some();
        let changed = self.hover.take().is_some() || popup;
        let splitter = self.splitter_hover.take().is_some();
        self.dismiss_tooltip() || changed || splitter
    }

    pub(super) fn update_hover(
        &mut self,
        hover: Option<ChromeHit>,
        splitter: Option<dockspace::SplitterId>,
        now: std::time::Duration,
        can_show: bool,
    ) -> bool {
        let changed = self.hover != hover;
        let repaint = changed || self.splitter_hover != splitter;
        self.splitter_hover = splitter;
        self.hover = hover;
        if changed || !can_show {
            let hidden = self.dismiss_tooltip();
            if can_show
                && let Some((node, fret_dockspace::dockspace_chrome::TabStripHit::Action(id))) =
                    hover
                && self
                    .visuals
                    .action(node, id)
                    .and_then(|v| v.tooltip())
                    .is_some_and(|s| !s.is_empty())
            {
                self.tooltip_deadline = Some(now + std::time::Duration::from_millis(500));
            }
            return repaint || hidden;
        }
        repaint
    }

    pub(super) fn poll_tooltip(&mut self, now: std::time::Duration) -> bool {
        if self.tooltip_deadline.take_if(|due| *due <= now).is_some() {
            self.tooltip_visible = true;
            return true;
        }
        false
    }
}

impl std::ops::Deref for DockTitles {
    type Target = TabTextNodes;
    fn deref(&self) -> &Self::Target {
        &self.nodes
    }
}
impl std::ops::DerefMut for DockTitles {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.nodes
    }
}

pub(super) fn dock_metrics() -> StaticMetrics {
    LogicalSize::new(96.0, 68.0).map_or_else(
        |_| StaticMetrics::default(),
        StaticMetrics::with_min_pane_size,
    )
}

fn policy() -> DockPolicy {
    DockPolicy {
        allow_contained_floating: true,
        allow_multiview: true,
        auto_hide_single_floating_tab_bar: false,
        close: ClosePolicy::Confirm,
        ..DockPolicy::default()
    }
}

#[derive(Default)]
#[cfg_attr(
    not(any(test, feature = "backend-cpu", feature = "backend-wgpu")),
    allow(dead_code)
)]
struct DockSolveCache {
    items: Vec<ItemId>,
    version: Option<u64>,
    metrics: fret_dockspace::PaneMetrics,
    solved: Option<CachedSurface>,
}
#[cfg_attr(
    not(any(test, feature = "backend-cpu", feature = "backend-wgpu")),
    allow(dead_code)
)]
struct CachedSurface {
    frame: SolvedSurface,
    chrome: DockChromeState,
    policy: DockPolicy,
    scale: f32,
}

pub(super) struct DockContainer {
    #[allow(dead_code)]
    solve_cache: DockSolveCache,
    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    admission: dockspace::SolveBuffers,
    slots: ChromeBindings,
    pending_slots: ChromeBindings,
    reported_overlay: Option<SurfaceId>,
    pub(super) dock: Dockspace,
    pub(super) chrome: DockChromeState,
    pub(super) input: DockInputController,
    // Cancelling a dock manipulation must preserve another device's middle press.
    pub(super) middle_input: DockInputController,
    pub(super) keys: Option<ItemKeyMap>,
    pub(super) bindings: HashMap<ItemId, SurfaceId>,
    items: HashMap<SurfaceId, ItemId>,
    pub(super) presented: Option<DockPresentation>,
    pane_presentations: HashMap<ItemId, PanePresentation>,
    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    presentation_epoch: u64,
    pub(super) list: DrawList,
    #[cfg(feature = "backend-cpu")]
    pub(super) cpu_damage: super::driver::dock_damage::DockDamage,
    pub(super) titles: DockTitles,
    metrics: DockMetrics,
    pub(super) swallowed_release: HashSet<DockContact>,
    pub(super) resize_keys: HashSet<Result<fret_core::input::PhysicalKey, fret_core::KeyCode>>,
    pub(super) saved_focus: Option<(SurfaceId, fret_core::OccupantId)>,
    pub(super) hovered: HashMap<DockContact, ItemId>,
    pub(super) captures: HashMap<DockContact, DockPaneCapture>,
    pub(super) dock_presses: HashSet<DockContact>,
    pub(super) middle_press: Option<DockContact>,
    pub(super) physical_presses: HashMap<DockContact, PhysicalPress>,
    pub(super) file_target: Option<(SurfaceId, [f32; 2])>,
    pub(super) scroll: super::driver::DockScroll,
    pub(super) gestures: super::driver::DockGestures,
    pub(super) pending_focus: Option<ItemId>,
    pub(super) pending_reveal: Option<ItemId>,
    pub(super) popup_highlight: Option<TabKey>,
    pub(super) reveal_popup_highlight: bool,
    theme: Option<DockChromeTheme>,
    close: CloseCoordinator,
    pub(super) pending_closes: Vec<dockspace::ClosePlan>,
    pub(super) input_clock: std::time::Instant,
    pub(super) a11y: DockAccessibility,
    pub(super) closing: HashSet<SurfaceId>,
    pub(super) native: native_dock::NativeDock,
    #[cfg(feature = "backend-wgpu")]
    pub(super) slot_placements: Vec<(SurfaceId, u32)>,
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) staged_panes: super::scheduling::StagedDockPanes,
}

pub(super) struct DockPresentation {
    pub(super) surface: SolvedWindow,
    pub(super) mapping: SurfaceMapping,
}

struct PanePresentation {
    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    placement: PanePlacement,
    generation: u64,
    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    last_seen: u64,
}

impl DockContainer {
    fn new(
        mut dock: Dockspace,
        keys: Option<ItemKeyMap>,
        bindings: HashMap<ItemId, SurfaceId>,
    ) -> Result<Self, HostError> {
        if dock.primary_surface() != DOCK_SURFACE {
            return Err(HostError::Dock);
        }
        let items: HashMap<_, _> = bindings
            .iter()
            .map(|(&item, &surface)| (surface, item))
            .collect();
        if items.len() != bindings.len()
            || (keys.is_some()
                && dock
                    .all_items_iter()
                    .any(|item| !bindings.contains_key(&item)))
        {
            return Err(HostError::Dock);
        }
        // Keep every pane reachable during a temporary space deficit. The
        // solver preserves the authored weights when space becomes available.
        dock.config_mut().overflow_policy = dockspace::PaneOverflowPolicy::Compress;
        Ok(Self {
            dock,
            solve_cache: DockSolveCache::default(),
            #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
            admission: dockspace::SolveBuffers::default(),
            slots: ChromeBindings::default(),
            pending_slots: ChromeBindings::default(),
            reported_overlay: None,
            chrome: DockChromeState::new().with_strip_config(strip_config(1.)),
            input: DockInputController::new(),
            middle_input: DockInputController::new(),
            keys,
            bindings,
            items,
            presented: None,
            pane_presentations: HashMap::new(),
            #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
            presentation_epoch: 0,
            list: DrawList::new(),
            #[cfg(feature = "backend-cpu")]
            cpu_damage: Default::default(),
            titles: DockTitles::default(),
            metrics: DockMetrics::default(),
            swallowed_release: HashSet::new(),
            resize_keys: HashSet::new(),
            saved_focus: None,
            hovered: HashMap::new(),
            captures: HashMap::new(),
            dock_presses: HashSet::new(),
            middle_press: None,
            physical_presses: HashMap::new(),
            file_target: None,
            scroll: Default::default(),
            gestures: Default::default(),
            pending_focus: None,
            pending_reveal: None,
            popup_highlight: None,
            reveal_popup_highlight: false,
            theme: None,
            close: CloseCoordinator::new(
                PopOutCloseBehavior::CloseWithMain,
                CloseConflictPolicy::BlockAll,
                ExplicitMainRootClosePolicy::Allow,
            ),
            pending_closes: Vec::new(),
            input_clock: std::time::Instant::now(),
            a11y: DockAccessibility::default(),
            closing: HashSet::new(),
            native: native_dock::NativeDock::default(),
            #[cfg(feature = "backend-wgpu")]
            slot_placements: Vec::new(),
            #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
            staged_panes: Default::default(),
        })
    }

    #[cfg(feature = "backend-cpu")]
    pub(super) fn capture_copy(&self) -> Result<Self, HostError> {
        // A solve mutates tab scroll, popup state, configuration and reveal requests.
        // Keep those changes and temporary title nodes out of the native session.
        let mut copy = Self::new(self.dock.clone(), self.keys.clone(), self.bindings.clone())?;
        *copy.dock.config_mut() = self.dock.config().clone();
        copy.pending_slots = self.pending_slots;
        copy.chrome = self.chrome.clone();
        copy.titles.metrics = self.titles.metrics;
        copy.titles.active_item = self.titles.active_item;
        copy.titles.hover = self.titles.hover;
        copy.titles.splitter_hover = self.titles.splitter_hover;
        copy.titles.tooltip_visible = self.titles.tooltip_visible;
        copy.titles.visuals = Arc::clone(&self.titles.visuals);
        copy.metrics = self.metrics;
        copy.theme = self.theme;
        copy.pending_reveal = self.pending_reveal;
        copy.popup_highlight = self.popup_highlight;
        copy.reveal_popup_highlight = self.reveal_popup_highlight;
        Ok(copy)
    }

    pub(super) fn dismiss_overflow(&mut self) {
        self.chrome.close_popup();
        self.popup_highlight = None;
        self.reveal_popup_highlight = false;
        self.titles.popup_hover = None;
        self.titles.popup_pressed = None;
        self.titles.popup_id = None;
        self.titles.popup = None;
        self.titles.highlight = None;
        // Keyboard preview never moved the pane focus or the active selection.
        if matches!(
            self.titles.focus,
            Some((
                _,
                fret_dockspace::dockspace_chrome::TabStripHit::OverflowMenu
            ))
        ) {
            self.titles.focus = None;
        }
    }

    pub(super) fn has_active_manipulation(&self) -> bool {
        self.input.has_active_gesture(&self.dock)
    }

    pub(super) fn forget_middle_press(&mut self, contact: DockContact) -> bool {
        self.middle_input
            .pointer_leave_for(DOCK_SURFACE, contact.0, contact.1);
        self.middle_press
            .take_if(|owner| *owner == contact)
            .is_some()
    }

    pub(super) fn has_pointer_capture(&self, contact: DockContact) -> bool {
        self.captures.contains_key(&contact)
            || self.dock_presses.contains(&contact)
            || self.middle_press == Some(contact)
    }

    pub(super) fn is_item_open(&self, item: ItemId) -> bool {
        self.dock.item_location(item).is_some()
    }

    pub(super) fn is_window_chrome(&self, surface: SurfaceId) -> bool {
        self.slots.item(surface).is_some()
    }

    pub(super) fn is_primary_item(&self, item: ItemId) -> bool {
        self.slots.surface(item).is_some()
            || self
                .dock
                .item_location(item)
                .is_some_and(|location| location.surface == DOCK_SURFACE)
    }

    pub(super) fn surface(&self, item: ItemId) -> SurfaceId {
        if let Some(surface) = self.slots.surface(item) {
            return surface;
        }
        self.bindings
            .get(&item)
            .copied()
            .unwrap_or(SurfaceId(item.get()))
    }

    pub(super) fn bound_item(&self, surface: SurfaceId) -> Option<ItemId> {
        if let Some(item) = self.slots.item(surface) {
            return Some(item);
        }
        if self.keys.is_some() {
            self.items.get(&surface).copied()
        } else {
            ItemId::try_new(surface.0)
        }
    }

    pub(super) fn placement(&self, surface: SurfaceId) -> Option<PanePlacement> {
        let item = self.bound_item(surface)?;
        if !self.is_primary_item(item) {
            return None;
        }
        self.presented.as_ref()?.surface.placement(item)
    }

    pub(super) fn presented_focus_request(&self) -> Option<SurfaceId> {
        let surface = self.surface(self.pending_focus?);
        self.placement(surface).map(|_| surface)
    }

    pub(super) fn published_chrome_action(
        &self,
        node: accesskit::NodeId,
    ) -> Option<DockChromeAction> {
        // A published semantic node can become occluded after a pure raise.
        if !self.presented.as_ref()?.surface.matches(&self.dock) {
            return None;
        }
        self.a11y
            .chrome_action(node)
            .filter(|_| !self.a11y.modal_scope.blocks(None))
    }

    pub(super) fn header_action_visible(
        &self,
        group: dockspace::NodeId,
        action: HeaderActionId,
    ) -> bool {
        let Some(frame) = &self.presented else {
            return false;
        };
        let surface = &frame.surface;
        let Some(bounds) = surface.header_action_bounds(group, action) else {
            return false;
        };
        !self.a11y.modal_scope.blocks(None)
            && self.chrome.has_header_action(group, action)
            && surface.header_hit_is_current(&self.dock, bounds.center())
            && matches!(surface.hit_test(bounds.center()), Some(fret_dockspace::SurfaceHit::TabStrip {
                tabs_node, hit: fret_dockspace::dockspace_chrome::TabStripHit::Action(id), ..
            }) if tabs_node == group && id == action)
    }

    pub(super) fn dispatch_splitter(
        &mut self,
        id: dockspace::SplitterId,
        request: &accesskit::ActionRequest,
        text: &mut TextLayoutCache,
    ) -> Result<bool, dockspace::DockError> {
        use accesskit::{Action, ActionData};
        use dockspace::{Axis, SplitterAdjustment};
        use fret_core::{KeyCode, NavDirection, SeatId};

        let Some(frame) = &self.presented else {
            return Ok(false);
        };
        let surface = frame.surface.dock.clone();
        let layout = surface.layout();
        let Some(split) = layout
            .all_splitters()
            .find(|s| s.id == id && s.operable)
            .copied()
        else {
            return Ok(false);
        };
        if !surface.matches_geometry(&self.dock)
            || !self.dock.policy().allow_resizing
            || self.chrome.has_open_popup()
            || self.middle_press.is_some()
            || self.dock.has_active_gesture() && self.input.focused_splitter().is_none()
        {
            return Ok(false);
        }
        let metrics = surface.pane_metrics();
        let Some(range) = surface.splitter_range(id) else {
            return Ok(false);
        };
        let seat = SeatId::PRIMARY;
        let scale = frame.mapping.scale();
        let key = match (request.action, &request.data) {
            (Action::Focus, None) => {
                return self
                    .input
                    .focus_splitter(&mut self.dock, &surface, seat, id);
            }
            (Action::Increment | Action::Decrement, None) => {
                let increment = request.action == Action::Increment;
                let direction = match split.axis {
                    Axis::Horizontal if increment != (layout.direction == LayoutDirection::Rtl) => {
                        NavDirection::Right
                    }
                    Axis::Horizontal => NavDirection::Left,
                    Axis::Vertical if increment => NavDirection::Down,
                    Axis::Vertical => NavDirection::Up,
                };
                Some(KeyCode::Arrow(direction))
            }
            (Action::SetValue, Some(ActionData::NumericValue(value))) if value.is_finite() => None,
            _ => return Ok(false),
        };
        if !self
            .input
            .focus_splitter(&mut self.dock, &surface, seat, id)?
        {
            return Ok(false);
        }
        if let Some(key) = key {
            if self
                .input
                .handle_key(&mut self.dock, &mut self.chrome, &surface, seat, &key)?
                .is_none()
            {
                return Ok(false);
            }
            self.input.handle_key(
                &mut self.dock,
                &mut self.chrome,
                &surface,
                seat,
                &KeyCode::Enter,
            )?;
        } else if let Some(ActionData::NumericValue(value)) = &request.data {
            self.input.blur_splitter(&mut self.dock);
            // AccessKit reports the logical share of this pair. Delta takes
            // logical points, including for a physically reversed RTL pair.
            let extent = split.before_bounds.axis_extent(split.axis)
                + split.after_bounds.axis_extent(split.axis);
            let delta = (value.clamp(range.min, range.max) - range.current) * extent;
            self.dock.adjust_splitter(
                layout.surface,
                id,
                SplitterAdjustment::Delta(delta),
                layout.bounds,
                layout.direction,
                metrics,
            )?;
        }
        // Restart with the adjusted origin so the next arrow cannot jump
        // back to the old presentation or accumulate clamped overshoot.
        let style = self.titles.metrics.style();
        let mut measurer =
            fret_dockspace::TabLabelMeasurer::new(text, &mut self.titles, style, scale);
        let updated = self.chrome.solve_panes(
            &self.dock,
            layout.surface,
            layout.bounds,
            layout.direction,
            metrics.clone(),
            &mut measurer,
        )?;
        self.input
            .focus_splitter(&mut self.dock, &updated, seat, id)
    }

    pub(super) fn published_pane(
        &self,
        tree: accesskit::TreeId,
        surfaces: &Surfaces,
    ) -> Option<SurfaceId> {
        self.a11y.panes.keys().copied().find(|surface| {
            self.placement(*surface).is_some()
                && surfaces
                    .get(surface)
                    .is_some_and(|(ui, _)| ui.tree_id == tree)
        })
    }

    pub(super) fn update_pane_capture(
        &mut self,
        contact: DockContact,
        item: ItemId,
        local: [f32; 2],
        pressed: Option<PointerButton>,
    ) {
        let placement = || self.presented.as_ref()?.surface.placement(item);
        match self.captures.entry(contact) {
            Entry::Occupied(mut entry) => {
                let capture = entry.get_mut();
                if let Some(placement) = placement() {
                    capture.pane.placement = placement;
                }
                capture.pane.local = local;
                if let Some(button) = pressed {
                    capture.set_pressed(button, true);
                }
            }
            Entry::Vacant(entry) => {
                if let Some(button @ (PointerButton::Primary | PointerButton::Middle)) = pressed
                    && let Some(placement) = placement()
                {
                    entry.insert(DockPaneCapture::new(
                        PaneCapture { placement, local },
                        button,
                    ));
                }
            }
        }
    }

    pub(super) fn release_pane_capture(
        &mut self,
        contact: DockContact,
        button: Option<PointerButton>,
    ) -> Option<PaneCapture> {
        if let Some(button) = button {
            let capture = self.captures.get_mut(&contact)?;
            if !capture.owns(button) {
                return None;
            }
            let pane = capture.pane;
            capture.set_pressed(button, false);
            if !capture.primary && !capture.middle {
                self.captures.remove(&contact);
            }
            Some(pane)
        } else {
            self.captures.remove(&contact).map(|capture| capture.pane)
        }
    }

    pub(super) fn mouse_pane_hit(&self, point: [f32; 2]) -> Option<(SurfaceId, [f32; 2])> {
        let frame = self.presented.as_ref()?;
        if !frame.mapping.contains_logical_point(point) {
            return None;
        }
        let position = LogicalPoint::new(f64::from(point[0]), f64::from(point[1])).ok()?;
        let (pane, local) = frame.surface.pane_hit(position)?;
        self.is_primary_item(pane.item)
            .then(|| (self.surface(pane.item), local))
    }

    pub(super) fn open_surfaces(&self) -> Vec<SurfaceId> {
        self.dock
            .all_items()
            .into_iter()
            .filter(|&item| self.is_primary_item(item))
            .map(|item| self.surface(item))
            .chain(self.slots.surfaces())
            .collect()
    }

    fn main_anchor_node(&self) -> Result<Option<dockspace::NodeId>, HostError> {
        let Some(root) = self.dock.main_root(DOCK_SURFACE) else {
            return Ok(None);
        };
        if let Some(node) = self
            .dock
            .items_in_root(root)
            .first()
            .copied()
            .and_then(|item| self.dock.item_location(item).map(|loc| loc.node))
        {
            return Ok(Some(node));
        }
        // The declarative layout has no node IDs. Resolve the persistent central
        // tabs even before the host has presented a frame.
        let mut unzoomed;
        let dock = if self.dock.zoomed(DOCK_SURFACE).is_some() {
            unzoomed = self.dock.clone();
            unzoomed.unzoom(DOCK_SURFACE)?;
            &unzoomed
        } else {
            &self.dock
        };
        let bounds = self
            .presented
            .as_ref()
            .map(|frame| frame.surface.layout().bounds)
            .unwrap_or(LogicalRect::new(0.0, 0.0, 800.0, 600.0).map_err(|_| HostError::Dock)?);
        let solved = dock.solve(
            DOCK_SURFACE,
            bounds,
            self.metrics.direction,
            self.presented
                .as_ref()
                .map_or(&dock_metrics() as &dyn dockspace::LayoutMetrics, |frame| {
                    frame.surface.pane_metrics()
                }),
        )?;
        solved
            .main
            .as_ref()
            .and_then(|tree| {
                tree.tabs
                    .iter()
                    .find(|tabs| tabs.is_central && tabs.root == root)
            })
            .map(|tabs| Some(tabs.node))
            .ok_or(HostError::Dock)
    }

    fn default_float_bounds(&self) -> Result<LogicalRect, HostError> {
        let (x, y, w, h) = self
            .presented
            .as_ref()
            .map(|frame| {
                let bounds = frame.surface.layout().bounds;
                (bounds.x(), bounds.y(), bounds.width(), bounds.height())
            })
            .unwrap_or((0.0, 0.0, 800.0, 600.0));
        let fw = (w * 0.55).clamp(200.0, w.max(200.0));
        let fh = (h * 0.55).clamp(160.0, h.max(160.0));
        let fx = ((w - fw) * 0.5).max(16.0);
        let fy = ((h - fh) * 0.5).max(16.0);
        LogicalRect::new(x + fx, y + fy, fw, fh).map_err(|_| HostError::Dock)
    }

    pub(super) fn show(&mut self, surface: SurfaceId) -> Result<(), HostError> {
        let item = self.dock_item(surface)?;
        let mut staged = self.dock.clone();
        if self.is_item_open(item) {
            staged.set_item_visibility(item, true)?;
        } else {
            Self::insert_main(&mut staged, item, self.main_anchor_node()?)?;
        }
        self.commit_activation(staged, item)
    }

    fn insert_main(
        staged: &mut Dockspace,
        item: ItemId,
        anchor: Option<dockspace::NodeId>,
    ) -> Result<(), HostError> {
        if let Some(anchor) = anchor {
            staged.add_item(item, anchor, DropZone::Center, None)?;
        } else {
            // The engine allocates an unused root across main, edge and floating trees.
            staged.add_item_to_empty_surface(item, DOCK_SURFACE)?;
        }
        Ok(())
    }

    fn commit_activation(&mut self, mut staged: Dockspace, item: ItemId) -> Result<(), HostError> {
        staged.activate_item(item)?;
        staged.item_location(item).ok_or(HostError::Dock)?;
        // Validate the complete root namespace before publishing any staged events.
        Dockspace::from_layout(staged.to_layout(), staged.policy().clone())?;
        self.dock = staged;
        self.pending_focus = Some(item);
        self.pending_reveal = Some(item);
        Ok(())
    }

    pub(super) fn float(&mut self, surface: SurfaceId) -> Result<(), HostError> {
        let item = self.dock_item(surface)?;
        let loc = self.dock.item_location(item).ok_or(HostError::Dock)?;
        let layout = self.dock.to_layout();
        if let Some(fl) = layout
            .surfaces
            .iter()
            .find(|s| s.id == DOCK_SURFACE)
            .and_then(|s| s.floating.iter().find(|f| f.root.id == loc.root))
            && self.dock.items_in_root(loc.root).len() <= 1
        {
            let _ = self.dock.bring_floating_to_front(DOCK_SURFACE, fl.id)?;
            self.pending_focus = Some(item);
            return Ok(());
        }
        let source = if loc.tab_index.is_some() {
            DragSource::Tab {
                tabs: loc.node,
                key: TabKey::Item(item),
            }
        } else {
            DragSource::Pane(loc.node)
        };
        let bounds = self.default_float_bounds()?;
        self.dock.float_source(source, DOCK_SURFACE, bounds, None)?;
        self.pending_focus = Some(item);
        Ok(())
    }

    pub(super) fn dock_back(&mut self, surface: SurfaceId) -> Result<(), HostError> {
        let item = self.dock_item(surface)?;
        let loc = self.dock.item_location(item).ok_or(HostError::Dock)?;
        let mut staged = self.dock.clone();
        if loc.surface != DOCK_SURFACE {
            if let Some(anchor) = self.main_anchor_node()? {
                staged.dock_back(loc.surface, anchor, DropZone::Center)?;
            } else {
                staged.recover_surface_to_primary(loc.surface)?;
            }
        } else {
            if !staged
                .to_layout()
                .surfaces
                .iter()
                .any(|s| s.id == DOCK_SURFACE && s.floating.iter().any(|f| f.root.id == loc.root))
            {
                return Err(HostError::Dock);
            }
            // Removal is only a staging step. Never publish a synthetic close.
            if !staged.remove_item(item)? {
                return Err(HostError::Dock);
            }
            staged.drain_events_into(&mut self.native.event_buffer);
            self.native.event_buffer.clear();
            Self::insert_main(&mut staged, item, self.main_anchor_node()?)?;
        }
        self.commit_activation(staged, item)
    }

    fn mark_closed(&mut self, item: ItemId) {
        if self.titles.visuals.tabs.contains_key(&item) {
            Arc::make_mut(&mut self.titles.visuals).set_tab(item, Default::default());
        }
        self.closing.insert(self.surface(item));
    }

    pub(super) fn record_close_outcome(&mut self, outcome: CloseOutcome) {
        match outcome {
            CloseOutcome::Pending(plan) => self.pending_closes.push(plan),
            CloseOutcome::Closed { items } => {
                for item in items {
                    self.mark_closed(item);
                }
            }
            CloseOutcome::Vetoed => {}
        }
    }

    pub(super) fn request_close(&mut self, surface: SurfaceId) -> Result<(), HostError> {
        let item = self.dock_item(surface)?;
        self.request_interactive_close(CloseScope::Item(item))
    }

    pub(super) fn request_close_scope(&mut self, scope: CloseScope) -> Result<(), HostError> {
        // Whole-window and root requests retain shutdown authority over pins.
        self.coordinate_close(scope, CloseAuthority::Explicit)
    }

    pub(super) fn request_interactive_close(&mut self, scope: CloseScope) -> Result<(), HostError> {
        if self.dock.can_close_scope(scope).is_err() {
            return Ok(());
        }
        self.coordinate_close(scope, CloseAuthority::Interactive)
    }

    fn coordinate_close(
        &mut self,
        scope: CloseScope,
        authority: CloseAuthority,
    ) -> Result<(), HostError> {
        let result = self.close.request(&mut self.dock, scope, authority, true)?;
        if result.pending_origin != Some(dockspace::PendingOrigin::Reused) {
            self.record_close_outcome(result.outcome);
        }
        Ok(())
    }

    pub(super) fn resolve_close_plan(&mut self, request: CloseRequestId, decision: CloseDecision) {
        let decision = match decision {
            CloseDecision::Allow => dockspace::CloseDecision::Approve,
            CloseDecision::Cancel => dockspace::CloseDecision::Veto,
            CloseDecision::Defer => return,
        };
        if let CloseResolution::Completed { closed_items, .. } =
            self.dock.resolve_close_plan(request, decision)
        {
            for item in closed_items {
                self.mark_closed(item);
            }
        }
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn prepare(
        &mut self,
        app: &impl HostApp,
        text: &mut TextLayoutCache,
        size: [f32; 2],
        scale: f32,
    ) -> Result<SolvedWindow, HostError> {
        let palette = app.dock_chrome_theme().or(self.theme).unwrap_or_default();
        self.prepare_with_theme(app, text, size, scale, palette)
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn prepare_with_theme(
        &mut self,
        app: &impl HostApp,
        text: &mut TextLayoutCache,
        size: [f32; 2],
        scale: f32,
        palette: DockChromeTheme,
    ) -> Result<SolvedWindow, HostError> {
        let (bounds, bars) = self.pending_slots.layout(size)?;
        let overlay = self.pending_slots.overlay_placement(size);
        let environment = app.dock_metrics().unwrap_or(self.metrics);
        let factor = f64::from(environment.factor());
        if !factor.is_finite() || !environment.header_height.is_finite() {
            return Err(HostError::Dock);
        }
        if self.titles.metrics != environment {
            self.solve_cache.solved = None;
            self.titles.clear(text);
            self.titles.metrics = environment;
            self.chrome.reset_interaction();
            self.chrome.strip_config = strip_config(factor);
            self.dock.config_mut().tabs_chrome.header_height =
                environment.header_height.max(20.) * factor;
            self.popup_highlight = None;
            self.reveal_popup_highlight = false;
        }
        if self.titles.update_typography(palette) {
            self.solve_cache.solved = None;
        }
        self.titles.splitter_dragging = match self.dock.active_resize_target() {
            Some(dockspace::ActiveResizeTarget::Splitter(id)) => Some(id),
            _ => None,
        };
        if self.dock.has_active_gesture() || self.chrome.has_open_popup() {
            self.titles.dismiss_tooltip();
        }
        self.titles.popup_id = self.chrome.popup_id();
        self.titles.popup = self.chrome.open_popup_node();
        self.titles.highlight = self.popup_highlight;
        let fallback = dock_metrics().pane_sizing;
        if self.solve_cache.version != Some(self.dock.version()) {
            self.solve_cache = DockSolveCache {
                items: self.dock.all_items(),
                version: Some(self.dock.version()),
                metrics: fret_dockspace::PaneMetrics::new(fallback),
                solved: None,
            };
        }
        for &item in &self.solve_cache.items {
            let sizing = if self.is_primary_item(item) {
                let surface = self.surface(item);
                let title = app.pane_title(surface).unwrap_or("Pane");
                if !self.titles.has_title(item, title) {
                    self.solve_cache.solved = None;
                    self.titles.set_title(item, title);
                }
                app.pane_sizing(surface).unwrap_or(fallback)
            } else {
                fallback
            };
            let tab = self.titles.visuals.tabs.get(&item);
            let height = self.dock.config().tabs_chrome.header_height;
            let icon = if tab.and_then(|v| v.icon()).is_some() {
                f64::from(palette.resolved_tab_icon_size()).min(height)
            } else {
                0.
            };
            let dot = if tab.is_some_and(|v| v.dirty) {
                f64::from(finite_extent(palette.dirty_indicator_size).min(24.)).min(height)
            } else {
                0.
            };
            if self.titles.set_tab_slots(item, icon, dot) {
                self.solve_cache.solved = None;
            }
            self.solve_cache.metrics.set(item, sizing);
        }
        let metrics = self.solve_cache.metrics.clone();
        let idle = !self.dock.has_active_gesture();
        if idle
            && self.pending_reveal.is_none()
            && !self.reveal_popup_highlight
            && let Some(cache) = &self.solve_cache.solved
            && cache.frame.matches(&self.dock)
            && cache.frame.layout().bounds == bounds
            && cache.frame.layout().direction == environment.direction
            && cache.frame.pane_metrics() == &metrics
            && cache.scale == scale
            && cache.chrome == self.chrome
            && &cache.policy == self.dock.policy()
        {
            return Ok(SolvedWindow {
                dock: cache.frame.clone(),
                bars,
                overlay,
                slots: self.pending_slots,
            });
        }
        self.solve_cache.solved = None;
        let mut measurer = TabLabelMeasurer::new(
            text,
            &mut self.titles.nodes,
            environment.tab_style(&self.titles.tab_style),
            scale,
        );
        let mut solved = self.chrome.solve_panes(
            &self.dock,
            DOCK_SURFACE,
            bounds,
            environment.direction,
            metrics,
            &mut measurer,
        )?;
        let mut revealed = false;
        if let Some(item) = self.pending_reveal.take() {
            let key = TabKey::Item(item);
            revealed = solved
                .layout()
                .all_tabs()
                .find(|tabs| tabs.members.iter().any(|member| member.key == key))
                .and_then(|tabs| {
                    let strip = solved.strip(tabs.node)?;
                    Some(self.chrome.ensure_tab_visible(tabs.node, key, strip))
                })
                .unwrap_or(false);
        }
        if std::mem::take(&mut self.reveal_popup_highlight)
            && let Some(popup) = solved.popup()
            && let Some(key) = self.popup_highlight
        {
            let delta = popup.menu.ensure_row_visible(key) - popup.menu.scroll_offset;
            revealed |= self.chrome.scroll_popup(delta, &popup.menu);
        }
        if revealed {
            solved = self.chrome.solve_panes(
                &self.dock,
                DOCK_SURFACE,
                bounds,
                environment.direction,
                solved.pane_metrics().clone(),
                &mut measurer,
            )?;
        }
        if idle {
            self.solve_cache.solved = Some(CachedSurface {
                frame: solved.clone(),
                chrome: self.chrome.clone(),
                policy: self.dock.policy().clone(),
                scale,
            });
        }
        Ok(SolvedWindow {
            dock: solved,
            bars,
            overlay,
            slots: self.pending_slots,
        })
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn chrome_theme(
        &self,
        app: &impl HostApp,
        environment: &super::HostEnvironment,
    ) -> DockChromeTheme {
        if !environment.high_contrast
            && let Some(theme) = app.dock_chrome_theme().or(self.theme)
        {
            return theme;
        }
        DockChromeTheme::from_environment(environment.theme, environment.high_contrast)
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn admit_presentation(
        &mut self,
        surface: &SolvedWindow,
    ) -> Result<[Option<SurfaceId>; 3], HostError> {
        // Dock gestures use the bounds of the frame the user can interact with.
        let layout = surface.layout();
        // An idle cache hit shares the exact layout already admitted. Re-solving
        // it would allocate a second tree just to record the same viewport.
        if self.dock.has_active_gesture()
            || self
                .presented
                .as_ref()
                .is_none_or(|old| !std::ptr::eq(old.surface.layout(), layout))
        {
            self.dock.solve_frame_into(
                layout.surface,
                layout.bounds,
                layout.direction,
                surface.pane_metrics(),
                &mut self.admission,
            )?;
        }
        Ok(self.presented.as_ref().map_or([None; 3], |old| {
            let [top, bottom] = old.surface.bars;
            [top, bottom, old.surface.overlay].map(|pane| {
                let id = self.slots.surface(pane?.item)?;
                let visible = surface
                    .slots
                    .item(id)
                    .and_then(|item| surface.placement(item));
                visible.is_none().then_some(id)
            })
        }))
    }

    #[cfg(test)]
    pub(super) fn present_for_test(
        &mut self,
        surface: SolvedWindow,
        mapping: SurfaceMapping,
    ) -> Result<(), HostError> {
        self.admit_presentation(&surface)?;
        self.commit_presentation(surface, mapping);
        Ok(())
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn commit_presentation(&mut self, surface: SolvedWindow, mapping: SurfaceMapping) {
        self.slots = surface.slots;
        self.presentation_epoch = self.presentation_epoch.wrapping_add(1);
        let epoch = self.presentation_epoch;
        let scale_changed = self
            .presented
            .as_ref()
            .is_some_and(|frame| frame.mapping.scale() != mapping.scale());
        for &placement in surface.all_panes() {
            let pane = self
                .pane_presentations
                .entry(placement.item)
                .or_insert(PanePresentation {
                    placement,
                    generation: epoch,
                    last_seen: epoch,
                });
            if scale_changed || pane.placement != placement {
                pane.placement = placement;
                pane.generation = epoch;
            }
            pane.last_seen = epoch;
        }
        self.pane_presentations
            .retain(|_, pane| pane.last_seen == epoch);
        self.a11y.retain_chrome_nodes(&surface);
        self.commit_visuals();
        self.presented = Some(DockPresentation { surface, mapping });
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    fn commit_visuals(&mut self) {
        // Only publish changes after presentation. Never share the mutable tab map
        // with AccessKit, since a single dirty edit would detach the entire workspace.
        if !self.titles.visuals.changed_tabs.is_empty() {
            let visuals = Arc::make_mut(&mut self.titles.visuals);
            for item in visuals.changed_tabs.drain() {
                if visuals
                    .tabs
                    .get(&item)
                    .is_some_and(DockTabDecoration::is_dirty)
                {
                    self.a11y.dirty_tabs.insert(item);
                } else {
                    self.a11y.dirty_tabs.remove(&item);
                }
            }
        }
        self.a11y.actions = Arc::clone(&self.titles.visuals.actions);
    }

    pub(super) fn pane_presentation(&self, pane: PanePlacement) -> Option<u64> {
        Some(self.pane_presentations.get(&pane.item)?.generation)
    }
}

impl HostSession {
    /// Override chrome after installing a layout. `None` follows native theme changes.
    pub fn set_dock_chrome(
        &mut self,
        theme: Option<DockChromeTheme>,
        metrics: DockMetrics,
    ) -> Result<(), HostError> {
        let dock = self.dock.as_mut().ok_or(HostError::Dock)?;
        if dock.theme != theme || dock.metrics != metrics {
            dock.theme = theme;
            dock.metrics = metrics;
            self.redraw_dock_workspace();
        }
        Ok(())
    }

    /// Current geometry of the installed workspace, including host metric overrides.
    pub fn dock_layout_config(&self) -> Option<&dockspace::LayoutConfig> {
        Some(self.dock.as_ref()?.dock.config())
    }

    /// Replaces layout geometry between gestures. Changes to DockMetrics still set header height.
    pub fn set_dock_layout_config(
        &mut self,
        config: dockspace::LayoutConfig,
    ) -> Result<bool, HostError> {
        let dock = self.dock.as_mut().ok_or(HostError::Dock)?;
        let changed = WorkspaceManager::set_layout_config(&mut dock.dock, config)
            .map_err(|_| HostError::Dock)?;
        if changed {
            self.redraw_dock_workspace();
        }
        Ok(changed)
    }

    /// Returns the presentation mode of a primary workspace drawer, if present.
    pub fn edge_dock_mode(&self, side: dockspace::DockSide) -> Option<dockspace::EdgeDockMode> {
        self.dock.as_ref()?.dock.edge_dock_mode(DOCK_SURFACE, side)
    }

    /// Changes a primary drawer's presentation without rebuilding the workspace.
    pub fn set_edge_dock_mode(
        &mut self,
        side: dockspace::DockSide,
        mode: dockspace::EdgeDockMode,
    ) -> Result<bool, HostError> {
        let dock = self.dock.as_mut().ok_or(HostError::Dock)?;
        let changed =
            WorkspaceManager::set_edge_dock_mode(&mut dock.dock, DOCK_SURFACE, side, mode)?;
        if changed {
            self.redraw_dock_workspace();
        }
        Ok(changed)
    }

    /// Finds the current tab group for a registered pane, including before first presentation.
    pub fn dock_tabs_node(&self, pane: SurfaceId) -> Option<dockspace::NodeId> {
        let dock = self.dock.as_ref()?;
        let location = dock.dock.item_location(dock.bound_item(pane)?)?;
        location.tab_index.map(|_| location.node)
    }

    /// Replaces an open pane's decoration. Passing the default clears it.
    pub fn set_dock_tab_decoration(
        &mut self,
        pane: SurfaceId,
        decoration: DockTabDecoration,
    ) -> Result<(), HostError> {
        let dock = self.dock.as_mut().ok_or(HostError::Dock)?;
        let item = dock.dock_item(pane)?;
        if !dock.is_item_open(item) || !self.surfaces.contains_key(&pane) {
            return Err(HostError::Dock);
        }
        let old = dock.titles.visuals.tabs.get(&item);
        if old == Some(&decoration) || (old.is_none() && decoration == DockTabDecoration::default())
        {
            return Ok(());
        }
        Arc::make_mut(&mut dock.titles.visuals).set_tab(item, decoration);
        self.redraw_dock_workspace();
        Ok(())
    }

    /// Returns the decoration registered for an open pane, including inactive tabs.
    pub fn dock_tab_decoration(&self, pane: SurfaceId) -> Option<&DockTabDecoration> {
        let dock = self.dock.as_ref()?;
        let item = dock.dock_item(pane).ok()?;
        dock.titles
            .visuals
            .tabs
            .get(&item)
            .filter(|_| dock.is_item_open(item))
    }

    /// Overrides the icon and accessible name for an action in the installed workspace.
    pub fn set_dock_header_action_visual(
        &mut self,
        action: HeaderActionId,
        visual: DockHeaderActionVisual,
    ) {
        self.update_header_visual(None, action, Some(visual));
    }

    /// Restores the built-in glyph and accessible name for an action.
    pub fn clear_dock_header_action_visual(&mut self, action: HeaderActionId) {
        self.update_header_visual(None, action, None);
    }

    /// Overrides a header button in one tab group only.
    pub fn set_dock_group_header_action_visual(
        &mut self,
        node: dockspace::NodeId,
        action: HeaderActionId,
        visual: DockHeaderActionVisual,
    ) {
        self.update_header_visual(Some(node), action, Some(visual));
    }

    /// Restores the workspace default for one group's action.
    pub fn clear_dock_group_header_action_visual(
        &mut self,
        node: dockspace::NodeId,
        action: HeaderActionId,
    ) {
        self.update_header_visual(Some(node), action, None);
    }

    fn update_header_visual(
        &mut self,
        node: Option<dockspace::NodeId>,
        action: HeaderActionId,
        visual: Option<DockHeaderActionVisual>,
    ) {
        let Some(dock) = &mut self.dock else { return };
        let actions = &mut Arc::make_mut(&mut dock.titles.visuals).actions;
        let old = match node {
            Some(group) => actions.groups.get(&(group, action)),
            None => actions.global.get(&action),
        };
        if old == visual.as_ref() {
            return;
        }
        let actions = Arc::make_mut(actions);
        match (node, visual) {
            (Some(group), Some(visual)) => actions.groups.insert((group, action), visual),
            (Some(group), None) => actions.groups.remove(&(group, action)),
            (None, Some(visual)) => actions.global.insert(action, visual),
            (None, None) => actions.global.remove(&action),
        };
        self.redraw_dock_workspace();
    }

    /// Sets logical leading and trailing slots. Two empty slices remove the registration.
    pub fn set_dock_header_actions(
        &mut self,
        node: dockspace::NodeId,
        leading: &[HeaderActionSlot],
        trailing: &[HeaderActionSlot],
    ) -> Result<(), HostError> {
        let dock = self.dock.as_mut().ok_or(HostError::Dock)?;
        if !(leading.is_empty() && trailing.is_empty())
            && dock.dock.tabs_members(node).is_none()
            && !dock.dock.items_in_node(node).into_iter().any(|item| {
                dock.dock
                    .item_location(item)
                    .is_some_and(|loc| loc.node == node && loc.tab_index.is_none())
            })
        {
            return Err(HostError::Dock);
        }
        dock.chrome.set_header_actions(node, leading, trailing);
        self.redraw_dock_workspace();
        Ok(())
    }

    fn redraw_dock_workspace(&mut self) {
        if let Some(window) = self.windows.get_mut(&HostWindowId::PRIMARY) {
            window.request_redraw();
        }
    }

    /// Installs a contained docking workspace before the native event loop starts.
    /// Numeric item IDs correspond to the IDs passed to `add_tab`.
    pub fn set_dockspace(&mut self, layout: DockLayout) -> Result<(), HostError> {
        let dock = Dockspace::from_layout(layout, policy())?;
        self.install_dock(DockContainer::new(dock, None, HashMap::new())?)
    }

    /// Installs a workspace with an upstream external key map for JSON snapshots.
    pub fn set_dockspace_document(
        &mut self,
        layout: DockLayout,
        keys: ItemKeyMap,
        panes: impl IntoIterator<Item = (ItemId, SurfaceId)>,
    ) -> Result<(), HostError> {
        let dock = Dockspace::from_layout(layout, policy())?;
        let mut bindings = HashMap::new();
        for (item, surface) in panes {
            if keys.key_of(item).is_none() || bindings.insert(item, surface).is_some() {
                return Err(HostError::Dock);
            }
        }
        self.install_dock(DockContainer::new(dock, Some(keys), bindings)?)
    }

    /// Cold-start restore of a dockspace document. On rejection the installed fallback is unchanged.
    pub fn restore_dockspace_document(
        &mut self,
        json: &[u8],
        panel_id: impl Fn(&str) -> Option<SurfaceId>,
    ) -> Result<(), HostError> {
        self.restore_dockspace_document_with_policy(json, panel_id, UnknownPanePolicy::Reject)
            .map(|_| ())
    }

    pub fn restore_dockspace_document_with_policy(
        &mut self,
        json: &[u8],
        panel_id: impl Fn(&str) -> Option<SurfaceId>,
        unknown: UnknownPanePolicy,
    ) -> Result<Vec<ExternalKey>, HostError> {
        let text = std::str::from_utf8(json).map_err(|_| HostError::Dock)?;
        let document = DockDocument::from_json(text)?;
        let mut keys = ItemKeyMap::new();
        let mut recognized: HashMap<ExternalKey, SurfaceId> = HashMap::new();
        let surfaces = &self.surfaces;
        let (layout, report) =
            document.into_layout_with_policy(&mut keys, UnknownKeyPolicy::Prune, |key| {
                let Some(surface) =
                    panel_id(key.as_str()).filter(|surface| surfaces.contains_key(surface))
                else {
                    return false;
                };
                recognized.insert(key.clone(), surface);
                true
            })?;
        if unknown == UnknownPanePolicy::Reject && !report.pruned_keys.is_empty() {
            return Err(HostError::Dock);
        }
        let bindings: HashMap<_, _> = keys
            .iter()
            .filter_map(|(item, key)| Some((item, *recognized.get(key)?)))
            .collect();
        let dock = Dockspace::from_layout(layout, policy())?;
        self.install_dock(DockContainer::new(dock, Some(keys), bindings)?)?;
        Ok(report.pruned_keys)
    }

    fn install_dock(&mut self, mut dock: DockContainer) -> Result<(), HostError> {
        if !self.windows.is_empty()
            || dock
                .dock
                .all_items_iter()
                .any(|item| !self.surfaces.contains_key(&dock.surface(item)))
        {
            return Err(HostError::Dock);
        }
        if let Some(previous) = &self.dock {
            dock.pending_slots =
                ChromeBindings::resolve(previous.pending_slots.config, &dock, &self.surfaces)?;
        }
        self.dock = Some(Box::new(dock));
        Ok(())
    }

    /// Persistent edit counter for this workspace, including native placement and stacking.
    pub fn dock_durable_version(&self) -> Option<u64> {
        self.dock.as_ref().map(|dock| dock.dock.durable_version())
    }

    /// Saves the upstream layout document, including its stable external pane keys.
    pub fn snapshot_workspace(&mut self) -> Result<Vec<u8>, HostError> {
        let dock = self.dock.as_ref().ok_or(HostError::Dock)?;
        let keys = dock.keys.as_ref().ok_or(HostError::Dock)?;
        let document = dock.dock.save_document(keys, None)?;
        Ok(document.to_json_pretty()?.into_bytes())
    }

    pub(super) fn window_for_surface(&self, surface: SurfaceId) -> Option<HostWindowId> {
        if self.dock.as_ref().is_some_and(|dock| {
            dock.placement(surface).is_some()
                || dock
                    .bound_item(surface)
                    .is_some_and(|item| dock.is_primary_item(item))
        }) {
            return Some(HostWindowId::PRIMARY);
        }
        self.windows.iter().find_map(|(&id, window)| {
            (!window.retiring
                && (window.active == Some(surface) || window.pending == Some(surface)))
            .then_some(id)
        })
    }

    pub(super) fn window_surfaces(&self, id: HostWindowId) -> Vec<SurfaceId> {
        if id == HostWindowId::PRIMARY
            && let Some(dock) = &self.dock
        {
            return dock.open_surfaces();
        }
        let Some(window) = self.windows.get(&id).filter(|window| !window.retiring) else {
            return Vec::new();
        };
        self.window_tabs(id, window.active, window.pending)
    }

    pub(super) fn window_tabs(
        &self,
        id: HostWindowId,
        active: Option<SurfaceId>,
        pending: Option<SurfaceId>,
    ) -> Vec<SurfaceId> {
        let retained = self.tab_owners.iter().filter_map(|(&surface, &owner)| {
            (owner == id
                && self.surfaces.contains_key(&surface)
                && self.window_for_surface(surface).is_none_or(|presenting| {
                    presenting == id
                        || self
                            .windows
                            .get(&presenting)
                            .is_some_and(|w| w.popup.is_some())
                }))
            .then_some(surface)
        });
        let mut surfaces: Vec<_> = active.into_iter().chain(pending).chain(retained).collect();
        surfaces.sort_unstable();
        surfaces.dedup();
        surfaces
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DockChromeAction {
    ToggleEdgeMode {
        side: dockspace::DockSide,
    },
    HeaderAction {
        group: dockspace::NodeId,
        action: HeaderActionId,
    },
    Splitter {
        id: dockspace::SplitterId,
    },
    ActivateTab {
        tabs_node: dockspace::NodeId,
        key: TabKey,
    },
    CloseTab {
        key: TabKey,
    },
    ToggleOverflow {
        tabs_node: dockspace::NodeId,
    },
}

struct SplitterNode {
    external: accesskit::NodeId,
    neighbors: [Vec<dockspace::NodeId>; 2],
}

impl SplitterNode {
    fn new(neighbors: [Vec<dockspace::NodeId>; 2]) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        // Keep the splitter namespace distinct from tab chrome across remounts.
        static NEXT: AtomicU64 = AtomicU64::new((1 << 62) | (5 << 56));
        Self {
            external: accesskit::NodeId(NEXT.fetch_add(1, Ordering::Relaxed)),
            neighbors,
        }
    }
}

#[derive(Default)]
pub(super) struct DockAccessibility {
    dirty_tabs: HashSet<ItemId>,
    actions: Arc<HeaderVisuals>,
    pub(super) active: bool,
    pub(super) next_scroll_update: Option<Instant>,
    projection_dirty: bool,
    splitter_focus: Option<dockspace::SplitterId>,
    modal_scope: DockModalScope,
    window_nodes: Vec<(accesskit::NodeId, accesskit::Node)>,
    focus: Option<(accesskit::NodeId, accesskit::TreeId)>,
    chrome_actions: HashMap<accesskit::NodeId, DockChromeAction>,
    splitter_nodes: HashMap<dockspace::SplitterId, SplitterNode>,
    edge_mode_nodes: HashMap<dockspace::DockSide, accesskit::NodeId>,
    pub(super) panes: HashMap<SurfaceId, PaneAccessibility>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum DockModalScope {
    #[default]
    Open,
    Pane(SurfaceId),
    Blocked,
}

impl DockModalScope {
    pub(super) fn blocks(self, target: Option<SurfaceId>) -> bool {
        match self {
            Self::Open => false,
            Self::Pane(allowed) => target != Some(allowed),
            Self::Blocked => true,
        }
    }
}

fn dock_chrome_node_id(
    kind: u64,
    tabs_node: dockspace::NodeId,
    key: Option<TabKey>,
) -> accesskit::NodeId {
    const CHROME_TAG: u64 = 1u64 << 62;
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |h: &mut u64, value: u64| {
        for byte in value.to_le_bytes() {
            *h ^= u64::from(byte);
            *h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    mix(&mut hash, tabs_node.get());
    if let Some(key) = key {
        match key {
            TabKey::Item(item) => {
                mix(&mut hash, 1);
                mix(&mut hash, item.get());
            }
            TabKey::Layout(node) => {
                mix(&mut hash, 2);
                mix(&mut hash, node.get());
            }
        }
    }
    let payload = hash & ((1u64 << 54) - 1);
    accesskit::NodeId(CHROME_TAG | ((kind & 0x7) << 56) | payload)
}

fn dock_rect(rect: LogicalRect, mapping: SurfaceMapping) -> accesskit::Rect {
    let [x0, y0] = mapping
        .physical_point([rect.x() as f32, rect.y() as f32])
        .map(f64::from);
    let [x1, y1] = mapping
        .physical_point([
            (rect.x() + rect.width()) as f32,
            (rect.y() + rect.height()) as f32,
        ])
        .map(f64::from);
    accesskit::Rect::new(x0, y0, x1, y1)
}

pub(super) struct PaneAccessibility {
    pub(super) bridge: crate::a11y::Accessibility,
    sampled_at: Option<Instant>,
    published_tree: Option<accesskit::TreeId>,
}

pub(super) struct DockA11yChrome<'a> {
    pub(super) surface: &'a SolvedSurface,
    pub(super) dock: &'a Dockspace,
    pub(super) bindings: &'a HashMap<ItemId, SurfaceId>,
}

fn edge_mode_bounds(surface: &SolvedSurface, side: dockspace::DockSide) -> Option<LogicalRect> {
    let bounds = surface.edge_strip(side)?.mode_bounds?;
    (surface.hit_test(bounds.center()) == Some(fret_dockspace::SurfaceHit::EdgeDockMode { side }))
        .then_some(bounds)
}

fn edge_mode_label(side: dockspace::DockSide, mode: dockspace::EdgeDockMode) -> &'static str {
    use dockspace::{DockSide::*, EdgeDockMode::*};
    match (side, mode) {
        (Left, Docked) => "Switch Left drawer to island mode",
        (Right, Docked) => "Switch Right drawer to island mode",
        (Top, Docked) => "Switch Top drawer to island mode",
        (Bottom, Docked) => "Switch Bottom drawer to island mode",
        (Left, Island) => "Switch Left drawer to docked mode",
        (Right, Island) => "Switch Right drawer to docked mode",
        (Top, Island) => "Switch Top drawer to docked mode",
        (Bottom, Island) => "Switch Bottom drawer to docked mode",
    }
}

impl DockAccessibility {
    fn retain_chrome_nodes(&mut self, surface: &SolvedSurface) {
        self.edge_mode_nodes.retain(|&side, id| {
            let live = edge_mode_bounds(surface, side).is_some();
            if !live {
                self.chrome_actions.remove(id);
            }
            live
        });
        self.splitter_nodes.retain(|id, node| {
            let live = surface.splitter_neighbors(*id) == Some(&node.neighbors);
            if !live {
                self.chrome_actions.remove(&node.external);
            }
            live
        });
    }

    pub(super) fn set_active(&mut self, active: bool) {
        *self = Self {
            active,
            projection_dirty: active,
            dirty_tabs: std::mem::take(&mut self.dirty_tabs),
            actions: Arc::clone(&self.actions),
            splitter_focus: self.splitter_focus,
            modal_scope: self.modal_scope,
            ..Default::default()
        };
    }

    pub(super) fn focus_splitter(&mut self, focus: Option<dockspace::SplitterId>) {
        self.projection_dirty |= self.active && focus != self.splitter_focus;
        self.splitter_focus = focus;
    }

    pub(super) fn set_modal_scope(&mut self, scope: DockModalScope) -> bool {
        let changed = self.active && self.modal_scope != scope;
        if scope.blocks(None) {
            for (_, id) in self.edge_mode_nodes.drain() {
                self.chrome_actions.remove(&id);
            }
        }
        self.modal_scope = scope;
        self.projection_dirty |= changed;
        changed
    }

    pub(super) fn needs_publish(&self) -> bool {
        self.active && (self.projection_dirty || self.next_scroll_update.is_some())
    }

    pub(super) fn chrome_action(&self, node: accesskit::NodeId) -> Option<DockChromeAction> {
        self.chrome_actions.get(&node).copied()
    }

    #[cfg(test)]
    pub(super) fn published_chrome_node(
        &self,
        action: DockChromeAction,
    ) -> Option<accesskit::NodeId> {
        self.chrome_actions
            .iter()
            .find_map(|(&node, &published)| (published == action).then_some(node))
    }

    #[cfg(test)]
    pub(super) fn publish(
        &mut self,
        panes: &[(SurfaceId, PanePlacement)],
        focused: Option<SurfaceId>,
        mapping: SurfaceMapping,
        context: (
            &mut super::Surfaces,
            &mut TextLayoutCache,
            &mut impl HostApp,
        ),
        now: Instant,
        deliver: impl FnMut(accesskit::TreeUpdate),
    ) {
        self.publish_with_chrome(
            (panes, None, |_| true),
            focused,
            mapping,
            context,
            now,
            deliver,
        );
    }

    pub(super) fn publish_with_chrome(
        &mut self,
        (panes, chrome, ready): (
            &[(SurfaceId, PanePlacement)],
            Option<DockA11yChrome<'_>>,
            impl Fn(SurfaceId) -> bool,
        ),
        focused: Option<SurfaceId>,
        mapping: SurfaceMapping,
        (surfaces, text, app): (
            &mut super::Surfaces,
            &mut TextLayoutCache,
            &mut impl HostApp,
        ),
        now: Instant,
        mut deliver: impl FnMut(accesskit::TreeUpdate),
    ) {
        use accesskit::{Action, Affine, Node, NodeId, Role, TreeId, TreeInfo, TreeUpdate};
        self.next_scroll_update = None;
        if !self.active {
            return;
        }
        let root_id = NodeId(u64::MAX);
        let scope = self.modal_scope;
        let visible: HashSet<_> = panes.iter().map(|(surface, _)| *surface).collect();
        self.panes
            .retain(|surface, _| visible.contains(surface) && !scope.blocks(Some(*surface)));
        self.chrome_actions.clear();
        let mut nodes = Vec::new();
        let mut children = Vec::new();
        let mut subtree_updates = Vec::new();
        let mut focus = None;
        let scale = f64::from(mapping.scale());

        if chrome.is_none() {
            self.edge_mode_nodes.clear();
        }
        // Publish native Dock tab strips (including overflowed tabs, close actions, and overflow trigger).
        if let Some(DockA11yChrome {
            surface: dock_surface,
            dock,
            bindings,
        }) = chrome.filter(|_| !scope.blocks(None))
        {
            let layout = dock_surface.layout();
            self.retain_chrome_nodes(dock_surface);
            for edge in &layout.edge_docks {
                let side = edge.side;
                let Some(bounds) = edge_mode_bounds(dock_surface, side) else {
                    continue;
                };
                let id = *self.edge_mode_nodes.entry(side).or_insert_with(|| {
                    use std::sync::atomic::{AtomicU64, Ordering};
                    static NEXT: AtomicU64 = AtomicU64::new((1 << 62) | (7 << 56));
                    NodeId(NEXT.fetch_add(1, Ordering::Relaxed))
                });
                let mut button = Node::new(Role::Button);
                button.set_label(edge_mode_label(edge.physical_side, edge.mode));
                button.set_bounds(dock_rect(bounds, mapping));
                button.add_action(Action::Click);
                self.chrome_actions
                    .insert(id, DockChromeAction::ToggleEdgeMode { side });
                children.push(id);
                nodes.push((id, button));
            }
            for frame in &layout.contained {
                let Some(title) = dock_surface.floating_header(frame.id) else {
                    continue;
                };
                let group = title.node();
                let header = title.header();
                for action in header
                    .leading_actions
                    .iter()
                    .chain(&header.trailing_actions)
                {
                    let Some(bounds) = action.bounds.intersect(frame.clip_bounds) else {
                        continue;
                    };
                    if !matches!(dock_surface.hit_test(bounds.center()), Some(fret_dockspace::SurfaceHit::TabStrip {
                        tabs_node, hit: fret_dockspace::dockspace_chrome::TabStripHit::Action(id), ..
                    }) if tabs_node == group && id == action.id)
                    {
                        continue;
                    }
                    let (id, mut button) = native_dock::header_button(
                        group,
                        action,
                        self.actions.get(group, action.id),
                        mapping,
                    );
                    button.set_bounds(dock_rect(bounds, mapping));
                    self.chrome_actions.insert(
                        id,
                        DockChromeAction::HeaderAction {
                            group,
                            action: action.id,
                        },
                    );
                    children.push(id);
                    nodes.push((id, button));
                }
            }
            for split in layout.all_splitters() {
                let Some(neighbors) = dock_surface.splitter_neighbors(split.id) else {
                    continue;
                };
                let id = self
                    .splitter_nodes
                    .entry(split.id)
                    .or_insert_with(|| SplitterNode::new(neighbors.clone()))
                    .external;
                let mut node = Node::new(Role::Splitter);
                node.set_label("Resize panes");
                node.set_bounds(dock_rect(split.hit_bounds, mapping));
                node.set_orientation(match split.axis {
                    dockspace::Axis::Horizontal => accesskit::Orientation::Vertical,
                    dockspace::Axis::Vertical => accesskit::Orientation::Horizontal,
                });
                if split.operable
                    && let Some(range) = dock_surface.splitter_range(split.id)
                {
                    node.set_numeric_value(range.current);
                    node.set_min_numeric_value(range.min);
                    node.set_max_numeric_value(range.max);
                    node.add_action(accesskit::Action::Focus);
                    node.add_action(accesskit::Action::Increment);
                    node.add_action(accesskit::Action::Decrement);
                    node.add_action(Action::SetValue);
                    self.chrome_actions
                        .insert(id, DockChromeAction::Splitter { id: split.id });
                    if self.splitter_focus == Some(split.id) {
                        focus = Some((id, TreeId::ROOT));
                    }
                } else {
                    node.set_disabled();
                }
                children.push(id);
                nodes.push((id, node));
            }
            for solved_tabs in dock_surface.layout().all_tabs() {
                let Some(strip) = dock_surface.strip(solved_tabs.node) else {
                    continue;
                };
                let Some(header) = solved_tabs.header_bounds else {
                    continue;
                };
                let list_id = dock_chrome_node_id(1, solved_tabs.node, None);
                let mut list_children = Vec::new();
                for member in solved_tabs.visible_members() {
                    let title = match member.key {
                        TabKey::Item(item) => {
                            let surface = bindings
                                .get(&item)
                                .copied()
                                .unwrap_or(SurfaceId(item.get()));
                            app.pane_title(surface).unwrap_or("Pane")
                        }
                        TabKey::Layout(_) => member.layout_title.as_deref().unwrap_or("Group"),
                    };
                    let tab_id = dock_chrome_node_id(2, solved_tabs.node, Some(member.key));
                    let visible_tab = strip.tabs.iter().find(|entry| entry.key == member.key);
                    let popup_row =
                        dock_surface
                            .popup()
                            .filter(|popup| popup.tabs_node == solved_tabs.node)
                            .and_then(|popup| {
                                popup.menu.rows.iter().find(|row| {
                                    row.key == member.key && row.visible_bounds.is_some()
                                })
                            });
                    let bounds = popup_row
                        .and_then(|row| row.visible_bounds)
                        .or_else(|| visible_tab.map(|entry| entry.visible_bounds))
                        .filter(|rect| rect.width() > 0.0 && rect.height() > 0.0)
                        .or(strip.overflow_menu)
                        .unwrap_or(header);
                    let mut tab = Node::new(Role::Tab);
                    tab.set_label(title);
                    if member
                        .item
                        .is_some_and(|item| self.dirty_tabs.contains(&item))
                    {
                        tab.set_description("Unsaved changes");
                    }
                    tab.set_selected(member.selected);
                    tab.set_bounds(dock_rect(bounds, mapping));
                    tab.add_action(Action::Click);
                    tab.add_action(Action::Focus);
                    if dock.can_close_tab(solved_tabs.node, member.key) {
                        let close_id = dock_chrome_node_id(3, solved_tabs.node, Some(member.key));
                        let close_bounds = popup_row
                            .map_or_else(
                                || visible_tab.and_then(|entry| entry.close_bounds()),
                                |row| row.close_bounds(),
                            )
                            .unwrap_or(bounds);
                        let mut close = Node::new(Role::Button);
                        close.set_label(format!("Close {title}"));
                        close.set_bounds(dock_rect(close_bounds, mapping));
                        close.add_action(Action::Click);
                        tab.set_children(vec![close_id]);
                        self.chrome_actions
                            .insert(close_id, DockChromeAction::CloseTab { key: member.key });
                        nodes.push((close_id, close));
                    }
                    self.chrome_actions.insert(
                        tab_id,
                        DockChromeAction::ActivateTab {
                            tabs_node: solved_tabs.node,
                            key: member.key,
                        },
                    );
                    list_children.push(tab_id);
                    nodes.push((tab_id, tab));
                }
                if let Some(overflow_rect) = strip.overflow_menu {
                    let overflow_id = dock_chrome_node_id(4, solved_tabs.node, None);
                    let mut overflow = Node::new(Role::Button);
                    overflow.set_label("More tabs");
                    overflow.set_expanded(
                        dock_surface
                            .popup()
                            .is_some_and(|popup| popup.tabs_node == solved_tabs.node),
                    );
                    overflow.set_bounds(dock_rect(overflow_rect, mapping));
                    overflow.add_action(Action::Click);
                    self.chrome_actions.insert(
                        overflow_id,
                        DockChromeAction::ToggleOverflow {
                            tabs_node: solved_tabs.node,
                        },
                    );
                    list_children.push(overflow_id);
                    nodes.push((overflow_id, overflow));
                }
                for action in strip.leading_actions.iter().chain(&strip.trailing_actions) {
                    let (id, button) = native_dock::header_button(
                        solved_tabs.node,
                        action,
                        self.actions.get(solved_tabs.node, action.id),
                        mapping,
                    );
                    self.chrome_actions.insert(
                        id,
                        DockChromeAction::HeaderAction {
                            group: solved_tabs.node,
                            action: action.id,
                        },
                    );
                    list_children.push(id);
                    nodes.push((id, button));
                }
                let mut list = Node::new(Role::TabList);
                list.set_bounds(dock_rect(header, mapping));
                list.set_children(list_children);
                children.push(list_id);
                nodes.push((list_id, list));
            }
        }
        for &(surface, pane) in panes {
            if scope.blocks(Some(surface)) {
                continue;
            }
            let Some((ui, _)) = surfaces.get_mut(&surface) else {
                continue;
            };
            let ready = ready(surface);
            let published_tree = if ready {
                ui.tree_id
            } else if let Some(tree) = self
                .panes
                .get(&surface)
                .and_then(|pane| pane.published_tree)
            {
                tree
            } else {
                continue;
            };
            let graft_id = NodeId(surface.0);
            let mut graft = Node::new(Role::GenericContainer);
            graft.set_tree_id(published_tree);
            let origin = [pane.layout_bounds.x, pane.layout_bounds.y];
            let Some(clip) = pane.clip.intersection(pane.layout_bounds) else {
                continue;
            };
            let clip = clip.translated([-origin[0], -origin[1]]);
            graft.set_bounds(accesskit::Rect::new(
                f64::from(clip.x),
                f64::from(clip.y),
                f64::from(clip.x + clip.width),
                f64::from(clip.y + clip.height),
            ));
            graft.set_clips_children();
            let [x, y] = mapping.physical_point(origin).map(f64::from);
            graft.set_transform(Affine::new([scale, 0.0, 0.0, scale, x, y]));
            children.push(graft_id);
            nodes.push((graft_id, graft));
            if focus.is_none() && focused == Some(surface) {
                focus = Some((graft_id, published_tree));
            }
            if !ready {
                continue;
            }
            let a11y = self.panes.entry(surface).or_insert_with(|| {
                let mut bridge = crate::a11y::Accessibility::default();
                bridge.set_active(true);
                PaneAccessibility {
                    bridge,
                    sampled_at: None,
                    published_tree: None,
                }
            });
            a11y.bridge.begin_virtual_viewport_publish();
            app.publish_virtual_viewports(surface, ui, &mut a11y.bridge);
            ui.publish_mounted_virtual_viewports_inner(&mut a11y.bridge);
            {
                let (mounts, bundles) = app.frame_mount_group(surface);
                for mount in mounts {
                    ui.publish_blueprint_virtual_viewports(mount, &mut a11y.bridge);
                }
                for bundle in bundles {
                    ui.publish_bundle_virtual_viewports(bundle, &mut a11y.bridge);
                }
            }
            a11y.bridge.finish_auto_virtual_viewport_pass();
            let frame = sample_accessibility_scroll(ui, &mut a11y.sampled_at, now);
            let mut pane_updates: Vec<_> = a11y
                .bridge
                .update_with_scroll(
                    &ui.tree,
                    ui.root,
                    text,
                    crate::a11y::GraftTarget {
                        tree_id: ui.tree_id,
                        scale,
                    },
                    frame,
                )
                .into_iter()
                .filter(|update| update.tree_id == ui.tree_id)
                .collect();
            if let Some(target_node) = app.custom_accessibility_target(surface)
                && let Some(target_access_id) = a11y.bridge.published_id(target_node)
            {
                let emitted_base = pane_updates
                    .iter()
                    .rev()
                    .flat_map(|update| update.nodes.iter().rev())
                    .find(|(id, _)| *id == target_access_id)
                    .map(|(_, node)| node.clone());
                if app.needs_custom_accessibility_update(
                    surface,
                    ui,
                    target_access_id,
                    emitted_base.as_ref(),
                ) {
                    let focus = pane_updates
                        .last()
                        .map(|update| update.focus)
                        .or_else(|| {
                            ui.tree
                                .focused_for_seat(fret_core::SeatId::PRIMARY)
                                .and_then(|node| a11y.bridge.published_id(node))
                        })
                        .or_else(|| a11y.bridge.published_id(ui.root))
                        .unwrap_or(target_access_id);
                    let custom = app.build_custom_accessibility_update(
                        surface,
                        ui,
                        text,
                        target_access_id,
                        emitted_base.as_ref(),
                        focus,
                    );
                    pane_updates.push(custom);
                }
            }
            subtree_updates.extend(pane_updates);
            self.next_scroll_update = self
                .next_scroll_update
                .into_iter()
                .chain(a11y.bridge.next_scroll_update_after().map(|dt| now + dt))
                .min();
            a11y.published_tree = Some(ui.tree_id);
        }
        let mut root = Node::new(Role::Window);
        root.set_children(children);
        nodes.push((root_id, root));
        if self.window_nodes != nodes {
            let initial = self.window_nodes.is_empty();
            self.focus = self.focus.filter(|(id, tree)| {
                nodes.iter().any(|(node_id, node)| {
                    id == node_id && node.tree_id().unwrap_or(TreeId::ROOT) == *tree
                })
            });
            deliver(TreeUpdate {
                nodes: nodes.clone(),
                tree: initial.then(|| TreeInfo::new(root_id)),
                tree_id: TreeId::ROOT,
                focus: self.focus.map_or(root_id, |(id, _)| id),
            });
            self.window_nodes = nodes;
        }
        for update in subtree_updates {
            deliver(update);
        }
        if focus != self.focus {
            self.focus = focus;
            deliver(TreeUpdate {
                nodes: Vec::new(),
                tree: None,
                tree_id: TreeId::ROOT,
                focus: focus.map_or(root_id, |(id, _)| id),
            });
        }
        self.projection_dirty = false;
    }
}

#[cfg(test)]
mod chrome_tests {
    use super::*;
    use dockspace::{DockNode, DockRoot, DockSurface, FloatingId, FloatingSpec, RootId};

    fn floats() -> DockContainer {
        let mut surface = DockSurface::new(
            DOCK_SURFACE,
            DockRoot::new(
                RootId::const_new::<3>(),
                DockNode::tabs([ItemId::const_new::<3>()]),
            ),
        );
        surface.main = None;
        for id in [1, 2] {
            surface.floating.push(FloatingSpec::new(
                FloatingId::try_new(id).unwrap(),
                DockRoot::new(
                    RootId::try_new(id).unwrap(),
                    DockNode::pane(ItemId::try_new(id).unwrap()),
                ),
                LogicalRect::new(0., 0., 300., 200.).unwrap(),
            ));
        }
        DockContainer::new(
            Dockspace::from_layout(DockLayout::new([surface]).unwrap(), policy()).unwrap(),
            None,
            HashMap::new(),
        )
        .unwrap()
    }

    #[test]
    fn no_main_show_and_dock_back_allocate_around_floats_and_reject_atomically() {
        let mut dock = floats();
        dock.show(SurfaceId(3)).unwrap();
        let layout = dock.dock.to_layout();
        let main = layout.surfaces[0].main.as_ref().unwrap();
        assert!(![1, 2].contains(&main.id.get()));
        assert_eq!(layout.surfaces[0].floating.len(), 2);
        let mut dock = floats();
        dock.dock_back(SurfaceId(2)).unwrap();
        let layout = dock.dock.to_layout();
        assert_eq!(layout.surfaces[0].floating.len(), 1);
        assert_ne!(layout.surfaces[0].main.as_ref().unwrap().id.get(), 1);
        let before = format!("{:?}", dock.dock);
        let focus = (dock.pending_focus, dock.pending_reveal);
        assert!(dock.dock_back(SurfaceId(2)).is_err());
        assert_eq!(format!("{:?}", dock.dock), before);
        assert_eq!(focus, (dock.pending_focus, dock.pending_reveal));
        dock.dock_back(SurfaceId(1)).unwrap();
        assert!(dock.dock.to_layout().surfaces[0].floating.is_empty());
    }

    #[test]
    fn last_central_tab_docks_back_and_reopens_in_the_same_root() {
        let item = ItemId::const_new::<1>();
        let surface = SurfaceId(item.get());
        let mut dock = DockContainer::new(
            Dockspace::from_layout(DockLayout::single(DockNode::central_tabs([item])), policy())
                .unwrap(),
            None,
            HashMap::new(),
        )
        .unwrap();
        let original = dock.dock.item_location(item).unwrap();
        for _ in 0..3 {
            dock.float(surface).unwrap();
            assert_ne!(dock.dock.item_location(item).unwrap().root, original.root);
            assert_eq!(dock.dock.main_root(DOCK_SURFACE), Some(original.root));
            assert!(dock.dock.items_in_root(original.root).is_empty());
            dock.dock_back(surface).unwrap();
            assert_eq!(dock.dock.item_location(item), Some(original));
            assert!(dock.dock.to_layout().surfaces[0].floating.is_empty());

            Arc::make_mut(&mut dock.titles.visuals)
                .tabs
                .insert(item, DockTabDecoration::default().with_dirty(true));
            dock.request_close(surface).unwrap();
            let close = dock.pending_closes.pop().unwrap();
            dock.resolve_close_plan(close.request_id, CloseDecision::Allow);
            assert!(!dock.titles.visuals.tabs.contains_key(&item));
            assert!(dock.closing.remove(&surface));
            assert!(dock.dock.item_location(item).is_none());
            assert_eq!(dock.dock.main_root(DOCK_SURFACE), Some(original.root));
            assert!(dock.dock.items_in_root(original.root).is_empty());
            dock.show(surface).unwrap();
            assert_eq!(dock.dock.item_location(item), Some(original));
            assert_eq!(dock.pending_focus, Some(item));
            assert_eq!(dock.pending_reveal, Some(item));
        }
    }

    #[test]
    fn splitter_state_defaults_contrast_with_each_backdrop() {
        for theme in [
            DockChromeTheme::dark(),
            DockChromeTheme::light(),
            DockChromeTheme::high_contrast_dark(),
            DockChromeTheme::high_contrast_light(),
        ] {
            for dragging in [false, true] {
                assert!(contrast_ratio(theme.splitter_highlight(dragging), theme.chrome) >= 3.);
            }
        }
    }

    #[test]
    fn high_contrast_precedes_dock_overrides_and_normal_theme_follows_environment() {
        struct App(Option<DockChromeTheme>);
        impl HostApp for App {
            fn dock_chrome_theme(&self) -> Option<DockChromeTheme> {
                self.0
            }
        }
        let mut dock = floats();
        let mut environment = super::super::HostEnvironment {
            theme: Some(Theme::Light),
            ..Default::default()
        };
        assert_eq!(
            dock.chrome_theme(&App(None), &environment),
            DockChromeTheme::light()
        );
        dock.theme = Some(DockChromeTheme::dark());
        assert_eq!(
            dock.chrome_theme(&App(None), &environment),
            DockChromeTheme::dark()
        );
        assert_eq!(
            dock.chrome_theme(&App(Some(DockChromeTheme::light())), &environment),
            DockChromeTheme::light()
        );
        environment.high_contrast = true;
        assert_eq!(
            dock.chrome_theme(
                &App(Some(DockChromeTheme::studio_slate_dark())),
                &environment
            ),
            DockChromeTheme::from_environment(Some(Theme::Light), true)
        );
        environment.theme = Some(Theme::Dark);
        assert_eq!(
            dock.chrome_theme(&App(Some(DockChromeTheme::light())), &environment),
            DockChromeTheme::from_environment(Some(Theme::Dark), true)
        );
    }

    #[test]
    fn unknown_plugin_prunes_and_reports_without_losing_the_scene() {
        use super::super::HostedSurface;
        use fret_core::{NodeKind, NodeStyle, UiTree, behaviors::KeepLifecycle};
        let pane = || {
            let mut tree = UiTree::new();
            let root = tree.spawn(NodeKind::Box, NodeStyle::default());
            HostedSurface::new(tree, Default::default(), Default::default(), root)
        };
        let mut session =
            HostSession::new_with_fonts(Default::default(), pane(), crate::FontPolicy::BundledOnly);
        assert!(session.add_tab(SurfaceId(2), pane(), KeepLifecycle::Keep));
        let mut keys = ItemKeyMap::new();
        let scene = keys.ensure_item("scene");
        let plugin = keys.ensure_item("plugin");
        session
            .set_dockspace_document(
                DockLayout::single(DockNode::tabs([scene, plugin]).with_selected(1)),
                keys,
                [(scene, SurfaceId::ROOT), (plugin, SurfaceId(2))],
            )
            .unwrap();
        let before = session.snapshot_workspace().unwrap();
        let lookup = |name: &str| (name == "scene").then_some(SurfaceId::ROOT);
        assert!(session.restore_dockspace_document(&before, lookup).is_err());
        assert_eq!(session.snapshot_workspace().unwrap(), before);
        let skipped = session
            .restore_dockspace_document_with_policy(
                &before,
                lookup,
                UnknownPanePolicy::PruneAndReport,
            )
            .unwrap();
        assert_eq!(
            skipped.iter().map(ExternalKey::as_str).collect::<Vec<_>>(),
            ["plugin"]
        );
        assert_eq!(
            session.dock.as_ref().unwrap().open_surfaces(),
            [SurfaceId::ROOT]
        );
    }

    #[test]
    fn escape_discards_the_highlight_without_changing_the_active_tab_or_pane_focus() {
        let ids = [
            ItemId::const_new::<1>(),
            ItemId::const_new::<2>(),
            ItemId::const_new::<3>(),
        ];
        let mut dock = DockContainer::new(
            Dockspace::from_layout(DockLayout::single(DockNode::tabs(ids)), policy()).unwrap(),
            None,
            HashMap::new(),
        )
        .unwrap();
        let node = dock.dock.item_location(ids[0]).unwrap().node;
        dock.pending_focus = Some(ids[0]);
        let before = dock.dock.to_layout();
        dock.chrome
            .open_popup(node, LogicalRect::new(0., 0., 32., 32.).unwrap());
        dock.popup_highlight = Some(TabKey::Item(ids[2]));
        dock.titles.focus = Some((
            node,
            fret_dockspace::dockspace_chrome::TabStripHit::OverflowMenu,
        ));
        dock.dismiss_overflow();
        assert_eq!(before, dock.dock.to_layout());
        assert_eq!(dock.pending_focus, Some(ids[0]));
        assert!(!dock.chrome.has_open_popup());
        assert_eq!(dock.popup_highlight, None);
        assert_eq!(dock.titles.focus, None);
    }

    #[test]
    fn pane_constraints_are_sampled_once_and_owned_by_the_presented_frame() {
        use dockspace::{Axis, LayoutMetrics, PaneSizing};
        use std::cell::Cell;
        struct App {
            inspector: SurfaceId,
            minimum: f64,
            calls: Cell<usize>,
        }
        impl HostApp for App {
            fn pane_sizing(&self, surface: SurfaceId) -> Option<PaneSizing> {
                self.calls.set(self.calls.get() + 1);
                (surface == self.inspector).then(|| {
                    PaneSizing::builder()
                        .min_width(self.minimum)
                        .max_width(500.)
                        .min_height(160.)
                        .build()
                        .unwrap()
                })
            }
        }
        let [a, b] = [ItemId::const_new::<1>(), ItemId::const_new::<2>()];
        let split = DockNode::split(
            Axis::Horizontal,
            [(DockNode::pane(a), 0.1), (DockNode::pane(b), 0.9)],
        )
        .unwrap();
        let mut dock = DockContainer::new(
            Dockspace::from_layout(DockLayout::single(split), policy()).unwrap(),
            None,
            HashMap::new(),
        )
        .unwrap();
        let mut app = App {
            inspector: dock.surface(a),
            minimum: 280.,
            calls: Cell::new(0),
        };
        let mut text = TextLayoutCache::new();
        let frame = dock.prepare(&app, &mut text, [1000., 600.], 1.).unwrap();
        let mapping = super::super::SurfaceCoordinates::new([1000, 600], 1., 1.).mapping();
        dock.present_for_test(frame, mapping).unwrap();
        app.minimum = 410.;
        let pending = dock.prepare(&app, &mut text, [1000., 600.], 1.).unwrap();
        let old = &dock.presented.as_ref().unwrap().surface;
        assert_eq!(app.calls.get(), 4);
        assert_eq!(
            old.pane_metrics().pane_sizing(b),
            dock_metrics().pane_sizing
        );
        for (frame, min) in [(old, 280.), (&pending, 410.)] {
            assert_eq!(frame.pane_metrics().pane_sizing(a).width().minimum(), min);
            let width = frame.layout().main.as_ref().unwrap().panes[0]
                .layout_bounds
                .width();
            assert!((width - min).abs() < 0.01);
        }
    }

    #[test]
    fn splitter_publishes_accessible_bounds_range_actions_and_focus() {
        use accesskit::{Action, Orientation, Role};
        for (axis, orientation) in [
            (dockspace::Axis::Horizontal, Orientation::Vertical),
            (dockspace::Axis::Vertical, Orientation::Horizontal),
        ] {
            let pair = DockNode::split(
                axis,
                [ItemId::const_new::<1>(), ItemId::const_new::<2>()]
                    .map(|id| (DockNode::pane(id), 1.)),
            )
            .unwrap();
            let mut dock = DockContainer::new(
                Dockspace::from_layout(DockLayout::single(pair), policy()).unwrap(),
                None,
                HashMap::new(),
            )
            .unwrap();
            let mut text = TextLayoutCache::new();
            let frame = dock.prepare(&(), &mut text, [1000., 600.], 1.).unwrap();
            let split = frame.layout().all_splitters().next().unwrap();
            let mapping = super::super::SurfaceCoordinates::new([1000, 600], 1., 1.).mapping();
            dock.a11y.set_active(true);
            dock.a11y.focus_splitter(Some(split.id));
            let mut updates = Vec::new();
            dock.a11y.publish_with_chrome(
                (
                    &[],
                    Some(DockA11yChrome {
                        surface: &frame,
                        dock: &dock.dock,
                        bindings: &dock.bindings,
                    }),
                    |_| true,
                ),
                None,
                mapping,
                (&mut Surfaces::default(), &mut text, &mut ()),
                Instant::now(),
                |u| updates.push(u),
            );
            let (id, node) = updates
                .iter()
                .flat_map(|u| &u.nodes)
                .find(|(_, n)| n.role() == Role::Splitter)
                .unwrap();
            assert_eq!(*id, updates.last().unwrap().focus);
            assert_eq!(node.orientation(), Some(orientation));
            assert_eq!(node.bounds(), Some(dock_rect(split.hit_bounds, mapping)));
            let value = node.numeric_value().unwrap();
            assert!(
                node.min_numeric_value().unwrap() < value
                    && value < node.max_numeric_value().unwrap()
            );
            for action in [
                Action::Focus,
                Action::Increment,
                Action::Decrement,
                Action::SetValue,
            ] {
                assert!(node.supports_action(action));
            }
        }
    }

    #[test]
    fn overflow_close_feedback_tracks_leave_reentry_cancel_and_reopen() {
        let mut titles = DockTitles::default();
        let key = TabKey::Item(ItemId::const_new::<1>());
        let close = Some((1, key));
        assert!(titles.update_popup_close(close, Some(true)));
        assert!(titles.clear_hover());
        assert_eq!(titles.popup_hover, None);
        assert_eq!(titles.popup_pressed, close);
        assert!(titles.update_popup_close(close, None));
        assert_eq!(titles.popup_hover, titles.popup_pressed);
        assert!(titles.update_popup_close(Some((2, key)), None));
        assert_ne!(titles.popup_hover, titles.popup_pressed);
        titles.cancel_buttons();
        assert_eq!(titles.popup_pressed, None);
        assert!(titles.clear_hover());
        assert_eq!(titles.popup_hover, None);
    }

    #[test]
    fn overflow_accessibility_tracks_the_presented_row_then_restores_the_strip() {
        use super::super::SurfaceCoordinates;
        let item = ItemId::const_new::<1>();
        let items = [
            item,
            ItemId::const_new::<2>(),
            ItemId::const_new::<3>(),
            ItemId::const_new::<4>(),
        ];
        let mut dock = DockContainer::new(
            Dockspace::from_layout(DockLayout::single(DockNode::tabs(items)), policy()).unwrap(),
            None,
            HashMap::new(),
        )
        .unwrap();
        let group = dock.dock.item_location(item).unwrap().node;
        let mut text = TextLayoutCache::new();
        let mapping = SurfaceCoordinates::new([180, 240], 1., 1.).mapping();
        dock.a11y.set_active(true);
        for opened in [false, true, false] {
            if opened {
                let anchor = dock
                    .presented
                    .as_ref()
                    .unwrap()
                    .surface
                    .strip(group)
                    .unwrap()
                    .overflow_menu
                    .unwrap();
                dock.chrome.open_popup(group, anchor);
            } else {
                dock.dismiss_overflow();
            }
            let frame = dock
                .prepare(&(), &mut text, mapping.logical_size(), 1.)
                .unwrap();
            dock.present_for_test(frame, mapping).unwrap();
            let frame = &dock.presented.as_ref().unwrap().surface;
            let key = TabKey::Item(item);
            let (bounds, close) = if opened {
                let row = frame
                    .popup()
                    .unwrap()
                    .menu
                    .rows
                    .iter()
                    .find(|row| row.key == key)
                    .unwrap();
                (row.visible_bounds.unwrap(), row.close_bounds().unwrap())
            } else {
                let tab = frame
                    .strip(group)
                    .unwrap()
                    .tabs
                    .iter()
                    .find(|tab| tab.key == key)
                    .unwrap();
                (
                    tab.visible_bounds,
                    tab.close_bounds().unwrap_or(tab.visible_bounds),
                )
            };
            let mut nodes = Vec::new();
            dock.a11y.publish_with_chrome(
                (
                    &[],
                    Some(DockA11yChrome {
                        surface: frame,
                        dock: &dock.dock,
                        bindings: &dock.bindings,
                    }),
                    |_| true,
                ),
                None,
                mapping,
                (&mut Surfaces::default(), &mut text, &mut ()),
                Instant::now(),
                |update| nodes.extend(update.nodes),
            );
            for (role, expected) in [(2, bounds), (3, close)] {
                let id = dock_chrome_node_id(role, group, Some(key));
                let node = nodes.iter().find(|entry| entry.0 == id).unwrap();
                assert_eq!(node.1.bounds(), Some(dock_rect(expected, mapping)));
            }
        }
    }

    #[test]
    fn dock_accessibility_preserves_titles_and_describes_visible_header_actions() {
        use super::super::SurfaceCoordinates;
        use accesskit::Role;
        let item = ItemId::const_new::<1>();
        let mut dock = DockContainer::new(
            Dockspace::from_layout(DockLayout::single(DockNode::tabs([item])), policy()).unwrap(),
            None,
            HashMap::new(),
        )
        .unwrap();
        let group = dock.dock.item_location(item).unwrap().node;
        let custom = HeaderActionId::Custom(42);
        dock.chrome.set_header_actions(
            group,
            &[HeaderActionSlot::new(custom, 28., 1)],
            &[HeaderActionSlot::new(HeaderActionId::Pin, 28., 1)],
        );
        let visuals = Arc::make_mut(&mut dock.titles.visuals);
        visuals.set_tab(item, DockTabDecoration::default().with_dirty(true));
        Arc::make_mut(&mut visuals.actions).global.insert(
            custom,
            DockHeaderActionVisual::default().with_label("Default preview"),
        );
        Arc::make_mut(&mut visuals.actions).groups.insert(
            (group, custom),
            DockHeaderActionVisual::default()
                .with_label("Run preview")
                .with_tooltip("Preview scene"),
        );
        let mut text = TextLayoutCache::new();
        let mapping = SurfaceCoordinates::new([480, 180], 1., 1.).mapping();
        let frame = dock
            .prepare(&(), &mut text, mapping.logical_size(), 1.)
            .unwrap();
        dock.present_for_test(frame, mapping).unwrap();
        dock.a11y.set_active(true);
        let frame = &dock.presented.as_ref().unwrap().surface;
        let strip = frame.strip(group).unwrap();
        let mut nodes = Vec::new();
        dock.a11y.publish_with_chrome(
            (
                &[],
                Some(DockA11yChrome {
                    surface: frame,
                    dock: &dock.dock,
                    bindings: &dock.bindings,
                }),
                |_| true,
            ),
            None,
            mapping,
            (&mut Surfaces::default(), &mut text, &mut ()),
            Instant::now(),
            |update| nodes.extend(update.nodes),
        );
        let tab = nodes
            .iter()
            .find(|(_, node)| node.role() == Role::Tab)
            .unwrap();
        assert_eq!(tab.1.label(), Some("Pane"));
        assert_eq!(tab.1.description(), Some("Unsaved changes"));
        for (name, slot) in [
            ("Run preview", strip.leading_actions[0]),
            ("Pin pane", strip.trailing_actions[0]),
        ] {
            let (_, button) = nodes
                .iter()
                .find(|(_, node)| node.label() == Some(name))
                .unwrap();
            assert_eq!(button.role(), Role::Button);
            assert_eq!(button.bounds(), Some(dock_rect(slot.bounds, mapping)));
            assert!(button.supports_action(accesskit::Action::Click));
            if slot.id == custom {
                assert_eq!(button.description(), Some("Preview scene"));
            }
        }
        use super::super::{
            HostedSurface,
            driver::{Driver, native_shutdown::NoWindows},
        };
        #[derive(Default)]
        struct App(Vec<(dockspace::NodeId, HeaderActionId)>);
        impl HostApp for App {
            fn on_dock_header_action(&mut self, node: dockspace::NodeId, action: HeaderActionId) {
                self.0.push((node, action));
            }
        }
        let mut tree = fret_core::UiTree::new();
        let root = tree.spawn(fret_core::NodeKind::Box, Default::default());
        let pane = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let mut host =
            HostSession::new_with_fonts(Default::default(), pane, crate::FontPolicy::BundledOnly);
        let target_node = dock
            .a11y
            .published_chrome_node(DockChromeAction::HeaderAction {
                group,
                action: custom,
            })
            .unwrap();
        #[derive(Debug)]
        struct Wake;
        impl winit::event_loop::EventLoopProxyProvider for Wake {
            fn wake_up(&self) {}
        }
        let (proxy, receiver) = super::super::HostEventProxy::channel(
            winit::event_loop::EventLoopProxy::new(Arc::new(Wake)),
        );
        host.proxy = Some(proxy);
        host.dock = Some(Box::new(dock));
        let mut driver = Driver::new(host, App::default());
        let click = |driver: &mut Driver<App>| {
            driver.dispatch_dock_chrome(
                &NoWindows,
                true,
                accesskit::ActionRequest {
                    action: accesskit::Action::Click,
                    target_node,
                    target_tree: accesskit::TreeId::ROOT,
                    data: None,
                },
            );
        };
        click(&mut driver);
        assert_eq!(driver.app.0, [(group, custom)]);
        let event = receiver.try_recv().unwrap();
        assert!(
            matches!(event, super::super::HostEvent::DockHeaderAction {window: HostWindowId::PRIMARY,node,action} if node==group && action==custom)
        );
        driver.handle_host_event(&NoWindows, event);
        driver
            .session
            .dock
            .as_mut()
            .unwrap()
            .a11y
            .set_modal_scope(DockModalScope::Blocked);
        click(&mut driver);
        let dock = driver.session.dock.as_mut().unwrap();
        dock.a11y.set_modal_scope(DockModalScope::Open);
        dock.chrome.set_header_actions(group, &[], &[]);
        click(&mut driver);
        let dock = driver.session.dock.as_mut().unwrap();
        dock.chrome
            .set_header_actions(group, &[HeaderActionSlot::new(custom, 500., 1)], &[]);
        let hidden = dock
            .prepare(&(), &mut text, mapping.logical_size(), 1.)
            .unwrap();
        assert!(hidden.strip(group).unwrap().action_bounds(custom).is_none());
        dock.present_for_test(hidden, mapping).unwrap();
        click(&mut driver);
        let dock = driver.session.dock.as_mut().unwrap();
        dock.chrome
            .set_header_actions(group, &[HeaderActionSlot::new(custom, 28., 1)], &[]);
        let visible = dock
            .prepare(&(), &mut text, mapping.logical_size(), 1.)
            .unwrap();
        dock.present_for_test(visible, mapping).unwrap();
        dock.dock.config_mut().pane_gap += 1.;
        click(&mut driver);
        assert_eq!(driver.app.0, [(group, custom)]);
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn dock_decoration_measurement_and_dirty_edits_are_local() {
        use super::super::{HostedSurface, SurfaceCoordinates};
        use fret_core::behaviors::KeepLifecycle;
        let pane = || {
            let mut tree = fret_core::UiTree::new();
            let root = tree.spawn(fret_core::NodeKind::Box, Default::default());
            HostedSurface::new(tree, Default::default(), Default::default(), root)
        };
        let mut host =
            HostSession::new_with_fonts(Default::default(), pane(), crate::FontPolicy::BundledOnly);
        assert!(host.text.register_font_bytes(ttf_noto_sans::REGULAR) > 0);
        for id in 2..=16 {
            assert!(host.add_tab(SurfaceId(id), pane(), KeepLifecycle::Keep));
        }
        host.set_dockspace(DockLayout::single(DockNode::tabs(
            (1..=16).map(|id| ItemId::try_new(id).unwrap()),
        )))
        .unwrap();
        let group = host.dock_tabs_node(SurfaceId::ROOT).unwrap();
        let mapping = SurfaceCoordinates::new([2400, 180], 1., 1.).mapping();
        let prepare = |host: &mut HostSession| {
            let dock = host.dock.as_mut().unwrap();
            let frame = dock
                .prepare(&(), &mut host.text, mapping.logical_size(), 1.)
                .unwrap();
            let solved = frame.dock.clone();
            dock.present_for_test(frame, mapping).unwrap();
            solved
        };
        let before = prepare(&mut host);
        let width = |frame: &SolvedSurface, i: usize| {
            frame.strip(group).unwrap().tabs[i].full_bounds.width()
        };
        let icon = |path: &'static str| {
            fret_render::Icon::new([fret_render::IconPath::new(
                path,
                fret_render::IconStyle::Fill,
            )])
        };
        let decorated = DockTabDecoration::default()
            .with_icon(Some(icon("M0 0H9V9Z")))
            .with_dirty(true);
        host.set_dock_tab_decoration(SurfaceId::ROOT, decorated.clone())
            .unwrap();
        let after = prepare(&mut host);
        assert!(width(&after, 0) > width(&before, 0));
        assert_eq!(width(&after, 1), width(&before, 1));
        host.set_dock_tab_decoration(
            SurfaceId::ROOT,
            decorated.clone().with_icon(Some(icon("M0 0H8V8Z"))),
        )
        .unwrap();
        host.set_dock_group_header_action_visual(
            group,
            HeaderActionId::Pin,
            DockHeaderActionVisual::default().with_tooltip("Pin"),
        );
        assert!(std::ptr::eq(after.layout(), prepare(&mut host).layout()));
        for id in 2..=16 {
            host.set_dock_tab_decoration(SurfaceId(id), decorated.clone())
                .unwrap();
        }
        prepare(&mut host);
        let allocations = allocation_counter::measure(|| {
            for i in 0..64 {
                host.set_dock_tab_decoration(
                    SurfaceId::ROOT,
                    decorated.clone().with_dirty(i % 2 == 1),
                )
                .unwrap();
                host.dock.as_mut().unwrap().commit_visuals();
            }
        });
        assert_eq!(allocations.count_total, 0);
    }

    #[test]
    fn edge_mode_labels_need_no_formatting_allocations_on_redraw() {
        use dockspace::{DockSide, EdgeDockMode};
        let allocations = allocation_counter::measure(|| {
            for _ in 0..32 {
                for side in [
                    DockSide::Left,
                    DockSide::Right,
                    DockSide::Top,
                    DockSide::Bottom,
                ] {
                    for mode in [EdgeDockMode::Docked, EdgeDockMode::Island] {
                        std::hint::black_box(edge_mode_label(side, mode));
                    }
                }
            }
        });
        assert_eq!(allocations.count_total, 0);
    }

    #[test]
    fn warm_native_solve_reuses_constraints_titles_and_frame() {
        struct App;
        impl HostApp for App {
            fn pane_sizing(&self, _: SurfaceId) -> Option<dockspace::PaneSizing> {
                Some(
                    dockspace::PaneSizing::builder()
                        .min_width(128.)
                        .build()
                        .unwrap(),
                )
            }
        }
        let mut dock = floats();
        let mut text = TextLayoutCache::new();
        let warm = dock.prepare(&App, &mut text, [1200., 800.], 1.).unwrap();
        let metrics = warm.pane_metrics().clone();
        let mapping = super::super::SurfaceCoordinates::new([1200, 800], 1., 1.).mapping();
        dock.present_for_test(warm, mapping).unwrap();
        let allocations = allocation_counter::measure(|| {
            for _ in 0..32 {
                let frame = dock.prepare(&App, &mut text, [1200., 800.], 1.).unwrap();
                assert_eq!(frame.pane_metrics(), &metrics);
                dock.present_for_test(frame, mapping).unwrap();
            }
        });
        assert_eq!(allocations.count_total, 0);
    }

    #[test]
    fn chrome_scales_mirrors_and_retains_full_cjk_titles() {
        struct App(DockMetrics);
        const TITLE: &str = "很长的工作区标题和详细的场景属性编辑器 · Scene";
        impl HostApp for App {
            fn pane_title(&self, _: SurfaceId) -> Option<&str> {
                Some(TITLE)
            }
            fn dock_metrics(&self) -> Option<DockMetrics> {
                Some(self.0)
            }
        }
        let ids = [ItemId::const_new::<1>(), ItemId::const_new::<2>()];
        let mut dock = DockContainer::new(
            Dockspace::from_layout(DockLayout::single(DockNode::tabs(ids)), policy()).unwrap(),
            None,
            HashMap::new(),
        )
        .unwrap();
        let mut text = TextLayoutCache::new();
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            for font_scale in [1., 1.5, 2.] {
                let mut app = App(DockMetrics {
                    direction,
                    font_scale,
                    ..Default::default()
                });
                let frame = dock.prepare(&app, &mut text, [1000., 500.], 1.).unwrap();
                let tabs = frame.layout().all_tabs().next().unwrap();
                let strip = frame.strip(tabs.node).unwrap();
                assert_eq!(strip.direction, direction);
                assert_eq!(strip.header_bounds.height(), 32. * f64::from(font_scale));
                assert_eq!(
                    strip.tabs[0].full_bounds.x() < strip.tabs[1].full_bounds.x(),
                    direction == LayoutDirection::Ltr
                );
                assert_eq!(dock.titles.title(&tabs.members[0]), TITLE);
                assert_eq!(dock.titles.metrics.style().font_size, 13. * font_scale);
                let mapping = super::super::SurfaceCoordinates::new([1000, 500], 1., 1.).mapping();
                dock.a11y.set_active(true);
                let mut labels = Vec::new();
                dock.a11y.publish_with_chrome(
                    (
                        &[],
                        Some(DockA11yChrome {
                            surface: &frame,
                            dock: &dock.dock,
                            bindings: &dock.bindings,
                        }),
                        |_| true,
                    ),
                    None,
                    mapping,
                    (&mut Surfaces::default(), &mut text, &mut app),
                    Instant::now(),
                    |update| {
                        labels.extend(
                            update
                                .nodes
                                .into_iter()
                                .filter(|(_, node)| node.role() == accesskit::Role::Tab)
                                .map(|(_, node)| {
                                    (node.label().unwrap().to_owned(), node.bounds().unwrap())
                                }),
                        );
                    },
                );
                assert_eq!(labels.len(), 2);
                for ((label, bounds), tab) in labels.iter().zip(&strip.tabs) {
                    assert_eq!(label, TITLE);
                    assert_eq!(*bounds, dock_rect(tab.visible_bounds, mapping));
                }
                for tab in &strip.tabs {
                    let close = tab.close_bounds().unwrap();
                    assert!(
                        matches!(frame.hit_test(close.center()),Some(fret_dockspace::SurfaceHit::TabStrip{hit:fret_dockspace::dockspace_chrome::TabStripHit::TabClose(key),..}) if key==tab.key)
                    );
                }
            }
        }
    }
}
