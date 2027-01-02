use super::*;

impl BaseRuntime {
    pub(in crate::runtime) fn sync_choices(&mut self, tree: &mut UiTree, id: ControlId) {
        let wrapped_button_target = self.controls.get(id).and_then(|control| {
            let Behavior::Choices(choices) = &control.behavior else {
                return None;
            };
            matches!(choices.kind, ControlKind::Button | ControlKind::HoldButton)
                .then(|| button_trigger(control))
        });
        let wrapped_states = wrapped_button_target.map(|trigger| {
            (
                self.wrapped_disclosure_state(tree, trigger),
                self.wrapped_toggle_item_state(tree, trigger),
                self.wrapped_sortable_handle_state(tree, trigger),
            )
        });
        let control = &mut self.controls[id];
        if let Behavior::Choices(choices) = &mut control.behavior {
            if let Some((wd, wt, ws)) = wrapped_states {
                choices.wrapped_disclosure = wd;
                choices.wrapped_toggle_item = wt;
                choices.wrapped_sortable_handle = ws;
            }
            if matches!(choices.kind, ControlKind::Button | ControlKind::HoldButton) {
                self.active.pending_bindings.insert(id);
            }
            if matches!(
                choices.kind,
                ControlKind::CheckboxGroup | ControlKind::ToggleGroup | ControlKind::RadioGroup
            ) {
                choices.duplicates.clear();
                choices.item_keys.clear();
                let mut keys = FxHashSet::default();
                let root = control.root;
                let parts = &control.parts;
                for binding in parts.iter().filter(|binding| {
                    binding.owner.part == ITEM
                        && !(matches!(
                            choices.kind,
                            ControlKind::RadioGroup | ControlKind::ToggleGroup
                        ) && is_inside_choice_item(tree, root, binding.node, parts))
                }) {
                    if let Some(key) = control.keys.get(&binding.node) {
                        if !keys.insert(key) {
                            choices.duplicates.insert(binding.node);
                        } else if choices.kind == ControlKind::ToggleGroup {
                            choices.item_keys.push(key.clone());
                        }
                    }
                }
            }
            if let Some(checked) = control.value_state.accepted.as_bool() {
                choices.last_switch = checked;
            }
        }
        let control = &self.controls[id];
        if control.self_backed()
            && let Behavior::Choices(choices) = &control.behavior
            && let Some(next) = choices.normalize(tree, control)
        {
            let control = &mut self.controls[id];
            if let Some(previous) =
                self.delta
                    .normalize_value(id, &mut control.accepted, &next, false)
            {
                self.delta.ports.push(PortDelta::ValueChanged {
                    control: id,
                    port: "value",
                    previous,
                    current: next,
                    revision: control.revision(),
                    source: ChangeSource::Programmatic,
                    reason: fret_core::ChangeReason::Programmatic,
                });
            }
        }
        let Some(control) = self.controls.get(id) else {
            return;
        };
        let Behavior::Choices(choices) = &control.behavior else {
            return;
        };
        if choices.loading {
            let trigger = button_trigger(control);
            let presses: SmallVec<[_; 2]> = tree
                .pointer_captures_with_devices()
                .filter(|(_, _, capture)| {
                    capture.button() == PointerButton::Primary
                        && within(tree, capture.target(), trigger)
                })
                .collect();
            for (device, _, capture) in presses {
                let _ =
                    tree.release_pointer_capture_for_device(device, capture.id(), capture.target());
            }
        }
        let mut space_presses = std::mem::take(&mut self.active.space_presses.0);
        space_presses.retain(|press| {
            let keep = press.control != id
                || self
                    .controls
                    .get(id)
                    .is_some_and(|control| press.held(self, tree, control));
            if !keep {
                press.cancel(tree);
            }
            keep
        });
        self.active.space_presses.0 = space_presses;
        let hold_expired = self.controls.get(id).is_some_and(|control| {
            let Behavior::Choices(choices) = &control.behavior else {
                return false;
            };
            choices
                .hold
                .is_some_and(|hold| !self.hold_is_live(tree, id, hold))
        });
        if hold_expired {
            self.end_hold(tree, id);
            return;
        }
        let is_toggle_group = matches!(
            &self.controls[id].behavior,
            Behavior::Choices(choices) if choices.kind == ControlKind::ToggleGroup
        );
        if is_toggle_group {
            self.sync_wrapped_toggle_items(tree, id);
        }
        let Some(control) = self.controls.get(id) else {
            return;
        };
        let Behavior::Choices(choices) = &control.behavior else {
            return;
        };
        if !choices.roves() {
            return;
        }
        let root = control.root;
        let toolbar = choices.kind == ControlKind::Toolbar;
        let items = control
            .parts
            .iter()
            .filter(|part| part.owner.part == ITEM)
            .map(|part| part.node);
        let mut order = Vec::new();
        if toolbar {
            if items.clone().next().is_some() {
                for node in items {
                    let owner = self.toolbar_item_owner(tree, node);
                    match tree.focus_mode(owner) {
                        FocusMode::None if owner == node && self.control(node).is_none() => {
                            tree.set_control_focus_mode(node, Some(FocusMode::All));
                            order.push(node);
                        }
                        FocusMode::All => order.push(owner),
                        _ => {}
                    }
                }
            } else {
                self.discover_toolbar_items(tree, root, &mut order);
            }
        } else {
            order.extend(
                items
                    .filter(|node| {
                        choices.is_owned_item(tree, control, *node)
                            && control.keys.contains_key(node)
                            && !choices.duplicates.contains(node)
                    })
                    .map(|node| {
                        if choices.kind == ControlKind::ToggleGroup {
                            choices.effective_item(tree, node)
                        } else {
                            node
                        }
                    }),
            );
        }
        if order == choices.focus_order {
            return;
        }
        tree.set_focus_scope(
            root,
            Some(FocusScope::default().with(|scope| {
                scope.roving = true;
                scope.remember_last = choices.kind != ControlKind::RadioGroup;
                scope.tab_order = order.clone();
            })),
        );
        if let Behavior::Choices(choices) = &mut self.controls[id].behavior {
            choices.focus_order = order;
        }
    }

    pub(crate) fn is_wrappable_button_trigger(&self, node: NodeId) -> bool {
        let Some(id) = self
            .part_owner(node)
            .filter(|owner| owner.part == TRIGGER)
            .map(|owner| owner.control)
            .or_else(|| self.control(node))
        else {
            return false;
        };
        let control = &self.controls[id];
        matches!(
            control.spec.kind,
            ControlKind::Button | ControlKind::HoldButton
        ) && button_trigger(control) == node
    }

    pub(in crate::runtime) fn find_wrapped_choice_item(
        &self,
        tree: &UiTree,
        wrapper: NodeId,
    ) -> Option<OccupantId> {
        subtree::find_wrapped_focusable(self, tree, wrapper)
    }

    pub(super) fn sync_wrapped_toggle_items(&mut self, tree: &mut UiTree, id: ControlId) {
        subtree::sync_wrapped_pairs(
            self,
            tree,
            id,
            |runtime, tree| {
                let control = &runtime.controls[id];
                let Behavior::Choices(choices) = &control.behavior else {
                    return true;
                };
                subtree::pairs_match_iter(
                    &choices.wrapped_items,
                    control.parts.iter().filter_map(|part| {
                        (part.owner.part == ITEM
                            && choices.is_owned_item(tree, control, part.node)
                            && control.keys.contains_key(&part.node))
                        .then(|| {
                            runtime
                                .find_wrapped_choice_item(tree, part.node)
                                .map(|occupant| (part.node, occupant))
                        })
                        .flatten()
                    }),
                )
            },
            |runtime, tree| {
                let mut next = SmallVec::new();
                let control = &runtime.controls[id];
                let Behavior::Choices(choices) = &control.behavior else {
                    return next;
                };
                for part in &control.parts {
                    if part.owner.part == ITEM
                        && choices.is_owned_item(tree, control, part.node)
                        && control.keys.contains_key(&part.node)
                        && let Some(occupant) = runtime.find_wrapped_choice_item(tree, part.node)
                    {
                        next.push((part.node, occupant));
                    }
                }
                next
            },
            |runtime| match &mut runtime.controls[id].behavior {
                Behavior::Choices(choices) => Some(&mut choices.wrapped_items),
                _ => None,
            },
            |runtime, tree, old| runtime.reproject_wrapped_toggle_item(tree, old, id, None),
            |runtime, tree, wrapper, occupant| {
                let expected = runtime.wrapped_toggle_item_state_for(tree, id, wrapper);
                runtime.reproject_wrapped_toggle_item(tree, occupant, id, expected);
            },
        );
    }

    pub(in crate::runtime) fn reproject_wrapped_toggle_item(
        &mut self,
        tree: &mut UiTree,
        target: OccupantId,
        owner_id: ControlId,
        expected: Option<WrappedToggleItemState>,
    ) {
        if !target.is_live_in(tree) {
            return;
        }
        let child_control = self
            .part_owner(target.node())
            .map(|owner| owner.control)
            .or_else(|| self.control(target.node()))
            .filter(|&child| child != owner_id);
        if let Some(child_id) = child_control {
            if let Some(control) = self.controls.get(child_id)
                && let Behavior::Choices(choices) = &control.behavior
                && choices.wrapped_toggle_item == expected
            {
                return;
            }
            self.project(tree, child_id);
            return;
        }
        let Some(state) = expected else {
            tree.set_control_semantics(target.node(), None);
            tree.set_control_activation(target.node(), false);
            tree.set_control_keys(target.node(), ControlKeys::empty());
            tree.set_control_focus_mode(target.node(), None);
            tree.set_strict_pointer_tap(target.node(), false);
            return;
        };
        activation(tree, target.node(), FocusMode::All, ControlKeys::SPACE);
        tree.set_strict_pointer_tap(target.node(), true);
        let mut semantics = tree
            .control_semantics(target.node())
            .cloned()
            .unwrap_or_default();
        if semantics.role == Role::Auto {
            semantics.role = Role::Button;
        }
        semantics.owned |= ON_OFF;
        semantics.state.set(P::CHECKED, state.checked);
        semantics.state.set(P::INVALID, state.invalid);
        semantics.pressed = Some(state.checked);
        semantics.position_in_set = Some(state.position);
        semantics.size_of_set = Some(state.set_size);
        semantics.aria_disabled = state.duplicate;
        semantics.actions = activatable(state.writable && !state.duplicate);
        tree.set_control_semantics(target.node(), Some(semantics));
    }

    pub(super) fn wrapped_toggle_item_owner(
        &self,
        tree: &UiTree,
        target: NodeId,
    ) -> Option<(ControlId, NodeId)> {
        let mut cursor = tree.parent(target);
        while let Some(node) = cursor {
            if let Some(owner) = self.part_owner(node)
                && owner.part == ITEM
                && let Some(control) = self.controls.get(owner.control)
                && let Behavior::Choices(choices) = &control.behavior
                && choices.kind == ControlKind::ToggleGroup
                && choices.is_owned_item(tree, control, node)
                && control.keys.contains_key(&node)
                && self
                    .find_wrapped_choice_item(tree, node)
                    .is_some_and(|wrapped| wrapped.node() == target && wrapped.is_live_in(tree))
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

    pub(super) fn wrapped_toggle_item_state_for(
        &self,
        tree: &UiTree,
        id: ControlId,
        wrapper: NodeId,
    ) -> Option<WrappedToggleItemState> {
        let control = self.controls.get(id)?;
        let Behavior::Choices(choices) = &control.behavior else {
            return None;
        };
        if tree
            .semantic_flags(control.root)
            .contains(SemanticsFlags::HIDDEN)
            || tree
                .semantic_flags(wrapper)
                .contains(SemanticsFlags::HIDDEN)
        {
            return None;
        }
        let duplicate = choices.duplicates.contains(&wrapper);
        let key = control.keys.get(&wrapper).filter(|_| !duplicate);
        let checked =
            key.is_some_and(|key| selection_contains(control.controlled_value().accepted, key));
        let authored_invalid = |node: NodeId| {
            tree.authored_semantics(node)
                .is_some_and(|s| s.flags.contains(SemanticsFlags::INVALID))
        };
        let invalid = control.projected_state().contains(P::INVALID)
            || !choices.duplicates.is_empty()
            || authored_invalid(control.root)
            || authored_invalid(wrapper);
        let disabled = tree
            .semantic_flags(control.root)
            .contains(SemanticsFlags::DISABLED)
            || tree
                .semantic_flags(wrapper)
                .contains(SemanticsFlags::DISABLED)
            || tree.pseudo_state(wrapper).contains(P::DISABLED);
        let mut set_size = 0;
        let mut position = 0;
        for (node, _) in choices.items(tree, control) {
            set_size += 1;
            if node == wrapper {
                position = set_size;
            }
        }
        Some(WrappedToggleItemState {
            checked,
            invalid,
            writable: key.is_some()
                && control.writable()
                && !control.waiting_for_receipt()
                && !disabled,
            duplicate,
            position,
            set_size,
            orientation: choices.orientation,
        })
    }

    pub(super) fn wrapped_toggle_item_state(
        &self,
        tree: &UiTree,
        target: NodeId,
    ) -> Option<WrappedToggleItemState> {
        let (id, wrapper) = self.wrapped_toggle_item_owner(tree, target)?;
        self.wrapped_toggle_item_state_for(tree, id, wrapper)
    }

    pub(super) fn wrapped_delegate_stamp(
        &self,
        tree: &UiTree,
        target: NodeId,
    ) -> Option<WrappedDelegateStamp> {
        if let Some((controller, wrapper)) = self.wrapped_disclosure_owner(tree, target) {
            let control = self.controls.get(controller)?;
            return Some(WrappedDelegateStamp {
                kind: WrappedDelegateKind::Disclosure,
                controller,
                generation: control.generation,
                wrapper: tree.occupant_id(wrapper)?,
                key_hash: row_key_hash(control.keys.get(&wrapper)),
            });
        }
        if let Some((controller, wrapper)) = self.wrapped_toggle_item_owner(tree, target) {
            let control = self.controls.get(controller)?;
            return Some(WrappedDelegateStamp {
                kind: WrappedDelegateKind::ToggleItem,
                controller,
                generation: control.generation,
                wrapper: tree.occupant_id(wrapper)?,
                key_hash: row_key_hash(control.keys.get(&wrapper)),
            });
        }
        None
    }

    pub(crate) fn cancel_delegated_gestures_for_target(
        &mut self,
        tree: &mut UiTree,
        controller: ControlId,
        wrapper: NodeId,
        target: Option<NodeId>,
    ) {
        tree.cancel_control_space_press(wrapper);
        if let Some(child) = target {
            tree.cancel_control_space_press(child);
        }
        self.active.space_presses.0.retain(|press| {
            let cancel = press.matches_wrapper(controller, wrapper)
                || target.is_some_and(|child| press.lease.owner().node() == child);
            if cancel {
                press.cancel(tree);
            }
            !cancel
        });
        let child_hold = target.and_then(|child| {
            let child_id = self
                .part_owner(child)
                .map(|owner| owner.control)
                .or_else(|| self.control(child))?;
            matches!(
                &self.controls.get(child_id)?.behavior,
                Behavior::Choices(choices)
                    if choices.kind == ControlKind::HoldButton && choices.hold.is_some()
            )
            .then_some(child_id)
        });
        if let Some(child_id) = child_hold {
            self.end_hold(tree, child_id);
            self.project(tree, child_id);
        }
    }

    pub(in crate::runtime) fn cancel_delegated_gestures_for_wrapper(
        &mut self,
        tree: &mut UiTree,
        controller: ControlId,
        wrapper: NodeId,
    ) {
        let (previous, current) = match self
            .controls
            .get(controller)
            .map(|control| &control.behavior)
        {
            Some(Behavior::Disclosure(disclosure)) => (
                disclosure.wrapped_trigger_for(wrapper),
                self.find_wrapped_disclosure_trigger(tree, wrapper),
            ),
            Some(Behavior::Choices(choices)) if choices.is_toggle_group() => (
                choices.wrapped_item_for(wrapper),
                self.find_wrapped_choice_item(tree, wrapper),
            ),
            _ => (None, None),
        };
        let previous = previous.map(|target| target.node());
        let current = current.map(|target| target.node());
        self.cancel_delegated_gestures_for_target(tree, controller, wrapper, previous.or(current));
        if previous.is_some() && current.is_some() && previous != current {
            self.cancel_delegated_gestures_for_target(tree, controller, wrapper, current);
        }
    }

    pub(super) fn has_wrapped_toggle_item_action(&self, tree: &UiTree, target: NodeId) -> bool {
        self.wrapped_toggle_item_state(tree, target)
            .is_some_and(|state| state.writable && !state.duplicate)
    }

    pub(super) fn activate_wrapped_toggle_item(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        origin: EditOrigin,
    ) -> Option<EditKey> {
        let (id, wrapper) = self.wrapped_toggle_item_owner(tree, origin.target)?;
        self.commit_choice(
            tree,
            store,
            id,
            EditOrigin {
                target: wrapper,
                ..origin
            },
            ChangeReason::TriggerToggle,
        )
    }

    pub(super) fn toolbar_control_owner(&self, tree: &UiTree, node: NodeId) -> Option<NodeId> {
        let nested = self.controls.get(self.control(node)?)?;
        // Attached hints decorate an existing tab stop. Rove the same live
        // descendant that the layer controller uses for its focus trigger.
        if let Behavior::Layers(layer) = &nested.behavior
            && let Some(target) = layer.wrapped_focus_owner(tree, nested.part(TRIGGER), false)
        {
            return Some(target.node());
        }
        crate::runtime::form::control_focus_owner(tree, nested)
            .or_else(|| nested.part(TRIGGER))
            .or_else(|| (nested.spec.kind == ControlKind::Button).then_some(node))
    }

    pub(super) fn toolbar_item_owner(&self, tree: &UiTree, node: NodeId) -> NodeId {
        if self.control(node).is_some() {
            return self.toolbar_control_owner(tree, node).unwrap_or(node);
        }
        if tree.focus_mode(node) != FocusMode::None || tree.has_node_event(node, &EventKind::Click)
        {
            return node;
        }
        let mut owner = None;
        let mut pending: SmallVec<[_; 8]> = tree.children(node).iter().copied().collect();
        while let Some(child) = pending.pop() {
            if let Some(target) = self.toolbar_control_owner(tree, child) {
                if owner.replace(target).is_some() {
                    return node;
                }
            } else {
                pending.extend(tree.children(child).iter().copied());
            }
        }
        owner.unwrap_or(node)
    }

    pub(super) fn discover_toolbar_items(
        &self,
        tree: &UiTree,
        root: NodeId,
        order: &mut Vec<NodeId>,
    ) {
        let mut pending: SmallVec<[_; 8]> = tree.children(root).iter().rev().copied().collect();
        while let Some(node) = pending.pop() {
            if let Some(owner) = self.toolbar_control_owner(tree, node) {
                if tree.focus_mode(owner) == FocusMode::All {
                    order.push(owner);
                }
            } else if tree.focus_mode(node) == FocusMode::All {
                order.push(node);
            } else if self.control(node).is_none() {
                pending.extend(tree.children(node).iter().rev().copied());
            }
        }
    }

    pub(in crate::runtime) fn sync_choice_credentials(&mut self, tree: &mut UiTree) {
        let mut space_presses = std::mem::take(&mut self.active.space_presses.0);
        space_presses.retain(|press| {
            let keep = self
                .controls
                .get(press.control)
                .is_some_and(|control| press.held(self, tree, control));
            if !keep {
                press.cancel(tree);
            }
            keep
        });
        self.active.space_presses.0 = space_presses;
        let cancelled: SmallVec<[_; 2]> = self
            .timed
            .iter()
            .copied()
            .filter(|&id| {
                let control = &self.controls[id];
                let Behavior::Choices(choices) = &control.behavior else {
                    return false;
                };
                choices
                    .hold
                    .is_some_and(|hold| !self.hold_is_live(tree, id, hold))
            })
            .collect();
        for id in cancelled {
            self.end_hold(tree, id);
            self.project_synced_control(tree, id);
        }
    }
}
