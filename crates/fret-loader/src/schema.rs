//! Single source of truth for `@fret(1)` authoring identities, built-in properties, animatable
//! channels, keyword domains, style capability masks, and composite record field layouts.
//!
//! Both `fret-compiler` and `fret-data` derive their property/keyword/motion/mod tables from
//! this module so compile-time admission and runtime projection can never drift silently.

mod controller_outputs;
pub use controller_outputs::CONTROLLER_OUTPUTS;
mod math;
pub use math::{MathIntrinsic, MathSignature};

use crate::blake3::blake3_64;

/// Placement within a parent.
pub const CAP_PLACEMENT: u16 = 1 << 0;
/// Sizing and arrangement of a container's contents.
pub const CAP_BOX_LAYOUT: u16 = 1 << 8;
/// Layout properties reserved for the full layout grant.
pub const CAP_LAYOUT_SHARED: u16 = 1 << 9;
/// All placement, box layout and shared layout properties.
pub const CAP_LAYOUT: u16 = CAP_PLACEMENT | CAP_BOX_LAYOUT | CAP_LAYOUT_SHARED;
/// Style capability bit for surface paint, colors, borders, and radii (`Props<Paint>`).
pub const CAP_PAINT: u16 = 1 << 1;
/// Style capability bit for compositing, blur, blend modes, and shadows (`Props<Composite>`).
pub const CAP_COMPOSITE: u16 = 1 << 2;
/// Style capability bit for typography and text rendering (`Props<Typography>`).
pub const CAP_TYPOGRAPHY: u16 = 1 << 3;
/// Style capability bit for visual transforms and RTL mirroring (`Props<Transform>`).
pub const CAP_TRANSFORM: u16 = 1 << 4;
/// Style capability bit for motion directives (`Props<Motion>`).
pub const CAP_MOTION: u16 = 1 << 5;
/// Style capability bit for accessibility metadata (`Props<A11y>`).
pub const CAP_A11Y: u16 = 1 << 6;
/// Style capability bit for pointer hit-testing and focus policies (`Props<Hit>`).
pub const CAP_HIT: u16 = 1 << 7;
/// Visual surface capabilities shared by root props and spread filters.
pub const CAP_SURFACE: u16 =
    CAP_LAYOUT | CAP_PAINT | CAP_COMPOSITE | CAP_TYPOGRAPHY | CAP_TRANSFORM | CAP_MOTION;
/// Full interactive control surface.
pub const CAP_CONTROL: u16 = CAP_SURFACE | CAP_A11Y | CAP_HIT;

/// Maximum capability mask permitted for `@mod override part` styling.
pub const MOD_ALLOWED_CAPS: u16 =
    CAP_PAINT | CAP_COMPOSITE | CAP_TYPOGRAPHY | CAP_TRANSFORM | CAP_MOTION;

/// Source domain with an optional default ABI scalar. Composite expressions
/// and tag-dependent payloads derive their concrete layout from the typed HIR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyDomain {
    /// Size.
    Size,
    /// Length or the unbounded upper sentinel.
    UpperBound,
    /// Keyword.
    Keyword,
    /// Length or a relative corner policy.
    Radius,
    /// Length or infinite lane tolerance.
    Tolerance,
    /// Length or an edge record.
    Insets,
    /// Ratio expressed as a numeric paint channel.
    Opacity,
    /// RatioScale.
    RatioScale,
    /// AssetIcon.
    AssetIcon,
    /// AssetImage.
    AssetImage,
    /// RichText.
    RichText,
    /// Bool.
    Bool,
    /// Int.
    Int,
    /// U64.
    U64,
    /// Number.
    Number,
    /// Ratio.
    Ratio,
    /// Color.
    Color,
    /// Gradient.
    Gradient,
    /// Length.
    Length,
    /// Length excluding percentages, with the same wire representation as Length.
    NonPercentLength,
    /// String.
    String,
    /// Angle.
    Angle,
    /// Duration.
    Duration,
    /// Structured fields with property-specific validation.
    Record,
    /// Grid track list.
    Tracks,
    /// Box shadow list.
    Shadows,
    /// Opaque typography token.
    TextStyle,
    /// Skin application.
    Skin,
    /// Color or gradient.
    Paint,
    /// Tag-specific payload.
    Contextual,
    /// Accessibility references.
    References,
    /// Stable string or numeric identity.
    Key,
    /// Boolean or keyword.
    Toggle,
    /// Keyword or cursor asset.
    Cursor,
}
impl PropertyDomain {
    /// Default scalar encoding. Structured and policy alternatives lower separately.
    pub const fn abi_type(self) -> Option<u16> {
        match self {
            Self::Size => Some(crate::TY_SIZE_SPEC_ID),
            Self::UpperBound
            | Self::Radius
            | Self::Tolerance
            | Self::Insets
            | Self::Length
            | Self::NonPercentLength => Some(crate::TY_LENGTH_ID),
            Self::Keyword | Self::U64 => Some(crate::TY_U64_ID),
            Self::Opacity | Self::Number => Some(crate::TY_NUMBER_ID),
            Self::RatioScale => Some(crate::TY_RATIO_SCALE_ID),
            Self::AssetIcon => Some(crate::TY_ASSET_ICON_ID),
            Self::AssetImage => Some(crate::TY_ASSET_IMAGE_ID),
            Self::RichText => Some(crate::TY_RICH_TEXT_ID),
            Self::Bool => Some(crate::TY_BOOL_ID),
            Self::Int => Some(crate::TY_INT_ID),
            Self::Ratio => Some(crate::TY_RATIO_ID),
            Self::Color => Some(crate::TY_COLOR_ID),
            Self::Gradient => Some(crate::TY_GRADIENT_ID),
            Self::String => Some(crate::TY_STRING_ID),
            Self::Angle => Some(crate::TY_ANGLE_ID),
            Self::Duration => Some(crate::TY_DURATION_ID),
            Self::Record
            | Self::Tracks
            | Self::Shadows
            | Self::TextStyle
            | Self::Skin
            | Self::Paint
            | Self::Contextual
            | Self::References
            | Self::Key
            | Self::Toggle
            | Self::Cursor => None,
        }
    }
}

const ROLE_CASES: &[&str] = &[
    "auto",
    "box",
    "text",
    "textbox",
    "textarea",
    "button",
    "img",
    "viewport",
    "custom",
    "scroll_view",
    "checkbox",
    "combobox",
    "switch",
    "slider",
    "separator",
    "splitter",
    "scrollbar",
    "radio",
    "radiogroup",
    "radio_group",
    "listbox",
    "option",
    "menu",
    "menubar",
    "menu_bar",
    "menuitem",
    "menu_item",
    "menuitemcheckbox",
    "menu_item_checkbox",
    "menuitemradio",
    "menu_item_radio",
    "toolbar",
    "tooltip",
    "meter",
    "form",
    "heading",
    "link",
    "list",
    "listitem",
    "list_item",
    "grid",
    "gridcell",
    "grid_cell",
    "navigation",
    "main",
    "region",
    "group",
    "tree",
    "treeitem",
    "tree_item",
    "tablist",
    "tab_list",
    "tab",
    "tabpanel",
    "tab_panel",
    "spinbutton",
    "spin_button",
    "dialog",
    "alertdialog",
    "alert_dialog",
    "progressbar",
    "progress_bar",
    "table",
    "row",
    "cell",
    "columnheader",
    "column_header",
    "alert",
    "status",
];
const CURSOR_CASES: &[&str] = &[
    "auto",
    "default",
    "none",
    "pointer",
    "text",
    "crosshair",
    "grab",
    "grabbing",
    "ew_resize",
    "ns_resize",
    "nesw_resize",
    "nwse_resize",
    "col_resize",
    "row_resize",
    "nw_resize",
    "ne_resize",
    "sw_resize",
    "se_resize",
    "n_resize",
    "s_resize",
    "e_resize",
    "w_resize",
    "move",
    "not_allowed",
    "wait",
    "progress",
    "help",
    "cell",
    "alias",
    "copy",
    "no_drop",
    "context_menu",
    "all_scroll",
    "zoom_in",
    "zoom_out",
];

macro_rules! impl_builtin_props {
    (
        common: [$(($c_var:ident, $c_name:literal, $c_domain:ident, $c_null:literal, $c_cap:expr, $c_hot:literal, $c_doc:literal $(, $c_keywords:expr)?)),* $(,)?],
        element: [$(($e_var:ident, $e_name:literal, $e_domain:ident, $e_null:literal, $e_cap:expr, $e_hot:literal, $e_doc:literal $(, $e_keywords:expr)?)),* $(,)?],
        style_extra: [$(($s_var:ident, $s_name:literal, $s_domain:ident, $s_null:literal, $s_cap:expr, $s_hot:literal, $s_doc:literal $(, $s_keywords:expr)?)),* $(,)?],
    ) => {
        /// Closed set of intrinsic property identities.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum BuiltinProp {
            $(#[doc = $c_doc] $c_var,)*
            $(#[doc = $e_doc] $e_var,)*
            $(#[doc = $s_doc] $s_var,)*
        }
        /// Keyword domains shared by semantic checking and authoring tools.
        pub const BUILTIN_PROPERTY_KEYWORDS: &[(&str, &[&str])] = &[
            $($(($c_name, $c_keywords),)?)*
            $($(($e_name, $e_keywords),)?)*
            $($(($s_name, $s_keywords),)?)*
            ("ime_purpose", &["normal", "password", "number", "decimal", "email", "url", "phone", "search"]),
            ("input_mode", &["text", "numeric", "decimal", "search", "email", "url", "none"]),
            ("enter_key_hint", &["enter", "done", "go", "next", "search", "send"]),
        ];
        impl BuiltinProp {
            /// Authored value domain.
            pub const fn domain(self) -> PropertyDomain {
                match self {
                    $(Self::$c_var => PropertyDomain::$c_domain,)*
                    $(Self::$e_var => PropertyDomain::$e_domain,)*
                    $(Self::$s_var => PropertyDomain::$s_domain,)*
                }
            }
            /// Whether the wire value can be absent, including structured payloads.
            pub const fn nullable(self) -> bool {
                match self {
                    $(Self::$c_var => $c_null,)*
                    $(Self::$e_var => $e_null,)*
                    $(Self::$s_var => $s_null,)*
                }
            }
            /// Capabilities required by a skin or Mod override.
            pub const fn mod_caps(self) -> u16 {
                match self {
                    $(Self::$c_var => $c_cap,)*
                    $(Self::$e_var => $e_cap,)*
                    $(Self::$s_var => $s_cap,)*
                }
            }
            /// Whether reload can update presentation in place.
            pub const fn is_presentation_only(self) -> bool {
                match self {
                    $(Self::$c_var => $c_hot,)*
                    $(Self::$e_var => $e_hot,)*
                    $(Self::$s_var => $s_hot,)*
                }
            }
            /// Concise authoring documentation.
            pub const fn summary(self) -> &'static str {
                match self {
                    $(Self::$c_var => $c_doc,)*
                    $(Self::$e_var => $e_doc,)*
                    $(Self::$s_var => $s_doc,)*
                }
            }
            /// Source domain label for tooling.
            pub const fn domain_name(self) -> &'static str {
                match self {
                    $(Self::$c_var => stringify!($c_domain),)*
                    $(Self::$e_var => stringify!($e_domain),)*
                    $(Self::$s_var => stringify!($s_domain),)*
                }
            }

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

// Identity, spelling, domain, nullable, capabilities, in-place reload, summary, optional keywords.
impl_builtin_props! {
    common: [
        (W, "w", Size, false, CAP_PLACEMENT, true, "Width (`w`)."),
        (H, "h", Size, false, CAP_PLACEMENT, true, "Height (`h`)."),
        (Size, "size", Size, false, CAP_PLACEMENT, true, "Shorthand for equal width and height (`size`)."),
        (Min, "min", Number, true, 0, true, "Numeric controller minimum."),
        (Max, "max", Number, true, 0, true, "Numeric controller maximum."),
        (Display, "display", Keyword, false, CAP_PLACEMENT, false, "Layout participation mode (`display`).", DisplayKeyword::NAMES),
        (HudScale, "hud_scale", Number, false, CAP_LAYOUT_SHARED, true, "Multiplier for logical density and rem in this subtree."),
        (AspectRatio, "aspect_ratio", Number, true, CAP_PLACEMENT, true, "Preferred aspect ratio (`aspect_ratio`)."),
        (Overflow, "overflow", Keyword, false, CAP_LAYOUT_SHARED, true, "Overflow behavior on both axes (`overflow`).", OverflowKeyword::NAMES),
        (OverflowX, "overflow_x", Keyword, false, CAP_LAYOUT_SHARED, true, "Horizontal overflow behavior (`overflow_x`).", OverflowKeyword::NAMES),
        (OverflowY, "overflow_y", Keyword, false, CAP_LAYOUT_SHARED, true, "Vertical overflow behavior (`overflow_y`).", OverflowKeyword::NAMES),
        (Overscroll, "overscroll", Keyword, false, CAP_LAYOUT_SHARED, true, "Scroll overscroll chaining policy (`overscroll`).", OverscrollKeyword::NAMES),
        (ScrollBounce, "scroll_bounce", Record, true, CAP_LAYOUT_SHARED, true, "Nullable scroll overshoot and rebound settings (`scroll_bounce`)."),
        (Direction, "direction", Keyword, false, CAP_LAYOUT_SHARED, true, "Text and logical layout direction (`direction`).", DirectionKeyword::NAMES),
        (Wrap, "wrap", Toggle, false, CAP_BOX_LAYOUT, true, "Flex line wrapping (`wrap`).", FlexWrapKeyword::NAMES),
        (ZIndex, "z_index", Int, false, CAP_PLACEMENT, true, "Sibling stacking order (`z_index`)."),
        (Align, "align", Keyword, false, CAP_BOX_LAYOUT, true, "Cross-axis alignment (`align`).", AlignItemsKeyword::NAMES),
        (AlignX, "align_x", Keyword, false, CAP_BOX_LAYOUT, true, "Horizontal alignment (`align_x`).", AlignAxisKeyword::NAMES),
        (AlignY, "align_y", Keyword, false, CAP_BOX_LAYOUT, true, "Vertical alignment (`align_y`).", AlignAxisKeyword::NAMES),
        (Distribute, "distribute", Keyword, false, CAP_BOX_LAYOUT, true, "Main-axis distribution (`distribute`).", DistributeKeyword::NAMES),
        (CrossStretch, "cross_stretch", Bool, false, CAP_BOX_LAYOUT, true, "Cross-axis stretch toggle (`cross_stretch`)."),
        (SelfAlign, "self_align", Keyword, false, CAP_PLACEMENT, true, "Self cross-axis alignment (`self_align`).", SelfAlignKeyword::NAMES),
        (SelfAlignX, "self_align_x", Keyword, false, CAP_PLACEMENT, true, "Self horizontal alignment (`self_align_x`).", SelfAlignKeyword::NAMES),
        (SelfAlignY, "self_align_y", Keyword, false, CAP_PLACEMENT, true, "Self vertical alignment (`self_align_y`).", SelfAlignKeyword::NAMES),
        (SelfCrossAlign, "self_cross_align", Keyword, false, CAP_PLACEMENT, true, "Self cross-axis alignment alias (`self_cross_align`).", SelfAlignKeyword::NAMES),
        (Anchor, "anchor", Keyword, false, CAP_PLACEMENT, true, "Stack/frame anchor placement (`anchor`).", AnchorKeyword::NAMES),
        (OffsetX, "offset_inline", Length, false, CAP_PLACEMENT, true, "Inline offset inside stack/frame (mirrored in RTL)."),
        (OffsetY, "offset_block", Length, false, CAP_PLACEMENT, true, "Block offset inside stack/frame."),
        (GridCol, "grid_col", Int, false, CAP_PLACEMENT, true, "Grid column placement (`grid_col`)."),
        (GridRow, "grid_row", Int, false, CAP_PLACEMENT, true, "Grid row placement (`grid_row`)."),
        (ColSpan, "col_span", Int, false, CAP_PLACEMENT, true, "Grid column span (`col_span`)."),
        (RowSpan, "row_span", Int, false, CAP_PLACEMENT, true, "Grid row span (`row_span`)."),
        (SplitScope, "split_scope", Record, false, CAP_LAYOUT_SHARED, true, "Split-pane layout configuration (`split_scope`)."),
        (Pad, "pad", Insets, false, CAP_BOX_LAYOUT, true, "Padding shorthand (`pad`)."),
        (PadX, "pad_x", Length, false, CAP_BOX_LAYOUT, true, "Horizontal padding (`pad_x`)."),
        (PadY, "pad_y", Length, false, CAP_BOX_LAYOUT, true, "Vertical padding (`pad_y`)."),
        (PadStart, "pad_start", Length, false, CAP_BOX_LAYOUT, true, "Logical inline-start padding (`pad_start`)."),
        (PadEnd, "pad_end", Length, false, CAP_BOX_LAYOUT, true, "Logical inline-end padding (`pad_end`)."),
        (PadTop, "pad_top", Length, false, CAP_BOX_LAYOUT, true, "Top padding (`pad_top`)."),
        (PadBottom, "pad_bottom", Length, false, CAP_BOX_LAYOUT, true, "Bottom padding (`pad_bottom`)."),
        (Margin, "margin", Insets, false, CAP_PLACEMENT, true, "Margin shorthand (`margin`)."),
        (MarginX, "margin_x", Length, false, CAP_PLACEMENT, true, "Horizontal margin (`margin_x`)."),
        (MarginY, "margin_y", Length, false, CAP_PLACEMENT, true, "Vertical margin (`margin_y`)."),
        (MarginStart, "margin_start", Length, false, CAP_PLACEMENT, true, "Logical inline-start margin (`margin_start`)."),
        (MarginEnd, "margin_end", Length, false, CAP_PLACEMENT, true, "Logical inline-end margin (`margin_end`)."),
        (MarginTop, "margin_top", Length, false, CAP_PLACEMENT, true, "Top margin (`margin_top`)."),
        (MarginBottom, "margin_bottom", Length, false, CAP_PLACEMENT, true, "Bottom margin (`margin_bottom`)."),
        (Inset, "inset", Insets, false, CAP_PLACEMENT, true, "Positioned inset shorthand (`inset`)."),
        (InsetStart, "inset_start", Length, false, CAP_PLACEMENT, true, "Logical inline-start inset (`inset_start`)."),
        (InsetEnd, "inset_end", Length, false, CAP_PLACEMENT, true, "Logical inline-end inset (`inset_end`)."),
        (InsetTop, "inset_top", Length, false, CAP_PLACEMENT, true, "Top inset (`inset_top`)."),
        (InsetBottom, "inset_bottom", Length, false, CAP_PLACEMENT, true, "Bottom inset (`inset_bottom`)."),
        (Gap, "gap", Length, false, CAP_BOX_LAYOUT, true, "Gap shorthand (`gap`)."),
        (GapX, "gap_x", Length, false, CAP_BOX_LAYOUT, true, "Horizontal gap (`gap_x`)."),
        (GapY, "gap_y", Length, false, CAP_BOX_LAYOUT, true, "Vertical gap (`gap_y`)."),
        (RowGap, "row_gap", Length, false, CAP_BOX_LAYOUT, true, "Grid/flex row gap (`row_gap`)."),
        (ColumnGap, "column_gap", Length, false, CAP_BOX_LAYOUT, true, "Grid/flex column gap (`column_gap`)."),
        (Skin, "skin", Skin, false, 0, false, "Static skin attachment (`skin`)."),
        (Bg, "bg", Paint, false, CAP_PAINT, true, "Background color or gradient (`bg`)."),
        (BgClip, "bg_clip", Keyword, false, CAP_PAINT, true, "Background clip box (`bg_clip`).", BgClipKeyword::NAMES),
        (BgImage, "bg_image", Record, true, CAP_PAINT, true, "Background image (`bg_image`)."),
        (Outline, "outline", Record, false, CAP_PAINT, true, "Focus/selection outer ring (`outline`)."),
        (Opacity, "opacity", Opacity, false, CAP_PAINT, true, "Node opacity (`opacity`)."),
        (PixelSnap, "pixel_snap", Keyword, false, CAP_PAINT, true, "Per-node pixel snapping toggle (`pixel_snap`).", PixelSnapKeyword::NAMES),
        (Tint, "tint", Color, false, CAP_PAINT, true, "Texture tint multiplier (`tint`)."),
        (Visible, "visible", Bool, false, CAP_PAINT, true, "Paint visibility toggle (`visible`)."),
        (Border, "border", Record, false, CAP_BOX_LAYOUT | CAP_PAINT, true, "Uniform border shorthand (`border`)."),
        (BorderStart, "border_start", Record, false, CAP_BOX_LAYOUT | CAP_PAINT, true, "Logical inline-start border shorthand (`border_start`)."),
        (BorderEnd, "border_end", Record, false, CAP_BOX_LAYOUT | CAP_PAINT, true, "Logical inline-end border shorthand (`border_end`)."),
        (BorderTop, "border_top", Record, false, CAP_BOX_LAYOUT | CAP_PAINT, true, "Top border shorthand (`border_top`)."),
        (BorderBottom, "border_bottom", Record, false, CAP_BOX_LAYOUT | CAP_PAINT, true, "Bottom border shorthand (`border_bottom`)."),
        (BorderColor, "border_color", Color, false, CAP_PAINT, true, "Uniform border color (`border_color`)."),
        (BorderGradient, "border_gradient", Gradient, true, CAP_PAINT, true, "Gradient filling the painted border (`border_gradient`)."),
        (BorderStyle, "border_style", Keyword, false, CAP_PAINT, true, "Border stroke style (`border_style`).", BorderStyleKeyword::NAMES),
        (BorderWidth, "border_width", Length, false, CAP_BOX_LAYOUT, true, "Uniform border width (`border_width`)."),
        (BorderXWidth, "border_x_width", Length, false, CAP_BOX_LAYOUT, true, "Horizontal border width (`border_x_width`)."),
        (BorderYWidth, "border_y_width", Length, false, CAP_BOX_LAYOUT, true, "Vertical border width (`border_y_width`)."),
        (BorderStartWidth, "border_start_width", Length, false, CAP_BOX_LAYOUT, true, "Logical inline-start border width (`border_start_width`)."),
        (BorderEndWidth, "border_end_width", Length, false, CAP_BOX_LAYOUT, true, "Logical inline-end border width (`border_end_width`)."),
        (BorderLeftWidth, "border_left_width", Length, false, CAP_BOX_LAYOUT, true, "Physical left border width (`border_left_width`)."),
        (BorderRightWidth, "border_right_width", Length, false, CAP_BOX_LAYOUT, true, "Physical right border width (`border_right_width`)."),
        (BorderTopWidth, "border_top_width", Length, false, CAP_BOX_LAYOUT, true, "Top border width (`border_top_width`)."),
        (BorderBottomWidth, "border_bottom_width", Length, false, CAP_BOX_LAYOUT, true, "Bottom border width (`border_bottom_width`)."),
        (BorderStartColor, "border_start_color", Color, false, CAP_PAINT, true, "Logical inline-start border color (`border_start_color`)."),
        (BorderEndColor, "border_end_color", Color, false, CAP_PAINT, true, "Logical inline-end border color (`border_end_color`)."),
        (BorderLeftColor, "border_left_color", Color, false, CAP_PAINT, true, "Physical left border color (`border_left_color`)."),
        (BorderRightColor, "border_right_color", Color, false, CAP_PAINT, true, "Physical right border color (`border_right_color`)."),
        (BorderTopColor, "border_top_color", Color, false, CAP_PAINT, true, "Top border color (`border_top_color`)."),
        (BorderBottomColor, "border_bottom_color", Color, false, CAP_PAINT, true, "Bottom border color (`border_bottom_color`)."),
        (Radius, "radius", Radius, false, CAP_PAINT, true, "Uniform corner radius (`radius`)."),
        (CornerSmoothing, "corner_smoothing", Ratio, false, CAP_PAINT, true, "Continuous corner curvature (`corner_smoothing`)."),
        (RadiusTopStart, "radius_top_start", Radius, false, CAP_PAINT, true, "Logical top-start corner radius (`radius_top_start`)."),
        (RadiusTopEnd, "radius_top_end", Radius, false, CAP_PAINT, true, "Logical top-end corner radius (`radius_top_end`)."),
        (RadiusBottomStart, "radius_bottom_start", Radius, false, CAP_PAINT, true, "Logical bottom-start corner radius (`radius_bottom_start`)."),
        (RadiusBottomEnd, "radius_bottom_end", Radius, false, CAP_PAINT, true, "Logical bottom-end corner radius (`radius_bottom_end`)."),
        (BackdropBlur, "backdrop_blur", Length, false, CAP_COMPOSITE, true, "Backdrop blur radius (`backdrop_blur`)."),
        (Mask, "mask", Keyword, false, CAP_COMPOSITE, true, "Declarative alpha mask (`mask`).", MaskKeyword::NAMES),
        (FilterBlur, "filter_blur", Length, false, CAP_COMPOSITE, true, "Foreground Gaussian blur (`filter_blur`)."),
        (DropShadow, "drop_shadow", Record, false, CAP_COMPOSITE, true, "Alpha-contour subtree shadow (`drop_shadow`)."),
        (BackdropSaturation, "backdrop_saturation", Number, true, CAP_COMPOSITE, true, "Backdrop saturation multiplier (`backdrop_saturation`)."),
        (BoxShadow, "box_shadow", Shadows, false, CAP_COMPOSITE, true, "Outer/inset box shadows (`box_shadow`)."),
        (ClipPath, "clip_path", Contextual, false, CAP_COMPOSITE, true, "Clip polygon path (`clip_path`)."),
        (BlendMode, "blend_mode", Keyword, false, CAP_COMPOSITE, true, "Layer compositing blend mode (`blend_mode`).", BlendModeKeyword::NAMES),
        (Isolation, "isolation", Keyword, false, CAP_COMPOSITE, true, "Layer isolation policy (`isolation`).", IsolationKeyword::NAMES),
        (ColorMatrix, "color_matrix", String, true, CAP_COMPOSITE, true, "4x5 color filter matrix (`color_matrix`)."),
        (Filter, "filter", String, true, CAP_COMPOSITE, true, "Filter shorthand (`filter`)."),
        (Transform, "transform", Record, false, CAP_TRANSFORM, true, "Composite visual transform (`transform`)."),
        (X, "x", Length, false, CAP_TRANSFORM, true, "Visual X translation (`x`)."),
        (Y, "y", Length, false, CAP_TRANSFORM, true, "Visual Y translation (`y`)."),
        (Rotate, "rotate", Angle, false, CAP_TRANSFORM, true, "In-plane rotation (`rotate`)."),
        (SkewX, "skew_x", Angle, false, CAP_TRANSFORM, true, "Horizontal shear angle (`skew_x`)."),
        (SkewY, "skew_y", Angle, false, CAP_TRANSFORM, true, "Vertical shear angle (`skew_y`)."),
        (RotateX, "rotate_x", Angle, false, CAP_TRANSFORM, true, "Rotation about the horizontal axis (`rotate_x`)."),
        (RotateY, "rotate_y", Angle, false, CAP_TRANSFORM, true, "Rotation about the vertical axis (`rotate_y`)."),
        (Perspective, "perspective", NonPercentLength, false, CAP_TRANSFORM, true, "Non-percent perspective distance (`perspective`)."),
        (Scale, "scale", Number, false, CAP_TRANSFORM, true, "Uniform visual scale (`scale`)."),
        (ScaleX, "scale_x", Number, false, CAP_TRANSFORM, true, "Horizontal visual scale (`scale_x`)."),
        (ScaleY, "scale_y", Number, false, CAP_TRANSFORM, true, "Vertical visual scale (`scale_y`)."),
        (Pivot, "pivot", Record, false, CAP_TRANSFORM, true, "Transform pivot tuple (`pivot`)."),
        (OriginX, "origin_x", Number, false, CAP_TRANSFORM, true, "Horizontal transform origin (`origin_x`)."),
        (OriginY, "origin_y", Number, false, CAP_TRANSFORM, true, "Vertical transform origin (`origin_y`)."),
        (MirrorRtl, "mirror_rtl", Bool, false, CAP_TRANSFORM, true, "Horizontal RTL mirror toggle (`mirror_rtl`)."),
        (Color, "color", Color, false, CAP_TYPOGRAPHY, true, "Foreground text/icon color (`color`)."),
        (FontFamily, "font_family", String, false, CAP_TYPOGRAPHY, true, "Font family name (`font_family`)."),
        (FontSize, "font_size", Length, false, CAP_TYPOGRAPHY, true, "Font size (`font_size`)."),
        (FontWeight, "font_weight", Int, false, CAP_TYPOGRAPHY, true, "Font weight (`font_weight`)."),
        (LineHeight, "line_height", RatioScale, false, CAP_TYPOGRAPHY, true, "Line height (`line_height`)."),
        (WritingMode, "writing_mode", Keyword, false, CAP_TYPOGRAPHY, true, "Flow read-only text in horizontal lines or vertical columns (`writing_mode`).", WritingModeKeyword::NAMES),
        (TextOrientation, "text_orientation", Keyword, false, CAP_TYPOGRAPHY, true, "Keep vertical glyphs upright or turn Latin text clockwise (`text_orientation`).", TextOrientationKeyword::NAMES),
        (TextAlign, "text_align", Keyword, false, CAP_TYPOGRAPHY, true, "Text horizontal alignment (`text_align`).", TextAlignKeyword::NAMES),
        (FontStyle, "font_style", Keyword, false, CAP_TYPOGRAPHY, true, "Font slant style (`font_style`).", FontStyleKeyword::NAMES),
        (FontNumeric, "font_numeric", Keyword, false, CAP_TYPOGRAPHY, true, "Numeric glyph figures (`font_numeric`).", FontNumericKeyword::NAMES),
        (LetterSpacing, "letter_spacing", NonPercentLength, false, CAP_TYPOGRAPHY, true, "Letter tracking (`letter_spacing`)."),
        (Lang, "lang", String, true, CAP_TYPOGRAPHY, true, "BCP-47 language tag (`lang`)."),
        (OverflowWrap, "overflow_wrap", Keyword, false, CAP_TYPOGRAPHY, true, "Overflow word wrapping (`overflow_wrap`).", OverflowWrapKeyword::NAMES),
        (TextStyle, "text_style", TextStyle, false, CAP_TYPOGRAPHY, true, "Named text style composite (`text_style`)."),
        (MaxLines, "max_lines", Int, false, CAP_TYPOGRAPHY, true, "Maximum line clamp (`max_lines`)."),
        (Truncate, "truncate", Toggle, false, CAP_TYPOGRAPHY, true, "Text truncation policy (`truncate`).", TruncateKeyword::NAMES),
        (TextOutline, "text_outline", Record, false, CAP_TYPOGRAPHY, true, "Text outline stroke (`text_outline`)."),
        (TextShadow, "text_shadow", Record, false, CAP_TYPOGRAPHY, true, "Text drop shadow (`text_shadow`)."),
        (TextGradient, "text_gradient", Gradient, true, CAP_TYPOGRAPHY, true, "Gradient filling text glyphs (`text_gradient`)."),
        (TextDecoration, "text_decoration", Keyword, false, CAP_TYPOGRAPHY, true, "Text decoration line (`text_decoration`).", TextDecorationKeyword::NAMES),
        (TextDecorationStyle, "text_decoration_style", Keyword, false, CAP_TYPOGRAPHY, true, "Text decoration stroke style (`text_decoration_style`).", TextDecorationStyleKeyword::NAMES),
        (TextDecorationColor, "text_decoration_color", Color, false, CAP_TYPOGRAPHY, true, "Text decoration line color (`text_decoration_color`)."),
        (TextDecorationThickness, "text_decoration_thickness", NonPercentLength, false, CAP_TYPOGRAPHY, true, "Text decoration line thickness (`text_decoration_thickness`)."),
        (TextUnderlineOffset, "text_underline_offset", NonPercentLength, false, CAP_TYPOGRAPHY, true, "Underline baseline offset (`text_underline_offset`)."),
        (TextRenderMode, "text_render_mode", Keyword, false, CAP_TYPOGRAPHY, true, "Text glyph raster mode (`text_render_mode`).", TextRenderModeKeyword::NAMES),
        (TextBoxTrim, "text_box_trim", Keyword, false, CAP_TYPOGRAPHY, true, "Typographic block edge trimming (`text_box_trim`).", TextBoxTrimKeyword::NAMES),
        (TypographyBoundary, "typography_boundary", Keyword, false, 0, true, "Typography inheritance boundary (`typography_boundary`).", TypographyBoundaryKeyword::NAMES),
        (VisibleRatio, "visible_ratio", Number, true, CAP_TYPOGRAPHY, true, "Fractional text reveal (`visible_ratio`)."),
        (VisibleChars, "visible_chars", Int, true, CAP_TYPOGRAPHY, true, "Character-count text reveal (`visible_chars`)."),
        (VisibleCharsMode, "visible_chars_mode", Keyword, false, CAP_TYPOGRAPHY, true, "Shaping vs post-shaping reveal mode (`visible_chars_mode`).", VisibleCharsModeKeyword::NAMES),
        (TextEffect, "text_effect", String, true, CAP_TYPOGRAPHY, true, "Animated text glyph effect (`text_effect`)."),
        (A11y, "a11y", Keyword, false, CAP_A11Y, false, "Accessibility participation mode (`a11y`).", A11yModeKeyword::NAMES),
        (A11yLabel, "a11y_label", String, true, CAP_A11Y, false, "Accessibility label (`a11y_label`)."),
        (A11yRole, "a11y_role", Keyword, false, CAP_A11Y, false, "Accessibility role (`a11y_role`).", ROLE_CASES),
        (A11yLive, "a11y_live", Keyword, false, CAP_A11Y, false, "Live region politeness (`a11y_live`).", LiveRegionKeyword::NAMES),
        (A11yInvalid, "a11y_invalid", Bool, false, CAP_A11Y, false, "Invalid state (`a11y_invalid`)."),
        (A11yDescription, "a11y_description", String, true, CAP_A11Y, false, "Accessibility description (`a11y_description`)."),
        (A11yKeyshortcuts, "a11y_keyshortcuts", String, true, CAP_A11Y, false, "Keyboard shortcut hint (`a11y_keyshortcuts`)."),
        (Role, "role", Keyword, false, CAP_A11Y, false, "Accessibility role shorthand (`role`).", ROLE_CASES),
        (HeadingLevel, "heading_level", Int, true, CAP_A11Y, false, "Semantic heading level 1..=6 (`heading_level`)."),
        (TabIndex, "tab_index", Int, false, CAP_A11Y, false, "Tab traversal index (`tab_index`)."),
        (LabelledBy, "labelled_by", References, false, CAP_A11Y, false, "Label target handle (`labelled_by`)."),
        (DescribedBy, "described_by", References, false, CAP_A11Y, false, "Description target handle (`described_by`)."),
        (Description, "description", String, false, CAP_A11Y, false, "Accessibility description shorthand (`description`)."),
        (AriaLabel, "aria_label", String, true, CAP_A11Y, false, "ARIA label (`aria_label`)."),
        (AriaLabelledBy, "aria_labelled_by", References, false, CAP_A11Y, false, "ARIA labelled-by handle (`aria_labelled_by`)."),
        (AriaDescribedBy, "aria_described_by", References, false, CAP_A11Y, false, "ARIA described-by handle (`aria_described_by`)."),
        (AriaLabelledby, "aria_labelledby", References, false, CAP_A11Y, false, "ARIA labelledby alias (`aria_labelledby`)."),
        (AriaDescribedby, "aria_describedby", References, false, CAP_A11Y, false, "ARIA describedby alias (`aria_describedby`)."),
        (AriaHidden, "aria_hidden", Bool, false, CAP_A11Y, false, "ARIA hidden flag (`aria_hidden`)."),
        (AriaInvalid, "aria_invalid", Bool, false, CAP_A11Y, false, "ARIA invalid state (`aria_invalid`)."),
        (AriaBusy, "aria_busy", Bool, false, CAP_A11Y, false, "ARIA busy state (`aria_busy`)."),
        (AriaExpanded, "aria_expanded", Bool, true, CAP_A11Y, false, "ARIA expanded state (`aria_expanded`)."),
        (AriaPressed, "aria_pressed", Bool, true, CAP_A11Y, false, "Explicit toggle state of a button (`aria_pressed`)."),
        (AriaRequired, "aria_required", Bool, true, CAP_A11Y, false, "ARIA required state (`aria_required`)."),
        (AriaErrormessage, "aria_errormessage", U64, true, CAP_A11Y, false, "ARIA error-message handle (`aria_errormessage`)."),
        (AriaKeyshortcuts, "aria_keyshortcuts", String, true, CAP_A11Y, false, "ARIA keyboard shortcuts (`aria_keyshortcuts`)."),
        (AriaValuetext, "aria_valuetext", String, true, CAP_A11Y, false, "ARIA value text (`aria_valuetext`)."),
        (AriaValuenow, "aria_valuenow", Number, false, CAP_A11Y, false, "ARIA numeric value (`aria_valuenow`)."),
        (AriaValuemin, "aria_valuemin", Number, false, CAP_A11Y, false, "ARIA minimum value (`aria_valuemin`)."),
        (AriaValuemax, "aria_valuemax", Number, false, CAP_A11Y, false, "ARIA maximum value (`aria_valuemax`)."),
        (AriaLive, "aria_live", Keyword, false, CAP_A11Y, false, "ARIA live politeness (`aria_live`).", LiveRegionKeyword::NAMES),
        (AriaOrientation, "aria_orientation", Keyword, true, CAP_A11Y, false, "ARIA orientation (`aria_orientation`).", &["horizontal", "vertical"]),
        (AriaSort, "aria_sort", Keyword, true, CAP_A11Y, false, "ARIA sort order (`aria_sort`).", &["none", "ascending", "descending", "other"]),
        (AriaCurrent, "aria_current", Keyword, false, CAP_A11Y, false, "ARIA current token (`aria_current`).", &["page", "step", "location", "date", "time"]),
        (AriaRoledescription, "aria_roledescription", String, true, CAP_A11Y, false, "ARIA role description (`aria_roledescription`)."),
        (Hit, "hit", Keyword, false, CAP_HIT, false, "Pointer hit-test mode (`hit`).", HitKeyword::NAMES),
        (HitSlop, "hit_slop", Insets, false, CAP_HIT, true, "Hit-test expansion slop (`hit_slop`)."),
        (Cursor, "cursor", Cursor, false, CAP_PAINT, true, "Pointer cursor icon or asset (`cursor`).", CURSOR_CASES),
        (Focusable, "focusable", Toggle, false, 0, false, "Focusability policy (`focusable`).", FocusModeKeyword::NAMES),
        (FocusMode, "focus_mode", Keyword, false, 0, false, "Focusability policy alias (`focus_mode`).", FocusModeKeyword::NAMES),
        (Autofocus, "autofocus", Bool, false, 0, false, "Autofocus request (`autofocus`)."),
        (ForwardFocus, "forward_focus", U64, true, CAP_HIT, false, "Forward focus to target handle (`forward_focus`)."),
        (ClearText, "clear_text", U64, true, CAP_HIT, false, "Clear text target handle (`clear_text`)."),
        (StopPropagation, "stop_propagation", Bool, false, 0, false, "Stop event propagation (`stop_propagation`)."),
        (TouchAction, "touch_action", Keyword, false, CAP_HIT, true, "Touch panning policy (`touch_action`).", TouchActionKeyword::NAMES),
        (Disabled, "disabled", Bool, false, 0, false, "Disabled interaction state (`disabled`)."),
        (ReadOnly, "read_only", Bool, false, 0, false, "Read-only state (`read_only`)."),
        (Readonly, "readonly", Bool, false, 0, false, "Read-only state alias (`readonly`)."),
        (Key, "key", Key, false, 0, false, "Reconciliation key (`key`)."),
        (ItemKey, "item_key", Key, false, 0, false, "Collection row/item key (`item_key`)."),
        (TestId, "test_id", String, false, 0, false, "Author-assigned test identifier (`test_id`)."),
        (Label, "label", String, false, 0, false, "Control label metadata (`label`)."),
        (Placeholder, "placeholder", String, false, 0, false, "Placeholder text metadata (`placeholder`)."),
        (InspectorRow, "inspector_row", Contextual, false, 0, false, "Inspector row metadata (`inspector_row`)."),
        (Open, "open", Bool, false, 0, false, "Overlay/disclosure open flag (`open`)."),
        (Selected, "selected", Bool, false, 0, false, "Selection flag (`selected`)."),
        (Checked, "checked", Bool, false, 0, false, "Checked flag (`checked`)."),
        (Closable, "closable", Bool, false, 0, false, "Closable flag (`closable`)."),
        (Dirty, "dirty", Bool, false, 0, false, "Dirty state flag (`dirty`)."),
        (Expanded, "expanded", Bool, false, 0, false, "Expanded state flag (`expanded`)."),
        (Layer, "layer", Keyword, false, 0, false, "Floating layer kind (`layer`).", LayerKeyword::NAMES),
        (DismissOnEscape, "dismiss_on_escape", Bool, false, 0, false, "Dismiss overlay on Escape (`dismiss_on_escape`)."),
        (DismissOnBackdrop, "dismiss_on_backdrop", Bool, false, 0, false, "Dismiss overlay on backdrop press (`dismiss_on_backdrop`)."),
        (DismissOnBlur, "dismiss_on_blur", Bool, false, 0, false, "Dismiss overlay on focus blur (`dismiss_on_blur`)."),
        (DismissOnWheel, "dismiss_on_wheel", Bool, false, 0, false, "Dismiss overlay on scroll wheel (`dismiss_on_wheel`)."),
        (SafeCorridor, "safe_corridor", Bool, false, 0, false, "Enable the hover corridor between a portal panel and its anchor (`safe_corridor`)."),
        (Draggable, "draggable", Bool, false, 0, false, "Draggable flag (`draggable`)."),
        (DragKind, "drag_kind", Key, false, 0, false, "Drag kind identifier (`drag_kind`)."),
        (DragHandle, "drag_handle", Contextual, false, 0, false, "Drag handle flag (`drag_handle`)."),
        (DragEffect, "drag_effect", Keyword, false, 0, false, "Drag effect mode (`drag_effect`).", DragEffectKeyword::NAMES),
        (DragPreview, "drag_preview", Contextual, false, 0, false, "Drag preview mode (`drag_preview`)."),
        (DropKinds, "drop_kinds", Contextual, false, 0, false, "Accepted drop kinds (`drop_kinds`)."),
        (DropZones, "drop_zones", Keyword, false, 0, false, "Drop zone geometry mode (`drop_zones`).", DropZonesKeyword::NAMES),
        (DropAllowUiDescendant, "drop_allow_ui_descendant", Bool, false, 0, false, "Allow dropping onto UI descendant (`drop_allow_ui_descendant`)."),
    ],
    element: [
        (Dir, "dir", Keyword, false, CAP_BOX_LAYOUT, true, "Flow container direction (`dir`).", FlowDirKeyword::NAMES),
        (Axis, "axis", Keyword, false, CAP_BOX_LAYOUT, false, "Flow or scroll axis (`axis`).", ScrollAxisKeyword::NAMES),
        (Reverse, "reverse", Bool, false, CAP_BOX_LAYOUT, true, "Flow reverse direction flag (`reverse`)."),
        (SafeArea, "safe_area", Keyword, false, CAP_LAYOUT_SHARED, true, "HUD layer safe-area preset (`safe_area`).", SafeAreaKeyword::NAMES),
        (Cols, "cols", Tracks, false, CAP_BOX_LAYOUT, true, "Grid/virtual column tracks (`cols`)."),
        (Rows, "rows", Tracks, false, CAP_BOX_LAYOUT, true, "Grid/virtual row tracks (`rows`)."),
        (Dense, "dense", Bool, false, CAP_BOX_LAYOUT, true, "Backfill holes in masonry lanes."),
        (FitTolerance, "fit_tolerance", Tolerance, false, CAP_BOX_LAYOUT, true, "Threshold for tied lanes.", &["infinite"]),
        (MinLines, "min_lines", Int, false, CAP_BOX_LAYOUT, true, "Minimum number of wrapped flex lines."),
        (Len, "len", Size, false, CAP_PLACEMENT, true, "Spacer length (`len`)."),
        (EnsureVisibleKey, "ensure_visible_key", Key, false, CAP_LAYOUT_SHARED, false, "Scroll view target key to reveal (`ensure_visible_key`)."),
        (Text, "text", String, false, 0, false, "Text leaf content (`text`)."),
        (Value, "value", Contextual, false, 0, false, "Text/control value (`value`)."),
        (Content, "content", Contextual, false, 0, false, "Text content alias (`content`)."),
        (Selectable, "selectable", Bool, false, 0, false, "Text selection flag (`selectable`)."),
        (RichText, "rich_text", RichText, false, 0, false, "Rich text spans (`rich_text`)."),
        (Rich, "rich", RichText, false, 0, false, "Rich text spans shorthand (`rich`)."),
        (Src, "src", AssetImage, false, 0, false, "Image source asset (`src`)."),
        (Image, "image", AssetImage, false, 0, false, "Image asset alias (`image`)."),
        (Icon, "icon", AssetIcon, false, 0, false, "Icon asset (`icon`)."),
        (Path, "path", String, true, 0, false, "Inline vector icon SVG path (`path`)."),
        (ViewBox, "view_box", Record, false, 0, false, "Vector icon view box (`view_box`)."),
        (Fill, "fill", Color, false, CAP_PAINT, true, "Vector icon fill color (`fill`)."),
        (StrokeWidth, "stroke_width", Length, false, CAP_PAINT, true, "Vector icon stroke width (`stroke_width`)."),
        (FillRule, "fill_rule", Keyword, false, CAP_PAINT, true, "Vector icon fill rule (`fill_rule`).", FillRuleKeyword::NAMES),
        (StrokeLinecap, "stroke_linecap", Keyword, false, CAP_PAINT, true, "Vector icon stroke line cap (`stroke_linecap`).", StrokeLineCapKeyword::NAMES),
        (StrokeLinejoin, "stroke_linejoin", Keyword, false, CAP_PAINT, true, "Vector icon stroke line join (`stroke_linejoin`).", StrokeLineJoinKeyword::NAMES),
        (Fit, "fit", Keyword, false, CAP_PAINT, true, "Media fit mode (`fit`).", FitKeyword::NAMES),
        (Sampling, "sampling", Keyword, false, CAP_PAINT, true, "Media texture sampling filter (`sampling`).", SamplingKeyword::NAMES),
        (Texture, "texture", AssetImage, true, 0, false, "Sprite/viewport texture handle (`texture`)."),
        (FallbackTexture, "fallback_texture", AssetImage, true, 0, false, "Sprite/viewport fallback texture handle (`fallback_texture`)."),
        (FallbackColor, "fallback_color", Color, true, 0, false, "Sprite/viewport fallback color (`fallback_color`)."),
        (Uv, "uv", Record, false, 0, false, "Sprite/viewport UV rect (`uv`)."),
        (NineSlice, "nine_slice", Record, false, 0, false, "Nine-slice insets (`nine_slice`)."),
        (InsetScale, "inset_scale", Number, false, 0, false, "Nine-slice inset scale (`inset_scale`)."),
        (NineSliceX, "nine_slice_x", Keyword, false, 0, false, "Nine-slice horizontal stretch mode (`nine_slice_x`).", NineSliceAxisKeyword::NAMES),
        (NineSliceY, "nine_slice_y", Keyword, false, 0, false, "Nine-slice vertical stretch mode (`nine_slice_y`).", NineSliceAxisKeyword::NAMES),
        (OmitCenter, "omit_center", Bool, false, 0, false, "Nine-slice center omission flag (`omit_center`)."),
        (RadialFill, "radial_fill", Number, true, 0, false, "Sprite radial fill ratio (`radial_fill`)."),
        (RadialStartAngle, "radial_start_angle", Angle, false, 0, false, "Sprite radial fill start angle (`radial_start_angle`)."),
        (RadialClockwise, "radial_clockwise", Bool, false, 0, false, "Sprite radial fill direction (`radial_clockwise`)."),
        (Interactive, "interactive", Bool, false, 0, false, "Viewport interactive pointer flag (`interactive`)."),
        (StretchShrink, "stretch_shrink", Number, false, 0, false, "Viewport stretch-shrink factor (`stretch_shrink`)."),
        (Id, "id", Key, false, 0, false, "Render slot identifier (`id`)."),
    ],
    style_extra: [
        (CaretColor, "caret_color", Color, false, CAP_TYPOGRAPHY, true, "Text editor caret color (`caret_color`)."),
        (SelectionColor, "selection_color", Color, false, CAP_TYPOGRAPHY, true, "Text editor selection highlight color (`selection_color`)."),
        (PlaceholderColor, "placeholder_color", Color, false, CAP_TYPOGRAPHY, true, "Text editor placeholder color (`placeholder_color`)."),
    ],
}

impl BuiltinProp {
    /// Resolve host-specific spellings before checking an assignment or displaying its type.
    pub fn for_host(self, tag: &str) -> Self {
        match (tag, self) {
            ("rich_text" | "rich-text", Self::Text | Self::Content | Self::Value) => Self::RichText,
            ("icon", Self::Src) => Self::Icon,
            _ => self,
        }
    }

    /// Control ports use numeric bounds. A layout axis carries its own bounds.
    pub fn accepts_host(self, host: &str) -> bool {
        !matches!(self, Self::Min | Self::Max)
            || matches!(
                host.strip_prefix("headless::").unwrap_or(host),
                "Slider"
                    | "slider"
                    | "Meter"
                    | "meter"
                    | "progress"
                    | "Progress"
                    | "spin_button"
                    | "spin-button"
                    | "SpinButton"
                    | "DragNumber"
                    | "drag_number"
                    | "drag-number"
            )
    }

    /// Numeric controller bounds may be absent or use any scalar number.
    pub(crate) fn accepts_numeric_bound(self, ty: u16) -> bool {
        use crate::*;
        matches!(self, Self::Min | Self::Max)
            && (ty == TY_NULL_LITERAL
                || matches!(
                    ty & !NULLABLE_TYPE_BIT,
                    TY_INT_ID | TY_NUMBER_ID | TY_RATIO_ID
                ))
    }
    /// Check a verified DAG's result against the destination before publication.
    /// Sparse records and named enums have nominal IDs assigned per bundle.
    pub fn accepts_abi(self, host: &str, ty: u16) -> bool {
        use crate::*;
        use PropertyDomain as D;
        let prop = self.for_host(host);
        if !prop.accepts_host(host) || (ty & NULLABLE_TYPE_BIT != 0 && !prop.source_nullable()) {
            return false;
        }
        if ty == TY_NULL_LITERAL {
            return true;
        }
        let base = ty & !NULLABLE_TYPE_BIT;
        let nominal = base >= FIRST_NOMINAL_TYPE_ID;
        match prop.domain() {
            D::Keyword => {
                nominal
                    || base == TY_U64_ID
                    || (matches!(prop, Self::PixelSnap | Self::AriaCurrent) && base == TY_BOOL_ID)
                    || (matches!(
                        prop,
                        Self::Role
                            | Self::A11yRole
                            | Self::VisibleCharsMode
                            | Self::NineSliceX
                            | Self::NineSliceY
                    ) && base == TY_STRING_ID)
            }
            D::RatioScale if prop == Self::LineHeight => {
                matches!(base, TY_RATIO_SCALE_ID | TY_LENGTH_ID | TY_LINE_HEIGHT_ID)
            }
            D::Size => matches!(base, TY_LENGTH_ID | TY_SIZE_SPEC_ID),
            D::Insets => nominal || base == TY_LENGTH_ID,
            D::Number | D::Opacity | D::Ratio => {
                matches!(base, TY_INT_ID | TY_NUMBER_ID | TY_RATIO_ID)
            }
            D::Length if prop.as_str().starts_with("margin_") => {
                matches!(base, TY_LENGTH_ID | TY_U64_ID)
            }
            D::Radius | D::Tolerance => matches!(base, TY_LENGTH_ID | TY_U64_ID),
            D::RichText => matches!(base, TY_RICH_TEXT_ID | TY_RICH_SPAN_ID),
            D::TextStyle => nominal,
            D::Toggle => matches!(base, TY_BOOL_ID | TY_U64_ID),
            D::Paint => matches!(base, TY_COLOR_ID | TY_GRADIENT_ID),
            D::Record | D::Shadows => {
                nominal || (prop == Self::BgImage && base == TY_ASSET_IMAGE_ID)
            }
            D::Tracks => nominal || matches!(base, TY_TRACK_SIZE_ID | TY_INT_ID),
            D::Cursor => matches!(base, TY_U64_ID | TY_STRING_ID | TY_ASSET_CURSOR_ID),
            D::AssetImage => matches!(base, TY_ASSET_IMAGE_ID | TY_STRING_ID),
            D::Skin => nominal || base == TY_U64_ID,
            D::Key => nominal || matches!(base, TY_U64_ID | TY_INT_ID | TY_STRING_ID),
            D::References => nominal || matches!(base, TY_U64_ID | TY_STRING_ID),
            D::Contextual => match prop {
                Self::InspectorRow => nominal || base == TY_STRING_ID,
                Self::ClipPath => nominal,
                Self::DropKinds => nominal || matches!(base, TY_INT_ID | TY_U64_ID | TY_STRING_ID),
                Self::DragHandle => nominal || matches!(base, TY_BOOL_ID | TY_INT_ID | TY_U64_ID),
                Self::DragPreview => matches!(base, TY_STRING_ID | TY_U64_ID),
                Self::Value | Self::Content => base != TY_SIZE_SPEC_ID,
                _ => false,
            },
            domain => domain.abi_type() == Some(base),
        }
    }

    /// Optional controller inputs that share names with required node flags.
    pub fn accepts_optional_bool_port(self, port: &str) -> bool {
        let port = port.strip_prefix("headless::").unwrap_or(port);
        matches!(
            (self, port),
            (
                Self::Open,
                "Select"
                    | "select"
                    | "Combobox"
                    | "combobox"
                    | "Autocomplete"
                    | "autocomplete"
                    | "Menu"
                    | "menu"
            ) | (
                Self::SafeCorridor,
                "Menu" | "menu" | "ContextMenu" | "context_menu"
            )
        )
    }

    /// A forwarded optional open channel can carry an uninitialized local
    /// state. This exception never applies to a plain property assignment.
    pub fn accepts_forwarded_param(self, ty: u16, ops: &[u8]) -> bool {
        self == Self::Open
            && ty == (crate::TY_BOOL_ID | crate::NULLABLE_TYPE_BIT)
            && matches!(ops, [crate::OP_LOAD_PARAM, _, _, _, 0, 0, 0, 0])
    }

    /// A scalar style handle is legal only when every result arm is a token
    /// address. Parameters use the nominal layout, never an untyped u64.
    pub fn accepts_binding(
        self,
        host: &str,
        controller: Option<&str>,
        ty: u16,
        ops: &[u8],
    ) -> bool {
        use crate::*;
        let port = controller.unwrap_or(host);
        if ty == (TY_BOOL_ID | NULLABLE_TYPE_BIT) && self.accepts_optional_bool_port(port) {
            return true;
        }
        let port = port.strip_prefix("headless::").unwrap_or(port);
        match (self, port) {
            (Self::Min | Self::Max, _) => {
                return self.accepts_host(port) && self.accepts_numeric_bound(ty);
            }
            (Self::Mask, "PinInput" | "pin_input") => return ty == TY_BOOL_ID,
            (
                Self::Align,
                "Dialog" | "dialog" | "AlertDialog" | "alert_dialog" | "Popover" | "popover"
                | "Tooltip" | "tooltip" | "HoverCard" | "hover_card" | "Sheet" | "sheet" | "Drawer"
                | "drawer" | "Menu" | "menu" | "ContextMenu" | "context_menu",
            ) if ty == TY_STRING_ID => return true,
            _ => {}
        }
        // Element-specific names are not reserved on registered extension tags.
        if AuthoringSchema::element_properties(host).is_none() && !self.is_common() {
            return true;
        }
        if self != Self::TextStyle || ty != TY_U64_ID {
            return self.accepts_abi(host, ty);
        }
        let (instructions, tail) = ops.as_chunks::<OP_BYTES>();
        if !tail.is_empty() || instructions.is_empty() || instructions.len() > MAX_DAG_LEN {
            return false;
        }
        let mut handles = [false; MAX_DAG_LEN];
        for (i, op) in instructions.iter().enumerate() {
            let a = u16::from_le_bytes([op[2], op[3]]);
            let b = u16::from_le_bytes([op[4], op[5]]);
            let handle = match op[0] {
                OP_LOAD_TOKEN => a >= 2,
                OP_SELECT | OP_PHI_MERGE => [a, b].iter().all(|&idx| {
                    usize::from(idx) < i && handles.get(usize::from(idx)) == Some(&true)
                }),
                _ => false,
            };
            let Some(slot) = handles.get_mut(i) else {
                return false;
            };
            *slot = handle;
        }
        handles.get(instructions.len() - 1) == Some(&true)
    }

    /// Authored null clears a value independently of its storage representation.
    pub const fn source_nullable(self) -> bool {
        self.nullable()
            || matches!(
                self,
                Self::Color
                    | Self::Skin
                    | Self::Bg
                    | Self::Fill
                    | Self::Tint
                    | Self::Outline
                    | Self::TextShadow
                    | Self::TextOutline
                    | Self::TextDecoration
                    | Self::TextDecorationStyle
                    | Self::TextDecorationColor
                    | Self::TextDecorationThickness
                    | Self::TextUnderlineOffset
                    | Self::TextRenderMode
                    | Self::TextBoxTrim
                    | Self::Src
                    | Self::Image
                    | Self::DropShadow
                    | Self::BoxShadow
                    | Self::BackdropBlur
                    | Self::FilterBlur
                    | Self::AriaCurrent
                    | Self::TestId
                    | Self::LabelledBy
                    | Self::DescribedBy
                    | Self::ItemKey
                    | Self::Key
                    | Self::AriaValuenow
                    | Self::DragKind
                    | Self::DragHandle
                    | Self::DragPreview
                    | Self::TabIndex
                    | Self::Checked
                    | Self::Placeholder
                    | Self::EnsureVisibleKey
                    | Self::PixelSnap
                    | Self::VisibleCharsMode
                    | Self::ClipPath
                    | Self::MaxLines
                    | Self::RadiusTopStart
                    | Self::RadiusTopEnd
                    | Self::RadiusBottomStart
                    | Self::RadiusBottomEnd
                    | Self::Value
            )
    }

    /// Canonical ordinals shared by style parameters and the interned metric pool.
    pub const TEXT_STYLE_FIELDS: [BuiltinProp; 9] = {
        use BuiltinProp::*;
        [
            FontFamily,
            FontSize,
            FontWeight,
            LineHeight,
            FontStyle,
            FontNumeric,
            LetterSpacing,
            Lang,
            OverflowWrap,
        ]
    };

    /// Validate the nominal payload of a fixed-layout property after its type ID resolves.
    pub fn accepts_record_layout(
        self,
        count: u16,
        mut child: impl FnMut(u16) -> Option<u16>,
    ) -> bool {
        let count = usize::from(count);
        if self == Self::TextStyle {
            return count == Self::TEXT_STYLE_FIELDS.len()
                && Self::TEXT_STYLE_FIELDS.iter().enumerate().all(|(i, prop)| {
                    let actual = child(i as u16);
                    actual == prop.abi_type()
                        || (*prop == Self::LineHeight && actual == Some(crate::TY_LINE_HEIGHT_ID))
                });
        }
        self.record_fields().is_some_and(|fields| {
            count == fields.len()
                && fields
                    .iter()
                    .enumerate()
                    .all(|(i, &(_, ty))| child(i as u16) == Some(ty))
        })
    }

    /// Canonical wire ordinals for structured properties with fixed layouts.
    pub const fn record_fields(self) -> Option<&'static [(&'static str, u16)]> {
        use crate::{
            NULLABLE_TYPE_BIT as N, TY_BOOL_ID as B, TY_COLOR_ID as C, TY_LENGTH_ID as L,
            TY_RATIO_ID as R, TY_U64_ID as U,
        };
        Some(match self {
            Self::Border
            | Self::BorderStart
            | Self::BorderEnd
            | Self::BorderTop
            | Self::BorderBottom => &[("color", C | N), ("style", U | N), ("width", L | N)],
            Self::SplitScope => &[
                ("leaf_min", L),
                ("max_split", L),
                ("min_field", L),
                ("min_split", L),
                ("ratio", R),
            ],
            Self::TextShadow | Self::DropShadow => &[("blur", L), ("color", C), ("x", L), ("y", L)],
            Self::ScrollBounce => &scroll_bounce_record::FIELDS,
            Self::BoxShadow => &[
                ("blur", L),
                ("color", C),
                ("inset", B),
                ("offset_x", L),
                ("offset_y", L),
                ("spread", L),
            ],
            _ if matches!(self.domain(), PropertyDomain::Insets) => {
                &[("bottom", L), ("end", L), ("start", L), ("top", L)]
            }
            _ => return None,
        })
    }

    /// Sparse records retain only the supplied fields in their wire layout.
    pub const fn source_fields(self) -> Option<&'static [(&'static str, u16)]> {
        use crate::{TY_ANGLE_ID as A, TY_COLOR_ID as C, TY_LENGTH_ID as L, TY_NUMBER_ID as F};
        match self {
            Self::Outline => Some(&[("color", C), ("offset", L), ("width", L)]),
            Self::TextOutline => Some(&[("color", C), ("width", L)]),
            Self::Transform => Some(&[
                ("origin_x", F),
                ("origin_y", F),
                ("perspective", L),
                ("rotate", A),
                ("rotate_x", A),
                ("rotate_y", A),
                ("scale", F),
                ("scale_x", F),
                ("scale_y", F),
                ("skew_x", A),
                ("skew_y", A),
                ("x", L),
                ("y", L),
            ]),
            _ => self.record_fields(),
        }
    }
    /// Structured fields with tuple payloads, given in positional order.
    pub fn tuple_field(self, key: &str) -> Option<&'static [u16]> {
        match (self, key) {
            (Self::Transform, "pivot") => Some(&[crate::TY_RATIO_ID; 2]),
            _ => None,
        }
    }
    /// Closed field vocabulary for structured properties.
    pub fn field_keywords(self, key: &str) -> Option<&'static [&'static str]> {
        (key == "style" && self.field_type(key).is_some()).then_some(BorderStyleKeyword::NAMES)
    }
    /// Sources for a canonical inset slot. Overlapping spellings are ambiguous.
    pub fn inset_slots(key: &str) -> Option<&'static [usize]> {
        use insets_record::*;
        Some(match key {
            "top" => &[TOP],
            "bottom" => &[BOTTOM],
            "left" | "start" => &[START],
            "right" | "end" => &[END],
            "x" => &[START, END],
            "y" => &[TOP, BOTTOM],
            _ => return None,
        })
    }
    /// Source fields include aliases normalized before the fixed layout is emitted.
    pub fn field_type(self, key: &str) -> Option<u16> {
        use crate::{TY_LENGTH_ID as L, TY_RATIO_ID as R};
        match (self, key) {
            (_, "x" | "y" | "left" | "right") if self.domain() == PropertyDomain::Insets => Some(L),
            (Self::TextShadow, "offset_x" | "offset_y") => Some(L),
            (Self::SplitScope, "min_ratio" | "max_ratio") => Some(R),
            (Self::SplitScope, "min" | "max" | "tolerance" | "tab_min_width") => Some(L),
            _ => self
                .source_fields()?
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, ty)| *ty),
        }
    }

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
    pub const fn root_caps(self) -> u16 {
        use BuiltinProp::*;
        match self {
            TestId | Focusable | FocusMode | Autofocus => CAP_A11Y,
            StopPropagation => CAP_HIT,
            TypographyBoundary => CAP_TYPOGRAPHY,
            _ => self.mod_caps(),
        }
    }
    /// Default wire type including nullability. Records have no fixed ID.
    pub const fn abi_type(self) -> Option<u16> {
        match self.domain().abi_type() {
            Some(ty) if self.nullable() => Some(ty | crate::NULLABLE_TYPE_BIT),
            ty => ty,
        }
    }

    /// Whether a container's own query would feed back into its measured box.
    pub fn changes_container_box(self) -> bool {
        self == Self::Visible || (self.in_capability("Placement") && self != Self::ZIndex)
    }

    /// Whether a root forwarding capability includes this property.
    pub fn in_capability(self, name: &str) -> bool {
        let bit = match name {
            "Layout" => CAP_LAYOUT,
            "Placement" => CAP_PLACEMENT,
            "BoxLayout" => CAP_BOX_LAYOUT,
            "LayoutShared" => CAP_LAYOUT_SHARED,
            "Paint" => CAP_PAINT,
            "Composite" => CAP_COMPOSITE,
            "Typography" => CAP_TYPOGRAPHY,
            "Transform" => CAP_TRANSFORM,
            "A11y" => CAP_A11Y,
            "Motion" => CAP_MOTION,
            "Hit" => CAP_HIT,
            "Control" => CAP_CONTROL,
            "Surface" => CAP_SURFACE,
            _ => return false,
        };
        self.root_caps() & bit != 0
    }

    /// Returns `true` when this property is strictly allowed under `@mod override part`.
    #[must_use]
    pub const fn is_mod_allowed(self) -> bool {
        let caps = self.mod_caps();
        caps != 0 && (caps & !MOD_ALLOWED_CAPS) == 0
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
    /// Horizontal shear angle (`skew_x`).
    SkewX,
    /// Vertical shear angle (`skew_y`).
    SkewY,
    /// Rotation about the horizontal axis (`rotate_x`).
    RotateX,
    /// Rotation about the vertical axis (`rotate_y`).
    RotateY,
    /// Non-percent perspective distance (`perspective`).
    Perspective,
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
        Self::SkewX,
        Self::SkewY,
        Self::RotateX,
        Self::RotateY,
        Self::Perspective,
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
            Self::SkewX => "skew_x",
            Self::SkewY => "skew_y",
            Self::RotateX => "rotate_x",
            Self::RotateY => "rotate_y",
            Self::Perspective => "perspective",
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
            Self::SkewX => b".skew_x",
            Self::SkewY => b".skew_y",
            Self::RotateX => b".rotate_x",
            Self::RotateY => b".rotate_y",
            Self::Perspective => b".perspective",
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
            "skew_x" => Some(Self::SkewX),
            "skew_y" => Some(Self::SkewY),
            "rotate_x" => Some(Self::RotateX),
            "rotate_y" => Some(Self::RotateY),
            "perspective" => Some(Self::Perspective),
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
    pub const fn mod_cap(self) -> u16 {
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
            | Self::SkewX
            | Self::SkewY
            | Self::RotateX
            | Self::RotateY
            | Self::Perspective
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
    /// Line progression for display text.
    pub enum WritingModeKeyword {
        /// Horizontal lines from the top.
        HorizontalTb => "horizontal_tb",
        /// Vertical columns from the right.
        VerticalRl => "vertical_rl",
    }
}

define_keyword_enum! {
    /// Glyph orientation in vertical columns.
    pub enum TextOrientationKeyword {
        /// Turn Latin letters and numbers clockwise.
        Mixed => "mixed",
        /// Keep all glyphs upright.
        Upright => "upright",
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
    /// Closed keyword domain for `text_decoration`.
    pub enum TextDecorationKeyword {
        /// No decoration line.
        None => "none",
        /// Underline beneath baseline.
        Underline => "underline",
        /// Line through glyph centers.
        LineThrough => "line_through",
        /// Line above ascenders.
        Overline => "overline",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `text_decoration_style`.
    pub enum TextDecorationStyleKeyword {
        /// Continuous solid line.
        Solid => "solid",
        /// Sinusoidal wavy line.
        Wavy => "wavy",
        /// Dotted line.
        Dotted => "dotted",
        /// Dashed line.
        Dashed => "dashed",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `text_render_mode`.
    pub enum TextRenderModeKeyword {
        /// Select raster policy automatically from size and projection.
        Auto => "auto",
        /// Rasterize coverage at display resolution.
        Coverage => "coverage",
        /// Single-channel signed distance field.
        Sdf => "sdf",
        /// Multi-channel true signed distance field.
        Mtsdf => "mtsdf",
        /// Sample a crisp pixel grid with nearest-neighbor scaling.
        PixelCrisp => "pixel_crisp",
    }
}

define_keyword_enum! {
    /// Closed keyword domain for `text_box_trim`.
    pub enum TextBoxTrimKeyword {
        /// Apply optical cap-height trimming automatically for single-line control text.
        Auto => "auto",
        /// Keep standard font metrics without cap-height trimming.
        None => "none",
        /// Trim top to cap height and bottom to alphabetic baseline.
        CapAlphabetic => "cap_alphabetic",
        /// Trim top to cap height and preserve the standard bottom descent.
        CapBaseline => "cap_baseline",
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
        /// Truncate overflowing text with a trailing ellipsis.
        Ellipsis => "ellipsis",
        /// Keep both ends of overflowing text around a middle ellipsis.
        Middle => "middle",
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
    pub const VISIBILITY: &[&str] = &["always", "hover", "scrolling", "never"];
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
    Src,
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

const IMAGE_PROPERTIES: &[&str] = props![
    Src,
    Image,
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
    /// Expression lookup intrinsics (source spelling, signature, wire opcode).
    pub const LOOKUP_INTRINSICS: &'static [(&'static str, &'static str, u8)] = &[
        (
            "lookup",
            "(table: KeyedTable<K, V>?, key: K) -> V?",
            crate::OP_KEYED_LOOKUP,
        ),
        (
            "find_key",
            "(list: List<V>, field: .field, key: K) -> V?",
            crate::OP_BOUNDED_LOOKUP,
        ),
        (
            "contains",
            "(list: List<K>, key: K) -> Bool",
            crate::OP_BOUNDED_LOOKUP,
        ),
    ];

    /// All intrinsic properties, including element-specific bindings.
    pub const INTRINSICS: &'static [BuiltinProp] = BuiltinProp::ALL;

    /// Look up a source spelling through the shared authoring surface.
    pub fn intrinsic(name: &str) -> Option<BuiltinProp> {
        BuiltinProp::from_name(name)
    }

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
        ("image", IMAGE_PROPERTIES),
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
            "use `grid_lanes(dir: .row)` or `grid_lanes(dir: .col)`",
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
        ("offset_x", "use `offset_inline` for layout placement"),
        ("offset_y", "use `offset_block` for layout placement"),
        ("padding", "use pad for the padding shorthand"),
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
    pub(crate) name: &'static str,
    pub(crate) kind: &'static str,
    pub(crate) positional: bool,
    pub(crate) required: bool,
    pub(crate) keywords: &'static [&'static str],
    pub(crate) aliases: &'static [&'static str],
    pub(crate) keyword_list: bool,
    pub(crate) example: Option<&'static str>,
}

impl DirectiveArgument {
    /// Named argument key or the documentation name of a positional argument.
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// Authored type or expression category.
    pub const fn kind(&self) -> &'static str {
        self.kind
    }

    /// Whether the argument is positional.
    pub const fn is_positional(&self) -> bool {
        self.positional
    }

    /// Whether the argument is required.
    pub const fn is_required(&self) -> bool {
        self.required
    }

    /// Admitted dot-enum spellings without the leading dot.
    pub const fn keywords(&self) -> &'static [&'static str] {
        self.keywords
    }

    /// Additional accepted spellings retained by the compiler.
    pub const fn aliases(&self) -> &'static [&'static str] {
        self.aliases
    }

    /// Whether this keyword domain can also be used in a list.
    pub const fn keyword_list(&self) -> bool {
        self.keyword_list
    }

    /// Example for a domain whose values are not closed by the language.
    pub const fn example(&self) -> Option<&'static str> {
        self.example
    }

    /// Declares an optional argument addressed by name.
    #[must_use]
    pub const fn named(name: &'static str, kind: &'static str) -> Self {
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

    /// Marks a named argument as mandatory.
    #[must_use]
    pub const fn required(self) -> Self {
        Self {
            required: true,
            ..self
        }
    }

    /// Declares a required positional argument.
    #[must_use]
    pub const fn positional(name: &'static str, kind: &'static str) -> Self {
        Self {
            positional: true,
            ..Self::named(name, kind).required()
        }
    }

    /// Sets the accepted keyword spellings.
    #[must_use]
    pub const fn with_keywords(self, keywords: &'static [&'static str]) -> Self {
        Self { keywords, ..self }
    }

    /// Lists additional spellings recognized by the compiler.
    #[must_use]
    pub const fn with_aliases(self, aliases: &'static [&'static str]) -> Self {
        Self { aliases, ..self }
    }

    /// Allows the keyword domain to be used in a list.
    #[must_use]
    pub const fn with_keyword_list(self) -> Self {
        Self {
            keyword_list: true,
            ..self
        }
    }

    /// Supplies a sample value for an open domain.
    #[must_use]
    pub const fn with_example(self, example: &'static str) -> Self {
        Self {
            example: Some(example),
            ..self
        }
    }
}

/// A built-in directive and its language-defined attachment and argument contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectiveSchema {
    pub(crate) name: &'static str,
    pub(crate) target: DirectiveTarget,
    pub(crate) arguments: &'static [DirectiveArgument],
    pub(crate) description: &'static str,
}

impl DirectiveSchema {
    /// Declares a directive and its argument contract for a target.
    pub const fn new(
        name: &'static str,
        target: DirectiveTarget,
        arguments: &'static [DirectiveArgument],
        description: &'static str,
    ) -> Self {
        Self {
            name,
            target,
            arguments,
            description,
        }
    }

    /// Directive name without `@`.
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// Legal attachment target.
    pub const fn target(&self) -> DirectiveTarget {
        self.target
    }

    /// Positional and named parameters in signature order.
    pub const fn arguments(&self) -> &'static [DirectiveArgument] {
        self.arguments
    }

    /// Summary of the directive and any scope restrictions.
    pub const fn description(&self) -> &'static str {
        self.description
    }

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
            .with_keywords(ContainerAxisKeyword::NAMES)],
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
                .with_keywords(PortalSpaceKeyword::NAMES),
            Arg::named("clip", "PortalClip")
                .required()
                .with_keywords(PortalClipKeyword::NAMES)
                .with_aliases(&["surface"]),
            Arg::named("modal", "PortalModal")
                .required()
                .with_keywords(PortalModalKeyword::NAMES)
                .with_aliases(&["surface", "none"]),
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
            Arg::named("placement", "AnchorPlacement").with_keywords(AnchorPlacementKeyword::NAMES),
            Arg::named("collision", "AnchorCollision").with_keywords(AnchorCollisionKeyword::NAMES),
            Arg::named("behind", "AnchorBehind").with_keywords(AnchorBehindKeyword::NAMES),
            Arg::named("offscreen", "AnchorOffscreen")
                .with_keywords(AnchorOffscreenKeyword::NAMES)
                .with_aliases(&["visible", "clamp_rect", "clamp_ellipse"]),
            Arg::named("gap", "Length"),
            Arg::named("cross_offset", "Length"),
            Arg::named("margin", "Length"),
            Arg::named("size", "AnchorSize | List<AnchorSize>")
                .with_keywords(AnchorSizeKeyword::NAMES)
                .with_keyword_list(),
            Arg::named("fallback", "AnchorFallback").with_keywords(AnchorFallbackKeyword::NAMES),
            Arg::named("limit_shift", "Bool"),
            Arg::named("hide_when_clipped", "AnchorVisibility")
                .with_keywords(AnchorVisibilityKeyword::NAMES),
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
            Arg::named("direction", "AnimationDirection")
                .with_keywords(AnimDirectionKeyword::NAMES),
            Arg::named("fill", "AnimationFill").with_keywords(AnimFillKeyword::NAMES),
            Arg::named("phase", "AnimationPhase").with_keywords(AnimPhaseKeyword::NAMES),
            Arg::named("reduced_motion", "ReducedMotion")
                .with_keywords(AnimReducedMotionKeyword::NAMES),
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
            Arg::named("mode", "FlipMode").with_keywords(&["redraw", "scale"]),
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
                .with_keywords(FocusUnavailableKeyword::NAMES)
                .with_aliases(&["auto", "block"]),
            Arg::named("scope", "FocusScope")
                .with_keywords(FocusScopeKeyword::NAMES)
                .with_aliases(&["roving"]),
            Arg::named("remember", "Bool"),
            Arg::named("request", "Int"),
        ],
        description: "Configure focus navigation, scope, and optional restoration.",
    },
    DirectiveSchema {
        name: "input_seat",
        target: Target::Container,
        arguments: &[Arg::positional("seat", "SeatRole").with_example(".hud")],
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
                .with_keywords(ShortcutRouteKeyword::NAMES)
                .with_aliases(&["focus", "hover_then_focus"]),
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
    pub(crate) const ALL: [Self; 4] = [Self::View, Self::Env, Self::Container, Self::Scroll];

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
    pub(crate) root: QueryRoot,
    pub(crate) name: &'static str,
    pub(crate) slot: u16,
    pub(crate) type_id: u16,
    pub(crate) description: &'static str,
}

impl QueryField {
    /// Describes a typed field on a query root.
    pub const fn new(
        root: QueryRoot,
        name: &'static str,
        slot: u16,
        type_id: u16,
        description: &'static str,
    ) -> Self {
        Self {
            root,
            name,
            slot,
            type_id,
            description,
        }
    }

    /// Query namespace.
    pub const fn root(&self) -> QueryRoot {
        self.root
    }

    /// Field name without the namespace.
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// Operand slot in the namespace's token table or axis projection.
    pub const fn slot(&self) -> u16 {
        self.slot
    }

    /// Built-in type ID in the expression ABI.
    pub const fn type_id(&self) -> u16 {
        self.type_id
    }

    /// Meaning of the field and any availability constraint.
    pub const fn description(&self) -> &'static str {
        self.description
    }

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
    use super::PropertyDomain;
    use crate::{TY_BOOL_ID, TY_NUMBER_ID, TY_RATIO_ID};
    use std::ops::RangeInclusive;

    /// The authored length has no parent basis. Its wire representation is still Length.
    pub const MAX_OVERSCROLL_DOMAIN: PropertyDomain = PropertyDomain::NonPercentLength;

    /// All fields of the record are required when it is non-null.
    pub const FIELDS: [(&str, u16); 5] = [
        ("damping", TY_NUMBER_ID),
        ("enabled", TY_BOOL_ID),
        ("max_overscroll", crate::TY_LENGTH_ID),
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

pub(crate) const SIMPLE_CURVES: [&str; 5] =
    ["linear", "ease", "ease_in", "ease_out", "ease_in_out"];
pub(crate) const CUBIC_BEZIER: &str = "cubic_bezier";
pub(crate) const SPRING: &str = "spring";
pub(crate) const STEPS: &str = "steps";
pub(crate) const STEP_EDGES: [&str; 2] = ["start", "end"];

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
        [] => SIMPLE_CURVES.into_iter().any(named),
        [x1, y1, x2, y2] if named(CUBIC_BEZIER) => {
            number(x1, false, true)
                && number(x2, false, true)
                && number(y1, false, false)
                && number(y2, false, false)
        }
        [response, damping] if named(SPRING) => {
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
        [(TY_INT_ID, count), (TY_U64_ID, Some(edge))] if named(STEPS) => {
            count.is_none_or(|count| (1..=u64::from(u16::MAX)).contains(&count))
                && STEP_EDGES
                    .iter()
                    .any(|name| *edge == blake3_64(name.as_bytes()))
        }
        _ => false,
    }
}

/// Canonical field kind in the built-in 2D `@virtual` `VirtualCell<T>` record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtualCellFieldKind {
    /// Zero-based row or column index (`Int`).
    Int,
    /// Stable public row or column key (`RowKey` / `u64`).
    RowKey,
    /// Band region name (`"corner"`, `"column_header"`, `"row_header"`, `"body"`).
    Region,
    /// Generic cell payload (`T`).
    Payload,
}

/// Canonical alphabetically ordered fields of the built-in `VirtualCell<T>` record.
///
/// Shared as the single source of truth across Sema, compiler ABI lowering,
/// `fret-data` type tables, and runtime 2D virtual cell projection.
pub const VIRTUAL_CELL_FIELDS: [(&str, VirtualCellFieldKind); 6] = [
    ("col_index", VirtualCellFieldKind::Int),
    ("col_key", VirtualCellFieldKind::RowKey),
    ("region", VirtualCellFieldKind::Region),
    ("row_index", VirtualCellFieldKind::Int),
    ("row_key", VirtualCellFieldKind::RowKey),
    ("value", VirtualCellFieldKind::Payload),
];

/// Authored border fields and the atomic root properties they write.
pub fn border_fields(key: &str) -> Option<[(&'static str, &'static str); 3]> {
    let (width, color) = match key {
        "border" => ("border_width", "border_color"),
        "border_start" => ("border_start_width", "border_start_color"),
        "border_end" => ("border_end_width", "border_end_color"),
        "border_top" => ("border_top_width", "border_top_color"),
        "border_bottom" => ("border_bottom_width", "border_bottom_color"),
        _ => return None,
    };
    Some([
        ("color", color),
        ("style", "border_style"),
        ("width", width),
    ])
}

/// Independent leaves assigned by a root property, with aliases canonicalized.
pub fn root_atoms(key: &str) -> impl Iterator<Item = &str> {
    root_keys(key).filter(|atom| *atom == "self_align" || root_keys(atom).nth(1).is_none())
}

/// The authored property and all subordinate properties it can assign.
/// A border record may be projected field by field before this expansion.
pub fn root_keys(key: &str) -> impl Iterator<Item = &str> {
    fn children(key: &str) -> &'static [&'static str] {
        match key {
            "border_width" => &[
                "border_x_width",
                "border_y_width",
                "border_start_width",
                "border_end_width",
                "border_left_width",
                "border_right_width",
                "border_top_width",
                "border_bottom_width",
            ],
            "border_x_width" => &[
                "border_start_width",
                "border_end_width",
                "border_left_width",
                "border_right_width",
            ],
            "border_y_width" => &["border_top_width", "border_bottom_width"],
            "pad" | "padding" => &[
                "pad_x",
                "pad_y",
                "pad_start",
                "pad_end",
                "pad_top",
                "pad_bottom",
            ],
            "pad_x" => &["pad_start", "pad_end"],
            "pad_y" => &["pad_top", "pad_bottom"],
            "margin" => &[
                "margin_x",
                "margin_y",
                "margin_start",
                "margin_end",
                "margin_top",
                "margin_bottom",
            ],
            "margin_x" => &["margin_start", "margin_end"],
            "margin_y" => &["margin_top", "margin_bottom"],
            "inset" => &["inset_top", "inset_bottom", "inset_start", "inset_end"],
            "gap" => &["gap_x", "gap_y", "row_gap", "column_gap"],
            "gap_x" => &["column_gap"],
            "gap_y" => &["row_gap"],
            "size" => &["w", "h"],
            "overflow" => &["overflow_x", "overflow_y"],
            "self_align" => &["self_align_y", "self_cross_align"],
            "self_align_y" => &["self_align", "self_cross_align"],
            "self_cross_align" => &["self_align_y", "self_align"],
            "radius" => &[
                "radius_top_start",
                "radius_top_end",
                "radius_bottom_start",
                "radius_bottom_end",
            ],
            "radius_start" => &["radius_top_start", "radius_bottom_start"],
            "radius_end" => &["radius_top_end", "radius_bottom_end"],
            "radius_top" => &["radius_top_start", "radius_top_end"],
            "radius_bottom" => &["radius_bottom_start", "radius_bottom_end"],
            _ => &[],
        }
    }
    std::iter::once(key)
        .chain(children(key).iter().copied())
        .chain(
            border_fields(key)
                .into_iter()
                .flatten()
                .flat_map(|(_, atom)| std::iter::once(atom).chain(children(atom).iter().copied())),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_bits_are_stable_on_the_wire() {
        assert_eq!(CAP_PLACEMENT, 0x0001);
        assert_eq!(CAP_PAINT, 0x0002);
        assert_eq!(CAP_COMPOSITE, 0x0004);
        assert_eq!(CAP_TYPOGRAPHY, 0x0008);
        assert_eq!(CAP_TRANSFORM, 0x0010);
        assert_eq!(CAP_MOTION, 0x0020);
        assert_eq!(CAP_A11Y, 0x0040);
        assert_eq!(CAP_HIT, 0x0080);
        assert_eq!(CAP_BOX_LAYOUT, 0x0100);
        assert_eq!(CAP_LAYOUT_SHARED, 0x0200);
        assert_eq!(CAP_LAYOUT, 0x0301);
        assert_eq!(CAP_SURFACE, 0x033F);
        assert_eq!(CAP_CONTROL, 0x03FF);
        assert_eq!(MOD_ALLOWED_CAPS, 0x003E);
    }

    #[test]
    fn virtual_cell_fields_are_strictly_sorted() {
        assert!(
            VIRTUAL_CELL_FIELDS
                .windows(2)
                .all(|w| matches!(w, [a, b] if a.0 < b.0))
        );
    }

    #[test]
    fn host_domains_reject_incompatible_wire_values() {
        use crate::*;
        assert!(!BuiltinProp::Min.accepts_abi("row", TY_LENGTH_ID));
        assert!(BuiltinProp::Min.accepts_abi("slider", TY_INT_ID));
        assert!(!BuiltinProp::Max.accepts_abi("slider", TY_LENGTH_ID));
        assert!(BuiltinProp::Text.accepts_abi("rich_text", TY_RICH_TEXT_ID));
        assert!(!BuiltinProp::Text.accepts_abi("rich_text", TY_BOOL_ID));
        assert!(!BuiltinProp::Gap.accepts_abi("row", TY_NULL_LITERAL));
        assert!(!BuiltinProp::ZIndex.accepts_abi("row", TY_BOOL_ID));
        assert!(BuiltinProp::Color.accepts_abi("row", TY_NULL_LITERAL));
        for prop in [
            BuiltinProp::Src,
            BuiltinProp::Image,
            BuiltinProp::Texture,
            BuiltinProp::FallbackTexture,
        ] {
            for ty in [
                TY_ASSET_IMAGE_ID,
                TY_ASSET_IMAGE_ID | NULLABLE_TYPE_BIT,
                TY_STRING_ID,
                TY_STRING_ID | NULLABLE_TYPE_BIT,
                TY_NULL_LITERAL,
            ] {
                assert!(prop.accepts_abi("image", ty), "{prop:?} {ty}");
            }
            assert!(!prop.accepts_abi("image", TY_INT_ID));
            assert!(!prop.accepts_abi("image", TY_BOOL_ID));
        }
        assert!(BuiltinProp::TextBoxTrim.accepts_abi("text", TY_U64_ID));
        assert!(BuiltinProp::TextBoxTrim.accepts_abi("text", TY_U64_ID | NULLABLE_TYPE_BIT));
        assert!(BuiltinProp::TextBoxTrim.accepts_abi("text", TY_NULL_LITERAL));
        assert!(!BuiltinProp::TextBoxTrim.accepts_abi("text", TY_STRING_ID));
    }

    #[test]
    fn optional_bool_ports_are_limited_to_their_controllers() {
        use crate::*;
        for (prop, controller) in [
            (BuiltinProp::Open, "Select"),
            (BuiltinProp::Open, "Combobox"),
            (BuiltinProp::Open, "Autocomplete"),
            (BuiltinProp::Open, "Menu"),
            (BuiltinProp::SafeCorridor, "Menu"),
            (BuiltinProp::SafeCorridor, "ContextMenu"),
        ] {
            let optional = TY_BOOL_ID | NULLABLE_TYPE_BIT;
            assert!(!prop.accepts_abi("col", optional));
            assert!(!prop.accepts_binding("col", None, optional, &[]));
            assert!(!prop.accepts_binding("col", Some("Button"), optional, &[]));
            assert!(prop.accepts_binding("col", Some(controller), optional, &[]));
            assert!(!prop.accepts_binding(
                "col",
                Some(controller),
                TY_INT_ID | NULLABLE_TYPE_BIT,
                &[]
            ));
        }
    }

    #[test]
    fn forwarded_open_requires_a_direct_optional_bool_parameter() {
        use crate::*;
        let ops = [OP_LOAD_PARAM, 128, 0, 0, 0, 0, 0, 0];
        let ty = TY_BOOL_ID | NULLABLE_TYPE_BIT;
        assert!(BuiltinProp::Open.accepts_forwarded_param(ty, &ops));
        assert!(!BuiltinProp::Open.accepts_binding("col", None, ty, &ops));
        assert!(!BuiltinProp::Open.accepts_forwarded_param(ty, &[0; 8]));
        assert!(!BuiltinProp::Open.accepts_forwarded_param(TY_INT_ID | NULLABLE_TYPE_BIT, &ops));
        assert!(!BuiltinProp::Disabled.accepts_forwarded_param(ty, &ops));
    }

    #[test]
    fn every_property_domain_checks_its_wire_type() {
        use crate::*;
        use PropertyDomain as D;
        for &prop in BuiltinProp::ALL {
            let valid = match prop.domain() {
                D::Skin | D::Cursor | D::Key => TY_U64_ID,
                D::Toggle => TY_BOOL_ID,
                D::Paint => TY_COLOR_ID,
                D::References => TY_STRING_ID,
                D::Record | D::Tracks | D::Shadows | D::TextStyle => FIRST_NOMINAL_TYPE_ID,
                D::Contextual => match prop {
                    BuiltinProp::DragHandle => TY_BOOL_ID,
                    BuiltinProp::ClipPath => FIRST_NOMINAL_TYPE_ID,
                    _ => TY_STRING_ID,
                },
                D::Bool => TY_BOOL_ID,
                D::Int => TY_INT_ID,
                D::U64 | D::Keyword => TY_U64_ID,
                D::Number | D::Opacity => TY_NUMBER_ID,
                D::Length
                | D::NonPercentLength
                | D::UpperBound
                | D::Radius
                | D::Insets
                | D::Tolerance => TY_LENGTH_ID,
                D::Size => TY_SIZE_SPEC_ID,
                D::Angle => TY_ANGLE_ID,
                D::Duration => TY_DURATION_ID,
                D::Ratio => TY_RATIO_ID,
                D::RatioScale => TY_RATIO_SCALE_ID,
                D::Color => TY_COLOR_ID,
                D::Gradient => TY_GRADIENT_ID,
                D::RichText => TY_RICH_TEXT_ID,
                D::String => TY_STRING_ID,
                D::AssetIcon => TY_ASSET_ICON_ID,
                D::AssetImage => TY_ASSET_IMAGE_ID,
            };
            let invalid = if matches!(prop.domain(), D::Size) {
                TY_BOOL_ID
            } else {
                TY_SIZE_SPEC_ID
            };
            let host = if matches!(prop, BuiltinProp::Min | BuiltinProp::Max) {
                "slider"
            } else {
                "frame"
            };
            assert!(prop.accepts_abi(host, valid), "{prop:?}");
            assert!(!prop.accepts_abi(host, invalid), "{prop:?}");
            assert!(
                !prop.accepts_abi(host, invalid | NULLABLE_TYPE_BIT),
                "{prop:?}"
            );
            for ty in [valid | NULLABLE_TYPE_BIT, TY_NULL_LITERAL] {
                assert_eq!(
                    prop.accepts_abi(host, ty),
                    prop.source_nullable(),
                    "{prop:?} {ty}"
                );
            }
        }
        assert!(!BuiltinProp::Mask.accepts_binding("col", None, TY_BOOL_ID, &[]));
        assert!(BuiltinProp::Mask.accepts_binding("col", Some("PinInput"), TY_BOOL_ID, &[]));
        assert!(!BuiltinProp::Align.accepts_binding("col", None, TY_STRING_ID, &[]));
        assert!(BuiltinProp::Align.accepts_binding("col", Some("Tooltip"), TY_STRING_ID, &[]));
    }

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
        check_enum!(WritingModeKeyword);
        check_enum!(TextOrientationKeyword);
        check_enum!(TextAlignKeyword);
        check_enum!(FontStyleKeyword);
        check_enum!(FontNumericKeyword);
        check_enum!(OverflowWrapKeyword);
        check_enum!(TypographyBoundaryKeyword);
        check_enum!(TextRenderModeKeyword);
        check_enum!(TextBoxTrimKeyword);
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
        assert_eq!(BuiltinProp::Inset.mod_caps(), CAP_PLACEMENT);
        assert_eq!(BuiltinProp::RowGap.mod_caps(), CAP_BOX_LAYOUT);
        assert_eq!(BuiltinProp::ColumnGap.mod_caps(), CAP_BOX_LAYOUT);
    }
}

#[cfg(test)]
mod layout_capabilities {
    use super::*;
    #[test]
    fn exact_layout_partition() {
        let groups = [
            (
                CAP_PLACEMENT,
                "w h size aspect_ratio display z_index self_align self_align_x self_align_y self_cross_align anchor offset_inline offset_block grid_col grid_row col_span row_span margin margin_x margin_y margin_start margin_end margin_top margin_bottom inset inset_start inset_end inset_top inset_bottom len",
            ),
            (
                CAP_BOX_LAYOUT,
                "wrap align align_x align_y distribute cross_stretch pad pad_x pad_y pad_start pad_end pad_top pad_bottom gap gap_x gap_y row_gap column_gap border_width border_x_width border_y_width border_start_width border_end_width border_left_width border_right_width border_top_width border_bottom_width dir axis reverse cols rows dense fit_tolerance min_lines",
            ),
            (
                CAP_LAYOUT_SHARED,
                "hud_scale overflow overflow_x overflow_y overscroll scroll_bounce direction split_scope safe_area ensure_visible_key",
            ),
            (
                CAP_BOX_LAYOUT | CAP_PAINT,
                "border border_start border_end border_top border_bottom",
            ),
        ];
        let expected: std::collections::BTreeMap<_, _> = groups
            .into_iter()
            .flat_map(|(bits, names)| names.split_whitespace().map(move |key| (key, bits)))
            .collect();
        let actual: std::collections::BTreeMap<_, _> = BuiltinProp::ALL
            .iter()
            .filter(|prop| prop.mod_caps() & CAP_LAYOUT != 0)
            .map(|prop| (prop.as_str(), prop.mod_caps()))
            .collect();
        assert_eq!(expected.len(), 80);
        assert_eq!(BuiltinProp::from_name("padding"), None);
        assert_eq!(expected, actual);
        for prop in BuiltinProp::ALL {
            assert_eq!(
                prop.in_capability("Placement"),
                prop.root_caps() & CAP_PLACEMENT != 0
            );
            assert_eq!(
                prop.in_capability("BoxLayout"),
                prop.root_caps() & CAP_BOX_LAYOUT != 0
            );
        }
    }
}

#[test]
fn root_shorthands_follow_alignment_and_overflow_writes() {
    use std::collections::BTreeSet;
    assert_eq!(root_keys("align").collect::<Vec<_>>(), ["align"]);
    assert_eq!(
        root_keys("overflow").collect::<Vec<_>>(),
        ["overflow", "overflow_x", "overflow_y"]
    );
    let aliases = ["self_align", "self_align_y", "self_cross_align"];
    for name in aliases {
        assert_eq!(
            root_keys(name).collect::<BTreeSet<_>>(),
            BTreeSet::from(aliases)
        );
    }
    assert_eq!(
        root_keys("self_align_x").collect::<Vec<_>>(),
        ["self_align_x"]
    );
}
