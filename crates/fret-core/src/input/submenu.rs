//! Pointer intent for anchored layers.

use fret_render::Rect;

use super::{HitFilter, HoverKey, InputContext, InputDeviceId, PointerId, PointerPosition};
use crate::{
    ChangeSource, NodeId, OccupantId, UiTree,
    behaviors::{
        Interaction, Layer, LayerKind, OpeningId, PlacementSide, PlacementTarget, wake::InputClock,
    },
};

use crate::behaviors::wake::OneShotDeadline;
use std::time::Duration;

const EDGE_PADDING: f32 = 8.0;
const BRIDGE_TOLERANCE: f32 = 4.0;
const APEX_BUFFER: f32 = 4.0;
const JITTER: f32 = 1.0;
const BACKTRACK: f32 = 4.0;
const STALL: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, Copy)]
/// Pointer intent toward the near edge of an anchored overlay.
pub struct SafeCorridor {
    apex: [f32; 2],
    last_motion: [f32; 2],
    best_progress: f32,
    remaining: f32,
    stall: f32,
}

#[derive(Debug, Clone, Copy)]
struct Bridge {
    axis: usize,
    direction: f32,
    start: f32,
    end: f32,
    from: [f32; 2],
    to: [f32; 2],
}

impl Bridge {
    fn between(anchor: Rect, popup: Rect, side: PlacementSide) -> Self {
        let axis = usize::from(matches!(side, PlacementSide::Above | PlacementSide::Below));
        let direction = if matches!(side, PlacementSide::Left | PlacementSide::Above) {
            -1.0
        } else {
            1.0
        };
        let axes = |rect: Rect| {
            [
                [rect.x, rect.x + rect.width],
                [rect.y, rect.y + rect.height],
            ]
        };
        let a = axes(anchor);
        let p = axes(popup);
        let start = if direction > 0.0 {
            a[axis][1]
        } else {
            a[axis][0]
        };
        let end = if direction > 0.0 {
            p[axis][0]
        } else {
            p[axis][1]
        };
        Self {
            axis,
            direction,
            start,
            end,
            from: a[1 - axis],
            to: p[1 - axis],
        }
    }

    fn contains(self, point: [f32; 2]) -> bool {
        let gap = (self.end - self.start) * self.direction;
        let distance = (point[self.axis] - self.start) * self.direction;
        let cross = point[1 - self.axis];
        if gap <= BRIDGE_TOLERANCE {
            // The trough connects the facing edges even when they touch or overlap slightly.
            return gap >= -BRIDGE_TOLERANCE
                && (gap.min(0.0) - BRIDGE_TOLERANCE..=gap.max(0.0) + BRIDGE_TOLERANCE)
                    .contains(&distance)
                && (self.from[0].min(self.to[0])..=self.from[1].max(self.to[1])).contains(&cross);
        }
        let progress = distance / gap;
        let [low, high] =
            std::array::from_fn(|i| self.from[i] + (self.to[i] - self.from[i]) * progress);
        (0.0..=1.0).contains(&progress) && (low..=high).contains(&cross)
    }

    fn with_target_padding(mut self) -> Self {
        self.to[0] -= EDGE_PADDING;
        self.to[1] += EDGE_PADDING;
        self
    }
}

impl SafeCorridor {
    /// Starts at a surface-local pointer position with a 300-millisecond stall deadline.
    pub fn new(apex: [f32; 2]) -> Self {
        Self::with_stall(apex, STALL)
    }

    /// Starts at a surface-local pointer position with an explicit stall timeout.
    pub fn with_stall(apex: [f32; 2], stall: Duration) -> Self {
        let stall = stall.as_secs_f32();
        Self {
            apex,
            last_motion: apex,
            best_progress: 0.0,
            remaining: stall,
            stall,
        }
    }

    /// Reports whether the stall deadline is still open.
    pub fn is_active(self) -> bool {
        self.remaining > 0.0
    }
    /// Returns time remaining before the corridor expires, in seconds.
    pub fn remaining_seconds(self) -> f32 {
        self.remaining
    }

    /// Shared four-sided bridge between anchor and popup, including a flush-edge trough.
    pub fn rect_poly_contains(
        anchor: Rect,
        popup: Rect,
        side: PlacementSide,
        point: [f32; 2],
    ) -> bool {
        popup.contains(point[0], point[1]) || Bridge::between(anchor, popup, side).contains(point)
    }

    /// Tests one surface-local pointer segment against the corridor toward `bounds`.
    /// Infers the side when absent and renews the stall timeout on new forward progress.
    pub fn advance(
        &mut self,
        bounds: Rect,
        side: Option<PlacementSide>,
        from: [f32; 2],
        point: [f32; 2],
    ) -> bool {
        self.advance_from_anchor(None, bounds, side, from, point)
    }

    fn advance_from_anchor(
        &mut self,
        anchor: Option<Rect>,
        bounds: Rect,
        side: Option<PlacementSide>,
        from: [f32; 2],
        point: [f32; 2],
    ) -> bool {
        if !self.is_active() || bounds.width <= 0.0 || bounds.height <= 0.0 {
            return false;
        }
        let side = side.unwrap_or_else(|| {
            let x = bounds.x + bounds.width * 0.5 - self.apex[0];
            let y = bounds.y + bounds.height * 0.5 - self.apex[1];
            if x.abs() > y.abs() {
                if x > 0.0 {
                    PlacementSide::Right
                } else {
                    PlacementSide::Left
                }
            } else if y > 0.0 {
                PlacementSide::Below
            } else {
                PlacementSide::Above
            }
        });
        let apex = Rect::new(self.apex[0], self.apex[1], 0.0, 0.0);
        let mut bridge = Bridge::between(apex, bounds, side).with_target_padding();
        let axis = bridge.axis;
        let cross = 1 - axis;
        let gap = (bridge.end - bridge.start) * bridge.direction;
        if gap < -BRIDGE_TOLERANCE {
            return false;
        }
        let progress = (point[axis] - bridge.start) * bridge.direction;
        let previous = (from[axis] - bridge.start) * bridge.direction;
        // Widen the origin behind the cursor. Keep progress and the stall clock
        // relative to the actual exit point, including on left/up trajectories.
        bridge.from = [
            self.apex[cross] - APEX_BUFFER,
            self.apex[cross] + APEX_BUFFER,
        ];
        // Allow sub-pixel jitter and micro-backtrack inside a small local box
        // around the actual exit point without flaring the cone laterally at
        // progress == 0 (which would trap horizontal MenuBar sibling switches).
        let in_apex_box = (-APEX_BUFFER..=0.0).contains(&progress)
            && (point[cross] - self.apex[cross]).abs() <= APEX_BUFFER;
        let in_trough = gap <= BRIDGE_TOLERANCE && (bridge.contains(point) || in_apex_box)
            || anchor.is_some_and(|anchor| Bridge::between(anchor, bounds, side).contains(point));
        let in_triangle = gap > BRIDGE_TOLERANCE && (bridge.contains(point) || in_apex_box);
        // Once the cursor has committed to the crossing, leaving behind
        // the original exit point is a reversal, even in a flush trough.
        if progress < -APEX_BUFFER
            || self.best_progress > JITTER && progress < 0.0
            || !(in_trough || in_triangle)
            || progress + BACKTRACK < previous
            || progress + BACKTRACK < self.best_progress
        {
            return false;
        }
        // A curved trajectory may wander laterally or briefly backtrack. Renew only
        // when it makes new progress, so tremor cannot hold a submenu open forever.
        let lateral_distance = |point: [f32; 2]| {
            (bridge.to[0] - point[cross])
                .max(0.0)
                .max(point[cross] - bridge.to[1])
        };
        let meaningful = progress > self.best_progress + JITTER
            || gap <= BRIDGE_TOLERANCE
                && lateral_distance(point) + JITTER < lateral_distance(self.last_motion);
        if meaningful {
            self.last_motion = point;
            self.best_progress = self.best_progress.max(progress);
            self.remaining = self.stall;
        }
        true
    }

    /// Advances a standalone corridor using caller-supplied elapsed seconds.
    pub fn tick(&mut self, dt: f32) {
        if dt.is_finite() && dt > 0.0 {
            self.remaining = (self.remaining - dt).max(0.0);
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct HoverCorridor {
    opening: OpeningId,
    edges: HoverEdges,
    geometry: SafeCorridor,
    toward_anchor: bool,
    raw_hit: Option<OccupantId>,
    underlay: Option<OccupantId>,
    deadline: OneShotDeadline,
}

/// An expired corridor, with the original filter-admitted hit beneath a menu shield.
#[derive(Debug, Clone, Copy)]
pub struct FloatingHoverRest {
    opening: OpeningId,
    surface: NodeId,
    contact: (InputDeviceId, PointerId),
    hit: Option<NodeId>,
    underlay: Option<NodeId>,
}

impl FloatingHoverRest {
    /// Records the contact and admitted hits when a hover corridor expires.
    pub const fn new(
        opening: OpeningId,
        surface: NodeId,
        contact: (InputDeviceId, PointerId),
        hit: Option<NodeId>,
        underlay: Option<NodeId>,
    ) -> Self {
        Self {
            opening,
            surface,
            contact,
            hit,
            underlay,
        }
    }

    /// The opening that held the pointer while it crossed the gap.
    pub const fn opening(&self) -> OpeningId {
        self.opening
    }

    /// The presenting surface.
    pub const fn surface(&self) -> NodeId {
        self.surface
    }

    /// The physical contact that owned the corridor.
    pub const fn contact(&self) -> (InputDeviceId, PointerId) {
        self.contact
    }

    /// The current admitted hit above any input shield.
    pub const fn hit(&self) -> Option<NodeId> {
        self.hit
    }

    /// A still-visible target admitted beneath the shield by the original hit filter.
    pub const fn underlay(&self) -> Option<NodeId> {
        self.underlay
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct HoverEdges {
    anchor: Option<NodeId>,
    trigger: Rect,
    panel: Rect,
    side: Option<PlacementSide>,
}

impl HoverCorridor {
    fn rebase(&mut self, edges: HoverEdges, point: [f32; 2]) -> bool {
        if self.edges == edges {
            return true;
        }
        let (start, destination, side) = edges.toward(self.toward_anchor);
        if !start.contains(point[0], point[1])
            && !side.is_some_and(|side| {
                Bridge::between(start, destination, side)
                    .with_target_padding()
                    .contains(point)
            })
        {
            return false;
        }
        self.geometry =
            SafeCorridor::with_stall(point, Duration::from_secs_f32(self.geometry.stall));
        self.edges = edges;
        true
    }
}

impl HoverEdges {
    fn toward(self, backward: bool) -> (Rect, Rect, Option<PlacementSide>) {
        if backward {
            (
                self.panel,
                self.trigger,
                self.side.map(|side| match side {
                    PlacementSide::Above => PlacementSide::Below,
                    PlacementSide::Below => PlacementSide::Above,
                    PlacementSide::Left => PlacementSide::Right,
                    PlacementSide::Right => PlacementSide::Left,
                }),
            )
        } else {
            (self.trigger, self.panel, self.side)
        }
    }

    fn advance(
        self,
        geometry: &mut SafeCorridor,
        backward: bool,
        from: [f32; 2],
        point: [f32; 2],
    ) -> bool {
        let (anchor, destination, side) = self.toward(backward);
        geometry.advance_from_anchor(Some(anchor), destination, side, from, point)
    }
}

fn portal_corridor_side(trigger: Rect, panel: Rect, preferred: PlacementSide) -> PlacementSide {
    // A panel transform can turn any local placement into a different facing edge on the surface.
    [
        (PlacementSide::Above, trigger.y - (panel.y + panel.height)),
        (PlacementSide::Below, panel.y - (trigger.y + trigger.height)),
        (PlacementSide::Left, trigger.x - (panel.x + panel.width)),
        (PlacementSide::Right, panel.x - (trigger.x + trigger.width)),
    ]
    .into_iter()
    .max_by(|&(a, gap_a), &(b, gap_b)| {
        gap_a
            .total_cmp(&gap_b)
            .then_with(|| (a == preferred).cmp(&(b == preferred)))
    })
    .map_or(preferred, |(side, _)| side)
}

impl UiTree {
    /// Returns the last tracked position of a physical hover contact on this surface.
    pub fn pointer_position_in_for_device(
        &self,
        surface: NodeId,
        device: InputDeviceId,
        id: PointerId,
    ) -> Option<[f32; 2]> {
        self.pointer_point_for(HoverKey {
            root: surface,
            device,
            id,
        })
    }

    /// Enumerates physical contacts with a tracked hover position on the surface.
    pub fn pointer_contacts_in(
        &self,
        surface: NodeId,
    ) -> impl Iterator<Item = (InputDeviceId, PointerId)> + '_ {
        self.input
            .pointer_positions
            .iter()
            .filter_map(move |position| {
                (position.root == surface).then_some((position.device, position.id))
            })
    }

    /// Sets the stall deadline for subsequently entered safe corridors.
    pub fn set_safe_corridor_stall(&mut self, stall: Duration) {
        self.input.safe_corridor_stall = Some(stall);
    }

    /// Supplies elapsed interaction time for presenters that advance controllers directly.
    /// Use the same elapsed timeline as input and motion, including after a host clock handoff.
    pub fn sample_floating_hover_time(&mut self, elapsed: Duration) {
        if let Ok(elapsed) = u64::try_from(elapsed.as_nanos()) {
            self.input.floating_hover_elapsed = self.input.floating_hover_elapsed.max(elapsed);
        }
    }

    fn corridor_clock(&self) -> InputClock {
        self.input_clock()
            .with_elapsed_floor(self.input.floating_hover_elapsed)
    }

    fn corridor_layers(
        &self,
        surface: NodeId,
        point: [f32; 2],
    ) -> impl Iterator<Item = Layer> + '_ {
        let top = self.interactive_layers(surface).rfind(|layer| {
            layer.occlude
                && layer.kind != LayerKind::Persistent
                && self.layer_applies_at(layer.root, point)
        });
        self.dismissal_layers(surface).rev().filter(move |layer| {
            layer.safe_corridor
                && self.layer_applies_at(layer.root, point)
                && !self.has_pending_dismiss_attempt(layer.root)
                && top.is_none_or(|top| {
                    !layer.occlude
                        || self.scope_contains(layer.root, top.root)
                        || self.scope_contains(top.root, layer.root)
                })
        })
    }

    /// Whether this contact currently holds an opening or one of its logical descendants.
    pub fn floating_hover_held(
        &self,
        opening: OpeningId,
        (device, id): (InputDeviceId, PointerId),
    ) -> bool {
        let root = opening.root().node;
        let Some(surface) = self.layer_surface(root) else {
            return false;
        };
        self.opening_id(root) == Some(opening)
            && self.input.pointer_positions.iter().any(|position| {
                position.root == surface
                    && position.device == device
                    && position.id == id
                    && position.corridor.is_some_and(|hover| {
                        hover.geometry.is_active()
                            && !hover.deadline.is_due(self.corridor_clock())
                            && self.opening_contains(opening, hover.opening.root().node)
                            && self.safe_corridor_valid(*position, hover)
                    })
            })
    }

    pub(super) fn is_corridor_menu_anchor(&self, key: HoverKey, anchor: NodeId) -> bool {
        self.input.pointer_positions.iter().any(|position| {
            position.key() == key
                && position.corridor.is_some_and(|hover| {
                    hover.geometry.is_active()
                        && self
                            .layers
                            .is_menu_anchor(hover.opening.root().node, anchor)
                        && self.safe_corridor_valid(*position, hover)
                })
        }) && self.can_interact_for_seat(
            key.root,
            self.pointer_device_seat(key.device),
            anchor,
            Interaction::Activate,
        )
    }

    fn corridor_edges(
        &self,
        surface: NodeId,
        layer: Layer,
        hit: Option<NodeId>,
    ) -> Option<HoverEdges> {
        let placed = self.layer_placement(layer.root);
        let (anchor, trigger) =
            if let Some(PlacementTarget::Rect(rect)) = placed.map(|placed| placed.target) {
                let rect = if let Some(host) = self.portal_host(layer.root)
                    && self.layers.overlay_panel(layer.root).is_none()
                {
                    self.world_homography(host.panel())?.bounds(rect)?
                } else {
                    rect
                };
                (None, rect.intersection(self.placement_viewport(surface)?)?)
            } else {
                let anchor = self.geometric_anchor(layer.root).or_else(|| {
                    layer
                        .anchor
                        .filter(|_| !self.layers.is_positioned(layer.root))
                })?;
                (Some(anchor), self.visible_anchor_bounds(surface, anchor)?)
            };
        if hit.is_some_and(|hit| {
            self.scope_contains(layer.root, hit)
                || anchor.is_some_and(|anchor| self.is_within(hit, anchor))
        }) {
            return None;
        }
        let panel = self.visible_rect(layer.root, self.bounds(layer.root)?)?;
        let side = placed.map(|placed| {
            if self.portal_parent(layer.root).is_some() {
                portal_corridor_side(trigger, panel, placed.side)
            } else {
                placed.side
            }
        });
        Some(HoverEdges {
            anchor,
            trigger,
            panel,
            side,
        })
    }

    /// Resumes a hover path entered during the controller's close grace period.
    pub fn resume_floating_hover(
        &mut self,
        opening: OpeningId,
        (device, id): (InputDeviceId, PointerId),
    ) {
        let Some(layer) = self.presentation_layer(opening) else {
            return;
        };
        let Some(root) = self.layer_surface(layer.root) else {
            return;
        };
        let key = HoverKey { root, device, id };
        let Some(index) = self
            .input
            .pointer_positions
            .iter()
            .position(|p| p.key() == key)
        else {
            return;
        };
        let position = self.input.pointer_positions[index];
        if position.corridor.is_some() {
            return;
        }
        let Some(edges) = self.corridor_edges(root, layer, position.hit) else {
            return;
        };
        let point = position.point;
        if !edges
            .side
            .is_some_and(|side| Bridge::between(edges.trigger, edges.panel, side).contains(point))
        {
            return;
        }
        let stall = self.input.safe_corridor_stall.unwrap_or(STALL);
        let hover = HoverCorridor {
            opening,
            edges,
            geometry: SafeCorridor::with_stall(point, stall),
            toward_anchor: false,
            raw_hit: position.hit.and_then(|hit| self.occupant_id(hit)),
            underlay: None,
            deadline: OneShotDeadline::after(self.corridor_clock(), stall),
        };
        if self.safe_corridor_valid(position, hover) {
            self.input.pointer_positions[index].corridor = Some(hover);
        }
    }

    /// Releases all physical-contact corridors held by this opening.
    pub fn clear_floating_hover(&mut self, opening: OpeningId) {
        if self.opening_id(opening.root().node) == Some(opening) {
            self.clear_layer_hover_corridors(opening.root().node);
        }
    }

    pub(super) fn safe_corridor_hover(
        &mut self,
        key: HoverKey,
        previous: Option<PointerPosition>,
        point: [f32; 2],
        hit: Option<NodeId>,
        filter: Option<&HitFilter<'_>>,
    ) -> Option<NodeId> {
        let index = self
            .input
            .pointer_positions
            .iter()
            .position(|p| p.key() == key)?;
        self.input.pointer_positions[index].corridor = None;
        let previous = previous?;
        let from = previous.point;
        let clock = self.corridor_clock();
        let stall = self.input.safe_corridor_stall.unwrap_or(STALL);
        let (layer, anchor, hover) = self.corridor_layers(key.root, point).find_map(|layer| {
            let opening = self.opening_id(layer.root)?;
            if !self.corridor_seat_matches(layer.root, key.device) {
                return None;
            }
            let edges = self.corridor_edges(key.root, layer, hit)?;
            let mut retained = previous.corridor.filter(|hover| {
                hover.opening == opening
                    && hover.geometry.is_active()
                    && !hover.deadline.is_due(clock)
            });
            if let Some(hover) = &mut retained
                && !hover.rebase(edges, from)
            {
                retained = None;
            }
            let menu = layer.kind == LayerKind::Menu;
            let backward = retained.map_or_else(
                || {
                    !menu
                        && (previous
                            .hit
                            .is_some_and(|hit| self.opening_contains(opening, hit))
                            || !layer.occlude && edges.panel.contains(from[0], from[1]))
                },
                |hover| hover.toward_anchor,
            );
            let mut geometry = retained.map(|hover| hover.geometry).or_else(|| {
                let over_anchor = if let (Some(filter), Some(anchor)) = (filter, edges.anchor) {
                    self.input
                        .hovers
                        .iter()
                        .any(|(contact, path)| *contact == key && path.contains(&anchor))
                        || self
                            .menu_bar_hit_test_for(key, layer.root, from, Some(filter))
                            .is_some_and(|hit| self.is_within(hit, anchor))
                } else {
                    edges.trigger.contains(from[0], from[1])
                };
                (over_anchor || backward).then(|| SafeCorridor::with_stall(from, stall))
            })?;
            let before = geometry.last_motion;
            if !edges.advance(&mut geometry, backward, from, point) {
                return None;
            }
            let deadline = retained
                .filter(|_| before == geometry.last_motion)
                .map_or_else(
                    || OneShotDeadline::after(clock, stall),
                    |hover| hover.deadline,
                );
            let underlay = (menu && layer.parent_layer.is_none())
                .then(|| {
                    self.menu_bar_hit_test_for(key, layer.root, point, filter)
                        .and_then(|hit| self.occupant_id(hit))
                })
                .flatten();
            Some((
                layer,
                edges.anchor,
                HoverCorridor {
                    opening,
                    edges,
                    geometry,
                    toward_anchor: backward,
                    raw_hit: hit.and_then(|hit| self.occupant_id(hit)),
                    underlay,
                    deadline,
                },
            ))
        })?;
        self.input.pointer_positions[index].corridor = Some(hover);
        // A shield routes motion toward its trigger until the corridor expires.
        anchor.filter(|_| layer.occlude)
    }

    pub(super) fn menu_corridor_gap_at(
        &self,
        key: HoverKey,
        point: [f32; 2],
        shield: NodeId,
    ) -> Option<(NodeId, NodeId)> {
        let group = self.layers.menu_group(shield)?;
        let position = *self
            .input
            .pointer_positions
            .iter()
            .find(|position| position.key() == key)?;
        let mut hover = position.corridor?;
        if self.layers.menu_group(hover.opening.root().node) != Some(group)
            || hover.deadline.is_due(self.corridor_clock())
            || !self.safe_corridor_valid(position, hover)
            || self.interactive_layers(key.root).any(|layer| {
                self.layers.menu_group(layer.root) == Some(group)
                    && self.bounds(layer.root).is_some_and(|bounds| {
                        self.visible_rect(layer.root, bounds)
                            .is_some_and(|bounds| bounds.contains(point[0], point[1]))
                    })
            })
        {
            return None;
        }
        let edges = self.corridor_edges(key.root, self.presentation_layer(hover.opening)?, None)?;
        let anchor = edges.anchor?;
        (hover.rebase(edges, position.point)
            && edges.advance(&mut hover.geometry, false, position.point, point))
        .then_some((anchor, hover.opening.root().node))
    }

    /// Probes the active menu's trigger branch when its shield blocks a pointer move.
    pub fn menu_bar_hit_test(
        &self,
        surface: NodeId,
        menu: NodeId,
        point: [f32; 2],
        filter: Option<&HitFilter<'_>>,
    ) -> Option<NodeId> {
        self.menu_bar_hit_test_for_device(
            surface,
            menu,
            (InputDeviceId::DEFAULT, PointerId::Mouse),
            point,
            filter,
        )
    }

    /// Resolves a menu bar trigger against the originating pointer's safe corridor.
    pub fn menu_bar_hit_test_for_device(
        &self,
        surface: NodeId,
        menu: NodeId,
        (device, id): (InputDeviceId, PointerId),
        point: [f32; 2],
        filter: Option<&HitFilter<'_>>,
    ) -> Option<NodeId> {
        self.menu_bar_hit_test_for(
            HoverKey {
                root: surface,
                device,
                id,
            },
            menu,
            point,
            filter,
        )
    }

    fn menu_bar_hit_test_for(
        &self,
        key: HoverKey,
        menu: NodeId,
        point: [f32; 2],
        filter: Option<&HitFilter<'_>>,
    ) -> Option<NodeId> {
        self.menu_bar_hit_test_in(
            InputContext {
                surface: key.root,
                seat: self.pointer_device_seat(key.device),
                device: key.device,
                hit_filter: filter,
            },
            menu,
            key.id,
            point,
        )
    }

    /// Probes a menu trigger with the original event's routing context and corridor.
    pub fn menu_bar_hit_test_in(
        &self,
        context: InputContext<'_>,
        menu: NodeId,
        pointer: PointerId,
        point: [f32; 2],
    ) -> Option<NodeId> {
        let InputContext {
            surface,
            seat,
            device,
            hit_filter: filter,
        } = context;
        let key = HoverKey {
            root: surface,
            device,
            id: pointer,
        };
        if self.top_interactive_overlay_for(surface, Some(menu))?.root != menu
            || !point.into_iter().all(f32::is_finite)
            || self.input.pointer_positions.iter().any(|p| {
                p.key() == key
                    && p.point == point
                    && p.corridor.is_some_and(|hover| {
                        hover.opening.root().node == menu && hover.geometry.is_active()
                    })
            })
            || self.surface_mapping(surface).is_some_and(|mapping| {
                mapping.has_letterbox() && !mapping.contains_logical_point(point)
            })
        {
            return None;
        }
        let group = self.layers.menu_group(menu)?;
        let anchor = self.layers.layer(group)?.anchor?;
        if !self.can_interact_for_seat(surface, seat, anchor, Interaction::Activate) {
            return None;
        }
        let branch = if self.is_within(anchor, surface) {
            surface
        } else {
            self.routed_root(anchor)
        };
        let hit = |root| self.hit_branch::<false>(root, point, filter);
        let eligible = |id| {
            self.ancestors(id)
                .all(|node| self.eligibility(node).allows(Interaction::Pointer))
        };
        for layer in self
            .interactive_layers(surface)
            .rev()
            .filter(|layer| layer.occlude && self.layer_matches_mount(*layer, Some(menu)))
        {
            if layer.root == branch {
                return hit(branch).filter(|&id| eligible(id));
            }
            if self.layers.menu_group(layer.root) == Some(group) {
                if hit(layer.root).is_some() {
                    return None;
                }
                continue;
            }
            if layer.kind.traps_focus() || hit(layer.root).is_some() {
                return None;
            }
        }
        (branch == surface).then(|| {
            hit(branch).filter(|&id| {
                eligible(id)
                    && self
                        .layer_mount(menu)
                        .is_none_or(|owner| self.mount_scope(id) == Some(owner))
            })
        })?
    }

    pub(super) fn reconcile_safe_corridor(
        &mut self,
        position: PointerPosition,
        hit: Option<NodeId>,
    ) -> Option<NodeId> {
        let Some(mut hover) = position.corridor.filter(|hover| {
            hover.geometry.is_active() && !hover.deadline.is_due(self.corridor_clock())
        }) else {
            return hit;
        };
        let active = self
            .safe_corridor_valid(position, hover)
            .then(|| {
                let layer = self.presentation_layer(hover.opening)?;
                let edges = self.corridor_edges(position.root, layer, hit)?;
                (hover.rebase(edges, position.point)
                    && edges.advance(
                        &mut hover.geometry,
                        hover.toward_anchor,
                        position.point,
                        position.point,
                    ))
                .then_some((layer.occlude, edges.anchor))
            })
            .flatten();
        if let Some(current) = self
            .input
            .pointer_positions
            .iter_mut()
            .find(|p| p.key() == position.key())
        {
            current.corridor = active.map(|_| hover);
        }
        active
            .and_then(|(occlude, anchor)| anchor.filter(|_| occlude))
            .or(hit)
    }

    pub(crate) fn has_safe_corridor_work(&self) -> bool {
        self.input
            .pointer_positions
            .iter()
            .any(|p| p.corridor.is_some_and(|hover| hover.geometry.is_active()))
    }

    pub(crate) fn clear_layer_hover_corridors(&mut self, layer: NodeId) {
        for position in &mut self.input.pointer_positions {
            if position
                .corridor
                .is_some_and(|hover| hover.opening.root().node == layer)
            {
                position.corridor = None;
                position.hit = None;
            }
        }
    }

    /// Returns the earliest live floating-hover deadline on the surface.
    pub fn safe_corridor_wake(&self, root: NodeId, now: u64) -> Option<u64> {
        let clock = self.corridor_clock();
        self.input
            .pointer_positions
            .iter()
            .filter(|position| position.root == root)
            .filter_map(|position| {
                let hover = position.corridor?;
                (hover.geometry.is_active() && self.safe_corridor_valid(*position, hover))
                    .then(|| hover.deadline.deadline_ns(clock, now))
            })
            .min()
    }

    /// Settles elapsed corridors before controllers process hover timers.
    pub fn tick_safe_corridors(&mut self) -> bool {
        let mut busy = false;
        for index in 0..self.input.pointer_positions.len() {
            let position = self.input.pointer_positions[index];
            let Some(mut hover) = position.corridor.filter(|hover| hover.geometry.is_active())
            else {
                continue;
            };
            if !self.safe_corridor_valid(position, hover) {
                self.input.pointer_positions[index].corridor = None;
                self.input.pointer_positions[index].hit = None;
                self.invalidate_pointer_geometry();
                continue;
            }
            if !hover.deadline.is_due(self.corridor_clock()) {
                continue;
            }
            hover.geometry.remaining = 0.0;
            self.input.pointer_positions[index].corridor = Some(hover);
            busy = true;
            let hit = if position.filtered {
                hover
                    .raw_hit
                    .filter(|hit| {
                        hit.is_live_in(self)
                            && self.filtered_hit_still_visible(hit.node, position.point)
                    })
                    .map(|hit| hit.node)
            } else {
                self.layer_hit::<false>(
                    position.root,
                    self.pointer_device_seat(position.device),
                    position.point,
                    None,
                )
                .0
            };
            self.hover_at_for(position.key(), position.point, hit);
        }
        busy
    }

    fn safe_corridor_valid(&self, position: PointerPosition, hover: HoverCorridor) -> bool {
        self.window_has_focus(position.root)
            && self.corridor_seat_matches(hover.opening.root().node, position.device)
            && self.pointer_hover_eligible_for_device(position.device, position.id)
            && self.capture_for(position.device, position.id).is_none()
            && self
                .pointer_transfer_for(position.device, position.id)
                .is_none()
            && self.opening_id(hover.opening.root().node) == Some(hover.opening)
            && self
                .corridor_layers(position.root, position.point)
                .any(|layer| layer.root == hover.opening.root().node)
    }

    fn corridor_seat_matches(&self, root: NodeId, device: InputDeviceId) -> bool {
        if self
            .layers
            .layer(root)
            .is_some_and(|layer| matches!(layer.kind, LayerKind::HoverCard | LayerKind::Tooltip))
        {
            return self.is_seat_stamp_live(self.seat_stamp(self.pointer_device_seat(device)));
        }
        let owner = self
            .presentation_seat(root)
            .unwrap_or_else(|| self.seat_stamp(crate::SeatId::PRIMARY));
        self.seat_stamp(self.pointer_device_seat(device)) == owner
    }

    /// Takes a settled submenu hover after the caller advances time and lays out the tree.
    /// An empty hit means the pointer settled outside an eligible target.
    pub fn take_rested_submenu_hover_update(
        &mut self,
    ) -> Option<(NodeId, Option<NodeId>, ChangeSource)> {
        let (surface, (_, id), hit) = self.take_rested_submenu_pointer_hover()?;
        Some((surface, hit, id.source()))
    }

    /// Takes a settled hover with its originating surface and physical pointer.
    pub fn take_rested_submenu_pointer_hover(
        &mut self,
    ) -> Option<(NodeId, (InputDeviceId, PointerId), Option<NodeId>)> {
        while let Some(rest) = self.take_rested_floating_hover() {
            if self
                .presentation_layer(rest.opening)
                .is_some_and(|layer| layer.kind == LayerKind::Menu)
            {
                return Some((rest.surface, rest.contact, rest.hit));
            }
        }
        None
    }

    /// Takes a settled hover with the generation of its originating floating presentation.
    pub fn take_rested_floating_hover(&mut self) -> Option<FloatingHoverRest> {
        while let Some(index) = self
            .input
            .pointer_positions
            .iter()
            .position(|p| p.corridor.is_some_and(|hover| !hover.geometry.is_active()))
        {
            let position = self.input.pointer_positions[index];
            let hover = self.input.pointer_positions[index].corridor.take()?;
            if self.safe_corridor_valid(position, hover) {
                let underlay = hover
                    .underlay
                    .filter(|hit| {
                        hit.is_live_in(self)
                            && self.filtered_hit_still_visible(hit.node, position.point)
                    })
                    .map(|hit| hit.node);
                return Some(FloatingHoverRest {
                    opening: hover.opening,
                    surface: position.root,
                    contact: (position.device, position.id),
                    hit: position.hit,
                    underlay,
                });
            }
        }
        None
    }

    /// Takes the next settled submenu hover with a target.
    pub fn take_rested_submenu_hover(&mut self) -> Option<(NodeId, NodeId, ChangeSource)> {
        while let Some((surface, hit, source)) = self.take_rested_submenu_hover_update() {
            if let Some(hit) = hit {
                return Some((surface, hit, source));
            }
        }
        None
    }
}
