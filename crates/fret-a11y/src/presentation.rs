use rustc_hash::{FxHashMap, FxHashSet};
use std::iter::successors;

use fret_core::{
    NodeEligibility, NodeId, OccupantId, ScopeKind, SeatId, SeatStamp, UiTree,
    behaviors::{Interaction, LayerKind, OpeningId},
    semantics::{
        SemanticActionRequest, SemanticsActions, SemanticsFlags as F, SemanticsProjection,
        SemanticsRole,
    },
};

use crate::{VirtualWindows, ancestors};

/// Live semantic branches and parentage on a presenting surface.
///
/// Native and browser adapters use this scope to expose overlays and validate actions.
#[derive(Debug)]
pub struct SemanticPresentation {
    surface: NodeId,
    pub(crate) roots: Vec<NodeId>,
    pub(crate) openings: FxHashMap<NodeId, Option<OpeningId>>,
    pub(crate) modals: FxHashSet<NodeId>,
    surface_modal: Option<NodeId>,
    pub(crate) occluded: FxHashSet<NodeId>,
    submenu_parents: FxHashMap<NodeId, NodeId>,
    pub(crate) submenus: FxHashMap<NodeId, Vec<NodeId>>,
}

impl SemanticPresentation {
    /// Computes the currently exposed surface and layer roots.
    pub fn new(tree: &UiTree, surface: NodeId, semantics: &mut SemanticsProjection<'_>) -> Self {
        let mut scope = Self::branches(tree, surface, semantics);
        scope.attach_submenus(tree, semantics, &VirtualWindows::default());
        scope
    }

    pub(super) fn branches(
        tree: &UiTree,
        surface: NodeId,
        semantics: &mut SemanticsProjection<'_>,
    ) -> Self {
        let mut modals = FxHashSet::default();
        let mut occluded = FxHashSet::default();
        let mut layers = Vec::new();
        for layer in tree.layers().paint_order() {
            let Some(owner) = tree.layer_surface(layer.root) else {
                continue;
            };
            let Some(opening) = tree.opening_id(layer.root) else {
                continue;
            };
            if tree
                .portal_panel_surface_clip(layer.root)
                .is_some_and(|clip| clip.width <= 0.0 || clip.height <= 0.0)
            {
                continue;
            }
            let mut presented = false;
            let mut allowed = true;
            for (host, branch) in Self::presentation_route(tree, surface, owner, layer.root) {
                presented |= host == surface;
                allowed = allowed
                    && NodeEligibility::semantics_allow_interaction(semantics.flags(host))
                    && tree.modal_allows(host, branch);
            }
            if !presented {
                continue;
            }
            if layer.kind == LayerKind::Modal {
                let panel = tree.portal_host(layer.root).map(|host| host.panel());
                let kind = if panel.is_some() {
                    ScopeKind::Portal
                } else {
                    ScopeKind::Overlay
                };
                let mount = tree
                    .scope_tree()
                    .scope_for(layer.root, kind)
                    .and_then(|scope| tree.scope_tree().get(scope))
                    .and_then(|scope| scope.mount_scope);
                occluded.extend(
                    [Some(owner), mount, panel]
                        .into_iter()
                        .flatten()
                        .filter(|&branch| !tree.modal_allows(owner, branch)),
                );
                if tree
                    .active_modal_for(owner, layer.root)
                    .is_some_and(|active| active.root == layer.root)
                {
                    modals.insert(layer.root);
                }
            }
            if allowed && NodeEligibility::projects_semantics(semantics.flags(layer.root)) {
                layers.push((layer, opening));
            }
        }

        let mut roots = Vec::new();
        let mut openings = FxHashMap::default();
        for (id, opening) in std::iter::once((surface, tree.opening_id(surface))).chain(
            layers
                .iter()
                .map(|(layer, opening)| (layer.root, Some(*opening))),
        ) {
            if !occluded.contains(&id)
                && NodeEligibility::projects_semantics(semantics.flags(id))
                && openings.insert(id, opening).is_none()
            {
                roots.push(id);
            }
        }
        let surface_modal = tree
            .active_modal(surface)
            .map(|layer| layer.root)
            .filter(|root| modals.contains(root));
        Self {
            surface,
            roots,
            openings,
            modals,
            surface_modal,
            occluded,
            submenu_parents: FxHashMap::default(),
            submenus: FxHashMap::default(),
        }
    }

    // Resolve detached owners after stale window bindings have been revoked.
    pub(super) fn attach_submenus(
        &mut self,
        tree: &UiTree,
        semantics: &mut SemanticsProjection<'_>,
        windows: &VirtualWindows,
    ) {
        if self.openings.len() < 2 {
            return;
        }
        for layer in tree.layers().paint_order() {
            let Some(parent) = layer
                .parent_layer
                .filter(|parent| self.openings.contains_key(parent))
            else {
                continue;
            };
            let mut is_menu = |id| {
                semantics
                    .node(id)
                    .is_some_and(|node| node.role == SemanticsRole::Menu)
            };
            if !self.openings.contains_key(&layer.root) || !is_menu(layer.root) || !is_menu(parent)
            {
                continue;
            }
            // The anchor can be authored outside the parent menu or hidden during a patch.
            let anchor = layer.anchor.filter(|&anchor| {
                windows.allows_path(tree, anchor)
                    && ancestors(tree, anchor)
                        .take_while(|id| !self.occluded.contains(id))
                        .any(|id| id == parent)
                    && semantics.node(anchor).is_some_and(|node| {
                        matches!(
                            node.role,
                            SemanticsRole::MenuItem
                                | SemanticsRole::MenuItemCheckBox
                                | SemanticsRole::MenuItemRadio
                        ) && NodeEligibility::projects_semantics(node.flags)
                    })
            });
            let owner = anchor.unwrap_or(parent);
            self.submenu_parents.insert(layer.root, owner);
            self.submenus.entry(owner).or_default().push(layer.root);
        }
    }

    fn presentation_route(
        tree: &UiTree,
        surface: NodeId,
        owner: NodeId,
        target: NodeId,
    ) -> impl Iterator<Item = (NodeId, NodeId)> + '_ {
        successors(Some((owner, target)), move |&(host, _)| {
            if host == surface {
                return None;
            }
            let enclosing_layer = ancestors(tree, host)
                .find(|&id| id == surface || tree.layers().is_layer_root(id))
                .filter(|&id| id != surface)?;
            Some((tree.layer_surface(enclosing_layer)?, host))
        })
    }

    pub(crate) fn membership_boundary(&self, id: NodeId) -> Option<Option<NodeId>> {
        if self.occluded.contains(&id) {
            Some(None)
        } else {
            self.openings.contains_key(&id).then_some(Some(id))
        }
    }

    pub(crate) fn presented_root(&self, tree: &UiTree, id: NodeId) -> Option<NodeId> {
        ancestors(tree, id).find_map(|node| self.membership_boundary(node))?
    }

    /// The exposed parent, including the anchor of a detached submenu.
    pub fn parent(&self, tree: &UiTree, id: NodeId) -> Option<NodeId> {
        if self.openings.contains_key(&id) {
            self.submenu_parents.get(&id).copied()
        } else {
            tree.parent(id).filter(|_| !tree.layers().is_layer_root(id))
        }
    }

    /// Exposed branch roots in paint order, including detached layers.
    pub fn roots(&self) -> &[NodeId] {
        &self.roots
    }

    /// Walks ordinary children and then appends any detached submenus owned by this node.
    /// The caller skips branches with hidden semantic flags.
    pub fn children<'a>(
        &'a self,
        tree: &'a UiTree,
        id: NodeId,
        windows: &'a VirtualWindows,
    ) -> impl DoubleEndedIterator<Item = NodeId> + 'a {
        windows
            .children(tree, id)
            .iter()
            .copied()
            .filter(move |&child| {
                tree.parent(child) == Some(id)
                    && !tree.layers().is_layer_root(child)
                    && !self.occluded.contains(&child)
                    && windows.allows_edge(tree, id, child)
            })
            .chain(self.submenus.get(&id).into_iter().flatten().copied())
    }

    /// Whether this modal governs the entire presenting surface.
    pub fn is_surface_modal(&self, id: NodeId) -> bool {
        self.surface_modal == Some(id)
    }

    /// Applies the scope's modal flag and filters non-semantic nodes.
    pub fn project_flags(&self, id: NodeId, mut flags: F) -> Option<F> {
        if self.modals.contains(&id) {
            flags.insert(F::MODAL);
        }
        NodeEligibility::projects_semantics(flags).then_some(flags)
    }

    /// Resolves the primary seat's logical focus requested on this surface.
    pub fn logical_focus(tree: &UiTree, surface: NodeId) -> Option<NodeId> {
        Self::logical_focus_for_seat(tree, surface, SeatId::PRIMARY)
    }

    /// Resolves logical focus only on the surface owned by this seat.
    pub fn logical_focus_for_seat(tree: &UiTree, surface: NodeId, seat: SeatId) -> Option<NodeId> {
        tree.focused_for_seat(seat)
            .filter(|_| tree.focus_surface(seat) == Some(surface))
    }

    /// Stamps a presented node for a callback that may arrive after the current turn.
    pub fn target(
        &self,
        tree: &UiTree,
        id: NodeId,
        semantics: &mut SemanticsProjection<'_>,
    ) -> Option<SemanticTarget> {
        let presented = self.presented_root(tree, id)?;
        self.project_flags(id, semantics.flags(id))?;
        Some(SemanticTarget {
            surface: tree.occupant_id(self.surface)?,
            occupant: tree.occupant_id(id)?,
            semantics_id: tree.semantics_id(id),
            opening: self.openings[&presented],
            projection_generation: 0,
            seat_stamp: SeatStamp::default(),
        })
    }

    pub(crate) fn action_surface(&self, tree: &UiTree, id: NodeId) -> Option<NodeId> {
        let boundary = self.presented_root(tree, id)?;
        let owner = if boundary == self.surface {
            self.surface
        } else {
            tree.layer_surface(boundary)?
        };
        Self::presentation_route(tree, self.surface, owner, id)
            .all(|(host, branch)| tree.modal_allows(host, branch))
            .then_some(owner)
    }
}

/// Identity of a semantic node in one published surface and opening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemanticTarget {
    surface: OccupantId,
    occupant: OccupantId,
    semantics_id: u64,
    opening: Option<OpeningId>,
    projection_generation: u64,
    seat_stamp: SeatStamp,
}

impl SemanticTarget {
    /// Retained occupant behind this semantic element.
    pub fn occupant(self) -> OccupantId {
        self.occupant
    }

    /// Opening that presented the element when it was published.
    pub fn opening(self) -> Option<OpeningId> {
        self.opening
    }

    /// Attaches the browser projection generation and seat stamp to this callback target.
    pub fn with_projection_stamp(self, generation: u64, seat_stamp: SeatStamp) -> Self {
        Self {
            projection_generation: generation,
            seat_stamp,
            ..self
        }
    }

    /// Returns whether this callback belongs to the current browser projection.
    pub fn matches_projection(self, generation: u64, seat_stamp: SeatStamp) -> bool {
        self.projection_generation == generation && self.seat_stamp == seat_stamp
    }

    /// Applies accessibility focus if this exposure and its presenting window are still live.
    pub fn focus(
        self,
        tree: &mut UiTree,
        surface: NodeId,
        windows: &VirtualWindows,
    ) -> Option<SemanticFocus> {
        self.focus_for_seat(tree, surface, SeatId::PRIMARY, windows)
    }

    /// Revalidates a published target before moving one seat's assistive focus.
    pub fn focus_for_seat(
        self,
        tree: &mut UiTree,
        surface: NodeId,
        seat: SeatId,
        windows: &VirtualWindows,
    ) -> Option<SemanticFocus> {
        if self.surface.node != surface
            || !self.surface.is_live_in(tree)
            || !self.occupant.is_live_in(tree)
            || !tree.window_has_focus(surface)
            || !windows.allows_path(tree, self.occupant.node)
        {
            return None;
        }
        let mut semantics = tree.semantics_projection();
        let scope = SemanticPresentation::new(tree, surface, &mut semantics);
        let id = self.occupant.node;
        (scope
            .target(tree, id, &mut semantics)?
            .same_presentation(self))
        .then_some(())?;
        let owner = scope.action_surface(tree, id)?;
        apply_focus_for_seat(tree, owner, seat, id)
    }
}

impl SemanticTarget {
    fn same_presentation(self, other: Self) -> bool {
        self.surface == other.surface
            && self.occupant == other.occupant
            && self.semantics_id == other.semantics_id
            && self.opening == other.opening
    }
}

/// Applied accessibility focus and any controller continuation it requires.
#[derive(Debug)]
pub struct SemanticFocus {
    surface: NodeId,
    widget: Option<SemanticActionRequest>,
}

impl SemanticFocus {
    /// Surface that owns the focus action, which may be a portal host.
    pub fn surface(&self) -> NodeId {
        self.surface
    }

    /// Focus request to route through the controller, if applicable.
    pub fn widget(&self) -> Option<SemanticActionRequest> {
        self.widget
    }
}

pub(crate) fn apply_focus(tree: &mut UiTree, surface: NodeId, id: NodeId) -> Option<SemanticFocus> {
    apply_focus_for_seat(tree, surface, SeatId::PRIMARY, id)
}

fn apply_focus_for_seat(
    tree: &mut UiTree,
    surface: NodeId,
    seat: SeatId,
    id: NodeId,
) -> Option<SemanticFocus> {
    if !tree.window_has_focus(surface)
        || !tree.can_interact_for_seat(surface, seat, id, Interaction::Focus)
        || !tree
            .semantic_node(id)?
            .actions
            .contains(SemanticsActions::FOCUS)
        || !tree.set_accessibility_focus_for_seat(surface, seat, id)
    {
        return None;
    }
    let widget = (tree.focused_for_seat(seat) == Some(id)
        && tree
            .control_semantics(id)
            .is_some_and(|control| control.role == SemanticsRole::Tab))
    .then(|| SemanticActionRequest {
        target: id,
        semantics_id: tree.semantics_id(id),
        action: SemanticsActions::FOCUS,
        numeric: None,
    });
    Some(SemanticFocus { surface, widget })
}
