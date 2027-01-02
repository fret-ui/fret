use crate::tree::NodeCapabilities as Caps;
use std::sync::{Arc, Weak};

use fret_render::{ClipBox, Homography2d, Rect};

use super::{
    FloatingSpec, Layer, LayerKind, OpenLayer, PlacementStatus, PlacementTarget, PresentationSeat,
    authored_within,
};
use crate::{
    CommandContext, NodeId, OccupantId, TreeError, UiTree, UiValue, spatial::TransformSpace,
};

/// Effective coordinate space and ancestor-intersected clip geometry for a live or exiting portal.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PortalPaintSpace {
    pub(crate) world: TransformSpace,
    pub(crate) panel_clip: Option<ClipBox>,
    pub(crate) surface_clip: Option<Rect>,
    pub(crate) host_panel: Option<NodeId>,
}

/// Clipping boundary for a portal's presented content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentationClip {
    /// Clips to the portal panel as well as the presenting surface.
    Panel,
    /// Clips to the presenting surface, allowing content to extend beyond the panel.
    Surface,
    /// Applies no additional portal or surface clipping.
    None,
}

/// Clipping boundary selected for a portal host.
pub use PresentationClip as PortalClip;

/// Interaction extent of a modal opened through a portal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortalModal {
    /// Confines modal blocking to the host panel.
    Local,
    /// Extends modal blocking to the presenting surface.
    Surface,
    /// Disables modal blocking and scrim rendering for portals hosted here.
    None,
}

/// Coordinate space selected for a portal host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PortalSpace {
    /// Surface-local coordinates.
    #[default]
    Surface,
    /// Portal-host local coordinates.
    Local,
    /// Inherit enclosing transform space.
    Transformed,
    /// World/root coordinates.
    World,
}

/// A generation-stamped destination on one presenting surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortalHost {
    surface: OccupantId,
    panel: OccupantId,
    clip: PortalClip,
    modal: PortalModal,
    space: PortalSpace,
}

impl PortalHost {
    /// Returns the retained panel node that supplies the portal coordinate space.
    pub fn panel(self) -> NodeId {
        self.panel.node
    }

    /// Returns the clipping boundary configured for this portal host.
    pub const fn clip(self) -> PortalClip {
        self.clip
    }

    /// Returns the modal interaction extent configured for this portal host.
    pub const fn modal(self) -> PortalModal {
        self.modal
    }

    /// Returns the coordinate space configured for this portal host.
    pub const fn space(self) -> PortalSpace {
        self.space
    }

    /// Selects the coordinate space for this portal host.
    #[must_use]
    pub const fn with_space(mut self, space: PortalSpace) -> Self {
        self.space = space;
        self
    }

    /// Checks that both occupants still present on the same surface in a live mount.
    pub fn is_live(self, tree: &UiTree) -> bool {
        self.surface.is_live_in(tree)
            && self.panel.is_live_in(tree)
            && tree.is_available(self.surface.node)
            && tree.is_available(self.panel.node)
            && tree.anchor_presents_on(self.surface.node, self.panel())
            && tree.interaction_mount_live(self.panel())
    }

    /// Returns the surface that presents the host panel.
    pub fn surface(self) -> NodeId {
        self.surface.node
    }

    pub(super) fn admits(self, tree: &UiTree, node: NodeId) -> bool {
        tree.anchor_presents_on(self.surface.node, node) && self.admits_owner(tree, node)
    }

    fn admits_owner(self, tree: &UiTree, node: NodeId) -> bool {
        tree.same_interaction_mount(self.panel(), node)
            && tree.command_scope_owner(self.panel()) == tree.command_scope_owner(node)
            && tree.interaction_mount_live(node)
    }
}

/// A mounted declarative portal's resolved destination and authored presentation policy.
#[derive(Debug, Clone, PartialEq)]
pub struct PortalSpec {
    pub(crate) host: PortalHost,
    pub(crate) seat: PresentationSeat,
    pub(crate) anchor: Option<OccupantId>,
    pub(crate) floating: Option<FloatingSpec>,
    pub(crate) kind: Option<LayerKind>,
    pub(crate) initial_focus: Option<NodeId>,
    pub(crate) dismiss_on_escape: Option<bool>,
    pub(crate) dismiss_on_backdrop: Option<bool>,
    pub(crate) dismiss_on_blur: Option<bool>,
    pub(crate) dismiss_on_wheel: Option<bool>,
    pub(crate) command: Option<Arc<CommandContext>>,
}

impl PortalSpec {
    /// Uses the admitted host and seat without overriding the layer policy.
    pub const fn new(host: PortalHost, seat: PresentationSeat) -> Self {
        Self {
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
        }
    }

    /// Admitted host, including its clip and modal extent.
    pub const fn host(&self) -> PortalHost {
        self.host
    }

    /// Seat configured by the mount for authored openings.
    pub const fn seat(&self) -> PresentationSeat {
        self.seat
    }

    /// Retained geometric anchor, if declared.
    pub const fn anchor(&self) -> Option<OccupantId> {
        self.anchor
    }

    /// Logical placement and collision/projection policies.
    pub const fn floating(&self) -> Option<FloatingSpec> {
        self.floating
    }

    /// Layer category selected by an explicit `layer` property or semantic anatomy.
    pub const fn kind(&self) -> Option<LayerKind> {
        self.kind
    }

    /// Authored safe focus endpoint, if one was resolved.
    pub const fn initial_focus(&self) -> Option<NodeId> {
        self.initial_focus
    }

    /// Explicit Escape policy, if authored.
    pub const fn dismiss_on_escape(&self) -> Option<bool> {
        self.dismiss_on_escape
    }

    /// Explicit outside-press policy, if authored.
    pub const fn dismiss_on_backdrop(&self) -> Option<bool> {
        self.dismiss_on_backdrop
    }

    /// Explicit focus-blur dismissal policy, if authored.
    pub const fn dismiss_on_blur(&self) -> Option<bool> {
        self.dismiss_on_blur
    }

    /// Explicit outside-wheel dismissal policy, if authored.
    pub const fn dismiss_on_wheel(&self) -> Option<bool> {
        self.dismiss_on_wheel
    }

    /// Command invocation associated with the declared anchor and seat.
    pub const fn command(&self) -> Option<&Arc<CommandContext>> {
        self.command.as_ref()
    }

    /// Sets the anchor.
    #[must_use]
    pub const fn with_anchor(mut self, anchor: Option<OccupantId>) -> Self {
        self.anchor = anchor;
        self
    }

    /// Configures independent placement for the portal.
    #[must_use]
    pub const fn with_floating(mut self, floating: Option<FloatingSpec>) -> Self {
        self.floating = floating;
        self
    }

    /// Overrides the portal's layer category.
    #[must_use]
    pub const fn with_kind(mut self, kind: Option<LayerKind>) -> Self {
        self.kind = kind;
        self
    }

    /// Sets the initial focus.
    #[must_use]
    pub const fn with_initial_focus(mut self, initial_focus: Option<NodeId>) -> Self {
        self.initial_focus = initial_focus;
        self
    }

    /// Overrides dismissal on Escape.
    #[must_use]
    pub const fn with_dismiss_on_escape(mut self, dismiss_on_escape: Option<bool>) -> Self {
        self.dismiss_on_escape = dismiss_on_escape;
        self
    }

    /// Overrides dismissal on an outside press.
    #[must_use]
    pub const fn with_dismiss_on_backdrop(mut self, dismiss_on_backdrop: Option<bool>) -> Self {
        self.dismiss_on_backdrop = dismiss_on_backdrop;
        self
    }

    /// Overrides dismissal on focus loss.
    #[must_use]
    pub const fn with_dismiss_on_blur(mut self, dismiss_on_blur: Option<bool>) -> Self {
        self.dismiss_on_blur = dismiss_on_blur;
        self
    }

    /// Overrides dismissal on an outside wheel event.
    #[must_use]
    pub const fn with_dismiss_on_wheel(mut self, dismiss_on_wheel: Option<bool>) -> Self {
        self.dismiss_on_wheel = dismiss_on_wheel;
        self
    }

    /// Attaches the command route associated with the anchor and seat.
    #[must_use]
    pub fn with_command(mut self, command: Option<Arc<CommandContext>>) -> Self {
        self.command = command;
        self
    }
}

#[derive(Debug)]
pub(in crate::behaviors) struct DeclarativePortal {
    revision: u64,
    owner: NodeId,
    root: OccupantId,
    managed: bool,
    spec: Option<PortalSpec>,
    safe_corridor: Option<bool>,
}

impl UiTree {
    /// Publishes the mount's resolved portal policy for headless presentation controllers.
    pub fn publish_declarative_portal(
        &mut self,
        owner: NodeId,
        root: NodeId,
        managed: bool,
        spec: Option<PortalSpec>,
    ) {
        self.publish_declarative_portal_with_corridor(owner, root, managed, spec, None);
    }

    /// Publishes a portal with its optional anchor-to-panel hover policy.
    pub fn publish_declarative_portal_with_corridor(
        &mut self,
        owner: NodeId,
        root: NodeId,
        managed: bool,
        spec: Option<PortalSpec>,
        safe_corridor: Option<bool>,
    ) {
        if let Some(root) = self.occupant_id(root) {
            if self
                .layers
                .declarative_portals
                .get(&root.node)
                .is_some_and(|old| {
                    old.root == root
                        && old.owner == owner
                        && old.managed == managed
                        && old.spec == spec
                        && old.safe_corridor == safe_corridor
                })
            {
                return;
            }
            self.note(root.node, Caps::FOCUS);
            self.layers.declarative_portals.insert(
                root.node,
                DeclarativePortal {
                    revision: crate::tree::next_identity(),
                    owner,
                    root,
                    managed,
                    spec,
                    safe_corridor,
                },
            );
        }
    }

    /// Returns the explicit corridor policy of a live portal declaration.
    pub fn declarative_portal_safe_corridor(&self, root: NodeId) -> Option<bool> {
        self.declarative_portal(root)?.safe_corridor
    }

    /// Retains portal declarations still present in a mount after reconciliation.
    pub fn retain_declarative_portals(&mut self, owner: NodeId, includes: impl Fn(NodeId) -> bool) {
        self.layers
            .declarative_portals
            .retain(|node, portal| portal.owner != owner || includes(*node));
    }

    /// Returns the resolved policy of a mounted, available declarative portal.
    pub fn declarative_portal_spec(&self, root: NodeId) -> Option<&PortalSpec> {
        self.declarative_portal(root)?.spec.as_ref()
    }

    /// Returns a controller-managed declaration and its policy when its endpoints are available.
    pub fn controlled_portal(&self, root: NodeId) -> Option<Option<&PortalSpec>> {
        let portal = self.declarative_portal(root)?;
        portal.managed.then_some(portal.spec.as_ref())
    }

    /// Changes when a controller-managed declaration or its corridor policy changes.
    pub fn controlled_portal_revision(&self, root: NodeId) -> Option<u64> {
        let portal = self.declarative_portal(root)?;
        portal.managed.then_some(portal.revision)
    }

    fn declarative_portal(&self, root: NodeId) -> Option<&DeclarativePortal> {
        let portal = self.layers.declarative_portals.get(&root)?;
        portal.root.is_live_in(self).then_some(portal)
    }

    pub(crate) fn forget_declarative_portal(&mut self, root: NodeId) {
        self.layers.declarative_portals.remove(&root);
    }
}

#[derive(Debug)]
struct DomainHitSnapshot {
    host: PortalHost,
    canvas: OccupantId,
    key: UiValue,
    generation: u64,
    canvas_to_panel: Homography2d,
    rect: Rect,
}

/// A host-owned registration. Dropping it revokes previously captured hits.
#[derive(Debug)]
pub struct DomainHitRegistration(Arc<DomainHitSnapshot>);

impl DomainHitRegistration {
    /// Captures a receipt whose registration can still be revoked by dropping this handle.
    pub fn hit(&self) -> DomainHit {
        DomainHit(Arc::downgrade(&self.0))
    }
}

/// A canvas hit receipt. Its business target has no retained node identity.
#[derive(Debug, Clone)]
pub struct DomainHit(Weak<DomainHitSnapshot>);

impl PartialEq for DomainHit {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

impl DomainHit {
    pub(super) fn admitted_canvas(
        &self,
        tree: &UiTree,
        host: PortalHost,
    ) -> Result<NodeId, TreeError> {
        self.0
            .upgrade()
            .filter(|hit| hit.host == host && hit.is_live(tree))
            .map(|hit| hit.canvas.node)
            .ok_or(TreeError::InvalidLayer)
    }

    /// Returns the host's logical key and generation while the registration is held.
    /// Check [`Self::is_live`] before routing through the receipt.
    pub fn target(&self) -> Option<(UiValue, u64)> {
        let hit = self.0.upgrade()?;
        Some((hit.key.clone(), hit.generation))
    }

    /// Returns the captured panel-local rectangle in logical pixels while registered.
    pub fn panel_rect(&self) -> Option<Rect> {
        Some(self.0.upgrade()?.rect)
    }

    /// Checks that the registration, portal host, canvas occupant, and relative transform are current.
    pub fn is_live(&self, tree: &UiTree) -> bool {
        self.0.upgrade().is_some_and(|hit| hit.is_live(tree))
    }
}

impl DomainHitSnapshot {
    fn is_live(&self, tree: &UiTree) -> bool {
        self.host.is_live(tree)
            && self.canvas.is_live_in(tree)
            && tree.is_available(self.canvas.node)
            && self.host.admits(tree, self.canvas.node)
            && authored_within(tree, self.canvas.node, self.host.panel())
            && tree.canvas_to_panel(self.host, self.canvas.node) == Some(self.canvas_to_panel)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Presentation {
    pub(super) host: PortalHost,
    pub(super) opener: Option<OccupantId>,
    pub(super) hit: Option<DomainHit>,
    pub(super) overlay: bool,
    pub(super) explicit_command: bool,
}

impl Presentation {
    pub(super) fn new(host: PortalHost, overlay: bool) -> Self {
        Self {
            host,
            opener: None,
            hit: None,
            overlay,
            explicit_command: false,
        }
    }

    pub(super) fn modal_extent(&self, layer: Layer) -> Option<NodeId> {
        (layer.kind == LayerKind::Modal && self.host.modal == PortalModal::Local)
            .then_some(self.host.panel())
    }

    pub(super) fn domain_hit(&self) -> Option<&DomainHit> {
        self.hit.as_ref()
    }

    fn is_live(&self, tree: &UiTree) -> bool {
        self.host.is_live(tree) && self.hit.as_ref().is_none_or(|hit| hit.is_live(tree))
    }
}

impl UiTree {
    /// Captures a portal destination for a live panel on `surface` using explicit clipping
    /// and modal policies. Returns `None` when either occupant or their presentation is unavailable.
    pub fn capture_portal_host(
        &self,
        surface: NodeId,
        panel: NodeId,
        clip: PortalClip,
        modal: PortalModal,
    ) -> Option<PortalHost> {
        let host = PortalHost {
            surface: self.occupant_id(surface)?,
            panel: self.occupant_id(panel)?,
            clip,
            modal,
            space: PortalSpace::Surface,
        };
        host.is_live(self).then_some(host)
    }

    pub(in crate::behaviors) fn canvas_to_panel(
        &self,
        host: PortalHost,
        canvas: NodeId,
    ) -> Option<Homography2d> {
        Some(
            self.world_homography(host.panel())?
                .inverse()?
                .compose(self.world_homography(canvas)?),
        )
    }

    /// Registers a domain target observed in an explicit rectangle in panel-local coordinates.
    pub fn register_domain_hit(
        &self,
        host: PortalHost,
        canvas: NodeId,
        key: UiValue,
        generation: u64,
        panel_rect: Rect,
    ) -> Option<DomainHitRegistration> {
        if !matches!(&key, UiValue::Str(key) if !key.is_empty())
            && !matches!(key, UiValue::I64(_) | UiValue::U64(_))
            || ![
                panel_rect.x,
                panel_rect.y,
                panel_rect.width,
                panel_rect.height,
            ]
            .into_iter()
            .all(f32::is_finite)
            || panel_rect.width <= 0.0
            || panel_rect.height <= 0.0
        {
            return None;
        }
        let hit = DomainHitSnapshot {
            host,
            canvas: self.occupant_id(canvas)?,
            key,
            generation,
            canvas_to_panel: self.canvas_to_panel(host, canvas)?,
            rect: panel_rect,
        };
        hit.is_live(self)
            .then(|| DomainHitRegistration(Arc::new(hit)))
    }

    pub(super) fn validate_portal_opening(
        &self,
        portal: &Presentation,
        layer: Layer,
        floating: Option<FloatingSpec>,
        opener: Option<NodeId>,
    ) -> Result<(), TreeError> {
        let root = layer.root;
        let host = portal.host;
        let admitted = |node| {
            self.is_available(node) && host.admits(self, node) && !authored_within(self, node, root)
        };
        let opening_anchor = portal.opener.map(|opener| opener.node).or(layer.anchor);
        let admit_opener = portal.explicit_command || opener != layer.parent_layer;
        let presenting = tree_layer_source(self, root);
        if !portal.is_live(self)
            || portal.opener.is_some_and(|opener| !opener.is_live_in(self))
            || opening_anchor.is_some_and(|node| !admitted(node))
            || admit_opener && opener.is_some_and(|node| !admitted(node))
            || !presenting.is_some_and(|node| host.admits(self, node))
            || !host.admits_owner(self, root)
            || self
                .surface_ancestors(host.panel())
                .any(|node| node == root)
            || layer.kind == LayerKind::Modal
                && host.modal == PortalModal::Surface
                && self.mount_scope(root).is_some()
            || floating.is_some_and(
                |spec| matches!(spec.target, PlacementTarget::Anchor(node) if !admitted(node)),
            )
        {
            return Err(TreeError::InvalidLayer);
        }
        Ok(())
    }

    /// The effective clip host for a portal or a layer on a world-space surface.
    pub fn portal_host(&self, root: NodeId) -> Option<PortalHost> {
        self.layers
            .portals
            .get(&root)
            .map(|portal| portal.host)
            .or_else(|| {
                let surface = self.occupant_id(self.world_overlay_surface(root)?)?;
                let mount = self
                    .layer_mount(root)
                    .and_then(|mount| self.occupant_id(mount));
                Some(PortalHost {
                    surface,
                    panel: mount.unwrap_or(surface),
                    clip: PortalClip::Surface,
                    modal: if mount.is_some() {
                        PortalModal::Local
                    } else {
                        PortalModal::Surface
                    },
                    space: PortalSpace::World,
                })
            })
    }

    fn world_overlay_surface(&self, root: NodeId) -> Option<NodeId> {
        if self.layers.world_overlay_hosts.is_empty() {
            return None;
        }
        let surface = self.layer_surface(root)?;
        self.layers
            .world_overlay_hosts
            .contains(&surface)
            .then_some(surface)
    }

    pub(crate) fn is_portal_non_modal(&self, root: NodeId) -> bool {
        self.layers
            .portals
            .get(&root)
            .is_some_and(|portal| portal.host.modal == PortalModal::None)
    }

    pub(crate) fn portal_domain_hit(&self, root: NodeId) -> Option<&DomainHit> {
        self.layers.portals.get(&root)?.domain_hit()
    }

    pub(crate) fn portal_parent(&self, root: NodeId) -> Option<NodeId> {
        Some(self.layers.portals.get(&root)?.host.panel())
    }

    /// Returns `(host_panel, presenting_surface)` when `root` is an open portal whose content is
    /// clipped to its host panel (without invoking `world_space` or recursive clip queries).
    pub(crate) fn panel_clipped_portal_link(&self, root: NodeId) -> Option<(NodeId, NodeId)> {
        let fallback = if let Some(entry) = self.layers.entry(root) {
            let failed = entry.placement == PlacementStatus::Unprojectable;
            if entry.placement == PlacementStatus::Hidden
                || entry.layer.kind != LayerKind::Modal
                    && (failed
                        || self.layers.overlay_panel(root).is_some()
                            && entry.placement == PlacementStatus::Pending)
            {
                return None;
            }
            failed && entry.layer.kind == LayerKind::Modal
        } else {
            false
        };
        let host = self.layers.portals.get(&root)?.host;
        if !(host.clip == PortalClip::Panel || fallback && host.modal == PortalModal::Local) {
            return None;
        }
        let surface = self.layer_surface(root)?;
        Some((host.panel(), surface))
    }

    fn portal_ancestor_surface_clip(&self, panel: NodeId, surface: NodeId) -> Option<Rect> {
        let viewport = self.placement_viewport(surface)?;
        let ancestor = self.clip_in_surface(panel)?;
        viewport
            .intersection(ancestor)
            .filter(|rect| rect.width > 0.0 && rect.height > 0.0)
    }

    fn panel_surface_clip(
        &self,
        root: NodeId,
        panel: NodeId,
        surface: NodeId,
        world: TransformSpace,
        panel_clip: ClipBox,
    ) -> Option<Rect> {
        let ancestor = self.portal_ancestor_surface_clip(panel, surface)?;
        let resolved = panel_clip.resolve(self.space_snap(root, world));
        let clipped_local =
            self.clip_local_rect_to_route_clips(panel, resolved.bounds, world.homography())?;
        let projected = world.bounds(clipped_local)?;
        projected
            .intersection(ancestor)
            .filter(|rect| rect.width > 0.0 && rect.height > 0.0)
    }

    /// Computes the shared coordinate space and effective surface clip for a portal layer.
    /// Panel-clipped local portals intersect the presenting surface viewport, all enclosing
    /// ancestor scroll/overflow/clip-path bounds above `host.panel()`, and the projected host
    /// panel bounds; surface-clipped (`clip: .surface` / [`PortalClip::Surface`]) portals clip
    /// only to the presenting surface viewport.
    pub(crate) fn portal_paint_space(&self, root: NodeId) -> Option<PortalPaintSpace> {
        let (world, panel_clip) = self.portal_space(root)?;
        let surface = self.layer_surface(root)?;
        let viewport = self.placement_viewport(surface)?;
        let host = self.portal_host(root);
        let (surface_clip, host_panel) = if let Some(clip) = panel_clip {
            let panel = host?.panel();
            let clipped = self
                .panel_surface_clip(root, panel, surface, world, clip)
                .unwrap_or_default();
            (Some(clipped), Some(panel))
        } else if host.is_some_and(|host| host.clip == PortalClip::None) {
            (None, None)
        } else {
            (Some(viewport), None)
        };
        Some(PortalPaintSpace {
            world,
            panel_clip,
            surface_clip,
            host_panel,
        })
    }

    /// Resolves the live or exiting coordinate space and effective clip for a portal layer so
    /// content, modal scrims, and backdrop blurs always share the exact same geometry snapshot.
    /// Returns `(space, uses_frozen_ancestor_clips)`.
    pub(crate) fn effective_portal_paint_space(
        &self,
        root: NodeId,
    ) -> Option<(PortalPaintSpace, bool)> {
        if self.portal_is_live(root)
            && let Some(space) = self.portal_paint_space(root)
        {
            return Some((space, false));
        }
        let frozen = self.exit_snapshot_portal_space(root)?;
        if !self.in_explicit_exit_snapshot(root)
            && let (Some(_), Some(panel)) = (frozen.panel_clip, frozen.host_panel)
            && let Some((world, clip)) = self.portal_panel_space(panel)
        {
            let surface = self
                .layer_surface(root)
                .unwrap_or_else(|| self.layout_surface_root(panel));
            let surface_clip = self
                .panel_surface_clip(root, panel, surface, world, clip)
                .unwrap_or_default();
            return Some((
                PortalPaintSpace {
                    world,
                    panel_clip: Some(clip),
                    surface_clip: Some(surface_clip),
                    host_panel: Some(panel),
                },
                false,
            ));
        }
        Some((frozen, true))
    }

    /// Returns the effective surface-space clip rectangle for a panel-clipped local portal,
    /// intersected with all enclosing ancestor clips and the projected host panel bounds.
    ///
    /// Returns `None` for non-portal nodes and surface-clipped (`clip: .surface` /
    /// [`PortalClip::Surface`]) or unclipped (`clip: .none` / [`PortalClip::None`]) portals.
    /// Returns a zero-area rectangle when the portal host is clipped completely out of view.
    pub fn portal_panel_surface_clip(&self, root: NodeId) -> Option<Rect> {
        let space = self.portal_paint_space(root)?;
        space.panel_clip?;
        space.surface_clip
    }

    /// Clips `local` (in `root`'s local coordinate space) against the full ancestor clip route of
    /// a panel-clipped local portal, including rotated or polygonal clip ancestors and nested
    /// enclosing local portals.
    ///
    /// Returns `None` for non-portal nodes and surface-clipped (`clip: .surface` /
    /// [`PortalClip::Surface`]) or unclipped (`clip: .none` / [`PortalClip::None`]) portals.
    /// Returns a zero-area rectangle when `local` is completely clipped out of view.
    pub fn portal_panel_local_clip(&self, root: NodeId, local: Rect) -> Option<Rect> {
        let space = self.portal_paint_space(root)?;
        space.panel_clip?;
        let surface_clip = space.surface_clip?;
        if surface_clip.width <= 0.0 || surface_clip.height <= 0.0 {
            return Some(Rect::default());
        }
        let world = self.world_space(root)?;
        Some(
            self.clip_local_rect_to_route_clips(root, local, world.homography())
                .unwrap_or_default(),
        )
    }

    pub(crate) fn portal_modal_paint_space(&self, root: NodeId) -> Option<PortalPaintSpace> {
        let panel = self.portal_modal_panel(root)?;
        let surface = self.layer_surface(root)?;
        let (world, clip) = self.portal_panel_space(panel)?;
        let surface_clip = self
            .panel_surface_clip(root, panel, surface, world, clip)
            .unwrap_or_default();
        Some(PortalPaintSpace {
            world,
            panel_clip: Some(clip),
            surface_clip: Some(surface_clip),
            host_panel: Some(panel),
        })
    }

    pub(crate) fn portal_modal_area(
        &self,
        root: NodeId,
    ) -> Option<(Rect, TransformSpace, ClipBox, Option<NodeId>, bool)> {
        if self.portal_is_live(root)
            && let Some(space) = self.portal_modal_paint_space(root)
        {
            let clip = space.panel_clip?;
            let surface_clip = space.surface_clip?;
            if surface_clip.width <= 0.0 || surface_clip.height <= 0.0 {
                return None;
            }
            return Some((surface_clip, space.world, clip, space.host_panel, false));
        }
        let frozen = self
            .exit_snapshot_portal_modal_space(root)
            .or_else(|| self.exit_snapshot_portal_space(root))?;
        let clip = frozen.panel_clip?;
        if let Some(panel) = frozen.host_panel
            && let Some((world, live_clip)) = self.portal_panel_space(panel)
        {
            let surface = self
                .layer_surface(root)
                .unwrap_or_else(|| self.layout_surface_root(panel));
            let surface_clip = self.panel_surface_clip(root, panel, surface, world, live_clip)?;
            return Some((surface_clip, world, live_clip, Some(panel), false));
        }
        let surface_clip = frozen.surface_clip?;
        if surface_clip.width <= 0.0 || surface_clip.height <= 0.0 {
            return None;
        }
        Some((surface_clip, frozen.world, clip, frozen.host_panel, true))
    }

    pub(crate) fn portal_is_live(&self, root: NodeId) -> bool {
        !self.layers.portals.contains_key(&root)
            || self
                .layers
                .entry(root)
                .is_some_and(|entry| self.portal_entry_is_live(entry))
    }

    pub(super) fn portal_entry_is_live(&self, entry: &OpenLayer) -> bool {
        let root = entry.layer.root;
        self.layers.portals.get(&root).is_none_or(|portal| {
            let admit_opener = entry.layer.anchor.is_some() || portal.explicit_command;
            let anchor = self.geometric_anchor(root);
            portal.is_live(self)
                && entry.seat.is_some_and(|seat| self.is_seat_stamp_live(seat))
                && anchor.is_none_or(|anchor| {
                    self.is_available(anchor) && portal.host.admits(self, anchor)
                })
                && portal.host.admits(self, root)
                && self.stored_layer_opener(root).is_none_or(|opener| {
                    opener.is_live_in(self)
                        && self.is_available(opener.node)
                        && if admit_opener {
                            portal.host.admits(self, opener.node)
                        } else {
                            self.anchor_presents_on(portal.host.surface.node, opener.node)
                        }
                })
        })
    }

    pub(crate) fn reap_portals(&mut self) {
        if self
            .layers
            .portals
            .keys()
            .any(|&root| !self.portal_is_live(root))
        {
            self.retire_detached_layers(None);
        }
    }

    pub(crate) fn portal_space(&self, root: NodeId) -> Option<(TransformSpace, Option<ClipBox>)> {
        let fallback = if let Some(entry) = self.layers.entry(root) {
            let failed = entry.placement == PlacementStatus::Unprojectable;
            if entry.placement == PlacementStatus::Hidden
                || entry.layer.kind != LayerKind::Modal
                    && (failed
                        || self.layers.overlay_panel(root).is_some()
                            && entry.placement == PlacementStatus::Pending)
            {
                return None;
            }
            failed && entry.layer.kind == LayerKind::Modal
        } else {
            false
        };
        let Some(host) = self.layers.portals.get(&root).map(|portal| portal.host) else {
            self.world_overlay_surface(root)?;
            return Some((TransformSpace::IDENTITY, None));
        };
        let (world, clip) = self.portal_panel_space(host.panel())?;
        Some((
            world,
            (host.clip == PortalClip::Panel || fallback && host.modal == PortalModal::Local)
                .then_some(clip),
        ))
    }

    fn portal_panel_space(&self, panel: NodeId) -> Option<(TransformSpace, ClipBox)> {
        Some((self.world_space(panel)?, self.panel_padding_clip(panel)?))
    }

    pub(in crate::behaviors) fn portal_panel_clip(&self, root: NodeId) -> Option<ClipBox> {
        let host = self.portal_host(root)?;
        (host.clip == PresentationClip::Panel)
            .then(|| self.panel_padding_clip(host.panel()))
            .flatten()
    }

    pub(crate) fn panel_padding_clip(&self, panel: NodeId) -> Option<ClipBox> {
        let bounds = self.local_bounds(panel)?;
        Some(self.padding_clip(
            panel,
            Rect::new(0.0, 0.0, bounds.width, bounds.height),
            [true; 2],
        ))
    }

    pub(crate) fn portal_contains_point(&self, root: NodeId, point: [f32; 2]) -> bool {
        let Some(host) = self.portal_host(root) else {
            return true;
        };
        let Some((world, panel_clip)) = self.portal_space(root) else {
            return false;
        };
        if host.clip == PortalClip::None && panel_clip.is_none() {
            return true;
        }
        let Some(viewport) = self
            .layer_surface(root)
            .and_then(|surface| self.placement_viewport(surface))
        else {
            return false;
        };
        viewport.contains(point[0], point[1])
            && panel_clip.is_none_or(|clip| {
                self.point_passes_clips(host.panel(), point)
                    && world.unproject(point).is_some_and(|local| {
                        clip.resolve(self.space_snap(root, world)).contains(local)
                    })
            })
    }

    #[cfg(test)]
    fn portal_placement(&self, root: NodeId) -> Option<(Rect, Option<(Rect, bool)>)> {
        let portal = self.layers.portals.get(&root)?;
        let panel = portal.host.panel();
        let bounds = self.local_bounds(panel)?;
        let viewport = Rect::new(0.0, 0.0, bounds.width, bounds.height);
        let anchor = if let Some(hit) = &portal.hit {
            Some((hit.panel_rect()?, self.layout.direction(panel).is_rtl()))
        } else if let Some(anchor) = self.layers.layer(root)?.anchor {
            let bounds = self.local_bounds(anchor)?;
            let to_panel = self.canvas_to_panel(portal.host, anchor)?;
            let rect = to_panel.bounds(Rect::new(0.0, 0.0, bounds.width, bounds.height))?;
            Some((rect, self.layout.direction(anchor).is_rtl()))
        } else {
            None
        };
        Some((viewport, anchor))
    }
}

fn tree_layer_source(tree: &UiTree, root: NodeId) -> Option<NodeId> {
    tree.kind(root)?;
    if tree.layers.is_layer_root(root) {
        tree.parent(root)
            .or_else(|| tree.layers.surface(root).filter(|&surface| surface == root))
    } else {
        Some(root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NodeKind, NodeStyle, SeatId};

    #[test]
    fn an_anchorless_portal_preserves_panel_placement_inside_a_popup() {
        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
        let popup = tree.spawn(NodeKind::Box, NodeStyle::default());
        let panel = tree
            .spawn_child(popup, NodeKind::Box, NodeStyle::default())
            .unwrap();
        tree.set_bounds(panel, Rect::new(10.0, 20.0, 40.0, 30.0));
        tree.open_presentation(crate::behaviors::OpenPresentation::surface(
            surface,
            Layer::new(popup, LayerKind::Popover),
        ))
        .unwrap();

        let host = tree
            .capture_portal_host(surface, panel, PortalClip::Panel, PortalModal::Local)
            .unwrap();
        for kind in [LayerKind::Popover, LayerKind::Persistent] {
            let portal = tree
                .spawn_child(panel, NodeKind::Box, NodeStyle::default())
                .unwrap();
            tree.open_presentation(crate::behaviors::OpenPresentation::portal_panel(
                host,
                Layer::new(portal, kind),
                tree.capture_presentation_seat(SeatId::PRIMARY),
            ))
            .unwrap();
            assert_eq!(tree.layer_logical_opener(portal), tree.occupant_id(popup));
            assert_eq!(
                tree.portal_placement(portal),
                Some((Rect::new(0.0, 0.0, 40.0, 30.0), None))
            );
        }
    }
}
