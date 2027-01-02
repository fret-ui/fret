use super::*;

#[derive(Clone, Copy, Debug)]
pub(super) struct Swipe {
    pub(super) lease: PointerLease,
    pub(super) candidate: ArenaCandidateId,
    pub(super) pressed: OccupantId,
    pub(super) slide: Option<OccupantId>,
    pub(super) viewport: OccupantId,
    pub(super) track: Option<OccupantId>,
    pub(super) track_mode: bool,
    pub(super) page: usize,
    pub(super) orientation: Orientation,
    pub(super) direction: Direction,
    pub(super) origin: [f32; 2],
    pub(super) drag_origin: f32,
    pub(super) pre_drag_pos: f32,
    pub(super) sampled_at: Duration,
    pub(super) last_delta: f32,
    pub(super) velocity: f32,
    pub(super) caught_target: Option<f32>,
}

impl Swipe {
    pub(super) fn sample(
        &mut self,
        tree: &UiTree,
        point: [f32; 2],
        now: Duration,
    ) -> Option<(f32, f32, bool)> {
        let root = self.lease.owner().node();
        let axis = usize::from(self.orientation == Orientation::Vertical);
        let delta =
            tree.layout_point(root, point)?[axis] - tree.layout_point(root, self.origin)?[axis];
        if !delta.is_finite() {
            return None;
        }
        let elapsed = now.saturating_sub(self.sampled_at);
        let dt = if now < self.sampled_at {
            0.0
        } else {
            elapsed.as_secs_f32()
        };
        // A stationary up normally repeats the last move. Don't discard that sample,
        // but don't let a flick survive a hold or a clock discontinuity either.
        let velocity_reset = now < self.sampled_at || elapsed > Duration::from_millis(170);
        if velocity_reset {
            self.velocity = 0.0;
        } else if delta != self.last_delta && !elapsed.is_zero() {
            self.velocity = (delta - self.last_delta) / (elapsed.as_secs_f32() * 1000.0);
        } else if (delta - self.last_delta) * self.velocity < 0.0 {
            self.velocity = 0.0;
        }
        if delta != self.last_delta {
            self.last_delta = delta;
            self.sampled_at = now;
        }
        Some((delta, dt, velocity_reset))
    }

    pub(super) fn has_capture(self, tree: &UiTree) -> bool {
        let owner = self.lease.effective_capture_owner(self.pressed);
        self.lease.has_capture_at(tree, owner)
            && self.lease.has_active_candidate(tree, self.candidate)
    }

    pub(super) fn retire(self, tree: &mut UiTree) {
        self.lease.retire_candidate(tree, self.candidate);
    }
}

impl Carousel {
    pub(super) fn begin_swipe(
        runtime: &BaseRuntime,
        input: &mut RoutedInput<'_>,
        id: ControlId,
    ) -> Option<Swipe> {
        let InputEvent::PointerDown {
            point,
            button: PointerButton::Primary,
            ..
        } = *input.event
        else {
            return None;
        };
        let control = &runtime.controls[id];
        let Behavior::Carousel(carousel) = &control.behavior else {
            return None;
        };
        if !carousel.swipe_enabled
            || !carousel.can_navigate(control)
            || control.waiting_for_receipt()
            || input.cleanup_only
            || !input.physical_pointer
            || !point.into_iter().all(f32::is_finite)
        {
            return None;
        }
        let target = input.target?;
        let tree = &*input.tree;
        let root = control.root;
        let snaps = carousel.snaps(control);
        let page = snaps.page;
        let track_node = control.part(CAROUSEL_TRACK);
        let track_mode = track_node.is_some();
        let track = if let Some(node) = track_node {
            Some(tree.occupant_id(node)?)
        } else {
            None
        };
        let viewport_node = control.part(VIEWPORT).unwrap_or(root);
        let slide = if track_mode {
            if !within(tree, target, viewport_node) {
                return None;
            }
            // Do not hijack drags initiated on nav arrows or autoplay toggles overlaid inside viewport.
            if subtree::any_ancestor_until(tree, target, root, |node| {
                runtime.part_owner(node).is_some_and(|owner| {
                    owner.control == id && matches!(owner.part, PREVIOUS | NEXT | AUTOPLAY_TOGGLE)
                })
            }) {
                return None;
            }
            control
                .parts
                .iter()
                .find(|part| part.owner.part == SLIDE && within(tree, target, part.node))
                .and_then(|part| tree.occupant_id(part.node))
        } else {
            let slide_node = control
                .parts
                .iter()
                .filter(|part| part.owner.part == SLIDE)
                .enumerate()
                .find(|(index, part)| {
                    snaps.visible.contains(index) && within(tree, target, part.node)
                })?
                .1
                .node;
            Some(tree.occupant_id(slide_node)?)
        };
        if subtree::any_ancestor_until(tree, target, root, |node| {
            tree.text_edit(node)
                .is_some_and(|edit| edit.config().is_some())
                || runtime.part_owner(node).is_some_and(|owner| {
                    owner.control != id
                        && matches!(
                            runtime.controls[owner.control].spec.kind,
                            ControlKind::Carousel
                                | ControlKind::DragNumber
                                | ControlKind::Slider
                                | ControlKind::SplitPane
                                | ControlKind::ScrollBar
                                | ControlKind::Drawer
                                | ControlKind::Sheet
                        )
                })
        }) || !ControlAdmission::Routed(input.surface, input.seat).allows(
            tree,
            target,
            Interaction::Pointer,
        ) {
            return None;
        }
        let lease = PointerLease::new(input.tree, input.pointer_route(), root)?;
        let capture = tree.pointer_capture_for_device(lease.device(), lease.pointer())?;
        let pressed = tree.occupant_id(capture.target())?;
        let viewport = tree.occupant_id(viewport_node)?;
        if track_mode {
            if !within(tree, pressed.node(), viewport.node())
                || !lease.has_capture_at(tree, pressed)
            {
                return None;
            }
        } else {
            let slide_occ = slide?;
            if !within(tree, pressed.node(), slide_occ.node())
                || !lease.has_capture_at(tree, pressed)
            {
                return None;
            }
        }
        let horizontal = carousel.orientation == Orientation::Horizontal;
        let direction = tree.resolved_layout_direction(root);
        let (negative, positive) = if track_mode {
            if Self::slides(control) == 0 {
                return None;
            }
            // Track mode allows dragging past bounds for rubber-band resistance.
            (true, true)
        } else {
            let next = snaps.destination(Move::Next).is_some();
            let previous = snaps.destination(Move::Previous).is_some();
            if !next && !previous {
                return None;
            }
            if horizontal_reversed(carousel.orientation, direction.is_rtl()) {
                (previous, next)
            } else {
                (next, previous)
            }
        };
        let candidate = lease.register_axis_drag(
            runtime,
            input.tree,
            id,
            if horizontal {
                DragAxis::Horizontal
            } else {
                DragAxis::Vertical
            },
            AxisDragOptions::default().with(|options| {
                options.negative = negative;
                options.positive = positive;
                options.claim_on_release = false;
                options.scroll_handoff = false;
            }),
        )?;
        let (drag_origin, pre_drag_pos, caught_target) = if track_mode {
            let current_pos = carousel.track.spring.position();
            let display_pos = if carousel.track.geometry.can_loop {
                current_pos
                    + wrap_loop_delta(
                        current_pos,
                        carousel.track.geometry.wrap_low,
                        carousel.track.geometry.loop_span,
                    )
            } else {
                current_pos
            };
            let caught = carousel
                .track
                .is_settling()
                .then(|| carousel.track.spring.target());
            let snap_idx = page
                .saturating_sub(1)
                .min(carousel.track.geometry.snap_offsets.len().saturating_sub(1));
            let fallback_snap = carousel
                .track
                .geometry
                .snap_offsets
                .get(snap_idx)
                .copied()
                .unwrap_or(0.0);
            let pre_drag_pos = if let Some(target) = caught {
                if carousel.drag_free && !carousel.drag_free_snap {
                    if carousel.track.geometry.can_loop {
                        target
                            + wrap_loop_delta(
                                target,
                                carousel.track.geometry.wrap_low,
                                carousel.track.geometry.loop_span,
                            )
                    } else {
                        target.clamp(
                            carousel.track.geometry.min_offset,
                            carousel.track.geometry.max_offset,
                        )
                    }
                } else {
                    fallback_snap
                }
            } else if carousel.drag_free && !carousel.drag_free_snap {
                if carousel.track.geometry.can_loop {
                    display_pos
                } else {
                    display_pos.clamp(
                        carousel.track.geometry.min_offset,
                        carousel.track.geometry.max_offset,
                    )
                }
            } else {
                fallback_snap
            };
            let drag_origin = carousel.track.geometry.invert_rubber_band(display_pos);
            (drag_origin, pre_drag_pos, caught)
        } else {
            (0.0, 0.0, None)
        };
        Some(Swipe {
            lease,
            candidate,
            pressed,
            slide,
            viewport,
            track,
            track_mode,
            page,
            orientation: carousel.orientation,
            direction,
            origin: point,
            drag_origin,
            pre_drag_pos,
            sampled_at: runtime.timed.now(input.tree),
            last_delta: 0.0,
            velocity: 0.0,
            caught_target,
        })
    }

    pub(super) fn swipe_is_current(
        &self,
        tree: &UiTree,
        control: &ControlState,
        swipe: Swipe,
    ) -> bool {
        let snaps = self.snaps(control);
        let common = self.swipe_enabled
            && self.can_navigate(control)
            && !control.waiting_for_receipt()
            && self.orientation == swipe.orientation
            && swipe.lease.is_live(tree)
            && swipe.pressed.is_live_in(tree)
            && ControlAdmission::Routed(swipe.lease.surface(), swipe.lease.seat()).allows(
                tree,
                swipe.pressed.node(),
                Interaction::Pointer,
            );
        if !common {
            return false;
        }
        if swipe.track_mode {
            let Some(track) = swipe.track else {
                return false;
            };
            snaps.page == swipe.page
                && control.part(CAROUSEL_TRACK) == Some(track.node())
                && track.is_live_in(tree)
                && control.part(VIEWPORT) == Some(swipe.viewport.node())
                && swipe.viewport.is_live_in(tree)
                && within(tree, swipe.pressed.node(), swipe.viewport.node())
        } else {
            let Some(slide) = swipe.slide else {
                return false;
            };
            snaps.page == swipe.page
                && slide.is_live_in(tree)
                && within(tree, swipe.pressed.node(), slide.node())
                && control
                    .parts
                    .iter()
                    .filter(|part| part.owner.part == SLIDE)
                    .position(|part| part.node == slide.node())
                    .is_some_and(|index| snaps.visible.contains(&index))
        }
    }

    pub(super) fn route_swipe(
        &mut self,
        input: &mut RoutedInput<'_>,
        mut swipe: Swipe,
        viewport: NodeId,
        live: bool,
        snaps: &Snaps,
        now: Duration,
    ) -> (Option<Move>, bool, bool) {
        let lease = swipe.lease;
        let route = input.pointer_route();
        if live && lease.is_stale_termination(input.tree, route) {
            return (None, false, false);
        }
        let matching = lease.matches_input(route);
        if !live || lease.matches_cancel(route) {
            let dirty = self.cancel_swipe_and_recover(input.tree, snaps, swipe);
            return (None, false, dirty);
        }
        if matching
            && let InputEvent::PointerUp {
                point,
                button: PointerButton::Primary,
                ..
            } = *input.event
        {
            self.swipe = None;
            let root = lease.owner().node();
            let held = lease.capture_token().is_some()
                && lease.accepts_release(input.pointer_route(), input.capture_before, root)
                && lease.ended_as_winner(input.tree, swipe.candidate);
            if swipe.track_mode && !self.track.geometry.snap_offsets.is_empty() {
                if !held {
                    let (movement, dirty) = self.recover_unheld_track(input.tree, snaps, swipe);
                    return (movement, false, dirty);
                }
                if let Some((delta, dt, velocity_reset)) = swipe.sample(input.tree, point, now) {
                    let raw_pos = swipe.drag_origin + delta;
                    let display_pos = self.track.geometry.apply_rubber_band(raw_pos);
                    if velocity_reset {
                        let prev_pos = self.track.spring.position();
                        self.track
                            .spring
                            .reset_drag_velocity_at(prev_pos, self.spring_response);
                    }
                    self.track.spring.track(display_pos, dt);
                }
                let (movement, dirty) = self.release_track_drag(input.tree, snaps, swipe);
                return (movement, true, dirty);
            }
            let horizontal = self.orientation == Orientation::Horizontal;
            let threshold = self.threshold.unwrap_or_else(|| {
                input
                    .tree
                    .content_bounds(viewport)
                    .map(|bounds| {
                        if horizontal {
                            bounds.width
                        } else {
                            bounds.height
                        }
                    })
                    .filter(|extent| *extent > 0.0)
                    .map_or(36.0, |extent| 36.0_f32.min(0.2 * extent))
            });
            let movement = swipe
                .sample(input.tree, point, now)
                .map(|(delta, _, _)| delta)
                .filter(|delta| {
                    held && (delta.abs() >= threshold
                        || delta.abs() >= 12.0 && swipe.velocity * delta.signum() >= 0.35)
                })
                .map(|delta| {
                    if delta * drag_sign(swipe.orientation, swipe.direction.is_rtl()) < 0.0 {
                        Move::Next
                    } else {
                        Move::Previous
                    }
                });
            return (movement, held, false);
        }
        if !swipe.has_capture(input.tree) {
            let dirty = self.cancel_swipe_and_recover(input.tree, snaps, swipe);
            return (None, false, dirty);
        }
        if !input.cleanup_only
            && matching
            && let InputEvent::PointerMove { point, .. } = *input.event
        {
            let sampled = swipe.sample(input.tree, point, now);
            if lease.candidate_state(input.tree, swipe.candidate) != Some(CandidateState::Claimed) {
                self.swipe = Some(swipe);
                return (None, false, false);
            }
            let newly_claimed = lease.capture_token().is_none();
            if !newly_claimed || swipe.lease.claim(input.tree, Some(swipe.candidate)) {
                let mut dirty = newly_claimed;
                if newly_claimed && self.stop_on_interaction && !self.autoplay_paused {
                    self.autoplay_paused = true;
                    self.autoplay_resume_wrap = false;
                    self.phase = CarouselPhase::Idle;
                }
                if swipe.track_mode
                    && !self.track.geometry.snap_offsets.is_empty()
                    && let Some((delta, dt, velocity_reset)) = sampled
                {
                    let raw_pos = swipe.drag_origin + delta;
                    let display_pos = self.track.geometry.apply_rubber_band(raw_pos);
                    if velocity_reset {
                        let prev_pos = self.track.spring.position();
                        self.track
                            .spring
                            .reset_drag_velocity_at(prev_pos, self.spring_response);
                    }
                    self.track.spring.track(display_pos, dt);
                    dirty |= self.apply_track_presentation(input.tree);
                }
                self.swipe = Some(swipe);
                return (None, true, dirty);
            }
            let dirty = self.cancel_swipe_and_recover(input.tree, snaps, swipe);
            return (None, false, dirty);
        }
        (None, false, false)
    }

    pub(super) fn recover_unheld_track(
        &mut self,
        tree: &mut UiTree,
        snaps: &Snaps,
        swipe: Swipe,
    ) -> (Option<Move>, bool) {
        if !swipe.track_mode || self.track.geometry.snap_offsets.is_empty() {
            return (None, false);
        }
        if self.drag_free && !self.drag_free_snap {
            // Tapping during a free coast stops it in place (rebounding if overscrolled)
            // and syncs the accepted page to the nearest snap with at most one commit.
            let pos = self.track.spring.position();
            let overscrolled = !self.track.geometry.can_loop
                && (pos < self.track.geometry.min_offset || pos > self.track.geometry.max_offset);
            let rest_pos = if overscrolled {
                let clamped = pos.clamp(
                    self.track.geometry.min_offset,
                    self.track.geometry.max_offset,
                );
                if tree.reduced_motion() {
                    self.snap_to_canonical(clamped);
                } else {
                    self.track.settling_free_coast = true;
                    self.track
                        .spring
                        .start_travel(pos, clamped, 0.0, self.spring_response);
                }
                clamped
            } else {
                let canonical = if self.track.geometry.can_loop {
                    pos + wrap_loop_delta(
                        pos,
                        self.track.geometry.wrap_low,
                        self.track.geometry.loop_span,
                    )
                } else {
                    pos
                };
                self.snap_to_canonical(canonical);
                canonical
            };
            self.apply_track_presentation(tree);
            if swipe.caught_target.is_some() && self.track.geometry.has_scroll_range() {
                let pages = self.track.geometry.snap_offsets.len();
                let current_idx = snaps.page.saturating_sub(1).min(pages - 1);
                let target_page = nearest_snap(
                    rest_pos,
                    &self.track.geometry.snap_offsets,
                    self.track.geometry.can_loop,
                    self.track.geometry.loop_span,
                    false,
                    current_idx,
                )
                .map_or(snaps.page, |(idx, _)| idx + 1);
                if target_page != snaps.page {
                    self.track.pending_drag_free_commit = Some(target_page);
                    self.track.pending_drag_commit = None;
                    return (Some(Move::Page(target_page)), true);
                }
            }
            return (None, overscrolled || swipe.caught_target.is_some());
        }
        let pos = self.track.spring.position();
        let snap_idx = snaps
            .page
            .saturating_sub(1)
            .min(self.track.geometry.snap_offsets.len() - 1);
        let desired = self.track.geometry.snap_offsets[snap_idx];
        let target = if self.track.geometry.can_loop && self.track.geometry.loop_span > 0.0 {
            modular_shortcut(pos, desired, self.track.geometry.loop_span, None)
        } else {
            desired
        };
        if (pos - target).abs() <= PIXEL_SETTLE_POS {
            self.snap_to_canonical(target);
            self.apply_track_presentation(tree);
            return (None, swipe.caught_target.is_some());
        }
        self.track.settling_free_coast = false;
        if tree.reduced_motion() {
            self.snap_to_canonical(target);
        } else {
            self.track
                .spring
                .start_travel(pos, target, 0.0, self.spring_response);
        }
        self.apply_track_presentation(tree);
        (None, true)
    }

    pub(super) fn cancel_swipe_and_recover(
        &mut self,
        tree: &mut UiTree,
        snaps: &Snaps,
        swipe: Swipe,
    ) -> bool {
        self.cancel_swipe(tree);
        if !swipe.track_mode || self.track.geometry.snap_offsets.is_empty() {
            return false;
        }
        let pos = self.track.spring.position();
        let snap_idx = snaps
            .page
            .saturating_sub(1)
            .min(self.track.geometry.snap_offsets.len() - 1);
        let desired_snap = self.track.geometry.snap_offsets[snap_idx];
        let desired = if swipe.page != snaps.page || !self.drag_free || self.drag_free_snap {
            self.track.settling_free_coast = false;
            desired_snap
        } else {
            self.track.settling_free_coast = true;
            if self.track.geometry.can_loop {
                swipe.pre_drag_pos
            } else {
                swipe.pre_drag_pos.clamp(
                    self.track.geometry.min_offset,
                    self.track.geometry.max_offset,
                )
            }
        };
        let target = if self.track.geometry.can_loop && self.track.geometry.loop_span > 0.0 {
            modular_shortcut(pos, desired, self.track.geometry.loop_span, None)
        } else {
            desired
        };
        if (pos - target).abs() <= PIXEL_SETTLE_POS || tree.reduced_motion() {
            self.snap_to_canonical(target);
            self.apply_track_presentation(tree);
            return true;
        }
        self.track
            .spring
            .start_travel(pos, target, 0.0, self.spring_response);
        self.apply_track_presentation(tree);
        true
    }

    pub(super) fn release_track_drag(
        &mut self,
        tree: &mut UiTree,
        snaps: &Snaps,
        swipe: Swipe,
    ) -> (Option<Move>, bool) {
        let geom = &self.track.geometry;
        let pages = geom.snap_offsets.len();
        if pages == 0 {
            return (None, false);
        }
        let raw_pos = self.track.spring.position();
        let vel = self.track.spring.velocity();
        let sign = drag_sign(swipe.orientation, swipe.direction.is_rtl());
        let reduced = tree.reduced_motion();
        let current_idx = snaps.page.saturating_sub(1).min(pages - 1);

        // Normalize starting position into the canonical loop window before computing release target.
        let pos = if geom.can_loop && geom.loop_span > 0.0 {
            raw_pos + wrap_loop_delta(raw_pos, geom.wrap_low, geom.loop_span)
        } else {
            raw_pos
        };
        let drag_delta = swipe.last_delta;
        let prefer_forward =
            (drag_delta * sign) < 0.0 || ((drag_delta == 0.0) && (vel * sign) < 0.0);

        let (target, target_page, is_drag_free_rest) = if !geom.has_scroll_range() {
            // No effective scroll range (all content fits inside viewport): rebound without
            // committing spurious page jumps while preserving direct clicks on thumbs/dots.
            (geom.min_offset, snaps.page, false)
        } else if self.drag_free {
            let mut projected = pos + vel * DRAG_FREE_COAST_TAU;
            if !geom.can_loop {
                projected = projected.clamp(geom.min_offset, geom.max_offset);
            }
            if self.drag_free_snap {
                let (idx, snap_target) = nearest_snap(
                    projected,
                    &geom.snap_offsets,
                    geom.can_loop,
                    geom.loop_span,
                    prefer_forward,
                    current_idx,
                )
                .unwrap_or((current_idx, geom.snap_offsets[current_idx]));
                (snap_target, idx + 1, false)
            } else {
                let (idx, _) = nearest_snap(
                    projected,
                    &geom.snap_offsets,
                    geom.can_loop,
                    geom.loop_span,
                    prefer_forward,
                    current_idx,
                )
                .unwrap_or((current_idx, geom.snap_offsets[current_idx]));
                (projected, idx + 1, true)
            }
        } else if !geom.can_loop && (pos < geom.min_offset || pos > geom.max_offset) {
            let clamped = pos.clamp(geom.min_offset, geom.max_offset);
            let (idx, snap_target) = nearest_snap(
                clamped,
                &geom.snap_offsets,
                false,
                0.0,
                pos < geom.min_offset && sign > 0.0 || pos > geom.max_offset && sign < 0.0,
                current_idx,
            )
            .unwrap_or((current_idx, geom.snap_offsets[current_idx]));
            (snap_target, idx + 1, false)
        } else if self.skip_snaps {
            let mut projected = pos + vel * SKIP_SNAPS_COAST_TAU;
            if !geom.can_loop {
                projected = projected.clamp(geom.min_offset, geom.max_offset);
            }
            let (mut idx, mut snap_target) = nearest_snap(
                projected,
                &geom.snap_offsets,
                geom.can_loop,
                geom.loop_span,
                prefer_forward,
                current_idx,
            )
            .unwrap_or((current_idx, geom.snap_offsets[current_idx]));
            if idx == current_idx {
                let view_size = geom.view_size();
                let threshold = self
                    .threshold
                    .unwrap_or_else(|| 36.0_f32.min(0.2 * view_size));
                let forward = drag_delta * sign <= -threshold
                    || (drag_delta * sign <= -12.0 && vel * sign <= -TRACK_FLICK_SPEED);
                let backward = drag_delta * sign >= threshold
                    || (drag_delta * sign >= 12.0 && vel * sign >= TRACK_FLICK_SPEED);
                let stepped = if forward {
                    snaps.destination(Move::Next)
                } else if backward {
                    snaps.destination(Move::Previous)
                } else {
                    None
                };
                if let Some(next_page) = stepped {
                    idx = next_page.saturating_sub(1).min(pages - 1);
                    let dir = if forward { Some(-sign) } else { Some(sign) };
                    snap_target = if geom.can_loop && geom.loop_span > 0.0 {
                        modular_shortcut(pos, geom.snap_offsets[idx], geom.loop_span, dir)
                    } else {
                        geom.snap_offsets[idx]
                    };
                }
            }
            (snap_target, idx + 1, false)
        } else {
            let view_size = geom.view_size();
            let threshold = self
                .threshold
                .unwrap_or_else(|| 36.0_f32.min(0.2 * view_size));
            let forward = drag_delta * sign <= -threshold
                || (drag_delta * sign <= -12.0 && vel * sign <= -TRACK_FLICK_SPEED);
            let backward = drag_delta * sign >= threshold
                || (drag_delta * sign >= 12.0 && vel * sign >= TRACK_FLICK_SPEED);
            let (idx, dir) = if forward {
                let dest = snaps.destination(Move::Next).unwrap_or(snaps.page);
                (dest.saturating_sub(1).min(pages - 1), Some(-sign))
            } else if backward {
                let dest = snaps.destination(Move::Previous).unwrap_or(snaps.page);
                (dest.saturating_sub(1).min(pages - 1), Some(sign))
            } else {
                (current_idx, None)
            };
            let snap_target = if geom.can_loop && geom.loop_span > 0.0 {
                modular_shortcut(pos, geom.snap_offsets[idx], geom.loop_span, dir)
            } else {
                geom.snap_offsets[idx]
            };
            (snap_target, idx + 1, false)
        };

        let can_loop = self.track.geometry.can_loop;
        let min_offset = self.track.geometry.min_offset;
        let max_offset = self.track.geometry.max_offset;
        let band_limit = self.track.geometry.band_limit();
        if reduced {
            self.snap_to_canonical(target);
        } else {
            let launch_vel = if can_loop {
                vel
            } else {
                clamp_non_loop_launch_velocity(
                    pos,
                    target,
                    vel,
                    min_offset,
                    max_offset,
                    band_limit,
                    self.spring_response,
                )
            };
            self.track.settling_free_coast = is_drag_free_rest;
            self.track
                .spring
                .start_travel(pos, target, launch_vel, self.spring_response);
        }

        self.apply_track_presentation(tree);
        if target_page != snaps.page {
            if is_drag_free_rest {
                self.track.pending_drag_free_commit = Some(target_page);
                self.track.pending_drag_commit = None;
            } else {
                self.track.pending_drag_commit = Some(target_page);
                self.track.pending_drag_free_commit = None;
            }
            (Some(Move::Page(target_page)), true)
        } else {
            (None, true)
        }
    }

    pub(super) fn cancel_swipe(&mut self, tree: &mut UiTree) {
        if let Some(swipe) = self.swipe.take() {
            swipe.retire(tree);
        }
    }

    pub(in crate::runtime) fn cancel_swipes_for_seat(
        runtime: &mut BaseRuntime,
        input: &mut RoutedInput<'_>,
    ) {
        if !matches!(input.event, InputEvent::Cancel { .. })
            || runtime.active.autoplay_carousels.is_empty()
        {
            return;
        }
        let mut ids = std::mem::take(&mut runtime.scratch.carousel);
        ids.clear();
        ids.extend(runtime.active.autoplay_carousels.iter().copied());
        for &id in &ids {
            let matching = matches!(
                runtime.controls.get(id).map(|control| &control.behavior),
                Some(Behavior::Carousel(carousel))
                    if carousel
                        .swipe
                        .is_some_and(|swipe| swipe.lease.matches_cancel(input.pointer_route()))
            );
            if matching {
                let snaps = match &runtime.controls[id].behavior {
                    Behavior::Carousel(c) => c.snaps(&runtime.controls[id]),
                    _ => continue,
                };
                if let Behavior::Carousel(carousel) = &mut runtime.controls[id].behavior
                    && let Some(swipe) = carousel.swipe
                {
                    let dirty = carousel.cancel_swipe_and_recover(input.tree, &snaps, swipe);
                    if dirty {
                        runtime.project(input.tree, id);
                    }
                }
            }
        }
        ids.clear();
        if ids.capacity() > runtime.scratch.carousel.capacity() {
            runtime.scratch.carousel = ids;
        }
    }
}
