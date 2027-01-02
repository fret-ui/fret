use fret_core::{NodeId, UiTree, paint::PaintCache, semantics::SemanticsFlags};
use fret_render::{Color, DrawList, Rect};

use crate::oracle::{
    CoverageLimit, Measurements, OracleFinding, OracleStatus, OracleVerdict,
    visual::{background, contrast_ratio, focus_indicator_candidates, over},
};

use super::{
    SeatTarget,
    geometry::{paint_owner_matches, quad_rect_matches_owner},
    paint_bands::{extract_paint_bands, same_band},
};

/// `FRT-RT-009` (`drawlist-focus-indicator`): compares resting and focused `DrawList`s
/// after clip-stack intersection and transform projection.
///
/// Unlike heuristic style checks, an absence of attributable visible focus paint after
/// clipping and compositing is always an `Enforced` failure.
/// Pass `(root, seat)` to inspect a seat other than the primary seat.
pub fn inspect_drawlist_focus(
    tree: &UiTree,
    root: impl Into<SeatTarget>,
    surface: Rect,
    resting: &DrawList,
    focused: &DrawList,
    paint: &PaintCache,
    backdrop: Color,
) -> Option<OracleFinding> {
    let route = root.into();
    let target = tree.focused_for_seat(route.seat)?;
    let in_overlay = std::iter::successors(Some(target), |&node| tree.parent(node))
        .any(|node| tree.layer_surface(node) == Some(route.node));
    inspect_focus_frame(
        tree,
        route,
        surface,
        (resting, focused),
        paint,
        backdrop,
        in_overlay,
    )
}

/// Checks a settled 2× overlay or inline list after moving keyboard focus.
/// The resting frame should have the same scroll position and layout as the focused frame.
pub fn inspect_text_scale_overlay_focus(
    tree: &UiTree,
    root: impl Into<SeatTarget>,
    surface: Rect,
    resting: &DrawList,
    focused: &DrawList,
    paint: &PaintCache,
    backdrop: Color,
) -> OracleFinding {
    let mut finding = inspect_focus_frame(
        tree,
        root.into(),
        surface,
        (resting, focused),
        paint,
        backdrop,
        true,
    )
    .unwrap_or_else(|| {
        OracleFinding::new(
            "text-scale-2x-overlay-focus",
            OracleVerdict::Fail,
            OracleStatus::Enforced,
            "The 2× overlay or list did not establish visible keyboard focus",
            Measurements::Focus {
                indicator_node_id: None,
                visible_bounds: None,
                contrast: None,
            },
        )
    });
    finding.rule_id = "text-scale-2x-overlay-focus".into();
    finding
}

fn inspect_focus_frame(
    tree: &UiTree,
    SeatTarget { node: root, seat }: SeatTarget,
    surface: Rect,
    (resting, focused): (&DrawList, &DrawList),
    paint: &PaintCache,
    backdrop: Color,
    require_unclipped: bool,
) -> Option<OracleFinding> {
    let target = tree.focused_for_seat(seat)?;
    if tree.interaction_root(target) != root
        || !tree.focus_visible_for_seat(seat)
        || tree
            .semantic_flags(target)
            .intersects(SemanticsFlags::AGENT_HIDDEN | SemanticsFlags::DEBUG_OVERLAY)
    {
        return None;
    }

    let owners: Vec<(NodeId, Rect)> = focus_indicator_candidates(tree, target, root)
        .into_iter()
        .filter_map(|node| {
            let bounds = tree.visual_bounds(node)?;
            (bounds.width > 0.0 && bounds.height > 0.0).then_some((node, bounds))
        })
        .collect();
    if owners.is_empty() {
        return Some(
            OracleFinding::new(
                "drawlist-focus-indicator",
                OracleVerdict::Fail,
                OracleStatus::Enforced,
                "Focused node has no positive layout bounds to attribute focus paint",
                Measurements::Focus {
                    indicator_node_id: None,
                    visible_bounds: None,
                    contrast: None,
                },
            )
            .at(tree, target),
        );
    }

    let resting_bands = extract_paint_bands(resting, surface);
    let focused_bands = extract_paint_bands(focused, surface);

    let mut best: Option<(NodeId, Rect, Option<f32>, bool)> = None;
    let mut clipped = None;
    for band in &focused_bands {
        let Some(visible) = band.visible() else {
            continue;
        };
        if resting_bands.iter().any(|rest| same_band(rest, band)) {
            continue;
        }
        let Some(&(owner, _)) = owners.iter().find(|&&(owner, owner_bounds)| {
            quad_rect_matches_owner(band.quad_rect, owner_bounds)
                && paint_owner_matches(tree, paint, root, owner, visible)
        }) else {
            continue;
        };
        if require_unclipped && band.clipped {
            clipped.get_or_insert((owner, visible));
            continue;
        }
        let uncertain = band.imprecise || band.occluded_translucent;
        let contrast = background(tree, owner, band.inset, backdrop)
            .map(|bg| contrast_ratio(over(band.color, bg), bg));
        let replace = match &best {
            None => true,
            Some((_, _, current_contrast, current_uncertain)) => {
                (!uncertain && *current_uncertain)
                    || (uncertain == *current_uncertain && contrast > *current_contrast)
            }
        };
        if replace {
            best = Some((owner, visible, contrast, uncertain));
        }
    }

    let (verdict, status, message, measurements, coverage_limit) = match best {
        Some((owner, visible, Some(ratio), false)) if ratio >= 3.0 => (
            OracleVerdict::Pass,
            OracleStatus::Enforced,
            "Focused DrawList emits a visible focus indicator meeting 3:1 contrast",
            Measurements::Focus {
                indicator_node_id: Some(owner),
                visible_bounds: Some(visible),
                contrast: Some(ratio),
            },
            None,
        ),
        Some((owner, visible, Some(ratio), true)) if ratio >= 3.0 => (
            OracleVerdict::NeedsReview,
            OracleStatus::Measured,
            "Focused DrawList emits a candidate focus stroke, but non-rectangular clipping or translucent occlusion prevented proving final pixel visibility",
            Measurements::Focus {
                indicator_node_id: Some(owner),
                visible_bounds: Some(visible),
                contrast: Some(ratio),
            },
            Some(CoverageLimit::UnknownPaintBackdrop),
        ),
        Some((owner, visible, Some(ratio), _)) => (
            OracleVerdict::Fail,
            OracleStatus::Enforced,
            "Focused DrawList indicator contrast is below 3:1 after compositing",
            Measurements::Focus {
                indicator_node_id: Some(owner),
                visible_bounds: Some(visible),
                contrast: Some(ratio),
            },
            None,
        ),
        Some((owner, visible, None, _)) => (
            OracleVerdict::NeedsReview,
            OracleStatus::Measured,
            "Focused DrawList emits visible focus paint, but backdrop contrast could not be resolved",
            Measurements::Focus {
                indicator_node_id: Some(owner),
                visible_bounds: Some(visible),
                contrast: None,
            },
            Some(CoverageLimit::UnknownPaintBackdrop),
        ),
        None if clipped.is_some() => (
            OracleVerdict::Fail,
            OracleStatus::Enforced,
            "The focused stroke is cut by the surface or an active clip",
            Measurements::Focus {
                indicator_node_id: clipped.map(|(owner, _)| owner),
                visible_bounds: clipped.map(|(_, visible)| visible),
                contrast: None,
            },
            None,
        ),
        None => (
            OracleVerdict::Fail,
            OracleStatus::Enforced,
            "Focused DrawList produced no attributable visible focus stroke after clipping",
            Measurements::Focus {
                indicator_node_id: None,
                visible_bounds: None,
                contrast: None,
            },
            None,
        ),
    };

    let mut finding = OracleFinding::new(
        "drawlist-focus-indicator",
        verdict,
        status,
        message,
        measurements,
    )
    .at(tree, target);
    finding.coverage_limit = coverage_limit;
    Some(finding)
}

/// Companion check for `FRT-RT-009` after disabling a settled high-contrast control.
/// Supply aligned RGBA8 samples of the same control on the same backdrop, with all
/// other states held constant, including the control's opacity. Include the border,
/// surface, and label in the crop. `enabled_opacity` is the resolved opacity of
/// the enabled control when sampled.
/// Samples can come from either renderer, including a surface with author-defined paint.
pub fn inspect_high_contrast_disabled(
    tree: &UiTree,
    node: NodeId,
    enabled_opacity: f32,
    enabled: &[[u8; 4]],
    disabled: &[[u8; 4]],
) -> OracleFinding {
    let mut guards = Vec::new();
    if !tree.semantic_flags(node).contains(SemanticsFlags::DISABLED) {
        guards.push("disabled_state_missing".into());
    }
    let opacity = tree.style(node).map(|style| style.opacity);
    if !tree.is_painted(node) || opacity == Some(0.0) {
        guards.push("disabled_control_hidden".into());
    }
    if opacity != Some(enabled_opacity) {
        guards.push("disabled_samples_require_equal_opacity".into());
    }
    if enabled.is_empty() || enabled.len() != disabled.len() {
        guards.push("incomparable_control_samples".into());
    } else if enabled
        .iter()
        .zip(disabled)
        .all(|(a, b)| a == b || (a[3] == 0 && b[3] == 0))
    {
        guards.push("no_visible_disabled_state_change".into());
    }

    let (verdict, message) = if guards.is_empty() {
        (
            OracleVerdict::Pass,
            "High-contrast disabled paint differs at equal opacity",
        )
    } else {
        (
            OracleVerdict::Fail,
            "High-contrast probe could not verify a visible disabled appearance",
        )
    };
    OracleFinding::new(
        "high-contrast-disabled-state",
        verdict,
        OracleStatus::Enforced,
        message,
        Measurements::Constraints { guards },
    )
    .at(tree, node)
}
