use fret_core::semantics::HasPopup;

use crate::ControlProjector;

use super::*;

impl Menus {
    pub(crate) fn project(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        let is_entry = self.checkable() || self.kind == ControlKind::MenuItem;
        let mut root = Projection {
            pseudo: control.projected_state(),
            ..Default::default()
        };
        let disabled = |tree: &UiTree, node| {
            tree.pseudo_state(node).contains(P::DISABLED)
                || tree.semantic_flags(node).contains(F::DISABLED)
        };
        let root_disabled = root.pseudo.contains(P::DISABLED) || disabled(tree, control.root);
        if self.popup() {
            root.pseudo.set(P::OPEN, self.open.presented);
            if self.composite_trigger {
                root.semantics.focus_when_disabled = true;
            }
        }
        let checked = if self.kind == ControlKind::MenuItemRadio && self.radio_group.is_some() {
            self.radio_selected
        } else {
            control.accepted == UiValue::Bool(true)
        };
        if is_entry {
            project_shortcut(tree, control.root, &mut root);
            root.pseudo.set(P::CHECKED, checked);
            root.state = self
                .checkable()
                .then_some(if checked { "checked" } else { "unchecked" });
            if !root_disabled && control.writable() {
                root.semantics.actions = A::ACTIVATE;
            }
            root.semantics.focus_when_disabled = true;
            activation(
                tree,
                control.root,
                if self.focus_order.contains(&control.root) {
                    FocusMode::All
                } else {
                    FocusMode::Click
                },
                MENU_KEYS,
            );
        } else if self.kind == ControlKind::MenuBar {
            root.semantics.orientation = Some(Orientation::Horizontal);
        } else if self.kind == ControlKind::ContextMenu && control.part(TRIGGER).is_none() {
            root.semantics
                .actions
                .set(A::SHOW_CONTEXT_MENU, control.writable() && !control.secret);
        } else if self.kind == ControlKind::RadialMenu {
            root.semantics.active_descendant = self.radial_target(
                tree,
                control,
                tree.interaction_root(control.root),
                SeatId::PRIMARY,
            );
            if control.writable() && !root_disabled {
                root.semantics.actions = A::ACTIVATE;
            }
            activation(tree, control.root, FocusMode::All, BAR_KEYS);
        }
        projector.project(tree, control.spec, control.root, None, root);
        if let Some(indicator) = control.part(INDICATOR) {
            let mut projection = Projection {
                state: Some(if checked { "checked" } else { "unchecked" }),
                ..Default::default()
            };
            projection.pseudo.set(P::CHECKED, checked);
            projector.project(tree, control.spec, indicator, Some(INDICATOR), projection);
        }
        let trigger_part = self.trigger_wrapper.and_then(|wrapper| {
            control
                .parts
                .iter()
                .find(|binding| {
                    binding.node == wrapper.node
                        && is_menu_trigger_part(control.spec.kind, binding.owner.part)
                })
                .map(|binding| (binding.owner.part, binding.node))
        });
        if let Some((part, wrapper)) = trigger_part {
            let entry = Projection {
                state: Some(if self.open.presented {
                    "open"
                } else {
                    "closed"
                }),
                ..Default::default()
            };
            let is_transparent_wrapper = is_display_contents(tree, wrapper)
                || self.trigger.is_some_and(|trigger| trigger.node != wrapper);
            tree.set_control_suppress_default_click(wrapper, is_transparent_wrapper);
            if is_transparent_wrapper {
                tree.set_control_activation(wrapper, false);
                tree.set_control_keys(wrapper, ControlKeys::empty());
                tree.set_control_focus_mode(wrapper, Some(FocusMode::None));
                let rules = [project(Some(part), R::Box, P::INVALID, OPEN_STATE)];
                projector.project_rules(tree, wrapper, &rules, Some(part), entry);
            } else {
                self.project_trigger(projector, tree, control, part, wrapper, entry, disabled);
            }
        }
        if let Some(content) = control.part(CONTENT) {
            let mut panel = Projection {
                state: Some(if self.open.presented {
                    "open"
                } else {
                    "closed"
                }),
                ..Default::default()
            };
            if tree.authored_semantics(content).is_none_or(|authored| {
                authored.label.as_deref().is_none_or(str::is_empty)
                    && authored.labelled_by_targets().next().is_none()
            }) {
                panel.semantics.labelled_by = self.trigger.map(|target| target.node);
            }
            if self.open.presented && self.opening.as_ref().is_some_and(|opening| opening.instant) {
                panel.attr("data-instant", "group");
            }
            projector.project(tree, control.spec, content, Some(CONTENT), panel);
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Projecting trigger needs part role, target node, and disabled query"
    )]
    fn project_trigger(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
        part: PartId,
        trigger: NodeId,
        mut entry: Projection,
        disabled: impl Fn(&UiTree, NodeId) -> bool,
    ) {
        project_shortcut(tree, trigger, &mut entry);
        entry.pseudo.set(P::OPEN, self.open.presented);
        entry.semantics.controls.extend(control.part(CONTENT));
        entry.semantics.has_popup = Some(HasPopup::Menu);
        if self.kind == ControlKind::ContextMenu {
            let role = tree
                .authored_semantics(trigger)
                .map_or(R::Auto, |node| node.role);
            entry.semantics.actions.set(
                A::SHOW_CONTEXT_MENU,
                control.writable() && !control.secret && !disabled(tree, trigger),
            );
            if control
                .parts
                .iter()
                .any(|binding| binding.node == trigger && binding.owner.part == part)
                && !tree.has_control_semantic_action(trigger, A::ACTIVATE)
            {
                let authored_focus = self.context_authored_focus
                    || tree.style(trigger).is_some_and(|style| {
                        style.focus_mode != FocusMode::None || style.tab_index.is_some()
                    });
                let has_focusable_child = has_focusable_descendant(tree, trigger);
                tree.set_control_focus_mode(
                    trigger,
                    (!authored_focus && !has_focusable_child).then_some(FocusMode::All),
                );
            }
            let rules = [project(
                Some(part),
                role,
                P::OPEN.union(P::INVALID),
                OPEN_STATE,
            )];
            projector.project_rules(tree, trigger, &rules, Some(part), entry);
        } else {
            if control.writable() && !control.secret && !disabled(tree, trigger) {
                entry.semantics.actions = A::ACTIVATE;
            }
            let composite = self.composite_trigger || part == MENU_SUB_TRIGGER;
            entry.semantics.focus_when_disabled = composite;
            self.configure_trigger_activation(tree, trigger, ControlKeys::empty());
            let spec = if composite {
                &COMPOSITE_TRIGGER
            } else {
                control.spec
            };
            projector.project(tree, spec, trigger, Some(part), entry);
        }
    }

    fn configure_trigger_activation(
        &self,
        tree: &mut UiTree,
        trigger: NodeId,
        extra_keys: ControlKeys,
    ) {
        let focus = if self.composite_trigger && !self.focus_order.contains(&trigger) {
            FocusMode::Click
        } else {
            FocusMode::All
        };
        activation(
            tree,
            trigger,
            focus,
            BAR_KEYS | Typeahead::KEYS | extra_keys,
        );
    }
}

impl BaseRuntime {
    pub(in crate::runtime) fn project_wrapped_menu_trigger(&self, tree: &mut UiTree, node: NodeId) {
        let Some(id) = self.wrapped_menu_trigger_control(tree, node) else {
            return;
        };
        let control = &self.controls[id];
        let Behavior::Menus(menu) = &control.behavior else {
            return;
        };
        let content = control.part(CONTENT);
        let content_slice = content.as_slice();
        if menu.kind == ControlKind::ContextMenu {
            let show_action =
                control.writable() && !control.secret && self.menu_trigger_enabled(tree, id, node);
            let unchanged = tree.control_semantics(node).is_some_and(|existing| {
                existing.has_popup == Some(HasPopup::Menu)
                    && existing.controls.as_slice() == content_slice
                    && existing.owned.contains(P::OPEN)
                    && existing.state.contains(P::OPEN) == menu.open.presented
                    && existing.actions.contains(A::SHOW_CONTEXT_MENU) == show_action
            });
            if !unchanged {
                let mut semantics = tree.control_semantics(node).cloned().unwrap_or_else(|| {
                    fret_core::semantics::ControlSemantics {
                        role: tree
                            .authored_semantics(node)
                            .map_or(R::Auto, |authored| authored.role),
                        ..Default::default()
                    }
                });
                semantics.has_popup = Some(HasPopup::Menu);
                semantics.controls.clear();
                semantics.controls.extend(content);
                semantics.owned.insert(P::OPEN);
                semantics.state.set(P::OPEN, menu.open.presented);
                semantics.actions.set(A::SHOW_CONTEXT_MENU, show_action);
                tree.set_control_semantics(node, Some(semantics));
            }
            if !tree.has_control_semantic_action(node, A::ACTIVATE) {
                let authored_focus = menu.context_authored_focus
                    || tree.style(node).is_some_and(|style| {
                        style.focus_mode != FocusMode::None || style.tab_index.is_some()
                    });
                let has_focusable_child = has_focusable_descendant(tree, node);
                tree.set_control_focus_mode(
                    node,
                    (!authored_focus && !has_focusable_child).then_some(FocusMode::All),
                );
            }
            return;
        }
        let surface = tree.interaction_root(node);
        let wrapped_button_editable = self
            .control(node)
            .or_else(|| self.part_owner(node).map(|owner| owner.control))
            .filter(|&child| {
                matches!(
                    self.controls[child].spec.kind,
                    ControlKind::Button | ControlKind::HoldButton
                )
            })
            .is_none_or(|_| {
                crate::controls::semantic_available(tree, surface, node, Interaction::Activate)
                    && crate::runtime::choices::node_allows_edit(tree, surface, node)
            });
        let role = if menu.composite_trigger {
            R::MenuItem
        } else {
            R::Button
        };
        let activate = control.writable()
            && !control.secret
            && self.menu_trigger_enabled(tree, id, node)
            && wrapped_button_editable;
        let loading = self.menu_trigger_loading(node);
        let unchanged = tree.control_semantics(node).is_some_and(|existing| {
            existing.role == role
                && existing.actions.contains(A::ACTIVATE) == activate
                && (!loading || existing.aria_disabled)
                && existing.focus_when_disabled == menu.composite_trigger
                && existing.has_popup == Some(HasPopup::Menu)
                && existing.controls.as_slice() == content_slice
                && existing.owned.contains(P::OPEN)
                && existing.state.contains(P::OPEN) == menu.open.presented
        });
        if !unchanged {
            let mut semantics = tree.control_semantics(node).cloned().unwrap_or_default();
            semantics.role = role;
            semantics.actions.set(A::ACTIVATE, activate);
            semantics.aria_disabled |= loading;
            semantics.focus_when_disabled = menu.composite_trigger;
            semantics.has_popup = Some(HasPopup::Menu);
            semantics.controls.clear();
            semantics.controls.extend(content);
            semantics.owned.insert(P::OPEN);
            semantics.state.set(P::OPEN, menu.open.presented);
            tree.set_control_semantics(node, Some(semantics));
        }
        let extra = if self.is_hold_button_node(node) {
            ControlKeys::SPACE | ControlKeys::ENTER
        } else {
            ControlKeys::empty()
        };
        menu.configure_trigger_activation(tree, node, extra);
    }
}

fn has_focusable_descendant(tree: &UiTree, root: NodeId) -> bool {
    find_in_subtree(tree, root, |node| {
        if tree.layers().is_layer_root(node)
            || !tree.is_available(node)
            || tree.pseudo_state(node).contains(P::EXITING)
        {
            return SubtreeVisit::SkipChildren;
        }
        if (tree.focus_mode(node) != FocusMode::None
            || tree
                .style(node)
                .is_some_and(|style| style.tab_index.is_some()))
            && tree.eligibility(node).is_focus_eligible()
        {
            return SubtreeVisit::Found(());
        }
        SubtreeVisit::Descend
    })
    .is_some()
}

/// Menu captions can use platform glyphs. Assistive technology consumes the
/// equivalent logical key names, including on nested menu triggers.
fn project_shortcut(tree: &UiTree, node: NodeId, projection: &mut Projection) {
    let Some(shortcut) = tree
        .authored_semantics(node)
        .and_then(|entry| entry.properties.as_ref())
        .and_then(|props| props.keyshortcuts.as_deref())
    else {
        return;
    };
    let mut chord = smol_str::SmolStrBuilder::new();
    let mut rest = shortcut;
    while let Some((prefix, name)) = [
        ("Ctrl+", "Control+"),
        ("⌥", "Alt+"),
        ("⇧", "Shift+"),
        ("⌘", "Meta+"),
        ("⌃", "Control+"),
    ]
    .into_iter()
    .find(|(prefix, _)| rest.starts_with(prefix))
    {
        chord.push_str(name);
        rest = &rest[prefix.len()..];
    }
    if rest != shortcut && !rest.is_empty() {
        chord.push_str(rest);
        projection.semantics.properties_mut().keyshortcuts = Some(chord.finish());
    }
}
