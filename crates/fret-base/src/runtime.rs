mod bundle;
#[path = "controls/carousel/mod.rs"]
pub(crate) mod carousel;
#[path = "controls/choices/mod.rs"]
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
mod lifecycle;
#[path = "controls/menus/mod.rs"]
pub(crate) mod menus;
#[path = "controls/range/mod.rs"]
pub(crate) mod range;
mod reconcile;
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

use crate::controls::ControlAdmission;
use std::time::Duration;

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
        ControllerRevision, DecoratorAttachment, InstanceId, MountDelta, MountOptions,
        SubtreeBindings, TagSpec,
    },
    runtime::{BundleError, BundleMountOptions, FretBundle, MountedBundle},
    store::StoreId,
};
use rustc_hash::{FxHashMap, FxHashSet};
use slotmap::SlotMap;
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    CONTROL_TAGS, ControlId, ControlProjector, ControlReadView, ControlSpec, DraftPhase, EditKey,
    PartBinding, PartDelta, PartId, PartOwner, PortDelta, RowKey, ValuePort, WriteIssue,
    controls::Behavior,
    mounted_parts::{boundary, mounted_spec},
    registry::{self, INPUT},
};

use input::RoutedInput;
pub use input::{ControlEvent, ControlInput, ControlInputSnapshot, SemanticDispatch};
pub use transaction::ControlledPort;
use transaction::PortValueState;

pub(crate) type PartKeys = FxHashMap<NodeId, RowKey>;

fn update_key(keys: &mut PartKeys, node: NodeId, key: Option<RowKey>) -> bool {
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
    pub(crate) keys: PartKeys,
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
        ControlReadView::new(&self.accepted, self.displayed_value(), self.writable())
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
        self.keys.get(&node)?.as_str()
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
        let Behavior::DragNumber(number) = &self.behavior else {
            return None;
        };
        (!number.scrub_group.is_empty()).then_some(number.scrub_group.as_str())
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

    pub(crate) fn action_route(
        &self,
        target: NodeId,
        action: &'static str,
    ) -> Option<(NodeId, fret_data::patch::EventRoute)> {
        [target, self.root].into_iter().find_map(|owner| {
            self.actions
                .get(&(action, owner))
                .map(|route| (owner, *route))
        })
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
    revision: ControllerRevision,
    ids: FxHashSet<ControlId>,
    // Only these families consume property changes on otherwise unbound descendants.
    fields: usize,
    content_owners: usize,
    menus: usize,
    // Controls whose ancestor part wrappers require rechecks on descendant deltas.
    recheck_controls: usize,
    attached: FxHashSet<ControlId>,
    delta: MountDelta,
}

impl MountedControls {
    fn descendant_watchers(&mut self, control: &ControlState) -> Option<&mut usize> {
        match control.behavior {
            Behavior::Form(_) if control.spec.kind == crate::ControlKind::Field => {
                Some(&mut self.fields)
            }
            Behavior::Collection(_) | Behavior::Layers(_) => Some(&mut self.content_owners),
            Behavior::Menus(_) => Some(&mut self.menus),
            _ => None,
        }
    }

    fn is_ancestor_recheck_control(control: &ControlState) -> bool {
        matches!(
            &control.behavior,
            Behavior::Layers(_) | Behavior::Disclosure(_) | Behavior::Sortable(_)
        ) || matches!(
            &control.behavior,
            Behavior::Choices(choices) if choices.is_toggle_group()
        ) || matches!(
            &control.behavior,
            Behavior::Collection(collection) if collection.is_palette()
        )
    }
}

fn live_children<'a>(
    mount: &'a MountedBundle,
    tree: &'a UiTree,
    node: NodeId,
) -> impl Iterator<Item = NodeId> + 'a {
    tree.children(node)
        .iter()
        .copied()
        .filter(move |&child| mount.is_live_node(child))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LifecycleRetire {
    SessionReset,
    Unmount,
}

#[derive(Debug, Default)]
struct RuntimeScratch {
    // Mounts without controllers have no MountedControls to retain delta capacity.
    unowned_delta: MountDelta,
    spawned_controls: SmallVec<[NodeId; 8]>,
    removed_scratch: SmallVec<[NodeId; 8]>,
    #[cfg(test)]
    control_nodes_visited: usize,
    #[cfg(test)]
    reconciled_spawns: usize,
    seat_scope_candidates: FxHashMap<SeatId, OccupantId>,
    value_output: Vec<ControlId>,
    value_output_seen: FxHashSet<ControlId>,
    affected_controls: Vec<ControlId>,
    timed: SmallVec<[ControlId; 8]>,
    carousel: Vec<ControlId>,
    hover_sync: Vec<ControlId>,
    overlay_anchor: Vec<ControlId>,
    layer_route: Vec<ControlId>,
    layer_hover_route: Vec<(bool, ControlId)>,
    layer_authored: Vec<NodeId>,
    layer_pref: Vec<ControlId>,
    drawer_retreat: Vec<layers::DrawerStackEntry>,
    sortable: Vec<ControlId>,
    tree_layout: Vec<ControlId>,
}

// Native editors may have no controller. Their ownership must outlive the
// public delta, which can coalesce undelivered nodes on immediate unmount.
#[derive(Debug, Default)]
struct AuthoredReadOnly {
    nodes: FxHashSet<NodeId>,
    by_mount: FxHashMap<InstanceId, FxHashSet<NodeId>>,
}

impl AuthoredReadOnly {
    fn contains(&self, node: &NodeId) -> bool {
        self.nodes.contains(node)
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.by_mount.values().all(FxHashSet::is_empty)
    }

    fn set(&mut self, instance: InstanceId, node: NodeId, read_only: bool) -> bool {
        if read_only {
            self.by_mount.entry(instance).or_default().insert(node);
            self.nodes.insert(node)
        } else if self.nodes.remove(&node) {
            if let Some(nodes) = self.by_mount.get_mut(&instance) {
                nodes.remove(&node);
            }
            true
        } else {
            false
        }
    }

    fn retire(&mut self, instance: InstanceId) {
        if let Some(nodes) = self.by_mount.remove(&instance) {
            for node in nodes {
                self.nodes.remove(&node);
            }
        }
    }
}

#[derive(Debug, Default)]
struct ControlIndex {
    drag_number_count: usize,
    ranges: Vec<ControlId>,
    transient_toggles: Vec<ControlId>,
    tree_views: FxHashSet<ControlId>,
    toast_grids: FxHashSet<ControlId>,
    track_carousels: FxHashSet<ControlId>,
    indicators: FxHashSet<ControlId>,
    anchored_overlays: FxHashSet<ControlId>,
    spring_loads: FxHashMap<NodeId, ControlId>,
    authored_read_only: AuthoredReadOnly,
    authored_cues: FxHashMap<ControlId, (OccupantId, fret_core::CueTrigger)>,
    form_validation: FxHashMap<ControlId, form::FormValidation>,
}

#[derive(Debug, Default)]
struct ActiveControls {
    // Both tab panels and button press bindings settle after publication.
    pending_bindings: FxHashSet<ControlId>,
    readbacks: FxHashSet<ControlId>,
    edits: FxHashSet<ControlId>,
    space_presses: choices::SpacePressTable,
    paused_toasts: FxHashSet<ControlId>,
    autoplay_carousels: FxHashSet<ControlId>,
    revealing_typewriters: FxHashSet<ControlId>,
    pending_ime_announcements: SmallVec<[(ControlId, u64); 2]>,
    pending_collection_reveals: FxHashSet<ControlId>,
    picked_transfers: FxHashSet<ControlId>,
    sortables: FxHashSet<ControlId>,
    armed_captures: FxHashMap<(NodeId, SeatId), ControlId>,
    captured_presses: SmallVec<[input_capture::CapturedPress; 4]>,
    range_drags: FxHashMap<PointerContact, ControlId>,
    hovered_ratings: SmallVec<[ControlId; 2]>,
}

/// Retains controls for one tree and store. A presenter supplies input events and frame numbers.
#[derive(Debug, Default)]
pub struct BaseRuntime {
    protocols: Vec<fret_data::runtime::ControllerProtocol>,
    protocol_handlers: FxHashMap<u64, crate::WireHandler>,
    admitted_protocols: FxHashMap<InstanceId, u64>,
    frame_view: Option<(NodeId, fret_core::layout::ViewportMetrics)>,
    owner: Option<(TreeId, StoreId)>,
    seat_scopes: FxHashMap<InstanceId, input::SeatScopes>,
    owned_seat_scopes: FxHashMap<SeatId, OccupantId>,
    projector: Option<ControlProjector>,
    controls: SlotMap<ControlId, ControlState>,
    roots: FxHashMap<NodeId, ControlId>,
    mount_controls: FxHashMap<InstanceId, MountedControls>,
    publication_deltas: value_outputs::StagedDeltas,
    pending_value_outputs: FxHashMap<InstanceId, FxHashSet<ControlId>>,
    owners: FxHashMap<NodeId, PartOwner>,
    decorators: FxHashMap<NodeId, SmallVec<[ControlId; 2]>>,
    decorator_attachments: Vec<DecoratorAttachment>,
    frame: u64,
    last_frame_epoch: Option<(TreeId, u64)>,
    unassigned_row_sources: FxHashSet<PathId>,
    numbers: drag_number::NumberRuntime,
    timed: timers::TimedControls,
    pub(crate) floating: crate::overlay::OverlayRequests,
    tabs: tabs::TabRuntime,
    menus: menus::MenuRuntime,
    pub(crate) defer_typewriter_wakes: bool,
    pub(crate) deferred_typewriter_wakes: SmallVec<[NodeId; 2]>,
    pub(crate) defer_collection_reveals: bool,
    delta: BaseDelta,
    command_matcher: crate::fuzzy::CommandMatcherSlot,
    scratch: RuntimeScratch,
    index: ControlIndex,
    active: ActiveControls,
}

impl BaseRuntime {
    /// Registers one nominal controller and its input handler independently of built-in tags.
    pub fn register_protocol(
        &mut self,
        protocol: fret_data::runtime::ControllerProtocol,
        handler: crate::WireHandler,
    ) -> Result<(), BundleError> {
        if !protocol.is_valid()
            || self.protocols.iter().any(|p| {
                p.namespace() == protocol.namespace() && p.controller() == protocol.controller()
            })
        {
            return Err(BundleError::Mount {
                code: "E205",
                message: "invalid or duplicate controller protocol",
            });
        }
        self.protocol_handlers
            .insert(protocol.protocol_hash(), handler);
        self.protocols.push(protocol);
        Ok(())
    }
    /// Delivers input to an active nominal endpoint and every routed role of its owner.
    pub fn dispatch_wire(
        &self,
        mount: &MountedBundle,
        tree: &mut UiTree,
        store: &mut DataStore,
        node: NodeId,
        value: fret_data::UiValue,
    ) -> Result<(), BundleError> {
        self.check_bundle_owner(tree, store, mount)?;
        let error = || BundleError::Mount {
            code: "E205",
            message: "unregistered controller endpoint",
        };
        if self.admitted_protocols.get(&mount.root_instance())
            != Some(&mount.structure_generation())
        {
            return Err(error());
        }
        let source = mount.custom_wire_endpoint(node).ok_or_else(error)?;
        let owner = mount.wire_owner(node).ok_or_else(error)?;
        let handler = self
            .protocol_handlers
            .get(&source.protocol_hash())
            .ok_or_else(error)?;
        handler(tree, store, owner, node, source.role(), None, &value);
        for &(kind, target) in mount.wire_routes(node) {
            use fret_data::runtime::WireEdgeKind;
            let mut deliver = |dest| -> Result<(), BundleError> {
                let role = mount.custom_wire_endpoint(dest).ok_or_else(error)?.role();
                handler(tree, store, owner, dest, role, Some(kind), &value);
                Ok(())
            };
            match kind {
                WireEdgeKind::RouteForward => {
                    for dest in mount.wire_targets(owner, target) {
                        deliver(dest)?;
                    }
                }
                WireEdgeKind::PairedRole | WireEdgeKind::DelegatedTrigger => {
                    deliver(mount.paired_wire_target(node, target).ok_or_else(error)?)?
                }
                // A secondary role belongs to the same physical host.
                WireEdgeKind::KitMultiRole => {
                    let role = mount.resolve_wire(target).ok_or_else(error)?.role();
                    handler(tree, store, owner, node, role, Some(kind), &value);
                }
            }
        }
        Ok(())
    }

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
        self.control(occupant.node())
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

    fn project(&mut self, tree: &mut UiTree, id: ControlId) {
        Behavior::sync(self, tree, id);
        self.project_synced_control(tree, id);
    }

    fn project_synced_control(&mut self, tree: &mut UiTree, id: ControlId) {
        if let (Some(projector), Some(control)) = (&self.projector, self.controls.get(id)) {
            control.behavior.project(projector, tree, control);
        }
        let mut queue_outputs = false;
        if let Some(control) = self.controls.get_mut(id) {
            match &mut control.behavior {
                Behavior::Collection(collection) => {
                    collection.sync_projected_described_by(tree, control.root);
                    queue_outputs = collection.mark_palette_outputs_if_changed();
                }
                Behavior::Layers(layers) => {
                    queue_outputs = layers.mark_hover_outputs_if_changed(tree);
                }
                Behavior::Typewriter(tw) => {
                    queue_outputs = tw.mark_outputs_if_changed(tree);
                }
                Behavior::SlotTransfer(st) => {
                    queue_outputs = st.mark_outputs_if_changed(tree, &control.keys, control.root);
                }
                _ => {}
            }
        }
        if queue_outputs {
            self.queue_value_output(id);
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
        self.reconcile_radial_routing(tree);
        self.reconcile_exiting_collections(tree);
        self.settle_floating_hover(tree, store);
        carousel::Carousel::refresh_timers(self, tree);
        typewriter::Typewriter::refresh_timers(self, tree);
        let mut active = std::mem::take(&mut self.scratch.timed);
        active.extend(self.timed.iter().copied());
        active.sort_unstable();
        for id in active.drain(..) {
            if !self.controls.get(id).is_some_and(|control| {
                tree.kind(control.root).is_some() && tree.interaction_mount_live(control.root)
            }) {
                self.timed.remove(&id);
                continue;
            }
            Behavior::advance_timer(self, tree, store, id, elapsed, reduced_motion);
        }
        self.scratch.timed = active;
        tree.route_gamepad_navigation_before_motion(elapsed, |tree, surface, event| {
            self.dispatch(tree, store, surface, event, Default::default())
        });
    }

    pub(in crate::runtime) fn control_action_route(
        &self,
        id: ControlId,
        target: NodeId,
        action: &'static str,
    ) -> Option<(NodeId, fret_data::patch::EventRoute)> {
        self.controls.get(id)?.action_route(target, action)
    }

    pub(in crate::runtime) fn has_control_action(
        &self,
        id: ControlId,
        target: NodeId,
        action: &'static str,
    ) -> bool {
        self.control_action_route(id, target, action).is_some()
    }

    pub(in crate::runtime) fn emit_control_action(
        &self,
        tree: &mut UiTree,
        id: ControlId,
        origin: crate::EditOrigin,
        action: &'static str,
        payload: Option<UiValue>,
    ) -> Option<EditKey> {
        self.emit_control_action_inner(tree, id, origin, action, payload, None, true)
    }

    /// Emits a control action without pre-filling `command_context`, letting `fret-core`
    /// resolve any enclosing overlay's opener `command_seat` snapshot.
    pub(in crate::runtime) fn emit_control_action_unscoped(
        &self,
        tree: &mut UiTree,
        id: ControlId,
        origin: crate::EditOrigin,
        action: &'static str,
        payload: Option<UiValue>,
    ) -> Option<EditKey> {
        self.emit_control_action_inner(tree, id, origin, action, payload, None, false)
    }

    fn emit_control_action_with_receipt(
        &self,
        tree: &mut UiTree,
        id: ControlId,
        origin: crate::EditOrigin,
        action: &'static str,
        payload: Option<UiValue>,
        receipt: Option<EditReceiptDependency>,
    ) -> Option<EditKey> {
        self.emit_control_action_inner(tree, id, origin, action, payload, receipt, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_control_action_inner(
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
        resolve_command_context: bool,
    ) -> Option<EditKey> {
        let control = self.controls.get(id)?;
        let (owner, route) = self.control_action_route(id, target, action)?;
        let tx = TransactionId::allocate();
        // A pointer may select a command opened by another seat. Keep the input
        // origin intact while resolving the command against the opener's focus.
        let command_context = if !resolve_command_context {
            None
        } else if let Behavior::Collection(collection) = &control.behavior
            && action == "select"
            && collection.is_palette()
        {
            collection.palette_context(tree).cloned()
        } else {
            std::iter::successors(Some(target), |&node| tree.parent(node))
                .find_map(|node| tree.layer_command_context(node, seat).cloned())
        };
        let event = EventKind::named(action);
        let input = AuthoredEventInput::new(source, seat, tree.surface_origin(surface), tx)
            .with_payload(payload)
            .with_command_context(command_context);
        let queued = match receipt {
            Some(receipt) => route.dispatch_after_edit(tree, owner, target, &event, input, receipt),
            None => route.dispatch(tree, owner, target, &event, input),
        };
        if !queued {
            return None;
        }
        Some(EditKey::new(id, control.generation, seat, tx.0))
    }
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
    store.origin(write.path()) == Some(fret_data::PathOrigin::Local)
        && store.public_value(write.path()) == Some(&UiValue::Bool(true))
}

fn reset_local_toggle_port(store: &mut DataStore, port: &crate::ValuePort) -> bool {
    let crate::ValuePort::TwoWay { write, .. } = port else {
        return false;
    };
    if !local_toggle_port_is_true(store, port) {
        return false;
    }
    store.set(write.path(), UiValue::Bool(false))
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
        .filter(|&node| {
            ControlAdmission::Routed(surface, seat).allows(tree, node, Interaction::Focus)
        })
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
        FocusStep::new(
            if forward {
                FocusDirection::Forward
            } else {
                FocusDirection::Backward
            },
            true,
        ),
    )
}

#[cfg(test)]
mod invariants_tests;

#[cfg(test)]
mod audit_tests;
