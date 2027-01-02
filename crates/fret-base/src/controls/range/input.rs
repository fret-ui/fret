use super::*;

impl BaseRuntime {
    pub(in crate::runtime) fn route_range(&mut self, input: &mut RoutedInput<'_>) -> bool {
        let device = input.pointer_device;
        let consumed = match *input.event {
            InputEvent::PointerDown {
                id,
                point,
                button: PointerButton::Primary,
            } => self.begin_range_drag(input, (device, id), point),
            InputEvent::PointerMove { id, point, .. }
                if self.active.range_drags.contains_key(&(device, id)) =>
            {
                let contact = (device, id);
                if self.captured_range_target(input.tree, contact).is_some() {
                    self.move_range_drag(input, contact, point);
                } else {
                    self.finish_range_drag(input, contact, false);
                }
                true
            }
            InputEvent::PointerUp {
                id,
                point,
                button: PointerButton::Primary,
            } if self.active.range_drags.contains_key(&(device, id)) => {
                self.release_range_drag(input, (device, id), point)
            }
            InputEvent::PointerCancel { id }
                if self.active.range_drags.contains_key(&(device, id)) =>
            {
                self.finish_range_drag(input, (device, id), false);
                true
            }
            InputEvent::DoubleTap { .. } => self.reset_split(input),
            InputEvent::Wheel { .. }
            | InputEvent::TrackpadScroll { .. }
            | InputEvent::PointerMove { .. } => {
                self.sync_routed_scrollbars(input);
                false
            }
            _ if !input.composing => self.route_range_key(input),
            _ => false,
        };
        self.cleanup_range_drags(input);
        consumed
    }

    pub(in crate::runtime) fn cleanup_range_drags(&mut self, input: &mut RoutedInput<'_>) {
        let interrupted: SmallVec<[_; 2]> = self
            .active
            .range_drags
            .keys()
            .copied()
            .filter(|&pointer| self.captured_range_target(input.tree, pointer).is_none())
            .collect();
        for pointer in interrupted {
            self.finish_range_drag(input, pointer, false);
        }
    }

    pub(super) fn range_press(
        &self,
        tree: &UiTree,
        store: &DataStore,
        (surface, seat): (NodeId, SeatId),
        raw_hit: NodeId,
        pointer: PointerId,
        point: [f32; 2],
    ) -> Option<(ControlId, RangePress)> {
        let (id, hit) = self.target(tree, raw_hit)?;
        let control = &self.controls[id];
        let Behavior::Range(range) = &control.behavior else {
            return None;
        };
        if range.drag.is_some()
            || control.draft.is_some() && !self.can_replace_rejected_draft(id, seat)
            || !control.can_write(store)
        {
            return None;
        }
        let target = range.pick(tree, control, hit, point, (surface, seat))?;
        let numeric = range.numeric(
            target,
            &control.accepted,
            thumb_editable(tree, control.root, seat),
        )?;
        if numeric.min() >= numeric.max()
            || !ControlAdmission::Routed(surface, seat).allows(tree, target.node, Interaction::Edit)
        {
            return None;
        }
        let geometry = range.geometry(tree, control, target)?;
        let coordinate = geometry.coordinate(tree, target.axis, point)?;
        let split_revision = match &range.model {
            Model::Split(split) => Some(split.revision()),
            _ => None,
        };
        let split = split_revision.is_some();
        let slider_touch =
            matches!(range.model, Model::Slider(_)) && matches!(pointer, PointerId::Touch(_));
        let grab = if split {
            coordinate
        } else if hit == target.node {
            let fraction = if let Model::Slider(slider) = &range.model {
                let fraction = slider.domain.fraction(numeric.value());
                if range.reversed(tree, geometry.node) {
                    1.0 - fraction
                } else {
                    fraction
                }
            } else {
                (numeric.value() - numeric.min()) / (numeric.max() - numeric.min())
            };
            coordinate - geometry.start - geometry.travel * fraction
        } else {
            0.0
        };
        let slop = tree.gesture_slop(pointer);
        let spec = if slider_touch {
            let axis = match target.axis {
                Orientation::Horizontal => DragAxis::Horizontal,
                Orientation::Vertical => DragAxis::Vertical,
            };
            GestureSpec::AxisDrag { axis, slop }
        } else {
            GestureSpec::FreeDrag { slop }
        };
        Some((
            id,
            RangePress {
                hit: tree.occupant_id(raw_hit)?,
                target,
                track: geometry.node,
                base: numeric.value(),
                grab,
                viewport: range
                    .scroll_target(control)
                    .map(|node| (node, tree.semantics_id(node))),
                spec,
                immediate: !split && !slider_touch,
                track_tap: slider_touch && hit != target.node,
                split_revision,
            },
        ))
    }

    pub(in crate::runtime) fn collect_slider_gesture(
        &mut self,
        collect: &mut GestureCollector<'_>,
        store: &DataStore,
    ) {
        let tree = collect.tree();
        let gesture = collect.gesture();
        let Some(sequence) = tree.gesture_arena().sequence(gesture).copied() else {
            return;
        };
        let pointer = sequence.key.pointer;
        let contact = (sequence.key.device, pointer);
        if self.active.range_drags.contains_key(&contact) {
            return;
        }
        let Some((id, press)) = self.range_press(
            tree,
            store,
            (sequence.surface, sequence.seat),
            collect.target(),
            pointer,
            sequence.down,
        ) else {
            return;
        };
        let control = &self.controls[id];
        if !matches!(&control.behavior, Behavior::Range(range) if matches!(range.model, Model::Slider(_)))
        {
            return;
        }
        let event = InputEvent::PointerDown {
            id: pointer,
            button: sequence.key.button,
            point: sequence.down,
        };
        let route = PointerRoute::new(sequence.surface, sequence.seat, sequence.key.device, &event)
            .with_target(Some(press.hit.node()));
        let target = press.target.node;
        let Some(lease) = PointerLease::new(tree, route, target)
            .filter(|lease| lease.has_capture_at(tree, press.hit))
        else {
            return;
        };
        let Ok(candidate) = collect.register_controller(
            OwnerStamp {
                node: target,
                occupant: lease.owner().epoch(),
                registration_gen: control.generation,
            },
            press.spec,
            press.immediate,
        ) else {
            return;
        };
        self.store_range_drag(id, press.drag(lease, sequence.down, candidate));
    }

    pub(super) fn store_range_drag(&mut self, id: ControlId, drag: Drag) {
        if let Behavior::Range(range) = &mut self.controls[id].behavior {
            range.drag = Some(drag);
            self.active.range_drags.insert(drag.lease.contact(), id);
        }
    }

    pub(super) fn begin_range_drag(
        &mut self,
        input: &mut RoutedInput<'_>,
        contact: PointerContact,
        point: [f32; 2],
    ) -> bool {
        let (device, pointer) = contact;
        let Some(hit) = input.target else {
            return false;
        };
        let Some(capture) = input
            .tree
            .pointer_capture_for_device(device, pointer)
            .filter(|capture| capture.target() == hit)
        else {
            return false;
        };
        let (id, mut drag) = if let Some(drag) = self.range_drag(contact) {
            if drag.capture_owner().node() != capture.target()
                || !drag.lease.matches_input(input.pointer_route())
                || self.captured_range_target(input.tree, contact).is_none()
            {
                return false;
            }
            (self.active.range_drags[&contact], drag)
        } else {
            let Some((id, press)) = self.range_press(
                input.tree,
                input.store,
                (input.surface, input.seat),
                hit,
                pointer,
                point,
            ) else {
                return false;
            };
            let control = &self.controls[id];
            let Behavior::Range(range) = &control.behavior else {
                return false;
            };
            match &range.model {
                Model::Slider(_) => return false,
                Model::Split(split)
                    if input.tree.pointer_press_count_for_device(device, pointer) == Some(2) =>
                {
                    return split
                        .reset(press.target.node, control.displayed_value(), range.step)
                        .is_some_and(|value| {
                            self.edit_range(
                                input,
                                id,
                                press.target,
                                press.target.node,
                                value,
                                pointer.source(),
                            )
                            .is_some()
                        });
                }
                _ => {}
            }
            let Some(lease) =
                PointerLease::new(input.tree, input.pointer_route(), press.target.node)
                    .filter(|lease| lease.has_capture_at(input.tree, press.hit))
            else {
                return false;
            };
            let Some(gesture) = lease.gesture() else {
                return false;
            };
            let Ok(candidate) = self.register_control_gesture(
                input.tree,
                gesture,
                id,
                press.target.node,
                press.spec,
                press.immediate,
            ) else {
                return false;
            };
            (id, press.drag(lease, point, candidate))
        };
        let immediate =
            drag.lease.candidate_state(input.tree, drag.candidate) == Some(CandidateState::Claimed);
        if immediate && !self.claim_range_edit(input, id, &mut drag) {
            let _ = self.take_range_drag(input.tree, id);
            return false;
        }
        self.store_range_drag(id, drag);
        if !immediate && matches!(pointer, PointerId::Touch(_)) {
            return true;
        }
        if drag.viewport.is_none() || pointer != PointerId::Mouse {
            let _ = input
                .tree
                .set_focus_for_seat(input.surface, drag.lease.seat(), drag.target());
        }
        if immediate
            && self
                .target(input.tree, hit)
                .is_some_and(|(_, node)| node != drag.target())
        {
            self.preview_range_drag(input, id, point, true);
        } else {
            self.project(input.tree, id);
        }
        true
    }

    pub(super) fn claim_range_edit(
        &mut self,
        input: &mut RoutedInput<'_>,
        id: ControlId,
        drag: &mut Drag,
    ) -> bool {
        let captured = drag.lease.claim_with_options_pressed(
            input.tree,
            Some(drag.candidate),
            false,
            true,
            PointerLockCursor::Hidden,
        );
        if captured {
            let started = if let Some((viewport, _)) = drag.viewport {
                drag.scroll_lease = input.tree.acquire_scroll_write_lease_for_seat(
                    input.surface,
                    viewport,
                    axis_index(drag.axis) as u8,
                    drag.lease.seat(),
                    Some(drag.lease.device()),
                );
                drag.scroll_lease.is_some()
            } else {
                if self.can_replace_rejected_draft(id, drag.lease.seat()) {
                    if let Behavior::Range(range) = &mut self.controls[id].behavior {
                        range.drag = None;
                    }
                    self.active.range_drags.remove(&drag.lease.contact());
                    self.cancel_edit(input.tree, id, false, ChangeReason::Drag);
                }
                self.handle_with_reason(
                    input.tree,
                    input.store,
                    input.surface,
                    ControlInput::new(
                        drag.target(),
                        drag.lease.pointer().source(),
                        drag.lease.seat(),
                        ControlEvent::Begin,
                    ),
                    ChangeReason::Drag,
                )
                .is_some()
            };
            if started {
                // Pending presses leave the spring live. Adopt the visible position
                // exactly once, in the same units as subsequent pointer deltas.
                if let Behavior::Range(range) = &self.controls[id].behavior
                    && let Model::Split(split) = &range.model
                    && let Some(live) = split.live_first_extent()
                    && let Some(extent) = split.extent().filter(|v| *v > 0.0)
                {
                    drag.base = live / split.drag_units(extent);
                }
                drag.capture = RangeCapture::Editing;
                return true;
            }
        }
        drag.retire(input.tree);
        false
    }

    pub(super) fn release_range_drag(
        &mut self,
        input: &mut RoutedInput<'_>,
        contact: PointerContact,
        point: [f32; 2],
    ) -> bool {
        let release = self.range_drag(contact).filter(|&drag| {
            drag.lease.is_live(input.tree)
                && drag.capture_owner().is_live_in(input.tree)
                && self.valid_range_drag(input.tree, self.active.range_drags[&contact], drag)
                && drag.lease.accepts_release(
                    input.pointer_route(),
                    input.capture_before,
                    drag.capture_owner().node(),
                )
                && match drag.capture {
                    RangeCapture::Editing => drag.lease.ended_as_winner(input.tree, drag.candidate),
                    RangeCapture::Pending { .. } => drag
                        .lease
                        .gesture()
                        .and_then(|gesture| input.tree.gesture_arena().sequence(gesture))
                        .is_some_and(|sequence| sequence.phase == SequencePhase::Ended),
                }
        });
        // A peer displaced in a live draft may have become protected before release.
        let release = release.filter(|drag| {
            let control = &self.controls[self.active.range_drags[&contact]];
            if let Behavior::Range(range) = &control.behavior
                && let Model::Slider(slider) = &range.model
                && slider.collision != Collision::None
                && let Some(draft) = control.draft_value()
            {
                let before = slider.values(control.accepted_value());
                let after = slider.values(draft);
                return slider.changes_allowed(
                    &before,
                    &after,
                    thumb_editable(input.tree, control.root, drag.lease.seat()),
                );
            }
            true
        });
        let mut submit = release.is_some();
        if let Some(drag) = release {
            match drag.capture {
                RangeCapture::Pending {
                    track_tap: true, ..
                } => {
                    return self.finish_slider_touch_tap(input, drag, point);
                }
                RangeCapture::Pending { .. } => {}
                RangeCapture::Editing if point != drag.point || drag.slider_revalidate => {
                    let previewed = self.preview_range_drag(
                        input,
                        self.active.range_drags[&contact],
                        point,
                        false,
                    );
                    submit = previewed || !drag.slider_revalidate;
                }
                RangeCapture::Editing => {}
            }
        }
        self.finish_range_drag(input, contact, submit);
        true
    }

    pub(super) fn finish_slider_touch_tap(
        &mut self,
        input: &mut RoutedInput<'_>,
        mut drag: Drag,
        point: [f32; 2],
    ) -> bool {
        let id = self.active.range_drags[&drag.lease.contact()];
        let _ = self.take_range_drag(input.tree, id);
        if drag
            .lease
            .gesture()
            .and_then(|gesture| input.tree.gesture_arena().winner_registration(gesture))
            .is_none_or(|winner| winner.spec() != GestureSpec::Tap)
        {
            return false;
        }
        let control = &self.controls[id];
        let Behavior::Range(range) = &control.behavior else {
            return false;
        };
        let Some((next, value)) = range.pointer_value(input.tree, control, &mut drag, point, false)
        else {
            return false;
        };
        let target = Target {
            node: drag.target(),
            axis: drag.axis,
        };
        let seat = drag.lease.seat();
        if next != drag.target()
            && !ControlAdmission::Routed(input.surface, seat).allows(
                input.tree,
                next,
                Interaction::Edit,
            )
        {
            return false;
        }
        if self.can_replace_rejected_draft(id, seat) {
            self.cancel_edit(input.tree, id, false, ChangeReason::Drag);
        }
        let _ = input
            .tree
            .set_focus_for_seat(input.surface, seat, drag.target());
        self.commit_range(
            input.tree,
            input.store,
            input.surface,
            id,
            target,
            next,
            seat,
            drag.lease.pointer().source(),
            value,
            ChangeReason::Programmatic,
        )
        .is_some()
    }

    pub(super) fn range_drag(&self, contact: PointerContact) -> Option<Drag> {
        let id = *self.active.range_drags.get(&contact)?;
        let Behavior::Range(range) = &self.controls.get(id)?.behavior else {
            return None;
        };
        range.drag.filter(|drag| drag.lease.contact() == contact)
    }

    pub(in crate::runtime) fn captured_range_target(
        &self,
        tree: &UiTree,
        contact: PointerContact,
    ) -> Option<NodeId> {
        let drag = self.range_drag(contact)?;
        (drag.lease.is_live(tree)
            && drag.lease.has_capture_at(tree, drag.capture_owner())
            && drag.lease.has_active_candidate(tree, drag.candidate)
            && self.valid_range_drag(tree, self.active.range_drags[&contact], drag))
        .then_some(drag.target())
    }

    pub(super) fn valid_range_drag(&self, tree: &UiTree, id: ControlId, drag: Drag) -> bool {
        let control = &self.controls[id];
        let Behavior::Range(range) = &control.behavior else {
            return false;
        };
        !matches!(&range.model, Model::Slider(slider) if slider.domain.min == slider.domain.max)
            && !matches!(&range.model, Model::Split(split) if !split.valid_drag(tree, drag.target(), drag.split_revision))
            && range.target(control, drag.target()).is_some_and(|target| {
                target.axis == drag.axis && range.track(control, target) == Some(drag.track)
            })
            && range
                .scroll_target(control)
                .map(|node| (node, tree.semantics_id(node)))
                == drag.viewport
            && drag.viewport.is_none_or(|(node, _)| {
                tree.kind(node).is_some() && tree.scroll_limit(node)[axis_index(drag.axis)] != 0.0
            })
            && drag.scroll_lease.is_none_or(|lease| {
                tree.scroll_write_lease(lease.node(), lease.axis()) == Some(lease)
            })
    }

    pub(super) fn move_range_drag(
        &mut self,
        input: &mut RoutedInput<'_>,
        contact: PointerContact,
        point: [f32; 2],
    ) {
        let Some(mut drag) = self
            .range_drag(contact)
            .filter(|drag| drag.point != point && drag.lease.matches_input(input.pointer_route()))
        else {
            return;
        };
        let id = self.active.range_drags[&contact];
        if matches!(drag.capture, RangeCapture::Pending { .. }) {
            if drag.lease.candidate_state(input.tree, drag.candidate)
                != Some(CandidateState::Claimed)
            {
                return;
            }
            if !self.claim_range_edit(input, id, &mut drag) {
                self.finish_range_drag(input, contact, false);
                return;
            }
            self.store_range_drag(id, drag);
            let _ = input
                .tree
                .set_focus_for_seat(input.surface, drag.lease.seat(), drag.target());
        }
        self.preview_range_drag(input, id, point, true);
    }

    pub(super) fn preview_range_drag(
        &mut self,
        input: &mut RoutedInput<'_>,
        id: ControlId,
        point: [f32; 2],
        captured: bool,
    ) -> bool {
        let control = &self.controls[id];
        let Behavior::Range(range) = &control.behavior else {
            return false;
        };
        let Some(mut drag) = range.drag else {
            return false;
        };
        if !control.can_write(input.store) || !drag.lease.is_live(input.tree) {
            return false;
        }
        let revalidate = drag.slider_revalidate && drag.point == point;
        let Some((next, value)) =
            range.pointer_value(input.tree, control, &mut drag, point, revalidate)
        else {
            return false;
        };
        if next != drag.target() {
            let eligible = control
                .draft
                .as_ref()
                .is_none_or(|draft| draft.matches_nodes(input.tree, control.root))
                && ControlAdmission::Routed(input.surface, drag.lease.seat()).allows(
                    input.tree,
                    next,
                    Interaction::Edit,
                );
            if !eligible {
                return false;
            }
            if captured {
                if !drag.lease.transfer_capture_pressed(input.tree, next) {
                    return false;
                }
            } else if let Some(lease) = drag.lease.for_owner(input.tree, next) {
                drag.lease = lease;
            } else {
                return false;
            }
            if let Some(draft) = self.controls[id].draft.as_mut() {
                draft.target = next;
                draft.target_identity = input.tree.semantics_id(next);
            }
        }
        if let Some(lease) = drag.scroll_lease {
            if let Some(value) = scalar(&value) {
                input.tree.write_leased_scroll_f64(lease, value);
            }
        } else if self
            .preview_edit(
                input.tree,
                id,
                EditProposal::absolute(value, EditPhase::Live, ChangeReason::Drag),
            )
            .is_none()
        {
            return false;
        }
        if let Behavior::Range(range) = &mut self.controls[id].behavior {
            drag.point = point;
            range.drag = Some(drag);
        }
        self.project(input.tree, id);
        true
    }

    pub(super) fn finish_range_drag(
        &mut self,
        input: &mut RoutedInput<'_>,
        contact: PointerContact,
        submit: bool,
    ) {
        let Some(&id) = self.active.range_drags.get(&contact) else {
            return;
        };
        if !submit || !self.controls[id].can_write(input.store) {
            self.cancel_range_drag(input.tree, id);
            let reason = if matches!(input.event, InputEvent::Cancel { .. })
                || matches!(input.event, InputEvent::KeyDown { stroke, .. } if stroke.key == KeyCode::Escape && !stroke.modifiers.shortcut())
            {
                fret_core::ChangeReason::Escape
            } else {
                fret_core::ChangeReason::CaptureLost
            };
            self.cancel_edit(input.tree, id, false, reason);
        } else {
            if let Some(drag) = self.take_range_drag(input.tree, id) {
                if let Some(lease) = drag.scroll_lease {
                    input.tree.release_scroll_write_lease(lease);
                }
                if let (Some(draft), Some(value)) = (
                    self.controls[id].draft.as_ref(),
                    self.controls[id].draft_value(),
                ) {
                    self.defer_slider_focus(
                        input.tree,
                        draft.key,
                        input.surface,
                        drag.original_target,
                        drag.target(),
                        value.clone(),
                    );
                }
            }
            if self.controls[id].draft.is_some()
                && self.submit(input.tree, input.store, id).is_none()
            {
                self.cancel(input.tree, id, false);
            }
        }
        self.project(input.tree, id);
    }

    pub(super) fn take_range_drag(&mut self, tree: &mut UiTree, id: ControlId) -> Option<Drag> {
        let Behavior::Range(range) = &mut self.controls.get_mut(id)?.behavior else {
            return None;
        };
        let drag = range.drag.take()?;
        self.active.range_drags.remove(&drag.lease.contact());
        drag.retire(tree);
        Some(drag)
    }

    pub(in crate::runtime) fn cancel_range_drag(&mut self, tree: &mut UiTree, id: ControlId) {
        let Some(drag) = self.take_range_drag(tree, id) else {
            return;
        };
        if let Some(lease) = drag.scroll_lease {
            if self.valid_range_drag(tree, id, drag) {
                tree.write_leased_scroll_f64(lease, drag.base);
            }
            tree.release_scroll_write_lease(lease);
        }
    }

    pub(super) fn edit_range(
        &mut self,
        input: &mut RoutedInput<'_>,
        id: ControlId,
        target: Target,
        next: NodeId,
        value: UiValue,
        source: ChangeSource,
    ) -> Option<EditKey> {
        self.commit_range(
            input.tree,
            input.store,
            input.surface,
            id,
            target,
            next,
            input.seat,
            source,
            value,
            match input.event {
                InputEvent::Wheel { .. } | InputEvent::TrackpadScroll { .. } => {
                    fret_core::ChangeReason::Wheel
                }
                InputEvent::KeyDown { .. } | InputEvent::Navigate { .. } => {
                    fret_core::ChangeReason::StepKey
                }
                _ => fret_core::ChangeReason::Programmatic,
            },
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Range commits may change the focus target while keeping the original axis"
    )]
    pub(super) fn commit_range(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        id: ControlId,
        target: Target,
        next: NodeId,
        seat: SeatId,
        source: ChangeSource,
        value: UiValue,
        reason: fret_core::ChangeReason,
    ) -> Option<EditKey> {
        let control = self.controls.get(id)?;
        let Behavior::Range(range) = &control.behavior else {
            return None;
        };
        if range.drag.is_some()
            || !ControlAdmission::Routed(surface, seat).allows(tree, target.node, Interaction::Edit)
            || !ControlAdmission::Routed(surface, seat).allows(tree, next, Interaction::Edit)
        {
            return None;
        }
        if let Some(viewport) = range.scroll_target(control) {
            let value = scalar(&value)?;
            let lease = tree.acquire_scroll_write_lease_for_seat(
                surface,
                viewport,
                axis_index(target.axis) as u8,
                seat,
                None,
            )?;
            let applied = tree.write_leased_scroll_f64(lease, value);
            tree.release_scroll_write_lease(lease);
            let key = EditKey::new(id, control.generation, seat, TransactionId::allocate().0);
            self.project(tree, id);
            return applied.then_some(key);
        }
        let origin = EditOrigin {
            target: next,
            surface,
            source,
            seat,
        };
        if !self.value_edit_allowed(tree, store, id, origin, Some(&value)) {
            return None;
        }
        // Collision handling can move peers, so compare the whole range.
        control.admit_discrete(store, &value, |value| range.logical_values(value))?;
        self.commit_atomic_edit_with(
            tree,
            store,
            id,
            origin,
            EditProposal::absolute(value, EditPhase::Commit, reason),
            |runtime, tree, key, value| {
                runtime.defer_slider_focus(tree, key, surface, target.node, next, value.clone());
            },
        )
    }

    pub(super) fn route_range_key(&mut self, input: &mut RoutedInput<'_>) -> bool {
        let (Some(node), Some(key)) = (input.tree.input_control_key(), input.key()) else {
            return false;
        };
        let Some((id, _)) = self.target(input.tree, node) else {
            return false;
        };
        let control = &self.controls[id];
        let Behavior::Range(range) = &control.behavior else {
            return false;
        };
        let Some(target) = range.target(control, node) else {
            return false;
        };
        let shift =
            matches!(input.event, InputEvent::KeyDown { stroke, .. } if stroke.modifiers.shift);
        if matches!(key, KeyCode::Enter | KeyCode::NumpadEnter)
            && matches!(input.event, InputEvent::KeyDown { repeat: true, .. })
        {
            return false;
        }
        let Some((next, value)) =
            range.key_value(input.tree, control, target, &key, shift, input.seat)
        else {
            return false;
        };
        let set_toggle = |runtime: &mut Self, active| {
            if matches!(key, KeyCode::Enter | KeyCode::NumpadEnter)
                && let Behavior::Range(range) = &mut runtime.controls[id].behavior
                && let Model::Split(split) = &mut range.model
            {
                split.toggling = active;
            }
        };
        set_toggle(self, true);
        let edited = self
            .edit_range(input, id, target, next, value, input.source())
            .is_some();
        set_toggle(self, false);
        edited
    }

    pub(super) fn defer_slider_focus(
        &mut self,
        tree: &UiTree,
        key: EditKey,
        surface: NodeId,
        original: NodeId,
        proposed: NodeId,
        proposal: UiValue,
    ) {
        if original != proposed
            && tree.focused_for_seat(key.seat()) == Some(original)
            && let Some(original) = tree.occupant_id(original)
            && let Behavior::Range(range) = &mut self.controls[key.control()].behavior
            && let Model::Slider(slider) = &mut range.model
        {
            slider.pending_focus = Some(SwapFocus {
                key,
                surface,
                original,
                focus_revision: tree.focus_revision_for_seat(key.seat()),
                proposed,
                proposal,
            });
        }
    }

    pub(in crate::runtime) fn settle_range_focus(
        &mut self,
        tree: &mut UiTree,
        key: EditKey,
        outcome: SettlementOutcome,
    ) {
        let Some(control) = self.controls.get_mut(key.control()) else {
            return;
        };
        if let Behavior::Range(range) = &mut control.behavior
            && let Model::Slider(slider) = &mut range.model
            && let Some(focus) = slider.pending_focus.take_if(|focus| focus.key == key)
            && matches!(outcome, SettlementOutcome::Applied { .. })
            && control.value_state.generation == key.generation()
            && focus.original.is_live_in(tree)
            && tree.focus_revision_for_seat(key.seat()) == focus.focus_revision
            && tree.focused_for_seat(key.seat()) == Some(focus.original.node())
            && let Some(next) = slider.canonical_thumb(&focus, &control.value_state.accepted)
            && ControlAdmission::Routed(focus.surface, key.seat()).allows(
                tree,
                next,
                Interaction::Edit,
            )
        {
            let _ = tree.set_focus_for_seat(focus.surface, key.seat(), next);
        }
    }

    pub(super) fn reset_split(&mut self, input: &mut RoutedInput<'_>) -> bool {
        let Some((id, node)) = input.target.and_then(|node| self.target(input.tree, node)) else {
            return false;
        };
        let control = &self.controls[id];
        let Behavior::Range(range) = &control.behavior else {
            return false;
        };
        let Model::Split(split) = &range.model else {
            return false;
        };
        let Some(target) = range.target(control, node) else {
            return false;
        };
        let Some(value) = split.reset(node, control.displayed_value(), range.step) else {
            return false;
        };
        self.edit_range(input, id, target, node, value, input.source())
            .is_some()
    }
}
