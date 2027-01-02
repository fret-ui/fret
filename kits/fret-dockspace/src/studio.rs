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
    /// Studio dark palette (`registries/fret-ui-studio/src/themes/dark.fret`).
    pub fn dark() -> Self {
        Self {
            surface_frame: Color::from_srgb8(0x14, 0x14, 0x17, 0xFF),
            surface_panel: Color::from_srgb8(0x1A, 0x1A, 0x1E, 0xFF),
            surface_hover: Color::from_srgb8(0x2E, 0x2E, 0x34, 0xFF),
            surface_pressed: Color::from_srgb8(0x38, 0x38, 0x3E, 0xFF),
            surface_overlay: Color::from_srgb8(0x2C, 0x2C, 0x32, 0xFF),
            text_primary: Color::from_srgb8(0xFA, 0xFA, 0xFA, 0xFF),
            text_secondary: Color::from_srgb8(0xD4, 0xD4, 0xD8, 0xFF),
            text_on_accent: Color::from_srgb8(0x09, 0x09, 0x0B, 0xFF),
            accent_primary: Color::from_srgb8(0x3B, 0x82, 0xF6, 0xFF),
            accent_text: Color::from_srgb8(0xA6, 0xD0, 0xFF, 0xFF),
            border_strong: Color::from_srgb8(0x86, 0x86, 0x8E, 0xFF),
            border_focus: Color::from_srgb8(0x60, 0xA5, 0xFA, 0xFF),
            border_default: Color::from_srgb8(0x3F, 0x3F, 0x46, 0xFF),
            shadow_overlay: Color::from_srgb8(0x00, 0x00, 0x00, 0x66),
            dirty_indicator: Color::from_srgb8(0xFF, 0xAA, 0x90, 0xFF),
        }
    }

    /// Studio slate dark palette (`registries/fret-ui-studio/src/themes/slate_dark.fret`).
    pub fn slate_dark() -> Self {
        Self {
            surface_frame: Color::from_srgb8(0x1B, 0x1B, 0x1E, 0xFF),
            surface_panel: Color::from_srgb8(0x21, 0x21, 0x25, 0xFF),
            surface_hover: Color::from_srgb8(0x38, 0x38, 0x3D, 0xFF),
            surface_pressed: Color::from_srgb8(0x29, 0x29, 0x2E, 0xFF),
            surface_overlay: Color::from_srgb8(0x30, 0x30, 0x35, 0xFF),
            text_primary: Color::from_srgb8(0xEC, 0xEC, 0xF0, 0xFF),
            text_secondary: Color::from_srgb8(0xB2, 0xB4, 0xBE, 0xFF),
            accent_text: Color::from_srgb8(0xB0, 0xD7, 0xFF, 0xFF),
            border_strong: Color::from_srgb8(0x8C, 0x8C, 0x98, 0xFF),
            border_default: Color::from_srgb8(0x43, 0x43, 0x4B, 0xFF),
            ..Self::dark()
        }
    }

    /// Studio light palette (`registries/fret-ui-studio/src/themes/light.fret`).
    pub fn light() -> Self {
        Self {
            surface_frame: Color::from_srgb8(0xEA, 0xEC, 0xEF, 0xFF),
            surface_panel: Color::from_srgb8(0xF4, 0xF5, 0xF7, 0xFF),
            surface_hover: Color::from_srgb8(0xE4, 0xE6, 0xEB, 0xFF),
            surface_pressed: Color::from_srgb8(0xD4, 0xD6, 0xDC, 0xFF),
            surface_overlay: Color::from_srgb8(0xFF, 0xFF, 0xFF, 0xFF),
            text_primary: Color::from_srgb8(0x18, 0x18, 0x1B, 0xFF),
            text_secondary: Color::from_srgb8(0x4A, 0x4A, 0x54, 0xFF),
            text_on_accent: Color::from_srgb8(0xFF, 0xFF, 0xFF, 0xFF),
            accent_primary: Color::from_srgb8(0x25, 0x63, 0xEB, 0xFF),
            accent_text: Color::from_srgb8(0x1D, 0x4E, 0xD8, 0xFF),
            border_strong: Color::from_srgb8(0x75, 0x75, 0x7E, 0xFF),
            border_focus: Color::from_srgb8(0x25, 0x63, 0xEB, 0xFF),
            border_default: Color::from_srgb8(0xB4, 0xB9, 0xC4, 0xFF),
            shadow_overlay: Color::from_srgb8(0x09, 0x09, 0x0B, 0x29),
            dirty_indicator: Color::from_srgb8(0x94, 0x39, 0x20, 0xFF),
        }
    }

    /// Studio high contrast palette (`registries/fret-ui-studio/src/themes/high_contrast.fret`).
    pub fn high_contrast() -> Self {
        Self {
            surface_frame: Color::from_srgb8(0x05, 0x05, 0x06, 0xFF),
            surface_panel: Color::from_srgb8(0x11, 0x11, 0x14, 0xFF),
            surface_hover: Color::from_srgb8(0x2A, 0x2A, 0x2E, 0xFF),
            surface_pressed: Color::from_srgb8(0x26, 0x26, 0x2E, 0xFF),
            surface_overlay: Color::from_srgb8(0x22, 0x22, 0x28, 0xFF),
            text_primary: Color::from_srgb8(0xFF, 0xFF, 0xFF, 0xFF),
            text_secondary: Color::from_srgb8(0xD8, 0xD8, 0xE0, 0xFF),
            text_on_accent: Color::from_srgb8(0x00, 0x00, 0x00, 0xFF),
            accent_primary: Color::from_srgb8(0x66, 0xB2, 0xFF, 0xFF),
            accent_text: Color::from_srgb8(0x8A, 0xC5, 0xFF, 0xFF),
            border_strong: Color::from_srgb8(0xDC, 0xDC, 0xE8, 0xFF),
            border_focus: Color::from_srgb8(0xFF, 0xD4, 0x3B, 0xFF),
            border_default: Color::from_srgb8(0xB4, 0xB4, 0xC0, 0xFF),
            shadow_overlay: Color::from_srgb8(0x00, 0x00, 0x00, 0x00),
            dirty_indicator: Color::from_srgb8(0xFF, 0xAD, 0x92, 0xFF),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;

    fn parse_hex_color(hex: &str) -> Color {
        let hex = hex.trim().trim_start_matches('#');
        let byte = |offset| u8::from_str_radix(&hex[offset..offset + 2], 16).unwrap();
        match hex.len() {
            6 => Color::from_srgb8(byte(0), byte(2), byte(4), 0xFF),
            8 => Color::from_srgb8(byte(0), byte(2), byte(4), byte(6)),
            other => panic!("unexpected hex length {other} in #{hex}"),
        }
    }

    fn extract_theme_colors(source: &str) -> HashMap<(String, String), Color> {
        let mut out = HashMap::new();
        let mut group: Option<String> = None;
        let mut depth: usize = 0;
        for raw_line in source.lines() {
            let line = raw_line.split("//").next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if depth == 1
                && let Some(prefix) = line.strip_suffix('{')
            {
                let name = prefix.trim();
                if !name.is_empty() && !name.contains(' ') {
                    group = Some(name.to_owned());
                }
            }
            if depth == 2
                && let Some(g) = &group
                && let Some((lhs, rhs)) = line.split_once('=')
            {
                let key = lhs.split(':').next().unwrap_or("").trim();
                let val = rhs.trim();
                if val.starts_with('#') {
                    out.insert((g.clone(), key.to_owned()), parse_hex_color(val));
                }
            }
            depth += line.chars().filter(|&c| c == '{').count();
            let closes = line.chars().filter(|&c| c == '}').count();
            depth = depth.saturating_sub(closes);
            if depth <= 1 {
                group = None;
            }
        }
        out
    }

    #[test]
    fn studio_chrome_tokens_match_authored_studio_theme_files() {
        let themes_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../registries/fret-ui-studio/src/themes");
        if !themes_dir.is_dir() {
            return;
        }
        let dark_map =
            extract_theme_colors(&std::fs::read_to_string(themes_dir.join("dark.fret")).unwrap());
        let presets: &[(&str, StudioChromeTokens)] = &[
            ("dark.fret", StudioChromeTokens::dark()),
            ("slate_dark.fret", StudioChromeTokens::slate_dark()),
            ("light.fret", StudioChromeTokens::light()),
            ("high_contrast.fret", StudioChromeTokens::high_contrast()),
        ];
        for &(file, tokens) in presets {
            let mut merged = dark_map.clone();
            if file != "dark.fret" {
                let overrides =
                    extract_theme_colors(&std::fs::read_to_string(themes_dir.join(file)).unwrap());
                merged.extend(overrides);
            }
            let checks: &[(&str, &str, Color)] = &[
                ("surface", "frame", tokens.surface_frame),
                ("surface", "panel", tokens.surface_panel),
                ("surface", "hover", tokens.surface_hover),
                ("surface", "pressed", tokens.surface_pressed),
                ("surface", "overlay", tokens.surface_overlay),
                ("text", "primary", tokens.text_primary),
                ("text", "secondary", tokens.text_secondary),
                ("text", "on_accent", tokens.text_on_accent),
                ("accent", "primary", tokens.accent_primary),
                ("accent", "text", tokens.accent_text),
                ("border", "strong", tokens.border_strong),
                ("border", "focus", tokens.border_focus),
                ("border", "default", tokens.border_default),
                ("shadow", "overlay", tokens.shadow_overlay),
                ("dirty", "indicator", tokens.dirty_indicator),
            ];
            for &(group, key, actual) in checks {
                let expected = merged
                    .get(&(group.to_owned(), key.to_owned()))
                    .unwrap_or_else(|| panic!("{file} missing {group}.{key}"));
                assert_eq!(actual, *expected, "{file}: {group}.{key} drifted");
            }
        }
    }
}
