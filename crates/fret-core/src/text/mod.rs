//! Native Parley text layout and per-node caches for measurement and drawing.

mod bidi;
mod buffer;
mod cache;
mod decoration;
mod document;
mod edit;
mod effect;
mod filter;
mod font_db;
pub use font_db::*;
mod geometry;
mod gestures;
mod history;
mod ime;
mod offsets;
mod paragraph;
pub use paragraph::*;
mod pin;
pub use pin::PinPattern;
mod reveal;
mod rich;
mod semantics;
mod session;
mod settlement;
pub(crate) use settlement::EditorReadbacks;
pub use settlement::{
    PendingTextEdit, TextEditReceipt, TextEditSeq, TextReadSource, TextSettlementStatus,
    TextValueOrigin,
};
pub use target::TextInputStamp;
mod style;
pub mod target;
pub use target::{
    MarkedRange, PreeditClause, PreeditClauseStyle, ProtectedTextInputProjection,
    ProtectedTextPurpose, PublicTextInputProjection, TextA11yAction, TextA11yProjectionMeta,
    TextA11yRunRef, TextA11ySelection, TextA11ySource, TextCompositionStamp, TextCompositionState,
    TextContentStamp, TextGeometryPrecision, TextGeometryStamp, TextHitPosition, TextInputError,
    TextInputOutcome, TextInputProjection, TextInputRequest, TextInputStatus, TextInputTarget,
    TextInputWindowSlice, TextRangeBounds, TextRedactionPolicy, TextTargetStamp,
};
mod typography;
mod whitespace;

pub use cache::{
    CaretPlacement, CjkLocale, FullTextMetrics, GlyphFont, SemanticRunStamp, TextLayoutCache,
};
pub use decoration::{InlayDecoration, LineDecoration, MarkDecoration, TextDecorationOverlay};
pub(crate) use document::ActiveDocument;
pub use document::{DocumentSelection, DocumentTextPoint};
pub use edit::{grapheme_ceil, grapheme_floor, next_grapheme_boundary, prev_grapheme_boundary};
pub use effect::{
    GlyphModifierContext, GlyphModifierOutput, TextEffect, TextGlyphModifier, TextModifierRange,
    TextModifierUnit,
};
pub use filter::{
    BeforeInputDecision, BeforeInputEvent, BeforeInputHook, BeforeInputKind, BeforeInputPolicy,
    BeforeInputText, FilterMode, InputCharset, InputEdit, InputRejection, InputRewrite,
    InputRewriter, InputTextContext, InputTransformation, InputValidator,
};
pub use fret_render::{
    BitmapAtlasPage, BitmapFontColorMode, BitmapFontError, BmFontDesc, GridBitmapFontDesc,
    TextRenderMode,
};
pub use geometry::{Caret, PreparedTextGeometry};
pub use ime::{EnterKeyHint, ImeCommitStamp, ImePurpose, ImeQuery, InputMode, Utf16Range};
pub use reveal::{
    RevealLimit, VisibleCharsMode, next_reveal_grapheme, reveal_grapheme_at, reveal_grapheme_count,
};
pub use rich::{
    HoldAction, MirrorPolicy, RichInlineAlt, RichInlineBinding, RichInlineCatalog, RichInlinePart,
    RichSpan, RichSpanHit, RichToken, RichTokenPaint, RichTokenVisual,
};
pub use semantics::SemanticTextRun;
pub use style::{
    FontFeatureSettings, FontVariationSettings, TextDecoration, TextDecorationLine,
    TextDecorationOverride, TextDecorationStyle, TextShadow, TextStroke,
};

use std::{
    num::NonZeroU32,
    ops::Range,
    sync::{Arc, LazyLock},
};

use fret_render::{Color, DrawCmd, DrawList, Gradient, GradientView, Rect};
use parley::{BoundingBox, Layout};
use smol_str::SmolStr;

use geometry::EditViewport;
pub(crate) use geometry::{TextBlock, TextPresentation};
use gestures::SelectionGesture;
pub use parley::fontique::Blob;
pub use parley::{
    Affinity, Alignment, DictionaryProvider, FontData, FontStyle, FontWeight, GenericFamily,
    InlineBox, LineHeight, OverflowWrap, VerticalAlign, WordBreak,
};
pub(crate) use session::SessionInputStamp;
pub use typography::{TextOverflow, WhiteSpace};

#[derive(Clone, Copy, Debug)]
pub(crate) struct FirstLine {
    pub(crate) baseline: f32,
    pub(crate) block: TextBlock,
}

use crate::{
    OccupantEpoch,
    layout::{DEFAULT_ROOT_FONT_SIZE, Direction, Length},
    tree::{accessors, parse_enum, records},
    value::{UiValue, update, update_str},
};

records! {
    #[derive(Clone, Default, PartialEq)]
    /// Styling over a UTF-8 byte range. Later spans override earlier ones per property.
    pub struct TextSpan {
        pub(crate) range: Range<usize>,
        pub(crate) color: Option<Color>,
        pub(crate) weight: Option<FontWeight>,
        pub(crate) size: Option<f32>,
        pub(crate) letter_spacing: Option<f32>,
        pub(crate) underline: bool,
        pub(crate) strikethrough: bool,
        pub(crate) overline: bool,
        pub(crate) decoration_color: Option<Color>,
        pub(crate) font_family: Option<SmolStr>,
        pub(crate) lang: Option<SmolStr>,
        pub(crate) font_style: Option<FontStyle>,
        pub(crate) background_color: Option<Color>,
        pub(crate) link_id: Option<SmolStr>,
        pub(crate) font_variations: Option<FontVariationSettings>,
        pub(crate) font_features: Option<FontFeatureSettings>,
    }
    #[derive(Clone, Default, PartialEq)]
    /// In-flow inline boxes occupy a U+FFFC at their UTF-8 byte index.
    pub struct RichText {
        pub(crate) text: SmolStr,
        pub(crate) spans: Vec<TextSpan>,
        pub(crate) inline_boxes: Vec<InlineBox>,
    }
    #[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
    /// Paragraph direction used for shaping and logical alignment.
    pub enum TextDirection {
        /// Determine the base direction from the text.
        Auto,
        /// Use the resolved layout direction of the node.
        #[default]
        Inherit,
        /// Shape and align the paragraph with a left-to-right base direction.
        Ltr,
        /// Shape and align the paragraph with a right-to-left base direction.
        Rtl,
    }
    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    /// Placement of the shaped lines inside the node's content box.
    pub enum TextVerticalAlign {
        /// Aligns the line block with the top of the content box.
        #[default]
        Top,
        /// Centers the line block vertically inside the content box.
        Center,
        /// Aligns the line block with the bottom of the content box.
        Bottom,
    }
    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    /// Adjusts the measured text box without removing glyph ink.
    pub enum TextBoxTrim {
        /// Trim single-line controls and leave ordinary text unchanged.
        #[default]
        Auto,
        /// Preserves the full height from the shaped line metrics.
        None,
        /// Measure from the first cap top to the last alphabetic baseline.
        CapAlphabetic,
        /// Measure from the first cap top, retaining space below the last baseline.
        CapBaseline,
    }
}

impl RichText {
    /// Edits inline placement without replacing the slot buffer.
    pub fn inline_boxes_mut(&mut self) -> &mut [InlineBox] {
        &mut self.inline_boxes
    }

    /// Edits span styling in place without replacing the span buffer.
    pub fn spans_mut(&mut self) -> &mut [TextSpan] {
        &mut self.spans
    }

    /// Starts with unstyled text and no inline boxes.
    pub const fn new(text: SmolStr) -> Self {
        Self {
            text,
            spans: Vec::new(),
            inline_boxes: Vec::new(),
        }
    }

    /// Source text containing any inline object placeholders.
    pub const fn text(&self) -> &SmolStr {
        &self.text
    }

    /// Styles applied in order over source byte ranges.
    pub const fn spans(&self) -> &[TextSpan] {
        self.spans.as_slice()
    }

    /// Inline boxes, positioned at their UTF-8 source indices.
    pub const fn inline_boxes(&self) -> &[InlineBox] {
        self.inline_boxes.as_slice()
    }

    /// Sets the text.
    #[must_use]
    pub fn with_text(mut self, text: SmolStr) -> Self {
        self.text = text;
        self
    }

    /// Sets the spans.
    #[must_use]
    pub fn with_spans(mut self, spans: Vec<TextSpan>) -> Self {
        self.spans = spans;
        self
    }

    /// Sets the inline boxes.
    #[must_use]
    pub fn with_inline_boxes(mut self, inline_boxes: Vec<InlineBox>) -> Self {
        self.inline_boxes = inline_boxes;
        self
    }
}

impl TextSpan {
    /// Starts a span over a UTF-8 byte range with no style overrides.
    pub fn new(range: Range<usize>) -> Self {
        Self {
            range,
            ..Self::default()
        }
    }

    /// Half-open UTF-8 byte range in the source string.
    pub const fn range(&self) -> Range<usize> {
        self.range.start..self.range.end
    }

    /// Foreground color override for glyphs in the span.
    pub const fn color(&self) -> Option<Color> {
        self.color
    }

    /// Font weight override for shaping the span.
    pub const fn weight(&self) -> Option<FontWeight> {
        self.weight
    }

    /// Font size override in logical pixels.
    pub const fn size(&self) -> Option<f32> {
        self.size
    }

    /// Extra horizontal tracking between glyphs in logical pixels.
    pub const fn letter_spacing(&self) -> Option<f32> {
        self.letter_spacing
    }

    /// Draws a line below glyphs in the span.
    pub const fn underline(&self) -> bool {
        self.underline
    }

    /// Draws a line through glyphs in the span.
    pub const fn strikethrough(&self) -> bool {
        self.strikethrough
    }

    /// Draws a line above glyphs in the span.
    pub const fn overline(&self) -> bool {
        self.overline
    }

    /// Ink override for the span's decoration lines.
    pub const fn decoration_color(&self) -> Option<Color> {
        self.decoration_color
    }

    /// Font family list override in fallback order.
    pub const fn font_family(&self) -> Option<&SmolStr> {
        self.font_family.as_ref()
    }

    /// BCP 47 language used for shaping and regional font fallback.
    pub const fn lang(&self) -> Option<&SmolStr> {
        self.lang.as_ref()
    }

    /// Upright, italic, or oblique style override.
    pub const fn font_style(&self) -> Option<FontStyle> {
        self.font_style
    }

    /// Optional fill under the span's shaped fragments.
    pub const fn background_color(&self) -> Option<Color> {
        self.background_color
    }

    /// Host link identifier returned by rich-text hit testing.
    pub const fn link_id(&self) -> Option<&SmolStr> {
        self.link_id.as_ref()
    }

    /// OpenType variation axes for the span.
    pub const fn font_variations(&self) -> Option<&FontVariationSettings> {
        self.font_variations.as_ref()
    }

    /// OpenType shaping features for the span.
    pub const fn font_features(&self) -> Option<&FontFeatureSettings> {
        self.font_features.as_ref()
    }

    /// Sets the range.
    #[must_use]
    pub const fn with_range(mut self, range: Range<usize>) -> Self {
        self.range = range;
        self
    }

    /// Sets the color.
    #[must_use]
    pub const fn with_color(mut self, color: Option<Color>) -> Self {
        self.color = color;
        self
    }

    /// Sets the weight.
    #[must_use]
    pub fn with_weight(mut self, weight: Option<FontWeight>) -> Self {
        self.weight = weight;
        self
    }

    /// Sets the size.
    #[must_use]
    pub const fn with_size(mut self, size: Option<f32>) -> Self {
        self.size = size;
        self
    }

    /// Sets the letter spacing.
    #[must_use]
    pub const fn with_letter_spacing(mut self, letter_spacing: Option<f32>) -> Self {
        self.letter_spacing = letter_spacing;
        self
    }

    /// Controls whether to draw a line below the glyphs.
    #[must_use]
    pub const fn with_underline(mut self, underline: bool) -> Self {
        self.underline = underline;
        self
    }

    /// Controls whether to draw a line through the glyphs.
    #[must_use]
    pub const fn with_strikethrough(mut self, strikethrough: bool) -> Self {
        self.strikethrough = strikethrough;
        self
    }

    /// Controls whether to draw a line above the glyphs.
    #[must_use]
    pub const fn with_overline(mut self, overline: bool) -> Self {
        self.overline = overline;
        self
    }

    /// Sets the decoration color.
    #[must_use]
    pub const fn with_decoration_color(mut self, decoration_color: Option<Color>) -> Self {
        self.decoration_color = decoration_color;
        self
    }

    /// Sets the font family.
    #[must_use]
    pub fn with_font_family(mut self, font_family: Option<SmolStr>) -> Self {
        self.font_family = font_family;
        self
    }

    /// Overrides the BCP 47 language used for shaping.
    #[must_use]
    pub fn with_lang(mut self, lang: Option<SmolStr>) -> Self {
        self.lang = lang;
        self
    }

    /// Sets the font style.
    #[must_use]
    pub fn with_font_style(mut self, font_style: Option<FontStyle>) -> Self {
        self.font_style = font_style;
        self
    }

    /// Sets the background color.
    #[must_use]
    pub const fn with_background_color(mut self, background_color: Option<Color>) -> Self {
        self.background_color = background_color;
        self
    }

    /// Sets the link identifier returned by hit testing.
    #[must_use]
    pub fn with_link_id(mut self, link_id: Option<SmolStr>) -> Self {
        self.link_id = link_id;
        self
    }

    /// Sets the font variations.
    #[must_use]
    pub fn with_font_variations(mut self, font_variations: Option<FontVariationSettings>) -> Self {
        self.font_variations = font_variations;
        self
    }

    /// Sets the font features.
    #[must_use]
    pub fn with_font_features(mut self, font_features: Option<FontFeatureSettings>) -> Self {
        self.font_features = font_features;
        self
    }
}

/// Borrowed source used for text shaping and measurement.
#[derive(Debug, Clone, Copy)]
pub enum TextContent<'a> {
    /// Plain text shaped with its surrounding node's style.
    Plain(&'a str),
    /// Shared rich text with spans and inline boxes.
    Rich(&'a Arc<RichText>),
}

impl<'a> TextContent<'a> {
    /// Borrows the UTF-8 text in a plain or rich display value.
    pub fn as_str(self) -> &'a str {
        match self {
            Self::Plain(text) => text,
            Self::Rich(rich) => &rich.text,
        }
    }
}
impl<'a> From<&'a str> for TextContent<'a> {
    fn from(text: &'a str) -> Self {
        Self::Plain(text)
    }
}

// Parley retains glyph geometry. Span ink is resolved against its clusters at paint time.
type Brush = ();
type TextLayout = Layout<Brush>;

// Declare each field, its default, and any conversion between authored and cached styles.
macro_rules! text_styles {
    ($style:ident, $size:ident, $value:ident, $borrow:lifetime;
        $($(#[$doc:meta])* $field:ident: $ty:ty = $default:expr
            $(=> $borrowed:ty => $view:expr => $owned:expr)?
            $(; $name:literal => $read:expr)?,)+
    ) => {
        /// Shaping, line layout, and paint properties stored sparsely on the tree.
        #[derive(Debug, Clone, PartialEq)]
        #[non_exhaustive]
        pub struct TextStyle {
            $($(#[$doc])* pub $field: $ty,)+
        }
        /// Shaping inputs with borrowed strings, resolved direction, and logical pixel size.
        #[derive(Debug, Clone, Copy, PartialEq)]
        #[non_exhaustive]
        pub struct ResolvedTextStyle<$borrow> {
            $($(#[$doc])* pub $field: text_styles!(@type $ty $(=> $borrowed)?),)+
        }

        static DEFAULT_TEXT_STYLE: LazyLock<TextStyle> = LazyLock::new(TextStyle::default);
        impl Default for TextStyle {
            fn default() -> Self { Self { $($field: $default,)+ } }
        }

        impl TextStyle {
            /// Applies edits to the style before it is installed or used for shaping.
            pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self { edit(&mut self); self }

            pub(crate) fn update_property(&mut self, name: &str, $value: &UiValue) -> Option<bool> {
                Some(match (name, $value) {
                    $( $(($name, UiValue::Null) => update(&mut self.$field, $default),)? )+
                    $( $(($name, _) => update(&mut self.$field, $read),)? )+
                    ("visible-chars" | "visible-ratio", _) => return self.update_reveal(name, $value),
                    ("font-family", UiValue::Null) => update(&mut self.font_family, DEFAULT_TEXT_STYLE.font_family.clone()),
                    ("font-family", UiValue::Str(value)) => update_str(&mut self.font_family, value),
                    _ => return self.update_effect(name, $value),
                })
            }

            fn resolved(&self, $size: f32) -> ResolvedTextStyle<'_> {
                let $style = self;
                ResolvedTextStyle { $($field: text_styles!(@value $style.$field $(=> $view)?),)+ }
            }
        }

        impl ResolvedTextStyle<'_> {
            fn to_cached(self) -> TextStyle {
                let $style = self;
                TextStyle { $($field: text_styles!(@value $style.$field $(=> $owned)?),)+ }
            }
        }
    };
    (@type $ty:ty => $borrowed:ty) => { $borrowed };
    (@type $ty:ty) => { $ty };
    (@value $field:expr => $converted:expr) => { $converted };
    (@value $field:expr) => { $field };
}

/// Line progression for display text. Editors always use horizontal lines.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WritingMode {
    /// Horizontal lines from top to bottom.
    #[default]
    HorizontalTb,
    /// Top-to-bottom columns from right to left.
    VerticalRl,
}

/// Cluster orientation inside vertical columns.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextOrientation {
    /// Rotate Latin letters and ASCII numbers clockwise. Keep other clusters upright.
    #[default]
    Mixed,
    /// Keep every cluster upright.
    Upright,
}

text_styles! {
    style, size, value, 'a;
    /// CSS font-family list, in fallback order.
    font_family: SmolStr = SmolStr::new_inline("sans-serif")
        => &'a SmolStr => &style.font_family => style.font_family.clone(),
    /// Font size, authored in logical pixels or root-font units and resolved to logical pixels.
    font_size: Length = Length::Px(DEFAULT_ROOT_FONT_SIZE) => f32 => size => Length::Px(style.font_size);
        "font-size" => match value {
            UiValue::Length(Length::Rem(size)) if size.is_finite() => Length::Rem(*size),
            _ => Length::Px(value.pixel_scalar()?),
        },
    /// Requested weight used for font selection or synthesis.
    font_weight: FontWeight = FontWeight::NORMAL; "font-weight" => FontWeight::new(value.pixel_scalar()?),
    /// Requested upright, italic, or oblique font style.
    font_style: FontStyle = FontStyle::Normal; "font-style" => style::font_style(value)?,
    /// Width ratio, where 1.0 is normal.
    font_width: f32 = 1.0; "font-width" => typography::font_width(value)?,
    /// Flow direction for read-only text.
    writing_mode: WritingMode = WritingMode::HorizontalTb; "writing-mode" =>
        parse_enum!(value, WritingMode, "horizontal-tb" => HorizontalTb, "vertical-rl" => VerticalRl),
    /// Glyph orientation inside vertical columns.
    text_orientation: TextOrientation = TextOrientation::Mixed; "text-orientation" =>
        parse_enum!(value, TextOrientation, "mixed" => Mixed, "upright" => Upright),
    /// Native font metrics by default. A numeric property specifies logical pixels.
    line_height: LineHeight = LineHeight::NORMAL; "line-height" => typography::line_height(value)?,
    /// Extra space between characters, in logical pixels. Negative values tighten spacing.
    letter_spacing: f32 = 0.0; "letter-spacing" => match value.as_str() {
        Some("normal") => 0.0,
        _ => value.pixel_scalar()?,
    },
    /// Extra space between words, in logical pixels.
    word_spacing: f32 = 0.0; "word-spacing" => match value.as_str() {
        Some("normal") => 0.0,
        _ => value.pixel_scalar()?,
    },
    /// Requests the OpenType `tnum` feature from the selected font.
    tabular_nums: bool = false; "font-variant-numeric" => match value.as_str()? {
        "normal" => false, "tabular" => true, _ => return None,
    },
    /// OpenType features. Font-specific `cvNN` and `ssNN` tags apply only to the primary family.
    font_features: FontFeatureSettings = FontFeatureSettings::new()
        => &'a FontFeatureSettings => &style.font_features => style.font_features.clone();
        "font-features" => style::font_features(value)?,
    /// Axis coordinates for variable font instances.
    font_variations: FontVariationSettings = FontVariationSettings::new()
        => &'a FontVariationSettings => &style.font_variations => style.font_variations.clone();
        "font-variations" => style::font_variations(value)?,
    /// Typographic edges used to measure the text block.
    text_box_trim: TextBoxTrim = TextBoxTrim::Auto; "text-box-trim" =>
        parse_enum!(value, TextBoxTrim, "auto" => Auto, "none" => None,
            "cap-alphabetic" => CapAlphabetic, "cap-baseline" => CapBaseline),
    /// Raster policy for glyph passes. Automatic runs inherit the backend default.
    render_mode: TextRenderMode = TextRenderMode::Auto; "text-render-mode" => match value.as_str()? {
        "auto" => TextRenderMode::Auto,
        "coverage" => TextRenderMode::Coverage,
        "sdf" => TextRenderMode::Sdf,
        "mtsdf" => TextRenderMode::Mtsdf,
        "pixel-crisp" | "pixel_crisp" => TextRenderMode::PixelCrisp { base_ppem: 0, world_aa: false },
        _ => return None,
    },
    /// Optional offset shadow painted under glyphs.
    shadow: Option<TextShadow> = None,
    /// Optional stroke painted around glyph outlines.
    stroke: Option<TextStroke> = None,
    /// Optional glyph fill sampled across the logical text block.
    gradient: Option<std::sync::Arc<Gradient>> = None
        => Option<GradientView<'a>> => style.gradient.as_deref().map(Gradient::as_view) => None,
    /// Default decoration lines and ink for this text.
    decoration: TextDecoration = TextDecoration::default(),
    /// Clipping or ellipsis behavior for overflowing display text.
    text_overflow: TextOverflow = TextOverflow::Clip; "text-overflow" =>
        parse_enum!(value, TextOverflow, "clip" => Clip, "ellipsis" => Ellipsis, "middle-ellipsis" => MiddleEllipsis),
    /// Whether otherwise unbreakable text may wrap when it overflows.
    overflow_wrap: OverflowWrap = OverflowWrap::Normal; "overflow-wrap" =>
        parse_enum!(value, OverflowWrap, "normal" => Normal, "anywhere" => Anywhere, "break-word" => BreakWord),
    /// Rules for soft break opportunities within or between words.
    word_break: WordBreak = WordBreak::Normal; "word-break" =>
        parse_enum!(value, WordBreak, "normal" => Normal, "break-all" => BreakAll, "keep-all" => KeepAll),
    /// Whitespace collapsing and wrapping policy.
    white_space: WhiteSpace = WhiteSpace::PreWrap; "white-space" =>
        parse_enum!(value, WhiteSpace, "normal" => Normal, "nowrap" => NoWrap, "pre" => Pre, "pre-wrap" => PreWrap, "pre-line" => PreLine),
    /// Optional editor caret ink override.
    caret_color: Option<Color> = None; "caret-color" => Some(value.as_color()?),
    /// Optional editor selection fill override.
    selection_color: Option<Color> = None; "selection-color" => Some(value.as_color()?),
    /// Optional placeholder ink override for an empty editor.
    placeholder_color: Option<Color> = None; "placeholder-color" => Some(value.as_color()?),
    /// The visible prefix in extended grapheme clusters.
    reveal: RevealLimit = RevealLimit::All,
    /// Whether visibility affects shaping or only the resulting display.
    visible_chars_mode: VisibleCharsMode = VisibleCharsMode::AfterShaping; "visible-chars-mode" =>
        parse_enum!(value, VisibleCharsMode, "after-shaping" => AfterShaping, "before-shaping" => BeforeShaping),
    /// Paint-only glyph motion or coloring driven by `UiTree::tick_animations`.
    text_effect: Option<TextEffect> = None,
    /// Paint-only range driven by host or data progress, independent of the animation clock.
    text_modifier_range: Option<TextModifierRange> = None,
    /// Frame paint metadata for in-flow rich text slots.
    inline_token_paints: Option<Arc<[RichTokenPaint]>> = None
        => &'a [RichTokenPaint] => style.inline_token_paints.as_deref().unwrap_or_default()
        => (!style.inline_token_paints.is_empty()).then(|| style.inline_token_paints.into()),
    /// Limits measured height and display lines. Editable and selectable text can scroll through
    /// the full layout, which also supplies accessibility text.
    max_lines: Option<NonZeroU32> = None; "max-lines" => typography::max_lines(value)?,
    /// Enables soft wrapping. Explicit line breaks are always preserved.
    wrap: bool = true; "wrap" => match value { UiValue::Bool(wrap) => *wrap, _ => return None },
    /// Inline alignment of the shaped lines.
    alignment: Alignment = Alignment::Start; "text-align" =>
        parse_enum!(value, Alignment, "start" => Start, "end" => End, "left" => Left,
            "right" => Right, "center" => Center, "justify" => Justify),
    /// Base paragraph direction for shaping and logical alignment.
    direction: TextDirection = TextDirection::Inherit; "text-direction" =>
        parse_enum!(value, TextDirection, "ltr" => Ltr, "rtl" => Rtl, "auto" => Auto, "inherit" => Inherit),
    /// Locale tag for language-sensitive shaping and font selection.
    locale: Option<SmolStr> = None => Option<&'a SmolStr> => style.locale.as_ref() => style.locale.cloned();
        "locale" => match value {
            UiValue::Null => None,
            UiValue::Str(value) => Some(Arc::clone(value).into()),
            _ => return None,
        },
}

impl TextStyle {
    accessors! {
        /// Applies a shaping property from a retained binding.
        #[must_use]
        pub fn apply_property(&mut self, name: &str, value: &UiValue) -> bool =
            self.update_property(name, value).is_some();
        pub(crate) fn defaulted(style: Option<&Self>) -> &Self = style.unwrap_or(&DEFAULT_TEXT_STYLE);
    }

    pub(crate) fn layout_equivalent(&self, other: &Self) -> bool {
        self.font_size == other.font_size
            && self.resolved(0.0).for_measurement() == other.resolved(0.0).for_measurement()
    }

    /// Resolves shaping inputs against the layout direction, root locale, and root font size.
    pub fn resolve<'a>(
        &'a self,
        direction: Direction,
        locale: Option<&'a SmolStr>,
        root_font_size: f32,
    ) -> ResolvedTextStyle<'a> {
        let font_size = match self.font_size {
            Length::Px(px) => px,
            Length::Rem(rem) => rem * root_font_size,
            _ => 0.0,
        };
        let direction = match (self.direction, direction) {
            (TextDirection::Inherit, Direction::Ltr) => TextDirection::Ltr,
            (TextDirection::Inherit, Direction::Rtl) => TextDirection::Rtl,
            (direction, _) => direction,
        };
        ResolvedTextStyle {
            direction,
            locale: self.locale.as_ref().or(locale),
            ..self.resolved(positive_or(font_size, 0.0))
        }
    }
}

impl Default for ResolvedTextStyle<'_> {
    fn default() -> Self {
        DEFAULT_TEXT_STYLE.resolve(Direction::Ltr, None, DEFAULT_ROOT_FONT_SIZE)
    }
}

impl<'a> ResolvedTextStyle<'a> {
    fn wraps(self) -> bool {
        self.wrap && self.white_space.wraps()
    }

    fn normalized(mut self, scale: f32, variations: &'a mut FontVariationSettings) -> (Self, f32) {
        let finite = |value: f32| {
            if value.is_finite() && value != 0. {
                value
            } else {
                0.
            }
        };
        self.font_size = positive_or(self.font_size, 0.0);
        self.font_width = positive_or(self.font_width, 1.0);
        self.line_height = typography::normalize_line_height(self.line_height);
        match &mut self.line_height {
            LineHeight::Absolute(value)
            | LineHeight::FontSizeRelative(value)
            | LineHeight::MetricsRelative(value) => *value = finite(*value),
        }
        self.letter_spacing = finite(self.letter_spacing);
        self.word_spacing = finite(self.word_spacing);
        self.font_weight = if self.font_weight.value().is_finite() {
            FontWeight::new(finite(self.font_weight.value()))
        } else {
            FontWeight::NORMAL
        };
        if let FontStyle::Oblique(angle) = &mut self.font_style {
            *angle = angle.filter(|v| v.is_finite()).map(finite);
        }
        self.decoration.thickness = self
            .decoration
            .thickness
            .filter(|v| v.is_finite())
            .map(finite);
        self.decoration.offset = self.decoration.offset.filter(|v| v.is_finite()).map(finite);
        // Keep valid borrowed settings allocation-free. Discard only invalid axes.
        if self
            .font_variations
            .iter()
            .any(|&(_, v)| !v.is_finite() || v.to_bits() == (-0f32).to_bits())
        {
            variations.clear();
            variations.extend(
                self.font_variations
                    .iter()
                    .filter_map(|&(tag, v)| v.is_finite().then_some((tag, finite(v)))),
            );
            self.font_variations = variations;
        }
        let mut style = self.for_measurement();
        style.stroke = None;
        style.shadow = None;
        style.reveal = RevealLimit::All;
        style.visible_chars_mode = VisibleCharsMode::AfterShaping;
        (style, positive_or(scale, 1.0))
    }

    fn for_measurement(mut self) -> Self {
        self.gradient = None;
        self.decoration.color = None;
        self.decoration.style = TextDecorationStyle::Solid;
        self.caret_color = None;
        self.selection_color = None;
        self.placeholder_color = None;
        self.render_mode = TextRenderMode::Auto;
        self.text_effect = None;
        self.text_modifier_range = None;
        self.inline_token_paints = &[];
        if self.visible_chars_mode == VisibleCharsMode::AfterShaping {
            self.reveal = RevealLimit::All;
        }
        if self.reveal == RevealLimit::All {
            self.visible_chars_mode = VisibleCharsMode::AfterShaping;
        }
        self
    }

    fn reveal_limit(self, text: &str) -> Option<usize> {
        reveal::byte_limit(text, self.reveal)
    }
}

records! {
    #[derive(Clone, Copy, PartialEq, Eq)]
    #[non_exhaustive]
    /// Behavior for an authored text input.
    pub struct TextEditConfig {
        /// Allows the editor to accept line breaks.
        pub multiline: bool,
        /// Lets the platform primary modifier plus Enter submit a multiline editor.
        pub submit_on_primary_enter: bool,
        /// Clears the field on Escape when its edit route accepts the shortcut.
        pub clear_on_escape: bool,
        /// Replacement character used when the editor's text presentation is masked.
        pub mask: char,
        /// Displays the draft of a secret editor while retaining all privacy protections.
        pub reveal_masked: bool,
        /// Selects the entire draft when the editor first receives focus.
        pub select_all_on_focus: bool,
        /// Collapses the selection when the editor loses focus.
        pub deselect_on_focus_loss: bool,
        /// Maximum number of Unicode scalar values after a user replacement.
        /// A replacement is shortened at a complete grapheme boundary.
        pub max_length: Option<usize>,
        /// Allows middle-button paste from the host's primary selection.
        pub middle_mouse_paste: bool,
        /// Time between caret visibility changes. `None` or zero keeps the caret solid.
        pub caret_blink_interval_ms: Option<u32>,
        /// Input purpose sent to the native IME, overridden for masked text.
        pub ime_purpose: ImePurpose,
        /// Overrides the platform keyboard layout hint for this editor.
        pub input_mode: Option<InputMode>,
        /// Labels the software keyboard's action key.
        pub enter_key_hint: Option<EnterKeyHint>,
    }
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
    /// An editor document transaction. Revisions increase and are unique across incarnations.
    pub struct DocRevision(pub u64);

    #[derive(Clone, Copy, PartialEq, Eq)]
    struct RevisionRange { editor_incarnation: u64, doc_revision: DocRevision, start: usize, end: usize }
}
struct Composition {
    base_revision: u64,
    owned: ime::ImeRange,
    replaced: buffer::EditBuffer,
    selection: history::EditSelection,
}
struct TextDocument {
    offsets: offsets::Offsets,
    draft: buffer::EditBuffer,
    selection: history::EditSelection,
    revision: DocRevision,
    content_revision: u64,
    committed_revision: u64,
    composition_generation: u64,
    composition: Option<Composition>,
    history: history::EditHistory,
    share_source: bool,
}
/// Sparse editor state. Offsets in the draft are UTF-8 byte indices.
pub struct TextEditState {
    document: TextDocument,
    occupant_epoch: OccupantEpoch,
    editor_incarnation: u64,
    config: Option<TextEditConfig>,
    session: Option<session::EditorSession>,
    caret_elapsed: f32,
    privacy_epoch: u64,
    protected_state: bool,
    session_incarnation: u64,
    settlement: settlement::TextSettlementState,
    selectable: bool,
    selection_gesture: Option<SelectionGesture>,
    preferred_x: Option<f32>,
    published: bool,
    viewport: EditViewport,
    ime_commit: ime::ImeCommitState,
    ime_epoch: u64,
    text_run_epoch: u64,
    secret_baseline: Option<buffer::EditBuffer>,
    before_input: Option<filter::BeforeInputPolicy>,
}
macro_rules! redacted_debug {
    ($($ty:ty),*) => {$(
        impl std::fmt::Debug for $ty {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.debug_struct(stringify!($ty)).finish_non_exhaustive()
            }
        }
    )*};
}
redacted_debug!(
    Composition,
    TextDocument,
    TextEditState,
    session::EditorSession,
    geometry::PreparedTextGeometry,
    geometry::EditGeometry
);

impl Default for TextEditConfig {
    fn default() -> Self {
        Self {
            multiline: false,
            submit_on_primary_enter: false,
            clear_on_escape: false,
            mask: '●',
            reveal_masked: false,
            select_all_on_focus: false,
            deselect_on_focus_loss: true,
            max_length: None,
            middle_mouse_paste: false,
            caret_blink_interval_ms: Some(530),
            ime_purpose: ImePurpose::Normal,
            input_mode: None,
            enter_key_hint: None,
        }
    }
}

impl TextEditConfig {
    /// Edits a configuration, typically starting from the editor defaults.
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Returns whether switching to `other` preserves the active edit session and draft.
    /// Visual-only display flags such as [`Self::reveal_masked`] never reset a session.
    pub fn preserves_session(mut self, other: Self) -> bool {
        self.reveal_masked = other.reveal_masked;
        self == other
    }
}
accessors! {
    fn positive_or(value: f32, fallback: f32) -> f32 =
        if value.is_finite() && value > 0.0 { value } else { fallback };
    fn first_line_caret(bounds: Rect, font_size: f32) -> Rect = Rect::new(bounds.x, bounds.y, 1.0, font_size);
    fn logical_rect(layout: &TextLayout, bounds: Rect, r: BoundingBox) -> Rect = {
        let scale = layout.scale();
        Rect::new(
            bounds.x + r.x0 as f32 / scale, bounds.y + r.y0 as f32 / scale,
            (r.x1 - r.x0) as f32 / scale, (r.y1 - r.y0) as f32 / scale,
        )
    };
    fn paint_mark(out: &mut DrawList, bounds: Rect, fill: Color) -> () = out.push(DrawCmd::SdfQuad {
        bounds, fill, border_width: Default::default(), paint: None, opacity: 1.0,
    });
}

#[cfg(test)]
#[test]
fn fixed_scratch_edit_retires_a_residual_document_span() {
    use crate::{
        DirtyFlags, FocusMode, NodeKind, NodeStyle, SeatId, UiTree,
        layout::{LayoutPass, Overflow, ViewportMetrics},
    };
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.set_text_selection_scope(root, true);
    let leaf = tree
        .spawn_child(
            root,
            NodeKind::Text("before".into()),
            NodeStyle::default().with(|s| {
                s.focus_mode = FocusMode::All;
                s.width = Length::Px(80.);
                s.height = Length::Px(24.);
                s.overflow_x = Overflow::Hidden;
                s.overflow_y = Overflow::Hidden;
            }),
        )
        .unwrap();
    tree.set_text_style(leaf, Some(TextStyle::default().with(|s| s.wrap = false)))
        .unwrap();
    tree.set_text_selectable(leaf, true);
    tree.layout(LayoutPass::new(ViewportMetrics::new([200., 100.])));
    assert!(tree.set_focus_in(root, leaf));
    assert!(tree.select_document_all(SeatId::PRIMARY, root));
    // Model stale offsets after a selectable leaf becomes a plain label.
    // Normal selectable edits take the authoritative path instead.
    tree.text_edits.remove(leaf).unwrap();
    assert_eq!(tree.document_selections.len(), 1);
    tree.clear_dirty();
    let next = tree.push_scratch_str("X").unwrap();
    assert!(tree.set_node_text_from_scratch(leaf, next));
    assert!(!tree.dirty_flags(leaf).contains(DirtyFlags::LAYOUT));
    assert!(tree.document_selections.is_empty());
}
