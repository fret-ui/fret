use fret_core::{
    InputDeviceId, NodeId, PointerId, ScopeExtent, SeatId, UiAction, UiTree, behaviors::Interaction,
};
use fret_render::{DrawCmd, DrawList, Rect};

use crate::oracle::{
    CoverageLimit, Measurements, OracleFinding, OracleStatus, OracleVerdict, constraint_finding,
    valid_bounds,
};

use super::geometry::{close_color, close_rect, input_route, within_node};

/// A target behind the modal which can receive focus and be picked at `point`
/// once the modal closes. Use a surviving target if the opener is removed.
#[derive(Debug, Clone, Copy)]
pub struct ModalExitProbe {
    seat: SeatId,
    target: NodeId,
    point: [f32; 2],
}

impl ModalExitProbe {
    /// Identifies a target behind a modal for one input seat.
    pub fn new(seat: SeatId, target: NodeId, point: [f32; 2]) -> Self {
        Self {
            seat,
            target,
            point,
        }
    }

    /// Seat whose focus and hit routes are checked.
    pub fn seat(&self) -> SeatId {
        self.seat
    }

    /// Surviving node expected to be reachable after dismissal.
    pub fn target(&self) -> NodeId {
        self.target
    }

    /// Logical surface point inside the target.
    pub fn point(&self) -> [f32; 2] {
        self.point
    }
}

/// Checks a settled close or unmount against the live layer, hit, and focus routes.
/// `modal` is the former layer root, even if it is no longer retained.
pub fn inspect_stale_modal_backdrop(
    tree: &UiTree,
    surface: NodeId,
    modal: NodeId,
    probe: ModalExitProbe,
) -> OracleFinding {
    let mut guards = modal_exit_residue(tree, surface, modal);
    if tree.kind(probe.target).is_none()
        || tree.interaction_root(probe.target) != surface
        || within_node(tree, probe.target, modal)
        || !tree
            .visual_bounds(probe.target)
            .is_some_and(|bounds| bounds.contains(probe.point[0], probe.point[1]))
    {
        return if guards.is_empty() {
            modal_exit_finding(
                tree,
                modal,
                guards,
                OracleVerdict::NeedsReview,
                "The modal exit probe needs a visible target outside the closing modal",
            )
            .limited(CoverageLimit::HostFixtureIncomplete)
        } else {
            stale_modal_failure(tree, modal, guards)
        };
    }
    if tree
        .pointer_modal_shield_at(surface, probe.point)
        .is_some_and(|layer| layer.root == modal)
        || !input_route(surface, probe.seat)
            .hit_at(tree, probe.point)
            .is_some_and(|hit| within_node(tree, hit, probe.target))
    {
        guards.push("backdrop_intercepts_pointer".into());
    }
    if !tree.can_interact_for_seat(surface, probe.seat, probe.target, Interaction::Focus) {
        guards.push("focus_route_remains_blocked".into());
    }
    if !guards.is_empty() {
        stale_modal_failure(tree, modal, guards)
    } else if tree.layer_surface(modal) == Some(surface) && tree.is_exiting_subtree(modal) {
        modal_exit_finding(
            tree,
            modal,
            guards,
            OracleVerdict::NeedsReview,
            "The modal exit is still animating",
        )
        .limited(CoverageLimit::UnsettledMotion)
    } else {
        modal_exit_finding(
            tree,
            modal,
            guards,
            OracleVerdict::Pass,
            "The modal released its backdrop, pointer route, and focus trap",
        )
    }
}

pub(super) fn modal_exit_residue(tree: &UiTree, surface: NodeId, modal: NodeId) -> Vec<String> {
    let mut guards = Vec::new();
    if tree.layer_surface(modal) == Some(surface) && !tree.is_exiting_subtree(modal) {
        guards.push("modal_layer_remains_presented".into());
    }
    if let Some(scope) = tree.scope_tree().presentation_scope(modal)
        && scope.surface_root == Some(surface)
        && scope.active
    {
        if scope.policy.pointer {
            guards.push("modal_pointer_scope_remains_active".into());
        }
        if scope.policy.traps_tab {
            guards.push("modal_focus_scope_remains_active".into());
        }
    }
    if tree.focused_seats().any(|(seat, node)| {
        tree.focus_surface(seat) == Some(surface) && within_node(tree, node, modal)
    }) {
        guards.push("focus_remains_inside_closed_modal".into());
    }
    guards
}

pub(super) fn stale_modal_failure(
    tree: &UiTree,
    modal: NodeId,
    guards: Vec<String>,
) -> OracleFinding {
    modal_exit_finding(
        tree,
        modal,
        guards,
        OracleVerdict::Fail,
        "The closed modal still presents a layer or blocks input or focus",
    )
}

fn modal_exit_finding(
    tree: &UiTree,
    modal: NodeId,
    guards: Vec<String>,
    verdict: OracleVerdict,
    message: &str,
) -> OracleFinding {
    OracleFinding::new(
        "stale-modal-backdrop",
        verdict,
        if verdict == OracleVerdict::NeedsReview {
            OracleStatus::Measured
        } else {
            OracleStatus::Enforced
        },
        message,
        Measurements::Constraints { guards },
    )
    .at(tree, modal)
}

/// Opening generations captured during an intentional mouse outside-press replay.
#[derive(Debug, Clone, Copy)]
pub struct OverlayOutsidePressReplay {
    opening: u64,
    after_inside_release: Option<u64>,
    after_outside_down: Option<u64>,
}

impl OverlayOutsidePressReplay {
    /// Records the overlay generations across an inside release and an outside press.
    pub fn new(
        opening: u64,
        after_inside_release: Option<u64>,
        after_outside_down: Option<u64>,
    ) -> Self {
        Self {
            opening,
            after_inside_release,
            after_outside_down,
        }
    }

    /// Generation of the overlay before the first press.
    pub fn opening(&self) -> u64 {
        self.opening
    }

    /// Generation remaining after a press begun inside is released outside.
    pub fn after_inside_release(&self) -> Option<u64> {
        self.after_inside_release
    }

    /// Generation remaining after the next press begins outside.
    pub fn after_outside_down(&self) -> Option<u64> {
        self.after_outside_down
    }
}

/// Checks a settled inside-down/outside-up followed by an outside-down/outside-up.
/// Callers select the points and dispatch mouse events on the same opening and device.
pub fn inspect_overlay_outside_press(
    tree: &UiTree,
    surface: NodeId,
    overlay: NodeId,
    replay: OverlayOutsidePressReplay,
    device: InputDeviceId,
) -> OracleFinding {
    let mut guards = Vec::new();
    if replay.after_inside_release != Some(replay.opening) {
        guards.push("inside_down_outside_up_did_not_preserve_opening".into());
    }
    if replay.after_outside_down != Some(replay.opening) {
        guards.push("outside_down_did_not_preserve_opening_until_release".into());
    }
    if tree.layer_open_generation(overlay).is_some()
        || tree.layer_surface(overlay).is_some() && !tree.is_exiting_subtree(overlay)
    {
        guards.push("outside_down_outside_up_did_not_close_overlay".into());
    }
    if tree
        .scope_tree()
        .presentation_scope(overlay)
        .is_some_and(|scope| scope.active)
    {
        guards.push("closed_overlay_retains_active_scope".into());
    }
    if tree.focused_seats().any(|(seat, node)| {
        tree.focus_surface(seat) == Some(surface) && within_node(tree, node, overlay)
    }) {
        guards.push("focus_remains_inside_closed_overlay".into());
    }
    if tree
        .pointer_capture_for_device(device, PointerId::Mouse)
        .is_some_and(|capture| within_node(tree, capture.target(), overlay))
    {
        guards.push("closed_overlay_retains_mouse_capture".into());
    }
    const RULE: &str = "overlay-outside-press";
    let finding = if guards.is_empty() && tree.layer_surface(overlay) == Some(surface) {
        OracleFinding::new(
            RULE,
            OracleVerdict::NeedsReview,
            OracleStatus::Measured,
            "The overlay exit is still animating",
            Measurements::Constraints { guards },
        )
        .limited(CoverageLimit::UnsettledMotion)
    } else {
        constraint_finding(
            RULE,
            guards,
            "The overlay survived an inside-origin press and dismissed cleanly on an outside release",
            "The overlay did not preserve or dismiss its opening at the expected pointer phase",
        )
    };
    finding.at(tree, overlay)
}

/// Expected state of one rectangular pane in a settled dual-seat replay frame.
#[derive(Debug, Clone, Copy)]
pub struct SeatModalProbe {
    seat: SeatId,
    seat_generation: u64,
    panel: NodeId,
    modal: NodeId,
    focus: Option<NodeId>,
    open_generation: Option<u64>,
}

impl SeatModalProbe {
    /// Expects a newly opened modal with focus on its initial action.
    pub fn with_open_modal(mut self, generation: u64, action: NodeId) -> Self {
        self.open_generation = Some(generation);
        self.with_focus(action)
    }

    /// Expects focus on the supplied node in this seat.
    pub fn with_focus(mut self, node: NodeId) -> Self {
        self.focus = Some(node);
        self
    }

    /// Identifies the modal and expected focus for one seat generation.
    pub fn new(
        seat: SeatId,
        seat_generation: u64,
        panel: NodeId,
        modal: NodeId,
        focus: Option<NodeId>,
        open_generation: Option<u64>,
    ) -> Self {
        Self {
            seat,
            seat_generation,
            panel,
            modal,
            focus,
            open_generation,
        }
    }

    /// Input seat assigned to this pane.
    pub fn seat(&self) -> SeatId {
        self.seat
    }

    /// Expected lifetime generation of the seat.
    pub fn seat_generation(&self) -> u64 {
        self.seat_generation
    }

    /// Pane defining the local pointer shield.
    pub fn panel(&self) -> NodeId {
        self.panel
    }

    /// Root of the pane’s modal layer.
    pub fn modal(&self) -> NodeId {
        self.modal
    }

    /// Expected focus owner for this seat, if any.
    pub fn focus(&self) -> Option<NodeId> {
        self.focus
    }

    /// Supply the previously observed generation when an opening must survive a replay step.
    pub fn open_generation(&self) -> Option<u64> {
        self.open_generation
    }
}

/// Checks one replay frame on a shared surface, including exact action ownership and
/// samples just inside and outside each edge of both panel-local pointer shields.
pub fn inspect_dual_seat_modals(
    tree: &UiTree,
    surface: NodeId,
    panes: [SeatModalProbe; 2],
    actions: &[UiAction],
    expected_action_seat: Option<SeatId>,
) -> OracleFinding {
    let expected = panes.map(|pane| tree.box_model(pane.panel).map(|boxes| boxes.padding()));
    inspect_seat_modal_frame(
        tree,
        surface,
        panes,
        actions,
        expected_action_seat,
        expected,
        None,
    )
}

/// Uses fixture-defined pane bounds in surface coordinates and checks the settled
/// scrim draw commands. Use disjoint rectangular panes and scrim colors that are
/// distinct from unrelated fills so the commands can be attributed to the modals.
pub fn inspect_dual_seat_modal_geometry(
    tree: &UiTree,
    surface: NodeId,
    panes: [SeatModalProbe; 2],
    actions: &[UiAction],
    expected_action_seat: Option<SeatId>,
    expected_pane_bounds: [Rect; 2],
    draw: &DrawList,
) -> OracleFinding {
    inspect_seat_modal_frame(
        tree,
        surface,
        panes,
        actions,
        expected_action_seat,
        expected_pane_bounds.map(Some),
        Some(draw),
    )
}

fn inspect_seat_modal_frame(
    tree: &UiTree,
    surface: NodeId,
    panes: [SeatModalProbe; 2],
    actions: &[UiAction],
    expected_action_seat: Option<SeatId>,
    expected_bounds: [Option<Rect>; 2],
    draw: Option<&DrawList>,
) -> OracleFinding {
    let mut guards = Vec::new();
    let [first, second] = panes;
    if first.seat == second.seat || first.panel == second.panel || first.modal == second.modal {
        guards.push("distinct_panes_and_seats_required".into());
    }
    for (index, (pane, bounds)) in panes.into_iter().zip(expected_bounds).enumerate() {
        if tree.input_seat_generation(pane.seat) != pane.seat_generation {
            guards.push(format!("pane_{index}_seat_generation"));
        }
        if tree.focused_for_seat(pane.seat) != pane.focus
            || pane.focus.is_some_and(|node| {
                tree.focus_surface(pane.seat) != Some(surface)
                    || !within_node(
                        tree,
                        node,
                        pane.open_generation.map_or(pane.panel, |_| pane.modal),
                    )
            })
        {
            guards.push(format!("pane_{index}_focus"));
        }
        let generation = tree.layer_open_generation(pane.modal);
        if generation != pane.open_generation
            || generation.is_some() && tree.layer_surface(pane.modal) != Some(surface)
        {
            guards.push(format!("pane_{index}_open_generation"));
        }
        let pane_bounds_match = bounds.is_some_and(|expected| {
            valid_bounds(expected)
                && expected.width > 1.0
                && expected.height > 1.0
                && tree
                    .box_model(pane.panel)
                    .is_some_and(|actual| close_rect(actual.padding(), expected))
        });
        if !pane_bounds_match {
            guards.push(format!("pane_{index}_host_bounds"));
        }
        if !bounds.is_some_and(|bounds| panel_shield_matches(tree, surface, pane, bounds)) {
            guards.push(format!("pane_{index}_shield_bounds"));
        }
        if pane.open_generation.is_some() {
            if !tree
                .portal_host(pane.modal)
                .is_some_and(|host| host.panel() == pane.panel && host.is_live(tree))
                || !tree
                    .scope_tree()
                    .presentation_scope(pane.modal)
                    .is_some_and(|scope| {
                        scope.active && scope.scope_extent == ScopeExtent::LocalPanel
                    })
            {
                guards.push(format!("pane_{index}_portal_host"));
            }
            if let (Some(draw), Some(bounds)) = (draw, bounds)
                && !panel_scrim_matches(tree, surface, pane.modal, bounds, draw)
            {
                guards.push(format!("pane_{index}_scrim_bounds"));
            }
        }
    }
    let action_matches = match (expected_action_seat, actions) {
        (None, []) => true,
        (Some(expected), [UiAction::Trigger { seat, source, .. }]) if expected == *seat => {
            panes.iter().any(|pane| {
                pane.seat == expected
                    && (within_node(tree, *source, pane.panel)
                        || within_node(tree, *source, pane.modal))
            })
        }
        _ => false,
    };
    if !action_matches {
        guards.push("action_seat_or_pane".into());
    }
    constraint_finding(
        "dual-seat-modal-isolation",
        guards,
        "Each seat retains its own focus, modal generation, pointer shield, and action route",
        "The modal replay diverged from its seat or pane boundaries",
    )
    .at(tree, surface)
}

fn panel_shield_matches(
    tree: &UiTree,
    surface: NodeId,
    pane: SeatModalProbe,
    bounds: Rect,
) -> bool {
    if !valid_bounds(bounds) || bounds.width <= 1.0 || bounds.height <= 1.0 {
        return false;
    }
    let Rect {
        x,
        y,
        width,
        height,
    } = bounds;
    let left = x + 0.5;
    let right = x + width - 0.5;
    let top = y + 0.5;
    let bottom = y + height - 0.5;
    let mid_x = x + width * 0.5;
    let mid_y = y + height * 0.5;
    let shield_at = |point| {
        tree.pointer_modal_shield_at(surface, point)
            .map(|layer| layer.root)
    };
    let expected = pane.open_generation.map(|_| pane.modal);
    tree.interaction_root(pane.panel) == surface
        && [
            [left, top],
            [right, top],
            [left, bottom],
            [right, bottom],
            [mid_x, mid_y],
        ]
        .into_iter()
        .all(|point| shield_at(point) == expected)
        && [
            [x - 0.5, mid_y],
            [x + width + 0.5, mid_y],
            [mid_x, y - 0.5],
            [mid_x, y + height + 0.5],
        ]
        .into_iter()
        .all(|point| shield_at(point) != Some(pane.modal))
}

fn panel_scrim_matches(
    tree: &UiTree,
    surface: NodeId,
    modal: NodeId,
    expected: Rect,
    draw: &DrawList,
) -> bool {
    let Some(layer) = tree
        .surface_layers(surface)
        .find(|layer| layer.root == modal)
    else {
        return false;
    };
    let opacity = tree
        .style(modal)
        .map_or(0.0, |style| style.opacity.clamp(0.0, 1.0));
    let fill = layer
        .scrim_color
        .modulate_alpha(opacity * layer.scrim_opacity.clamp(0.0, 1.0));
    fill.a <= 0.0
        || draw.commands().iter().any(|cmd| {
            matches!(cmd, DrawCmd::SdfQuad { bounds, fill: actual, paint: None, opacity, .. }
            if close_color(actual.modulate_alpha(*opacity), fill) && close_rect(*bounds, expected))
        })
}
