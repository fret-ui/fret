use crate::tree::NodeCapabilities as Caps;
use rustc_hash::FxHashSet;
use slotmap::SparseSecondaryMap;

use fret_render::{Affine2d, BlendMode, ClipBox, ClipPolygon, PixelSnap, Rect};
use smallvec::SmallVec;

use crate::behaviors::PortalPaintSpace;
use crate::runtime::{ExitSnapshotId, ExitingSnapshotQueue};
use crate::{
    FlipMode, NodeId, NodeKind, OccupantId, PseudoState, UiTree,
    spatial::{FlipProjection, RouteClip, TransformSpace},
};

/// Presentation of a retained controller panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelPresence {
    /// Participates in flow. A controller can interpolate its visible extent.
    InFlowReveal,
    /// Withdraws interaction and retains the outgoing paint for the authored exit.
    ExitPaint,
    /// Withdraws paint and interaction while optionally reserving its layout slot.
    Park {
        /// Keeps the outgoing panel's slot in flow during hover-reflow pause.
        reserve_layout: bool,
    },
}

/// The occupant and transition generation owning the retained exit paint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelExit {
    owner: OccupantId,
    epoch: u64,
}

#[derive(Debug, Clone)]
pub(crate) enum FrozenPortalClipShape {
    Box(ClipBox, Option<PixelSnap>),
    Polygon(ClipPolygon),
}

#[derive(Debug, Clone)]
pub(crate) struct FrozenPortalClip {
    pub(crate) world: TransformSpace,
    pub(crate) shape: FrozenPortalClipShape,
}

#[derive(Debug)]
struct FrozenLayer {
    bounds: Rect,
    portal_space: Option<PortalPaintSpace>,
    modal_space: Option<PortalPaintSpace>,
    ancestor_clips: SmallVec<[FrozenPortalClip; 2]>,
}

#[derive(Debug, Clone, Copy)]
struct FrozenExitFlip {
    offset: [f32; 2],
    size: [f32; 2],
    mode: FlipMode,
}

impl FrozenExitFlip {
    fn project(self, layout: Rect) -> FlipProjection {
        FlipProjection {
            bounds: Rect::new(
                layout.x + self.offset[0],
                layout.y + self.offset[1],
                self.size[0],
                self.size[1],
            ),
            mode: self.mode,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PopLayoutAnchor {
    /// Scroll-compensated surface origin captured immediately before flow detachment.
    pre_surface_origin: [f32; 2],
    /// Owning layout surface so sibling surfaces never consume this anchor.
    surface: NodeId,
    /// True once the owning surface's full post-detachment layout + scroll-anchor restore settles.
    compensated: bool,
}

#[derive(Debug, Default)]
pub(super) struct ExitSnapshots {
    queue: Option<ExitingSnapshotQueue<OccupantId>>,
    parked: FxHashSet<NodeId>,
    tickets: SparseSecondaryMap<NodeId, ExitSnapshotId>,
    roots: SparseSecondaryMap<NodeId, Option<Rect>>,
    pop_anchors: SparseSecondaryMap<NodeId, PopLayoutAnchor>,
    frozen_flips: SparseSecondaryMap<NodeId, FrozenExitFlip>,
    ancestor_flips: SparseSecondaryMap<NodeId, Affine2d>,
    layers: SparseSecondaryMap<NodeId, FrozenLayer>,
    walk: Vec<(NodeId, usize)>,
    revoked_routes: FxHashSet<NodeId>,
}

impl UiTree {
    #[cfg(debug_assertions)]
    pub(crate) fn exit_retired(&self, id: NodeId) -> bool {
        !self.exit_snapshots.parked.contains(&id)
            && !self.exit_snapshots.tickets.contains_key(id)
            && !self.exit_snapshots.roots.contains_key(id)
            && !self.exit_snapshots.pop_anchors.contains_key(id)
            && !self.exit_snapshots.frozen_flips.contains_key(id)
            && !self.exit_snapshots.ancestor_flips.contains_key(id)
            && !self.exit_snapshots.layers.contains_key(id)
    }

    pub(crate) const EXIT_ALPHA_FLOOR: f32 = 1.0 / 255.0;

    pub(crate) fn exit_alpha_factor(&self, node: NodeId) -> Option<f32> {
        let flags = self.styles.flags.get(node)?;
        (self.layer_blend_mode(node) == BlendMode::SrcOver && self.layer_effect(node).is_none())
            .then(|| flags.opacity.clamp(0.0, 1.0))
    }

    pub(crate) fn exit_subtree_respects_alpha(
        &self,
        root: NodeId,
        pending: &mut Vec<NodeId>,
    ) -> bool {
        pending.push(root);
        while let Some(node) = pending.pop() {
            if !self.eligibility(node).is_painted() {
                continue;
            }
            if self.exit_alpha_factor(node).is_none()
                || matches!(
                    self.kind(node),
                    Some(NodeKind::RenderSlot { .. } | NodeKind::Custom { .. })
                )
            {
                pending.clear();
                return false;
            }
            pending.extend_from_slice(self.children(node));
        }
        true
    }

    /// Updates panel presence for its current occupant, returning the ticket for a retained exit.
    pub fn set_panel_presence(
        &mut self,
        owner: OccupantId,
        presence: PanelPresence,
    ) -> Option<PanelExit> {
        if !owner.is_live_in(self) {
            return None;
        }
        let id = owner.node;
        let in_flow = matches!(
            presence,
            PanelPresence::Park {
                reserve_layout: true
            }
        );
        let changed = if in_flow {
            self.note(id, Caps::PARKED_PANEL);
            self.parked_panels.insert(id, owner.epoch) != Some(owner.epoch)
        } else {
            self.parked_panels.remove(id).is_some()
        };
        self.set_control_hidden(
            id,
            matches!(
                presence,
                PanelPresence::Park {
                    reserve_layout: false
                }
            ),
        );
        if changed {
            self.scroll_changes.topology_changed();
            if in_flow {
                self.on_lifecycle_transition(crate::lifecycle::Transition::NodeHidden(id));
            } else if presence != PanelPresence::ExitPaint {
                self.sync_shared_element_visibility_in(id);
            }
            self.sync_item_group_for_child(id);
            self.style_changed(id, super::PAINT_A11Y | super::DirtyFlags::HIT, true, true);
        }
        if presence == PanelPresence::ExitPaint && self.start_exit(id) {
            return Some(PanelExit {
                owner,
                epoch: self.transition_epoch(id)?,
            });
        }
        None
    }

    /// Releases a finished exit for reuse. A stale ticket cannot affect the current occupant.
    pub fn settle_panel_exit(&mut self, ticket: PanelExit) -> bool {
        if ticket.owner.is_live_in(self)
            && self.transition_epoch(ticket.owner.node) == Some(ticket.epoch)
        {
            let id = ticket.owner.node;
            self.clear_completed_exit(id);
            self.transition_epoch(id) != Some(ticket.epoch)
        } else {
            true
        }
    }

    /// Revokes an outgoing panel's exit before revealing or releasing the slot.
    pub fn cancel_panel_exit(&mut self, ticket: PanelExit) {
        if ticket.owner.is_live_in(self)
            && self.transition_epoch(ticket.owner.node) == Some(ticket.epoch)
        {
            self.cancel_exit(ticket.owner.node);
        }
    }

    pub(crate) fn panel_parked_in_flow(&self, id: NodeId) -> bool {
        self.parked_panels
            .get(id)
            .is_some_and(|&epoch| self.occupant_epoch(id) == Some(epoch))
    }

    /// The clipped slot geometry of a panel parked with layout reserved.
    pub fn parked_panel_bounds(&self, owner: OccupantId) -> Option<Rect> {
        (owner.is_live_in(self) && self.panel_parked_in_flow(owner.node))
            .then(|| self.visible_rect(owner.node, self.bounds(owner.node)?))?
    }

    /// Reserves the mount's maximum number of simultaneous explicit and declarative exit roots.
    /// Configure the limit once, before starting snapshots.
    pub fn reserve_exit_snapshots(&mut self, limit: usize) -> bool {
        if self.exit_snapshots.queue.is_some() || !self.exit_snapshots.roots.is_empty() {
            return false;
        }
        if self.exit_snapshots.roots.try_reserve(limit).is_err()
            || self.exit_snapshots.tickets.try_reserve(limit).is_err()
        {
            return false;
        }
        self.exit_snapshots.queue = ExitingSnapshotQueue::with_limit(limit);
        self.exit_snapshots.queue.is_some()
    }

    /// Retains the last presentation of a branch while its exit tracks settle.
    /// Saturation settles the oldest root first. With a zero limit or reduced motion,
    /// the branch retires immediately without issuing a ticket. Otherwise the owner
    /// reports remaining tracks for reclamation at the next frame boundary.
    pub fn begin_exit_snapshot(
        &mut self,
        root: NodeId,
        active_tracks: u32,
    ) -> Option<ExitSnapshotId> {
        let occupant = self.occupant_id(root)?;
        if active_tracks == 0
            || self.is_exiting_subtree(root)
            || self
                .exit_snapshots
                .roots
                .keys()
                .any(|node| self.is_lexically_within(node, root))
        {
            return None;
        }
        self.exit_snapshots.queue.as_ref()?;
        if self.exit_disabled() || self.reduced_motion() {
            let _ = self.remove_subtree(root);
            return None;
        }
        let id = self.admit_exit(occupant, active_tracks)?;
        self.note(root, Caps::EXIT);
        self.exit_snapshots.tickets.insert(root, id);
        self.set_pseudo_state(root, PseudoState::EXITING | PseudoState::ENDING, true);
        // NodeExiting can synchronously admit an associated floating presentation.
        (occupant.is_live_in(self)
            && self.exit_snapshots.tickets.get(root) == Some(&id)
            && self.is_exit_snapshot_root(root)
            && self.pseudo_state(root).contains(PseudoState::EXITING)
            && self.exit_snapshots.queue.as_ref()?.contains(id))
        .then_some(id)
    }

    /// True while a displaced reusable root awaits its owner's reap or reversal.
    #[doc(hidden)]
    pub fn exit_awaiting_reap(&self, root: NodeId) -> bool {
        self.exit_snapshots.parked.contains(&root)
    }

    pub(crate) fn exit_admission_current(&self, id: NodeId) -> bool {
        self.pseudo_state(id).contains(PseudoState::EXITING)
            && (self.exit_snapshots.queue.is_none()
                || self.exit_disabled()
                || self.reduced_motion()
                || self.is_exiting_snapshot(id))
    }

    pub(crate) fn exit_disabled(&self) -> bool {
        self.exit_snapshots
            .queue
            .as_ref()
            .is_some_and(ExitingSnapshotQueue::disabled)
    }

    fn admit_exit(&mut self, occupant: OccupantId, tracks: u32) -> Option<ExitSnapshotId> {
        let mut displaced = None;
        let id = self
            .exit_snapshots
            .queue
            .as_mut()?
            .push_with_retirement(occupant, tracks, |id, old| displaced = Some((id, old)))
            .ok()?;
        if let Some((ticket, old)) = displaced {
            self.retire_displaced_exit(ticket, old);
        }
        // Retirement may close attached layers and re-enter admission. An
        // intervening eviction must never hand its revoked ID to the caller.
        if !occupant.is_live_in(self) {
            self.exit_snapshots
                .queue
                .as_mut()?
                .retain(|ticket, _| ticket != id);
            return None;
        }
        self.exit_snapshots
            .queue
            .as_ref()?
            .contains(id)
            .then_some(id)
    }

    fn retire_displaced_exit(&mut self, ticket: ExitSnapshotId, owner: OccupantId) {
        if !owner.is_live_in(self) {
            return;
        }
        let root = owner.node;
        if let Some(&current) = self.exit_snapshots.tickets.get(root) {
            if current == ticket {
                self.exit_snapshots.tickets.remove(root);
                let _ = self.remove_subtree(root);
            }
            return;
        }
        if !self.is_exit_snapshot_root(root) {
            return;
        }
        // The mount owns reusable branches. Keep the completion epoch until its
        // ordinary reap/reopen pass, but release all frozen presentation state now.
        self.walk_exit_presentation(root, |tree, id| tree.fast_forward_exit_motion(id));
        if self.is_exit_snapshot_root(root) {
            self.thaw_exit_presentation(root);
            self.exit_snapshots.parked.insert(root);
            self.set_slot_hidden(root, true);
        }
    }

    pub(crate) fn settle_budgeted_exits(&mut self) {
        while let Some((ticket, owner)) = self
            .exit_snapshots
            .queue
            .as_mut()
            .and_then(ExitingSnapshotQueue::pop_oldest)
        {
            self.retire_displaced_exit(ticket, owner);
        }
    }

    /// Reports the authoritative active track count for an explicit exit.
    pub fn set_exit_snapshot_remaining_tracks(
        &mut self,
        id: ExitSnapshotId,
        remaining: u32,
    ) -> bool {
        self.exit_snapshots
            .queue
            .as_mut()
            .is_some_and(|queue| queue.set_remaining_tracks(id, remaining))
    }

    /// Reopens an explicit snapshot in place and revokes its old completion ticket.
    pub fn cancel_exit_snapshot(&mut self, id: ExitSnapshotId) -> bool {
        let root = self
            .exit_snapshots
            .tickets
            .iter()
            .find_map(|(root, &ticket)| (ticket == id).then_some(root));
        let Some(root) = root else {
            return false;
        };
        self.cancel_exit(root);
        true
    }

    /// Whether this node or a lexical ancestor is retained in an exit presentation.
    pub fn is_exiting_snapshot(&self, id: NodeId) -> bool {
        !self.exit_snapshots.roots.is_empty()
            && std::iter::successors(Some(id), |&node| self.parent(node))
                .any(|node| self.is_exit_snapshot_root(node))
    }

    /// Whether this node or a lexical ancestor is retained by an explicit `begin_exit_snapshot` ticket.
    pub(crate) fn in_explicit_exit_snapshot(&self, id: NodeId) -> bool {
        !self.exit_snapshots.tickets.is_empty()
            && std::iter::successors(Some(id), |&node| self.parent(node))
                .any(|node| self.exit_snapshots.tickets.contains_key(node))
    }

    /// Tests the node itself when admitting a change to its ancestor chain.
    #[doc(hidden)]
    pub fn is_exit_snapshot_root(&self, id: NodeId) -> bool {
        self.exit_snapshots.roots.contains_key(id)
    }

    /// Frozen layout-space bounds for an exit presentation root or its separately presented portal.
    pub fn exit_snapshot_bounds(&self, id: NodeId) -> Option<Rect> {
        self.exit_snapshots
            .roots
            .get(id)
            .and_then(|bounds| *bounds)
            .or_else(|| self.exit_snapshots.layers.get(id).map(|layer| layer.bounds))
    }

    pub(crate) fn exit_snapshot_portal_space(&self, id: NodeId) -> Option<PortalPaintSpace> {
        self.exit_snapshots.layers.get(id)?.portal_space
    }

    pub(crate) fn exit_snapshot_portal_modal_space(&self, id: NodeId) -> Option<PortalPaintSpace> {
        self.exit_snapshots.layers.get(id)?.modal_space
    }

    pub(crate) fn exit_snapshot_portal_clips(&self, id: NodeId) -> &[FrozenPortalClip] {
        self.exit_snapshots
            .layers
            .get(id)
            .map_or(&[], |layer| layer.ancestor_clips.as_slice())
    }

    pub(crate) fn has_explicit_exit_snapshot(&self, root: NodeId) -> bool {
        self.exit_snapshots.tickets.contains_key(root)
    }

    pub(crate) fn is_lexically_within(&self, node: NodeId, root: NodeId) -> bool {
        std::iter::successors(Some(node), |&node| self.parent(node)).any(|node| node == root)
    }

    pub(crate) fn has_frozen_exit_transforms(&self) -> bool {
        !self.exit_snapshots.frozen_flips.is_empty()
            || !self.exit_snapshots.ancestor_flips.is_empty()
    }

    pub(crate) fn frozen_exit_flip(&self, id: NodeId, layout: Rect) -> Option<FlipProjection> {
        (layout.width > 0.0 && layout.height > 0.0)
            .then(|| self.exit_snapshots.frozen_flips.get(id).copied())?
            .map(|frozen| frozen.project(layout))
    }

    pub(crate) fn exit_snapshot_ancestor_flip(&self, id: NodeId) -> Option<Affine2d> {
        self.exit_snapshots.ancestor_flips.get(id).copied()
    }

    fn exit_surface_root(&self, mut id: NodeId) -> NodeId {
        let mut remaining = self.len().saturating_add(self.layers.len());
        while remaining > 0 {
            remaining -= 1;
            if let Some(surface) = self.layers.surface(id)
                && surface != id
            {
                id = surface;
                continue;
            }
            if let Some(parent) = self.parent(id) {
                id = parent;
                continue;
            }
            break;
        }
        id
    }

    /// Detaches an outgoing controller panel from layout flow on frame 0 (`popLayout`)
    /// while pinning its visual exit snapshot at its live pre-exit surface origin.
    pub fn begin_pop_layout_exit(&mut self, owner: OccupantId) -> Option<PanelExit> {
        if !owner.is_live_in(self) || self.is_exiting_snapshot(owner.node) {
            return None;
        }
        let surface = self.exit_surface_root(owner.node);
        let pre_surface_origin = self
            .last_exit_bounds(owner.node)
            .and_then(|bounds| self.measure_exit_surface_origin(owner.node, bounds));
        let ticket = self.set_panel_presence(owner, PanelPresence::ExitPaint)?;
        if let Some(pre_surface_origin) = pre_surface_origin {
            self.note(owner.node, Caps::EXIT);
            self.exit_snapshots.pop_anchors.insert(
                owner.node,
                PopLayoutAnchor {
                    pre_surface_origin,
                    surface,
                    compensated: false,
                },
            );
        }
        Some(ticket)
    }

    /// Starts a keyed-loop `popLayout` branch exit atomically: freezes `root` at its
    /// live FLIP-shifted bounds and detaches it from Taffy layout before starting inner
    /// `participants` exit timelines so surviving siblings reflow on frame 0.
    #[doc(hidden)]
    pub fn begin_pop_layout_branch_exit(
        &mut self,
        root: NodeId,
        participants: &[NodeId],
        held: bool,
    ) -> bool {
        if self.kind(root).is_none() {
            return false;
        }
        let held = held && !self.exit_disabled() && !self.reduced_motion();
        let has_root_participant = participants.contains(&root);
        if has_root_participant {
            let mut running = held;
            running |= self.start_branch_exit(root);
            if self.exit_awaiting_reap(root) || self.kind(root).is_none() {
                return false;
            }
            for &node in participants.iter().rev() {
                if node != root {
                    running |= self.start_branch_exit(node);
                }
            }
            if running && !self.pseudo_state(root).contains(PseudoState::EXITING) {
                self.set_pseudo_state(root, PseudoState::EXITING | PseudoState::ENDING, true);
            }
            return running || self.retain_exit_delivery(root, participants);
        }
        let can_run = held
            || participants
                .iter()
                .any(|&node| self.can_start_exit_motion(node));
        if !can_run {
            return false;
        }
        let was_exiting = self.pseudo_state(root).contains(PseudoState::EXITING);
        if !was_exiting {
            self.set_pseudo_state(root, PseudoState::EXITING | PseudoState::ENDING, true);
        }
        if !self.exit_admission_current(root) {
            return false;
        }
        let mut running = held;
        for &node in participants.iter().rev() {
            running |= self.start_branch_exit(node);
        }
        running |= self.retain_exit_delivery(root, participants);
        if !running && !was_exiting {
            self.set_pseudo_state(root, PseudoState::EXITING | PseudoState::ENDING, false);
        }
        running
    }

    // A synchronous exit has no visual lease. Keep only the hidden logical
    // route while the shared frame budget delays terminal business actions.
    fn retain_exit_delivery(&mut self, root: NodeId, participants: &[NodeId]) -> bool {
        if !participants
            .iter()
            .any(|&id| self.has_pending_exit_markers(id))
        {
            return false;
        }
        self.thaw_exit_presentation(root);
        self.exit_snapshots.parked.insert(root);
        self.set_slot_hidden(root, true);
        true
    }

    /// Post-layout compensation for `popLayout` exit snapshots: shifts pinned exit boxes
    /// whenever ancestor scroll clamping or scroll-anchor restore moved the visual surface origin.
    /// Scoped to `scope_surface` (`None` matches all surfaces). Only marks `compensated = true`
    /// when `finalize` is set after scroll-anchor restore completes.
    pub(crate) fn compensate_pop_layout_exits(
        &mut self,
        scope_surface: Option<NodeId>,
        finalize: bool,
    ) {
        if self.exit_snapshots.pop_anchors.is_empty() {
            return;
        }
        let mut shifted = false;
        let mut updates = smallvec::SmallVec::<[(NodeId, [f32; 2]); 4]>::new();
        for (root, anchor) in &self.exit_snapshots.pop_anchors {
            if anchor.compensated || scope_surface.is_some_and(|surface| anchor.surface != surface)
            {
                continue;
            }
            let Some(Some(bounds)) = self.exit_snapshots.roots.get(root) else {
                updates.push((root, [0.0; 2]));
                continue;
            };
            let Some(post) = self.measure_exit_surface_origin(root, *bounds) else {
                updates.push((root, [0.0; 2]));
                continue;
            };
            let delta = [
                anchor.pre_surface_origin[0] - post[0],
                anchor.pre_surface_origin[1] - post[1],
            ];
            updates.push((root, delta));
        }
        for (root, [dx, dy]) in updates {
            if finalize && let Some(anchor) = self.exit_snapshots.pop_anchors.get_mut(root) {
                anchor.compensated = true;
            }
            if dx.is_finite()
                && dy.is_finite()
                && (dx.abs() > 1e-4 || dy.abs() > 1e-4)
                && let Some(Some(rect)) = self.exit_snapshots.roots.get_mut(root)
            {
                *rect = rect.translated([dx, dy]);
                if let Some(affine) = self.exit_snapshots.ancestor_flips.get_mut(root) {
                    *affine = Affine2d::translation([dx, dy])
                        .compose(*affine)
                        .compose(Affine2d::translation([-dx, -dy]));
                }
                self.mark_subtree_paint(root);
                self.invalidate_hit_band_path(root);
                shifted = true;
            }
        }
        if shifted {
            self.invalidate_affines();
        }
    }

    fn measure_exit_surface_origin(&self, root: NodeId, bounds: Rect) -> Option<[f32; 2]> {
        let mut origin = [bounds.x, bounds.y];
        for ancestor in self.ancestors(root).skip(1) {
            let scroll = self.visual_scroll_offset(ancestor);
            origin[0] -= scroll[0];
            origin[1] -= scroll[1];
            if self.layers.is_layer_root(ancestor) {
                break;
            }
        }
        origin.into_iter().all(f32::is_finite).then_some(origin)
    }

    pub(crate) fn freeze_exit_presentation(&mut self, root: NodeId) {
        if self
            .parent(root)
            .is_some_and(|parent| self.is_exiting_snapshot(parent))
        {
            return;
        }
        if self.exit_snapshots.queue.is_some() && !self.has_explicit_exit_snapshot(root) {
            let Some(occupant) = self.occupant_id(root) else {
                return;
            };
            if self.reduced_motion() || self.admit_exit(occupant, 1).is_none() {
                return;
            }
        }
        self.capture_exiting_shared_elements(root);
        let bounds = self.last_exit_bounds(root);
        let surface = self.exit_surface_root(root);
        // Freeze active ancestor and subtree FLIP visual transforms before retiring live tracks
        // so exiting snapshots hold their exact live frame-0 projection (translation & scale).
        if let Some(ancestor_flip) = self.ancestor_flip_affine(root) {
            self.note(root, Caps::EXIT);
            self.exit_snapshots
                .ancestor_flips
                .insert(root, ancestor_flip);
        }
        if self.motion.flips.running() {
            self.walk_exit_presentation(root, |tree, node| {
                if let Some(node_bounds) = tree.bounds(node)
                    && let Some((offset, size, mode)) =
                        tree.motion.flips.frozen_snapshot(node, node_bounds)
                {
                    tree.note(node, Caps::EXIT);
                    tree.exit_snapshots
                        .frozen_flips
                        .insert(node, FrozenExitFlip { offset, size, mode });
                }
            });
        }
        self.retire_subtree_flips(&[root]);
        self.freeze_paint_for_exit(root);
        // Capture the portal projection before withdrawing the opener's eligibility.
        for layer in self.layers.paint_order() {
            let id = layer.root;
            if !self.is_lexically_within(id, root) || self.exit_snapshots.layers.contains_key(id) {
                continue;
            }
            let Some(bounds) = self.last_exit_bounds(id) else {
                continue;
            };
            // Placement already sampled the portal and its host. The opener may have
            // lost interaction when the containing branch entered exit.
            let portal_space = self.portal_paint_space(id);
            let modal_space = self.portal_modal_paint_space(id);
            let mut ancestor_clips = SmallVec::new();
            let clip_panel = portal_space
                .filter(|space| space.panel_clip.is_some())
                .and_then(|space| space.host_panel)
                .or_else(|| modal_space.and_then(|space| space.host_panel));
            if let Some(panel) = clip_panel {
                let _ = self.visit_route_clips(panel, true, &|_| false, &mut |clip, world| {
                    if !clip.is_axis_aligned_rect(world) {
                        let shape = match clip {
                            RouteClip::Box(box_clip, snap) => {
                                FrozenPortalClipShape::Box(box_clip, snap)
                            }
                            RouteClip::Polygon(poly) => {
                                FrozenPortalClipShape::Polygon(poly.clone())
                            }
                        };
                        ancestor_clips.push(FrozenPortalClip { world, shape });
                    }
                    Some(())
                });
            }
            self.note(id, Caps::EXIT);
            self.exit_snapshots.layers.insert(
                id,
                FrozenLayer {
                    bounds,
                    portal_space,
                    modal_space,
                    ancestor_clips,
                },
            );
        }
        self.note(root, Caps::EXIT);
        self.exit_snapshots.roots.insert(root, bounds);
        if !self.layers.is_layer_root(root)
            && let Some(bounds) = bounds
            && let Some(pre_surface_origin) = self.measure_exit_surface_origin(root, bounds)
        {
            self.exit_snapshots.pop_anchors.insert(
                root,
                PopLayoutAnchor {
                    pre_surface_origin,
                    surface,
                    compensated: false,
                },
            );
        }
        self.scroll_changes.topology_changed();
        let mut revoked = (self.has_explicit_exit_snapshot(root) && self.has_input_output())
            .then(|| std::mem::take(&mut self.exit_snapshots.revoked_routes));
        self.walk_exit_presentation(root, |tree, node| {
            if let Some(revoked) = &mut revoked {
                revoked.insert(node);
            }
            if tree.corner_radius_mode(node) != crate::CornerRadiusMode::Explicit
                && !tree.frozen_corners.contains_key(node)
            {
                tree.note(node, Caps::PAINT);
                tree.frozen_corners
                    .insert(node, tree.resolved_corners(node));
                tree.frozen_corner_smoothing
                    .insert(node, tree.resolved_corner_smoothing(node));
            }
            tree.freeze_typography_for_exit(node);
            tree.exclude_exiting_snapshot_from_layout(node);
            tree.mark_subtree_paint(node);
            tree.invalidate_hit_band_path(node);
            tree.clear_semantic_announcement_for_exit(node);
            tree.mark_semantics(node);
            if tree.layers.is_layer_root(node) {
                if node != root {
                    tree.invalidate_command_scope(node);
                }
                if let Some(parent) = tree.state_parent(node) {
                    tree.mark_semantics(parent);
                }
            }
        });
        if let Some(mut revoked) = revoked {
            self.retire_recycled_output(&revoked);
            revoked.clear();
            self.exit_snapshots.revoked_routes = revoked;
        }
        self.invalidate_paint_order();
        self.invalidate_affines();
    }

    pub(crate) fn thaw_exit_presentation(&mut self, root: NodeId) {
        self.retire_exit_ticket(root);
        if self.exit_snapshots.parked.remove(&root) {
            self.set_slot_hidden(root, false);
        }
        self.revoke_exiting_shared_elements(root);
        self.exit_snapshots.pop_anchors.remove(root);
        self.exit_snapshots.ancestor_flips.remove(root);
        if self.exit_snapshots.roots.remove(root).is_none() {
            return;
        }
        self.scroll_changes.topology_changed();
        self.thaw_paint_for_exit(root);
        self.walk_exit_presentation(root, |tree, node| {
            if tree.is_exiting_snapshot(node) {
                return;
            }
            tree.exit_snapshots.frozen_flips.remove(node);
            tree.exit_snapshots.layers.remove(node);
            tree.frozen_corners.remove(node);
            tree.frozen_corner_smoothing.remove(node);
            tree.thaw_typography_for_exit(node);
            if node != root {
                tree.sync_item_group_for_child(node);
            }
            tree.restore_exiting_snapshot_to_layout(node);
            tree.mark_subtree_paint(node);
            tree.invalidate_hit_band_path(node);
            tree.mark_semantics(node);
            if tree.layers.is_layer_root(node)
                && let Some(parent) = tree.state_parent(node)
            {
                tree.mark_semantics(parent);
            }
        });
        self.rotate_semantic_ids(root);
        self.refresh_theme_subtree_if_used(root);
        self.invalidate_paint_order();
        self.invalidate_affines();
    }

    fn last_exit_bounds(&self, root: NodeId) -> Option<Rect> {
        // Fresh nodes have a default box before layout or manual bounds publication.
        self.bounds(root)
            .filter(|bounds| *bounds != Rect::default() || self.layout_view(root).is_some())
    }

    fn walk_exit_presentation(&mut self, root: NodeId, mut enter: impl FnMut(&mut Self, NodeId)) {
        let mut stack = std::mem::take(&mut self.exit_snapshots.walk);
        enter(self, root);
        stack.push((root, 0));
        while let Some((node, child)) = stack.last_mut() {
            if let Some(&id) = self.children(*node).get(*child) {
                *child += 1;
                enter(self, id);
                stack.push((id, 0));
            } else {
                stack.pop();
            }
        }
        self.exit_snapshots.walk = stack;
    }

    pub(crate) fn forget_frozen_layer(&mut self, root: NodeId) {
        self.exit_snapshots.layers.remove(root);
    }

    pub(super) fn forget_exit_presentation(&mut self, root: NodeId) {
        self.exit_snapshots.parked.remove(&root);
        let removed = self.exit_snapshots.roots.remove(root).is_some();
        self.exit_snapshots.pop_anchors.remove(root);
        self.exit_snapshots.frozen_flips.remove(root);
        self.exit_snapshots.ancestor_flips.remove(root);
        self.forget_frozen_layer(root);
        self.retire_exit_ticket(root);
        if removed {
            self.invalidate_paint_order();
        }
    }

    pub(crate) fn retire_exit_ticket(&mut self, root: NodeId) {
        self.exit_snapshots.tickets.remove(root);
        if let Some(queue) = &mut self.exit_snapshots.queue {
            queue.retain(|_, owner| owner.node != root);
        }
    }

    pub(super) fn reclaim_exit_snapshots(&mut self) {
        // Never hold the queue borrow during subtree retirement. Closing attached
        // layers can revoke other tickets or initiate fresh exits synchronously.
        while let Some((id, owner)) = self
            .exit_snapshots
            .queue
            .as_mut()
            .and_then(|queue| queue.reclaim_finished_with_ids().next())
        {
            if self.exit_snapshots.tickets.get(owner.node) == Some(&id) {
                self.retire_displaced_exit(id, owner);
            }
        }
    }
}
