use super::*;

impl Carousel {
    pub(super) fn sync_track_state(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        parts: &[crate::PartBinding],
        accepted_value: &UiValue,
        writable: bool,
        waiting_for_receipt: bool,
    ) -> (bool, bool) {
        let delta = self.sync_track_geometry(tree, root, parts);
        let has_track = parts.iter().any(|part| part.owner.part == CAROUSEL_TRACK);
        if !has_track || self.track.geometry.snap_offsets.is_empty() {
            return (
                delta.geometry_changed || delta.channel_changed,
                delta.loop_changed,
            );
        }
        let slides = parts.iter().filter(|part| part.owner.part == SLIDE).count();
        let looping = self.looping && self.track.geometry.can_loop;
        let snaps = Snaps::compute(
            slides,
            self.per_page,
            self.per_move,
            accepted_value,
            writable && !self.disabled,
            looping,
        );
        let page = snaps.page;
        let snap_idx = page
            .saturating_sub(1)
            .min(self.track.geometry.snap_offsets.len() - 1);
        let desired_snap = self.track.geometry.snap_offsets[snap_idx];
        let mut state_changed =
            delta.geometry_changed || delta.loop_changed || delta.channel_changed;

        // If external page changed while dragging, immediately retire the stale capture
        // and fall through to settle smoothly to the new accepted page.
        if self
            .swipe
            .is_some_and(|swipe| swipe.track_mode && swipe.page != page)
        {
            self.cancel_swipe(tree);
            state_changed = true;
        }

        if !self.track.initialized {
            self.snap_to_canonical(desired_snap);
            self.track.initialized = true;
            self.track.last_synced_page = Some(page);
            self.track.pending_drag_commit = None;
            self.track.pending_drag_free_commit = None;
            self.track.pending_move_dir = None;
            state_changed |= self.apply_track_presentation(tree);
            return (state_changed, delta.loop_changed);
        }

        if self.is_dragging() {
            if delta.geometry_changed || delta.channel_changed {
                state_changed |= self.apply_track_presentation(tree);
            }
            return (state_changed, delta.loop_changed);
        }

        // Detect rejected controlled drag commits so the track rebounds cleanly.
        let rejected_drag = !waiting_for_receipt
            && (self.track.pending_drag_commit.is_some_and(|p| p != page)
                || self
                    .track
                    .pending_drag_free_commit
                    .is_some_and(|p| p != page));
        if rejected_drag {
            self.track.pending_drag_commit = None;
            self.track.pending_drag_free_commit = None;
        }

        if self.track.last_synced_page != Some(page) || rejected_drag {
            if self.track.pending_drag_free_commit == Some(page) {
                self.track.pending_drag_free_commit = None;
                self.track.last_synced_page = Some(page);
            } else if self.track.pending_drag_commit == Some(page) {
                self.track.pending_drag_commit = None;
                self.track.last_synced_page = Some(page);
            } else {
                let current_pos = self.track.spring.position();
                let current_vel = if delta.axis_changed || delta.rtl_changed {
                    0.0
                } else {
                    self.track.spring.velocity()
                };
                let preferred_dir = self.track.pending_move_dir.take();
                let target = if self.track.geometry.can_loop && self.track.geometry.loop_span > 0.0
                {
                    modular_shortcut(
                        current_pos,
                        desired_snap,
                        self.track.geometry.loop_span,
                        preferred_dir,
                    )
                } else {
                    desired_snap
                };
                self.track.settling_free_coast = false;
                if tree.reduced_motion()
                    || delta.axis_changed
                    || ((current_pos - target).abs() <= PIXEL_SETTLE_POS
                        && current_vel.abs() <= PIXEL_SETTLE_VEL)
                {
                    self.snap_to_canonical(target);
                } else {
                    let vel = if self.track.geometry.can_loop {
                        current_vel
                    } else {
                        clamp_non_loop_launch_velocity(
                            current_pos,
                            target,
                            current_vel,
                            self.track.geometry.min_offset,
                            self.track.geometry.max_offset,
                            self.track.geometry.band_limit(),
                            self.spring_response,
                        )
                    };
                    self.track
                        .spring
                        .start_travel(current_pos, target, vel, self.spring_response);
                }
                self.track.last_synced_page = Some(page);
                state_changed = true;
            }
            state_changed |= self.apply_track_presentation(tree);
            return (state_changed, delta.loop_changed);
        }

        if tree.reduced_motion() && self.track.is_settling() {
            let target =
                if !self.drag_free || self.drag_free_snap || !self.track.settling_free_coast {
                    desired_snap
                } else if self.track.geometry.can_loop {
                    self.track.spring.target()
                } else {
                    self.track.spring.target().clamp(
                        self.track.geometry.min_offset,
                        self.track.geometry.max_offset,
                    )
                };
            self.snap_to_canonical(target);
            state_changed = true;
            state_changed |= self.apply_track_presentation(tree);
            return (state_changed, delta.loop_changed);
        }

        if delta.geometry_changed {
            if self.track.is_settling() {
                if delta.axis_changed {
                    self.snap_to_canonical(desired_snap);
                } else if !self.drag_free || self.drag_free_snap || !self.track.settling_free_coast
                {
                    let raw_pos = self.track.spring.position();
                    let current_pos =
                        if self.track.geometry.can_loop && self.track.geometry.loop_span > 0.0 {
                            raw_pos
                                + wrap_loop_delta(
                                    raw_pos,
                                    self.track.geometry.wrap_low,
                                    self.track.geometry.loop_span,
                                )
                        } else {
                            let band = self.track.geometry.band_limit();
                            raw_pos.clamp(
                                self.track.geometry.min_offset - band,
                                self.track.geometry.max_offset + band,
                            )
                        };
                    let current_vel = if delta.rtl_changed {
                        0.0
                    } else {
                        self.track.spring.velocity()
                    };
                    let target =
                        if self.track.geometry.can_loop && self.track.geometry.loop_span > 0.0 {
                            modular_shortcut(
                                current_pos,
                                desired_snap,
                                self.track.geometry.loop_span,
                                None,
                            )
                        } else {
                            desired_snap
                        };
                    let vel = if self.track.geometry.can_loop {
                        current_vel
                    } else {
                        clamp_non_loop_launch_velocity(
                            current_pos,
                            target,
                            current_vel,
                            self.track.geometry.min_offset,
                            self.track.geometry.max_offset,
                            self.track.geometry.band_limit(),
                            self.spring_response,
                        )
                    };
                    self.track
                        .spring
                        .start_travel(current_pos, target, vel, self.spring_response);
                } else {
                    let raw_pos = self.track.spring.position();
                    let mut target = self.track.spring.target();
                    let mut vel = if delta.rtl_changed {
                        0.0
                    } else {
                        self.track.spring.velocity()
                    };
                    let pos = if self.track.geometry.can_loop && self.track.geometry.loop_span > 0.0
                    {
                        let shift = wrap_loop_delta(
                            raw_pos,
                            self.track.geometry.wrap_low,
                            self.track.geometry.loop_span,
                        );
                        target += shift;
                        raw_pos + shift
                    } else {
                        target = target.clamp(
                            self.track.geometry.min_offset,
                            self.track.geometry.max_offset,
                        );
                        let band = self.track.geometry.band_limit();
                        let clamped = raw_pos.clamp(
                            self.track.geometry.min_offset - band,
                            self.track.geometry.max_offset + band,
                        );
                        vel = clamp_non_loop_launch_velocity(
                            clamped,
                            target,
                            vel,
                            self.track.geometry.min_offset,
                            self.track.geometry.max_offset,
                            band,
                            self.spring_response,
                        );
                        clamped
                    };
                    self.track
                        .spring
                        .start_travel(pos, target, vel, self.spring_response);
                }
            } else {
                let next_pos = if !self.drag_free
                    || self.drag_free_snap
                    || delta.axis_changed
                    || delta.rtl_changed
                    || !self.track.geometry.has_scroll_range()
                {
                    desired_snap
                } else if self.track.geometry.can_loop {
                    let p = self.track.spring.position();
                    p + wrap_loop_delta(
                        p,
                        self.track.geometry.wrap_low,
                        self.track.geometry.loop_span,
                    )
                } else {
                    self.track.spring.position().clamp(
                        self.track.geometry.min_offset,
                        self.track.geometry.max_offset,
                    )
                };
                self.snap_to_canonical(next_pos);
            }
            state_changed |= self.apply_track_presentation(tree);
        } else if delta.channel_changed {
            state_changed |= self.apply_track_presentation(tree);
        }
        (state_changed, delta.loop_changed)
    }

    pub(in crate::runtime) fn sync_track(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
    ) -> bool {
        let Some(control) = runtime.controls.get_mut(id) else {
            return false;
        };
        let has_track = control
            .parts
            .iter()
            .any(|part| part.owner.part == CAROUSEL_TRACK);
        let root = control.root;
        let writable = control.value_state.writable();
        let waiting = control.waiting_for_receipt();
        let (changed, loop_changed) = match &mut control.behavior {
            Behavior::Carousel(carousel) => carousel.sync_track_state(
                tree,
                root,
                &control.parts,
                &control.value_state.accepted,
                writable,
                waiting,
            ),
            _ => return false,
        };
        if has_track {
            runtime.index.track_carousels.insert(id);
        } else {
            runtime.index.track_carousels.remove(&id);
        }
        if loop_changed {
            if let Behavior::Carousel(carousel) = &mut runtime.controls[id].behavior {
                carousel.meta_outputs_pending = true;
            }
            runtime.queue_value_output(id);
        }
        changed
    }

    pub(in crate::runtime) fn sync_all_tracks(runtime: &mut BaseRuntime, tree: &mut UiTree) {
        if runtime.index.track_carousels.is_empty() {
            return;
        }
        let mut ids = std::mem::take(&mut runtime.scratch.carousel);
        ids.clear();
        ids.extend(runtime.index.track_carousels.iter().copied());
        for &id in &ids {
            if !runtime.controls.contains_key(id) {
                runtime.index.track_carousels.remove(&id);
                continue;
            }
            let changed = Self::sync_track(runtime, tree, id);
            if changed {
                let timer_changed = Self::sync_timer(runtime, tree, id);
                if timer_changed || changed {
                    runtime.project_synced_control(tree, id);
                }
            }
        }
        ids.clear();
        if ids.capacity() > runtime.scratch.carousel.capacity() {
            runtime.scratch.carousel = ids;
        }
    }

    pub(super) fn advance_track_spring(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        elapsed: Duration,
        reduced_motion: bool,
    ) -> bool {
        let _ = Self::sync_track(runtime, tree, id);
        let Behavior::Carousel(carousel) = &mut runtime.controls[id].behavior else {
            return false;
        };
        if !carousel.track.is_settling() {
            return false;
        }
        let mut projection_dirty = false;
        if reduced_motion {
            let target = carousel.track.spring.target();
            carousel.snap_to_canonical(target);
            projection_dirty = true;
        } else {
            let dt = elapsed.as_secs_f32().clamp(0.0, 0.25);
            let clamp_bounds = (!carousel.track.geometry.can_loop).then(|| {
                let band = carousel.track.geometry.band_limit();
                (
                    carousel.track.geometry.min_offset - band,
                    carousel.track.geometry.max_offset + band,
                )
            });
            let settled = carousel
                .track
                .spring
                .advance(dt, carousel.spring_response, clamp_bounds);
            if carousel.track.geometry.can_loop && carousel.track.geometry.loop_span > 0.0 {
                let pos = carousel.track.spring.position();
                let shift = wrap_loop_delta(
                    pos,
                    carousel.track.geometry.wrap_low,
                    carousel.track.geometry.loop_span,
                );
                if shift != 0.0 {
                    carousel.track.spring.shift_cycle(shift);
                }
            }
            if settled {
                carousel.track.settling_free_coast = false;
                projection_dirty = true;
            }
        }
        projection_dirty |= carousel.apply_track_presentation(tree);
        projection_dirty
    }

    pub(super) fn next_phase(
        &self,
        now: Duration,
        changed: bool,
        eligible: bool,
        interrupted: bool,
    ) -> CarouselPhase {
        let countdown = if changed {
            CarouselPhase::Idle
        } else {
            self.phase
        };
        let remaining = match countdown {
            CarouselPhase::Autoplay { deadline } => Some(deadline.saturating_sub(now)),
            CarouselPhase::Paused { remaining } | CarouselPhase::Dragging { remaining } => {
                remaining
            }
            CarouselPhase::Idle | CarouselPhase::Settling(_) => None,
        };
        if self.is_dragging() {
            CarouselPhase::Dragging { remaining }
        } else if self.is_settling() {
            CarouselPhase::Settling(self.last_page.is_some_and(|page| page.manual))
        } else if self.autoplay_paused {
            CarouselPhase::Paused { remaining: None }
        } else if !eligible {
            CarouselPhase::Idle
        } else if interrupted || self.swipe.is_some() {
            CarouselPhase::Paused { remaining }
        } else {
            let deadline = match countdown {
                CarouselPhase::Autoplay { deadline } => deadline,
                _ => now.saturating_add(remaining.unwrap_or(self.autoplay)),
            };
            CarouselPhase::Autoplay { deadline }
        }
    }

    pub(in crate::runtime) fn sync_timer(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
    ) -> bool {
        let control = &runtime.controls[id];
        let root = control.root;
        let surface = tree.interaction_root(root);
        let Behavior::Carousel(carousel) = &control.behavior else {
            return false;
        };
        let stale_swipe = carousel.swipe.is_some_and(|swipe| {
            !carousel.swipe_is_current(tree, control, swipe) || !swipe.has_capture(tree)
        });
        let snaps = carousel.snaps(control);
        let pages = snaps.pages;
        let accepted = positive(control.accepted_value());
        let page = snaps.page;
        let manual = matches!(
            control.value_state.reason,
            ChangeReason::StepKey | ChangeReason::Drag | ChangeReason::TriggerToggle
        );
        let has_status = control.part(STATUS).is_some_and(|node| {
            crate::controls::semantic_relation_target(tree, root, node)
                && tree
                    .text_content(node)
                    .is_none_or(|text| !text.as_str().is_empty())
        });
        let waiting = control.waiting_for_receipt();
        let rotating_write = !carousel.autoplay.is_zero()
            && waiting
            && control.reason() == ChangeReason::Programmatic;
        let interrupted = waiting
            || !tree.window_has_focus(surface)
            || tree
                .pseudo_state(root)
                .intersects(P::HOVERED | P::FOCUS_WITHIN)
            || control
                .parts
                .iter()
                .any(|part| tree.pseudo_state(part.node).contains(P::HOVERED));
        let now = runtime.timed.now(tree);
        let reduced_motion = tree.reduced_motion();
        let can_interact = ControlAdmission::Routed(surface, SeatId::PRIMARY).allows(
            tree,
            root,
            Interaction::Edit,
        );
        let has_next = snaps.destination(Move::Next).is_some();

        let Behavior::Carousel(carousel) = &mut runtime.controls[id].behavior else {
            return false;
        };
        let mut presentation_changed = false;
        if stale_swipe && let Some(swipe) = carousel.swipe {
            presentation_changed |= carousel.cancel_swipe_and_recover(tree, &snaps, swipe);
        }
        if reduced_motion && carousel.is_settling() {
            carousel.snap_settling_spring_to_target(tree);
            presentation_changed = true;
        }
        let previous = carousel.last_page;
        let changed = previous.is_some_and(|old| old.visible != page);
        let manually_changed =
            changed && manual && previous.is_some_and(|old| old.accepted != accepted);
        let at_last = pages > 0 && page >= pages;
        if changed {
            if !at_last {
                carousel.autoplay_resume_wrap = false;
            } else if carousel.stop_on_last && !carousel.autoplay.is_zero() {
                carousel.autoplay_paused = true;
                carousel.autoplay_resume_wrap = false;
            }
        } else if previous.is_none()
            && at_last
            && carousel.stop_on_last
            && !carousel.autoplay.is_zero()
            && !carousel.autoplay_resume_wrap
        {
            carousel.autoplay_paused = true;
        }
        let blocked_by_stop_on_last =
            carousel.stop_on_last && at_last && !carousel.autoplay_resume_wrap;
        let eligible = !carousel.autoplay.is_zero()
            && !reduced_motion
            && can_interact
            && has_next
            && !blocked_by_stop_on_last;
        // A controlled rotation stops the timer while its write is in flight.
        // Keep the old page silent until the host publishes the new one.
        carousel.last_page = Some(PageTransition {
            accepted,
            visible: page,
            manual: if changed {
                manually_changed
            } else {
                previous.is_none_or(|old| old.manual)
            },
        });
        let before = carousel.phase;
        carousel.phase = if rotating_write {
            CarouselPhase::Settling(false)
        } else {
            carousel.next_phase(now, changed, eligible, interrupted)
        };
        let settling_spring = carousel.is_settling();
        if settling_spring {
            if !runtime
                .timed
                .schedule_motion(tree, id, root, WakeReason::Controller)
            {
                carousel.snap_settling_spring_to_target(tree);
                presentation_changed = true;
                carousel.phase = if rotating_write {
                    CarouselPhase::Settling(false)
                } else {
                    carousel.next_phase(now, false, eligible, interrupted)
                };
                if let CarouselPhase::Autoplay { deadline } = carousel.phase {
                    if !runtime.timed.schedule_deadline(
                        tree,
                        id,
                        root,
                        WakeReason::Controller,
                        deadline,
                    ) {
                        carousel.phase = CarouselPhase::Idle;
                    }
                } else {
                    runtime.timed.remove(&id);
                }
            }
        } else if let CarouselPhase::Autoplay { deadline } = carousel.phase {
            if !runtime
                .timed
                .schedule_deadline(tree, id, root, WakeReason::Controller, deadline)
            {
                carousel.phase = CarouselPhase::Idle;
            }
        } else {
            runtime.timed.remove(&id);
        }
        if manually_changed && page > 0 && !(has_status && carousel.live_status()) {
            tree.announce(
                surface,
                format!("Page {page} of {pages}"),
                LiveRegion::Polite,
            );
        }
        let active = carousel.autoplay();
        if active {
            runtime.active.autoplay_carousels.insert(id);
        } else {
            runtime.active.autoplay_carousels.remove(&id);
        }
        before != carousel.phase || presentation_changed
    }

    pub(in crate::runtime) fn refresh_timers(runtime: &mut BaseRuntime, tree: &mut UiTree) {
        if runtime.active.autoplay_carousels.is_empty() {
            return;
        }
        let mut ids = std::mem::take(&mut runtime.scratch.carousel);
        ids.clear();
        ids.extend(runtime.active.autoplay_carousels.iter().copied());
        for &id in &ids {
            if !runtime.controls.contains_key(id) {
                runtime.active.autoplay_carousels.remove(&id);
                continue;
            }
            if Self::sync_timer(runtime, tree, id) {
                runtime.project(tree, id);
            }
            if matches!(&runtime.controls[id].behavior, Behavior::Carousel(carousel) if !carousel.autoplay())
            {
                runtime.active.autoplay_carousels.remove(&id);
            }
        }
        ids.clear();
        if ids.capacity() > runtime.scratch.carousel.capacity() {
            runtime.scratch.carousel = ids;
        }
    }

    pub(in crate::runtime) fn autoplay(&self) -> bool {
        // The timer refresh also reconciles swipes and settling springs when events target elsewhere.
        !self.autoplay.is_zero() && !self.autoplay_paused
            || self.swipe.is_some()
            || self.is_settling()
    }

    pub(in crate::runtime) fn rebase_deadlines(
        &mut self,
        old: Duration,
        now: Duration,
    ) -> Option<Duration> {
        if let Some(swipe) = &mut self.swipe {
            swipe.sampled_at = now.saturating_sub(old.saturating_sub(swipe.sampled_at));
        }
        if let CarouselPhase::Autoplay { deadline } = &mut self.phase {
            *deadline = now.saturating_add(deadline.saturating_sub(old));
            Some(*deadline)
        } else {
            None
        }
    }

    pub(crate) fn advance(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        elapsed: Duration,
        reduced_motion: bool,
    ) {
        let has_track = runtime.controls[id].part(CAROUSEL_TRACK).is_some();
        let mut need_project = false;
        if has_track {
            need_project |= Self::advance_track_spring(runtime, tree, id, elapsed, reduced_motion);
        }
        if reduced_motion {
            if Self::sync_timer(runtime, tree, id) || need_project {
                runtime.project(tree, id);
            }
            return;
        }
        let settling = matches!(
            &runtime.controls[id].behavior,
            Behavior::Carousel(carousel) if carousel.is_settling()
        );
        if settling {
            if need_project {
                runtime.project_synced_control(tree, id);
            }
            return;
        }
        let due = {
            let control = &runtime.controls[id];
            match &control.behavior {
                Behavior::Carousel(carousel) => matches!(
                    carousel.phase,
                    CarouselPhase::Autoplay { deadline } if deadline <= runtime.timed.now(tree)
                ),
                _ => false,
            }
        };
        if due {
            let root = runtime.controls[id].root;
            let origin = EditOrigin {
                target: root,
                surface: tree.interaction_root(root),
                seat: SeatId::PRIMARY,
                source: ChangeSource::Programmatic,
            };
            Self::commit(
                runtime,
                tree,
                store,
                id,
                origin,
                Move::Next,
                ChangeReason::Programmatic,
            );
            if Self::sync_timer(runtime, tree, id) || need_project {
                runtime.project(tree, id);
            }
            return;
        }
        if Self::sync_timer(runtime, tree, id) || need_project {
            runtime.project(tree, id);
        }
    }
}
