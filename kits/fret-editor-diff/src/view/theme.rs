use super::*;

/// Colors for a single change category.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct ChangeColors {
    /// Whole-line background.
    pub line: Color,
    /// Changed text background.
    pub word: Color,
    /// Gutter and overview ruler ink.
    pub gutter: Color,
}
/// Action button palette.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct ActionColors {
    /// Interior fill.
    pub fill: Color,
    /// One-pixel outline.
    pub border: Color,
    /// Label ink.
    pub text: Color,
}
/// Customizable review colors for both editor projections.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct DiffTheme {
    /// Side-by-side replacements.
    pub modified: ChangeColors,
    /// Insertions and inline target rows.
    pub inserted: ChangeColors,
    /// Deletions and virtual original rows.
    pub deleted: ChangeColors,
    /// Unresolved merge ranges.
    pub conflict: ChangeColors,
    /// Empty alignment space.
    pub padding: Color,
    /// Diagonal ink over empty alignment space.
    pub hatch: Color,
    /// Horizontal edges of alignment space.
    pub separator: Color,
    /// Apply a change.
    pub accept: ActionColors,
    /// Revert a change.
    pub reject: ActionColors,
}
fn rgb(hex: u32) -> Color {
    let [_, r, g, b] = hex.to_be_bytes();
    Color::from_srgb8(r, g, b, 255)
}
fn change(line: u32, word: u32, gutter: u32) -> ChangeColors {
    ChangeColors {
        line: rgb(line),
        word: rgb(word),
        gutter: rgb(gutter),
    }
}
fn action(fill: u32, border: u32, text: u32) -> ActionColors {
    ActionColors {
        fill: rgb(fill),
        border: rgb(border),
        text: rgb(text),
    }
}
impl Default for DiffTheme {
    fn default() -> Self {
        Self::dark()
    }
}
impl DiffTheme {
    /// Muted steel, forest and wine on dark editor surfaces.
    pub fn dark() -> Self {
        Self {
            modified: change(0x26384C, 0x385570, 0x4A88C7),
            inserted: change(0x253B2E, 0x355E44, 0x549159),
            deleted: change(0x3D292C, 0x63383E, 0xCF5B56),
            conflict: change(0x473227, 0x674733, 0xD17B49),
            padding: rgb(0x23262C),
            hatch: Color::from_srgb8(255, 255, 255, 16),
            separator: rgb(0x383C45),
            accept: action(0x283A30, 0x4B7A5A, 0xA8D6B4),
            reject: action(0x3B292B, 0x7B4A4F, 0xE2B3B8),
        }
    }
    /// Soft blue, sage and rose on light editor surfaces.
    pub fn light() -> Self {
        Self {
            modified: change(0xDAE9FA, 0xB3D4F5, 0x467CD2),
            inserted: change(0xE2F4E3, 0xB0DFB4, 0x55A76A),
            deleted: change(0xF5E1E2, 0xE8B8BC, 0xD6635E),
            conflict: change(0xF6E4D5, 0xF4C9A9, 0xD97742),
            padding: rgb(0xEEF1F5),
            hatch: Color::from_srgb8(24, 34, 52, 16),
            separator: rgb(0xD3D8E0),
            accept: action(0xE5F3E8, 0x83B18C, 0x245B35),
            reject: action(0xF8E8EA, 0xC88A90, 0x883A42),
        }
    }
    /// Use an explicit palette or follow the editor background luminance.
    pub fn resolve(custom: Option<Self>, f: &PreparedViewportSnapshot) -> Self {
        custom.unwrap_or_else(|| Self::for_background(f.theme().background))
    }
    /// Choose a palette before the first frame of an editor is published.
    pub fn for_background(color: Color) -> Self {
        if 0.2126 * color.r + 0.7152 * color.g + 0.0722 * color.b > 0.35 {
            Self::light()
        } else {
            Self::dark()
        }
    }
}
