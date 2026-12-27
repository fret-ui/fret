//! Authored node properties and payloads from the v1 primitive and controller contracts.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::{
    expr::{branch, constant, string_expr, unary},
    types::{Ty, base, nullable, optional},
};
use crate::emit::dag::{Expr, ExprKind};
use fret_loader::{schema::*, *};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RootController {
    Native(Controller),
    Host,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct NodeProperties {
    element: &'static [&'static str],
    pub(crate) controller: Option<Controller>,
    pub(crate) closed: bool,
}

impl NodeProperties {
    pub(crate) fn for_node(tag: &str, wrapped: Option<RootController>) -> Self {
        let element = element_properties(tag);
        let controller = match wrapped {
            Some(RootController::Native(controller)) => Some(controller),
            Some(RootController::Host) | None => Controller::for_tag(tag),
        };
        Self {
            element: element.unwrap_or_default(),
            controller,
            closed: match wrapped {
                Some(RootController::Host) => controller.is_some(),
                _ => element.is_some() || controller.is_some(),
            },
        }
    }

    pub(crate) const STYLES: Self = Self {
        element: AuthoringSchema::STYLE_PROPERTIES,
        controller: None,
        closed: true,
    };

    pub(crate) fn accepts(self, name: &str) -> bool {
        if let Some(control) = self.controller {
            if control.property(name).is_some() {
                return true;
            }
            if control == Controller::ScrollBar && matches!(name, "min" | "max") {
                return false;
            }
        }
        common_property(name) || self.element.contains(&name)
    }
}

/// Closed built-in element-specific property sets accepted by `@fret(1)`.
pub const ELEMENT_PROPERTIES: &[(&str, &[&str])] = AuthoringSchema::ELEMENT_PROPERTIES;

pub(crate) fn element_properties(tag: &str) -> Option<&'static [&'static str]> {
    let canonical = match tag {
        "scroll" | "scroll-view" => "scroll_view",
        "rich" => "rich_text",
        "canvas" | "render-slot" => "render_slot",
        "button" | "TextInput" | "text_input" | "text-input" | "TextArea" | "text_area"
        | "text-area" => return Some(&[]),
        tag => tag,
    };
    AuthoringSchema::element_properties(canonical)
}

/// Closed built-in property set accepted on all native `@fret(1)` nodes.
pub const COMMON_PROPERTIES: &[&str] = AuthoringSchema::COMMON_PROPERTIES;

pub(crate) fn radius(name: &str) -> bool {
    matches!(
        name,
        "radius"
            | "radius_top_start"
            | "radius_top_end"
            | "radius_bottom_start"
            | "radius_bottom_end"
            | "radius_start"
            | "radius_end"
            | "radius_top"
            | "radius_bottom"
    )
}
fn common_property(name: &str) -> bool {
    radius(name) || COMMON_PROPERTIES.contains(&name)
}

/// Reports whether a known native tag admits a property, or `None` for other tags.
pub fn native_property_allowed(tag: &str, property: &str) -> Option<bool> {
    native_property_allowed_for(tag, None, property)
}

/// Reports whether a known native tag admits a property under an optional wrapped controller,
/// or `None` when the surface is open.
pub(crate) fn native_property_allowed_for(
    tag: &str,
    wrapped: Option<RootController>,
    property: &str,
) -> Option<bool> {
    let property = match property {
        "translate_x" => "x",
        "translate_y" => "y",
        other => other,
    };
    let properties = NodeProperties::for_node(tag, wrapped);
    properties.closed.then(|| properties.accepts(property))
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

/// Closed dot-enum domains for built-in style, layout, media, and semantics properties.
pub const BUILTIN_PROPERTY_KEYWORDS: &[(&str, &[&str])] = &[
    ("display", DisplayKeyword::NAMES),
    ("bg_clip", BgClipKeyword::NAMES),
    ("border_style", BorderStyleKeyword::NAMES),
    ("direction", DirectionKeyword::NAMES),
    ("overflow", OverflowKeyword::NAMES),
    ("overflow_x", OverflowKeyword::NAMES),
    ("overflow_y", OverflowKeyword::NAMES),
    ("overscroll", OverscrollKeyword::NAMES),
    ("dir", FlowDirKeyword::NAMES),
    ("wrap", FlexWrapKeyword::NAMES),
    ("fit_tolerance", &["infinite"]),
    ("axis", ScrollAxisKeyword::NAMES),
    ("align", AlignItemsKeyword::NAMES),
    ("align_x", AlignAxisKeyword::NAMES),
    ("align_y", AlignAxisKeyword::NAMES),
    ("distribute", DistributeKeyword::NAMES),
    ("self_align", SelfAlignKeyword::NAMES),
    ("self_align_x", SelfAlignKeyword::NAMES),
    ("self_align_y", SelfAlignKeyword::NAMES),
    ("self_cross_align", SelfAlignKeyword::NAMES),
    ("anchor", AnchorKeyword::NAMES),
    ("blend_mode", BlendModeKeyword::NAMES),
    ("mask", MaskKeyword::NAMES),
    ("isolation", IsolationKeyword::NAMES),
    ("text_align", TextAlignKeyword::NAMES),
    ("font_style", FontStyleKeyword::NAMES),
    ("font_numeric", FontNumericKeyword::NAMES),
    ("overflow_wrap", OverflowWrapKeyword::NAMES),
    ("typography_boundary", TypographyBoundaryKeyword::NAMES),
    ("visible_chars_mode", VisibleCharsModeKeyword::NAMES),
    ("hit", HitKeyword::NAMES),
    ("focus_mode", FocusModeKeyword::NAMES),
    ("focusable", FocusModeKeyword::NAMES),
    ("fit", FitKeyword::NAMES),
    ("pixel_snap", PixelSnapKeyword::NAMES),
    ("sampling", SamplingKeyword::NAMES),
    ("nine_slice_x", NineSliceAxisKeyword::NAMES),
    ("nine_slice_y", NineSliceAxisKeyword::NAMES),
    ("a11y", A11yModeKeyword::NAMES),
    ("role", ROLE_CASES),
    ("a11y_role", ROLE_CASES),
    ("a11y_live", LiveRegionKeyword::NAMES),
    ("aria_live", LiveRegionKeyword::NAMES),
    ("aria_orientation", &["horizontal", "vertical"]),
    ("aria_sort", &["none", "ascending", "descending", "other"]),
    (
        "aria_current",
        &["page", "step", "location", "date", "time"],
    ),
    ("cursor", CURSOR_CASES),
    (
        "ime_purpose",
        &[
            "normal", "password", "number", "decimal", "email", "url", "phone", "search",
        ],
    ),
    (
        "input_mode",
        &[
            "text", "numeric", "decimal", "search", "email", "url", "none",
        ],
    ),
    (
        "enter_key_hint",
        &["enter", "done", "go", "next", "search", "send"],
    ),
    ("drag_effect", DragEffectKeyword::NAMES),
    ("drop_zones", DropZonesKeyword::NAMES),
    ("touch_action", TouchActionKeyword::NAMES),
    ("layer", LayerKeyword::NAMES),
    ("safe_area", SafeAreaKeyword::NAMES),
    ("fill_rule", FillRuleKeyword::NAMES),
    ("stroke_linecap", StrokeLineCapKeyword::NAMES),
    ("stroke_linejoin", StrokeLineJoinKeyword::NAMES),
    ("truncate", TruncateKeyword::NAMES),
];

pub(crate) fn builtin_property_keywords(name: &str) -> Option<&'static [&'static str]> {
    BUILTIN_PROPERTY_KEYWORDS
        .iter()
        .find_map(|&(prop, cases)| (prop == name).then_some(cases))
}

/// Placement of a property on the frozen v1 authoring surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertyAuthoringContext {
    /// A direct property on a node.
    Node,
    /// A property in a node's `when` block.
    ConditionalNode,
    /// A property in a skin or Mod override.
    Skin,
}

/// Lists the built-in value keywords admitted for a property in this context.
/// Pass the resolved built-in tag key when known. Unrecognized tags use common properties.
/// Returns `None` for a property without a keyword domain and an empty list for
/// a keyword property the tag does not accept.
pub fn property_keywords(
    tag: Option<&str>,
    property: &str,
    context: PropertyAuthoringContext,
) -> Option<&'static [&'static str]> {
    use PropertyAuthoringContext::{Node, Skin};
    const STYLE_DISPLAY: &[&str] = &[DisplayKeyword::Auto.as_str(), DisplayKeyword::None.as_str()];
    const STATIC_OVERFLOW: &[&str] = &[
        OverflowKeyword::Visible.as_str(),
        OverflowKeyword::Clip.as_str(),
    ];
    let tag = tag.unwrap_or_default();
    let props = if context == Skin {
        NodeProperties::STYLES
    } else {
        NodeProperties::for_node(tag, None)
    };
    let keywords: &[&str] = match property {
        "dir" if tag == "grid_lanes" => GridLanesDirKeyword::NAMES,
        "w" => &["auto", "fill", "fit", "split_lead"],
        "h" | "size" | "len" => &["auto", "fill", "fit"],
        "display" if context != Node => STYLE_DISPLAY,
        "overflow" | "overflow_x" | "overflow_y"
            if context == Skin || !matches!(tag, "scroll_view" | "scroll") =>
        {
            STATIC_OVERFLOW
        }
        _ => match props
            .controller
            .and_then(|controller| controller.property(property))
        {
            Some(NativeProperty::Keyword(keywords)) => keywords,
            _ => builtin_property_keywords(property)?,
        },
    };
    Some(if props.accepts(property) {
        keywords
    } else {
        &[]
    })
}

/// Legacy or misspelled controller configuration names commonly authored as `out` ports.
pub(crate) fn controller_stale_config_alias(
    control: Controller,
    name: &str,
) -> Option<&'static str> {
    match (control, name) {
        (Controller::HoldButton, "cancel_distance") => Some("cancel_threshold"),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Controller {
    Button,
    HoldButton,
    TextEdit,
    Toggle,
    Switch,
    Checkbox,
    CheckboxGroup,
    RadioGroup,
    ToggleGroup,
    Toolbar,
    Field,
    Fieldset,
    Form,
    PinInput,
    Slider,
    Rating,
    DragNumber,
    Meter,
    ScrollBar,
    ScrollArea,
    SplitPane,
    ResizablePanelGroup,
    Listbox,
    Select,
    Combobox,
    Autocomplete,
    CommandPalette,
    Collapsible,
    Accordion,
    Tabs,
    Menu,
    MenuBar,
    MenuItem,
    MenuItemCheckbox,
    MenuItemRadio,
    RadialMenu,
    Overlay,
    EdgeOverlay,
    ToastViewport,
    TreeView,
    Carousel,
    Typewriter,
    SlotTransfer,
    Sortable,
    InputCapture,
}

pub(crate) enum NativeOutput {
    Scalar(Ty),
    NullableList(Ty),
}

impl NativeOutput {
    pub(crate) fn catalog(kind: &str) -> Option<Self> {
        let scalar = |name: &str| {
            super::types::builtin(name.trim_end_matches('?')).map(|ty| {
                if name.ends_with('?') {
                    nullable(ty)
                } else {
                    ty
                }
            })
        };
        if let Some(inner) = kind
            .strip_prefix("List<")
            .and_then(|s| s.strip_suffix(">?"))
        {
            scalar(inner).map(Self::NullableList)
        } else {
            scalar(kind).map(Self::Scalar)
        }
    }
}

// Keep the ABI keyword order when providing nominal types to the HIR checker.
const PRESENTATION: &[&str] = &["modal", "inline", "embedded"];
pub(crate) const CONTROLLER_ENUMS: &[(&str, &str)] = &[
    ("orientation", "Orientation"),
    ("side", "AnchorSide"),
    ("align", "AnchorAlign"),
    ("snap_align", "AnchorAlign"),
    ("placement", "Placement"),
    ("value_unit", "ValueUnit"),
    ("collision", "Collision"),
    ("activation", "Activation"),
    ("visibility", "Visibility"),
    ("pattern", "Pattern"),
    ("selection_fallback", "SelectionFallback"),
    ("keep_lifecycle", "KeepLifecycle"),
    ("indicator_space", "IndicatorSpace"),
    ("cue_haptic", "CueHaptic"),
    ("swipe_direction", "SwipeDirection"),
    ("selection_mode", "SelectionMode"),
    ("collision_detection", "CollisionDetection"),
    ("displacement", "Displacement"),
    ("presentation", "Presentation"),
    ("input_mode", "TextInputMode"),
];
pub(crate) fn controller_enum(key: &str) -> Option<&'static str> {
    CONTROLLER_ENUMS
        .iter()
        .find_map(|&(k, n)| (k == key).then_some(n))
}
pub(crate) fn controller_cases(name: &str) -> Option<&'static [&'static str]> {
    let &(key, _) = CONTROLLER_ENUMS.iter().find(|(_, n)| *n == name)?;
    if key == "input_mode" {
        return builtin_property_keywords(key);
    }
    if key == "presentation" {
        return Some(PRESENTATION);
    }
    CONTROLLER_KEYWORDS
        .iter()
        .find_map(|&(k, cases)| (k == key).then_some(cases))
}

impl Controller {
    pub(crate) fn for_node_tag(tag: &str) -> Option<Self> {
        if tag.contains("::") || tag.bytes().any(|byte| byte.is_ascii_uppercase()) {
            return None;
        }
        Self::for_tag(tag)
    }

    pub(crate) fn for_tag(tag: &str) -> Option<Self> {
        use Controller::*;
        let explicit = tag.starts_with("headless::");
        let tag = tag.strip_prefix("headless::").unwrap_or(tag);
        Some(match tag {
            "Button" | "button" | "base_button" => Button,
            "HoldButton" | "hold_button" => HoldButton,
            "TextInput" | "text_input" | "text-input" | "TextArea" | "text_area" | "text-area" => {
                TextEdit
            }
            "Toggle" | "toggle" => Toggle,
            "Switch" | "switch" => Switch,
            "Checkbox" | "checkbox" => Checkbox,
            "CheckboxGroup" | "checkbox_group" => CheckboxGroup,
            "RadioGroup" | "radio_group" => RadioGroup,
            "ToggleGroup" | "toggle_group" => ToggleGroup,
            "Toolbar" | "toolbar" => Toolbar,
            "Field" | "field" => Field,
            "Fieldset" | "fieldset" => Fieldset,
            "Form" | "form" => Form,
            "PinInput" | "pin_input" => PinInput,
            "Slider" | "slider" => Slider,
            "Rating" | "rating" => Rating,
            "DragNumber" | "drag_number" => DragNumber,
            "meter" => Meter,
            "Meter" if explicit => Meter,
            "ScrollBar" | "scroll_bar" => ScrollBar,
            "ScrollArea" | "scroll_area" => ScrollArea,
            "SplitPane" | "split_pane" => SplitPane,
            "ResizablePanelGroup" | "resizable_panel_group" => ResizablePanelGroup,
            "Listbox" | "listbox" => Listbox,
            "Select" | "select" => Select,
            "Combobox" | "combobox" => Combobox,
            "Autocomplete" | "autocomplete" => Autocomplete,
            "CommandPalette" | "command_palette" => CommandPalette,
            "Collapsible" | "collapsible" => Collapsible,
            "Accordion" | "accordion" => Accordion,
            "Tabs" | "tabs" => Tabs,
            "Menu" | "menu" | "ContextMenu" | "context_menu" => Menu,
            "MenuBar" | "menu_bar" => MenuBar,
            "MenuItem" | "menu_item" => MenuItem,
            "MenuItemCheckbox" | "menu_item_checkbox" => MenuItemCheckbox,
            "MenuItemRadio" | "menu_item_radio" => MenuItemRadio,
            "RadialMenu" | "radial_menu" => RadialMenu,
            "Dialog" | "dialog" | "AlertDialog" | "alert_dialog" | "Popover" | "popover"
            | "Tooltip" | "tooltip" | "HoverCard" | "hover_card" => Overlay,
            "Sheet" | "sheet" | "Drawer" | "drawer" => EdgeOverlay,
            "ToastViewport" | "toast_viewport" => ToastViewport,
            "TreeView" | "tree_view" => TreeView,
            "Carousel" | "carousel" => Carousel,
            "Typewriter" | "typewriter" => Typewriter,
            "SlotTransfer" | "slot_transfer" => SlotTransfer,
            "Sortable" | "sortable" => Sortable,
            "InputCapture" | "input_capture" => InputCapture,
            _ => return None,
        })
    }

    pub(crate) fn output_type(self, name: &str) -> Option<NativeOutput> {
        use Controller::*;
        let ty = match (self, name) {
            (Toggle | Switch | MenuItemCheckbox | MenuItemRadio, "value")
            | (
                Collapsible | Menu | Overlay | EdgeOverlay | Select | Combobox | Autocomplete
                | CommandPalette,
                "open",
            )
            | (ToastViewport, "expanded")
            | (Carousel, "can_prev" | "can_next") => TY_BOOL_ID,
            (ToastViewport, "slot_tones") => return Some(NativeOutput::NullableList(TY_STRING_ID)),
            (Combobox, "selected_labels") => {
                return Some(NativeOutput::NullableList(nullable(TY_STRING_ID)));
            }
            (Field | PinInput | InputCapture | RadialMenu, "value") => nullable(TY_STRING_ID),
            (Carousel, "page") => nullable(TY_INT_ID),
            (Carousel, "page_count") => TY_INT_ID,
            (Rating | Meter | ScrollBar | SplitPane | DragNumber, "value") => TY_NUMBER_ID,
            _ => return None,
        };
        Some(NativeOutput::Scalar(ty))
    }

    pub(crate) fn property(self, property: &str) -> Option<NativeProperty> {
        // Authored types for the Base control descriptors. Unit-bearing forms
        // follow the authoring coercions applied before the controller reads them.
        use Controller::*;
        use NativeProperty::{Any, Exact, Keyword, NumberList, Scalar, ScalarOr, Style};
        Some(match (self, property) {
            (
                Slider | Checkbox | CheckboxGroup | RadioGroup | ToggleGroup | Listbox | Select
                | Combobox | Autocomplete | Accordion | Tabs | TreeView,
                "value" | "default_value",
            )
            | (ResizablePanelGroup, "panels" | "value" | "default_value")
            | (Carousel, "page" | "default_page")
            | (SlotTransfer | Sortable, "preview_target")
            | (Combobox | Autocomplete | CommandPalette, "results_revision")
            | (Combobox, "selected_items" | "local_chip_items")
            | (CommandPalette, "item_metadata")
            | (Menu, "placement_point")
            | (Button | HoldButton | Menu | MenuItem, "arg") => Any,
            (
                RadioGroup | ToggleGroup | Toolbar | Slider | ScrollBar | SplitPane
                | ResizablePanelGroup | Collapsible | Accordion | Tabs | Carousel | Sortable,
                "orientation",
            )
            | (SplitPane, "value_unit")
            | (Slider, "collision")
            | (Sortable, "collision_detection" | "displacement")
            | (RadioGroup | Tabs, "activation")
            | (ScrollBar | ScrollArea, "visibility")
            | (PinInput, "pattern")
            | (Tabs, "selection_fallback" | "keep_lifecycle" | "indicator_space")
            | (Button | HoldButton | Toggle | Form | RadialMenu, "cue_haptic")
            | (Overlay | EdgeOverlay | Menu, "side" | "align" | "placement")
            | (ToastViewport, "swipe_direction")
            | (TreeView, "selection_mode") => Keyword(
                CONTROLLER_KEYWORDS
                    .iter()
                    .find_map(|&(key, names)| (key == property).then_some(names))?,
            ),
            (CommandPalette, "presentation") => Keyword(PRESENTATION),
            (TextEdit, "input_mode") => Keyword(builtin_property_keywords(property)?),
            (Carousel, "snap_align") => Keyword(fret_loader::schema::controller_keywords::ALIGN),
            (Rating, "item_label") | (Carousel, "page_prefix") => Exact(TY_STRING_ID),
            (Button | HoldButton | Toggle | Form | RadialMenu, "cue_asset") => {
                Exact(TY_ASSET_CUE_ID)
            }
            (EdgeOverlay, "snap_points") => NumberList,
            (DragNumber, "precision")
            | (PinInput, "length")
            | (TreeView, "row_capacity" | "row_overscan" | "drag_kind" | "external_drop_kind") => {
                Exact(TY_INT_ID)
            }
            (TextEdit, "value" | "text" | "content" | "default_value")
            | (Field | PinInput | InputCapture | RadialMenu, "value" | "default_value")
            | (HoldButton, "hold_key")
            | (Field, "required_message" | "error" | "error_code")
            | (DragNumber, "scrub_group" | "unit")
            | (Meter, "invalid_reading" | "value_text" | "unit" | "width")
            | (Select | CommandPalette, "query")
            | (Combobox, "remove_prefix" | "create_label_template")
            | (Menu, "menu_group")
            | (MenuItemRadio, "group")
            | (Overlay | EdgeOverlay, "warm_group")
            | (TreeView, "row_template")
            | (Typewriter, "text") => Exact(TY_STRING_ID),
            (Toggle | Switch | MenuItemCheckbox | MenuItemRadio, "value" | "default_value")
            | (Button | HoldButton | Combobox | Autocomplete | CommandPalette, "loading")
            | (Switch | RadioGroup, "enter_activates")
            | (Field, "required" | "valid")
            | (PinInput, "mask")
            | (
                DragNumber,
                "integer"
                | "log_scale"
                | "relative"
                | "hide_scrub_cursor"
                | "allow_empty"
                | "scrub_input"
                | "proportional"
                | "wrap_around"
                | "wheel_adjust"
                | "wheel_focus_required",
            )
            | (Listbox | Select | Combobox | ToggleGroup | Accordion, "multiple")
            | (ToggleGroup, "allow_empty")
            | (Combobox | Autocomplete | CommandPalette, "local_filter")
            | (Combobox | Autocomplete | CommandPalette, "error")
            | (Combobox, "creatable")
            | (
                Select | Combobox | Menu | MenuItem | MenuItemCheckbox | MenuItemRadio,
                "close_on_select",
            )
            | (
                Select | Combobox | Autocomplete | CommandPalette | Menu | Overlay | EdgeOverlay
                | Collapsible,
                "open",
            )
            | (Menu | Overlay | EdgeOverlay | Collapsible, "default_open")
            | (Menu, "safe_corridor")
            | (CommandPalette, "authored_results" | "wrap_navigation" | "has_parent_page")
            | (Collapsible, "atomic_change")
            | (Accordion, "collapsible")
            | (SplitPane, "collapse_when_empty")
            | (Tabs, "dirty" | "lock_close_width")
            | (MenuItemRadio, "host_owned_group")
            | (RadialMenu, "drag_through")
            | (
                Overlay | EdgeOverlay,
                "allow_alert_backdrop"
                | "sloppy_outside_press"
                | "interactive"
                | "follow_cursor"
                | "only_when_truncated"
                | "delegate_open"
                | "delegate_close"
                | "delegate_dismiss"
                | "trigger_wrapper"
                | "modal"
                | "auto_focus"
                | "dismiss_on_escape"
                | "dismiss_on_backdrop"
                | "dismiss_on_blur"
                | "dismiss_on_wheel",
            )
            | (EdgeOverlay, "swipe" | "handle_only" | "should_scale_background")
            | (ToastViewport, "expanded" | "default_expanded" | "swipe_motion")
            | (Listbox, "click_replaces")
            | (TreeView, "activate_on_click" | "swipe_toggle" | "variable_row_height")
            | (Rating, "allow_half" | "allow_clear")
            | (
                Carousel,
                "loop"
                | "swipe"
                | "drag_free"
                | "drag_free_snap"
                | "contain_scroll"
                | "skip_snaps"
                | "stop_on_interaction"
                | "stop_on_last",
            )
            | (Typewriter, "paused" | "reduced_motion")
            | (SlotTransfer, "enabled" | "preview_rejected" | "drop_rejected")
            | (
                Sortable,
                "enabled" | "auto_scroll" | "axis_lock" | "wrap_navigation" | "preview_rejected",
            )
            | (InputCapture, "allow_modifiers")
            | (Toggle, "reset_on_disable")
            | (TextEdit, "multiline" | "secret" | "reveal") => Exact(TY_BOOL_ID),
            (Slider | DragNumber | Meter, "min" | "max" | "minimum" | "maximum")
            | (
                Slider | DragNumber | ScrollBar | ScrollArea | SplitPane | ResizablePanelGroup,
                "step",
            )
            | (Rating | DragNumber | Meter | ScrollBar | SplitPane, "value" | "default_value")
            | (Rating, "count")
            | (InputCapture, "max_strokes" | "chord_timeout_ms")
            | (HoldButton, "hold_ms" | "decay_rate")
            | (Slider, "large_step" | "min_steps_between_values")
            | (DragNumber, "drag_speed" | "soft_min" | "soft_max" | "snap_step")
            | (Meter, "low" | "high" | "optimum")
            | (SplitPane, "reset_ratio")
            | (Overlay | EdgeOverlay, "skip_delay_ms")
            | (EdgeOverlay, "active_snap_point" | "default_snap_point")
            | (Accordion, "heading_level")
            | (ToastViewport, "queue_capacity" | "visible_count")
            | (Carousel, "slides_per_page" | "slides_per_move" | "autoplay" | "spring_response")
            | (RadialMenu, "stick_deadzone")
            | (Typewriter, "speed" | "punctuation_pause")
            | (Sortable, "max_scroll_speed") => Scalar,
            (ScrollBar | ScrollArea, "min_thumb_length")
            | (ScrollBar, "content_size" | "viewport_size")
            | (SplitPane, "min_first" | "min_second" | "max_first" | "max_second" | "reset_size")
            | (Select | Combobox | Autocomplete | Overlay | EdgeOverlay | Menu, "placement_gap")
            | (CommandPalette, "placement_inset")
            | (Select | Combobox | Autocomplete | CommandPalette, "results_height")
            | (Overlay | EdgeOverlay | Menu, "placement_margin")
            | (EdgeOverlay | ToastViewport | Carousel, "swipe_threshold")
            | (ToastViewport, "peek_size")
            | (HoldButton, "cancel_threshold")
            | (TreeView, "row_height" | "indentation")
            | (RadialMenu, "deadzone" | "confirm_radius")
            | (Overlay | EdgeOverlay, "scrim_blur")
            | (Sortable, "edge_zone") => ScalarOr(TY_LENGTH_ID),
            (RadialMenu, "start_angle") => ScalarOr(TY_ANGLE_ID),
            (Collapsible | Accordion, "reveal_duration")
            | (Tabs, "indicator_duration")
            | (Overlay | EdgeOverlay, "delay_ms" | "close_delay" | "spring_load_delay") => {
                ScalarOr(TY_DURATION_ID)
            }
            (HoldButton, "hold_duration") | (Overlay | EdgeOverlay, "delay") => {
                Exact(TY_DURATION_ID)
            }
            (CommandPalette, "backdrop_blur") => Exact(TY_LENGTH_ID),
            (Overlay | EdgeOverlay | CommandPalette, "scrim_color")
            | (TextEdit, "placeholder_color" | "caret_color" | "selection_color") => {
                Exact(TY_COLOR_ID)
            }
            (
                TextEdit,
                "max_length"
                | "caret_blink_ms"
                | "commit"
                | "primary_enter_submit"
                | "clear_on_escape"
                | "select_all_on_focus"
                | "deselect_on_focus_loss"
                | "middle_mouse_paste"
                | "selectable"
                | "enter_key_hint"
                | "ime_purpose",
            ) => Style,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum NativeProperty {
    Any,
    Style,
    Exact(Ty),
    NumberList,
    Scalar,
    ScalarOr(Ty),
    Keyword(&'static [&'static str]),
}

pub(crate) fn native_keyword(value: Expr, cases: &[&str], editor: bool) -> Option<Expr> {
    let case_value = |name: &str| {
        if editor {
            constant(TY_U64_ID, blake3_64(name.as_bytes()))
        } else {
            string_expr(name.into())
        }
    };
    // Base consumes canonical keyword strings. Fold literals and preserve
    // dynamic parameters as a closed selection in the verified DAG.
    if let ExprKind::Enum { variant, .. } = value.kind {
        return Some(case_value(cases.get(usize::from(variant))?));
    }
    // Lower each arm once. Repeating a whole match for every variant can
    // exhaust the v1 expression DAG budget even for small controller enums.
    if !optional(value.ty)
        && let ExprKind::Branch { condition, yes, no } = value.kind
    {
        let yes = native_keyword(*yes, cases, editor)?;
        let no = native_keyword(*no, cases, editor)?;
        return Some(branch(yes.ty, *condition, yes, no));
    }
    let mut result = case_value(cases.first()?);
    let output = result.ty;
    let ty = base(value.ty);
    let present = if optional(value.ty) {
        unary(ty, OP_UNWRAP_OPT, 0, value.clone())
    } else {
        value.clone()
    };
    for (index, case) in cases.iter().enumerate().skip(1) {
        let test = unary(
            TY_BOOL_ID,
            OP_IS_VARIANT,
            u16::try_from(index).ok()?,
            present.clone(),
        );
        // The 18 Placement variants exceed v1's branch nesting limit.
        // All arms are constants, so a select is safe and needs no branch frame.
        result = Expr {
            ty: output,
            kind: ExprKind::Apply {
                opcode: OP_SELECT,
                mode: 0,
                args: vec![case_value(case), result, test],
            },
        };
    }
    if optional(value.ty) {
        result = branch(
            nullable(output),
            unary(TY_BOOL_ID, OP_IS_NULL, 0, value),
            constant(TY_NULL_LITERAL, 0),
            result,
        );
    }
    Some(result)
}
