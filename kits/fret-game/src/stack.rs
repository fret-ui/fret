//! Input intent for a HUD branch and contextual prompts for its actions.

use bitflags::bitflags;
use fret_core::behaviors::{ControllerGlyphFamily, DismissAttempt, DismissReason};
use fret_core::input::ContextTag;
use fret_core::{
    ActionId, ActiveInputDevice, BackDisposition, DispatchOptions, InputEvent, InputResponse,
    InputRoutePolicy as CoreRoutePolicy, InputRoutingVerdict, NodeId, OccupantId, PointerFilter,
    ScopeId, ScopeKind, SeatId, SeatStamp, UiTree,
};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use smol_str::SmolStr;
use thiserror::Error;

mod actions;
pub use actions::{
    ActionDispatchOutcome, ActionPrompt, ActionPropagation, ActionTrigger, LayerActionBinding,
    LayerActionPolicy,
};

fn modal_cancel_button(button: &fret_core::KeyCode) -> bool {
    matches!(
        button,
        fret_core::KeyCode::GamepadEast | fret_core::KeyCode::GamepadStart
    )
}

/// Normalize raw resume buttons before dispatching to a pause menu or seat modal.
/// The layer keeps ownership of dismissal, including its `dismiss_on_escape` policy.
pub fn modal_input(event: InputEvent) -> InputEvent {
    match event {
        InputEvent::GamepadButton {
            seat,
            button,
            pressed: true,
            repeat: false,
        } if modal_cancel_button(&button) => InputEvent::Cancel {
            seat,
            device: ActiveInputDevice::Gamepad,
        },
        other => other,
    }
}

/// Determines which systems receive input while a HUD layer is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    /// Route directly to gameplay.
    GameOnly,
    /// Offer input to the UI first and pass unhandled input to gameplay.
    GameAndUi,
    /// Keep input within the UI.
    UiOnly,
}

/// A cursor lock request for the host to apply on the presenting surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorLock {
    /// Allow free cursor movement outside the surface.
    Unlocked,
    /// Restrict the cursor to the surface bounds.
    Confined,
    /// Request a fixed cursor position for relative movement.
    Locked,
}

bitflags! {
    /// The camera look axes permitted by the current game UI layer.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct CameraLookMask: u8 {
        /// Permit horizontal camera rotation.
        const YAW = 1 << 0;
        /// Permit vertical camera rotation.
        const PITCH = 1 << 1;
    }
}

/// Input intent for the active game UI layer. Defaults to [`InputRoutePolicy::GAME_ONLY`].
/// The host applies cursor and camera requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct InputRoutePolicy {
    /// Destination and priority for incoming events.
    pub mode: InputMode,
    /// Optional host request for cursor capture on the presenting surface.
    pub cursor_lock: Option<CursorLock>,
    /// Axes on which the host may continue rotating the camera.
    pub camera_look: CameraLookMask,
}

impl Default for InputRoutePolicy {
    fn default() -> Self {
        Self::GAME_ONLY
    }
}

impl InputRoutePolicy {
    /// Requests a cursor capture mode from the host.
    #[must_use]
    pub const fn with_cursor_lock(mut self, cursor_lock: Option<CursorLock>) -> Self {
        self.cursor_lock = cursor_lock;
        self
    }

    /// Selects the axes that remain available for camera movement.
    #[must_use]
    pub const fn with_camera_look(mut self, camera_look: CameraLookMask) -> Self {
        self.camera_look = camera_look;
        self
    }

    /// Route to gameplay with both camera axes enabled.
    pub const GAME_ONLY: Self = Self {
        mode: InputMode::GameOnly,
        cursor_lock: None,
        camera_look: CameraLookMask::all(),
    };
    /// Give the UI first refusal while allowing both camera axes.
    pub const GAME_AND_UI: Self = Self {
        mode: InputMode::GameAndUi,
        ..Self::GAME_ONLY
    };
    /// Keep input in the UI and suppress camera look.
    pub const UI_ONLY: Self = Self {
        mode: InputMode::UiOnly,
        cursor_lock: None,
        camera_look: CameraLookMask::empty(),
    };
}

impl From<InputRoutePolicy> for CoreRoutePolicy {
    fn from(policy: InputRoutePolicy) -> Self {
        match policy.mode {
            InputMode::GameOnly => Self::EngineOnly,
            InputMode::GameAndUi => Self::UiThenEngine,
            InputMode::UiOnly => Self::UiOnly,
        }
    }
}

/// Failure to register a HUD scope or change its active layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum StackError {
    /// The HUD root or its registered scope is unavailable.
    #[error("the HUD's active stack scope is unavailable")]
    HudUnavailable,
    /// The HUD already has an active stack scope.
    #[error("the HUD already owns an active stack scope")]
    HudAlreadyRegistered,
    /// The proposed layer is not a live branch of this HUD.
    #[error("the layer must be a live branch in the HUD scope")]
    InvalidLayer,
    /// The same layer is already present on the stack.
    #[error("the layer is already on the stack")]
    LayerAlreadyOpen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StackLayer {
    root: OccupantId,
    opening: Option<u64>,
    policy: InputRoutePolicy,
    active_pointer_filter: Option<PointerFilter>,
    pending_autofocus: Option<&'static str>,
}

#[derive(Debug)]
struct SeatStack {
    stamp: SeatStamp,
    base_policy: InputRoutePolicy,
    layers: SmallVec<[StackLayer; 4]>,
    previous_default_scope: Option<OccupantId>,
    written_default_scope: Option<OccupantId>,
}

impl SeatStack {
    fn new(stamp: SeatStamp, base_policy: InputRoutePolicy) -> Self {
        Self {
            stamp,
            base_policy,
            layers: SmallVec::new(),
            previous_default_scope: None,
            written_default_scope: None,
        }
    }

    fn active_node(&self, hud: NodeId) -> NodeId {
        self.layers.last().map_or(hud, |layer| layer.root.node())
    }

    fn input_route_policy(&self) -> InputRoutePolicy {
        self.layers
            .last()
            .map_or(self.base_policy, |layer| layer.policy)
    }
}

/// The result of giving a seat's Cancel/B input to the active presentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelOutcome {
    /// A child handled Back or deferred it for confirmation.
    ChildRoute(BackDisposition),
    /// A Core interaction claimed Cancel. `attempts` counts matching receipts, including pending or rejected requests.
    Dismissed {
        /// Number of matching dismissal receipts, including pending or rejected requests.
        attempts: u32,
    },
    /// No presentation claimed the input, so the current seat's stack was popped.
    Popped(Option<NodeId>),
}

/// A HUD base and a stack of layers whose top supplies the HUD branch's input intent.
///
/// Use retained descendants and Core overlays on the HUD's surface. When the HUD shares
/// a surface, open its overlays with an opener in the HUD's logical scope. Core owns focus,
/// dismissal, and paint order. Refresh after seat retirement or external layer or mount changes.
#[derive(Debug)]
pub struct ActivatableStack {
    hud: OccupantId,
    scope: ScopeId,
    default_policy: InputRoutePolicy,
    seats: FxHashMap<SeatId, SeatStack>,
    // None keeps standalone action bars working until the host opts into routing.
    actions: Option<FxHashMap<OccupantId, actions::LayerActions>>,
}

impl ActivatableStack {
    /// Registers a live HUD as a stack scope with the given base routing policy.
    pub fn new(
        tree: &mut UiTree,
        hud: NodeId,
        policy: InputRoutePolicy,
    ) -> Result<Self, StackError> {
        let root = tree.occupant_id(hud).ok_or(StackError::HudUnavailable)?;
        if tree
            .scope_tree()
            .scope_for(hud, ScopeKind::ActiveStack)
            .is_some()
        {
            return Err(StackError::HudAlreadyRegistered);
        }
        let scope = tree
            .set_active_stack_scope(hud, Some(policy.into()))
            .ok_or(StackError::HudUnavailable)?;
        Ok(Self {
            hud: root,
            scope,
            default_policy: policy,
            seats: FxHashMap::default(),
            actions: None,
        })
    }

    /// Returns the primary seat's top layer or the HUD root when empty.
    pub fn active_node(&self) -> NodeId {
        self.active_node_for_seat(SeatId::PRIMARY)
    }

    /// Returns the branch owned by `seat`. Each seat has an independent back stack.
    pub fn active_node_for_seat(&self, seat: SeatId) -> NodeId {
        self.seats
            .get(&seat)
            .map_or(self.hud.node(), |stack| stack.active_node(self.hud.node()))
    }

    /// Returns the effective routing policy for the primary seat.
    pub fn input_route_policy(&self) -> InputRoutePolicy {
        self.input_route_policy_for_seat(SeatId::PRIMARY)
    }

    /// Returns the route intent for one split-screen seat, inheriting the HUD default
    /// when that seat has no stack of its own.
    pub fn input_route_policy_for_seat(&self, seat: SeatId) -> InputRoutePolicy {
        self.seats
            .get(&seat)
            .map_or(self.default_policy, SeatStack::input_route_policy)
    }

    /// Updates the HUD's route, for example when nearby world targets become selectable.
    pub fn set_base_policy(
        &mut self,
        tree: &mut UiTree,
        policy: InputRoutePolicy,
    ) -> Result<(), StackError> {
        self.set_base_policy_for_seat(tree, SeatId::PRIMARY, policy)
    }

    /// Changes the base route for one seat without affecting another seat's stack.
    pub fn set_base_policy_for_seat(
        &mut self,
        tree: &mut UiTree,
        seat: SeatId,
        policy: InputRoutePolicy,
    ) -> Result<(), StackError> {
        self.refresh(tree)?;
        let empty = {
            let stack = self
                .seats
                .entry(seat)
                .or_insert_with(|| SeatStack::new(tree.seat_stamp(seat), policy));
            stack.base_policy = policy;
            stack.layers.is_empty()
        };
        if empty {
            self.project_top_for_seat(tree, seat, None, false);
        }
        Ok(())
    }

    /// Pushes a visible HUD layer. Core overlays should already have their opening registered.
    pub fn push(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        policy: InputRoutePolicy,
    ) -> Result<(), StackError> {
        self.push_for_seat(tree, SeatId::PRIMARY, root, policy)
    }

    /// Pushes a layer for one seat. The layer identity and opening generation remain
    /// retained Core credentials, while another seat can keep a different top layer.
    pub fn push_for_seat(
        &mut self,
        tree: &mut UiTree,
        seat: SeatId,
        root: NodeId,
        policy: InputRoutePolicy,
    ) -> Result<(), StackError> {
        self.refresh(tree)?;
        let root = tree.occupant_id(root).ok_or(StackError::InvalidLayer)?;
        self.push_layer_for_seat(tree, seat, root, policy, None)
    }

    /// Removes the primary seat's top layer and returns its node when present.
    pub fn pop(&mut self, tree: &mut UiTree) -> Result<Option<NodeId>, StackError> {
        self.pop_for_seat(tree, SeatId::PRIMARY)
    }

    /// Pops only the selected seat's top layer.
    pub fn pop_for_seat(
        &mut self,
        tree: &mut UiTree,
        seat: SeatId,
    ) -> Result<Option<NodeId>, StackError> {
        self.refresh(tree)?;
        let Some(previous) = self
            .seats
            .get_mut(&seat)
            .and_then(|stack| stack.layers.pop())
        else {
            return Ok(None);
        };
        self.project_top_for_seat(tree, seat, Some(previous), false);
        self.prune_actions();
        Ok(Some(previous.root.node()))
    }

    /// Dispatches Cancel and gives Core dismissal priority over popping the stack.
    pub fn dispatch_cancel(
        &mut self,
        tree: &mut UiTree,
        seat: SeatId,
        device: ActiveInputDevice,
        options: DispatchOptions<'_>,
    ) -> Result<(InputResponse, CancelOutcome), StackError> {
        self.dispatch_cancel_with(tree, seat, device, options, |_, _| {
            BackDisposition::Unhandled
        })
    }

    /// Routes Cancel once, giving Core interactions and dismissal receipts priority
    /// over the seat's child route, then the outer game layer.
    pub fn dispatch_cancel_with<F>(
        &mut self,
        tree: &mut UiTree,
        seat: SeatId,
        device: ActiveInputDevice,
        options: DispatchOptions<'_>,
        on_child_back: F,
    ) -> Result<(InputResponse, CancelOutcome), StackError>
    where
        F: FnMut(&mut UiTree, SeatId) -> BackDisposition,
    {
        self.check_scope(tree)?;
        let surface = tree.interaction_root(self.hud.node());
        if device == ActiveInputDevice::Keyboard {
            return self.dispatch_escape_with(
                tree,
                seat,
                fret_core::KeyStroke::logical(fret_core::KeyCode::Escape, Default::default()),
                false,
                options,
                on_child_back,
            );
        }
        let response = tree.dispatch(surface, InputEvent::Cancel { seat, device }, options);
        self.settle_cancel_response(tree, response, |_, _| {}, on_child_back)
    }

    /// Forwards a physical Escape press unchanged so Core can match IME handoff
    /// and held keys. Only the initial press can advance child or outer history.
    pub fn dispatch_escape_with(
        &mut self,
        tree: &mut UiTree,
        seat: SeatId,
        stroke: fret_core::KeyStroke,
        repeat: bool,
        options: DispatchOptions<'_>,
        mut on_child_back: impl FnMut(&mut UiTree, SeatId) -> BackDisposition,
    ) -> Result<(InputResponse, CancelOutcome), StackError> {
        self.check_scope(tree)?;
        let surface = tree.interaction_root(self.hud.node());
        let escape = stroke.key == fret_core::KeyCode::Escape;
        let event = InputEvent::KeyDown { stroke, repeat };
        let mut context =
            tree.input_context(surface, &event, Default::default(), options.hit_filter);
        context = context.with_seat(seat);
        let response = tree.dispatch_input_with_options(context, event.into(), options, None, None);
        self.settle_cancel_response(
            tree,
            response,
            |_, _| {},
            |tree, seat| {
                if repeat || !escape {
                    BackDisposition::Blocked
                } else {
                    on_child_back(tree, seat)
                }
            },
        )
    }

    /// Settles a single Cancel or raw Escape already dispatched through Core or Base.
    /// Forward the original keyboard stroke and repeat flag to dispatch. A managed
    /// request belongs to its controller even when the resolver defers or refuses it.
    /// Pass a closure calling BaseRuntime::dismiss_attempt for Base-owned openings.
    pub fn settle_cancel_response(
        &mut self,
        tree: &mut UiTree,
        mut response: InputResponse,
        resolve: impl FnMut(&mut UiTree, DismissAttempt),
        on_child_back: impl FnMut(&mut UiTree, SeatId) -> BackDisposition,
    ) -> Result<(InputResponse, CancelOutcome), StackError> {
        let outcome = self.settle_cancel(
            tree,
            response.seat,
            response.cancel_claimed,
            resolve,
            on_child_back,
        )?;
        if outcome != CancelOutcome::Popped(None) {
            response.consumed = true;
            response.cancel_claimed = true;
            if response.verdict == InputRoutingVerdict::PassToEngine {
                response.verdict = InputRoutingVerdict::ConsumedByUi;
            }
        }
        Ok((response, outcome))
    }

    /// Accepts a bare Core popup dismissal on behalf of a host without controllers.
    /// Mounted and anchored presentations retain their receipts. For Base controls
    /// and IME ownership use [Self::settle_cancel_response] with the original response.
    pub fn handle_cancel(
        &mut self,
        tree: &mut UiTree,
        seat: SeatId,
    ) -> Result<CancelOutcome, StackError> {
        self.settle_cancel(
            tree,
            seat,
            false,
            |tree, attempt| {
                if tree.command_scope_owner(attempt.root).is_none()
                    && tree.interaction_mount_owner(attempt.root).is_none()
                    && tree.controlled_portal(attempt.root).is_none()
                    && tree
                        .opening_id(attempt.root)
                        .and_then(|id| tree.presentation_layer(id))
                        .is_some_and(|layer| {
                            layer.kind == fret_core::behaviors::LayerKind::Popover
                                && layer.anchor.is_none()
                                && layer.placement_target.is_none()
                                && layer.dismiss_open_target.is_none()
                        })
                {
                    let _ = tree.resolve_dismiss_attempt(attempt, true);
                }
            },
            |_, _| BackDisposition::Unhandled,
        )
    }

    fn settle_cancel(
        &mut self,
        tree: &mut UiTree,
        seat: SeatId,
        core_claimed: bool,
        mut resolve: impl FnMut(&mut UiTree, DismissAttempt),
        mut on_child_back: impl FnMut(&mut UiTree, SeatId) -> BackDisposition,
    ) -> Result<CancelOutcome, StackError> {
        self.check_scope(tree)?;
        let surface = tree.interaction_root(self.hud.node());
        let scoped_roots: SmallVec<[NodeId; 8]> = tree
            .surface_layers(surface)
            .map(|layer| layer.root)
            .filter(|&root| in_hud_scope(tree, self.hud.node(), self.scope, root))
            .collect();
        let attempts: SmallVec<[_; 2]> = tree
            .queued_dismiss_attempts()
            .filter(|attempt| {
                attempt.surface == surface
                    && attempt.seat == seat
                    && attempt.reason == DismissReason::Escape
                    && scoped_roots.contains(&attempt.root)
            })
            .collect();
        let count = attempts.len() as u32;
        for attempt in attempts {
            if tree.is_current_dismiss_attempt(attempt) {
                resolve(tree, attempt);
            }
        }
        if core_claimed || count > 0 {
            self.refresh(tree)?;
            return Ok(CancelOutcome::Dismissed { attempts: count });
        }
        match on_child_back(tree, seat) {
            BackDisposition::Unhandled => Ok(CancelOutcome::Popped(self.pop_for_seat(tree, seat)?)),
            disposition => Ok(CancelOutcome::ChildRoute(disposition)),
        }
    }

    /// Retires stale seats and layers that closed, left this scope, or lost their occupant.
    pub fn refresh(&mut self, tree: &mut UiTree) -> Result<(), StackError> {
        self.check_scope(tree)?;
        // Core already revoked a retired seat's policy and default scope. Reconcile
        // its former top's shared pointer filter after all stale stacks are gone.
        let mut retired_tops = SmallVec::<[OccupantId; 2]>::new();
        let mut removed_layers = false;
        self.seats.retain(|_, stack| {
            if tree.is_seat_stamp_live(stack.stamp) {
                return true;
            }
            removed_layers |= !stack.layers.is_empty();
            if let Some(top) = stack
                .layers
                .last()
                .filter(|top| top.active_pointer_filter.is_some())
            {
                retired_tops.push(top.root);
            }
            false
        });
        for root in retired_tops {
            self.sync_pointer_filter(tree, root);
        }
        let seats: SmallVec<[SeatId; 2]> = self.seats.keys().copied().collect();
        for seat in seats {
            let previous = self
                .seats
                .get(&seat)
                .and_then(|stack| stack.layers.last().copied());
            if let Some(stack) = self.seats.get_mut(&seat) {
                let previous_len = stack.layers.len();
                stack.layers.retain(|layer| {
                    layer.root.is_live_in(tree)
                        && tree.layer_open_generation(layer.root.node()) == layer.opening
                        && in_hud_scope(tree, self.hud.node(), self.scope, layer.root.node())
                });
                removed_layers |= previous_len != stack.layers.len();
            }
            self.project_top_for_seat(tree, seat, previous, false);
            if let Some(top) = self
                .seats
                .get_mut(&seat)
                .and_then(|stack| stack.layers.last_mut())
            {
                Self::resolve_autofocus(tree, seat, top);
            }
        }
        if removed_layers {
            self.prune_actions();
        }
        Ok(())
    }

    /// Releases the HUD scope. Call before discarding the stack while the HUD remains mounted.
    pub fn detach(&mut self, tree: &mut UiTree) -> Result<(), StackError> {
        self.check_scope(tree)?;
        self.actions = None;
        let drained: Vec<(SeatId, SeatStack)> = self.seats.drain().collect();
        for (seat, stack) in drained {
            if let Some(top) = stack
                .layers
                .last()
                .copied()
                .filter(|layer| layer.active_pointer_filter.is_some())
            {
                set_pointer_filter(tree, top.root, PointerFilter::IgnoreTree);
            }
            if tree.is_seat_stamp_live(stack.stamp)
                && stack.written_default_scope.is_some()
                && tree.scope_tree().seat_default_scope(seat) == stack.written_default_scope
            {
                let restore = stack
                    .previous_default_scope
                    .filter(|occupant| occupant.is_live_in(tree))
                    .map(|occupant| occupant.node());
                let _ = tree.set_seat_default_scope(seat, restore);
            }
        }
        let _ = tree.set_active_stack_scope(self.hud.node(), None);
        Ok(())
    }

    pub(crate) fn check_layer(&self, tree: &UiTree, root: OccupantId) -> Result<(), StackError> {
        self.check_scope(tree)?;
        if root == self.hud
            || !root.is_live_in(tree)
            || !in_hud_scope(tree, self.hud.node(), self.scope, root.node())
        {
            return Err(StackError::InvalidLayer);
        }
        Ok(())
    }

    pub(crate) fn has_pointer_layer_for_seat(&self, seat: SeatId, root: OccupantId) -> bool {
        self.seats.get(&seat).is_some_and(|stack| {
            stack
                .layers
                .iter()
                .any(|layer| layer.root == root && layer.active_pointer_filter.is_some())
        })
    }

    pub(crate) fn has_pointer_layer_any_seat(&self, root: OccupantId) -> bool {
        self.seats.values().any(|stack| {
            stack
                .layers
                .iter()
                .any(|layer| layer.root == root && layer.active_pointer_filter.is_some())
        })
    }

    pub(crate) fn push_layer_for_seat(
        &mut self,
        tree: &mut UiTree,
        seat: SeatId,
        root: OccupantId,
        policy: InputRoutePolicy,
        active_pointer_filter: Option<PointerFilter>,
    ) -> Result<(), StackError> {
        self.check_layer(tree, root)?;
        if self.has_layer_for_seat(seat, root) {
            return Err(StackError::LayerAlreadyOpen);
        }
        let previous = self
            .seats
            .get_mut(&seat)
            .and_then(|stack| stack.layers.last_mut())
            .map(|layer| {
                layer.pending_autofocus = None;
                *layer
            });
        self.seats
            .entry(seat)
            .or_insert_with(|| SeatStack::new(tree.seat_stamp(seat), self.default_policy))
            .layers
            .push(StackLayer {
                root,
                opening: tree.layer_open_generation(root.node()),
                policy,
                active_pointer_filter,
                pending_autofocus: None,
            });
        self.project_top_for_seat(tree, seat, previous, true);
        Ok(())
    }

    pub(crate) fn request_autofocus(&mut self, tree: &mut UiTree, seat: SeatId, key: &'static str) {
        if let Some(layer) = self
            .seats
            .get_mut(&seat)
            .and_then(|stack| stack.layers.last_mut())
        {
            layer.pending_autofocus = Some(key);
            Self::resolve_autofocus(tree, seat, layer);
        }
    }

    // A layer can be pushed before its conditional children have mounted.
    fn resolve_autofocus(tree: &mut UiTree, seat: SeatId, layer: &mut StackLayer) {
        if let Some(key) = layer.pending_autofocus
            && let Some(input) = tree.find_by_key(layer.root.node(), key)
            && tree.style(input).is_some_and(|style| style.autofocus)
            && tree.set_focus_for_seat(tree.interaction_root(layer.root.node()), seat, input)
        {
            layer.pending_autofocus = None;
        }
    }

    pub(crate) fn remove_pointer_layer_for_seat(
        &mut self,
        tree: &mut UiTree,
        seat: SeatId,
        root: OccupantId,
    ) -> bool {
        let Some(index) = self
            .seats
            .get(&seat)
            .into_iter()
            .flat_map(|stack| stack.layers.iter())
            .position(|layer| layer.root == root && layer.active_pointer_filter.is_some())
        else {
            return false;
        };
        let previous = self
            .seats
            .get(&seat)
            .and_then(|stack| stack.layers.last().copied());
        if let Some(stack) = self.seats.get_mut(&seat) {
            stack.layers.remove(index);
        }
        self.project_top_for_seat(tree, seat, previous, false);
        self.prune_actions();
        true
    }

    pub(crate) fn has_layer_any_seat(&self, tree: &UiTree, root: OccupantId) -> bool {
        self.seats.values().any(|stack| {
            tree.is_seat_stamp_live(stack.stamp)
                && stack.layers.iter().any(|layer| layer.root == root)
        })
    }

    pub(crate) fn has_layer_for_seat(&self, seat: SeatId, root: OccupantId) -> bool {
        self.seats
            .get(&seat)
            .is_some_and(|stack| stack.layers.iter().any(|layer| layer.root == root))
    }

    fn check_scope(&self, tree: &UiTree) -> Result<(), StackError> {
        if self.hud.is_live_in(tree)
            && tree
                .scope_tree()
                .scope_for(self.hud.node(), ScopeKind::ActiveStack)
                == Some(self.scope)
        {
            Ok(())
        } else {
            Err(StackError::HudUnavailable)
        }
    }

    fn project_top_for_seat(
        &mut self,
        tree: &mut UiTree,
        seat: SeatId,
        previous: Option<StackLayer>,
        claim_default_scope: bool,
    ) {
        let top = self
            .seats
            .get(&seat)
            .and_then(|stack| stack.layers.last().copied());
        if top != previous {
            if let Some(prev) = previous.filter(|layer| layer.active_pointer_filter.is_some()) {
                self.sync_pointer_filter(tree, prev.root);
            }
            if let Some(curr) = top.filter(|layer| layer.active_pointer_filter.is_some()) {
                self.sync_pointer_filter(tree, curr.root);
            }
        }
        let seat_policy = self.input_route_policy_for_seat(seat);
        let policy = (seat_policy.mode != self.default_policy.mode).then(|| seat_policy.into());
        let _ = tree.set_active_stack_policy_for_seat(self.hud.node(), seat, policy);
        let Some(stack) = self.seats.get_mut(&seat) else {
            return;
        };
        let current = tree.scope_tree().seat_default_scope(seat);
        // Retiring the written occupant also removes its binding in Core.
        let owns_default = stack.written_default_scope.is_some_and(|written| {
            current == Some(written) || current.is_none() && !written.is_live_in(tree)
        });
        if !claim_default_scope && !(top != previous && owns_default) {
            return;
        }
        let target = top.map_or(self.hud, |layer| layer.root);
        if tree.set_seat_default_scope(seat, Some(target.node())) {
            if !owns_default {
                stack.previous_default_scope = current;
            }
            stack.written_default_scope = Some(target);
        }
    }

    fn sync_pointer_filter(&self, tree: &mut UiTree, root: OccupantId) {
        let active_filter = self.seats.values().find_map(|stack| {
            stack
                .layers
                .last()
                .filter(|layer| layer.root == root)
                .and_then(|layer| layer.active_pointer_filter)
        });
        set_pointer_filter(
            tree,
            root,
            active_filter.unwrap_or(PointerFilter::IgnoreTree),
        );
    }
}

fn in_hud_scope(tree: &UiTree, hud: NodeId, scope: ScopeId, target: NodeId) -> bool {
    if !tree.is_available(target) {
        return false;
    }
    let surface = tree.interaction_root(hud);
    let mut next = tree.nearest_scope(target);
    for _ in 0..tree.scope_tree().len() {
        let Some(record) = next.and_then(|id| tree.scope_record(id)) else {
            break;
        };
        if !record.active || record.surface_root != Some(surface) {
            break;
        }
        if record.kind == ScopeKind::ActiveStack {
            return record.id == scope;
        }
        if record.kind == ScopeKind::Surface {
            return record.node == hud;
        }
        next = record.logical_parent;
    }
    false
}

pub(crate) fn set_pointer_filter(tree: &mut UiTree, root: OccupantId, filter: PointerFilter) {
    if root.is_live_in(tree)
        && let Ok(mut node) = tree.node_mut(root.node())
    {
        let _ = node.edit_style(|style| style.pointer_filter = filter);
    }
}

/// Device family used to resolve visual and accessible action hints.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PromptDevice {
    /// Look up keyboard and mouse hints.
    #[default]
    KeyboardMouse,
    /// Look up Xbox controller artwork.
    GamepadXbox,
    /// Look up PlayStation controller artwork.
    GamepadPlayStation,
    /// Look up Nintendo Switch button artwork.
    GamepadSwitch,
    /// Look up Steam Deck button artwork.
    GamepadSteamDeck,
    /// Look up touchscreen gesture hints.
    Touch,
}

impl PromptDevice {
    /// Resolves the current prompt family from Core's active device and gamepad metadata.
    pub fn for_seat(tree: &UiTree, seat: SeatId) -> Self {
        match tree.controller_glyph_family_for_seat(seat) {
            ControllerGlyphFamily::Kbm => Self::KeyboardMouse,
            ControllerGlyphFamily::Xbox => Self::GamepadXbox,
            ControllerGlyphFamily::PlayStation => Self::GamepadPlayStation,
            ControllerGlyphFamily::Nintendo => Self::GamepadSwitch,
            ControllerGlyphFamily::SteamDeck => Self::GamepadSteamDeck,
            ControllerGlyphFamily::Touch => Self::Touch,
        }
    }
}

/// Host-provided visual asset and accessible text IDs for an action binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputPrompt {
    visual_id: SmolStr,
    accessible_id: SmolStr,
}

impl InputPrompt {
    /// Creates a pair of visual and accessible prompt identifiers.
    pub const fn new(visual_id: SmolStr, accessible_id: SmolStr) -> Self {
        Self {
            visual_id,
            accessible_id,
        }
    }

    /// Asset identifier for the visible key or button hint.
    pub const fn visual_id(&self) -> &SmolStr {
        &self.visual_id
    }

    /// Text identifier for announcing the same action to assistive technology.
    pub const fn accessible_id(&self) -> &SmolStr {
        &self.accessible_id
    }
}

type Prompts = FxHashMap<(ActionId, PromptDevice), InputPrompt>;

impl ActivatableStack {
    fn checked_prompt_target(&self, tree: &UiTree, seat: SeatId) -> Result<NodeId, StackError> {
        self.check_scope(tree)?;
        let layers = self
            .seats
            .get(&seat)
            .filter(|stack| tree.is_seat_stamp_live(stack.stamp))
            .map_or(&[][..], |stack| stack.layers.as_slice());
        // A transparent top can expose an older opening. Validate the entire route
        // before consulting bindings through this read-only API.
        for layer in layers.iter().rev() {
            self.check_layer(tree, layer.root)?;
            if tree.layer_open_generation(layer.root.node()) != layer.opening {
                return Err(StackError::InvalidLayer);
            }
            if self.actions.is_none() {
                break;
            }
        }
        Ok(layers
            .last()
            .map_or(self.hud.node(), |layer| layer.root.node()))
    }
}

/// Stores per-device action hints with context-specific overrides and global fallbacks.
#[derive(Debug, Default)]
pub struct InputActionBar {
    global: Prompts,
    contextual: FxHashMap<ContextTag, Prompts>,
}

impl InputActionBar {
    /// Registers a contextual or global hint and returns any previous value for that key.
    pub fn bind(
        &mut self,
        context: Option<ContextTag>,
        action: ActionId,
        device: PromptDevice,
        prompt: InputPrompt,
    ) -> Option<InputPrompt> {
        let prompts = match context {
            Some(context) => self.contextual.entry(context).or_default(),
            None => &mut self.global,
        };
        prompts.insert((action, device), prompt)
    }

    /// Looks up the first binding for this device, with contexts in most-specific-first order.
    pub fn resolve(
        &self,
        contexts: &[ContextTag],
        action: ActionId,
        device: PromptDevice,
    ) -> Option<&InputPrompt> {
        let key = (action, device);
        contexts
            .iter()
            .find_map(|context| self.contextual.get(context)?.get(&key))
            .or_else(|| self.global.get(&key))
    }

    /// Resolves a prompt from the active layer's Core command context and the seat's device.
    /// With layer actions registered, only a reachable binding can supply the prompt,
    /// and the winning layer supplies its command context.
    /// Refresh the stack after external mount or layer changes before reading its prompts.
    pub fn resolve_active(
        &self,
        tree: &UiTree,
        stack: &ActivatableStack,
        seat: SeatId,
        action: ActionId,
    ) -> Option<&InputPrompt> {
        let active = stack.checked_prompt_target(tree, seat).ok()?;
        let surface = tree.interaction_root(stack.hud.node());
        let device = PromptDevice::for_seat(tree, seat);
        let target = if stack.actions.is_some() {
            stack.active_prompt_layer(tree, seat, device, action)?
        } else if tree.ime_composing_for_seat(surface, seat) {
            return None;
        } else {
            active
        };
        let context = tree.capture_command_context(surface, seat, Some(target))?;
        self.resolve(context.tags(), action, device)
    }
}
