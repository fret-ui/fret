#![forbid(unsafe_code)]
#![warn(missing_docs)]
//! Hostless runtime diagnostics for Fret.

mod elements;
mod events;
mod observe;
mod overlays;
mod perf;
mod skin;
mod views;
mod why_not;
#[cfg(any(
    feature = "workbench-inspector",
    feature = "workbench-mock",
    feature = "workbench-literals",
))]
pub mod workbench;

#[cfg(feature = "workbench-literals")]
#[doc(hidden)]
mod public_boundary_contracts {
    //! Literal scrubs enter through the document's override table.
    //!
    //! ```compile_fail,E0603
    //! use fret_devtools::workbench::literals::LeasePreemptionGuard;
    //! ```
}

use std::{
    collections::{HashMap, hash_map::DefaultHasher},
    fmt,
    hash::{Hash, Hasher},
    iter::successors,
    num::NonZeroUsize,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use fret_base::{BaseRuntime, ControlInputSnapshot};
use fret_canvas::{Painter2D, Stroke};
use fret_core::{
    DirtyFlags, InputDeviceId, InputEvent, InputResponse, KeyCode, NodeId, OccupantId, PathId,
    PointerButton, PointerId, PseudoState, SeatId, SurfaceOrigin, TreeError, TreeId, UiAction,
    UiTree, WakeDemand,
    semantics::{SemanticActionRequest, SemanticsActions},
};
use fret_data::{
    BlueprintError, DataStore, UiValue, VirtualRowPoolError, patch::InstanceId,
    runtime::MountedBundle, store::StoreId,
};
use fret_render::{ClipShape, DrawCmd, DrawList, Rect};
use thiserror::Error;

pub use elements::{ElementRow, GuardedElementAction};
pub use events::{
    ActionKind, EventFilter, EventRecord, EventTap, EventTrace, InputKind, RouteKind, RouteTrace,
};
pub use observe::{FrameCounters, Invalidation, RendererStatsSnapshot};
pub use overlays::{BatchTrace, OverlayDescriptor, OverlayKind, OverlayToggles};
pub use perf::charts::{
    BudgetLine, FlameBar, FrameBar, FrameHistoryBarChart, ProfilerFlameGraph, ProfilerSpan, SpanId,
};
pub use perf::{
    FastPathAttribution, FrameTiming, LatencyHistogram, PerfHistory, RendererPrepareFallback,
    StageTiming, TimingDevice, TimingSeries, TimingStage,
};
pub use skin::{DevToolsParts, DevToolsSkin};
pub use why_not::{
    InputDiagnostic, LayoutBlame, LayoutIssue, NodeDependencyTrace, PaneWakeReason, PaneWakeStats,
    ReactiveBinding, ReactiveEdge, ReactiveEdgeDiagnostic, ReactivePath, WakeDiagnostics,
};

use elements::{ElementRows, Elements, is_subject};
use observe::{Observed, Observer, ObserverSlot};
use overlays::Overlays;
use skin::Panel;
use views::StoreView;
use why_not::InputTrace;

/// Built-in neutral action names for authored controls in the diagnostic skin.
pub mod actions {
    /// Toggles element picking on the inspected surface.
    pub const PICK: &str = "fret.devtools.pick";
    /// Switches panes using the view name in the trigger payload.
    pub const VIEW: &str = "fret.devtools.view";
    /// Selects the live subject represented by the triggering element row.
    pub const SELECT_ELEMENT: &str = "fret.devtools.select-element";
    /// Expands or collapses the triggering hierarchy branch.
    pub const TOGGLE_BRANCH: &str = "fret.devtools.toggle-branch";
    /// Toggles a named pseudo-state preview on the selected element.
    pub const TOGGLE_PSEUDO: &str = "fret.devtools.toggle-pseudo";
    /// Toggles the diagnostic overlay named by the payload.
    pub const TOGGLE_OVERLAY: &str = "fret.devtools.toggle-overlay";
    /// Requests a host reset of the selected mount's local state.
    pub const HARD_RESET_STATE: &str = "fret.devtools.hard-reset-state";
    /// Selects the store path identified by the trigger payload.
    pub const SELECT_PATH: &str = "fret.devtools.select-path";
    /// Navigates the store listing using the requested page command.
    pub const STORE_PAGE: &str = "fret.devtools.store-page";
    /// Submits the store editor's draft for validation and application.
    pub const APPLY_DRAFT: &str = "fret.devtools.apply-draft";
    /// Pauses or resumes event recording and input tracing.
    pub const PAUSE_EVENTS: &str = "fret.devtools.pause-events";
    /// Selects the named filter for the event log.
    pub const FILTER_EVENTS: &str = "fret.devtools.filter-events";
    /// Closes the panel and releases its inspection session.
    pub const CLOSE: &str = "fret.devtools.close";
}

const PREVIEW_BITS: PseudoState = PseudoState::HOVERED
    .union(PseudoState::FOCUS_VISIBLE)
    .union(PseudoState::ACTIVE)
    .union(PseudoState::DISABLED);

/// Active diagnostic pane, also used to select the skin model to publish.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DevToolsView {
    /// Retained node hierarchy and selected element details.
    #[default]
    Elements,
    /// Style inspection and pseudo-state previews for the selection.
    Style,
    /// Reactive paths, values, and draft editing.
    Store,
    /// Host event history and the core input Why-Not inspector.
    Events,
    /// Frame timings, renderer counters, and performance history.
    Perf,
}

impl DevToolsView {
    /// All panes in panel navigation order.
    pub const ALL: [Self; 5] = [
        Self::Elements,
        Self::Style,
        Self::Store,
        Self::Events,
        Self::Perf,
    ];

    /// Returns the lowercase identifier used by skin bindings and view actions.
    pub fn name(self) -> &'static str {
        match self {
            Self::Elements => "elements",
            Self::Style => "style",
            Self::Store => "store",
            Self::Events => "events",
            Self::Perf => "perf",
        }
    }

    fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|view| view.name() == name)
    }
}

/// How the application should settle an action routed through the diagnostic panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DevToolsAction {
    /// Continue dispatch through the application's usual handlers.
    Forward,
    /// The diagnostic panel consumed the action.
    Handled,
    /// The diagnostic panel closed while handling the action.
    Closed,
    /// Run [`DevTools::hard_reset_state`] for the identified mount.
    HardResetState {
        /// Root of the mount whose local state should be reset.
        mount: NodeId,
    },
}

/// Failure to attach the diagnostic panel or inspect the selected surface.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum DevToolsError {
    /// The runtime could not load or mount the diagnostic bundle.
    #[error(transparent)]
    Bundle(#[from] fret_data::runtime::BundleError),
    /// An existing panel must close before another can open on this instance.
    #[error("devtools already has an open panel")]
    AlreadyOpen,
    /// The requested operation requires an open inspection session.
    #[error("devtools is closed")]
    Closed,
    /// Another session is observing the requested surface.
    #[error("devtools is already observing this surface")]
    ObserverInUse,
    /// The supplied tree or store differs from the session owner.
    #[error("devtools belongs to a different tree or store")]
    ForeignOwner,
    /// The requested node lies outside the inspected hierarchy.
    #[error("the node is outside the inspected tree")]
    ForeignElement,
    /// A pseudo-state preview requires the selected element's live mount.
    #[error("the selected node needs its live blueprint mount to preview pseudo-states")]
    MissingSubjectMount,
    /// The authored panel omits a required part.
    #[error("skin requires `{0}`")]
    MissingPart(&'static str),
    /// The skin assigns the same required part more than once.
    #[error("skin requires exactly one `{0}`")]
    DuplicatePart(&'static str),
    /// Two view panes share a subtree where separate roots are required.
    #[error("skin view panes must occupy separate subtrees")]
    NestedPane,
    /// The element row host slot must sit directly inside a vertical scroll view.
    #[error("skin part `element_rows` must be a host slot directly inside a vertical scroll_view")]
    ElementsHostSlot,
    /// The named panel state is absent or has an incompatible type.
    #[error("skin has no compatible local state named `{0}`")]
    InvalidPort(&'static str),
    /// The row pool needs positive finite height and nonzero capacity.
    #[error("element rows require a finite positive row height and a nonzero capacity")]
    RowGeometry,
    /// The panel or row blueprint failed processing.
    #[error(transparent)]
    Blueprint(#[from] BlueprintError),
    /// The virtual element row pool rejected an operation.
    #[error(transparent)]
    Pool(#[from] VirtualRowPoolError),
    /// The retained tree rejected a panel operation.
    #[error(transparent)]
    Tree(#[from] TreeError),
}

/// An opt-in diagnostic controller. Call [`Self::close`] at a frame boundary before
/// discarding an open controller. The tree owns the observer and skin mounts until close.
pub struct DevTools {
    session: Option<Box<Session>>,
    picked_pointers: Vec<PickedPointer>,
    captured_styles: HashMap<InstanceId, StyleCapture>,
    event_capacity: NonZeroUsize,
    timing_capacity: NonZeroUsize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct StyleCapture {
    tree: TreeId,
    store: StoreId,
    root: OccupantId,
    node: OccupantId,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PickedPointer {
    surface: SurfaceOrigin,
    store: StoreId,
    device: InputDeviceId,
    pointer: PointerId,
}

impl fmt::Debug for DevTools {
    fn fmt(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt.debug_struct("DevTools")
            .field("view", &self.view())
            .finish_non_exhaustive()
    }
}

impl Default for DevTools {
    fn default() -> Self {
        Self::new(
            NonZeroUsize::MIN.saturating_add(511),
            NonZeroUsize::MIN.saturating_add(239),
        )
    }
}

impl DevTools {
    /// Creates a closed panel with separate retention limits for events and frame timings.
    pub fn new(event_capacity: NonZeroUsize, timing_capacity: NonZeroUsize) -> Self {
        Self {
            session: None,
            picked_pointers: Vec::new(),
            captured_styles: HashMap::new(),
            event_capacity,
            timing_capacity,
        }
    }

    /// Mounts a caller-supplied skin under `panel_parent` and observes `surface` in the same tree.
    /// Pass the presenting root as `surface` and switch observation between frames.
    pub fn open(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        panel_parent: NodeId,
        skin: &DevToolsSkin,
    ) -> Result<(), DevToolsError> {
        if self.is_open() {
            return Err(DevToolsError::AlreadyOpen);
        }
        let owner = tree.occupant_id(surface).ok_or(TreeError::MissingNode)?;
        let slot = ObserverSlot::reserve(tree.id(), surface).ok_or(DevToolsError::ObserverInUse)?;
        let (panel, rows) = mount_skin(tree, store, panel_parent, skin)?;
        let origin = SurfaceOrigin::new(tree.id(), surface);
        panel.set_view(tree, store, DevToolsView::Elements);
        let sample: Arc<Mutex<Observed>> = Arc::default();
        {
            let mut observed = sample.lock().unwrap_or_else(PoisonError::into_inner);
            panel.register_occupants(tree, |occupant| observed.register_panel_occupant(occupant));
            rows.register_occupants(tree, |occupant| observed.register_panel_occupant(occupant));
        }
        let observer = Observer::install(tree, owner, &sample);
        self.session = Some(Box::new(Session {
            tree: tree.id(),
            store: store.id(),
            surface,
            panel_parent,
            observer,
            sample: Some(sample),
            _slot: slot,
            panel,
            rows,
            skin: skin.clone(),
            elements: Elements::default(),
            overlays: Overlays::default(),
            events: EventTap::new(origin, store.id(), self.event_capacity),
            input_trace: InputTrace::default(),
            event_filter: EventFilter::All,
            perf: PerfHistory::new(self.timing_capacity),
            perf_painter: Mutex::new(Painter2D::new()),
            renderer_hud: views::RendererHud::default(),
            store_view: StoreView::default(),
            view: DevToolsView::Elements,
            picking: false,
            pick_hover: None,
            pending_reveal: None,
            last_view_revision: None,
            last_panel_flush_store_revision: store.value_revision(),
            panel_dirty: true,
            containers_cache: None,
            dependencies_cache: None,
        }));
        Ok(())
    }

    /// Returns `true` when DevTools is open with the same compiled module, resolved templates, and row stride.
    pub fn matches_skin(&self, skin: &DevToolsSkin) -> bool {
        self.session.as_ref().is_some_and(|session| {
            let resolved_row = session
                .panel
                .mount
                .resolve_entry_template(session.panel.parts.panel, &skin.element_row)
                .unwrap_or(&skin.element_row);
            Arc::ptr_eq(&session.skin.module, &skin.module)
                && session.skin.panel == skin.panel
                && session.rows.component() == resolved_row
                && session.skin.row_height.to_bits() == skin.row_height.to_bits()
                && session.skin.row_capacity == skin.row_capacity
        })
    }

    /// Validates a replacement before removing the current skin and retiring its interactions.
    pub fn replace_skin(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounts: &mut [&mut MountedBundle],
        skin: &DevToolsSkin,
    ) -> Result<(), DevToolsError> {
        let session = self.session.as_mut().ok_or(DevToolsError::Closed)?;
        session.check_owner(tree, store)?;
        let (mut panel, mut rows) = mount_skin(tree, store, session.panel_parent, skin)?;
        if let Err(error) = session.clear_preview(tree, store, mounts) {
            rows.unmount(tree, store);
            panel.unmount(tree, store);
            return Err(error);
        }
        session.rows.unmount(tree, store);
        session.panel.unmount(tree, store);
        panel.set_view(tree, store, session.view);
        tree.set_control_hidden(panel.mount.root(), session.picking);
        if let Some(mut observed) = session.observed() {
            panel.register_occupants(tree, |occupant| observed.register_panel_occupant(occupant));
            rows.register_occupants(tree, |occupant| observed.register_panel_occupant(occupant));
        }
        session.panel = panel;
        session.rows = rows;
        session.skin = skin.clone();
        session.store_view = StoreView::default();
        session.events.routing_trace = None;
        session.last_view_revision = None;
        session.panel_dirty = true;
        session.containers_cache = None;
        session.dependencies_cache = None;
        session.update_input_trace(tree);
        Ok(())
    }

    /// Restores the wrapped observer, clears any active preview and unmounts the skin.
    /// `mounts` supplies live subject mounts whose active preview or style captures should be released.
    pub fn close(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounts: &mut [&mut MountedBundle],
    ) -> Result<bool, DevToolsError> {
        let Some(session) = &mut self.session else {
            return Ok(false);
        };
        session.check_owner(tree, store)?;
        session.clear_preview(tree, store, mounts)?;
        session.pick_hover = None;
        session.pending_reveal = None;
        session.events.routing_trace = None;
        session.sample = None;
        session.observer.restore(tree);
        session.rows.unmount(tree, store);
        session.panel.unmount(tree, store);
        self.session = None;
        self.release_pending_style_captures(tree, store, mounts)?;
        Ok(true)
    }

    /// Reports whether any previously inspected mount still holds a pending `inspect_style` capture.
    pub fn has_pending_style_releases(&self) -> bool {
        !self.captured_styles.is_empty()
    }

    /// Drops style-capture tracking for a mount that has been permanently unmounted or retired.
    pub fn forget_unmounted_mount(&mut self, instance: InstanceId) {
        self.captured_styles.remove(&instance);
    }

    /// Releases any pending `inspect_style` captures on mounts belonging to `(tree, store)`.
    /// Call on frame boundaries after closing or detaching so temporarily omitted mounts are
    /// cleaned up when they reappear.
    pub fn release_pending_style_captures(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        mounts: &mut [&mut MountedBundle],
    ) -> Result<(), DevToolsError> {
        if self.captured_styles.is_empty() {
            return Ok(());
        }
        let tree_id = tree.id();
        let store_id = store.id();
        self.captured_styles
            .retain(|_, capture| capture.tree != tree_id || capture.root.is_live_in(tree));
        for mount in mounts.iter_mut() {
            if mount.check_control_owner(tree, store).is_err() {
                continue;
            }
            let instance = mount.root_instance();
            if self
                .captured_styles
                .get(&instance)
                .is_some_and(|capture| capture.tree == tree_id && capture.store == store_id)
            {
                mount.inspect_style(tree, store, None)?;
                self.captured_styles.remove(&instance);
            }
        }
        Ok(())
    }

    fn sync_style_captures(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        mounts: &mut [&mut MountedBundle],
    ) -> Result<bool, DevToolsError> {
        let target = self
            .session
            .as_deref()
            .filter(|session| session.wants_style_capture())
            .and_then(|session| {
                let node = session.selected_subject(tree)?;
                Some((session.surface, node, tree.occupant_id(node)?))
            });
        if target.is_none() && self.captured_styles.is_empty() {
            return Ok(false);
        }
        let tree_id = tree.id();
        let store_id = store.id();
        self.captured_styles
            .retain(|_, capture| capture.tree != tree_id || capture.root.is_live_in(tree));
        let mut matched = false;
        let mut changed = false;
        for mount in mounts.iter_mut() {
            if mount.check_control_owner(tree, store).is_err() {
                continue;
            }
            let instance = mount.root_instance();
            let wants_capture = target.filter(|&(surface, node, _)| {
                !matched
                    && mount.tree_id() == tree_id
                    && is_subject(tree, surface, mount.root())
                    && mount.is_live_node(node)
            });
            if let Some((_, node, occupant)) = wants_capture {
                matched = true;
                let already = self.captured_styles.get(&instance).is_some_and(|capture| {
                    capture.tree == tree_id && capture.store == store_id && capture.node == occupant
                });
                if !already {
                    mount.inspect_style(tree, store, Some(node))?;
                    if let Some(root) = tree.occupant_id(mount.root()) {
                        self.captured_styles.insert(
                            instance,
                            StyleCapture {
                                tree: tree_id,
                                store: store_id,
                                root,
                                node: occupant,
                            },
                        );
                    }
                    changed = true;
                }
            } else if self
                .captured_styles
                .get(&instance)
                .is_some_and(|capture| capture.tree == tree_id && capture.store == store_id)
            {
                mount.inspect_style(tree, store, None)?;
                self.captured_styles.remove(&instance);
                changed = true;
            }
        }
        if changed && let Some(session) = &mut self.session {
            session.last_view_revision = None;
            session.dependencies_cache = None;
        }
        Ok(changed)
    }

    /// Reports whether the Elements hierarchy still has a picked row awaiting post-layout scroll reveal.
    pub fn has_pending_reveal(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.pending_reveal.is_some())
    }

    /// Reports whether an inspection session is attached, including while picking.
    pub fn is_open(&self) -> bool {
        self.session.is_some()
    }

    /// Validates a host's proposed update before it publishes inputs for the open panel.
    pub fn check_owner(&self, tree: &UiTree, store: &DataStore) -> Result<(), DevToolsError> {
        self.session
            .as_ref()
            .ok_or(DevToolsError::Closed)?
            .check_owner(tree, store)
    }

    /// Returns the active pane, or `None` while the panel is closed.
    pub fn view(&self) -> Option<DevToolsView> {
        self.session.as_ref().map(|session| session.view)
    }

    /// Returns the panel mount's root node while attached.
    pub fn root(&self) -> Option<NodeId> {
        Some(self.session.as_ref()?.panel.mount.root())
    }

    /// Returns the resolved panel part handles for the open session.
    pub fn parts(&self) -> Option<DevToolsParts> {
        Some(self.session.as_ref()?.panel.parts)
    }

    /// Reports whether input is currently being used to pick a subject element.
    pub fn is_picking(&self) -> bool {
        self.session.as_ref().is_some_and(|session| session.picking)
    }

    /// Arms element inspection and hides the panel until a pick or cancellation.
    pub fn set_picking(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        picking: bool,
    ) -> Result<(), DevToolsError> {
        let session = self.session.as_mut().ok_or(DevToolsError::Closed)?;
        session.check_owner(tree, store)?;
        session.set_picking(tree, store, picking)
    }

    /// Intercepts pick input before normal dispatch. A picked press consumes its matching release.
    pub fn pick_input(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounts: &mut [&mut MountedBundle],
        surface: NodeId,
        event: &InputEvent,
    ) -> Result<bool, DevToolsError> {
        self.pick_input_for_device(tree, store, mounts, surface, InputDeviceId::DEFAULT, event)
    }

    /// Intercepts pick input from a known device and consumes only its own paired release.
    pub fn pick_input_for_device(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounts: &mut [&mut MountedBundle],
        surface: NodeId,
        device: InputDeviceId,
        event: &InputEvent,
    ) -> Result<bool, DevToolsError> {
        if !self.picked_pointers.is_empty() {
            match *event {
                InputEvent::WindowFocus(false) => {
                    let origin = tree.surface_origin(surface);
                    let store_id = store.id();
                    self.picked_pointers
                        .retain(|pending| pending.surface != origin || pending.store != store_id);
                }
                InputEvent::PointerCancel { id } => {
                    if let Some(session) = &mut self.session
                        && session.tree == tree.id()
                        && session.surface == surface
                        && session.pick_hover.take().is_some()
                    {
                        tree.mark_dirty(surface, DirtyFlags::PAINT);
                    }
                    let pick = PickedPointer {
                        surface: tree.surface_origin(surface),
                        store: store.id(),
                        device,
                        pointer: id,
                    };
                    let before = self.picked_pointers.len();
                    self.picked_pointers.retain(|&pending| pending != pick);
                    if self.picked_pointers.len() < before {
                        return Ok(false);
                    }
                }
                InputEvent::PointerDown {
                    id,
                    button: PointerButton::Primary,
                    ..
                }
                | InputEvent::PointerUp {
                    id,
                    button: PointerButton::Primary,
                    ..
                } => {
                    let pick = PickedPointer {
                        surface: tree.surface_origin(surface),
                        store: store.id(),
                        device,
                        pointer: id,
                    };
                    if let Some(index) = self
                        .picked_pointers
                        .iter()
                        .position(|&pending| pending == pick)
                    {
                        self.picked_pointers.swap_remove(index);
                        if matches!(event, InputEvent::PointerUp { .. }) {
                            return Ok(true);
                        }
                    }
                }
                _ => {}
            }
        }
        let Some(session) = &mut self.session else {
            return Ok(false);
        };
        session.check_owner(tree, store)?;
        if session.surface != surface {
            return Ok(false);
        }
        let consumed = match *event {
            InputEvent::PointerMove { point, .. } if session.picking => {
                let hit = tree
                    .inspect_hit_test(surface, point)
                    .filter(|&node| is_subject(tree, surface, node))
                    .and_then(|node| tree.occupant_id(node));
                if session.pick_hover != hit {
                    session.pick_hover = hit;
                    tree.mark_dirty(surface, DirtyFlags::PAINT);
                }
                true
            }
            InputEvent::PointerCancel { .. } | InputEvent::PointerLeave { .. }
                if session.picking =>
            {
                if session.pick_hover.take().is_some() {
                    tree.mark_dirty(surface, DirtyFlags::PAINT);
                }
                false
            }
            InputEvent::PointerDown {
                id,
                button: PointerButton::Primary,
                point,
            } if session.picking => {
                let hit = tree
                    .inspect_hit_test(surface, point)
                    .filter(|&node| is_subject(tree, surface, node));
                session.select(tree, store, mounts, hit)?;
                if session.view != DevToolsView::Events {
                    session.set_view(tree, store, DevToolsView::Elements);
                }
                session.set_picking(tree, store, false)?;
                self.picked_pointers.push(PickedPointer {
                    surface: tree.surface_origin(surface),
                    store: store.id(),
                    device,
                    pointer: id,
                });
                true
            }
            InputEvent::WindowFocus(false) => {
                session.set_picking(tree, store, false)?;
                false
            }
            _ if session.picking
                && (matches!(event, InputEvent::Cancel { .. })
                    || matches!(event, InputEvent::KeyDown { stroke, repeat: false }
                    if stroke.key == KeyCode::Escape && !stroke.modifiers.shortcut())) =>
            {
                session.set_picking(tree, store, false)?;
                true
            }
            _ => false,
        };
        self.sync_style_captures(tree, store, mounts)?;
        Ok(consumed)
    }

    /// Captures controller state just before dispatching input to the inspected tree.
    pub fn capture_input(&self, tree: &UiTree, event: &InputEvent) -> Option<ControlInputSnapshot> {
        let session = self
            .session
            .as_ref()
            .filter(|session| session.tree == tree.id())?;
        Some(session.panel.controls.capture_input(tree, event))
    }

    /// Routes the panel's Base controls after the host dispatches the event once to Core.
    pub fn route_input(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        event: &InputEvent,
        snapshot: ControlInputSnapshot,
        response: &mut InputResponse,
    ) -> Result<(), DevToolsError> {
        let Some(session) = &mut self.session else {
            return Ok(());
        };
        session.check_owner(tree, store)?;
        session.panel.controls.route_host_input(
            tree,
            store,
            session.surface,
            event,
            snapshot,
            response,
        );
        session.sync_panel_view(tree, store);
        Ok(())
    }

    /// Routes an accessibility request to the panel's controls or authored activation handler.
    pub fn route_semantic(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        seat: SeatId,
        request: SemanticActionRequest,
    ) -> Result<bool, DevToolsError> {
        let Some(session) = &mut self.session else {
            return Ok(false);
        };
        session.check_owner(tree, store)?;
        if request.semantics_id() != tree.semantics_id(request.target())
            || !std::iter::successors(Some(request.target()), |&node| tree.parent(node))
                .any(|node| node == session.panel.mount.root())
        {
            return Ok(false);
        }
        let result = session.panel.controls.dispatch_semantic_detailed(
            tree,
            store,
            session.surface,
            seat,
            request,
        );
        let activated = request.action() == SemanticsActions::ACTIVATE
            && !result.consumed_activate
            && tree.activate_semantic(session.surface, request.target());
        session.sync_panel_view(tree, store);
        Ok(result.handled || result.consumed_activate || activated)
    }

    /// Returns the inspected subject node if there is a selection.
    pub fn selected(&self) -> Option<NodeId> {
        Some(self.session.as_ref()?.observed()?.selected?.node())
    }

    /// Borrows the projected hierarchy rows, including those outside the resident pool.
    pub fn elements(&self) -> &[ElementRow] {
        self.session
            .as_ref()
            .map_or(&[], |session| session.elements.rows())
    }

    /// Finds the mounted row root for a subject currently resident in the pool.
    pub fn element_row_root(&self, node: NodeId) -> Option<NodeId> {
        self.session.as_ref()?.rows.row_root(node)
    }

    /// Finds an authored handle in the current panel skin.
    pub fn panel_node(&self, handle: &str) -> Option<NodeId> {
        self.session.as_ref()?.panel.mount.named_node(handle)
    }

    /// Resolves a public state path in the mounted panel.
    pub fn panel_state_path(&self, name: &str) -> Option<PathId> {
        self.session.as_ref()?.panel.mount.state_path(None, name)
    }

    /// Finds an authored handle in the resident row for a subject node.
    pub fn element_row_node(&self, node: NodeId, handle: &str) -> Option<NodeId> {
        self.session.as_ref()?.rows.row_node(node, handle)
    }

    /// Counts resident virtual row slots, returning zero while closed.
    pub fn resident_element_slots(&self) -> usize {
        self.session
            .as_ref()
            .map_or(0, |session| session.rows.resident_slots())
    }

    /// Borrows the event recorder while the panel is open and outside picking mode.
    pub fn event_tap(&mut self) -> Option<&mut EventTap> {
        let session = self.session.as_mut()?;
        (!session.picking).then_some(&mut session.events)
    }

    /// Borrows retained events even when picking suspends recording.
    pub fn event_log(&self) -> Option<&EventTap> {
        Some(&self.session.as_ref()?.events)
    }

    /// Returns the inspected surface's routing history in dispatch order after [`Self::sync`].
    pub fn input_diagnostics<'a>(
        &'a self,
        tree: &'a UiTree,
    ) -> impl DoubleEndedIterator<Item = InputDiagnostic<'a>> {
        self.session
            .as_ref()
            .filter(|session| {
                session.input_view_visible()
                    && session.tree == tree.id()
                    && tree.is_available(session.panel.mount.root())
            })
            .into_iter()
            .flat_map(|session| session.input_trace.diagnostics(tree))
    }

    /// Reads layout blame for the currently picked node on the inspected surface.
    pub fn layout_blame(&self, tree: &UiTree) -> Option<LayoutBlame> {
        self.session.as_ref()?.layout_blame(tree)
    }

    /// Reports the picked node's settled container metrics and blame along its ancestry.
    pub fn container_diagnostics<'a>(
        &'a self,
        tree: &'a UiTree,
    ) -> impl Iterator<Item = LayoutBlame> + 'a {
        self.session
            .iter()
            .flat_map(|session| session.container_diagnostics(tree))
    }

    /// Reads the inspected surface's live wake demand and registered [`fret_core::WakeLease`]s.
    pub fn wake_diagnostics(&self, tree: &UiTree, monotonic_ns: u64) -> Option<WakeDiagnostics> {
        self.session.as_ref()?.wake_diagnostics(tree, monotonic_ns)
    }

    /// Inspects the current store graph around a path in both directions.
    pub fn reactive_edges(
        &self,
        store: &DataStore,
        path: PathId,
    ) -> Option<ReactiveEdgeDiagnostic> {
        self.session
            .as_ref()
            .filter(|session| session.store == store.id())?;
        ReactiveEdgeDiagnostic::inspect(store, path)
    }

    /// Traces the picked node's subscribed properties back to their source paths.
    pub fn node_dependencies(
        &self,
        tree: &UiTree,
        store: &DataStore,
        mounts: &[&MountedBundle],
    ) -> Option<NodeDependencyTrace> {
        self.session
            .as_ref()?
            .node_dependencies(tree, store, mounts.iter().copied())
    }

    /// Borrows the timing recorder while the panel is open and outside picking mode.
    pub fn perf_tap(&mut self) -> Option<&mut PerfHistory> {
        let session = self.session.as_mut()?;
        (!session.picking).then_some(&mut session.perf)
    }

    /// Borrows the open session's retained frame timings.
    pub fn perf_history(&self) -> Option<&PerfHistory> {
        Some(&self.session.as_ref()?.perf)
    }

    /// Counts observed frames in this session, independently of timing history capacity.
    pub fn frame_samples(&self) -> u64 {
        self.session
            .as_deref()
            .and_then(Session::observed)
            .map_or(0, |observed| observed.frames)
    }

    /// Returns structural work counts from the latest observed frame, if available.
    pub fn frame_counters(&self) -> Option<FrameCounters> {
        self.session.as_deref()?.observed()?.counters
    }

    /// Finds the most recent retained invalidation for the given subject node.
    pub fn last_invalidation(&self, node: NodeId) -> Option<Invalidation> {
        self.session.as_ref()?.last_invalidation(node)
    }

    /// Activates a pane after checking the owning tree and store.
    pub fn set_view(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        view: DevToolsView,
    ) -> Result<(), DevToolsError> {
        let session = self.session.as_mut().ok_or(DevToolsError::Closed)?;
        session.check_owner(tree, store)?;
        session.set_view(tree, store, view);
        Ok(())
    }

    /// Selects an element on the inspected surface or clears the selection with `None`.
    pub fn select(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounts: &mut [&mut MountedBundle],
        node: Option<NodeId>,
    ) -> Result<(), DevToolsError> {
        let session = self.session.as_mut().ok_or(DevToolsError::Closed)?;
        session.check_owner(tree, store)?;
        session.select(tree, store, mounts, node)?;
        self.sync_style_captures(tree, store, mounts)?;
        Ok(())
    }

    /// Cancels edits and restores authored local state for a mount on the inspected surface.
    /// Pass the surface's Base runtime. Flush the mount through the regular frame path
    /// to deliver the reset delta to attached controllers.
    pub fn hard_reset_state(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        controls: &mut BaseRuntime,
        mount: &mut MountedBundle,
    ) -> Result<(), DevToolsError> {
        let session = self.session.as_ref().ok_or(DevToolsError::Closed)?;
        session.check_owner(tree, store)?;
        if !session.is_subject_mount(tree, mount) {
            return Err(DevToolsError::ForeignElement);
        }
        Ok(controls.hard_reset_mount_state(tree, store, mount)?)
    }

    /// Forces visual predicates while preserving focus and input state.
    pub fn force_pseudo(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounts: &mut [&mut MountedBundle],
        states: PseudoState,
    ) -> Result<(), DevToolsError> {
        let session = self.session.as_mut().ok_or(DevToolsError::Closed)?;
        session.check_owner(tree, store)?;
        session.force_pseudo(tree, store, mounts, states & PREVIEW_BITS)
    }

    /// Updates overlay visibility for the open session.
    pub fn set_overlays(&mut self, toggles: OverlayToggles) {
        if let Some(session) = &mut self.session {
            session.overlays.set_toggles(toggles);
        }
    }

    /// Reports whether the host should collect batch boundaries for the current view.
    pub fn wants_batch_trace(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| !session.picking && session.overlays.toggles.batches)
    }

    /// Replaces the enabled batch overlay with the latest host trace outside picking mode.
    pub fn record_batches(&mut self, batches: impl IntoIterator<Item = BatchTrace>) {
        if let Some(session) = &mut self.session
            && !session.picking
        {
            session.overlays.set_batches(batches);
        }
    }

    /// Clears the published batch overlay when the presentation path changes.
    pub fn clear_batches(&mut self) {
        if let Some(session) = &mut self.session {
            session.overlays.set_batches(std::iter::empty());
        }
    }

    /// Builds logical overlay marks for the owning surface. While picking, returns live
    /// box-model marks for the hovered subject node if any.
    pub fn overlay_descriptors(&self, tree: &UiTree, store: &DataStore) -> Vec<OverlayDescriptor> {
        let Some(session) = self
            .session
            .as_deref()
            .filter(|session| session.check_owner(tree, store).is_ok())
        else {
            return Vec::new();
        };
        if session.picking {
            return session
                .pick_hover
                .filter(|owner| owner.is_live_in(tree))
                .map_or_else(Vec::new, |owner| {
                    session.overlays.hover_box_model(
                        tree,
                        store,
                        &session.panel,
                        session.surface,
                        owner.node(),
                    )
                });
        }
        session.overlays.descriptors(
            tree,
            store,
            &session.panel,
            session.surface,
            session.selected_subject(tree),
            |out| {
                if let Some(observed) = session.observed() {
                    for &(seq, event) in &observed.recent_invalidations {
                        if event.occupant.is_live_in(tree) {
                            out.push((event.node, seq, event.flags, event.cause));
                        }
                    }
                }
            },
        )
    }

    /// Paints the available series in the skin's plot area directly into `out` in logical coordinates,
    /// returning the number of plotted series.
    pub fn paint_perf_draw_list(
        &self,
        tree: &UiTree,
        store: &DataStore,
        out: &mut DrawList,
    ) -> usize {
        let Some(session) = self.session.as_deref().filter(|session| {
            !session.picking
                && session.view == DevToolsView::Perf
                && session.check_owner(tree, store).is_ok()
        }) else {
            return 0;
        };
        let Some(rect) = tree
            .visual_bounds(session.panel.parts.perf_plot)
            .filter(|&rect| valid_rect(rect))
        else {
            return 0;
        };
        let mut painter = session
            .perf_painter
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        painter.clear();
        let plotted = self.paint_perf(tree, store, &mut painter);
        if plotted > 0 && !painter.commands().is_empty() {
            out.push(DrawCmd::PushClip(ClipShape::rect(rect)));
            painter.emit_draw_list(out, 0.35);
            out.push(DrawCmd::PopClip);
        }
        plotted
    }

    /// Paints the available series in the skin's plot area. Colors follow the current skin theme.
    /// The caller emits the recorded commands in the panel surface's logical coordinates.
    pub fn paint_perf(&self, tree: &UiTree, store: &DataStore, painter: &mut Painter2D) -> usize {
        let Some(session) = self.session.as_deref().filter(|session| {
            !session.picking
                && session.view == DevToolsView::Perf
                && session.check_owner(tree, store).is_ok()
        }) else {
            return 0;
        };
        let Some(rect) = tree
            .visual_bounds(session.panel.parts.perf_plot)
            .filter(|&rect| valid_rect(rect))
        else {
            return 0;
        };
        let series = session.perf.cached_series();
        let height = rect.height / series.len().max(1) as f32;
        series
            .iter()
            .copied()
            .enumerate()
            .filter(|&(index, series)| {
                let tint = match series.device {
                    TimingDevice::Cpu => skin::CPU_COLOR,
                    TimingDevice::Gpu => skin::GPU_COLOR,
                };
                let Some(color) = session.panel.tint(tree, store, tint) else {
                    return false;
                };
                let band = Rect::new(rect.x, rect.y + index as f32 * height, rect.width, height);
                session.perf.paint_sparkline(
                    series,
                    band,
                    Stroke::new(1.0_f32.min(height), color),
                    painter,
                )
            })
            .count()
    }

    /// Projects the active view and updates its mounted skin. Call after subject mounts flush,
    /// and again after layout or scrolling when the element viewport's geometry changes.
    pub fn sync(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounts: &mut [&mut MountedBundle],
    ) -> Result<(), DevToolsError> {
        if self.session.is_none() {
            return self.release_pending_style_captures(tree, store, mounts);
        }
        {
            let session = self.session.as_mut().expect("session checked above");
            session.check_owner(tree, store)?;
            session.redact_store_draft(tree, store);
            if session.picking {
                let _ = session;
                self.sync_style_captures(tree, store, mounts)?;
                return Ok(());
            }
            if session.selected_occupant().is_some() && session.selected_subject(tree).is_none() {
                session.select(tree, store, mounts, None)?;
            }
            session.refresh_preview(tree, store, mounts)?;
            let needs_pre_flush = session.panel_dirty
                || tree.has_input_output()
                || (session.view == DevToolsView::Elements
                    && store.value_revision() != session.last_panel_flush_store_revision);
            if needs_pre_flush {
                session.flush_panel(tree, store)?;
                session.last_panel_flush_store_revision = store.value_revision();
                session.panel_dirty = false;
            }
            session.sync_panel_view(tree, store);
            tree.flush_observer_invalidations();
            if session.view == DevToolsView::Events {
                session.update_input_trace(tree);
                if let Some(subscription) = &session.events.routing_trace {
                    session
                        .input_trace
                        .collect(subscription, self.event_capacity);
                }
            }
            if session.view == DevToolsView::Elements {
                session.finish_elements_hierarchy(tree);
            }
        }
        self.sync_style_captures(tree, store, mounts)?;
        let session = self.session.as_mut().expect("session checked above");
        let revision = session.current_view_revision(tree, store, mounts);
        if session.last_view_revision == Some(revision) {
            return Ok(());
        }
        if session.view == DevToolsView::Perf {
            views::sync_perf(session, tree, store)?;
        } else {
            let model = match session.view {
                DevToolsView::Elements => session.project_elements(tree, store, mounts)?,
                DevToolsView::Style => session.project_style(tree, store, mounts),
                DevToolsView::Store => session.project_store(store, tree),
                DevToolsView::Events => views::events(session, tree, store, mounts),
                DevToolsView::Perf => unreachable!(),
            };
            let _ = store.set(session.panel.ports.model(session.view), model);
            session.flush_panel(tree, store)?;
        }
        tree.flush_observer_invalidations();
        session.last_panel_flush_store_revision = store.value_revision();
        session.panel_dirty = false;
        session.last_view_revision = Some(session.current_view_revision(tree, store, mounts));
        Ok(())
    }

    /// Stamps a pooled-row action when the host defers delivery across a `sync` call.
    pub fn guard_element_action(
        &self,
        tree: &UiTree,
        store: &DataStore,
        action: UiAction,
    ) -> Option<GuardedElementAction> {
        self.session
            .as_ref()?
            .rows
            .guard_action(tree, store, action)
    }

    /// Dispatches a deferred action only if its pooled row still represents the same element.
    pub fn handle_guarded_element_action(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounts: &mut [&mut MountedBundle],
        action: GuardedElementAction,
    ) -> Result<DevToolsAction, DevToolsError> {
        let action = self
            .session
            .as_ref()
            .and_then(|session| session.rows.validate_action(tree, action));
        match action {
            Some(action) => self.handle_action(tree, store, mounts, &action),
            None => Ok(DevToolsAction::Handled),
        }
    }

    /// Routes diagnostic triggers. Apply reset requests with the remaining actions queued
    /// so resetting a mount can retire its pending writes before application delivery.
    pub fn handle_action(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounts: &mut [&mut MountedBundle],
        action: &UiAction,
    ) -> Result<DevToolsAction, DevToolsError> {
        let (
            Some(session),
            UiAction::Trigger {
                source,
                action,
                surface,
                payload,
                command_context,
                ..
            },
        ) = (&mut self.session, action)
        else {
            return Ok(DevToolsAction::Forward);
        };
        session.check_owner(tree, store)?;
        let row = session.rows.target(tree, *source);
        if surface.tree() != session.tree
            || (!session.panel.mount.is_live_node(*source) && row.is_none())
        {
            return Ok(DevToolsAction::Forward);
        }
        if command_context
            .as_ref()
            .is_some_and(|context| !context.is_valid_in(tree))
        {
            return Ok(DevToolsAction::Handled);
        }
        let text = payload
            .as_ref()
            .and_then(UiValue::as_str)
            .unwrap_or_default();
        match store.action_interner().resolve(*action) {
            Some(actions::PICK) => {
                session.set_picking(tree, store, !session.picking)?;
                let _ = session;
                self.sync_style_captures(tree, store, mounts)?;
            }
            Some(actions::VIEW) => {
                if let Some(view) = DevToolsView::named(text) {
                    session.set_view(tree, store, view);
                    let _ = session;
                    self.sync_style_captures(tree, store, mounts)?;
                }
            }
            Some(actions::SELECT_ELEMENT) if session.view == DevToolsView::Elements => {
                if let Some(owner) = row.filter(|owner| owner.is_live_in(tree)) {
                    session.select(tree, store, mounts, Some(owner.node()))?;
                    let _ = session;
                    self.sync_style_captures(tree, store, mounts)?;
                }
            }
            Some(actions::TOGGLE_BRANCH) if session.view == DevToolsView::Elements => {
                if let Some(owner) = row.filter(|owner| owner.is_live_in(tree))
                    && let Some(sample) = &session.sample
                {
                    let mut observed = sample.lock().unwrap_or_else(PoisonError::into_inner);
                    session.elements.toggle(owner, &mut observed.collapsed);
                    observed.hierarchy_revision = observed.hierarchy_revision.wrapping_add(1);
                }
            }
            Some(actions::TOGGLE_PSEUDO) => {
                let mask = match text {
                    "hover" => PseudoState::HOVERED,
                    "focus-visible" => PseudoState::FOCUS_VISIBLE,
                    "active" => PseudoState::ACTIVE,
                    "disabled" => PseudoState::DISABLED,
                    _ => PseudoState::empty(),
                };
                if !mask.is_empty() && session.selected_subject(tree).is_some() {
                    let old = session.preview_mask(tree);
                    session.force_pseudo(tree, store, mounts, old ^ mask)?;
                }
            }
            Some(actions::TOGGLE_OVERLAY) => session.toggle_overlay(text),
            Some(actions::HARD_RESET_STATE) => {
                if *surface == tree.surface_origin(session.surface)
                    && let Some(mount) = session.selected_mount(tree, mounts)
                {
                    return Ok(DevToolsAction::HardResetState { mount });
                }
            }
            Some(actions::SELECT_PATH) if session.view == DevToolsView::Store => {
                if !session.picking
                    && let Some(path) = views::payload_path(payload.as_ref())
                {
                    session.select_path(tree, store, path);
                }
            }
            Some(actions::STORE_PAGE) if session.view == DevToolsView::Store => {
                session.store_view.page(text)
            }
            Some(actions::APPLY_DRAFT) if session.view == DevToolsView::Store => {
                if !session.picking {
                    session.apply_draft(store, payload.as_ref());
                }
            }
            Some(actions::PAUSE_EVENTS) => {
                session.events.set_paused(!session.events.is_paused());
                session.update_input_trace(tree);
            }
            Some(actions::FILTER_EVENTS) => {
                if let Some(filter) = EventFilter::named(text) {
                    session.event_filter = filter;
                }
            }
            Some(actions::CLOSE) => {
                self.close(tree, store, mounts)?;
                return Ok(DevToolsAction::Closed);
            }
            _ => return Ok(DevToolsAction::Forward),
        }
        Ok(DevToolsAction::Handled)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewRevision {
    Elements {
        selected: Option<OccupantId>,
        pending_reveal: Option<OccupantId>,
        can_reset_state: bool,
        preview_mask: PseudoState,
        overlays: OverlayToggles,
        hierarchy_revision: u64,
        source_revision: u64,
        invalidation_seq: u64,
        query_revision: Option<u64>,
        viewport_extent: u32,
        scroll_offset: [u32; 2],
        accessibility_visible: bool,
    },
    Style {
        selected: Option<OccupantId>,
        preview_mask: PseudoState,
        store_revision: u64,
        invalidation_seq: u64,
        source_revision: u64,
    },
    Store {
        store_revision: u64,
        selected_path: Option<PathId>,
        selected_subject: Option<OccupantId>,
        invalidation_seq: u64,
        query_revision: Option<u64>,
        draft_revision: Option<u64>,
        page: usize,
        issue_revision: u64,
    },
    Events {
        event_sequence: u64,
        event_paused: bool,
        event_filter: EventFilter,
        input_trace_sequence: u64,
        selected: Option<OccupantId>,
        layout_revision: u64,
        store_revision: u64,
        invalidation_seq: u64,
        source_revision: u64,
        monotonic_ns: u64,
        wake_demand: WakeDemand,
        wake_leases_hash: u64,
    },
    Perf {
        perf_revision: u64,
        stats_revision: u64,
        store_revision: u64,
    },
}

struct ContainersCache {
    key: (Option<OccupantId>, u64, u64),
    layout_blame: UiValue,
    container_diagnostics: UiValue,
}

struct DependenciesCache {
    key: (Option<OccupantId>, u64, u64, u64),
    value: UiValue,
}

struct Session {
    tree: TreeId,
    store: StoreId,
    surface: NodeId,
    panel_parent: NodeId,
    observer: Arc<Observer>,
    sample: Option<Arc<Mutex<Observed>>>,
    _slot: ObserverSlot,
    panel: Panel,
    rows: ElementRows,
    skin: DevToolsSkin,
    elements: Elements,
    overlays: Overlays,
    events: EventTap,
    input_trace: InputTrace,
    event_filter: EventFilter,
    perf: PerfHistory,
    perf_painter: Mutex<Painter2D>,
    renderer_hud: views::RendererHud,
    store_view: StoreView,
    view: DevToolsView,
    picking: bool,
    pick_hover: Option<OccupantId>,
    pending_reveal: Option<OccupantId>,
    last_view_revision: Option<ViewRevision>,
    last_panel_flush_store_revision: u64,
    panel_dirty: bool,
    containers_cache: Option<ContainersCache>,
    dependencies_cache: Option<DependenciesCache>,
}

#[derive(Clone, Copy)]
struct Preview {
    owner: OccupantId,
    mount: NodeId,
    mask: PseudoState,
}

impl Session {
    fn wants_style_capture(&self) -> bool {
        !self.picking && matches!(self.view, DevToolsView::Style | DevToolsView::Events)
    }

    fn input_view_visible(&self) -> bool {
        self.view == DevToolsView::Events && !self.picking
    }

    fn update_input_trace(&mut self, tree: &mut UiTree) {
        let enabled = self.input_view_visible() && !self.events.is_paused();
        if !enabled {
            self.events.routing_trace = None;
        } else if self.events.routing_trace.is_none() {
            self.events.routing_trace =
                Some(tree.subscribe_routing_trace(self.surface, self.panel.mount.root()));
        }
    }

    fn layout_blame(&self, tree: &UiTree) -> Option<LayoutBlame> {
        LayoutBlame::inspect(tree, self.selected_subject(tree)?)
    }

    fn selected_subject(&self, tree: &UiTree) -> Option<NodeId> {
        self.selected_occupant()
            .filter(|owner| owner.is_live_in(tree) && is_subject(tree, self.surface, owner.node()))
            .map(|owner| owner.node())
    }

    fn selected_occupant(&self) -> Option<OccupantId> {
        self.observed()?.selected
    }

    fn container_diagnostics<'a>(
        &'a self,
        tree: &'a UiTree,
    ) -> impl Iterator<Item = LayoutBlame> + 'a {
        self.selected_subject(tree)
            .into_iter()
            .flat_map(|node| LayoutBlame::inspect_containers(tree, node))
    }

    fn wake_diagnostics(&self, tree: &UiTree, monotonic_ns: u64) -> Option<WakeDiagnostics> {
        (self.tree == tree.id())
            .then(|| WakeDiagnostics::inspect(tree, self.surface, monotonic_ns))
            .flatten()
    }

    fn node_dependencies<'a>(
        &self,
        tree: &UiTree,
        store: &DataStore,
        mounts: impl Iterator<Item = &'a MountedBundle>,
    ) -> Option<NodeDependencyTrace> {
        self.check_owner(tree, store).ok()?;
        let node = self.selected_subject(tree)?;
        let mount = mounts
            .filter(|mount| self.is_subject_mount(tree, mount))
            .find(|mount| mount.is_live_node(node));
        NodeDependencyTrace::inspect(tree, store, node, mount)
    }

    fn observed(&self) -> Option<MutexGuard<'_, Observed>> {
        Some(
            self.sample
                .as_ref()?
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    fn check_owner(&self, tree: &UiTree, store: &DataStore) -> Result<(), DevToolsError> {
        if self.tree == tree.id() && self.store == store.id() {
            Ok(())
        } else {
            Err(DevToolsError::ForeignOwner)
        }
    }

    fn is_subject_mount(&self, tree: &UiTree, mount: &MountedBundle) -> bool {
        mount.tree_id() == self.tree && is_subject(tree, self.surface, mount.root())
    }

    fn selected_mount(&self, tree: &UiTree, mounts: &[&mut MountedBundle]) -> Option<NodeId> {
        let node = self.selected_subject(tree)?;
        mounts.iter().find_map(|mount| {
            ((mount.root() == node || mount.is_live_node(node))
                && self.is_subject_mount(tree, mount))
            .then_some(mount.root())
        })
    }

    fn select(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounts: &mut [&mut MountedBundle],
        node: Option<NodeId>,
    ) -> Result<(), DevToolsError> {
        if node.is_some_and(|id| !is_subject(tree, self.surface, id)) {
            return Err(DevToolsError::ForeignElement);
        }
        let occupant = node.and_then(|node| tree.occupant_id(node));
        let previous = self.selected_occupant();
        if let Some(target) = node {
            let mut expanded_any = false;
            if let Some(mut observed) = self.observed() {
                let mut cursor = (target != self.surface)
                    .then(|| tree.layer_surface(target).or_else(|| tree.parent(target)))
                    .flatten();
                while let Some(ancestor) = cursor {
                    if let Some(ancestor_occupant) = tree.occupant_id(ancestor)
                        && observed.collapsed.remove(&ancestor_occupant)
                    {
                        expanded_any = true;
                    }
                    if ancestor == self.surface {
                        break;
                    }
                    cursor = tree
                        .layer_surface(ancestor)
                        .or_else(|| tree.parent(ancestor));
                }
                if expanded_any {
                    observed.hierarchy_revision = observed.hierarchy_revision.wrapping_add(1);
                }
            }
            if expanded_any {
                self.last_view_revision = None;
            }
            self.pending_reveal = occupant;
        } else {
            self.pending_reveal = None;
        }
        if previous != occupant {
            self.clear_preview(tree, store, mounts)?;
            if !self.picking {
                self.elements.select(previous, occupant);
            }
            if let Some(mut observed) = self.observed() {
                observed.selected = occupant;
            }
        }
        Ok(())
    }

    pub(crate) fn flush_panel(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), DevToolsError> {
        let sample = self.sample.as_ref();
        self.panel.flush(tree, store, |occupant| {
            if let Some(sample) = sample {
                sample
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .register_panel_occupant(occupant);
            }
        })
    }

    pub(crate) fn cached_containers(&mut self, tree: &UiTree) -> (UiValue, UiValue) {
        let selected = self
            .selected_subject(tree)
            .and_then(|node| tree.occupant_id(node));
        let invalidation_seq = self
            .observed()
            .map_or(0, |observed| observed.invalidation_seq);
        let key = (selected, tree.settled_layout_revision(), invalidation_seq);
        if let Some(cache) = &self.containers_cache
            && cache.key == key
        {
            return (
                cache.layout_blame.clone(),
                cache.container_diagnostics.clone(),
            );
        }
        let containers: Vec<_> = self
            .container_diagnostics(tree)
            .map(LayoutBlame::model)
            .collect();
        let layout_blame = containers.first().cloned().unwrap_or(UiValue::Null);
        let container_diagnostics = UiValue::List(containers.into());
        self.containers_cache = Some(ContainersCache {
            key,
            layout_blame: layout_blame.clone(),
            container_diagnostics: container_diagnostics.clone(),
        });
        (layout_blame, container_diagnostics)
    }

    pub(crate) fn cached_node_dependencies(
        &mut self,
        tree: &UiTree,
        store: &DataStore,
        mounts: &[&mut MountedBundle],
    ) -> UiValue {
        let selected = self
            .selected_subject(tree)
            .and_then(|node| tree.occupant_id(node));
        let invalidation_seq = self
            .observed()
            .map_or(0, |observed| observed.invalidation_seq);
        let key = (
            selected,
            store.value_revision(),
            invalidation_seq,
            tree.node_source_revision(),
        );
        if let Some(cache) = &self.dependencies_cache
            && cache.key == key
        {
            return cache.value.clone();
        }
        let value = self
            .node_dependencies(tree, store, mounts.iter().map(|mount| &**mount))
            .as_ref()
            .map_or(UiValue::Null, NodeDependencyTrace::model);
        self.dependencies_cache = Some(DependenciesCache {
            key,
            value: value.clone(),
        });
        value
    }

    fn current_view_revision(
        &self,
        tree: &UiTree,
        store: &DataStore,
        mounts: &[&mut MountedBundle],
    ) -> ViewRevision {
        let (hierarchy_revision, invalidation_seq, stats_revision) =
            self.observed().map_or((0, 0, 0), |observed| {
                (
                    observed.hierarchy_revision,
                    observed.invalidation_seq,
                    observed.stats_revision,
                )
            });
        let selected = self
            .selected_subject(tree)
            .and_then(|node| tree.occupant_id(node));
        match self.view {
            DevToolsView::Elements => {
                let [sx, sy] = tree.scroll_offset(self.rows.viewport());
                let accessibility_visible =
                    self.panel.accessibility_details.is_some_and(|details| {
                        successors(Some(details), |&node| tree.parent(node))
                            .all(|node| tree.eligibility(node).is_painted())
                    });
                ViewRevision::Elements {
                    selected,
                    pending_reveal: self.pending_reveal,
                    can_reset_state: self.selected_mount(tree, mounts).is_some(),
                    preview_mask: self.preview_mask(tree),
                    overlays: self.overlays.toggles,
                    hierarchy_revision,
                    source_revision: tree.node_source_revision(),
                    invalidation_seq,
                    query_revision: store.revision(self.panel.ports.element_query),
                    viewport_extent: self.rows.viewport_extent(tree).to_bits(),
                    scroll_offset: [sx.to_bits(), sy.to_bits()],
                    accessibility_visible,
                }
            }
            DevToolsView::Style => ViewRevision::Style {
                selected,
                preview_mask: self.preview_mask(tree),
                store_revision: store.value_revision(),
                invalidation_seq,
                source_revision: tree.node_source_revision(),
            },
            DevToolsView::Store => ViewRevision::Store {
                store_revision: store.value_revision(),
                selected_path: self.store_view.selected,
                selected_subject: selected,
                invalidation_seq,
                query_revision: store.revision(self.panel.ports.store_query),
                draft_revision: store.revision(self.panel.ports.store_draft),
                page: self.store_view.page,
                issue_revision: self.store_view.issue_revision,
            },
            DevToolsView::Events => {
                let monotonic_ns = tree.frame_monotonic_ns();
                let wake_demand = tree
                    .surface_wake_demand(self.surface, monotonic_ns)
                    .demand();
                let mut hasher = DefaultHasher::new();
                for lease in tree.wake_leases(self.surface) {
                    lease.id().hash(&mut hasher);
                    match lease.lease().demand() {
                        WakeDemand::Parked => 0u8.hash(&mut hasher),
                        WakeDemand::ContinuousFrame => 1u8.hash(&mut hasher),
                        WakeDemand::OneShotDeadline { deadline_ns } => {
                            2u8.hash(&mut hasher);
                            deadline_ns.hash(&mut hasher);
                        }
                    }
                }
                ViewRevision::Events {
                    event_sequence: self.events.sequence(),
                    event_paused: self.events.is_paused(),
                    event_filter: self.event_filter,
                    input_trace_sequence: self.input_trace.sequence(),
                    selected,
                    layout_revision: tree.settled_layout_revision(),
                    store_revision: store.value_revision(),
                    invalidation_seq,
                    source_revision: tree.node_source_revision(),
                    monotonic_ns,
                    wake_demand,
                    wake_leases_hash: hasher.finish(),
                }
            }
            DevToolsView::Perf => ViewRevision::Perf {
                perf_revision: self.perf.revision(),
                stats_revision,
                store_revision: store.value_revision(),
            },
        }
    }

    fn set_picking(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        picking: bool,
    ) -> Result<(), DevToolsError> {
        if self.picking == picking {
            return Ok(());
        }
        self.redact_store_draft(tree, store);
        if picking {
            self.pause_store_draft(tree, store);
        } else {
            self.resume_store_draft(store);
        }
        self.picking = picking;
        self.pick_hover = None;
        self.last_view_revision = None;
        self.panel_dirty = true;
        self.containers_cache = None;
        self.dependencies_cache = None;
        self.update_input_trace(tree);
        if let Some(mut observed) = self.observed() {
            observed.paused = picking;
            if picking {
                observed.finish_hierarchy_changes(|_| false, |_| false);
                observed.clear_invalidations();
            } else {
                observed.hierarchy_revision = observed.hierarchy_revision.wrapping_add(1);
            }
        }
        tree.set_control_hidden(self.panel.mount.root(), picking);
        if picking {
            let _ = store.set(self.panel.ports.model(self.view), UiValue::Null);
            self.overlays.set_batches(std::iter::empty());
            self.flush_panel(tree, store)?;
        }
        Ok(())
    }

    fn sync_panel_view(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        if let Some(view) = store
            .get(self.panel.ports.view)
            .and_then(UiValue::as_str)
            .and_then(DevToolsView::named)
        {
            self.set_view(tree, store, view);
        }
    }

    fn set_view(&mut self, tree: &mut UiTree, store: &mut DataStore, view: DevToolsView) {
        if self.view != view {
            self.view = view;
            self.last_view_revision = None;
            self.panel_dirty = true;
            self.update_input_trace(tree);
            if view != DevToolsView::Events {
                self.input_trace = InputTrace::default();
                self.containers_cache = None;
                self.dependencies_cache = None;
            }
            self.panel.set_view(tree, store, view);
        }
    }

    fn toggle_overlay(&mut self, name: &str) {
        let mut toggles = self.overlays.toggles;
        match name {
            "box-model" => toggles.box_model = !toggles.box_model,
            "clips" => toggles.clips = !toggles.clips,
            "dirty" => toggles.dirty = !toggles.dirty,
            "batches" => toggles.batches = !toggles.batches,
            _ => return,
        }
        self.overlays.set_toggles(toggles);
    }

    fn force_pseudo(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounts: &mut [&mut MountedBundle],
        mask: PseudoState,
    ) -> Result<(), DevToolsError> {
        if mask.is_empty() {
            return self.clear_preview(tree, store, mounts);
        }
        let owner = self
            .selected_subject(tree)
            .and_then(|id| tree.occupant_id(id))
            .ok_or(DevToolsError::ForeignElement)?;
        let node = owner.node();
        let mount = mounts
            .iter_mut()
            .find(|mount| mount.tree_id() == self.tree && mount.is_live_node(node))
            .ok_or(DevToolsError::MissingSubjectMount)?;
        if !mount.force_pseudo(tree, store, node, Some(mask))? {
            return Err(DevToolsError::MissingSubjectMount);
        }
        if let Some(mut observed) = self.observed() {
            observed.preview = Some(Preview {
                owner,
                mount: mount.root(),
                mask,
            });
        }
        Ok(())
    }

    fn preview(&self) -> Option<Preview> {
        self.observed()?.preview
    }

    fn preview_mask(&self, tree: &UiTree) -> PseudoState {
        self.preview()
            .filter(|preview| preview.owner.is_live_in(tree))
            .map_or(PseudoState::empty(), |preview| preview.mask)
    }

    fn refresh_preview(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounts: &mut [&mut MountedBundle],
    ) -> Result<(), DevToolsError> {
        if self
            .preview()
            .is_some_and(|preview| !preview.owner.is_live_in(tree))
        {
            self.clear_preview(tree, store, mounts)?;
        }
        Ok(())
    }

    fn clear_preview(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounts: &mut [&mut MountedBundle],
    ) -> Result<(), DevToolsError> {
        if let Some(preview) = self.preview()
            && preview.owner.is_live_in(tree)
        {
            let mount = mounts
                .iter_mut()
                .find(|mount| mount.tree_id() == self.tree && mount.root() == preview.mount)
                .ok_or(DevToolsError::MissingSubjectMount)?;
            if !mount.force_pseudo(tree, store, preview.owner.node(), None)? {
                return Err(DevToolsError::MissingSubjectMount);
            }
        }
        if let Some(mut observed) = self.observed() {
            observed.preview = None;
        }
        Ok(())
    }

    fn last_invalidation(&self, node: NodeId) -> Option<Invalidation> {
        self.observed()?.last_invalidation(node)
    }

    fn live_invalidation(&self, tree: &UiTree, node: NodeId) -> Option<Invalidation> {
        self.last_invalidation(node)
            .filter(|event| event.occupant.is_live_in(tree))
    }

    fn finish_elements_hierarchy(&mut self, tree: &UiTree) {
        if let Some(sample) = &self.sample {
            let mut observed = sample.lock().unwrap_or_else(PoisonError::into_inner);
            observed.finish_hierarchy_changes(
                |node| is_subject(tree, self.surface, node),
                |collapsed| {
                    !self
                        .elements
                        .hierarchy_matches(tree, self.surface, collapsed)
                },
            );
        }
    }

    fn project_elements(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounts: &[&mut MountedBundle],
    ) -> Result<UiValue, DevToolsError> {
        let query = store
            .public_value(self.panel.ports.element_query)
            .and_then(UiValue::as_str)
            .unwrap_or_default();
        let reset_scroll = if let Some(sample) = &self.sample {
            let observed = sample.lock().unwrap_or_else(PoisonError::into_inner);
            let selected = observed.selected.filter(|owner| owner.is_live_in(tree));
            self.elements.sync(
                tree,
                self.surface,
                selected,
                observed.hierarchy_revision,
                query,
                &observed.collapsed,
            )
        } else {
            false
        };
        let reveal_index = if reset_scroll {
            self.pending_reveal = None;
            None
        } else if let Some(reveal) = self.pending_reveal {
            if reveal.is_live_in(tree) {
                let found = self
                    .elements
                    .rows()
                    .iter()
                    .position(|row| row.occupant == reveal);
                if found.is_none() {
                    self.pending_reveal = None;
                }
                found
            } else {
                self.pending_reveal = None;
                None
            }
        } else {
            None
        };
        let sample = self.sample.as_ref();
        let revealed = self.rows.sync(
            tree,
            store,
            self.elements.rows(),
            reset_scroll,
            reveal_index,
            |occupant| {
                if let Some(sample) = sample {
                    sample
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .register_panel_occupant(occupant);
                }
            },
        )?;
        if revealed {
            self.pending_reveal = None;
        }
        Ok(views::elements(
            self,
            tree,
            self.selected_mount(tree, mounts).is_some(),
        ))
    }
}

fn mount_skin(
    tree: &mut UiTree,
    store: &mut DataStore,
    parent: NodeId,
    skin: &DevToolsSkin,
) -> Result<(Panel, ElementRows), DevToolsError> {
    let mut panel = Panel::mount(tree, store, parent, skin)?;
    match ElementRows::mount(tree, store, &panel, skin) {
        Ok(rows) => Ok((panel, rows)),
        Err(error) => {
            panel.unmount(tree, store);
            Err(error)
        }
    }
}

fn valid_rect(rect: Rect) -> bool {
    rect.width > 0.0
        && rect.height > 0.0
        && [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height]
            .into_iter()
            .all(f32::is_finite)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::{
        KeyStroke, NavDirection, NodeKind,
        input::PointerPhase,
        layout::{LayoutPass, ViewportMetrics},
        semantics::{SemanticsActions, SemanticsFlags, SemanticsNode, SemanticsNumeric},
    };
    use fret_data::blueprint::parse_blueprint_with_tags;

    const ACCESSIBLE_PANEL: &str = r#"@fret(1)
action pick() = "fret.devtools.pick"

struct Numeric {
    value: Number
}

struct Accessibility {
    role: String;
    numeric: Numeric? = null
}

struct Elements {
    accessibility: Accessibility? = null
}

struct Inactive {}

export component Panel() {
    state view: String = "elements"
    state elements: Elements? = null
    state element_query: String = ""
    state style: Inactive? = null
    state store_model: Inactive? = null
    state store_query: String = ""
    state store_draft: String = ""
    state events: Inactive? = null
    state perf: Inactive? = null

    devtools_panel(w: 240dp, h: 240dp, cpu_color: #eabe65, gpu_color: #83d697) {
        col(w: 1fr, h: 1fr) {
            col as part elements {
                button &pick(w: 60dp, h: 20dp, a11y_label: "Pick") {
                    on click => emit pick()
                    text("Pick")
                }
                scroll_view &rows(key: "rows", w: 180dp, h: 64dp, axis: .y) {
                    host_slot(key: "element_rows", w: .fill, h: .fit) as part element_rows
                }
                col &details(h: 20dp) as part accessibility_details {
                    text(elements?.accessibility?.role ?? "")
                }
            }
            frame as part style
            frame as part store
            frame as part events
            col as part perf {
                frame(w: 180dp, h: 60dp) as part perf_plot
            }
        }
    }
}

export component Row() {
    state label: String = ""
    state depth: Int = 0
    state branch: Bool = false
    state expanded: Bool = false
    state selected: Bool = false
    devtools_element(h: 20dp) {
        text(label) as part item
    }
}
"#;

    #[test]
    fn tabs_switch_the_live_session_for_keyboard_pointer_and_semantic_activation() {
        let source = ACCESSIBLE_PANEL.replace(
            "col as part elements {",
            r#"tabs(w: 1fr, h: 26dp, value <=> view) {
                row(w: 1fr, h: 26dp) @wire(headless::Tabs::Strip) as part strip {
                    frame &elements_tab(w: 40dp, h: 26dp, item_key: "elements") @wire(headless::Tabs::Tab) as part tab
                    frame &style_tab(w: 40dp, h: 26dp, item_key: "style") @wire(headless::Tabs::Tab) as part tab
                    frame &store_tab(w: 40dp, h: 26dp, item_key: "store") @wire(headless::Tabs::Tab) as part tab
                    frame &events_tab(w: 40dp, h: 26dp, item_key: "events") @wire(headless::Tabs::Tab) as part tab
                    frame &perf_tab(w: 40dp, h: 26dp, item_key: "perf") @wire(headless::Tabs::Tab) as part tab
                }
            }
            col as part elements {"#,
        );
        let module = parse_blueprint_with_tags(
            &source,
            &[DevToolsParts::TAGS, fret_base::CONTROL_TAGS].concat(),
        )
        .unwrap()
        .compile(&[DevToolsParts::TAGS, fret_base::CONTROL_TAGS].concat())
        .unwrap();
        let skin = DevToolsSkin::new(module, "Panel", "Row", 20.0, 4);
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let surface = tree.spawn(NodeKind::Box, Default::default());
        let mut tools = DevTools::default();
        tools
            .open(&mut tree, &mut store, surface, surface, &skin)
            .unwrap();
        let tabs = DevToolsView::ALL
            .map(|view| tools.panel_node(&format!("{}_tab", view.name())).unwrap());
        let tab = |view| {
            tabs[DevToolsView::ALL
                .iter()
                .position(|&item| item == view)
                .unwrap()]
        };
        for frame in 1..=2 {
            tools.perf_tap().unwrap().record(FrameTiming {
                frame,
                stages: [(
                    TimingStage::Layout,
                    StageTiming {
                        cpu: Some(std::time::Duration::from_millis(frame)),
                        gpu: None,
                    },
                )]
                .into(),
            });
        }

        let dispatch = |tools: &mut DevTools, tree: &mut UiTree, store: &mut DataStore, event| {
            let snapshot = tools.capture_input(tree, &event).unwrap();
            let mut response = tree.dispatch(surface, event.clone(), Default::default());
            tools
                .route_input(tree, store, &event, snapshot, &mut response)
                .unwrap();
        };
        let assert_view = |tools: &mut DevTools,
                           tree: &mut UiTree,
                           store: &mut DataStore,
                           expected: DevToolsView| {
            for action in store.publish_frame(tree, []).unwrap().into_actions() {
                assert_eq!(
                    tools.handle_action(tree, store, &mut [], &action).unwrap(),
                    DevToolsAction::Handled
                );
            }
            tools.sync(tree, store, &mut []).unwrap();
            tree.layout(LayoutPass::new(ViewportMetrics::new([640.0, 360.0])));

            assert_eq!(tools.view(), Some(expected));
            let session = tools.session.as_ref().unwrap();
            assert_eq!(
                store
                    .get(session.panel.ports.view)
                    .and_then(UiValue::as_str),
                Some(expected.name())
            );
            for view in DevToolsView::ALL {
                let active = view == expected;
                assert_eq!(
                    tree.semantic_flags(tab(view))
                        .contains(SemanticsFlags::SELECTED),
                    active
                );
                assert_eq!(tree.is_available(session.panel.parts.pane(view)), active);
                let model = store.get(session.panel.ports.model(view)).unwrap();
                if active {
                    assert!(model.as_object().is_some(), "{view:?}: {model:?}");
                } else {
                    assert_eq!(model, &UiValue::Null);
                }
            }
            assert_eq!(
                session.events.routing_trace.is_some(),
                expected == DevToolsView::Events
            );
            let mut painter = Painter2D::new();
            assert_eq!(
                tools.paint_perf(tree, store, &mut painter),
                usize::from(expected == DevToolsView::Perf)
            );
        };

        assert_view(&mut tools, &mut tree, &mut store, DevToolsView::Elements);
        let elements = tab(DevToolsView::Elements);
        assert!(tree.set_focus_in(surface, elements));
        for (key, expected) in [
            (KeyCode::Arrow(NavDirection::Right), DevToolsView::Style),
            (KeyCode::Arrow(NavDirection::Right), DevToolsView::Store),
            (KeyCode::Arrow(NavDirection::Right), DevToolsView::Events),
            (KeyCode::End, DevToolsView::Perf),
        ] {
            dispatch(
                &mut tools,
                &mut tree,
                &mut store,
                InputEvent::KeyDown {
                    stroke: KeyStroke::logical(key, Default::default()),
                    repeat: false,
                },
            );
            assert_eq!(tree.focused(), Some(tab(expected)));
            assert_view(&mut tools, &mut tree, &mut store, expected);
        }

        let events = tab(DevToolsView::Events);
        let bounds = tree.visual_bounds(events).unwrap();
        let point = [
            bounds.x + bounds.width / 2.0,
            bounds.y + bounds.height / 2.0,
        ];
        for phase in [
            PointerPhase::Down(PointerButton::Primary),
            PointerPhase::Up(PointerButton::Primary),
        ] {
            dispatch(
                &mut tools,
                &mut tree,
                &mut store,
                phase.at(PointerId::Mouse, point),
            );
        }
        assert_view(&mut tools, &mut tree, &mut store, DevToolsView::Events);

        let perf = tab(DevToolsView::Perf);
        assert!(tree.semantic_action_allowed(surface, perf, SemanticsActions::ACTIVATE));
        let request = SemanticActionRequest::from_parts(
            perf,
            SemanticsActions::ACTIVATE,
            tree.semantics_id(perf),
            None,
        );
        assert!(
            tools
                .route_semantic(&mut tree, &mut store, SeatId::PRIMARY, request)
                .unwrap()
        );
        assert_view(&mut tools, &mut tree, &mut store, DevToolsView::Perf);
    }

    #[test]
    fn numeric_details_churn_does_not_invalidate_the_inspected_hierarchy() {
        let source = ACCESSIBLE_PANEL.replace(
            r#"text(elements?.accessibility?.role ?? "")"#,
            r#"if elements?.accessibility?.numeric != null { frame &numeric }"#,
        );
        let module = parse_blueprint_with_tags(&source, DevToolsParts::TAGS)
            .unwrap()
            .compile(DevToolsParts::TAGS)
            .unwrap();
        let skin = DevToolsSkin::new(module, "Panel", "Row", 20.0, 4);
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let surface = tree.spawn(NodeKind::Box, Default::default());
        let plain = tree
            .spawn_child(surface, NodeKind::Box, Default::default())
            .unwrap();
        let slider = tree
            .spawn_child(surface, NodeKind::Box, Default::default())
            .unwrap();
        tree.node_mut(slider)
            .unwrap()
            .set_semantics(Some(SemanticsNode::default().with(|semantics| {
                semantics.numeric = Some(SemanticsNumeric::new(1.0, 0.0, 2.0, 1.0));
            })))
            .unwrap();
        let mut tools = DevTools::default();
        tools
            .open(&mut tree, &mut store, surface, surface, &skin)
            .unwrap();
        let revision = |tools: &DevTools| {
            tools
                .session
                .as_ref()
                .unwrap()
                .observed()
                .unwrap()
                .hierarchy_revision
        };
        tools.sync(&mut tree, &mut store, &mut []).unwrap();
        let baseline = revision(&tools);
        for (selected, numeric) in [(slider, true), (plain, false)] {
            tools
                .select(&mut tree, &mut store, &mut [], Some(selected))
                .unwrap();
            tools.sync(&mut tree, &mut store, &mut []).unwrap();
            assert_eq!(
                tools
                    .panel_node("numeric")
                    .is_some_and(|node| tree.is_available(node)),
                numeric
            );
            tools.sync(&mut tree, &mut store, &mut []).unwrap();
            assert_eq!(revision(&tools), baseline);
        }
        tree.spawn_child(surface, NodeKind::Box, Default::default())
            .unwrap();
        tools.sync(&mut tree, &mut store, &mut []).unwrap();
        assert_ne!(revision(&tools), baseline);
    }

    #[test]
    fn hierarchy_overflow_checks_only_the_inspected_surface_when_returning_to_elements() {
        let module = parse_blueprint_with_tags(ACCESSIBLE_PANEL, DevToolsParts::TAGS)
            .unwrap()
            .compile(DevToolsParts::TAGS)
            .unwrap();
        let skin = DevToolsSkin::new(module, "Panel", "Row", 20.0, 4);
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let surface = tree.spawn(NodeKind::Box, Default::default());
        let other = tree.spawn(NodeKind::Box, Default::default());
        let mut tools = DevTools::default();
        tools
            .open(&mut tree, &mut store, surface, surface, &skin)
            .unwrap();
        let revision = |tools: &DevTools| {
            tools
                .session
                .as_ref()
                .unwrap()
                .observed()
                .unwrap()
                .hierarchy_revision
        };
        tools.sync(&mut tree, &mut store, &mut []).unwrap();
        let baseline = revision(&tools);
        let mut subject = None;

        for change_subject in [false, true] {
            tools
                .set_view(&mut tree, &mut store, DevToolsView::Perf)
                .unwrap();
            for _ in 0..256 {
                tree.spawn_child(other, NodeKind::Box, Default::default())
                    .unwrap();
            }
            tools.sync(&mut tree, &mut store, &mut []).unwrap();
            if change_subject {
                // This event arrives after the bounded candidate list has overflowed.
                subject = Some(
                    tree.spawn_child(surface, NodeKind::Box, Default::default())
                        .unwrap(),
                );
            }
            tools
                .set_view(&mut tree, &mut store, DevToolsView::Elements)
                .unwrap();
            tools.sync(&mut tree, &mut store, &mut []).unwrap();
            assert_eq!(revision(&tools), baseline + u64::from(change_subject));
            let rows = tools.session.as_ref().unwrap().elements.rows();
            assert!(
                rows.iter()
                    .map(|row| row.node)
                    .eq([surface].into_iter().chain(subject))
            );
        }
    }
}
