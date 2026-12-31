use crate::controls::ControlAdmission;
use crate::{
    logical_axis::{inline_step, is_inline_forward},
    runtime::next_roving,
};

use super::*;

impl BaseRuntime {
    fn effective_menu_close_on_select(&self, tree: &UiTree, id: ControlId, default: bool) -> bool {
        std::iter::successors(Some(id), |&current| {
            let parent = self.enclosing_menu(tree, self.controls[current].root)?;
            matches!(
                self.controls[parent].spec.kind,
                ControlKind::Menu | ControlKind::ContextMenu
            )
            .then_some(parent)
        })
        .find_map(|current| match &self.controls[current].behavior {
            Behavior::Menus(menu) => menu.close_on_select,
            _ => None,
        })
        .unwrap_or(default)
    }

    pub(in crate::runtime) fn has_wrapped_menu_trigger_action(
        &self,
        tree: &UiTree,
        target: NodeId,
    ) -> bool {
        let Some(id) = self.wrapped_menu_trigger_control(tree, target) else {
            return false;
        };
        let control = &self.controls[id];
        control.spec.kind == ControlKind::Menu
            && control.writable()
            && !control.secret
            && self.menu_trigger_enabled(tree, id, target)
    }

    pub(in crate::runtime) fn activate_wrapped_menu_trigger(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        origin: EditOrigin,
    ) -> Option<EditKey> {
        let id = self.wrapped_menu_trigger_control(tree, origin.target)?;
        if self.controls[id].spec.kind != ControlKind::Menu {
            return None;
        }
        self.activate_menus(
            tree,
            store,
            origin.surface,
            id,
            origin.target,
            origin.seat,
            origin.source,
            false,
        )
    }

    pub(crate) fn menu_typeahead_active(
        &self,
        tree: &UiTree,
        seat: SeatId,
        target: NodeId,
        now: std::time::Duration,
    ) -> bool {
        self.current_menu_item(tree, target).map(|(id, _)| id).or_else(|| {
            let (id, _) = self.menu_target(tree, target)?;
            self.menu_bar_for(tree, id)
        }).and_then(|id| self.controls.get(id)).is_some_and(|control| {
            matches!(&control.behavior, Behavior::Menus(menu) if menu.typeahead.iter().any(|(surface, owner, search)| *surface == tree.interaction_root(target) && *owner == seat && search.buffer.is_active(now)))
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Matches the runtime activation call"
    )]
    pub(in crate::runtime) fn activate_menus(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        id: ControlId,
        target: NodeId,
        seat: SeatId,
        source: ChangeSource,
        enter: bool,
    ) -> Option<EditKey> {
        let control = self.controls.get(id)?;
        let Behavior::Menus(menu) = &control.behavior else {
            return None;
        };
        if menu.popup() && self.menu_trigger(id) == Some(target) {
            if menu.kind == ControlKind::ContextMenu
                || !control.writable()
                || control.secret
                || !self.menu_trigger_enabled(tree, id, target)
            {
                return None;
            }
            let emit_wrapped_button = self
                .owned_menu_trigger_part(tree, id)
                .map(|(_, node)| node)
                .is_some_and(|wrapper| wrapper != target && is_display_contents(tree, wrapper))
                .then(|| {
                    self.control(target)
                        .or_else(|| self.part_owner(target).map(|owner| owner.control))
                        .filter(|&btn| self.controls[btn].spec.kind == ControlKind::Button)
                })
                .flatten();
            if let Some(btn) = emit_wrapped_button
                && !self.wrapped_button_trigger_eligible(tree, surface, btn, target, seat)
            {
                return None;
            }
            let presented = menu.open.presented;
            let button_edit = emit_wrapped_button.and_then(|btn| {
                self.activate_wrapped_button_press(tree, surface, btn, target, seat, source)
            });
            let menu_edit = if presented {
                self.close_menu(
                    tree,
                    store,
                    id,
                    MenuClose {
                        surface,
                        seat,
                        source,
                        reason: ChangeReason::TriggerToggle,
                        ..MenuClose::default()
                    },
                )
                .edit()
            } else {
                self.open_menu(
                    tree,
                    store,
                    id,
                    MenuIntent {
                        surface,
                        target,
                        seat,
                        source,
                        point: None,
                        open: true,
                        completion: None,
                        hover: None,
                        focus: MenuInitialFocus::FirstEnabled,
                        instant: false,
                    },
                )
            };
            return menu_edit.or(button_edit);
        }
        if menu.checkable() {
            let checked =
                menu.kind == ControlKind::MenuItemRadio || control.accepted != UiValue::Bool(true);
            if !control.can_write(store)
                || !ControlAdmission::Routed(surface, seat).allows(tree, target, Interaction::Edit)
            {
                return None;
            }
            let selection = self
                .effective_menu_close_on_select(tree, id, enter)
                .then(|| {
                    let menu = self.enclosing_menu(tree, control.root)?;
                    let id = self.top_menu(tree, menu)?;
                    Some(MenuSelection {
                        id,
                        opening: self.menu_layer(tree, id)?.opening,
                        surface,
                        seat,
                        source,
                    })
                })
                .flatten();
            let origin = EditOrigin {
                target,
                surface,
                seat,
                source,
            };
            let owner = self.enclosing_menu(tree, control.root);
            let select_payload = Some(
                menu.select_args
                    .get(&target)
                    .cloned()
                    .or_else(|| control.part_key(target).map(UiValue::from))
                    .unwrap_or(UiValue::Null),
            );
            let emit_owner_select = |runtime: &Self, tree: &mut UiTree| {
                owner.and_then(|owner_id| {
                    let owner_root = runtime.controls[owner_id].root;
                    runtime.emit_control_action(
                        tree,
                        owner_id,
                        EditOrigin {
                            target: owner_root,
                            surface,
                            seat,
                            source,
                        },
                        "select",
                        select_payload.clone(),
                    )
                })
            };
            if menu.kind == ControlKind::MenuItemRadio {
                let host_owned =
                    control.port.mode() == PortMode::Controlled && menu.host_owned_group;
                if !host_owned {
                    return if menu.radio_selected {
                        let owner_select = emit_owner_select(self, tree);
                        self.close_menu_selection(tree, store, selection)
                            .or(owner_select)
                    } else {
                        let edit = self.select_menu_radio(tree, store, id, origin, selection);
                        if edit.is_some() {
                            let _ = emit_owner_select(self, tree);
                        }
                        edit
                    };
                }
                if control.accepted == UiValue::Bool(true) {
                    let owner_select = emit_owner_select(self, tree);
                    return self
                        .close_menu_selection(tree, store, selection)
                        .or(owner_select);
                }
            }
            if !self.controls[id].waiting_for_receipt() && self.can_replace_rejected_draft(id, seat)
            {
                self.cancel_edit(tree, id, false, ChangeReason::Programmatic);
            }
            let reason = ChangeReason::Programmatic;
            let edit = self.commit_atomic_edit_with(
                tree,
                store,
                id,
                origin,
                EditProposal::absolute(UiValue::Bool(checked), EditPhase::Commit, reason),
                |runtime, _, key, _| {
                    if let Behavior::Menus(menu) = &mut runtime.controls[id].behavior {
                        menu.selected_close = selection.map(|selection| (key, checked, selection));
                    }
                },
            );
            if edit.is_some() {
                let _ = emit_owner_select(self, tree);
            }
            return edit;
        }
        if menu.kind == ControlKind::RadialMenu {
            let sector = if target == control.root {
                menu.radial_target(tree, control, surface, seat)?
            } else {
                target
            };
            if !self.owns_radial_item_part(tree, id, sector)
                || !ControlAdmission::Routed(surface, seat).allows(
                    tree,
                    sector,
                    Interaction::Activate,
                )
            {
                return None;
            }
            let value = UiValue::from(control.part_key(sector)?);
            self.clear_radial_aim(tree, id, surface, seat);
            return self.handle(
                tree,
                store,
                surface,
                ControlInput {
                    target,
                    seat,
                    source,
                    event: ControlEvent::Commit(value),
                },
            );
        }
        if menu.kind != ControlKind::MenuItem && !self.owns_menu_item_part(tree, id, target) {
            return None;
        }
        let payload = Some(
            menu.select_args
                .get(&target)
                .cloned()
                .or_else(|| control.part_key(target).map(UiValue::from))
                .unwrap_or(UiValue::Null),
        );
        let origin = crate::EditOrigin {
            target,
            surface,
            seat,
            source,
        };
        let is_menu_item = menu.kind == ControlKind::MenuItem;
        let control_root = control.root;
        let result = self.emit_control_action(tree, id, origin, "select", payload.clone());
        let parent_result = if is_menu_item {
            self.enclosing_menu(tree, control_root).and_then(|owner| {
                let owner_root = self.controls[owner].root;
                // An explicit selection argument also belongs to the containing bar.
                // Stop at the immediate popup so submenus and context menus stay isolated.
                let bar = (menu.select_args.contains_key(&target)
                    && self.controls[owner].spec.kind == ControlKind::Menu)
                    .then(|| self.enclosing_menu(tree, owner_root))
                    .flatten()
                    .filter(|&id| self.controls[id].spec.kind == ControlKind::MenuBar);
                let popup = self.emit_control_action(
                    tree,
                    owner,
                    crate::EditOrigin {
                        target: owner_root,
                        ..origin
                    },
                    "select",
                    payload.clone(),
                );
                let bar = bar.and_then(|id| {
                    self.emit_control_action(
                        tree,
                        id,
                        crate::EditOrigin {
                            target: self.controls[id].root,
                            ..origin
                        },
                        "select",
                        payload,
                    )
                });
                popup.or(bar)
            })
        } else if target != control_root
            && self.controls[id].actions.contains_key(&("select", target))
            && self.controls[id]
                .actions
                .contains_key(&("select", control_root))
        {
            self.emit_control_action(
                tree,
                id,
                crate::EditOrigin {
                    target: control_root,
                    ..origin
                },
                "select",
                payload,
            )
        } else {
            None
        };
        let popup = if matches!(
            self.controls[id].spec.kind,
            ControlKind::Menu | ControlKind::ContextMenu
        ) {
            Some(id)
        } else {
            self.enclosing_menu(tree, control_root)
        };
        let close = self
            .effective_menu_close_on_select(tree, id, true)
            .then(|| self.close_menu_chain(tree, store, popup, surface, seat, source))
            .flatten();
        result.or(parent_result).or(close)
    }

    pub(in crate::runtime) fn route_menus(&mut self, input: &mut RoutedInput<'_>) -> bool {
        if matches!(input.event, InputEvent::WindowFocus(false)) {
            self.cancel_blurred_menu_intents(input.tree, input.surface);
        }
        let seat = input.seat;
        let source = input.source();
        if let Some(handled) = self.route_radial(input) {
            return handled;
        }
        if (!input.composing || !matches!(input.event, InputEvent::PointerDown { .. }))
            && let Some(handled) = self.route_menu_bar_press(input)
        {
            return handled;
        }
        if self.route_context_hold(input) {
            return true;
        }
        if input.cleanup_only || input.composing {
            return false;
        }
        if let InputEvent::KeyDown {
            stroke,
            repeat: false,
        } = input.event
            && stroke.key == KeyCode::Tab
            && !stroke.modifiers.shortcut()
            && let Some(panel) = input.tree.input_control_key()
            && let Some(owner) = self.part_owner(panel).filter(|owner| owner.part == CONTENT)
            && let Some(top) = self.top_menu(input.tree, owner.control)
        {
            let trigger = self.controls[top].part(CONTENT).and_then(|panel| {
                input
                    .tree
                    .surface_layers(input.surface)
                    .find(|layer| layer.root == panel)
                    .and_then(|layer| layer.anchor)
            });
            self.close_menu(
                input.tree,
                input.store,
                top,
                MenuClose {
                    surface: input.surface,
                    seat,
                    source,
                    reason: ChangeReason::Blur,
                    after: Some(MenuAfter::Tab(MenuTab {
                        trigger: trigger.map(|node| (node, input.tree.semantics_id(node))),
                        bar: self.menu_bar_for(input.tree, top),
                        backwards: stroke.modifiers.shift,
                        focus_revision: input.tree.focus_revision_for_seat(seat),
                        intent_revision: input.tree.focus_intent_revision_for_seat(seat),
                    })),
                    ..MenuClose::default()
                },
            );
            return true;
        }
        let context_target = match input.event {
            InputEvent::PointerDown {
                button: PointerButton::Secondary,
                point,
                ..
            } => {
                if input.physical_pointer
                    && input.capture_before.is_none()
                    && self.route_context_switch(input, *point)
                {
                    return true;
                }
                input.target.map(|node| (node, Some(*point)))
            }
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            } if !stroke.modifiers.shortcut()
                && ((stroke.key == KeyCode::Function(10) && stroke.modifiers.shift)
                    || (stroke.key == KeyCode::ContextMenu && !stroke.modifiers.shift)) =>
            {
                input.before.map(|node| (node, None))
            }
            _ => None,
        };
        if let Some((target, point)) = context_target {
            return self.invoke_context_menu(
                input.tree,
                input.store,
                EditOrigin {
                    surface: input.surface,
                    seat,
                    source,
                    target,
                },
                point,
            );
        }
        let Some(claimed) = Typeahead::input_owner(
            input.tree,
            input.surface,
            input.event,
            input.before,
            input.target,
        ) else {
            return false;
        };
        let Some((id, target)) = self.menu_target(input.tree, claimed) else {
            return false;
        };
        let control = &self.controls[id];
        let Behavior::Menus(menu) = &control.behavior else {
            return false;
        };
        let parent = self.enclosing_menu(input.tree, control.root);
        let on_trigger = menu.popup() && self.menu_trigger(id) == Some(target);
        let popup = if menu.kind == ControlKind::MenuBar || menu.popup() && !on_trigger {
            Some(id)
        } else {
            parent
        };
        if let Some(text) = Typeahead::input_text(input.event, input.composing) {
            return self.route_menu_typeahead(input, popup, target, text);
        }
        let Some(key) = input.key() else {
            return false;
        };
        let bar = self.menu_bar_for(input.tree, id);
        let horizontal = match key {
            KeyCode::Arrow(direction @ (NavDirection::Left | NavDirection::Right)) => {
                Some(direction)
            }
            _ => None,
        };
        let submenu_parent = parent.filter(|parent| on_trigger && Some(*parent) != bar);
        let popup_direction = |id: ControlId| {
            let owner = &self.controls[id];
            is_rtl(input.tree, owner.part(CONTENT).unwrap_or(owner.root))
        };
        let vertical = matches!(key, KeyCode::Arrow(NavDirection::Up | NavDirection::Down));
        if horizontal
            .zip(submenu_parent)
            .is_some_and(|(direction, id)| is_inline_forward(direction, popup_direction(id)))
            || on_trigger && submenu_parent.is_none() && vertical
        {
            if !ControlAdmission::Routed(input.surface, seat).allows(
                input.tree,
                target,
                Interaction::Activate,
            ) {
                return true;
            }
            let focus = if key == KeyCode::Arrow(NavDirection::Up) {
                MenuInitialFocus::LastEnabled
            } else {
                MenuInitialFocus::FirstEnabled
            };
            if self.open_menu_content(input.tree, id).is_some() {
                focus.apply(
                    input.tree,
                    input.surface,
                    seat,
                    &self.menu_items(input.tree, id),
                );
                if let Some(item) = input.tree.focused_for_seat(seat) {
                    self.promote_hovered_menu_to_keyboard(input.tree, id, item);
                }
            } else {
                self.open_menu(
                    input.tree,
                    input.store,
                    id,
                    MenuIntent {
                        surface: input.surface,
                        target,
                        seat,
                        source,
                        point: None,
                        open: true,
                        completion: None,
                        hover: None,
                        focus,
                        instant: false,
                    },
                );
            }
            return true;
        }
        if let Some(direction) = horizontal
            && let Some(popup) = popup
            && !is_inline_forward(direction, popup_direction(popup))
            && self.open_menu_content(input.tree, popup).is_some()
            && self
                .enclosing_menu(input.tree, self.controls[popup].root)
                .is_some_and(|parent| Some(parent) != bar)
        {
            return self
                .close_menu(
                    input.tree,
                    input.store,
                    popup,
                    MenuClose {
                        surface: input.surface,
                        seat,
                        source,
                        reason: ChangeReason::StepKey,
                        ..MenuClose::default()
                    },
                )
                .handled();
        }
        if let Some(bar) = bar
            && (horizontal.is_some()
                || (popup == Some(bar) && matches!(key, KeyCode::Home | KeyCode::End)))
        {
            let previous = self.bar_popup(input.tree, bar);
            let current = previous
                .and_then(|previous| self.menu_trigger(previous))
                .or(Some(target));
            let order: SmallVec<[NodeId; 12]> = self
                .menu_items(input.tree, bar)
                .into_iter()
                .filter(|&node| {
                    input.tree.focus_mode(node) == FocusMode::All
                        && input
                            .tree
                            .style(node)
                            .is_some_and(|style| style.tab_index.unwrap_or_default() >= 0)
                        && self
                            .menu_trigger_owner(input.tree, node)
                            .is_none_or(|id| self.menu_trigger_enabled(input.tree, id, node))
                        && input.tree.interaction_root(node) == input.surface
                        && menu_scope_eligible(input.tree, node, input.surface)
                })
                .collect();
            let next = match key {
                KeyCode::Home => order.first().copied(),
                KeyCode::End => order.last().copied(),
                _ => horizontal.and_then(|direction| {
                    let step = inline_step(direction, is_rtl(input.tree, self.controls[bar].root))?;
                    let step = fret_core::behaviors::FocusStep {
                        direction: if step > 0 {
                            fret_core::behaviors::FocusDirection::Forward
                        } else {
                            fret_core::behaviors::FocusDirection::Backward
                        },
                        wrap: true,
                    };
                    fret_core::behaviors::RovingFocus::step(&order, current, step)
                }),
            };
            if let Some(next) = next {
                self.switch_bar_menu(input, bar, previous, next);
            }
            return true;
        }
        let Some(popup) = popup.or(bar.filter(|_| menu.kind == ControlKind::MenuBar)) else {
            return false;
        };
        if self.controls[popup].spec.kind == ControlKind::MenuBar {
            return false;
        }
        let next = next_roving(
            input.tree,
            input.surface,
            seat,
            self.menu_items(input.tree, popup),
            Some(target),
            &key,
            Orientation::Vertical,
        );
        if let Some(next) = next
            && input.tree.set_focus_for_seat(input.surface, seat, next)
        {
            self.promote_hovered_menu_to_keyboard(input.tree, popup, next);
            return true;
        }
        false
    }

    fn promote_hovered_menu_to_keyboard(
        &mut self,
        tree: &mut UiTree,
        mut id: ControlId,
        focused: NodeId,
    ) {
        let opening = |this: &Self, tree: &UiTree, id| {
            this.open_menu_content(tree, id)
                .and_then(|panel| tree.opening_id(panel))
        };
        let Some(mut current) =
            opening(self, tree, id).filter(|&opening| tree.opening_contains(opening, focused))
        else {
            return;
        };
        loop {
            if let Behavior::Menus(menu) = &mut self.controls[id].behavior
                && let Some(state) = menu.opening.as_mut().filter(|state| state.hovered)
            {
                state.hovered = false;
                menu.hover_leave = None;
                menu.branch_hovers.clear();
                tree.clear_floating_hover(current);
                self.sync_menu_deadline(tree, id);
            }
            let Some((parent, parent_opening)) = self
                .enclosing_menu(tree, self.controls[id].root)
                .and_then(|parent| Some((parent, opening(self, tree, parent)?)))
            else {
                break;
            };
            id = parent;
            current = parent_opening;
        }
    }

    fn route_menu_typeahead(
        &mut self,
        input: &mut RoutedInput<'_>,
        popup: Option<ControlId>,
        target: NodeId,
        text: &str,
    ) -> bool {
        if let Some(popup) = popup.filter(|&id| {
            self.open_menu_content(input.tree, id).is_some()
                || self.controls[id].spec.kind == ControlKind::MenuBar
        }) {
            let items = self.menu_items(input.tree, popup);
            let Behavior::Menus(menu) = &mut self.controls[popup].behavior else {
                return false;
            };
            let seat = input.seat;
            let index = menu
                .typeahead
                .iter()
                .position(|(surface, owner, _)| (*surface, *owner) == (input.surface, seat))
                .unwrap_or_else(|| {
                    let index = menu.typeahead.len();
                    menu.typeahead
                        .push((input.surface, seat, MenuSearch::default()));
                    index
                });
            let search = &mut menu.typeahead[index].2;
            let now = Typeahead::input_time(input.tree);
            let previous_key = search.key_text.take();
            if matches!(input.event, InputEvent::TextCommit(_))
                && previous_key.is_some_and(|(at, key)| {
                    now.saturating_sub(at) <= Duration::from_millis(50) && key == text
                })
            {
                return true;
            }
            if !search.buffer.push(now, text) {
                return false;
            }
            if matches!(input.event, InputEvent::KeyDown { .. }) {
                search.key_text = Some((now, text.into()));
            }
            let current = items.iter().position(|&node| node == target);
            if let Some(index) = search.buffer.find(items.len(), current, |index| {
                let node = items[index];
                if !ControlAdmission::Routed(input.surface, seat).allows(
                    input.tree,
                    node,
                    Interaction::Activate,
                ) {
                    return None;
                }
                menu_item_label(input.tree, node)
            }) && input
                .tree
                .set_focus_for_seat(input.surface, seat, items[index])
            {
                self.promote_hovered_menu_to_keyboard(input.tree, popup, items[index]);
            }
            return true;
        }
        false
    }
}

fn menu_item_label(tree: &UiTree, node: NodeId) -> Option<SmolStr> {
    let semantics = tree.semantic_node(node)?;
    let labels: SmallVec<[_; 2]> = semantics
        .labelled_by_targets()
        .filter(|&target| target != node)
        .filter_map(|target| tree.semantic_node(target)?.label)
        .filter(|label| !label.trim().is_empty())
        .collect();
    match labels.as_slice() {
        [] => semantics.label.or_else(|| {
            find_in_subtree(tree, node, |child| {
                if tree.layers().is_layer_root(child) {
                    return SubtreeVisit::SkipChildren;
                }
                let flags = tree.semantic_flags(child);
                if !fret_core::NodeEligibility::projects_semantics(flags)
                    || flags.intersects(F::HIDDEN | F::SECRET)
                {
                    return SubtreeVisit::SkipChildren;
                }
                if let Some(text) = tree
                    .text_content(child)
                    .map(|text| text.as_str().trim())
                    .filter(|text| !text.is_empty())
                {
                    return SubtreeVisit::Found(SmolStr::new(text));
                }
                SubtreeVisit::Descend
            })
        }),
        [label] => Some(label.clone()),
        _ => Some(labels.join(" ").into()),
    }
}

pub(super) fn release_allows_target(
    tree: &UiTree,
    point: [f32; 2],
    node: NodeId,
    filter: Option<&HitFilter<'_>>,
) -> bool {
    filter.is_none_or(|filter| {
        tree.layout_point(node, point)
            .zip(tree.bounds(node))
            .is_some_and(|(point, bounds)| filter(node, [point[0] - bounds.x, point[1] - bounds.y]))
    })
}

#[derive(Debug, Default)]
pub(super) struct MenuSearch {
    buffer: Typeahead,
    key_text: Option<(Duration, SmolStr)>,
}
