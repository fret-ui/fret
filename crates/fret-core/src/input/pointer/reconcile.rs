use crate::{
    NodeId, RoutingVerdict, SeatId, UiTree,
    behaviors::Interaction,
    input::{
        ButtonState, Capture, ChangeReason, InputDeviceId, InputResponse, PointerButton, PointerId,
        PointerSequenceKey, ReconcileScope, capture::TouchScroll, take_by,
    },
};

use super::{PointerPress, PointerPressKind};

impl UiTree {
    pub(super) fn retain_outside_presses(
        &mut self,
        mut keep: impl FnMut(&Self, &PointerPress) -> bool,
    ) {
        let mut presses = std::mem::take(&mut self.input.outside_presses);
        presses.retain(|press| keep(self, press));
        self.input.outside_presses = presses;
    }

    fn reconcile_middle_presses(&mut self, scope: ReconcileScope) {
        // Dismissal presses are owned by the opening until its dismissal settles.
        self.retain_outside_presses(|tree, press| match press.kind {
            PointerPressKind::Dismiss(_) => true,
            PointerPressKind::Middle { target, .. } => {
                target.is_live_in(tree)
                    && !scope.targets(tree, press.surface)
                    && !scope.rejects_pointer(
                        tree,
                        press.surface,
                        tree.pointer_device_seat(press.device),
                        target.node,
                    )
            }
        });
    }

    pub(in crate::input) fn clear_outside_press(
        &mut self,
        surface: NodeId,
        pointer: PointerId,
        button: PointerButton,
    ) {
        self.retain_outside_presses(|_, press| {
            (press.surface, press.device, press.pointer, press.button)
                != (surface, InputDeviceId::DEFAULT, pointer, button)
                || !matches!(press.kind, PointerPressKind::Dismiss(_))
        });
    }

    pub(crate) fn clear_layer_outside_presses(&mut self, root: NodeId) {
        self.retain_outside_presses(|_, press| {
            !matches!(press.kind, PointerPressKind::Dismiss(dismiss) if dismiss.root == root)
        });
    }

    pub(crate) fn cancel_presses_in(&mut self, root: NodeId) {
        self.cancel_captures(
            |tree, c| c.press.is_some() && tree.is_within(c.spec.target, root),
            ChangeReason::Programmatic,
        );
    }

    pub(crate) fn cancel_edit_captures_in(&mut self, root: NodeId) {
        self.clear_space_press_where(|tree, _, _, target| {
            tree.surface_ancestors(target)
                .any(|ancestor| ancestor == root)
        });
        self.cancel_captures(
            |tree, capture| {
                capture.mode.edits()
                    && tree
                        .surface_ancestors(capture.spec.target)
                        .any(|ancestor| ancestor == root)
            },
            ChangeReason::Programmatic,
        );
        self.prune_visual_press_where(|tree, capture, visual| {
            capture.mode.edits()
                && tree
                    .surface_ancestors(visual.node)
                    .any(|ancestor| ancestor == root)
        });
    }

    /// Cancels the text, pointer-edit capture, and path transactions owned by one node.
    pub fn cancel_node_edits(&mut self, id: NodeId) {
        let _ = self.cancel_text_editing(id);
        self.cancel_captures(
            |_, capture| capture.spec.target == id && capture.mode.edits(),
            ChangeReason::Programmatic,
        );
        self.cancel_path_edits(id);
    }

    pub(super) fn cancel_secondary_gesture(
        &mut self,
        root: NodeId,
        device: InputDeviceId,
        id: PointerId,
    ) -> bool {
        let pointer = self
            .pointer_transfer_for(device, id)
            .filter(|(_, transfer)| transfer.root == root)
            .map(|_| id)
            .or_else(|| {
                self.capture_for(device, id)
                    .filter(|capture| {
                        capture.surface == root
                            && (capture.spec.cancel_on_escape
                                || self
                                    .input
                                    .arena
                                    .active_id(capture.sequence_key())
                                    .is_some_and(|gesture| {
                                        self.input.arena.has_active_hold_candidate(gesture)
                                    }))
                    })
                    .map(|capture| capture.spec.id)
            });
        if let Some(pointer) = pointer {
            self.cancel_pointer_for(device, pointer, ChangeReason::Programmatic);
            self.suppress_for(device, id, PointerButton::Secondary);
        }
        pointer.is_some()
    }

    pub(in crate::input) fn cancel_pointer_for(
        &mut self,
        device: InputDeviceId,
        id: PointerId,
        reason: ChangeReason,
    ) -> InputResponse {
        self.cancel_pointer_routes(device, id, None, reason)
    }

    pub(in crate::input) fn cancel_dispatched_press(
        &mut self,
        root: NodeId,
        key: PointerSequenceKey,
    ) -> InputResponse {
        let response = self.cancel_pointer_routes(
            key.device,
            key.pointer,
            Some(key.button),
            ChangeReason::CaptureLost,
        );
        take_by(&mut self.input.buttons, |press| {
            press.device == key.device
                && press.key == (key.pointer, key.button)
                && press.sequence == Some(key.sequence)
        });
        if key.button == PointerButton::Primary
            && !self.captures().any(|capture| {
                capture.surface == root
                    && capture.device == key.device
                    && capture.spec.id == key.pointer
            })
        {
            self.forget_pointer_in_for_device(root, key.device, key.pointer);
        }
        response
    }

    pub(super) fn cancel_pointer_routes(
        &mut self,
        device: InputDeviceId,
        id: PointerId,
        button: Option<PointerButton>,
        reason: ChangeReason,
    ) -> InputResponse {
        let matches = |held| button.is_none_or(|button| held == button);
        self.retain_outside_presses(|_, press| {
            press.device != device || press.pointer != id || !matches(press.button)
        });
        let capture = self
            .capture_for(device, id)
            .filter(|capture| matches(capture.spec.button));
        if let Some(capture) = capture {
            if reason != ChangeReason::Escape || capture.spec.cancel_on_escape {
                self.cancel_captured_edits(device, id, reason);
            }
            self.set_capture_for(device, id, None);
        }
        if let Some(root) = capture.map(|capture| capture.surface).or_else(|| {
            self.input
                .buttons
                .iter()
                .find(|press| press.device == device && press.key.0 == id && matches(press.key.1))?
                .surface
        }) {
            self.break_pointer_clicks(root, device, id, button);
        }
        let drag = self
            .pointer_transfer_for(device, id)
            .filter(|(_, transfer)| matches(transfer.session.pointer_sequence().button))
            .map(|(id, _)| id)
            .is_some_and(|id| self.cancel_transfer(id));
        self.cancel_sequences_where(|tree, _, sequence| {
            sequence.key.device == device
                && sequence.key.pointer == id
                && matches(sequence.key.button)
                && (capture.is_some_and(|capture| capture.sequence_key() == sequence.key)
                    || tree.is_dispatched_sequence(sequence))
        });
        let target = capture.map(|c| {
            self.retire_button_for(device, id, c.spec.button);
            if let Some(TouchScroll::Active(source)) = c.touch_scroll {
                self.cancel_touch_pan(c.surface, source);
            }
            c.spec.target
        });
        InputResponse::routed(target, drag).with_verdict(RoutingVerdict::CleanupOnly)
    }

    pub(super) fn cancel_captures(
        &mut self,
        matches: impl Fn(&Self, Capture) -> bool,
        reason: ChangeReason,
    ) -> bool {
        let mut released = false;
        while let Some(c) = self
            .input
            .captures
            .iter()
            .map(|entry| entry.route)
            .find(|&c| matches(self, c))
        {
            self.cancel_pointer_for(c.device, c.spec.id, reason);
            released = true;
        }
        released
    }

    pub(in crate::input) fn cancel_mount_pointers(
        &mut self,
        surface: NodeId,
        mount: NodeId,
        seat: SeatId,
    ) -> bool {
        let pinch_cancelled = self.tombstone_pinch_sessions_where(|tree, session| {
            session.surface == surface
                && session.seat.seat == seat
                && session
                    .target
                    .is_some_and(|target| tree.mount_scope(target.node) == Some(mount))
        });
        self.retain_outside_presses(|tree, press| {
            press.surface != surface
                || tree.pointer_device_seat(press.device) != seat
                || match press.kind {
                    PointerPressKind::Dismiss(press) => tree.layer_mount(press.root) != Some(mount),
                    PointerPressKind::Middle { target, .. } => {
                        tree.mount_scope(target.node) != Some(mount)
                    }
                }
        });
        pinch_cancelled
            | self.cancel_captures(
                |tree, capture| {
                    capture.surface == surface
                        && capture.seat.seat == seat
                        && tree.mount_scope(capture.spec.target) == Some(mount)
                },
                ChangeReason::Escape,
            )
            | self.cancel_transfers_where(|tree, transfer| {
                transfer.root == surface
                    && transfer.session.seat() == seat
                    && transfer.session.origin().tree == tree.id()
                    && tree.mount_scope(transfer.session.source()) == Some(mount)
            })
    }

    pub(in crate::input) fn cancel_seat_pointers(&mut self, root: NodeId, seat: SeatId) -> bool {
        let pinch_cancelled = self.tombstone_pinch_sessions_where(|_, session| {
            session.surface == root && session.seat.seat == seat
        });
        self.retain_outside_presses(|tree, press| {
            press.surface != root || tree.pointer_device_seat(press.device) != seat
        });
        pinch_cancelled
            | self.cancel_captures(
                |_, capture| capture.surface == root && capture.seat.seat == seat,
                ChangeReason::Escape,
            )
            | self.cancel_transfers_where(|_, transfer| {
                transfer.root == root && transfer.session.seat() == seat
            })
            | (self.cancel_sequences_where(|_, _, sequence| {
                sequence.surface == root && sequence.seat == seat
            }) != 0)
    }

    pub(crate) fn clear_pointers(&mut self, root: NodeId, escape: bool) -> bool {
        let pinch_cancelled = self.cancel_pinch_sessions(root);
        self.retain_outside_presses(|_, press| press.surface != root);
        let reason = if escape {
            ChangeReason::Escape
        } else {
            ChangeReason::Programmatic
        };
        let mut released = pinch_cancelled
            | self.cancel_captures(|_, capture| capture.surface == root, reason)
            | self.cancel_transfers_where(|_, transfer| transfer.root == root);
        released |= self.cancel_sequences_where(|_, _, sequence| sequence.surface == root) != 0;
        if !escape {
            while let Some(position) = self
                .input
                .pointer_positions
                .iter()
                .find(|p| p.root == root)
                .copied()
            {
                self.forget_pointer_in_for_device(root, position.device, position.id);
            }
            self.clear_hovers(Some(root));
            self.demote_buttons_where(true, |press| press.surface == Some(root));
        }
        released
    }

    pub(crate) fn remove_subtree_input(&mut self, root: NodeId) {
        self.remove_transfer_preview(root);
        if !self.input.arena.strict_taps.is_empty() {
            let mut removed: smallvec::SmallVec<[NodeId; 16]> = smallvec::smallvec![root];
            let mut visits = 0;
            while let Some(node) = removed.pop() {
                self.input.arena.strict_taps.remove(node);
                removed.extend(self.inline_children(node));
                visits += 1;
            }
            self.track_observation(|stats| stats.strict_tap_prune_visits += visits);
        }
        self.cancel_target_input(root, true);
    }

    pub(in crate::input) fn retire_seat_pointers(&mut self, seat: SeatId) {
        let _ = self.tombstone_pinch_sessions_where(|_, session| session.seat.seat == seat);
        let captures: smallvec::SmallVec<[(InputDeviceId, PointerId, PointerButton); 4]> = self
            .captures()
            .filter(|capture| capture.seat.seat == seat)
            .map(|capture| (capture.device, capture.spec.id, capture.spec.button))
            .collect();
        for (device, id, button) in captures {
            let _ = self.cancel_pointer_routes(device, id, Some(button), ChangeReason::CaptureLost);
        }
        self.cancel_transfers_where(|_, transfer| transfer.session.seat() == seat);
        self.retire_seat_drag_sources(seat);
        self.cancel_sequences_where(|_, _, sequence| sequence.seat == seat);
        let outside: smallvec::SmallVec<[(NodeId, InputDeviceId, PointerId, PointerButton); 4]> =
            self.input
                .outside_presses
                .iter()
                .filter(|press| self.pointer_device_seat(press.device) == seat)
                .map(|press| (press.surface, press.device, press.pointer, press.button))
                .collect();
        for (surface, device, pointer, button) in outside {
            self.break_pointer_clicks(surface, device, pointer, Some(button));
            self.retire_button_for(device, pointer, button);
        }
        self.retain_outside_presses(|tree, press| tree.pointer_device_seat(press.device) != seat);
        type LiveButton = (Option<NodeId>, InputDeviceId, PointerId, PointerButton);
        let live_buttons: smallvec::SmallVec<[LiveButton; 4]> = self
            .input
            .buttons
            .iter()
            .filter(|press| {
                self.pointer_device_seat(press.device) == seat
                    && press.state != ButtonState::AwaitRelease
            })
            .map(|press| (press.surface, press.device, press.key.0, press.key.1))
            .collect();
        for (surface, device, pointer, button) in live_buttons {
            if let Some(surface) = surface {
                self.break_pointer_clicks(surface, device, pointer, Some(button));
            }
            self.retire_button_for(device, pointer, button);
        }
    }

    pub(crate) fn reconcile_input_route_policy(&mut self) {
        self.reconcile_live_interactions(ReconcileScope::RoutePolicy);
    }

    pub(crate) fn cancel_unavailable_input(&mut self) {
        self.reconcile_live_interactions(ReconcileScope::Unavailable);
    }

    pub(crate) fn cancel_target_input(&mut self, root: NodeId, subtree: bool) {
        self.reconcile_live_interactions(ReconcileScope::Target { root, subtree });
    }

    /// Revoke live routes, preserving registrations and release suppression records.
    /// Target retirement is structural, even while the retiring node is still eligible.
    fn reconcile_live_interactions(&mut self, scope: ReconcileScope) {
        use ReconcileScope::*;

        // Lifecycle recovery runs before target retirement. Policy changes leave logical
        // focus intact. Only a lost projection needs focus recovery here.
        match scope {
            Unavailable => self.reconcile_unprojectable_focus(),
            Target { root, .. } => self.prune_retired_command_opener(root),
            RoutePolicy => self.invalidate_pointer_geometry(),
        }

        self.reconcile_pinch_sessions(scope, None);
        self.reconcile_middle_presses(scope);

        // A transfer's source belongs to its origin tree. Losing a destination only
        // removes its highlight and spring timer, not a still-valid source lease.
        self.cancel_transfers_where(|tree, transfer| {
            let session = &transfer.session;
            let local = session.origin().tree == tree.id();
            let seat = session.seat();
            let surface_lost = match scope {
                Target { subtree, .. } => subtree && scope.targets(tree, transfer.root),
                Unavailable => !tree.is_available(transfer.root),
                RoutePolicy => {
                    !local
                        && scope.rejects_pointer(
                            tree,
                            transfer.root,
                            seat,
                            transfer.over.map_or(transfer.root, |(node, _)| node),
                        )
                }
            };
            surface_lost
                || local
                    && scope.rejects_pointer(tree, session.origin().root, seat, session.source())
        });
        self.clear_transfer_overs(|tree, transfer, node| {
            scope.rejects_pointer(tree, transfer.root, transfer.session.seat(), node)
        });
        self.retire_drag_sources_where(|tree, surface, seat, source| {
            scope.rejects_pointer(tree, surface, seat, source)
        });
        if let Target {
            root,
            subtree: true,
        } = scope
        {
            self.cancel_gestures_for_node(root, true);
        } else {
            self.revoke_gestures_where(|tree, sequence, owner, foreign| {
                !foreign && scope.rejects_pointer(tree, sequence.surface, sequence.seat, owner.node)
            });
        }

        let invalid_capture = |tree: &Self| {
            tree.captures().find(|capture| match scope {
                Unavailable => !tree.capture_available(*capture),
                RoutePolicy | Target { .. } => scope.rejects_pointer(
                    tree,
                    capture.surface,
                    capture.seat.seat,
                    capture.spec.target,
                ),
            })
        };
        let reason = match scope {
            Target { .. } => ChangeReason::Programmatic,
            RoutePolicy | Unavailable => ChangeReason::CaptureLost,
        };
        while let Some(capture) = invalid_capture(self) {
            // Policy revocation is specific to the owned button. Other buttons can
            // still have independent sequences on the same device and pointer.
            let button = (scope == RoutePolicy).then_some(capture.spec.button);
            self.cancel_pointer_routes(capture.device, capture.spec.id, button, reason);
        }
        self.prune_visual_press_where(|tree, capture, visual| match scope {
            Unavailable => !tree.visual_press_available(capture, visual),
            _ => {
                !visual.is_live_in(tree)
                    || scope.rejects_pointer(tree, capture.surface, capture.seat.seat, visual.node)
            }
        });

        // Retire wheel ownership before stopping individual axes. A retired tail
        // must keep swallowing samples until the physical gesture ends.
        match scope {
            Target { root, subtree } => {
                self.retire_edge_scroll_overrides_in(root, subtree);
                self.retire_wheel_targets_in(root, subtree);
                if subtree {
                    self.cancel_surface_scroll(root);
                } else {
                    self.stop_scroll_motion(root);
                }
            }
            RoutePolicy | Unavailable => {
                self.retire_invalid_edge_scroll_overrides();
                self.retire_unavailable_wheel_targets();
                if scope == Unavailable {
                    self.retire_unavailable_scroll_tracks();
                } else {
                    self.retire_engine_only_scroll_tracks();
                }
            }
        }
        self.reconcile_gamepad_axes(scope);

        // Engine-only Space presses keep a cancelled credential until key-up,
        // including when reparenting changed the policy without a stack edit.
        if matches!(scope, RoutePolicy | Unavailable) {
            self.cancel_engine_only_space_press();
        }
        if scope != RoutePolicy {
            self.clear_space_press_where(|tree, surface, stamp, node| {
                scope.targets(tree, node)
                    || scope == Unavailable
                        && (!tree.is_seat_stamp_live(stamp)
                            || !tree.can_interact_for_seat(
                                surface,
                                stamp.seat,
                                node,
                                Interaction::Edit,
                            ))
            });
        }
        match scope {
            Target { root, .. } => self.cancel_key_chord_in_route(root),
            RoutePolicy | Unavailable => {
                self.prune_key_chord();
            }
        }
        self.reconcile_hover_routes(scope);
        self.reconcile_file_target(scope);
    }

    /// Only unmount and layer dismissal may leave a one-shot handoff on a physical press.
    pub(crate) fn retire_unmounted_captures(&mut self, root: NodeId) {
        loop {
            let Some((capture, token)) = self.captures().find_map(|capture| {
                let token = capture.token?;
                self.is_within(capture.spec.target, root)
                    .then_some((capture, token))
            }) else {
                break;
            };
            let key = capture.sequence_key();
            self.cancel_pointer_for(key.device, key.pointer, ChangeReason::Programmatic);
            if let Some(press) = self.input.buttons.iter_mut().find(|press| {
                press.device == key.device
                    && press.key == (key.pointer, key.button)
                    && press.surface == Some(capture.surface)
                    && press.sequence == Some(key.sequence)
                    && press.state == ButtonState::Suppressed
            }) {
                press.state = ButtonState::Reclaimable {
                    token,
                    visual_press: capture.visual_press,
                };
            }
        }
    }
}
