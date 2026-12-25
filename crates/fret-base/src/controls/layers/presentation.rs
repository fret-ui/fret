use fret_core::{
    FocusMode,
    behaviors::{Layer, PlacementAdjustments, PlacementSize, PlacementTarget},
    input::ControlKeys,
};
use fret_data::patch::SubtreeBindings;

use crate::{
    OverlayOpenState,
    overlay::{self, FloatingRequest},
    projector::activation,
};

use super::{
    projection::{SubtreeVisit, find_in_subtree},
    *,
};
use crate::overlay::DismissalInvalidation;

fn has_deliverable_exit_event(
    layers: &Layers,
    tree: &UiTree,
    store: Option<&DataStore>,
    node: NodeId,
    event: &EventKind,
) -> bool {
    if let Some(store) = store {
        if tree.authored_handler(node, event).is_some() {
            store.has_deliverable_event(tree, node, event)
        } else {
            tree.has_node_event(node, event)
        }
    } else {
        layers.has_exit_event(tree, node, event)
    }
}

fn modal_close_editable(tree: &UiTree, node: NodeId, content: NodeId) -> bool {
    tree.interaction_mount_live(node)
        && std::iter::successors(Some(node), |&current| tree.parent(current)).all(|current| {
            let state = tree.pseudo_state(current);
            !state.intersects(P::DISABLED | P::READ_ONLY | P::EXITING)
                && !tree
                    .semantic_flags(current)
                    .intersects(Flags::DISABLED | Flags::READ_ONLY)
                && (current == content
                    || !tree.layers().is_layer_root(current)
                    || tree.eligibility(current).is_a11y_projected())
        })
}

impl Layers {
    pub(super) fn presented(&self, tree: &UiTree) -> bool {
        self.content.is_some_and(|node| layer_live(tree, node))
    }

    pub(in crate::runtime) fn sync_modal_exit_bindings(
        &self,
        tree: &UiTree,
        parts: &[crate::PartBinding],
        mount: crate::runtime::ControlMount<'_>,
        store: &mut DataStore,
    ) {
        if self.modal()
            && let Some(content) = self.content
        {
            // An exit's wrapper or wrapped close button can become available while the modal is parked.
            let has_close_wrapper = parts
                .iter()
                .any(|part| part.owner.part == CLOSE && Self::is_display_contents(tree, part.node));
            let policy = if self.requested_open
                && !self.has_exit
                && (!self.exit_handlers.is_empty() || has_close_wrapper)
            {
                SubtreeBindings::KeepActive
            } else {
                SubtreeBindings::FollowVisibility
            };
            mount.set_subtree_bindings(store, content, policy);
        }
    }

    fn spec(
        &self,
        tree: &UiTree,
        content: NodeId,
        opener: Option<NodeId>,
        placement_anchor: Option<NodeId>,
        safe: Option<NodeId>,
    ) -> Layer {
        let kind = match self.kind {
            ControlKind::Tooltip => LayerKind::Tooltip,
            ControlKind::HoverCard => LayerKind::HoverCard,
            ControlKind::Popover => LayerKind::Popover,
            ControlKind::Dialog if !self.modal() => LayerKind::Popover,
            _ => LayerKind::Modal,
        };
        let mut placement = self.placement;
        let swipe_offset = self.swipe_offset();
        let target = if self.at_edge() {
            if let Some([width, height]) = self.edge_viewport {
                let offset = swipe_offset.unwrap_or(0.0);
                let point = match placement.side {
                    PlacementSide::Above => [width * 0.5, offset],
                    PlacementSide::Below => [width * 0.5, height + offset],
                    PlacementSide::Left => [offset, height * 0.5],
                    PlacementSide::Right => [width + offset, height * 0.5],
                };
                if offset != 0.0 {
                    placement.adjustments.remove(match placement.side {
                        PlacementSide::Above | PlacementSide::Below => {
                            PlacementAdjustments::SLIDE_Y
                        }
                        PlacementSide::Left | PlacementSide::Right => PlacementAdjustments::SLIDE_X,
                    });
                }
                placement.side = opposite(placement.side);
                placement.align = PlacementAlign::Center;
                placement
                    .adjustments
                    .remove(PlacementAdjustments::FLIP_X | PlacementAdjustments::FLIP_Y);
                PlacementTarget::Point(point)
            } else {
                PlacementTarget::ViewportCenter
            }
        } else if self.modal() || self.kind == ControlKind::Dialog {
            PlacementTarget::ViewportCenter
        } else {
            placement_anchor.map_or(PlacementTarget::ViewportCenter, PlacementTarget::Anchor)
        };
        // Keep the trigger-to-panel gap intact for pointer travel, including
        // non-portal tooltips that inherit the physical layer adjustments.
        if matches!(target, PlacementTarget::Anchor(_)) {
            placement.adjustments.remove(match placement.side {
                PlacementSide::Above | PlacementSide::Below => PlacementAdjustments::SLIDE_Y,
                PlacementSide::Left | PlacementSide::Right => PlacementAdjustments::SLIDE_X,
            });
        }
        let alert = self.alert(tree, content);
        overlay::layer(content, kind).with(|layer| {
            layer.anchor = opener.or(placement_anchor);
            layer.placement_target = Some(target);
            layer.placement = Some(placement);
            layer.initial_focus = (self.kind != ControlKind::Popover || self.auto_focus)
                .then_some(safe)
                .flatten();
            layer.initial_focus_or_root = alert;
            layer.auto_focus = self.kind != ControlKind::Popover || self.auto_focus;
            layer.dismiss_on_focus_outside = self.kind == ControlKind::Popover && self.dismiss_blur;

            layer.occlude = self.interactive;
            layer.safe_corridor = self.hover_kind() || self.interactive && !self.modal();
            crate::overlay::apply_managed_layer_policy(
                layer,
                if kind == LayerKind::Popover {
                    crate::overlay::OverlayDismissMode::ClickThroughOutsidePress
                } else {
                    crate::overlay::OverlayDismissMode::SwallowOutsidePress
                },
            );
            layer.placement_size = match self.kind {
                ControlKind::Tooltip => {
                    PlacementSize::FIT_AVAILABLE_MAIN | PlacementSize::FIT_AVAILABLE_CROSS
                }
                ControlKind::Popover => PlacementSize::FIT_AVAILABLE_MAIN,
                _ => layer.placement_size,
            };
            layer.hide_when_detached = !self.modal() && placement_anchor.is_some();
            layer.dismiss_on_escape = self.dismiss_escape;
            layer.dismiss_on_backdrop = self.dismisses_on_backdrop(alert);
            layer.dismiss_on_blur = self.dismiss_blur;
            layer.dismiss_on_wheel = !alert && self.dismiss_wheel;
            if self.sloppy_outside_press {
                layer.outside_press = fret_core::behaviors::OutsidePressPolicy::Sloppy;
            }
            if self.modal() {
                layer.scrim_color = self.scrim;
                layer.backdrop_blur = self.scrim_blur;
                if let Some(offset) = swipe_offset
                    && let Some(extent) = self.swipe_extent(tree, content)
                {
                    let direction = SwipeDirection::from(self.placement.side);
                    let progress = offset * direction.sign() / extent;
                    layer.scrim_opacity = 1.0 - progress.clamp(0.0, 1.0);
                }
            }
        })
    }
}

impl BaseRuntime {
    pub(super) fn wrapped_close_button_control(&self, node: NodeId) -> Option<ControlId> {
        let id = self
            .part_owner(node)
            .filter(|owner| owner.part == TRIGGER)
            .map(|owner| owner.control)
            .or_else(|| self.control(node))?;
        let control = self.controls.get(id)?;
        match control.spec.kind {
            ControlKind::Button => {
                (control.part(TRIGGER).unwrap_or(control.root) == node).then_some(id)
            }
            ControlKind::HoldButton => (control.part(TRIGGER) == Some(node)).then_some(id),
            _ => None,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "SSOT modal exit predicate shared across sync, layout, and reconcile paths"
    )]
    pub(super) fn has_activatable_wrapped_close(
        &self,
        tree: &UiTree,
        store: Option<&DataStore>,
        id: ControlId,
        wrapper: NodeId,
        content: NodeId,
        writable: bool,
        content_delegates: bool,
    ) -> bool {
        let Some(control) = self.controls.get(id) else {
            return false;
        };
        let Behavior::Layers(layers) = &control.behavior else {
            return false;
        };
        let direct_close =
            !layers.delegate_close && ((writable && !layers.delegate_dismiss) || content_delegates);
        let press_event = EventKind::named("press");
        find_in_subtree(tree, wrapper, |node| {
            if tree.layers().is_layer_root(node) {
                return SubtreeVisit::SkipChildren;
            }
            if !interactive_modal_close(tree, node, content)
                || tree.focus_mode(node) == FocusMode::None
            {
                return SubtreeVisit::Descend;
            }
            if let Some(btn_id) = self.wrapped_close_button_control(node) {
                let btn = &self.controls[btn_id];
                let Behavior::Choices(choices) = &btn.behavior else {
                    return SubtreeVisit::Descend;
                };
                if choices.is_loading() || !modal_close_editable(tree, node, content) {
                    return SubtreeVisit::Descend;
                }
                let has_press = [node, btn.root].into_iter().any(|handler_node| {
                    has_deliverable_exit_event(layers, tree, store, handler_node, &press_event)
                });
                if direct_close || has_press {
                    return SubtreeVisit::Found(());
                }
                return SubtreeVisit::Descend;
            }
            if self.control(node).is_none()
                && self.part_owner(node).is_none()
                && (direct_close
                    || has_deliverable_exit_event(layers, tree, store, node, &EventKind::Click))
            {
                return SubtreeVisit::Found(());
            }
            SubtreeVisit::Descend
        })
        .is_some()
    }

    pub(super) fn layer_has_exit(
        &self,
        tree: &UiTree,
        store: Option<&DataStore>,
        id: ControlId,
        content: NodeId,
    ) -> bool {
        let Some(control) = self.controls.get(id) else {
            return false;
        };
        let Behavior::Layers(layers) = &control.behavior else {
            return false;
        };
        let writable = control.writable();
        let public = !control.value_state.secret;
        if !layers.modal() || writable && !layers.delegate_dismiss {
            return true;
        }
        let delegates =
            public && has_deliverable_exit_event(layers, tree, store, content, &EventKind::Dismiss);
        if delegates
            && (layers.swipe_enabled
                || layers.dismiss_escape
                || layers.dismisses_on_backdrop(layers.alert(tree, content)))
        {
            return true;
        }
        control.parts.iter().any(|binding| {
            if binding.owner.part == CLOSE && Layers::is_display_contents(tree, binding.node) {
                self.has_activatable_wrapped_close(
                    tree,
                    store,
                    id,
                    binding.node,
                    content,
                    writable,
                    delegates,
                )
            } else {
                matches!(binding.owner.part, CLOSE | AUTHORED_CLOSE | SAFE_ACTION)
                    && (has_deliverable_exit_event(
                        layers,
                        tree,
                        store,
                        binding.node,
                        &EventKind::Click,
                    ) || delegates
                        && !layers.delegate_close
                        && matches!(binding.owner.part, CLOSE | SAFE_ACTION))
                    && interactive_modal_close(tree, binding.node, content)
            }
        })
    }

    pub(in crate::runtime) fn layer_modal_exit_changed(
        &self,
        tree: &UiTree,
        store: Option<&DataStore>,
        id: ControlId,
    ) -> bool {
        let Some(control) = self.controls.get(id) else {
            return false;
        };
        let Behavior::Layers(layers) = &control.behavior else {
            return false;
        };
        layers.modal()
            && layers.requested_open
            && layers.content.is_some_and(|content| {
                layers.has_exit != self.layer_has_exit(tree, store, id, content)
            })
    }

    pub(in crate::runtime) fn configure_layer_parts(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        mount: crate::runtime::ControlMount<'_>,
        id: ControlId,
    ) -> bool {
        let mut next_exit_handlers: SmallVec<[(NodeId, u64); 4]> = SmallVec::new();
        {
            let control = &self.controls[id];
            let press_event = EventKind::named("press");
            for part in &control.parts {
                if part.owner.part == CLOSE && Layers::is_display_contents(tree, part.node) {
                    let _ = find_in_subtree::<()>(tree, part.node, |node| {
                        if tree.layers().is_layer_root(node) {
                            return SubtreeVisit::SkipChildren;
                        }
                        if let Some(btn_id) = self.wrapped_close_button_control(node) {
                            let btn_root = self.controls[btn_id].root;
                            for handler_node in [node, btn_root] {
                                if store.has_deliverable_event(tree, handler_node, &press_event)
                                    && let Some(handler) =
                                        tree.authored_handler(handler_node, &press_event)
                                    && !next_exit_handlers.contains(&(handler_node, handler))
                                {
                                    next_exit_handlers.push((handler_node, handler));
                                }
                            }
                        } else if self.control(node).is_none()
                            && self.part_owner(node).is_none()
                            && store.has_deliverable_event(tree, node, &EventKind::Click)
                            && let Some(handler) = tree.authored_handler(node, &EventKind::Click)
                            && !next_exit_handlers.contains(&(node, handler))
                        {
                            next_exit_handlers.push((node, handler));
                        }
                        SubtreeVisit::Descend
                    });
                    continue;
                }
                let event = match part.owner.part {
                    CONTENT => EventKind::Dismiss,
                    CLOSE | AUTHORED_CLOSE | SAFE_ACTION => EventKind::Click,
                    _ => continue,
                };
                if store.has_deliverable_event(tree, part.node, &event)
                    && let Some(handler) = tree.authored_handler(part.node, &event)
                    && !next_exit_handlers.contains(&(part.node, handler))
                {
                    next_exit_handlers.push((part.node, handler));
                }
            }
        }
        let control = &mut self.controls[id];
        let safe_focus = control
            .part(SAFE_ACTION)
            .map(|safe| (safe, mount.active_prop(store, safe, "focus-mode").is_some()));
        let mut exit_handlers_changed = false;
        let mut spring_dwell_changed = false;
        if let Behavior::Layers(layers) = &mut control.behavior {
            let spring = (control.spec.kind == ControlKind::Popover)
                .then(|| mount.active_prop(store, control.root, "spring-load-delay"))
                .flatten()
                .and_then(|value| scalar(&value))
                .and_then(|ms| Duration::try_from_secs_f64(ms / 1000.0).ok())
                .filter(|dwell| !dwell.is_zero());
            spring_dwell_changed = layers.spring_dwell != spring;
            layers.spring_dwell = spring;
            if layers.exit_handlers != next_exit_handlers {
                layers.exit_handlers = next_exit_handlers;
                exit_handlers_changed = true;
            }
            let previous = std::mem::replace(&mut layers.safe_focus, safe_focus);
            if let Some((safe, authored)) = safe_focus {
                if authored {
                    tree.set_control_focus_mode(safe, None);
                    tree.set_control_activation(safe, true);
                } else if safe_focus != previous {
                    activation(tree, safe, FocusMode::All, ControlKeys::empty());
                } else {
                    tree.set_control_activation(safe, true);
                }
            }
        }
        self.sync_spring_target(tree, id, spring_dwell_changed);
        exit_handlers_changed
    }

    fn sync_spring_target(&mut self, tree: &mut UiTree, id: ControlId, force_update: bool) {
        let control = &mut self.controls[id];
        let trigger = control
            .part(TRIGGER)
            .filter(|&node| tree.kind(node).is_some());
        let Behavior::Layers(layers) = &mut control.behavior else {
            return;
        };
        let dwell = layers.spring_dwell;
        let target = dwell.and_then(|_| {
            let node = trigger?;
            if Layers::is_display_contents(tree, node) {
                layers
                    .find_wrapped_trigger(tree, Some(node))
                    .map(|wrapped| wrapped.node)
                    .or(Some(node))
            } else {
                Some(node)
            }
        });
        if layers.spring_target == target && !force_update {
            return;
        }
        if let Some(old) = layers.spring_target.filter(|old| Some(*old) != target) {
            self.spring_loads.remove(&old);
            tree.set_spring_load(old, None);
        }
        layers.spring_target = target;
        if let Some((target, dwell)) = target.zip(dwell) {
            self.spring_loads.insert(target, id);
            tree.set_spring_load(target, Some(fret_core::SpringLoad { dwell }));
        }
    }

    pub(in crate::runtime) fn recheck_enclosing_layer(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: crate::runtime::ControlMount<'_>,
        id: ControlId,
    ) {
        let handlers_changed = self.configure_layer_parts(tree, store, mount, id);
        let needs_project = handlers_changed
            || self.layer_modal_exit_changed(tree, Some(store), id)
            || self.controls.get(id).is_some_and(|control| {
                let Behavior::Layers(layers) = &control.behavior else {
                    return false;
                };
                let trigger = control
                    .part(TRIGGER)
                    .filter(|&node| tree.kind(node).is_some());
                let placement_anchor = layers.placement_anchor(tree, control, trigger);
                let opener = layers.resolved_opener(tree, trigger, placement_anchor);
                let surface = self.floating.surface(tree, control.root, layers.content);
                let rtl = tree
                    .resolved_layout_direction(placement_anchor.or(trigger).unwrap_or(control.root))
                    .is_rtl();
                let placement_changed =
                    layers.requested_open && layers.resolved_placement(rtl) != layers.placement;
                let anchor_changed = layers.requested_open
                    && !layers.modal()
                    && (layers.anchor.is_some_and(|identity| {
                        Some(identity) != placement_anchor.and_then(|node| tree.occupant_id(node))
                    }) || layers.opener.is_some_and(|identity| {
                        Some(identity) != opener.and_then(|node| tree.occupant_id(node))
                    }) || layers.anchor_hidden
                        != placement_anchor
                            .is_some_and(|node| !anchor_visible(tree, surface, node)));
                layers.relation_targets_changed(tree, control)
                    || layers.find_wrapped_trigger(tree, trigger) != layers.wrapped_trigger
                    || placement_changed
                    || anchor_changed
            });
        if needs_project {
            self.project(tree, id);
            if let Behavior::Layers(layers) = &self.controls[id].behavior {
                layers.sync_modal_exit_bindings(tree, &self.controls[id].parts, mount, store);
                self.settle_unavailable_hover(tree, store, id);
            }
        }
    }

    /// Returns accepted open intent and the current presentation of an overlay control.
    pub fn overlay_state(&self, tree: &UiTree, id: ControlId) -> Option<OverlayOpenState> {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return None;
        }
        let Behavior::Layers(layers) = &self.controls.get(id)?.behavior else {
            return None;
        };
        Some(OverlayOpenState {
            requested_open: layers.requested_open,
            presented: layers.presented(tree),
        })
    }

    pub(in crate::runtime) fn sync_layers(&mut self, tree: &mut UiTree, id: ControlId) {
        let control = &self.controls[id];
        if let Behavior::Layers(layers) = &control.behavior
            && let Some(pending) = layers.pending_close.get()
            && control
                .edit_key()
                .is_some_and(|key| pending.matches_key(&key))
        {
            let surface = self.floating.surface(tree, control.root, layers.content);
            let content = control.part(CONTENT);
            let trigger = control
                .part(TRIGGER)
                .filter(|&node| tree.kind(node).is_some());
            let placement_anchor = layers.placement_anchor(tree, control, trigger);
            let opener = layers.resolved_opener(tree, trigger, placement_anchor);
            let anchor_changed = !layers.modal()
                && (layers.anchor != placement_anchor.and_then(|node| tree.occupant_id(node))
                    || layers.trigger != trigger.and_then(|node| tree.occupant_id(node))
                    || layers.opener != opener.and_then(|node| tree.occupant_id(node))
                    || placement_anchor.is_some_and(|node| !anchor_visible(tree, surface, node)));
            let invalidation = pending.invalidation(tree, surface, content, control.generation);
            if layers.content != content
                || anchor_changed
                || invalidation.is_some()
                || tree
                    .semantic_flags(control.root)
                    .intersects(Flags::HIDDEN | Flags::DISABLED)
            {
                self.cancel_layer_close(
                    tree,
                    id,
                    invalidation == Some(DismissalInvalidation::Blocked),
                );
            }
        }
        let blocked = self
            .tooltip_shared_anchor(tree, id)
            .is_some_and(|anchor| self.anchor_has_open_popover(tree, anchor));
        let now = self.timed.now(tree);
        let control = &mut self.controls[id];
        let root = control.root;
        let content = control.part(CONTENT);
        let arrow = control.part(ARROW);
        let handle = control.part(HANDLE).or(content);
        let trigger = control
            .part(TRIGGER)
            .filter(|&node| tree.kind(node).is_some());
        let anchor_part = (control.spec.kind == ControlKind::Popover)
            .then(|| {
                control
                    .part(POPOVER_ANCHOR)
                    .filter(|&node| tree.kind(node).is_some())
            })
            .flatten();
        let placement_anchor_part = anchor_part.or(trigger);
        let safe = control
            .part(SAFE_ACTION)
            .filter(|&node| content.is_some_and(|content| within(tree, node, content)));
        let mut requested = control.controlled_value().accepted.as_bool() == Some(true);
        let revision = control.revision;
        let generation = control.generation;
        let key = control.edit_key();
        let issue = control.issue.is_some();
        let draft_busy = hover::hover_draft_busy(control);
        let bound = matches!(control.port, crate::ValuePort::TwoWay { .. });
        let Behavior::Layers(layers) = &mut control.behavior else {
            return;
        };
        let placement_anchor = placement_anchor_part.map(|node| {
            layers.resolved_layout_anchor_with(tree, node, Some(node) == trigger, layers.anchor)
        });
        let opener = layers.resolved_opener(tree, trigger, placement_anchor);
        layers.resolve_placement(
            tree.resolved_layout_direction(placement_anchor.or(trigger).unwrap_or(root))
                .is_rtl(),
        );
        let was_presented = layers
            .content
            .and_then(|node| self.floating.expected_opening(node))
            .is_some();
        let was_requested = layers.requested_open;
        layers.reconcile_swipe(tree, content, now);
        if layers.content != content {
            if let Some(previous) = layers.content {
                tree.set_control_description_anchor(previous, None);
                self.floating.unregister(tree, previous);
            }
            layers.content = content;
            layers.reset_swipe(tree);
            if !layers.close_delay.is_zero() {
                layers.hover = Hover::default();
            }
        }
        let Some(content) = content else {
            layers.projected_title = None;
            layers.projected_description = None;
            self.anchored_overlays.remove(&id);
            self.timed.remove(&id);
            self.sync_wrapped_trigger(tree, id);
            self.sync_spring_target(tree, id, false);
            return;
        };
        let surface = self.floating.surface(tree, root, layers.content);
        if layers.at_edge() {
            layers.edge_viewport = edge_viewport(tree, surface);
        }
        let trigger_identity = trigger.and_then(|node| tree.occupant_id(node));
        let anchor_identity = placement_anchor.and_then(|node| tree.occupant_id(node));
        let opener_identity = opener.and_then(|node| tree.occupant_id(node));
        let has_anchor = trigger.is_some() || placement_anchor.is_some();
        let live = tree.layer_surface(content) == Some(surface) && layer_live(tree, content);
        if let Some(pending) = layers
            .pending_close
            .take_if(|pending| issue || !live || !key.is_some_and(|key| pending.matches_key(&key)))
        {
            let accepted = key.is_none() && !requested && !issue;
            let accept = accepted
                && pending
                    .invalidation(tree, surface, Some(content), generation)
                    .is_none();
            let committed = pending
                .payload
                .dismissal
                .settle(tree, surface, generation, accept);
            if committed && let Some(attempt) = pending.payload.dismissal.attempt {
                self.menus.popup_dismissed(attempt);
            }
            if accepted && !committed && live {
                control.value_state.source = pending.payload.previous_source;
                control.value_state.reason = pending.payload.previous_reason;
                layers.guarded_revision = Some(revision);
            }
            if !committed && let Some(release) = layers.release.take() {
                layers.recover_swipe(tree, Some(release));
            }
            if issue && layers.hover_kind() && layers.hover.automatic && !layers.hover.interested()
            {
                layers.hover.close_attempted = true;
            }
        }
        if !requested && let Some(dismissal) = layers.close_readback.take() {
            if dismissal.settle(tree, surface, generation, true) {
                if let Some(attempt) = dismissal.attempt {
                    self.menus.popup_dismissed(attempt);
                }
            } else if live {
                layers.guarded_revision = Some(revision);
            }
        }
        if layers.guarded_revision != Some(revision) {
            layers.guarded_revision = None;
        } else {
            self.delta.retract_close(
                id,
                revision,
                &mut control.value_state.accepted,
                &mut layers.guarded_revision,
            );
            requested = true;
        }
        let live = tree.layer_surface(content) == Some(surface) && layer_live(tree, content);
        if !live
            && self.floating.expected_opening(content).is_some()
            && tree.controlled_portal(content).is_none()
        {
            let previous = self.floating.previous_surface(content);
            let attached = previous.is_some_and(|previous| {
                previous != surface
                    && within(tree, root, previous)
                    && within(tree, previous, surface)
            });
            layers.retired = requested
                && !attached
                && (layers.modal()
                    || layers.trigger != trigger_identity
                    || layers.anchor != anchor_identity
                    || layers.opener != opener_identity);
            self.floating.forget(content);
        }
        if !requested {
            layers.retired = false;
            layers.trigger = None;
            layers.anchor = None;
            layers.opener = None;
            if was_requested || !draft_busy {
                layers.opening_seat = None;
            }
            if was_requested && layers.hover_kind() {
                layers.hover.automatic = false;
                layers.hover.unavailable_close = false;
                layers.hover.suppressed = layers.hover.interested();
                if !layers.close_delay.is_zero() {
                    layers.hover.clear_close_timing();
                }
            }
        } else if !layers.modal()
            && (layers.trigger.is_some() && layers.trigger != trigger_identity
                || layers.anchor.is_some() && layers.anchor != anchor_identity
                || layers.opener.is_some() && layers.opener != opener_identity)
        {
            layers.retired = true;
        }
        if (requested
            || layers.truncation.is_some()
            || layers.hover.waiting_for_group
            || layers.hover.suppressed
            || layers.hover.interested()
            || layers.is_trigger_wrapper(tree, trigger))
            && !layers.retired
            && (layers.modal() || !layers.requires_trigger() || has_anchor)
        {
            self.anchored_overlays.insert(id);
        } else {
            self.anchored_overlays.remove(&id);
        }
        let available = !tree
            .semantic_flags(root)
            .intersects(Flags::HIDDEN | Flags::DISABLED)
            && (layers.modal()
                || trigger.is_none_or(|node| {
                    !tree
                        .semantic_flags(node)
                        .intersects(Flags::HIDDEN | Flags::DISABLED)
                }));
        if !available && layers.hover_kind() && layers.hover.automatic {
            layers.hover.lose_trigger();
        } else if available
            && requested
            && layers.hover.unavailable_close
            && layers.trigger.is_some()
            && layers.trigger == trigger_identity
            && !draft_busy
        {
            layers.hover.unavailable_close = false;
        }
        layers.anchor_hidden = requested
            && !layers.modal()
            && !layers.retired
            && placement_anchor.is_some_and(|node| !anchor_visible(tree, surface, node));
        layers.requested_open = requested;
        for binding in &control.parts {
            match binding.owner.part {
                TRIGGER if layers.is_trigger_wrapper(tree, Some(binding.node)) => {
                    tree.set_control_activation(binding.node, false);
                    tree.set_control_focus_mode(binding.node, None);
                }
                TRIGGER if layers.kind != ControlKind::Tooltip => {
                    activation(tree, binding.node, FocusMode::All, ControlKeys::empty())
                }
                TRIGGER if tree.focus_mode(binding.node) == FocusMode::None => {
                    tree.set_control_focus_mode(binding.node, Some(FocusMode::All));
                }
                CLOSE if Layers::is_display_contents(tree, binding.node) => {
                    tree.set_control_activation(binding.node, false);
                    tree.set_control_focus_mode(binding.node, None);
                }
                CLOSE | AUTHORED_CLOSE => {
                    activation(tree, binding.node, FocusMode::All, ControlKeys::empty());
                }
                _ => {}
            }
        }
        let has_exit = self.layer_has_exit(tree, None, id, content);
        let control = &mut self.controls[id];
        let Behavior::Layers(layers) = &mut control.behavior else {
            return;
        };
        layers.has_exit = has_exit;
        // Placement can advance the layout revision without changing the trigger text.
        // Keep a live opening while waiting for a current text measurement.
        let permitted = layers
            .truncation_allows_presentation(tree, trigger)
            .unwrap_or(live);
        if !permitted {
            layers.hover.clear_dwell();
        }
        if requested
            && !blocked
            && layers.has_exit
            && available
            && !layers.hover.unavailable_close
            && permitted
            && !layers.retired
            && !layers.anchor_hidden
            && (layers.modal() || !layers.requires_trigger() || has_anchor)
        {
            if !live && layers.release.is_some() {
                let release = layers.release.take();
                if tree.pseudo_state(content).contains(P::EXITING) {
                    layers.recover_swipe(tree, release);
                }
            }
            let mut layer = layers.spec(tree, content, opener, placement_anchor, safe);
            layer.arrow = arrow;
            if layers.modal()
                && layers.delegate_open
                && bound
                && layers.has_exit_event(tree, content, &EventKind::Dismiss)
            {
                layer.dismiss_open_target = Some(root);
            }
            let seat = layers.opening_seat.unwrap_or_else(|| {
                self.floating
                    .seat_for_request(tree, content, SeatId::PRIMARY)
            });
            let mut request = FloatingRequest::new(surface, seat, layer);
            request.anchor = layers.cursor_anchor();
            if self.floating.present(tree, request).is_ok() {
                layers.trigger = trigger_identity;
                layers.anchor = anchor_identity;
                layers.opener = opener_identity;
                if !live && layers.hover_kind() {
                    layers.hover.clear_dwell();
                    layers.hover.patient_after = Some(now.saturating_add(PATIENT_CLICK));
                }
            }
        } else {
            let exiting = live && !requested && self.floating.retire(tree, content);
            if !exiting {
                self.floating.park(tree, content);
            }
            cancel_swipe(tree, &mut layers.swipe);
            if !tree.pseudo_state(content).contains(P::EXITING) {
                layers.release = None;
            }
            layers.recovery = None;
        }
        let presented = layers.presented(tree);
        if !layers.requested_open && key.is_none() {
            layers.hover.warm_open = false;
        }
        if was_presented && !presented && layers.hover_kind() {
            if !requested && (layers.kind == ControlKind::Tooltip || layers.close_delay.is_zero()) {
                self.floating.remember_hover_close(
                    tree,
                    (surface, root),
                    layers.kind,
                    &layers.warm_group,
                    (self.timed.hover_elapsed(tree), layers.skip_delay),
                );
            }
            layers.hover.clear_close_timing();
            layers.hover.patient_after = None;
        }
        let touch_target = handle.filter(|_| layers.swipe_enabled && presented);
        if layers.touch_target != touch_target {
            if let Some(node) = layers.touch_target {
                tree.set_touch_drag(node, false);
            }
            if let Some(node) = touch_target {
                tree.set_touch_drag(node, true);
            }
            layers.touch_target = touch_target;
        }
        if layers.recovery.is_some() {
            if self.timed.insert(tree, id, root) {
                tree.request_anim_frame(root);
            } else {
                layers.recovery = None;
            }
        } else {
            if !layers.close_delay.is_zero() {
                if draft_busy && layers.pending_close.get().is_some() {
                    layers.hover.clear_close_timing();
                }
                layers.reconcile_hover_close_deadline(tree, now, draft_busy);
            }
            layers.schedule_hover(&mut self.timed, tree, id, root, now, draft_busy);
        }
        if layers.modal() && presented && !live {
            self.validate_pending_layer_closes(tree, surface);
        }
        let relations = {
            let control = &self.controls[id];
            match &control.behavior {
                Behavior::Layers(layers) => layers.relation_targets(tree, control),
                _ => (None, None),
            }
        };
        if let Behavior::Layers(layers) = &mut self.controls[id].behavior {
            layers.projected_title = relations.0;
            layers.projected_description = relations.1;
        }
        self.sync_wrapped_trigger(tree, id);
        self.sync_spring_target(tree, id, false);
        self.sync_wrapped_close_buttons(tree, id);
        if self.controls[id].spec.kind == ControlKind::Popover
            && self.controls[id].decorator_anchor.is_none()
            && (presented || was_presented)
        {
            self.sync_sibling_tooltips(tree, id);
        }
    }

    /// Reconciles overlay anchors after the surface's scroll or layout geometry changes.
    pub fn sync_overlay_layout(&mut self, tree: &mut UiTree, surface: NodeId) {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return;
        }
        self.validate_pending_layer_closes(tree, surface);
        self.sync_overlay_anchors(tree, Some(surface));
    }

    pub(in crate::runtime) fn sync_overlay_anchors(
        &mut self,
        tree: &mut UiTree,
        surface: Option<NodeId>,
    ) {
        self.sync_layer_hover_interest(tree, surface, true);
        let mut changed = std::mem::take(&mut self.overlay_anchor_scratch);
        changed.clear();
        changed.extend(
            self.anchored_overlays
                .iter()
                .chain(&self.floating.collections)
                .filter_map(|&id| {
                    let control = self.controls.get(id)?;
                    let owner = match &control.behavior {
                        Behavior::Layers(layers) => {
                            self.floating.surface(tree, control.root, layers.content)
                        }
                        _ => tree.interaction_root(control.root),
                    };
                    if surface.is_some_and(|surface| owner != surface) {
                        return None;
                    }
                    let Behavior::Layers(layers) = &control.behavior else {
                        return (self.menu_presence_changed(tree, id)
                            || self.detached_collection(tree, id))
                        .then_some(id);
                    };
                    let trigger = control
                        .part(TRIGGER)
                        .filter(|&node| tree.kind(node).is_some());
                    let placement_anchor = layers.placement_anchor(tree, control, trigger);
                    let opener = layers.resolved_opener(tree, trigger, placement_anchor);
                    let rtl = tree
                        .resolved_layout_direction(
                            placement_anchor.or(trigger).unwrap_or(control.root),
                        )
                        .is_rtl();
                    let placement_changed =
                        layers.requested_open && layers.resolved_placement(rtl) != layers.placement;
                    let opening_changed = layers.content.is_some_and(|node| {
                        self.floating.opening(tree, node) != self.floating.expected_opening(node)
                    });
                    let anchor_changed = layers.requested_open
                        && !layers.modal()
                        && (layers.trigger.is_some_and(|identity| {
                            Some(identity) != trigger.and_then(|node| tree.occupant_id(node))
                        }) || layers.anchor.is_some_and(|identity| {
                            Some(identity)
                                != placement_anchor.and_then(|node| tree.occupant_id(node))
                        }) || layers.opener.is_some_and(|identity| {
                            Some(identity) != opener.and_then(|node| tree.occupant_id(node))
                        }) || layers.anchor_hidden
                            != placement_anchor
                                .is_some_and(|node| !anchor_visible(tree, owner, node)));
                    let snap_extent_changed = layers.swipe_enabled
                        && layers.content.is_some_and(|content| {
                            layer_live(tree, content) && layers.swipe_extent_changed(tree, content)
                        });
                    let edge_viewport_changed = layers.at_edge()
                        && layers.presented(tree)
                        && layers.edge_viewport != edge_viewport(tree, owner);
                    (opening_changed
                        || layers.find_wrapped_trigger(tree, trigger) != layers.wrapped_trigger
                        || self.layer_modal_exit_changed(tree, None, id)
                        || layers.relation_targets_changed(tree, control)
                        || layers.lost_swipe_capture(tree)
                        || snap_extent_changed
                        || edge_viewport_changed
                        || placement_changed
                        || anchor_changed)
                        .then_some(id)
                }),
        );
        for &id in &changed {
            self.project(tree, id);
        }
        changed.clear();
        if self.overlay_anchor_scratch.capacity() < changed.capacity() {
            self.overlay_anchor_scratch = changed;
        }
    }

    pub(super) fn tooltip_shared_anchor(&self, tree: &UiTree, id: ControlId) -> Option<NodeId> {
        let control = self.controls.get(id)?;
        if control.spec.kind != ControlKind::Tooltip {
            return None;
        }
        if let Some(anchor) = control.decorator_anchor {
            return Some(anchor);
        }
        let Behavior::Layers(layers) = &control.behavior else {
            return None;
        };
        let trigger = control
            .part(TRIGGER)
            .filter(|&node| tree.kind(node).is_some())?;
        if layers.is_trigger_wrapper(tree, Some(trigger)) {
            layers
                .wrapped_trigger
                .filter(|target| target.is_live_in(tree))
                .map(|target| target.node)
                .or_else(|| {
                    layers
                        .find_wrapped_trigger(tree, Some(trigger))
                        .map(|target| target.node)
                })
        } else {
            Some(trigger)
        }
    }

    fn popover_shared_anchor(&self, tree: &UiTree, id: ControlId) -> Option<NodeId> {
        let control = self.controls.get(id)?;
        if control.spec.kind != ControlKind::Popover {
            return None;
        }
        if let Some(anchor) = control.decorator_anchor {
            return Some(anchor);
        }
        let Behavior::Layers(layers) = &control.behavior else {
            return None;
        };
        let trigger = control
            .part(TRIGGER)
            .filter(|&node| tree.kind(node).is_some())?;
        if layers.is_trigger_wrapper(tree, Some(trigger)) {
            layers
                .wrapped_trigger
                .filter(|target| target.is_live_in(tree))
                .map(|target| target.node)
        } else {
            Some(trigger)
        }
    }

    pub(in crate::runtime) fn anchor_has_open_popover(
        &self,
        tree: &UiTree,
        anchor: NodeId,
    ) -> bool {
        let is_open_popover = |id: ControlId| {
            matches!(&self.controls[id].behavior, Behavior::Layers(layers)
                if layers.kind == ControlKind::Popover && layers.presented(tree))
        };
        if self
            .part_decorators(anchor)
            .iter()
            .copied()
            .any(is_open_popover)
        {
            return true;
        }
        if self
            .part_owner(anchor)
            .filter(|owner| owner.part == TRIGGER)
            .is_some_and(|owner| is_open_popover(owner.control))
        {
            return true;
        }
        std::iter::successors(tree.parent(anchor), |&node| tree.parent(node)).any(|node| {
            self.part_owner(node)
                .filter(|owner| owner.part == TRIGGER)
                .is_some_and(|owner| {
                    matches!(&self.controls[owner.control].behavior, Behavior::Layers(layers)
                    if layers.kind == ControlKind::Popover
                        && layers.presented(tree)
                        && layers.wrapped_trigger.is_some_and(|target| {
                            target.node == anchor && target.is_live_in(tree)
                        }))
                })
        })
    }

    pub(in crate::runtime) fn sync_sibling_tooltips(&mut self, tree: &mut UiTree, id: ControlId) {
        let Some(anchor) = self.popover_shared_anchor(tree, id) else {
            return;
        };
        self.sync_sibling_tooltips_for_anchor(tree, anchor);
    }

    fn sync_sibling_tooltips_for_anchor(&mut self, tree: &mut UiTree, anchor: NodeId) {
        let popover_open = self.anchor_has_open_popover(tree, anchor);
        let mut tips: SmallVec<[_; 2]> = self
            .part_decorators(anchor)
            .iter()
            .copied()
            .filter(|&sibling| self.controls[sibling].spec.kind == ControlKind::Tooltip)
            .collect();
        if let Some(owner) = self
            .part_owner(anchor)
            .filter(|owner| owner.part == TRIGGER)
            && self.controls[owner.control].spec.kind == ControlKind::Tooltip
            && !tips.contains(&owner.control)
        {
            tips.push(owner.control);
        }
        for node in std::iter::successors(tree.parent(anchor), |&node| tree.parent(node)) {
            if let Some(owner) = self.part_owner(node).filter(|owner| owner.part == TRIGGER)
                && matches!(&self.controls[owner.control].behavior, Behavior::Layers(layers)
                if layers.kind == ControlKind::Tooltip
                    && layers.wrapped_trigger.is_some_and(|target| {
                        target.node == anchor && target.is_live_in(tree)
                    }))
                && !tips.contains(&owner.control)
            {
                tips.push(owner.control);
            }
        }
        for sibling in tips {
            if !popover_open {
                let needs_project = self.controls.get(sibling).is_some_and(|control| {
                    matches!(&control.behavior, Behavior::Layers(layers)
                        if layers.requested_open && !layers.presented(tree))
                });
                if needs_project {
                    self.project(tree, sibling);
                }
                continue;
            }
            let control = &mut self.controls[sibling];
            let mut changed = false;
            if let Behavior::Layers(layers) = &mut control.behavior {
                let was_presented = layers.presented(tree);
                let had_dwell = layers.hover.has_dwell();
                let was_suppressed = layers.hover.suppressed;
                layers.hover.clear_dwell();
                if layers.hover.interested() {
                    layers.hover.suppressed = true;
                }
                let mut value_changed = false;
                if matches!(control.value_state.port, crate::ValuePort::Local(_))
                    && control.value_state.accepted != UiValue::Bool(false)
                {
                    control.value_state.accepted = UiValue::Bool(false);
                    value_changed = true;
                }
                changed = was_presented
                    || had_dwell
                    || layers.hover.suppressed != was_suppressed
                    || value_changed;
            }
            if changed {
                self.project(tree, sibling);
            }
        }
    }

    pub(in crate::runtime) fn retire_layers(&mut self, tree: &mut UiTree, id: ControlId) {
        self.anchored_overlays.remove(&id);
        let sibling_anchor = self
            .controls
            .get(id)
            .filter(|control| {
                control.spec.kind == ControlKind::Popover
                    && matches!(&control.behavior, Behavior::Layers(layers) if layers.presented(tree))
            })
            .and_then(|_| self.popover_shared_anchor(tree, id));
        let mut wrapped_popup = None;
        if let Behavior::Layers(layers) = &mut self.controls[id].behavior {
            layers.projected_title = None;
            layers.projected_description = None;
            layers.spring_dwell = None;
            layers.anchor = None;
            layers.opener = None;
            let wrapped_trigger = layers.wrapped_trigger.take();
            if layers.kind != ControlKind::Tooltip {
                wrapped_popup = wrapped_trigger;
            }
            if let Some(target) = layers.spring_target.take() {
                self.spring_loads.remove(&target);
                tree.set_spring_load(target, None);
            }
            cancel_swipe(tree, &mut layers.swipe);
            if let Some(node) = layers.touch_target {
                tree.set_touch_drag(node, false);
            }
            if let Some(content) = layers.content {
                tree.set_control_description_anchor(content, None);
                self.floating.unregister(tree, content);
            }
        }
        self.sync_wrapped_close_buttons(tree, id);
        if let Some(target) = wrapped_popup {
            self.clear_wrapped_popup(tree, target);
        }
        if let Some(anchor) = sibling_anchor {
            self.sync_sibling_tooltips_for_anchor(tree, anchor);
        }
        self.timed.remove(&id);
    }
}

pub(super) fn layer_live(tree: &UiTree, node: NodeId) -> bool {
    tree.layer_open_generation(node).is_some()
}

fn edge_viewport(tree: &UiTree, surface: NodeId) -> Option<[f32; 2]> {
    tree.surface_mapping(surface)
        .map(|mapping| mapping.logical_size())
        .or_else(|| {
            tree.bounds(surface)
                .map(|bounds| [bounds.width, bounds.height])
        })
        .filter(|extent| extent.iter().all(|value| *value > 0.0 && value.is_finite()))
}

fn anchor_visible(tree: &UiTree, surface: NodeId, anchor: NodeId) -> bool {
    if tree.interaction_root(anchor) != surface || !tree.is_available(anchor) {
        return false;
    }
    tree.local_bounds(anchor).is_none() || tree.overlay_anchor_bounds(surface, anchor).is_some()
}
