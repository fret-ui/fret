use std::{sync::Arc, time::Duration};

use fret_core::{
    CommandContext, NodeId, OccupantId, PointerId, SeatId, TreeError, UiTree,
    behaviors::{
        Layer, LayerKind, OpenPresentation, OpeningId, PlacementTarget, PortalHost,
        PresentationDestination, PresentationSeat, PresentationSource, PresentationUpdate,
    },
    input::InputDeviceId,
};
use fret_data::{patch::InstanceId, runtime::AnchorPlacementOverrides};
use fret_render::Rect;
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::SmolStr;

pub use fret_core::behaviors::{DismissAttempt, DismissReason};

/// Explicit outside-press interaction policy for managed overlays in `fret-base`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverlayDismissMode {
    /// Dismisses the overlay on outside press and swallows the click so underlying
    /// controls (such as a parent dialog's Close or Delete button) are not accidentally triggered.
    SwallowOutsidePress,
    /// Dismisses the overlay on outside press while allowing the same click to activate
    /// eligible controls underneath (non-modal popovers).
    ClickThroughOutsidePress,
}

/// Tracks accepted open state separately from the lifetime of its current presentation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct OverlayOpenState {
    /// Accepted open value, which can remain true while presentation is unavailable.
    pub requested_open: bool,
    /// Whether the current layer is presented.
    pub presented: bool,
}

impl OverlayOpenState {
    /// Records the accepted open value. Closing also clears the presentation flag.
    pub fn set_requested_open(&mut self, open: bool) {
        self.requested_open = open;
        self.presented &= open;
    }

    /// Marks presentation when both the accepted value and anchor allow it.
    pub fn set_presented(&mut self, anchor_available: bool) {
        self.presented = self.requested_open && anchor_available;
    }

    /// Clears the presentation flag while preserving the accepted open value.
    pub fn retire(&mut self) {
        self.presented = false;
    }
}

/// Applies the shared Base policy for managed overlays before presenting or updating a layer.
pub(crate) fn apply_managed_layer_policy(layer: &mut Layer, mode: OverlayDismissMode) {
    layer.managed_dismissal = true;
    layer.click_through_dismiss = matches!(mode, OverlayDismissMode::ClickThroughOutsidePress);
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PendingDismiss {
    pub(crate) opening: OpeningId,
    pub(crate) attempt: Option<DismissAttempt>,
    attempt_delivered: bool,
    revision: u64,
    seat: PresentationSeat,
    writer_generation: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DismissalInvalidation {
    Stale,
    Blocked,
}

impl PendingDismiss {
    pub(crate) fn capture(
        tree: &UiTree,
        root: NodeId,
        seat: SeatId,
        writer_generation: u32,
    ) -> Option<Self> {
        Some(Self {
            opening: tree.opening_id(root)?,
            attempt: None,
            attempt_delivered: false,
            revision: tree.layer_dismissal_revision(root)?,
            seat: tree.capture_presentation_seat(seat),
            writer_generation,
        })
    }

    pub(crate) fn invalidation(
        self,
        tree: &UiTree,
        surface: NodeId,
        generation: u32,
    ) -> Option<DismissalInvalidation> {
        let root = self.opening.root().node;
        if tree.opening_id(root) != Some(self.opening)
            || tree.layer_surface(root) != Some(surface)
            || !tree.is_presentation_seat_live(self.seat)
            || self.writer_generation != generation
        {
            return Some(DismissalInvalidation::Stale);
        }
        if tree.layer_dismissal_revision(root) != Some(self.revision)
            || tree.layer_dismissal_blocked(surface, root)
        {
            return Some(DismissalInvalidation::Blocked);
        }
        self.unresolved_attempt()
            .filter(|&attempt| !tree.is_current_dismiss_attempt(attempt))
            .map(|_| DismissalInvalidation::Stale)
    }

    fn unresolved_attempt(self) -> Option<DismissAttempt> {
        self.attempt.filter(|_| !self.attempt_delivered)
    }

    pub(crate) fn delivered(mut self) -> Self {
        self.attempt_delivered = true;
        self
    }

    pub(crate) fn settle(
        self,
        tree: &mut UiTree,
        surface: NodeId,
        generation: u32,
        accept: bool,
    ) -> bool {
        let valid = accept && self.invalidation(tree, surface, generation).is_none();
        self.unresolved_attempt().map_or(valid, |attempt| {
            tree.resolve_managed_dismiss_attempt(attempt, valid) && valid
        })
    }
}

/// Reference used to position a controller-owned opening.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AnchorSource {
    /// A retained node on the opening's surface.
    Node(NodeId),
    /// Fixed invocation point in placement coordinates.
    Point([f32; 2]),
    /// The current location of a physical pointer on the opening's surface.
    Pointer {
        /// Physical input device that owns the contact.
        device: InputDeviceId,
        /// Mouse or contact identifier on that device.
        pointer: PointerId,
    },
    /// A caret, selection, or host-supplied rectangle in placement coordinates.
    Rect(Rect),
}

impl AnchorSource {
    fn target(self, tree: &UiTree, surface: NodeId) -> Option<PlacementTarget> {
        match self {
            Self::Node(node) => tree.kind(node).map(|_| PlacementTarget::Anchor(node)),
            Self::Point(point) => Some(PlacementTarget::Point(point)),
            Self::Pointer { device, pointer } => tree
                .pointer_position_in_for_device(surface, device, pointer)
                .map(PlacementTarget::Point),
            Self::Rect(rect) => Some(PlacementTarget::Rect(rect)),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct FloatingRequest {
    pub(crate) surface: NodeId,
    pub(crate) seat: PresentationSeat,
    pub(crate) layer: Layer,
    pub(crate) command: Option<Arc<CommandContext>>,
    pub(crate) anchor: Option<AnchorSource>,
}

impl FloatingRequest {
    pub(crate) fn new(surface: NodeId, seat: PresentationSeat, layer: Layer) -> Self {
        Self {
            surface,
            seat,
            layer,
            command: None,
            anchor: None,
        }
    }
}

pub(crate) fn layer(root: NodeId, kind: LayerKind) -> Layer {
    Layer::new(root, kind)
}

#[derive(Debug)]
struct OverlayRequest {
    // Controller inputs before applying portal declarations and overrides.
    request: FloatingRequest,
    anchor_override: Option<AnchorSource>,
    presented_surface: NodeId,
    surface_parent: Option<NodeId>,
    state: RequestState,
}

#[derive(Debug, Clone, Copy)]
enum RequestState {
    Expected {
        opening: OpeningId,
        parent: Option<OpeningId>,
        portal_host: Option<PortalHost>,
        portal_revision: Option<u64>,
        placement_dirty: bool,
        last_point: Option<[f32; 2]>,
    },
    Suspended {
        occupant: OccupantId,
        parent: Option<OpeningId>,
    },
    Closed(Option<OpeningId>),
}

impl RequestState {
    fn owner(&self) -> Option<(OccupantId, Option<OpeningId>)> {
        match self {
            Self::Expected {
                opening, parent, ..
            } => Some((opening.root(), *parent)),
            Self::Suspended { occupant, parent } => Some((*occupant, *parent)),
            Self::Closed(_) => None,
        }
    }

    fn tracked(&self) -> Option<OpeningId> {
        match self {
            Self::Expected { opening, .. } => Some(*opening),
            Self::Closed(id) => *id,
            Self::Suspended { .. } => None,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct HoverGroup {
    pub(crate) provider: Option<OccupantId>,
    pub(crate) name: SmolStr,
}

#[derive(Debug)]
struct WarmHover {
    surface: NodeId,
    owner: OccupantId,
    kind: crate::ControlKind,
    group: HoverGroup,
    until: Duration,
}

impl WarmHover {
    fn is_live(&self, tree: &UiTree, now: Duration) -> bool {
        now < self.until
            && self.owner.is_live_in(tree)
            && self
                .group
                .provider
                .is_none_or(|provider| provider.is_live_in(tree))
    }
}

/// Retains controller intent across temporary loss of a presentation host.
#[derive(Debug, Default)]
pub(crate) struct OverlayRequests {
    openings: FxHashMap<NodeId, OverlayRequest>,
    // Collection panels participate in anchor reconciliation but have no menu
    // direction to synchronize. Keep them out of the menu projection pass.
    pub(crate) collections: FxHashSet<crate::ControlId>,
    pub(crate) exiting_collections: Vec<crate::ControlId>,
    pub(crate) exiting_collections_scratch: Vec<crate::ControlId>,
    pub(crate) select_presses: SmallVec<[crate::ControlId; 2]>,
    pub(crate) announcements: crate::runtime::collection::AnnouncementFormatter,
    changed: Vec<NodeId>,
    authored_placement: FxHashMap<NodeId, (InstanceId, AnchorPlacementOverrides)>,
    placement_roots: FxHashMap<InstanceId, FxHashSet<NodeId>>,
    warm_hover: SmallVec<[WarmHover; 4]>,
}

impl OverlayRequests {
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.openings.is_empty()
            && self.collections.is_empty()
            && self.exiting_collections.is_empty()
            && self.select_presses.is_empty()
            && self.authored_placement.is_empty()
            && self.placement_roots.is_empty()
            && self.warm_hover.is_empty()
    }

    pub(crate) fn hover_is_warm(
        &self,
        tree: &UiTree,
        (surface, owner): (NodeId, NodeId),
        kind: crate::ControlKind,
        group: &HoverGroup,
        now: Duration,
    ) -> bool {
        self.warm_hover.iter().any(|entry| {
            entry.surface == surface
                && entry.kind == kind
                && entry.group == *group
                && entry.is_live(tree, now)
                && tree.same_interaction_mount(entry.owner.node, owner)
        })
    }

    // The window is consulted on input. Its expiration cannot change the displayed UI.
    pub(crate) fn remember_hover_close(
        &mut self,
        tree: &UiTree,
        (surface, owner): (NodeId, NodeId),
        kind: crate::ControlKind,
        group: &HoverGroup,
        (now, delay): (Duration, Duration),
    ) {
        let Some(owner) = tree.occupant_id(owner) else {
            return;
        };
        self.warm_hover.retain(|entry| {
            entry.is_live(tree, now)
                && !(entry.surface == surface
                    && entry.kind == kind
                    && entry.group == *group
                    && tree.same_interaction_mount(entry.owner.node, owner.node))
        });
        if !delay.is_zero() {
            self.warm_hover.push(WarmHover {
                surface,
                owner,
                kind,
                group: group.clone(),
                until: now.saturating_add(delay),
            });
        }
    }

    pub(crate) fn set_placement(
        &mut self,
        instance: InstanceId,
        node: NodeId,
        placement: Option<AnchorPlacementOverrides>,
    ) {
        if let Some(placement) = placement {
            let old = self.authored_placement.insert(node, (instance, placement));
            if old.is_none_or(|(_, previous)| previous != placement) {
                self.invalidate_placement(node);
            }
            if let Some((owner, _)) = old
                && owner != instance
            {
                self.unlink_placement(owner, node);
            }
            self.placement_roots
                .entry(instance)
                .or_default()
                .insert(node);
        } else if self
            .authored_placement
            .get(&node)
            .is_some_and(|(owner, _)| *owner == instance)
        {
            self.authored_placement.remove(&node);
            self.invalidate_placement(node);
            self.unlink_placement(instance, node);
        }
    }

    fn invalidate_placement(&mut self, node: NodeId) {
        if let Some(OverlayRequest {
            state:
                RequestState::Expected {
                    portal_host: Some(_),
                    placement_dirty,
                    ..
                },
            ..
        }) = self.openings.get_mut(&node)
        {
            *placement_dirty = true;
        }
    }

    fn unlink_placement(&mut self, instance: InstanceId, node: NodeId) {
        if let std::collections::hash_map::Entry::Occupied(mut roots) =
            self.placement_roots.entry(instance)
        {
            roots.get_mut().remove(&node);
            if roots.get().is_empty() {
                roots.remove();
            }
        }
    }

    pub(crate) fn clear_placement(&mut self, instance: InstanceId) {
        if let Some(roots) = self.placement_roots.remove(&instance) {
            for root in roots {
                self.authored_placement.remove(&root);
                self.invalidate_placement(root);
            }
        }
    }

    pub(crate) fn opening(&self, tree: &UiTree, root: NodeId) -> Option<OpeningId> {
        self.tracked(root)
            .filter(|id| tree.opening_id(root) == Some(*id))
    }

    pub(crate) fn tracked(&self, root: NodeId) -> Option<OpeningId> {
        self.openings.get(&root)?.state.tracked()
    }

    pub(crate) fn expected_opening(&self, root: NodeId) -> Option<OpeningId> {
        match self.openings.get(&root)?.state {
            RequestState::Expected { opening, .. } => Some(opening),
            _ => None,
        }
    }

    pub(crate) fn command_context(&self, root: NodeId) -> Option<Arc<CommandContext>> {
        self.openings.get(&root)?.request.command.clone()
    }

    pub(crate) fn anchor_source(&self, root: NodeId) -> Option<AnchorSource> {
        self.openings.get(&root)?.request.anchor
    }

    pub(crate) fn previous_surface(&self, root: NodeId) -> Option<NodeId> {
        Some(self.openings.get(&root)?.presented_surface)
    }

    pub(crate) fn surface(&self, tree: &UiTree, root: NodeId, content: Option<NodeId>) -> NodeId {
        if let Some(content) = content
            && self.opening(tree, content).is_some()
            && let Some(surface) = tree.layer_surface(content)
        {
            return surface;
        }
        let surface = tree.interaction_root(root);
        if let Some(entry) = content.and_then(|node| self.openings.get(&node))
            && entry.presented_surface == surface
            && let Some(parent) = tree.parent(surface)
            && Some(parent) != entry.surface_parent
        {
            return tree.interaction_root(parent);
        }
        surface
    }

    pub(crate) fn seat_for_request(
        &self,
        tree: &UiTree,
        root: NodeId,
        default: SeatId,
    ) -> PresentationSeat {
        if self.opening(tree, root).is_some()
            && let Some(seat) = tree.presentation_seat(root)
        {
            return tree.capture_presentation_seat(seat.seat);
        }
        if self.is_suspended(tree, root) {
            return self.openings[&root].request.seat;
        }
        tree.controlled_portal(root)
            .flatten()
            .map_or_else(|| tree.capture_presentation_seat(default), |spec| spec.seat)
    }

    pub(crate) fn is_suspended(&self, tree: &UiTree, root: NodeId) -> bool {
        let Some(entry) = self.openings.get(&root) else {
            return false;
        };
        let Some((occupant, parent)) = entry.state.owner() else {
            return false;
        };
        // Core can reap a portal before Base observes the missing host. A
        // dismissal on an unchanged destination must stay closed.
        if let RequestState::Expected { portal_host, .. } = entry.state {
            let declaration = tree.controlled_portal(root);
            let host_changed =
                portal_host.is_some() && declaration.flatten().map(|spec| spec.host) != portal_host;
            if declaration != Some(None) && !host_changed {
                return false;
            }
        }
        occupant.is_live_in(tree)
            && tree.retained_opening_id(root).is_none()
            && tree.is_presentation_seat_live(entry.request.seat)
            && parent.is_none_or(|parent| tree.opening_id(parent.root().node) == Some(parent))
    }

    pub(crate) fn present(
        &mut self,
        tree: &mut UiTree,
        request: FloatingRequest,
    ) -> Result<OpeningId, TreeError> {
        let root = request.layer.root;
        let occupant = tree.occupant_id(root).ok_or(TreeError::MissingNode)?;
        if !tree.is_presentation_seat_live(request.seat) {
            return Err(TreeError::InvalidLayer);
        }
        let live = self.opening(tree, root);
        if tree
            .retained_opening_id(root)
            .is_some_and(|id| Some(id) != self.tracked(root))
        {
            return Err(TreeError::InvalidLayer);
        }
        let anchor_override = self
            .openings
            .get(&root)
            .filter(|entry| {
                entry.request.seat == request.seat
                    && (live.is_some() || self.is_suspended(tree, root))
            })
            .and_then(|entry| entry.anchor_override);
        let declaration = tree.controlled_portal(root);
        let portal = declaration.flatten();
        if declaration == Some(None) {
            self.suspend(tree, occupant, request, anchor_override);
            return Err(TreeError::InvalidLayer);
        }
        let mut layer = request.layer;
        let portal_corridor = portal.and_then(|_| tree.declarative_portal_safe_corridor(root));
        let mut floating = None;
        let placement = self
            .authored_placement
            .get(&root)
            .map(|(_, placement)| *placement);
        let (destination, surface) = if let Some(spec) = portal {
            if let Some(kind) = spec.kind {
                layer.kind = kind;
            }
            layer.initial_focus = spec.initial_focus.or(layer.initial_focus);
            layer.dismiss_on_escape = spec.dismiss_on_escape.unwrap_or(layer.dismiss_on_escape);
            layer.dismiss_on_backdrop = spec
                .dismiss_on_backdrop
                .unwrap_or(layer.dismiss_on_backdrop);
            layer.dismiss_on_blur = spec.dismiss_on_blur.unwrap_or(layer.dismiss_on_blur);
            layer.dismiss_on_wheel = spec.dismiss_on_wheel.unwrap_or(layer.dismiss_on_wheel);
            layer.safe_corridor = portal_corridor.unwrap_or(layer.safe_corridor);
            floating = spec.floating;
            if let (Some(placement), Some(floating)) = (placement, &mut floating) {
                placement.apply(&mut layer, floating);
            }
            (
                PresentationDestination::PortalOverlayPlane {
                    host: spec.host,
                    seat: request.seat,
                },
                spec.host.surface(),
            )
        } else {
            (
                PresentationDestination::Surface(request.surface),
                request.surface,
            )
        };
        let source = anchor_override.or(request.anchor);
        let target = source.and_then(|anchor| anchor.target(tree, surface));
        if let Some(anchor) = target {
            if let Some(floating) = &mut floating {
                floating.target = anchor;
            } else {
                layer.placement_target = Some(anchor);
            }
        }
        let portal_host = portal.map(|spec| spec.host);
        let command = request.command.as_ref().or_else(|| {
            portal.and_then(|spec| {
                spec.command
                    .as_ref()
                    .filter(|command| command.seat() == request.seat.seat())
            })
        });
        let parent = layer
            .parent_layer
            .and_then(|node| tree.opening_id(node))
            .or_else(|| {
                if layer.anchor.is_none() && command.is_none() {
                    tree.containing_opening(surface, portal?.anchor?.node)
                } else {
                    None
                }
            });
        let typed = OpenPresentation {
            layer,
            destination,
            source: match (command, layer.anchor) {
                // A menu's value write may change its invoker's route before presentation.
                // The retained anchor can still open the menu without carrying that snapshot.
                (Some(command), Some(anchor)) if !command.is_valid_in(tree) => {
                    PresentationSource::Anchor(anchor)
                }
                (Some(command), _) => PresentationSource::CommandContext(Arc::clone(command)),
                (None, _) => PresentationSource::None,
            },
            floating,
            parent_opening: parent,
            seat: Some(request.seat),
        };
        let opening = if let Some(live) = live {
            tree.reconcile_presentation(live, typed)?
        } else {
            match tree.open_presentation(typed) {
                Ok(opening) => opening,
                Err(error) => {
                    if matches!(error, TreeError::MountOverlayLimit(_)) {
                        let _ = tree.park_layer(root);
                    }
                    return Err(error);
                }
            }
        };
        self.openings.insert(
            root,
            OverlayRequest {
                request,
                anchor_override,
                presented_surface: surface,
                surface_parent: tree.parent(surface),
                state: RequestState::Expected {
                    opening,
                    parent: tree
                        .presentation_layer(opening)
                        .and_then(|layer| tree.opening_id(layer.parent_layer?)),
                    portal_host,
                    portal_revision: tree.controlled_portal_revision(root),
                    placement_dirty: false,
                    last_point: match target {
                        Some(PlacementTarget::Point(point)) => Some(point),
                        _ => None,
                    },
                },
            },
        );
        Ok(opening)
    }

    fn suspend(
        &mut self,
        tree: &mut UiTree,
        occupant: OccupantId,
        request: FloatingRequest,
        anchor_override: Option<AnchorSource>,
    ) {
        let root = occupant.node;
        let (parent, presented_surface, surface_parent) = if let Some(entry) =
            self.openings.get(&root)
            && let Some((owner, parent)) = entry.state.owner()
            && owner == occupant
        {
            (parent, entry.presented_surface, entry.surface_parent)
        } else {
            (
                request
                    .layer
                    .parent_layer
                    .and_then(|node| tree.opening_id(node)),
                request.surface,
                tree.parent(request.surface),
            )
        };
        if self.opening(tree, root).is_some() || tree.layer_surface(root).is_none() {
            let _ = tree.park_layer(root);
        }
        self.openings.insert(
            root,
            OverlayRequest {
                request,
                anchor_override,
                presented_surface,
                surface_parent,
                state: RequestState::Suspended { occupant, parent },
            },
        );
    }

    pub(crate) fn refresh(&mut self, tree: &mut UiTree) {
        let mut changed = std::mem::take(&mut self.changed);
        changed.extend(self.openings.iter().filter_map(|(&root, entry)| {
            let refresh = match entry.state {
                RequestState::Closed(_) => false,
                RequestState::Suspended { .. } => {
                    tree.controlled_portal(root) != Some(None) && self.is_suspended(tree, root)
                }
                RequestState::Expected {
                    opening,
                    portal_revision,
                    placement_dirty,
                    last_point,
                    ..
                } => {
                    if tree.opening_id(root) != Some(opening) {
                        self.is_suspended(tree, root)
                    } else {
                        let moved = match entry.anchor_override.or(entry.request.anchor) {
                            Some(AnchorSource::Pointer { device, pointer }) => {
                                tree.pointer_position_in_for_device(
                                    entry.presented_surface,
                                    device,
                                    pointer,
                                ) != last_point
                            }
                            _ => false,
                        };
                        (placement_dirty
                            || moved
                            || portal_revision != tree.controlled_portal_revision(root))
                            && tree.presentation_seat(root).is_some()
                    }
                }
            };
            refresh.then_some(root)
        }));
        for root in changed.drain(..) {
            // An earlier replacement in this batch may have retired the parent.
            if self.opening(tree, root).is_some() || self.is_suspended(tree, root) {
                let _ = self.present(tree, self.openings[&root].request.clone());
            }
        }
        self.changed = changed;
    }

    pub(crate) fn update_layer(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        configure: impl FnOnce(&mut Layer),
    ) {
        let Some(entry) = self.openings.get(&root) else {
            return;
        };
        if self.opening(tree, root).is_none() && !self.is_suspended(tree, root) {
            return;
        }
        let mut request = entry.request.clone();
        configure(&mut request.layer);
        if request.layer != entry.request.layer {
            let _ = self.present(tree, request);
        }
    }

    pub(crate) fn forget(&mut self, root: NodeId) {
        self.openings.remove(&root);
    }

    pub(crate) fn park(&mut self, tree: &mut UiTree, root: NodeId) {
        let owned = self.opening(tree, root).is_some();
        if let Some(entry) = self.openings.get_mut(&root) {
            entry.state = RequestState::Closed(entry.state.tracked());
        }
        if owned || tree.layer_surface(root).is_none() {
            let _ = tree.park_layer(root);
        }
    }

    pub(crate) fn retire(&mut self, tree: &mut UiTree, root: NodeId) -> bool {
        let live = self.opening(tree, root);
        if let Some(entry) = self.openings.get_mut(&root) {
            entry.state = RequestState::Closed(entry.state.tracked());
        }
        live.is_some_and(|opening| tree.retire_presentation(opening))
    }

    pub(crate) fn close(&mut self, tree: &mut UiTree, root: NodeId) -> bool {
        let live = self.opening(tree, root);
        if let Some(entry) = self.openings.get_mut(&root) {
            entry.state = RequestState::Closed(entry.state.tracked());
        }
        live.is_some_and(|opening| tree.close_presentation(opening))
    }

    pub(crate) fn unregister(&mut self, tree: &mut UiTree, root: NodeId) {
        if tree.retained_opening_id(root).is_none()
            || self.tracked(root) == tree.retained_opening_id(root)
        {
            tree.unregister_layer(root);
        }
        self.forget(root);
    }
}

/// What the observer saw when the watched opening left the retained layer stack.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum OverlayExitReason {
    /// The layer has left the stack, including immediate and reduced-motion exits.
    #[default]
    Finished,
    /// Another presentation of the same content is already registered.
    Superseded,
    /// The original occupant was removed or recycled.
    Removed,
}

/// Read-only notification for one retired opening. Check the opening identity
/// before releasing any host resources shared with a later presentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayExitCompleted {
    opening: OpeningId,
    reason: OverlayExitReason,
}

impl OverlayExitCompleted {
    /// Content node of the original opening.
    pub fn root(self) -> NodeId {
        self.opening.root().node
    }
    /// Credential of the original opening, never its replacement.
    pub fn opening(self) -> OpeningId {
        self.opening
    }
    /// State observed at completion.
    pub fn reason(self) -> OverlayExitReason {
        self.reason
    }
}

/// One-shot observation of a floating presentation. Keeping the cursor with the
/// subscriber avoids accumulating notifications in runtimes without subscribers.
#[derive(Debug)]
pub struct OverlayExitObserver {
    pending: Option<OpeningId>,
}

impl OverlayExitObserver {
    /// Poll after presentation or frame settlement. Returns at most one event,
    /// without advancing motion, asking for a frame, or modifying the layer.
    pub fn take_completed(&mut self, tree: &UiTree) -> Option<OverlayExitCompleted> {
        let Self { pending } = self;
        let opening = (*pending)?;
        if tree.id() != opening.root().tree {
            return None;
        }
        let root = opening.root();
        let reason = if !root.is_live_in(tree) {
            OverlayExitReason::Removed
        } else {
            match tree.retained_opening_id(root.node) {
                Some(current) if current == opening => return None,
                Some(_) => OverlayExitReason::Superseded,
                None => OverlayExitReason::Finished,
            }
        };
        *pending = None;
        Some(OverlayExitCompleted { opening, reason })
    }
}

impl crate::BaseRuntime {
    /// Watches a live or exiting Base presentation. Capture the observer before
    /// dismissal, then poll it with the same tree after each frame.
    pub fn observe_overlay_exit(
        &self,
        tree: &UiTree,
        opening: OpeningId,
    ) -> Option<OverlayExitObserver> {
        let root = opening.root().node;
        (self.floating.tracked(root) == Some(opening)
            && tree.retained_opening_id(root) == Some(opening))
        .then_some(OverlayExitObserver {
            pending: Some(opening),
        })
    }

    /// Returns the live opening credential for a controller's floating content.
    pub fn floating_opening(&self, tree: &UiTree, content: NodeId) -> Option<OpeningId> {
        self.floating.opening(tree, content)
    }

    /// Changes the positioning reference of a live controller opening in place.
    pub fn set_floating_anchor(
        &mut self,
        tree: &mut UiTree,
        opening: OpeningId,
        anchor: AnchorSource,
    ) -> bool {
        let root = opening.root().node;
        if self.floating.opening(tree, root) != Some(opening) {
            return false;
        }
        let Some(entry) = self.floating.openings.get_mut(&root) else {
            return false;
        };
        let Some(target) = tree
            .layer_surface(root)
            .and_then(|surface| anchor.target(tree, surface))
        else {
            return false;
        };
        let update = PresentationUpdate {
            placement_target: Some(Some(target)),
            ..Default::default()
        };
        if tree.update_presentation(opening, update).is_err() {
            return false;
        }
        if let RequestState::Expected { last_point, .. } = &mut entry.state
            && let PlacementTarget::Point(point) = target
        {
            *last_point = Some(point);
        }
        entry.anchor_override = Some(anchor);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::{
        InputEvent, NodeKind,
        behaviors::{PortalClip, PortalModal, PortalSpec},
    };

    fn child(tree: &mut UiTree, parent: NodeId) -> NodeId {
        tree.spawn_child(parent, NodeKind::Box, Default::default())
            .unwrap()
    }

    fn portal(tree: &UiTree, surface: NodeId, panel: NodeId) -> PortalSpec {
        PortalSpec {
            host: tree
                .capture_portal_host(surface, panel, PortalClip::Panel, PortalModal::Local)
                .unwrap(),
            seat: tree.capture_presentation_seat(SeatId::PRIMARY),
            anchor: None,
            floating: None,
            kind: None,
            initial_focus: None,
            dismiss_on_escape: None,
            dismiss_on_backdrop: None,
            dismiss_on_blur: None,
            dismiss_on_wheel: None,
            command: None,
        }
    }

    #[test]
    fn inferred_parent_must_survive_suspension_even_when_core_reaps_first() {
        for reap_first in [false, true] {
            let mut tree = UiTree::new();
            let surface = tree.spawn(NodeKind::Box, Default::default());
            let panel = child(&mut tree, surface);
            let parent = child(&mut tree, surface);
            let anchor = child(&mut tree, parent);
            let content = child(&mut tree, surface);
            let spec = portal(&tree, surface, panel);
            let seat = spec.seat;
            let mut requests = OverlayRequests::default();
            let outer = FloatingRequest::new(surface, seat, layer(parent, LayerKind::Popover));
            let original = requests.present(&mut tree, outer.clone()).unwrap();
            tree.publish_declarative_portal(surface, content, true, Some(spec));
            let mut inner = FloatingRequest::new(surface, seat, layer(content, LayerKind::Popover));
            inner.layer.anchor = Some(anchor);
            let opening = requests.present(&mut tree, inner).unwrap();
            assert_eq!(
                tree.presentation_layer(opening).unwrap().parent_layer,
                Some(parent)
            );
            if reap_first {
                assert!(tree.remove_subtree(panel));
                assert!(tree.retained_opening_id(content).is_none());
            }
            tree.publish_declarative_portal(surface, content, true, None);
            requests.refresh(&mut tree);
            assert!(requests.is_suspended(&tree, content));
            assert!(requests.close(&mut tree, parent));
            assert!(!requests.is_suspended(&tree, content));
            let replacement = portal(&tree, surface, surface);
            tree.publish_declarative_portal(surface, content, true, Some(replacement));
            requests.refresh(&mut tree);
            assert!(tree.opening_id(content).is_none());
            assert_ne!(requests.present(&mut tree, outer).unwrap(), original);
            requests.refresh(&mut tree);
            assert!(tree.opening_id(content).is_none());
        }
    }

    #[test]
    fn refresh_recovers_a_reaped_host_after_rebinding_or_removing_the_declaration() {
        for rebind in [false, true] {
            let mut tree = UiTree::new();
            let surface = tree.spawn(NodeKind::Box, Default::default());
            let panel = child(&mut tree, surface);
            let content = child(&mut tree, surface);
            let spec = portal(&tree, surface, panel);
            let request =
                FloatingRequest::new(surface, spec.seat, layer(content, LayerKind::Popover));
            tree.publish_declarative_portal(surface, content, true, Some(spec));
            let mut requests = OverlayRequests::default();
            let original = requests.present(&mut tree, request).unwrap();
            assert!(tree.remove_subtree(panel));
            assert!(tree.retained_opening_id(content).is_none());
            let replacement = portal(&tree, surface, surface);
            if rebind {
                tree.publish_declarative_portal(surface, content, true, Some(replacement.clone()));
            } else {
                tree.retain_declarative_portals(surface, |_| false);
            }
            requests.refresh(&mut tree);
            let resumed = requests.opening(&tree, content).unwrap();
            assert_ne!(resumed, original);
            assert_eq!(
                tree.portal_host(content),
                rebind.then_some(replacement.host)
            );
            assert_eq!(tree.layer_surface(content), Some(surface));
            assert!(tree.close_presentation(resumed));
            requests.refresh(&mut tree);
            assert!(tree.opening_id(content).is_none());
        }
    }

    #[test]
    fn closing_respects_the_original_nested_input_surface_and_portal_destination() {
        let mut tree = UiTree::new();
        let outer = tree.spawn(NodeKind::Box, Default::default());
        let nested = child(&mut tree, outer);
        let trigger = child(&mut tree, nested);
        let content = child(&mut tree, nested);
        let _ = tree.dispatch(nested, InputEvent::WindowFocus(true), Default::default());
        assert_eq!(tree.interaction_root(trigger), nested);
        let spec = portal(&tree, outer, outer);
        let request = FloatingRequest::new(nested, spec.seat, layer(content, LayerKind::Popover));
        let mut requests = OverlayRequests::default();
        requests.present(&mut tree, request.clone()).unwrap();
        assert!(requests.close(&mut tree, content));
        assert_eq!(requests.surface(&tree, trigger, Some(content)), nested);
        tree.publish_declarative_portal(outer, content, true, Some(spec));
        requests.present(&mut tree, request).unwrap();
        assert_eq!(requests.surface(&tree, trigger, Some(content)), outer);
        assert!(requests.close(&mut tree, content));
        assert_eq!(requests.previous_surface(content), Some(outer));
        assert_eq!(requests.surface(&tree, trigger, Some(content)), nested);
    }

    #[test]
    fn unchanged_portals_skip_refresh_until_the_corridor_or_spec_changes() {
        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, Default::default());
        let content = child(&mut tree, surface);
        let mut spec = portal(&tree, surface, surface);
        let request = FloatingRequest::new(surface, spec.seat, layer(content, LayerKind::Popover));
        tree.publish_declarative_portal(surface, content, true, Some(spec.clone()));
        let mut requests = OverlayRequests::default();
        let opening = requests.present(&mut tree, request).unwrap();
        tree.publish_declarative_portal(surface, content, true, Some(spec.clone()));
        requests.refresh(&mut tree);
        assert_eq!(requests.changed.capacity(), 0);
        let corridor = !tree.presentation_layer(opening).unwrap().safe_corridor;
        tree.publish_declarative_portal_with_corridor(
            surface,
            content,
            true,
            Some(spec.clone()),
            Some(corridor),
        );
        requests.refresh(&mut tree);
        assert_eq!(
            tree.presentation_layer(opening).unwrap().safe_corridor,
            corridor
        );
        let escape = !tree.presentation_layer(opening).unwrap().dismiss_on_escape;
        spec.dismiss_on_escape = Some(escape);
        tree.publish_declarative_portal_with_corridor(
            surface,
            content,
            true,
            Some(spec),
            Some(corridor),
        );
        requests.refresh(&mut tree);
        assert_eq!(
            tree.presentation_layer(opening).unwrap().dismiss_on_escape,
            escape
        );
    }
}
