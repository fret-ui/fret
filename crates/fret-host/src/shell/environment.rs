use fret_core::layout::{Edges, RootSizing, ViewportMetrics};
use fret_data::{Breakpoints, ColorScheme, SurfaceEnvironment, frame::SurfaceFrameInput};
use winit::window::{Theme, Window, WindowId};

use super::{HostApp, HostedSurface, SurfaceCoordinates};
use crate::SurfaceId;

/// Preferences for one native window. Insets use platform logical pixels before UI zoom.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct HostEnvironment {
    /// Preferred window appearance, if known.
    pub theme: Option<Theme>,
    /// Prefer stronger foreground contrast.
    pub high_contrast: bool,
    /// Minimize animated transitions.
    pub reduced_motion: bool,
    /// Prefer opaque backgrounds.
    pub reduced_transparency: bool,
    /// System multiplier for text sizing.
    pub text_scale_factor: f32,
    /// Preferred system locale identifier.
    pub locale: Option<String>,
    /// Insets to keep clear in logical window pixels.
    pub safe_area: Edges<f32>,
    /// Thresholds used to resolve responsive layout classes.
    pub breakpoints: Breakpoints,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct NativeSurfaceEnvironment {
    pub surface: SurfaceEnvironment,
    pub locale: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct AppliedWindowEnvironment {
    pub window: WindowId,
    pub generation: u64,
    pub safe_area: Edges<f32>,
    pub root_font_size: f32,
}

impl Default for HostEnvironment {
    fn default() -> Self {
        Self {
            theme: None,
            high_contrast: false,
            reduced_motion: false,
            reduced_transparency: false,
            text_scale_factor: 1.0,
            locale: None,
            safe_area: Edges::default(),
            breakpoints: Breakpoints::default(),
        }
    }
}

impl HostEnvironment {
    /// Clears high contrast, reduced motion and reduced transparency, and resets
    /// text scaling to 1.0 for this snapshot. Theme, locale, safe area and
    /// breakpoints are preserved.
    ///
    /// Call in [`HostApp::environment`] on each update if the application
    /// supplies its own accessibility preferences.
    pub fn ignore_system_accessibility(&mut self) -> &mut Self {
        self.high_contrast = false;
        self.reduced_motion = false;
        self.reduced_transparency = false;
        self.text_scale_factor = 1.0;
        self
    }

    /// Pins the preferred appearance for this snapshot, preserving all other fields.
    ///
    /// Call in [`HostApp::environment`] to override each native theme observation.
    /// This leaves the operating system's window theme unchanged.
    pub fn set_fixed_appearance(&mut self, theme: Theme) -> &mut Self {
        self.theme = Some(theme);
        self
    }

    /// Resolves a default [`DockChromeTheme`](super::DockChromeTheme) matching this environment's
    /// window appearance and high-contrast preference.
    #[must_use]
    pub fn dock_chrome_theme(&self) -> super::DockChromeTheme {
        super::docking::dock_chrome_theme_from_environment(self.theme, self.high_contrast)
    }

    /// Combines this environment's system text scaling with a dock layout direction.
    #[must_use]
    pub fn dock_metrics(&self, direction: dockspace::LayoutDirection) -> super::DockMetrics {
        super::DockMetrics::with_text_scale(self.text_scale_factor, direction)
    }

    pub(super) fn native(window: &dyn Window, theme: Option<Theme>, cached: Option<&Self>) -> Self {
        let insets = window.safe_area();
        let dpi = window.scale_factor() as f32;
        Self {
            theme: theme.or_else(|| window.theme()),
            locale: sys_locale::get_locale(),
            safe_area: Edges {
                left: insets.left as f32 / dpi,
                right: insets.right as f32 / dpi,
                top: insets.top as f32 / dpi,
                bottom: insets.bottom as f32 / dpi,
            },
            ..Self::default()
        }
        .with_native_preferences(theme, |environment| {
            environment.read_accessibility(window, cached);
        })
    }

    fn with_native_preferences(
        mut self,
        event_theme: Option<Theme>,
        read: impl FnOnce(&mut Self),
    ) -> Self {
        read(&mut self);
        // The event can arrive before a portal or cached preference reflects it.
        self.theme = event_theme.or(self.theme);
        self
    }

    pub(super) fn refresh(&mut self, mut observed: Self, theme: Option<Theme>) -> bool {
        observed.theme = theme.or(observed.theme).or(self.theme);
        if *self == observed {
            return false;
        }
        *self = observed;
        true
    }

    pub(super) fn sync(
        &self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        app: &mut impl HostApp,
        input: &mut SurfaceFrameInput,
        coordinates: SurfaceCoordinates,
    ) -> Edges<f32> {
        let mut preferences = self.clone();
        app.environment(surface, &mut preferences);
        let Self {
            theme,
            high_contrast,
            reduced_motion,
            reduced_transparency,
            text_scale_factor,
            locale,
            safe_area,
            breakpoints,
        } = preferences;
        let mapping = coordinates.mapping_with_safe_area(safe_area);
        let environment = if input.root_sizing == RootSizing::Pane {
            input.mapping().map_or_else(
                || {
                    SurfaceEnvironment::new(
                        ViewportMetrics::new(input.viewport.size()),
                        mapping.dpi(),
                        mapping.scale(),
                    )
                },
                SurfaceEnvironment::for_mapping,
            )
        } else {
            *input = input.with_mapping(mapping);
            SurfaceEnvironment::for_mapping(mapping)
        };
        let mut environment = environment
            .with_hud_scale(ui.store.surface_hud_scale(ui.tree.id(), ui.root))
            .with_breakpoints(breakpoints)
            .with_font_scale(text_scale_factor);
        environment.color_scheme = Some(match theme {
            Some(Theme::Dark) => ColorScheme::Dark,
            _ => ColorScheme::Light,
        });
        environment.high_contrast = high_contrast;
        environment.reduced_transparency = reduced_transparency;
        environment.reduced_motion = Some(reduced_motion);
        input.viewport = input
            .viewport
            .with_root_font_size(environment.viewport.root_font_size());
        ui.pending_environment = Some(NativeSurfaceEnvironment {
            surface: environment,
            locale,
        });
        safe_area
    }

    #[cfg(target_os = "macos")]
    fn read_accessibility(&mut self, _: &dyn Window, _: Option<&Self>) {
        let preferences = fret_platform_macos::environment::accessibility_preferences();
        self.high_contrast = preferences.high_contrast;
        self.reduced_motion = preferences.reduced_motion;
        self.reduced_transparency = preferences.reduced_transparency;
    }

    #[cfg(target_os = "windows")]
    fn read_accessibility(&mut self, _: &dyn Window, _: Option<&Self>) {
        let preferences = fret_platform_windows::environment::accessibility_preferences();
        self.high_contrast = preferences.high_contrast;
        self.reduced_motion = preferences.reduced_motion;
        self.reduced_transparency = preferences.reduced_transparency;
        if let Some(scale) = preferences.text_scale_factor {
            self.text_scale_factor = scale;
        }
    }

    #[cfg(target_os = "linux")]
    fn read_accessibility(&mut self, _: &dyn Window, cached: Option<&Self>) {
        if let Some(cached) = cached {
            self.theme = cached.theme.or(self.theme);
            self.high_contrast = cached.high_contrast;
            self.reduced_motion = cached.reduced_motion;
            self.reduced_transparency = cached.reduced_transparency;
            self.text_scale_factor = cached.text_scale_factor;
        } else if let Some(preferences) = fret_platform_linux::portal::read() {
            self.theme = preferences
                .dark
                .map(|dark| if dark { Theme::Dark } else { Theme::Light })
                .or(self.theme);
            self.high_contrast = preferences.high_contrast;
            self.reduced_motion = preferences.reduced_motion;
            self.reduced_transparency = preferences.reduced_transparency;
            self.text_scale_factor = preferences.text_scale_factor;
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    fn read_accessibility(&mut self, _: &dyn Window, _: Option<&Self>) {}
}

#[cfg(test)]
#[path = "test_support/native_environment.rs"]
mod tests;
