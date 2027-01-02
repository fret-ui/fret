use super::*;

fn check_state(checked: Option<bool>) -> &'static str {
    match checked {
        Some(true) => "checked",
        Some(false) => "unchecked",
        None => "mixed",
    }
}

// Mount and recycled rows must paint their accepted value on the first frame.
// Arm implicit motion only when that projected value actually changes.
fn sync_mark_motion(tree: &mut UiTree, node: NodeId, source: NodeId, state: &str) {
    match tree.state_attr(source, "data-state") {
        None => tree.set_transitions_suspended(node, true),
        Some(previous) if previous != state => tree.set_transitions_suspended(node, false),
        Some(_) => {}
    }
}

impl Choices {
    pub(crate) fn project(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        let mut root = Projection {
            pseudo: control.projected_state(),
            ..Default::default()
        };
        if self.roves() {
            root.semantics.orientation = Some(self.orientation);
            tree.set_control_keys(control.root, self.control_keys());
        }
        let value = control.controlled_value().accepted;
        let selected_set = (crate::controls::props::list_or_single(value).len() > 8)
            .then(|| selection_keys(value));
        let is_selected = |key: &RowKey| {
            selected_set
                .as_ref()
                .map_or_else(|| selection_contains(value, key), |set| set.contains(key))
        };
        let trigger = control.part(TRIGGER);
        let mut can_select_all = false;
        let check = match self.kind {
            ControlKind::Switch => Some(
                value
                    .as_bool()
                    .unwrap_or(self.last_switch && !control.secret),
            ),
            ControlKind::Checkbox => value.as_bool(),
            ControlKind::CheckboxGroup => {
                let surface = tree.interaction_root(control.root);
                let mut members = 0;
                let mut checked = 0;
                let mut available = 0;
                let mut checked_available = 0;
                let mut total = 0;
                let mut checked_all = 0;
                let mut unblocked = 0;
                let mut checked_unblocked = 0;
                for (node, key) in self.items(tree, control) {
                    let selected = usize::from(is_selected(key));
                    total += 1;
                    checked_all += selected;
                    if unblocked_within_group(tree, node, control.root) {
                        unblocked += 1;
                        checked_unblocked += selected;
                    }
                    let editable =
                        ControlAdmission::Semantic(surface).allows(tree, node, Interaction::Edit);
                    if editable {
                        members += 1;
                        checked += selected;
                    }
                    if editable || tree.is_available(node) {
                        available += 1;
                        checked_available += selected;
                    }
                }
                can_select_all = members != 0
                    && trigger.is_some_and(|target| {
                        ControlAdmission::Semantic(surface).allows(tree, target, Interaction::Edit)
                    });
                let (checked, members) = if members != 0 {
                    (checked, members)
                } else if available != 0 {
                    (checked_available, available)
                } else if unblocked != 0 {
                    (checked_unblocked, unblocked)
                } else {
                    (checked_all, total)
                };
                if checked == 0 {
                    Some(false)
                } else if checked == members {
                    Some(true)
                } else {
                    None
                }
            }
            _ => Some(false),
        };
        if self.kind == ControlKind::CheckboxGroup {
            for &(source, glyph) in &self.group_glyphs {
                let checked = if Some(source) == trigger {
                    check
                } else {
                    Some(
                        !self.duplicates.contains(&source)
                            && control.keys.get(&source).is_some_and(is_selected),
                    )
                };
                sync_mark_motion(tree, glyph, source, check_state(checked));
            }
        } else {
            self.project_state(&mut root, check);
        }
        if let Some(key) = items(self, tree, control)
            .find_map(|(node, key)| self.duplicates.contains(&node).then_some(key))
        {
            root.pseudo.insert(P::INVALID);
            let label = match key {
                RowKey::String(value) => value.clone(),
                RowKey::Int(value) => smol_str::format_smolstr!("{value}"),
                RowKey::Uint(value) => smol_str::format_smolstr!("{value}"),
            };
            root.attr("data-duplicate-item-key", label);
        }
        let standalone = self.kind == ControlKind::Button && trigger.is_none();
        if self.kind != ControlKind::Button && trigger != Some(control.root) {
            projector.project(tree, control.spec, control.root, None, root);
        }
        if let Some(trigger) = trigger.or(standalone.then_some(control.root)) {
            let mut activation_keys = self.activation_keys();
            if let Some(wd) = self.wrapped_disclosure
                && wd.accordion
            {
                activation_keys |= roving_keys(wd.orientation);
            }
            if let Some(ws) = self.wrapped_sortable_handle
                && ws.enabled
            {
                if !self.loading || ws.keyboard_dragging {
                    activation_keys |= ControlKeys::SPACE | ControlKeys::ENTER;
                }
                if ws.keyboard_dragging {
                    activation_keys |=
                        ControlKeys::HORIZONTAL | ControlKeys::VERTICAL | ControlKeys::EDGES;
                }
            }
            activation(tree, trigger, FocusMode::All, activation_keys);
            if matches!(
                self.kind,
                ControlKind::Switch | ControlKind::Checkbox | ControlKind::CheckboxGroup
            ) {
                tree.set_strict_pointer_tap(trigger, true);
            }
            let mut projection = Projection {
                pseudo: control.projected_state(),
                ..Default::default()
            };
            self.project_state(&mut projection, check);
            if self.kind == ControlKind::HoldButton {
                let ready = projection.state == Some("ready");
                projection.pseudo.set(P::CHECKED, ready);
                if ready
                    && let Some(prompt) = control
                        .part(HOLD_READY)
                        .and_then(|node| tree.text_content(node))
                    && let Some(label) = tree
                        .authored_semantics(trigger)
                        .and_then(|s| s.label.as_deref())
                {
                    projection.semantics.label =
                        Some(smol_str::format_smolstr!("{}. {label}", prompt.as_str()));
                }
                if let Some(fill) = control.part(HOLD_FILL) {
                    BaseRuntime::project_hold_fill(tree, fill, self.hold_sample().0 as f32);
                }
            }
            let surface = tree.interaction_root(trigger);
            let editable =
                ControlAdmission::Semantic(surface).allows(tree, trigger, Interaction::Edit);
            projection.semantics.actions = activatable(
                !self.loading
                    && match self.kind {
                        ControlKind::HoldButton | ControlKind::Button => {
                            (standalone || control.action_route(trigger, PRESS).is_some())
                                && editable
                        }
                        ControlKind::CheckboxGroup => {
                            can_select_all && control.writable() && !control.waiting_for_receipt()
                        }
                        _ => control.writable(),
                    },
            );
            if self.kind == ControlKind::CheckboxGroup {
                projection
                    .semantics
                    .controls
                    .extend(self.items(tree, control).map(|(node, _)| node));
            }
            let mut rules = control.spec.projections;
            if matches!(self.kind, ControlKind::Button | ControlKind::HoldButton) {
                if let Some(wd) = self.wrapped_disclosure {
                    projection.pseudo.set(P::OPEN, wd.open);
                    if self.kind == ControlKind::Button {
                        projection.state = Some(if wd.open { "open" } else { "closed" });
                    }
                    projection.semantics.controls.extend(wd.content);
                    let disc_disabled = wd.duplicate || wd.locked;
                    projection.semantics.aria_disabled |= disc_disabled;
                    if wd.locked
                        && !tree
                            .authored_semantics(trigger)
                            .is_some_and(|s| s.flags.contains(SemanticsFlags::DISABLED))
                    {
                        projection.semantics.focus_when_disabled = true;
                    }
                    if !self.loading && editable && wd.writable && !disc_disabled {
                        projection.semantics.actions |=
                            A::ACTIVATE | if wd.open { A::COLLAPSE } else { A::EXPAND };
                    }
                    rules = if self.kind == ControlKind::HoldButton {
                        HOLD_BUTTON_WRAPPED_DISCLOSURE_PROJECTIONS
                    } else {
                        BUTTON_WRAPPED_DISCLOSURE_PROJECTIONS
                    };
                } else if let Some(wt) = self.wrapped_toggle_item {
                    projection.pseudo.set(P::INVALID, wt.invalid);
                    if self.kind == ControlKind::Button {
                        projection.pseudo.set(P::CHECKED, wt.checked);
                        projection.state = Some(if wt.checked { "checked" } else { "unchecked" });
                    }
                    projection.attr_bool("data-pressed", wt.checked);
                    projection.semantics.pressed = Some(wt.checked);
                    projection.semantics.position_in_set = Some(wt.position);
                    projection.semantics.size_of_set = Some(wt.set_size);
                    projection.semantics.aria_disabled |= wt.duplicate;
                    if !self.loading && editable && wt.writable && !wt.duplicate {
                        projection.semantics.actions |= A::ACTIVATE;
                    }
                    rules = if self.kind == ControlKind::HoldButton {
                        HOLD_BUTTON_WRAPPED_TOGGLE_PROJECTIONS
                    } else {
                        BUTTON_WRAPPED_TOGGLE_PROJECTIONS
                    };
                } else if let Some(ws) = self.wrapped_sortable_handle {
                    projection.pseudo.set(P::DRAGGING, ws.dragging);
                    tree.set_pseudo_state(trigger, P::DRAGGING, ws.dragging);
                    projection.semantics.pressed = Some(ws.dragging);
                    if ws.dragging {
                        projection.attr_static("data-dragging", "true");
                    }
                    if !self.loading && editable && ws.enabled {
                        projection.semantics.actions |= A::ACTIVATE;
                    }
                    rules = if self.kind == ControlKind::HoldButton {
                        HOLD_BUTTON_WRAPPED_SORTABLE_PROJECTIONS
                    } else {
                        BUTTON_WRAPPED_SORTABLE_PROJECTIONS
                    };
                }
            }
            projector.project_with_rules(
                tree,
                control.spec.kind,
                rules,
                trigger,
                (!standalone).then_some(TRIGGER),
                projection,
            );
        }
        if self.kind == ControlKind::Toolbar {
            return;
        }
        let ordered_set = matches!(
            self.kind,
            ControlKind::RadioGroup | ControlKind::ToggleGroup
        );
        let set_size = if ordered_set {
            self.items(tree, control).count()
        } else {
            0
        };
        let mut position = 0;
        for binding in &control.parts {
            let node = binding.node;
            let part = binding.owner.part;
            if part != ITEM {
                if self.kind == ControlKind::RadioGroup
                    && matches!(part, RADIO_INDICATOR | RADIO_DOT)
                {
                    let enclosing_item =
                        std::iter::successors(tree.parent(node), |&node| tree.parent(node))
                            .take_while(|&node| node != control.root)
                            .find_map(|node| {
                                item_key(self, tree, control, node).map(|key| (node, key))
                            });
                    let duplicate =
                        enclosing_item.is_some_and(|(item, _)| self.duplicates.contains(&item));
                    let checked = enclosing_item.is_some_and(|(item, key)| {
                        !self.duplicates.contains(&item) && is_selected(key)
                    });
                    let authored_invalid = |n: NodeId| {
                        tree.authored_semantics(n)
                            .is_some_and(|s| s.flags.contains(SemanticsFlags::INVALID))
                    };
                    let invalid = control.projected_state().contains(P::INVALID)
                        || !self.duplicates.is_empty()
                        || authored_invalid(control.root)
                        || enclosing_item.is_some_and(|(item, _)| authored_invalid(item));
                    let state = if checked { "checked" } else { "unchecked" };
                    // The indicator border and dot must agree on the first frame.
                    sync_mark_motion(tree, node, node, state);
                    let mut projection = Projection {
                        state: Some(state),
                        ..Default::default()
                    };
                    projection.pseudo.set(P::CHECKED, checked);
                    projection.pseudo.set(P::INVALID, invalid);
                    projection.pseudo.set(P::DISABLED, duplicate);
                    projector.project(tree, control.spec, node, Some(part), projection);
                    continue;
                }
                let state = match (self.kind, part) {
                    (ControlKind::Checkbox, INDICATOR | GLYPH) => match check {
                        Some(true) => "checked",
                        Some(false) => "unchecked",
                        None => "mixed",
                    },
                    (ControlKind::Switch, TRACK | THUMB) => {
                        if check == Some(true) {
                            "on"
                        } else {
                            "off"
                        }
                    }
                    (ControlKind::RadioGroup, INDICATOR | DOT) => {
                        let active =
                            std::iter::successors(tree.parent(node), |&node| tree.parent(node))
                                .take_while(|&node| node != control.root)
                                .find_map(|node| {
                                    item_key(self, tree, control, node).map(|key| (node, key))
                                })
                                .is_some_and(|(node, key)| {
                                    !self.duplicates.contains(&node) && is_selected(key)
                                });
                        if active { "checked" } else { "unchecked" }
                    }
                    _ => continue,
                };
                if matches!(part, THUMB | GLYPH | DOT) {
                    sync_mark_motion(tree, node, node, state);
                }
                projector.project(
                    tree,
                    control.spec,
                    node,
                    Some(part),
                    Projection {
                        state: Some(state),
                        ..Default::default()
                    },
                );
                continue;
            }
            if !self.is_owned_item(tree, control, node) {
                continue;
            }
            let key = control
                .keys
                .get(&node)
                .filter(|_| !self.duplicates.contains(&node));
            let checked = key.is_some_and(is_selected);
            let mut projection = Projection {
                pseudo: control.projected_state(),
                ..Default::default()
            };
            projection.pseudo.set(P::CHECKED, checked);
            projection.state = Some(if checked { "checked" } else { "unchecked" });
            if ordered_set && key.is_some() {
                position += 1;
                projection.semantics.position_in_set = Some(position);
                projection.semantics.size_of_set = Some(set_size);
            }
            if self.kind == ControlKind::ToggleGroup {
                projection.semantics.pressed = Some(checked);
                projection.attr_bool("data-pressed", checked);
                let wrapper = Self::is_display_contents(tree, node);
                tree.set_control_suppress_default_click(node, wrapper);
                if wrapper {
                    tree.set_control_focus_mode(node, None);
                    tree.set_control_activation(node, false);
                    tree.set_control_keys(node, ControlKeys::empty());
                    tree.set_strict_pointer_tap(node, false);
                    projector.project_rules(
                        tree,
                        node,
                        TOGGLE_ITEM_WRAPPER_PROJECTIONS,
                        Some(ITEM),
                        projection,
                    );
                    continue;
                }
            }
            let surface = tree.interaction_root(control.root);
            projection.semantics.actions = activatable(
                key.is_some()
                    && control.writable()
                    && !control.waiting_for_receipt()
                    && ControlAdmission::Semantic(surface).allows(tree, node, Interaction::Edit),
            );
            projection.semantics.aria_disabled = self.duplicates.contains(&node);
            activation(
                tree,
                node,
                if key.is_some() {
                    FocusMode::All
                } else {
                    FocusMode::None
                },
                self.activation_keys(),
            );
            tree.set_strict_pointer_tap(node, key.is_some());
            projector.project(tree, control.spec, node, Some(ITEM), projection);
        }
    }

    pub(super) fn hold_sample(&self) -> (f64, &'static str) {
        self.hold.map_or((0.0, "idle"), |hold| {
            if hold.elapsed == hold.duration {
                (
                    1.0,
                    if matches!(hold.input, HoldInput::Confirm) {
                        "ready"
                    } else {
                        "complete"
                    },
                )
            } else {
                let fraction = (hold.elapsed.as_nanos() as f64 - hold.fractional_decay_ns)
                    / hold.duration.as_nanos() as f64;
                (fraction.min(1.0_f64.next_down()), "holding")
            }
        })
    }

    pub(super) fn project_state(&self, projection: &mut Projection, check: Option<bool>) {
        if self.loading {
            projection.attr_static("data-loading", "true");
            projection.semantics.properties_mut().busy = Some(true);
            projection.semantics.aria_disabled = true;
        }
        match self.kind {
            ControlKind::Switch | ControlKind::Checkbox | ControlKind::CheckboxGroup => {
                projection.pseudo.set(P::CHECKED, check == Some(true));
                projection.pseudo.set(P::INDETERMINATE, check.is_none());
                projection.state = Some(match (self.kind, check) {
                    (ControlKind::Switch, Some(true)) => "on",
                    (ControlKind::Switch, _) => "off",
                    (_, checked) => check_state(checked),
                });
            }
            ControlKind::HoldButton => {
                let (progress, state) = self.hold_sample();
                projection.active = self.hold.is_some();
                projection.state = Some(state);
                projection.attr("data-progress", smol_str::format_smolstr!("{progress}"));
            }
            _ => {}
        }
    }
}

impl BaseRuntime {
    /// Projects a normalized hold sample onto a physical fill, preserving its authored transform.
    pub fn project_hold_fill(tree: &mut UiTree, fill: NodeId, progress: f32) -> bool {
        let progress = if tree.reduced_motion() && progress > 0.0 {
            1.0
        } else {
            progress.clamp(0.0, 1.0)
        };
        let rtl = tree.resolved_layout_direction(fill) == fret_core::Direction::Rtl;
        let mut transform = tree.transform(fill).unwrap_or_default();
        let origin = if rtl { 1.0 } else { 0.0 };
        if transform.scale[0] == progress && transform.origin[0] == origin {
            return true;
        }
        transform.scale[0] = progress;
        transform.origin[0] = origin;
        tree.node_mut(fill)
            .and_then(|mut node| node.set_transform(transform))
            .is_ok()
    }
}
