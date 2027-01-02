//! Stable behavior endpoints. Numeric identities are explicit, including empty controllers.
//! The integration parity test checks this schema against the runtime catalog.

/// Stable controller number. Zero is reserved for the absent wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(transparent)]
#[non_exhaustive]
pub struct ControllerTypeId(pub u8);
/// One-based role number within one controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(transparent)]
#[non_exhaustive]
pub struct SubRoleId(pub u8);
/// Canonical endpoint for both wraps and explicit wire attachments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct WireRole {
    /// Built-in controller identity.
    pub controller: ControllerTypeId,
    /// Behavioral role.
    pub role: SubRoleId,
}
const _: () = assert!(size_of::<WireRole>() == 2);
impl WireRole {
    /// Decode an assigned built-in pair. Zero and half-empty pairs are not endpoints.
    pub fn from_ids(controller: u8, role: u8) -> Option<Self> {
        let wire = Self {
            controller: ControllerTypeId(controller),
            role: SubRoleId(role),
        };
        wire.spec().map(|_| wire)
    }
    /// Resolve the two nominal path segments after headless.
    pub fn lookup(controller: &str, role: &str) -> Option<Self> {
        let c = CONTROLLERS.iter().find(|c| c.name == controller)?;
        Some(c.roles.iter().find(|r| r.nominal == role)?.wire)
    }
    pub(crate) fn controller_spec(self) -> Option<&'static ControllerSpec> {
        CONTROLLERS.get(usize::from(self.controller.0.checked_sub(1)?))
    }
    /// Validate an endpoint and look up its constraints.
    pub fn spec(self) -> Option<&'static WireRoleSpec> {
        self.controller_spec()?
            .roles
            .get(usize::from(self.role.0.checked_sub(1)?))
            .filter(|r| r.wire == self)
    }
}
/// Static controller attachment failure, preserved when a host compiles source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WireFailure {
    /// The endpoint occurs fewer times than required.
    Missing(WireRole, u32),
    /// The endpoint exceeds its occurrence limit.
    Duplicate(WireRole, u32),
    /// The endpoint is outside its required parent.
    Misplaced(WireRole),
}
/// Authored multiplicity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cardinality {
    /// Optional singleton.
    ZeroOrOne,
    /// Required singleton.
    One,
    /// Optional sequence.
    ZeroOrMore,
    /// Non-empty sequence.
    OneOrMore,
}
/// Allowed location within the owning controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// Any descendant.
    Descendant,
    /// Under another specified role.
    DescendantOf(&'static str),
    /// Immediate child.
    DirectChild,
    /// Immediate child of the owner or the specified role.
    DirectChildOrChildOf(&'static str),
}
/// Interaction ownership.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ownership {
    /// Owns the primary action.
    Primary,
    /// Decorates another action.
    Decorator,
}
/// One built-in endpoint descriptor.
#[derive(Debug)]
#[non_exhaustive]
pub struct WireRoleSpec {
    /// Assigned byte pair.
    pub wire: WireRole,
    /// Nominal DSL role.
    pub nominal: &'static str,
    /// Runtime protocol key.
    pub name: &'static str,
    /// Multiplicity within the owner.
    pub cardinality: Cardinality,
    /// Structural position.
    pub placement: Placement,
    /// Action ownership.
    pub ownership: Ownership,
    /// Secondary interaction routes.
    pub routes: &'static [&'static str],
    /// Whether the runtime projects outputs onto this endpoint.
    pub projected: bool,
    /// Inclusive occurrence limit, including singleton roles.
    pub max_count: Option<u16>,
    /// Role sharing the logical instance key.
    pub paired_role: Option<SubRoleId>,
}
/// One headless controller, including controllers without subroles.
#[derive(Debug)]
#[non_exhaustive]
pub struct ControllerSpec {
    /// Stable number.
    pub id: ControllerTypeId,
    /// Nominal DSL spelling.
    pub name: &'static str,
    /// Runtime registration key.
    pub tag: &'static str,
    /// Assigned endpoints.
    pub roles: &'static [WireRoleSpec],
}
use Placement::*;
const fn maximum(controller: u8, role: u8, count: Cardinality) -> Option<u16> {
    match (controller, role, count) {
        (50, 1, _) => Some(32),
        (50, 2, _) => Some(31),
        (_, _, Cardinality::One | Cardinality::ZeroOrOne) => Some(1),
        _ => None,
    }
}
const fn pair(controller: u8, role: u8) -> Option<SubRoleId> {
    match (controller, role) {
        (25, 1) => Some(SubRoleId(2)),
        (25, 2) => Some(SubRoleId(1)),
        _ => None,
    }
}
macro_rules! catalog {
    ($($id:literal $name:ident $tag:literal {$(
        $sub:literal $role:ident $key:literal $count:ident, $place:expr, $owner:ident, $routes:expr, $projected:literal;
    )*},)*)=>{
        /// The complete built-in wire schema, ordered by stable byte ID.
        pub static CONTROLLERS:&[ControllerSpec]=&[$(ControllerSpec{
            id:ControllerTypeId($id),name:stringify!($name),tag:$tag,
            roles:&[$(WireRoleSpec{wire:WireRole{controller:ControllerTypeId($id),role:SubRoleId($sub)},nominal:stringify!($role),name:$key,cardinality:Cardinality::$count,placement:$place,ownership:Ownership::$owner,routes:&$routes,projected:$projected,
                max_count: maximum($id,$sub,Cardinality::$count),
                paired_role: pair($id,$sub)}),*],
        }),*];
    }
}
catalog! {
    1 Button "base_button" {
        1 Trigger "trigger" ZeroOrOne, Descendant, Primary, ["context"], true;
    },
    2 HoldButton "hold_button" {
        1 Trigger "trigger" One, Descendant, Primary, ["context"], true;
        2 HoldFill "hold_fill" ZeroOrOne, Descendant, Primary, [], false;
        3 HoldReady "hold_ready" ZeroOrOne, Descendant, Primary, [], false;
    },
    3 Toggle "toggle" {
        1 Trigger "trigger" One, Descendant, Primary, [], true;
        2 Icon "icon" ZeroOrOne, Descendant, Primary, [], true;
    },
    4 ToggleGroup "toggle_group" {
        1 Item "item" OneOrMore, Descendant, Primary, [], true;
    },
    5 Checkbox "checkbox" {
        1 Trigger "trigger" One, Descendant, Primary, [], true;
        2 Indicator "indicator" ZeroOrOne, Descendant, Primary, [], true;
        3 Glyph "glyph" ZeroOrMore, Descendant, Primary, [], true;
    },
    6 CheckboxGroup "checkbox_group" {
        1 Trigger "trigger" ZeroOrOne, Descendant, Primary, [], true;
        2 Item "item" OneOrMore, Descendant, Primary, [], true;
    },
    7 Switch "switch" {
        1 Trigger "trigger" One, Descendant, Primary, [], true;
        2 Track "track" ZeroOrOne, Descendant, Primary, [], true;
        3 Thumb "thumb" ZeroOrOne, Descendant, Primary, [], true;
    },
    8 RadioGroup "radio_group" {
        1 Item "item" OneOrMore, Descendant, Primary, [], true;
        2 Indicator "indicator" ZeroOrMore, DescendantOf("item"), Primary, [], true;
        3 Dot "dot" ZeroOrMore, DescendantOf("item"), Primary, [], true;
        4 RadioIndicator "radio_indicator" ZeroOrMore, DescendantOf("item"), Primary, [], true;
        5 RadioDot "radio_dot" ZeroOrMore, DescendantOf("item"), Primary, [], true;
    },
    9 Toolbar "toolbar" {
        1 Item "item" ZeroOrMore, Descendant, Primary, [], false;
    },
    10 Field "field" {
        1 Input "input" OneOrMore, Descendant, Primary, [], true;
        2 Label "label" ZeroOrOne, Descendant, Primary, [], false;
        3 Error "error" ZeroOrOne, Descendant, Primary, [], true;
        4 ErrorText "error_text" ZeroOrOne, Descendant, Primary, [], false;
    },
    11 Fieldset "fieldset" {
        1 Label "label" ZeroOrOne, Descendant, Primary, [], false;
    },
    12 Form "form" {
        1 Reset "reset" ZeroOrOne, Descendant, Primary, [], true;
        2 Trigger "trigger" ZeroOrOne, Descendant, Primary, [], true;
        3 Label "label" ZeroOrOne, Descendant, Primary, [], false;
    },
    13 PinInput "pin_input" {
        1 Caret "caret" ZeroOrMore, Descendant, Primary, [], true;
        2 Input "input" One, Descendant, Primary, [], true;
        3 Slot "slot" ZeroOrMore, Descendant, Primary, [], true;
    },
    14 DragNumber "drag_number" {
        1 Input "input" One, Descendant, Primary, [], true;
        2 Handle "handle" ZeroOrOne, Descendant, Primary, [], true;
        3 Decrease "decrease" ZeroOrOne, Descendant, Primary, [], true;
        4 Increase "increase" ZeroOrOne, Descendant, Primary, [], true;
        5 Fill "fill" ZeroOrOne, Descendant, Primary, [], false;
        6 Feedback "feedback" ZeroOrOne, Descendant, Primary, [], false;
    },
    15 Slider "slider" {
        1 Track "track" One, Descendant, Primary, [], true;
        2 Thumb "thumb" OneOrMore, Descendant, Primary, [], true;
        3 Fill "fill" ZeroOrOne, Descendant, Primary, [], true;
    },
    16 SplitPane "split_pane" {
        1 First "first" One, DirectChild, Primary, [], false;
        2 Handle "handle" One, DirectChild, Primary, [], true;
        3 Second "second" One, DirectChild, Primary, [], false;
    },
    17 ScrollBar "scroll_bar" {
        1 Track "track" One, Descendant, Primary, [], true;
        2 Thumb "thumb" One, Descendant, Primary, [], true;
        3 Viewport "viewport" ZeroOrOne, DirectChild, Primary, [], true;
    },
    18 ScrollArea "scroll_area" {
        1 Empty "empty" ZeroOrOne, DirectChild, Primary, [], false;
        2 Viewport "viewport" One, DirectChild, Primary, [], true;
        3 HorizontalTrack "horizontal_track" ZeroOrOne, DirectChild, Primary, [], true;
        4 HorizontalThumb "horizontal_thumb" ZeroOrOne, DirectChildOrChildOf("horizontal_track"), Primary, [], true;
        5 VerticalTrack "vertical_track" ZeroOrOne, DirectChild, Primary, [], true;
        6 VerticalThumb "vertical_thumb" ZeroOrOne, DirectChildOrChildOf("vertical_track"), Primary, [], true;
    },
    19 Listbox "listbox" {
        1 Empty "empty" ZeroOrOne, Descendant, Primary, [], false;
        2 Content "content" ZeroOrOne, Descendant, Primary, [], false;
        3 Option "option" ZeroOrMore, Descendant, Primary, [], true;
        4 Group "group" ZeroOrMore, Descendant, Primary, [], true;
        5 OptionLabel "option_label" ZeroOrMore, Descendant, Primary, [], false;
    },
    20 Select "select" {
        1 Trigger "trigger" One, Descendant, Primary, [], true;
        2 Anchor "anchor" ZeroOrOne, Descendant, Primary, [], false;
        3 Content "content" One, Descendant, Primary, [], true;
        4 Option "option" ZeroOrMore, Descendant, Primary, [], true;
        5 Group "group" ZeroOrMore, Descendant, Primary, [], true;
        6 GroupLabel "group_label" ZeroOrMore, Descendant, Primary, [], false;
        7 GroupSeparator "group_separator" ZeroOrMore, Descendant, Primary, [], false;
        8 OptionLabel "option_label" ZeroOrMore, Descendant, Primary, [], false;
        9 ValueLabel "value_label" ZeroOrOne, Descendant, Primary, [], true;
        10 Empty "empty" ZeroOrOne, Descendant, Primary, [], false;
    },
    21 Combobox "combobox" {
        1 Input "input" One, Descendant, Primary, [], true;
        2 Anchor "anchor" ZeroOrOne, Descendant, Primary, [], false;
        3 Content "content" One, Descendant, Primary, [], true;
        4 Option "option" ZeroOrMore, Descendant, Primary, [], true;
        5 Group "group" ZeroOrMore, Descendant, Primary, [], true;
        6 GroupLabel "group_label" ZeroOrMore, Descendant, Primary, [], false;
        7 GroupSeparator "group_separator" ZeroOrMore, Descendant, Primary, [], false;
        8 OptionLabel "option_label" ZeroOrMore, Descendant, Primary, [], false;
        9 Trigger "trigger" ZeroOrOne, Descendant, Primary, [], true;
        10 ValueLabel "value_label" ZeroOrOne, Descendant, Primary, [], true;
        11 Empty "empty" ZeroOrOne, Descendant, Primary, [], false;
        12 Clear "clear" ZeroOrOne, Descendant, Primary, [], true;
        13 Chip "chip" ZeroOrMore, Descendant, Primary, [], true;
        14 ChipRemove "chip_remove" ZeroOrMore, Descendant, Primary, [], true;
        15 CreateOption "create_option" ZeroOrOne, Descendant, Primary, [], true;
        16 CreateLabel "create_label" ZeroOrOne, Descendant, Primary, [], false;
        17 Loading "loading" ZeroOrOne, Descendant, Primary, [], false;
        18 Failure "failure" ZeroOrOne, Descendant, Primary, [], false;
    },
    22 Autocomplete "autocomplete" {
        1 Input "input" One, Descendant, Primary, [], true;
        2 Anchor "anchor" ZeroOrOne, Descendant, Primary, [], false;
        3 Content "content" One, Descendant, Primary, [], true;
        4 Option "option" ZeroOrMore, Descendant, Primary, [], true;
        5 Group "group" ZeroOrMore, Descendant, Primary, [], true;
        6 GroupLabel "group_label" ZeroOrMore, Descendant, Primary, [], false;
        7 GroupSeparator "group_separator" ZeroOrMore, Descendant, Primary, [], false;
        8 OptionLabel "option_label" ZeroOrMore, Descendant, Primary, [], false;
        9 Trigger "trigger" ZeroOrOne, Descendant, Primary, [], true;
        10 ValueLabel "value_label" ZeroOrOne, Descendant, Primary, [], true;
        11 Empty "empty" ZeroOrOne, Descendant, Primary, [], false;
    },
    23 CommandPalette "command_palette" {
        1 Loading "loading" ZeroOrOne, Descendant, Primary, [], false;
        2 Failure "failure" ZeroOrOne, Descendant, Primary, [], false;
        3 Trigger "trigger" ZeroOrOne, Descendant, Primary, [], true;
        4 Content "content" One, Descendant, Primary, [], true;
        5 Input "input" One, Descendant, Primary, [], true;
        6 Option "option" ZeroOrMore, Descendant, Primary, [], true;
        7 Group "group" ZeroOrMore, Descendant, Primary, [], true;
        8 GroupLabel "group_label" ZeroOrMore, Descendant, Primary, [], false;
        9 GroupSeparator "group_separator" ZeroOrMore, Descendant, Primary, [], false;
        10 OptionLabel "option_label" ZeroOrMore, Descendant, Primary, [], true;
        11 OptionKeywords "option_keywords" ZeroOrMore, Descendant, Primary, [], false;
        12 OptionAlwaysVisible "option_always_visible" ZeroOrMore, Descendant, Primary, [], false;
        13 Results "results" ZeroOrOne, Descendant, Primary, [], true;
        14 Shortcut "shortcut" ZeroOrMore, Descendant, Primary, [], true;
        15 DisabledReason "disabled_reason" ZeroOrMore, Descendant, Primary, [], false;
        16 Empty "empty" ZeroOrOne, Descendant, Primary, [], false;
        17 Close "close" ZeroOrOne, Descendant, Primary, [], false;
    },
    24 Collapsible "collapsible" {
        1 Trigger "trigger" One, Descendant, Primary, [], true;
        2 Content "content" One, Descendant, Primary, [], true;
    },
    25 Accordion "accordion" {
        1 Trigger "trigger" OneOrMore, Descendant, Primary, [], true;
        2 Content "content" OneOrMore, Descendant, Primary, [], true;
        3 Heading "heading" ZeroOrMore, Descendant, Primary, [], true;
    },
    26 Tabs "tabs" {
        1 Strip "strip" ZeroOrOne, Descendant, Primary, [], true;
        2 Tab "tab" OneOrMore, Descendant, Primary, [], true;
        3 Panel "panel" ZeroOrMore, Descendant, Primary, [], true;
        4 Close "close" ZeroOrMore, Descendant, Primary, [], true;
        5 DirtyIndicator "dirty_indicator" ZeroOrMore, Descendant, Primary, [], true;
        6 Indicator "indicator" ZeroOrOne, Descendant, Primary, [], true;
    },
    27 Menu "menu" {
        1 Trigger "trigger" ZeroOrOne, Descendant, Primary, [], true;
        2 MenuSubTrigger "menu_sub_trigger" ZeroOrOne, Descendant, Primary, [], true;
        3 Content "content" One, Descendant, Primary, [], true;
        4 Item "item" ZeroOrMore, Descendant, Primary, [], true;
        5 Entry "entry" ZeroOrMore, Descendant, Primary, [], false;
        6 MenuRadioGroup "menu_radio_group" ZeroOrMore, DescendantOf("content"), Primary, [], false;
        7 Arrow "arrow" ZeroOrOne, DescendantOf("content"), Primary, [], false;
    },
    28 MenuBar "menu_bar" {
        1 Item "item" ZeroOrMore, Descendant, Primary, [], true;
        2 Entry "entry" ZeroOrMore, Descendant, Primary, [], false;
    },
    29 ContextMenu "context_menu" {
        1 Trigger "trigger" ZeroOrOne, Descendant, Primary, [], true;
        2 MenuSubTrigger "menu_sub_trigger" ZeroOrOne, Descendant, Primary, [], true;
        3 Content "content" One, Descendant, Primary, [], true;
        4 Item "item" ZeroOrMore, Descendant, Primary, [], true;
        5 Entry "entry" ZeroOrMore, Descendant, Primary, [], false;
        6 MenuRadioGroup "menu_radio_group" ZeroOrMore, DescendantOf("content"), Primary, [], false;
        7 Arrow "arrow" ZeroOrOne, DescendantOf("content"), Primary, [], false;
    },
    30 MenuItem "menu_item" {
    },
    31 MenuItemCheckbox "menu_item_checkbox" {
        1 Indicator "indicator" ZeroOrOne, Descendant, Primary, [], true;
    },
    32 MenuItemRadio "menu_item_radio" {
        1 Indicator "indicator" ZeroOrOne, Descendant, Primary, [], true;
    },
    33 RadialMenu "radial_menu" {
        1 Item "item" OneOrMore, Descendant, Primary, [], true;
    },
    34 Dialog "dialog" {
        1 Trigger "trigger" ZeroOrOne, Descendant, Primary, [], true;
        2 Content "content" One, Descendant, Primary, [], true;
        3 Close "close" ZeroOrMore, Descendant, Primary, [], true;
        4 SafeAction "safe_action" ZeroOrOne, DescendantOf("content"), Primary, [], true;
        5 AuthoredClose "authored_close" ZeroOrMore, Descendant, Primary, [], true;
        6 OverlayTitle "overlay_title" ZeroOrOne, DescendantOf("content"), Primary, [], false;
        7 OverlayDescription "overlay_description" ZeroOrOne, DescendantOf("content"), Primary, [], false;
    },
    35 AlertDialog "alert_dialog" {
        1 Trigger "trigger" ZeroOrOne, Descendant, Primary, [], true;
        2 Content "content" One, Descendant, Primary, [], true;
        3 Close "close" ZeroOrMore, Descendant, Primary, [], true;
        4 SafeAction "safe_action" ZeroOrOne, DescendantOf("content"), Primary, [], true;
        5 OverlayTitle "overlay_title" ZeroOrOne, DescendantOf("content"), Primary, [], false;
        6 OverlayDescription "overlay_description" ZeroOrOne, DescendantOf("content"), Primary, [], false;
    },
    36 Sheet "sheet" {
        1 Trigger "trigger" ZeroOrOne, Descendant, Primary, [], true;
        2 Content "content" One, Descendant, Primary, [], true;
        3 Close "close" ZeroOrMore, Descendant, Primary, [], true;
        4 Handle "handle" ZeroOrOne, Descendant, Primary, [], true;
        5 OverlayTitle "overlay_title" ZeroOrOne, DescendantOf("content"), Primary, [], false;
        6 OverlayDescription "overlay_description" ZeroOrOne, DescendantOf("content"), Primary, [], false;
        7 DrawerViewport "drawer_viewport" ZeroOrOne, DescendantOf("content"), Primary, [], false;
    },
    37 Drawer "drawer" {
        1 Trigger "trigger" ZeroOrOne, Descendant, Primary, [], true;
        2 Content "content" One, Descendant, Primary, [], true;
        3 Close "close" ZeroOrMore, Descendant, Primary, [], true;
        4 Handle "handle" ZeroOrOne, Descendant, Primary, [], true;
        5 OverlayTitle "overlay_title" ZeroOrOne, DescendantOf("content"), Primary, [], false;
        6 OverlayDescription "overlay_description" ZeroOrOne, DescendantOf("content"), Primary, [], false;
        7 DrawerViewport "drawer_viewport" ZeroOrOne, DescendantOf("content"), Primary, [], false;
    },
    38 Popover "popover" {
        1 Trigger "trigger" ZeroOrOne, Descendant, Decorator, ["context"], true;
        2 PopoverAnchor "popover_anchor" ZeroOrOne, Descendant, Primary, [], false;
        3 Content "content" One, Descendant, Primary, [], true;
        4 Close "close" ZeroOrMore, Descendant, Primary, [], true;
        5 Arrow "arrow" ZeroOrOne, DescendantOf("content"), Primary, [], false;
        6 OverlayTitle "overlay_title" ZeroOrOne, DescendantOf("content"), Primary, [], false;
        7 OverlayDescription "overlay_description" ZeroOrOne, DescendantOf("content"), Primary, [], false;
    },
    39 Tooltip "tooltip" {
        1 Trigger "trigger" One, Descendant, Decorator, [], true;
        2 Content "content" ZeroOrOne, Descendant, Primary, [], true;
        3 Close "close" ZeroOrMore, Descendant, Primary, [], true;
        4 Arrow "arrow" ZeroOrOne, DescendantOf("content"), Primary, [], false;
    },
    40 HoverCard "hover_card" {
        1 Trigger "trigger" One, Descendant, Decorator, [], true;
        2 Content "content" One, Descendant, Primary, [], true;
        3 Close "close" ZeroOrMore, Descendant, Primary, [], true;
        4 Arrow "arrow" ZeroOrOne, DescendantOf("content"), Primary, [], false;
        5 OverlayTitle "overlay_title" ZeroOrOne, DescendantOf("content"), Primary, [], false;
        6 OverlayDescription "overlay_description" ZeroOrOne, DescendantOf("content"), Primary, [], false;
    },
    41 ToastViewport "toast_viewport" {
        1 Item "item" OneOrMore, Descendant, Primary, [], true;
        2 Trigger "trigger" ZeroOrOne, Descendant, Primary, [], true;
        3 Message "message" ZeroOrMore, Descendant, Primary, [], true;
        4 ToastAction "toast_action" ZeroOrMore, Descendant, Primary, [], true;
        5 ToastDismiss "toast_dismiss" ZeroOrMore, Descendant, Primary, [], true;
    },
    42 Meter "meter" {
        1 Fill "fill" ZeroOrOne, Descendant, Primary, [], true;
        2 Value "value" ZeroOrOne, Descendant, Primary, [], true;
    },
    43 TreeView "tree_view" {
        1 Content "content" One, Descendant, Primary, [], false;
        2 Item "item" ZeroOrMore, Descendant, Primary, [], true;
        3 Indent "indent" ZeroOrMore, Descendant, Primary, [], false;
        4 Input "input" ZeroOrMore, Descendant, Primary, [], true;
        5 Trigger "trigger" ZeroOrMore, Descendant, Primary, [], true;
        6 Toggle "toggle" ZeroOrMore, Descendant, Primary, [], true;
    },
    44 Carousel "carousel" {
        1 Viewport "viewport" ZeroOrOne, Descendant, Primary, [], false;
        2 CarouselTrack "carousel_track" ZeroOrOne, DescendantOf("viewport"), Primary, [], false;
        3 Slide "slide" ZeroOrMore, Descendant, Primary, [], true;
        4 Previous "previous" ZeroOrOne, Descendant, Primary, [], true;
        5 Next "next" ZeroOrOne, Descendant, Primary, [], true;
        6 Dot "dot" ZeroOrMore, Descendant, Primary, [], true;
        7 CarouselThumb "carousel_thumb" ZeroOrMore, Descendant, Primary, [], true;
        8 Status "status" ZeroOrOne, Descendant, Primary, [], true;
        9 AutoplayToggle "autoplay_toggle" ZeroOrOne, Descendant, Primary, [], true;
    },
    45 Typewriter "typewriter" {
        1 SkipLabel "skip_label" ZeroOrOne, Descendant, Primary, [], false;
        2 ContinueLabel "continue_label" ZeroOrOne, Descendant, Primary, [], false;
        3 Text "text" ZeroOrOne, Descendant, Primary, [], true;
        4 Advance "advance" ZeroOrOne, Descendant, Primary, [], true;
    },
    46 SlotTransfer "slot_transfer" {
        1 Slot "slot" ZeroOrMore, Descendant, Primary, [], true;
        2 DragOverlay "drag_overlay" ZeroOrOne, Descendant, Primary, [], true;
    },
    47 Sortable "sortable" {
        1 SortableList "sortable_list" ZeroOrMore, Descendant, Primary, [], true;
        2 SortableItem "sortable_item" ZeroOrMore, Descendant, Primary, [], true;
        3 SortableHandle "sortable_handle" ZeroOrMore, DescendantOf("sortable_item"), Primary, [], true;
        4 SortableOverlay "sortable_overlay" ZeroOrOne, Descendant, Primary, [], true;
        5 SortableDropIndicator "sortable_drop_indicator" ZeroOrOne, Descendant, Primary, [], true;
    },
    48 InputCapture "input_capture" {
        1 Trigger "trigger" ZeroOrOne, Descendant, Primary, [], true;
        2 Label "label" ZeroOrOne, Descendant, Primary, [], true;
    },
    49 Rating "rating" {
        1 Item "item" OneOrMore, Descendant, Primary, [], true;
        2 Readout "readout" ZeroOrOne, Descendant, Primary, [], false;
    },
    50 ResizablePanelGroup "resizable_panel_group" {
        1 Panel "panel" OneOrMore, DirectChild, Primary, [], false;
        2 Handle "handle" ZeroOrMore, DirectChild, Primary, [], true;
    },
}
