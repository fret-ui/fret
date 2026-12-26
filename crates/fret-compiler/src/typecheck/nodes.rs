//! Authored node properties and payloads from the v1 primitive and controller contracts.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::catalog::{Control, Property};
use fret_loader::schema::*;

use super::{
    expr,
    structure::{Cardinality, branches},
    types::{base, nullable, optional},
    *,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RootController {
    Native(Controller),
    Catalog(ControlId),
    Host(Option<(usize, u32, u32)>),
}

impl RootController {
    pub(crate) fn declared(component: &ast::Component) -> Option<Self> {
        let controller = name(&component.wraps()?.controller()?);
        Some(Controller::for_tag(&controller).map_or(Self::Host(None), Self::Native))
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct NodeProperties {
    element: &'static [&'static str],
    pub(super) controller: Option<Controller>,
    pub(super) custom: Option<ControlId>,
    pub(super) closed: bool,
    pub(super) requires_fixed_repeat: bool,
}

impl NodeProperties {
    pub(super) fn for_node(
        tag: &str,
        wrapped: Option<RootController>,
        custom: Option<ControlId>,
    ) -> Self {
        let element = element_properties(tag);
        let custom = match wrapped {
            Some(RootController::Catalog(control)) => Some(control),
            Some(_) => None,
            None => custom,
        };
        let controller = match wrapped {
            Some(RootController::Native(controller)) => Some(controller),
            Some(RootController::Host(_)) | None => Controller::for_tag(tag),
            Some(RootController::Catalog(_)) => None,
        };
        Self {
            element: element.unwrap_or_default(),
            requires_fixed_repeat: tag == "grid",
            controller,
            custom,
            closed: match wrapped {
                Some(RootController::Host(_)) => controller.is_some(),
                _ => element.is_some() || controller.is_some() || custom.is_some(),
            },
        }
    }

    pub(super) const STYLES: Self = Self {
        element: AuthoringSchema::STYLE_PROPERTIES,
        requires_fixed_repeat: false,
        controller: None,
        custom: None,
        closed: true,
    };

    pub(super) fn accepts(self, catalogs: &PackageCatalogs, name: &str) -> bool {
        self.accepts_with(name, || {
            self.custom
                .and_then(|id| catalogs.get(id))
                .is_some_and(|control| control.property(name).is_some())
        })
    }

    fn accepts_with(self, name: &str, custom: impl FnOnce() -> bool) -> bool {
        if let Some(control) = self.controller {
            if control.property(name).is_some() {
                return true;
            }
            if control == Controller::ScrollBar && matches!(name, "min" | "max") {
                return false;
            }
        }
        common_property(name) || self.element.contains(&name) || custom()
    }

    pub(super) fn catalog_property<'a>(
        self,
        catalogs: &'a PackageCatalogs,
        name: &str,
    ) -> Option<(&'a Control, &'a Property)> {
        let control = catalogs.get(self.custom?)?;
        let property = control.property(name)?;
        // The standard catalog mirrors native properties. Keep the native bidirectional
        // checker for Prelude enums and transitional numeric length inputs.
        if control.package == "fret-base"
            && matches!(
                self.controller.and_then(|c| c.property(name)),
                Some(NativeProperty::Keyword(_) | NativeProperty::ScalarOr(TY_LENGTH_ID))
            )
        {
            return None;
        }
        // Shared style fields use the richer built-in type and record rules.
        if BuiltinProp::from_name(name).is_some_and(|prop| prop.mod_caps() != 0) {
            return None;
        }
        Some((control, property))
    }
}

/// Closed built-in element-specific property sets accepted by `@fret(1)`.
pub const ELEMENT_PROPERTIES: &[(&str, &[&str])] = AuthoringSchema::ELEMENT_PROPERTIES;

pub(super) fn element_properties(tag: &str) -> Option<&'static [&'static str]> {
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

pub(crate) fn common_property(name: &str) -> bool {
    COMMON_PROPERTIES.contains(&name)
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
    let properties = NodeProperties::for_node(tag, wrapped, None);
    properties
        .closed
        .then(|| properties.accepts_with(property, || false))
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
        NodeProperties::for_node(tag, None, None)
    };
    let keywords: &[&str] = match property {
        "dir" if tag == "grid_lanes" => GridLanesDirKeyword::NAMES,
        "w" => &["auto", "fill", "fit", "split_lead"],
        "h" | "size" | "len" => &["auto", "fill", "fit"],
        "display" if context != Node => STYLE_DISPLAY,
        "overflow" | "overflow_x" | "overflow_y"
            if context == Skin || !matches!(tag, "scroll" | "scroll_view" | "scroll-view") =>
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
    Some(if props.accepts_with(property, || false) {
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
            | (CommandPalette, "presentation")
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
                | "input_mode"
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

// A dot in a condition or match pattern does not constrain the result type.
fn needs_keyword_hint(expr: &ast::Expr) -> bool {
    match expr {
        ast::Expr::DotEnum(_) => true,
        ast::Expr::Group(group) => group.expression().as_ref().is_some_and(needs_keyword_hint),
        ast::Expr::Ternary(choice) => choice.operands().skip(1).any(|v| needs_keyword_hint(&v)),
        ast::Expr::Match(choice) => choice
            .arms()
            .filter_map(|arm| arm.value())
            .any(|v| needs_keyword_hint(&v)),
        _ => false,
    }
}

impl NativeProperty {
    pub(super) fn hint(self) -> Option<Ty> {
        if let Self::Exact(ty @ (TY_LENGTH_ID | TY_DURATION_ID)) = self {
            Some(nullable(ty))
        } else {
            None
        }
    }
}

impl Checker<'_> {
    // Relative lengths retain their units across the controller boundary. Subscribe
    // to their reference dimensions even when a parameter supplies the length.
    pub(super) fn emit_controller_metrics(&mut self, site: Site, node: &SyntaxNode, value: &Expr) {
        if base(value.ty) != TY_LENGTH_ID {
            return;
        }
        let unit = expr::scalar(value).map(|bits| expr::length_parts(bits).0);
        let both = matches!(unit, None | Some(LEN_TAG_VMIN | LEN_TAG_VMAX));
        for (needed, name, token) in [
            (
                unit.is_none_or(|u| u == LEN_TAG_REM),
                "__controller_font_scale",
                ".text_a11y_scale",
            ),
            (both || unit == Some(LEN_TAG_VW), "__controller_width", ".w"),
            (
                both || unit == Some(LEN_TAG_VH),
                "__controller_height",
                ".h",
            ),
        ] {
            if needed && let Some(metric) = tokens::builtin_token(QueryRoot::View, token) {
                self.emit_value(site, node, name, metric, None);
            }
        }
    }

    pub(super) fn native_expr(
        &mut self,
        site: Site,
        env: &Env,
        name: &str,
        property: NativeProperty,
        ast: ast::Expr,
    ) -> Option<Expr> {
        let NativeProperty::Keyword(cases) = property else {
            return self.expr(site, env, ast, property.hint());
        };
        let enum_name = match name {
            "side" => "AnchorSide",
            "align" | "snap_align" => "AnchorAlign",
            "placement" => "Placement",
            "orientation" => "Orientation",
            _ => return self.expr(site, env, ast, None),
        };
        // Keep legacy String parameters and literals inferable during migration.
        let hint = if needs_keyword_hint(&ast) {
            let ty = self.checked.types.prelude_enum(enum_name);
            Some(nullable(self.type_result(ty, site, ast.syntax())?))
        } else {
            None
        };
        let value = self.expr(site, env, ast, hint)?;
        if !self
            .checked
            .types
            .get(value.ty)
            .is_some_and(|nominal| nominal.origin.is_none() && nominal.name == enum_name)
        {
            return Some(value);
        }
        native_keyword(value, cases)
    }

    pub(super) fn validate_native_property(
        &mut self,
        site: Site,
        node: &SyntaxNode,
        name: &str,
        property: NativeProperty,
        value: &Expr,
    ) -> bool {
        let ty = base(value.ty);
        let scalar = matches!(ty, TY_INT_ID | TY_NUMBER_ID | TY_RATIO_ID);
        let valid = value.ty == TY_NULL_LITERAL
            || match property {
                NativeProperty::Any | NativeProperty::Style => true,
                NativeProperty::Exact(expected) => ty == expected,
                NativeProperty::NumberList => self
                    .checked
                    .types
                    .list_elem(ty)
                    .is_some_and(|elem| matches!(elem, TY_NUMBER_ID | TY_INT_ID)),
                NativeProperty::Scalar => scalar,
                NativeProperty::ScalarOr(unit) => scalar || ty == unit,
                NativeProperty::Keyword(names) => {
                    let analysis = self.static_values();
                    matches!(ty, TY_STRING_ID | TY_U64_ID)
                        && !analysis.origins(value).flatten().any(|origin| {
                            expr::text(origin).is_some_and(|text| !names.contains(&text))
                                || base(origin.ty) == TY_U64_ID
                                    && analysis.scalar_origin(origin).is_some_and(|bits| {
                                        !names.iter().any(|name| bits == blake3_64(name.as_bytes()))
                                    })
                        })
                }
            };
        if !valid {
            let domain = match property {
                NativeProperty::Keyword(names) => names.join(", "),
                NativeProperty::NumberList => "a List<Number>".to_owned(),
                NativeProperty::Exact(ty) => match ty {
                    TY_INT_ID => "Int",
                    TY_BOOL_ID => "Bool",
                    TY_STRING_ID => "String",
                    TY_COLOR_ID => "Color",
                    TY_DURATION_ID => "Duration",
                    TY_LENGTH_ID => "Length",
                    _ => "the declared type",
                }
                .to_owned(),
                _ => "a scalar of the declared type".to_owned(),
            };
            self.error(site, node, "E205", format!("`{name}` expects {domain}"));
        }
        valid
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct NativeInputs(BTreeMap<String, Option<NativeInput>>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct NativeInput {
    ty: Ty,
    mode: Option<bool>,
}

impl NativeInputs {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn apply(&mut self, checker: &Checker<'_>, name: &str, value: Option<&Expr>) {
        let mode_props = matches!(
            name,
            "multiple" | "integer" | "allow_empty" | "selection_mode"
        );
        if mode_props
            || matches!(
                name,
                "value" | "default_value" | "key" | "item_key" | "preview_target"
            )
        {
            let input = value.map(|value| NativeInput {
                ty: value.ty,
                mode: if name == "selection_mode" {
                    let analysis = checker.static_values();
                    analysis.known(value, |origin| {
                        expr::text(origin)
                            .map(|mode| mode == "multiple")
                            .or_else(|| {
                                analysis
                                    .scalar_origin(origin)
                                    .map(|bits| bits == blake3_64(b"multiple"))
                            })
                    })
                } else if mode_props {
                    checker.static_values().scalar(value).map(|bits| bits != 0)
                } else {
                    None
                },
            });
            self.0.insert(name.to_owned(), input);
        }
    }

    pub(super) fn spread(&mut self, inputs: &Self) {
        self.0
            .extend(inputs.0.iter().map(|(name, input)| (name.clone(), *input)));
    }

    fn mode(&self, key: &str, default: bool) -> Option<bool> {
        match self.0.get(key) {
            None
            | Some(Some(NativeInput {
                ty: TY_NULL_LITERAL,
                ..
            })) => Some(default),
            Some(input) => input.and_then(|input| input.mode),
        }
    }

    fn key_domain(&self) -> KeyDomain {
        let fallback = match self.0.get("key") {
            Some(Some(input)) if base(input.ty) == TY_STRING_ID => KeyDomain::Exact(TY_STRING_ID),
            Some(None) => KeyDomain::Unknown,
            _ => KeyDomain::Unspecified,
        };
        match self.0.get("item_key") {
            Some(Some(input)) if input.ty != TY_NULL_LITERAL => {
                let key = KeyDomain::of(input.ty);
                if optional(input.ty) {
                    key.merge(fallback)
                } else {
                    key
                }
            }
            Some(None) => KeyDomain::Unknown,
            _ => fallback,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
enum KeyDomain {
    #[default]
    Unspecified,
    Exact(Ty),
    Unknown,
}

impl KeyDomain {
    fn of(ty: Ty) -> Self {
        match base(ty) {
            ty @ (TY_STRING_ID | TY_INT_ID | TY_U64_ID) => Self::Exact(ty),
            _ => Self::Unknown,
        }
    }

    fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unspecified, other) | (other, Self::Unspecified) => other,
            (Self::Exact(left), Self::Exact(right)) if left == right => self,
            _ => Self::Unknown,
        }
    }

    fn ty(self) -> Option<Ty> {
        if let Self::Exact(ty) = self {
            Some(ty)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Parts {
    count: Cardinality,
    key: KeyDomain,
}

impl Parts {
    const NONE: Self = Self {
        count: Cardinality::ZERO,
        key: KeyDomain::Unspecified,
    };

    fn add(self, other: Self) -> Self {
        Self {
            count: self.count.add(other.count),
            key: self.key.merge(other.key),
        }
    }

    fn either(self, other: Self) -> Self {
        Self {
            count: self.count.either(other.count),
            key: self.key.merge(other.key),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct NativeEvents {
    controller: Option<Controller>,
    value: Option<Ty>,
    row_key: Option<Ty>,
    sortable_container_key: Option<Ty>,
    slider_list: Option<bool>,
    multiple: Option<bool>,
    integer: Option<bool>,
    allow_empty: bool,
}

impl Checker<'_> {
    fn native_part_key(&self, mut site: (u16, u32)) -> KeyDomain {
        // A part attached to a component lands on its resolved native root.
        while let Some(&callee) = self.checked.component_calls.get(&site) {
            let Some(root) = self
                .checked
                .owners
                .get(usize::from(callee))
                .and_then(|owner| {
                    self.checked
                        .structure
                        .verified_roots
                        .get(&(owner.module, owner.node.range().start))
                })
            else {
                return KeyDomain::Unknown;
            };
            site = (callee, root.syntax().range().start);
        }
        self.native_node_inputs
            .get(&site)
            .map_or(KeyDomain::Unspecified, NativeInputs::key_domain)
    }

    fn part_shapes(
        &self,
        owner: u16,
        syntax: &SyntaxNode,
        names: &[&str],
        exported: bool,
    ) -> Parts {
        match syntax.kind() {
            K::IfNode | K::MatchNode => branches(syntax)
                .map(|body| {
                    body.map_or(Parts::NONE, |body| {
                        self.part_shapes(owner, &body, names, exported)
                    })
                })
                .reduce(Parts::either)
                .unwrap_or(Parts::NONE),
            K::ForNode => {
                let mut parts = ast::ForNode::cast(syntax.clone())
                    .and_then(|node| node.body())
                    .map_or(Parts::NONE, |body| {
                        self.part_shapes(owner, body.syntax(), names, exported)
                    });
                if parts.count != Cardinality::ZERO {
                    parts.count = Cardinality::ANY;
                }
                parts
            }
            K::Slot if !exported && names.contains(&"thumb") => Parts {
                count: Cardinality::ANY,
                key: KeyDomain::Unspecified,
            },
            K::Node => {
                let Some(node) = ast::Node::cast(syntax.clone()) else {
                    return Parts::NONE;
                };
                let id = (owner, syntax.range().start);
                let call = self.checked.component_calls.get(&id).copied();
                let template = call.and_then(|id| self.checked.owners.get(usize::from(id)));
                let forward = |inner: &str| {
                    template.zip(call).map_or(Parts::NONE, |(template, owner)| {
                        self.part_shapes(owner, &template.node, &[inner], true)
                    })
                };
                let mut parts = Parts::NONE;
                for part in node.parts().filter(|part| !exported || part.is_exported()) {
                    if part
                        .name()
                        .is_some_and(|label| names.contains(&key(&label).as_str()))
                    {
                        let shape = if let Some(inner) = part.inner_part() {
                            forward(&key(&inner))
                        } else {
                            Parts {
                                count: Cardinality::ONE,
                                key: self.native_part_key(id),
                            }
                        };
                        parts = parts.add(shape);
                    }
                }
                for part in node.body().iter().flat_map(ast::NodeBody::exported_parts) {
                    if part
                        .name()
                        .is_some_and(|label| names.contains(&key(&label).as_str()))
                        && let Some(inner) = part.inner_part()
                    {
                        parts = parts.add(forward(&key(&inner)));
                    }
                }
                if !exported
                    && template.is_some_and(|template| {
                        ast::Component::cast(template.node.clone())
                            .is_some_and(|component| component.wraps().is_some())
                    })
                {
                    return parts;
                }
                node.body().map_or(parts, |body| {
                    parts.add(self.part_shapes(owner, body.syntax(), names, exported))
                })
            }
            K::Component | K::ComponentBody | K::Body | K::NodeBody | K::FillSlot | K::Slot => {
                syntax.children().fold(Parts::NONE, |parts, child| {
                    parts.add(self.part_shapes(owner, &child, names, exported))
                })
            }
            _ => Parts::NONE,
        }
    }

    pub(super) fn native_events(
        &self,
        owner: u16,
        controller: Controller,
        properties: &NativeInputs,
        body: &SyntaxNode,
    ) -> NativeEvents {
        use Controller::*;
        let values = ["value", "default_value"].map(|name| properties.0.get(name).copied());
        let value = values
            .into_iter()
            .flatten()
            .flatten()
            .map(|input| input.ty)
            .find(|&ty| ty != TY_NULL_LITERAL);
        let parts = match controller {
            Slider => &["thumb"][..],
            Tabs => &["tab"],
            Accordion => &["trigger", "content"],
            TreeView | CheckboxGroup | ToggleGroup | RadioGroup | Menu | MenuItem | MenuBar => {
                &["item"]
            }
            Listbox | Select | Combobox | CommandPalette => &["option"],
            SlotTransfer => &["slot"],
            Sortable => &["sortable_item"],
            _ => &[],
        };
        let parts = if parts.is_empty() {
            Parts::NONE
        } else {
            self.part_shapes(owner, body, parts, false)
        };
        // A compound command palette can receive all its options via a slot.
        // With no local key evidence, use the v1 RowKey representation for its
        // select relay. Keep rejecting ambiguous or mixed concrete key domains.
        let part_key = if controller == CommandPalette
            && matches!(parts.key, KeyDomain::Unspecified)
            && parts.count == Cardinality::ZERO
            && ast::Component::cast(self.checked.owners[usize::from(owner)].node.clone())
                .is_some_and(|component| component.wraps().is_some())
            && body.descendants().any(|child| child.kind() == K::Slot)
        {
            KeyDomain::Exact(TY_U64_ID)
        } else {
            parts.key
        };
        let item_key_domain = values.into_iter().flatten().fold(part_key, |keys, input| {
            keys.merge(match input {
                Some(input) if input.ty == TY_NULL_LITERAL => KeyDomain::Unspecified,
                Some(input) => {
                    KeyDomain::of(self.checked.types.list_elem(input.ty).unwrap_or(input.ty))
                }
                None => KeyDomain::Unknown,
            })
        });
        let row_key = if controller == Sortable
            && matches!(item_key_domain, KeyDomain::Unspecified)
            && let Some(preview) = properties.0.get("preview_target").copied()
        {
            match preview {
                Some(input) if input.ty == TY_NULL_LITERAL => None,
                Some(input) => {
                    KeyDomain::of(self.checked.types.list_elem(input.ty).unwrap_or(input.ty)).ty()
                }
                None => None,
            }
        } else {
            item_key_domain.ty()
        };
        let sortable_container_key = if controller == Sortable {
            let list_key = self
                .part_shapes(owner, body, &["sortable_list"], false)
                .key
                .ty();
            list_key.or(row_key)
        } else {
            None
        };
        NativeEvents {
            controller: Some(controller),
            value,
            row_key,
            sortable_container_key,
            slider_list: (controller == Slider)
                .then(|| self.slider_list(parts.count, values.into_iter().flatten()))
                .flatten(),
            multiple: if controller == TreeView {
                properties.mode("selection_mode", false)
            } else {
                properties.mode("multiple", false)
            },
            integer: properties.mode("integer", false),
            allow_empty: properties.mode("allow_empty", controller == ToggleGroup) != Some(false)
                || values
                    .into_iter()
                    .flatten()
                    .any(|input| input.is_none_or(|input| optional(input.ty))),
        }
    }

    fn slider_list(
        &self,
        thumbs: Cardinality,
        values: impl Iterator<Item = Option<NativeInput>>,
    ) -> Option<bool> {
        if thumbs.min >= 2 {
            return Some(true);
        }
        let mut list = false;
        let mut scalar = false;
        let mut may_be_absent = true;
        for input in values {
            let ty = input?.ty;
            if ty == TY_NULL_LITERAL {
                continue;
            }
            if self.checked.types.list_elem(ty).is_some() {
                list = true;
            } else if matches!(base(ty), TY_INT_ID | TY_NUMBER_ID | TY_RATIO_ID) {
                scalar = true;
            } else {
                return None;
            }
            if !optional(ty) {
                may_be_absent = false;
                break;
            }
        }
        scalar |= may_be_absent;
        list |= scalar && thumbs.max >= 2;
        match (scalar, list) {
            (true, false) => Some(false),
            (false, true) => Some(true),
            _ => None,
        }
    }

    pub(super) fn native_event_arguments(
        &mut self,
        site: Site,
        handler: &ast::On,
        context: NativeEvents,
        event: &str,
    ) -> Result<Option<PortArguments>, ()> {
        use Controller::*;
        let Some(controller) = context.controller else {
            return Ok(None);
        };
        let fields = || {
            handler
                .binding_fields()
                .take_while(|field| !field.is_rest())
        };
        let value = |default| context.value.unwrap_or(default);
        let node = handler.syntax();
        let list = |this: &mut Self, element| {
            let ty = this.checked.types.list(element);
            this.type_result(ty, site, node).ok_or(())
        };
        let dynamic = |this: &mut Self, mode| {
            if fields().any(|field| {
                field
                    .binder()
                    .is_some_and(|binder| binder.identifier().is_some())
            }) {
                this.error(
                    site,
                    node,
                    "E205",
                    format!("cannot bind `{event}` payload with dynamic `{mode}`"),
                );
                Err(())
            } else {
                Ok(None)
            }
        };
        let needs_key = matches!(
            (controller, event),
            (Tabs, "change" | "close")
                | (
                    TreeView,
                    "rename"
                        | "activate"
                        | "expand"
                        | "toggle"
                        | "delete"
                        | "drop"
                        | "change"
                        | "select"
                )
                | (
                    Listbox | Select | Combobox | ToggleGroup,
                    "change" | "select"
                )
                | (Accordion, "change")
                | (CheckboxGroup | RadioGroup, "change")
                | (Menu | MenuItem | MenuBar | CommandPalette, "select")
                | (SlotTransfer, "pickup" | "cancel" | "transfer" | "preview")
                | (Sortable, "drag_start" | "drag_over" | "reorder" | "cancel")
        );
        if matches!(
            (controller, event),
            (
                TreeView | Listbox | Select | Combobox | ToggleGroup,
                "change" | "select"
            )
        ) && context.multiple.is_none()
        {
            return dynamic(
                self,
                if controller == TreeView {
                    "selection_mode"
                } else {
                    "multiple"
                },
            );
        }
        let row_key = match context.row_key {
            Some(ty) => ty,
            None if needs_key && !(controller == Accordion && context.value.is_some()) => {
                return dynamic(self, "RowKey type");
            }
            None => TY_NULL_LITERAL,
        };
        let optional_key = nullable(row_key);
        let container_key = nullable(context.sortable_container_key.unwrap_or(row_key));
        let selected_key = if context.value == Some(row_key) {
            row_key
        } else {
            optional_key
        };
        let arguments: &[(&str, Ty)] = match (controller, event) {
            (Tabs, "close") => &[("key", row_key)],
            (TreeView, "rename") => &[("key", row_key), ("label", TY_STRING_ID)],
            (TreeView, "activate") => &[("key", row_key)],
            (TreeView, "expand") => &[("key", row_key), ("expanded", TY_BOOL_ID)],
            (TreeView, "toggle") => &[("key", row_key), ("checked", TY_BOOL_ID)],
            (TreeView, "delete") => &[("keys", list(self, row_key)?)],
            // Native dispatch reads object fields by name. Shared fields work
            // for either shape, and each variant has its own positional order.
            (TreeView, "drop")
                if fields().count() > 3
                    || fields().any(|field| {
                        field.key().is_some_and(|field| {
                            matches!(
                                key(&field).as_str(),
                                "external" | "kind" | "handles" | "text"
                            )
                        })
                    }) =>
            {
                &[
                    ("external", TY_BOOL_ID),
                    ("kind", TY_U64_ID),
                    ("handles", list(self, TY_U64_ID)?),
                    ("text", nullable(TY_STRING_ID)),
                    ("target", row_key),
                    ("zone", TY_STRING_ID),
                ]
            }
            (TreeView, "drop") => &[
                ("sources", list(self, row_key)?),
                ("target", row_key),
                ("zone", TY_STRING_ID),
            ],
            (TreeView | Listbox | Select | Combobox | ToggleGroup, "change" | "select") => {
                match context.multiple {
                    Some(true) => &[("keys", list(self, row_key)?)],
                    Some(false) if controller == ToggleGroup && context.allow_empty => {
                        &[("key", optional_key)]
                    }
                    Some(false) => &[("key", selected_key)],
                    None => {
                        return dynamic(
                            self,
                            if controller == TreeView {
                                "selection_mode"
                            } else {
                                "multiple"
                            },
                        );
                    }
                }
            }
            (Accordion, "change") if context.multiple.is_none() && context.value.is_some() => {
                &[("value", value(TY_NULL_LITERAL))]
            }
            (Accordion, "change") => match context.multiple {
                Some(true) => &[("keys", list(self, row_key)?)],
                Some(false) => &[("key", optional_key)],
                None => return dynamic(self, "multiple"),
            },
            (CheckboxGroup, "change") => &[("keys", list(self, row_key)?)],
            (Tabs | RadioGroup, "change") => &[("key", selected_key)],
            (Menu | MenuItem | MenuBar | CommandPalette, "select") => &[("key", optional_key)],
            (SlotTransfer, "pickup" | "cancel") => &[("key", row_key)],
            (SlotTransfer, "transfer" | "preview") => &[("from", row_key), ("to", row_key)],
            (Sortable, "drag_start" | "cancel") => &[
                ("key", row_key),
                ("container", container_key),
                ("index", TY_INT_ID),
            ],
            (Sortable, "drag_over" | "reorder") => &[
                ("key", row_key),
                ("from_container", container_key),
                ("to_container", container_key),
                ("from_index", TY_INT_ID),
                ("to_index", TY_INT_ID),
                ("edge", TY_STRING_ID),
            ],
            (Overlay | EdgeOverlay | Menu | CommandPalette, "dismiss")
            | (CommandPalette, "back")
            | (InputCapture, "cancel")
            | (Button | HoldButton, "press")
            | (Typewriter, "complete" | "advance")
            | (Form, "submit" | "reset") => &[],
            (
                Overlay | EdgeOverlay | Menu | Collapsible | Select | Combobox | Autocomplete
                | CommandPalette,
                "open_change",
            ) => &[("open", TY_BOOL_ID)],
            (EdgeOverlay, "active_snap_point_change") => &[("active_snap_point", TY_NUMBER_ID)],
            (Toggle | Checkbox | MenuItemCheckbox | MenuItemRadio, "change") => {
                &[("value", value(nullable(TY_BOOL_ID)))]
            }
            (Rating, "change") => &[("value", TY_NUMBER_ID)],
            (Switch, "change") => &[("value", TY_BOOL_ID)],
            (TextEdit | PinInput | RadialMenu | InputCapture, "change") => {
                &[("value", TY_STRING_ID)]
            }
            (Autocomplete | Field, "change") => &[("value", value(TY_STRING_ID))],
            (PinInput, "complete") | (Combobox, "create") => &[("value", TY_STRING_ID)],
            (Slider, "change") => &[(
                "value",
                match context.slider_list {
                    Some(true) => list(self, TY_NUMBER_ID)?,
                    Some(false) => TY_NUMBER_ID,
                    None => return dynamic(self, "Slider value shape"),
                },
            )],
            (DragNumber, "change") => {
                let ty = match context.integer {
                    Some(true) => TY_INT_ID,
                    Some(false) => TY_NUMBER_ID,
                    None => return dynamic(self, "integer"),
                };
                let ty = if context.allow_empty {
                    nullable(ty)
                } else {
                    ty
                };
                &[("value", ty)]
            }
            (ScrollBar | SplitPane, "change") => &[("value", TY_NUMBER_ID)],
            (ResizablePanelGroup, "change") => &[("value", value(TY_NULL_LITERAL))],
            (Carousel, "change") => &[("page", TY_INT_ID)],
            (ToastViewport, "expanded_change") => &[("expanded", TY_BOOL_ID)],
            _ => return Ok(None),
        };
        Ok(Some(
            arguments
                .iter()
                .map(|&(key, ty)| (Some(key.to_owned()), ty))
                .collect(),
        ))
    }
}

pub(crate) fn native_keyword(value: Expr, cases: &[&str]) -> Option<Expr> {
    // Base consumes canonical keyword strings. Fold literals and preserve
    // dynamic parameters as a closed selection in the verified DAG.
    if let ExprKind::Enum { variant, .. } = value.kind {
        return Some(string_expr(cases.get(usize::from(variant))?.to_string()));
    }
    let mut result = string_expr(cases.first()?.to_string());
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
            ty: TY_STRING_ID,
            kind: ExprKind::Apply {
                opcode: OP_SELECT,
                mode: 0,
                args: vec![string_expr((*case).into()), result, test],
            },
        };
    }
    if optional(value.ty) {
        result = branch(
            nullable(TY_STRING_ID),
            unary(TY_BOOL_ID, OP_IS_NULL, 0, value),
            constant(TY_NULL_LITERAL, 0),
            result,
        );
    }
    Some(result)
}
