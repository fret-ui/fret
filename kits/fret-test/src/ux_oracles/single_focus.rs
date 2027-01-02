use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

use fret_core::{
    NodeId, PseudoState, SeatId,
    observe::UiSnapshot,
    semantics::{SemanticsFlags, SemanticsRole},
};
use fret_render::{Color, QuadDecoration, Rect};

use crate::FretTester;

use super::helpers::{
    ancestor_placement_hidden, effective_node_opacity, effective_visible_rect,
    enclosing_layer_root, is_chromatic_accent, node_label, relative_luminance,
};

/// Visual mechanism through which a node paints a focus-ring indicator.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FocusRingKind {
    /// Focus indicator painted as an outline.
    OutlineRing {
        /// Outline thickness in logical units.
        width: f32,
        /// Distance of the outline from the node edge.
        offset: f32,
        /// Resolved outline paint.
        color: Color,
    },
    /// Focus indicator painted as an inset shadow.
    InsetShadowRing {
        /// Extent of the inset shadow in logical units.
        spread: f32,
        /// Shadow blur radius in logical units.
        blur: f32,
        /// Resolved shadow paint.
        color: Color,
    },
}

/// One painted focus-ring indicator observed on an inspected node.
#[derive(Debug, Clone, PartialEq)]
pub struct FocusRingHit {
    node: NodeId,
    key: Option<String>,
    label: Option<String>,
    role: SemanticsRole,
    pseudo_state: PseudoState,
    bounds: Rect,
    kind: FocusRingKind,
    layer_root: Option<NodeId>,
    node_high_contrast: bool,
}

impl FocusRingHit {
    /// Returns the node painting this indicator.
    pub fn node(&self) -> NodeId {
        self.node
    }

    /// Returns the ring owner’s authored key when present.
    pub fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }

    /// Returns the accessible label of the ring owner.
    pub fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    /// Returns the owner’s semantic role.
    pub fn role(&self) -> SemanticsRole {
        self.role
    }

    /// Returns the state bits observed when the ring was detected.
    pub fn pseudo_state(&self) -> PseudoState {
        self.pseudo_state
    }

    /// Returns the inspected node’s logical bounds.
    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    /// Returns the paint mechanism and measured ring properties.
    pub fn kind(&self) -> FocusRingKind {
        self.kind
    }

    /// Returns the containing layer root when available.
    pub fn layer_root(&self) -> Option<NodeId> {
        self.layer_root
    }

    /// Whether the ring owner uses high-contrast presentation.
    pub fn is_node_high_contrast(&self) -> bool {
        self.node_high_contrast
    }
}

/// Per-seat keyboard/gamepad focus ownership captured by [`SingleFocusOracle`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatFocusSnapshot {
    seat: SeatId,
    focused: Option<NodeId>,
    focused_nodes: Vec<NodeId>,
}

impl SeatFocusSnapshot {
    /// Returns the input seat whose focus was inspected.
    pub fn seat(&self) -> SeatId {
        self.seat
    }

    /// Returns the focus owner reported for this seat.
    pub fn focused(&self) -> Option<NodeId> {
        self.focused
    }

    /// Returns nodes carrying focus for this seat at inspection time.
    pub fn focused_nodes(&self) -> &[NodeId] {
        &self.focused_nodes
    }
}

/// Result of inspecting global keyboard focus and painted focus rings across all active layers.
#[derive(Debug, Clone, PartialEq)]
pub struct SingleFocusReport {
    focused: Option<NodeId>,
    focused_nodes: Vec<NodeId>,
    seat_focuses: Vec<SeatFocusSnapshot>,
    ring_hits: Vec<FocusRingHit>,
    high_contrast: bool,
    max_focused_nodes: usize,
    allow_multiple_rings_in_high_contrast: bool,
}

impl SingleFocusReport {
    /// Primary seat (`SeatId::PRIMARY`) focus target, if any.
    pub fn focused(&self) -> Option<NodeId> {
        self.focused
    }

    /// Nodes holding `PseudoState::FOCUSED` on the primary seat (or orphaned outside known seats).
    pub fn focused_nodes(&self) -> &[NodeId] {
        &self.focused_nodes
    }

    /// Per-seat focus snapshots across primary and secondary seats.
    pub fn seat_focuses(&self) -> &[SeatFocusSnapshot] {
        &self.seat_focuses
    }

    /// Every painted focus-ring indicator (outline or inset ring) observed across all active layers.
    pub fn ring_hits(&self) -> &[FocusRingHit] {
        &self.ring_hits
    }

    /// Whether the inspected surface was evaluated in High Contrast mode.
    pub fn is_high_contrast(&self) -> bool {
        self.high_contrast
    }

    /// Returns `true` when every seat holds `<= max_focused_nodes` and painted focus rings obey
    /// single-focus uniqueness across non-High-Contrast nodes (allowing at most 1 ring per active
    /// focused seat and never >1 ring on the same non-HC node).
    pub fn is_clean(&self) -> bool {
        let primary_ok = self.focused_nodes.len() <= self.max_focused_nodes;
        let seats_ok = self
            .seat_focuses
            .iter()
            .all(|seat| seat.focused_nodes.len() <= self.max_focused_nodes);
        if !primary_ok || !seats_ok {
            return false;
        }
        let non_hc_hits: Vec<&FocusRingHit> = self
            .ring_hits
            .iter()
            .filter(|hit| {
                !(self.allow_multiple_rings_in_high_contrast
                    && (self.high_contrast || hit.node_high_contrast))
            })
            .collect();
        if non_hc_hits.is_empty() {
            return true;
        }
        // A single non-High-Contrast node must never paint multiple focus rings simultaneously
        // (e.g., both an outline ring and an inset-shadow focus stroke).
        let mut counts_by_node: BTreeMap<NodeId, usize> = BTreeMap::new();
        for hit in &non_hc_hits {
            *counts_by_node.entry(hit.node).or_default() += 1;
        }
        if counts_by_node.values().any(|&count| count > 1) {
            return false;
        }
        let active_seats = self
            .seat_focuses
            .iter()
            .filter(|seat| seat.focused.is_some())
            .count()
            .max(1);
        non_hc_hits.len() <= active_seats
    }

    /// Formats a detailed diagnostic enumerating every focused seat and painted focus ring.
    pub fn format_diagnostics(&self) -> String {
        let mut out = format!(
            "SingleFocusReport (high_contrast={}, focused={:?}, primary_focused_nodes={}, seats={}, ring_hits={}):\n",
            self.high_contrast,
            self.focused,
            self.focused_nodes.len(),
            self.seat_focuses.len(),
            self.ring_hits.len()
        );
        if self.focused_nodes.len() > self.max_focused_nodes {
            let _ = writeln!(
                out,
                "  Primary focused nodes (> {}):",
                self.max_focused_nodes
            );
            for &node in &self.focused_nodes {
                let _ = writeln!(out, "    - {node:?}");
            }
        }
        for seat in &self.seat_focuses {
            if seat.focused_nodes.len() > self.max_focused_nodes {
                let _ = writeln!(
                    out,
                    "  Seat {:?} focused nodes (> {}): {:?}",
                    seat.seat, self.max_focused_nodes, seat.focused_nodes
                );
            }
        }
        if !self.ring_hits.is_empty() {
            let _ = writeln!(out, "  Painted focus rings:");
            for hit in &self.ring_hits {
                let _ = writeln!(
                    out,
                    "    - node={:?} key={:?} label={:?} role={:?} state={:?} layer={:?} hc={} bounds={:?} kind={:?}",
                    hit.node,
                    hit.key,
                    hit.label,
                    hit.role,
                    hit.pseudo_state,
                    hit.layer_root,
                    hit.node_high_contrast,
                    hit.bounds,
                    hit.kind,
                );
            }
        }
        out
    }
}

/// Pillar 2 oracle: enforces per-seat keyboard focus uniqueness and at most one simultaneously
/// painted focus-ring visual per active seat across all surfaces and layers in non-High-Contrast themes.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct SingleFocusOracle {
    /// Minimum inset box-shadow spread (logical px) treated as a focus-ring stroke.
    pub min_inset_spread: f32,
    /// Maximum inset box-shadow blur radius (logical px) treated as a crisp ring stroke.
    pub max_inset_blur: f32,
    /// Minimum alpha required for a ring or inset stroke to count as visible.
    /// Defaults to `0.15` so valid low-alpha rings (e.g., App Light `0.20` invalid halo) are detected.
    pub min_ring_alpha: f32,
    /// Minimum sRGB chroma (`max(r,g,b) - min(r,g,b)`) used to separate chromatic focus/accent
    /// inset strokes on unfocused nodes from subtle neutral inner dividers.
    pub min_accent_chroma: f32,
    /// Maximum simultaneously focused nodes allowed per seat (default `1`).
    pub max_focused_nodes: usize,
    /// When `true`, allows dual focus/active indicators in High Contrast themes.
    pub allow_multiple_rings_in_high_contrast: bool,
}

impl Default for SingleFocusOracle {
    fn default() -> Self {
        Self {
            min_inset_spread: 1.5,
            max_inset_blur: 1.5,
            min_ring_alpha: 0.15,
            min_accent_chroma: 0.12,
            max_focused_nodes: 1,
            allow_multiple_rings_in_high_contrast: true,
        }
    }
}

impl SingleFocusOracle {
    /// Creates the default focus ownership and ring check.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inspects every painted node across active surfaces and layers using the surface's
    /// environment and root theme high-contrast flags.
    pub fn inspect(&self, ui: &FretTester) -> SingleFocusReport {
        let high_contrast =
            ui.environment().high_contrast || ui.tree.theme_high_contrast(ui.root());
        self.inspect_with_high_contrast(ui, high_contrast)
    }

    /// Inspects every painted node with an explicit `high_contrast` override combined with
    /// the surface environment and node theme context.
    pub fn inspect_with_high_contrast(
        &self,
        ui: &FretTester,
        high_contrast: bool,
    ) -> SingleFocusReport {
        let snapshot = ui.snapshot();
        self.inspect_snapshot_with_high_contrast(ui, &snapshot, high_contrast)
    }

    pub(super) fn inspect_snapshot_with_high_contrast(
        &self,
        ui: &FretTester,
        snapshot: &UiSnapshot,
        high_contrast: bool,
    ) -> SingleFocusReport {
        let viewport = ui.viewport().size();
        let effective_hc = high_contrast
            || ui.environment().high_contrast
            || ui.tree.theme_high_contrast(ui.root());
        let primary_focused = ui.tree.focused_for_seat(SeatId::PRIMARY);

        // Collect per-seat focus ownership first so secondary seats (e.g. player-two gamepad in
        // Game HUD stories) are tracked separately from primary keyboard focus.
        let mut seat_targets: BTreeMap<SeatId, NodeId> = BTreeMap::new();
        let mut secondary_focused_nodes: BTreeSet<NodeId> = BTreeSet::new();
        for (seat, target) in ui.tree.focused_seats() {
            seat_targets.insert(seat, target);
            if seat != SeatId::PRIMARY {
                secondary_focused_nodes.insert(target);
            }
        }

        let mut primary_focused_nodes = Vec::new();
        for node in snapshot.nodes() {
            if node.state().contains(PseudoState::FOCUSED)
                && !secondary_focused_nodes.contains(&node.id())
            {
                primary_focused_nodes.push(node.id());
            }
        }
        if let Some(primary) = primary_focused
            && !primary_focused_nodes.contains(&primary)
        {
            primary_focused_nodes.push(primary);
        }

        let mut seat_focuses = Vec::new();
        seat_focuses.push(SeatFocusSnapshot {
            seat: SeatId::PRIMARY,
            focused: primary_focused,
            focused_nodes: primary_focused_nodes.clone(),
        });
        for (&seat, &target) in &seat_targets {
            if seat == SeatId::PRIMARY {
                continue;
            }
            seat_focuses.push(SeatFocusSnapshot {
                seat,
                focused: Some(target),
                focused_nodes: vec![target],
            });
        }

        let mut ring_hits = Vec::new();
        for id in ui.tree.node_ids() {
            if !ui.tree.is_painted(id) || ancestor_placement_hidden(&ui.tree, id) {
                continue;
            }
            if effective_node_opacity(&ui.tree, id) <= 0.01 {
                continue;
            }
            let Some(visible_bounds) = effective_visible_rect(&ui.tree, id, viewport) else {
                continue;
            };
            let Some(style) = ui.tree.style(id) else {
                continue;
            };
            let Some(decoration) = style.decoration.as_ref() else {
                continue;
            };
            let pseudo_state = ui.tree.pseudo_state(id);
            let semantics = ui.tree.semantic_node(id);
            let role = semantics
                .as_ref()
                .map_or(SemanticsRole::Auto, |sem| sem.role);
            let focusable = semantics
                .as_ref()
                .is_some_and(|sem| sem.flags.contains(SemanticsFlags::FOCUSABLE));
            let focus_or_active = pseudo_state.intersects(
                PseudoState::FOCUSED
                    | PseudoState::FOCUS_VISIBLE
                    | PseudoState::FOCUS_VISIBLE_WITHIN
                    | PseudoState::ACTIVE,
            );
            let layer_root = enclosing_layer_root(&ui.tree, id);
            let node_high_contrast = effective_hc || ui.tree.theme_high_contrast(id);
            let key = ui.tree.key(id).map(str::to_owned);
            let label = node_label(&ui.tree, id);

            // 1. Collect visible outline focus ring (never broadly exempting gray/achromatic rings,
            //    since real App Light/Dark focus rings are neutral gray #A1A1A1 / #737373).
            if decoration.ring_width > 0.0
                && decoration.ring_color.a >= self.min_ring_alpha
                && !is_static_decorative_outline(
                    ui,
                    OutlineExemptInput {
                        id,
                        role,
                        focusable,
                        focus_or_active,
                        style: &style,
                        bounds: visible_bounds,
                        decoration,
                        min_accent_chroma: self.min_accent_chroma,
                    },
                )
            {
                ring_hits.push(FocusRingHit {
                    node: id,
                    key: key.clone(),
                    label: label.clone(),
                    role,
                    pseudo_state,
                    bounds: visible_bounds,
                    kind: FocusRingKind::OutlineRing {
                        width: decoration.ring_width,
                        offset: decoration.ring_offset,
                        color: decoration.ring_color,
                    },
                    layer_root,
                    node_high_contrast,
                });
            }

            // 2. Independently collect ALL visible inset-shadow focus rings on the same node
            //    (do not collapse an outline + inset shadow on one node via `.or_else`).
            for shadow in &decoration.shadows {
                let is_ring_shape = shadow.inset()
                    && shadow.spread() >= self.min_inset_spread
                    && shadow.blur() <= self.max_inset_blur
                    && shadow.color().a >= self.min_ring_alpha;
                if !is_ring_shape {
                    continue;
                }
                let counts_as_ring = focus_or_active
                    || is_chromatic_accent(shadow.color(), self.min_accent_chroma)
                    || (focusable && shadow.spread() >= 2.0);
                if counts_as_ring {
                    ring_hits.push(FocusRingHit {
                        node: id,
                        key: key.clone(),
                        label: label.clone(),
                        role,
                        pseudo_state,
                        bounds: visible_bounds,
                        kind: FocusRingKind::InsetShadowRing {
                            spread: shadow.spread(),
                            blur: shadow.blur(),
                            color: shadow.color(),
                        },
                        layer_root,
                        node_high_contrast,
                    });
                }
            }
        }

        SingleFocusReport {
            focused: primary_focused,
            focused_nodes: primary_focused_nodes,
            seat_focuses,
            ring_hits,
            high_contrast: effective_hc,
            max_focused_nodes: self.max_focused_nodes,
            allow_multiple_rings_in_high_contrast: self.allow_multiple_rings_in_high_contrast,
        }
    }

    /// Asserts focus uniqueness and single painted focus ring across active layers.
    #[track_caller]
    pub fn assert_unique(&self, ui: &FretTester) -> SingleFocusReport {
        let report = self.inspect(ui);
        assert!(
            report.is_clean(),
            "SingleFocusOracle violation:\n{}",
            report.format_diagnostics()
        );
        report
    }

    /// Asserts focus uniqueness with an explicit `high_contrast` override.
    #[track_caller]
    pub fn assert_unique_with_high_contrast(
        &self,
        ui: &FretTester,
        high_contrast: bool,
    ) -> SingleFocusReport {
        let report = self.inspect_with_high_contrast(ui, high_contrast);
        assert!(
            report.is_clean(),
            "SingleFocusOracle violation:\n{}",
            report.format_diagnostics()
        );
        report
    }
}

struct OutlineExemptInput<'a> {
    id: NodeId,
    role: SemanticsRole,
    focusable: bool,
    focus_or_active: bool,
    style: &'a fret_core::NodeStyle,
    bounds: Rect,
    decoration: &'a QuadDecoration,
    min_accent_chroma: f32,
}

fn is_static_decorative_outline(ui: &FretTester, input: OutlineExemptInput<'_>) -> bool {
    let OutlineExemptInput {
        id,
        role,
        focusable,
        focus_or_active,
        style,
        bounds,
        decoration,
        min_accent_chroma,
    } = input;
    if focus_or_active || decoration.ring_offset.abs() > 0.01 {
        return false;
    }
    let ring_width = decoration.ring_width;
    let ring_color = decoration.ring_color;
    let key = ui.tree.key(id).unwrap_or("");
    let part = ui.mounted_part(id);
    // 1. Avatar / AvatarBadge / AvatarGroupCount cutout ring (surface.base separation on non-focusable avatar chrome).
    if !focusable
        && (key == "avatar_root"
            || key == "avatar_badge"
            || key == "avatar_group_count"
            || matches!(part, Some("avatar" | "badge" | "avatar_group_count"))
            || role == SemanticsRole::Image)
    {
        return true;
    }
    // 2. Game HUD progress/cast-bar track hairline outline (<= 1px on non-focusable track/meter).
    if !focusable
        && ring_width <= 1.0
        && (matches!(
            role,
            SemanticsRole::ProgressIndicator | SemanticsRole::Meter
        ) || matches!(part, Some("track")))
    {
        return true;
    }
    // 3. Studio ColorMarkerSkin non-focusable 12dp circular dot: 1px dark contrast halo
    //    (#111111/#111214) paired with a bright inner border (border_width >= 1.5px).
    let is_color_dot = !focusable
        && ring_width <= 1.0
        && bounds.width <= 20.0
        && bounds.height <= 20.0
        && !is_chromatic_accent(ring_color, min_accent_chroma)
        && relative_luminance(ring_color) < 0.03
        && style.border_width >= 1.5
        && relative_luminance(style.border_color) > 0.4;
    if is_color_dot {
        return true;
    }
    // 4. Unfocused Slider thumb contrast hairline (<= 1px achromatic ring at offset 0).
    matches!(role, SemanticsRole::Slider)
        && ring_width <= 1.0
        && !is_chromatic_accent(ring_color, min_accent_chroma)
        && (key.contains("color")
            || key.contains("marker")
            || key.contains("swatch")
            || matches!(part, Some("thumb")))
}
