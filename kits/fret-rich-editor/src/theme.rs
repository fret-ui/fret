use super::*;
use fret_editor::EditorTheme;
/// Color roles for rich blocks and their embedded editors.
#[non_exhaustive]
#[derive(Clone, Debug)]
pub struct RichEditorTheme {
    /// Floating menu and toolbar background.
    pub chrome_surface: Color,
    /// Hairline around floating controls.
    pub chrome_border: Color,
    /// Highlight for active marks and commands.
    pub chrome_highlight: Color,
    /// Block insertion rule.
    pub drop_indicator: Color,
    /// Surface color.
    pub surface: Color,
    /// Body color.
    pub body: Color,
    /// Heading color.
    pub heading: Color,
    /// Muted color.
    pub muted: Color,
    /// Link color.
    pub link: Color,
    /// Inline code color.
    pub inline_code: Color,
    /// Selection color.
    pub selection: Color,
    /// Caret color.
    pub caret: Color,
    /// Active block color.
    pub active_block: Color,
    /// Table header color.
    pub table_header: Color,
    /// Grid color.
    pub grid: Color,
    /// Callout color.
    pub callout: Color,
    /// Warning color.
    pub warning: Color,
    /// Accent color.
    pub accent: Color,
    /// Warning accent color.
    pub warning_accent: Color,
    /// Quote color.
    pub quote: Color,
    /// Divider color.
    pub divider: Color,
    /// Code card color.
    pub code_card: Color,
    /// Badge color.
    pub badge: Color,
    /// Chip fill color.
    pub chip_fill: Color,
    /// Chip border color.
    pub chip_border: Color,
    /// Preedit underline.
    pub ime: Color,
    /// Selected clause underline.
    pub ime_active: Color,
    /// Embedded source palette.
    pub editor: EditorTheme,
}
impl Default for RichEditorTheme {
    fn default() -> Self {
        Self::light()
    }
}
pub(super) fn rgba(c: u32) -> Color {
    let [r, g, b, a] = c.to_be_bytes();
    Color::from_srgb8(r, g, b, a)
}
impl RichEditorTheme {
    // The rich surface paints one continuous selection across all block types.
    pub(super) fn embedded(&self) -> EditorTheme {
        let mut editor = self.editor;
        editor.selection_bg = Color::TRANSPARENT;
        editor.caret_primary = Color::TRANSPARENT;
        editor.ime_preedit_underline = Color::TRANSPARENT;
        editor
    }
    /// Light palette.
    pub fn light() -> Self {
        Self {
            editor: EditorTheme::light(),
            chrome_surface: rgba(0xffffffff),
            chrome_border: rgba(0xa9b9ceff),
            chrome_highlight: rgba(0xdeebffff),
            drop_indicator: rgba(0x1463d5ff),
            surface: rgba(0xffffffff),
            body: rgba(0x293441ff),
            heading: rgba(0x132236ff),
            muted: rgba(0x607288ff),
            link: rgba(0x185fc4ff),
            inline_code: rgba(0x9d3558ff),
            selection: rgba(0x86baff88),
            caret: rgba(0x125acdff),
            active_block: rgba(0xf5f8fcff),
            table_header: rgba(0xe9eff7ff),
            grid: rgba(0xb9c8daff),
            callout: rgba(0xe9f3ffff),
            warning: rgba(0xfff4d2ff),
            accent: rgba(0x286ac4ff),
            warning_accent: rgba(0xb46704ff),
            quote: rgba(0x849bb6ff),
            divider: rgba(0xc0cad6ff),
            code_card: rgba(0xedf1f6ff),
            badge: rgba(0x495d76ff),
            chip_fill: rgba(0xe6f4efff),
            chip_border: rgba(0x48917bff),
            ime: rgba(0x0061ceff),
            ime_active: rgba(0x8834a8ff),
        }
    }
    /// Dark palette.
    pub fn dark() -> Self {
        Self {
            editor: EditorTheme::dark(),
            chrome_surface: rgba(0x242c39ff),
            chrome_border: rgba(0x56677fff),
            chrome_highlight: rgba(0x334c70ff),
            drop_indicator: rgba(0x8dbfffff),
            surface: rgba(0x16191fff),
            body: rgba(0xd8dee9ff),
            heading: rgba(0xf1f6ffff),
            muted: rgba(0x9daec4ff),
            link: rgba(0x85baffff),
            inline_code: rgba(0xf3abc6ff),
            selection: rgba(0x528ed780),
            caret: rgba(0xa7cfffff),
            active_block: rgba(0x1c222dff),
            table_header: rgba(0x293444ff),
            grid: rgba(0x475464ff),
            callout: rgba(0x203248ff),
            warning: rgba(0x423521ff),
            accent: rgba(0x73b5ffff),
            warning_accent: rgba(0xf5bd64ff),
            quote: rgba(0x8599b3ff),
            divider: rgba(0x536173ff),
            code_card: rgba(0x242c39ff),
            badge: rgba(0xc5d7f2ff),
            chip_fill: rgba(0x203e38ff),
            chip_border: rgba(0x72bea9ff),
            ime: rgba(0x88befdff),
            ime_active: rgba(0xe7aeffff),
        }
    }
    /// High contrast palette.
    pub fn high_contrast() -> Self {
        Self {
            editor: EditorTheme::high_contrast(),
            chrome_surface: rgba(0x000000ff),
            chrome_border: rgba(0xffffffff),
            chrome_highlight: rgba(0x034878ff),
            drop_indicator: rgba(0xffff00ff),
            surface: rgba(0x000000ff),
            body: rgba(0xffffffff),
            heading: rgba(0xffffffff),
            muted: rgba(0xd0d0d0ff),
            link: rgba(0x00ffffff),
            inline_code: rgba(0xffff00ff),
            selection: rgba(0x0080ffb0),
            caret: rgba(0xffff00ff),
            active_block: rgba(0x101010ff),
            table_header: rgba(0x232323ff),
            grid: rgba(0xffffffff),
            callout: rgba(0x101838ff),
            warning: rgba(0x322810ff),
            accent: rgba(0x00ffffff),
            warning_accent: rgba(0xffff00ff),
            quote: rgba(0xffffffff),
            divider: rgba(0xffffffff),
            code_card: rgba(0x222222ff),
            badge: rgba(0xffff00ff),
            chip_fill: rgba(0x003333ff),
            chip_border: rgba(0x00ffffff),
            ime: rgba(0xffff00ff),
            ime_active: rgba(0x00ffffff),
        }
    }
}
