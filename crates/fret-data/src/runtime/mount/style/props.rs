//! Maps authored properties to layout, paint, semantics, and controller inputs.

use crate::UiValue;
use fret_core::{
    NodeId, NodeKind, NodeStyle, PseudoState, UiTree,
    layout::{
        ContainerQueryLayout, ContainerTopology, DisplayMode, EdgeInsets, GridAutoFlow,
        GridLanesDirection, LayoutDirection, Length, Overflow,
    },
    semantics::{AriaCurrent as Current, Orientation, SemanticsRole, SortDirection},
    text::{EnterKeyHint, ImePurpose, InputMode, TextEditConfig},
};
use fret_loader::{
    MountProfile, blake3_64,
    schema::{
        AnchorKeyword, BorderStyleKeyword, BuiltinProp, PixelSnapKeyword, SamplingKeyword,
        ScrollAxisKeyword, border_edge_record, insets_record, scroll_bounce_record,
        split_scope_record,
    },
};

use super::super::{
    Binding, BundleError, FretBundle, Retained, motion, mount_error, paint, rom, tree_error, vm,
};
use super::{
    Inputs, Projection,
    computed::{PropertyFaults, SimpleSizing, grid_tracks, simple_sizing},
    text_reveal::TextReveal,
};

pub(in crate::runtime::mount) fn primitive(symbol: &str, flags: u16) -> (NodeKind, NodeStyle) {
    let mut style = NodeStyle::default();
    style.topology = Some(match symbol {
        "row" | "menu_bar" => ContainerTopology::Row,
        "col" | "scroll" | "scroll_view" | "toast_viewport" => ContainerTopology::Col,
        "flow" => ContainerTopology::Flow,
        "grid" => ContainerTopology::Grid,
        "grid_lanes" => ContainerTopology::GridLanes,
        "stack" | "hud_layer" => ContainerTopology::Stack,
        _ => ContainerTopology::Frame,
    });
    if matches!(symbol, "scroll" | "scroll_view") {
        style.overflow_y = Overflow::Scroll;
        style.overscroll_behavior = fret_core::layout::OverscrollBehavior::Contain;
    }
    if matches!(
        symbol,
        "text" | "rich" | "rich_text" | "icon" | "image" | "spacer" | "divider"
    ) {
        style.pointer_filter = fret_core::PointerFilter::IgnoreSelf;
    }
    if matches!(symbol, "icon" | "image") {
        style.hit_mode = fret_core::HitMode::None;
        style.pointer_filter = fret_core::PointerFilter::Pass;
    }
    if flags & rom::NODE_SECRET != 0 {
        style.overflow_x = Overflow::Clip;
        style.overflow_y = Overflow::Clip;
    }
    if symbol == "hud_layer" {
        style.w = Some(fret_core::layout::AxisSizing::Fr(1.0));
        style.h = style.w;
        style.pointer_filter = fret_core::PointerFilter::IgnoreSelf;
    }
    let editor = text_editor_config(symbol);
    if editor.is_some() || symbol == "button" {
        style.focus_mode = fret_core::FocusMode::All;
    }
    if symbol == "render_slot" {
        style.pointer_filter = fret_core::PointerFilter::IgnoreSelf;
    }
    if symbol == "host_slot" {
        style.pointer_filter = fret_core::PointerFilter::Stop;
    }
    let kind = if flags & rom::NODE_TEXT != 0
        || editor.is_some()
        || matches!(symbol, "text" | "rich" | "rich_text")
    {
        NodeKind::Text(Default::default())
    } else if matches!(symbol, "canvas" | "render_slot") {
        NodeKind::RenderSlot { id: 0 }
    } else if matches!(symbol, "sprite" | "nine_slice") {
        NodeKind::Sprite {
            texture: fret_render::TextureId(0),
            uv: fret_render::UvRect::FULL,
            nine_slice: None,
        }
    } else if symbol == "viewport" {
        NodeKind::viewport(None, fret_render::UvRect::FULL, false)
    } else {
        NodeKind::Box
    };
    (kind, style)
}

fn transparent_ink(binding: Option<Binding>, value: vm::ValueRef<'_>) -> bool {
    variant(value, "transparent")
        || binding.is_some_and(|binding| {
            binding.pool == 3
                && fret_loader::InkSlotId(binding.handle).as_sentinel()
                    == Some(fret_loader::RomInkSentinel::Transparent)
        })
}

pub(in crate::runtime::mount) fn text_editor_config(symbol: &str) -> Option<TextEditConfig> {
    let multiline = match symbol {
        "text_input" | "TextInput" | "text-input" => false,
        "text_area" | "TextArea" | "text-area" => true,
        _ => return None,
    };
    Some(TextEditConfig::default().with(|config| config.multiline = multiline))
}

/// A property dispatch key decoded once from the ROM binding's string ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::runtime::mount) enum PropKey {
    Builtin(BuiltinProp),
    Editor(EditorProp),
    Keyword(ControlKeyword),
    Theme,
    SplitScope,
    Transition,
    Animation,
    Flip,
    Material,
    Portal,
    PortalHost,
    PortalOption,
    PortalDirective,
    Focus,
    FocusScope,
    CommandContext,
    ScrimBlur,
    PlacementPoint,
    StartAngle,
    Modal,
    SplitLet,
    Directive,
    Other,
}

impl PropKey {
    pub(in crate::runtime::mount) fn read(name: &str) -> Self {
        match name {
            "@theme:apply" => Self::Theme,
            "@split_scope:apply" => Self::SplitScope,
            "@transition:prop" => Self::Transition,
            "@animation:track" => Self::Animation,
            "@flip:duration" => Self::Flip,
            "@material:" => Self::Material,
            "@portal:to" => Self::Portal,
            "@focus:request" => Self::Focus,
            "@split_let" => Self::SplitLet,
            "scrim_blur" => Self::ScrimBlur,
            "placement_point" | "placement-point" => Self::PlacementPoint,
            "start_angle" | "start-angle" => Self::StartAngle,
            "modal" => Self::Modal,
            "read-only" | "read_only" | "readonly" => Self::Builtin(BuiltinProp::ReadOnly),
            "aria_description" => Self::Builtin(BuiltinProp::A11yDescription),
            "multiline" => Self::Editor(EditorProp::Multiline),
            "select_all_on_focus" => Self::Editor(EditorProp::SelectAllOnFocus),
            "deselect_on_focus_loss" => Self::Editor(EditorProp::DeselectOnFocusLoss),
            "middle_mouse_paste" => Self::Editor(EditorProp::MiddleMousePaste),
            "primary_enter_submit" => Self::Editor(EditorProp::PrimaryEnterSubmit),
            "clear_on_escape" => Self::Editor(EditorProp::ClearOnEscape),
            "max_length" => Self::Editor(EditorProp::MaxLength),
            "reveal" => Self::Editor(EditorProp::Reveal),
            "caret_blink_ms" => Self::Editor(EditorProp::CaretBlinkMs),
            "ime_purpose" => Self::Editor(EditorProp::ImePurpose),
            "input_mode" => Self::Editor(EditorProp::InputMode),
            "enter_key_hint" => Self::Editor(EditorProp::EnterKeyHint),
            "orientation" => Self::Keyword(ControlKeyword::Orientation),
            "value_unit" => Self::Keyword(ControlKeyword::ValueUnit),
            "collision" => Self::Keyword(ControlKeyword::Collision),
            "collision_detection" => Self::Keyword(ControlKeyword::CollisionDetection),
            "displacement" => Self::Keyword(ControlKeyword::SortableDisplacement),
            "activation" => Self::Keyword(ControlKeyword::Activation),
            "visibility" => Self::Keyword(ControlKeyword::Visibility),
            "pattern" => Self::Keyword(ControlKeyword::Pattern),
            "selection_fallback" => Self::Keyword(ControlKeyword::SelectionFallback),
            "keep_lifecycle" => Self::Keyword(ControlKeyword::KeepLifecycle),
            "indicator_space" => Self::Keyword(ControlKeyword::IndicatorSpace),
            "cue_haptic" => Self::Keyword(ControlKeyword::CueHaptic),
            "side" => Self::Keyword(ControlKeyword::Side),
            "swipe_direction" => Self::Keyword(ControlKeyword::SwipeDirection),
            "selection_mode" => Self::Keyword(ControlKeyword::SelectionMode),
            _ if name.starts_with("@portal_host:") => Self::PortalHost,
            _ if name.starts_with("@focus:") => Self::FocusScope,
            _ if name.starts_with("@portal:") || name.starts_with("@anchor_to:") => {
                Self::PortalDirective
            }
            _ if name.starts_with("dismiss_on_") => Self::PortalOption,
            _ if name.starts_with("@command_context:") || name.starts_with("@command_mask:") => {
                Self::CommandContext
            }
            _ if name.starts_with('@') => Self::Directive,
            _ => BuiltinProp::from_name(name).map_or(Self::Other, Self::Builtin),
        }
    }

    pub(in crate::runtime::mount) fn builtin(self) -> Option<BuiltinProp> {
        match self {
            Self::Builtin(prop) => Some(prop),
            _ => None,
        }
    }

    pub(super) fn is_directive(self) -> bool {
        matches!(
            self,
            Self::Theme
                | Self::SplitScope
                | Self::Transition
                | Self::Animation
                | Self::Flip
                | Self::Material
                | Self::Portal
                | Self::PortalHost
                | Self::PortalDirective
                | Self::Focus
                | Self::FocusScope
                | Self::CommandContext
                | Self::Directive
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::runtime::mount) enum EditorProp {
    Multiline,
    SelectAllOnFocus,
    DeselectOnFocusLoss,
    MiddleMousePaste,
    PrimaryEnterSubmit,
    ClearOnEscape,
    MaxLength,
    Reveal,
    CaretBlinkMs,
    ImePurpose,
    InputMode,
    EnterKeyHint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::runtime::mount) enum ControlKeyword {
    Orientation,
    ValueUnit,
    Collision,
    CollisionDetection,
    SortableDisplacement,
    Activation,
    Visibility,
    Pattern,
    SelectionFallback,
    KeepLifecycle,
    IndicatorSpace,
    CueHaptic,
    Side,
    SwipeDirection,
    SelectionMode,
}

pub(super) fn project_editor_config(
    config: &mut TextEditConfig,
    prop: EditorProp,
    value: vm::ValueRef<'_>,
) {
    match prop {
        EditorProp::Multiline => config.multiline = value.as_bool().unwrap_or(config.multiline),
        EditorProp::SelectAllOnFocus => {
            config.select_all_on_focus = value.as_bool().unwrap_or_default()
        }
        EditorProp::DeselectOnFocusLoss => {
            config.deselect_on_focus_loss =
                value.as_bool().unwrap_or(config.deselect_on_focus_loss);
        }
        EditorProp::MiddleMousePaste => {
            config.middle_mouse_paste = value.as_bool().unwrap_or_default()
        }
        EditorProp::PrimaryEnterSubmit => {
            config.submit_on_primary_enter = value.as_bool().unwrap_or_default()
        }
        EditorProp::ClearOnEscape => config.clear_on_escape = value.as_bool().unwrap_or_default(),
        EditorProp::Reveal => config.reveal_masked = value.as_bool().unwrap_or_default(),
        EditorProp::MaxLength => {
            config.max_length = value.as_i64().and_then(|n| usize::try_from(n).ok())
        }
        EditorProp::CaretBlinkMs => {
            config.caret_blink_interval_ms = value.as_i64().and_then(|n| u32::try_from(n).ok());
        }
        EditorProp::ImePurpose => {
            config.ime_purpose = enum_value(
                value,
                &[
                    ("normal", ImePurpose::Normal),
                    ("password", ImePurpose::Password),
                    ("number", ImePurpose::Number),
                    ("decimal", ImePurpose::Decimal),
                    ("email", ImePurpose::Email),
                    ("url", ImePurpose::Url),
                    ("phone", ImePurpose::Phone),
                    ("search", ImePurpose::Search),
                ],
            )
            .unwrap_or(config.ime_purpose);
        }
        EditorProp::InputMode => {
            config.input_mode = InputMode::AUTHORED_NAMES
                .iter()
                .copied()
                .find(|name| variant(value, name))
                .and_then(InputMode::named);
        }
        EditorProp::EnterKeyHint => {
            config.enter_key_hint = EnterKeyHint::AUTHORED_NAMES
                .iter()
                .copied()
                .find(|name| variant(value, name))
                .and_then(EnterKeyHint::named);
        }
    }
}

pub(in crate::runtime::mount) fn property_key(tag: &str, name: &str) -> smol_str::SmolStr {
    if !name.contains('_') {
        return crate::schema::canonical_property(tag, name).into();
    }
    let mut normalized = smol_str::SmolStrBuilder::new();
    for (index, segment) in name.split('_').enumerate() {
        if index != 0 {
            normalized.push('-');
        }
        normalized.push_str(segment);
    }
    let normalized = normalized.finish();
    let canonical = crate::schema::canonical_property(tag, &normalized);
    if canonical == normalized.as_str() {
        normalized
    } else {
        canonical.into()
    }
}

pub(in crate::runtime::mount) fn property_matches(tag: &str, name: &str, key: &str) -> bool {
    let name = match name {
        "color_matrix" => "color-matrix",
        "focus_mode" => "focus-mode",
        _ => name,
    };
    crate::schema::canonical_property(tag, name)
        .bytes()
        .map(|byte| if byte == b'_' { b'-' } else { byte })
        .eq(key.bytes())
}

pub(super) fn authored_state(prop: BuiltinProp) -> Option<PseudoState> {
    use BuiltinProp::*;
    Some(match prop {
        Disabled => PseudoState::DISABLED,
        ReadOnly | Readonly => PseudoState::READ_ONLY,
        Selected => PseudoState::SELECTED,
        Checked => PseudoState::CHECKED,
        AriaInvalid | A11yInvalid => PseudoState::INVALID,
        _ => return None,
    })
}

impl Projection<'_> {
    pub(super) fn project_pseudo(&mut self, flag: PseudoState, enabled: Option<bool>) {
        if let Some(enabled) = enabled {
            self.local_pseudo_mask.insert(flag);
            self.local_pseudo_bits.set(flag, enabled);
        }
    }

    pub(super) fn apply_builtin(
        &mut self,
        prop: BuiltinProp,
        binding: Option<Binding>,
        input: &Inputs<'_>,
        node: &Retained,
        value: vm::ValueRef<'_>,
        tree: &mut vm::Scratch<'_>,
    ) -> Result<(), BundleError> {
        use BuiltinProp::*;
        use fret_core::layout::{FlexDirection, GridPlacement, Line};

        let (bundle, _) = input.image();
        let defaults = &node.defaults.style;
        let density = self.units.density;
        let null = value.is_null() == Ok(true);
        let mut faults = PropertyFaults {
            faults: &mut self.faults,
            node: node.node,
            prop,
        };
        if matches!(
            prop,
            Radius
                | RadiusTopStart
                | RadiusTopEnd
                | RadiusBottomStart
                | RadiusBottomEnd
                | StrokeWidth
                | X
                | Y
        ) || (input.layer.is_none() && matches!(prop, FilterBlur | BackdropBlur))
        {
            faults.defer_paint(&mut self.style, value, density);
        }
        match prop {
            Key => {
                if node.parent.is_none() {
                    return Ok(());
                }
                use fret_core::value::NodeKey;

                let previous = tree.tree().key(node.node);
                let key = node_key(value, bundle, tree);
                if previous.and_then(NodeKey::decode) != key {
                    self.key = Some(key.map(NodeKey::encode));
                }
            }
            DragPreview => self.drag_preview = input.handle(value),
            Draggable
            | DragKind
            | DragHandle
            | DragEffect
            | DropKinds
            | DropZones
            | DropAllowUiDescendant => {
                let key = property_key(&node.tag, prop.as_str());
                let value = if prop == DragEffect {
                    authored_name(value, &["move", "copy", "link"]).map(UiValue::from)
                } else if prop == DropZones {
                    authored_name(
                        value,
                        &[
                            "inside",
                            "horizontal",
                            "vertical",
                            "vertical_split",
                            "vertical_inset",
                        ],
                    )
                    .map(|name| UiValue::from(name.replace('_', "-")))
                } else {
                    super::super::events::host_value(
                        value,
                        &input.mount.bundle.record_fields,
                        tree,
                        0,
                    )
                };
                self.drag_properties.retain(|(name, _)| name != &key);
                if let Some(value) = value {
                    self.drag_properties.push((key, value));
                }
            }
            Len => {
                if node.tag != "spacer" {
                    return Ok(());
                }
                let horizontal = spacer_horizontal(node.node, tree.tree());
                self.computed.project_axes(
                    &mut self.style,
                    [horizontal, !horizontal],
                    value,
                    density,
                    &mut faults,
                );
            }
            SplitScope => self.split = self.split_config(value),
            Role | A11yRole => {
                let role_alias = |name: &str| match name {
                    "column_header" => Some(SemanticsRole::ColumnHeader),
                    "list_item" => Some(SemanticsRole::ListItem),
                    "tree_item" => Some(SemanticsRole::TreeItem),
                    "grid_cell" => Some(SemanticsRole::GridCell),
                    "menu_bar" => Some(SemanticsRole::MenuBar),
                    "menu_item" => Some(SemanticsRole::MenuItem),
                    "menu_item_checkbox" => Some(SemanticsRole::MenuItemCheckBox),
                    "menu_item_radio" => Some(SemanticsRole::MenuItemRadio),
                    "radio_group" => Some(SemanticsRole::RadioGroup),
                    "tab_list" => Some(SemanticsRole::Tabs),
                    "tab_panel" => Some(SemanticsRole::TabPanel),
                    "spin_button" => Some(SemanticsRole::SpinButton),
                    "alert_dialog" => Some(SemanticsRole::AlertDialog),
                    "progress_bar" => Some(SemanticsRole::ProgressIndicator),
                    _ => SemanticsRole::from_name(name),
                };
                self.semantics.role = Some(
                    authored_name(value, SemanticsRole::AUTHORED_NAMES)
                        .and_then(SemanticsRole::from_name)
                        .or_else(|| {
                            enum_value(
                                value,
                                &[
                                    ("column_header", SemanticsRole::ColumnHeader),
                                    ("list_item", SemanticsRole::ListItem),
                                    ("tree_item", SemanticsRole::TreeItem),
                                    ("grid_cell", SemanticsRole::GridCell),
                                    ("menu_bar", SemanticsRole::MenuBar),
                                    ("menu_item", SemanticsRole::MenuItem),
                                    ("menu_item_checkbox", SemanticsRole::MenuItemCheckBox),
                                    ("menu_item_radio", SemanticsRole::MenuItemRadio),
                                    ("radio_group", SemanticsRole::RadioGroup),
                                    ("tab_list", SemanticsRole::Tabs),
                                    ("tab_panel", SemanticsRole::TabPanel),
                                    ("spin_button", SemanticsRole::SpinButton),
                                    ("alert_dialog", SemanticsRole::AlertDialog),
                                    ("progress_bar", SemanticsRole::ProgressIndicator),
                                ],
                            )
                        })
                        .or_else(|| {
                            value
                                .as_text()
                                .and_then(|text| text.resolve(tree, bundle.text_bytes()))
                                .and_then(role_alias)
                        }),
                );
            }
            HeadingLevel => {
                let owned_by_controller = node.captures_control_properties()
                    && crate::schema::registered_tag(&input.mount.bundle.tags, &node.tag)
                        .is_some_and(|spec| {
                            spec.properties().any(|prop| {
                                property_matches(&node.tag, prop.name(), "heading_level")
                            })
                        });
                if !owned_by_controller {
                    self.semantics.level = Some(
                        value
                            .as_i64()
                            .filter(|&level| (1..=6).contains(&level))
                            .map(|level| level as usize),
                    );
                }
            }
            A11yLabel | AriaLabel => {
                self.semantics.label = Some(
                    value
                        .as_text()
                        .and_then(|text| text.resolve(tree, bundle.text_bytes()))
                        .map(smol_str::SmolStr::new),
                );
            }
            A11yDescription | Description => {
                self.semantics.description = Some(
                    value
                        .as_text()
                        .and_then(|text| text.resolve(tree, bundle.text_bytes()))
                        .map(smol_str::SmolStr::new),
                );
            }
            TestId => {
                self.semantics.test_id = Some(
                    value
                        .as_text()
                        .and_then(|text| text.resolve(tree, bundle.text_bytes()))
                        .map(smol_str::SmolStr::new),
                );
            }
            Disabled | ReadOnly | Readonly | Selected | Checked => {
                self.project_pseudo(authored_state(prop).ok_or(rom::INVALID)?, value.as_bool());
            }
            A11yKeyshortcuts | AriaKeyshortcuts => {
                self.semantics.keyshortcuts = Some(
                    value
                        .as_text()
                        .and_then(|text| text.resolve(tree, bundle.text_bytes()))
                        .map(smol_str::SmolStr::new),
                );
            }
            A11yLive | AriaLive => {
                use fret_core::semantics::LiveRegion as L;
                self.semantics.live = Some(enum_value(
                    value,
                    &[
                        ("off", None),
                        ("polite", Some(L::Polite)),
                        ("assertive", Some(L::Assertive)),
                    ],
                ));
            }
            AriaBusy => self.semantics.busy = Some(value.as_bool()),
            AriaPressed => self.semantics.pressed = Some(value.as_bool()),
            AriaExpanded => self.semantics.expanded = Some(value.as_bool()),
            AriaRequired => self.semantics.required = Some(value.as_bool()),
            AriaErrormessage => self.semantics.error_message = Some(input.handle(value)),
            AriaOrientation => {
                self.semantics.orientation = Some(enum_value(
                    value,
                    &[
                        ("horizontal", Orientation::Horizontal),
                        ("vertical", Orientation::Vertical),
                    ],
                ));
            }
            AriaSort => {
                self.semantics.sort = Some(enum_value(
                    value,
                    &[
                        ("none", SortDirection::None),
                        ("ascending", SortDirection::Ascending),
                        ("descending", SortDirection::Descending),
                        ("other", SortDirection::Other),
                    ],
                ));
            }
            AriaCurrent => {
                self.semantics.current = Some(
                    value
                        .as_bool()
                        .map(|current| {
                            if current {
                                Current::True
                            } else {
                                Current::False
                            }
                        })
                        .or_else(|| {
                            enum_value(
                                value,
                                &[
                                    ("page", Current::Page),
                                    ("step", Current::Step),
                                    ("location", Current::Location),
                                    ("date", Current::Date),
                                    ("time", Current::Time),
                                ],
                            )
                        }),
                );
            }
            AriaRoledescription => {
                self.semantics.role_description = Some(
                    value
                        .as_text()
                        .and_then(|text| text.resolve(tree, bundle.text_bytes()))
                        .map(smol_str::SmolStr::new),
                );
            }
            AriaValuetext => {
                self.semantics.value = Some(
                    value
                        .as_text()
                        .and_then(|text| text.resolve(tree, bundle.text_bytes()))
                        .map(smol_str::SmolStr::new),
                );
            }
            AriaValuenow | AriaValuemin | AriaValuemax => {
                let index = if prop == AriaValuenow {
                    0
                } else if prop == AriaValuemin {
                    1
                } else {
                    2
                };
                self.semantics.range[index] = Some(
                    value
                        .as_f64()
                        .or_else(|| value.as_i64().map(|value| value as f64))
                        .filter(|value| value.is_finite()),
                );
            }
            A11y => self.semantics.hidden = Some(Some(variant(value, "decorative"))),
            LabelledBy | AriaLabelledBy | AriaLabelledby => {
                let handles = input.handles(value);
                self.semantics.labelled_by = Some((!handles.is_empty()).then_some(handles));
            }
            DescribedBy | AriaDescribedBy | AriaDescribedby => {
                let handles = input.handles(value);
                self.semantics.described_by = Some((!handles.is_empty()).then_some(handles));
            }
            ForwardFocus => self.semantics.forward_focus = Some(input.handle(value)),
            ClearText => self.semantics.clear_text = Some(input.handle(value)),
            AriaHidden => self.semantics.hidden = Some(value.as_bool()),
            AriaInvalid | A11yInvalid => {
                let invalid = value.as_bool();
                self.semantics.invalid = Some(invalid);
                self.project_pseudo(PseudoState::INVALID, invalid);
            }
            Color | Fill => {
                if prop == Fill && node.tag != "icon" {
                    return Ok(());
                }
                let flag = fret_core::runtime::LayoutNodeFlags::OVERRIDE_COLOR;
                let sentinel = binding
                    .filter(|b| b.pool == 3)
                    .and_then(|b| fret_loader::InkSlotId(b.handle).as_sentinel());
                let spec = match sentinel {
                    Some(fret_loader::RomInkSentinel::Inherit) => {
                        Some(fret_core::TextColorSpec::Inherit)
                    }
                    Some(fret_loader::RomInkSentinel::Transparent) => {
                        Some(fret_core::TextColorSpec::Transparent)
                    }
                    None if value.inherits_ink() || variant(value, "inherit") => {
                        Some(fret_core::TextColorSpec::Inherit)
                    }
                    None if variant(value, "transparent") => {
                        Some(fret_core::TextColorSpec::Transparent)
                    }
                    None => value.as_color().map(fret_core::TextColorSpec::Explicit),
                };
                if let Some(color) = spec.and_then(fret_core::TextColorSpec::explicit_color) {
                    self.style.text_color = color;
                    if node.tag == "icon" {
                        self.style.tint = color;
                    }
                    self.typography.overrides.insert(flag);
                } else if spec.is_some() || value.is_null() == Ok(true) {
                    self.style.text_color = node.defaults.style.text_color;
                    if node.tag == "icon" {
                        self.style.tint = node.defaults.style.tint;
                    }
                    self.typography.overrides.remove(flag);
                }
            }
            TypographyBoundary => self.typography_reset = variant(value, "reset"),
            TextGradient => self.typography.gradient = value.as_gradient(),
            TextDecoration => {
                use fret_core::text::TextDecorationLine as L;
                use fret_loader::schema::TextDecorationKeyword as K;
                self.typography.decoration.line = if value.is_null() == Ok(true) {
                    None
                } else {
                    value.as_u64().and_then(K::from_hash).map(|k| match k {
                        K::None => L::empty(),
                        K::Underline => L::UNDERLINE,
                        K::LineThrough => L::LINE_THROUGH,
                        K::Overline => L::OVERLINE,
                    })
                };
            }
            TextDecorationStyle => {
                use fret_core::text::TextDecorationStyle as S;
                use fret_loader::schema::TextDecorationStyleKeyword as K;
                self.typography.decoration.style = if value.is_null() == Ok(true) {
                    None
                } else {
                    value.as_u64().and_then(K::from_hash).map(|k| match k {
                        K::Solid => S::Solid,
                        K::Wavy => S::Wavy,
                        K::Dotted => S::Dotted,
                        K::Dashed => S::Dashed,
                    })
                };
            }
            TextDecorationColor => {
                self.typography.decoration.color = value.as_color();
            }
            TextDecorationThickness => {
                self.typography.decoration.thickness = self.pixels(value).map(|width| {
                    let width = width.max(0.0);
                    if input.layer.is_some() {
                        width.min(8.0 * density.surface_dp)
                    } else {
                        width
                    }
                });
            }
            TextUnderlineOffset => {
                self.typography.decoration.offset = self.pixels(value).map(|offset| {
                    if input.layer.is_some() {
                        let limit = 16.0 * density.surface_dp;
                        offset.clamp(-limit, limit)
                    } else {
                        offset
                    }
                });
            }
            TextRenderMode => {
                use fret_loader::schema::TextRenderModeKeyword as K;
                use fret_render::TextRenderMode as M;
                self.typography.render_mode = if value.is_null() == Ok(true) {
                    None
                } else {
                    value.as_u64().and_then(K::from_hash).map(|k| match k {
                        K::Auto => M::Auto,
                        K::Coverage => M::Coverage,
                        K::Sdf => M::Sdf,
                        K::Mtsdf => M::Mtsdf,
                        K::PixelCrisp => M::PixelCrisp {
                            base_ppem: 0,
                            world_aa: false,
                        },
                    })
                };
            }
            TextBoxTrim => {
                use fret_core::text::TextBoxTrim as Trim;
                use fret_loader::schema::TextBoxTrimKeyword as K;
                self.text_reveal.text_box_trim = if value.is_null() == Ok(true) {
                    None
                } else {
                    value.as_u64().and_then(K::from_hash).map(|k| match k {
                        K::Auto => Trim::Auto,
                        K::None => Trim::None,
                        K::CapAlphabetic => Trim::CapAlphabetic,
                        K::CapBaseline => Trim::CapBaseline,
                    })
                };
            }
            TextOutline => {
                // Mod typography cannot retain percentages. Explicitly clear an
                // earlier application's relative target even for a null override.
                faults.defer_field(
                    &mut self.style,
                    "text_outline.width",
                    value.field(1).filter(|_| input.layer.is_none()),
                    density,
                );
                self.typography.stroke = (|| {
                    let mut width = self.pixels(value.field(1)?)?.max(0.0);
                    if input.layer.is_some() {
                        width = width.min(4.0 * self.units.density.surface_dp);
                    }
                    Some(fret_core::text::TextStroke::new(
                        width,
                        value.field(0)?.as_color()?,
                    ))
                })();
            }
            Outline => {
                let len = value.len().unwrap_or_default();
                let field = |slot| input.layer.is_none().then(|| value.field(slot)).flatten();
                faults.defer_field(
                    &mut self.style,
                    "outline.width",
                    len.checked_sub(1).and_then(field),
                    density,
                );
                faults.defer_field(
                    &mut self.style,
                    "outline.offset",
                    if len == 3 { field(1) } else { None },
                    density,
                );
                // Record members are sorted by name: color, optional offset, width.
                let ring = (|| {
                    let len = value.len()?;
                    let color = value.field(0)?.as_color()?;
                    let width = self.pixels(value.field(len.checked_sub(1)?)?)?.max(0.0);
                    let offset = if len == 3 {
                        value
                            .field(1)
                            .and_then(|value| self.pixels(value))
                            .unwrap_or(0.0)
                    } else {
                        0.0
                    };
                    let limit = if input.layer.is_some() {
                        8.0 * self.units.density.surface_dp
                    } else {
                        f32::MAX
                    };
                    Some((color, width.min(limit), offset.clamp(-limit, limit)))
                })();
                if ring.is_some() || self.style.decoration.is_some() {
                    let (color, width, offset) = ring.unwrap_or_default();
                    let paint = self.style.decoration.get_or_insert_default();
                    paint.ring_color = color;
                    paint.ring_width = width;
                    paint.ring_offset = offset;
                }
            }
            BoxShadow => {
                for index in 0..4u8 {
                    let layer = if value.is_list_or_tuple() {
                        value.field(usize::from(index))
                    } else {
                        (index == 0).then_some(value)
                    };
                    for field in [0u8, 3, 4, 5] {
                        let source = layer
                            .filter(|_| input.layer.is_none())
                            .and_then(|v| v.field(usize::from(field)));
                        faults.defer(source, density, |ops| {
                            self.style.set_shadow_length(index, field, ops)
                        });
                    }
                }
                let limit = input.layer.map(|layer| layer.summary.max_blur_radius_dp);
                let shadows = paint::box_shadows(value, self.units, limit);
                if limit.is_some() {
                    let density = self.units.density.surface_dp.max(f32::MIN_POSITIVE);
                    for shadow in &shadows {
                        let radius_dp = shadow.blur() / density;
                        self.mod_usage.blur_radius_dp =
                            self.mod_usage.blur_radius_dp.max(radius_dp);
                        self.mod_usage.resources.offscreen_layers += u32::from(radius_dp > 0.0);
                    }
                }
                if !shadows.is_empty() || self.style.decoration.is_some() {
                    self.style.decoration.get_or_insert_default().shadows = shadows;
                }
            }
            ClipPath => self.style.clip_path = paint::clip_path(value, self.units.density),
            TextShadow => {
                use fret_core::layout::PercentBasis;
                use fret_loader::schema::text_shadow_record as fields;
                let (color, x, y, blur) = if value.len() == Some(4) {
                    (
                        fields::COLOR_4,
                        fields::X_4,
                        fields::Y_4,
                        value.field(fields::BLUR_4),
                    )
                } else {
                    (fields::COLOR_3, fields::X_3, fields::Y_3, None)
                };
                let x = value.field(x);
                let y = value.field(y);
                for (name, field) in [
                    ("text_shadow.offset_x", x),
                    ("text_shadow.offset_y", y),
                    ("text_shadow.blur", blur),
                ] {
                    faults.defer_field(
                        &mut self.style,
                        name,
                        field.filter(|_| input.layer.is_none()),
                        density,
                    );
                }
                let blur = blur
                    .and_then(|v| self.units.value_pixels(v))
                    .unwrap_or_default()
                    .max(0.);
                self.typography.shadow_blur = if input.layer.is_some() {
                    blur.min(4. * density.surface_dp)
                } else {
                    blur
                };
                self.typography.shadow = (|| {
                    let mut offset = [
                        self.units
                            .with_basis(PercentBasis::Width)
                            .value_pixels(x?)?,
                        self.units
                            .with_basis(PercentBasis::Height)
                            .value_pixels(y?)?,
                    ];
                    if input.layer.is_some() {
                        offset = offset
                            .map(|n| n.clamp(-8. * density.surface_dp, 8. * density.surface_dp));
                    }
                    Some(fret_core::text::TextShadow::new(
                        offset,
                        value.field(color)?.as_color()?,
                    ))
                })();
            }
            Cursor => {
                if let Some(asset) = value
                    .as_asset()
                    .and_then(|id| bundle.asset(id))
                    .filter(|asset| asset.kind == 5)
                {
                    self.cursor_asset = Some(asset.digest);
                    self.style.cursor = input.mount.host.inputs.cursors.get(&asset.digest).copied();
                } else {
                    self.cursor_asset = None;
                    self.style.cursor = authored_name(value, fret_core::CursorIcon::AUTHORED_NAMES)
                        .or_else(|| {
                            value
                                .as_text()
                                .and_then(|text| text.resolve(tree, bundle.text_bytes()))
                        })
                        .and_then(fret_core::CursorIcon::from_name);
                }
            }
            MaxLines => {
                self.max_lines = value
                    .as_i64()
                    .and_then(|n| u16::try_from(n).ok())
                    .and_then(std::num::NonZeroU16::new)
            }
            Truncate => {
                use fret_core::text::TextOverflow;
                self.truncate = if variant(value, "middle") {
                    TextOverflow::MiddleEllipsis
                } else if value.as_bool().unwrap_or(false) || variant(value, "ellipsis") {
                    TextOverflow::Ellipsis
                } else {
                    TextOverflow::Clip
                };
            }
            WritingMode => {
                use fret_core::text::WritingMode as Mode;
                self.text_reveal.writing_mode = Some(if variant(value, "vertical_rl") {
                    Mode::VerticalRl
                } else {
                    Mode::HorizontalTb
                });
            }
            TextOrientation => {
                use fret_core::text::TextOrientation as Orientation;
                self.text_reveal.text_orientation = Some(if variant(value, "upright") {
                    Orientation::Upright
                } else {
                    Orientation::Mixed
                });
            }
            VisibleChars => self.text_reveal.project_chars(value),
            VisibleRatio => self.text_reveal.project_ratio(value),
            VisibleCharsMode => self.text_reveal.project_mode(value, bundle, tree),
            TextEffect => self.text_reveal.project_effect(value, bundle, tree),
            CaretColor => TextReveal::project_color(&mut self.text_reveal.caret_color, value),
            SelectionColor => {
                TextReveal::project_color(&mut self.text_reveal.selection_color, value)
            }
            PlaceholderColor => {
                TextReveal::project_color(&mut self.text_reveal.placeholder_color, value)
            }
            Selectable => {
                self.selectable = value.as_bool().unwrap_or(false);
            }
            Hit => {
                self.style.hit_mode = if variant(value, "none") {
                    fret_core::HitMode::None
                } else if variant(value, "auto") {
                    fret_core::HitMode::Auto
                } else {
                    fret_core::HitMode::Solid
                };
                use fret_core::PointerFilter as P;
                self.hit = enum_value(
                    value,
                    &[
                        ("opaque", P::Stop),
                        ("force", P::Stop),
                        ("passthrough", P::IgnoreSelf),
                        ("none", P::IgnoreTree),
                    ],
                );
            }
            Transform | X | Y | Rotate | RotateX | RotateY | SkewX | SkewY | Perspective
            | Scale | ScaleX | ScaleY | Pivot | OriginX | OriginY => {
                if let Some(prop) = fret_loader::schema::AnimProp::from_name(prop.as_str()) {
                    motion::project_transform(
                        &mut self.style,
                        &mut self.transform,
                        prop,
                        value,
                        input,
                        self.units,
                    );
                }
            }
            Id => {
                if node.tag != "render_slot" {
                    return Ok(());
                }
                if let Some(id) = value.as_i64().and_then(|id| u32::try_from(id).ok()) {
                    let kind = NodeKind::RenderSlot { id };
                    if tree.tree().kind(node.node) != Some(&kind) {
                        tree.live()
                            .ok_or(rom::INVALID)?
                            .node_mut(node.node)
                            .map_err(tree_error)?
                            .set_kind(kind)
                            .map_err(tree_error)?;
                    }
                }
            }
            W | H | Size => self.computed.project_axes(
                &mut self.style,
                [prop != H, prop != W],
                value,
                density,
                &mut faults,
            ),
            OffsetX | OffsetY => self.computed.project_offset(
                &mut self.style,
                usize::from(prop == OffsetY),
                value,
                density,
                &mut faults,
            ),
            Display => self.style.display_mode = display_mode(value),
            Visible => {
                if let Some(visible) = value.as_bool() {
                    self.hidden = !visible;
                }
            }
            Direction => {
                self.style.direction = writing_direction(value);
            }
            // Density is established before projecting any unit-bearing property.
            HudScale => (),
            AspectRatio => self.style.aspect_ratio = number(value).filter(|&n| n > 0.0),
            Gap => {
                self.style.gap = value
                    .as_length()
                    .and_then(|length| faults.length(&mut self.style, value, length, density))
                    .unwrap_or(defaults.gap)
            }
            GapX | ColumnGap => {
                self.style.column_gap = value
                    .as_length()
                    .and_then(|length| faults.length(&mut self.style, value, length, density))
            }
            GapY | RowGap => {
                self.style.row_gap = value
                    .as_length()
                    .and_then(|length| faults.length(&mut self.style, value, length, density))
            }
            Pad | Margin | Inset | HitSlop => {
                let default = if matches!(prop, Pad) {
                    defaults.padding
                } else if prop == Margin {
                    defaults.margin
                } else if prop == Inset {
                    defaults.inset
                } else {
                    defaults.hit_slop
                };
                let edges = if null {
                    default
                } else {
                    inset_record(value, default, |value| {
                        faults.length(&mut self.style, value, value.as_length()?, density)
                    })
                };
                if matches!(prop, Pad) {
                    self.style.padding = edges;
                } else if prop == Margin {
                    self.style.margin = edges;
                } else if prop == Inset {
                    self.style.inset = edges;
                } else {
                    self.style.hit_slop = edges;
                }
            }
            PadX | PadY | PadStart | PadEnd | PadTop | PadBottom | MarginX | MarginY
            | MarginStart | MarginEnd | MarginTop | MarginBottom | InsetStart | InsetEnd
            | InsetTop | InsetBottom => {
                let length = value
                    .as_length()
                    .and_then(|length| faults.length(&mut self.style, value, length, density));
                if length.is_none() && !null {
                    return Ok(());
                }
                let (edges, default) =
                    if matches!(prop, PadX | PadY | PadStart | PadEnd | PadTop | PadBottom) {
                        (&mut self.style.padding, defaults.padding)
                    } else if matches!(
                        prop,
                        MarginX | MarginY | MarginStart | MarginEnd | MarginTop | MarginBottom
                    ) {
                        (&mut self.style.margin, defaults.margin)
                    } else {
                        (&mut self.style.inset, defaults.inset)
                    };
                if matches!(prop, PadX | MarginX | PadStart | MarginStart | InsetStart) {
                    edges.start = length.unwrap_or(default.start);
                }
                if matches!(prop, PadX | MarginX | PadEnd | MarginEnd | InsetEnd) {
                    edges.end = length.unwrap_or(default.end);
                }
                if matches!(prop, PadY | MarginY | PadTop | MarginTop | InsetTop) {
                    edges.top = length.unwrap_or(default.top);
                }
                if matches!(
                    prop,
                    PadY | MarginY | PadBottom | MarginBottom | InsetBottom
                ) {
                    edges.bottom = length.unwrap_or(default.bottom);
                }
            }
            Dir if self.style.topology == Some(ContainerTopology::GridLanes) => {
                self.style.grid_lanes_direction = lanes_direction(value);
            }
            Dense => {
                self.style.grid_auto_flow = if value.as_bool() == Some(true) {
                    GridAutoFlow::RowDense
                } else {
                    GridAutoFlow::Row
                };
            }
            FitTolerance => {
                self.style.fit_tolerance = if variant(value, "infinite") {
                    fret_core::layout::FitTolerance::Infinite
                } else {
                    value
                        .as_length()
                        .and_then(|v| faults.length(&mut self.style, value, v, density))
                        .map(fret_core::layout::FitTolerance::Length)
                        .unwrap_or_default()
                };
            }
            MinLines => self.style.flex_line_count = min_lines(value).unwrap_or_default(),
            Dir | Axis => {
                if let Some(axis) = value.as_u64().and_then(ScrollAxisKeyword::from_hash) {
                    if self.style.topology == Some(ContainerTopology::Flow) {
                        self.style.flow_axis = flow_axis(axis);
                    } else if prop == Axis && node.defaults.scroll_container {
                        use ScrollAxisKeyword as A;
                        use fret_core::layout::Overflow as O;
                        let plain_scroll = matches!(node.tag.as_str(), "scroll_view" | "scroll");
                        let (topology, x, y) = match axis {
                            A::X | A::Row => (ContainerTopology::Row, O::Scroll, O::Visible),
                            A::Both => (ContainerTopology::Grid, O::Scroll, O::Scroll),
                            A::Y | A::Col => (ContainerTopology::Col, O::Visible, O::Scroll),
                        };
                        // Preserve the wrapped controller's layout topology (e.g. Col stacking on
                        // DataTable/DataGrid) while still applying the requested scroll axes.
                        if plain_scroll {
                            self.style.topology = Some(topology);
                        }
                        self.style.overflow_x = x;
                        self.style.overflow_y = y;
                    }
                }
            }
            Reverse => {
                if self.style.topology == Some(ContainerTopology::Flow) {
                    self.style.flex_direction = if value.as_bool() == Some(true) {
                        FlexDirection::RowReverse
                    } else {
                        FlexDirection::Row
                    };
                }
            }
            SafeArea => {
                if self.style.topology == Some(ContainerTopology::Stack) {
                    self.style.padding = enum_value(value, &[("title", 5.0), ("action", 2.5)])
                        .map_or(EdgeInsets::ZERO, |inset| EdgeInsets {
                            start: Length::Vw(inset),
                            end: Length::Vw(inset),
                            top: Length::Vh(inset),
                            bottom: Length::Vh(inset),
                            ..EdgeInsets::ZERO
                        });
                }
            }
            Overscroll => {
                use fret_core::layout::OverscrollBehavior::{Auto, Contain};
                self.style.overscroll_behavior = if variant(value, "propagate") {
                    Auto
                } else {
                    Contain
                };
            }
            Wrap => {
                if wraps_flex_items(&node.tag) {
                    self.style.flex_wrap = flex_wrap(value);
                }
            }
            Cols | Rows => {
                if let Some(tracks) = grid_tracks(&mut self.style, value, density, &mut faults) {
                    if prop == Cols {
                        self.style.grid_template_columns = tracks;
                    } else {
                        self.style.grid_template_rows = tracks;
                    }
                }
            }
            Align => self.style.align_items = align_items(value),
            AlignX | AlignY => match axis_alignment(&self.style, prop == AlignX) {
                AxisAlignment::Main => self.style.justify_content = distribute(value),
                AxisAlignment::GridInline => self.style.justify_items = self_alignment(value),
                AxisAlignment::Cross => self.style.align_items = align_items(value),
            },
            Distribute => self.style.justify_content = distribute(value),
            CrossStretch => {
                if let Some(align) = cross_stretch(value) {
                    self.style.align_items = align;
                }
            }
            // Retain the logical axis. The effective parent can change without
            // reevaluating this declaration (contents, reparenting, flow queries).
            SelfAlignX => self.style.justify_self = self_alignment(value),
            SelfAlignY | SelfCrossAlign | SelfAlign => {
                self.style.align_self = self_alignment(value)
            }
            Anchor => {
                let anchor = value.as_u64().and_then(AnchorKeyword::from_hash);
                apply_anchor(&mut self.style, anchor, self.parent_rtl);
            }
            GridCol | GridRow | ColSpan | RowSpan => {
                if let Some(n) = value.as_i64().filter(|n| (1..=64).contains(n)) {
                    let placement = if matches!(prop, GridCol | ColSpan) {
                        &mut self.style.grid_column
                    } else {
                        &mut self.style.grid_row
                    }
                    .get_or_insert_with(Line::default);
                    if matches!(prop, ColSpan | RowSpan) {
                        placement.end = GridPlacement::Span(n as u16);
                    } else {
                        placement.start = GridPlacement::Line(n as i16);
                    }
                }
            }
            ScrollBounce => {
                self.scroll_bounce = Some(self.scroll_bounce_config(value).unwrap_or_default())
            }
            Overflow | OverflowX | OverflowY => {
                use fret_core::layout::Overflow as O;
                let overflow = enum_value(
                    value,
                    &[
                        ("visible", O::Visible),
                        ("clip", O::Clip),
                        ("scroll", O::Scroll),
                        ("auto", O::Auto),
                    ],
                )
                .unwrap_or(O::Visible);
                if prop != OverflowY {
                    self.style.overflow_x = overflow;
                }
                if prop != OverflowX {
                    self.style.overflow_y = overflow;
                }
            }
            TabIndex => self.style.tab_index = value.as_i64().and_then(|n| i32::try_from(n).ok()),
            Focusable | FocusMode => {
                use fret_core::FocusMode as F;
                if let Some(mode) = value.as_bool().map(F::from).or_else(|| {
                    enum_value(
                        value,
                        &[
                            ("none", F::None),
                            ("click", F::Click),
                            ("all", F::All),
                            ("accessibility", F::Accessibility),
                        ],
                    )
                }) {
                    self.style.focus_mode = mode;
                }
            }
            Autofocus => self.style.autofocus = value.as_bool().unwrap_or_default(),
            ZIndex => {
                if let Some(index) = value.as_i64().and_then(|n| i32::try_from(n).ok()) {
                    self.style.z_index = index;
                }
            }
            StopPropagation => self.style.stop_propagation = value.as_bool().unwrap_or_default(),
            MirrorRtl => self.style.mirror_rtl = value.as_bool().unwrap_or_default(),
            TouchAction => {
                use fret_core::input::TouchAction as T;
                self.style.touch_action = enum_value(
                    value,
                    &[
                        ("auto", T::Auto),
                        ("none", T::None),
                        ("pan_x", T::PanX),
                        ("pan_y", T::PanY),
                        ("manipulation", T::Manipulation),
                    ],
                )
                .unwrap_or_default();
            }
            Bg => {
                if null {
                    self.style.background = defaults.background;
                    if let Some(decoration) = &mut self.style.decoration {
                        decoration.gradient = None;
                    }
                } else {
                    if transparent_ink(binding, value) {
                        self.style.background = fret_render::Color::TRANSPARENT;
                        if let Some(decoration) = &mut self.style.decoration {
                            decoration.gradient = None;
                        }
                    } else {
                        paint::background(&mut self.style, value);
                    }
                }
            }
            Tint => {
                self.style.tint = if transparent_ink(binding, value) {
                    fret_render::Color::TRANSPARENT
                } else {
                    value.as_color().unwrap_or(defaults.tint)
                }
            }
            Border | BorderStart | BorderEnd | BorderTop | BorderBottom => {
                self.project_border_record(prop, value, node.node)
            }
            BorderColor | BorderStartColor | BorderEndColor | BorderLeftColor
            | BorderRightColor | BorderTopColor | BorderBottomColor => {
                self.border_color(
                    border_edge(prop),
                    transparent_ink(binding, value)
                        .then_some(fret_render::Color::TRANSPARENT)
                        .or_else(|| value.as_color()),
                    defaults.border_color,
                );
            }
            BorderGradient => {
                let gradient = value.as_gradient().map(|gradient| {
                    Box::new(
                        paint::gradient_paint(&gradient, fret_render::GradientColorSpace::Linear)
                            .into(),
                    )
                });
                if gradient.is_some() || self.style.decoration.is_some() {
                    self.style
                        .decoration
                        .get_or_insert_default()
                        .border_gradient = gradient;
                }
            }
            BorderWidth | BorderXWidth | BorderYWidth | BorderLeftWidth | BorderRightWidth
            | BorderTopWidth | BorderBottomWidth | BorderStartWidth | BorderEndWidth => {
                let width = self.units.value_pixels(value).map(|width| width.max(0.0));
                let edges = match prop {
                    BorderXWidth => &[BorderLeftWidth, BorderRightWidth][..],
                    BorderYWidth => &[BorderTopWidth, BorderBottomWidth][..],
                    _ => std::slice::from_ref(&prop),
                };
                for edge in edges {
                    faults.defer_field(&mut self.style, edge.as_str(), Some(value), density);
                }
                if prop == BorderXWidth {
                    self.border_width(BorderEdge::Left, width, defaults.border_width);
                    self.border_width(BorderEdge::Right, width, defaults.border_width);
                } else if prop == BorderYWidth {
                    self.border_width(BorderEdge::Top, width, defaults.border_width);
                    self.border_width(BorderEdge::Bottom, width, defaults.border_width);
                } else {
                    self.border_width(border_edge(prop), width, defaults.border_width);
                }
            }
            BgClip => {
                let padding_box = variant(value, "padding_box");
                if padding_box || self.style.decoration.is_some() {
                    self.style
                        .decoration
                        .get_or_insert_default()
                        .background_clip = if padding_box {
                        fret_render::BackgroundClip::PaddingBox
                    } else {
                        fret_render::BackgroundClip::BorderBox
                    };
                }
            }
            BorderStyle => {
                if let Some(style) = border_style(value) {
                    set_border_style(&mut self.style, style);
                }
            }
            Opacity => {
                self.style.opacity = number(value)
                    .map(|n| n.clamp(0.0, 1.0))
                    .unwrap_or(defaults.opacity)
            }
            Radius => {
                use fret_core::CornerRadiusMode as M;
                use fret_loader::RomCornerRadiusSpec as R;
                let spec = binding
                    .and_then(|b| {
                        input
                            .image()
                            .1
                            .attachments
                            .radius(b.owner_id, b.binding_index)
                    })
                    .unwrap_or_else(|| {
                        if variant(value, "concentric") {
                            R::Concentric
                        } else if variant(value, "parent_radius") {
                            R::ParentRadius
                        } else {
                            R::Explicit([self.pixels(value).unwrap_or_default().max(0.0); 4])
                        }
                    });
                self.style.corner_radius_mode = match spec {
                    R::Explicit([top_left, top_right, bottom_right, bottom_left]) => {
                        self.style.corners = fret_render::Corners {
                            top_left,
                            top_right,
                            bottom_right,
                            bottom_left,
                        };
                        M::Explicit
                    }
                    R::Concentric => M::Concentric,
                    R::ParentRadius => M::ParentRadius,
                };
            }
            CornerSmoothing => {
                self.style.corner_smoothing = number(value).map(fret_render::corner_smoothing);
            }
            RadiusTopStart => {
                self.style.logical_corners[0] = self.pixels(value).map(|n| n.max(0.0))
            }
            RadiusTopEnd => self.style.logical_corners[1] = self.pixels(value).map(|n| n.max(0.0)),
            RadiusBottomEnd => {
                self.style.logical_corners[2] = self.pixels(value).map(|n| n.max(0.0))
            }
            RadiusBottomStart => {
                self.style.logical_corners[3] = self.pixels(value).map(|n| n.max(0.0))
            }
            BlendMode => {
                use fret_loader::schema::BlendModeKeyword as K;
                use fret_render::BlendMode as B;
                self.style.blend_mode =
                    value
                        .as_u64()
                        .and_then(K::from_hash)
                        .map_or(B::SrcOver, |mode| match mode {
                            K::SrcOver => B::SrcOver,
                            K::Multiply => B::Multiply,
                            K::Screen => B::Screen,
                            K::Additive => B::Additive,
                            K::Darken => B::Darken,
                            K::Lighten => B::Lighten,
                            K::Subtract => B::Subtract,
                            K::DstIn => B::DstIn,
                            K::DstOut => B::DstOut,
                            K::SrcIn => B::SrcIn,
                            K::Difference => B::Difference,
                            K::Exclusion => B::Exclusion,
                        });
            }
            Isolation => {
                self.style.isolation = if variant(value, "isolate") {
                    fret_render::Isolation::Isolate
                } else {
                    fret_render::Isolation::Auto
                }
            }
            Mask => {
                self.style.mask = value
                    .as_u64()
                    .and_then(fret_loader::schema::MaskKeyword::from_hash)
                    .and_then(|keyword| match keyword {
                        fret_loader::schema::MaskKeyword::None => None,
                        fret_loader::schema::MaskKeyword::Clip => {
                            Some(fret_render::BlendMode::DstIn)
                        }
                        fret_loader::schema::MaskKeyword::Invert => {
                            Some(fret_render::BlendMode::DstOut)
                        }
                    });
            }
            FilterBlur => {
                self.style.filter_blur =
                    self.pixels(value).unwrap_or(defaults.filter_blur).max(0.0);
            }
            DropShadow => {
                use fret_loader::schema::text_shadow_record as fields;
                for (name, slot) in [
                    ("drop_shadow.x", fields::X_4),
                    ("drop_shadow.y", fields::Y_4),
                    ("drop_shadow.blur", fields::BLUR_4),
                ] {
                    faults.defer_field(
                        &mut self.style,
                        name,
                        if input.layer.is_none() {
                            value.field(slot)
                        } else {
                            None
                        },
                        density,
                    );
                }
                let shadow = (|| {
                    use fret_core::layout::PercentBasis as B;
                    let length = |slot| {
                        self.units
                            .with_basis(match slot {
                                fields::X_4 => B::Width,
                                fields::Y_4 => B::Height,
                                _ => B::MinEdge,
                            })
                            .value_pixels(value.field(slot)?)
                    };
                    Some(
                        fret_render::DropShadow::new(
                            [length(fields::X_4)?, length(fields::Y_4)?],
                            length(fields::BLUR_4)?,
                            value.field(fields::COLOR_4)?.as_color()?,
                        )
                        .sanitized(),
                    )
                })();
                self.style.drop_shadow = if let (Some(mut shadow), Some(layer)) =
                    (shadow, input.layer)
                {
                    let density = self.units.density.surface_dp.max(f32::MIN_POSITIVE);
                    let radius =
                        (shadow.blur / density).min(layer.summary.max_blur_radius_dp.min(64.0));
                    shadow.blur = radius * density;
                    shadow.offset = shadow
                        .offset
                        .map(|value| value.clamp(-32.0 * density, 32.0 * density));
                    self.mod_usage.blur_radius_dp = self.mod_usage.blur_radius_dp.max(radius);
                    self.mod_usage.resources.offscreen_layers += u32::from(shadow.color.a > 0.0);
                    Some(shadow)
                } else {
                    shadow
                };
            }
            BackdropBlur => {
                self.style.backdrop_blur = self
                    .pixels(value)
                    .map(|n| n.max(0.0))
                    .unwrap_or(defaults.backdrop_blur)
            }
            PixelSnap => {
                self.style.pixel_snap = if let Some(enabled) = value.as_bool() {
                    Some(enabled)
                } else if let Some(mode) = value.as_u64().and_then(PixelSnapKeyword::from_hash) {
                    match mode {
                        PixelSnapKeyword::Auto => None,
                        PixelSnapKeyword::None => Some(false),
                    }
                } else {
                    None
                };
            }
            Sampling => {
                use fret_render::TextureSampling as S;
                self.style.texture_sampling = value
                    .as_u64()
                    .and_then(SamplingKeyword::from_hash)
                    .map_or(defaults.texture_sampling, |mode| match mode {
                        SamplingKeyword::Linear => S::Linear,
                        SamplingKeyword::Nearest => S::Nearest,
                    });
            }
            EnsureVisibleKey => {
                if node.defaults.scroll_view {
                    self.ensure_visible = node_key(value, bundle, tree).map(|key| key.encode());
                }
            }
            FontFamily | FontSize | FontWeight | LineHeight | TextAlign | FontStyle
            | FontNumeric | LetterSpacing | Lang | OverflowWrap | TextStyle => {
                if prop == TextStyle
                    && let Some(address) = value.style_address()
                {
                    self.typography
                        .selected_style(address, input, self.units, tree)
                        .ok_or(rom::INVALID)?;
                } else if binding.is_none_or(|binding| binding.pool != 5) {
                    self.typography.evaluated(
                        prop,
                        value,
                        super::super::typography::MetricSource::new(bundle, input),
                        self.units,
                        tree,
                    );
                }
            }
            Src | Image | Icon => self
                .media
                .project_asset(prop, value, bundle, input, tree, &node.tag),
            Path | ViewBox | StrokeWidth | FillRule | StrokeLinecap | StrokeLinejoin => {
                if node.tag == "icon" {
                    self.media
                        .project_icon(prop, value, input, tree, node.node, self.units);
                }
            }
            Fit => self.media.project_fit(value),
            FallbackTexture => self.media.project_fallback_texture(input, value, tree),
            FallbackColor => self.media.project_fallback_color(value),
            Texture => self.media.project_texture(input, value, tree, &node.tag),
            Uv => self.media.project_uv(value),
            Interactive => self.media.project_interactive(value),
            StretchShrink => self.media.project_stretch_shrink(value),
            NineSlice => {
                let is_rtl = match self.style.direction {
                    LayoutDirection::Rtl => true,
                    LayoutDirection::Ltr => false,
                    LayoutDirection::Inherit => self.parent_rtl,
                };
                self.media.project_nine_slice(value, self.units, is_rtl);
            }
            InsetScale => self.media.project_inset_scale(value),
            NineSliceX | NineSliceY => {
                self.media
                    .project_nine_slice_axis(value, prop == NineSliceX, bundle, tree)
            }
            OmitCenter => self.media.project_omit_center(value),
            RadialFill => self.media.project_radial_fill(value),
            RadialStartAngle => self.media.project_radial_start(value),
            RadialClockwise => self.media.project_radial_clockwise(value),
            BgImage => self
                .media
                .project_background_image(bundle, binding, input, value, tree, self.units),
            ColorMatrix | Filter => self.media.project_color_matrix(bundle, value, tree),
            BackdropSaturation => self.media.project_backdrop_saturation(value),
            // The skin pass expands skins, and text bindings publish their own payloads.
            Skin | Text | Content | RichText | Rich => (),
            // The portal publishes these properties when it resolves the layer.
            Layer | DismissOnEscape | DismissOnBackdrop | DismissOnBlur | DismissOnWheel
            | SafeCorridor => (),
            Placeholder => {
                self.semantics.placeholder = Some(
                    value
                        .as_text()
                        .and_then(|text| text.resolve(tree, bundle.text_bytes()))
                        .filter(|text| !text.is_empty())
                        .map(smol_str::SmolStr::new),
                );
            }
            // The property bus forwards these values to the owning controller.
            Min | Max | Value | ItemKey | Label | InspectorRow | Open | Closable | Dirty
            | Expanded => (),
        }
        Ok(())
    }

    fn scroll_bounce_config(
        &self,
        value: vm::ValueRef<'_>,
    ) -> Option<fret_core::behaviors::ScrollBounceConfig> {
        use scroll_bounce_record::*;
        let [damping, enabled, max_overscroll, resistance, response] =
            std::array::from_fn::<_, { FIELDS.len() }, _>(|index| {
                let (_, ty) = FIELDS[index];
                let field = value.field(index)?;
                (field.ty() == ty).then_some(field)
            });
        let length = max_overscroll?.as_length()?;
        if MAX_OVERSCROLL_DOMAIN == fret_loader::schema::PropertyDomain::NonPercentLength
            && length.has_percent()
        {
            return None;
        }
        let max_overscroll = self.units.pixels(length)?;
        let damping = damping?.as_f64().filter(|value| DAMPING.contains(value))?;
        let resistance = resistance?
            .as_f64()
            .filter(|value| RESISTANCE.contains(value))?;
        let response = response?
            .as_f64()
            .filter(|value| RESPONSE.contains(value))?;
        MAX_OVERSCROLL
            .contains(&f64::from(max_overscroll))
            .then_some(
                fret_core::behaviors::ScrollBounceConfig::default()
                    .with_enabled(enabled?.as_bool()?)
                    .with_max_overscroll_ratio(max_overscroll)
                    .with_resistance(resistance as f32)
                    .with_rebound_response(response as f32)
                    .with_rebound_damping(damping as f32),
            )
    }

    pub(super) fn split_config(
        &self,
        value: vm::ValueRef<'_>,
    ) -> Option<fret_core::runtime::SplitScopeConfig> {
        use split_scope_record as fields;
        let field = |index, default| {
            let value = value.field(index)?;
            if value.is_null() == Ok(true) {
                Some(default)
            } else {
                self.pixels(value)
            }
        };
        let (ratio, min_split, max_split, min_field, leaf_min) = match value.len()? {
            fields::CANONICAL_LEN => (
                number(value.field(fields::RATIO)?)?,
                field(fields::MIN_SPLIT, 0.0)?,
                field(fields::MAX_SPLIT, f32::MAX)?,
                field(fields::MIN_FIELD, 0.0)?,
                field(fields::LEAF_MIN, 0.0)?,
            ),
            3 => (
                number(value.field(2)?)?,
                field(1, 0.0)?,
                field(0, f32::MAX)?,
                0.0,
                0.0,
            ),
            1 => (number(value.field(0)?)?, 0.0, f32::MAX, 0.0, 0.0),
            _ => return None,
        };
        Some(fret_core::runtime::SplitScopeConfig::new(
            ratio, min_split, max_split, min_field, leaf_min,
        ))
    }

    pub(super) fn pixels(&self, value: vm::ValueRef<'_>) -> Option<f32> {
        self.units.value_pixels(value)
    }
}

pub(in crate::runtime::mount) fn node_key<'a>(
    value: vm::ValueRef<'a>,
    bundle: &'a FretBundle,
    tree: &'a impl vm::ResolveText,
) -> Option<fret_core::value::NodeKey<'a>> {
    use fret_core::value::NodeKey;
    value
        .as_text()
        .and_then(|text| text.resolve(tree, bundle.text_bytes()))
        .map(NodeKey::Text)
        .or_else(|| value.as_u64().map(NodeKey::Unsigned))
        .or_else(|| value.as_i64().map(NodeKey::Signed))
}

pub(in crate::runtime::mount) fn spacer_horizontal(node: NodeId, tree: &UiTree) -> bool {
    tree.layout_box_parent(node)
        .is_some_and(|parent| spacer_parent_horizontal(tree, parent))
}

pub(in crate::runtime::mount) fn spacer_parent_horizontal(tree: &UiTree, parent: NodeId) -> bool {
    tree.effective_flow_axis(parent) != Some(fret_core::layout::LayoutAxis::Y)
}

pub(in crate::runtime::mount) fn validate_override(
    bundle: &FretBundle,
    entry: &rom::Override,
    profile: &MountProfile,
) -> Result<(), BundleError> {
    for record in &entry.owner.records {
        if record.tag == rom::DIRECTIVE_ATTACHMENT {
            let name = bundle.string(record.symbol).ok_or(rom::INVALID)?;
            let required = match name {
                "material" => 1 << 2,
                "transition" | "animation" => 1 << 5,
                _ => return Err(fret_loader::LoadError::ModPolicyOrBoundsViolation.into()),
            };
            if entry.caps & required == 0 {
                return Err(fret_loader::LoadError::ModPolicyOrBoundsViolation.into());
            }
        }
        if record.tag != rom::PROPERTY {
            continue;
        }
        for binding in entry.owner.refs(record) {
            let property = bundle.string(binding.name).ok_or(rom::INVALID)?;
            let Some(prop) = BuiltinProp::from_name(property).filter(|prop| prop.is_mod_allowed())
            else {
                return Err(fret_loader::LoadError::ModPolicyOrBoundsViolation.into());
            };
            if prop.mod_caps() & !entry.caps != 0
                || (matches!(prop, BuiltinProp::BackdropBlur | BuiltinProp::FilterBlur)
                    && profile.max_mod_blur_radius_dp == 0.0)
            {
                return Err(mount_error(
                    "W602",
                    "override property lacks its required capability",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn writing_direction(value: vm::ValueRef<'_>) -> LayoutDirection {
    if variant(value, "rtl") {
        LayoutDirection::Rtl
    } else if variant(value, "ltr") {
        LayoutDirection::Ltr
    } else {
        LayoutDirection::Inherit
    }
}

pub(in crate::runtime::mount) fn variant(value: vm::ValueRef<'_>, name: &str) -> bool {
    value.as_u64() == Some(blake3_64(name.as_bytes()))
}

pub(super) fn control_keyword_value(key: PropKey, value: vm::ValueRef<'_>) -> Option<UiValue> {
    use fret_loader::schema::controller_keywords as kw;
    let names: &'static [&'static str] = match key {
        PropKey::Keyword(ControlKeyword::Orientation) => kw::ORIENTATION,
        PropKey::Keyword(ControlKeyword::ValueUnit) => kw::VALUE_UNIT,
        PropKey::Keyword(ControlKeyword::Collision) => kw::COLLISION,
        PropKey::Keyword(ControlKeyword::CollisionDetection) => kw::COLLISION_DETECTION,
        PropKey::Keyword(ControlKeyword::SortableDisplacement) => kw::SORTABLE_DISPLACEMENT,
        PropKey::Keyword(ControlKeyword::Activation) => kw::ACTIVATION,
        PropKey::Keyword(ControlKeyword::Visibility) => kw::VISIBILITY,
        PropKey::Keyword(ControlKeyword::Pattern) => kw::PATTERN,
        PropKey::Keyword(ControlKeyword::SelectionFallback) => kw::SELECTION_FALLBACK,
        PropKey::Keyword(ControlKeyword::KeepLifecycle) => kw::KEEP_LIFECYCLE,
        PropKey::Keyword(ControlKeyword::IndicatorSpace) => kw::INDICATOR_SPACE,
        PropKey::Keyword(ControlKeyword::CueHaptic) => kw::CUE_HAPTIC,
        PropKey::Keyword(ControlKeyword::Side) => kw::SIDE,
        PropKey::Builtin(BuiltinProp::Align) => kw::ALIGN,
        PropKey::Keyword(ControlKeyword::SwipeDirection) => kw::SWIPE_DIRECTION,
        PropKey::Keyword(ControlKeyword::SelectionMode) => kw::SELECTION_MODE,
        _ => return None,
    };
    authored_name(value, names).map(UiValue::from)
}

fn authored_name(value: vm::ValueRef<'_>, names: &'static [&'static str]) -> Option<&'static str> {
    let discriminator = value.as_u64()?;
    names.iter().copied().find(|name| {
        let mut hash = fret_loader::Blake3Hasher::new();
        for (index, segment) in name.split('-').enumerate() {
            if index != 0 {
                hash.update(b"_");
            }
            hash.update(segment.as_bytes());
        }
        let [a, b, c, d, e, f, g, h, ..] = hash.finalize();
        discriminator == u64::from_le_bytes([a, b, c, d, e, f, g, h])
    })
}

pub(in crate::runtime::mount) fn number(value: vm::ValueRef<'_>) -> Option<f32> {
    let n = value
        .as_f64()
        .or_else(|| value.as_i64().map(|n| n as f64))? as f32;
    n.is_finite().then_some(n)
}

fn inset_record(
    value: vm::ValueRef<'_>,
    mut edges: EdgeInsets,
    mut length: impl FnMut(vm::ValueRef<'_>) -> Option<Length>,
) -> EdgeInsets {
    if let Some(all) = length(value) {
        return EdgeInsets::all(all);
    }
    let slots = [
        insets_record::START,
        insets_record::END,
        insets_record::TOP,
        insets_record::BOTTOM,
    ];
    for (slot, edge) in slots.into_iter().zip([
        &mut edges.start,
        &mut edges.end,
        &mut edges.top,
        &mut edges.bottom,
    ]) {
        if let Some(next) = value.field(slot).and_then(&mut length) {
            *edge = next;
        }
    }
    edges
}

fn display_mode(value: vm::ValueRef<'_>) -> DisplayMode {
    if variant(value, "none") {
        DisplayMode::None
    } else if variant(value, "contents") {
        DisplayMode::Contents
    } else {
        DisplayMode::Auto
    }
}

fn flow_axis(axis: ScrollAxisKeyword) -> fret_core::layout::LayoutAxis {
    use ScrollAxisKeyword::*;
    use fret_core::layout::LayoutAxis;
    match axis {
        X | Row | Both => LayoutAxis::X,
        Y | Col => LayoutAxis::Y,
    }
}

fn flex_wrap(value: vm::ValueRef<'_>) -> fret_core::layout::FlexWrap {
    use fret_core::layout::FlexWrap;
    use fret_loader::schema::FlexWrapKeyword as Keyword;
    match value.as_u64().and_then(Keyword::from_hash) {
        Some(Keyword::Balance) => FlexWrap::Balance,
        Some(Keyword::BalanceReverse) => FlexWrap::BalanceReverse,
        Some(Keyword::WrapReverse) => FlexWrap::WrapReverse,
        Some(Keyword::Wrap) => FlexWrap::Wrap,
        Some(Keyword::NoWrap) => FlexWrap::NoWrap,
        None if value.as_bool() == Some(true) => FlexWrap::Wrap,
        None => FlexWrap::NoWrap,
    }
}

fn lanes_direction(value: vm::ValueRef<'_>) -> GridLanesDirection {
    use fret_loader::schema::GridLanesDirKeyword as Keyword;
    match value.as_u64().and_then(Keyword::from_hash) {
        Some(Keyword::Row) => GridLanesDirection::Row,
        Some(Keyword::Col) => GridLanesDirection::Column,
        _ => GridLanesDirection::Normal,
    }
}

fn min_lines(value: vm::ValueRef<'_>) -> Option<u16> {
    value
        .as_i64()
        .filter(|n| (0..=64).contains(n))
        .map(|n| n as u16)
}

fn wraps_flex_items(tag: &str) -> bool {
    !matches!(tag, "carousel" | "slot_transfer")
}

fn cross_stretch(value: vm::ValueRef<'_>) -> Option<fret_core::layout::AlignItems> {
    use fret_core::layout::AlignItems;
    value.as_bool().map(|stretch| {
        if stretch {
            AlignItems::STRETCH
        } else {
            AlignItems::START
        }
    })
}

pub(in crate::runtime::mount) fn is_query_layout(name: &str, tag: &str) -> bool {
    use BuiltinProp::*;
    let prop = BuiltinProp::from_name(name);
    matches!(prop, Some(Wrap)) && wraps_flex_items(tag)
        || matches!(
            prop,
            Some(
                W | H
                    | Size
                    | Display
                    | Dir
                    | Dense
                    | FitTolerance
                    | MinLines
                    | Axis
                    | Gap
                    | GapX
                    | GapY
                    | RowGap
                    | ColumnGap
                    | Pad
                    | Align
                    | AlignX
                    | AlignY
                    | Distribute
                    | CrossStretch
            )
        )
}

pub(in crate::runtime::mount) fn container_layout(
    base: &NodeStyle,
    name: &str,
    value: vm::ValueRef<'_>,
    density: vm::UnitScale,
) -> ContainerQueryLayout {
    use BuiltinProp::*;
    let mut layout = ContainerQueryLayout::default();
    let Some(prop) = BuiltinProp::from_name(name) else {
        return layout;
    };
    // Core query rules cannot carry node-local calc handles. Leave mixed units to
    // the normal projection, which owns and publishes the calc table with the style.
    let length = |value: vm::ValueRef<'_>| value.as_length()?.to_core(density);
    match prop {
        W | H | Size => {
            let SimpleSizing::Ready(axis) = simple_sizing(value, density) else {
                // Defer both mixed units and diagnostics to the active binding.
                return layout;
            };
            if prop != H {
                layout.w = axis;
            }
            if prop != W {
                layout.h = axis;
            }
        }
        Display => layout.display = Some(display_mode(value)),
        Dir | Axis if base.topology == Some(ContainerTopology::Flow) => {
            layout.flow_axis = value
                .as_u64()
                .and_then(ScrollAxisKeyword::from_hash)
                .map(flow_axis);
        }
        Dir if base.topology == Some(ContainerTopology::GridLanes) => {
            layout.grid_lanes_direction = Some(lanes_direction(value));
        }
        Dense => layout.dense = value.as_bool(),
        FitTolerance => {
            layout.fit_tolerance = if variant(value, "infinite") {
                Some(fret_core::layout::FitTolerance::Infinite)
            } else {
                length(value).map(fret_core::layout::FitTolerance::Length)
            }
        }
        MinLines => layout.flex_line_count = min_lines(value),
        Wrap => layout.wrap = Some(flex_wrap(value)),
        Gap => layout.gap = length(value),
        GapX | ColumnGap => layout.column_gap = length(value),
        GapY | RowGap => layout.row_gap = length(value),
        Pad => {
            let mut mixed = false;
            let edges = inset_record(value, EdgeInsets::ZERO, |value| {
                let value = value.as_length()?;
                let length = value.to_core(density);
                mixed |= length.is_none();
                length
            });
            if !mixed {
                layout.padding = Some(edges);
            }
        }
        Align => layout.align_items = Some(align_items(value)),
        AlignX | AlignY => match axis_alignment(base, prop == AlignX) {
            AxisAlignment::Main => layout.justify_content = Some(distribute(value)),
            AxisAlignment::GridInline => layout.justify_items = self_alignment(value),
            AxisAlignment::Cross => layout.align_items = Some(align_items(value)),
        },
        Distribute => layout.justify_content = Some(distribute(value)),
        CrossStretch => layout.align_items = cross_stretch(value),
        _ => return layout,
    }
    layout
}

#[derive(Clone, Copy)]
enum BorderEdge {
    All,
    Start,
    End,
    Left,
    Right,
    Top,
    Bottom,
}

fn border_edge(prop: BuiltinProp) -> BorderEdge {
    use BuiltinProp::*;
    match prop {
        BorderStart | BorderStartWidth | BorderStartColor => BorderEdge::Start,
        BorderEnd | BorderEndWidth | BorderEndColor => BorderEdge::End,
        BorderLeftWidth | BorderLeftColor => BorderEdge::Left,
        BorderRightWidth | BorderRightColor => BorderEdge::Right,
        BorderTop | BorderTopWidth | BorderTopColor => BorderEdge::Top,
        BorderBottom | BorderBottomWidth | BorderBottomColor => BorderEdge::Bottom,
        _ => BorderEdge::All,
    }
}

fn border_style(value: vm::ValueRef<'_>) -> Option<fret_render::BorderStyle> {
    Some(match BorderStyleKeyword::from_hash(value.as_u64()?)? {
        BorderStyleKeyword::Solid => fret_render::BorderStyle::Solid,
        BorderStyleKeyword::Dashed => fret_render::BorderStyle::Dashed,
    })
}

fn set_border_style(style: &mut NodeStyle, border: fret_render::BorderStyle) {
    if border == fret_render::BorderStyle::Dashed || style.decoration.is_some() {
        style.decoration.get_or_insert_default().border_style = border;
    }
}

impl Projection<'_> {
    fn project_border_record(
        &mut self,
        prop: BuiltinProp,
        value: vm::ValueRef<'_>,
        node: fret_core::NodeId,
    ) {
        use border_edge_record as fields;
        let edge = border_edge(prop);
        let color = |field: vm::ValueRef<'_>| field.as_color();
        let width = |field: vm::ValueRef<'_>| self.pixels(field).map(|px| px.max(0.0));
        let (color, width, style) = match value.len() {
            Some(fields::CANONICAL_LEN) => (
                value.field(fields::COLOR).and_then(color),
                value.field(fields::WIDTH).and_then(width),
                value.field(fields::STYLE).and_then(border_style),
            ),
            Some(1 | 2) => {
                let fields = || (0..2).filter_map(|index| value.field(index));
                (
                    fields().find_map(color),
                    fields().find_map(width),
                    fields().find_map(border_style),
                )
            }
            _ => return,
        };
        if let Some(color) = color {
            self.border_color(edge, Some(color), Default::default());
        }
        if let Some(width) = width {
            let field = (0..value.len().unwrap_or_default())
                .filter_map(|i| value.field(i))
                .find(|field| field.as_length().is_some());
            let key = match edge {
                BorderEdge::All => "border_width",
                BorderEdge::Top => "border_top_width",
                BorderEdge::Bottom => "border_bottom_width",
                BorderEdge::Left => "border_left_width",
                BorderEdge::Right => "border_right_width",
                BorderEdge::Start => "border_start_width",
                BorderEdge::End => "border_end_width",
            };
            let mut faults = PropertyFaults {
                faults: &mut self.faults,
                node,
                prop,
            };
            faults.defer_field(&mut self.style, key, field, self.units.density);
            self.border_width(edge, Some(width), 0.0);
        }
        if let Some(style) = style {
            set_border_style(&mut self.style, style);
        }
    }

    fn border_width_order(&mut self, edge: BorderEdge) {
        let slot = match edge {
            BorderEdge::Start => 0,
            BorderEdge::End => 1,
            BorderEdge::Left => 2,
            BorderEdge::Right => 3,
            BorderEdge::All | BorderEdge::Top | BorderEdge::Bottom => return,
        };
        self.border_width_order[slot] = self.border_width_order.into_iter().max().unwrap_or(0) + 1;
        self.style.inline_edge_precedence[3] =
            fret_core::layout::InlineEdgePrecedence::from_order(self.border_width_order);
    }

    fn border_color_order(&mut self, edge: BorderEdge) {
        let slot = match edge {
            BorderEdge::Start => 0,
            BorderEdge::End => 1,
            BorderEdge::Left => 2,
            BorderEdge::Right => 3,
            BorderEdge::All | BorderEdge::Top | BorderEdge::Bottom => return,
        };
        self.border_color_order[slot] = self.border_color_order.into_iter().max().unwrap_or(0) + 1;
        self.style.border_color_edge_precedence =
            fret_core::layout::InlineEdgePrecedence::from_order(self.border_color_order);
    }

    fn border_color(
        &mut self,
        edge: BorderEdge,
        color: Option<fret_render::Color>,
        default: fret_render::Color,
    ) {
        self.border_color_order(edge);
        match edge {
            BorderEdge::All => self.style.border_color = color.unwrap_or(default),
            BorderEdge::Start => self.style.border_inline_colors[0] = color,
            BorderEdge::End => self.style.border_inline_colors[1] = color,
            BorderEdge::Left => self.style.border_color_overrides[0] = color,
            BorderEdge::Right => self.style.border_color_overrides[1] = color,
            BorderEdge::Top => self.style.border_color_overrides[2] = color,
            BorderEdge::Bottom => self.style.border_color_overrides[3] = color,
        }
    }

    fn border_width(&mut self, edge: BorderEdge, width: Option<f32>, default: f32) {
        self.border_width_order(edge);
        match edge {
            BorderEdge::All => self.style.border_width = width.unwrap_or(default),
            BorderEdge::Start => self.style.border_inline_widths[0] = width,
            BorderEdge::End => self.style.border_inline_widths[1] = width,
            BorderEdge::Left => self.style.border_width_overrides[0] = width,
            BorderEdge::Right => self.style.border_width_overrides[1] = width,
            BorderEdge::Top => self.style.border_width_overrides[2] = width,
            BorderEdge::Bottom => self.style.border_width_overrides[3] = width,
        }
    }
}

fn align_items(value: vm::ValueRef<'_>) -> fret_core::layout::AlignItems {
    use fret_core::layout::AlignItems as A;
    enum_value(
        value,
        &[
            ("start", A::START),
            ("end", A::END),
            ("center", A::CENTER),
            ("stretch", A::STRETCH),
            ("baseline", A::BASELINE),
        ],
    )
    .unwrap_or(A::START)
}

fn self_alignment(value: vm::ValueRef<'_>) -> Option<fret_core::layout::AlignSelf> {
    use fret_core::layout::AlignSelf as A;
    enum_value(
        value,
        &[
            ("start", A::START),
            ("end", A::END),
            ("center", A::CENTER),
            ("stretch", A::STRETCH),
            ("baseline", A::BASELINE),
        ],
    )
}

fn distribute(value: vm::ValueRef<'_>) -> fret_core::layout::JustifyContent {
    use fret_core::layout::JustifyContent as J;
    enum_value(
        value,
        &[
            ("start", J::START),
            ("end", J::END),
            ("center", J::CENTER),
            ("space_between", J::SPACE_BETWEEN),
            ("space_around", J::SPACE_AROUND),
            ("space_evenly", J::SPACE_EVENLY),
        ],
    )
    .unwrap_or(J::START)
}

enum AxisAlignment {
    Main,
    GridInline,
    Cross,
}

fn axis_alignment(style: &NodeStyle, inline: bool) -> AxisAlignment {
    use fret_core::layout::{ContainerTopology as T, LayoutAxis};
    let main = match style.topology {
        Some(T::Row) => Some(true),
        Some(T::Col) => Some(false),
        Some(T::Flow) => Some(style.flow_axis == LayoutAxis::X),
        _ => None,
    };
    if main == Some(inline) {
        AxisAlignment::Main
    } else if main.is_none() && inline {
        AxisAlignment::GridInline
    } else {
        AxisAlignment::Cross
    }
}

fn apply_anchor(style: &mut NodeStyle, anchor: Option<AnchorKeyword>, rtl: bool) {
    use AnchorKeyword::*;
    use fret_core::layout::AlignSelf as A;
    let Some(anchor) = anchor else {
        return;
    };
    let (left, right) = if rtl {
        (A::END, A::START)
    } else {
        (A::START, A::END)
    };
    let (inline, block) = match anchor {
        TopStart => (A::START, A::START),
        Top | TopCenter => (A::CENTER, A::START),
        TopEnd => (A::END, A::START),
        Start => (A::START, A::CENTER),
        Center => (A::CENTER, A::CENTER),
        End => (A::END, A::CENTER),
        BottomStart => (A::START, A::END),
        Bottom | BottomCenter => (A::CENTER, A::END),
        BottomEnd => (A::END, A::END),
        Fill => (A::STRETCH, A::STRETCH),
        TopLeft => (left, A::START),
        TopRight => (right, A::START),
        BottomLeft => (left, A::END),
        BottomRight => (right, A::END),
        Left => (left, A::CENTER),
        Right => (right, A::CENTER),
    };
    style.justify_self = Some(inline);
    style.align_self = Some(block);
}

pub(in crate::runtime::mount) fn enum_value<T: Copy>(
    value: vm::ValueRef<'_>,
    variants: &[(&str, T)],
) -> Option<T> {
    let hash = value.as_u64()?;
    variants
        .iter()
        .find_map(|&(name, value)| (hash == blake3_64(name.as_bytes())).then_some(value))
}

#[cfg(all(test, feature = "source"))]
mod tests {
    use super::*;
    use crate::{DataStore, runtime::BundleMountOptions};

    #[test]
    fn wrapped_scroll_view_applies_axis_and_ensure_visible_without_clobbering_topology() {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
extern readonly axis_mode: String

component WrappedViewport() wraps headless::DataTable {
    scroll_view(
        w: 100px,
        h: 40px,
        axis: axis_mode == "both" ? .both : axis_mode == "x" ? .x : .y,
        ensure_visible_key: "row-2",
    ) {
        frame(key: "row-1", w: 200px, h: 30px)
        frame(key: "row-2", w: 200px, h: 30px)
    }
}

export component Main() {
    col(w: 200px) {
        WrappedViewport &wrapped()
        scroll_view &plain(w: 100px, h: 40px, axis: .both) {
            frame(w: 200px, h: 80px)
        }
    }
}
"#,
        )
        .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let axis_mode = store.path("axis_mode");
        assert!(store.set(axis_mode, "both".into()));
        let tags = [crate::patch::TagSpec::new("data_table", &[])];
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_extern_paths(&[axis_mode])
                    .with_tags(&tags),
            )
            .unwrap();
        let wrapped = mount.named_node("wrapped").unwrap();
        let plain = mount.named_node("plain").unwrap();
        assert_eq!(mount.tag(wrapped), Some("data_table"));
        assert!(
            mount
                .bundle
                .lifecycle
                .tables
                .scroll_reveals
                .contains_key(&wrapped)
        );

        let plain_style = tree.style(plain).unwrap();
        assert_eq!(plain_style.topology, Some(ContainerTopology::Grid));
        assert_eq!(plain_style.overflow_x, Overflow::Scroll);
        assert_eq!(plain_style.overflow_y, Overflow::Scroll);

        let initial = tree.style(wrapped).unwrap();
        assert_eq!(initial.topology, Some(ContainerTopology::Col));
        assert_eq!(initial.overflow_x, Overflow::Scroll);
        assert_eq!(initial.overflow_y, Overflow::Scroll);

        for (mode, expected_x, expected_y) in [
            ("x", Overflow::Scroll, Overflow::Visible),
            ("y", Overflow::Visible, Overflow::Scroll),
            ("both", Overflow::Scroll, Overflow::Scroll),
        ] {
            assert!(store.set(axis_mode, mode.into()));
            mount.flush(&mut tree, &mut store).unwrap();
            let style = tree.style(wrapped).unwrap();
            assert_eq!(
                style.topology,
                Some(ContainerTopology::Col),
                "mode={mode} should preserve wrapped Col topology"
            );
            assert_eq!(style.overflow_x, expected_x, "mode={mode} overflow_x");
            assert_eq!(style.overflow_y, expected_y, "mode={mode} overflow_y");
        }
    }
}
