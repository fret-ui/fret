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
    /// Ambient drop shadow under floating menus and toolbars.
    pub chrome_shadow: Color,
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
    /// Soft pill fill behind inline code.
    pub inline_code_bg: Color,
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
    /// Unchecked task box outline.
    pub checkbox_border: Color,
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
    fn code_theme(editor: EditorTheme, card: Color) -> EditorTheme {
        editor.with(|e| {
            e.background = card;
            e.gutter_background = card;
            e.active_line_bg = Color::TRANSPARENT;
            e.active_line_gutter_bg = Color::TRANSPARENT;
            e.gutter_divider = Color::TRANSPARENT;
        })
    }
    /// Warm editorial paper.
    pub fn light() -> Self {
        let code_card = rgba(0xf7f6f3ff);
        let editor = Self::code_theme(EditorTheme::light(), code_card).with(|e| {
            // Keep comment ink >= 4.5:1 AA on the warm `#f7f6f3` code surface.
            e.syntax_comment = rgba(0x596475ff);
        });
        Self {
            editor,
            chrome_surface: rgba(0xffffffff),
            chrome_border: rgba(0xe5e5e2ff),
            chrome_highlight: rgba(0xefefedff),
            chrome_shadow: rgba(0x0f0f0f16),
            drop_indicator: rgba(0x1968b8ff),
            surface: rgba(0xffffffff),
            body: rgba(0x37352fff),
            heading: rgba(0x2f2d28ff),
            muted: rgba(0x686763ff),
            link: rgba(0x1968b8ff),
            inline_code: rgba(0xc43131ff),
            inline_code_bg: rgba(0xefefedff),
            selection: rgba(0x2383e236),
            caret: rgba(0x37352fff),
            active_block: Color::TRANSPARENT,
            table_header: rgba(0xf7f6f3ff),
            grid: rgba(0xe9e9e7ff),
            callout: rgba(0xf1f1efff),
            warning: rgba(0xfbf3dbff),
            accent: rgba(0x1968b8ff),
            warning_accent: rgba(0xc26306ff),
            checkbox_border: rgba(0x807f7bff),
            quote: rgba(0x37352fff),
            divider: rgba(0xe9e9e7ff),
            code_card,
            badge: rgba(0x686763ff),
            chip_fill: rgba(0xf1f1efff),
            chip_border: rgba(0xd3d1cbff),
            ime: rgba(0x686763ff),
            ime_active: rgba(0x1968b8ff),
        }
    }
    /// Matte charcoal.
    pub fn dark() -> Self {
        let code_card = rgba(0x202020ff);
        Self {
            editor: Self::code_theme(EditorTheme::dark(), code_card),
            chrome_surface: rgba(0x252525ff),
            chrome_border: rgba(0x373737ff),
            chrome_highlight: rgba(0x323232ff),
            chrome_shadow: rgba(0x00000050),
            drop_indicator: rgba(0x63b0deff),
            surface: rgba(0x191919ff),
            body: rgba(0xd4d4d4ff),
            heading: rgba(0xf0f0f0ff),
            muted: rgba(0x9b9a97ff),
            link: rgba(0x63b0deff),
            inline_code: rgba(0xff7369ff),
            inline_code_bg: rgba(0x2d2d2dff),
            selection: rgba(0x2eaadc40),
            caret: rgba(0xe3e2e0ff),
            active_block: Color::TRANSPARENT,
            table_header: rgba(0x202020ff),
            grid: rgba(0x2f2f2fff),
            callout: rgba(0x252525ff),
            warning: rgba(0x392e1eff),
            accent: rgba(0x63b0deff),
            warning_accent: rgba(0xffa344ff),
            checkbox_border: rgba(0x6b6b6bff),
            quote: rgba(0xd4d4d4ff),
            divider: rgba(0x2f2f2fff),
            code_card,
            badge: rgba(0x9b9a97ff),
            chip_fill: rgba(0x252525ff),
            chip_border: rgba(0x444444ff),
            ime: rgba(0x9b9a97ff),
            ime_active: rgba(0x63b0deff),
        }
    }
    /// High contrast with yellow focus and cyan actions.
    pub fn high_contrast() -> Self {
        let code_card = rgba(0x1a1a1aff);
        Self {
            editor: Self::code_theme(EditorTheme::high_contrast(), code_card),
            chrome_surface: rgba(0x000000ff),
            chrome_border: rgba(0xffffffff),
            chrome_highlight: rgba(0x00334dff),
            chrome_shadow: Color::TRANSPARENT,
            drop_indicator: rgba(0xffff00ff),
            surface: rgba(0x000000ff),
            body: rgba(0xffffffff),
            heading: rgba(0xffffffff),
            muted: rgba(0xffffffff),
            link: rgba(0x00ffffff),
            inline_code: rgba(0xffff00ff),
            inline_code_bg: rgba(0x262600ff),
            selection: rgba(0x00447780),
            caret: rgba(0xffff00ff),
            active_block: Color::TRANSPARENT,
            table_header: rgba(0x232323ff),
            grid: rgba(0xffffffff),
            callout: rgba(0x101838ff),
            warning: rgba(0x322810ff),
            accent: rgba(0x00ffffff),
            warning_accent: rgba(0xffff00ff),
            checkbox_border: rgba(0xffffffff),
            quote: rgba(0xffffffff),
            divider: rgba(0xffffffff),
            code_card,
            badge: rgba(0xffffffff),
            chip_fill: rgba(0x003333ff),
            chip_border: rgba(0xffffffff),
            ime: rgba(0xffff00ff),
            ime_active: rgba(0x00ffffff),
        }
    }
}
