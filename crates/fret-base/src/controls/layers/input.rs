use crate::controls::ControlAdmission;
use crate::{EditKey, controls::pointer_lease::PointerRoute};

use super::*;

impl<'a> RoutedInput<'a> {
    pub(in crate::runtime) fn pointer_route(&self) -> PointerRoute<'a> {
        PointerRoute::new(self.surface, self.seat, self.pointer_device, self.event)
            .with_target(self.target)
            .with_capture_before(self.capture_token_before, self.gesture_before)
            .with_composing(self.composing)
            .with_cleanup_only(self.cleanup_only)
    }
}

impl BaseRuntime {
    /// Returns whether this route handled the input and whether it dismissed a click-through layer.
    pub(in crate::runtime) fn route_layers(&mut self, input: &mut RoutedInput<'_>) -> (bool, bool) {
        let passive_motion =
            input.cleanup_only && matches!(input.event, InputEvent::PointerMove { .. });
        if matches!(
            input.event,
            InputEvent::Wheel { .. }
                | InputEvent::TrackpadScroll { .. }
                | InputEvent::PointerMove {
                    id: PointerId::Touch(_),
                    ..
                }
        ) && !passive_motion
        {
            self.sync_overlay_layout(input.tree, input.surface);
        } else if !passive_motion {
            self.validate_pending_layer_closes(input.tree, input.surface);
        }
        let attempts = if input.defer_dismissals || passive_motion {
            SmallVec::new()
        } else {
            let mut authored = std::mem::take(&mut self.scratch.layer_authored);
            authored.clear();
            authored.extend(
                input
                    .tree
                    .surface_layers(input.surface)
                    .filter(|layer| {
                        layer.kind == LayerKind::Modal && layer.dismiss_open_target.is_some()
                    })
                    .map(|layer| layer.root),
            );
            let attempts = input.tree.take_matching_dismiss_attempts(|attempt| {
                attempt.surface == input.surface
                    && (!input.cleanup_only || attempt.reason == DismissReason::Blur)
                    && !authored.contains(&attempt.root)
                    && self.part_owner(attempt.root).is_some_and(|owner| {
                        matches!(self.controls[owner.control].behavior, Behavior::Layers(_))
                    })
            });
            authored.clear();
            if self.scratch.layer_authored.capacity() < authored.capacity() {
                self.scratch.layer_authored = authored;
            }
            attempts
        };
        let mut consumed = false;
        let mut click_through_dismissed = false;
        for attempt in attempts {
            if let Some(owner) = self.part_owner(attempt.root) {
                let click_through = input
                    .tree
                    .surface_layers(input.surface)
                    .find(|layer| layer.root == attempt.root)
                    .is_some_and(|layer| layer.click_through_dismiss)
                    && attempt.reason == DismissReason::PointerDownOutside
                    && matches!(input.event, InputEvent::PointerUp { .. })
                    && input
                        .tree
                        .input_activation()
                        .is_some_and(|target| !within(input.tree, target, attempt.root));
                let handled = self.dismiss_layers(input.tree, input.store, owner.control, attempt);
                if click_through {
                    click_through_dismissed |= handled;
                } else {
                    consumed |= handled;
                }
            }
        }
        let seat = input.seat;
        if !input.cleanup_only {
            consumed |= self.route_attached_context(input, seat);
        }
        let mut ids = std::mem::take(&mut self.scratch.layer_route);
        ids.clear();
        ids.extend(self.timed.iter().copied().filter(|&id| {
            let control = &self.controls[id];
            matches!(&control.behavior, Behavior::Layers(layers) if layers.hover_kind())
                && input.tree.interaction_root(control.root) == input.surface
        }));
        for layer in input.tree.layers().paint_order_in(input.surface) {
            if let Some(owner) = self.part_owner(layer.root)
                && matches!(&self.controls[owner.control].behavior, Behavior::Layers(layers)
                    if layers.hover_kind() || layers.kind == ControlKind::Popover || layers.swipe.is_some())
                && !ids.contains(&owner.control)
            {
                ids.push(owner.control);
            }
        }
        for &id in &self.index.anchored_overlays {
            let control = &self.controls[id];
            if matches!(&control.behavior, Behavior::Layers(layers)
                if (layers.hover.interested() || layers.hover.suppressed)
                    && !layers.presented(input.tree)
                    && self.floating.surface(input.tree, control.root, layers.content) == input.surface)
                && !ids.contains(&id)
            {
                ids.push(id);
            }
        }
        for target in [
            input.target,
            input.before,
            input.tree.focused_for_seat(seat),
        ]
        .into_iter()
        .flatten()
        {
            for node in std::iter::successors(Some(target), |&node| input.tree.parent(node)) {
                for id in self
                    .part_owner(node)
                    .map(|owner| owner.control)
                    .into_iter()
                    .chain(self.part_decorators(node).iter().copied())
                {
                    if matches!(self.controls[id].behavior, Behavior::Layers(_))
                        && !ids.contains(&id)
                    {
                        ids.push(id);
                    }
                }
            }
        }
        let mut hover_ids = std::mem::take(&mut self.scratch.layer_hover_route);
        hover_ids.clear();
        let mut locked_parents: SmallVec<[NodeId; 2]> = SmallVec::new();
        let nearest_tooltip = input
            .target
            .and_then(|target| self.nearest_tooltip(input.tree, target));
        let now = self.timed.now(input.tree);
        for &id in &ids {
            let control = &mut self.controls[id];
            let generation = control.generation;
            let trigger = control.part(TRIGGER);
            let content = control.part(CONTENT);
            let Behavior::Layers(layers) = &mut control.behavior else {
                continue;
            };
            // Observe departures and bridge crossings on motion routed to the engine.
            if passive_motion && !layers.hover_kind() {
                continue;
            }
            if layers.at_edge() {
                consumed |= self.route_drawer_swipe(input, id, now);
            } else if layers.hover_kind()
                && self
                    .floating
                    .surface(input.tree, control.root, layers.content)
                    == input.surface
                && let (Some(trigger), Some(content)) = (trigger, content)
            {
                let presented = layers.presented(input.tree);
                let hover = &mut layers.hover;
                let interested = hover.interested();
                let was_suppressed = hover.suppressed;
                hover.sample(input.tree, input.surface);
                if let InputEvent::PointerMove { id, .. } = *input.event
                    && hover.close_deadline.is_some_and(|deadline| now < deadline)
                    && let Some(opening) = self.floating.opening(input.tree, content)
                {
                    input
                        .tree
                        .resume_floating_hover(opening, (input.pointer_device, id));
                }
                hover.update_pointer(
                    input,
                    (trigger, content),
                    layers.kind != ControlKind::Tooltip || nearest_tooltip == Some(id),
                    !layers.interactive,
                    (now, layers.delay),
                );
                if !matches!(input.event, InputEvent::PointerMove { .. }) {
                    hover.reconcile_interest(
                        input.tree,
                        input.surface,
                        trigger,
                        content,
                        !layers.interactive,
                    );
                }
                let tooltip = layers.kind == ControlKind::Tooltip;
                let instant_lock = match input.event {
                    InputEvent::KeyDown {
                        stroke,
                        repeat: false,
                    } => {
                        stroke.key == fret_core::KeyCode::Modifier
                            && stroke.modifiers.alt
                            && !stroke.modifiers.ctrl
                            && !stroke.modifiers.shift
                            && !stroke.modifiers.meta
                    }
                    InputEvent::PointerDown {
                        button: PointerButton::Middle,
                        ..
                    } => input.target.is_some_and(|hit| {
                        within(input.tree, hit, trigger) || within(input.tree, hit, content)
                    }),
                    _ => false,
                };
                if instant_lock
                    && !input.cleanup_only
                    && presented
                    && layers.lock_delay.is_some()
                    && input.tree.presentation_seat(content) == Some(input.tree.seat_stamp(seat))
                    && hover.hovering(input.tree.seat_stamp(seat), layers.interactive)
                    && hover.lock.lock()
                {
                    hover.progress = 1.0;
                    consumed = true;
                    self.project(input.tree, id);
                    locked_parents.push(content);
                    continue;
                }
                if !input.cleanup_only
                    && presented
                    && hover.lock.locked()
                    && input.tree.presentation_seat(content) == Some(input.tree.seat_stamp(seat))
                    && matches!(input.event, InputEvent::PointerDown { .. })
                    && !input.target.is_some_and(|hit| {
                        within(input.tree, hit, trigger)
                            || input
                                .tree
                                .opening_id(content)
                                .is_some_and(|opening| input.tree.opening_contains(opening, hit))
                    })
                    && let Some(intent) = DismissIntent::new(
                        input.tree,
                        EditOrigin {
                            target: content,
                            surface: input.surface,
                            seat,
                            source: input.source(),
                        },
                        ChangeReason::OutsidePress,
                        generation,
                    )
                {
                    self.request_layer_close(input.tree, input.store, id, content, intent);
                    continue;
                }
                if matches!(input.event, InputEvent::WindowFocus(true)) {
                    hover.suppressed_focus = input
                        .tree
                        .focused_for_seat(seat)
                        .filter(|&focus| within(input.tree, focus, trigger))
                        .map(|_| {
                            (
                                input.tree.seat_stamp(seat),
                                input.tree.focus_revision_for_seat(seat),
                            )
                        });
                }
                if matches!(input.event, InputEvent::WindowFocus(false)) {
                    hover.focus = None;
                } else if !input.composing {
                    hover.focus = hover_focus(
                        input.tree,
                        input.surface,
                        trigger,
                        content,
                        layers.interactive && presented,
                        hover.suppressed_focus,
                    );
                }
                if !hover.interested() {
                    hover.suppressed = false;
                }
                if !input.cleanup_only
                    && tooltip
                    && (input
                        .tree
                        .input_activation()
                        .is_some_and(|target| within(input.tree, target, trigger))
                        || matches!(input.event, InputEvent::PointerDown { .. })
                            && input
                                .target
                                .is_some_and(|target| within(input.tree, target, trigger)))
                {
                    hover.clear_dwell();
                    hover.suppressed = true;
                    hover.suppressed_focus = hover
                        .focus
                        .map(|stamp| (stamp, input.tree.focus_revision_for_seat(stamp.seat)));
                    if let Some(intent) = DismissIntent::new(
                        input.tree,
                        EditOrigin {
                            target: content,
                            surface: input.surface,
                            seat,
                            source: input.source(),
                        },
                        ChangeReason::TriggerToggle,
                        control.generation,
                    ) {
                        self.request_layer_close(input.tree, input.store, id, trigger, intent);
                    }
                    self.project(input.tree, id);
                    continue;
                }
                if !input.cleanup_only {
                    hover_ids.push((hover.interested(), id));
                } else if interested != hover.interested()
                    || was_suppressed != hover.suppressed
                    || passive_motion && hover.interested()
                {
                    self.project(input.tree, id);
                }
            }
        }
        hover_ids.sort_unstable();
        for &(_, id) in &hover_ids {
            self.drive_hover(input.tree, input.store, id, input.surface);
        }
        for parent_content in locked_parents {
            self.wake_hover_children_for_locked_parent(
                input.tree,
                Some(input.store),
                input.surface,
                parent_content,
            );
        }
        ids.clear();
        if self.scratch.layer_route.capacity() < ids.capacity() {
            self.scratch.layer_route = ids;
        }
        hover_ids.clear();
        if self.scratch.layer_hover_route.capacity() < hover_ids.capacity() {
            self.scratch.layer_hover_route = hover_ids;
        }
        (consumed, click_through_dismissed)
    }

    fn route_drawer_swipe(
        &mut self,
        input: &mut RoutedInput<'_>,
        id: ControlId,
        now: Duration,
    ) -> bool {
        let control = &self.controls[id];
        let Behavior::Layers(layers) = &control.behavior else {
            return false;
        };
        let Some(content) = control.part(CONTENT) else {
            return false;
        };
        let direction = SwipeDirection::from(layers.placement.side);
        let threshold = layers.swipe_threshold;
        let previous = layers.swipe;
        if previous.is_some_and(|swipe| !layers.swipe_is_current(input.tree, swipe, Some(content)))
        {
            self.project(input.tree, id);
            return false;
        }
        if previous.is_none() {
            if !layers.swipe_enabled
                || layers.release.is_some()
                || !layer_live(input.tree, content)
                || input.tree.layer_dismissal_blocked(input.surface, content)
            {
                return false;
            }
            let touch = matches!(
                input.event,
                InputEvent::PointerDown {
                    id: PointerId::Touch(_),
                    ..
                }
            );
            let owner = if layers.handle_only {
                let Some(handle) = control
                    .part(HANDLE)
                    .filter(|&handle| within(input.tree, handle, content))
                else {
                    return false;
                };
                if !input
                    .target
                    .is_some_and(|target| within(input.tree, target, handle))
                {
                    return false;
                }
                handle
            } else {
                control
                    .part(HANDLE)
                    .filter(|&handle| {
                        within(input.tree, handle, content)
                            && (!touch
                                || input
                                    .target
                                    .is_some_and(|target| within(input.tree, target, handle)))
                    })
                    .unwrap_or(content)
            };
            if let Some(swipe) = self.begin_drawer_swipe(input, id, content, owner, direction, now)
                && let Behavior::Layers(layers) = &mut self.controls[id].behavior
            {
                layers.swipe = Some(swipe);
                layers.recovery = None;
                self.project(input.tree, id);
            }
            return false;
        }
        let owner = previous.map(Swipe::owner).unwrap_or(content);
        let Behavior::Layers(layers) = &mut self.controls[id].behavior else {
            return false;
        };
        let result = route_swipe(
            input,
            &mut layers.swipe,
            owner,
            direction,
            threshold,
            owner == content,
            now,
        );
        if layers.swipe.is_some_and(|swipe| swipe.claimed)
            && let Some(clip) = &mut layers.snap_clip
        {
            clip.clear_viewport_cap(input.tree);
        }
        let Some(release) = result.release else {
            if result.changed {
                self.project(input.tree, id);
            }
            return result.consumed;
        };
        if !release.dismissed {
            self.settle_drawer_snap(input.tree, id, release);
            self.project(input.tree, id);
            return result.consumed;
        }
        layers.release = Some(release);
        self.project(input.tree, id);
        let close = DismissIntent::new(
            input.tree,
            EditOrigin {
                target: content,
                surface: release.lease.surface(),
                seat: release.lease.seat(),
                source: release.lease.pointer().source(),
            },
            ChangeReason::Drag,
            self.controls[id].generation,
        );
        let proposed = close.is_some_and(|intent| {
            matches!(
                self.request_layer_close(input.tree, input.store, id, owner, intent),
                LayerDismiss::Proposed(_)
            )
        });
        if !proposed {
            if let Behavior::Layers(layers) = &mut self.controls[id].behavior {
                let release = layers.release.take();
                layers.recover_swipe(input.tree, release);
            }
            self.project(input.tree, id);
        }
        result.consumed
    }

    pub(in crate::runtime) fn activate_attached_popover(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        origin: EditOrigin,
    ) -> Option<EditKey> {
        let (anchor, id) = std::iter::successors(Some(origin.target), |&node| tree.parent(node))
            .find_map(|anchor| {
                self.part_decorators(anchor).iter().copied().find_map(|id| {
                    let control = &self.controls[id];
                    (control.spec.kind == ControlKind::Popover && control.decorator_route.is_none())
                        .then_some((anchor, id))
                })
            })?;
        self.activate_layers(
            tree,
            store,
            id,
            EditOrigin {
                target: anchor,
                ..origin
            },
        )
    }

    pub(in crate::runtime) fn activate_wrapped_layer_part_detailed(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        origin: EditOrigin,
    ) -> (bool, Option<EditKey>) {
        let mut cursor = tree.parent(origin.target);
        let mut hit = None;
        let mut collection_hit = None;
        while let Some(node) = cursor {
            if let Some(owner) = self.part_owner(node) {
                let behavior = &self.controls[owner.control].behavior;
                if let Behavior::Layers(layers) = behavior {
                    if owner.part == CLOSE
                        && Layers::is_display_contents(tree, node)
                        && layers.presented(tree)
                        && layers
                            .content
                            .is_some_and(|content| within(tree, origin.target, content))
                    {
                        hit = Some(owner.control);
                        break;
                    }
                    if owner.part == TRIGGER
                        && !layers.hover_kind()
                        && layers.wrapped_trigger.is_some_and(|wrapped| {
                            wrapped.node() == origin.target && wrapped.is_live_in(tree)
                        })
                    {
                        hit = Some(owner.control);
                        break;
                    }
                } else if let Behavior::Collection(collection) = behavior
                    && collection.is_palette()
                {
                    if owner.part == CLOSE
                        && Layers::is_display_contents(tree, node)
                        && collection.is_open_presented()
                        && collection
                            .content_node()
                            .is_some_and(|content| within(tree, origin.target, content))
                    {
                        collection_hit = Some((owner.control, node));
                        break;
                    }
                    if owner.part == TRIGGER
                        && collection.wrapped_trigger().is_some_and(|wrapped| {
                            wrapped.node() == origin.target && wrapped.is_live_in(tree)
                        })
                    {
                        collection_hit = Some((owner.control, node));
                        break;
                    }
                }
            }
            if tree.layers().is_layer_root(node) {
                break;
            }
            cursor = tree.parent(node);
        }
        if let Some((id, part_node)) = collection_hit {
            let dispatch = self.activate_collection(
                tree,
                store,
                id,
                EditOrigin {
                    target: part_node,
                    ..origin
                },
                false,
                fret_core::Modifiers::default(),
            );
            return (dispatch.handled, dispatch.edit_key);
        }
        let Some(id) = hit else {
            return (false, None);
        };
        self.activate_layers_detailed(tree, store, id, origin)
    }

    pub(in crate::runtime) fn has_wrapped_layer_action(
        &self,
        tree: &UiTree,
        target: NodeId,
    ) -> bool {
        let mut cursor = tree.parent(target);
        while let Some(node) = cursor {
            if let Some(owner) = self.part_owner(node)
                && let Behavior::Layers(layers) = &self.controls[owner.control].behavior
            {
                let layer = &self.controls[owner.control];
                if owner.part == CLOSE
                    && Layers::is_display_contents(tree, node)
                    && layers.presented(tree)
                    && !layers.delegate_close
                    && layers
                        .content
                        .is_some_and(|content| within(tree, target, content))
                    && !tree
                        .semantic_flags(layer.root)
                        .intersects(Flags::HIDDEN | Flags::DISABLED)
                {
                    let content_delegates = !layer.value_state.secret
                        && layers
                            .content
                            .is_some_and(|c| layers.has_exit_event(tree, c, &EventKind::Dismiss));
                    return (layer.writable() && !layers.delegate_dismiss) || content_delegates;
                }
                if owner.part == TRIGGER
                    && !layers.hover_kind()
                    && layers
                        .wrapped_trigger
                        .is_some_and(|wrapped| wrapped.node() == target && wrapped.is_live_in(tree))
                    && !tree
                        .semantic_flags(layer.root)
                        .intersects(Flags::HIDDEN | Flags::DISABLED)
                {
                    if layers.requested_open {
                        let content_delegates = !layer.value_state.secret
                            && layers.content.is_some_and(|c| {
                                layers.has_exit_event(tree, c, &EventKind::Dismiss)
                            });
                        return layers.presented(tree)
                            && ((layer.writable() && !layers.delegate_dismiss)
                                || content_delegates);
                    }
                    return !layers.delegate_open && layer.writable();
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
                    if owner.part == CLOSE
                        && Layers::is_display_contents(tree, node)
                        && collection.is_open_presented()
                        && collection
                            .content_node()
                            .is_some_and(|content| within(tree, target, content))
                    {
                        return true;
                    }
                    if owner.part == TRIGGER
                        && collection.wrapped_trigger().is_some_and(|wrapped| {
                            wrapped.node() == target && wrapped.is_live_in(tree)
                        })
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

    fn route_attached_context(&mut self, input: &mut RoutedInput<'_>, seat: SeatId) -> bool {
        if !input.physical_pointer
            || !matches!(
                input.event,
                InputEvent::PointerDown {
                    button: PointerButton::Secondary,
                    ..
                }
            )
        {
            return false;
        }
        let Some((target, id)) =
            std::iter::successors(input.target, |&node| input.tree.parent(node)).find_map(|node| {
                self.part_decorators(node).iter().copied().find_map(|id| {
                    let control = &self.controls[id];
                    (control.spec.kind == ControlKind::Popover
                        && control.decorator_route.as_deref() == Some("context"))
                    .then_some((node, id))
                })
            })
        else {
            return false;
        };
        if !ControlAdmission::Routed(input.surface, seat).allows(
            input.tree,
            target,
            Interaction::Activate,
        ) {
            return false;
        }
        let source = input.source();
        self.write_layer(
            input.tree,
            input.store,
            LayerWrite {
                id,
                target,
                surface: input.surface,
                seat,
                source,
                open: true,
                allow_unavailable: false,
                dismiss: None,
                reason: fret_core::ChangeReason::TriggerToggle,
            },
        )
        .is_some()
    }
}
