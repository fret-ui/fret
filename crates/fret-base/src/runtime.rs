#[path = "controls/carousel.rs"]
pub(crate) mod carousel;
#[path = "controls/choices.rs"]
pub(crate) mod choices;
#[path = "controls/collection/mod.rs"]
pub(crate) mod collection;
#[path = "controls/disclosure.rs"]
pub(crate) mod disclosure;
#[path = "controls/drag_number/mod.rs"]
pub(crate) mod drag_number;
#[path = "controls/form.rs"]
pub(crate) mod form;
mod input;
#[path = "controls/input_capture.rs"]
pub(crate) mod input_capture;
#[path = "controls/layers/mod.rs"]
pub(crate) mod layers;
#[path = "controls/menus/mod.rs"]
pub(crate) mod menus;
#[path = "controls/range.rs"]
pub(crate) mod range;
#[path = "controls/slot_transfer.rs"]
pub(crate) mod slot_transfer;
#[path = "controls/sortable/mod.rs"]
pub(crate) mod sortable;
mod tabs;
mod timers;
#[path = "controls/toasts.rs"]
pub(crate) mod toasts;
mod transaction;
#[path = "controls/tree_view/mod.rs"]
pub(crate) mod tree_view;
#[path = "controls/typewriter.rs"]
pub(crate) mod typewriter;
pub(crate) mod value_outputs;

use std::{
    sync::{Arc, Weak},
    time::Duration,
};

use fret_core::{
    ChangeReason, ChangeSource, ControlledValue, EventKind, FrameClockSample, NodeId, OccupantId,
    PointerId, PseudoState, SeatId, TransactionId, TreeId, UiTree,
    behaviors::{FocusDirection, FocusStep, Interaction, RovingFocus},
    input::{
        AuthoredEventInput, ControlKeys, EditReceiptDependency, InputDeviceId, KeyCode,
        NavDirection,
    },
    semantics::Orientation,
};
use fret_data::{
    BlueprintError, DataStore, PathId, UiBlueprint, UiValue, WriterAuthority,
    frame::{EditSettlement, SettlementOutcome},
    patch::{
        CompiledModule, DecoratorAttachment, EventRoute, InstanceId, MountDelta, MountOptions,
        MountedBlueprint, SubtreeBindings, TagSpec,
    },
    runtime::{BundleError, BundleMountOptions, FretBundle, MountedBundle},
    store::StoreId,
};
use rustc_hash::{FxHashMap, FxHashSet};
use slotmap::SlotMap;
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    CONTROL_SPECS, CONTROL_TAGS, ControlId, ControlProjector, ControlReadView, ControlSpec,
    DraftPhase, EditKey, PartBinding, PartDelta, PartId, PartOwner, PortDelta, RowKey, ValuePort,
    WriteIssue,
    controls::Behavior,
    mounted_parts::{boundary, mounted_spec},
    registry::{self, INPUT},
};

use input::RoutedInput;
pub use input::{ControlEvent, ControlInput, ControlInputSnapshot, SemanticDispatch};
pub use transaction::ControlledPort;
use transaction::PortValueState;

type PointerContact = (InputDeviceId, PointerId);

/// Controller changes accumulated between calls to [`BaseRuntime::take_delta`] or
/// [`BaseRuntime::take_delta_into`].
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct BaseDelta {
    /// Changes to authored part bindings.
    pub parts: Vec<PartDelta>,
    /// Changes to resolved ports and accepted values.
    pub ports: Vec<PortDelta>,
    /// Retired edit keys whose pending work was cancelled.
    pub cancelled: Vec<EditKey>,
    /// Number of node candidates visited to maintain the part index.
    pub part_nodes_visited: usize,
}

/// Retained state of one built-in controller, inspected through [`BaseRuntime::state`].
#[derive(Debug)]
pub struct ControlState {
    pub(crate) root: NodeId,
    pub(crate) spec: &'static ControlSpec,
    mount_instance: Option<InstanceId>,
    value_state: PortValueState,
    pub(crate) parts: SmallVec<[PartBinding; 6]>,
    self_part: Option<PartId>,
    behavior: Behavior,
    keys: FxHashMap<NodeId, SmolStr>,
    decorator_anchor: Option<NodeId>,
    decorator_route: Option<SmolStr>,
    actions: FxHashMap<(&'static str, NodeId), fret_data::patch::EventRoute>,
    has_value_output: bool,
}

impl std::ops::Deref for ControlState {
    type Target = PortValueState;

    fn deref(&self) -> &Self::Target {
        &self.value_state
    }
}

impl std::ops::DerefMut for ControlState {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.value_state
    }
}

impl ControlState {
    /// Returns the root node that owns the control's mounted lifetime.
    pub fn node(&self) -> NodeId {
        self.root
    }
    /// Returns the built-in behavior and authored contract for this instance.
    pub fn spec(&self) -> &'static ControlSpec {
        self.spec
    }
    /// Returns the mount instance that supplied the attachment, if any.
    pub fn mount_instance(&self) -> Option<InstanceId> {
        self.mount_instance
    }
    /// Returns the resolved route and value source for the primary port.
    pub fn port(&self) -> &ValuePort {
        &self.port
    }
    /// Returns the most recent accepted value, independent of the active preview.
    pub fn accepted_value(&self) -> &UiValue {
        &self.accepted
    }
    /// Borrows the accepted value and any draft still visible in this frame.
    pub fn controlled_value(&self) -> ControlledValue<&UiValue> {
        self.value_state.controlled_value()
    }
    /// Returns the immutable Begin value for this pending edit.
    pub fn edit_baseline(&self, key: EditKey) -> Option<&UiValue> {
        self.draft
            .as_ref()
            .filter(|draft| draft.key == key)?
            .session
            .baseline()
    }
    /// Returns the revision of the accepted value.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Returns the source attributed to the last accepted update.
    pub fn change_source(&self) -> ChangeSource {
        self.source
    }
    /// Returns the active draft's reason, or the last recorded reason when idle.
    pub fn reason(&self) -> ChangeReason {
        self.draft
            .as_ref()
            .map_or(self.reason, |draft| draft.reason)
    }
    pub(crate) fn read_view(&self) -> ControlReadView<'_> {
        ControlReadView {
            accepted: &self.accepted,
            displayed: self.displayed_value(),
            writable: self.writable(),
        }
    }
    /// Returns the phase of the active edit, including a pending receipt.
    pub fn draft_phase(&self) -> Option<DraftPhase> {
        self.draft.as_ref().map(|draft| draft.phase)
    }
    /// Returns the proposed value retained for settlement, even after its preview retires.
    pub fn draft_value(&self) -> Option<&UiValue> {
        self.value_state.logical_draft()
    }
    /// Borrows any raw text retained by the current edit, such as a partial number.
    pub fn draft_text(&self) -> Option<&str> {
        self.draft.as_ref()?.text.as_deref()
    }
    /// Returns the key of the active edit or pending commit.
    pub fn edit_key(&self) -> Option<EditKey> {
        self.draft.as_ref().map(|draft| draft.key)
    }
    /// Returns the current rejection or conflict, when one is recorded.
    pub fn issue(&self) -> Option<&WriteIssue> {
        self.issue.as_ref()
    }
    /// Lists the indexed descendant part bindings for this control.
    pub fn parts(&self) -> &[PartBinding] {
        &self.parts
    }
    /// Returns the text key of a keyed part. Numeric keys return `None`.
    pub fn part_key(&self, node: NodeId) -> Option<&str> {
        match &self.behavior {
            Behavior::Tabs(tabs) => tabs.keys.get(&node)?.as_str(),
            Behavior::Choices(choices) => choices.keys.get(&node)?.as_str(),
            Behavior::Disclosure(disclosure) if self.spec.kind == crate::ControlKind::Accordion => {
                disclosure.keys.get(&node)?.as_str()
            }
            Behavior::SlotTransfer(transfer) => transfer.keys.get(&node)?.as_str(),
            Behavior::Sortable(sortable) => sortable.keys.get(&node)?.as_str(),
            _ => self.keys.get(&node).map(SmolStr::as_str),
        }
    }
    /// Returns the first node bound to the role, falling back to the root or decorator trigger.
    pub fn part(&self, part: PartId) -> Option<NodeId> {
        self.parts
            .iter()
            .find(|binding| binding.owner.part == part)
            .map(|binding| binding.node)
            .or_else(|| (self.self_part == Some(part)).then_some(self.root))
            .or_else(|| {
                (part == crate::registry::TRIGGER)
                    .then_some(self.decorator_anchor)
                    .flatten()
            })
    }

    /// Returns the visible draft if it is still being previewed, otherwise the accepted value.
    pub fn displayed_value(&self) -> &UiValue {
        self.controlled_value().draft.unwrap_or(&self.accepted)
    }

    /// Returns the authored name of a drag-number group that scrubs together.
    pub fn scrub_group(&self) -> Option<&str> {
        match &self.behavior {
            Behavior::DragNumber(number) if !number.scrub_group.is_empty() => {
                Some(number.scrub_group.as_str())
            }
            _ => None,
        }
    }

    pub(crate) fn projected_state(&self) -> PseudoState {
        let mut state = PseudoState::empty();
        state.set(PseudoState::INVALID, self.issue.is_some());
        state.set(PseudoState::READ_ONLY, !self.writable());
        state
    }

    pub(crate) fn writable(&self) -> bool {
        self.value_state.writable()
    }

    fn accepts_value(&self, value: &UiValue) -> bool {
        self.behavior.accepts(value)
    }

    fn accepts_edit(&self, value: &UiValue) -> bool {
        // Selection requests carry a RowKey even when the backing path is nullable.
        self.accepts_value(value)
            && !(matches!(
                self.spec.kind,
                crate::ControlKind::Tabs | crate::ControlKind::RadioGroup
            ) && *value == UiValue::Null
                && self.port.request_route().is_some())
    }
}

#[derive(Debug)]
struct MountedControls {
    view: Option<fret_core::layout::ViewportMetrics>,
    relative_lengths: FxHashSet<ControlId>,
    module: Option<Weak<CompiledModule>>,
    ids: FxHashSet<ControlId>,
    attached: FxHashSet<ControlId>,
    delta: MountDelta,
}

#[derive(Clone, Copy)]
pub(crate) enum ControlMount<'a> {
    Source(&'a MountedBlueprint),
    Bundle(&'a MountedBundle),
}

impl<'mount> ControlMount<'mount> {
    fn root(self) -> NodeId {
        match self {
            Self::Source(mount) => mount.root(),
            Self::Bundle(mount) => mount.root(),
        }
    }

    fn root_instance(self) -> InstanceId {
        match self {
            Self::Source(mount) => mount.root_instance(),
            Self::Bundle(mount) => mount.root_instance(),
        }
    }

    pub(super) fn input_seat_role(self, node: NodeId) -> Option<&'mount str> {
        match self {
            Self::Source(mount) => mount.input_seat_role(node),
            Self::Bundle(mount) => mount.input_role(node),
        }
    }

    pub(super) fn input_scope_seat(
        self,
        tree: &UiTree,
        store: &DataStore,
        node: NodeId,
    ) -> Option<SeatId> {
        match self {
            Self::Source(mount) => mount.input_scope_seat(tree, store, node),
            Self::Bundle(mount) => mount.input_scope_seat(tree, node),
        }
    }

    pub(crate) fn is_live_node(self, node: NodeId) -> bool {
        match self {
            Self::Source(mount) => mount.is_live_node(node),
            Self::Bundle(mount) => mount.is_live_node(node),
        }
    }

    fn spec(self, node: NodeId) -> Option<&'static ControlSpec> {
        match self {
            Self::Source(mount) => mounted_spec(mount, node),
            Self::Bundle(mount) => {
                let tag = mount.live_tag(node)?;
                mount
                    .registered_tags()
                    .iter()
                    .find(|spec| spec.tag == tag)?;
                CONTROL_SPECS.iter().find(|spec| spec.tag == tag)
            }
        }
    }

    fn boundary(self, tree: &UiTree, node: NodeId) -> Option<NodeId> {
        let owner = match self {
            Self::Source(m) => m.wire_owner(node),
            Self::Bundle(m) => m
                .is_live_node(node)
                .then(|| m.wire_owner(node))
                .flatten()
                .filter(|&owner| m.is_live_node(owner)),
        };
        if let Some(owner) = owner.filter(|&id| id != node) {
            return Some(owner);
        }
        match self {
            Self::Source(mount) => boundary(tree, mount, node),
            Self::Bundle(mount) => std::iter::successors(tree.parent(node), |&id| tree.parent(id))
                .take_while(|&id| mount.is_live_node(id))
                .find(|&id| {
                    mount.live_tag(id).is_some_and(|name| {
                        mount
                            .registered_tags()
                            .iter()
                            .any(|tag| tag.tag == name && tag.is_part_boundary())
                    })
                }),
        }
    }

    fn children<'tree>(
        self,
        tree: &'tree UiTree,
        node: NodeId,
    ) -> impl Iterator<Item = NodeId> + 'tree
    where
        'mount: 'tree,
    {
        tree.children(node)
            .iter()
            .copied()
            .filter(move |&child| self.is_live_node(child))
    }

    fn controller_part(self, node: NodeId) -> Option<&'mount str> {
        match self {
            Self::Source(mount) => mount
                .is_live_node(node)
                .then(|| mount.controller_part(node))
                .flatten(),
            Self::Bundle(mount) => mount.live_part(node),
        }
    }

    fn self_part(self, node: NodeId) -> Option<&'mount str> {
        match self {
            Self::Source(mount) => mount.self_part(node),
            Self::Bundle(mount) => mount.live_self_part(node),
        }
    }

    pub(crate) fn active_prop(
        self,
        store: &DataStore,
        node: NodeId,
        prop: &str,
    ) -> Option<UiValue> {
        match self {
            Self::Source(mount) => mount.active_prop(store, node, prop),
            Self::Bundle(mount) => mount.active_property(store, node, prop).cloned(),
        }
    }

    fn is_authored_read_only(self, store: &DataStore, node: NodeId) -> bool {
        match self {
            Self::Source(mount) => mount.is_authored_read_only(store, node),
            Self::Bundle(mount) => mount.is_authored_read_only(store, node),
        }
    }

    pub(crate) fn write_binding(self, node: NodeId, prop: &str) -> Option<fret_core::WriteBinding> {
        match self {
            Self::Source(mount) => mount.write_binding(node, prop),
            Self::Bundle(mount) => mount.node_write_binding(node, prop),
        }
    }

    pub(crate) fn has_authored_prop(self, store: &DataStore, node: NodeId, prop: &str) -> bool {
        match self {
            Self::Source(mount) => {
                mount.property_source(node, prop).is_some()
                    || mount.active_prop(store, node, prop).is_some()
            }
            Self::Bundle(mount) => {
                mount.has_active_property(node, prop)
                    || mount.active_property(store, node, prop).is_some()
            }
        }
    }

    pub(crate) fn set_subtree_bindings(
        self,
        store: &mut DataStore,
        node: NodeId,
        policy: fret_data::patch::SubtreeBindings,
    ) {
        match self {
            Self::Source(mount) => mount.set_subtree_bindings(store, node, policy),
            Self::Bundle(mount) => mount.set_subtree_bindings(store, node, policy),
        };
    }

    pub(crate) fn event_route(
        self,
        tree: &UiTree,
        node: NodeId,
        event: &EventKind,
    ) -> Option<EventRoute> {
        match self {
            Self::Source(mount) => mount.event_route(tree, node, event),
            Self::Bundle(mount) => {
                mount.is_live_node(node).then_some(())?;
                tree.authored_handler(node, event).map(EventRoute::Authored)
            }
        }
    }

    pub(crate) fn request_route(
        self,
        tree: &UiTree,
        store: &DataStore,
        node: NodeId,
        event: &EventKind,
    ) -> Option<EventRoute> {
        match self {
            Self::Source(mount) => mount.request_route(tree, store, node, event),
            Self::Bundle(mount) => {
                mount.is_live_node(node).then_some(())?;
                store
                    .has_deliverable_event(tree, node, event)
                    .then(|| tree.authored_handler(node, event).map(EventRoute::Authored))
                    .flatten()
            }
        }
    }

    pub(crate) fn virtual_row_lease_for_node(
        self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<fret_data::patch::VirtualRowLease> {
        match self {
            Self::Source(mount) => mount.virtual_row_lease_for_node(tree, node),
            Self::Bundle(_) => None,
        }
    }

    pub(crate) fn virtual_item_key(
        self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<&'mount fret_data::patch::VirtualItemKey> {
        match self {
            Self::Source(mount) => mount.virtual_item_key(tree, node),
            Self::Bundle(_) => None,
        }
    }

    fn authored_cue(self, store: &DataStore, node: NodeId) -> Option<fret_core::input::CueSpec> {
        match self {
            Self::Source(mount) => mount.authored_cue(store, node),
            Self::Bundle(mount) => mount.authored_cue(store, node),
        }
    }

    fn decorators(self) -> &'mount [DecoratorAttachment] {
        match self {
            Self::Source(mount) => mount.decorator_attachments(),
            Self::Bundle(mount) => mount.decorator_attachments(),
        }
    }

    fn has_controller_output(self, node: NodeId, name: &str) -> bool {
        match self {
            Self::Source(mount) => mount.has_controller_output(node, name),
            Self::Bundle(mount) => mount.has_controller_output(node, name),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LifecycleRetire {
    SessionReset,
    Unmount,
}

/// Retains controls for one tree and store. A presenter supplies input events and frame numbers.
#[derive(Debug, Default)]
pub struct BaseRuntime {
    frame_view: Option<(NodeId, fret_core::layout::ViewportMetrics)>,
    owner: Option<(TreeId, StoreId)>,
    seat_scopes: FxHashMap<InstanceId, input::SeatScopes>,
    owned_seat_scopes: FxHashMap<SeatId, OccupantId>,
    seat_scope_candidates: FxHashMap<SeatId, OccupantId>,
    projector: Option<ControlProjector>,
    controls: SlotMap<ControlId, ControlState>,
    drag_number_count: usize,
    roots: FxHashMap<NodeId, ControlId>,
    mount_controls: FxHashMap<InstanceId, MountedControls>,
    publication_deltas: SmallVec<[(InstanceId, MountDelta); 4]>,
    pending_value_outputs: FxHashMap<InstanceId, FxHashSet<ControlId>>,
    value_output_work: Vec<ControlId>,
    value_output_seen: FxHashSet<ControlId>,
    affected_controls: Vec<ControlId>,
    owners: FxHashMap<NodeId, PartOwner>,
    decorators: FxHashMap<NodeId, SmallVec<[ControlId; 2]>>,
    decorator_attachments: Vec<DecoratorAttachment>,
    frame: u64,
    last_frame_epoch: Option<(TreeId, u64)>,
    unassigned_row_sources: FxHashSet<PathId>,
    controls_with_readbacks: FxHashSet<ControlId>,
    active_edits: FxHashSet<ControlId>,
    form_validation: FxHashMap<ControlId, form::FormValidation>,
    numbers: drag_number::NumberRuntime,
    space_presses: choices::SpacePressTable,
    timed: timers::TimedControls,
    timed_work: Vec<ControlId>,
    spring_loads: FxHashMap<NodeId, ControlId>,
    paused_toasts: FxHashSet<ControlId>,
    toast_grids: FxHashSet<ControlId>,
    autoplay_carousels: FxHashSet<ControlId>,
    track_carousels: FxHashSet<ControlId>,
    carousel_work: Vec<ControlId>,
    revealing_typewriters: FxHashSet<ControlId>,
    indicators: FxHashSet<ControlId>,
    pending_ime_announcements: SmallVec<[(ControlId, u64); 2]>,
    anchored_overlays: FxHashSet<ControlId>,
    hover_sync_scratch: Vec<ControlId>,
    overlay_anchor_scratch: Vec<ControlId>,
    layer_route_scratch: Vec<ControlId>,
    layer_hover_route_scratch: Vec<(bool, ControlId)>,
    layer_authored_scratch: Vec<NodeId>,
    layer_pref_scratch: Vec<ControlId>,
    drawer_retreat_scratch: Vec<layers::DrawerStackEntry>,
    pub(crate) floating: crate::overlay::OverlayRequests,
    tabs: tabs::TabRuntime,
    menus: menus::MenuRuntime,
    pub(crate) defer_typewriter_wakes: bool,
    pub(crate) deferred_typewriter_wakes: SmallVec<[NodeId; 2]>,
    pub(crate) defer_collection_reveals: bool,
    pending_collection_reveals: FxHashSet<ControlId>,
    picked_transfers: FxHashSet<ControlId>,
    active_sortables: FxHashSet<ControlId>,
    sortable_work: Vec<ControlId>,
    armed_captures: FxHashMap<(NodeId, SeatId), ControlId>,
    captured_presses: SmallVec<[input_capture::CapturedPress; 4]>,
    range_drags: FxHashMap<PointerContact, ControlId>,
    ranges: Vec<ControlId>,
    transient_toggles: Vec<ControlId>,
    hovered_ratings: SmallVec<[ControlId; 2]>,
    tree_views: FxHashSet<ControlId>,
    tree_layout_work: Vec<ControlId>,
    authored_read_only: FxHashSet<NodeId>,
    delta: BaseDelta,
    authored_cues: FxHashMap<ControlId, (OccupantId, fret_core::CueTrigger)>,
    command_matcher: crate::fuzzy::CommandMatcherSlot,
}

impl BaseRuntime {
    /// Registers a row model for the next attached mount. For an existing mount,
    /// use [`DataStore::register_transactional_row_source`].
    pub fn set_transactional_row_source(&mut self, source: PathId) {
        self.unassigned_row_sources.insert(source);
    }

    /// Resolves the current primary port's writer for a control-root occupant after
    /// mount reconciliation. Resolve once when admitting the edit and retain the result
    /// with its occupant credential for settlement.
    pub fn resolve_writer_authority(
        &self,
        tree: &UiTree,
        store: &DataStore,
        occupant: OccupantId,
    ) -> WriterAuthority {
        if !self.owns(tree, store) || !occupant.is_live_in(tree) {
            return WriterAuthority::ReadOnly;
        }
        self.control(occupant.node)
            .and_then(|id| self.state(id))
            .filter(|control| control.initialized)
            .map_or(WriterAuthority::ReadOnly, |control| {
                if let Some(draft) = &control.draft {
                    if !draft.matches_nodes(tree, control.root) || !control.can_write(store) {
                        return WriterAuthority::ReadOnly;
                    }
                    if let Some(writer) = draft.writer {
                        return writer;
                    }
                }
                control.writer_authority(store)
            })
    }

    /// Compiles, validates, mounts, and attaches a document using the shared control descriptors.
    pub fn mount(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        blueprint: UiBlueprint,
        template: &str,
        mut options: MountOptions,
    ) -> Result<MountedBlueprint, BlueprintError> {
        self.check_owner(tree, store)?;
        options.track_changes = true;
        let mut mounted = blueprint
            .compile(CONTROL_TAGS)?
            .mount(tree, store, template, options)?;
        if let Err(error) = self.attach(tree, store, &mounted) {
            mounted.unmount(tree, store);
            return Err(error);
        }
        let _ = mounted.take_delta(store);
        if let Err(error) = self.settle_mount_controls(tree, store, &mut mounted) {
            self.unmount(tree, store, &mut mounted);
            return Err(error);
        }
        Ok(mounted)
    }

    /// Attaches an already validated, change-tracked mount using the control tag descriptors.
    /// The mount's pending delta remains available to other consumers. The next Base flush
    /// publishes the attached controllers' value outputs.
    pub fn attach(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBlueprint,
    ) -> Result<(), BlueprintError> {
        self.check_owner(tree, store)?;
        if mount.tree_id() != tree.id()
            || !mount.tracks_changes(store)
            || tree.kind(mount.root()).is_none()
        {
            return Err(BlueprintError::new(
                Default::default(),
                "base controls require a live change-tracked mount in this tree and store",
            ));
        }
        if let Some(tag) = conflicting_control_tag(mount.module().custom_tags()) {
            return Err(BlueprintError::new(
                Default::default(),
                format!("conflicting built-in control descriptor for `{tag}`"),
            ));
        }
        for source in self.unassigned_row_sources.drain() {
            store.register_transactional_row_source(mount, source);
        }
        self.attach_controls(tree, store, ControlMount::Source(mount), mount.live_nodes());
        mount.observe_pending_spawns(store);
        Ok(())
    }

    /// Attaches the built-in controllers admitted by a live, verified App mount.
    /// Enable property capture at mount time to retain authored properties on parts.
    /// The mount's pending delta remains available to other consumers.
    pub fn attach_bundle(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
    ) -> Result<(), BundleError> {
        self.check_bundle_owner(tree, store, mount)?;
        if conflicting_control_tag(mount.registered_tags()).is_some() {
            return Err(BundleError::Mount {
                code: "E205",
                message: "conflicting built-in control descriptor",
            });
        }
        self.attach_controls(tree, store, ControlMount::Bundle(mount), mount.live_nodes());
        mount.observe_pending_spawns();
        self.sync_tabs_mount(ControlMount::Bundle(mount), store, false);
        Ok(())
    }

    /// Reloads a verified App and settles its controllers in the same publication.
    /// Pass the host bindings and control tags for the replacement image, as at mount time.
    /// Compatible nodes, controller state, and edit sessions survive. A rejected candidate
    /// leaves the current mount and its controllers live, with pending input available for retry.
    pub fn reload_bundle(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
        bundle: &FretBundle,
        entry: &str,
        options: BundleMountOptions<'_>,
    ) -> Result<fret_data::patch::PatchImpactReport, BundleError> {
        self.reload_bundle_with(
            tree,
            store,
            mount,
            options.tags,
            |tree, store, mount, publication| {
                store.reload_bundle_with(tree, mount, bundle, entry, options, publication)
            },
        )
    }

    /// Publishes a verified snapshot of an in-progress stream and settles its controllers.
    /// Pass the host bindings and tags for the snapshot, as at mount time. Matched
    /// controls keep compatible ports, captures, focus, and composition across chunks.
    pub fn reload_bundle_streaming(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
        bundle: &FretBundle,
        entry: &str,
        options: BundleMountOptions<'_>,
    ) -> Result<fret_data::patch::PatchImpactReport, BundleError> {
        self.reload_bundle_with(
            tree,
            store,
            mount,
            options.tags,
            |tree, store, mount, publication| {
                store.reload_bundle_streaming_with(tree, mount, bundle, entry, options, publication)
            },
        )
    }

    fn reload_bundle_with(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
        tags: &[TagSpec],
        publish: impl FnOnce(
            &mut UiTree,
            &mut DataStore,
            &mut MountedBundle,
            &mut value_outputs::BasePublication<'_>,
        ) -> Result<fret_data::patch::PatchImpactReport, BundleError>,
    ) -> Result<fret_data::patch::PatchImpactReport, BundleError> {
        self.check_bundle_owner(tree, store, mount)?;
        if conflicting_control_tag(tags).is_some() {
            return Err(BundleError::Mount {
                code: "E205",
                message: "conflicting built-in control descriptor",
            });
        }
        let report = {
            let mut publication = value_outputs::BasePublication::for_bundle_reload(self, mount);
            publish(tree, store, mount, &mut publication)?
        };
        if mount.root() != NodeId::default() {
            self.settle_ime_announcements_for_mount(tree, mount.root_instance());
        }
        Ok(report)
    }

    fn attach_controls(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: ControlMount<'_>,
        nodes: impl Iterator<Item = NodeId>,
    ) {
        self.owner = Some((tree.id(), store.id()));
        self.projector
            .get_or_insert_with(|| ControlProjector::new(tree));
        self.reconcile_controls(
            tree,
            store,
            mount,
            &MountDelta {
                spawned: nodes.collect(),
                ..Default::default()
            },
        );
    }

    /// Flushes verified bundle bindings and applies their controller delta.
    pub fn flush_bundle(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) -> Result<(), BundleError> {
        self.retire_bundle_if_root_lost(tree, store, mount)?;
        if mount.root() == NodeId::default() {
            return Ok(());
        }
        self.check_bundle_owner(tree, store, mount)?;
        let instance = mount.root_instance();
        store.sync_fallback();
        self.stage_value_outputs(tree, store, mount, instance, &[]);
        let now = self.timed.now(tree);
        let view = self.controller_view(tree, mount.root());
        let force_branch_scan = self.bundle_tabs_pending(store, mount);
        let presence = mount.flush_with_controllers(
            tree,
            store,
            force_branch_scan,
            &|node, name| self.retained_controller_output(instance, node, name),
            |store, candidate, edits| {
                self.stage_tabs_candidate(
                    store,
                    instance,
                    &candidate,
                    || candidate.bundle_parts(),
                    edits,
                );
                self.stage_candidate_value(now, view, store, instance, &candidate, edits);
            },
        )?;
        self.finish_bundle_flush(tree, store, mount, &presence, &[]);
        if mount.publish_resumed_bindings(tree, store)? {
            self.sync_bundle_resumption(tree, store, mount);
        }
        if mount.root() != NodeId::default() {
            self.settle_ime_announcements_for_mount(tree, mount.root_instance());
        }
        Ok(())
    }

    pub(super) fn finish_bundle_flush(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
        presence: &[NodeId],
        settlements: &[EditSettlement],
    ) {
        self.clear_pending_value_outputs(mount.root_instance());
        self.sync_mount_closures(tree, store, ControlMount::Bundle(mount), presence);
        self.reconcile_bundle_inner(tree, store, mount);
        self.settle_bundle_edits(tree, store, mount, settlements);
        self.sync_tabs_mount(ControlMount::Bundle(mount), store, true);
    }

    fn sync_bundle_resumption(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) {
        let presence = mount.take_presence_changes();
        self.sync_mount_closures(tree, store, ControlMount::Bundle(mount), &presence);
        self.reconcile_bundle_inner(tree, store, mount);
    }

    fn bundle_tabs_pending(&self, store: &DataStore, mount: &MountedBundle) -> bool {
        let instance = mount.root_instance();
        let mut tabs_dirty = self.tabs.tabs_lifecycle.iter().any(|&id| {
            self.control_owned_by(id, instance)
                && matches!(&self.controls[id].behavior, Behavior::Tabs(tabs)
                    if tabs.lifecycle == fret_core::behaviors::KeepLifecycle::Destroy)
        });
        if self.tabs.tabs_count != 0 && !tabs_dirty {
            mount.visit_pending_control_bindings(
                store,
                |node, _| {
                    self.mount_control(instance, node)
                        .or_else(|| self.part_owner(node).map(|owner| owner.control))
                        .is_some_and(|id| {
                            self.control_owned_by(id, instance)
                                && matches!(self.controls[id].behavior, Behavior::Tabs(_))
                        })
                },
                |_| tabs_dirty = true,
            );
        }
        tabs_dirty
    }

    /// Applies the binary mount's latest committed changes to the attached controllers.
    pub fn reconcile_bundle(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) {
        if self.reconcile_bundle_inner(tree, store, mount) {
            self.settle_ime_announcements_for_mount(tree, mount.root_instance());
        }
    }

    fn reconcile_bundle_inner(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) -> bool {
        if self.owns(tree, store) && self.check_bundle_owner(tree, store, mount).is_ok() {
            let delta = mount.take_delta();
            self.reconcile_controls(tree, store, ControlMount::Bundle(mount), &delta);
            self.floating.refresh(tree);
            self.retire_stale_edits(tree);
            self.settle_logical_focus(tree);
            return true;
        }
        false
    }

    /// Applies locally published write receipts to the controllers of this bundle.
    pub fn settle_bundle_edits(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
        settlements: &[EditSettlement],
    ) {
        if !self.owns(tree, store) || self.check_bundle_owner(tree, store, mount).is_err() {
            return;
        }
        for &EditSettlement {
            tx,
            occupant,
            outcome,
        } in settlements
        {
            if !mount.is_live_node(occupant.node) {
                continue;
            }
            if self.settle_collection_open_request(tree, occupant, tx, outcome)
                || self.settle_layer_snap_request(tree, occupant, tx, outcome)
            {
                let _ = store.take_edit_settlement_for(occupant, tx);
                continue;
            }
            let Some(id) = self.mount_control(mount.root_instance(), occupant.node) else {
                if self.settle_native_form_submission(tree, occupant, tx, outcome) {
                    let _ = store.take_edit_settlement_for(occupant, tx);
                }
                continue;
            };
            let control = &self.controls[id];
            let Some(draft) = control.draft.as_ref().filter(|draft| {
                draft.key.tx == tx.0
                    && draft.control_occupant == occupant
                    && control.waiting_for_receipt()
            }) else {
                continue;
            };
            let _ = store.take_edit_settlement_for(occupant, tx);
            let key = draft.key;
            if matches!(outcome, SettlementOutcome::Retired)
                || !draft.matches_nodes(tree, occupant.node)
            {
                self.cancel_edit(tree, id, true, ChangeReason::CaptureLost);
                self.project(tree, id);
                continue;
            }
            let outcome = match outcome {
                SettlementOutcome::Applied { revision } => {
                    let canonical = if let Some(property) = draft.readback_prop {
                        mount.active_property(store, occupant.node, property)
                    } else {
                        control
                            .port
                            .read_path()
                            .and_then(|path| store.public_value(path))
                    };
                    crate::WriteOutcome::Accepted {
                        canonical: canonical
                            .or_else(|| control.logical_draft())
                            .cloned()
                            .unwrap_or_default(),
                        revision: control.port.revision(store).unwrap_or(revision),
                    }
                }
                _ => crate::WriteOutcome::Rejected(crate::WriteRejection {
                    code: "publication-write".into(),
                    message: "The write did not settle in this publication".into(),
                }),
            };
            self.acknowledge_write(tree, store, key, outcome);
        }
    }

    /// Removes a verified App and retires the controllers attached to its nodes.
    pub fn unmount_bundle(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: MountedBundle,
    ) -> Result<(), BundleError> {
        self.check_bundle_owner_identity(tree, store, &mount)?;
        let instance = mount.root_instance();
        for node in mount.live_nodes() {
            self.authored_read_only.remove(&node);
        }
        mount.unmount(tree, store)?;
        self.finish_bundle_retirement(tree, store, instance);
        Ok(())
    }

    /// Releases a direct bundle and its controls once an enclosing subtree removes its root.
    pub fn retire_bundle_if_root_lost(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) -> Result<bool, BundleError> {
        self.check_bundle_owner_identity(tree, store, mount)?;
        let retired = mount.retire_if_root_lost(tree, store)?;
        if mount.root() == NodeId::default() {
            self.reconcile_retired_bundle(tree, store, mount);
        }
        Ok(retired)
    }

    pub(super) fn reconcile_retired_bundle(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) {
        for node in mount.take_delta().removed {
            self.authored_read_only.remove(&node);
        }
        self.finish_bundle_retirement(tree, store, mount.root_instance());
    }

    fn finish_bundle_retirement(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        instance: InstanceId,
    ) {
        self.retire_seat_scopes(tree, instance);
        self.floating.clear_placement(instance);
        let mut removed = SmallVec::new();
        self.retire_mounted_controls(tree, store, instance, &mut removed);
        self.publish_parts(removed, SmallVec::new());
    }

    /// Rejects an invalid source candidate before the retained tree or attachment is changed.
    pub fn reload(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBlueprint,
        blueprint: UiBlueprint,
    ) -> Result<(), BlueprintError> {
        self.reload_with_mount_deltas(tree, store, mount, blueprint, |_, _, _, _| {})
    }

    /// Reloads the mount and its controllers together and delivers the committed mount delta.
    pub fn reload_with_mount_deltas(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBlueprint,
        blueprint: UiBlueprint,
        receive: impl FnMut(&mut UiTree, &DataStore, &MountedBlueprint, &MountDelta),
    ) -> Result<(), BlueprintError> {
        self.check_owner(tree, store)?;
        let mut publication = value_outputs::BasePublication::new(self);
        store.reload_mount_with(tree, mount, blueprint, &mut publication)?;
        publication.finish_flush(tree, store, std::iter::once(&*mount), true, receive);
        Ok(())
    }

    /// Settles authored bindings and applies the resulting mount delta.
    pub fn flush(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBlueprint,
    ) -> Result<(), BlueprintError> {
        self.flush_with_mount_deltas(tree, store, mount, |_, _, _, _| {})
    }

    /// Settles controls and shares authored changes with other controllers on the same mount.
    /// If the root or presenting surface was removed, retires the mount and shares its final delta.
    pub fn flush_with_mount_deltas(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBlueprint,
        receive: impl FnMut(&mut UiTree, &DataStore, &MountedBlueprint, &MountDelta),
    ) -> Result<(), BlueprintError> {
        self.check_owner(tree, store)?;
        let mut publication = value_outputs::BasePublication::new(self);
        store.publish_mounts_with(tree, [&mut *mount], None, false, &mut publication)?;
        publication.finish_flush(tree, store, std::iter::once(&*mount), true, receive);
        Ok(())
    }

    pub(crate) fn sync_closing_controls(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBlueprint,
        nodes: &[NodeId],
    ) {
        self.sync_mount_closures(tree, store, ControlMount::Source(mount), nodes);
    }

    fn sync_mount_closures(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: ControlMount<'_>,
        nodes: &[NodeId],
    ) {
        for &node in nodes {
            let Some(id) = self.mount_control(mount.root_instance(), node) else {
                continue;
            };
            let control = &self.controls[id];
            let presence = match mount {
                ControlMount::Source(mount) => mount.presence_value(store, node),
                ControlMount::Bundle(mount) => mount.presence_value(store, node),
            };
            if presence.and_then(|value| value.as_bool()) != Some(false)
                || !control
                    .part(registry::CONTENT)
                    .is_some_and(|content| tree.layers().contains(content))
            {
                continue;
            }
            match control.behavior {
                Behavior::Layers(_) | Behavior::Menus(_) => {
                    self.sync_port(tree, store, mount, id, false, false);
                    self.project(tree, id);
                }
                Behavior::Collection(_) => self.begin_controlled_collection_exit(tree, id),
                _ => {}
            }
        }
    }

    pub(crate) fn settle_logical_focus(&mut self, tree: &mut UiTree) {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return;
        }
        for request in
            tree.take_logical_focus_restores(|owner| self.logical_focus_handler(owner).is_some())
        {
            if !request.is_current(tree) {
                continue;
            }
            let Some(id) = self.logical_focus_handler(request.owner) else {
                continue;
            };
            match &self.controls[id].behavior {
                Behavior::TreeView(_) => self.restore_tree_item(tree, id, request),
                Behavior::Collection(_) => self.restore_collection_item(tree, id, request),
                Behavior::Tabs(tabs) => tabs.restore_focus_request(tree, request),
                Behavior::Sortable(sortable) => {
                    sortable.restore_focus_request(tree, &self.controls[id], request);
                }
                _ => {}
            }
        }
        self.sync_tree_view_focus(tree);
    }

    fn logical_focus_handler(&self, owner: NodeId) -> Option<ControlId> {
        self.control(owner)
            .or_else(|| self.part_owner(owner).map(|part| part.control))
            .filter(|&id| {
                matches!(
                    self.controls[id].behavior,
                    Behavior::TreeView(_)
                        | Behavior::Collection(_)
                        | Behavior::Tabs(_)
                        | Behavior::Sortable(_)
                )
            })
    }

    fn settle_mount_controls(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBlueprint,
    ) -> Result<(), BlueprintError> {
        self.flush(tree, store, mount)
    }

    /// Removes the mounted subtree and reconciles the controller retirements it produces.
    pub fn unmount(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBlueprint,
    ) {
        let delta = mount.unmount(tree, store);
        self.reconcile_source(tree, store, mount, &delta);
    }

    /// Finds a live controller by its root. Use [`Self::part_owner`] for a part node.
    pub fn control(&self, root: NodeId) -> Option<ControlId> {
        self.roots.get(&root).copied()
    }
    /// Borrows live controller state. Stale control handles return `None`.
    pub fn state(&self, control: ControlId) -> Option<&ControlState> {
        self.controls.get(control)
    }
    /// Returns secondary controllers attached as decorators to this node.
    pub fn part_decorators(&self, node: NodeId) -> &[ControlId] {
        self.decorators
            .get(&node)
            .map_or(&[], |decorators| decorators.as_slice())
    }
    /// Returns the active authored attachments between decorator and primary nodes.
    pub fn decorator_attachments(&self) -> &[DecoratorAttachment] {
        &self.decorator_attachments
    }
    /// Returns the primary controller and part role indexed for the node.
    pub fn part_owner(&self, node: NodeId) -> Option<PartOwner> {
        self.owners.get(&node).copied().or_else(|| {
            let control = self.control(node)?;
            let part = self.controls[control].self_part?;
            Some(PartOwner { control, part })
        })
    }
    /// Drains accumulated controller changes since the last drain.
    pub fn take_delta(&mut self) -> BaseDelta {
        std::mem::take(&mut self.delta)
    }

    /// Drains the controller changes into reusable buffers, replacing their previous contents.
    pub fn take_delta_into(&mut self, delta: &mut BaseDelta) {
        std::mem::swap(&mut self.delta, delta);
        self.delta.parts.clear();
        self.delta.ports.clear();
        self.delta.cancelled.clear();
        self.delta.part_nodes_visited = 0;
    }

    /// Applies an initial or incremental mount delta to the affected controllers.
    pub fn reconcile(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBlueprint,
        delta: &MountDelta,
    ) {
        if self.reconcile_source(tree, store, mount, delta) {
            self.settle_ime_announcements_for_mount(tree, mount.root_instance());
        }
    }

    pub(super) fn reconcile_source(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBlueprint,
        delta: &MountDelta,
    ) -> bool {
        if !self.owns(tree, store) || mount.tree_id() != tree.id() {
            return false;
        }
        self.reconcile_controls(tree, store, ControlMount::Source(mount), delta);
        true
    }

    fn controller_view(
        &self,
        tree: &UiTree,
        root: NodeId,
    ) -> Option<fret_core::layout::ViewportMetrics> {
        self.frame_view
            .filter(|(surface, _)| *surface == root || presenting_root(tree, root) == *surface)
            .map(|(_, view)| view)
            .or_else(|| tree.layout_view(root))
    }

    fn reconcile_controls(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: ControlMount<'_>,
        delta: &MountDelta,
    ) {
        let bundle = match mount {
            ControlMount::Source(source) => source.mounted_bundle(),
            ControlMount::Bundle(bundle) => Some(bundle),
        };
        let instance = mount.root_instance();
        if let Some(bundle) = bundle {
            for &node in &delta.removed {
                self.floating.set_placement(instance, node, None);
            }
            for &node in delta
                .spawned
                .iter()
                .chain(&delta.parts_changed)
                .chain(&delta.props_changed)
            {
                self.floating.set_placement(
                    instance,
                    node,
                    bundle.controlled_portal_placement(node),
                );
            }
        } else if mount.root() == NodeId::default() {
            self.floating.clear_placement(instance);
        }
        let mut candidates: SmallVec<[_; 8]> = delta
            .spawned
            .iter()
            .chain(&delta.parts_changed)
            .copied()
            .filter(|&node| mount.is_live_node(node))
            .collect();
        let first_descendant = candidates.len();
        let mut affected = std::mem::take(&mut self.affected_controls);
        let surface = match mount {
            ControlMount::Source(source) => source.presenting_surface(),
            ControlMount::Bundle(bundle) => bundle.root(),
        };
        let view = self.controller_view(tree, surface);
        if let Some(mounted) = self.mount_controls.get_mut(&instance)
            && mounted.view != view
        {
            mounted.view = view;
            affected.extend(mounted.relative_lengths.iter().copied());
        }
        let mut parts_dirty = FxHashSet::default();
        let mut removed = SmallVec::<[PartBinding; 8]>::new();
        let mut added = SmallVec::<[PartBinding; 8]>::new();
        self.sync_seat_scopes(tree, store, mount, delta);
        let source = match mount {
            ControlMount::Source(source) => Some(source),
            ControlMount::Bundle(_) => None,
        };
        for &node in delta.removed.iter().chain(&delta.parts_changed) {
            if let Some(id) = self.mount_control(instance, node) {
                let current = mount.spec(node);
                if current.is_none_or(|spec| spec.kind != self.controls[id].spec.kind)
                    || tree.kind(node).is_none()
                {
                    if let Some(controls) = self.mount_controls.get_mut(&instance) {
                        controls.ids.remove(&id);
                        controls.relative_lengths.remove(&id);
                        controls.attached.remove(&id);
                    }
                    self.retire(tree, store, id, &mut removed);
                    candidates.extend(mount.children(tree, node));
                }
            }
        }
        if mount.root() == NodeId::default() {
            self.retire_mounted_controls(tree, store, instance, &mut removed);
        }
        if !delta.removed.is_empty() || mount.root() == NodeId::default() {
            self.menus.retire_missing_surfaces(tree);
        }
        let module = source.map(MountedBlueprint::module);
        let mut module_changed = false;
        if let Some(module) = module
            && let Some(controls) = self.mount_controls.get_mut(&instance)
            && controls.module.as_ref().map(Weak::as_ptr) != Some(Arc::as_ptr(module))
        {
            module_changed = true;
            controls.module = Some(Arc::downgrade(module));
            // Reload can rebind a contract while leaving its evaluated properties equal.
            affected.extend(controls.ids.iter().copied());
        }
        for &node in &delta.parts_changed {
            if self.control(node).is_none() && mount.spec(node).is_some() {
                candidates.extend(mount.children(tree, node));
            }
        }
        let mut index = first_descendant;
        while let Some(&node) = candidates.get(index) {
            candidates.extend(mount.children(tree, node));
            index += 1;
        }
        candidates.sort_unstable();
        candidates.dedup();
        for &node in &candidates {
            if let Some(spec) = mount.spec(node).filter(|_| tree.kind(node).is_some()) {
                let previous = self.mount_control(instance, node);
                let id = self.ensure_control(node, spec, instance);
                let self_part = mount
                    .self_part(node)
                    .and_then(|name| spec.parts.iter().find(|part| part.name == name))
                    .map(|part| part.id());
                if previous == Some(id) && self.controls[id].self_part != self_part {
                    if !delta.sessions_reset.contains(&node) {
                        self.retire_control_lifecycle(
                            tree,
                            store,
                            id,
                            LifecycleRetire::SessionReset,
                        );
                        tree.reset_interactive_state(node);
                    }
                    if let Some(projector) = &self.projector {
                        projector.clear(tree, node);
                    }
                    tree.set_strict_pointer_tap(node, false);
                }
                self.controls[id].self_part = self_part;
                self.mount_controls
                    .entry(instance)
                    .or_insert_with(|| MountedControls {
                        view,
                        relative_lengths: FxHashSet::default(),
                        module: module.map(Arc::downgrade),
                        ids: FxHashSet::default(),
                        attached: FxHashSet::default(),
                        delta: MountDelta::default(),
                    })
                    .ids
                    .insert(id);
                self.value_output_work.reserve(self.controls.len());
                self.value_output_seen.reserve(self.controls.len());
                affected.push(id);
            }
        }
        for node in delta.removed.iter().copied().chain(candidates) {
            let previous = self.owners.get(&node).copied();
            if previous.is_some_and(|owner| !self.control_owned_by(owner.control, instance)) {
                continue;
            }
            let part = mount.controller_part(node);
            self.delta.part_nodes_visited += 1;
            if part.is_none() && previous.is_none() {
                continue;
            }
            let next = part.and_then(|name| {
                let control = self.mount_control(instance, mount.boundary(tree, node)?)?;
                let part = self.controls[control]
                    .spec
                    .parts
                    .iter()
                    .find(|part| part.name == name)?
                    .id();
                Some(PartOwner { control, part })
            });
            if previous == next {
                continue;
            }
            if let Some(owner) = previous {
                let exiting = !mount.is_live_node(node) && tree.is_exiting_snapshot(node);
                self.detach_part(tree, node, owner, exiting);
                parts_dirty.insert(owner.control);
                removed.push(PartBinding { node, owner });
            }
            if let Some(owner) = next {
                let binding = PartBinding { node, owner };
                self.owners.insert(node, owner);
                self.controls[owner.control].parts.push(binding);
                self.sync_part_key(tree, store, mount, node, owner);
                parts_dirty.insert(owner.control);
                added.push(binding);
            }
        }
        for binding in &removed {
            if matches!(binding.owner.part, registry::PANEL | registry::CONTENT) {
                mount.set_subtree_bindings(store, binding.node, SubtreeBindings::FollowVisibility);
            }
        }
        self.publish_parts(removed, added);
        for &node in &delta.reordered {
            if let Some(id) = self
                .mount_control(instance, node)
                .or_else(|| self.mount_control(instance, mount.boundary(tree, node)?))
            {
                parts_dirty.insert(id);
            }
        }
        for node in &delta.removed {
            self.authored_read_only.remove(node);
        }
        for &node in delta.spawned.iter().chain(&delta.props_changed) {
            // A one-way search query has no write destination. Omitted queries use
            // the component's own writable slot and remain editable.
            let read_only = mount.is_authored_read_only(store, node)
                || tree
                    .text_edit(node)
                    .and_then(|edit| edit.config())
                    .is_some_and(|config| config.ime_purpose == fret_core::ImePurpose::Search)
                    && mount.has_authored_prop(store, node, "value")
                    && mount.write_binding(node, "value").is_none();
            let changed = if read_only {
                self.authored_read_only.insert(node)
            } else {
                self.authored_read_only.remove(&node)
            };
            if changed {
                tree.set_pseudo_state(node, PseudoState::READ_ONLY, read_only);
            }
        }
        for &node in delta.dirty_parents.iter().chain(&delta.spawned) {
            affected.extend(
                self.enclosing_fields(tree, node)
                    .filter(|&id| self.control_owned_by(id, instance)),
            );
        }
        for &node in &delta.spawned {
            if let Some(menu_id) = self
                .mount_control(instance, node)
                .filter(|&id| matches!(self.controls[id].behavior, Behavior::Menus(_)))
            {
                let _ = self.sync_menu_node_key(tree, store, mount, menu_id, node);
            }
            if let Some(menu_id) = self
                .enclosing_menu_trigger(tree, node)
                .filter(|&id| self.control_owned_by(id, instance))
            {
                let _ = self.sync_menu_node_key(tree, store, mount, menu_id, node);
            }
        }
        for &node in &delta.props_changed {
            if let Some(id) = self.mount_control(instance, node) {
                affected.push(id);
                if matches!(self.controls[id].behavior, Behavior::Menus(_))
                    && self.sync_menu_node_key(tree, store, mount, id, node)
                {
                    self.bump_menu_trigger_binding(tree, id, node);
                }
            }
            // An editor or wrapper inside an input part can change the Field's chosen target.
            affected.extend(
                self.enclosing_fields(tree, node)
                    .filter(|&id| self.control_owned_by(id, instance)),
            );
            affected.extend(
                std::iter::successors(Some(node), |&node| tree.parent(node))
                    .filter_map(|ancestor| {
                        self.part_owner(ancestor)
                            .filter(|owner| {
                                self.control_owned_by(owner.control, instance)
                                    && (owner.part == registry::CONTENT
                                        || (owner.part == registry::TRIGGER
                                            && matches!(
                                                self.controls[owner.control].behavior,
                                                Behavior::Collection(_)
                                            )))
                            })
                            .map(|owner| owner.control)
                            .or_else(|| {
                                self.mount_control(instance, ancestor).filter(|&id| {
                                    matches!(self.controls[id].behavior, Behavior::Collection(_))
                                })
                            })
                    })
                    .filter(|&id| self.ancestry_prop_change_affects_content(tree, store, id)),
            );
            if let Some(owner) = self
                .part_owner(node)
                .filter(|owner| self.control_owned_by(owner.control, instance))
            {
                affected.push(owner.control);
                if owner.part == PartId("menu_radio_group")
                    && matches!(self.controls[owner.control].behavior, Behavior::Menus(_))
                {
                    self.collect_menu_radio_group_members(tree, instance, node, &mut affected);
                }
                if self.sync_part_key(tree, store, mount, node, owner) {
                    let cancel_wrapper = (owner.part == registry::TRIGGER
                        && matches!(
                            self.controls[owner.control].behavior,
                            Behavior::Disclosure(_)
                        ))
                        || (owner.part == registry::ITEM
                            && matches!(
                                &self.controls[owner.control].behavior,
                                Behavior::Choices(choices) if choices.is_toggle_group()
                            ));
                    if cancel_wrapper {
                        self.cancel_delegated_gestures_for_wrapper(tree, owner.control, node);
                    } else if matches!(self.controls[owner.control].behavior, Behavior::Menus(_))
                        && (owner.part == registry::TRIGGER
                            || owner.part == PartId("menu_sub_trigger"))
                    {
                        self.bump_menu_trigger_binding(tree, owner.control, node);
                    }
                    parts_dirty.insert(owner.control);
                }
            }
            if let Some(menu_id) = self
                .enclosing_menu_trigger(tree, node)
                .filter(|&id| self.control_owned_by(id, instance))
                && !delta.spawned.contains(&node)
                && self.sync_menu_wrapped_key(tree, store, mount, menu_id, node)
            {
                self.bump_menu_trigger_binding(tree, menu_id, node);
                affected.push(menu_id);
            }
        }
        for &node in &delta.sessions_reset {
            if let Some(owner) = self.part_owner(node)
                && (owner.part == collection::OPTION
                    || matches!(
                        self.controls[owner.control].behavior,
                        Behavior::SlotTransfer(_) | Behavior::Sortable(_)
                    ))
                && self.control_owned_by(owner.control, instance)
            {
                affected.push(owner.control);
            }
            let owner = self
                .part_owner(node)
                .filter(|owner| {
                    owner.part == INPUT && self.control_owned_by(owner.control, instance)
                })
                .map(|owner| owner.control);
            for id in [self.mount_control(instance, node), owner]
                .into_iter()
                .flatten()
            {
                if self.controls[id].root == node {
                    self.retire_control_lifecycle(tree, store, id, LifecycleRetire::SessionReset);
                } else {
                    self.cancel(tree, id, true);
                    self.clear_collection_ime_deferral(id, Some(node));
                }
                affected.push(id);
            }
        }
        affected.extend(self.controls_with_readbacks.iter().copied().filter(|&id| {
            self.control_owned_by(id, instance) && self.controls[id].port.writes_locally(store)
        }));
        affected.extend(self.ranges.iter().copied().filter(|&id| {
            self.control_owned_by(id, instance)
                && matches!(
                    &self.controls[id].behavior,
                    Behavior::Range(range) if range.split_layout_stale(tree)
                )
        }));
        affected.extend(self.timed.ids().filter(|&id| {
            self.control_owned_by(id, instance)
                && matches!(
                    &self.controls[id].behavior,
                    Behavior::Disclosure(disclosure) if disclosure.is_moving()
                )
        }));
        affected.extend(self.transient_toggles.iter().copied().filter(|&id| {
            self.control_owned_by(id, instance)
                && is_toggle_disabled(tree, &self.controls[id])
                && local_toggle_port_is_true(store, &self.controls[id].port)
        }));
        if (!delta.props_changed.is_empty()
            || !delta.spawned.is_empty()
            || !delta.removed.is_empty()
            || !delta.parts_changed.is_empty()
            || !delta.sessions_reset.is_empty()
            || !parts_dirty.is_empty())
            && self.mount_controls.get(&instance).is_some_and(|mounted| {
                !mount.decorators().is_empty() || !mounted.attached.is_empty()
            })
        {
            let edges = mount
                .decorators()
                .iter()
                .filter_map(|edge| {
                    let id = self.mount_control(instance, edge.decorator)?;
                    let node = self
                        .mount_control(instance, edge.primary)
                        .and_then(|primary| self.state(primary))
                        .map(|primary| {
                            primary
                                .part(crate::registry::TRIGGER)
                                .unwrap_or(primary.root)
                        })
                        .unwrap_or(edge.primary);
                    tree.kind(node).is_some().then_some((id, (node, edge)))
                })
                .collect::<FxHashMap<_, _>>();
            self.decorator_attachments.retain(|edge| {
                self.roots
                    .get(&edge.decorator)
                    .is_some_and(|&id| self.controls[id].mount_instance != Some(instance))
            });
            self.decorator_attachments
                .extend(edges.values().map(|(_, edge)| (*edge).clone()));
            self.decorator_attachments
                .sort_unstable_by_key(|edge| edge.decorator);
            if let Some(mounted) = self.mount_controls.get_mut(&instance) {
                let mut changed: SmallVec<[ControlId; 8]> = mounted.attached.drain().collect();
                mounted.attached.extend(edges.keys().copied());
                changed.extend(mounted.attached.iter().copied());
                changed.sort_unstable();
                changed.dedup();
                for id in changed {
                    let control = &mut self.controls[id];
                    let next = edges.get(&id);
                    let old = control.decorator_anchor;
                    let anchor = next.map(|(node, _)| *node);
                    let route = next.and_then(|(_, edge)| edge.route.as_ref());
                    if old == anchor && control.decorator_route.as_ref() == route {
                        continue;
                    }
                    if let Some(node) = old
                        && let Some(decorators) = self.decorators.get_mut(&node)
                    {
                        decorators.retain(|decorator| *decorator != id);
                        if decorators.is_empty() {
                            self.decorators.remove(&node);
                        }
                    }
                    if let Some(node) = anchor {
                        self.decorators.entry(node).or_default().push(id);
                    }
                    control.decorator_anchor = anchor;
                    control.decorator_route = route.cloned();
                    affected.push(id);
                    if let Some(old) = old
                        && let Some(owner) = self.owners.get(&old)
                    {
                        affected.push(owner.control);
                    } else if let Some(old) = old {
                        tree.set_control_semantics(old, None);
                    }
                }
            }
        }
        affected.extend(parts_dirty.iter().copied());
        for &node in delta
            .dirty_parents
            .iter()
            .chain(&delta.spawned)
            .chain(&delta.reordered)
            .chain(&delta.parts_changed)
            .chain(&delta.props_changed)
            .chain(&delta.sessions_reset)
        {
            if let Some(id) = self.enclosing_menu_trigger(tree, node)
                && self.control_owned_by(id, instance)
            {
                affected.push(id);
            }
        }
        for &node in delta
            .dirty_parents
            .iter()
            .chain(&delta.spawned)
            .chain(&delta.reordered)
        {
            let owner = self
                .control(node)
                .filter(|&id| {
                    matches!(
                        self.controls[id].spec.kind,
                        crate::ControlKind::Menu
                            | crate::ControlKind::ContextMenu
                            | crate::ControlKind::MenuBar
                    )
                })
                .or_else(|| self.enclosing_menu(tree, node));
            if let Some(id) = owner
                && self.control_owned_by(id, instance)
            {
                affected.push(id);
            }
        }
        affected.sort_unstable();
        affected.dedup();
        // A toolbar reads the effective focus modes projected by its children.
        let mut toolbars = SmallVec::<[_; 2]>::new();
        for id in affected.drain(..) {
            let Some(control) = self.controls.get_mut(id) else {
                continue;
            };
            let root = control.root;
            let cue_target = match control.spec.kind {
                crate::ControlKind::Button
                | crate::ControlKind::HoldButton
                | crate::ControlKind::Toggle => Some((
                    control.part(registry::TRIGGER).unwrap_or(root),
                    fret_core::CueTrigger::Click,
                )),
                crate::ControlKind::Form => control
                    .part(registry::TRIGGER)
                    .map(|trigger| (trigger, fret_core::CueTrigger::Click)),
                crate::ControlKind::RadialMenu => Some((root, fret_core::CueTrigger::ValueChange)),
                _ => None,
            };
            if let Some((target, trigger)) = cue_target {
                let next = tree
                    .occupant_id(target)
                    .zip(mount.authored_cue(store, root));
                if let Some((old, old_trigger)) = self.authored_cues.remove(&id)
                    && next.as_ref().is_none_or(|(target, _)| *target != old)
                    && tree.kind(old.node).is_some()
                {
                    tree.set_cue(old.node, old_trigger, None);
                }
                if let Some((target, cue)) = next {
                    tree.set_cue(target.node, trigger, Some(cue));
                    self.authored_cues.insert(id, (target, trigger));
                }
            }
            control.has_value_output = control
                .spec
                .value_port()
                .is_some_and(|port| mount.has_controller_output(root, port.name));
            if let Behavior::Carousel(carousel) = &mut control.behavior {
                carousel.set_meta_output_mask(
                    mount.has_controller_output(root, carousel::PAGE_COUNT),
                    mount.has_controller_output(root, carousel::CAN_PREV),
                    mount.has_controller_output(root, carousel::CAN_NEXT),
                );
            }
            if parts_dirty.contains(&id) {
                control
                    .parts
                    .sort_by_cached_key(|binding| authored_order(tree, root, binding.node));
            }
            control.actions.clear();
            for port in control
                .spec
                .ports
                .iter()
                .filter(|port| port.kind == crate::PortKind::Action)
            {
                let event = EventKind::named(port.name);
                control.actions.extend(
                    std::iter::once(root)
                        .chain(control.parts.iter().map(|part| part.node))
                        .filter_map(|node| {
                            Some(((port.name, node), mount.event_route(tree, node, &event)?))
                        }),
                );
            }
            let metadata = control.spec.metadata;
            let coercions = metadata.coercions.iter().chain(metadata.scalar_coercions);
            let relative = std::cell::Cell::new(false);
            control.behavior.configure(
                |prop| {
                    let active = |name| {
                        use fret_core::layout::Length;
                        let value = mount.active_prop(store, root, name);
                        if matches!(
                            value,
                            Some(UiValue::Length(
                                Length::Rem(_)
                                    | Length::Vw(_)
                                    | Length::Vh(_)
                                    | Length::Vmin(_)
                                    | Length::Vmax(_)
                            ))
                        ) {
                            relative.set(true);
                        }
                        value
                    };
                    if let Some(coercion) = coercions.clone().find(|entry| entry.runtime == prop)
                        && let Some(value) = active(coercion.property)
                    {
                        use fret_core::layout::Length;
                        use fret_data::schema::PropertyCoercion;

                        let value = match (coercion.conversion, value) {
                            (PropertyCoercion::LengthPxToF64, UiValue::Length(Length::Px(px))) => {
                                UiValue::F64(f64::from(px))
                            }
                            (_, value) => value,
                        };
                        return value;
                    }
                    active(prop).unwrap_or_default()
                },
                self.timed.now(tree),
                view,
            );
            if let Some(mounted) = self.mount_controls.get_mut(&instance) {
                if relative.get() {
                    mounted.relative_lengths.insert(id);
                } else {
                    mounted.relative_lengths.remove(&id);
                }
            }
            if let Behavior::Layers(layers) = &mut control.behavior
                && control.spec.kind == crate::ControlKind::Tooltip
            {
                let bundle = match mount {
                    ControlMount::Source(source) => source.mounted_bundle(),
                    ControlMount::Bundle(bundle) => Some(bundle),
                };
                layers.warm_group.provider = bundle.and_then(|bundle| {
                    bundle.property_context_provider(tree, root, "skip-delay-ms")
                });
            }
            if let Behavior::Tabs(tabs) = &mut control.behavior {
                let mut sync = |source: &MountedBlueprint| {
                    tabs.sync_parts(tree, root, source, store, &control.parts)
                };
                match mount {
                    ControlMount::Source(source) => sync(source),
                    ControlMount::Bundle(bundle) => MountedBlueprint::with_bundle_control_inputs(
                        tree,
                        store,
                        bundle,
                        root,
                        control.parts.iter().map(|part| part.node),
                        &["closable", "dirty", "tab-index", "disabled"],
                        sync,
                    ),
                }
                self.tabs.tab_close_presses.retain(|_, press| {
                    press.control != id
                        || tabs.tabs.iter().any(|tab| {
                            tab.header == press.header && tab.row_key == press.key && tab.closable
                        })
                });
                tabs.prepare_headers(tree);
            }
            match control.behavior {
                Behavior::Disclosure(_) if module_changed => self.retire_space_presses(tree, id),
                Behavior::Menus(ref mut menu) => {
                    let focus = control
                        .parts
                        .iter()
                        .find(|part| part.owner.part == crate::registry::TRIGGER)
                        .is_some_and(|part| {
                            ["focus-mode", "focusable"]
                                .into_iter()
                                .any(|prop| mount.active_prop(store, part.node, prop).is_some())
                        });
                    menu.configure_context_anchor(
                        tree,
                        root,
                        mount.active_prop(store, root, "anchor"),
                        focus,
                    );
                    menu.configure_select_args(
                        std::iter::once(root).chain(control.parts.iter().map(|part| part.node)),
                        |node| mount.active_prop(store, node, "arg"),
                    );
                }
                Behavior::Toggle(ref toggle) => {
                    if toggle.reset_on_disable {
                        if let Err(index) = self.transient_toggles.binary_search(&id) {
                            self.transient_toggles.insert(index, id);
                        }
                    } else if let Ok(index) = self.transient_toggles.binary_search(&id) {
                        self.transient_toggles.remove(index);
                    }
                }
                Behavior::Range(_) => {
                    if let Err(index) = self.ranges.binary_search(&id) {
                        self.ranges.insert(index, id);
                    }
                    self.sync_range_parts(tree, id, mount);
                }
                Behavior::SlotTransfer(_) => slot_transfer::SlotTransfer::reconcile(self, tree, id),
                Behavior::Sortable(_) => sortable::Sortable::reconcile(self, tree, id),
                _ => {}
            }
            let session_reset = delta.sessions_reset.contains(&root);
            match self.controls[id].behavior {
                Behavior::Collection(_) => self.configure_collection_parts(tree, store, mount, id),
                Behavior::Layers(_) => {
                    let _ = self.configure_layer_parts(tree, store, mount, id);
                }
                Behavior::TreeView(_) => {
                    if let ControlMount::Source(source) = mount {
                        self.reconcile_tree_view(tree, store, source, id);
                    }
                }
                _ => {}
            }
            self.sync_port(
                tree,
                store,
                mount,
                id,
                session_reset,
                source.is_some() && !module_changed,
            );
            if self.reset_disabled_transient_toggle(tree, store, id) {
                self.sync_port(
                    tree,
                    store,
                    mount,
                    id,
                    false,
                    source.is_some() && !module_changed,
                );
            }
            self.settle_collection_reveals(tree, store, id);
            self.sync_menu_radio(tree, store, id, false);
            self.queue_value_output(id);
            if self.controls[id].spec.kind == crate::ControlKind::Toolbar {
                toolbars.push(id);
                continue;
            }
            self.project(tree, id);
            if let Behavior::Layers(layers) = &self.controls[id].behavior {
                layers.sync_modal_exit_bindings(tree, &self.controls[id].parts, mount, store);
                self.settle_unavailable_hover(tree, store, id);
            }
        }
        if !delta.dirty_parents.is_empty()
            || !delta.spawned.is_empty()
            || !delta.removed.is_empty()
            || !delta.parts_changed.is_empty()
            || !delta.props_changed.is_empty()
            || !delta.sessions_reset.is_empty()
        {
            let mut layer_rechecks = SmallVec::<[ControlId; 4]>::new();
            let mut wrapped_rechecks = SmallVec::<[ControlId; 4]>::new();
            let mut group_rechecks = SmallVec::<[ControlId; 4]>::new();
            for &node in delta
                .dirty_parents
                .iter()
                .chain(&delta.spawned)
                .chain(&delta.removed)
                .chain(&delta.parts_changed)
                .chain(&delta.props_changed)
                .chain(&delta.sessions_reset)
            {
                for ancestor in std::iter::successors(Some(node), |&current| tree.parent(current)) {
                    let Some(owner) = self.part_owner(ancestor) else {
                        continue;
                    };
                    if !self.control_owned_by(owner.control, instance) {
                        continue;
                    }
                    match &self.controls[owner.control].behavior {
                        Behavior::Layers(_)
                            if matches!(owner.part, registry::CONTENT | registry::TRIGGER)
                                && !layer_rechecks.contains(&owner.control) =>
                        {
                            layer_rechecks.push(owner.control);
                        }
                        Behavior::Disclosure(disclosure)
                            if owner.part == registry::TRIGGER
                                && (disclosure::Disclosure::is_display_contents(
                                    tree, ancestor,
                                ) || disclosure.wrapped_trigger_for(ancestor).is_some())
                                && !wrapped_rechecks.contains(&owner.control) =>
                        {
                            wrapped_rechecks.push(owner.control);
                        }
                        Behavior::Choices(choices)
                            if owner.part == registry::ITEM
                                && choices.is_toggle_group()
                                && (choices::Choices::is_display_contents(tree, ancestor)
                                    || choices.wrapped_item_for(ancestor).is_some())
                                && !wrapped_rechecks.contains(&owner.control) =>
                        {
                            wrapped_rechecks.push(owner.control);
                        }
                        Behavior::Sortable(sortable)
                            if owner.part == sortable::SORTABLE_HANDLE
                                && (sortable::Sortable::is_display_contents(tree, ancestor)
                                    || sortable.wrapped_handle_for(ancestor).is_some())
                                && !wrapped_rechecks.contains(&owner.control) =>
                        {
                            wrapped_rechecks.push(owner.control);
                        }
                        Behavior::Collection(collection)
                            if collection.is_palette()
                                && owner.part == registry::CONTENT
                                && !group_rechecks.contains(&owner.control) =>
                        {
                            group_rechecks.push(owner.control);
                        }
                        Behavior::Collection(collection)
                            if collection.is_palette()
                                && matches!(owner.part, registry::TRIGGER | PartId("close"))
                                && (owner.part != registry::TRIGGER
                                    || collection::Collection::is_display_contents(
                                        tree, ancestor,
                                    )
                                    || collection.wrapped_trigger().is_some())
                                && !wrapped_rechecks.contains(&owner.control) =>
                        {
                            wrapped_rechecks.push(owner.control);
                        }
                        _ => {}
                    }
                }
            }
            for id in layer_rechecks {
                self.recheck_enclosing_layer(tree, store, mount, id);
            }
            // Wrapper display changes only affect the visible paths. Avoid rebuilding
            // the editor's accessibility relations for each descendant update.
            for id in group_rechecks {
                if !wrapped_rechecks.contains(&id)
                    && let Some(projector) = &self.projector
                {
                    let control = &mut self.controls[id];
                    if let Behavior::Collection(collection) = &mut control.behavior {
                        collection.index_visible_paths(tree, control.root);
                    }
                    if let Behavior::Collection(collection) = &control.behavior {
                        collection.project_groups(projector, tree, control);
                    }
                }
            }
            for id in wrapped_rechecks {
                self.refresh_palette_close(tree, store, id);
                self.project(tree, id);
            }
        }
        for id in toolbars {
            self.project(tree, id);
        }
        if affected.capacity() > self.affected_controls.capacity() {
            self.affected_controls = affected;
        }
        self.sync_changed_tab_panels(tree, delta);
        self.sync_layer_accessibility_preferences(tree, Some(store));
        self.resume_delegated_menu_closes(tree, store);
        self.resume_popup_contexts(tree, store);
        self.sync_open_menus(tree, Some(instance));
    }

    fn reset_disabled_transient_toggle(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        id: ControlId,
    ) -> bool {
        let Some(control) = self.controls.get(id) else {
            return false;
        };
        let Behavior::Toggle(toggle) = &control.behavior else {
            return false;
        };
        if !toggle.reset_on_disable || !is_toggle_disabled(tree, control) {
            return false;
        }
        reset_local_toggle_port(store, &control.port)
    }

    /// Check tree and store compatibility before publishing host data. An unbound
    /// runtime accepts its first owner without binding it during this query.
    pub fn check_owner(&self, tree: &UiTree, store: &DataStore) -> Result<(), BlueprintError> {
        if self.owner.is_some() && !self.owns(tree, store) {
            return Err(BlueprintError::new(
                Default::default(),
                "base runtime belongs to a different tree or store",
            ));
        }
        Ok(())
    }

    fn check_bundle_owner(
        &self,
        tree: &UiTree,
        store: &DataStore,
        mount: &MountedBundle,
    ) -> Result<(), BundleError> {
        self.check_bundle_owner_identity(tree, store, mount)?;
        mount.check_control_owner(tree, store)
    }

    pub(crate) fn check_bundle_owner_identity(
        &self,
        tree: &UiTree,
        store: &DataStore,
        mount: &MountedBundle,
    ) -> Result<(), BundleError> {
        self.check_owner(tree, store)
            .map_err(|_| BundleError::Mount {
                code: "E609",
                message: "base runtime belongs to a different tree or store",
            })?;
        mount.check_owner_identity(tree, store)
    }

    fn owns(&self, tree: &UiTree, store: &DataStore) -> bool {
        self.owner == Some((tree.id(), store.id()))
    }

    fn control_owned_by(&self, control: ControlId, instance: InstanceId) -> bool {
        self.controls[control].mount_instance == Some(instance)
    }

    fn mount_control(&self, instance: InstanceId, root: NodeId) -> Option<ControlId> {
        self.control(root)
            .filter(|&id| self.control_owned_by(id, instance))
    }

    fn ensure_control(
        &mut self,
        root: NodeId,
        spec: &'static ControlSpec,
        instance: InstanceId,
    ) -> ControlId {
        *self.roots.entry(root).or_insert_with(|| {
            if spec.kind == crate::ControlKind::Tabs {
                self.tabs.tabs_count += 1;
            }
            let mut behavior = Behavior::new(spec.kind);
            if let Behavior::Collection(collection) = &mut behavior {
                collection.set_matcher(self.command_matcher.clone());
            }
            self.drag_number_count += usize::from(matches!(behavior, Behavior::DragNumber(_)));
            let id = self.controls.insert_with_key(|id| ControlState {
                root,
                spec,
                mount_instance: Some(instance),
                value_state: PortValueState::new(id),
                parts: SmallVec::new(),
                self_part: None,
                behavior,
                keys: FxHashMap::default(),
                decorator_anchor: None,
                decorator_route: None,
                actions: FxHashMap::default(),
                has_value_output: false,
            });
            if spec.kind == crate::ControlKind::TreeView {
                self.tree_views.insert(id);
            }
            id
        })
    }

    fn clear_collection_ime_deferral(&mut self, id: ControlId, input: Option<NodeId>) {
        if let Behavior::Collection(collection) = &mut self.controls[id].behavior
            && input.is_none_or(|node| collection.input_part() == Some(node))
        {
            collection.clear_pending_failure();
            self.pending_ime_announcements
                .retain(|(pending, _)| *pending != id);
        }
    }

    fn detach_part(&mut self, tree: &mut UiTree, node: NodeId, owner: PartOwner, exiting: bool) {
        if self.controls[owner.control]
            .draft
            .as_ref()
            .is_some_and(|draft| draft.target == node)
        {
            self.cancel(tree, owner.control, false);
        }
        if owner.part == INPUT {
            let _ = tree.cancel_text_editing(node);
            self.clear_collection_ime_deferral(owner.control, Some(node));
        }
        if owner.part == registry::TAB {
            self.tabs
                .tab_close_presses
                .retain(|_, press| press.header != node);
        }
        let mut detached_disclosure_target = None;
        let mut detached_toggle_target = None;
        let mut detached_collection_target = None;
        let cancel_wrapper = (owner.part == registry::TRIGGER
            && matches!(
                self.controls[owner.control].behavior,
                Behavior::Disclosure(_)
            ))
            || (owner.part == registry::ITEM
                && matches!(
                    &self.controls[owner.control].behavior,
                    Behavior::Choices(choices) if choices.is_toggle_group()
                ));
        if cancel_wrapper {
            self.cancel_delegated_gestures_for_wrapper(tree, owner.control, node);
        }
        let control = &mut self.controls[owner.control];
        control.parts.retain(|binding| binding.node != node);
        control.keys.remove(&node);
        let mut detached_sortable_target = None;
        if let Behavior::Tabs(tabs) = &mut control.behavior {
            tabs.keys.remove(&node);
            if owner.part == registry::PANEL {
                tabs.managed_panels.retain(|panel| panel.node != node);
                tabs.exited_panels.retain(|panel| panel.node != node);
                if !exiting && let Some(occupant) = tree.occupant_id(node) {
                    tree.set_panel_presence(
                        occupant,
                        fret_core::behaviors::PanelPresence::InFlowReveal,
                    );
                    tree.set_control_hidden(node, false);
                }
            }
            crate::controls::tabs::clear_part_focus(tree, node, owner.part);
        } else if let Behavior::Choices(choices) = &mut control.behavior {
            if owner.part == registry::ITEM && choices.is_toggle_group() {
                detached_toggle_target = choices.take_wrapped_item_for(node);
            }
            choices.keys.remove(&node);
        } else if let Behavior::Disclosure(disclosure) = &mut control.behavior {
            if owner.part == registry::TRIGGER {
                tree.cancel_control_space_press(node);
                detached_disclosure_target = disclosure.take_wrapped_trigger_for(node);
            }
            disclosure.keys.remove(&node);
        } else if let Behavior::SlotTransfer(transfer) = &mut control.behavior {
            transfer.keys.remove(&node);
            slot_transfer::SlotTransfer::clear_slot_state(tree, node);
        } else if let Behavior::Sortable(sortable) = &mut control.behavior {
            if owner.part == sortable::SORTABLE_HANDLE {
                detached_sortable_target = sortable.take_wrapped_handle_for(node);
            }
            sortable.keys.remove(&node);
            sortable.clear_part_state(tree, &mut self.floating, node, owner.part);
        } else if let Behavior::Collection(collection) = &mut control.behavior {
            if owner.part == registry::TRIGGER && collection.is_palette() {
                detached_collection_target = collection.take_wrapped_trigger();
            }
        } else if let Behavior::Range(range) = &mut control.behavior {
            range.clear_part_layout(tree, owner.part);
        }
        self.owners.remove(&node);
        if let Some(projector) = &self.projector {
            projector.clear_part(tree, node, exiting);
        }
        if let Some(target) = detached_disclosure_target {
            self.reproject_wrapped_disclosure_target(tree, target, owner.control, None);
        }
        if let Some(target) = detached_toggle_target {
            self.reproject_wrapped_toggle_item(tree, target, owner.control, None);
        }
        if let Some(target) = detached_sortable_target {
            self.reproject_wrapped_sortable_handle(tree, target, owner.control, None);
        }
        if let Some(target) = detached_collection_target {
            self.clear_wrapped_popup(tree, target);
        }
    }

    fn retire_control_lifecycle(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        mode: LifecycleRetire,
    ) {
        self.cancel(tree, id, true);
        self.tabs
            .retire_control(tree, id, &mut self.controls[id], mode);
        let reset = mode == LifecycleRetire::SessionReset;
        let root = self.controls[id].root;
        let spec = self.controls[id].spec;
        self.clear_rating_hover(id);
        let rebuild = match &mut self.controls[id].behavior {
            Behavior::Toggle(toggle) => {
                if !reset {
                    if let Ok(index) = self.transient_toggles.binary_search(&id) {
                        self.transient_toggles.remove(index);
                    }
                    if toggle.reset_on_disable {
                        reset_local_toggle_port(store, &self.controls[id].port);
                    }
                }
                false
            }
            Behavior::Rating(_) => false,
            Behavior::Tabs(tabs) => {
                tabs.fallback_request = None;
                tabs.indicator.clear(tree);
                if !reset {
                    self.indicators.remove(&id);
                }
                false
            }
            Behavior::DragNumber(_) => {
                self.retire_number_input(tree, id);
                true
            }
            Behavior::Choices(_) => {
                self.retire_space_presses(tree, id);
                spec.metadata.reset.is_some()
            }
            Behavior::Form(_) => {
                self.retire_form(tree, id);
                false
            }
            Behavior::Range(range) => {
                range.clear_layout(tree);
                if !reset && let Ok(index) = self.ranges.binary_search(&id) {
                    self.ranges.remove(index);
                }
                spec.metadata.reset.is_some()
            }
            Behavior::Collection(collection) => {
                match mode {
                    LifecycleRetire::SessionReset => {
                        collection.clear_pending_failure();
                        self.pending_ime_announcements
                            .retain(|(pending, _)| *pending != id);
                        tree.suspend_input(root);
                    }
                    LifecycleRetire::Unmount => self.retire_collection(tree, id),
                }
                false
            }
            Behavior::Disclosure(_) => {
                self.retire_space_presses(tree, id);
                if reset {
                    self.advance_disclosure(tree, id, Duration::MAX);
                }
                spec.metadata.reset.is_some()
            }
            Behavior::Menus(_) => {
                self.retire_menus(tree, id, mode);
                self.reconcile_menu_pointer_focus(tree);
                false
            }
            Behavior::Layers(_) => {
                self.retire_layers(tree, id);
                true
            }
            Behavior::Feedback(_) => {
                self.retire_feedback(tree, id);
                true
            }
            Behavior::TreeView(_) => {
                match mode {
                    LifecycleRetire::SessionReset => {
                        tree.suspend_input(root);
                        tree.clear_logical_focus_cursors(root);
                        self.cancel_tree_rename(tree, id, false);
                        self.advance_tree_view(tree, store, id, Duration::ZERO);
                    }
                    LifecycleRetire::Unmount => {
                        self.retire_tree_view(tree, store, id);
                        self.tree_views.remove(&id);
                    }
                }
                false
            }
            Behavior::Carousel(carousel) => {
                carousel.release_motion_leases(tree);
                if reset {
                    tree.suspend_input(root);
                }
                self.autoplay_carousels.remove(&id);
                self.track_carousels.remove(&id);
                true
            }
            Behavior::Typewriter(_) => {
                self.revealing_typewriters.remove(&id);
                true
            }
            Behavior::SlotTransfer(transfer) => {
                transfer.reset(tree);
                self.picked_transfers.remove(&id);
                if reset {
                    tree.suspend_input(root);
                }
                false
            }
            Behavior::Sortable(_) => {
                let ControlState {
                    parts, behavior, ..
                } = &mut self.controls[id];
                if let Behavior::Sortable(sortable) = behavior {
                    if reset {
                        sortable.reset(tree, &mut self.floating, parts);
                    } else {
                        sortable.retire(tree, &mut self.floating, parts);
                    }
                }
                self.active_sortables.remove(&id);
                if reset {
                    tree.suspend_input(root);
                }
                false
            }
            Behavior::InputCapture(_) => {
                self.armed_captures.retain(|_, owner| *owner != id);
                true
            }
        };
        self.timed.remove(&id);
        if reset && rebuild {
            let previous_wrapped_disclosure = match &mut self.controls[id].behavior {
                Behavior::Disclosure(disclosure) => disclosure.take_wrapped_triggers(),
                _ => SmallVec::new(),
            };
            let previous_wrapped_toggle = match &mut self.controls[id].behavior {
                Behavior::Choices(choices) if choices.is_toggle_group() => {
                    choices.take_wrapped_items()
                }
                _ => SmallVec::new(),
            };
            let previous_wrapped_sortable = match &mut self.controls[id].behavior {
                Behavior::Sortable(sortable) => sortable.take_wrapped_handles(),
                _ => Vec::new(),
            };
            let mut behavior = Behavior::new(spec.kind);
            if let Behavior::Collection(collection) = &mut behavior {
                collection.set_matcher(self.command_matcher.clone());
            }
            self.drag_number_count -= usize::from(matches!(
                self.controls[id].behavior,
                Behavior::DragNumber(_)
            ));
            self.drag_number_count += usize::from(matches!(behavior, Behavior::DragNumber(_)));
            self.controls[id].behavior = behavior;
            for (wrapper, target) in previous_wrapped_disclosure {
                self.cancel_delegated_gestures_for_target(tree, id, wrapper, Some(target.node));
                self.reproject_wrapped_disclosure_target(tree, target, id, None);
            }
            for (wrapper, target) in previous_wrapped_toggle {
                self.cancel_delegated_gestures_for_target(tree, id, wrapper, Some(target.node));
                self.reproject_wrapped_toggle_item(tree, target, id, None);
            }
            for (_, target) in previous_wrapped_sortable {
                self.reproject_wrapped_sortable_handle(tree, target, id, None);
            }
        }
        if !reset {
            self.controls_with_readbacks.remove(&id);
            if let Some(instance) = self.controls[id].mount_instance
                && let Some(pending) = self.pending_value_outputs.get_mut(&instance)
            {
                pending.remove(&id);
            }
        }
    }

    fn retire(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        removed: &mut SmallVec<[PartBinding; 8]>,
    ) {
        self.retire_control_lifecycle(tree, store, id, LifecycleRetire::Unmount);
        if let Some((target, trigger)) = self.authored_cues.remove(&id)
            && tree.kind(target.node).is_some()
        {
            tree.set_cue(target.node, trigger, None);
        }
        self.pending_collection_reveals.remove(&id);
        let control = self.controls.remove(id).expect("attached control");
        self.drag_number_count -= usize::from(matches!(control.behavior, Behavior::DragNumber(_)));
        if self.controls.is_empty() {
            self.numbers.clear();
            self.tabs.clear();
            self.menus.clear();
        }
        self.roots.remove(&control.root);
        if control.decorator_anchor.is_some() {
            self.decorator_attachments
                .retain(|edge| edge.decorator != control.root);
        }
        if let Some(node) = control.decorator_anchor
            && let Some(decorators) = self.decorators.get_mut(&node)
        {
            decorators.retain(|decorator| *decorator != id);
            if decorators.is_empty() {
                self.decorators.remove(&node);
            }
        }
        if let Some(anchor) = control.decorator_anchor {
            if let Some(owner) = self
                .part_owner(anchor)
                .map(|owner| owner.control)
                .or_else(|| self.control(anchor))
            {
                self.project(tree, owner);
            } else {
                tree.set_control_semantics(anchor, None);
                self.project_decorator_anchor(tree, anchor);
            }
        }
        if let Some(projector) = &self.projector {
            projector.clear(tree, control.root);
        }
        if control.self_part.is_some() {
            tree.set_strict_pointer_tap(control.root, false);
        }
        for binding in control.parts {
            self.owners.remove(&binding.node);
            if matches!(control.behavior, Behavior::Tabs(_)) {
                crate::controls::tabs::clear_part_focus(tree, binding.node, binding.owner.part);
            }
            if let Some(projector) = &self.projector {
                projector.clear(tree, binding.node);
            }
            removed.push(binding);
        }
        match control.behavior {
            Behavior::Disclosure(mut disclosure) => {
                for (wrapper, target) in disclosure.take_wrapped_triggers() {
                    self.cancel_delegated_gestures_for_target(tree, id, wrapper, Some(target.node));
                    self.reproject_wrapped_disclosure_target(tree, target, id, None);
                }
            }
            Behavior::Choices(mut choices) if choices.is_toggle_group() => {
                for (wrapper, target) in choices.take_wrapped_items() {
                    self.cancel_delegated_gestures_for_target(tree, id, wrapper, Some(target.node));
                    self.reproject_wrapped_toggle_item(tree, target, id, None);
                }
            }
            Behavior::Sortable(mut sortable) => {
                for (_, target) in sortable.take_wrapped_handles() {
                    self.reproject_wrapped_sortable_handle(tree, target, id, None);
                }
            }
            _ => {}
        }
    }

    fn retire_mounted_controls(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        instance: InstanceId,
        removed: &mut SmallVec<[PartBinding; 8]>,
    ) {
        self.pending_value_outputs.remove(&instance);
        if let Some(controls) = self.mount_controls.remove(&instance) {
            let mut ids: SmallVec<[_; 8]> = controls.ids.into_iter().collect();
            ids.sort_unstable();
            for id in ids {
                self.retire(tree, store, id, removed);
            }
        }
    }

    fn publish_parts(
        &mut self,
        removed: SmallVec<[PartBinding; 8]>,
        mut added: SmallVec<[PartBinding; 8]>,
    ) {
        for previous in removed {
            let singleton = self
                .controls
                .get(previous.owner.control)
                .is_some_and(|control| {
                    control.spec.parts.iter().any(|part| {
                        part.id() == previous.owner.part && part.to_part_spec().max_count == Some(1)
                    })
                });
            let current = added.iter().position(|added| {
                added.node == previous.node || singleton && added.owner == previous.owner
            });
            self.delta.parts.push(match current {
                Some(index) => PartDelta::Retargeted {
                    previous,
                    current: added.remove(index),
                },
                None => PartDelta::Removed(previous),
            });
        }
        self.delta
            .parts
            .extend(added.into_iter().map(PartDelta::Added));
    }

    fn sync_part_key(
        &mut self,
        tree: &UiTree,
        store: &DataStore,
        mount: ControlMount<'_>,
        node: NodeId,
        owner: PartOwner,
    ) -> bool {
        let control = &mut self.controls[owner.control];
        let value = mount
            .active_prop(store, node, "item-key")
            .or_else(|| mount.active_prop(store, node, "key"));
        let typed_keys = match &mut control.behavior {
            Behavior::Tabs(tabs) => Some(&mut tabs.keys),
            Behavior::Choices(choices) => Some(&mut choices.keys),
            Behavior::Disclosure(disclosure)
                if control.spec.kind == crate::ControlKind::Accordion =>
            {
                Some(&mut disclosure.keys)
            }
            Behavior::SlotTransfer(transfer) => Some(&mut transfer.keys),
            Behavior::Sortable(sortable) => Some(&mut sortable.keys),
            _ => None,
        };
        if let Some(keys) = typed_keys {
            let key = value
                .as_ref()
                .and_then(RowKey::from_value)
                .or_else(|| tree.key(node).map(RowKey::from));
            if keys.get(&node) == key.as_ref() {
                return false;
            }
            if let Some(key) = key {
                keys.insert(node, key);
            } else {
                keys.remove(&node);
            }
            return true;
        }
        if let Behavior::Menus(menu) = &mut control.behavior {
            let row_key = value
                .as_ref()
                .and_then(RowKey::from_value)
                .or_else(|| tree.key(node).map(RowKey::from));
            let row_changed = menu.part_keys.get(&node) != row_key.as_ref();
            if row_changed {
                if let Some(key) = row_key {
                    menu.part_keys.insert(node, key);
                } else {
                    menu.part_keys.remove(&node);
                }
            }
            let keys = &mut control.keys;
            let str_key = value
                .as_ref()
                .and_then(|value| value.as_str().map(SmolStr::new))
                .or_else(|| tree.key(node).map(SmolStr::new));
            let str_changed = keys.get(&node) != str_key.as_ref();
            if str_changed {
                if let Some(key) = str_key {
                    keys.insert(node, key);
                } else {
                    keys.remove(&node);
                }
            }
            return row_changed || str_changed;
        }
        let keys = &mut control.keys;
        let key = value
            .as_ref()
            .and_then(|value| value.as_str().map(SmolStr::new))
            .or_else(|| tree.key(node).map(SmolStr::new));
        if keys.get(&node) == key.as_ref() {
            return false;
        }
        if let Some(key) = key {
            keys.insert(node, key);
        } else {
            keys.remove(&node);
        }
        true
    }

    fn sync_menu_node_key(
        &mut self,
        tree: &UiTree,
        store: &DataStore,
        mount: ControlMount<'_>,
        menu_id: ControlId,
        node: NodeId,
    ) -> bool {
        let value = mount
            .active_prop(store, node, "item-key")
            .or_else(|| mount.active_prop(store, node, "key"));
        let row_key = value
            .as_ref()
            .and_then(RowKey::from_value)
            .or_else(|| tree.key(node).map(RowKey::from));
        let Behavior::Menus(menu) = &mut self.controls[menu_id].behavior else {
            return false;
        };
        if menu.part_keys.get(&node) == row_key.as_ref() {
            return false;
        }
        if let Some(key) = row_key {
            menu.part_keys.insert(node, key);
        } else {
            menu.part_keys.remove(&node);
        }
        true
    }

    fn sync_menu_wrapped_key(
        &mut self,
        tree: &UiTree,
        store: &DataStore,
        mount: ControlMount<'_>,
        menu_id: ControlId,
        node: NodeId,
    ) -> bool {
        let is_trigger_target = self.menu_trigger(menu_id) == Some(node)
            || self
                .control(node)
                .and_then(|child| self.controls[child].part(registry::TRIGGER))
                .is_some_and(|trigger| self.menu_trigger(menu_id) == Some(trigger));
        if !is_trigger_target {
            return false;
        }
        self.sync_menu_node_key(tree, store, mount, menu_id, node)
    }

    fn project(&mut self, tree: &mut UiTree, id: ControlId) {
        if let Some(control) = self.controls.get(id) {
            match control.behavior {
                Behavior::Choices(_) => self.sync_choices(tree, id),
                Behavior::Range(_) => self.sync_range(tree, id),
                Behavior::Collection(_) => self.sync_collection(tree, id),
                Behavior::Tabs(_) => self.sync_tabs(tree, id),
                Behavior::Disclosure(_) => self.sync_disclosure(tree, id),
                Behavior::Menus(_) => self.sync_menus(tree, id),
                Behavior::Layers(_) => self.sync_layers(tree, id),
                Behavior::Feedback(_) => self.sync_feedback(tree, id),
                Behavior::TreeView(_) => self.sync_tree_view(tree, id),
                Behavior::Carousel(_) => {
                    carousel::Carousel::sync_track(self, tree, id);
                    carousel::Carousel::sync_timer(self, tree, id);
                }
                Behavior::Typewriter(_) => typewriter::Typewriter::sync_timer(self, tree, id),
                Behavior::Sortable(_) => self.sync_sortable(tree, id),
                _ => {}
            }
        }
        self.project_synced_control(tree, id);
    }

    fn project_synced_control(&mut self, tree: &mut UiTree, id: ControlId) {
        if let (Some(projector), Some(control)) = (&self.projector, self.controls.get(id)) {
            control.behavior.project(projector, tree, control);
        }
        if let Some(control) = self.controls.get_mut(id) {
            let described_by = match &control.behavior {
                Behavior::Collection(collection) => collection.select_described_by(tree, control),
                _ => None,
            };
            if let Behavior::Collection(collection) = &mut control.behavior {
                collection.set_projected_described_by(described_by);
            }
        }
        self.schedule_collection_reveal(tree, id);
        self.sync_form(tree, id);
        let Some(control) = self.controls.get(id) else {
            return;
        };
        if let Some(anchor) = control.decorator_anchor {
            self.project_decorator_anchor(tree, anchor);
            self.sync_sibling_tooltips(tree, id);
        } else {
            self.project_decorator_anchor(tree, control.root);
            self.project_wrapped_menu_trigger(tree, control.root);
            for part in &control.parts {
                self.project_decorator_anchor(tree, part.node);
                self.project_wrapped_menu_trigger(tree, part.node);
            }
            if let Some(trigger) = self.menu_trigger(id) {
                self.project_wrapped_menu_trigger(tree, trigger);
            }
        }
    }

    /// The most recent frame advanced by the runtime.
    pub fn frame_counter(&self) -> u64 {
        self.frame
    }

    /// Advances the Base clock for the first presentation of a tree frame.
    pub fn advance_for_frame(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        clock: FrameClockSample,
    ) {
        self.advance_with_timer_clock(tree, store, clock);
    }

    pub(crate) fn accept_frame_epoch(&mut self, tree: TreeId, epoch: u64) -> bool {
        if self
            .last_frame_epoch
            .is_some_and(|(owner, last)| owner == tree && last >= epoch)
        {
            return false;
        }
        self.last_frame_epoch = Some((tree, epoch));
        true
    }

    /// Supplies elapsed interaction time in addition to the frame number used for receipt settlement.
    pub fn advance(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        frame: u64,
        elapsed: Duration,
    ) {
        self.advance_with_motion_preference(tree, store, frame, elapsed, tree.reduced_motion());
    }

    pub(crate) fn advance_with_motion_preference(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        frame: u64,
        elapsed: Duration,
        reduced_motion: bool,
    ) {
        if self.owner.is_none() {
            self.frame = self.frame.max(frame);
            return;
        }
        if !self.owns(tree, store) || frame <= self.frame {
            return;
        }
        self.advance_timer_clock(tree, elapsed);
        self.advance_spring_loads(tree, store);
        self.tick(tree, frame);
        input_capture::InputCapture::advance(self, tree);
        slot_transfer::SlotTransfer::advance(self, tree);
        sortable::Sortable::advance_active(self, tree, elapsed, reduced_motion);
        self.sync_layer_accessibility_preferences(tree, Some(store));
        self.reconcile_number_step_holds(tree);
        self.reconcile_exiting_collections(tree);
        self.settle_floating_hover(tree, store);
        carousel::Carousel::refresh_timers(self, tree);
        let mut active = std::mem::take(&mut self.timed_work);
        active.extend(self.timed.iter().copied());
        active.sort_unstable();
        for id in active.drain(..) {
            let Some(control) = self.controls.get(id).filter(|control| {
                tree.kind(control.root).is_some() && tree.interaction_mount_live(control.root)
            }) else {
                self.timed.remove(&id);
                continue;
            };
            match control.behavior {
                Behavior::DragNumber(_) => self.advance_number_step_hold(tree, store, id),
                Behavior::Range(_) => self.advance_range(tree, id, elapsed),
                Behavior::Tabs(_) => self.advance_tabs(tree, id, elapsed),
                Behavior::Disclosure(_) => self.advance_disclosure(tree, id, elapsed),
                Behavior::Menus(_) => self.advance_menus(tree, store, id, elapsed),
                Behavior::Choices(_) => self.advance_choices(tree, store, id, elapsed),
                Behavior::Layers(_) => self.advance_layers(tree, store, id, elapsed),
                Behavior::Feedback(_) => self.advance_feedback(tree, store, id, elapsed),
                Behavior::TreeView(_) => self.advance_tree_view(tree, store, id, elapsed),
                // Track springs snap immediately under reduced_motion while autoplay stays paused.
                Behavior::Carousel(_) => {
                    carousel::Carousel::advance(self, tree, store, id, elapsed, reduced_motion);
                }
                // A preference change may complete the reveal. Wait for admission before
                // changing the typewriter's progress or queueing its completion.
                Behavior::Typewriter(_) if reduced_motion == tree.reduced_motion() => {
                    typewriter::Typewriter::advance(self, tree, id);
                }
                Behavior::Sortable(_) => {
                    sortable::Sortable::advance_timed(self, tree, id, elapsed, reduced_motion);
                }
                _ => {}
            }
        }
        self.timed_work = active;
        tree.route_gamepad_navigation_before_motion(elapsed, |tree, surface, event| {
            self.dispatch(tree, store, surface, event, Default::default())
        });
    }

    fn control_action_route(
        &self,
        id: ControlId,
        target: NodeId,
        action: &'static str,
    ) -> Option<(NodeId, fret_data::patch::EventRoute)> {
        let control = self.controls.get(id)?;
        [target, control.root].into_iter().find_map(|owner| {
            control
                .actions
                .get(&(action, owner))
                .map(|route| (owner, *route))
        })
    }

    pub(in crate::runtime) fn has_control_action(
        &self,
        id: ControlId,
        target: NodeId,
        action: &'static str,
    ) -> bool {
        self.control_action_route(id, target, action).is_some()
    }

    fn emit_control_action(
        &self,
        tree: &mut UiTree,
        id: ControlId,
        origin: crate::EditOrigin,
        action: &'static str,
        payload: Option<UiValue>,
    ) -> Option<EditKey> {
        self.emit_control_action_with_receipt(tree, id, origin, action, payload, None)
    }

    fn emit_control_action_with_receipt(
        &self,
        tree: &mut UiTree,
        id: ControlId,
        crate::EditOrigin {
            target,
            surface,
            seat,
            source,
        }: crate::EditOrigin,
        action: &'static str,
        payload: Option<UiValue>,
        receipt: Option<EditReceiptDependency>,
    ) -> Option<EditKey> {
        let control = self.controls.get(id)?;
        let (owner, route) = self.control_action_route(id, target, action)?;
        let tx = TransactionId::allocate();
        // A pointer may select a command opened by another seat. Keep the input
        // origin intact while resolving the command against the opener's focus.
        let command_context = match &control.behavior {
            Behavior::Collection(collection) if action == "select" && collection.is_palette() => {
                collection.palette_context(tree).cloned()
            }
            _ => std::iter::successors(Some(target), |&node| tree.parent(node))
                .find_map(|node| tree.layer_command_context(node, seat).cloned()),
        };
        let event = EventKind::named(action);
        let input = AuthoredEventInput {
            payload,
            source_kind: source,
            seat,
            surface: tree.surface_origin(surface),
            tx,
            point: None,
            command_context,
        };
        let queued = match receipt {
            Some(receipt) => route.dispatch_after_edit(tree, owner, target, &event, input, receipt),
            None => route.dispatch(tree, owner, target, &event, input),
        };
        if !queued {
            return None;
        }
        Some(EditKey {
            control: id,
            generation: control.generation,
            seat,
            tx: tx.0,
        })
    }
}

fn conflicting_control_tag(tags: &[TagSpec]) -> Option<&'static str> {
    tags.iter().find_map(|descriptor| {
        let expected = CONTROL_TAGS.iter().find(|tag| tag.tag == descriptor.tag)?;
        (!descriptor.is_compatible_with(expected)).then_some(descriptor.tag)
    })
}

pub(crate) fn authored_order(
    tree: &UiTree,
    root: NodeId,
    mut node: NodeId,
) -> SmallVec<[usize; 4]> {
    let mut path = SmallVec::new();
    while node != root {
        let Some(parent) = tree.parent(node) else {
            break;
        };
        path.push(
            tree.children(parent)
                .iter()
                .position(|&child| child == node)
                .unwrap_or_default(),
        );
        node = parent;
    }
    path.reverse();
    path
}

pub(crate) fn within(tree: &UiTree, node: NodeId, root: NodeId) -> bool {
    std::iter::successors(Some(node), |&node| tree.parent(node)).any(|node| node == root)
}

fn presenting_root(tree: &UiTree, node: NodeId) -> NodeId {
    let mut root = node;
    for ancestor in std::iter::successors(Some(node), |&node| tree.parent(node)) {
        if let Some(surface) = tree.layer_surface(ancestor) {
            return surface;
        }
        root = ancestor;
    }
    root
}

fn node_is_disabled(tree: &UiTree, node: NodeId) -> bool {
    std::iter::successors(Some(node), |&id| tree.parent(id)).any(|id| {
        tree.pseudo_state(id).contains(PseudoState::DISABLED)
            || tree
                .semantic_flags(id)
                .contains(fret_core::semantics::SemanticsFlags::DISABLED)
    })
}

fn is_toggle_disabled(tree: &UiTree, control: &ControlState) -> bool {
    node_is_disabled(tree, control.root)
        || control
            .part(registry::TRIGGER)
            .is_some_and(|trigger| node_is_disabled(tree, trigger))
}

fn local_toggle_port_is_true(store: &DataStore, port: &crate::ValuePort) -> bool {
    let crate::ValuePort::TwoWay { write, .. } = port else {
        return false;
    };
    store.origin(write.path) == Some(fret_data::PathOrigin::Local)
        && store.public_value(write.path) == Some(&UiValue::Bool(true))
}

fn reset_local_toggle_port(store: &mut DataStore, port: &crate::ValuePort) -> bool {
    let crate::ValuePort::TwoWay { write, .. } = port else {
        return false;
    };
    if !local_toggle_port_is_true(store, port) {
        return false;
    }
    store.set(write.path, UiValue::Bool(false))
}

impl BaseRuntime {
    fn ancestry_prop_change_affects_content(
        &self,
        tree: &UiTree,
        store: &DataStore,
        id: ControlId,
    ) -> bool {
        let Some(control) = self.controls.get(id) else {
            return false;
        };
        match &control.behavior {
            Behavior::Toggle(_)
            | Behavior::Tabs(_)
            | Behavior::DragNumber(_)
            | Behavior::Choices(_)
            | Behavior::Form(_)
            | Behavior::Rating(_)
            | Behavior::Range(_)
            | Behavior::Disclosure(_)
            | Behavior::Menus(_)
            | Behavior::Feedback(_)
            | Behavior::TreeView(_)
            | Behavior::Carousel(_)
            | Behavior::Typewriter(_)
            | Behavior::SlotTransfer(_)
            | Behavior::Sortable(_)
            | Behavior::InputCapture(_) => false,
            Behavior::Collection(collection) => collection.relation_targets_changed(tree, control),
            Behavior::Layers(layers) => {
                self.layer_modal_exit_changed(tree, Some(store), id)
                    || layers.relation_targets_changed(tree, control)
            }
        }
    }
}

fn rtl(tree: &UiTree, node: NodeId) -> bool {
    crate::logical_axis::is_rtl(tree, node)
}

fn roving_keys(orientation: Orientation) -> ControlKeys {
    ControlKeys::EDGES
        | match orientation {
            Orientation::Horizontal => ControlKeys::HORIZONTAL,
            Orientation::Vertical => ControlKeys::VERTICAL,
        }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn next_roving(
    tree: &UiTree,
    surface: NodeId,
    seat: SeatId,
    order: impl IntoIterator<Item = NodeId>,
    current: Option<NodeId>,
    key: &KeyCode,
    orientation: Orientation,
) -> Option<NodeId> {
    let order: SmallVec<[NodeId; 12]> = order
        .into_iter()
        .filter(|&node| tree.can_interact_for_seat(surface, seat, node, Interaction::Focus))
        .collect();
    let forward = match (key, orientation) {
        (KeyCode::Home, _) => return order.first().copied(),
        (KeyCode::End, _) => return order.last().copied(),
        (KeyCode::Arrow(NavDirection::Right), Orientation::Horizontal) => {
            !rtl(tree, current.unwrap_or(surface))
        }
        (KeyCode::Arrow(NavDirection::Left), Orientation::Horizontal) => {
            rtl(tree, current.unwrap_or(surface))
        }
        (KeyCode::Arrow(NavDirection::Down), Orientation::Vertical) => true,
        (KeyCode::Arrow(NavDirection::Up), Orientation::Vertical) => false,
        _ => return None,
    };
    RovingFocus::step(
        &order,
        current,
        FocusStep {
            direction: if forward {
                FocusDirection::Forward
            } else {
                FocusDirection::Backward
            },
            wrap: true,
        },
    )
}

#[cfg(test)]
mod audit_tests {
    use super::*;
    use fret_core::{
        InputEvent, KeyStroke, Modifiers,
        layout::{LayoutPass, ViewportMetrics},
    };
    use fret_data::runtime::{BundleMountOptions, FretBundle};

    #[test]
    fn managed_portal_reanchored_to_surface_is_independent_of_old_parent() {
        use crate::overlay::{FloatingRequest, OverlayRequests, layer};
        use fret_core::{
            NodeKind,
            behaviors::{LayerKind, PortalClip, PortalModal, PortalSpec},
        };

        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, Default::default());
        let outside = tree
            .spawn_child(surface, NodeKind::Box, Default::default())
            .unwrap();
        let parent = tree
            .spawn_child(surface, NodeKind::Box, Default::default())
            .unwrap();
        let inside = tree
            .spawn_child(parent, NodeKind::Box, Default::default())
            .unwrap();
        let child = tree
            .spawn_child(surface, NodeKind::Box, Default::default())
            .unwrap();
        let seat = tree.capture_presentation_seat(SeatId::PRIMARY);
        let mut floating = OverlayRequests::default();
        floating
            .present(
                &mut tree,
                FloatingRequest::new(surface, seat, layer(parent, LayerKind::Popover)),
            )
            .unwrap();
        let host = tree
            .capture_portal_host(surface, surface, PortalClip::Panel, PortalModal::Local)
            .unwrap();
        let declare = |tree: &mut UiTree, anchor| {
            tree.publish_declarative_portal(
                surface,
                child,
                true,
                Some(PortalSpec {
                    host,
                    seat,
                    anchor: tree.occupant_id(anchor),
                    floating: None,
                    kind: None,
                    initial_focus: None,
                    dismiss_on_escape: None,
                    dismiss_on_backdrop: None,
                    dismiss_on_blur: None,
                    dismiss_on_wheel: None,
                    command: None,
                }),
            );
        };
        declare(&mut tree, inside);
        let old = floating
            .present(
                &mut tree,
                FloatingRequest::new(surface, seat, layer(child, LayerKind::Popover)),
            )
            .unwrap();
        assert_eq!(
            tree.presentation_layer(old).unwrap().parent_layer,
            Some(parent)
        );
        declare(&mut tree, outside);
        floating.refresh(&mut tree);
        let new = floating.opening(&tree, child).unwrap();
        assert_ne!(old, new);
        assert_eq!(tree.presentation_layer(new).unwrap().parent_layer, None);
        assert!(floating.close(&mut tree, parent));
        assert_eq!(floating.opening(&tree, child), Some(new));
    }

    #[test]
    fn overlay_request_resumes_only_its_own_occupant_and_seat() {
        use crate::overlay::{FloatingRequest, OverlayRequests, layer};
        use fret_core::{
            NodeKind,
            behaviors::{LayerKind, OpenPresentation, PortalClip, PortalModal, PortalSpec},
        };
        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, Default::default());
        let content = tree
            .spawn_child(surface, NodeKind::Box, Default::default())
            .unwrap();
        let host = tree
            .capture_portal_host(surface, surface, PortalClip::Panel, PortalModal::Local)
            .unwrap();
        let seat = tree.capture_presentation_seat(SeatId(7));
        let policy = layer(content, LayerKind::Popover);
        let request = FloatingRequest::new(surface, seat, policy);
        let portal = PortalSpec {
            host,
            seat,
            anchor: None,
            floating: None,
            kind: None,
            initial_focus: None,
            dismiss_on_escape: None,
            dismiss_on_backdrop: None,
            dismiss_on_blur: None,
            dismiss_on_wheel: None,
            command: None,
        };
        let mut requests = OverlayRequests::default();
        tree.publish_declarative_portal(surface, content, true, Some(portal.clone()));
        let original = requests.present(&mut tree, request.clone()).unwrap();
        tree.publish_declarative_portal(surface, content, true, None);
        requests.refresh(&mut tree);
        assert!(requests.is_suspended(&tree, content));
        assert!(tree.opening_id(content).is_none());
        tree.publish_declarative_portal(surface, content, true, Some(portal.clone()));
        requests.refresh(&mut tree);
        let resumed = requests.opening(&tree, content).unwrap();
        assert_ne!(original, resumed);
        assert_eq!(tree.presentation_seat(content), Some(seat.stamp()));
        tree.publish_declarative_portal(surface, content, true, None);
        requests.refresh(&mut tree);
        tree.retire_input_seat(seat.seat());
        tree.publish_declarative_portal(surface, content, true, Some(portal));
        requests.refresh(&mut tree);
        assert!(!requests.is_suspended(&tree, content));
        assert!(tree.opening_id(content).is_none());
        let fresh = tree.capture_presentation_seat(seat.seat());
        let next = requests
            .present(&mut tree, FloatingRequest::new(surface, fresh, policy))
            .unwrap();
        assert_eq!(tree.presentation_seat(content), Some(fresh.stamp()));
        let foreign = tree
            .replace_presentation(next, OpenPresentation::surface(surface, policy))
            .unwrap();
        requests.refresh(&mut tree);
        assert!(!requests.close(&mut tree, content));
        requests.unregister(&mut tree, content);
        assert_eq!(tree.opening_id(content), Some(foreign));
    }

    #[test]
    fn binary_rating_outputs_use_current_inputs_without_idle_range_work() {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
extern score: Number
extern half: Bool
export component Main() {
    col {
        rating &rating(value <=> score, count: 20, allow_half: half) {
            for i in [1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20] key i {
                row(size: 10px) @wire(headless::Rating::Item) as part item
            }
        }
        text &sample(f"{&rating.value}")
    }
}"#,
        )
        .unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let score = store.path("score");
        let half = store.path("half");
        assert!(store.set(score, 3.6.into()));
        assert!(store.set(half, true.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_extern_paths(&[score, half])
                    .with_tags(CONTROL_TAGS),
            )
            .unwrap();
        let mut runtime = BaseRuntime::default();
        runtime
            .attach_bundle(&mut tree, &mut store, &mount)
            .unwrap();
        for (raw, halves, expected) in [(3.6, true, 3.5), (3.6, false, 4.), (1.3, true, 1.5)] {
            let _ = store.set(score, raw.into());
            let _ = store.set(half, halves.into());
            runtime
                .flush_bundle(&mut tree, &mut store, &mut mount)
                .unwrap();
            let result = mount.named_node("sample").unwrap();
            assert_eq!(
                tree.text_content(result)
                    .unwrap()
                    .as_str()
                    .parse::<f64>()
                    .unwrap(),
                expected
            );
        }
        let id = runtime
            .control(mount.named_node("rating").unwrap())
            .unwrap();
        assert_eq!(runtime.state(id).unwrap().parts().len(), 20);
        assert!(!runtime.ranges.contains(&id));
        assert!(runtime.hovered_ratings.is_empty());
        tree.layout(LayoutPass::new(ViewportMetrics::new([640., 480.])));
        tree.clear_dirty();
        runtime.sync_layout(&mut tree);
        assert!(tree.dirty_nodes().is_empty());
    }

    #[test]
    fn binary_attachment_observes_controls_removed_before_the_first_flush() {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
extern readonly visible: Bool
export component Main() {
    col {
        if visible {
            toggle &toggle(value: false) {
                frame &trigger(w: 20px, h: 20px) @wire(headless::Toggle::Trigger) as export part trigger
            }
            base_button &temporary
        }
        base_button &surviving
    }
}
"#,
        )
        .unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let visible = store.path("visible");
        assert!(store.set(visible, true.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_extern_paths(&[visible])
                    .with_tags(CONTROL_TAGS),
            )
            .unwrap();
        let mut runtime = BaseRuntime::default();
        runtime
            .attach_bundle(&mut tree, &mut store, &mount)
            .unwrap();
        let toggle = mount.named_node("toggle").unwrap();
        let trigger = mount.named_node("trigger").unwrap();
        let control = runtime.control(toggle).unwrap();
        assert_eq!(runtime.part_owner(trigger).unwrap().control, control);
        let temporary_node = mount.named_node("temporary").unwrap();
        let temporary = runtime.control(temporary_node).unwrap();
        let surviving = runtime
            .control(mount.named_node("surviving").unwrap())
            .unwrap();
        assert!(runtime.tabs.tabs_lifecycle.is_empty());
        runtime.sync_choices(&mut tree, temporary);
        runtime.sync_choices(&mut tree, surviving);
        assert!(runtime.tabs.tabs_lifecycle.contains(&temporary));
        assert!(runtime.tabs.tabs_lifecycle.contains(&surviving));
        let mut removed = SmallVec::new();
        runtime.retire(&mut tree, &mut store, temporary, &mut removed);
        assert!(runtime.state(temporary).is_none());
        assert!(!runtime.tabs.tabs_lifecycle.contains(&temporary));
        assert!(runtime.tabs.tabs_lifecycle.contains(&surviving));

        assert!(store.set(visible, false.into()));
        runtime
            .flush_bundle(&mut tree, &mut store, &mut mount)
            .unwrap();
        assert!(tree.kind(trigger).is_none());
        assert!(runtime.state(control).is_none());
        assert!(runtime.part_owner(trigger).is_none());
        assert!(runtime.state(surviving).is_some());
        assert!(runtime.tabs.tabs_lifecycle.is_empty());
    }

    #[test]
    fn binary_tabs_sync_navigation_and_root_changes_without_property_capture() {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
extern readonly vertical: Bool
export component Main() wraps headless::Tabs {
    tabs &tabs(default_value: "a", orientation: vertical ? .vertical : .horizontal) {
        row @wire(headless::Tabs::Strip) as export part strip {
            text &a("A", item_key: "a") @wire(headless::Tabs::Tab) as export part tab
            text &b("B", item_key: "b") @wire(headless::Tabs::Tab) as export part tab
        }
        frame &panel_a(item_key: "a") @wire(headless::Tabs::Panel) as export part panel
        frame &panel_b(item_key: "b") @wire(headless::Tabs::Panel) as export part panel
    }
}
"#,
        )
        .unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let vertical = store.path("vertical");
        assert!(store.set(vertical, false.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_extern_paths(&[vertical])
                    .with_tags(CONTROL_TAGS),
            )
            .unwrap();
        let mut runtime = BaseRuntime::default();
        runtime
            .attach_bundle(&mut tree, &mut store, &mount)
            .unwrap();
        let root = mount.root();
        let control = mount.named_node("tabs").unwrap();
        let control_id = runtime.control(control).unwrap();
        let a = mount.named_node("a").unwrap();
        let b = mount.named_node("b").unwrap();
        let panel_a = mount.named_node("panel_a").unwrap();
        let panel_b = mount.named_node("panel_b").unwrap();
        let Behavior::Tabs(tabs) = &runtime.controls[control_id].behavior else {
            panic!("Tabs")
        };
        assert_eq!(tabs.tabs.len(), 2);
        assert_eq!(tabs.active_panel(), Some(panel_a));
        assert!(tree.pseudo_state(a).contains(PseudoState::SELECTED));
        mount.take_delta();

        assert!(store.set(vertical, true.into()));
        runtime
            .flush_bundle(&mut tree, &mut store, &mut mount)
            .unwrap();
        let Behavior::Tabs(tabs) = &runtime.controls[control_id].behavior else {
            panic!("Tabs")
        };
        assert_eq!(tabs.orientation, Orientation::Vertical);
        tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 160.0])));
        assert!(tree.set_focus_in(root, a));
        let response = runtime.dispatch(
            &mut tree,
            &mut store,
            root,
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(
                    KeyCode::Arrow(NavDirection::Down),
                    Modifiers::default(),
                ),
                repeat: false,
            },
            Default::default(),
        );
        assert!(response.consumed);
        assert_eq!(tree.focused(), Some(b));
        let Behavior::Tabs(tabs) = &runtime.controls[control_id].behavior else {
            panic!("Tabs")
        };
        assert_eq!(tabs.active_panel(), Some(panel_b));
        runtime
            .flush_bundle(&mut tree, &mut store, &mut mount)
            .unwrap();
        let allocations = allocation_counter::measure(|| {
            runtime
                .flush_bundle(&mut tree, &mut store, &mut mount)
                .unwrap()
        });
        assert_eq!(allocations.bytes_total, 0, "{allocations:?}");
    }

    #[test]
    fn binary_destroy_tabs_settle_on_the_first_flush_and_switch_panels() {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
export component Main() {
    tabs &tabs(default_value: "a", keep_lifecycle: .destroy) {
        row &a(item_key: "a") @wire(headless::Tabs::Tab) as export part tab
        row &b(item_key: "b") @wire(headless::Tabs::Tab) as export part tab
        row &panel_a(item_key: "a") @wire(headless::Tabs::Panel) as export part panel { text &body_a("A") }
        row &panel_b(item_key: "b") @wire(headless::Tabs::Panel) as export part panel { text &body_b("B") }
    }
}
"#,
        )
        .unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_tags(CONTROL_TAGS),
            )
            .unwrap();
        let mut base = BaseRuntime::default();
        let panel_a = mount.named_node("panel_a").unwrap();
        let panel_b = mount.named_node("panel_b").unwrap();
        let first_body = tree.occupant_id(tree.children(panel_a)[0]).unwrap();
        let dormant_body = tree.occupant_id(tree.children(panel_b)[0]).unwrap();
        base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
        base.flush_bundle(&mut tree, &mut store, &mut mount)
            .unwrap();
        assert!(first_body.is_live_in(&tree));
        assert!(!dormant_body.is_live_in(&tree));
        assert!(tree.children(panel_b).is_empty());
        tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 160.0])));
        let root = mount.root();
        let a = mount.named_node("a").unwrap();
        let b = mount.named_node("b").unwrap();
        assert!(tree.set_focus_in(root, a));
        assert!(
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                InputEvent::KeyDown {
                    stroke: KeyStroke::logical(
                        KeyCode::Arrow(NavDirection::Right),
                        Modifiers::default()
                    ),
                    repeat: false,
                },
                Default::default()
            )
            .consumed
        );
        assert_eq!(tree.focused(), Some(b));
        base.flush_bundle(&mut tree, &mut store, &mut mount)
            .unwrap();
        assert!(!first_body.is_live_in(&tree));
        assert!(tree.children(panel_a).is_empty());
        assert_eq!(
            tree.text_content(tree.children(panel_b)[0])
                .unwrap()
                .as_str(),
            "B"
        );
        let allocations = allocation_counter::measure(|| {
            base.flush_bundle(&mut tree, &mut store, &mut mount)
                .unwrap()
        });
        assert_eq!(allocations.bytes_total, 0, "{allocations:?}");
    }

    #[test]
    fn accordion_checks_evaluated_trigger_and_content_keys() {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
extern readonly panel_key: String
export component Main() wraps headless::Accordion {
    accordion {
        text("Section", item_key: "section") @wire(headless::Accordion::Trigger) as export part trigger
        frame(item_key: panel_key) @wire(headless::Accordion::Content) as export part content
    }
}
"#,
        )
        .unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let panel_key = store.path("panel_key");
        let extern_paths = &[panel_key];
        let options = BundleMountOptions::default()
            .with_extern_paths(extern_paths)
            .with_tags(CONTROL_TAGS);
        assert!(store.set(panel_key, "different".into()));
        assert!(matches!(
            bundle.mount("Main", &mut tree, &mut store, options),
            Err(BundleError::ControlPart(_))
        ));
        assert!(store.set(panel_key, "section".into()));
        assert!(bundle.mount("Main", &mut tree, &mut store, options).is_ok());
    }
}
