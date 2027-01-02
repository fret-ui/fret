use crate::controls::ControlAdmission;
use fret_core::{
    CommandContext,
    behaviors::{OpeningId, Placement, PlacementSide, PlacementSize, PresentationSeat},
    layout::LayoutDirection,
};
use fret_data::patch::InstanceId;

use super::*;
use crate::{
    overlay::{self, AnchorSource, FloatingRequest},
    runtime::LifecycleRetire,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::runtime) struct WrappedMenuCredential {
    pub(in crate::runtime) menu: ControlId,
    pub(in crate::runtime) wrapper: OccupantId,
    pub(in crate::runtime) binding_version: u64,
}

#[derive(Debug)]
pub(super) struct MenuOpening {
    pub(super) surface: NodeId,
    pub(super) seat: PresentationSeat,
    pub(super) target: NodeId,
    pub(super) anchor_source: Option<AnchorSource>,
    pub(super) context: Option<Arc<CommandContext>>,
    pub(super) focus: MenuInitialFocus,
    pub(super) instant: bool,
    pub(super) hovered: bool,
}

impl BaseRuntime {
    pub(in crate::runtime) fn enclosing_menu_trigger(
        &self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<ControlId> {
        std::iter::successors(Some(node), |&node| tree.parent(node))
            .filter_map(|node| self.part_owner(node).map(|owner| (node, owner)))
            .find(|&(node, owner)| {
                let kind = self.controls[owner.control].spec.kind;
                matches!(kind, ControlKind::Menu | ControlKind::ContextMenu)
                    && is_menu_trigger_part(kind, owner.part)
                    && self
                        .owned_menu_trigger_part(tree, owner.control)
                        .is_some_and(|(_, trigger)| trigger == node)
            })
            .map(|(_, owner)| owner.control)
    }

    pub(super) fn is_hold_button_node(&self, node: NodeId) -> bool {
        self.control(node)
            .or_else(|| self.part_owner(node).map(|owner| owner.control))
            .is_some_and(|id| self.controls[id].spec.kind == ControlKind::HoldButton)
    }

    fn is_top_level_menu_part(
        &self,
        tree: &UiTree,
        id: ControlId,
        scope: NodeId,
        node: NodeId,
        exclude_content: Option<NodeId>,
        exclude_items: bool,
    ) -> bool {
        if tree.kind(node).is_none() || node == scope || self.control(node).is_some() {
            return false;
        }
        let mut cursor = tree.parent(node);
        while let Some(ancestor) = cursor {
            if ancestor == scope {
                return true;
            }
            if tree.layers().is_layer_root(ancestor)
                || self.control(ancestor).is_some()
                || exclude_content == Some(ancestor)
                || (exclude_items
                    && self.part_owner(ancestor).is_some_and(|owner| {
                        owner.control == id && matches!(owner.part, ITEM | ENTRY)
                    }))
            {
                return false;
            }
            cursor = tree.parent(ancestor);
        }
        false
    }

    pub(in crate::runtime) fn owned_menu_trigger_part(
        &self,
        tree: &UiTree,
        id: ControlId,
    ) -> Option<(PartId, NodeId)> {
        let control = self.controls.get(id)?;
        let kind = control.spec.kind;
        if !matches!(kind, ControlKind::Menu | ControlKind::ContextMenu) {
            return None;
        }
        let content = control.part(CONTENT);
        let find_part = |part: PartId| {
            control
                .parts
                .iter()
                .find(|binding| {
                    binding.owner.part == part
                        && self.is_top_level_menu_part(
                            tree,
                            id,
                            control.root,
                            binding.node,
                            content,
                            false,
                        )
                })
                .map(|binding| (part, binding.node))
        };
        if kind == ControlKind::Menu {
            find_part(MENU_SUB_TRIGGER).or_else(|| find_part(TRIGGER))
        } else {
            find_part(TRIGGER)
        }
    }

    pub(super) fn owns_menu_item_part(&self, tree: &UiTree, id: ControlId, node: NodeId) -> bool {
        let Some(scope) = self.menu_item_scope(id) else {
            return false;
        };
        self.part_owner(node)
            .is_some_and(|owner| owner.control == id && matches!(owner.part, ITEM | ENTRY))
            && self.is_top_level_menu_part(tree, id, scope, node, None, true)
    }

    pub(super) fn owns_radial_item_part(&self, tree: &UiTree, id: ControlId, node: NodeId) -> bool {
        let Some(control) = self.controls.get(id) else {
            return false;
        };
        control.spec.kind == ControlKind::RadialMenu
            && self
                .part_owner(node)
                .is_some_and(|owner| owner.control == id && owner.part == ITEM)
            && self.is_top_level_menu_part(tree, id, control.root, node, None, true)
    }

    fn resolve_menu_trigger(&self, tree: &UiTree, id: ControlId) -> Option<OccupantId> {
        let control = self.controls.get(id)?;
        let (_, wrapper) = self.owned_menu_trigger_part(tree, id)?;
        let transparent = is_display_contents(tree, wrapper);
        if control.spec.kind == ControlKind::Menu {
            let wrapped = find_in_subtree(tree, wrapper, |node| {
                if tree.layers().is_layer_root(node) || !tree.is_available(node) {
                    return SubtreeVisit::SkipChildren;
                }
                if let Some(child_id) = self.control(node) {
                    let child = &self.controls[child_id];
                    if matches!(
                        child.spec.kind,
                        ControlKind::Button | ControlKind::HoldButton
                    ) {
                        let target = child.part(TRIGGER).unwrap_or(node);
                        let valid_target = tree.is_available(target)
                            && !tree.pseudo_state(target).contains(P::EXITING)
                            && is_laid_out_node(tree, target)
                            && crate::runtime::within(tree, target, wrapper)
                            && !std::iter::successors(Some(target), |&current| {
                                (current != wrapper).then(|| tree.parent(current)).flatten()
                            })
                            .any(|current| tree.layers().is_layer_root(current));
                        if valid_target && let Some(occupant) = tree.occupant_id(target) {
                            return SubtreeVisit::Found(occupant);
                        }
                    }
                    return SubtreeVisit::SkipChildren;
                }
                if tree
                    .authored_semantics(node)
                    .is_some_and(|semantics| semantics.role == R::Button)
                    && is_laid_out_node(tree, node)
                    && !tree.pseudo_state(node).contains(P::EXITING)
                    && let Some(trigger) = tree.occupant_id(node)
                {
                    return SubtreeVisit::Found(trigger);
                }
                if transparent
                    && is_laid_out_node(tree, node)
                    && !tree.pseudo_state(node).contains(P::EXITING)
                    && tree.style(node).is_some_and(|style| {
                        style.focus_mode != FocusMode::None || style.tab_index.is_some()
                    })
                    && tree.eligibility(node).is_focus_eligible()
                    && let Some(trigger) = tree.occupant_id(node)
                {
                    return SubtreeVisit::Found(trigger);
                }
                SubtreeVisit::Descend
            });
            if wrapped.is_some() {
                return wrapped;
            }
            if transparent {
                return None;
            }
        } else if control.spec.kind == ControlKind::ContextMenu && transparent {
            return find_in_subtree(tree, wrapper, |node| {
                if tree.layers().is_layer_root(node) || !tree.is_available(node) {
                    return SubtreeVisit::SkipChildren;
                }
                if is_laid_out_node(tree, node)
                    && let Some(occupant) = tree.occupant_id(node)
                {
                    return SubtreeVisit::Found(occupant);
                }
                SubtreeVisit::Descend
            });
        }
        tree.occupant_id(wrapper)
    }

    pub(super) fn resolve_menu_layout_anchor(
        &self,
        tree: &UiTree,
        wrapper: NodeId,
        trigger: Option<NodeId>,
        retained: Option<OccupantId>,
    ) -> NodeId {
        if !is_display_contents(tree, wrapper) {
            return trigger.unwrap_or(wrapper);
        }
        if let Some(node) = trigger
            && node != wrapper
            && is_laid_out_node(tree, node)
        {
            return node;
        }
        if let Some(live) = find_in_subtree(tree, wrapper, |node| {
            if tree.layers().is_layer_root(node) || !tree.is_available(node) {
                return SubtreeVisit::SkipChildren;
            }
            if is_laid_out_node(tree, node) {
                return SubtreeVisit::Found(node);
            }
            SubtreeVisit::Descend
        }) {
            return live;
        }
        if let Some(prev) = retained
            && prev.is_live_in(tree)
            && prev.node() != wrapper
            && crate::runtime::within(tree, prev.node(), wrapper)
            && !is_display_contents(tree, prev.node())
            && !std::iter::successors(Some(prev.node()), |&node| {
                (node != wrapper).then(|| tree.parent(node)).flatten()
            })
            .any(|node| tree.layers().is_layer_root(node))
        {
            return prev.node();
        }
        find_in_subtree(tree, wrapper, |node| {
            if tree.layers().is_layer_root(node) {
                return SubtreeVisit::SkipChildren;
            }
            if !is_display_contents(tree, node) {
                return SubtreeVisit::Found(node);
            }
            SubtreeVisit::Descend
        })
        .unwrap_or(wrapper)
    }

    pub(in crate::runtime) fn menu_trigger(&self, id: ControlId) -> Option<NodeId> {
        let control = self.controls.get(id)?;
        let Behavior::Menus(menu) = &control.behavior else {
            return None;
        };
        if menu.trigger_wrapper.is_some() {
            menu.trigger.map(|target| target.node())
        } else {
            menu.trigger
                .map(|target| target.node())
                .or_else(|| menu_trigger_part(control).map(|(_, node)| node))
        }
    }

    pub(in crate::runtime) fn wrapped_menu_credential(
        &self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<WrappedMenuCredential> {
        let id = self.wrapped_menu_trigger_control(tree, node)?;
        let control = &self.controls[id];
        if control.spec.kind != ControlKind::Menu {
            return None;
        }
        let Behavior::Menus(menu) = &control.behavior else {
            return None;
        };
        let wrapper = menu
            .trigger_wrapper
            .filter(|wrapper| wrapper.is_live_in(tree))
            .or_else(|| {
                self.owned_menu_trigger_part(tree, id)
                    .and_then(|(_, wrapper)| tree.occupant_id(wrapper))
            })?;
        Some(WrappedMenuCredential {
            menu: id,
            wrapper,
            binding_version: menu.trigger_binding_version,
        })
    }

    pub(super) fn menu_trigger_binding_version(&self, id: ControlId) -> Option<u64> {
        let Behavior::Menus(menu) = &self.controls.get(id)?.behavior else {
            return None;
        };
        Some(menu.trigger_binding_version)
    }

    pub(super) fn wrapped_menu_trigger_control(
        &self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<ControlId> {
        let &id = self.menus.wrapped_menu_triggers.get(&node)?;
        let Behavior::Menus(menu) = &self.controls.get(id)?.behavior else {
            return None;
        };
        menu.trigger
            .filter(|target| target.node() == node && target.is_live_in(tree))
            .map(|_| id)
    }

    pub(in crate::runtime) fn wrapped_menu_trigger_owner(
        &self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<ControlId> {
        let id = self.wrapped_menu_trigger_control(tree, node)?;
        (self.controls[id].spec.kind == ControlKind::Menu && !self.is_hold_button_node(node))
            .then_some(id)
    }

    pub(super) fn menu_target(&self, tree: &UiTree, node: NodeId) -> Option<(ControlId, NodeId)> {
        for current in std::iter::successors(Some(node), |&node| tree.parent(node)) {
            if let Some(menu) = self
                .wrapped_menu_trigger_control(tree, current)
                .filter(|&id| self.controls[id].spec.kind == ControlKind::Menu)
            {
                return Some((menu, current));
            }
            if let Some(id) = self
                .control(current)
                .or_else(|| self.part_owner(current).map(|owner| owner.control))
            {
                if matches!(self.controls[id].behavior, Behavior::Menus(_)) {
                    return Some((id, current));
                }
                let trigger = self.controls[id]
                    .part(TRIGGER)
                    .unwrap_or(self.controls[id].root);
                if trigger != current
                    && self
                        .wrapped_menu_trigger_control(tree, trigger)
                        .is_some_and(|menu| self.controls[menu].spec.kind == ControlKind::Menu)
                {
                    continue;
                }
                return Some((id, current));
            }
        }
        None
    }

    pub(super) fn menu_trigger_owner(&self, tree: &UiTree, node: NodeId) -> Option<ControlId> {
        self.wrapped_menu_trigger_control(tree, node).or_else(|| {
            let owner = self.part_owner(node)?;
            (self
                .owned_menu_trigger_part(tree, owner.control)
                .is_some_and(|(_, trigger)| trigger == node)
                && self.menu_trigger(owner.control) == Some(node))
            .then_some(owner.control)
        })
    }

    pub(in crate::runtime) fn cancel_menu_trigger_credentials(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        target: NodeId,
    ) {
        tree.cancel_control_space_press(target);
        self.cancel_space_press_on_node(tree, target);
        self.menus.menu_bar_presses.retain(|_, press| {
            if press.menu == id || press.trigger == target {
                press.lease.release(tree);
                false
            } else {
                true
            }
        });
        self.cancel_hold_on_node(tree, target);
    }

    pub(in crate::runtime) fn bump_menu_trigger_binding(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        wrapper: NodeId,
    ) {
        if let Some(control) = self.controls.get_mut(id)
            && let Behavior::Menus(menu) = &mut control.behavior
        {
            menu.trigger_binding_version = menu.trigger_binding_version.wrapping_add(1);
        }
        self.cancel_menu_trigger_credentials(tree, id, wrapper);
        if let Some(target) = self.menu_trigger(id)
            && target != wrapper
        {
            self.cancel_menu_trigger_credentials(tree, id, target);
        }
    }

    fn revoke_retired_menu_node(&mut self, tree: &mut UiTree, old: OccupantId) {
        if !old.is_live_in(tree) {
            return;
        }
        if let Some(owner) = self
            .control(old.node())
            .or_else(|| self.part_owner(old.node()).map(|owner| owner.control))
            .filter(|&owner| {
                !matches!(self.controls[owner].behavior, Behavior::Menus(_))
                    || self.controls[owner].root == old.node()
            })
        {
            self.project_synced_control(tree, owner);
        } else if let Some(projector) = &self.projector {
            projector.clear(tree, old.node());
            tree.set_control_suppress_default_click(old.node(), false);
            self.project_decorator_anchor(tree, old.node());
        } else {
            tree.set_control_semantics(old.node(), None);
            tree.set_control_suppress_default_click(old.node(), false);
            tree.set_control_activation(old.node(), false);
            tree.set_control_keys(old.node(), ControlKeys::empty());
            tree.set_control_focus_mode(old.node(), None);
            self.project_decorator_anchor(tree, old.node());
        }
    }

    fn clear_wrapped_menu_trigger(&mut self, tree: &mut UiTree, id: ControlId, old: OccupantId) {
        self.cancel_menu_trigger_credentials(tree, id, old.node());
        if self.menus.wrapped_menu_triggers.get(&old.node()) != Some(&id) {
            return;
        }
        self.menus.wrapped_menu_triggers.remove(&old.node());
        if !old.is_live_in(tree) {
            return;
        }
        if let Some(owner) = self
            .control(old.node())
            .or_else(|| self.part_owner(old.node()).map(|owner| owner.control))
        {
            self.project_synced_control(tree, owner);
        } else if let Some(projector) = &self.projector {
            projector.clear(tree, old.node());
            tree.set_control_suppress_default_click(old.node(), false);
            self.project_decorator_anchor(tree, old.node());
        } else {
            tree.set_control_semantics(old.node(), None);
            tree.set_control_suppress_default_click(old.node(), false);
            tree.set_control_activation(old.node(), false);
            tree.set_control_keys(old.node(), ControlKeys::empty());
            tree.set_control_focus_mode(old.node(), None);
            self.project_decorator_anchor(tree, old.node());
        }
    }

    pub(in crate::runtime) fn enclosing_menu(
        &self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<ControlId> {
        std::iter::successors(tree.parent(node), |&node| tree.parent(node)).find_map(|node| {
            let id = self.control(node)?;
            matches!(
                self.controls[id].spec.kind,
                ControlKind::Menu | ControlKind::ContextMenu | ControlKind::MenuBar
            )
            .then_some(id)
        })
    }

    fn menu_item_scope(&self, id: ControlId) -> Option<NodeId> {
        let control = self.controls.get(id)?;
        match control.spec.kind {
            ControlKind::Menu | ControlKind::ContextMenu => control.part(CONTENT),
            ControlKind::MenuBar => Some(control.root),
            _ => None,
        }
    }

    pub(super) fn menu_items(&self, tree: &UiTree, id: ControlId) -> SmallVec<[NodeId; 12]> {
        let mut items = SmallVec::new();
        let Some(scope) = self.menu_item_scope(id) else {
            return items;
        };
        visit_subtree(tree, scope, |node| {
            if tree.layers().is_layer_root(node) {
                return false;
            }
            if let Some(child) = self.control(node) {
                match self.controls[child].spec.kind {
                    ControlKind::MenuItem
                    | ControlKind::MenuItemCheckbox
                    | ControlKind::MenuItemRadio => items.push(node),
                    ControlKind::Menu | ControlKind::ContextMenu => {
                        if let Some(trigger) = self.menu_trigger(child) {
                            items.push(trigger);
                        }
                    }
                    _ => {}
                }
                return false;
            }
            if self
                .part_owner(node)
                .is_some_and(|owner| owner.control == id && matches!(owner.part, ITEM | ENTRY))
            {
                items.push(node);
                return false;
            }
            true
        });
        items
    }

    pub(super) fn menu_contains_item(&self, tree: &UiTree, id: ControlId, target: NodeId) -> bool {
        let Some(scope) = self.menu_item_scope(id) else {
            return false;
        };
        find_in_subtree(tree, scope, |node| {
            if tree.layers().is_layer_root(node) {
                return SubtreeVisit::SkipChildren;
            }
            if let Some(child) = self.control(node) {
                let matched = match self.controls[child].spec.kind {
                    ControlKind::MenuItem
                    | ControlKind::MenuItemCheckbox
                    | ControlKind::MenuItemRadio => node == target,
                    ControlKind::Menu | ControlKind::ContextMenu => {
                        self.menu_trigger(child) == Some(target)
                    }
                    _ => false,
                };
                return if matched {
                    SubtreeVisit::Found(())
                } else {
                    SubtreeVisit::SkipChildren
                };
            }
            if self
                .part_owner(node)
                .is_some_and(|owner| owner.control == id && matches!(owner.part, ITEM | ENTRY))
            {
                return if node == target {
                    SubtreeVisit::Found(())
                } else {
                    SubtreeVisit::SkipChildren
                };
            }
            SubtreeVisit::Descend
        })
        .is_some()
    }

    pub(in crate::runtime) fn sync_menus(&mut self, tree: &mut UiTree, id: ControlId) {
        self.sync_menu(tree, id);
        if self.controls[id].spec.kind == ControlKind::RadialMenu {
            self.sync_radial_selection(tree, id);
        }
    }

    pub(in crate::runtime) fn sync_open_menus(
        &mut self,
        tree: &mut UiTree,
        published_mount: Option<InstanceId>,
    ) {
        let mut menus = std::mem::take(&mut self.menus.open_menu_scratch);
        menus.clear();
        menus.extend(self.index.anchored_overlays.iter().filter_map(|&id| {
            if published_mount.is_some_and(|instance| !self.control_owned_by(id, instance)) {
                return None;
            }
            let panel = self.open_menu_content(tree, id)?;
            let surface = tree.layer_surface(panel)?;
            let layer = tree
                .surface_layers(surface)
                .find(|layer| layer.root == panel)?;
            Some((id, surface, layer))
        }));
        for &(id, surface, layer) in &menus {
            let control = &self.controls[id];
            let direction = invoker_direction(tree, control.root, layer.anchor);
            if matches!(&control.behavior, Behavior::Menus(menu)
                if menu.direction != direction)
                || tree.authored_layout_direction(layer.root) != Some(direction)
            {
                self.project(tree, id);
            } else if published_mount.is_none() && layer.parent_layer.is_some() {
                self.sync_submenu_hover(tree, id, surface, layer.root);
            }
        }
        menus.clear();
        self.menus.open_menu_scratch = menus;
    }

    fn sync_menu(&mut self, tree: &mut UiTree, id: ControlId) {
        if self.controls[id].spec.kind == ControlKind::MenuItemRadio {
            self.retire_stale_menu_radio_group(tree, id);
        }
        let control = &self.controls[id];
        if !matches!(control.behavior, Behavior::Menus(_)) {
            return;
        }
        let root = control.root;
        let content = control.part(CONTENT);
        let trigger_wrapper = self.owned_menu_trigger_part(tree, id).map(|(_, node)| node);
        let next_wrapper = trigger_wrapper.and_then(|node| tree.occupant_id(node));
        let next_trigger = self.resolve_menu_trigger(tree, id);
        let trigger = next_trigger.map(|target| target.node());
        let wrapped = trigger.filter(|&node| trigger_wrapper != Some(node));
        let owner = self.enclosing_menu(tree, root);
        if self.index.anchored_overlays.contains(&id) && self.detached_menu(tree, id) {
            let close = if let Behavior::Menus(menu) = &mut self.controls[id].behavior {
                menu.detached = true;
                menu.closing = false;
                menu.open.retire();
                menu.completion.take().map(|(_, close)| close)
            } else {
                None
            };
            self.cancel(tree, id, true);
            let control = &self.controls[id];
            if control.self_backed() {
                self.publish_value(
                    id,
                    UiValue::Bool(false),
                    control.revision(),
                    ChangeSource::Programmatic,
                );
            }
            if let Some(close) = close {
                self.abort_menu_close(tree, close);
            }
        }
        self.validate_menu_readback(tree, id);
        let control = &self.controls[id];
        let Behavior::Menus(menu) = &control.behavior else {
            return;
        };
        let accepted_open = control.accepted == UiValue::Bool(true);
        let sibling_busy = owner
            .and_then(|owner| self.active_menu_child(tree, owner))
            .is_some_and(|active| active != id);
        let should_open = !menu.detached && !sibling_busy && (menu.closing || accepted_open);
        let previous_parent = menu.parent;
        let previous_trigger = menu.trigger;
        let previous_wrapper = menu.trigger_wrapper;
        let trigger_changed = menu.kind == ControlKind::Menu
            && menu.open.presented
            && previous_trigger != next_trigger;
        let retiring = menu.popup()
            && (menu.open.requested_open && !should_open
                || menu.layer.is_some() && menu.layer != content
                || trigger_changed);
        let accepted_close =
            !should_open && control.accepted == UiValue::Bool(false) && menu.layer == content;
        let delegated_close = if retiring || !should_open {
            self.take_delegated_menu_close(tree, id, accepted_close)
        } else {
            None
        };
        if previous_parent != owner {
            self.unlink_menu_child(previous_parent, id);
            if let Some(owner) = owner
                && let Behavior::Menus(parent) = &mut self.controls[owner].behavior
            {
                parent.children.push(id);
            }
            if let Behavior::Menus(menu) = &mut self.controls[id].behavior {
                menu.trigger_binding_version = menu.trigger_binding_version.wrapping_add(1);
            }
            if let Some(previous) = previous_trigger {
                self.cancel_menu_trigger_credentials(tree, id, previous.node());
            }
        }
        if retiring {
            self.reset_menu_descendants(tree, id, accepted_close);
        }
        if previous_wrapper != next_wrapper {
            if let Behavior::Menus(menu) = &mut self.controls[id].behavior {
                menu.trigger_binding_version = menu.trigger_binding_version.wrapping_add(1);
            }
            if let Some(previous) = previous_wrapper {
                self.cancel_menu_trigger_credentials(tree, id, previous.node());
                if Some(previous) != next_trigger && Some(previous) != previous_trigger {
                    self.revoke_retired_menu_node(tree, previous);
                }
            }
        }
        if previous_trigger != next_trigger {
            if let Behavior::Menus(menu) = &mut self.controls[id].behavior {
                menu.trigger_binding_version = menu.trigger_binding_version.wrapping_add(1);
            }
            if let Some(previous) = previous_trigger {
                self.clear_wrapped_menu_trigger(tree, id, previous);
                if Some(previous) != next_wrapper && previous_wrapper == Some(previous) {
                    self.revoke_retired_menu_node(tree, previous);
                }
            }
            if let Some(node) = wrapped {
                self.menus.wrapped_menu_triggers.insert(node, id);
            }
        }
        let control = &self.controls[id];
        let Behavior::Menus(menu) = &control.behavior else {
            return;
        };
        let opening = menu.opening.as_ref();
        let parent = owner.and_then(|owner| self.controls[owner].part(CONTENT));
        let from_bar =
            owner.is_some_and(|owner| self.controls[owner].spec.kind == ControlKind::MenuBar);
        let surface = opening.map_or_else(|| tree.interaction_root(root), |entry| entry.surface);
        let authored_anchor = menu
            .context_anchor
            .flatten()
            .filter(|&anchor| tree.kind(anchor).is_some());
        let resolved_trigger_anchor = trigger_wrapper.map(|wrapper| {
            self.resolve_menu_layout_anchor(tree, wrapper, trigger, menu.retained_anchor)
        });
        let next_retained_anchor = resolved_trigger_anchor
            .filter(|&node| trigger_wrapper != Some(node))
            .and_then(|node| tree.occupant_id(node));
        let anchor = if menu.kind == ControlKind::Menu {
            resolved_trigger_anchor.or(trigger)
        } else {
            authored_anchor
                .or_else(|| {
                    opening.map(|entry| {
                        if is_display_contents(tree, entry.target) {
                            self.resolve_menu_layout_anchor(
                                tree,
                                entry.target,
                                trigger,
                                menu.retained_anchor,
                            )
                        } else {
                            entry.target
                        }
                    })
                })
                .or(resolved_trigger_anchor)
                .or(trigger)
        };
        let context = opening
            .and_then(|entry| entry.context.clone())
            .or_else(|| {
                (menu.kind == ControlKind::ContextMenu)
                    .then_some(trigger.or(Some(root)))
                    .flatten()
                    .and_then(|trigger| tree.context_menu_command_context(surface, trigger))
            })
            .or_else(|| {
                content
                    .filter(|&content| self.floating.opening(tree, content).is_some())
                    .and_then(|content| self.floating.command_context(content))
            });
        let anchor_source = menu
            .context_anchor_source
            .or_else(|| opening.and_then(|entry| entry.anchor_source))
            .or_else(|| {
                (menu.kind == ControlKind::ContextMenu)
                    .then_some(trigger.or(Some(root)))
                    .flatten()
                    .and_then(|trigger| tree.context_menu_point(surface, trigger))
                    .map(AnchorSource::Point)
            })
            .or_else(|| {
                content
                    .filter(|&content| self.floating.opening(tree, content).is_some())
                    .and_then(|content| self.floating.anchor_source(content))
            });
        let opening_seat = opening.map_or_else(
            || {
                self.floating
                    .seat_for_request(tree, content.unwrap_or(root), SeatId::PRIMARY)
            },
            |entry| entry.seat,
        );
        let seat = opening_seat.seat();
        let focus = opening.map_or(MenuInitialFocus::FirstEnabled, |entry| entry.focus);
        let has_node_dismiss = |node: NodeId, handler: Option<u64>| {
            tree.authored_handler(node, &EventKind::Dismiss)
                .map_or_else(
                    || tree.has_node_event(node, &EventKind::Dismiss),
                    |authored| handler == Some(authored),
                )
        };
        let has_dismiss = content.is_some_and(|node| has_node_dismiss(node, menu.dismiss_handler))
            || has_node_dismiss(root, menu.root_dismiss_handler);
        let dismissible = !control.secret && (control.writable() || has_dismiss);
        let arrow = control.part(ARROW);
        let occlude = parent.map_or(dismissible, |parent| {
            tree.surface_layers(surface)
                .any(|layer| layer.root == parent && layer.occlude)
        });
        let direction = invoker_direction(tree, root, anchor);
        let side = if parent.is_none() {
            PlacementSide::Below
        } else if direction == LayoutDirection::Rtl {
            PlacementSide::Left
        } else {
            PlacementSide::Right
        };
        if should_open
            && let Some(content) = content
            && let Ok(mut node) = tree.node_mut(content)
        {
            let _ = node.edit_style(|style| style.direction = direction);
        }
        let held: SmallVec<[_; 1]> = self
            .menus
            .menu_bar_presses
            .iter()
            .filter_map(|(&(root, contact), press)| {
                (press.bar == owner.filter(|_| from_bar)
                    && press.menu == id
                    && press.panel.is_none()
                    && root == surface
                    && press.holds_capture(tree, &self.controls))
                .then_some(contact)
            })
            .collect();
        let root = self.controls[id].root;
        let Behavior::Menus(menu) = &mut self.controls[id].behavior else {
            return;
        };
        menu.parent = owner;
        menu.trigger = next_trigger;
        menu.trigger_wrapper = next_wrapper;
        menu.retained_anchor = next_retained_anchor;
        if !accepted_open {
            menu.detached = false;
        } else if sibling_busy {
            // An external open value cannot preempt a sibling's pending receipt or presentation.
            menu.detached = true;
        }
        if menu.popup() {
            menu.composite_trigger = owner.is_some();
            menu.focus_order.clear();
            if from_bar {
                menu.focus_order.extend(trigger);
            }
        } else if menu.checkable() || menu.kind == ControlKind::MenuItem {
            menu.focus_order.clear();
            if from_bar {
                menu.focus_order.push(root);
            }
        }
        if menu.layer != content || trigger_changed {
            if let Some(old) = menu.layer.take() {
                self.floating.unregister(tree, old);
            }
            menu.open.retire();
            menu.layer = content;
            menu.typeahead.clear();
            menu.hover = None;
            menu.hover_leave = None;
            menu.branch_hovers.clear();
            if let Some(hold) = menu.context_hold.take() {
                hold.cancel(tree);
            }
            self.timed.remove(&id);
        }
        let mut apply_focus = false;
        if let Some(content) = content {
            let was_open = tree.layer_surface(content).is_some()
                && !tree.pseudo_state(content).contains(P::EXITING);
            if !should_open {
                if was_open {
                    let _ = self.floating.retire(tree, content);
                }
                if !tree.layers().is_layer_root(content) {
                    self.floating.park(tree, content);
                }
                menu.open.set_requested_open(false);
                menu.open.retire();
                if menu.pending_open.is_none() {
                    menu.opening = None;
                }
                menu.typeahead.clear();
                menu.hover = None;
                menu.hover_leave = None;
                menu.branch_hovers.clear();
                if menu.context_hold.is_none() || was_open {
                    if let Some(hold) = menu.context_hold.take() {
                        hold.cancel(tree);
                    }
                    self.timed.remove(&id);
                }
            } else {
                menu.open.set_requested_open(true);
                let available = (menu.context_anchor.is_none() || authored_anchor.is_some())
                    && if let Some(parent) = parent {
                        tree.layer_surface(parent) == Some(surface)
                            && tree.layer_open_generation(parent).is_some()
                            && trigger.is_some_and(|trigger| {
                                ControlAdmission::Routed(surface, seat).allows(
                                    tree,
                                    trigger,
                                    Interaction::Activate,
                                )
                            })
                    } else {
                        anchor.is_none_or(|anchor| {
                            ControlAdmission::Routed(surface, seat).allows(
                                tree,
                                anchor,
                                Interaction::Restore,
                            )
                        })
                    };
                if available || was_open {
                    let current = self
                        .floating
                        .opening(tree, content)
                        .and_then(|opening| tree.presentation_layer(opening));
                    let layer = current
                        .unwrap_or_else(|| overlay::layer(content, LayerKind::Menu))
                        .with(|layer| {
                            layer.anchor = anchor;
                            layer.parent_layer = parent;
                            layer.occlude = occlude;
                            layer.toggle_opener = menu.kind == ControlKind::Menu
                                && trigger.is_some()
                                && trigger == layer.anchor;
                            layer.prefer_anchor_focus_on_close = parent.is_some();
                            crate::overlay::apply_managed_layer_policy(
                                layer,
                                crate::overlay::OverlayDismissMode::SwallowOutsidePress,
                            );
                            // Root menu-bar dropdowns need the same anchor-to-panel bridge as
                            // nested submenus. There is no parent layer for these roots.
                            layer.safe_corridor =
                                menu.safe_corridor.unwrap_or(parent.is_some() || from_bar);
                            layer.hide_when_detached = anchor.is_some();
                            layer.dismiss_on_escape = occlude;
                            layer.dismiss_on_backdrop = occlude;
                            layer.dismiss_on_blur = occlude;
                            layer.placement_size = if parent.is_some() {
                                PlacementSize::FIT_AVAILABLE_CROSS
                            } else {
                                PlacementSize::FIT_AVAILABLE_MAIN
                            };
                            layer.placement =
                                (anchor.is_some() || anchor_source.is_some()).then(|| {
                                    let mut placement = layer.placement.unwrap_or(
                                        Placement::default()
                                            .with(|placement| placement.side = side),
                                    );
                                    if menu.direction != direction {
                                        placement.side = side;
                                    }
                                    placement = menu
                                        .anchor_props
                                        .resolve(placement, direction == LayoutDirection::Rtl);
                                    // Submenu triggers sit inside the parent panel's inset.
                                    let arrow_gap = if parent.is_some() { 12.0 } else { 8.0 };
                                    if arrow.is_some()
                                        && placement.gap < arrow_gap
                                        && menu.anchor_props.gap() != Some(0.0)
                                    {
                                        placement.gap = arrow_gap;
                                    } else if arrow.is_none()
                                        && layer.arrow.is_some()
                                        && placement.gap == arrow_gap
                                    {
                                        placement.gap = menu.anchor_props.gap().unwrap_or(0.0);
                                    }
                                    placement
                                });
                            layer.arrow = arrow;
                            layer.dismiss_on_focus_outside = occlude;
                        });
                    let mut request = FloatingRequest::new(surface, opening_seat, layer);
                    request.command = context;
                    request.anchor = anchor_source;
                    let had_presentation = menu.open.presented;
                    let presented = self.floating.present(tree, request).is_ok();
                    menu.open.set_presented(presented);
                    apply_focus = presented && (!was_open || !had_presentation) && occlude;
                } else {
                    menu.open.retire();
                }
            }
        }
        let presented = menu.open.presented;
        menu.direction = direction;
        if apply_focus {
            let items = self.menu_items(tree, id);
            focus.apply(tree, surface, seat, &items);
        }
        if presented
            && parent.is_some()
            && let Some(content) = content
        {
            self.sync_submenu_hover(tree, id, surface, content);
        }
        if presented
            && let Some(owner) = owner
            && let Behavior::Menus(parent) = &mut self.controls[owner].behavior
        {
            parent.active_child = Some(id);
        }
        if content.is_some_and(|content| self.floating.is_suspended(tree, content))
            || presented
                && (anchor.is_some()
                    || content.is_some_and(|content| tree.controlled_portal(content).is_some()))
        {
            self.index.anchored_overlays.insert(id);
        } else {
            self.index.anchored_overlays.remove(&id);
        }
        if self.controls[id].spec.kind == ControlKind::MenuBar {
            self.sync_menu_bar_focus(tree, id);
        }
        if from_bar
            && (previous_trigger != next_trigger || previous_parent != owner)
            && let Some(bar) = owner
        {
            self.sync_menu_bar_focus(tree, bar);
        }
        if let Some(content) = content
            && (from_bar || owner.is_none())
        {
            self.capture_menu_panel(tree, owner, id, content, surface, &held);
        }
        if let Some(close) = delegated_close {
            self.menus.delegated_menu_closes.push(MenuSwitch(close));
        }
        if self.projector.is_some() {
            let kind = self.controls[id].spec.kind;
            let is_bar = kind == ControlKind::MenuBar;
            let is_radial = kind == ControlKind::RadialMenu;
            if is_bar {
                for node in self.menu_items(tree, id) {
                    if self.menu_trigger_owner(tree, node).is_some() {
                        activation(tree, node, FocusMode::All, BAR_KEYS | Typeahead::KEYS);
                    } else if let Some(nested) = self.control(node)
                        && matches!(
                            self.controls[nested].spec.kind,
                            ControlKind::MenuItem
                                | ControlKind::MenuItemCheckbox
                                | ControlKind::MenuItemRadio
                        )
                    {
                        activation(tree, node, FocusMode::All, MENU_KEYS);
                    }
                }
            }
            let mut next_projected = std::mem::take(&mut self.menus.projected_scratch);
            if let Some(projector) = &self.projector {
                let control = &self.controls[id];
                let Behavior::Menus(menu) = &control.behavior else {
                    return;
                };
                for part in &control.parts {
                    let node = part.node;
                    if !matches!(part.owner.part, ITEM | ENTRY) {
                        continue;
                    }
                    let owned = if is_radial {
                        self.owns_radial_item_part(tree, id, node)
                    } else {
                        self.owns_menu_item_part(tree, id, node)
                    };
                    if !owned {
                        continue;
                    }
                    if let Some(occupant) = tree.occupant_id(node) {
                        next_projected.push(occupant);
                    }
                    let selected = is_radial
                        && menu.aims.iter().any(|aim| {
                            menu.radial_target(tree, control, aim.surface, aim.seat_stamp.seat)
                                == Some(node)
                        });
                    let mut projection = Projection {
                        state: Some(if selected { "highlighted" } else { "idle" }),
                        ..Default::default()
                    };
                    projection.pseudo.set(P::SELECTED, selected && is_radial);
                    projection.semantics.focus_when_disabled = !is_radial;
                    if !tree.pseudo_state(node).contains(P::DISABLED)
                        && !tree.semantic_flags(node).contains(F::DISABLED)
                    {
                        projection.semantics.actions = A::ACTIVATE;
                    }
                    let focus = if is_radial {
                        FocusMode::None
                    } else if is_bar {
                        FocusMode::All
                    } else {
                        FocusMode::Click
                    };
                    activation(
                        tree,
                        node,
                        focus,
                        if is_bar || from_bar {
                            BAR_KEYS.union(MENU_KEYS)
                        } else {
                            MENU_KEYS
                        },
                    );
                    projector.project(tree, control.spec, node, Some(ITEM), projection);
                }
            }
            if let Behavior::Menus(menu) = &mut self.controls[id].behavior {
                std::mem::swap(&mut menu.projected_items, &mut next_projected);
            }
            for old in next_projected.drain(..) {
                let still_owned = matches!(
                    &self.controls[id].behavior,
                    Behavior::Menus(menu) if menu.projected_items.contains(&old)
                );
                if !still_owned {
                    self.revoke_retired_menu_node(tree, old);
                }
            }
            self.menus.projected_scratch = next_projected;
        }
    }

    fn validate_menu_readback(&mut self, tree: &mut UiTree, id: ControlId) {
        let control = &mut self.controls[id];
        let revision = control.revision;
        let generation = control.generation;
        let closed = control.accepted == UiValue::Bool(false);
        let Behavior::Menus(menu) = &mut control.behavior else {
            return;
        };
        if !closed {
            if menu.guarded_revision != Some(revision) {
                menu.guarded_revision = None;
            }
            return;
        }
        let stale = menu.delegated_dismissal.take().is_some_and(|dismissal| {
            let root = dismissal.opening.root().node();
            let surface = tree.layer_surface(root).unwrap_or_default();
            !dismissal.settle(tree, surface, generation, menu.layer == Some(root))
                && tree.opening_id(root) == Some(dismissal.opening)
        });
        if stale || menu.guarded_revision == Some(revision) {
            self.guard_menu_readback(id);
        }
    }

    pub(super) fn guard_menu_readback(&mut self, id: ControlId) {
        let control = &mut self.controls[id];
        let revision = control.revision;
        if let Behavior::Menus(menu) = &mut control.behavior {
            self.delta.retract_close(
                id,
                revision,
                &mut control.value_state.accepted,
                &mut menu.guarded_revision,
            );
        }
    }

    fn unlink_menu_child(&mut self, parent: Option<ControlId>, id: ControlId) {
        if let Some(parent) = parent.and_then(|parent| self.controls.get_mut(parent))
            && let Behavior::Menus(menu) = &mut parent.behavior
        {
            menu.children.retain(|child| *child != id);
            if menu.active_child == Some(id) {
                menu.active_child = None;
            }
        }
    }

    fn take_delegated_menu_close(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        accepted_close: bool,
    ) -> Option<MenuClose> {
        let control = &mut self.controls[id];
        let content = control.part(CONTENT);
        let Behavior::Menus(menu) = &mut control.behavior else {
            return None;
        };
        let close = menu.delegated_close.take()?;
        let (step, intent) = *close.delegated.last()?;
        if accepted_close
            && menu.open.presented
            && menu.layer == content
            && content == Some(step.root)
            && self.floating.opening(tree, step.root) == Some(step.opening)
            && intent.is_current(tree, control.generation)
        {
            if close.reason == ChangeReason::Escape {
                tree.prefer_layer_invoker_focus_on_close(step.root);
            }
            Some(*close)
        } else {
            None
        }
    }

    fn reset_menu_descendants(
        &mut self,
        tree: &mut UiTree,
        parent: ControlId,
        accepted_close: bool,
    ) {
        let Behavior::Menus(menu) = &self.controls[parent].behavior else {
            return;
        };
        let mut pending: SmallVec<[ControlId; 8]> = menu.children.iter().copied().collect();
        let mut descendants = SmallVec::<[ControlId; 8]>::new();
        while let Some(id) = pending.pop() {
            let Some(control) = self.controls.get(id) else {
                continue;
            };
            let Behavior::Menus(menu) = &control.behavior else {
                continue;
            };
            if !menu.popup() {
                continue;
            }
            pending.extend(menu.children.iter().copied());
            descendants.push(id);
        }
        for id in descendants.into_iter().rev() {
            if let Some(close) = self.take_delegated_menu_close(tree, id, accepted_close) {
                self.menus.delegated_menu_closes.push(MenuSwitch(close));
            }
            if let Behavior::Menus(menu) = &mut self.controls[id].behavior {
                menu.closing = false;
                menu.pending_open.clear();
                menu.opening = None;
                menu.hover = None;
                menu.hover_leave = None;
                menu.branch_hovers.clear();
                // The child may already have reconciled this close.
                menu.open.set_requested_open(false);
            }
            self.timed.remove(&id);
            self.index.anchored_overlays.remove(&id);
            self.cancel(tree, id, true);
            let revision = self.controls[id].revision();
            self.publish_value(
                id,
                UiValue::Bool(false),
                revision,
                ChangeSource::Programmatic,
            );
            self.project_synced_control(tree, id);
        }
    }

    pub(in crate::runtime) fn retire_menus(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        mode: LifecycleRetire,
    ) {
        self.index.anchored_overlays.remove(&id);
        let control = &self.controls[id];
        let Behavior::Menus(menu) = &control.behavior else {
            return;
        };
        let parent = menu.parent;
        let trigger = menu.trigger;
        let trigger_wrapper = menu.trigger_wrapper;
        let projected_items = menu.projected_items.clone();
        let reset = mode == LifecycleRetire::SessionReset;
        // An exit can outlive its invoking menu's interactive session. Keep tracking
        // its content so a later replacement or unmount can still terminate it.
        let retained_exit = menu.layer.filter(|&layer| {
            reset
                && control.part(CONTENT) == Some(layer)
                && tree.layers().contains(layer)
                && tree.pseudo_state(layer).contains(P::EXITING)
        });
        if menu.popup() {
            self.reset_menu_descendants(tree, id, false);
        }
        if let Some(trigger) = trigger {
            self.clear_wrapped_menu_trigger(tree, id, trigger);
        }
        if let Some(wrapper) = trigger_wrapper {
            self.cancel_menu_trigger_credentials(tree, id, wrapper.node());
        }
        for item in projected_items {
            self.revoke_retired_menu_node(tree, item);
        }
        self.unlink_menu_child(parent, id);
        let root = self.controls[id].root;
        let Behavior::Menus(menu) = &mut self.controls[id].behavior else {
            return;
        };
        menu.projected_items.clear();
        menu.trigger_wrapper = None;
        if let Some(layer) = menu.layer.filter(|&layer| Some(layer) != retained_exit) {
            self.floating.unregister(tree, layer);
        }
        if let Some(session) = menu.pointer.take() {
            session.release(tree, root);
        }
        if let Some(hold) = menu.context_hold.take() {
            hold.cancel(tree);
        }
        menu.typeahead.clear();
        let radio = self.menus.retire_control(tree, id, &mut self.controls);
        self.finish_radio_retirement(tree, radio);
        if reset && let Behavior::Menus(menu) = &mut self.controls[id].behavior {
            let mut next = Menus::new(menu.kind);
            next.layer = retained_exit;
            next.children = std::mem::take(&mut menu.children);
            // Preserve subscriptions and cached keys, but publish the retired selection as null.
            next.owner_seat = menu.owner_seat;
            next.radial_outputs = menu.radial_outputs.take();
            **menu = next;
            if let Some(outputs) = &mut menu.radial_outputs {
                outputs.selected = None;
                outputs.pending = true;
                self.queue_value_output(id);
            }
        }
    }

    fn take_menu_open_delta(&mut self, id: ControlId) -> Option<PortDelta> {
        let index = self.delta.ports.iter().rposition(|delta| {
            matches!(delta,
            PortDelta::ValueChanged { control, current: UiValue::Bool(true), .. } if *control == id)
        })?;
        Some(self.delta.ports.remove(index))
    }

    pub(in crate::runtime) fn menu_value_accepted(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        key: EditKey,
    ) {
        let id = key.control();
        let pending = match &mut self.controls[id].behavior {
            Behavior::Menus(menu) => menu.pending_open.take_matching(&key),
            _ => None,
        };
        if let Some(pending) = pending {
            let PendingMenuOpenPayload {
                parent,
                owner,
                hover,
            } = pending.payload;
            if !pending.is_live(tree)
                || self.controls[id].spec.kind == ControlKind::Menu
                    && self.menu_trigger(id) != Some(pending.target.node())
                || !self.menu_trigger_enabled(tree, id, pending.target.node())
                || owner.is_some_and(|(owner, identity)| {
                    let Some(group) = self.controls.get(owner) else { return true; };
                    tree.semantics_id(group.root) != identity
                        || self.enclosing_menu(tree, self.controls[id].root) != Some(owner)
                        || !matches!(&group.behavior, Behavior::Menus(menu) if menu.active_child == Some(id))
                })
                || parent.is_some_and(|parent| !self.valid_menu_parent(tree, pending.surface.node(), parent))
                || hover.is_some_and(|hover| {
                    !self.valid_menu_hover(tree, hover)
                        || hover.parent.is_some_and(|parent| {
                            self.submenu_hover_target(tree, hover.surface, parent.id, hover.target) != Some(id)
                        })
                })
            {
                if self.controls[id].accepted == UiValue::Bool(true) {
                    self.take_menu_open_delta(id);
                    self.controls[id].accepted = UiValue::Bool(false);
                }
                self.cancel(tree, id, true);
                if let Behavior::Menus(menu) = &mut self.controls[id].behavior {
                    menu.opening = None;
                }
            } else if let Behavior::Menus(menu) = &mut self.controls[id].behavior {
                menu.detached = false;
            }
        }
        self.sync_menu_radio(tree, store, id, true);
        let checked = self.controls[id].accepted.as_bool();
        let selection = match &mut self.controls[id].behavior {
            Behavior::Menus(menu) => menu
                .selected_close
                .take_if(|(pending, _, _)| *pending == key)
                .and_then(|(_, expected, selection)| {
                    (checked == Some(expected)).then_some(selection)
                }),
            _ => None,
        };
        self.close_menu_selection(tree, store, selection);
    }

    pub(super) fn write_menu(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        mut intent: MenuIntent,
    ) -> Option<EditKey> {
        let control = self.controls.get(id)?;
        let owner = intent
            .open
            .then(|| self.enclosing_menu(tree, control.root))
            .flatten();
        let parent = owner.and_then(|_| self.menu_parent_generation(tree, id));
        if intent.open
            && owner.is_some_and(|owner| {
                self.controls[owner].spec.kind != ControlKind::MenuBar && parent.is_none()
            })
        {
            return None;
        }
        if intent
            .hover
            .is_some_and(|hover| !self.valid_menu_hover(tree, hover))
        {
            return None;
        }
        let reason = intent.completion.as_ref().map_or_else(
            || {
                if self.menu_trigger(id) == Some(intent.target) {
                    ChangeReason::TriggerToggle
                } else {
                    ChangeReason::Programmatic
                }
            },
            |close| close.reason,
        );
        let Some(proposal) = control
            .propose_open(store, None, intent.open, reason)
            .filter(|_| !intent.open || self.menu_trigger_enabled(tree, id, intent.target))
        else {
            if let Some(close) = intent.completion.take() {
                self.abort_menu_close(tree, close);
            }
            return None;
        };
        let submitted = self.commit_atomic_edit_with(
            tree,
            store,
            id,
            crate::EditOrigin {
                target: intent.target,
                surface: intent.surface,
                seat: intent.seat,
                source: intent.source,
            },
            proposal,
            |runtime, tree, key, _| {
                let owner = owner.map(|owner| {
                    let group = &mut runtime.controls[owner];
                    if let Behavior::Menus(menu) = &mut group.behavior {
                        menu.active_child = Some(id);
                    }
                    (owner, tree.semantics_id(group.root))
                });
                let Behavior::Menus(menu) = &mut runtime.controls[id].behavior else {
                    return;
                };
                if intent.open {
                    menu.pending_open.set(PendingIntent::new(
                        tree,
                        key,
                        intent.surface,
                        intent.target,
                        intent.seat,
                        PendingMenuOpenPayload {
                            parent,
                            owner,
                            hover: intent.hover,
                        },
                    ));
                    menu.opening = Some(MenuOpening {
                        surface: intent.surface,
                        seat: tree.capture_presentation_seat(intent.seat),
                        target: intent.target,
                        anchor_source: intent.point.map(AnchorSource::Point),
                        context: tree
                            .capture_command_context(
                                intent.surface,
                                intent.seat,
                                Some(intent.target),
                            )
                            .map(Arc::new),
                        focus: intent.focus,
                        instant: intent.instant,
                        hovered: intent.hover.is_some(),
                    });
                }
                menu.completion = intent.completion.take().map(|completion| (key, completion));
            },
        );
        if submitted.is_none()
            && let Some(close) = intent.completion.take()
        {
            self.abort_menu_close(tree, close);
        }
        submitted
    }

    pub(super) fn open_menu(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        intent: MenuIntent,
    ) -> Option<EditKey> {
        if !self.controls[id].can_write(store)
            || !self.menu_trigger_enabled(tree, id, intent.target)
        {
            return None;
        }
        if let Some(parent) = self.enclosing_menu(tree, self.controls[id].root)
            && let Some(previous) = self
                .active_menu_child(tree, parent)
                .filter(|&previous| previous != id)
        {
            let is_bar = self.controls[parent].spec.kind == ControlKind::MenuBar;
            if self.open_menu_content(tree, previous).is_none() {
                self.cancel(tree, previous, true);
                self.project(tree, previous);
            } else {
                let scope = if is_bar {
                    MenuSwitchScope::Bar(parent)
                } else {
                    MenuSwitchScope::Branch(self.menu_parent_generation(tree, id)?)
                };
                return self
                    .close_for_menu_switch(
                        tree,
                        store,
                        previous,
                        MenuTarget {
                            scope,
                            trigger: intent.target,
                            trigger_identity: tree.semantics_id(intent.target),
                            surface: intent.surface,
                            seat: intent.seat,
                            source: intent.source,
                            hover: intent.hover,
                            focus: intent.focus,
                            point: intent.point,
                        },
                        intent.hover.map(|hover| hover.contact),
                    )
                    .edit();
            }
        }
        self.write_menu(tree, store, id, intent)
    }

    pub(super) fn active_menu_child(&self, tree: &UiTree, owner: ControlId) -> Option<ControlId> {
        let Behavior::Menus(parent) = &self.controls.get(owner)?.behavior else {
            return None;
        };
        let id = parent.active_child?;
        let child = self.controls.get(id)?;
        (self.enclosing_menu(tree, child.root) == Some(owner)
            && (self.open_menu_content(tree, id).is_some()
                || matches!(&child.behavior, Behavior::Menus(menu) if menu.pending_open.is_some())))
        .then_some(id)
    }

    pub(super) fn menu_trigger_enabled(
        &self,
        tree: &UiTree,
        id: ControlId,
        target: NodeId,
    ) -> bool {
        let control = &self.controls[id];
        !self.menu_trigger_loading(target)
            && [
                Some(control.root),
                self.owned_menu_trigger_part(tree, id).map(|(_, node)| node),
                Some(target),
            ]
            .into_iter()
            .flatten()
            .all(|node| {
                tree.kind(node).is_some() && !tree.semantic_flags(node).contains(F::DISABLED)
            })
    }

    pub(super) fn menu_trigger_loading(&self, target: NodeId) -> bool {
        self.control(target)
            .or_else(|| self.part_owner(target).map(|owner| owner.control))
            .is_some_and(|id| {
                matches!(&self.controls[id].behavior, Behavior::Choices(choices) if choices.is_loading())
            })
    }

    pub(super) fn open_child_menu(
        &self,
        tree: &UiTree,
        surface: NodeId,
        parent: ControlId,
    ) -> Option<ControlId> {
        let parent = self.open_menu_content(tree, parent)?;
        tree.surface_layers(surface)
            .rfind(|layer| {
                layer.kind == LayerKind::Menu
                    && layer.parent_layer == Some(parent)
                    && tree.eligibility(layer.root).is_focus_eligible()
            })
            .and_then(|layer| self.part_owner(layer.root).map(|owner| owner.control))
    }

    pub(super) fn menu_parent_generation(&self, tree: &UiTree, id: ControlId) -> Option<MenuLayer> {
        self.menu_layer(
            tree,
            self.enclosing_menu(tree, self.controls.get(id)?.root)?,
        )
    }

    pub(super) fn menu_layer(&self, tree: &UiTree, id: ControlId) -> Option<MenuLayer> {
        let root = self.open_menu_content(tree, id)?;
        Some(MenuLayer {
            id,
            root,
            opening: self.floating.opening(tree, root)?,
            writer_generation: self.controls[id].generation,
            parent: None,
        })
    }

    pub(super) fn valid_menu_parent(
        &self,
        tree: &UiTree,
        surface: NodeId,
        parent: MenuLayer,
    ) -> bool {
        self.open_menu_content(tree, parent.id) == Some(parent.root)
            && tree.layer_surface(parent.root) == Some(surface)
            && self.floating.opening(tree, parent.root) == Some(parent.opening)
            && matches!(&self.controls[parent.id].behavior, Behavior::Menus(menu) if !menu.closing)
    }

    pub(super) fn open_menu_content(&self, tree: &UiTree, id: ControlId) -> Option<NodeId> {
        let control = self.controls.get(id)?;
        matches!(control.behavior, Behavior::Menus(_)).then_some(())?;
        let layer = control.part(CONTENT)?;
        (tree.layers().contains(layer) && tree.eligibility(layer).is_focus_eligible())
            .then_some(layer)
    }

    pub(in crate::runtime) fn detached_menu(&self, tree: &UiTree, id: ControlId) -> bool {
        let Behavior::Menus(menu) = &self.controls[id].behavior else {
            return false;
        };
        menu.open.presented
            && menu.layer.is_some_and(|layer| {
                !tree.layers().contains(layer) && !self.floating.is_suspended(tree, layer)
            })
    }

    pub(in crate::runtime) fn menu_presence_changed(&self, tree: &UiTree, id: ControlId) -> bool {
        let Behavior::Menus(menu) = &self.controls[id].behavior else {
            return false;
        };
        menu.open.requested_open
            && menu.layer.is_some_and(|layer| {
                menu.open.presented != self.floating.opening(tree, layer).is_some()
            })
    }

    /// Detaches and parks a menu control's in-tree layer so a host popup or window
    /// overlay portal can present it without emitting a `Commit(Bool(false))` write.
    ///
    /// Returns `true` when `target` resolved to a popup menu control whose in-tree
    /// layer presentation was handed off.
    pub fn handoff_menu_presentation(&mut self, tree: &mut UiTree, target: NodeId) -> bool {
        let Some(id) = self
            .control(target)
            .or_else(|| self.part_owner(target).map(|owner| owner.control))
        else {
            return false;
        };
        let Some(control) = self.controls.get(id) else {
            return false;
        };
        let Behavior::Menus(menu) = &control.behavior else {
            return false;
        };
        if !menu.popup() {
            return false;
        }
        let content = control.part(CONTENT).or(menu.layer);
        let parent = menu.parent;
        let mut closed_layer = false;
        if let Some(layer) = content {
            closed_layer |= self.floating.close(tree, layer);
            if tree.layers().contains(layer) {
                closed_layer |= tree.close_layer(layer);
            }
            if !tree.layers().is_layer_root(layer) {
                self.floating.park(tree, layer);
            }
        }
        let close = if let Behavior::Menus(menu) = &mut self.controls[id].behavior {
            menu.detached = true;
            menu.closing = false;
            menu.pending_open.clear();
            menu.opening = None;
            menu.hover = None;
            menu.hover_leave = None;
            menu.branch_hovers.clear();
            menu.open.set_requested_open(false);
            menu.open.retire();
            if let Some(hold) = menu.context_hold.take() {
                hold.cancel(tree);
            }
            menu.completion.take().map(|(_, close)| close)
        } else {
            None
        };
        if let Some(owner) = parent
            && let Some(group) = self.controls.get_mut(owner)
            && let Behavior::Menus(menu) = &mut group.behavior
            && menu.active_child == Some(id)
        {
            menu.active_child = None;
        }
        self.menus.menu_bar_presses.retain(|_, press| {
            if press.menu != id && press.panel.is_none_or(|(owner, _)| owner != id) {
                return true;
            }
            press.lease.release(tree);
            false
        });
        self.timed.remove(&id);
        self.index.anchored_overlays.remove(&id);
        if let Some(close) = close {
            self.abort_menu_close(tree, close);
        }
        self.project_synced_control(tree, id);
        closed_layer || content.is_some()
    }
}

fn invoker_direction(tree: &UiTree, root: NodeId, anchor: Option<NodeId>) -> LayoutDirection {
    anchor
        .into_iter()
        .chain([root])
        .find(|&node| tree.authored_layout_direction(node).is_some())
        .map_or_else(
            || tree.root_direction(),
            |node| tree.resolved_layout_direction(node),
        )
        .into()
}

pub(super) struct MenuIntent {
    pub(super) surface: NodeId,
    pub(super) target: NodeId,
    pub(super) seat: SeatId,
    pub(super) source: ChangeSource,
    pub(super) point: Option<[f32; 2]>,
    pub(super) open: bool,
    pub(super) completion: Option<MenuClose>,
    pub(super) hover: Option<MenuHover>,
    pub(super) focus: MenuInitialFocus,
    pub(super) instant: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) enum MenuInitialFocus {
    #[default]
    FirstEnabled,
    LastEnabled,
    None,
}

impl MenuInitialFocus {
    pub(super) fn apply(self, tree: &mut UiTree, surface: NodeId, seat: SeatId, items: &[NodeId]) {
        if matches!(self, Self::None) {
            return;
        }
        let last = matches!(self, Self::LastEnabled);
        let ordered = || {
            (0..items.len()).map(|index| items[if last { items.len() - 1 - index } else { index }])
        };
        for include_disabled in [false, true] {
            for item in ordered() {
                if (include_disabled || !tree.semantic_flags(item).contains(F::DISABLED))
                    && tree.set_focus_for_seat(surface, seat, item)
                {
                    return;
                }
            }
        }
    }
}

#[derive(Debug)]
pub(super) struct PendingMenuOpenPayload {
    parent: Option<MenuLayer>,
    owner: Option<(ControlId, u64)>,
    pub(super) hover: Option<MenuHover>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MenuLayer {
    pub(super) id: ControlId,
    pub(super) root: NodeId,
    pub(super) opening: OpeningId,
    pub(super) writer_generation: u32,
    pub(super) parent: Option<(ControlId, OpeningId)>,
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;

    use fret_data::{DataStore, parse_blueprint};

    use super::*;
    use crate::PortDelta;

    #[test]
    fn retiring_a_deep_menu_chain_settles_each_branch_in_postorder() {
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let depth = 30;
                let mut source = String::from(
                    "@fret(1)\ncomponent Leaf(key: String) {\n    menu(key: key) { frame @wire(headless::Menu::Trigger) as export part trigger; col @wire(headless::Menu::Content) as export part content }\n}\n",
                );
                // Group several levels in each component to stay within syntax and expansion limits.
                for first in (0..depth).step_by(10) {
                    if first == 0 {
                        source.push_str("export component Main() {\n");
                    } else {
                        writeln!(source, "component Branch{first}() {{").unwrap();
                    }
                    let end = (first + 10).min(depth);
                    for index in first..end {
                        writeln!(
                            source,
                            "menu(key: \"menu_{index}\") {{ frame @wire(headless::Menu::Trigger) as export part trigger; col @wire(headless::Menu::Content) as export part content"
                        )
                        .unwrap();
                        if index == 0 {
                            source.push_str("Leaf(key: \"first\")\n");
                        }
                    }
                    if end < depth {
                        writeln!(source, "Branch{end}").unwrap();
                    }
                    let first_branch = usize::from(first == 0);
                    source.push_str(&"}\n".repeat(end - first - first_branch));
                    if first == 0 {
                        source.push_str("Leaf(key: \"last\")\n}\n");
                    }
                    source.push_str("}\n");
                }

                let mut tree = UiTree::new();
                let mut store = DataStore::new();
                let mut base = BaseRuntime::default();
                let mount = base
                    .mount(
                        &mut tree,
                        &mut store,
                        parse_blueprint(&source).unwrap(),
                        "Main",
                        Default::default(),
                    )
                    .unwrap();
                let id = |key: &str| {
                    let node = mount
                        .live_nodes()
                        .find(|&node| {
                            mount
                                .active_prop(&store, node, "key")
                                .as_ref()
                                .and_then(UiValue::as_str)
                                == Some(key)
                        })
                        .unwrap();
                    base.control(node).unwrap()
                };
                let parent = id("menu_0");
                let mut expected = vec![id("first")];
                expected.extend((1..depth).rev().map(|index| id(&format!("menu_{index}"))));
                expected.push(id("last"));

                for close in [true, false] {
                    for &id in &expected {
                        base.publish_value(id, UiValue::Bool(true), 0, ChangeSource::Programmatic);
                    }
                    if close {
                        let Behavior::Menus(menu) = &mut base.controls[parent].behavior else {
                            unreachable!()
                        };
                        menu.open.set_requested_open(true);
                    }
                    base.take_delta();
                    if close {
                        base.project(&mut tree, parent);
                    } else {
                        base.retire_menus(&mut tree, parent, LifecycleRetire::Unmount);
                    }
                    let settled: Vec<_> = base
                        .take_delta()
                        .ports
                        .into_iter()
                        .filter_map(|delta| match delta {
                            PortDelta::ValueChanged {
                                control,
                                current: UiValue::Bool(false),
                                ..
                            } => Some(control),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(settled, expected);
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
