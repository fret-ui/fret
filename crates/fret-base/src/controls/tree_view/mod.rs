mod drag_drop;
mod guides;
pub(super) use guides::project_guides;
pub use model::delta::{TreeDelta, TreeDeltaStats, TreeRowFlags};
mod input;
mod model;
pub(in crate::runtime) mod pool_reload;
mod projection;
mod rename;
mod row_pool;
mod swipe;

use crate::controls::props::{TypedProps, value_props};
use std::{fmt, iter::successors, ops::Range, sync::Arc};

use fret_core::{
    ChangeSource, FocusMode, InputEvent, KeyCode, NavDirection, NodeId, OccupantId, PseudoState,
    SeatId, SeatSelectionCursor, SeatStamp, SelectionCore, SelectionDelta, TransactionId, UiAction,
    UiTree,
    behaviors::{Interaction, LogicalFocusRow, RowKey as TextRowKey, SelectionMode},
    input::{ControlKeys, DragKindId, DropZone, PointerButton},
    layout::Length,
    semantics::{SemanticsActions, SemanticsFlags, SemanticsRole as Role},
};
use fret_data::{
    DataStore, SandboxTags, SlotToken, UiValue, ValueKind, VirtualRowPool, VirtualRowPoolError,
    patch::CompiledModule,
    runtime::MountedBundle,
    schema::{PartSpec, PropSpec, PropType, PropertyCoercion, PropertyCoercionSpec},
};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{BaseRuntime, RoutedInput, collection::row_keys, rtl, within};
use crate::{
    ControlId, ControlKind, ControlPartSpec, ControlSpec, EditKey, EditOrigin,
    PartCardinality as Count, PartId, PortKind, RowKey, Typeahead,
    controls::Behavior,
    fuzzy::FuzzyMatch,
    projector::activation,
    registry::{CONTENT, INPUT, ITEM, TRIGGER, action_port, project, schema_parts, value_ports},
    runtime::PointerContact,
    spec::ControlPortSpec,
    virtual_axis::{ScrollAnchor, VirtualAxis, VirtualFocus, VirtualFocusRequest},
};

use drag_drop::RowDrag;
use model::{Entry, Model, TreeNavigation, Visible, row_height};
pub(super) use pool_reload::{TreeViewPoolMounts, TreeViewPoolReload, TreeViewPoolReloads};
use rename::Rename;
use row_pool::{PendingSkin, RowParts, Rows, plan_tree_window};
use swipe::RowSwipe;

const ROW_VALUE: ControlPortSpec = ControlPortSpec::value(PortKind::Value);
const INDENT: PartId = PartId("indent");
const TOGGLE: PartId = PartId("toggle");
const TREE_PARTS: [ControlPartSpec; 6] = [
    ControlPartSpec::new(CONTENT.0, Count::One),
    ControlPartSpec::new(ITEM.0, Count::ZeroOrMore),
    ControlPartSpec::new(INDENT.0, Count::ZeroOrMore),
    ControlPartSpec::new(INPUT.0, Count::ZeroOrMore),
    ControlPartSpec::new(TRIGGER.0, Count::ZeroOrMore),
    ControlPartSpec::new(TOGGLE.0, Count::ZeroOrMore),
];
const TREE_SCHEMA: [PartSpec; 6] = schema_parts(TREE_PARTS);
const NAV_KEYS: ControlKeys = ControlKeys::HORIZONTAL
    .union(ControlKeys::VERTICAL)
    .union(ControlKeys::EDGES)
    .union(ControlKeys::PAGE)
    .union(ControlKeys::ASTERISK)
    .union(ControlKeys::SELECT_ALL)
    .union(ControlKeys::ALT_UP)
    .union(ControlKeys::ALT_DOWN)
    .union(ControlKeys::F2)
    .union(Typeahead::KEYS);
const ROW_OUTPUTS: &[&str] = &[
    "data-state",
    "data-active",
    "data-disabled",
    "data-depth",
    "data-tree-focused",
    "data-editing",
    "data-drop-zone",
];

pub(crate) const TREE_VIEW: ControlSpec = ControlSpec {
    tag: "tree_view",
    kind: ControlKind::TreeView,
    sandbox_tag: SandboxTags::BOX,
    parts: &TREE_PARTS,
    ports: &[
        value_ports(ROW_VALUE)[0],
        value_ports(ROW_VALUE)[1],
        action_port("rename"),
        action_port("select"),
        action_port("activate"),
        action_port("expand"),
        action_port("delete"),
        action_port("drop"),
        action_port("toggle"),
    ],
    schema_parts: &TREE_SCHEMA,
    focus_owner: None,
    active_descendant_target: Some(ITEM),
    keyed_parts: &[ITEM],
    visual_outputs: ROW_OUTPUTS,
    parked_input_keepalive: false,
    metadata: crate::spec::TagMetadata {
        template_ref_props: &["row-template"],
        scalar_coercions: &[
            PropertyCoercionSpec::new("row-height", "row-height", PropertyCoercion::LengthPxToF64),
            PropertyCoercionSpec::new(
                "indentation",
                "indentation",
                PropertyCoercion::LengthPxToF64,
            ),
        ],
        ..crate::spec::TagMetadata::EMPTY
    },
    properties: &[
        value_props(ROW_VALUE)[0],
        value_props(ROW_VALUE)[1],
        PropSpec::new("row-height", PropType::Scalar),
        PropSpec::new("row-template", PropType::Text),
        PropSpec::new("row-capacity", PropType::Value(ValueKind::I64)),
        PropSpec::new("row-overscan", PropType::Value(ValueKind::I64)),
        PropSpec::new(
            "selection-mode",
            PropType::Enum(fret_data::runtime::controller_keywords::SELECTION_MODE),
        ),
        PropSpec::new("indentation", PropType::Scalar),
        PropSpec::new("drag-kind", PropType::Value(ValueKind::I64)),
        PropSpec::new("external-drop-kind", PropType::Value(ValueKind::I64)),
        PropSpec::new("activate-on-click", PropType::Value(ValueKind::Bool)),
        PropSpec::new("swipe-toggle", PropType::Bool),
        PropSpec::new("variable-row-height", PropType::Bool),
    ],
    projections: &[
        project(None, Role::Tree, PseudoState::INVALID, &["data-invalid"]),
        project(
            Some(ITEM),
            Role::TreeItem,
            PseudoState::SELECTED
                .union(PseudoState::OPEN)
                .union(PseudoState::DISABLED),
            ROW_OUTPUTS,
        ),
        project(
            Some(TRIGGER),
            Role::Button,
            PseudoState::OPEN.union(PseudoState::DISABLED),
            &["data-state"],
        ),
        project(Some(INPUT), Role::TextInput, PseudoState::empty(), &[]),
        project(Some(TOGGLE), Role::CheckBox, PseudoState::empty(), &[]),
    ],
};

const TREE_LEAF: ControlSpec = ControlSpec {
    projections: &[project(
        Some(ITEM),
        Role::TreeItem,
        PseudoState::SELECTED.union(PseudoState::DISABLED),
        ROW_OUTPUTS,
    )],
    ..TREE_VIEW
};

/// A row in caller-supplied sibling order. Keys are unique across the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRow<Key = TextRowKey> {
    pub(crate) key: Key,
    pub(crate) label: SmolStr,
    pub(crate) parent: Option<Key>,
    pub(crate) expanded: bool,
    pub(crate) disabled: bool,
}

impl<Key> TreeRow<Key> {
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
            parent: None,
            expanded: false,
        }
    }

    /// Logical identity, stable when the retained node is recycled.
    pub const fn key(&self) -> &Key {
        &self.key
    }

    /// Display label used for filtering and rendering.
    pub const fn label(&self) -> &SmolStr {
        &self.label
    }

    /// Parent row's key, or `None` for a top-level row.
    pub const fn parent(&self) -> Option<&Key> {
        self.parent.as_ref()
    }

    /// Sets the parent key, or `None` for a root row.
    #[must_use]
    pub fn with_parent(mut self, parent: Option<Key>) -> Self {
        self.parent = parent;
        self
    }

    /// Whether the branch is expanded in the unfiltered model.
    pub const fn expanded(&self) -> bool {
        self.expanded
    }

    /// Sets whether children are visible.
    #[must_use]
    pub const fn with_expanded(mut self, expanded: bool) -> Self {
        self.expanded = expanded;
        self
    }

    /// Whether interactions such as selection and expansion are disabled.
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

impl TreeRow {
    /// Creates an enabled, collapsed top-level row with a text key.
    pub fn new(key: impl Into<TextRowKey>, label: impl Into<SmolStr>) -> Self {
        Self::from_key(key.into(), label)
    }

    /// Builds a row whose key and parent use the typed row-key domain.
    pub fn new_typed(key: impl Into<RowKey>, label: impl Into<SmolStr>) -> TreeRow<RowKey> {
        TreeRow::from_key(key.into(), label)
    }
}

/// The fixed-topology template must declare writable local `row_key` and `label`
/// fields and one `item` part. Use `RowKey` for typed keys or `String` for a
/// legacy text projection. Optional `trigger`, `toggle` and plain-text `input`
/// parts are descendants of `item`. Bind `checked` on `toggle` to the current value.
/// The parent document supplies a `content` host slot in a vertical scroll viewport
/// and may bind `on rename(request)` or `on toggle(request)` on `tree_view`.
#[derive(Debug, Clone)]
pub struct TreeViewSkin {
    module: Arc<CompiledModule>,
    template: SmolStr,
    capacity: Option<usize>,
    overscan: usize,
    drag_kind: Option<DragKindId>,
    external_drop_kinds: SmallVec<[DragKindId; 2]>,
}

impl TreeViewSkin {
    const DEFAULT_ROW_BUDGET: usize = 32;

    /// Sets a hard cap that must cover visible and pinned rows. Remaining slots
    /// are available for overscan.
    pub fn new(module: Arc<CompiledModule>, template: impl Into<SmolStr>, capacity: usize) -> Self {
        Self {
            module,
            template: template.into(),
            capacity: Some(capacity),
            overscan: 1,
            drag_kind: None,
            external_drop_kinds: SmallVec::new(),
        }
    }

    /// Requests extra rows on each side of the viewport, subject to slot capacity.
    #[must_use]
    pub fn with_overscan(mut self, overscan: usize) -> Self {
        self.overscan = overscan;
        self
    }

    /// Enables internal row transfers with the supplied drag kind.
    /// Reserved docking and external-file kinds disable internal transfers.
    #[must_use]
    pub fn with_drag_kind(mut self, kind: DragKindId) -> Self {
        self.drag_kind =
            (!matches!(kind, DragKindId::DOCK | DragKindId::EXTERNAL_FILES)).then_some(kind);
        self
    }

    /// Registers an additional transfer drag kind accepted as an external drop onto enabled rows.
    #[must_use]
    pub fn with_external_drop_kind(mut self, kind: DragKindId) -> Self {
        if !matches!(kind, DragKindId::DOCK | DragKindId::EXTERNAL_FILES)
            && !self.external_drop_kinds.contains(&kind)
        {
            self.external_drop_kinds.push(kind);
        }
        self
    }

    fn authored(
        mount: &fret_data::runtime::MountedBundle,
        store: &DataStore,
        root: NodeId,
    ) -> Option<Self> {
        Self::from_properties(
            mount.module()?,
            None,
            |name| mount.active_prop(store, root, name),
            |name| mount.resolve_entry_template(root, name),
        )
    }

    fn from_properties<'a>(
        module: &Arc<CompiledModule>,
        retained: Option<&Self>,
        mut property: impl FnMut(&str) -> Option<UiValue>,
        resolve: impl FnOnce(&str) -> Option<&'a str>,
    ) -> Option<Self> {
        let name = property("row-template")?;
        let name = name.as_str()?;
        if name.trim().is_empty() {
            return None;
        }
        let template = match resolve(name) {
            Some(template) => template,
            None if module.is_entry_template(name) => name,
            None => return None,
        };
        let mut integer = |prop| property(prop).and_then(|value| value.as_i64());
        let capacity = integer("row-capacity")
            .map(|value| usize::try_from(value.max(1)).unwrap_or(usize::MAX));
        let overscan = usize::try_from(integer("row-overscan").unwrap_or(2).max(0))
            .unwrap_or(usize::MAX)
            .min(capacity.unwrap_or(Self::DEFAULT_ROW_BUDGET) - 1);
        let external_drop_kinds = integer("external-drop-kind")
            .and_then(|value| u32::try_from(value).ok())
            .map(DragKindId)
            .filter(|kind| !matches!(*kind, DragKindId::DOCK | DragKindId::EXTERNAL_FILES))
            .into_iter()
            .collect();
        Some(Self {
            module: Arc::clone(module),
            template: retained
                .filter(|skin| skin.template == template)
                .map_or_else(|| template.into(), |skin| skin.template.clone()),
            capacity,
            overscan,
            drag_kind: None,
            external_drop_kinds,
        })
    }

    fn matches(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.module, &other.module)
            && self.shares_pool_layout(other)
            && self.overscan == other.overscan
            && self.drag_kind == other.drag_kind
            && self.external_drop_kinds == other.external_drop_kinds
    }

    fn shares_pool_layout(&self, other: &Self) -> bool {
        self.template == other.template && self.capacity == other.capacity
    }
}

/// Failure to update a tree's logical model or its mounted row window.
#[derive(Debug)]
#[non_exhaustive]
pub enum TreeViewError {
    /// The live tree-view attachment or its content host is unavailable.
    Unavailable,
    /// Multiple rows have the same logical key.
    DuplicateKey(RowKey),
    /// A parent key is absent from the supplied rows.
    MissingParent(RowKey),
    /// The target of a keyed edit is absent.
    MissingRow(RowKey),
    /// The requested final sibling offset is beyond the end of the list.
    InvalidPosition(usize),
    /// The parent links form a cycle.
    Cycle,
    /// The row template fails an attachment or geometry requirement for a part.
    RowPart {
        /// Name of the offending or missing part.
        name: &'static str,
        /// Requirement reported by the template validator.
        requirement: &'static str,
    },
    /// The requested sizes or total scroll extent exceed the supported range.
    InvalidGeometry,
    /// Preparation or reconciliation of retained row slots failed.
    Pool(VirtualRowPoolError),
}

impl fmt::Display for TreeViewError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => {
                formatter.write_str("tree view or its content host slot is unavailable")
            }
            Self::DuplicateKey(key) => write!(formatter, "duplicate tree row key {key:?}"),
            Self::MissingParent(key) => write!(formatter, "tree row parent {key:?} does not exist"),
            Self::MissingRow(key) => write!(formatter, "missing tree row {key:?}"),
            Self::InvalidPosition(index) => write!(formatter, "invalid sibling offset {index}"),
            Self::Cycle => formatter.write_str("tree row parents form a cycle"),
            Self::RowPart { name, requirement } => {
                write!(formatter, "tree row part `{name}` {requirement}")
            }
            Self::InvalidGeometry => {
                formatter.write_str("tree view extent exceeds the layout range")
            }
            Self::Pool(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for TreeViewError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Pool(error) => Some(error),
            _ => None,
        }
    }
}

impl From<VirtualRowPoolError> for TreeViewError {
    fn from(error: VirtualRowPoolError) -> Self {
        Self::Pool(error)
    }
}

impl From<fret_core::TreeError> for TreeViewError {
    fn from(error: fret_core::TreeError) -> Self {
        Self::Pool(error.into())
    }
}

/// A vertical guide segment in a row. Coordinates are fractions of the row's height.
#[derive(Debug, Clone, PartialEq)]
pub struct IndentGuideSpan {
    pub(crate) ancestor: TextRowKey,
    pub(crate) depth: usize,
    pub(crate) span: Range<f32>,
}

impl IndentGuideSpan {
    /// Text address of the ancestor whose depth this guide follows.
    pub const fn ancestor(&self) -> &TextRowKey {
        &self.ancestor
    }

    /// Zero-based depth of the guide's ancestor.
    pub const fn depth(&self) -> usize {
        self.depth
    }

    /// Vertical interval within this row, in fractions of its height.
    pub const fn span(&self) -> &Range<f32> {
        &self.span
    }
}

/// Indentation strokes for a visible row, ordered from outermost to innermost.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct IndentGuides {
    /// Ancestor guides that continue through or terminate in this row.
    pub spans: SmallVec<[IndentGuideSpan; 4]>,
}

/// Logical presentation metadata for a visible row, including unmounted rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TreeRowInfo<'a> {
    /// Retained logical row, with its key and parent in the text address format.
    pub row: &'a TreeRow,
    /// Zero-based nesting depth in the logical tree.
    pub depth: usize,
    /// Zero-based index in the visible preorder traversal.
    pub index: usize,
    /// One-based position among visible siblings.
    pub position_in_set: usize,
    /// Number of visible siblings, including this row.
    pub size_of_set: usize,
    /// Whether this row currently exposes descendants, including during filtering.
    pub expanded: bool,
    /// Label match used for highlighting while a filter is active.
    pub matched: Option<&'a FuzzyMatch>,
}

/// Viewport-relative metadata for a presentation-only sticky parent.
#[derive(Debug, Clone, PartialEq)]
pub struct StickyParent {
    pub(crate) key: TextRowKey,
    pub(crate) label: SmolStr,
    pub(crate) depth: usize,
    pub(crate) offset: f64,
}

impl StickyParent {
    /// Text address of the logical row represented by this header.
    pub const fn key(&self) -> &TextRowKey {
        &self.key
    }

    /// Display label of the parent row.
    pub const fn label(&self) -> &SmolStr {
        &self.label
    }

    /// Zero-based nesting depth of the parent row.
    pub const fn depth(&self) -> usize {
        self.depth
    }

    /// Logical-pixel offset from the viewport top, negative while being pushed out.
    pub const fn offset(&self) -> f64 {
        self.offset
    }
}

/// Retained tree state and a bounded projection of its logical rows.
///
/// [`Self::visible_typed_keys`] includes rows outside the viewport. For a live
/// tree node, look up [`Self::row_node_by_key`] after the row window is reconciled.
#[derive(Debug)]
pub struct TreeView {
    model: Model,
    row_revision: u64,
    rows: Option<Rows>,
    skin_override: Option<TreeViewSkin>,
    pending_skin: Option<Box<PendingSkin>>,
    row_height: f32,
    variable_row_height: bool,
    row_heights: FxHashMap<RowKey, f32>,
    auto_row_heights: FxHashMap<RowKey, f32>,
    axis_cache: Option<VirtualAxis>,
    indentation: f32,
    drag_kind: Option<DragKindId>,
    focus_requests: VirtualFocus<RowKey, SeatStamp>,
    active_cursor_seat: Option<SeatStamp>,
    projected_focus_seat: Option<SeatId>,
    selection: SelectionCore<RowKey>,
    selection_delta: SelectionDelta<RowKey>,
    selection_stamp: Option<UiValue>,
    pending_cursor: Option<(EditKey, SeatSelectionCursor<RowKey>)>,
    multiple: bool,
    activate_on_click: bool,
    swipe_toggle: bool,
    typeahead: Typeahead,
    rename: Option<Rename>,
}

impl TreeView {
    pub(crate) fn typeahead_active(&self, now: std::time::Duration) -> bool {
        self.typeahead.is_active(now)
    }

    pub(crate) fn new(_: ControlKind) -> Self {
        Self {
            model: Model::default(),
            row_revision: 0,
            rows: None,
            skin_override: None,
            pending_skin: None,
            row_height: 24.0,
            variable_row_height: false,
            row_heights: FxHashMap::default(),
            auto_row_heights: FxHashMap::default(),
            axis_cache: None,
            indentation: 0.0,
            drag_kind: None,
            focus_requests: VirtualFocus::stamped(),
            active_cursor_seat: None,
            projected_focus_seat: None,
            selection: SelectionCore::default(),
            selection_delta: SelectionDelta::default(),
            selection_stamp: None,
            pending_cursor: None,
            multiple: false,
            activate_on_click: false,
            swipe_toggle: false,
            typeahead: Typeahead::default(),
            rename: None,
        }
    }

    pub(crate) fn configure(&mut self, prop: TypedProps<impl Fn(&str) -> UiValue>) {
        self.multiple = prop.smol_str("selection-mode").as_deref() == Some("multiple");
        let mode = if self.multiple {
            SelectionMode::Multiple
        } else {
            SelectionMode::Single
        };
        if self.selection.mode() != mode {
            self.selection = SelectionCore::new(mode);
            self.selection_stamp = None;
            self.pending_cursor = None;
        }
        self.activate_on_click = prop.bool("activate-on-click", false);
        self.swipe_toggle = prop.bool("swipe-toggle", false);
        let variable_row_height = prop.bool("variable-row-height", false);
        let height = row_height(prop.length_px_or_scalar("row-height"));
        let indentation = prop.nonnegative_pixels("indentation", 0.0);
        let drag_kind = prop
            .u64("drag-kind")
            .and_then(|value| u32::try_from(value).ok())
            .map(DragKindId)
            .filter(|kind| !matches!(*kind, DragKindId::DOCK | DragKindId::EXTERNAL_FILES));
        if self.row_height != height
            || self.variable_row_height != variable_row_height
            || self.indentation != indentation
            || self.drag_kind != drag_kind
        {
            let mode_toggled = self.variable_row_height != variable_row_height;
            let geometry_only = self.drag_kind == drag_kind;
            if self.row_height != height || mode_toggled {
                self.axis_cache = None;
            }
            if mode_toggled {
                self.auto_row_heights.clear();
                if let Some(rows) = &mut self.rows {
                    rows.measured_layout_revision = None;
                    rows.variable_feedback_passes = 0;
                    rows.pending_compensation = None;
                }
            }
            self.row_height = height;
            self.variable_row_height = variable_row_height;
            self.indentation = indentation;
            self.drag_kind = drag_kind;
            if geometry_only {
                self.invalidate_geometry();
            } else {
                self.invalidate_rows();
            }
        }
    }

    pub(crate) fn default_value(&self) -> UiValue {
        if self.multiple {
            UiValue::List(Default::default())
        } else {
            UiValue::Null
        }
    }

    pub(crate) fn accepts(&self, value: &UiValue) -> bool {
        match value {
            UiValue::Null => true,
            UiValue::List(keys) if self.multiple => keys.iter().all(|key| {
                RowKey::from_value(key).is_some_and(|key| self.model.indices.contains_key(&key))
            }),
            value => {
                !self.multiple
                    && RowKey::from_value(value)
                        .is_some_and(|key| self.model.indices.contains_key(&key))
            }
        }
    }
}

impl BaseRuntime {
    /// Borrows the retained tree model and realized row window for a tree-view controller.
    pub fn tree_view(&self, id: ControlId) -> Option<&TreeView> {
        match &self.controls.get(id)?.behavior {
            Behavior::TreeView(view) => Some(view),
            _ => None,
        }
    }

    fn tree_view_mut(&mut self, id: ControlId) -> Option<&mut TreeView> {
        match &mut self.controls.get_mut(id)?.behavior {
            Behavior::TreeView(view) => Some(view),
            _ => None,
        }
    }
}
