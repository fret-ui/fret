//! Single source of truth for `@fret(1)` authoring identities, built-in properties, animatable
//! channels, keyword domains, style capability masks, and composite record field layouts.
//!
//! Both `fret-compiler` and `fret-data` derive their property/keyword/motion/mod tables from
//! this module so compile-time admission and runtime projection can never drift silently.

use crate::blake3::blake3_64;

/// Style capability bit for layout and box geometry (`Props<Layout>`).
pub const CAP_LAYOUT: u8 = 1 << 0;
/// Style capability bit for surface paint, colors, borders, and radii (`Props<Paint>`).
pub const CAP_PAINT: u8 = 1 << 1;
/// Style capability bit for compositing, blur, blend modes, and shadows (`Props<Composite>`).
pub const CAP_COMPOSITE: u8 = 1 << 2;
/// Style capability bit for typography and text rendering (`Props<Typography>`).
pub const CAP_TYPOGRAPHY: u8 = 1 << 3;
/// Style capability bit for visual transforms and RTL mirroring (`Props<Transform>`).
pub const CAP_TRANSFORM: u8 = 1 << 4;
/// Style capability bit for motion directives (`Props<Motion>`).
pub const CAP_MOTION: u8 = 1 << 5;
/// Style capability bit for accessibility metadata (`Props<A11y>`).
pub const CAP_A11Y: u8 = 1 << 6;
/// Style capability bit for pointer hit-testing and focus policies (`Props<Hit>`).
pub const CAP_HIT: u8 = 1 << 7;
/// Visual surface capabilities shared by root props and spread filters.
pub const CAP_SURFACE: u8 =
    CAP_LAYOUT | CAP_PAINT | CAP_COMPOSITE | CAP_TYPOGRAPHY | CAP_TRANSFORM | CAP_MOTION;
/// Full interactive control surface.
pub const CAP_CONTROL: u8 = CAP_SURFACE | CAP_A11Y | CAP_HIT;

/// Maximum capability mask permitted for `@mod override part` styling.
pub const MOD_ALLOWED_CAPS: u8 =
    CAP_PAINT | CAP_COMPOSITE | CAP_TYPOGRAPHY | CAP_TRANSFORM | CAP_MOTION;

/// Closed set of all built-in `@fret(1)` common, element-specific, and `style` properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BuiltinProp {
    // ── Common: Layout & geometry ──────────────────────────────────────────────
    /// Width (`w`).
    W,
    /// Height (`h`).
    H,
    /// Shorthand for equal width and height (`size`).
    Size,
    /// Minimum width/height layout bound or controller lower bound (`min`).
    Min,
    /// Maximum width/height layout bound or controller upper bound (`max`).
    Max,
    /// Layout participation mode (`display`).
    Display,
    /// Preferred aspect ratio (`aspect_ratio`).
    AspectRatio,
    /// Overflow behavior on both axes (`overflow`).
    Overflow,
    /// Horizontal overflow behavior (`overflow_x`).
    OverflowX,
    /// Vertical overflow behavior (`overflow_y`).
    OverflowY,
    /// Scroll overscroll chaining policy (`overscroll`).
    Overscroll,
    /// Nullable scroll overshoot and rebound settings (`scroll_bounce`).
    ScrollBounce,
    /// Text and logical layout direction (`direction`).
    Direction,
    /// Flex line wrapping (`wrap`).
    Wrap,
    /// Sibling stacking order (`z_index`).
    ZIndex,
    /// Cross-axis alignment (`align`).
    Align,
    /// Horizontal alignment (`align_x`).
    AlignX,
    /// Vertical alignment (`align_y`).
    AlignY,
    /// Main-axis distribution (`distribute`).
    Distribute,
    /// Cross-axis stretch toggle (`cross_stretch`).
    CrossStretch,
    /// Self cross-axis alignment (`self_align`).
    SelfAlign,
    /// Self horizontal alignment (`self_align_x`).
    SelfAlignX,
    /// Self vertical alignment (`self_align_y`).
    SelfAlignY,
    /// Self cross-axis alignment alias (`self_cross_align`).
    SelfCrossAlign,
    /// Stack/frame anchor placement (`anchor`).
    Anchor,
    /// Inline offset inside stack/frame (`offset_x`).
    OffsetX,
    /// Block offset inside stack/frame (`offset_y`).
    OffsetY,
    /// Grid column placement (`grid_col`).
    GridCol,
    /// Grid row placement (`grid_row`).
    GridRow,
    /// Grid column span (`col_span`).
    ColSpan,
    /// Grid row span (`row_span`).
    RowSpan,
    /// Split-pane layout configuration (`split_scope`).
    SplitScope,
    /// Padding shorthand (`pad`).
    Pad,
    /// Padding shorthand alias (`padding`).
    Padding,
    /// Horizontal padding (`pad_x`).
    PadX,
    /// Vertical padding (`pad_y`).
    PadY,
    /// Logical inline-start padding (`pad_start`).
    PadStart,
    /// Logical inline-end padding (`pad_end`).
    PadEnd,
    /// Top padding (`pad_top`).
    PadTop,
    /// Bottom padding (`pad_bottom`).
    PadBottom,
    /// Margin shorthand (`margin`).
    Margin,
    /// Horizontal margin (`margin_x`).
    MarginX,
    /// Vertical margin (`margin_y`).
    MarginY,
    /// Logical inline-start margin (`margin_start`).
    MarginStart,
    /// Logical inline-end margin (`margin_end`).
    MarginEnd,
    /// Top margin (`margin_top`).
    MarginTop,
    /// Bottom margin (`margin_bottom`).
    MarginBottom,
    /// Positioned inset shorthand (`inset`).
    Inset,
    /// Logical inline-start inset (`inset_start`).
    InsetStart,
    /// Logical inline-end inset (`inset_end`).
    InsetEnd,
    /// Top inset (`inset_top`).
    InsetTop,
    /// Bottom inset (`inset_bottom`).
    InsetBottom,
    /// Gap shorthand (`gap`).
    Gap,
    /// Horizontal gap (`gap_x`).
    GapX,
    /// Vertical gap (`gap_y`).
    GapY,
    /// Grid/flex row gap (`row_gap`).
    RowGap,
    /// Grid/flex column gap (`column_gap`).
    ColumnGap,

    // ── Common: Paint, compositing & transforms ────────────────────────────────
    /// Static skin attachment (`skin`).
    Skin,
    /// Background color or gradient (`bg`).
    Bg,
    /// Background clip box (`bg_clip`).
    BgClip,
    /// Background image (`bg_image`).
    BgImage,
    /// Focus/selection outer ring (`outline`).
    Outline,
    /// Node opacity (`opacity`).
    Opacity,
    /// Per-node pixel snapping toggle (`pixel_snap`).
    PixelSnap,
    /// Texture tint multiplier (`tint`).
    Tint,
    /// Paint visibility toggle (`visible`).
    Visible,
    /// Uniform border shorthand (`border`).
    Border,
    /// Logical inline-start border shorthand (`border_start`).
    BorderStart,
    /// Logical inline-end border shorthand (`border_end`).
    BorderEnd,
    /// Top border shorthand (`border_top`).
    BorderTop,
    /// Bottom border shorthand (`border_bottom`).
    BorderBottom,
    /// Uniform border color (`border_color`).
    BorderColor,
    /// Gradient filling the painted border (`border_gradient`).
    BorderGradient,
    /// Border stroke style (`border_style`).
    BorderStyle,
    /// Uniform border width (`border_width`).
    BorderWidth,
    /// Horizontal border width (`border_x_width`).
    BorderXWidth,
    /// Vertical border width (`border_y_width`).
    BorderYWidth,
    /// Logical inline-start border width (`border_start_width`).
    BorderStartWidth,
    /// Logical inline-end border width (`border_end_width`).
    BorderEndWidth,
    /// Physical left border width (`border_left_width`).
    BorderLeftWidth,
    /// Physical right border width (`border_right_width`).
    BorderRightWidth,
    /// Top border width (`border_top_width`).
    BorderTopWidth,
    /// Bottom border width (`border_bottom_width`).
    BorderBottomWidth,
    /// Logical inline-start border color (`border_start_color`).
    BorderStartColor,
    /// Logical inline-end border color (`border_end_color`).
    BorderEndColor,
    /// Physical left border color (`border_left_color`).
    BorderLeftColor,
    /// Physical right border color (`border_right_color`).
    BorderRightColor,
    /// Top border color (`border_top_color`).
    BorderTopColor,
    /// Bottom border color (`border_bottom_color`).
    BorderBottomColor,
    /// Uniform corner radius (`radius`).
    Radius,
    /// Continuous corner curvature (`corner_smoothing`).
    CornerSmoothing,
    /// Logical top-start corner radius (`radius_top_start`).
    RadiusTopStart,
    /// Logical top-end corner radius (`radius_top_end`).
    RadiusTopEnd,
    /// Logical bottom-start corner radius (`radius_bottom_start`).
    RadiusBottomStart,
    /// Logical bottom-end corner radius (`radius_bottom_end`).
    RadiusBottomEnd,
    /// Backdrop blur radius (`backdrop_blur`).
    BackdropBlur,
    /// Declarative alpha mask (`mask`).
    Mask,
    /// Foreground Gaussian blur (`filter_blur`).
    FilterBlur,
    /// Alpha-contour subtree shadow (`drop_shadow`).
    DropShadow,
    /// Backdrop saturation multiplier (`backdrop_saturation`).
    BackdropSaturation,
    /// Outer/inset box shadows (`box_shadow`).
    BoxShadow,
    /// Clip polygon path (`clip_path`).
    ClipPath,
    /// Layer compositing blend mode (`blend_mode`).
    BlendMode,
    /// Layer isolation policy (`isolation`).
    Isolation,
    /// 4x5 color filter matrix (`color_matrix`).
    ColorMatrix,
    /// Filter shorthand (`filter`).
    Filter,
    /// Composite visual transform (`transform`).
    Transform,
    /// Visual X translation (`x`).
    X,
    /// Visual Y translation (`y`).
    Y,
    /// In-plane rotation (`rotate`).
    Rotate,
    /// Uniform visual scale (`scale`).
    Scale,
    /// Horizontal visual scale (`scale_x`).
    ScaleX,
    /// Vertical visual scale (`scale_y`).
    ScaleY,
    /// Transform pivot tuple (`pivot`).
    Pivot,
    /// Horizontal transform origin (`origin_x`).
    OriginX,
    /// Vertical transform origin (`origin_y`).
    OriginY,
    /// Horizontal RTL mirror toggle (`mirror_rtl`).
    MirrorRtl,

    // ── Common: Typography & text reveal ───────────────────────────────────────
    /// Foreground text/icon color (`color`).
    Color,
    /// Font family name (`font_family`).
    FontFamily,
    /// Font size (`font_size`).
    FontSize,
    /// Font weight (`font_weight`).
    FontWeight,
    /// Line height (`line_height`).
    LineHeight,
    /// Text horizontal alignment (`text_align`).
    TextAlign,
    /// Font slant style (`font_style`).
    FontStyle,
    /// Numeric glyph figures (`font_numeric`).
    FontNumeric,
    /// Letter tracking (`letter_spacing`).
    LetterSpacing,
    /// BCP-47 language tag (`lang`).
    Lang,
    /// Overflow word wrapping (`overflow_wrap`).
    OverflowWrap,
    /// Named text style composite (`text_style`).
    TextStyle,
    /// Maximum line clamp (`max_lines`).
    MaxLines,
    /// Text truncation policy (`truncate`).
    Truncate,
    /// Text outline stroke (`text_outline`).
    TextOutline,
    /// Text drop shadow (`text_shadow`).
    TextShadow,
    /// Gradient filling text glyphs (`text_gradient`).
    TextGradient,
    /// Typography inheritance boundary (`typography_boundary`).
    TypographyBoundary,
    /// Fractional text reveal (`visible_ratio`).
    VisibleRatio,
    /// Character-count text reveal (`visible_chars`).
    VisibleChars,
    /// Shaping vs post-shaping reveal mode (`visible_chars_mode`).
    VisibleCharsMode,
    /// Animated text glyph effect (`text_effect`).
    TextEffect,

    // ── Common: Accessibility, interaction & metadata ──────────────────────────
    /// Accessibility participation mode (`a11y`).
    A11y,
    /// Accessibility label (`a11y_label`).
    A11yLabel,
    /// Accessibility role (`a11y_role`).
    A11yRole,
    /// Live region politeness (`a11y_live`).
    A11yLive,
    /// Invalid state (`a11y_invalid`).
    A11yInvalid,
    /// Accessibility description (`a11y_description`).
    A11yDescription,
    /// Keyboard shortcut hint (`a11y_keyshortcuts`).
    A11yKeyshortcuts,
    /// Accessibility role shorthand (`role`).
    Role,
    /// Tab traversal index (`tab_index`).
    TabIndex,
    /// Label target handle (`labelled_by`).
    LabelledBy,
    /// Description target handle (`described_by`).
    DescribedBy,
    /// Accessibility description shorthand (`description`).
    Description,
    /// ARIA label (`aria_label`).
    AriaLabel,
    /// ARIA labelled-by handle (`aria_labelled_by`).
    AriaLabelledBy,
    /// ARIA described-by handle (`aria_described_by`).
    AriaDescribedBy,
    /// ARIA labelledby alias (`aria_labelledby`).
    AriaLabelledby,
    /// ARIA describedby alias (`aria_describedby`).
    AriaDescribedby,
    /// ARIA hidden flag (`aria_hidden`).
    AriaHidden,
    /// ARIA invalid state (`aria_invalid`).
    AriaInvalid,
    /// ARIA busy state (`aria_busy`).
    AriaBusy,
    /// ARIA expanded state (`aria_expanded`).
    AriaExpanded,
    /// ARIA required state (`aria_required`).
    AriaRequired,
    /// ARIA error-message handle (`aria_errormessage`).
    AriaErrormessage,
    /// ARIA keyboard shortcuts (`aria_keyshortcuts`).
    AriaKeyshortcuts,
    /// ARIA value text (`aria_valuetext`).
    AriaValuetext,
    /// ARIA numeric value (`aria_valuenow`).
    AriaValuenow,
    /// ARIA minimum value (`aria_valuemin`).
    AriaValuemin,
    /// ARIA maximum value (`aria_valuemax`).
    AriaValuemax,
    /// ARIA live politeness (`aria_live`).
    AriaLive,
    /// ARIA orientation (`aria_orientation`).
    AriaOrientation,
    /// ARIA sort order (`aria_sort`).
    AriaSort,
    /// ARIA current token (`aria_current`).
    AriaCurrent,
    /// ARIA role description (`aria_roledescription`).
    AriaRoledescription,
    /// Pointer hit-test mode (`hit`).
    Hit,
    /// Hit-test expansion slop (`hit_slop`).
    HitSlop,
    /// Pointer cursor icon or asset (`cursor`).
    Cursor,
    /// Focusability policy (`focusable`).
    Focusable,
    /// Focusability policy alias (`focus_mode`).
    FocusMode,
    /// Autofocus request (`autofocus`).
    Autofocus,
    /// Forward focus to target handle (`forward_focus`).
    ForwardFocus,
    /// Clear text target handle (`clear_text`).
    ClearText,
    /// Stop event propagation (`stop_propagation`).
    StopPropagation,
    /// Touch panning policy (`touch_action`).
    TouchAction,
    /// Disabled interaction state (`disabled`).
    Disabled,
    /// Read-only state (`read_only`).
    ReadOnly,
    /// Read-only state alias (`readonly`).
    Readonly,
    /// Reconciliation key (`key`).
    Key,
    /// Collection row/item key (`item_key`).
    ItemKey,
    /// Author-assigned test identifier (`test_id`).
    TestId,
    /// Control label metadata (`label`).
    Label,
    /// Placeholder text metadata (`placeholder`).
    Placeholder,
    /// Inspector row metadata (`inspector_row`).
    InspectorRow,
    /// Overlay/disclosure open flag (`open`).
    Open,
    /// Selection flag (`selected`).
    Selected,
    /// Checked flag (`checked`).
    Checked,
    /// Closable flag (`closable`).
    Closable,
    /// Dirty state flag (`dirty`).
    Dirty,
    /// Expanded state flag (`expanded`).
    Expanded,
    /// Floating layer kind (`layer`).
    Layer,
    /// Dismiss overlay on Escape (`dismiss_on_escape`).
    DismissOnEscape,
    /// Dismiss overlay on backdrop press (`dismiss_on_backdrop`).
    DismissOnBackdrop,
    /// Dismiss overlay on focus blur (`dismiss_on_blur`).
    DismissOnBlur,
    /// Dismiss overlay on scroll wheel (`dismiss_on_wheel`).
    DismissOnWheel,
    /// Enable the hover corridor between a portal panel and its anchor (`safe_corridor`).
    SafeCorridor,
    /// Draggable flag (`draggable`).
    Draggable,
    /// Drag kind identifier (`drag_kind`).
    DragKind,
    /// Drag handle flag (`drag_handle`).
    DragHandle,
    /// Drag effect mode (`drag_effect`).
    DragEffect,
    /// Drag preview mode (`drag_preview`).
    DragPreview,
    /// Accepted drop kinds (`drop_kinds`).
    DropKinds,
    /// Drop zone geometry mode (`drop_zones`).
    DropZones,
    /// Allow dropping onto UI descendant (`drop_allow_ui_descendant`).
    DropAllowUiDescendant,

    // ── Element-specific properties ────────────────────────────────────────────
    /// Flow container direction (`dir`).
    Dir,
    /// Flow or scroll axis (`axis`).
    Axis,
    /// Flow reverse direction flag (`reverse`).
    Reverse,
    /// HUD layer safe-area preset (`safe_area`).
    SafeArea,
    /// Grid/virtual column tracks (`cols`).
    Cols,
    /// Grid/virtual row tracks (`rows`).
    Rows,
    /// Spacer length (`len`).
    Len,
    /// Scroll view target key to reveal (`ensure_visible_key`).
    EnsureVisibleKey,
    /// Text leaf content (`text`).
    Text,
    /// Text/control value (`value`).
    Value,
    /// Text content alias (`content`).
    Content,
    /// Text selection flag (`selectable`).
    Selectable,
    /// Rich text spans (`rich_text`).
    RichText,
    /// Rich text spans shorthand (`rich`).
    Rich,
    /// Image source asset (`src`).
    Src,
    /// Image asset alias (`image`).
    Image,
    /// Icon asset (`icon`).
    Icon,
    /// Inline vector icon SVG path (`path`).
    Path,
    /// Vector icon view box (`view_box`).
    ViewBox,
    /// Vector icon fill color (`fill`).
    Fill,
    /// Vector icon stroke width (`stroke_width`).
    StrokeWidth,
    /// Vector icon fill rule (`fill_rule`).
    FillRule,
    /// Vector icon stroke line cap (`stroke_linecap`).
    StrokeLinecap,
    /// Vector icon stroke line join (`stroke_linejoin`).
    StrokeLinejoin,
    /// Media fit mode (`fit`).
    Fit,
    /// Media texture sampling filter (`sampling`).
    Sampling,
    /// Sprite/viewport texture handle (`texture`).
    Texture,
    /// Sprite/viewport fallback texture handle (`fallback_texture`).
    FallbackTexture,
    /// Sprite/viewport fallback color (`fallback_color`).
    FallbackColor,
    /// Sprite/viewport UV rect (`uv`).
    Uv,
    /// Nine-slice insets (`nine_slice`).
    NineSlice,
    /// Nine-slice inset scale (`inset_scale`).
    InsetScale,
    /// Nine-slice horizontal stretch mode (`nine_slice_x`).
    NineSliceX,
    /// Nine-slice vertical stretch mode (`nine_slice_y`).
    NineSliceY,
    /// Nine-slice center omission flag (`omit_center`).
    OmitCenter,
    /// Sprite radial fill ratio (`radial_fill`).
    RadialFill,
    /// Sprite radial fill start angle (`radial_start_angle`).
    RadialStartAngle,
    /// Sprite radial fill direction (`radial_clockwise`).
    RadialClockwise,
    /// Viewport interactive pointer flag (`interactive`).
    Interactive,
    /// Viewport stretch-shrink flag (`stretch_shrink`).
    StretchShrink,
    /// Render slot identifier (`id`).
    Id,

    // ── Style-block / text-editor paint properties ─────────────────────────────
    /// Text editor caret color (`caret_color`).
    CaretColor,
    /// Text editor selection highlight color (`selection_color`).
    SelectionColor,
    /// Text editor placeholder color (`placeholder_color`).
    PlaceholderColor,
    /// Explicit toggle state of a button (`aria_pressed`).
    AriaPressed,
    /// Backfill holes in masonry lanes.
    Dense,
    /// Threshold for tied lanes.
    FitTolerance,
    /// Minimum number of wrapped flex lines.
    MinLines,
}

macro_rules! impl_builtin_props {
    (
        common: [$(($c_var:ident, $c_name:literal)),* $(,)?],
        element: [$(($e_var:ident, $e_name:literal)),* $(,)?],
        style_extra: [$(($s_var:ident, $s_name:literal)),* $(,)?],
    ) => {
        impl BuiltinProp {
            /// All built-in properties across common, element-specific, and `style` blocks.
            pub const ALL: &'static [Self] = &[
                $(Self::$c_var,)*
                $(Self::$e_var,)*
                $(Self::$s_var,)*
            ];

            /// Closed list of common `@fret(1)` property names.
            pub const COMMON_NAMES: &'static [&'static str] = &[$($c_name,)*];

            /// Closed list of element-only `@fret(1)` property names (excluding shared `key`).
            pub const ELEMENT_ONLY_NAMES: &'static [&'static str] = &[$($e_name,)*];

            /// Extra paint properties permitted inside `style` / `skin` blocks for text editors.
            pub const STYLE_EXTRA_NAMES: &'static [&'static str] = &[$($s_name,)*];

            /// Canonical authored snake_case name of this built-in property.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$c_var => $c_name,)*
                    $(Self::$e_var => $e_name,)*
                    $(Self::$s_var => $s_name,)*
                }
            }

            /// Resolves an authored property name to its canonical [`BuiltinProp`] variant.
            #[must_use]
            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    "translate_x" => Some(Self::X),
                    "translate_y" => Some(Self::Y),
                    $($c_name => Some(Self::$c_var),)*
                    $($e_name => Some(Self::$e_var),)*
                    $($s_name => Some(Self::$s_var),)*
                    _ => None,
                }
            }

            /// Returns `true` when this property is accepted on every built-in `@fret(1)` node.
            #[must_use]
            pub const fn is_common(self) -> bool {
                matches!(self, $(Self::$c_var)|*)
            }
        }
    };
}

impl_builtin_props! {
    common: [
        (W, "w"),
        (H, "h"),
        (Size, "size"),
        (Min, "min"),
        (Max, "max"),
        (Display, "display"),
        (AspectRatio, "aspect_ratio"),
        (Overflow, "overflow"),
        (OverflowX, "overflow_x"),
        (OverflowY, "overflow_y"),
        (Overscroll, "overscroll"),
        (ScrollBounce, "scroll_bounce"),
        (Direction, "direction"),
        (Wrap, "wrap"),
        (ZIndex, "z_index"),
        (Align, "align"),
        (AlignX, "align_x"),
        (AlignY, "align_y"),
        (Distribute, "distribute"),
        (CrossStretch, "cross_stretch"),
        (SelfAlign, "self_align"),
        (SelfAlignX, "self_align_x"),
        (SelfAlignY, "self_align_y"),
        (SelfCrossAlign, "self_cross_align"),
        (Anchor, "anchor"),
        (OffsetX, "offset_x"),
        (OffsetY, "offset_y"),
        (GridCol, "grid_col"),
        (GridRow, "grid_row"),
        (ColSpan, "col_span"),
        (RowSpan, "row_span"),
        (SplitScope, "split_scope"),
        (Pad, "pad"),
        (Padding, "padding"),
        (PadX, "pad_x"),
        (PadY, "pad_y"),
        (PadStart, "pad_start"),
        (PadEnd, "pad_end"),
        (PadTop, "pad_top"),
        (PadBottom, "pad_bottom"),
        (Margin, "margin"),
        (MarginX, "margin_x"),
        (MarginY, "margin_y"),
        (MarginStart, "margin_start"),
        (MarginEnd, "margin_end"),
        (MarginTop, "margin_top"),
        (MarginBottom, "margin_bottom"),
        (Inset, "inset"),
        (InsetStart, "inset_start"),
        (InsetEnd, "inset_end"),
        (InsetTop, "inset_top"),
        (InsetBottom, "inset_bottom"),
        (Gap, "gap"),
        (GapX, "gap_x"),
        (GapY, "gap_y"),
        (RowGap, "row_gap"),
        (ColumnGap, "column_gap"),
        (Skin, "skin"),
        (Bg, "bg"),
        (BgClip, "bg_clip"),
        (BgImage, "bg_image"),
        (Outline, "outline"),
        (Opacity, "opacity"),
        (PixelSnap, "pixel_snap"),
        (Tint, "tint"),
        (Visible, "visible"),
        (Border, "border"),
        (BorderStart, "border_start"),
        (BorderEnd, "border_end"),
        (BorderTop, "border_top"),
        (BorderBottom, "border_bottom"),
        (BorderColor, "border_color"),
        (BorderGradient, "border_gradient"),
        (BorderStyle, "border_style"),
        (BorderWidth, "border_width"),
        (BorderXWidth, "border_x_width"),
        (BorderYWidth, "border_y_width"),
        (BorderStartWidth, "border_start_width"),
        (BorderEndWidth, "border_end_width"),
        (BorderLeftWidth, "border_left_width"),
        (BorderRightWidth, "border_right_width"),
        (BorderTopWidth, "border_top_width"),
        (BorderBottomWidth, "border_bottom_width"),
        (BorderStartColor, "border_start_color"),
        (BorderEndColor, "border_end_color"),
        (BorderLeftColor, "border_left_color"),
        (BorderRightColor, "border_right_color"),
        (BorderTopColor, "border_top_color"),
        (BorderBottomColor, "border_bottom_color"),
        (Radius, "radius"),
        (CornerSmoothing, "corner_smoothing"),
        (RadiusTopStart, "radius_top_start"),
        (RadiusTopEnd, "radius_top_end"),
        (RadiusBottomStart, "radius_bottom_start"),
        (RadiusBottomEnd, "radius_bottom_end"),
        (BackdropBlur, "backdrop_blur"),
        (Mask, "mask"),
        (FilterBlur, "filter_blur"),
        (DropShadow, "drop_shadow"),
        (BackdropSaturation, "backdrop_saturation"),
        (BoxShadow, "box_shadow"),
        (ClipPath, "clip_path"),
        (BlendMode, "blend_mode"),
        (Isolation, "isolation"),
        (ColorMatrix, "color_matrix"),
        (Filter, "filter"),
        (Transform, "transform"),
        (X, "x"),
        (Y, "y"),
        (Rotate, "rotate"),
        (Scale, "scale"),
        (ScaleX, "scale_x"),
        (ScaleY, "scale_y"),
        (Pivot, "pivot"),
        (OriginX, "origin_x"),
        (OriginY, "origin_y"),
        (MirrorRtl, "mirror_rtl"),
        (Color, "color"),
        (FontFamily, "font_family"),
        (FontSize, "font_size"),
        (FontWeight, "font_weight"),
        (LineHeight, "line_height"),
        (TextAlign, "text_align"),
        (FontStyle, "font_style"),
        (FontNumeric, "font_numeric"),
        (LetterSpacing, "letter_spacing"),
        (Lang, "lang"),
        (OverflowWrap, "overflow_wrap"),
        (TextStyle, "text_style"),
        (MaxLines, "max_lines"),
        (Truncate, "truncate"),
        (TextOutline, "text_outline"),
        (TextShadow, "text_shadow"),
        (TextGradient, "text_gradient"),
        (TypographyBoundary, "typography_boundary"),
        (VisibleRatio, "visible_ratio"),
        (VisibleChars, "visible_chars"),
        (VisibleCharsMode, "visible_chars_mode"),
        (TextEffect, "text_effect"),
        (A11y, "a11y"),
        (A11yLabel, "a11y_label"),
        (A11yRole, "a11y_role"),
        (A11yLive, "a11y_live"),
        (A11yInvalid, "a11y_invalid"),
        (A11yDescription, "a11y_description"),
        (A11yKeyshortcuts, "a11y_keyshortcuts"),
        (Role, "role"),
        (TabIndex, "tab_index"),
        (LabelledBy, "labelled_by"),
        (DescribedBy, "described_by"),
        (Description, "description"),
        (AriaLabel, "aria_label"),
        (AriaLabelledBy, "aria_labelled_by"),
        (AriaDescribedBy, "aria_described_by"),
        (AriaLabelledby, "aria_labelledby"),
        (AriaDescribedby, "aria_describedby"),
        (AriaHidden, "aria_hidden"),
        (AriaInvalid, "aria_invalid"),
        (AriaBusy, "aria_busy"),
        (AriaExpanded, "aria_expanded"),
        (AriaPressed, "aria_pressed"),
        (AriaRequired, "aria_required"),
        (AriaErrormessage, "aria_errormessage"),
        (AriaKeyshortcuts, "aria_keyshortcuts"),
        (AriaValuetext, "aria_valuetext"),
        (AriaValuenow, "aria_valuenow"),
        (AriaValuemin, "aria_valuemin"),
        (AriaValuemax, "aria_valuemax"),
        (AriaLive, "aria_live"),
        (AriaOrientation, "aria_orientation"),
        (AriaSort, "aria_sort"),
        (AriaCurrent, "aria_current"),
        (AriaRoledescription, "aria_roledescription"),
        (Hit, "hit"),
        (HitSlop, "hit_slop"),
        (Cursor, "cursor"),
        (Focusable, "focusable"),
        (FocusMode, "focus_mode"),
        (Autofocus, "autofocus"),
        (ForwardFocus, "forward_focus"),
        (ClearText, "clear_text"),
        (StopPropagation, "stop_propagation"),
        (TouchAction, "touch_action"),
        (Disabled, "disabled"),
        (ReadOnly, "read_only"),
        (Readonly, "readonly"),
        (Key, "key"),
        (ItemKey, "item_key"),
        (TestId, "test_id"),
        (Label, "label"),
        (Placeholder, "placeholder"),
        (InspectorRow, "inspector_row"),
        (Open, "open"),
        (Selected, "selected"),
        (Checked, "checked"),
        (Closable, "closable"),
        (Dirty, "dirty"),
        (Expanded, "expanded"),
        (Layer, "layer"),
        (DismissOnEscape, "dismiss_on_escape"),
        (DismissOnBackdrop, "dismiss_on_backdrop"),
        (DismissOnBlur, "dismiss_on_blur"),
        (DismissOnWheel, "dismiss_on_wheel"),
        (SafeCorridor, "safe_corridor"),
        (Draggable, "draggable"),
        (DragKind, "drag_kind"),
        (DragHandle, "drag_handle"),
        (DragEffect, "drag_effect"),
        (DragPreview, "drag_preview"),
        (DropKinds, "drop_kinds"),
        (DropZones, "drop_zones"),
        (DropAllowUiDescendant, "drop_allow_ui_descendant"),
    ],
    element: [
        (Dir, "dir"),
        (Axis, "axis"),
        (Reverse, "reverse"),
        (SafeArea, "safe_area"),
        (Cols, "cols"),
        (Rows, "rows"),
        (Dense, "dense"),
        (FitTolerance, "fit_tolerance"),
        (MinLines, "min_lines"),
        (Len, "len"),
        (EnsureVisibleKey, "ensure_visible_key"),
        (Text, "text"),
        (Value, "value"),
        (Content, "content"),
        (Selectable, "selectable"),
        (RichText, "rich_text"),
        (Rich, "rich"),
        (Src, "src"),
        (Image, "image"),
        (Icon, "icon"),
        (Path, "path"),
        (ViewBox, "view_box"),
        (Fill, "fill"),
        (StrokeWidth, "stroke_width"),
        (FillRule, "fill_rule"),
        (StrokeLinecap, "stroke_linecap"),
        (StrokeLinejoin, "stroke_linejoin"),
        (Fit, "fit"),
        (Sampling, "sampling"),
        (Texture, "texture"),
        (FallbackTexture, "fallback_texture"),
        (FallbackColor, "fallback_color"),
        (Uv, "uv"),
        (NineSlice, "nine_slice"),
        (InsetScale, "inset_scale"),
        (NineSliceX, "nine_slice_x"),
        (NineSliceY, "nine_slice_y"),
        (OmitCenter, "omit_center"),
        (RadialFill, "radial_fill"),
        (RadialStartAngle, "radial_start_angle"),
        (RadialClockwise, "radial_clockwise"),
        (Interactive, "interactive"),
        (StretchShrink, "stretch_shrink"),
        (Id, "id"),
    ],
    style_extra: [
        (CaretColor, "caret_color"),
        (SelectionColor, "selection_color"),
        (PlaceholderColor, "placeholder_color"),
    ],
}

impl BuiltinProp {
    /// Whether this property can depend on scroll queries without changing layout.
    pub const fn allows_scroll_progress(self) -> bool {
        let caps = self.mod_caps();
        // Visibility in v1 can suppress the layout box. Text ink is paint-only.
        matches!(self, Self::Color)
            || (!matches!(self, Self::Visible)
                && caps != 0
                && caps & !(CAP_PAINT | CAP_COMPOSITE | CAP_TRANSFORM) == 0)
    }

    /// Capabilities that own this property during component root forwarding.
    #[must_use]
    pub const fn root_caps(self) -> u8 {
        use BuiltinProp::*;
        match self {
            TestId | Focusable | FocusMode | Autofocus => CAP_A11Y,
            StopPropagation => CAP_HIT,
            TypographyBoundary => CAP_TYPOGRAPHY,
            _ => self.mod_caps(),
        }
    }
    /// Capabilities required for a skin or Mod override.
    #[must_use]
    pub const fn mod_caps(self) -> u8 {
        use BuiltinProp::*;
        match self {
            Bg | BgClip | BgImage | Outline | Opacity | PixelSnap | Tint | Visible
            | BorderColor | BorderGradient | CornerSmoothing | BorderStartColor
            | BorderEndColor | BorderLeftColor | BorderRightColor | BorderTopColor
            | BorderBottomColor | BorderStyle | Radius | RadiusTopStart | RadiusTopEnd
            | RadiusBottomStart | RadiusBottomEnd | Cursor | Fill | Fit | Sampling
            | StrokeWidth | FillRule | StrokeLinecap | StrokeLinejoin => CAP_PAINT,
            Border | BorderStart | BorderEnd | BorderTop | BorderBottom => CAP_PAINT | CAP_LAYOUT,
            BackdropBlur | FilterBlur | DropShadow | Mask | BackdropSaturation | BoxShadow
            | ClipPath | BlendMode | Isolation | ColorMatrix | Filter => CAP_COMPOSITE,
            Color | FontFamily | FontSize | FontWeight | LineHeight | TextAlign | FontStyle
            | FontNumeric | LetterSpacing | Lang | OverflowWrap | TextStyle | MaxLines
            | Truncate | TextOutline | TextShadow | TextGradient | VisibleRatio | VisibleChars
            | VisibleCharsMode | TextEffect | CaretColor | SelectionColor | PlaceholderColor => {
                CAP_TYPOGRAPHY
            }
            Transform | X | Y | Rotate | Scale | ScaleX | ScaleY | Pivot | OriginX | OriginY
            | MirrorRtl => CAP_TRANSFORM,
            A11y | A11yLabel | A11yRole | A11yLive | A11yInvalid | A11yDescription
            | A11yKeyshortcuts | Role | TabIndex | LabelledBy | DescribedBy | Description
            | AriaLabel | AriaLabelledBy | AriaDescribedBy | AriaLabelledby | AriaDescribedby
            | AriaHidden | AriaInvalid | AriaBusy | AriaExpanded | AriaPressed | AriaRequired
            | AriaErrormessage | AriaKeyshortcuts | AriaValuetext | AriaValuenow | AriaValuemin
            | AriaValuemax | AriaLive | AriaOrientation | AriaSort | AriaCurrent
            | AriaRoledescription => CAP_A11Y,
            Hit | HitSlop | TouchAction | ForwardFocus | ClearText => CAP_HIT,
            W | H | Size | Len | Min | Max | AspectRatio | Display | Overflow | OverflowX
            | OverflowY | Overscroll | ScrollBounce | Direction | Dir | Dense | FitTolerance
            | Wrap | MinLines | ZIndex | AlignX | AlignY | Distribute | CrossStretch | Align
            | SelfAlign | SelfAlignX | SelfAlignY | SelfCrossAlign | Anchor | OffsetX | OffsetY
            | Cols | Rows | GridCol | GridRow | ColSpan | RowSpan | SplitScope | Pad | Padding
            | PadX | PadY | PadStart | PadEnd | PadTop | PadBottom | Margin | MarginX | MarginY
            | MarginStart | MarginEnd | MarginTop | MarginBottom | Inset | InsetStart
            | InsetEnd | InsetTop | InsetBottom | Gap | GapX | GapY | RowGap | ColumnGap
            | BorderWidth | BorderXWidth | BorderYWidth | BorderStartWidth | BorderEndWidth
            | BorderLeftWidth | BorderRightWidth | BorderTopWidth | BorderBottomWidth | Reverse
            | SafeArea | Axis | EnsureVisibleKey => CAP_LAYOUT,
            Skin
            | TypographyBoundary
            | Focusable
            | FocusMode
            | Autofocus
            | StopPropagation
            | Disabled
            | ReadOnly
            | Readonly
            | Key
            | ItemKey
            | TestId
            | Label
            | Placeholder
            | InspectorRow
            | Open
            | Selected
            | Checked
            | Closable
            | Dirty
            | Expanded
            | Layer
            | DismissOnEscape
            | DismissOnBackdrop
            | DismissOnBlur
            | DismissOnWheel
            | SafeCorridor
            | Draggable
            | DragKind
            | DragHandle
            | DragEffect
            | DragPreview
            | DropKinds
            | DropZones
            | DropAllowUiDescendant
            | Text
            | Value
            | Content
            | Selectable
            | RichText
            | Rich
            | Src
            | Image
            | Icon
            | Path
            | ViewBox
            | Texture
            | FallbackTexture
            | FallbackColor
            | Uv
            | NineSlice
            | InsetScale
            | NineSliceX
            | NineSliceY
            | OmitCenter
            | RadialFill
            | RadialStartAngle
            | RadialClockwise
            | Interactive
            | StretchShrink
            | Id => 0,
        }
    }

    /// Returns `true` when this property is strictly allowed under `@mod override part`.
    #[must_use]
    pub const fn is_mod_allowed(self) -> bool {
        let caps = self.mod_caps();
        caps != 0 && (caps & !MOD_ALLOWED_CAPS) == 0
    }

    /// Returns `true` when hot-reloading edits to this property can update presentation in place
    /// without tearing down or rebuilding retained subtree structure.
    #[must_use]
    pub const fn is_presentation_only(self) -> bool {
        use BuiltinProp::*;
        matches!(
            self,
            W | H
                | Size
                | Min
                | Max
                | AspectRatio
                | Overflow
                | OverflowX
                | OverflowY
                | Overscroll
                | ScrollBounce
                | Direction
                | Wrap
                | MinLines
                | Dense
                | FitTolerance
                | Dir
                | ZIndex
                | Align
                | AlignX
                | AlignY
                | Distribute
                | CrossStretch
                | SelfAlign
                | SelfAlignX
                | SelfAlignY
                | SelfCrossAlign
                | Anchor
                | OffsetX
                | OffsetY
                | GridCol
                | GridRow
                | ColSpan
                | RowSpan
                | SplitScope
                | Pad
                | Padding
                | PadX
                | PadY
                | PadStart
                | PadEnd
                | PadTop
                | PadBottom
                | Margin
                | MarginX
                | MarginY
                | MarginStart
                | MarginEnd
                | MarginTop
                | MarginBottom
                | Inset
                | InsetStart
                | InsetEnd
                | InsetTop
                | InsetBottom
                | Gap
                | GapX
                | GapY
                | RowGap
                | ColumnGap
                | Bg
                | BgClip
                | BgImage
                | Outline
                | Opacity
                | PixelSnap
                | Tint
                | Visible
                | Border
                | BorderStart
                | BorderEnd
                | BorderTop
                | BorderBottom
                | BorderColor
                | BorderGradient
                | BorderStyle
                | BorderWidth
                | BorderXWidth
                | BorderYWidth
                | BorderStartWidth
                | BorderEndWidth
                | BorderLeftWidth
                | BorderRightWidth
                | BorderTopWidth
                | BorderBottomWidth
                | BorderStartColor
                | BorderEndColor
                | BorderLeftColor
                | BorderRightColor
                | BorderTopColor
                | BorderBottomColor
                | Radius
                | CornerSmoothing
                | RadiusTopStart
                | RadiusTopEnd
                | RadiusBottomStart
                | RadiusBottomEnd
                | BackdropBlur
                | FilterBlur
                | DropShadow
                | Mask
                | BackdropSaturation
                | BoxShadow
                | ClipPath
                | BlendMode
                | Isolation
                | ColorMatrix
                | Filter
                | Transform
                | X
                | Y
                | Rotate
                | Scale
                | ScaleX
                | ScaleY
                | Pivot
                | OriginX
                | OriginY
                | MirrorRtl
                | Color
                | FontFamily
                | FontSize
                | FontWeight
                | LineHeight
                | TextAlign
                | FontStyle
                | FontNumeric
                | LetterSpacing
                | Lang
                | OverflowWrap
                | TextStyle
                | MaxLines
                | Truncate
                | TextOutline
                | TextShadow
                | TextGradient
                | TypographyBoundary
                | VisibleRatio
                | VisibleChars
                | VisibleCharsMode
                | TextEffect
                | Cursor
                | HitSlop
                | TouchAction
                | Fit
                | Sampling
                | Fill
                | StrokeWidth
                | FillRule
                | StrokeLinecap
                | StrokeLinejoin
                | CaretColor
                | SelectionColor
                | PlaceholderColor
                | Cols
                | Rows
                | Len
                | Reverse
                | SafeArea
        )
    }
}

/// Closed set of zero-relayout animatable properties shared by `@transition`, `keyframes`,
/// `choreography`, and runtime motion playheads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AnimProp {
    /// Node opacity (`opacity`).
    Opacity,
    /// Background color (`bg`).
    Bg,
    /// Border stroke color (`border_color`).
    BorderColor,
    /// Texture tint color (`tint`).
    Tint,
    /// Outer/inset box shadows (`box_shadow`).
    BoxShadow,
    /// Text/icon foreground color (`color`).
    Color,
    /// Composite visual transform (`transform`).
    Transform,
    /// Visual X translation (`x`).
    X,
    /// Visual Y translation (`y`).
    Y,
    /// In-plane rotation (`rotate`).
    Rotate,
    /// Uniform visual scale (`scale`).
    Scale,
    /// Horizontal visual scale (`scale_x`).
    ScaleX,
    /// Vertical visual scale (`scale_y`).
    ScaleY,
    /// Transform pivot (`pivot`).
    Pivot,
    /// Horizontal transform origin (`origin_x`).
    OriginX,
    /// Vertical transform origin (`origin_y`).
    OriginY,
}

impl AnimProp {
    /// All supported animatable properties.
    pub const ALL: &'static [Self] = &[
        Self::Opacity,
        Self::Bg,
        Self::BorderColor,
        Self::Tint,
        Self::BoxShadow,
        Self::Color,
        Self::Transform,
        Self::X,
        Self::Y,
        Self::Rotate,
        Self::Scale,
        Self::ScaleX,
        Self::ScaleY,
        Self::Pivot,
        Self::OriginX,
        Self::OriginY,
    ];

    /// Canonical snake_case property name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Opacity => "opacity",
            Self::Bg => "bg",
            Self::BorderColor => "border_color",
            Self::Tint => "tint",
            Self::BoxShadow => "box_shadow",
            Self::Color => "color",
            Self::Transform => "transform",
            Self::X => "x",
            Self::Y => "y",
            Self::Rotate => "rotate",
            Self::Scale => "scale",
            Self::ScaleX => "scale_x",
            Self::ScaleY => "scale_y",
            Self::Pivot => "pivot",
            Self::OriginX => "origin_x",
            Self::OriginY => "origin_y",
        }
    }

    /// Leading-dot encoded key bytes used for `@transition(prop: .name)` and choreography tracks.
    #[must_use]
    pub const fn dot_key(self) -> &'static [u8] {
        match self {
            Self::Opacity => b".opacity",
            Self::Bg => b".bg",
            Self::BorderColor => b".border_color",
            Self::Tint => b".tint",
            Self::BoxShadow => b".box_shadow",
            Self::Color => b".color",
            Self::Transform => b".transform",
            Self::X => b".x",
            Self::Y => b".y",
            Self::Rotate => b".rotate",
            Self::Scale => b".scale",
            Self::ScaleX => b".scale_x",
            Self::ScaleY => b".scale_y",
            Self::Pivot => b".pivot",
            Self::OriginX => b".origin_x",
            Self::OriginY => b".origin_y",
        }
    }

    /// Resolves an authored property name to an [`AnimProp`].
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "opacity" => Some(Self::Opacity),
            "bg" => Some(Self::Bg),
            "border_color" => Some(Self::BorderColor),
            "tint" => Some(Self::Tint),
            "box_shadow" => Some(Self::BoxShadow),
            "color" => Some(Self::Color),
            "transform" => Some(Self::Transform),
            "x" => Some(Self::X),
            "y" => Some(Self::Y),
            "rotate" => Some(Self::Rotate),
            "scale" => Some(Self::Scale),
            "scale_x" => Some(Self::ScaleX),
            "scale_y" => Some(Self::ScaleY),
            "pivot" => Some(Self::Pivot),
            "origin_x" => Some(Self::OriginX),
            "origin_y" => Some(Self::OriginY),
            _ => None,
        }
    }

    /// Resolves a `blake3_64(".<prop>")` hash from binary motion tracks.
    #[must_use]
    pub fn from_dot_hash(hash: u64) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|prop| blake3_64(prop.dot_key()) == hash)
    }

    /// Required style capability bit for animating this property in a skin or `@mod`.
    #[must_use]
    pub const fn mod_cap(self) -> u8 {
        match self {
            Self::Opacity | Self::Bg | Self::BorderColor | Self::Tint => CAP_PAINT,
            Self::BoxShadow => CAP_COMPOSITE,
            Self::Color => CAP_TYPOGRAPHY,
            Self::Transform
            | Self::X
            | Self::Y
            | Self::Rotate
            | Self::Scale
            | Self::ScaleX
            | Self::ScaleY
            | Self::Pivot
            | Self::OriginX
            | Self::OriginY => CAP_TRANSFORM,
        }
    }
}

macro_rules! define_keyword_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $($(#[$vmeta:meta])* $variant:ident => $str:literal),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name {
            $($(#[$vmeta])* $variant,)+
        }

        impl $name {
            /// All variants in canonical declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)+];

            /// All authored keyword names in canonical declaration order.
            pub const NAMES: &'static [&'static str] = &[$($str,)+];

            /// Canonical authored keyword name without the leading dot.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $str,)+
                }
            }

            /// Parses an authored keyword name (without leading dot).
            #[must_use]
            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    $($str => Some(Self::$variant),)+
                    _ => None,
                }
            }

            /// Resolves a `blake3_64` keyword hash emitted into `.fretb` expressions.
            #[must_use]
            pub fn from_hash(hash: u64) -> Option<Self> {
                Self::ALL
                    .iter()
                    .copied()
                    .find(|variant| blake3_64(variant.as_str().as_bytes()) == hash)
            }
        }
    };
}

define_keyword_enum! {
    /// Closed keyword domain for `display`.
    pub enum DisplayKeyword {
        /// Participate in layout using the tag's inherent topology.
        Auto => "auto",
        /// Remove from layout and paint.
        None => "none",
        /// Promote children into parent layout (compile-time constant only).
        Contents => "contents",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `bg_clip`.
    pub enum BgClipKeyword {
        /// Paint fill to the outer border box.
        BorderBox => "border_box",
        /// Clip fill inside the padding box.
        PaddingBox => "padding_box",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `border_style`.
    pub enum BorderStyleKeyword {
        /// Continuous solid stroke.
        Solid => "solid",
        /// Dashed stroke.
        Dashed => "dashed",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `direction`.
    pub enum DirectionKeyword {
        /// Inherit from parent.
        Inherit => "inherit",
        /// Left-to-right inline direction.
        Ltr => "ltr",
        /// Right-to-left inline direction.
        Rtl => "rtl",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `overflow`, `overflow_x`, and `overflow_y`.
    pub enum OverflowKeyword {
        /// Allow content to paint outside bounds.
        Visible => "visible",
        /// Clip overflowing content without scrolling.
        Clip => "clip",
        /// Scroll overflowing content and reserve scroll behavior.
        Scroll => "scroll",
        /// Scroll only when content overflows.
        Auto => "auto",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `overscroll`.
    pub enum OverscrollKeyword {
        /// Contain scroll chaining inside this scroll container.
        Contain => "contain",
        /// Propagate remaining scroll delta to ancestor scroll containers.
        Propagate => "propagate",
    }
}

define_keyword_enum! {
    /// Orientation of masonry tracks.
    pub enum GridLanesDirKeyword {
        /// Choose the axis from the template.
        Normal => "normal",
        /// Stack horizontally.
        Row => "row",
        /// Stack vertically.
        Col => "col",
        /// Alias for col.
        Column => "column",
    }
}

define_keyword_enum! {
    /// Line breaking on flex containers.
    pub enum FlexWrapKeyword {
        /// Lay out a single line.
        NoWrap => "nowrap",
        /// Wrap greedily.
        Wrap => "wrap",
        /// Wrap greedily in reverse order.
        WrapReverse => "wrap_reverse",
        /// Balance line lengths.
        Balance => "balance",
        /// Balance in reverse cross-axis order.
        BalanceReverse => "balance_reverse",
    }
}

define_keyword_enum! {
    /// Responsive track repetition modes.
    pub enum AutoRepeatKeyword {
        /// Retain empty tracks.
        AutoFill => "auto_fill",
        /// Collapse empty tracks.
        AutoFit => "auto_fit",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `flow(dir: ...)`.
    pub enum FlowDirKeyword {
        /// Horizontal row flow.
        Row => "row",
        /// Vertical column flow.
        Col => "col",
        /// Vertical column flow alias.
        Column => "column",
        /// Horizontal axis alias.
        X => "x",
        /// Vertical axis alias.
        Y => "y",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `scroll_view(axis: ...)` and `flow(axis: ...)`.
    pub enum ScrollAxisKeyword {
        /// Horizontal axis.
        X => "x",
        /// Vertical axis.
        Y => "y",
        /// Both horizontal and vertical axes.
        Both => "both",
        /// Horizontal row axis alias.
        Row => "row",
        /// Vertical column axis alias.
        Col => "col",
        /// Vertical column axis full alias.
        Column => "column",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `align`.
    pub enum AlignItemsKeyword {
        /// Align to cross start.
        Start => "start",
        /// Align to cross end.
        End => "end",
        /// Center on cross axis.
        Center => "center",
        /// Stretch across cross axis.
        Stretch => "stretch",
        /// Align text baselines.
        Baseline => "baseline",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `distribute`.
    pub enum DistributeKeyword {
        /// Pack toward main start.
        Start => "start",
        /// Pack toward main end.
        End => "end",
        /// Center along main axis.
        Center => "center",
        /// Equal space between items.
        SpaceBetween => "space_between",
        /// Equal space around items.
        SpaceAround => "space_around",
        /// Equal space between and around items.
        SpaceEvenly => "space_evenly",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `align_x` and `align_y`.
    pub enum AlignAxisKeyword {
        /// Align to start.
        Start => "start",
        /// Align to end.
        End => "end",
        /// Center on axis.
        Center => "center",
        /// Stretch across axis.
        Stretch => "stretch",
        /// Align baselines.
        Baseline => "baseline",
        /// Space between children.
        SpaceBetween => "space_between",
        /// Space around children.
        SpaceAround => "space_around",
        /// Space evenly across axis.
        SpaceEvenly => "space_evenly",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `self_align`, `self_align_x`, `self_align_y`, and `self_cross_align`.
    pub enum SelfAlignKeyword {
        /// Use parent's default alignment.
        Auto => "auto",
        /// Align self to start.
        Start => "start",
        /// Align self to end.
        End => "end",
        /// Center self.
        Center => "center",
        /// Stretch self.
        Stretch => "stretch",
        /// Align self baseline.
        Baseline => "baseline",
    }
}

define_keyword_enum! {
    /// Closed 18-variant keyword domain for `anchor` inside `stack` / `frame`.
    pub enum AnchorKeyword {
        /// Top inline-start corner.
        TopStart => "top_start",
        /// Top center edge.
        Top => "top",
        /// Top center alias.
        TopCenter => "top_center",
        /// Top inline-end corner.
        TopEnd => "top_end",
        /// Vertically centered inline-start edge.
        Start => "start",
        /// Centered on both axes.
        Center => "center",
        /// Vertically centered inline-end edge.
        End => "end",
        /// Bottom inline-start corner.
        BottomStart => "bottom_start",
        /// Bottom center edge.
        Bottom => "bottom",
        /// Bottom center alias.
        BottomCenter => "bottom_center",
        /// Bottom inline-end corner.
        BottomEnd => "bottom_end",
        /// Stretch to fill both axes.
        Fill => "fill",
        /// Physical top-left corner.
        TopLeft => "top_left",
        /// Physical top-right corner.
        TopRight => "top_right",
        /// Physical bottom-left corner.
        BottomLeft => "bottom_left",
        /// Physical bottom-right corner.
        BottomRight => "bottom_right",
        /// Physical vertically centered left edge.
        Left => "left",
        /// Physical vertically centered right edge.
        Right => "right",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `blend_mode`.
    pub enum BlendModeKeyword {
        /// Standard source-over compositing.
        SrcOver => "src_over",
        /// Multiply blend mode.
        Multiply => "multiply",
        /// Screen blend mode.
        Screen => "screen",
        /// Additive blend mode.
        Additive => "additive",
        /// Darken blend mode.
        Darken => "darken",
        /// Lighten blend mode.
        Lighten => "lighten",
        /// Subtract blend mode.
        Subtract => "subtract",
        /// Destination-in alpha masking.
        DstIn => "dst_in",
        /// Destination-out alpha masking.
        DstOut => "dst_out",
        /// Source-in alpha compositing.
        SrcIn => "src_in",
        /// Absolute difference of overlapping straight colors.
        Difference => "difference",
        /// Exclusion contrast compositing.
        Exclusion => "exclusion",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for declarative subtree masks.
    pub enum MaskKeyword {
        /// Leave the authored blend mode unchanged.
        None => "none",
        /// Keep the destination within the subtree alpha.
        Clip => "clip",
        /// Remove the destination within the subtree alpha.
        Invert => "invert",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `isolation`.
    pub enum IsolationKeyword {
        /// Automatically isolate only when required.
        Auto => "auto",
        /// Always create an isolated compositing group.
        Isolate => "isolate",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `text_align`.
    pub enum TextAlignKeyword {
        /// Inline start.
        Start => "start",
        /// Inline end.
        End => "end",
        /// Physical left.
        Left => "left",
        /// Physical right.
        Right => "right",
        /// Centered.
        Center => "center",
        /// Justified.
        Justify => "justify",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `font_style`.
    pub enum FontStyleKeyword {
        /// Upright roman style.
        Normal => "normal",
        /// Italic slant style.
        Italic => "italic",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `font_numeric`.
    pub enum FontNumericKeyword {
        /// Proportional numeric glyph widths.
        Proportional => "proportional",
        /// Equal-width tabular numerals.
        Tabular => "tabular",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `overflow_wrap`.
    pub enum OverflowWrapKeyword {
        /// Break only at normal line-break opportunities.
        Normal => "normal",
        /// Break within words to avoid overflow.
        Anywhere => "anywhere",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `typography_boundary`.
    pub enum TypographyBoundaryKeyword {
        /// Inherit typography from ancestors.
        Inherit => "inherit",
        /// Reset typography inheritance at this subtree.
        Reset => "reset",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `visible_chars_mode`.
    pub enum VisibleCharsModeKeyword {
        /// Reveal characters after shaping full text layout.
        AfterShaping => "after_shaping",
        /// Slice characters before shaping.
        BeforeShaping => "before_shaping",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `hit`.
    pub enum HitKeyword {
        /// Default hit behavior based on paint/interactivity.
        Auto => "auto",
        /// Block pointer hits on this node.
        Opaque => "opaque",
        /// Force pointer hit participation even when transparent.
        Force => "force",
        /// Ignore self hits while testing children.
        Passthrough => "passthrough",
        /// Ignore self and subtree pointer hits.
        None => "none",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `focusable` and `focus_mode`.
    pub enum FocusModeKeyword {
        /// Not focusable.
        None => "none",
        /// Focusable via pointer click or programmatic focus.
        Click => "click",
        /// Focusable via keyboard tab traversal, click, and accessibility.
        All => "all",
        /// Focusable via accessibility / programmatic focus only.
        Accessibility => "accessibility",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `fit`.
    pub enum FitKeyword {
        /// Fit entirely inside destination preserving aspect ratio.
        Contain => "contain",
        /// Cover destination preserving aspect ratio.
        Cover => "cover",
        /// Stretch to destination.
        Fill => "fill",
        /// Stretch alias.
        Stretch => "stretch",
        /// Center at natural size unless larger than destination, in which case contain.
        ScaleDown => "scale_down",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `pixel_snap`.
    pub enum PixelSnapKeyword {
        /// Snap resting edges to physical pixels, switching to subpixel during transforms.
        Auto => "auto",
        /// Preserve fractional edges throughout the subtree.
        None => "none",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `sampling`.
    pub enum SamplingKeyword {
        /// Bilinear / linear texture filtering.
        Linear => "linear",
        /// Nearest-neighbor pixel-art texture filtering.
        Nearest => "nearest",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `nine_slice_x` and `nine_slice_y`.
    pub enum NineSliceAxisKeyword {
        /// Stretch middle slice.
        Stretch => "stretch",
        /// Tile middle slice at natural scale.
        Tile => "tile",
        /// Tile middle slice rounded to whole repetitions.
        TileFit => "tile_fit",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `a11y`.
    pub enum A11yModeKeyword {
        /// Exclude from accessibility tree as decorative.
        Decorative => "decorative",
        /// Default semantic participation.
        Auto => "auto",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `a11y_live` and `aria_live`.
    pub enum LiveRegionKeyword {
        /// Not a live region.
        Off => "off",
        /// Announce updates politely.
        Polite => "polite",
        /// Announce updates assertively.
        Assertive => "assertive",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `drag_effect`.
    pub enum DragEffectKeyword {
        /// Move dragged item.
        Move => "move",
        /// Copy dragged item.
        Copy => "copy",
        /// Link dragged item.
        Link => "link",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `drop_zones`.
    pub enum DropZonesKeyword {
        /// Single inside drop target.
        Inside => "inside",
        /// Left/right horizontal insertion zones.
        Horizontal => "horizontal",
        /// Top/bottom vertical insertion zones.
        Vertical => "vertical",
        /// Vertical split zones.
        VerticalSplit => "vertical_split",
        /// Vertical inset zones.
        VerticalInset => "vertical_inset",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `touch_action`.
    pub enum TouchActionKeyword {
        /// Default touch handling.
        Auto => "auto",
        /// Disable browser/OS default touch gestures.
        None => "none",
        /// Permit horizontal panning.
        PanX => "pan_x",
        /// Permit vertical panning.
        PanY => "pan_y",
        /// Permit panning and pinch-zoom without double-tap zoom.
        Manipulation => "manipulation",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `layer`.
    pub enum LayerKeyword {
        /// Persistent overlay layer.
        Persistent => "persistent",
        /// Modal layer with backdrop scrim.
        Modal => "modal",
        /// Popover floating layer.
        Popover => "popover",
        /// Tooltip floating layer.
        Tooltip => "tooltip",
        /// Hover-card floating layer.
        HoverCard => "hover_card",
        /// Menu floating layer.
        Menu => "menu",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `hud_layer(safe_area: ...)`.
    pub enum SafeAreaKeyword {
        /// Title-safe inset (~10%).
        Title => "title",
        /// Action-safe inset (~5%).
        Action => "action",
        /// No safe-area inset.
        None => "none",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `fill_rule`.
    pub enum FillRuleKeyword {
        /// Even-odd winding rule.
        EvenOdd => "evenodd",
        /// Non-zero winding rule.
        NonZero => "nonzero",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `stroke_linecap`.
    pub enum StrokeLineCapKeyword {
        /// Flat butt cap.
        Butt => "butt",
        /// Semicircular round cap.
        Round => "round",
        /// Projecting square cap.
        Square => "square",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `stroke_linejoin`.
    pub enum StrokeLineJoinKeyword {
        /// Sharp miter join.
        Miter => "miter",
        /// Rounded join.
        Round => "round",
        /// Beveled join.
        Bevel => "bevel",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `truncate`.
    pub enum TruncateKeyword {
        /// Truncate overflowing text with an ellipsis.
        Ellipsis => "ellipsis",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `@container(axis: ...)`.
    pub enum ContainerAxisKeyword {
        /// Measure inline extent.
        Inline => "inline",
        /// Measure block extent.
        Block => "block",
        /// Measure both inline and block extents (spec canonical name).
        Size => "size",
        /// Measure both inline and block extents (alias).
        Both => "both",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `@shortcut(route: ...)`.
    pub enum ShortcutRouteKeyword {
        /// Dispatch only within focused subtree.
        Focused => "focused",
        /// Dispatch within enclosing focus/portal scope.
        Scope => "scope",
        /// Dispatch across the whole window/surface.
        Window => "window",
        /// Dispatch globally.
        Global => "global",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `@portal_host(space: ...)`.
    pub enum PortalSpaceKeyword {
        /// Surface-local coordinates.
        Surface => "surface",
        /// Portal-host local coordinates.
        Local => "local",
        /// Inherit enclosing transform space.
        Transformed => "transformed",
        /// World/root coordinates.
        World => "world",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `@portal_host(clip: ...)`.
    pub enum PortalClipKeyword {
        /// Clip to viewport.
        Viewport => "viewport",
        /// Clip to host panel bounds.
        Host => "host",
        /// Clip to host panel bounds alias.
        Panel => "panel",
        /// No additional portal clip.
        None => "none",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `@portal_host(modal: ...)`.
    pub enum PortalModalKeyword {
        /// Scrim covers entire viewport.
        Viewport => "viewport",
        /// Scrim covers host container extent.
        Host => "host",
        /// Scrim covers local extent alias.
        Local => "local",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `@anchor_to(placement: ...)`.
    pub enum AnchorPlacementKeyword {
        /// Above anchor, centered.
        Top => "top",
        /// Above anchor, aligned to start.
        TopStart => "top_start",
        /// Above anchor, aligned to end.
        TopEnd => "top_end",
        /// Below anchor, centered.
        Bottom => "bottom",
        /// Below anchor, aligned to start.
        BottomStart => "bottom_start",
        /// Below anchor, aligned to end.
        BottomEnd => "bottom_end",
        /// Left of anchor, centered.
        Left => "left",
        /// Left of anchor, aligned to start.
        LeftStart => "left_start",
        /// Left of anchor, aligned to end.
        LeftEnd => "left_end",
        /// Right of anchor, centered.
        Right => "right",
        /// Right of anchor, aligned to start.
        RightStart => "right_start",
        /// Right of anchor, aligned to end.
        RightEnd => "right_end",
        /// Inline start of anchor, centered.
        Start => "start",
        /// Inline start of anchor, top-aligned.
        StartTop => "start_top",
        /// Inline start of anchor, bottom-aligned.
        StartBottom => "start_bottom",
        /// Inline end of anchor, centered.
        End => "end",
        /// Inline end of anchor, top-aligned.
        EndTop => "end_top",
        /// Inline end of anchor, bottom-aligned.
        EndBottom => "end_bottom",
        /// Centered over anchor.
        Center => "center",
    }
}

impl AnchorPlacementKeyword {
    /// Controller placements have an attachment side. Only `@anchor_to` supports center.
    pub const SIDED_NAMES: &'static [&'static str] = Self::NAMES.split_at(Self::Center as usize).0;
}

/// Canonical controller keyword domains, also used by Base's static descriptors.
pub mod controller_keywords {
    use super::AnchorPlacementKeyword;

    /// Allowed values of `orientation`.
    pub const ORIENTATION: &[&str] = &["horizontal", "vertical"];
    /// Allowed values of `value_unit`.
    pub const VALUE_UNIT: &[&str] = &["ratio", "pixels"];
    /// Allowed values of `collision`.
    pub const COLLISION: &[&str] = &["none", "push", "swap"];
    /// Allowed values of `activation`.
    pub const ACTIVATION: &[&str] = &["automatic", "manual"];
    /// Allowed values of `visibility`.
    pub const VISIBILITY: &[&str] = &["always", "hover", "scrolling"];
    /// Allowed values of `pattern`.
    pub const PATTERN: &[&str] = &["numeric", "alphanumeric", "any"];
    /// Allowed values of `selection_fallback`.
    pub const SELECTION_FALLBACK: &[&str] = &["adjacent", "recent"];
    /// Allowed values of `keep_lifecycle`.
    pub const KEEP_LIFECYCLE: &[&str] = &["keep", "release", "destroy"];
    /// Allowed values of `indicator_space`.
    pub const INDICATOR_SPACE: &[&str] = &["layout", "transformed"];
    /// Allowed values of `cue_haptic`.
    pub const CUE_HAPTIC: &[&str] = &[
        "none",
        "light",
        "medium",
        "heavy",
        "selection",
        "success",
        "warning",
        "error",
    ];
    /// Allowed values of `side`.
    pub const SIDE: &[&str] = &["top", "right", "bottom", "left", "start", "end"];
    /// Allowed values of `align`.
    pub const ALIGN: &[&str] = &["start", "center", "end"];
    /// Allowed values of `placement`.
    pub const PLACEMENT: &[&str] = AnchorPlacementKeyword::SIDED_NAMES;
    /// Allowed values of `swipe_direction`.
    pub const SWIPE_DIRECTION: &[&str] = &["left", "right", "up", "down"];
    /// Allowed values of `selection_mode`.
    pub const SELECTION_MODE: &[&str] = &["single", "multiple"];
    /// Allowed values of `collision_detection`.
    pub const COLLISION_DETECTION: &[&str] =
        &["closest_center", "closest_corners", "pointer_within"];
    /// Allowed values of `displacement`.
    pub const SORTABLE_DISPLACEMENT: &[&str] = &["transform", "indicator", "none"];
}

/// Closed dot-enum domains for built-in headless controller keyword properties.
pub const CONTROLLER_KEYWORDS: &[(&str, &[&str])] = &[
    ("orientation", controller_keywords::ORIENTATION),
    ("value_unit", controller_keywords::VALUE_UNIT),
    ("collision", controller_keywords::COLLISION),
    ("activation", controller_keywords::ACTIVATION),
    ("visibility", controller_keywords::VISIBILITY),
    ("pattern", controller_keywords::PATTERN),
    (
        "selection_fallback",
        controller_keywords::SELECTION_FALLBACK,
    ),
    ("keep_lifecycle", controller_keywords::KEEP_LIFECYCLE),
    ("indicator_space", controller_keywords::INDICATOR_SPACE),
    ("cue_haptic", controller_keywords::CUE_HAPTIC),
    ("side", controller_keywords::SIDE),
    ("align", controller_keywords::ALIGN),
    ("placement", controller_keywords::PLACEMENT),
    ("swipe_direction", controller_keywords::SWIPE_DIRECTION),
    ("selection_mode", controller_keywords::SELECTION_MODE),
    (
        "collision_detection",
        controller_keywords::COLLISION_DETECTION,
    ),
    ("displacement", controller_keywords::SORTABLE_DISPLACEMENT),
];

/// Source variant order for the nullable host color scheme.
pub const COLOR_SCHEME_CASES: [&str; 2] = ["light", "dark"];

/// Named, unit-only enums available to every module. Order defines the variant indices.
pub const PRELUDE_ENUMS: &[(&str, &[&str])] = &[
    ("AnchorSide", controller_keywords::SIDE),
    ("AnchorAlign", controller_keywords::ALIGN),
    ("Placement", controller_keywords::PLACEMENT),
    ("Orientation", controller_keywords::ORIENTATION),
    ("ColorScheme", &COLOR_SCHEME_CASES),
];

define_keyword_enum! {
    /// Closed keyword domain for `@anchor_to(collision: ...)`.
    pub enum AnchorCollisionKeyword {
        /// No collision adjustment.
        None => "none",
        /// Flip to opposite side when overflowing.
        Flip => "flip",
        /// Shift along cross axis to stay inside viewport.
        Shift => "shift",
        /// Flip first, then shift.
        FlipShift => "flip_shift",
        /// Clamp inside viewport bounds.
        Clamp => "clamp",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `@anchor_to(behind: ...)`.
    pub enum AnchorBehindKeyword {
        /// Hide when 3D anchor is behind camera.
        Hide => "hide",
        /// Clamp indicator to viewport edge.
        Clamp => "clamp",
        /// Keep visible.
        Show => "show",
    }
}

define_keyword_enum! {
    /// Sizing flags for `@anchor_to(size: ...)`.
    pub enum AnchorSizeKeyword {
        /// Measure without anchor width or available-space constraints.
        Intrinsic => "intrinsic",
        /// Measure at the anchor width.
        MatchAnchorWidth => "match_anchor_width",
        /// Measure at least as wide as the anchor when space permits.
        MinAnchorWidth => "min_anchor_width",
        /// Fit the available space along the attachment side.
        FitMain => "fit_main",
        /// Fit the available space across the attachment side.
        FitCross => "fit_cross",
        /// Fit the available space on both axes.
        FitAvailable => "fit_available",
    }
}

impl AnchorSizeKeyword {
    /// Bits carried in the typed ROM `@anchor_to:size` property.
    pub const fn flags(self) -> u64 {
        match self {
            Self::Intrinsic => 0,
            Self::MatchAnchorWidth => 1,
            Self::MinAnchorWidth => 2,
            Self::FitMain => 4,
            Self::FitCross => 8,
            Self::FitAvailable => 12,
        }
    }

    /// Adds a distinct, compatible flag to an anchor sizing list.
    pub const fn combine(self, flags: u64) -> Option<u64> {
        let flag = self.flags();
        let combined = flags | flag;
        if flag == 0 || flags & flag != 0 || combined & 3 == 3 {
            None
        } else {
            Some(combined)
        }
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `@anchor_to(fallback: ...)`.
    pub enum AnchorFallbackKeyword {
        /// Retain the preferred side.
        None => "none",
        /// Try only the opposite side.
        Flip => "flip",
        /// Try the opposite side and then the remaining placements.
        BestFit => "best_fit",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `@anchor_to(hide_when_clipped: ...)`.
    pub enum AnchorVisibilityKeyword {
        /// Continue placing the popup.
        Keep => "keep",
        /// Include reference visibility in the placement result.
        Report => "report",
        /// Pause presentation while keeping the opening.
        Suspend => "suspend",
        /// Retire the opening when the anchor disappears behind a clip.
        Retire => "retire",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `@anchor_to(offscreen: ...)`.
    pub enum AnchorOffscreenKeyword {
        /// Hide when anchor projects offscreen.
        Hide => "hide",
        /// Clamp to viewport edge.
        Clamp => "clamp",
        /// Keep projected position.
        Keep => "keep",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `@focus(scope: ...)`.
    pub enum FocusScopeKeyword {
        /// Ordinary non-trapping focus scope.
        Local => "local",
        /// Trap keyboard focus inside scope.
        Trap => "trap",
        /// Restore focus on exit without trapping.
        Restore => "restore",
        /// Inherit enclosing scope.
        Inherit => "inherit",
        /// No dedicated focus scope.
        None => "none",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `@focus(unavailable: ...)`.
    pub enum FocusUnavailableKeyword {
        /// Skip unavailable focus targets.
        Skip => "skip",
        /// Fall back to nearest available sibling/ancestor.
        Fallback => "fallback",
        /// Clear focus.
        Clear => "clear",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `@animation(phase: ...)`.
    pub enum AnimPhaseKeyword {
        /// Continuous / state-driven animation.
        Active => "active",
        /// Entrance animation on mount.
        Enter => "enter",
        /// Exit animation before unmount.
        Exit => "exit",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `@animation(fill: ...)`.
    pub enum AnimFillKeyword {
        /// No fill outside active interval.
        None => "none",
        /// Retain final keyframe after completion.
        Forwards => "forwards",
        /// Apply initial keyframe during delay.
        Backwards => "backwards",
        /// Apply both backwards and forwards fill.
        Both => "both",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `@animation(direction: ...)`.
    pub enum AnimDirectionKeyword {
        /// Play each iteration forwards.
        Normal => "normal",
        /// Play each iteration backwards.
        Reverse => "reverse",
        /// Alternate forwards and backwards, starting forwards.
        Alternate => "alternate",
        /// Alternate backwards and forwards, starting backwards.
        AlternateReverse => "alternate_reverse",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `@animation(reduced_motion: ...)` and choreography tracks.
    pub enum AnimReducedMotionKeyword {
        /// Fast-forward animation to final settled values under reduced motion.
        Reduce => "reduce",
        /// Preserve animation even under reduced motion (first-party only).
        Keep => "keep",
    }
}

/// Canonical source identities shared by the compiler and authoring tools.
#[derive(Debug)]
pub struct AuthoringSchema;

macro_rules! props {
    ($($prop:ident),* $(,)?) => { &[$(BuiltinProp::$prop.as_str()),*] };
}

const SPRITE_PROPERTIES: &[&str] = props![
    Texture,
    Uv,
    Fit,
    FallbackTexture,
    FallbackColor,
    NineSlice,
    InsetScale,
    NineSliceX,
    NineSliceY,
    OmitCenter,
    RadialFill,
    RadialStartAngle,
    RadialClockwise,
    Sampling,
];

impl AuthoringSchema {
    /// Properties shared by native nodes.
    pub const COMMON_PROPERTIES: &'static [&'static str] = BuiltinProp::COMMON_NAMES;

    /// Element-local properties, indexed by canonical native element spelling.
    pub const ELEMENT_PROPERTIES: &'static [(&'static str, &'static [&'static str])] = &[
        ("box", &[]),
        ("row", props![MinLines]),
        ("col", props![MinLines]),
        ("flow", props![Dir, Axis, Reverse, MinLines]),
        ("grid", props![Cols, Rows]),
        ("grid_lanes", props![Cols, Rows, Dir, Dense, FitTolerance]),
        ("stack", &[]),
        ("frame", &[]),
        ("divider", &[]),
        ("hud_layer", props![SafeArea]),
        ("scroll_view", props![Axis, EnsureVisibleKey, Cols, Rows]),
        ("spacer", props![Len]),
        ("text", props![Text, Value, Content, Selectable]),
        (
            "rich_text",
            props![RichText, Rich, Text, Value, Content, Selectable],
        ),
        ("image", props![Src, Image, Fit, Sampling]),
        (
            "icon",
            props![
                Icon,
                Path,
                ViewBox,
                Fill,
                StrokeWidth,
                FillRule,
                StrokeLinecap,
                StrokeLinejoin,
                Fit,
                Sampling
            ],
        ),
        ("sprite", SPRITE_PROPERTIES),
        ("nine_slice", SPRITE_PROPERTIES),
        (
            "viewport",
            props![
                Texture,
                Uv,
                Interactive,
                StretchShrink,
                Fit,
                FallbackTexture,
                FallbackColor,
                Sampling
            ],
        ),
        ("render_slot", props![Id]),
        ("host_slot", props![Key]),
    ];

    /// Additional built-in property identities admitted in styles.
    pub const STYLE_PROPERTIES: &'static [&'static str] = props![
        Fit,
        Sampling,
        Fill,
        FillRule,
        StrokeWidth,
        StrokeLinecap,
        StrokeLinejoin,
        CaretColor,
        SelectionColor,
        PlaceholderColor,
        Cols,
        Rows,
        MinLines,
        Dense,
        FitTolerance,
    ];

    /// Looks up an element by canonical spelling, including elements with no local properties.
    pub fn element_properties(tag: &str) -> Option<&'static [&'static str]> {
        Self::ELEMENT_PROPERTIES
            .iter()
            .find_map(|&(name, properties)| (name == tag).then_some(properties))
    }

    /// Whether a native element provides layout to children.
    pub fn is_layout_container(tag: &str) -> bool {
        matches!(
            tag,
            "box"
                | "row"
                | "col"
                | "flow"
                | "grid"
                | "grid_lanes"
                | "stack"
                | "frame"
                | "hud_layer"
                | "scroll_view"
        )
    }

    /// Built-in directive signatures and attachment sites.
    pub const DIRECTIVE_SCHEMAS: &'static [DirectiveSchema] = DIRECTIVE_SCHEMAS;

    /// Looks up a directive without its leading `@`.
    pub fn directive(name: &str) -> Option<&'static DirectiveSchema> {
        Self::DIRECTIVE_SCHEMAS
            .iter()
            .find(|directive| directive.name == name)
    }

    /// Built-in query fields in their ABI slot order within each namespace.
    pub const QUERY_FIELDS: &'static [QueryField] = QUERY_FIELDS;

    /// Looks up a field within a built-in query namespace.
    pub fn query_field(root: QueryRoot, name: &str) -> Option<&'static QueryField> {
        Self::QUERY_FIELDS
            .iter()
            .find(|field| field.root == root && field.name == name)
    }

    /// CSS spellings and their Fret migration guidance.
    pub const CSS_MIGRATION_HINTS: &'static [(&'static str, &'static str)] = &[
        ("width", "use `w` for the inline size"),
        ("height", "use `h` for the block size"),
        ("min_w", "use `w: clamp(min, preferred, max)` instead"),
        ("max_w", "use `w: clamp(min, preferred, max)` instead"),
        ("min_width", "use `w: clamp(min, preferred, max)` instead"),
        ("max_width", "use `w: clamp(min, preferred, max)` instead"),
        ("min_h", "use `h: clamp(min, preferred, max)` instead"),
        ("max_h", "use `h: clamp(min, preferred, max)` instead"),
        ("min_height", "use `h: clamp(min, preferred, max)` instead"),
        ("max_height", "use `h: clamp(min, preferred, max)` instead"),
        (
            "background",
            "use `bg` for a color or gradient, or `bg_image` for an image",
        ),
        ("background_color", "use `bg` for the surface color"),
        (
            "flex_direction",
            "choose `row` or `col`, or set `dir` on `flow`",
        ),
        ("masonry", "use `grid_lanes(cols: ..., gap: ...)`"),
        (
            "grid_lanes_direction",
            "use `grid_lanes(dir: .row)` or `grid_lanes(dir: .column)`",
        ),
        ("flex_wrap", "use `wrap: true` on `row`, `col`, or `flow`"),
        (
            "flex_grow",
            "use a fractional size such as `w: 1fr` or `h: 1fr` on the main axis",
        ),
        (
            "flex_shrink",
            "use a bounded `Size` on the main axis, such as `clamp(0dp, .fit, 1fr)`",
        ),
        (
            "flex_basis",
            "use `w` or `h` to size the child along the main axis",
        ),
        ("grid_template_columns", "use `cols` on `grid`"),
        ("grid_template_rows", "use `rows` on `grid`"),
        (
            "grid_column",
            "use `grid_col` and `col_span` on a grid child",
        ),
        ("padding_left", "use `pad_start` for the logical start edge"),
        ("padding_right", "use `pad_end` for the logical end edge"),
        ("padding_top", "use `pad_top` for the top edge"),
        ("padding_bottom", "use `pad_bottom` for the bottom edge"),
        ("align_items", "use `align_x` or `align_y` on the container"),
        (
            "justify_content",
            "use `align_x` or `align_y` along the main axis, or `distribute` on `flow`",
        ),
        (
            "align_self",
            "use `self_align_x`, `self_align_y`, or `self_cross_align` as appropriate for the parent",
        ),
        ("container.width", "replace with `container.w`"),
        ("container.height", "replace with `container.h`"),
    ];

    /// Looks up guidance for a CSS property spelling with underscores or hyphens.
    pub fn css_migration_hint(name: &str) -> Option<&'static str> {
        Self::CSS_MIGRATION_HINTS.iter().find_map(|&(css, hint)| {
            name.bytes()
                .map(|byte| if byte == b'-' { b'_' } else { byte })
                .eq(css.bytes())
                .then_some(hint)
        })
    }
}

/// Legal source attachment described by a built-in directive signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectiveTarget {
    /// Retained node.
    Node,
    /// Retained layout container.
    Container,
    /// Node on which `@portal` is also attached.
    PortalNode,
    /// Behavioral decorator.
    Decorator,
    /// Node, skin, node `when`, or Mod styling, subject to capability rules.
    Style,
    /// Source of a virtual `for`.
    VirtualSource,
    /// Eager inner `for`.
    EagerFor,
    /// Keymap body.
    Keymap,
    /// Contract declaration or exported part.
    Declaration,
    /// Catalog preview entry document.
    Preview,
}

impl DirectiveTarget {
    /// Human-readable attachment requirement.
    pub const fn description(self) -> &'static str {
        match self {
            Self::Node => "Retained node",
            Self::Container => "Retained layout container",
            Self::PortalNode => "Node carrying `@portal`",
            Self::Decorator => "Behavioral decorator node",
            Self::Style => "Node, skin, node `when`, or Mod styling",
            Self::VirtualSource => "Virtual `for` source",
            Self::EagerFor => "Eager inner `for`",
            Self::Keymap => "Keymap body",
            Self::Declaration => "Contract declaration or part",
            Self::Preview => "Catalog preview entry document",
        }
    }
}

/// One argument in a built-in directive signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectiveArgument {
    /// Named argument key or the documentation name of a positional argument.
    pub name: &'static str,
    /// Authored type or expression category.
    pub kind: &'static str,
    /// Whether the argument is positional.
    pub positional: bool,
    /// Whether the argument is required.
    pub required: bool,
    /// Admitted dot-enum spellings without the leading dot.
    pub keywords: &'static [&'static str],
    /// Additional accepted spellings retained by the compiler.
    pub aliases: &'static [&'static str],
    /// Whether this keyword domain can also be used in a list.
    pub keyword_list: bool,
    /// Example for a domain whose values are not closed by the language.
    pub example: Option<&'static str>,
}

impl DirectiveArgument {
    const fn named(name: &'static str, kind: &'static str) -> Self {
        Self {
            name,
            kind,
            positional: false,
            required: false,
            keywords: &[],
            aliases: &[],
            keyword_list: false,
            example: None,
        }
    }

    const fn required(self) -> Self {
        Self {
            required: true,
            ..self
        }
    }

    const fn positional(name: &'static str, kind: &'static str) -> Self {
        Self {
            positional: true,
            ..Self::named(name, kind).required()
        }
    }

    const fn keywords(self, keywords: &'static [&'static str]) -> Self {
        Self { keywords, ..self }
    }

    const fn aliases(self, aliases: &'static [&'static str]) -> Self {
        Self { aliases, ..self }
    }
}

/// A built-in directive and its language-defined attachment and argument contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectiveSchema {
    /// Directive name without `@`.
    pub name: &'static str,
    /// Legal attachment target.
    pub target: DirectiveTarget,
    /// Positional and named parameters in signature order.
    pub arguments: &'static [DirectiveArgument],
    /// Summary of the directive and any scope restrictions.
    pub description: &'static str,
}

impl DirectiveSchema {
    /// Looks up a named argument.
    pub fn argument(&self, name: &str) -> Option<&DirectiveArgument> {
        self.arguments
            .iter()
            .find(|argument| !argument.positional && argument.name == name)
    }

    /// Looks up a positional argument by its zero-based index.
    pub fn positional(&self, index: usize) -> Option<&DirectiveArgument> {
        self.arguments
            .iter()
            .filter(|argument| argument.positional)
            .nth(index)
    }
}

use DirectiveArgument as Arg;
use DirectiveTarget as Target;

const DIRECTIVE_SCHEMAS: &[DirectiveSchema] = &[
    DirectiveSchema {
        name: "virtual",
        target: Target::VirtualSource,
        arguments: &[
            Arg::positional("adapter", "VirtualAdapter<T>"),
            Arg::named("extent", "Length"),
            Arg::named("row_extent", "Length"),
            Arg::named("col_extent", "Length"),
            Arg::named("capacity", "Int"),
            Arg::named("overscan", "Int"),
            Arg::named("rows", "Int"),
            Arg::named("cols", "Int"),
            Arg::named("frozen_rows", "Int"),
            Arg::named("frozen_cols", "Int"),
            Arg::named("when", "Bool"),
        ],
        description: "Pool visible items in a scrolling viewport. The extent options depend on the viewport axis.",
    },
    DirectiveSchema {
        name: "container",
        target: Target::Container,
        arguments: &[Arg::named("axis", "ContainerAxis")
            .required()
            .keywords(ContainerAxisKeyword::NAMES)],
        description: "Expose the container's border-box size to `when` conditions. Each queried axis must have a definite size. `@portal` stops query lookup.",
    },
    DirectiveSchema {
        name: "scroll_scope",
        target: Target::Container,
        arguments: &[],
        description: "Bound paint-phase scroll queries to the nearest scope. Prefer the nearest visible ancestor host in the scope, then the first visible descendant host in tree order, skipping nested scopes and portals.",
    },
    DirectiveSchema {
        name: "portal_host",
        target: Target::Container,
        arguments: &[
            Arg::named("space", "PortalSpace")
                .required()
                .keywords(PortalSpaceKeyword::NAMES),
            Arg::named("clip", "PortalClip")
                .required()
                .keywords(PortalClipKeyword::NAMES)
                .aliases(&["surface"]),
            Arg::named("modal", "PortalModal")
                .required()
                .keywords(PortalModalKeyword::NAMES)
                .aliases(&["surface", "none"]),
        ],
        description: "Provide an out-of-flow overlay plane for portal nodes.",
    },
    DirectiveSchema {
        name: "portal",
        target: Target::Node,
        arguments: &[Arg::named("to", "Handle").required()],
        description: "Attach to a visible `@portal_host` outside this node's subtree.",
    },
    DirectiveSchema {
        name: "anchor_to",
        target: Target::PortalNode,
        arguments: &[
            Arg::positional("target", "Handle"),
            Arg::named("placement", "AnchorPlacement").keywords(AnchorPlacementKeyword::NAMES),
            Arg::named("collision", "AnchorCollision").keywords(AnchorCollisionKeyword::NAMES),
            Arg::named("behind", "AnchorBehind").keywords(AnchorBehindKeyword::NAMES),
            Arg::named("offscreen", "AnchorOffscreen")
                .keywords(AnchorOffscreenKeyword::NAMES)
                .aliases(&["visible", "clamp_rect", "clamp_ellipse"]),
            Arg::named("gap", "Length"),
            Arg::named("cross_offset", "Length"),
            Arg::named("margin", "Length"),
            DirectiveArgument {
                keyword_list: true,
                ..Arg::named("size", "AnchorSize | List<AnchorSize>")
                    .keywords(AnchorSizeKeyword::NAMES)
            },
            Arg::named("fallback", "AnchorFallback").keywords(AnchorFallbackKeyword::NAMES),
            Arg::named("limit_shift", "Bool"),
            Arg::named("hide_when_clipped", "AnchorVisibility")
                .keywords(AnchorVisibilityKeyword::NAMES),
        ],
        description: "Position a portal relative to an anchor. Sizing accepts one keyword or compatible flags in a list.",
    },
    DirectiveSchema {
        name: "attach_to",
        target: Target::Decorator,
        arguments: &[
            Arg::positional("target", "Handle"),
            Arg::named("route", "Route"),
        ],
        description: "Route a behavioral decorator to a lexical handle in the same iteration.",
    },
    DirectiveSchema {
        name: "visual_from",
        target: Target::Node,
        arguments: &[
            Arg::positional("target", "Handle"),
            Arg::positional("channels", "PseudoState..."),
        ],
        description: "Read one or more visual pseudo-states from a node in the same component.",
    },
    DirectiveSchema {
        name: "theme",
        target: Target::Node,
        arguments: &[Arg::named("apply", "ThemeExpr").required()],
        description: "Apply a theme or ordered list of themes to the lexical subtree.",
    },
    DirectiveSchema {
        name: "transition",
        target: Target::Style,
        arguments: &[
            Arg::named("prop", "AnimatableProperty").required(),
            Arg::named("duration", "Duration").required(),
            Arg::named("curve", "Curve"),
        ],
        description: "Interpolate changes to an animatable property while honoring reduced motion.",
    },
    DirectiveSchema {
        name: "animation",
        target: Target::Style,
        arguments: &[
            Arg::named("frames", "KeyframesRef").required(),
            Arg::named("duration", "Duration").required(),
            Arg::named("track", "String").required(),
            Arg::named("curve", "Curve"),
            Arg::named("delay", "Duration"),
            Arg::named("restart", "Discrete"),
            Arg::named("iterations", "Number"),
            Arg::named("direction", "AnimationDirection").keywords(AnimDirectionKeyword::NAMES),
            Arg::named("fill", "AnimationFill").keywords(AnimFillKeyword::NAMES),
            Arg::named("phase", "AnimationPhase").keywords(AnimPhaseKeyword::NAMES),
            Arg::named("reduced_motion", "ReducedMotion").keywords(AnimReducedMotionKeyword::NAMES),
        ],
        description: "Run static keyframes on a named track. Exit tracks may not animate layout.",
    },
    DirectiveSchema {
        name: "flip",
        target: Target::Node,
        arguments: &[
            Arg::named("duration", "Duration").required(),
            Arg::named("key", "String"),
            Arg::named("curve", "Curve"),
            Arg::named("mode", "FlipMode").keywords(&["redraw", "scale"]),
        ],
        description: "Animate layout changes on a node or hand off geometry between matching keys within a component instance. Honors reduced motion.",
    },
    DirectiveSchema {
        name: "focus",
        target: Target::Node,
        arguments: &[
            Arg::named("up", "Handle | .auto | .block"),
            Arg::named("down", "Handle | .auto | .block"),
            Arg::named("left", "Handle | .auto | .block"),
            Arg::named("right", "Handle | .auto | .block"),
            Arg::named("unavailable", "FocusUnavailable")
                .keywords(FocusUnavailableKeyword::NAMES)
                .aliases(&["auto", "block"]),
            Arg::named("scope", "FocusScope")
                .keywords(FocusScopeKeyword::NAMES)
                .aliases(&["roving"]),
            Arg::named("remember", "Bool"),
            Arg::named("request", "Int"),
        ],
        description: "Configure focus navigation, scope, and optional restoration.",
    },
    DirectiveSchema {
        name: "input_seat",
        target: Target::Container,
        arguments: &[DirectiveArgument {
            example: Some(".hud"),
            ..Arg::positional("seat", "SeatRole")
        }],
        description: "Route input for the subtree to a seat role registered by the host, for example `.hud`.",
    },
    DirectiveSchema {
        name: "material",
        target: Target::Style,
        arguments: &[
            Arg::positional("mat", "Material"),
            Arg::named("params", "Record"),
        ],
        description: "Apply a material shader to a paint node. Styling requires `Composite` capability.",
    },
    DirectiveSchema {
        name: "shortcut",
        target: Target::Keymap,
        arguments: &[
            Arg::positional("chord", "String"),
            Arg::positional("action", "ActionRef"),
            Arg::named("route", "ShortcutRoute")
                .keywords(ShortcutRouteKeyword::NAMES)
                .aliases(&["focus", "hover_then_focus"]),
            Arg::named("allow_in_text_input", "Bool"),
        ],
        description: "Bind a key chord to an action within a keymap.",
    },
    DirectiveSchema {
        name: "bounded",
        target: Target::EagerFor,
        arguments: &[Arg::named("max", "Int").required()],
        description: "Declare a positive, static upper bound for an eager inner loop.",
    },
    DirectiveSchema {
        name: "deprecated",
        target: Target::Declaration,
        arguments: &[
            Arg::named("note", "String").required(),
            Arg::named("since", "String"),
            Arg::named("replace_with", "String"),
        ],
        description: "Document deprecation of an authored contract.",
    },
    DirectiveSchema {
        name: "story",
        target: Target::Preview,
        arguments: &[Arg::positional("id", "String")],
        description: "Identify a catalog preview entry. This metadata is stripped from release builds.",
    },
];

/// Namespace of a built-in query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryRoot {
    /// `$view` reads viewport metrics.
    View,
    /// `$env` reads surface preferences and capabilities.
    Env,
    /// `container` reads a scoped layout container's dimensions.
    Container,
    /// `scroll` reads a scroll host's normalized progress and overflow.
    Scroll,
}

impl QueryRoot {
    /// Authored namespace prefix, including `$` for host queries.
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::View => "$view",
            Self::Env => "$env",
            Self::Container => "container",
            Self::Scroll => "scroll",
        }
    }

    /// Token table binding for host queries.
    pub const fn token_binding(self) -> Option<u16> {
        match self {
            Self::View => Some(0),
            Self::Env => Some(1),
            Self::Container | Self::Scroll => None,
        }
    }
}

/// One read-only query field with its fixed ABI slot and type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueryField {
    /// Query namespace.
    pub root: QueryRoot,
    /// Field name without the namespace.
    pub name: &'static str,
    /// Operand slot in the namespace's token table or axis projection.
    pub slot: u16,
    /// Built-in type ID in the expression ABI.
    pub type_id: u16,
    /// Meaning of the field and any availability constraint.
    pub description: &'static str,
}

impl QueryField {
    /// Type name displayed in source documentation.
    pub const fn type_name(self) -> &'static str {
        if matches!(self.root, QueryRoot::Env) && self.slot == 7 {
            return "ColorScheme?";
        }
        match self.type_id {
            crate::TY_BOOL_ID => "Bool",
            crate::TY_NUMBER_ID => "Number",
            crate::TY_LENGTH_ID => "Length",
            crate::TY_RATIO_ID => "Ratio",
            _ => "Value",
        }
    }
}

impl ContainerAxisKeyword {
    /// Whether this axis declaration exposes the given container query field.
    pub const fn covers(self, field: QueryField) -> bool {
        matches!(field.root, QueryRoot::Container)
            && match self {
                Self::Inline => field.slot == 0,
                Self::Block => field.slot == 1,
                Self::Size | Self::Both => true,
            }
    }
}

const fn query_field(
    root: QueryRoot,
    name: &'static str,
    slot: u16,
    type_id: u16,
    description: &'static str,
) -> QueryField {
    QueryField {
        root,
        name,
        slot,
        type_id,
        description,
    }
}

use crate::{NULLABLE_TYPE_BIT, TY_BOOL_ID, TY_LENGTH_ID, TY_NUMBER_ID, TY_RATIO_ID, TY_STRING_ID};
use QueryRoot::{Container, Env, Scroll, View};

/// Slot of the presenting tree's Command-versus-Control keyboard convention.
pub const ENV_SHORTCUT_USES_COMMAND_SLOT: u16 = 8;

const QUERY_FIELDS: &[QueryField] = &[
    query_field(View, "w", 0, TY_LENGTH_ID, "Viewport width."),
    query_field(View, "h", 1, TY_LENGTH_ID, "Viewport height."),
    query_field(View, "safe_top", 2, TY_LENGTH_ID, "Top safe-area inset."),
    query_field(
        View,
        "safe_bottom",
        3,
        TY_LENGTH_ID,
        "Bottom safe-area inset.",
    ),
    query_field(
        View,
        "safe_start",
        4,
        TY_LENGTH_ID,
        "Logical start safe-area inset.",
    ),
    query_field(
        View,
        "safe_end",
        5,
        TY_LENGTH_ID,
        "Logical end safe-area inset.",
    ),
    query_field(
        View,
        "hud_scale",
        6,
        TY_NUMBER_ID,
        "UI density scale for `dp` lengths.",
    ),
    query_field(
        View,
        "text_a11y_scale",
        7,
        TY_NUMBER_ID,
        "Independent text accessibility scale.",
    ),
    query_field(
        View,
        "is_rtl",
        8,
        TY_BOOL_ID,
        "Root viewport direction. Use `.rtl` for local writing direction.",
    ),
    query_field(
        Env,
        "hdr_headroom",
        0,
        TY_NUMBER_ID,
        "HDR luminance headroom.",
    ),
    query_field(
        Env,
        "sdr_white_scale",
        1,
        TY_NUMBER_ID,
        "SDR reference white scale.",
    ),
    query_field(
        Env,
        "prefers_reduced_motion",
        2,
        TY_BOOL_ID,
        "System preference for reduced motion.",
    ),
    query_field(
        Env,
        "prefers_high_contrast",
        3,
        TY_BOOL_ID,
        "System preference for higher contrast.",
    ),
    query_field(
        Env,
        "pointer_coarse",
        4,
        TY_BOOL_ID,
        "Whether the primary pointer has coarse precision.",
    ),
    query_field(
        Env,
        "keyboard_inset_bottom",
        5,
        TY_LENGTH_ID,
        "Bottom inset of the on-screen keyboard.",
    ),
    query_field(
        Env,
        "prefers_reduced_transparency",
        6,
        TY_BOOL_ID,
        "System preference for reduced transparency.",
    ),
    query_field(
        Env,
        "color_scheme",
        7,
        // v1 encodes the host input as nullable text. The query expression
        // projects it to the bundle-local ColorScheme enum.
        TY_STRING_ID | NULLABLE_TYPE_BIT,
        "System preferred color scheme (`.light`, `.dark`, or `null`).",
    ),
    query_field(
        Env,
        "shortcut_uses_command",
        ENV_SHORTCUT_USES_COMMAND_SLOT,
        TY_BOOL_ID,
        "Whether the presenting tree uses Command as its primary keyboard shortcut modifier.",
    ),
    query_field(
        Container,
        "w",
        0,
        TY_LENGTH_ID,
        "Border-box width from the nearest `@container` that measures the inline axis.",
    ),
    query_field(
        Container,
        "h",
        1,
        TY_LENGTH_ID,
        "Border-box height from the nearest `@container` that measures the block axis.",
    ),
    query_field(
        Scroll,
        "progress_x",
        0,
        TY_RATIO_ID,
        "Horizontal scroll progress from 0 to 1, or 0 when there is no scroll range.",
    ),
    query_field(
        Scroll,
        "progress_y",
        1,
        TY_RATIO_ID,
        "Vertical scroll progress from 0 to 1, or 0 when there is no scroll range.",
    ),
    query_field(
        Scroll,
        "can_scroll_x",
        0,
        TY_BOOL_ID,
        "Whether the horizontal axis has a nonzero scroll range.",
    ),
    query_field(
        Scroll,
        "can_scroll_y",
        1,
        TY_BOOL_ID,
        "Whether the vertical axis has a nonzero scroll range.",
    ),
];

/// Canonical alphabetical field order for 4-field edge inset records (`{ bottom, end, start, top }`).
pub mod insets_record {
    /// Field index of `bottom` in an alphabetically sorted 4-field inset record.
    pub const BOTTOM: usize = 0;
    /// Field index of `end` in an alphabetically sorted 4-field inset record.
    pub const END: usize = 1;
    /// Field index of `start` in an alphabetically sorted 4-field inset record.
    pub const START: usize = 2;
    /// Field index of `top` in an alphabetically sorted 4-field inset record.
    pub const TOP: usize = 3;
    /// All supported edge inset field names in canonical alphabetical order.
    pub const ALL_FIELDS: &[&str] = &["bottom", "end", "left", "right", "start", "top", "x", "y"];
}

/// Canonical field names for `text_shadow` records.
pub mod text_shadow_record {
    /// Alphabetical 4-field layout `{ blur, color, x, y }`: index of `blur`.
    pub const BLUR_4: usize = 0;
    /// Alphabetical 4-field layout `{ blur, color, x, y }`: index of `color`.
    pub const COLOR_4: usize = 1;
    /// Alphabetical 4-field layout `{ blur, color, x, y }`: index of `x`.
    pub const X_4: usize = 2;
    /// Alphabetical 4-field layout `{ blur, color, x, y }`: index of `y`.
    pub const Y_4: usize = 3;
    /// Field names shared by the canonical four-slot text and contour shadows.
    pub const FIELDS_4: &[&str] = &["blur", "color", "x", "y"];
    /// Alphabetical 3-field layout `{ color, x, y }`: index of `color`.
    pub const COLOR_3: usize = 0;
    /// Alphabetical 3-field layout `{ color, x, y }`: index of `x`.
    pub const X_3: usize = 1;
    /// Alphabetical 3-field layout `{ color, x, y }`: index of `y`.
    pub const Y_3: usize = 2;
    /// All recognized `text_shadow` field names.
    pub const FIELDS: &[&str] = &["blur", "color", "offset_x", "offset_y", "x", "y"];
}

/// Field types and authored bounds for `scroll_bounce` records.
pub mod scroll_bounce_record {
    use crate::{TY_BOOL_ID, TY_LENGTH_ID, TY_NUMBER_ID, TY_RATIO_ID};
    use std::ops::RangeInclusive;

    /// All fields of the record are required when it is non-null.
    pub const FIELDS: [(&str, u16); 5] = [
        ("damping", TY_NUMBER_ID),
        ("enabled", TY_BOOL_ID),
        ("max_overscroll", TY_LENGTH_ID),
        ("resistance", TY_RATIO_ID),
        ("response", TY_NUMBER_ID),
    ];

    /// Allowed magnitude after resolving surface units into logical pixels.
    pub const MAX_OVERSCROLL: RangeInclusive<f64> = 0.0..=4096.0;
    /// Fraction of boundary residual delta retained as overscroll.
    pub const RESISTANCE: RangeInclusive<f64> = 0.0..=1.0;
    /// Undamped rebound angular frequency in radians per second.
    pub const RESPONSE: RangeInclusive<f64> = 0.0001..=1000.0;
    /// Rebound damping ratio.
    pub const DAMPING: RangeInclusive<f64> = 0.0001..=16.0;
}

/// Canonical field layout for `split_scope` records (`{ leaf_min, max_split, min_field, min_split, ratio }`).
pub mod split_scope_record {
    /// Canonical 5-slot index for `leaf_min`.
    pub const LEAF_MIN: usize = 0;
    /// Canonical 5-slot index for `max_split` / `max`.
    pub const MAX_SPLIT: usize = 1;
    /// Canonical 5-slot index for `min_field`.
    pub const MIN_FIELD: usize = 2;
    /// Canonical 5-slot index for `min_split` / `min`.
    pub const MIN_SPLIT: usize = 3;
    /// Canonical 5-slot index for `ratio`.
    pub const RATIO: usize = 4;
    /// Total number of fields in a canonicalized `split_scope` record.
    pub const CANONICAL_LEN: usize = 5;
    /// All recognized `split_scope` field names in canonical alphabetical order.
    pub const FIELDS: &[&str] = &[
        "leaf_min",
        "max",
        "max_ratio",
        "max_split",
        "min",
        "min_field",
        "min_ratio",
        "min_split",
        "ratio",
        "tab_min_width",
        "tolerance",
    ];
}

/// Canonical field layout for `border` / `border_*` edge records (`{ color, style, width }`).
pub mod border_edge_record {
    /// Canonical 3-slot index for `color` (nullable `Color`).
    pub const COLOR: usize = 0;
    /// Canonical 3-slot index for `style` (nullable `BorderStyleKeyword`).
    pub const STYLE: usize = 1;
    /// Canonical 3-slot index for `width` (nullable `Length`).
    pub const WIDTH: usize = 2;
    /// Total number of fields in a canonicalized border edge record.
    pub const CANONICAL_LEN: usize = 3;
    /// All recognized `border` record field names in canonical alphabetical order.
    pub const FIELDS: &[&str] = &["color", "style", "width"];
}

/// Canonical named arguments & style tuple layout for `span(text, ...)` inside `rich([...])` (Spec Appendix B).
pub mod rich_span_fields {
    /// Canonical 8-slot index for `color` (`Color?`).
    pub const COLOR: usize = 0;
    /// Canonical 8-slot index for `font_family` (`String?`).
    pub const FONT_FAMILY: usize = 1;
    /// Canonical 8-slot index for `font_numeric` (`FontNumericKeyword?`).
    pub const FONT_NUMERIC: usize = 2;
    /// Canonical 8-slot index for `font_size` (`Length?`).
    pub const FONT_SIZE: usize = 3;
    /// Canonical 8-slot index for `font_style` (`FontStyleKeyword?`).
    pub const FONT_STYLE: usize = 4;
    /// Canonical 8-slot index for `font_weight` (`Int?`).
    pub const FONT_WEIGHT: usize = 5;
    /// Canonical 8-slot index for `lang` (`String?`).
    pub const LANG: usize = 6;
    /// Canonical 8-slot index for `letter_spacing` (`Length?`).
    pub const LETTER_SPACING: usize = 7;
    /// Total number of slots in a canonicalized `span` style tuple.
    pub const CANONICAL_LEN: usize = 8;
    /// Named optional styling keys accepted by `span(text, ...)` in canonical slot order.
    pub const STYLE_KEYS: &[&str] = &[
        "color",
        "font_family",
        "font_numeric",
        "font_size",
        "font_style",
        "font_weight",
        "lang",
        "letter_spacing",
    ];
}

/// Checks the closed timing-curve domain shared by source and Template ROM.
/// Each slot carries its exact type and, for a known scalar, its ABI bits.
/// Only numeric parameters may be deferred to a live binding.
pub fn valid_motion_curve(slots: &[(u16, Option<u64>)]) -> bool {
    use crate::{TY_DURATION_ID, TY_INT_ID, TY_NUMBER_ID, TY_U64_ID};
    let Some((&(TY_U64_ID, Some(tag)), args)) = slots.split_first() else {
        return false;
    };
    let named = |name: &str| tag == blake3_64(name.as_bytes());
    let number = |&(ty, bits): &(u16, Option<u64>), positive: bool, unit: bool| {
        matches!(ty, TY_INT_ID | TY_NUMBER_ID)
            && bits.is_none_or(|bits| {
                let n = if ty == TY_INT_ID {
                    bits as i64 as f64
                } else {
                    f64::from_bits(bits)
                };
                (n as f32).is_finite()
                    && (!positive || n as f32 > 0.0)
                    && (!unit || (0.0..=1.0).contains(&n))
            })
    };
    match args {
        [] => ["linear", "ease", "ease_in", "ease_out", "ease_in_out"]
            .into_iter()
            .any(named),
        [x1, y1, x2, y2] if named("cubic_bezier") => {
            number(x1, false, true)
                && number(x2, false, true)
                && number(y1, false, false)
                && number(y2, false, false)
        }
        [response, damping] if named("spring") => {
            let valid_response = if response.0 == TY_DURATION_ID {
                response.1.is_none_or(|bits| {
                    let seconds = f64::from_bits(bits) as f32 / 1000.0;
                    seconds.is_finite() && seconds > 0.0
                })
            } else {
                number(response, true, false)
            };
            valid_response && number(damping, true, false)
        }
        [(TY_INT_ID, count), (TY_U64_ID, Some(edge))] if named("steps") => {
            count.is_none_or(|count| (1..=u64::from(u16::MAX)).contains(&count))
                && ["start", "end"]
                    .iter()
                    .any(|name| *edge == blake3_64(name.as_bytes()))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_props_roundtrip_uniquely() {
        for (idx, &prop) in BuiltinProp::ALL.iter().enumerate() {
            let name = prop.as_str();
            assert_eq!(BuiltinProp::from_name(name), Some(prop));
            for &other in BuiltinProp::ALL.iter().skip(idx + 1) {
                assert_ne!(prop.as_str(), other.as_str(), "duplicate prop name {name}");
            }
        }
    }

    #[test]
    fn scroll_names_are_read_only_and_phase_checked() {
        assert_eq!(QueryRoot::Scroll.prefix(), "scroll");
        assert_eq!(QueryRoot::Scroll.token_binding(), None);
        for (slot, name) in [(0, "progress_x"), (1, "progress_y")] {
            assert_eq!(
                AuthoringSchema::query_field(QueryRoot::Scroll, name).map(|field| (
                    field.slot,
                    field.type_id,
                    field.type_name()
                )),
                Some((slot, TY_RATIO_ID, "Ratio"))
            );
        }
        assert!(AuthoringSchema::query_field(QueryRoot::Scroll, "foo").is_none());
        assert!(
            AuthoringSchema::directive("scroll_scope")
                .is_some_and(|schema| schema.arguments.is_empty())
        );
        assert!(BuiltinProp::Opacity.allows_scroll_progress());
        assert!(BuiltinProp::Outline.allows_scroll_progress());
        assert!(BuiltinProp::ColorMatrix.allows_scroll_progress());
        assert!(BuiltinProp::Y.allows_scroll_progress());
        assert!(!BuiltinProp::Border.allows_scroll_progress());
        assert!(!BuiltinProp::FontSize.allows_scroll_progress());
        assert!(!BuiltinProp::Visible.allows_scroll_progress());
    }

    #[test]
    fn anim_props_roundtrip_by_name_and_dot_hash() {
        for &prop in AnimProp::ALL {
            assert_eq!(AnimProp::from_name(prop.as_str()), Some(prop));
            assert_eq!(
                AnimProp::from_dot_hash(blake3_64(prop.dot_key())),
                Some(prop)
            );
            assert_ne!(prop.mod_cap(), 0);
            assert_eq!(prop.mod_cap() & !MOD_ALLOWED_CAPS, 0);
            assert!(
                BuiltinProp::from_name(prop.as_str()).is_some(),
                "AnimProp {} missing from BuiltinProp",
                prop.as_str()
            );
        }
    }

    #[test]
    fn keyword_enums_roundtrip_by_name_and_hash() {
        macro_rules! check_enum {
            ($ty:ty) => {
                assert_eq!(<$ty>::ALL.len(), <$ty>::NAMES.len());
                for (&variant, &name) in <$ty>::ALL.iter().zip(<$ty>::NAMES.iter()) {
                    assert_eq!(variant.as_str(), name);
                    assert_eq!(<$ty>::from_name(name), Some(variant));
                    assert_eq!(<$ty>::from_hash(blake3_64(name.as_bytes())), Some(variant));
                }
            };
        }

        check_enum!(DisplayKeyword);
        check_enum!(BgClipKeyword);
        check_enum!(BorderStyleKeyword);
        check_enum!(DirectionKeyword);
        check_enum!(OverflowKeyword);
        check_enum!(OverscrollKeyword);
        check_enum!(FlowDirKeyword);
        check_enum!(FlexWrapKeyword);
        check_enum!(GridLanesDirKeyword);
        check_enum!(AutoRepeatKeyword);
        check_enum!(ScrollAxisKeyword);
        check_enum!(AlignItemsKeyword);
        check_enum!(DistributeKeyword);
        check_enum!(AlignAxisKeyword);
        check_enum!(SelfAlignKeyword);
        check_enum!(AnchorKeyword);
        check_enum!(BlendModeKeyword);
        check_enum!(MaskKeyword);
        check_enum!(IsolationKeyword);
        check_enum!(TextAlignKeyword);
        check_enum!(FontStyleKeyword);
        check_enum!(FontNumericKeyword);
        check_enum!(OverflowWrapKeyword);
        check_enum!(TypographyBoundaryKeyword);
        check_enum!(VisibleCharsModeKeyword);
        check_enum!(HitKeyword);
        check_enum!(FocusModeKeyword);
        check_enum!(FitKeyword);
        check_enum!(PixelSnapKeyword);
        check_enum!(SamplingKeyword);
        check_enum!(NineSliceAxisKeyword);
        check_enum!(A11yModeKeyword);
        check_enum!(LiveRegionKeyword);
        check_enum!(DragEffectKeyword);
        check_enum!(DropZonesKeyword);
        check_enum!(TouchActionKeyword);
        check_enum!(LayerKeyword);
        check_enum!(SafeAreaKeyword);
        check_enum!(FillRuleKeyword);
        check_enum!(StrokeLineCapKeyword);
        check_enum!(StrokeLineJoinKeyword);
        check_enum!(TruncateKeyword);
        check_enum!(ContainerAxisKeyword);
        check_enum!(ShortcutRouteKeyword);
        check_enum!(PortalSpaceKeyword);
        check_enum!(PortalClipKeyword);
        check_enum!(PortalModalKeyword);
        check_enum!(AnchorPlacementKeyword);
        check_enum!(AnchorCollisionKeyword);
        check_enum!(AnchorBehindKeyword);
        check_enum!(AnchorOffscreenKeyword);
        check_enum!(AnchorSizeKeyword);
        check_enum!(AnchorFallbackKeyword);
        check_enum!(AnchorVisibilityKeyword);
        check_enum!(FocusScopeKeyword);
        check_enum!(FocusUnavailableKeyword);
        check_enum!(AnimPhaseKeyword);
        check_enum!(AnimFillKeyword);
        check_enum!(AnimDirectionKeyword);
        check_enum!(AnimReducedMotionKeyword);
    }

    #[test]
    fn mod_and_presentation_tables_cover_known_audit_items() {
        assert!(BuiltinProp::Tint.is_mod_allowed());
        assert!(BuiltinProp::OriginX.is_mod_allowed());
        assert!(BuiltinProp::OriginY.is_mod_allowed());
        assert!(BuiltinProp::MirrorRtl.is_mod_allowed());
        assert!(BuiltinProp::BgImage.is_mod_allowed());
        assert!(BuiltinProp::BoxShadow.is_mod_allowed());
        assert!(BuiltinProp::ClipPath.is_mod_allowed());
        assert!(BuiltinProp::BlendMode.is_mod_allowed());
        assert!(BuiltinProp::Outline.is_mod_allowed());
        assert!(BuiltinProp::TextOutline.is_mod_allowed());
        assert!(BuiltinProp::TextOutline.is_presentation_only());
        assert!(BuiltinProp::CaretColor.is_presentation_only());
        assert!(BuiltinProp::BorderTopColor.is_presentation_only());
        assert!(BuiltinProp::PixelSnap.is_presentation_only());
        assert!(BuiltinProp::Sampling.is_presentation_only());
        assert!(!BuiltinProp::W.is_mod_allowed());
        assert_eq!(BuiltinProp::Inset.mod_caps(), CAP_LAYOUT);
        assert_eq!(BuiltinProp::RowGap.mod_caps(), CAP_LAYOUT);
        assert_eq!(BuiltinProp::ColumnGap.mod_caps(), CAP_LAYOUT);
    }
}
