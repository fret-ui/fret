//! Hostless dock chrome palette and metrics re-exported from `fret-dockspace`,
//! with native `winit::window::Theme` and `HostEnvironment` adapters.

#[cfg(test)]
pub(super) use fret_dockspace::theme::contrast_ratio;
pub(super) use fret_dockspace::theme::finite_extent;
pub use fret_dockspace::theme::{DockChromeTheme, DockMetrics, DockTabIndicatorPlacement};
use winit::window::Theme;

/// Maps an optional native `winit` window theme and high-contrast preference to a [`DockChromeTheme`].
#[must_use]
pub fn dock_chrome_theme_from_environment(
    theme: Option<Theme>,
    high_contrast: bool,
) -> DockChromeTheme {
    DockChromeTheme::from_appearance(matches!(theme, Some(Theme::Light)), high_contrast)
}
