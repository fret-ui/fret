//! General `headless::Sortable` controller supporting single-list and cross-container
//! Kanban drag-and-drop, geometric collision detection, spring-animated sibling displacement,
//! floating `SortableOverlay`, insertion hairline `SortableDropIndicator`, hover-target edge
//! auto-scroll, `Display::Contents` handle delegation, `LogicalFocusRow` preservation, and
//! full accessible keyboard DnD with polite live-region announcements.

mod geometry;
mod input;

use crate::controls::ControlAdmission;
use std::time::Duration;

use fret_core::{
    ChangeSource, FocusMode, NodeId, OccupantId, PseudoState as P, Transform2d, UiTree, WakeReason,
    behaviors::{
        DragSpring2D, Interaction, LayerKind, LogicalFocusRestore, LogicalFocusRow, OpeningId,
        PanelPresence, Placement, PlacementAdjustments, PlacementAlign, PlacementSide,
        PlacementTarget,
    },
    input::ControlKeys,
    layout::Display,
    semantics::{LiveRegion, Orientation, SemanticsActions, SemanticsRole as R},
};
use fret_data::{
    UiValue,
    schema::{PropSpec, PropType},
};
use fret_render::Affine2d;
use smol_str::SmolStr;

use crate::{
    BaseRuntime, ControlId, ControlKind, ControlPartSpec, ControlProjector, ControlSpec,
    ControlState, PartBinding, PartCardinality as Count, PartId, PartPlacement, RowKey,
    controls::{
        Behavior,
        props::{TypedProps, pixel_property},
    },
    overlay::{self, FloatingRequest, OverlayRequests},
    projector::{Projection, activatable},
    registry::{action_port, project, schema_parts},
};

use geometry::{
    CollisionHit, CollisionStrategy, DisplacedSibling, DisplacementMode, GeometryScratch,
    compute_indicator_rect, compute_keyboard_slot_rect, container_orientation,
    displacement_spring_config, ensure_topology, refresh_geometry,
};
use input::{ActiveDrag, DragMode};

pub(crate) const SORTABLE_LIST: PartId = PartId("sortable_list");
pub(crate) const SORTABLE_ITEM: PartId = PartId("sortable_item");
pub(crate) const SORTABLE_HANDLE: PartId = PartId("sortable_handle");
pub(crate) const SORTABLE_OVERLAY: PartId = PartId("sortable_overlay");
pub(crate) const SORTABLE_DROP_INDICATOR: PartId = PartId("sortable_drop_indicator");

const PARTS: [ControlPartSpec; 5] = [
    ControlPartSpec::new(SORTABLE_LIST.0, Count::ZeroOrMore),
    ControlPartSpec::new(SORTABLE_ITEM.0, Count::ZeroOrMore),
    ControlPartSpec {
        placement: PartPlacement::DescendantOf(SORTABLE_ITEM.0),
        ..ControlPartSpec::new(SORTABLE_HANDLE.0, Count::ZeroOrMore)
    },
    ControlPartSpec::new(SORTABLE_OVERLAY.0, Count::ZeroOrOne),
    ControlPartSpec::new(SORTABLE_DROP_INDICATOR.0, Count::ZeroOrOne),
];

const ROOT_ATTRS: &[&str] = &[
    "data-state",
    "data-dragging",
    "data-drag-mode",
    "data-orientation",
];
const LIST_ATTRS: &[&str] = &[
    "data-state",
    "data-drop-target",
    "data-empty",
    "data-orientation",
];
const ITEM_ATTRS: &[&str] = &[
    "data-state",
    "data-dragging",
    "data-drop-target",
    "data-drop-edge",
    "data-preview-rejected",
];
const HANDLE_ATTRS: &[&str] = &["data-state", "data-dragging"];
const OVERLAY_ATTRS: &[&str] = &["data-state", "data-dragging"];
const INDICATOR_ATTRS: &[&str] = &["data-orientation", "data-drop-edge"];

const HANDLE_WRAPPER: &[crate::ProjectionSpec] = &[project(
    Some(SORTABLE_HANDLE),
    R::Auto,
    P::DRAGGING,
    HANDLE_ATTRS,
)];

const ROOT_LIST_PROJECTION: &[crate::ProjectionSpec] = &[project(
    None,
    R::List,
    P::DRAGGING.union(P::INVALID),
    ROOT_ATTRS,
)];

pub(crate) const SPEC: ControlSpec = ControlSpec {
    parts: &PARTS,
    schema_parts: &schema_parts(PARTS),
    ports: &[
        action_port("drag_start"),
        action_port("drag_over"),
        action_port("reorder"),
        action_port("cancel"),
    ],
    keyed_parts: &[SORTABLE_LIST, SORTABLE_ITEM],
    properties: &[
        PropSpec::new("enabled", PropType::Bool),
        PropSpec::new(
            "orientation",
            PropType::Enum(fret_data::runtime::controller_keywords::ORIENTATION),
        ),
        PropSpec::new(
            "collision-detection",
            PropType::Enum(fret_data::runtime::controller_keywords::COLLISION_DETECTION),
        ),
        PropSpec::new(
            "displacement",
            PropType::Enum(fret_data::runtime::controller_keywords::SORTABLE_DISPLACEMENT),
        ),
        PropSpec::new("auto-scroll", PropType::Bool),
        PropSpec::new("edge-zone", PropType::Scalar),
        PropSpec::new("max-scroll-speed", PropType::Scalar),
        PropSpec::new("axis-lock", PropType::Bool),
        PropSpec::new("wrap-navigation", PropType::Bool),
        PropSpec::new("preview-rejected", PropType::Bool),
        PropSpec::new("preview-target", PropType::Any),
    ],
    projections: &[
        project(None, R::Group, P::DRAGGING.union(P::INVALID), ROOT_ATTRS),
        project(
            Some(SORTABLE_LIST),
            R::List,
            P::DRAG_OVER.union(P::INVALID),
            LIST_ATTRS,
        ),
        project(
            Some(SORTABLE_ITEM),
            R::ListItem,
            P::DRAGGING
                .union(P::DRAG_OVER)
                .union(P::SELECTED)
                .union(P::INVALID),
            ITEM_ATTRS,
        ),
        project(Some(SORTABLE_HANDLE), R::Button, P::DRAGGING, HANDLE_ATTRS),
        project(Some(SORTABLE_OVERLAY), R::Box, P::DRAGGING, OVERLAY_ATTRS),
        project(
            Some(SORTABLE_DROP_INDICATOR),
            R::Box,
            P::empty(),
            INDICATOR_ATTRS,
        ),
    ],
    visual_outputs: ROOT_ATTRS,
    metadata: crate::spec::TagMetadata {
        scalar_coercions: &[pixel_property("edge-zone")],
        reset: Some(crate::VIRTUAL_ROW_RESET),
        ..crate::spec::TagMetadata::EMPTY
    },
    ..ControlSpec::leaf("sortable", ControlKind::Sortable)
};

/// Ownership-scoped state projected by a `Display::Contents` `SortableHandle` onto its
/// delegated child `Button` or `HoldButton` trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::runtime) struct WrappedSortableHandleState {
    pub(in crate::runtime) enabled: bool,
    pub(in crate::runtime) dragging: bool,
    pub(in crate::runtime) keyboard_dragging: bool,
}

/// Host-supplied, public accessibility announcement copy for one sortable controller.
///
/// Template placeholders `{label}`, `{position}`, `{total}`, and `{container}` are expanded
/// into polite live-region announcements during drag-and-drop. Update the copy when the host
/// switches locale via [`BaseRuntime::set_sortable_copy`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SortableCopy {
    /// Live announcement when an item is lifted.
    pub picked: SmolStr,
    /// Live announcement when an item moves within its container.
    pub moved: SmolStr,
    /// Live announcement when an item moves into another container.
    pub moved_container: SmolStr,
    /// Live announcement when an item is dropped at its new position.
    pub dropped: SmolStr,
    /// Live announcement when sorting is cancelled.
    pub cancelled: SmolStr,
    /// Live announcement when a drop is rejected by the host.
    pub rejected: SmolStr,
    /// Fallback label when an item has no accessible name.
    pub item_fallback: SmolStr,
    /// Fallback label when a container list has no accessible name.
    pub container_fallback: SmolStr,
}

static DEFAULT_COPY: SortableCopy = SortableCopy {
    picked: SmolStr::new_static("Picked up {label}, position {position} of {total}"),
    moved: SmolStr::new_static("Moved {label} to position {position} of {total}"),
    moved_container: SmolStr::new_static(
        "Moved {label} to {container}, position {position} of {total}",
    ),
    dropped: SmolStr::new_static("Dropped {label} at position {position} of {total}"),
    cancelled: SmolStr::new_static("Sorting cancelled, {label} returned to original position"),
    rejected: SmolStr::new_static("Drop rejected for {label}"),
    item_fallback: SmolStr::new_static("Item"),
    container_fallback: SmolStr::new_static("list"),
};

impl Default for SortableCopy {
    fn default() -> Self {
        DEFAULT_COPY.clone()
    }
}

#[derive(Debug, Clone, Copy)]
struct ManagedLayer {
    occupant: OccupantId,
    opening: Option<OpeningId>,
    saved_transform: Option<Transform2d>,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct ConfigDelta {
    pub(super) displacement_changed: bool,
    pub(super) auto_scroll_changed: bool,
    pub(super) kinematics_changed: bool,
    pub(super) axis_lock_changed: bool,
    pub(super) rejection_changed: bool,
}

impl ConfigDelta {
    pub(super) fn any(self) -> bool {
        self.displacement_changed
            || self.auto_scroll_changed
            || self.kinematics_changed
            || self.axis_lock_changed
            || self.rejection_changed
    }
}

#[derive(Debug)]
pub(crate) struct Sortable {
    pub(super) enabled: bool,
    pub(super) orientation: Orientation,
    pub(super) collision_detection: CollisionStrategy,
    pub(super) displacement: DisplacementMode,
    pub(super) auto_scroll: bool,
    pub(super) edge_zone: f64,
    pub(super) max_scroll_speed: f64,
    pub(super) axis_lock: bool,
    pub(super) wrap_navigation: bool,
    pub(super) preview_rejected: bool,
    pub(super) preview_target: Option<RowKey>,
    pub(super) config_delta: ConfigDelta,
    active: Option<ActiveDrag>,
    copy: Option<Box<SortableCopy>>,
    pub(super) scratch: GeometryScratch,
    wrapped_handles: Vec<(NodeId, OccupantId)>,
    logical_focus_nodes: Vec<NodeId>,
    touch_drag_nodes: Vec<NodeId>,
    overlay_layer: Option<ManagedLayer>,
    indicator_layer: Option<ManagedLayer>,
    indicator_rect: Option<fret_render::Rect>,
    source_paint_shifted: Option<OccupantId>,
}

impl Default for Sortable {
    fn default() -> Self {
        Self {
            enabled: true,
            orientation: Orientation::Vertical,
            collision_detection: CollisionStrategy::ClosestCenter,
            displacement: DisplacementMode::Transform,
            auto_scroll: true,
            edge_zone: fret_core::input::DEFAULT_EDGE_ZONE,
            max_scroll_speed: fret_core::input::DEFAULT_MAX_SPEED,
            axis_lock: false,
            wrap_navigation: false,
            preview_rejected: false,
            preview_target: None,
            config_delta: ConfigDelta::default(),
            active: None,
            copy: None,
            scratch: GeometryScratch::default(),
            wrapped_handles: Vec::new(),
            logical_focus_nodes: Vec::new(),
            touch_drag_nodes: Vec::new(),
            overlay_layer: None,
            indicator_layer: None,
            indicator_rect: None,
            source_paint_shifted: None,
        }
    }
}

impl Sortable {
    pub(super) fn copy(&self) -> &SortableCopy {
        self.copy.as_deref().unwrap_or(&DEFAULT_COPY)
    }

    pub(crate) fn configure(&mut self, prop: TypedProps<impl Fn(&str) -> UiValue>) {
        let prev_displacement = self.displacement;
        let prev_auto_scroll = self.auto_scroll;
        let prev_edge_zone = self.edge_zone;
        let prev_max_speed = self.max_scroll_speed;
        let prev_axis_lock = self.axis_lock;
        let prev_preview_rejected = self.preview_rejected;
        let prev_preview_target = self.preview_target.clone();

        self.enabled = prop.bool("enabled", true);
        self.orientation = prop.orientation("orientation", Orientation::Vertical);
        self.collision_detection = prop
            .str("collision-detection", CollisionStrategy::parse)
            .unwrap_or(CollisionStrategy::ClosestCenter);
        self.displacement = prop
            .str("displacement", DisplacementMode::parse)
            .unwrap_or(DisplacementMode::Transform);
        self.auto_scroll = prop.bool("auto-scroll", true);
        self.edge_zone = prop
            .length_px_or_scalar("edge-zone")
            .filter(|value| value.is_finite() && *value > 0.0)
            .unwrap_or(fret_core::input::DEFAULT_EDGE_ZONE);
        let max_speed = prop.f64("max-scroll-speed", fret_core::input::DEFAULT_MAX_SPEED);
        self.max_scroll_speed = if max_speed.is_finite() && max_speed > 0.0 {
            max_speed
        } else {
            fret_core::input::DEFAULT_MAX_SPEED
        };
        self.axis_lock = prop.bool("axis-lock", false);
        self.wrap_navigation = prop.bool("wrap-navigation", false);
        self.preview_rejected = prop.bool("preview-rejected", false);
        self.preview_target = RowKey::from_value(&prop.raw("preview-target"));

        self.config_delta.displacement_changed |= prev_displacement != self.displacement;
        self.config_delta.auto_scroll_changed |= prev_auto_scroll != self.auto_scroll;
        self.config_delta.kinematics_changed |= (prev_edge_zone - self.edge_zone).abs()
            > f64::EPSILON
            || (prev_max_speed - self.max_scroll_speed).abs() > f64::EPSILON;
        self.config_delta.axis_lock_changed |= prev_axis_lock != self.axis_lock;
        self.config_delta.rejection_changed |= prev_preview_rejected != self.preview_rejected
            || prev_preview_target != self.preview_target;
    }

    pub(crate) fn default_value(&self) -> UiValue {
        UiValue::Null
    }

    pub(crate) fn accepts(&self, value: &UiValue) -> bool {
        matches!(value, UiValue::Null)
    }

    pub(in crate::runtime) fn is_display_contents(tree: &UiTree, node: NodeId) -> bool {
        tree.effective_layout_display(node) == Some(Display::Contents)
    }

    pub(in crate::runtime) fn wrapped_handle_for(&self, wrapper: NodeId) -> Option<OccupantId> {
        self.wrapped_handles
            .iter()
            .find_map(|&(node, target)| (node == wrapper).then_some(target))
    }

    pub(super) fn effective_handle(&self, tree: &UiTree, handle: NodeId) -> Option<NodeId> {
        if Self::is_display_contents(tree, handle) {
            self.wrapped_handle_for(handle)
                .filter(|target| target.is_live_in(tree))
                .map(|target| target.node())
        } else {
            Some(handle)
        }
    }

    pub(super) fn focus_target_for_item(&self, tree: &UiTree, item_node: NodeId) -> NodeId {
        self.owned_handle_for_item(item_node)
            .and_then(|handle| self.effective_handle(tree, handle))
            .unwrap_or(item_node)
    }

    pub(in crate::runtime) fn take_wrapped_handle_for(
        &mut self,
        wrapper: NodeId,
    ) -> Option<OccupantId> {
        let pos = self
            .wrapped_handles
            .iter()
            .position(|&(node, _)| node == wrapper)?;
        Some(self.wrapped_handles.swap_remove(pos).1)
    }

    pub(in crate::runtime) fn take_wrapped_handles(&mut self) -> Vec<(NodeId, OccupantId)> {
        std::mem::take(&mut self.wrapped_handles)
    }

    pub(in crate::runtime) fn clear_part_state(
        &mut self,
        tree: &mut UiTree,
        floating: &mut OverlayRequests,
        node: NodeId,
        part: PartId,
    ) {
        self.scratch.topology_parts_fingerprint = 0;
        tree.set_pseudo_state(node, P::DRAGGING | P::DRAG_OVER, false);
        tree.set_paint_transform(node, None);
        tree.clear_logical_focus_item(node);
        tree.set_touch_drag(node, false);
        tree.set_control_suppress_default_click(node, false);
        self.logical_focus_nodes.retain(|&n| n != node);
        self.touch_drag_nodes.retain(|&n| n != node);
        if part == SORTABLE_OVERLAY {
            if let Some(layer) = self.overlay_layer.take_if(|l| l.occupant.node() == node) {
                Self::release_managed_layer(tree, floating, layer);
            }
        } else if part == SORTABLE_DROP_INDICATOR
            && let Some(layer) = self.indicator_layer.take_if(|l| l.occupant.node() == node)
        {
            self.indicator_rect = None;
            Self::release_managed_layer(tree, floating, layer);
        }
        self.scratch
            .displacements
            .retain(|entry| entry.occupant.node() != node);
        if self
            .source_paint_shifted
            .is_some_and(|occ| occ.node() == node)
        {
            self.source_paint_shifted = None;
        }
    }

    fn release_managed_layer(
        tree: &mut UiTree,
        floating: &mut OverlayRequests,
        layer: ManagedLayer,
    ) {
        if !layer.occupant.is_live_in(tree) {
            return;
        }
        let node = layer.occupant.node();
        let owns_opening = layer.opening.is_none()
            || floating.tracked(node) == layer.opening
            || tree.opening_id(node) == layer.opening;
        if owns_opening {
            floating.unregister(tree, node);
            tree.set_control_debug_overlay(node, false);
            tree.set_control_hidden(node, false);
            tree.set_control_focus_mode(node, None);
            tree.set_panel_presence(layer.occupant, PanelPresence::InFlowReveal);
            let restored = layer.saved_transform.unwrap_or_default();
            let _ = tree.node_mut(node).map(|mut n| n.set_transform(restored));
        }
    }

    fn adopt_managed_layer(
        slot: &mut Option<ManagedLayer>,
        tree: &mut UiTree,
        floating: &mut OverlayRequests,
        node: NodeId,
    ) -> Option<OccupantId> {
        let occupant = tree.occupant_id(node)?;
        if let Some(existing) = *slot
            && existing.occupant != occupant
        {
            Self::release_managed_layer(tree, floating, existing);
            *slot = None;
        }
        if slot.is_none() {
            *slot = Some(ManagedLayer {
                occupant,
                opening: None,
                saved_transform: tree.transform(node),
            });
        }
        Some(occupant)
    }

    pub(super) fn clear_displacement_transforms(&mut self, tree: &mut UiTree) {
        for entry in self.scratch.displacements.drain(..) {
            if entry.occupant.is_live_in(tree) {
                tree.set_paint_transform(entry.occupant.node(), None);
            }
        }
        if let Some(source) = self.source_paint_shifted.take()
            && source.is_live_in(tree)
        {
            tree.set_paint_transform(source.node(), None);
        }
    }

    pub(super) fn clear_active_visuals(
        &mut self,
        tree: &mut UiTree,
        floating: &mut OverlayRequests,
        parts: &[PartBinding],
    ) {
        self.clear_displacement_transforms(tree);
        self.indicator_rect = None;
        if let Some(overlay) = part_node(parts, SORTABLE_OVERLAY) {
            self.park_overlay(tree, floating, overlay);
        } else if let Some(overlay) = self.overlay_layer.take() {
            Self::release_managed_layer(tree, floating, overlay);
        }
        if let Some(indicator) = part_node(parts, SORTABLE_DROP_INDICATOR) {
            self.park_indicator(tree, floating, indicator);
        } else if let Some(indicator) = self.indicator_layer.take() {
            Self::release_managed_layer(tree, floating, indicator);
        }
    }

    fn clear_tracked_focus_and_touch(&mut self, tree: &mut UiTree, parts: &[PartBinding]) {
        for node in self.logical_focus_nodes.drain(..) {
            if tree.kind(node).is_some() {
                tree.clear_logical_focus_item(node);
            }
        }
        for node in self.touch_drag_nodes.drain(..) {
            if tree.kind(node).is_some() {
                tree.set_touch_drag(node, false);
            }
        }
        for part in parts {
            if tree.kind(part.node).is_some()
                && matches!(part.owner.part, SORTABLE_ITEM | SORTABLE_HANDLE)
            {
                tree.clear_logical_focus_item(part.node);
                tree.set_touch_drag(part.node, false);
            }
        }
        for &(_, target) in &self.wrapped_handles {
            if target.is_live_in(tree) {
                tree.clear_logical_focus_item(target.node());
                tree.set_touch_drag(target.node(), false);
            }
        }
    }

    pub(in crate::runtime) fn reset(
        &mut self,
        tree: &mut UiTree,
        floating: &mut OverlayRequests,
        parts: &[PartBinding],
    ) {
        if let Some(mut drag) = self.active.take() {
            drag.retire_capture(tree);
        }
        self.clear_active_visuals(tree, floating, parts);
    }

    pub(in crate::runtime) fn retire(
        &mut self,
        tree: &mut UiTree,
        floating: &mut OverlayRequests,
        parts: &[PartBinding],
    ) {
        if let Some(mut drag) = self.active.take() {
            drag.retire_capture(tree);
        }
        self.clear_displacement_transforms(tree);
        self.clear_tracked_focus_and_touch(tree, parts);
        self.indicator_rect = None;
        if let Some(overlay) = self.overlay_layer.take() {
            Self::release_managed_layer(tree, floating, overlay);
        }
        if let Some(indicator) = self.indicator_layer.take() {
            Self::release_managed_layer(tree, floating, indicator);
        }
    }

    fn ensure_managed_layer_inert(tree: &mut UiTree, node: NodeId) {
        if tree.control_semantics(node).is_some_and(|sem| sem.inert) {
            return;
        }
        let mut semantics = tree.control_semantics(node).cloned().unwrap_or_default();
        semantics.inert = true;
        semantics.live_off = true;
        tree.set_control_semantics(node, Some(semantics));
    }

    fn park_overlay(&mut self, tree: &mut UiTree, floating: &mut OverlayRequests, overlay: NodeId) {
        let Some(owner) =
            Self::adopt_managed_layer(&mut self.overlay_layer, tree, floating, overlay)
        else {
            if let Some(old) = self.overlay_layer.take() {
                Self::release_managed_layer(tree, floating, old);
            }
            return;
        };
        floating.park(tree, overlay);
        if let Some(managed) = self.overlay_layer.as_mut() {
            managed.opening = None;
        }
        tree.set_panel_presence(
            owner,
            PanelPresence::Park {
                reserve_layout: false,
            },
        );
        tree.set_control_debug_overlay(overlay, true);
        tree.set_control_focus_mode(overlay, Some(FocusMode::None));
        let _ = tree
            .node_mut(overlay)
            .map(|mut n| n.set_transform(Transform2d::default()));
    }

    fn park_indicator(
        &mut self,
        tree: &mut UiTree,
        floating: &mut OverlayRequests,
        indicator: NodeId,
    ) {
        let Some(owner) =
            Self::adopt_managed_layer(&mut self.indicator_layer, tree, floating, indicator)
        else {
            if let Some(old) = self.indicator_layer.take() {
                Self::release_managed_layer(tree, floating, old);
            }
            self.indicator_rect = None;
            return;
        };
        floating.park(tree, indicator);
        if let Some(managed) = self.indicator_layer.as_mut() {
            managed.opening = None;
        }
        tree.set_panel_presence(
            owner,
            PanelPresence::Park {
                reserve_layout: false,
            },
        );
        tree.set_control_debug_overlay(indicator, true);
        tree.set_control_focus_mode(indicator, Some(FocusMode::None));
        let _ = tree
            .node_mut(indicator)
            .map(|mut n| n.set_transform(Transform2d::default()));
        self.indicator_rect = None;
    }

    fn update_source_paint_shift(
        &mut self,
        tree: &mut UiTree,
        source_occ: OccupantId,
        active_rect: fret_render::Rect,
    ) {
        if let Some(prev) = self.source_paint_shifted
            && prev != source_occ
            && prev.is_live_in(tree)
        {
            tree.set_paint_transform(prev.node(), None);
            self.source_paint_shifted = None;
        }
        if !source_occ.is_live_in(tree) {
            return;
        }
        // Always compute translation against live `visual_bounds` (which excludes
        // `paint_transform` and includes live scroll offsets) so scrolling never drifts.
        let Some(live_bounds) = tree.visual_bounds(source_occ.node()) else {
            return;
        };
        let dx = active_rect.x - live_bounds.x;
        let dy = active_rect.y - live_bounds.y;
        let affine = if dx.abs() > 0.01 || dy.abs() > 0.01 {
            Some(Affine2d::translation([dx, dy]))
        } else {
            None
        };
        tree.set_paint_transform(source_occ.node(), affine);
        self.source_paint_shifted = affine.map(|_| source_occ);
    }

    pub(super) fn sync_overlay_and_indicator(
        &mut self,
        tree: &mut UiTree,
        floating: &mut OverlayRequests,
        parts: &[PartBinding],
        hit: Option<CollisionHit>,
    ) {
        let Some(drag) = self.active.as_ref().filter(|d| d.is_promoted()) else {
            if let Some(overlay) = part_node(parts, SORTABLE_OVERLAY) {
                self.park_overlay(tree, floating, overlay);
            } else if let Some(old) = self.overlay_layer.take() {
                Self::release_managed_layer(tree, floating, old);
            }
            if let Some(indicator) = part_node(parts, SORTABLE_DROP_INDICATOR) {
                self.park_indicator(tree, floating, indicator);
            } else if let Some(old) = self.indicator_layer.take() {
                Self::release_managed_layer(tree, floating, old);
            }
            return;
        };

        let active_rect = drag.active_rect;
        let surface = drag.surface;
        let drag_seat = drag.seat();
        let source_occ = drag.source.identity;
        let rejected = drag.rejected;

        if let Some(overlay) = part_node(parts, SORTABLE_OVERLAY) {
            if let Some(owner) =
                Self::adopt_managed_layer(&mut self.overlay_layer, tree, floating, overlay)
            {
                tree.set_panel_presence(owner, PanelPresence::InFlowReveal);
                tree.set_control_debug_overlay(overlay, true);
                tree.set_control_focus_mode(overlay, Some(FocusMode::None));
                Self::ensure_managed_layer_inert(tree, overlay);
                if floating.opening(tree, overlay).is_none()
                    || tree.layer_surface(overlay) != Some(surface)
                {
                    let mut layer = overlay::layer(overlay, LayerKind::Persistent);
                    layer.occlude = false;
                    layer.placement_target = Some(PlacementTarget::Point([0.0, 0.0]));
                    layer.placement = Some(Placement::default().with(|placement| {
                        placement.side = PlacementSide::Below;
                        placement.align = PlacementAlign::Start;
                        placement.gap = 0.0;
                        placement.margin = 0.0;
                        placement.adjustments = PlacementAdjustments::empty();
                    }));
                    let seat = floating.seat_for_request(tree, overlay, drag_seat);
                    if let Ok(opening) =
                        floating.present(tree, FloatingRequest::new(surface, seat, layer))
                        && let Some(managed) = self.overlay_layer.as_mut()
                    {
                        managed.opening = Some(opening);
                    }
                }
                let cur = tree.local_bounds(overlay);
                if let Ok(mut node_mut) = tree.node_mut(overlay) {
                    if let Some(cur) = cur
                        && (cur.x != 0.0 || cur.y != 0.0)
                        && cur.width > 0.0
                        && cur.height > 0.0
                    {
                        let _ = node_mut
                            .set_bounds(fret_render::Rect::new(0.0, 0.0, cur.width, cur.height));
                    }
                    let _ = node_mut.set_transform(Transform2d {
                        translate: [active_rect.x, active_rect.y],
                        ..Default::default()
                    });
                }
            }
            if let Some(prev) = self.source_paint_shifted.take()
                && prev.is_live_in(tree)
            {
                tree.set_paint_transform(prev.node(), None);
            }
        } else {
            if let Some(old) = self.overlay_layer.take() {
                Self::release_managed_layer(tree, floating, old);
            }
            if self.displacement == DisplacementMode::Transform {
                self.update_source_paint_shift(tree, source_occ, active_rect);
            } else if let Some(prev) = self.source_paint_shifted.take()
                && prev.is_live_in(tree)
            {
                tree.set_paint_transform(prev.node(), None);
            }
        }

        if let Some(indicator) = part_node(parts, SORTABLE_DROP_INDICATOR) {
            if self.displacement == DisplacementMode::Indicator
                && !rejected
                && let Some(hit) = hit
            {
                let authored_thickness = tree
                    .local_bounds(indicator)
                    .map(|b| {
                        let min_side = b.width.min(b.height);
                        if min_side > 0.0 { min_side } else { 2.0 }
                    })
                    .unwrap_or(2.0);
                if let Some(rect) = compute_indicator_rect(&self.scratch, hit, authored_thickness) {
                    self.indicator_rect = Some(rect);
                    if let Some(owner) = Self::adopt_managed_layer(
                        &mut self.indicator_layer,
                        tree,
                        floating,
                        indicator,
                    ) {
                        tree.set_panel_presence(owner, PanelPresence::InFlowReveal);
                        tree.set_control_debug_overlay(indicator, true);
                        tree.set_control_focus_mode(indicator, Some(FocusMode::None));
                        Self::ensure_managed_layer_inert(tree, indicator);
                        if floating.opening(tree, indicator).is_none()
                            || tree.layer_surface(indicator) != Some(surface)
                        {
                            let mut layer = overlay::layer(indicator, LayerKind::Persistent);
                            layer.occlude = false;
                            layer.placement_target = Some(PlacementTarget::Point([0.0, 0.0]));
                            layer.placement = Some(Placement::default().with(|placement| {
                                placement.side = PlacementSide::Below;
                                placement.align = PlacementAlign::Start;
                                placement.gap = 0.0;
                                placement.margin = 0.0;
                                placement.adjustments = PlacementAdjustments::empty();
                            }));
                            let seat = floating.seat_for_request(tree, indicator, drag_seat);
                            if let Ok(opening) =
                                floating.present(tree, FloatingRequest::new(surface, seat, layer))
                                && let Some(managed) = self.indicator_layer.as_mut()
                            {
                                managed.opening = Some(opening);
                            }
                        }
                        if let Ok(mut node_mut) = tree.node_mut(indicator) {
                            let _ = node_mut.set_bounds(fret_render::Rect::new(
                                0.0,
                                0.0,
                                rect.width,
                                rect.height,
                            ));
                            let _ = node_mut.set_transform(Transform2d {
                                translate: [rect.x, rect.y],
                                ..Default::default()
                            });
                        }
                    }
                } else {
                    self.park_indicator(tree, floating, indicator);
                }
            } else {
                self.park_indicator(tree, floating, indicator);
            }
        } else if let Some(old) = self.indicator_layer.take() {
            self.indicator_rect = None;
            Self::release_managed_layer(tree, floating, old);
        }
    }

    /// Updates `scratch.displacements` spring targets against `scratch.desired_offsets` in `O(N)`
    /// without nested scans or steady-state heap allocations.
    pub(super) fn retarget_displacements(
        &mut self,
        tree: &mut UiTree,
        reduced_motion: bool,
    ) -> bool {
        let config = displacement_spring_config();
        self.scratch.desired_map.clear();
        for &(occ, target) in &self.scratch.desired_offsets {
            self.scratch.desired_map.insert(occ, target);
        }
        self.scratch.displaced_set.clear();
        for entry in &mut self.scratch.displacements {
            self.scratch.displaced_set.insert(entry.occupant);
            let desired = self
                .scratch
                .desired_map
                .get(&entry.occupant)
                .copied()
                .unwrap_or([0.0, 0.0]);
            if entry.target != desired {
                entry.target = desired;
                if reduced_motion {
                    entry.spring = DragSpring2D::new(desired, config);
                } else {
                    entry.spring.release(desired);
                }
            } else if reduced_motion && !entry.spring.settled() {
                entry.spring = DragSpring2D::new(desired, config);
            }
        }
        for &(occupant, desired) in &self.scratch.desired_offsets {
            if !self.scratch.displaced_set.insert(occupant) {
                continue;
            }
            let mut spring = if reduced_motion {
                DragSpring2D::new(desired, config)
            } else {
                let mut s = DragSpring2D::new([0.0, 0.0], config);
                s.release(desired);
                s
            };
            if reduced_motion {
                spring.set_travel(false);
            }
            self.scratch.displacements.push(DisplacedSibling {
                occupant,
                spring,
                target: desired,
            });
        }
        self.apply_displacement_transforms(tree)
    }

    fn apply_displacement_transforms(&mut self, tree: &mut UiTree) -> bool {
        let mut moving = false;
        let mut idx = 0;
        while idx < self.scratch.displacements.len() {
            let entry = self.scratch.displacements[idx];
            if !entry.occupant.is_live_in(tree) {
                self.scratch.displacements.swap_remove(idx);
                continue;
            }
            let pos = entry.spring.position();
            let settled = entry.spring.settled();
            if settled && entry.target == [0.0, 0.0] {
                tree.set_paint_transform(entry.occupant.node(), None);
                self.scratch.displacements.swap_remove(idx);
                continue;
            }
            let affine = if pos[0].abs() > 0.01 || pos[1].abs() > 0.01 {
                Some(Affine2d::translation(pos))
            } else {
                None
            };
            tree.set_paint_transform(entry.occupant.node(), affine);
            if !settled {
                moving = true;
            }
            idx += 1;
        }
        moving
    }

    pub(super) fn announce_if_subscribed(
        &self,
        tree: &mut UiTree,
        surface: NodeId,
        build: impl FnOnce(&Self, &UiTree) -> String,
    ) {
        if tree.has_a11y_announcement_subscribers(surface) {
            let msg = build(self, tree);
            tree.announce(surface, &msg, LiveRegion::Polite);
        }
    }

    pub(super) fn node_label(
        &self,
        keys: &crate::runtime::PartKeys,
        tree: &UiTree,
        node: NodeId,
    ) -> SmolStr {
        if let Some(sem) = tree.semantic_node(node)
            && let Some(label) = sem.label
            && !label.is_empty()
        {
            return label;
        }
        if let Some(key) = keys.get(&node).and_then(RowKey::as_str)
            && !key.is_empty()
        {
            return SmolStr::new(key);
        }
        self.copy().item_fallback.clone()
    }

    pub(super) fn container_label(
        &self,
        keys: &crate::runtime::PartKeys,
        tree: &UiTree,
        node: NodeId,
    ) -> SmolStr {
        if let Some(sem) = tree.semantic_node(node)
            && let Some(label) = sem.label
            && !label.is_empty()
        {
            return label;
        }
        if let Some(key) = keys.get(&node).and_then(RowKey::as_str)
            && !key.is_empty()
        {
            return SmolStr::new(key);
        }
        self.copy().container_fallback.clone()
    }

    fn expand_template(
        template: &str,
        label: &str,
        position: usize,
        total: usize,
        container: &str,
    ) -> String {
        let mut out = String::with_capacity(template.len() + label.len() + container.len() + 16);
        let mut rest = template;
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            let after = &rest[open + 1..];
            let Some(close) = after.find('}') else {
                out.push('{');
                rest = after;
                break;
            };
            match &after[..close] {
                "label" => out.push_str(label),
                "position" => {
                    use std::fmt::Write as _;
                    let _ = write!(out, "{position}");
                }
                "total" => {
                    use std::fmt::Write as _;
                    let _ = write!(out, "{total}");
                }
                "container" => out.push_str(container),
                other => {
                    out.push('{');
                    out.push_str(other);
                    out.push('}');
                }
            }
            rest = &after[close + 1..];
        }
        out.push_str(rest);
        out
    }

    pub(super) fn format_picked(&self, label: &str, position: usize, total: usize) -> String {
        Self::expand_template(&self.copy().picked, label, position, total, "")
    }

    pub(super) fn format_moved(&self, label: &str, position: usize, total: usize) -> String {
        Self::expand_template(&self.copy().moved, label, position, total, "")
    }

    pub(super) fn format_moved_container(
        &self,
        label: &str,
        container: &str,
        position: usize,
        total: usize,
    ) -> String {
        Self::expand_template(
            &self.copy().moved_container,
            label,
            position,
            total,
            container,
        )
    }

    pub(super) fn format_dropped(&self, label: &str, position: usize, total: usize) -> String {
        Self::expand_template(&self.copy().dropped, label, position, total, "")
    }

    pub(super) fn format_cancelled(&self, label: &str) -> String {
        Self::expand_template(&self.copy().cancelled, label, 0, 0, "")
    }

    pub(super) fn format_rejected(&self, label: &str) -> String {
        Self::expand_template(&self.copy().rejected, label, 0, 0, "")
    }

    fn wrapped_state_for_wrapper(
        &self,
        tree: &UiTree,
        wrapper: NodeId,
    ) -> Option<WrappedSortableHandleState> {
        let &item_idx = self.scratch.handle_by_node.get(&wrapper)?;
        let item_meta = self.scratch.owned_items.get(item_idx)?;
        let list_meta = self.scratch.owned_lists.get(item_meta.list_index)?;
        let active = self
            .active
            .as_ref()
            .filter(|d| d.is_promoted() && self.enabled && d.source.identity.is_live_in(tree));
        let dragging = active.is_some_and(|d| d.source.node() == item_meta.node);
        let keyboard_dragging = dragging && active.is_some_and(|d| d.mode == DragMode::Keyboard);
        let handle_enabled = self.enabled && item_meta.key_valid && !list_meta.duplicate_key;
        Some(WrappedSortableHandleState {
            enabled: handle_enabled,
            dragging,
            keyboard_dragging,
        })
    }

    fn keys_for_target(&self, enabled: bool, keyboard_active: bool) -> ControlKeys {
        if !enabled {
            return ControlKeys::empty();
        }
        let mut keys = ControlKeys::SPACE | ControlKeys::ENTER;
        if keyboard_active {
            keys |= ControlKeys::HORIZONTAL | ControlKeys::VERTICAL | ControlKeys::EDGES;
        }
        keys
    }

    pub(crate) fn project(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        let root = control.root;
        let active = self
            .active
            .as_ref()
            .filter(|drag| drag.is_promoted() && self.enabled && drag.is_live_basic(tree, root));
        let has_lists = self
            .scratch
            .owned_lists
            .first()
            .is_some_and(|list| list.explicit_list);
        let root_orientation = container_orientation(tree, root, self.orientation);
        let root_orientation_str = orientation_attr(root_orientation);
        let rejected = active.map_or(self.preview_rejected, |drag| drag.rejected);
        let target = active.and_then(|drag| drag.target.as_ref());

        // Root projection (`Role::List` for single-list, `Role::Group` for multi-container Kanban).
        let mut root_proj = Projection {
            state: Some(if active.is_some() { "dragging" } else { "idle" }),
            ..Projection::default()
        };
        root_proj.pseudo.set(P::DRAGGING, active.is_some());
        root_proj.pseudo.set(P::INVALID, rejected);
        root_proj.semantics.orientation = Some(root_orientation);
        root_proj.attr("data-orientation", root_orientation_str);
        if let Some(drag) = active {
            root_proj.attr("data-dragging", "true");
            root_proj.attr("data-drag-mode", drag.mode.as_str());
        }
        if has_lists {
            projector.project(tree, &SPEC, root, None, root_proj);
        } else {
            projector.project_rules(tree, root, ROOT_LIST_PROJECTION, None, root_proj);
        }

        // Owned `sortable_list` projections (linear over unified topology).
        for list in &self.scratch.owned_lists {
            if !list.explicit_list {
                continue;
            }
            let list_node = list.node;
            let empty = list.item_count() == 0;
            let list_orientation = container_orientation(tree, list_node, self.orientation);
            let targeted = target.is_some_and(|t| t.container.identity == list.occupant);
            tree.set_pseudo_state(list_node, P::DRAG_OVER, targeted);
            let mut list_proj = Projection {
                state: Some(if targeted { "over" } else { "idle" }),
                ..Projection::default()
            };
            list_proj.pseudo.set(P::DRAG_OVER, targeted);
            list_proj
                .pseudo
                .set(P::INVALID, list.duplicate_key || (targeted && rejected));
            list_proj.semantics.orientation = Some(list_orientation);
            list_proj.attr("data-orientation", orientation_attr(list_orientation));
            if targeted && !rejected {
                list_proj.attr("data-drop-target", "true");
            }
            if empty {
                list_proj.attr("data-empty", "true");
            }
            projector.project(tree, &SPEC, list_node, Some(SORTABLE_LIST), list_proj);
        }

        // Owned `sortable_item` and `sortable_handle` projections + `LogicalFocusRow`.
        for item in &self.scratch.owned_items {
            let item_node = item.node;
            let list = &self.scratch.owned_lists[item.list_index];
            let dragging = active.is_some_and(|drag| drag.source.node() == item_node);
            let keyboard_dragging =
                dragging && active.is_some_and(|drag| drag.mode == DragMode::Keyboard);
            let targeted = target.is_some_and(|t| {
                t.hovered_item
                    .as_ref()
                    .is_some_and(|occ| occ.identity == item.occupant)
            });
            let handle = item.handle;
            let item_operable = self.enabled && item.key_valid && !list.duplicate_key;

            tree.set_pseudo_state(item_node, P::DRAGGING, dragging);
            tree.set_pseudo_state(item_node, P::DRAG_OVER, targeted);

            let mut item_proj = Projection {
                state: Some(if dragging {
                    "dragging"
                } else if targeted {
                    "over"
                } else {
                    "idle"
                }),
                ..Projection::default()
            };
            item_proj.pseudo.set(P::DRAGGING, dragging);
            item_proj.pseudo.set(P::DRAG_OVER, targeted);
            item_proj.pseudo.set(P::SELECTED, dragging);
            item_proj
                .pseudo
                .set(P::INVALID, item.duplicate_key || (targeted && rejected));
            if dragging {
                item_proj.attr("data-dragging", "true");
            }
            if targeted {
                if rejected {
                    item_proj.attr("data-preview-rejected", "true");
                } else {
                    item_proj.attr("data-drop-target", "true");
                }
                if let Some(t) = target {
                    item_proj.attr("data-drop-edge", t.edge.as_str());
                }
            }
            if handle.is_none() {
                item_proj.semantics.actions = activatable(item_operable);
                item_proj.semantics.pressed = Some(dragging);
                tree.set_control_focus_mode(item_node, Some(FocusMode::All));
                tree.set_control_keys(
                    item_node,
                    self.keys_for_target(item_operable, keyboard_dragging),
                );
            } else {
                tree.set_control_focus_mode(item_node, None);
                tree.set_control_keys(item_node, ControlKeys::empty());
            }
            projector.project(tree, &SPEC, item_node, Some(SORTABLE_ITEM), item_proj);

            let logical_row = item.key.as_ref().filter(|_| item.key_valid).map(|key| {
                LogicalFocusRow::new(
                    key.focus_key(),
                    item.index_in_list,
                    if list.explicit_list && list.key_valid {
                        list.key.as_ref().map(RowKey::focus_key)
                    } else {
                        None
                    },
                )
            });

            if let Some(handle_node) = handle {
                let is_contents = Self::is_display_contents(tree, handle_node);
                tree.set_control_suppress_default_click(handle_node, is_contents);
                tree.set_pseudo_state(handle_node, P::DRAGGING, dragging);
                let mut handle_proj = Projection {
                    state: Some(if dragging { "dragging" } else { "idle" }),
                    ..Projection::default()
                };
                handle_proj.pseudo.set(P::DRAGGING, dragging);
                if dragging {
                    handle_proj.attr("data-dragging", "true");
                }
                if is_contents {
                    tree.set_control_focus_mode(handle_node, None);
                    tree.set_control_keys(handle_node, ControlKeys::empty());
                    tree.clear_logical_focus_item(handle_node);
                    projector.project_rules(
                        tree,
                        handle_node,
                        HANDLE_WRAPPER,
                        Some(SORTABLE_HANDLE),
                        handle_proj,
                    );
                    if let Some(wrapped) = self
                        .wrapped_handle_for(handle_node)
                        .filter(|occ| occ.is_live_in(tree))
                    {
                        if let Some(row) = logical_row {
                            tree.set_logical_focus_row(wrapped.node(), root, row);
                        } else {
                            tree.clear_logical_focus_item(wrapped.node());
                        }
                    }
                } else {
                    handle_proj.semantics.pressed = Some(dragging);
                    handle_proj.semantics.actions = activatable(item_operable);
                    tree.set_control_focus_mode(handle_node, Some(FocusMode::All));
                    tree.set_control_keys(
                        handle_node,
                        self.keys_for_target(item_operable, keyboard_dragging),
                    );
                    projector.project(tree, &SPEC, handle_node, Some(SORTABLE_HANDLE), handle_proj);
                    if let Some(row) = logical_row {
                        tree.set_logical_focus_row(handle_node, root, row);
                    } else {
                        tree.clear_logical_focus_item(handle_node);
                    }
                }
            } else if let Some(row) = logical_row {
                tree.set_logical_focus_row(item_node, root, row);
            } else {
                tree.clear_logical_focus_item(item_node);
            }
        }

        // `sortable_overlay` projection.
        if let Some(overlay) = control.part(SORTABLE_OVERLAY) {
            let mut overlay_proj = Projection {
                state: Some(if active.is_some() { "dragging" } else { "idle" }),
                ..Projection::default()
            };
            overlay_proj.pseudo.set(P::DRAGGING, active.is_some());
            overlay_proj.semantics.inert = true;
            overlay_proj.semantics.live_off = true;
            if active.is_some() {
                overlay_proj.attr("data-dragging", "true");
            }
            projector.project(tree, &SPEC, overlay, Some(SORTABLE_OVERLAY), overlay_proj);
        }

        // `sortable_drop_indicator` projection.
        if let Some(indicator) = control.part(SORTABLE_DROP_INDICATOR) {
            let target_orientation = target
                .map(|t| container_orientation(tree, t.container.identity.node(), self.orientation))
                .unwrap_or(root_orientation);
            let mut ind_proj = Projection::default();
            ind_proj.semantics.inert = true;
            ind_proj.semantics.live_off = true;
            ind_proj.attr("data-orientation", orientation_attr(target_orientation));
            if let Some(t) = target
                && self.displacement == DisplacementMode::Indicator
                && !rejected
            {
                ind_proj.attr("data-drop-edge", t.edge.as_str());
            }
            projector.project(
                tree,
                &SPEC,
                indicator,
                Some(SORTABLE_DROP_INDICATOR),
                ind_proj,
            );
        }
    }

    pub(in crate::runtime) fn restore_focus_request(
        &self,
        tree: &mut UiTree,
        _control: &ControlState,
        request: LogicalFocusRestore,
    ) {
        if !request.is_current(tree) {
            return;
        }
        let Some(target_key) = RowKey::from_focus_key(&request.key) else {
            return;
        };
        let parent_key = request
            .previous_parent
            .as_deref()
            .and_then(RowKey::from_focus_key);

        // 1. Prefer exact composite `(container_key, item_key)` match to isolate duplicate keys
        //    across distinct columns unambiguously.
        if let Some(ref expected_parent) = parent_key {
            for item in &self.scratch.owned_items {
                if !item.key_valid || item.key.as_ref() != Some(&target_key) {
                    continue;
                }
                let list = &self.scratch.owned_lists[item.list_index];
                if list.explicit_list
                    && list.key_valid
                    && list.key.as_ref() == Some(expected_parent)
                {
                    let focus_node = self.focus_target_for_item(tree, item.node);
                    if ControlAdmission::Routed(request.surface, request.seat).allows(
                        tree,
                        focus_node,
                        Interaction::Focus,
                    ) && tree.set_focus_for_seat(request.surface, request.seat, focus_node)
                    {
                        return;
                    }
                }
            }
        }

        // 2. Fallback across columns (e.g. after cross-container move) ONLY when the item key
        //    is globally unique across all owned items in this Sortable.
        if self.scratch.global_item_key_counts.get(&target_key) == Some(&1) {
            for item in &self.scratch.owned_items {
                if !item.key_valid || item.key.as_ref() != Some(&target_key) {
                    continue;
                }
                let focus_node = self.focus_target_for_item(tree, item.node);
                if ControlAdmission::Routed(request.surface, request.seat).allows(
                    tree,
                    focus_node,
                    Interaction::Focus,
                ) && tree.set_focus_for_seat(request.surface, request.seat, focus_node)
                {
                    return;
                }
            }
        }
    }

    pub(in crate::runtime) fn reconcile(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
    ) {
        // Invalidate cached topology fingerprint on structural/flush reconciliation so
        // reparenting or key edits are picked up immediately on the next pass.
        if let Some(control) = runtime.controls.get_mut(id)
            && let Behavior::Sortable(sortable) = &mut control.behavior
        {
            sortable.scratch.topology_parts_fingerprint = 0;
        }
        Self::reconcile_active_drag(runtime, tree, id);
    }

    /// Advances active spring displacements and reconciles scroll-driven collision updates (0 B!).
    pub(super) fn schedule_displacement_motion(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        root: NodeId,
        moving: bool,
    ) {
        if moving {
            if !runtime
                .timed
                .schedule_motion(tree, id, root, WakeReason::Controller)
            {
                if let Some(control) = runtime.controls.get_mut(id)
                    && let Behavior::Sortable(sortable) = &mut control.behavior
                {
                    let config = displacement_spring_config();
                    for entry in &mut sortable.scratch.displacements {
                        entry.spring = DragSpring2D::new(entry.target, config);
                    }
                    let _ = sortable.apply_displacement_transforms(tree);
                }
                runtime.timed.remove(&id);
            }
        } else {
            runtime.timed.remove(&id);
        }
    }

    pub(in crate::runtime) fn advance_active(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        elapsed: Duration,
        reduced_motion: bool,
    ) {
        if runtime.active.sortables.is_empty() {
            return;
        }
        let mut work = std::mem::take(&mut runtime.scratch.sortable);
        work.clear();
        work.extend(runtime.active.sortables.iter().copied());
        work.sort_unstable();

        for &id in &work {
            let Some(control) = runtime.controls.get(id) else {
                runtime.active.sortables.remove(&id);
                runtime.timed.remove(&id);
                continue;
            };
            let valid = match &control.behavior {
                Behavior::Sortable(s) => s.active.as_ref().is_some_and(|drag| {
                    s.enabled && drag.is_live_full(&control.keys, tree, s, control.root)
                }),
                _ => false,
            };
            if !valid {
                let _ = Self::cancel_active(runtime, tree, id, ChangeSource::Programmatic, true);
                continue;
            }

            // Re-run pointer collision whenever ANY scroll revision changed while pointer is
            // stationary (covers ancestor scroll_view, self scroll, descendant scroll, and chains!).
            let scrolled_pointer = match &runtime.controls[id].behavior {
                Behavior::Sortable(s) => s.active.as_ref().and_then(|drag| {
                    if !drag.is_promoted() || drag.mode != DragMode::Pointer {
                        return None;
                    }
                    let cur_rev = tree.scroll_revision();
                    (cur_rev != drag.last_scroll_revision).then_some((
                        drag.pointer,
                        drag.lease
                            .map_or(ChangeSource::Mouse, |l| l.pointer().source()),
                    ))
                }),
                _ => None,
            };
            if let Some((point, source)) = scrolled_pointer {
                Self::update_pointer_drag(runtime, tree, id, point, source, false);
            }

            // Advance active sibling displacement springs (0 B!).
            let dt = elapsed.as_secs_f32();
            let (still_moving, root) = {
                let control = &mut runtime.controls[id];
                let root = control.root;
                let Behavior::Sortable(sortable) = &mut control.behavior else {
                    continue;
                };
                if !sortable.scratch.displacements.is_empty() {
                    let config = displacement_spring_config();
                    for entry in &mut sortable.scratch.displacements {
                        if reduced_motion {
                            entry.spring = DragSpring2D::new(entry.target, config);
                        } else if dt > 0.0 {
                            let _ = entry.spring.advance(dt);
                        }
                    }
                }
                (sortable.apply_displacement_transforms(tree), root)
            };
            Self::schedule_displacement_motion(runtime, tree, id, root, still_moving);
        }
        work.clear();
        runtime.scratch.sortable = work;
    }

    pub(in crate::runtime) fn advance_timed(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        elapsed: Duration,
        reduced_motion: bool,
    ) {
        if runtime.active.sortables.contains(&id) {
            return;
        }
        let dt = elapsed.as_secs_f32();
        let (still_moving, root) = {
            let Some(control) = runtime.controls.get_mut(id) else {
                runtime.timed.remove(&id);
                return;
            };
            let root = control.root;
            let Behavior::Sortable(sortable) = &mut control.behavior else {
                runtime.timed.remove(&id);
                return;
            };
            let config = displacement_spring_config();
            for entry in &mut sortable.scratch.displacements {
                if reduced_motion {
                    entry.spring = DragSpring2D::new(entry.target, config);
                } else if dt > 0.0 {
                    let _ = entry.spring.advance(dt);
                }
            }
            (sortable.apply_displacement_transforms(tree), root)
        };
        Self::schedule_displacement_motion(runtime, tree, id, root, still_moving);
    }

    /// Re-applies floating overlay, source paint shift, and drop-indicator bounds/transforms
    /// after a layout pass during active drags (0 B when idle!).
    pub(in crate::runtime) fn sync_all_active_layout(runtime: &mut BaseRuntime, tree: &mut UiTree) {
        if runtime.active.sortables.is_empty() {
            return;
        }
        let mut work = std::mem::take(&mut runtime.scratch.sortable);
        work.clear();
        work.extend(runtime.active.sortables.iter().copied());
        for &id in &work {
            let Some(control) = runtime.controls.get_mut(id) else {
                continue;
            };
            let ControlState {
                keys,
                root,
                parts,
                behavior,
                ..
            } = control;
            let Behavior::Sortable(sortable) = behavior else {
                continue;
            };
            let Some(drag) = sortable.active.as_ref().filter(|d| d.is_promoted()) else {
                continue;
            };
            let is_keyboard = drag.mode == DragMode::Keyboard;
            let surface = drag.surface;
            let seat = drag.seat();
            let source_occ = drag.source.identity;
            let source_size = drag.source_size;

            // In keyboard mode, refresh surface geometry on layout change so scroll/layout shifts
            // keep `active_rect` and `indicator_rect` aligned with the resolved target slot.
            let mut active_rect = drag.active_rect;
            if is_keyboard {
                ensure_topology(tree, *root, parts, keys, &mut sortable.scratch);
                refresh_geometry(
                    tree,
                    surface,
                    seat,
                    *root,
                    sortable.orientation,
                    &mut sortable.scratch,
                );
                if let Some(hit) = sortable.active_hit_from_scratch() {
                    let live_list_idx = sortable
                        .scratch
                        .lists
                        .iter()
                        .position(|l| {
                            sortable
                                .active
                                .as_ref()
                                .is_some_and(|d| d.live_container_node == l.node)
                        })
                        .unwrap_or(0);
                    if let Some(slot_rect) = compute_keyboard_slot_rect(
                        &sortable.scratch,
                        live_list_idx,
                        hit,
                        source_size,
                    ) {
                        active_rect = slot_rect;
                        if let Some(drag_mut) = sortable.active.as_mut() {
                            drag_mut.active_rect = slot_rect;
                        }
                    }
                    if sortable.displacement == DisplacementMode::Indicator
                        && !sortable.active.as_ref().is_some_and(|d| d.rejected)
                        && let Some(indicator) = part_node(parts, SORTABLE_DROP_INDICATOR)
                    {
                        let thickness = tree
                            .local_bounds(indicator)
                            .map(|b| {
                                let min_side = b.width.min(b.height);
                                if min_side > 0.0 { min_side } else { 2.0 }
                            })
                            .unwrap_or(2.0);
                        sortable.indicator_rect =
                            compute_indicator_rect(&sortable.scratch, hit, thickness);
                    }
                }
            }

            if let Some(overlay) = part_node(parts, SORTABLE_OVERLAY) {
                let cur = tree.local_bounds(overlay);
                if let Ok(mut node_mut) = tree.node_mut(overlay) {
                    if let Some(cur) = cur
                        && (cur.x != 0.0 || cur.y != 0.0)
                        && cur.width > 0.0
                        && cur.height > 0.0
                    {
                        let _ = node_mut
                            .set_bounds(fret_render::Rect::new(0.0, 0.0, cur.width, cur.height));
                    }
                    let _ = node_mut.set_transform(Transform2d {
                        translate: [active_rect.x, active_rect.y],
                        ..Default::default()
                    });
                }
            } else if sortable.displacement == DisplacementMode::Transform {
                sortable.update_source_paint_shift(tree, source_occ, active_rect);
            }
            if let Some(indicator) = part_node(parts, SORTABLE_DROP_INDICATOR)
                && let Some(rect) = sortable.indicator_rect
                && let Ok(mut node_mut) = tree.node_mut(indicator)
            {
                let _ =
                    node_mut.set_bounds(fret_render::Rect::new(0.0, 0.0, rect.width, rect.height));
                let _ = node_mut.set_transform(Transform2d {
                    translate: [rect.x, rect.y],
                    ..Default::default()
                });
            }
        }
        work.clear();
        runtime.scratch.sortable = work;
    }

    pub(super) fn collect_geometry(
        &mut self,
        keys: &crate::runtime::PartKeys,
        tree: &UiTree,
        surface: NodeId,
        seat: fret_core::SeatId,
        root: NodeId,
        parts: &[PartBinding],
    ) {
        ensure_topology(tree, root, parts, keys, &mut self.scratch);
        refresh_geometry(
            tree,
            surface,
            seat,
            root,
            self.orientation,
            &mut self.scratch,
        );
    }

    pub(super) fn active_hit_from_scratch(&self) -> Option<CollisionHit> {
        let drag = self.active.as_ref().filter(|d| d.is_promoted())?;
        let target = drag.target.as_ref()?;
        let to_list_index = self
            .scratch
            .lists
            .iter()
            .position(|l| l.occupant == target.container.identity)?;
        let hovered_item_index = target.hovered_item.as_ref().and_then(|hov| {
            self.scratch
                .items
                .iter()
                .position(|i| i.occupant == hov.identity)
        });
        Some(CollisionHit {
            to_list_index,
            to_list_node: target.container.identity.node(),
            hovered_item_index,
            hovered_item_node: hovered_item_index.map(|idx| self.scratch.items[idx].node),
            to_index: target.to_index,
            edge: target.edge,
        })
    }
}

fn orientation_attr(orientation: Orientation) -> &'static str {
    if orientation == Orientation::Horizontal {
        "horizontal"
    } else {
        "vertical"
    }
}

fn part_node(parts: &[PartBinding], part: PartId) -> Option<NodeId> {
    parts
        .iter()
        .find(|binding| binding.owner.part == part)
        .map(|binding| binding.node)
}

fn next_subtree_node(
    tree: &UiTree,
    root: NodeId,
    mut current: NodeId,
    descend: bool,
) -> Option<NodeId> {
    if descend && let Some(&first_child) = tree.children(current).first() {
        return Some(first_child);
    }
    loop {
        let parent = tree.parent(current)?;
        let siblings = tree.children(parent);
        if let Some(pos) = siblings.iter().position(|&node| node == current)
            && let Some(&next) = siblings.get(pos + 1)
        {
            return Some(next);
        }
        if parent == root {
            return None;
        }
        current = parent;
    }
}

impl BaseRuntime {
    fn find_wrapped_sortable_handle(
        &self,
        tree: &UiTree,
        owner_sortable: ControlId,
        wrapper: NodeId,
    ) -> Option<OccupantId> {
        if !Sortable::is_display_contents(tree, wrapper) {
            return None;
        }
        let mut cursor = tree.children(wrapper).first().copied();
        let mut fallback = None;
        while let Some(node) = cursor {
            if tree.layers().is_layer_root(node) || !tree.is_available(node) {
                cursor = next_subtree_node(tree, wrapper, node, false);
                continue;
            }
            // Enforce controller boundary: never descend into a nested Sortable controller.
            if let Some(cid) = self.control(node)
                && cid != owner_sortable
                && matches!(self.controls[cid].behavior, Behavior::Sortable(_))
            {
                cursor = next_subtree_node(tree, wrapper, node, false);
                continue;
            }
            let eligible = tree.eligibility(node);
            if !eligible.is_painted() {
                cursor = next_subtree_node(tree, wrapper, node, false);
                continue;
            }
            if let Some(cid) = self.control(node)
                && matches!(
                    self.controls[cid].spec.kind,
                    ControlKind::Button | ControlKind::HoldButton
                )
            {
                let trigger = self.controls[cid]
                    .part(crate::registry::TRIGGER)
                    .unwrap_or(node);
                if tree.is_available(trigger)
                    && tree.eligibility(trigger).is_painted()
                    && tree.eligibility(trigger).is_focus_eligible()
                    && let Some(occ) = tree.occupant_id(trigger)
                {
                    return Some(occ);
                }
                // Do not descend into an unavailable/disabled button's children.
                cursor = next_subtree_node(tree, wrapper, node, false);
                continue;
            }
            if fallback.is_none()
                && self.control(node).is_none()
                && self.part_owner(node).is_none()
                && eligible.is_focus_eligible()
                && (tree.focus_mode(node) == FocusMode::All
                    || tree
                        .style(node)
                        .is_some_and(|style| style.tab_index.unwrap_or(-1) >= 0))
            {
                fallback = tree.occupant_id(node);
            }
            cursor = next_subtree_node(tree, wrapper, node, true);
        }
        fallback
    }

    pub(in crate::runtime) fn wrapped_sortable_handle_owner(
        &self,
        tree: &UiTree,
        target: NodeId,
    ) -> Option<(ControlId, NodeId)> {
        let mut cursor = tree.parent(target);
        while let Some(node) = cursor {
            if let Some(owner) = self.part_owner(node)
                && owner.part == SORTABLE_HANDLE
                && let Some(control) = self.controls.get(owner.control)
                && let Behavior::Sortable(sortable) = &control.behavior
                && sortable
                    .wrapped_handle_for(node)
                    .is_some_and(|occ| occ.node() == target && occ.is_live_in(tree))
            {
                return Some((owner.control, node));
            }
            if tree.layers().is_layer_root(node) {
                break;
            }
            cursor = tree.parent(node);
        }
        None
    }

    pub(in crate::runtime) fn wrapped_sortable_handle_state(
        &self,
        tree: &UiTree,
        target: NodeId,
    ) -> Option<WrappedSortableHandleState> {
        let (id, wrapper) = self.wrapped_sortable_handle_owner(tree, target)?;
        let Behavior::Sortable(sortable) = &self.controls.get(id)?.behavior else {
            return None;
        };
        sortable.wrapped_state_for_wrapper(tree, wrapper)
    }

    pub(in crate::runtime) fn is_wrapped_sortable_handle_target(
        &self,
        tree: &UiTree,
        sortable_id: ControlId,
        target: NodeId,
    ) -> bool {
        self.wrapped_sortable_handle_owner(tree, target)
            .is_some_and(|(owner_id, _)| owner_id == sortable_id)
    }

    pub(in crate::runtime) fn sync_sortable(&mut self, tree: &mut UiTree, id: ControlId) {
        // 1. Ensure unified nearest-boundary topology is up to date (linear, 0 B once warmed).
        if let Some(control) = self.controls.get_mut(id) {
            let ControlState {
                keys,
                root,
                parts,
                behavior,
                ..
            } = control;
            if let Behavior::Sortable(sortable) = behavior {
                ensure_topology(tree, *root, parts, keys, &mut sortable.scratch);
            } else {
                return;
            }
        } else {
            return;
        }

        // 2. Reconcile `Display::Contents` wrapped handles using reusable scratch (no SmallVec spill).
        let handle_count = match &self.controls[id].behavior {
            Behavior::Sortable(s) => s.scratch.owned_handles.len(),
            _ => return,
        };
        let mut desired = match &mut self.controls[id].behavior {
            Behavior::Sortable(s) => {
                let mut v = std::mem::take(&mut s.scratch.desired_handles);
                v.clear();
                v
            }
            _ => return,
        };
        for idx in 0..handle_count {
            let wrapper = match &self.controls[id].behavior {
                Behavior::Sortable(s) => s.scratch.owned_handles[idx].0,
                _ => break,
            };
            if let Some(target) = self.find_wrapped_sortable_handle(tree, id, wrapper) {
                desired.push((wrapper, target));
            }
        }

        let mut stale = match &mut self.controls[id].behavior {
            Behavior::Sortable(s) => {
                let mut v = std::mem::take(&mut s.scratch.stale_handles);
                v.clear();
                v
            }
            _ => return,
        };
        let mut delegation_invalidated = false;
        let handles_changed = match &mut self.controls[id].behavior {
            Behavior::Sortable(sortable) => {
                let changed = sortable.wrapped_handles != desired;
                if changed {
                    for &(old_wrapper, old_target) in &sortable.wrapped_handles {
                        if !desired.iter().any(|&(_, next)| next == old_target) {
                            stale.push(old_target);
                        }
                        if sortable.active.as_ref().is_some_and(|drag| {
                            drag.handle_identity.is_some_and(|hi| {
                                hi.handle.node() == old_wrapper || hi.target == old_target
                            }) && !desired
                                .iter()
                                .any(|&(w, t)| w == old_wrapper && t == old_target)
                        }) {
                            delegation_invalidated = true;
                        }
                    }
                    // Also check if an active drag lifted via a non-contents handle switched to contents.
                    if let Some(drag) = sortable.active.as_ref()
                        && let Some(hi) = drag.handle_identity
                        && desired
                            .iter()
                            .any(|&(w, t)| w == hi.handle.node() && t != hi.target)
                    {
                        delegation_invalidated = true;
                    }
                    sortable.wrapped_handles.clear();
                    sortable.wrapped_handles.extend_from_slice(&desired);
                }
                changed
            }
            _ => return,
        };

        if delegation_invalidated {
            let _ = Sortable::cancel_active(self, tree, id, ChangeSource::Programmatic, true);
        }

        for &old in &stale {
            self.reproject_wrapped_sortable_handle(tree, old, id, None);
        }

        // Sync wrapped handle projections (ensures attached Button/HoldButton always gets
        // ACTIVATE, pressed/dragging, and merged ControlKeys without order dependency).
        for &(wrapper, target) in &desired {
            let expected = match &self.controls[id].behavior {
                Behavior::Sortable(sortable) => sortable.wrapped_state_for_wrapper(tree, wrapper),
                _ => None,
            };
            self.reproject_wrapped_sortable_handle(tree, target, id, expected);
        }

        // Return reusable buffers to scratch.
        desired.clear();
        stale.clear();
        if let Behavior::Sortable(sortable) = &mut self.controls[id].behavior {
            sortable.scratch.desired_handles = desired;
            sortable.scratch.stale_handles = stale;
        }
        let _ = handles_changed;

        // 3. Reconcile `LogicalFocusRow` and `set_touch_drag` ownership cleanly (0 B once warmed).
        let (controls, floating) = (&mut self.controls, &mut self.floating);
        let ControlState {
            parts, behavior, ..
        } = &mut controls[id];
        if let Behavior::Sortable(sortable) = behavior {
            sortable.scratch.next_logical_focus.clear();
            sortable.scratch.next_touch_drag.clear();
            for item_idx in 0..sortable.scratch.owned_items.len() {
                let item = &sortable.scratch.owned_items[item_idx];
                let list = &sortable.scratch.owned_lists[item.list_index];
                let item_operable = sortable.enabled && item.key_valid && !list.duplicate_key;
                if let Some(handle_node) = item.handle {
                    if let Some(effective) = sortable.effective_handle(tree, handle_node) {
                        if item.key_valid && item.key.is_some() {
                            sortable.scratch.next_logical_focus.push(effective);
                        }
                        if item_operable && tree.is_available(effective) {
                            sortable.scratch.next_touch_drag.push(effective);
                        }
                    }
                } else if item.key_valid && item.key.is_some() {
                    sortable.scratch.next_logical_focus.push(item.node);
                }
            }

            // Clear stale logical focus mappings when items gain a handle or lose keys.
            for &prev in &sortable.logical_focus_nodes {
                if !sortable.scratch.next_logical_focus.contains(&prev) && tree.kind(prev).is_some()
                {
                    tree.clear_logical_focus_item(prev);
                }
            }
            std::mem::swap(
                &mut sortable.logical_focus_nodes,
                &mut sortable.scratch.next_logical_focus,
            );
            sortable.scratch.next_logical_focus.clear();

            // Update `set_touch_drag` strictly on valid active handles.
            for &prev in &sortable.touch_drag_nodes {
                if !sortable.scratch.next_touch_drag.contains(&prev) && tree.kind(prev).is_some() {
                    tree.set_touch_drag(prev, false);
                }
            }
            for &next in &sortable.scratch.next_touch_drag {
                if tree.kind(next).is_some() {
                    tree.set_touch_drag(next, true);
                }
            }
            std::mem::swap(
                &mut sortable.touch_drag_nodes,
                &mut sortable.scratch.next_touch_drag,
            );
            sortable.scratch.next_touch_drag.clear();

            // 4. Reconcile managed layers (`sortable_overlay` and `sortable_drop_indicator`)
            //    both when idle AND when dynamically mounted/replaced mid-drag!
            if sortable.active.as_ref().is_none_or(|d| !d.is_promoted()) {
                if let Some(overlay) = part_node(parts, SORTABLE_OVERLAY) {
                    sortable.park_overlay(tree, floating, overlay);
                } else if let Some(old) = sortable.overlay_layer.take() {
                    Sortable::release_managed_layer(tree, floating, old);
                }
                if let Some(indicator) = part_node(parts, SORTABLE_DROP_INDICATOR) {
                    sortable.park_indicator(tree, floating, indicator);
                } else if let Some(old) = sortable.indicator_layer.take() {
                    Sortable::release_managed_layer(tree, floating, old);
                }
            } else if let Some(drag) = sortable.active.as_ref() {
                let surface = drag.surface;
                let overlay_part = part_node(parts, SORTABLE_OVERLAY);
                let overlay_changed = overlay_part.and_then(|n| tree.occupant_id(n))
                    != sortable.overlay_layer.map(|l| l.occupant)
                    || overlay_part.is_some_and(|n| tree.layer_surface(n) != Some(surface));
                let indicator_part = part_node(parts, SORTABLE_DROP_INDICATOR);
                let indicator_changed = indicator_part.and_then(|n| tree.occupant_id(n))
                    != sortable.indicator_layer.map(|l| l.occupant);
                if overlay_changed || indicator_changed {
                    let hit = sortable.active_hit_from_scratch();
                    sortable.sync_overlay_and_indicator(tree, floating, parts, hit);
                }
            }
        }
    }

    pub(in crate::runtime) fn reproject_wrapped_sortable_handle(
        &mut self,
        tree: &mut UiTree,
        target: OccupantId,
        owner_id: ControlId,
        expected: Option<WrappedSortableHandleState>,
    ) {
        if !target.is_live_in(tree) {
            return;
        }
        if expected.is_none() {
            tree.set_pseudo_state(target.node(), P::DRAGGING, false);
            tree.clear_logical_focus_item(target.node());
            tree.set_touch_drag(target.node(), false);
        }
        let child_control = self
            .part_owner(target.node())
            .map(|o| o.control)
            .or_else(|| self.control(target.node()))
            .filter(|&child| child != owner_id);
        if let Some(child_id) = child_control {
            if let Some(control) = self.controls.get(child_id)
                && let Behavior::Choices(choices) = &control.behavior
                && choices.wrapped_sortable_handle() == expected
            {
                return;
            }
            self.project(tree, child_id);
            return;
        }
        // Raw focusable node (non-Button/HoldButton) inside a `Display::Contents` handle wrapper.
        let Some(state) = expected else {
            tree.set_control_semantics(target.node(), None);
            tree.set_control_keys(target.node(), ControlKeys::empty());
            tree.set_control_focus_mode(target.node(), None);
            return;
        };
        tree.set_pseudo_state(target.node(), P::DRAGGING, state.dragging);
        tree.set_control_focus_mode(target.node(), Some(FocusMode::All));
        let mut keys = if state.enabled {
            ControlKeys::SPACE | ControlKeys::ENTER
        } else {
            ControlKeys::empty()
        };
        if state.enabled && state.keyboard_dragging {
            keys |= ControlKeys::HORIZONTAL | ControlKeys::VERTICAL | ControlKeys::EDGES;
        }
        tree.set_control_keys(target.node(), keys);
        let mut semantics = tree
            .control_semantics(target.node())
            .cloned()
            .unwrap_or_default();
        if semantics.role == R::Auto {
            semantics.role = R::Button;
        }
        semantics.pressed = Some(state.dragging);
        semantics.actions = if state.enabled {
            SemanticsActions::ACTIVATE
        } else {
            SemanticsActions::empty()
        };
        tree.set_control_semantics(target.node(), Some(semantics));
    }

    pub(in crate::runtime) fn enclosing_sortable_for_node(
        &self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<ControlId> {
        let mut cursor = Some(node);
        while let Some(current) = cursor {
            if let Some(id) = self.control(current)
                && matches!(self.controls[id].behavior, Behavior::Sortable(_))
            {
                return Some(id);
            }
            if let Some(owner) = self.part_owner(current)
                && matches!(self.controls[owner.control].behavior, Behavior::Sortable(_))
            {
                return Some(owner.control);
            }
            if tree.layers().is_layer_root(current) {
                break;
            }
            cursor = tree.parent(current);
        }
        None
    }

    /// Replaces the localized status announcement copy for one `sortable` controller.
    ///
    /// Returns `false` if `tree` is not owned by this runtime or `id` is not a live `sortable`.
    pub fn set_sortable_copy(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        copy: SortableCopy,
    ) -> bool {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return false;
        }
        let Some(control) = self.controls.get_mut(id) else {
            return false;
        };
        let Behavior::Sortable(sortable) = &mut control.behavior else {
            return false;
        };
        sortable.copy = Some(Box::new(copy));
        self.project(tree, id);
        true
    }

    /// Returns the active dragged item's text key for a `sortable` control, if promoted.
    pub fn sortable_active_key(&self, id: ControlId) -> Option<&str> {
        self.sortable_active_row_key(id)?.as_str()
    }

    /// Returns the typed key of the actively dragged item in a `sortable` control, if promoted.
    pub fn sortable_active_row_key(&self, id: ControlId) -> Option<&RowKey> {
        match &self.controls.get(id)?.behavior {
            Behavior::Sortable(sortable) => sortable
                .active
                .as_ref()
                .filter(|drag| drag.is_promoted())
                .map(|drag| &drag.origin_key),
            _ => None,
        }
    }

    /// Reports whether a `sortable` control currently has a promoted drag in flight.
    pub fn sortable_is_dragging(&self, id: ControlId) -> bool {
        self.sortable_active_row_key(id).is_some()
    }
}
