//! System display accessibility settings.
use objc2_app_kit::NSWorkspace;

/// A snapshot of the workspace's display preferences.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct AccessibilityPreferences {
    /// Increase contrast between foreground and background.
    pub high_contrast: bool,
    /// Reduce animations and motion effects.
    pub reduced_motion: bool,
    /// Prefer opaque surfaces.
    pub reduced_transparency: bool,
}

/// Query all three display preferences from the shared workspace.
pub fn accessibility_preferences() -> AccessibilityPreferences {
    let workspace = NSWorkspace::sharedWorkspace();
    AccessibilityPreferences {
        high_contrast: workspace.accessibilityDisplayShouldIncreaseContrast(),
        reduced_motion: workspace.accessibilityDisplayShouldReduceMotion(),
        reduced_transparency: workspace.accessibilityDisplayShouldReduceTransparency(),
    }
}
