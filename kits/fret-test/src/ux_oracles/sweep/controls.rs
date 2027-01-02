use std::collections::BTreeSet;

use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NodeId, PointerButton, PointerId,
    input::{NavDirection, PointerPhase},
    semantics::{SemanticsFlags, SemanticsRole},
};
use fret_render::Rect;

use crate::FretTester;

use super::super::helpers::{
    SplitMix64, effective_visible_rect, enclosing_layer_root, point_hits_node,
};

#[derive(Debug, Clone)]
pub(super) struct ControlCandidate {
    pub(super) node: NodeId,
    pub(super) role: SemanticsRole,
    pub(super) identity: String,
    pub(super) trigger_key: String,
    pub(super) description: String,
    pub(super) center: [f32; 2],
    pub(super) bounds: Rect,
    pub(super) priority: u8,
    pub(super) has_text_edit: bool,
    pub(super) preorder_index: usize,
}

fn is_interactive_role(role: SemanticsRole) -> bool {
    matches!(
        role,
        SemanticsRole::Button
            | SemanticsRole::Tab
            | SemanticsRole::CheckBox
            | SemanticsRole::Switch
            | SemanticsRole::RadioButton
            | SemanticsRole::Slider
            | SemanticsRole::SpinButton
            | SemanticsRole::Splitter
            | SemanticsRole::ScrollView
            | SemanticsRole::TextInput
            | SemanticsRole::MultilineTextInput
            | SemanticsRole::SearchBox
            | SemanticsRole::ComboBox
            | SemanticsRole::MenuItem
            | SemanticsRole::MenuItemCheckBox
            | SemanticsRole::MenuItemRadio
            | SemanticsRole::Option
            | SemanticsRole::TreeItem
            | SemanticsRole::Link
    )
}

pub(super) fn is_overlap_control_role(role: SemanticsRole) -> bool {
    is_interactive_role(role) && !matches!(role, SemanticsRole::ScrollView)
}

fn role_priority(role: SemanticsRole, has_popup: bool) -> u8 {
    if has_popup {
        return 0;
    }
    match role {
        SemanticsRole::ComboBox => 0,
        SemanticsRole::Button | SemanticsRole::Link => 1,
        SemanticsRole::Tab => 2,
        SemanticsRole::Switch | SemanticsRole::CheckBox | SemanticsRole::RadioButton => 3,
        SemanticsRole::Slider | SemanticsRole::SpinButton | SemanticsRole::Splitter => 4,
        SemanticsRole::TextInput | SemanticsRole::SearchBox | SemanticsRole::MultilineTextInput => {
            5
        }
        SemanticsRole::MenuItem
        | SemanticsRole::MenuItemCheckBox
        | SemanticsRole::MenuItemRadio
        | SemanticsRole::Option
        | SemanticsRole::TreeItem
        | SemanticsRole::ScrollView => 6,
        _ => 7,
    }
}

pub(super) fn discover_interactive_controls(
    ui: &FretTester,
    visited_nodes: &BTreeSet<NodeId>,
    visited_identities: &BTreeSet<String>,
    restrict_to_layers: Option<&BTreeSet<NodeId>>,
    discovered_all: &mut BTreeSet<String>,
    reachable_all: &mut BTreeSet<String>,
) -> Vec<ControlCandidate> {
    let snapshot = ui.snapshot();
    let viewport = ui.viewport().size();
    let mut out = Vec::new();
    for (preorder_index, node) in snapshot.nodes().iter().enumerate() {
        let sem = node.semantics();
        if sem.flags.intersects(
            SemanticsFlags::DISABLED
                | SemanticsFlags::HIDDEN
                | SemanticsFlags::SECRET
                | SemanticsFlags::DEBUG_OVERLAY
                | SemanticsFlags::AGENT_HIDDEN,
        ) {
            continue;
        }
        let has_text_edit = ui
            .tree
            .text_edit(node.id())
            .is_some_and(|edit| edit.config().is_some());
        if !is_interactive_role(sem.role) && !has_text_edit {
            continue;
        }
        if sem.role == SemanticsRole::ScrollView {
            let max_scroll = ui.tree.scroll_limit(node.id());
            if max_scroll[0] <= 1.0 && max_scroll[1] <= 1.0 {
                continue;
            }
        }
        if let Some(allowed_layers) = restrict_to_layers {
            let Some(layer_root) = enclosing_layer_root(&ui.tree, node.id()) else {
                continue;
            };
            if !allowed_layers.contains(&layer_root) {
                continue;
            }
        }

        let key = node.key().unwrap_or("");
        let label = sem.label.as_deref().unwrap_or("");
        let raw_bounds = ui.tree.visual_bounds(node.id()).unwrap_or_default();
        let identity = format!(
            "{:?}:{}:{}:{:.0}x{:.0}",
            sem.role,
            key,
            label,
            raw_bounds.x.round(),
            raw_bounds.y.round()
        );
        let trigger_key = if !label.is_empty() {
            format!("{:?}({label:?})", sem.role)
        } else if !key.is_empty() {
            format!("{:?}[{key}]", sem.role)
        } else {
            format!("{:?}#{}", sem.role, preorder_index)
        };
        discovered_all.insert(identity.clone());

        let Some(visible) = effective_visible_rect(&ui.tree, node.id(), viewport) else {
            continue;
        };
        let center = [
            visible.x + visible.width * 0.5,
            visible.y + visible.height * 0.5,
        ];
        if !(0.0..viewport[0]).contains(&center[0]) || !(0.0..viewport[1]).contains(&center[1]) {
            continue;
        }
        if !point_hits_node(ui, center, node.id()) {
            continue;
        }
        reachable_all.insert(identity.clone());

        if visited_nodes.contains(&node.id()) || visited_identities.contains(&identity) {
            continue;
        }
        let has_popup = !sem.controls.is_empty()
            || matches!(sem.role, SemanticsRole::ComboBox)
            || key.contains("trigger")
            || key.contains("picker")
            || key.contains("popover")
            || key.contains("menu")
            || key.contains("select");
        let description = if !label.is_empty() {
            format!("{:?}({label:?})", sem.role)
        } else if !key.is_empty() {
            format!("{:?}[{key}]", sem.role)
        } else {
            format!("{:?}({:?})", sem.role, node.id())
        };
        out.push(ControlCandidate {
            node: node.id(),
            role: sem.role,
            identity,
            trigger_key,
            description,
            center,
            bounds: visible,
            priority: role_priority(sem.role, has_popup),
            has_text_edit,
            preorder_index,
        });
    }
    out.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.bounds.y.total_cmp(&b.bounds.y))
            .then_with(|| a.bounds.x.total_cmp(&b.bounds.x))
            .then_with(|| a.identity.cmp(&b.identity))
            .then_with(|| a.preorder_index.cmp(&b.preorder_index))
    });
    out
}

pub(super) fn select_candidate(
    candidates: &[ControlCandidate],
    rng: &mut SplitMix64,
) -> Option<ControlCandidate> {
    let min_priority = candidates.first()?.priority;
    let bucket_end = candidates
        .iter()
        .take_while(|c| c.priority == min_priority)
        .count();
    let pick = deterministic_bucket_index(rng, bucket_end);
    Some(candidates[pick].clone())
}

/// Computes a bucket index strictly in `u64` before casting to `usize` so 32-bit (`wasm32`) and
/// 64-bit targets pick identical candidates for the same seed.
fn deterministic_bucket_index(rng: &mut SplitMix64, bucket_len: usize) -> usize {
    debug_assert!(bucket_len > 0);
    let idx = rng.next_u64() % (bucket_len as u64);
    usize::try_from(idx).unwrap_or(0)
}

/// Exercises `target` and returns `true` only when the target was still live and hittable and
/// its interaction sequence actually dispatched.
pub(super) fn exercise_control(ui: &mut FretTester, target: &ControlCandidate) -> bool {
    if ui.tree.kind(target.node).is_none() || !point_hits_node(ui, target.center, target.node) {
        return false;
    }
    let mouse = PointerId::Mouse;
    let button = PointerButton::Primary;
    let pt = target.center;

    match target.role {
        SemanticsRole::Slider | SemanticsRole::SpinButton => {
            ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(mouse, pt));
            ui.dispatch(PointerPhase::Down(button).at(mouse, pt));
            let moved = [pt[0] + 24.0, pt[1]];
            ui.dispatch(PointerPhase::Move([24.0, 0.0]).at(mouse, moved));
            let returned = [pt[0] + 12.0, pt[1]];
            ui.dispatch(PointerPhase::Move([-12.0, 0.0]).at(mouse, returned));
            ui.dispatch(PointerPhase::Up(button).at(mouse, returned));
            send_key(ui, KeyCode::Arrow(NavDirection::Right));
        }
        SemanticsRole::Splitter => {
            let horizontal_bar = target.bounds.width > target.bounds.height;
            let (d1, d2, nav) = if horizontal_bar {
                ([0.0, 24.0], [0.0, -12.0], NavDirection::Down)
            } else {
                ([24.0, 0.0], [-12.0, 0.0], NavDirection::Right)
            };
            ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(mouse, pt));
            ui.dispatch(PointerPhase::Down(button).at(mouse, pt));
            let p1 = [pt[0] + d1[0], pt[1] + d1[1]];
            ui.dispatch(PointerPhase::Move(d1).at(mouse, p1));
            let p2 = [p1[0] + d2[0], p1[1] + d2[1]];
            ui.dispatch(PointerPhase::Move(d2).at(mouse, p2));
            ui.dispatch(PointerPhase::Up(button).at(mouse, p2));
            send_key(ui, KeyCode::Arrow(nav));
        }
        SemanticsRole::ScrollView => {
            let max_scroll = ui.tree.scroll_limit(target.node);
            let (first_delta, second_delta) = if max_scroll[1] > 1.0 {
                ([0.0, -48.0], [0.0, 24.0])
            } else {
                ([-48.0, 0.0], [24.0, 0.0])
            };
            ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(mouse, pt));
            ui.dispatch(PointerPhase::Wheel(first_delta, Modifiers::default()).at(mouse, pt));
            ui.dispatch(PointerPhase::Wheel(second_delta, Modifiers::default()).at(mouse, pt));
        }
        SemanticsRole::TextInput | SemanticsRole::SearchBox | SemanticsRole::MultilineTextInput => {
            click_point(ui, pt);
            ui.dispatch(InputEvent::TextCommit("a".into()));
            send_key(ui, KeyCode::Arrow(NavDirection::Down));
        }
        SemanticsRole::ComboBox => {
            click_point(ui, pt);
            if target.has_text_edit {
                ui.dispatch(InputEvent::TextCommit("a".into()));
            }
            send_key(ui, KeyCode::Arrow(NavDirection::Down));
        }
        _ => {
            click_point(ui, pt);
            if target.has_text_edit {
                ui.dispatch(InputEvent::TextCommit("a".into()));
            }
        }
    }
    true
}

fn click_point(ui: &mut FretTester, point: [f32; 2]) {
    let mouse = PointerId::Mouse;
    let button = PointerButton::Primary;
    for phase in [
        PointerPhase::Move([0.0, 0.0]),
        PointerPhase::Down(button),
        PointerPhase::Up(button),
    ] {
        ui.dispatch(phase.at(mouse, point));
    }
}

pub(super) fn send_key(ui: &mut FretTester, key: KeyCode) {
    let stroke = KeyStroke::logical(key, Modifiers::default());
    ui.dispatch(InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: false,
    });
    ui.dispatch(InputEvent::KeyUp { stroke });
}

#[cfg(test)]
mod tests {
    use super::{SplitMix64, deterministic_bucket_index};

    #[test]
    fn cross_width_bucket_selection_matches_64bit_modulo_without_32bit_truncation() {
        let mut rng_a = SplitMix64::new(0x5EED_9401);
        let mut rng_b = SplitMix64::new(0x5EED_9401);
        let buckets = [3usize, 5, 7, 11, 13, 17, 19, 23];
        let mut picked_a = Vec::new();
        let mut picked_b = Vec::new();
        let mut differed_from_u32_truncation = false;
        for &len in &buckets {
            let idx = deterministic_bucket_index(&mut rng_a, len);
            let raw = rng_b.next_u64();
            let expected_u64 = (raw % (len as u64)) as usize;
            let truncated_u32 = ((raw as u32) as usize) % len;
            if expected_u64 != truncated_u32 {
                differed_from_u32_truncation = true;
            }
            picked_a.push(idx);
            picked_b.push(expected_u64);
        }
        assert_eq!(picked_a, picked_b);
        assert!(
            differed_from_u32_truncation,
            "test seed/buckets should prove u64 modulo diverges from naive u32 truncation"
        );
    }
}
