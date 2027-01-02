use fret_base::{BaseRuntime, ControlKind, PartId};
use fret_core::{NodeId, PseudoState, UiTree, behaviors::Interaction};
use fret_render::Rect;

use crate::oracle::{Measurements, OracleFinding, OracleStatus, OracleVerdict};

use super::{
    SeatTarget,
    geometry::{EPS, input_route, is_ancestor_of, surface_scroll_viewport},
};

/// `FRT-RT-011` (`long-overlay-scrollability`): verifies open popup collections/overlays with
/// at least `min_items` items stay bounded to `viewport` height and expose a vertical scroll
/// container with positive scroll range when items overflow the visible panel.
pub fn inspect_long_overlay_scrollability(
    tree: &UiTree,
    root: NodeId,
    base: &BaseRuntime,
    viewport: Rect,
    min_items: usize,
) -> Vec<OracleFinding> {
    let mut findings = Vec::new();
    for node in tree.node_ids() {
        let Some(control_id) = base.control(node) else {
            continue;
        };
        let Some(control) = base.state(control_id) else {
            continue;
        };
        if tree.interaction_root(control.node()) != root {
            continue;
        }
        if !matches!(
            control.spec().kind,
            ControlKind::Select
                | ControlKind::Combobox
                | ControlKind::Autocomplete
                | ControlKind::CommandPalette
                | ControlKind::Menu
                | ControlKind::ContextMenu
                | ControlKind::Popover
        ) {
            continue;
        }
        let Some(content) = control.part(PartId("content")) else {
            continue;
        };
        if tree.state_attr(content, "data-state") == Some("closed") {
            continue;
        }
        let Some(content_bounds) = tree.visual_bounds(content) else {
            continue;
        };
        if content_bounds.width <= 0.0 || content_bounds.height <= 0.0 {
            continue;
        }
        let items: Vec<NodeId> = control
            .parts()
            .iter()
            .filter(|part| matches!(part.owner().part().0, "option" | "item" | "entry"))
            .map(|part| part.node())
            .filter(|&item| !tree.pseudo_state(item).contains(PseudoState::DISABLED))
            .collect();
        if items.len() < min_items.max(2) {
            continue;
        }

        let mut guards = Vec::new();
        let viewport_bottom = viewport.y + viewport.height;
        let content_bottom = content_bounds.y + content_bounds.height;
        if content_bounds.height > viewport.height + EPS
            || content_bounds.y < viewport.y - EPS
            || content_bottom > viewport_bottom + EPS
        {
            guards.push("unconstrained_overlay_height".into());
        }

        let item_union = items
            .iter()
            .filter_map(|&item| tree.visual_bounds(item))
            .reduce(|a, b| a.bounding_union(b).unwrap_or(a));
        let scroller = find_items_vertical_scroller(tree, content, &items);
        let panel_clip = scroller
            .and_then(|node| surface_scroll_viewport(tree, node))
            .unwrap_or(content_bounds);
        let panel_bottom = panel_clip.y + panel_clip.height;
        let overflow_px = item_union.map_or(0.0, |union| {
            let top_over = (panel_clip.y - union.y).max(0.0);
            let bottom_over = (union.y + union.height - panel_bottom).max(0.0);
            top_over + bottom_over
        });
        let exceeds_panel = item_union.is_some_and(|union| {
            union.height > panel_clip.height + EPS
                || union.y < panel_clip.y - EPS
                || union.y + union.height > panel_bottom + EPS
                || union.y < viewport.y - EPS
                || union.y + union.height > viewport_bottom + EPS
        });
        if exceeds_panel {
            let sufficient = scroller.is_some_and(|node| {
                let limit = tree.scroll_limit(node)[1];
                limit.is_finite() && limit > 0.5 && limit + EPS >= overflow_px
            });
            if !sufficient {
                guards.push("missing_positive_scroll_range".into());
            }
        }

        let (verdict, message) = if guards.is_empty() {
            (
                OracleVerdict::Pass,
                "Long overlay constrains height to viewport and exposes vertical scrolling",
            )
        } else {
            (
                OracleVerdict::Fail,
                "Long overlay overflows viewport height or lacks a positive vertical scroll range",
            )
        };
        let mut finding = OracleFinding::new(
            "long-overlay-scrollability",
            verdict,
            OracleStatus::Enforced,
            message,
            Measurements::Constraints { guards },
        )
        .at(tree, content);
        finding.visual_bounds = Some(content_bounds);
        findings.push(finding);
    }
    findings
}

/// Companion check for `FRT-RT-011`: after replaying keyboard `End` or wheel scroll, verifies
/// that `last_item` can receive a hit in its visible area or is the visible keyboard target.
/// Pass `(last_item, seat)` to inspect a non-primary route.
pub fn inspect_overlay_tail_reachability(
    tree: &UiTree,
    viewport: Rect,
    scroller: NodeId,
    last_item: impl Into<SeatTarget>,
) -> OracleFinding {
    let SeatTarget {
        node: last_item,
        seat,
    } = last_item.into();
    let mut guards = Vec::new();
    let Some(item_bounds) = tree.visual_bounds(last_item) else {
        guards.push("missing_last_item_bounds".into());
        return OracleFinding::new(
            "long-overlay-scrollability",
            OracleVerdict::Fail,
            OracleStatus::Enforced,
            "Last enabled overlay item has no visual bounds after scrolling to tail",
            Measurements::Constraints { guards },
        )
        .at(tree, last_item);
    };
    let Some(scroll_clip) = surface_scroll_viewport(tree, scroller) else {
        guards.push("missing_scroll_viewport".into());
        return OracleFinding::new(
            "long-overlay-scrollability",
            OracleVerdict::Fail,
            OracleStatus::Enforced,
            "Overlay scroll container has no visible viewport rect",
            Measurements::Constraints { guards },
        )
        .at(tree, scroller);
    };
    let visible = item_bounds
        .intersection(scroll_clip)
        .and_then(|rect| rect.intersection(viewport));
    let root = tree.interaction_root(scroller);
    let within_item = |node| node == last_item || is_ancestor_of(tree, last_item, node);
    let route = input_route(root, seat);
    let active_item =
        tree.focused_for_seat(seat).is_some_and(|focused| {
            within_item(focused)
                || tree
                    .semantic_node(focused)
                    .and_then(|node| node.active_descendant)
                    == Some(last_item)
        }) && tree.can_interact_for_seat(root, seat, last_item, Interaction::Activate);
    let reachable = visible.is_some_and(|visible| {
        visible.width > EPS
            && visible.height > EPS
            && tree.is_available(last_item)
            && [0.5, 0.25, 0.75].into_iter().any(|x| {
                [0.5, 0.25, 0.75].into_iter().any(|y| {
                    let point = [
                        visible.x + x * visible.width,
                        visible.y + y * visible.height,
                    ];
                    route.hit_at(tree, point).is_some_and(within_item)
                        || active_item
                            && tree.inspect_hit_test(root, point).is_some_and(within_item)
                })
            })
    });
    if !reachable {
        guards.push("tail_item_not_in_visible_hit_area".into());
    }
    let (verdict, message) = if guards.is_empty() {
        (
            OracleVerdict::Pass,
            "Last enabled overlay item is visible and reachable",
        )
    } else {
        (
            OracleVerdict::Fail,
            "Last enabled overlay item was not reachable in the viewport after tail navigation",
        )
    };
    OracleFinding::new(
        "long-overlay-scrollability",
        verdict,
        OracleStatus::Enforced,
        message,
        Measurements::Constraints { guards },
    )
    .at(tree, last_item)
}

/// Finds the deepest vertical scroll container within `content` that presents all `items`.
pub fn find_overlay_vertical_scroller(
    tree: &UiTree,
    content: NodeId,
    items: &[NodeId],
) -> Option<NodeId> {
    find_items_vertical_scroller(tree, content, items)
}

fn find_items_vertical_scroller(
    tree: &UiTree,
    content: NodeId,
    items: &[NodeId],
) -> Option<NodeId> {
    let first = *items.first()?;
    let mut current = tree.parent(first);
    while let Some(candidate) = current {
        let limit = tree.scroll_limit(candidate)[1];
        if limit.is_finite()
            && limit > 0.5
            && items
                .iter()
                .all(|&item| item == candidate || is_ancestor_of(tree, candidate, item))
        {
            return Some(candidate);
        }
        if candidate == content {
            break;
        }
        current = tree.parent(candidate);
    }
    let limit = tree.scroll_limit(content)[1];
    if limit.is_finite()
        && limit > 0.5
        && items
            .iter()
            .all(|&item| item == content || is_ancestor_of(tree, content, item))
    {
        return Some(content);
    }
    None
}
