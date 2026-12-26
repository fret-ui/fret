use fret_core::semantics::{HasPopup, SemanticsActions};

use crate::{
    ControlProjector,
    projector::{Projection, activatable},
};

use super::*;

pub(in crate::runtime) enum SubtreeVisit<T> {
    Found(T),
    Descend,
    SkipChildren,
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

pub(in crate::runtime) fn find_in_subtree<T>(
    tree: &UiTree,
    root: NodeId,
    mut visit: impl FnMut(NodeId) -> SubtreeVisit<T>,
) -> Option<T> {
    let mut current = *tree.children(root).first()?;
    loop {
        let descend = match visit(current) {
            SubtreeVisit::Found(value) => return Some(value),
            SubtreeVisit::Descend => true,
            SubtreeVisit::SkipChildren => false,
        };
        current = next_subtree_node(tree, root, current, descend)?;
    }
}

pub(in crate::runtime) fn visit_subtree_mut(
    tree: &mut UiTree,
    root: NodeId,
    mut visit: impl FnMut(&mut UiTree, NodeId) -> bool,
) {
    let Some(mut current) = tree.children(root).first().copied() else {
        return;
    };
    loop {
        let descend = visit(tree, current);
        let Some(next) = next_subtree_node(tree, root, current, descend) else {
            return;
        };
        current = next;
    }
}

impl Layers {
    pub(in crate::runtime) fn find_wrapped_trigger(
        &self,
        tree: &UiTree,
        wrapper: Option<NodeId>,
    ) -> Option<OccupantId> {
        self.wrapped_focus_owner(tree, wrapper, true)
    }

    // Toolbars retain all tab stops. The tooltip itself may only describe a
    // currently eligible trigger, and roving tests eligibility on each input.
    pub(in crate::runtime) fn wrapped_focus_owner(
        &self,
        tree: &UiTree,
        wrapper: Option<NodeId>,
        live_only: bool,
    ) -> Option<OccupantId> {
        if !self.is_trigger_wrapper(tree, wrapper) || self.retired || self.content.is_none() {
            return None;
        }
        Self::first_focusable_descendant(tree, wrapper?, live_only)
    }

    pub(in crate::runtime) fn first_focusable_descendant(
        tree: &UiTree,
        wrapper: NodeId,
        live_only: bool,
    ) -> Option<OccupantId> {
        find_in_subtree(tree, wrapper, |node| {
            if tree.layers().is_layer_root(node) || (live_only && !tree.is_available(node)) {
                return SubtreeVisit::SkipChildren;
            }
            if tree.focus_mode(node) != fret_core::FocusMode::None
                && (!live_only || tree.eligibility(node).is_focus_eligible())
                && let Some(occupant) = tree.occupant_id(node)
            {
                return SubtreeVisit::Found(occupant);
            }
            SubtreeVisit::Descend
        })
    }

    pub(super) fn is_laid_out_node(tree: &UiTree, node: NodeId) -> bool {
        matches!(
            tree.effective_layout_display(node),
            Some(display)
                if !matches!(
                    display,
                    fret_core::layout::Display::Contents | fret_core::layout::Display::None
                )
        )
    }

    fn retained_inside_wrapper(tree: &UiTree, wrapper: NodeId, prev: OccupantId) -> bool {
        prev.is_live_in(tree)
            && prev.node != wrapper
            && within(tree, prev.node, wrapper)
            && !Self::is_display_contents(tree, prev.node)
            && !std::iter::successors(Some(prev.node), |&node| {
                (node != wrapper).then(|| tree.parent(node)).flatten()
            })
            .any(|node| tree.layers().is_layer_root(node))
    }

    pub(super) fn resolved_layout_anchor_with(
        &self,
        tree: &UiTree,
        part_node: NodeId,
        is_trigger: bool,
        retained: Option<OccupantId>,
    ) -> NodeId {
        if !Self::is_display_contents(tree, part_node) {
            return part_node;
        }
        if let Some(prev) = retained
            && Self::retained_inside_wrapper(tree, part_node, prev)
        {
            return prev.node;
        }
        if is_trigger
            && let Some(wrapped) = self
                .find_wrapped_trigger(tree, Some(part_node))
                .or_else(|| {
                    (!self.retired)
                        .then(|| Self::first_focusable_descendant(tree, part_node, true))
                        .flatten()
                })
            && Self::is_laid_out_node(tree, wrapped.node)
        {
            return wrapped.node;
        }
        if let Some(live) = find_in_subtree(tree, part_node, |node| {
            if tree.layers().is_layer_root(node) || !tree.is_available(node) {
                return SubtreeVisit::SkipChildren;
            }
            if Self::is_laid_out_node(tree, node) {
                return SubtreeVisit::Found(node);
            }
            SubtreeVisit::Descend
        }) {
            return live;
        }
        // Separate stable structural occupant resolution from live visibility so
        // temporary visible:false / display:.none / disabled keeps the child identity
        // instead of falling back to the Display::Contents wrapper.
        if is_trigger
            && let Some(structural) = Self::first_focusable_descendant(tree, part_node, false)
            && !Self::is_display_contents(tree, structural.node)
        {
            return structural.node;
        }
        find_in_subtree(tree, part_node, |node| {
            if tree.layers().is_layer_root(node) {
                return SubtreeVisit::SkipChildren;
            }
            if !Self::is_display_contents(tree, node) {
                return SubtreeVisit::Found(node);
            }
            SubtreeVisit::Descend
        })
        .unwrap_or(part_node)
    }

    pub(super) fn placement_anchor_part(
        &self,
        tree: &UiTree,
        control: &ControlState,
        trigger: Option<NodeId>,
    ) -> Option<NodeId> {
        if self.kind == ControlKind::Popover {
            control
                .part(POPOVER_ANCHOR)
                .filter(|&node| tree.kind(node).is_some())
                .or(trigger)
        } else {
            trigger
        }
    }

    pub(super) fn placement_anchor(
        &self,
        tree: &UiTree,
        control: &ControlState,
        trigger: Option<NodeId>,
    ) -> Option<NodeId> {
        let part = self.placement_anchor_part(tree, control, trigger)?;
        Some(self.resolved_layout_anchor_with(tree, part, Some(part) == trigger, self.anchor))
    }

    pub(super) fn resolved_opener(
        &self,
        tree: &UiTree,
        trigger: Option<NodeId>,
        placement_anchor: Option<NodeId>,
    ) -> Option<NodeId> {
        trigger
            .map(|node| self.resolved_layout_anchor_with(tree, node, true, self.opener))
            .or(placement_anchor)
    }

    fn relation_target(tree: &UiTree, content: NodeId, node: NodeId) -> bool {
        if tree.kind(node).is_none() || !within(tree, node, content) || !tree.is_available(node) {
            return false;
        }
        std::iter::successors(Some(node), |&current| {
            (current != content).then(|| tree.parent(current)).flatten()
        })
        .all(|current| {
            let flags = tree.semantic_flags(current);
            fret_core::NodeEligibility::projects_semantics(flags)
                && !flags.intersects(Flags::HIDDEN | Flags::SECRET | Flags::AGENT_HIDDEN)
        })
    }

    pub(super) fn relation_targets(
        &self,
        tree: &UiTree,
        control: &ControlState,
    ) -> (Option<NodeId>, Option<NodeId>) {
        let Some(content) = self.content else {
            return (None, None);
        };
        let authored = tree.authored_semantics(content);
        let title = authored
            .is_none_or(|s| s.labelled_by_targets().next().is_none())
            .then(|| {
                control
                    .part(TITLE)
                    .filter(|&node| Self::relation_target(tree, content, node))
            })
            .flatten();
        let description = authored
            .is_none_or(|s| s.described_by_targets().next().is_none())
            .then(|| {
                control
                    .part(DESCRIPTION)
                    .filter(|&node| Self::relation_target(tree, content, node))
            })
            .flatten();
        (title, description)
    }

    pub(in crate::runtime) fn relation_targets_changed(
        &self,
        tree: &UiTree,
        control: &ControlState,
    ) -> bool {
        let (title, description) = self.relation_targets(tree, control);
        self.projected_title != title || self.projected_description != description
    }

    pub fn project(&self, projector: &ControlProjector, tree: &mut UiTree, control: &ControlState) {
        let writable = control.writable();
        let presented = self.content.is_some_and(|node| layer_live(tree, node));
        let trigger_wrapper = self.is_trigger_wrapper(tree, control.part(TRIGGER));
        let dragging = self.swipe.is_some_and(|swipe| swipe.claimed);
        let swipe_offset = self.swipe_offset().map(|offset| {
            let normalized = if offset.abs() < 1e-4 { 0.0 } else { offset };
            smol_str::format_smolstr!("{normalized}")
        });
        let snap_point = self
            .snap_points
            .as_ref()
            .map(|points| smol_str::format_smolstr!("{}", points.active));
        let nested_depth =
            (self.retreat.depth > 0).then(|| smol_str::format_smolstr!("{}", self.retreat.depth));
        if self.kind == ControlKind::Tooltip
            && let Some(content) = self.content
        {
            projector.project_description(
                tree,
                content,
                if trigger_wrapper {
                    self.wrapped_trigger.map(|target| target.node)
                } else {
                    control.part(TRIGGER)
                }
                .filter(|_| presented),
            );
        }
        let mut shared_attrs: SmallVec<[(&'static str, smol_str::SmolStr); 12]> = SmallVec::new();
        if presented {
            shared_attrs.push(("data-presented", smol_str::SmolStr::new_static("true")));
        }
        if self.anchor_hidden {
            shared_attrs.push(("data-anchor-hidden", smol_str::SmolStr::new_static("true")));
        }
        if self.at_edge() {
            shared_attrs.push((
                "data-edge",
                smol_str::SmolStr::new_static(match self.placement.side {
                    PlacementSide::Above => "top",
                    PlacementSide::Below => "bottom",
                    PlacementSide::Left => "left",
                    PlacementSide::Right => "right",
                }),
            ));
        }
        if dragging {
            shared_attrs.push(("data-swiping", smol_str::SmolStr::new_static("true")));
        }
        if let Some(offset) = swipe_offset {
            shared_attrs.push(("data-swipe-offset", offset));
        }
        if let Some(point) = snap_point {
            shared_attrs.push(("data-snap-point", point));
        }
        if self.recovery.is_some() {
            shared_attrs.push((
                "data-swipe-recovering",
                smol_str::SmolStr::new_static("true"),
            ));
        }
        if self.handle_only {
            shared_attrs.push(("data-handle-only", smol_str::SmolStr::new_static("true")));
        }
        if let Some(depth) = nested_depth {
            shared_attrs.push(("data-nested-depth", depth));
        }
        if self.retreat.child_swiping {
            shared_attrs.push(("data-nested-swiping", smol_str::SmolStr::new_static("true")));
        }
        let projection = || {
            // The open port controls presentation. It does not govern edits inside the overlay.
            let mut pseudo = control.projected_state() - P::READ_ONLY;
            pseudo.set(P::OPEN, presented);
            Projection {
                pseudo,
                state: Some(if self.requested_open {
                    "open"
                } else {
                    "closed"
                }),
                ..Default::default()
            }
        };
        projector.project_with_attrs(
            tree,
            control.spec,
            control.root,
            None,
            projection(),
            &shared_attrs,
        );
        for binding in &control.parts {
            let part = binding.owner.part;
            if matches!(
                part,
                TITLE | DESCRIPTION | SCROLL_VIEWPORT | POPOVER_ANCHOR | ARROW
            ) {
                continue;
            }
            let mut next = projection();
            if part == HANDLE {
                next.pseudo.set(P::DRAGGING, dragging);
            }
            if part == CONTENT {
                if (self.requested_open && self.hover.warm_open) || self.hover.instant_close {
                    next.attr("data-instant", "group");
                }
                let (title, description) = self.relation_targets(tree, control);
                next.semantics.labelled_by = title;
                next.semantics.described_by = description;
            }
            let close_wrapper = part == CLOSE && Self::is_display_contents(tree, binding.node);
            if part == TRIGGER && !trigger_wrapper && self.kind != ControlKind::Tooltip {
                next.semantics.has_popup = Some(HasPopup::Dialog);
                next.semantics.controls.extend(self.content);
                next.semantics.actions = activatable(writable || self.delegate_open);
            } else if part == AUTHORED_CLOSE {
                let actionable = self.has_exit_event(tree, binding.node, &EventKind::Click);
                next.semantics.actions = activatable(presented && actionable);
                next.pseudo.set(P::DISABLED, !actionable);
            } else if matches!(part, CLOSE | SAFE_ACTION) && !close_wrapper {
                let delegated = self.has_exit_event(tree, binding.node, &EventKind::Click)
                    || self.content.is_some_and(|content| {
                        self.has_exit_event(tree, content, &EventKind::Dismiss)
                    });
                next.semantics.actions = activatable(presented && (writable || delegated));
                next.pseudo.set(P::DISABLED, !writable && !delegated);
            }
            let is_transparent_wrapper = (part == TRIGGER && trigger_wrapper) || close_wrapper;
            tree.set_control_suppress_default_click(binding.node, is_transparent_wrapper);
            let spec = if part == TRIGGER && trigger_wrapper {
                &ControlSpec {
                    projections: TRIGGER_WRAPPER,
                    ..*control.spec
                }
            } else if close_wrapper {
                &ControlSpec {
                    projections: CLOSE_WRAPPER,
                    ..*control.spec
                }
            } else if part == CONTENT
                && self.kind == ControlKind::Dialog
                && tree
                    .authored_semantics(binding.node)
                    .is_some_and(|node| node.role == Role::AlertDialog)
            {
                &ControlSpec {
                    projections: ALERT_DIALOG.projections,
                    ..*control.spec
                }
            } else {
                control.spec
            };
            projector.project_with_attrs(tree, spec, binding.node, Some(part), next, &shared_attrs);
        }
    }
}

impl BaseRuntime {
    pub(in crate::runtime) fn wrapped_button_expected_activate(
        &self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<bool> {
        let btn_id = self.wrapped_close_button_control(node)?;
        let btn = &self.controls[btn_id];
        let Behavior::Choices(choices) = &btn.behavior else {
            return None;
        };
        if choices.is_loading() {
            return Some(false);
        }
        let surface = tree.interaction_root(node);
        if !crate::controls::semantic_available(tree, surface, node, Interaction::Edit) {
            return Some(false);
        }
        let own = (btn.spec.kind == ControlKind::Button && btn.part(TRIGGER).is_none())
            || btn.actions.contains_key(&("press", node))
            || btn.actions.contains_key(&("press", btn.root));
        Some(own || self.wrapped_layer_button_activatable(tree, node))
    }

    pub(in crate::runtime) fn wrapped_popup_matches_current(
        &self,
        tree: &UiTree,
        anchor: NodeId,
    ) -> bool {
        let Some(existing) = tree.control_semantics(anchor) else {
            return false;
        };
        if let Some(expected_activate) = self.wrapped_button_expected_activate(tree, anchor)
            && existing.actions.contains(SemanticsActions::ACTIVATE) != expected_activate
        {
            return false;
        }
        let wrapped_triggers = || {
            std::iter::successors(tree.parent(anchor), |&node| tree.parent(node))
                .filter_map(|node| self.part_owner(node).filter(|owner| owner.part == TRIGGER))
                .map(|owner| owner.control)
                .filter(|&id| match &self.controls[id].behavior {
                    Behavior::Layers(layers) => layers
                        .wrapped_trigger
                        .is_some_and(|target| target.node == anchor && target.is_live_in(tree)),
                    Behavior::Collection(collection) => {
                        collection.is_palette()
                            && collection.wrapped_trigger().is_some_and(|target| {
                                target.node == anchor && target.is_live_in(tree)
                            })
                    }
                    _ => false,
                })
        };
        let candidates = || {
            self.part_decorators(anchor)
                .iter()
                .copied()
                .map(|id| (id, false))
                .chain(wrapped_triggers().map(|id| (id, true)))
        };
        let Some((_, content, open)) = candidates()
            .filter_map(|(id, is_wrapped)| {
                let control = &self.controls[id];
                match &control.behavior {
                    Behavior::Layers(overlay) => {
                        let content = control.part(CONTENT)?;
                        let priority = match overlay.kind {
                            ControlKind::Popover => 2,
                            ControlKind::HoverCard => 1,
                            ControlKind::Dialog
                            | ControlKind::AlertDialog
                            | ControlKind::Drawer
                            | ControlKind::Sheet
                                if is_wrapped =>
                            {
                                3
                            }
                            _ => return None,
                        };
                        let open = overlay.presented(tree);
                        Some(((open, priority), content, open))
                    }
                    Behavior::Collection(collection) if is_wrapped && collection.is_palette() => {
                        let content = collection
                            .content_node()
                            .or_else(|| control.part(CONTENT))?;
                        let open = collection.is_open_presented();
                        Some(((open, 3), content, open))
                    }
                    _ => None,
                }
            })
            .max_by_key(|&(priority, _, _)| priority)
        else {
            return existing.has_popup.is_none();
        };
        existing.has_popup == Some(HasPopup::Dialog)
            && existing.owned.contains(P::OPEN)
            && existing.state.contains(P::OPEN) == open
            && existing.controls.contains(&content)
            && !candidates().any(|(id, _)| {
                self.controls[id]
                    .part(CONTENT)
                    .is_some_and(|other| other != content && existing.controls.contains(&other))
            })
    }

    pub(super) fn sync_wrapped_trigger(&mut self, tree: &mut UiTree, id: ControlId) {
        let control = &mut self.controls[id];
        let wrapper = control.part(TRIGGER);
        let Behavior::Layers(layers) = &mut control.behavior else {
            return;
        };
        let next = layers.find_wrapped_trigger(tree, wrapper);
        let previous = std::mem::replace(&mut layers.wrapped_trigger, next);
        if layers.kind != ControlKind::Tooltip {
            if let Some(old) = previous.filter(|&old| Some(old) != next) {
                self.reproject_wrapped_popup(tree, old, Some(id));
            }
            if let Some(target) = next
                && (previous != Some(target)
                    || !self.wrapped_popup_matches_current(tree, target.node))
            {
                self.reproject_wrapped_popup(tree, target, Some(id));
            }
        }
    }

    pub(in crate::runtime) fn clear_wrapped_popup(
        &mut self,
        tree: &mut UiTree,
        target: OccupantId,
    ) {
        self.reproject_wrapped_popup(tree, target, None);
    }

    pub(in crate::runtime) fn reproject_wrapped_popup(
        &mut self,
        tree: &mut UiTree,
        target: OccupantId,
        except: Option<ControlId>,
    ) {
        if !target.is_live_in(tree) {
            return;
        }
        if let Some(owner) = self
            .part_owner(target.node)
            .map(|owner| owner.control)
            .or_else(|| self.control(target.node))
            .filter(|&owner| Some(owner) != except)
        {
            self.project_synced_control(tree, owner);
        } else {
            tree.set_control_semantics(target.node, None);
            self.project_decorator_anchor(tree, target.node);
        }
    }

    pub(super) fn sync_wrapped_close_buttons(&self, tree: &mut UiTree, id: ControlId) {
        let Some(control) = self.controls.get(id) else {
            return;
        };
        let Some(projector) = &self.projector else {
            return;
        };
        for binding in &control.parts {
            if binding.owner.part != CLOSE {
                continue;
            }
            visit_subtree_mut(tree, binding.node, |tree, node| {
                if tree.layers().is_layer_root(node) {
                    return false;
                }
                if let Some(btn_id) = self.wrapped_close_button_control(node)
                    && btn_id != id
                {
                    let needs_update = self
                        .wrapped_button_expected_activate(tree, node)
                        .is_none_or(|expected| {
                            tree.control_semantics(node).is_none_or(|sem| {
                                sem.actions.contains(SemanticsActions::ACTIVATE) != expected
                            })
                        });
                    if needs_update {
                        let btn = &self.controls[btn_id];
                        btn.behavior.project(projector, tree, btn);
                        self.project_decorator_anchor(tree, btn.root);
                        for part in &btn.parts {
                            self.project_decorator_anchor(tree, part.node);
                        }
                    }
                }
                true
            });
        }
    }

    fn wrapped_layer_button_activatable(&self, tree: &UiTree, anchor: NodeId) -> bool {
        let Some(btn_id) = self.wrapped_close_button_control(anchor) else {
            return false;
        };
        let btn = &self.controls[btn_id];
        let Behavior::Choices(choices) = &btn.behavior else {
            return false;
        };
        if choices.is_loading() {
            return false;
        }
        let surface = tree.interaction_root(anchor);
        if !crate::controls::semantic_available(tree, surface, anchor, Interaction::Edit) {
            return false;
        }
        let mut cursor = tree.parent(anchor);
        while let Some(node) = cursor {
            if let Some(owner) = self.part_owner(node)
                && let Behavior::Layers(layers) = &self.controls[owner.control].behavior
            {
                let layer = &self.controls[owner.control];
                if matches!(btn.spec.kind, ControlKind::Button | ControlKind::HoldButton)
                    && owner.part == TRIGGER
                    && !layers.hover_kind()
                    && layers
                        .wrapped_trigger
                        .is_some_and(|wrapped| wrapped.node == anchor && wrapped.is_live_in(tree))
                    && !tree
                        .semantic_flags(layer.root)
                        .intersects(Flags::HIDDEN | Flags::DISABLED)
                {
                    let can_drive = if btn.spec.kind == ControlKind::HoldButton {
                        if layers.requested_open {
                            let content_delegates = !layer.value_state.secret
                                && layers.content.is_some_and(|c| {
                                    layers.has_exit_event(tree, c, &EventKind::Dismiss)
                                });
                            layers.presented(tree)
                                && ((layer.writable() && !layers.delegate_dismiss)
                                    || content_delegates)
                        } else {
                            !layers.delegate_open && layer.writable()
                        }
                    } else {
                        layer.writable() || layers.delegate_open
                    };
                    if can_drive {
                        return true;
                    }
                }
                if owner.part == CLOSE
                    && Layers::is_display_contents(tree, node)
                    && layers.presented(tree)
                    && !layers.delegate_close
                    && layers
                        .content
                        .is_some_and(|content| within(tree, anchor, content))
                    && !tree
                        .semantic_flags(layer.root)
                        .intersects(Flags::HIDDEN | Flags::DISABLED)
                {
                    let content_delegates = !layer.value_state.secret
                        && layers
                            .content
                            .is_some_and(|c| layers.has_exit_event(tree, c, &EventKind::Dismiss));
                    if (layer.writable() && !layers.delegate_dismiss) || content_delegates {
                        return true;
                    }
                }
            } else if let Some(owner) = self.part_owner(node)
                && let Behavior::Collection(collection) = &self.controls[owner.control].behavior
                && collection.is_palette()
            {
                let palette = &self.controls[owner.control];
                if !tree
                    .semantic_flags(palette.root)
                    .intersects(Flags::HIDDEN | Flags::DISABLED)
                {
                    if matches!(btn.spec.kind, ControlKind::Button | ControlKind::HoldButton)
                        && owner.part == TRIGGER
                        && collection.wrapped_trigger().is_some_and(|wrapped| {
                            wrapped.node == anchor && wrapped.is_live_in(tree)
                        })
                    {
                        return true;
                    }
                    if owner.part == CLOSE
                        && Layers::is_display_contents(tree, node)
                        && collection.is_open_presented()
                        && collection
                            .content_node()
                            .is_some_and(|content| within(tree, anchor, content))
                    {
                        return true;
                    }
                }
            }
            if tree.layers().is_layer_root(node) {
                break;
            }
            cursor = tree.parent(node);
        }
        false
    }

    pub(in crate::runtime) fn project_decorator_anchor(&self, tree: &mut UiTree, anchor: NodeId) {
        let extra_activate = self.wrapped_layer_button_activatable(tree, anchor);
        let wrapped_triggers = || {
            std::iter::successors(tree.parent(anchor), |&node| tree.parent(node))
                .filter_map(|node| self.part_owner(node).filter(|owner| owner.part == TRIGGER))
                .map(|owner| owner.control)
                .filter(|&id| match &self.controls[id].behavior {
                    Behavior::Layers(layers) => layers
                        .wrapped_trigger
                        .is_some_and(|target| target.node == anchor && target.is_live_in(tree)),
                    Behavior::Collection(collection) => {
                        collection.is_palette()
                            && collection.wrapped_trigger().is_some_and(|target| {
                                target.node == anchor && target.is_live_in(tree)
                            })
                    }
                    _ => false,
                })
        };
        let candidates = || {
            self.part_decorators(anchor)
                .iter()
                .copied()
                .map(|id| (id, false))
                .chain(wrapped_triggers().map(|id| (id, true)))
        };
        let Some((_, content, open)) = candidates()
            .filter_map(|(id, is_wrapped)| {
                let control = &self.controls[id];
                match &control.behavior {
                    Behavior::Layers(overlay) => {
                        let content = control.part(CONTENT)?;
                        let priority = match overlay.kind {
                            ControlKind::Popover => 2,
                            ControlKind::HoverCard => 1,
                            ControlKind::Dialog
                            | ControlKind::AlertDialog
                            | ControlKind::Drawer
                            | ControlKind::Sheet
                                if is_wrapped =>
                            {
                                3
                            }
                            _ => return None,
                        };
                        let open = overlay.presented(tree);
                        Some(((open, priority), content, open))
                    }
                    Behavior::Collection(collection) if is_wrapped && collection.is_palette() => {
                        let content = collection
                            .content_node()
                            .or_else(|| control.part(CONTENT))?;
                        let open = collection.is_open_presented();
                        Some(((open, 3), content, open))
                    }
                    _ => None,
                }
            })
            .max_by_key(|&(priority, _, _)| priority)
        else {
            if extra_activate
                && let Some(mut sem) = tree.control_semantics(anchor).cloned()
                && !sem.actions.contains(SemanticsActions::ACTIVATE)
            {
                sem.actions |= SemanticsActions::ACTIVATE;
                tree.set_control_semantics(anchor, Some(sem));
            }
            return;
        };
        let Some(primary) = tree.semantic_node(anchor) else {
            return;
        };
        let mut controls = primary.controls;
        controls.retain(|node| {
            !candidates().any(|(id, _)| self.controls[id].part(CONTENT) == Some(*node))
        });
        controls.push(content);
        let owned = P::OPEN | P::SELECTED | P::CHECKED | P::INVALID;
        let mut state = (tree.pseudo_state(anchor) & owned) - P::OPEN;
        state.set(P::OPEN, open);
        let existing_label = tree
            .control_semantics(anchor)
            .and_then(|sem| sem.label.clone());
        let next = fret_core::semantics::ControlSemantics {
            role: primary.role,
            actions: primary.actions | activatable(extra_activate),
            numeric: primary.numeric,
            pressed: primary.pressed,
            orientation: primary.orientation,
            active_descendant: primary.active_descendant,
            live: primary.live,
            level: primary.level,
            position_in_set: primary.position_in_set,
            size_of_set: primary.size_of_set,
            multiselectable: primary.multiselectable,
            properties: primary.properties,
            label: existing_label,
            controls,
            has_popup: Some(HasPopup::Dialog),
            aria_disabled: primary.flags.contains(Flags::DISABLED),
            owned,
            state,
            ..Default::default()
        };
        tree.set_control_semantics(anchor, Some(next));
    }
}
