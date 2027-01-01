mod command_palette;
mod create;
mod editor;
mod input;
mod parts;
mod popup;
mod projection;
mod remote;
mod selection;
mod tag_labels;
mod virtual_item;
mod virtual_window;

use crate::controls::props::{OPEN as PALETTE_OPEN, TypedProps, pixel_property, value_props};
use std::{iter::successors, ops::Range, sync::Arc};

use fret_core::{
    ActionId, ChangeSource, CommandAvailability, EditPhase, EventKind, InputEvent, NodeId,
    OccupantId, PseudoState as P, SeatId, SeatSelectionCursor, SelectionCore, SelectionDelta,
    TransactionId, UiTree,
    behaviors::{Interaction, PlacementTarget, SelectionMode},
    input::{ControlKeys, KeyCode, NavDirection},
    semantics::{SemanticsFlags as F, SemanticsRole as Role},
};
use fret_data::{
    DataStore, SandboxTags, UiValue, WriterAuthority,
    schema::{PropSpec, PropType},
};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{BaseRuntime, RoutedInput, within};
use crate::{
    ControlId, ControlKind, ControlPartSpec, ControlPortSpec, ControlSpec, ControlState, EditKey,
    EditOrigin, OverlayOpenState, PartCardinality as Count, PartId, PartOwner, PortKind, RowKey,
    Typeahead,
    controls::Behavior,
    fuzzy::FuzzyMatch,
    port::ValuePort,
    registry::{CONTENT, INPUT, TRIGGER, action_port, project, schema_parts, value_ports},
    virtual_axis::VirtualFocus,
};

use create::CreateOption;
use editor::QueryUpdate;
use input::{CollectionOpenIntent, SelectPress};
use parts::{CollectionParts, text_label};
use popup::CollectionOpenRequest;
pub(crate) use remote::AnnouncementFormatter;
pub use remote::CollectionAnnouncement;
use remote::RemoteResults;
pub(super) use selection::{
    KeyOrder, ordered_selection, prepare_range_cursor, propose_select_all,
    repair_selection_endpoints, row_keys, same_selection, sync_selection_readback,
};
use selection::{OptionChoice, OptionItem, OptionsTopology, is_row_key, key_text, without_key};
pub(in crate::runtime) use tag_labels::{LOCAL_CHIP_ITEMS, SELECTED_LABELS, SelectedLabels};
pub use virtual_item::{CachedEligibility, VirtualFocusAnchor};
use virtual_window::{DeferredReveal, Row};

pub(crate) const OPTION: PartId = PartId("option");
pub(crate) const GROUP: PartId = PartId("group");
const GROUP_LABEL: PartId = PartId("group_label");
const GROUP_SEPARATOR: PartId = PartId("group_separator");
const FAILURE: PartId = PartId("failure");
const LOADING: PartId = PartId("loading");
const OPTION_LABEL: PartId = PartId("option_label");
const OPTION_KEYWORDS: PartId = PartId("option_keywords");
const OPTION_ALWAYS_VISIBLE: PartId = PartId("option_always_visible");
const VALUE_LABEL: PartId = PartId("value_label");
const ANCHOR: PartId = PartId("anchor");
const CLEAR: PartId = PartId("clear");
const RESULTS: PartId = PartId("results");
const SHORTCUT: PartId = PartId("shortcut");
const DISABLED_REASON: PartId = PartId("disabled_reason");
const EMPTY: PartId = PartId("empty");
const CLOSE: PartId = PartId("close");
const CHIP: PartId = PartId("chip");
const CHIP_REMOVE: PartId = PartId("chip_remove");
const CREATE: &str = "create";
const CREATE_OPTION: PartId = PartId("create_option");
const CREATE_LABEL: PartId = PartId("create_label");

const STATUS: &[&str] = &[
    "data-state",
    "data-disabled",
    "data-invalid",
    "data-value",
    "data-query",
    "data-count",
    "data-empty",
    "data-loading",
    "data-error",
    "data-composing",
    "data-open",
    "data-active",
];
const ROW_STATUS: &[&str] = &[
    "data-state",
    "data-active",
    "data-disabled",
    "data-label",
    "data-key",
    "data-shortcut",
    "data-disabled-reason",
    "data-match-graphemes",
    "data-member-edge",
    "data-selected",
];
const OPEN: P = P::OPEN.union(P::INVALID).union(P::READ_ONLY);
const VALUE: ControlPortSpec = ControlPortSpec::value(PortKind::Value);
const VISIBILITY: ControlPortSpec = ControlPortSpec {
    name: "open",
    kind: PortKind::Bool,
    phase: fret_data::schema::PortPhase::Presence,
    default_prop: None,
    request_action: Some("open_change"),
};
const OPTION_PART: ControlPartSpec = ControlPartSpec::new(OPTION.0, Count::ZeroOrMore);
const GROUP_PART: ControlPartSpec = ControlPartSpec::new(GROUP.0, Count::ZeroOrMore);
const GROUP_LABEL_PART: ControlPartSpec = ControlPartSpec::new(GROUP_LABEL.0, Count::ZeroOrMore);
const GROUP_SEPARATOR_PART: ControlPartSpec =
    ControlPartSpec::new(GROUP_SEPARATOR.0, Count::ZeroOrMore);
const LABEL_PART: ControlPartSpec = ControlPartSpec::new(OPTION_LABEL.0, Count::ZeroOrMore);
const OPTION_KEYWORDS_PART: ControlPartSpec =
    ControlPartSpec::new(OPTION_KEYWORDS.0, Count::ZeroOrMore);
const OPTION_ALWAYS_VISIBLE_PART: ControlPartSpec =
    ControlPartSpec::new(OPTION_ALWAYS_VISIBLE.0, Count::ZeroOrMore);
const POPUP_PART: ControlPartSpec = ControlPartSpec::new(CONTENT.0, Count::One);
const EDITOR_PART: ControlPartSpec = ControlPartSpec::new(INPUT.0, Count::One);
const OPTION_PROJECTION: crate::ProjectionSpec =
    project(Some(OPTION), Role::Option, P::SELECTED, ROW_STATUS);
const GROUP_PROJECTION: crate::ProjectionSpec = project(
    Some(GROUP),
    Role::Group,
    P::empty(),
    &["data-group-position"],
);
const COMMAND_INK_STATE: &[&str] = &["data-disabled"];
const SELECTION_PROPERTIES: &[PropSpec] = &[
    value_props(VALUE)[0],
    value_props(VALUE)[1],
    PropSpec::new("multiple", PropType::Bool),
];
const CLOSE_ON_SELECT: PropSpec = PropSpec::new("close-on-select", PropType::Bool);
const LIST_PARTS: [ControlPartSpec; 5] = [
    EMPTY_PART,
    ControlPartSpec::new(CONTENT.0, Count::ZeroOrOne),
    OPTION_PART,
    GROUP_PART,
    LABEL_PART,
];
const EMPTY_PART: ControlPartSpec = ControlPartSpec::new(EMPTY.0, Count::ZeroOrOne);
const TRIGGER_PART: ControlPartSpec = ControlPartSpec::new(TRIGGER.0, Count::ZeroOrOne);
const ANCHOR_PART: ControlPartSpec = ControlPartSpec::new(ANCHOR.0, Count::ZeroOrOne);
const CLEAR_PART: ControlPartSpec = ControlPartSpec::new(CLEAR.0, Count::ZeroOrOne);
const SELECT_PARTS: [ControlPartSpec; 10] = [
    ControlPartSpec::new(TRIGGER.0, Count::One),
    ANCHOR_PART,
    POPUP_PART,
    OPTION_PART,
    GROUP_PART,
    GROUP_LABEL_PART,
    GROUP_SEPARATOR_PART,
    LABEL_PART,
    ControlPartSpec::new(VALUE_LABEL.0, Count::ZeroOrOne),
    EMPTY_PART,
];
const EDITOR_PARTS: [ControlPartSpec; 11] = [
    EDITOR_PART,
    ANCHOR_PART,
    POPUP_PART,
    OPTION_PART,
    GROUP_PART,
    GROUP_LABEL_PART,
    GROUP_SEPARATOR_PART,
    LABEL_PART,
    TRIGGER_PART,
    ControlPartSpec::new(VALUE_LABEL.0, Count::ZeroOrOne),
    EMPTY_PART,
];
const COMBOBOX_PARTS: [ControlPartSpec; 18] = {
    let [
        input,
        anchor,
        content,
        option,
        group,
        group_label,
        group_separator,
        label,
        trigger,
        value_label,
        empty,
    ] = EDITOR_PARTS;
    [
        input,
        anchor,
        content,
        option,
        group,
        group_label,
        group_separator,
        label,
        trigger,
        value_label,
        empty,
        CLEAR_PART,
        ControlPartSpec::new(CHIP.0, Count::ZeroOrMore),
        ControlPartSpec::new(CHIP_REMOVE.0, Count::ZeroOrMore),
        ControlPartSpec::new(CREATE_OPTION.0, Count::ZeroOrOne),
        ControlPartSpec::new(CREATE_LABEL.0, Count::ZeroOrOne),
        ControlPartSpec::new(LOADING.0, Count::ZeroOrOne),
        ControlPartSpec::new(FAILURE.0, Count::ZeroOrOne),
    ]
};
const RESULTS_REVISION: PropSpec = PropSpec::new("results-revision", PropType::Any);
const LOADING_PROP: PropSpec = PropSpec::new("loading", PropType::Bool);
const ERROR_PROP: PropSpec = PropSpec::new("error", PropType::Bool);
const LOCAL_FILTER_PROP: PropSpec = PropSpec::new("local-filter", PropType::Bool);
const QUERY: ControlPortSpec = ControlPortSpec {
    name: "query",
    kind: PortKind::String,
    phase: fret_data::schema::PortPhase::Value,
    default_prop: Some("default-query"),
    request_action: Some("query_change"),
};
const QUERY_PROP: PropSpec = value_props(QUERY)[0];
const RESULTS_HEIGHT: PropSpec = PropSpec::new("results-height", PropType::Scalar);
const EDITOR_PROPERTIES: [PropSpec; 9] = [
    value_props(VALUE)[0],
    value_props(VALUE)[1],
    PropSpec::new("open", PropType::Bool),
    PropSpec::new("placement-gap", PropType::Scalar),
    RESULTS_HEIGHT,
    RESULTS_REVISION,
    LOADING_PROP,
    ERROR_PROP,
    LOCAL_FILTER_PROP,
];
const PALETTE_PARTS: [ControlPartSpec; 17] = [
    ControlPartSpec::new(LOADING.0, Count::ZeroOrOne),
    ControlPartSpec::new(FAILURE.0, Count::ZeroOrOne),
    TRIGGER_PART,
    POPUP_PART,
    EDITOR_PART,
    OPTION_PART,
    GROUP_PART,
    GROUP_LABEL_PART,
    GROUP_SEPARATOR_PART,
    LABEL_PART,
    OPTION_KEYWORDS_PART,
    OPTION_ALWAYS_VISIBLE_PART,
    ControlPartSpec::new(RESULTS.0, Count::ZeroOrOne),
    ControlPartSpec::new(SHORTCUT.0, Count::ZeroOrMore),
    ControlPartSpec::new(DISABLED_REASON.0, Count::ZeroOrMore),
    EMPTY_PART,
    ControlPartSpec::new(CLOSE.0, Count::ZeroOrOne),
];
const PALETTE_PROPERTIES: &[PropSpec] = &[
    RESULTS_REVISION,
    LOADING_PROP,
    ERROR_PROP,
    LOCAL_FILTER_PROP,
    value_props(PALETTE_OPEN)[0],
    value_props(PALETTE_OPEN)[1],
    QUERY_PROP,
    value_props(QUERY)[1],
    PropSpec::new("presentation", PropType::Text),
    PropSpec::new("placement-inset", PropType::Scalar),
    RESULTS_HEIGHT,
    PropSpec::new("authored-results", PropType::Bool),
    PropSpec::new("wrap-navigation", PropType::Bool),
    PropSpec::new("has-parent-page", PropType::Bool),
    PropSpec::new("item-metadata", PropType::Any),
    PropSpec::new("scrim-color", PropType::Color),
    PropSpec::new("backdrop-blur", PropType::Length),
];

const VALUE_LABEL_PROJECTION: crate::ProjectionSpec = project(
    Some(VALUE_LABEL),
    Role::Text,
    P::empty(),
    &["data-placeholder"],
);
const INLINE_TRIGGER_PROJECTION: crate::ProjectionSpec =
    project(Some(TRIGGER), Role::Button, OPEN, STATUS);
const PALETTE_TRIGGER_WRAPPER: [crate::ProjectionSpec; 1] =
    [project(Some(TRIGGER), Role::Box, OPEN, STATUS)];
const PALETTE_CLOSE_WRAPPER: [crate::ProjectionSpec; 1] =
    [project(Some(CLOSE), Role::Box, P::empty(), STATUS)];
const EDITOR_PROJECTIONS: [crate::ProjectionSpec; 7] = [
    project(None, Role::Box, OPEN, STATUS),
    project(Some(TRIGGER), Role::ComboBox, OPEN, STATUS),
    project(Some(INPUT), Role::ComboBox, OPEN, STATUS),
    project(Some(CONTENT), Role::ListBox, OPEN, STATUS),
    VALUE_LABEL_PROJECTION,
    OPTION_PROJECTION,
    GROUP_PROJECTION,
];

pub(crate) const LISTBOX: ControlSpec = ControlSpec {
    tag: "listbox",
    kind: ControlKind::Listbox,
    sandbox_tag: SandboxTags::BOX,
    parts: &LIST_PARTS,
    ports: &[
        value_ports(VALUE)[0],
        value_ports(VALUE)[1],
        action_port("select"),
    ],
    schema_parts: &schema_parts(LIST_PARTS),
    properties: &[
        SELECTION_PROPERTIES[0],
        SELECTION_PROPERTIES[1],
        SELECTION_PROPERTIES[2],
        PropSpec::new("click-replaces", PropType::Bool),
    ],
    focus_owner: None,
    active_descendant_target: Some(OPTION),
    keyed_parts: &[OPTION],
    visual_outputs: STATUS,
    parked_input_keepalive: false,
    metadata: crate::spec::TagMetadata::EMPTY,
    projections: &[
        project(None, Role::ListBox, P::INVALID.union(P::READ_ONLY), STATUS),
        OPTION_PROJECTION,
        GROUP_PROJECTION,
    ],
};

pub(crate) const SELECT: ControlSpec = ControlSpec {
    tag: "select",
    kind: ControlKind::Select,
    sandbox_tag: SandboxTags::BOX,
    parts: &SELECT_PARTS,
    ports: &[value_ports(VALUE)[0], value_ports(VALUE)[1], VISIBILITY],
    schema_parts: &schema_parts(SELECT_PARTS),
    properties: &[
        SELECTION_PROPERTIES[0],
        SELECTION_PROPERTIES[1],
        SELECTION_PROPERTIES[2],
        PropSpec::new("open", PropType::Bool),
        PropSpec::new("placement-gap", PropType::Scalar),
        RESULTS_HEIGHT,
        CLOSE_ON_SELECT,
        QUERY_PROP,
    ],
    focus_owner: Some(TRIGGER),
    active_descendant_target: Some(OPTION),
    keyed_parts: &[OPTION],
    visual_outputs: STATUS,
    parked_input_keepalive: false,
    metadata: crate::spec::TagMetadata {
        scalar_coercions: &[
            pixel_property("placement-gap"),
            pixel_property("results-height"),
        ],
        ..crate::spec::TagMetadata::EMPTY
    },
    projections: &[
        project(None, Role::Box, OPEN, STATUS),
        project(Some(TRIGGER), Role::ComboBox, OPEN, STATUS),
        project(Some(CONTENT), Role::ListBox, OPEN, STATUS),
        VALUE_LABEL_PROJECTION,
        OPTION_PROJECTION,
        GROUP_PROJECTION,
    ],
};

pub(crate) const COMBOBOX: ControlSpec = ControlSpec {
    tag: "combobox",
    kind: ControlKind::Combobox,
    parts: &COMBOBOX_PARTS,
    ports: &[
        value_ports(VALUE)[0],
        value_ports(VALUE)[1],
        VISIBILITY,
        action_port(CREATE),
    ],
    schema_parts: &schema_parts(COMBOBOX_PARTS),
    properties: &[
        EDITOR_PROPERTIES[0],
        EDITOR_PROPERTIES[1],
        EDITOR_PROPERTIES[2],
        EDITOR_PROPERTIES[3],
        RESULTS_HEIGHT,
        SELECTION_PROPERTIES[2],
        CLOSE_ON_SELECT,
        RESULTS_REVISION,
        LOADING_PROP,
        ERROR_PROP,
        PropSpec::new("selected-items", PropType::Any),
        PropSpec::new(LOCAL_CHIP_ITEMS, PropType::Any),
        PropSpec::new("remove-prefix", PropType::Text),
        LOCAL_FILTER_PROP,
        PropSpec::new("creatable", PropType::Bool),
        PropSpec::new("create-label-template", PropType::Text),
    ],
    keyed_parts: &[OPTION, CHIP, CHIP_REMOVE],
    projections: &{
        let [root, trigger, input, content, label, option, group] = EDITOR_PROJECTIONS;
        [
            root,
            trigger,
            input,
            content,
            label,
            option,
            group,
            project(Some(CREATE_OPTION), Role::Option, P::empty(), ROW_STATUS),
            project(
                Some(CHIP),
                Role::Auto,
                P::empty(),
                &[
                    "data-active",
                    "data-label",
                    "data-disabled",
                    "data-disabled-reason",
                ],
            ),
            project(
                Some(CHIP_REMOVE),
                Role::Button,
                P::DISABLED,
                &["data-disabled"],
            ),
            project(Some(CLEAR), Role::Button, P::DISABLED, &["data-disabled"]),
        ]
    },
    ..AUTOCOMPLETE
};

pub(crate) const AUTOCOMPLETE: ControlSpec = ControlSpec {
    tag: "autocomplete",
    kind: ControlKind::Autocomplete,
    sandbox_tag: SandboxTags::BOX,
    parts: &EDITOR_PARTS,
    ports: &[value_ports(VALUE)[0], value_ports(VALUE)[1], VISIBILITY],
    schema_parts: &schema_parts(EDITOR_PARTS),
    properties: &EDITOR_PROPERTIES,
    focus_owner: Some(INPUT),
    active_descendant_target: Some(OPTION),
    keyed_parts: &[OPTION],
    visual_outputs: STATUS,
    parked_input_keepalive: true,
    metadata: crate::spec::TagMetadata {
        scalar_coercions: &[
            pixel_property("placement-gap"),
            pixel_property("results-height"),
        ],
        ..crate::spec::TagMetadata::EMPTY
    },
    projections: &EDITOR_PROJECTIONS,
};

pub(crate) const COMMAND_PALETTE: ControlSpec = ControlSpec {
    tag: "command_palette",
    kind: ControlKind::CommandPalette,
    sandbox_tag: SandboxTags::BOX,
    parts: &PALETTE_PARTS,
    ports: &[
        PALETTE_OPEN,
        QUERY,
        action_port("query_change"),
        action_port("select"),
        action_port("dismiss"),
        action_port("back"),
    ],
    schema_parts: &schema_parts(PALETTE_PARTS),
    properties: PALETTE_PROPERTIES,
    focus_owner: Some(INPUT),
    active_descendant_target: Some(OPTION),
    keyed_parts: &[OPTION],
    visual_outputs: STATUS,
    parked_input_keepalive: false,
    metadata: crate::spec::TagMetadata {
        scalar_coercions: &[
            pixel_property("placement-inset"),
            pixel_property("results-height"),
        ],
        ..crate::spec::TagMetadata::EMPTY
    },
    projections: &[
        project(None, Role::Box, OPEN, STATUS),
        project(Some(TRIGGER), Role::Button, OPEN, STATUS),
        project(Some(CONTENT), Role::Auto, OPEN, STATUS),
        project(Some(INPUT), Role::ComboBox, OPEN, STATUS),
        project(Some(RESULTS), Role::ListBox, OPEN, STATUS),
        OPTION_PROJECTION,
        GROUP_PROJECTION,
        project(
            Some(OPTION_LABEL),
            Role::Auto,
            P::empty(),
            COMMAND_INK_STATE,
        ),
        project(Some(SHORTCUT), Role::Auto, P::empty(), COMMAND_INK_STATE),
    ],
};

/// An option in a caller-supplied collection, addressed by a unique stable key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionItem<Key = SmolStr> {
    pub(crate) key: Key,
    pub(crate) label: SmolStr,
    pub(crate) disabled: bool,
}

impl<Key> CollectionItem<Key> {
    /// Consumes the row and returns its key without cloning it.
    pub fn into_key(self) -> Key {
        self.key
    }

    /// Replaces the display label without changing the row identity.
    pub fn set_label(&mut self, label: impl Into<SmolStr>) {
        self.label = label.into();
    }

    /// Changes whether this row accepts interaction.
    pub fn set_disabled(&mut self, disabled: bool) {
        self.disabled = disabled;
    }

    /// Creates a row with a key in the caller’s key domain.
    pub fn from_key(key: Key, label: impl Into<SmolStr>) -> Self {
        Self {
            key,
            label: label.into(),
            disabled: false,
        }
    }

    /// Stable identity used for selection across changes in presentation order.
    pub const fn key(&self) -> &Key {
        &self.key
    }

    /// Text shown for the option and used for matching.
    pub const fn label(&self) -> &SmolStr {
        &self.label
    }

    /// Whether this option is unavailable for user selection.
    pub const fn disabled(&self) -> bool {
        self.disabled
    }

    /// Sets whether the row is disabled.
    #[must_use]
    pub const fn with_disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl CollectionItem {
    /// Creates an enabled option with a text key.
    pub fn new(key: impl Into<SmolStr>, label: impl Into<SmolStr>) -> Self {
        Self::from_key(key.into(), label)
    }

    /// Creates an enabled option in the typed key domain, including numeric identities.
    pub fn new_typed(key: impl Into<RowKey>, label: impl Into<SmolStr>) -> CollectionItem<RowKey> {
        CollectionItem::from_key(key.into(), label)
    }
}

/// A command result as evaluated against the palette's opening context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandMatch {
    pub(crate) action: ActionId,
    pub(crate) label: SmolStr,
    pub(crate) availability: CommandAvailability,
    pub(crate) shortcut: Option<SmolStr>,
    pub(crate) matched: FuzzyMatch,
}

impl CommandMatch {
    /// Registered action to invoke for this result.
    pub const fn action(&self) -> ActionId {
        self.action
    }

    /// Display label from the command registration.
    pub const fn label(&self) -> &SmolStr {
        &self.label
    }

    /// Whether the command can execute in the palette's captured context.
    pub const fn availability(&self) -> &CommandAvailability {
        &self.availability
    }

    /// Label of the effective shortcut for the context and platform, if bound.
    pub const fn shortcut(&self) -> Option<&SmolStr> {
        self.shortcut.as_ref()
    }

    /// Match score and display-label highlight ranges for the current query.
    pub const fn matched(&self) -> &FuzzyMatch {
        &self.matched
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum InitialSeed {
    #[default]
    Unseeded,
    PendingOpen,
    Applied,
}

/// Retained interaction and presentation state for a selection or command control.
///
/// A catalog-authored remote editor binds integer `results_revision` (initially
/// zero) alongside its option page. Bind `loading` and `error` to suspend activation
/// and result announcements during a fetch or retry. For remote filtering set
/// `local_filter` to false on the combobox. Return rows and revision together.
///
/// A multi-select skin mounts its `chip` parts in accepted value order. Optional
/// `selected_items` records supply `id`, `label`, `removable` (default true), `disabled`
/// and an optional `reason` for unavailable tags. Label lookup falls back to the
/// candidate page and then the key. A withdrawn record keeps an explicit denial
/// until the host restores permission or removes the selection. Only options count.
/// A multi-select Combobox can supply `local_chip_items` with public `id` and `label`
/// fields and read `selected_labels` in accepted value order. An absent local item
/// leaves a null slot, and an absent local source leaves the output null.
#[derive(Debug)]
pub struct Collection {
    kind: ControlKind,
    pub(super) field_feedback: Option<super::form::FieldFeedback>,
    parts: CollectionParts,
    multiple: bool,
    click_replaces: bool,
    inline_editor: Option<NodeId>,
    remote: RemoteResults,
    create: CreateOption,
    has_chip_metadata: bool,
    remove_prefix: Option<SmolStr>,
    selected_items: FxHashMap<RowKey, remote::ChipMetadata>,
    pub(in crate::runtime) selected_labels: Option<Box<SelectedLabels>>,
    filter_locally: bool,
    close_on_select: bool,
    chip_keys: FxHashMap<NodeId, RowKey>,
    external: bool,
    authored_virtual: bool,
    items: Vec<OptionItem>,
    deferred_items: Option<(Option<u64>, Vec<OptionItem>)>,
    indices: FxHashMap<RowKey, usize>,
    rows: Vec<Row>,
    match_styles: std::sync::Mutex<FxHashMap<NodeId, std::sync::Weak<fret_core::text::RichText>>>,
    authored_keys: FxHashMap<NodeId, RowKey>,
    mounted: FxHashMap<usize, Row>,
    row_nodes: FxHashMap<NodeId, usize>,
    positions: FxHashMap<usize, usize>,
    selection: SelectionCore<RowKey>,
    selection_delta: SelectionDelta<RowKey>,
    selection_stamp: Option<UiValue>,
    chip_order: Vec<RowKey>,
    pending_cursor: Option<(EditKey, SeatSelectionCursor<RowKey>)>,
    pending_clear: Option<EditKey>,
    free_text: Option<SmolStr>,
    pending_text: Option<(EditKey, Option<SmolStr>)>,
    active: Option<usize>,
    focus: VirtualFocus<RowKey>,
    keyboard_hover: Option<[f32; 2]>,
    visible: Option<Vec<usize>>,
    typeahead: Typeahead,
    open: OverlayOpenState,
    projected_described_by: Option<NodeId>,
    select_press: Option<SelectPress>,
    content: Option<NodeId>,
    opening_seat: SeatId,
    select_opener: Option<(OccupantId, u64)>,
    focus_seat: Option<SeatId>,
    exiting: bool,
    authored_palette: bool,
    embedded: bool,
    authored_open: Option<bool>,
    observed_open: Option<bool>,
    initial_seed: InitialSeed,
    query_binding: Option<fret_core::WriteBinding>,
    projected_query_input: Option<NodeId>,
    input_value_conflict: bool,
    bound_query: Option<SmolStr>,
    query_read_pending: bool,
    palette_open_output: bool,
    palette_query_output: bool,
    pub(in crate::runtime) palette_outputs_pending: bool,
    last_palette_open: Option<bool>,
    last_palette_query: Option<SmolStr>,
    embedded_context: Option<Arc<fret_core::CommandContext>>,
    results_height: Option<f32>,
    applied_height:
        Option<crate::controls::props::LayoutOverride<Option<fret_core::layout::AxisSizing>>>,
    placement_inset: f32,
    placement_gap: f32,
    pending_reveal: Option<DeferredReveal>,
    execution_frame: Option<u64>,
    open_request: Option<CollectionOpenRequest>,
    open_port: Option<ValuePort>,
    open_writer: WriterAuthority,
    open_writer_generation: u32,
    delegated_dismissal: Option<crate::overlay::PendingDismiss>,
    palette_dismiss: bool,
    palette_close: bool,
    wheel_remainder: f32,
    scrim_color: Option<fret_render::Color>,
    backdrop_blur: f32,
    querying: bool,
    editor_edited: bool,
    query_revision: u64,
    submitted_query: Option<(EditKey, u64)>,
    explicit_highlight: bool,
    inline_input_value: SmolStr,
    filter_query: SmolStr,
    results: Vec<CommandMatch>,
    command_indices: FxHashMap<ActionId, usize>,
    command_aliases: FxHashMap<ActionId, Vec<SmolStr>>,
    root_item_metadata: FxHashMap<RowKey, remote::ItemMetadata>,
    part_item_metadata: FxHashMap<RowKey, remote::ItemMetadata>,
    item_metadata: FxHashMap<RowKey, remote::ItemMetadata>,
    matcher: crate::fuzzy::CommandMatcherSlot,
    wrap_navigation: bool,
    has_parent_page: bool,
    wrapped_trigger: Option<OccupantId>,
    result_offset: usize,
    result_slots: FxHashMap<NodeId, ActionId>,
}

impl Collection {
    pub(crate) fn set_matcher(&mut self, matcher: crate::fuzzy::CommandMatcherSlot) {
        self.matcher = matcher;
    }

    pub(crate) fn typeahead_active(&self, now: std::time::Duration) -> bool {
        self.typeahead.is_active(now)
    }

    pub(crate) fn new(kind: ControlKind) -> Self {
        Self {
            kind,
            field_feedback: None,
            parts: CollectionParts::default(),
            multiple: false,
            click_replaces: false,
            inline_editor: None,
            remote: RemoteResults::default(),
            create: CreateOption::default(),
            has_chip_metadata: false,
            remove_prefix: None,
            selected_items: FxHashMap::default(),
            selected_labels: None,
            filter_locally: true,
            close_on_select: kind != ControlKind::Listbox,
            chip_keys: FxHashMap::default(),
            external: false,
            authored_virtual: false,
            items: Vec::new(),
            deferred_items: None,
            indices: FxHashMap::default(),
            rows: Vec::new(),
            match_styles: Default::default(),
            authored_keys: FxHashMap::default(),
            mounted: FxHashMap::default(),
            row_nodes: FxHashMap::default(),
            positions: FxHashMap::default(),
            selection: SelectionCore::default(),
            selection_delta: SelectionDelta::default(),
            selection_stamp: None,
            chip_order: Vec::new(),
            pending_cursor: None,
            pending_clear: None,
            free_text: None,
            pending_text: None,
            active: None,
            focus: VirtualFocus::default(),
            keyboard_hover: None,
            visible: None,
            typeahead: Typeahead::default(),
            open: OverlayOpenState::default(),
            projected_described_by: None,
            select_press: None,
            content: None,
            opening_seat: SeatId::PRIMARY,
            select_opener: None,
            focus_seat: None,
            exiting: false,
            authored_palette: false,
            embedded: false,
            authored_open: None,
            observed_open: None,
            initial_seed: InitialSeed::Unseeded,
            query_binding: None,
            projected_query_input: None,
            input_value_conflict: false,
            bound_query: None,
            query_read_pending: false,
            palette_open_output: false,
            palette_query_output: false,
            palette_outputs_pending: false,
            last_palette_open: None,
            last_palette_query: None,
            embedded_context: None,
            results_height: None,
            applied_height: None,
            placement_inset: 0.0,
            placement_gap: 4.0,
            pending_reveal: None,
            execution_frame: None,
            open_request: None,
            open_port: None,
            open_writer: WriterAuthority::ReadOnly,
            open_writer_generation: 0,
            delegated_dismissal: None,
            palette_dismiss: false,
            palette_close: false,
            wheel_remainder: 0.0,
            scrim_color: None,
            backdrop_blur: 0.0,
            querying: false,
            editor_edited: false,
            query_revision: 0,
            submitted_query: None,
            explicit_highlight: false,
            inline_input_value: SmolStr::default(),
            filter_query: SmolStr::default(),
            results: Vec::new(),
            command_indices: FxHashMap::default(),
            command_aliases: FxHashMap::default(),
            root_item_metadata: FxHashMap::default(),
            part_item_metadata: FxHashMap::default(),
            item_metadata: FxHashMap::default(),
            matcher: crate::fuzzy::CommandMatcherSlot::default(),
            wrap_navigation: false,
            has_parent_page: false,
            wrapped_trigger: None,
            result_offset: 0,
            result_slots: FxHashMap::default(),
        }
    }

    pub(crate) fn configure(&mut self, prop: TypedProps<impl Fn(&str) -> UiValue>) {
        let filter_locally = prop.bool("local-filter", true);
        if self.filter_locally != filter_locally {
            self.filter_locally = filter_locally;
            self.filter_options();
        }
        if self.kind == ControlKind::Combobox {
            self.configure_chips(prop.raw("selected-items"));
            self.remove_prefix = prop.smol_str("remove-prefix");
            self.create.configure(
                prop.opt_bool("creatable"),
                prop.smol_str("create-label-template"),
            );
            self.create
                .refresh(&self.filter_query, &self.items, &self.selected_items);
        }
        self.multiple = matches!(
            self.kind,
            ControlKind::Listbox | ControlKind::Select | ControlKind::Combobox
        ) && prop.bool("multiple", false);
        self.click_replaces = self.kind == ControlKind::Listbox
            && self.multiple
            && prop.bool("click-replaces", false);
        self.close_on_select = matches!(self.kind, ControlKind::Select | ControlKind::Combobox)
            .then(|| prop.bool("close-on-select", !self.multiple))
            .unwrap_or(self.popup() && !self.multiple);
        let mode = if self.multiple {
            SelectionMode::Multiple
        } else {
            SelectionMode::Single
        };
        if self.selection.mode() != mode {
            self.selection = SelectionCore::new(mode);
            self.selection_stamp = None;
            self.pending_cursor = None;
            self.focus.clear_cursors();
        }
        if self.popup() {
            self.authored_open = prop.opt_bool("open");
        }
        self.results_height = prop.pixels("results-height").filter(|h| *h >= 0.0);
        self.placement_gap = prop.pixels("placement-gap").map_or(4.0, |gap| gap.max(0.0));
        if self.palette() || self.kind == ControlKind::Select {
            let query = prop.smol_str("query");
            if self.palette() && self.initial_seed == InitialSeed::Unseeded {
                self.initial_seed =
                    if self.authored_open.is_none() && prop.bool("default-open", false) {
                        InitialSeed::PendingOpen
                    } else {
                        InitialSeed::Applied
                    };
                if query.is_none()
                    && let Some(default) = prop.smol_str("default-query")
                {
                    self.inline_input_value = default.clone();
                    self.filter_query = default;
                    self.querying = !self.filter_query.is_empty();
                    self.filter_options();
                }
            }
            if query != self.bound_query {
                self.query_read_pending = query.is_some() || self.kind == ControlKind::Select;
                self.bound_query = query;
            }
        }
        if self.palette() {
            self.embedded = prop.smol_str("presentation").as_deref() == Some("embedded");
            self.placement_inset = prop.pixels("placement-inset").unwrap_or_default();
            self.scrim_color = prop.color("scrim-color");
            self.backdrop_blur = prop.pixels("backdrop-blur").unwrap_or_default();
            self.wrap_navigation = prop.bool("wrap-navigation", false);
            self.has_parent_page = prop.bool("has-parent-page", false);
            if self.configure_item_metadata(prop.raw("item-metadata")) {
                self.filter_options();
            }
        }
    }

    pub(super) fn wants_initial_open(&self) -> bool {
        self.authored_open.is_none() && self.initial_seed == InitialSeed::PendingOpen
    }

    pub(super) fn settle_initial_open(&mut self) {
        if self.initial_seed == InitialSeed::PendingOpen {
            self.initial_seed = InitialSeed::Applied;
        }
    }

    pub(in crate::runtime) fn set_palette_output_mask(&mut self, open: bool, query: bool) {
        let added = (open && !self.palette_open_output) || (query && !self.palette_query_output);
        self.palette_open_output = open;
        self.palette_query_output = query;
        if added {
            self.palette_outputs_pending = true;
        }
        if !open {
            self.last_palette_open = None;
        }
        if !query {
            self.last_palette_query = None;
        }
    }

    pub(in crate::runtime) fn has_palette_outputs(&self) -> bool {
        self.palette() && (self.palette_open_output || self.palette_query_output)
    }

    pub(in crate::runtime) fn mark_palette_outputs_if_changed(&mut self) -> bool {
        if !self.has_palette_outputs() {
            return false;
        }
        let open_changed =
            self.palette_open_output && self.last_palette_open != Some(self.open.presented);
        let query_changed = self.palette_query_output
            && self.last_palette_query.as_deref() != Some(self.filter_query.as_str());
        if open_changed || query_changed {
            if self.palette_open_output {
                self.last_palette_open = Some(self.open.presented);
            }
            if self.palette_query_output {
                self.last_palette_query = Some(self.filter_query.clone());
            }
            self.palette_outputs_pending = true;
            return true;
        }
        false
    }

    pub(in crate::runtime) fn palette_output_value(&self, name: &str) -> Option<UiValue> {
        if !self.palette() {
            return None;
        }
        match name {
            "open" => Some(UiValue::Bool(self.open.presented)),
            "query" => Some(UiValue::from(self.filter_query.as_str())),
            _ => None,
        }
    }

    pub(in crate::runtime) fn palette_open(&self) -> bool {
        self.open.presented
    }

    pub(in crate::runtime) fn palette_bound_query(&self) -> Option<&str> {
        self.bound_query.as_deref()
    }

    pub(in crate::runtime) fn palette_open_port(&self) -> Option<&ValuePort> {
        self.open_port.as_ref()
    }

    pub(in crate::runtime) fn palette_observed_open(&self) -> Option<bool> {
        self.observed_open
    }

    pub(in crate::runtime) fn palette_input(&self) -> Option<NodeId> {
        self.parts.input
    }

    pub(in crate::runtime) fn palette_query_binding(&self) -> Option<fret_core::WriteBinding> {
        self.query_binding
    }

    pub(in crate::runtime) fn palette_input_value_conflict(&self) -> bool {
        self.input_value_conflict
    }

    pub(in crate::runtime) fn will_clear_palette_query_on_close(
        &self,
        tree: &UiTree,
        authored_open: Option<bool>,
    ) -> bool {
        self.palette()
            && authored_open == Some(false)
            && self.observed_open == Some(true)
            && self.bound_query.is_none()
            && self.open_request.is_none()
            && !self
                .content
                .is_some_and(|content| !self.embedded && tree.can_retain_exit(content))
    }

    pub(crate) fn default_value(&self) -> UiValue {
        if self.multiple {
            UiValue::List(Arc::from([]))
        } else {
            UiValue::Null
        }
    }

    pub(crate) fn accepts(&self, value: &UiValue) -> bool {
        match value {
            UiValue::Null => true,
            UiValue::List(values) if self.multiple => values.iter().all(is_row_key),
            key if !self.multiple && is_row_key(key) => !self.palette(),
            _ => false,
        }
    }

    fn editor_owner(&self, control: &ControlState) -> Option<NodeId> {
        match self.kind {
            ControlKind::Listbox => Some(control.root),
            ControlKind::Select => self.parts.trigger,
            _ => self.parts.input,
        }
    }

    pub(super) fn has_inline_input(&self, tree: &UiTree) -> bool {
        self.editable()
            && !self.palette()
            && self.parts.input.is_some_and(|input| {
                self.content
                    .is_none_or(|content| !within(tree, input, content))
            })
    }

    pub(in crate::runtime) fn is_display_contents(tree: &UiTree, node: NodeId) -> bool {
        crate::runtime::layers::Layers::is_display_contents(tree, node)
    }

    pub(in crate::runtime) fn is_palette(&self) -> bool {
        self.palette()
    }

    pub(in crate::runtime) fn is_open_presented(&self) -> bool {
        self.open.presented
    }

    pub(in crate::runtime) fn content_node(&self) -> Option<NodeId> {
        self.content
    }

    pub(in crate::runtime) fn wrapped_trigger(&self) -> Option<OccupantId> {
        self.wrapped_trigger
    }

    pub(in crate::runtime) fn take_wrapped_trigger(&mut self) -> Option<OccupantId> {
        self.wrapped_trigger.take()
    }

    pub(in crate::runtime) fn find_wrapped_trigger(&self, tree: &UiTree) -> Option<OccupantId> {
        if !self.palette() || self.content.is_none() {
            return None;
        }
        let wrapper = self.parts.trigger?;
        if !Self::is_display_contents(tree, wrapper) {
            return None;
        }
        crate::runtime::layers::Layers::first_focusable_descendant(tree, wrapper, true)
    }

    pub(super) fn resolved_trigger(&self, tree: &UiTree) -> Option<NodeId> {
        let wrapper = self.parts.trigger?;
        if Self::is_display_contents(tree, wrapper) {
            self.wrapped_trigger
                .filter(|target| target.is_live_in(tree))
                .map(|target| target.node())
                .or_else(|| {
                    crate::runtime::layers::Layers::first_focusable_descendant(tree, wrapper, false)
                        .map(|target| target.node())
                })
        } else {
            Some(wrapper)
        }
    }
}

impl BaseRuntime {
    /// Borrows collection state for search UI or logical-window selection.
    pub fn collection(&self, id: ControlId) -> Option<&Collection> {
        let Behavior::Collection(collection) = &self.controls.get(id)?.behavior else {
            return None;
        };
        Some(collection)
    }

    fn collection_mut(&mut self, id: ControlId) -> Option<&mut Collection> {
        let Behavior::Collection(collection) = &mut self.controls.get_mut(id)?.behavior else {
            return None;
        };
        Some(collection)
    }
}
