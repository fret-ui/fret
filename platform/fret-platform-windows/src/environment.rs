//! Desktop accessibility settings for the current user.

/// User preferences read independently so missing keys do not mask other settings.
#[derive(Default, Debug, Clone, Copy)]
#[non_exhaustive]
pub struct AccessibilityPreferences {
    /// High contrast mode is enabled.
    pub high_contrast: bool,
    /// Window animations are disabled.
    pub reduced_motion: bool,
    /// Transparency effects are disabled.
    pub reduced_transparency: bool,
    /// Positive text scale multiplier, if configured.
    pub text_scale_factor: Option<f32>,
}

/// Read accessibility settings without modifying the registry.
pub fn accessibility_preferences() -> AccessibilityPreferences {
    let root = windows_registry::CURRENT_USER;
    let high_contrast = root
        .open(r"Control Panel\Accessibility\HighContrast")
        .and_then(|key| key.get_string("Flags"))
        .ok()
        .and_then(|flags| flags.parse::<u32>().ok())
        .is_some_and(|flags| flags & 1 != 0);
    let reduced_motion = root
        .open(r"Control Panel\Desktop\WindowMetrics")
        .and_then(|key| key.get_string("MinAnimate"))
        .is_ok_and(|enabled| enabled == "0");
    let reduced_transparency = root
        .open(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|key| key.get_u32("EnableTransparency"))
        .is_ok_and(|enabled| enabled == 0);
    let text_scale_factor = root
        .open(r"Software\Microsoft\Accessibility")
        .and_then(|key| key.get_u32("TextScaleFactor"))
        .ok()
        .filter(|p| *p > 0)
        .map(|p| p as f32 / 100.0);
    AccessibilityPreferences {
        high_contrast,
        reduced_motion,
        reduced_transparency,
        text_scale_factor,
    }
}
