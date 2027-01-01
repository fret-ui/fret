//! Wake demand, host clock advancement and per-frame scheduling of retained motion.

use super::marker::MarkerBudget;
use super::state::{AnimationPlayer, AnimationSlot, ExitPhase, NodeMotion, Timeline};
use super::{MarkerEvent, MotionProperty, finite};
use crate::tree::NodeCapabilities as Caps;
use crate::tree::accessors;
use crate::value::update;
use crate::{
    ChangeSource, ClockDomain, EventKind, NodeId, PseudoState, SeatId, UiTree, UiValue, WakeDemand,
};
use smallvec::SmallVec;
use std::ops::Bound::{Excluded, Unbounded};
use std::time::Duration;

impl UiTree {
    /// Inspects scheduler state without consuming requests or advancing time.
    /// This opt-in diagnostic can traverse retained nodes. Tree-wide signals
    /// with no public per-surface attribution are returned with no node ID.
    pub fn active_wake_sources(&self, root: NodeId) -> Vec<crate::diagnostics::WakeSource> {
        use crate::diagnostics::WakeSourceKind::*;

        let mut sources = Vec::new();
        if self.kind(root).is_none() {
            return sources;
        }
        let mut add = |kind, node| sources.push(crate::diagnostics::WakeSource { kind, node });
        let on_surface = |id| self.interaction_root(id) == root || self.is_within(id, root);
        for &id in self.motion.active.iter().filter(|&&id| on_surface(id)) {
            let node = &self.motion.nodes[&id];
            if node.frozen {
                continue;
            }
            for _ in node
                .transitions
                .iter()
                .filter(|track| track.running.is_some() || track.retained_for_reopen)
            {
                add(Transition, Some(id));
            }
            if node.exit_phase.is_some() {
                add(Exit, Some(id));
            }
            if let Some(player) = &node.player {
                for (timeline, _) in player.waking_timelines(self, id) {
                    let kind = if timeline.repeats_forever() {
                        RepeatingAnimation
                    } else {
                        Animation
                    };
                    add(kind, Some(id));
                }
            }
        }
        for &id in self.motion.starting.iter().filter(|&&id| on_surface(id)) {
            add(Entrance, Some(id));
        }
        if self.motion.flips.running() {
            for id in self.node_ids().filter(|&id| on_surface(id)) {
                if self
                    .bounds(id)
                    .is_some_and(|bounds| self.motion.flips.projection(id, bounds).is_some())
                {
                    add(LayoutTransition, Some(id));
                }
            }
        }
        for &id in self.dirty_nodes().iter().filter(|&&id| on_surface(id)) {
            if self.dirty_flags(id).contains(crate::DirtyFlags::LAYOUT) {
                add(PendingLayout, Some(id));
            }
        }
        if self.caret_redraw_after(root).is_some() {
            add(CaretBlink, self.focused());
        }
        if self.text_selection_scroll_active(root) {
            add(TextSelectionScroll, self.focused());
        }
        if self.keymap_needs_frame()
            && self
                .pending_key_chord()
                .is_some_and(|chord| chord.surface == root)
        {
            add(ShortcutTimer, Some(root));
        }
        for (active, kind) in [
            (self.has_tooltip_work(), TooltipTimer),
            (self.has_safe_corridor_work(), SafeCorridorTimer),
            (self.has_edge_scroll_work(), EdgeScroll),
            (self.scroll_motion.running(), ScrollMotion),
            (self.has_gamepad_work(), Gamepad),
            (self.has_text_effect_work(), TextEffect),
            (self.has_anim_frame_request(), ExternalFrameRequest),
        ] {
            if active {
                add(kind, None);
            }
        }
        sources.sort_unstable();
        sources
    }
}

impl UiTree {
    accessors! {
        /// Returns the runtime's current reduced-motion preference.
        pub fn reduced_motion(&self) -> bool = self.motion.reduced;
        /// Monotonic real time accumulated from the caller's accepted animation ticks.
        pub fn motion_time(&self) -> Duration = self.motion_time_in(ClockDomain::Real);
        /// Elapsed seconds sampled by text effects. Time advances while visible effects are active.
        pub fn text_effect_time(&self) -> f32 = self.motion.text_effect_time.as_secs_f32();
        /// Changes when the runtime's reduced-motion preference changes.
        pub fn motion_preference_revision(&self) -> u64 = self.motion.preference_revision;
        /// Reports retained work that needs continuous frame ticks or caller-driven input timeouts.
        /// Use [`Self::surface_wake_demand`] to include delayed real-time timelines.
        pub fn has_active_animations(&self) -> bool = self.has_motion_work(|timeline, clock| {
            timeline.wake(self, clock, self.frame_monotonic_ns()) == WakeDemand::ContinuousFrame
        });
        /// Applies the host's reduced-motion preference and resamples motion at the current clock time.
        pub fn set_reduced_motion(&mut self, reduced: bool) -> () = {
            if update(&mut self.motion.reduced, reduced) {
                self.motion.preference_revision = crate::tree::next_identity();
                let mut after = None;
                while let Some((seat, id)) = self.next_focused_seat(after) {
                    after = Some(seat);
                    self.reset_caret_blink(id);
                }
                self.invalidate_visible_text_effects(false);
                let _ = self.tick_scroll_motion(0.0);
                let _ = self.tick_retained_motion([0.0; 2]);
                if reduced { self.settle_budgeted_exits(); }
                let _ = self.tick_text_effects(0.0);
                let mut backdrop_targets = smallvec::SmallVec::<[NodeId; 4]>::new();
                for layer in self.layers().paint_order() {
                    if layer.backdrop_scale < 1.0
                        && let Some(surface) = self.layer_surface(layer.root)
                    {
                        let target = self.layer_local_extent(layer.root).unwrap_or(surface);
                        if !backdrop_targets.contains(&target) {
                            backdrop_targets.push(target);
                        }
                    }
                }
                for target in backdrop_targets {
                    self.invalidate(
                        target,
                        crate::DirtyFlags::PAINT,
                        crate::observe::InvalidationCause::Interaction,
                    );
                }
            }
        };
        pub(crate) fn animate_property(&mut self, id: NodeId, prop: MotionProperty, value: &UiValue) -> bool =
            prop.value(value).is_some_and(|value| self.apply_motion(id, prop, value, true));
    }

    fn has_motion_work(&self, timeline_is_active: impl Fn(&Timeline, ClockDomain) -> bool) -> bool {
        !self.motion.pending_exits.is_empty()
            || self.scroll_motion.running()
            || self.has_edge_scroll_work()
            || self.has_gamepad_work()
            || self.keymap_needs_frame()
            || self.has_text_effect_work()
            || self
                .focus_surface(SeatId::PRIMARY)
                .is_some_and(|root| self.text_selection_scroll_active(root))
            || self.motion.flips.running()
            || !self.motion.starting.is_empty()
            || self.motion.active.iter().any(|&id| {
                let node = &self.motion.nodes[&id];
                !node.frozen
                    && (node.exit_needs_frame()
                        || node.transitions_need_frame()
                        || node.player.as_ref().is_some_and(|player| {
                            player
                                .waking_timelines(self, id)
                                .any(|(timeline, _)| timeline_is_active(timeline, node.clock))
                        }))
            })
    }

    /// Returns the accumulated caller-supplied time for a motion domain.
    pub fn motion_time_in(&self, clock: ClockDomain) -> Duration {
        self.motion.elapsed[clock.index()]
    }

    /// Maps a crossing on the selected clock to real seconds from the latest tick's start.
    pub fn motion_subframe_offset_s(&self, clock: ClockDomain, crossing: Duration) -> f32 {
        let before = self.motion.frame_start[clock.index()];
        let elapsed = self.motion_time_in(clock).saturating_sub(before);
        if elapsed.is_zero() {
            return 0.0;
        }
        let fraction = crossing.saturating_sub(before).div_duration_f64(elapsed);
        fraction.min(1.0) as f32 * self.motion.real_dt
    }

    /// Returns the domain of the node's paint transitions, timelines and layout transitions.
    pub fn motion_clock_domain(&self, id: NodeId) -> ClockDomain {
        self.motion
            .nodes
            .get(&id)
            .map_or(ClockDomain::Real, |node| node.clock)
    }

    /// Selects the delta applied to this node on future ticks. Children own their own domain.
    pub fn set_motion_clock_domain(&mut self, id: NodeId, clock: ClockDomain) {
        if self.kind(id).is_none() || clock == self.motion_clock_domain(id) {
            return;
        }
        let now = self.frame_monotonic_ns();
        self.note(id, Caps::MOTION);
        let node = self.motion.nodes.entry(id).or_default();
        node.clock = clock;
        if clock == ClockDomain::Real
            && let Some(player) = &mut node.player
        {
            player.anchor_delays((!node.frozen).then_some(now));
        }
        self.motion.prune_idle(id);
    }

    /// Captures the input or programmatic origin at a motion commit.
    pub fn motion_origin(&self) -> (ChangeSource, SeatId) {
        self.cue_origin()
    }

    /// Queues a sampled timeline marker in the usual cue or action channel.
    pub fn emit_motion_marker(
        &mut self,
        id: NodeId,
        origin: (ChangeSource, SeatId),
        marker: &MarkerEvent,
    ) -> bool {
        self.emit_motion_marker_at(id, origin, marker, 0.0)
    }

    /// Queues a marker at a real-time offset from the start of the current host frame.
    pub fn emit_motion_marker_at(
        &mut self,
        id: NodeId,
        origin: (ChangeSource, SeatId),
        marker: &MarkerEvent,
        subframe_offset_s: f32,
    ) -> bool {
        if self
            .motion
            .marker_budget
            .as_ref()
            .is_some_and(MarkerBudget::saturated)
        {
            return false;
        }
        let emitted = match marker {
            MarkerEvent::Cue(cue) => self.try_emit_cue_spec(
                id,
                crate::input::CueTrigger::AnimationMarker,
                origin,
                self.center(id),
                cue,
                subframe_offset_s,
            ),
            MarkerEvent::Emit(action) => {
                self.emit_trigger(id, *action, None, origin.0, origin.1);
                true
            }
        };
        if let Some(budget) = &mut self.motion.marker_budget {
            budget.record_external(emitted);
        }
        emitted
    }

    pub(crate) fn resume_motion_cues(&mut self) {
        if let Some(budget) = &mut self.motion.marker_budget {
            budget.resume_cues();
        }
    }

    /// Advances motion on the first presentation of a caller-supplied frame epoch.
    /// Epochs increase independently for each tree. Repeated or older epochs leave time unchanged.
    #[must_use]
    pub fn tick_animations_for_frame(&mut self, epoch: u64, delta_seconds: f32) -> bool {
        self.tick_animations_domains_for_frame(epoch, delta_seconds, delta_seconds)
    }

    /// Advances both domains once for a shared frame epoch.
    #[must_use]
    pub fn tick_animations_domains_for_frame(
        &mut self,
        epoch: u64,
        real_dt: f32,
        sim_dt: f32,
    ) -> bool {
        if self.motion.frame_epoch.is_some_and(|last| epoch <= last) {
            return self.has_motion_work(|_, _| true);
        }
        if self
            .motion
            .catch_up_epoch
            .is_some_and(|pending| pending != epoch)
        {
            self.motion.catching_up = false;
            self.motion.wheel_clock.interval = None;
        }
        self.motion.frame_epoch = Some(epoch);
        self.motion.catch_up_epoch = None;
        self.tick_motion_frame(real_dt, sim_dt)
    }

    /// Samples an injected frame clock and advances existing tracks before publication.
    /// The first sample uses the provided step. Subsequent samples advance Real by
    /// the monotonic difference and Sim by the provided step. Finish this epoch
    /// with [`Self::tick_animations_domains_for_frame`] and zero additional deltas.
    pub fn catch_up_frame_clock(&mut self, clock: crate::FrameClockSample) {
        self.catch_up_frame(clock, true);
    }

    /// Advances both domains by the supplied step and samples absolute wake deadlines.
    /// Finish this epoch with [`Self::tick_animations_domains_for_frame`] and zero deltas.
    pub fn catch_up_frame_step(&mut self, clock: crate::FrameClockSample) {
        self.catch_up_frame(clock, false);
    }

    fn catch_up_frame(&mut self, clock: crate::FrameClockSample, wall_clock: bool) {
        let crate::FrameClockSample {
            frame_epoch,
            monotonic_ns,
            dt_seconds,
        } = clock;
        if self
            .motion
            .frame_epoch
            .is_some_and(|last| frame_epoch <= last)
            || self
                .motion
                .catch_up_epoch
                .is_some_and(|last| frame_epoch <= last)
        {
            return;
        }
        let now = self
            .motion
            .frame_ns
            .map_or(monotonic_ns, |last| last.max(monotonic_ns));
        let previous = self.motion.frame_ns.replace(now).filter(|_| wall_clock);
        self.motion.wheel_clock.interval =
            previous.filter(|&last| last < now).map(|last| (last, now));
        let real_dt = previous.map_or(dt_seconds, |last| {
            Duration::from_nanos(now - last).as_secs_f32()
        });
        if self.motion.catch_up_epoch.is_some() {
            self.motion.catching_up = false;
        }
        self.motion.catch_up_epoch = Some(frame_epoch);
        self.sample_frame_time(now);
        if !self.motion.catching_up {
            let _ = self.catch_up_animations(real_dt, dt_seconds);
        }
    }

    /// Advances motion and input, and reports pending work or frame changes.
    /// Sample [`Self::surface_wake_demand`] for the presenting surface's schedule.
    #[must_use]
    pub fn tick_animations(&mut self, delta_seconds: f32) -> bool {
        self.tick_animations_domains(delta_seconds, delta_seconds)
    }

    /// Advances each motion domain by its caller-supplied delta. Input always uses real time.
    #[must_use]
    pub fn tick_animations_domains(&mut self, real_dt: f32, sim_dt: f32) -> bool {
        self.motion.wheel_clock.interval = None;
        let busy = self.tick_motion_frame(real_dt, sim_dt);
        if let Some(budget) = self.motion.marker_budget.take() {
            self.motion.marker_after = budget.rotate_after();
        }
        busy
    }

    fn tick_motion_frame(&mut self, real_dt: f32, sim_dt: f32) -> bool {
        self.end_input_frame();
        if !std::mem::take(&mut self.motion.catching_up) {
            self.begin_motion_frame();
        }
        let deltas = self.advance_motion_clock(real_dt, sim_dt);
        let dt = self.motion.real_dt;
        let mut busy = self.reap_mount_interaction_scopes()
            | self.reconcile_revoked_transfer_drags()
            | self.tick_frame_caret(dt)
            | self.tick_gamepad_navigation()
            | self.tick_scroll_motion(dt);
        busy |= self.tick_text_selection_scroll(dt)
            | self.tick_edge_scroll(dt)
            | self.tick_safe_corridors()
            | self.tick_spring_loads()
            | self.tick_retained_motion(deltas);
        self.reconcile_active_pointer_hover();
        let busy = busy
            | self.tick_all_tooltips(dt)
            | self.tick_keymap(dt)
            | self.tick_text_effects(deltas[ClockDomain::Real.index()]);
        if self.motion.reconciliation_depth == 0 {
            self.motion.clear_snap_barriers();
        }
        busy
    }

    /// Advances existing motion to the input boundary on separate real and simulation clocks.
    /// Call before applying new input or style targets, then pass zero additional
    /// deltas to the normal tick. The normal tick still advances input by the full
    /// real interval and shares this frame's remaining marker budget.
    #[must_use]
    pub fn catch_up_animations(&mut self, real_dt: f32, sim_dt: f32) -> bool {
        if !self.motion.catching_up {
            self.begin_motion_frame();
            self.motion.catching_up = true;
        }
        let deltas = self.advance_motion_clock(real_dt, sim_dt);
        self.tick_retained_motion(deltas)
            | self.tick_text_effects(deltas[ClockDomain::Real.index()])
    }

    fn begin_motion_frame(&mut self) {
        self.motion.tick_count = self.motion.tick_count.wrapping_add(1);
        self.motion
            .flips
            .expire_shared_element_departures(self.motion.tick_count);
        self.motion.frame_start = self.motion.elapsed;
        self.motion.real_dt = 0.0;
        if let Some(budget) = self.motion.marker_budget {
            self.motion.marker_after = budget.rotate_after();
        }
        self.motion.marker_budget = Some(MarkerBudget::default());
    }

    pub(super) fn frame_marker_budget(&self) -> MarkerBudget {
        self.motion.marker_budget.unwrap_or_default()
    }

    pub(super) fn restore_frame_marker_budget(&mut self, budget: MarkerBudget) {
        if self.motion.marker_budget.is_some() {
            self.motion.marker_budget = Some(budget);
        }
    }

    fn advance_motion_clock(&mut self, real_dt: f32, sim_dt: f32) -> [f32; 2] {
        let deltas = [real_dt, sim_dt].map(|delta| finite(delta).max(0.0));
        let real = deltas[ClockDomain::Real.index()];
        if let Some(budget) = &mut self.motion.marker_budget {
            budget.sample_interval(self.motion.real_dt, real);
        }
        self.motion.real_dt += real;
        for (elapsed, seconds) in self.motion.elapsed.iter_mut().zip(deltas) {
            if let Ok(delta) = Duration::try_from_secs_f32(seconds) {
                *elapsed = elapsed.saturating_add(delta);
            }
        }
        deltas
    }

    pub(crate) fn anchor_motion_delays(&mut self, now: u64) {
        for node in self.motion.nodes.values_mut() {
            if let Some(player) = node.player.as_mut() {
                player.anchor_delays((!node.frozen).then_some(now));
            }
        }
    }

    pub(crate) fn refresh_motion_visibility(&mut self, root: NodeId) {
        if self.motion.active.is_empty() {
            return;
        }
        let now = self.frame_monotonic_ns();
        let mut nodes = std::mem::take(&mut self.motion.nodes);
        for &id in &self.motion.active {
            let Some(node) = nodes.get_mut(&id) else {
                continue;
            };
            if node.frozen || !self.surface_ancestors(id).any(|ancestor| ancestor == root) {
                continue;
            }
            let Some(player) = &mut node.player else {
                continue;
            };
            let mut painted = None;
            for timeline in player
                .timelines
                .iter_mut()
                .filter_map(AnimationSlot::playing_mut)
            {
                if timeline.repeats_forever() && timeline.elapsed < 0.0 {
                    let eligible = timeline.paint_eligible(self, id, &mut painted);
                    timeline.anchor_delay(eligible.then_some(now));
                }
            }
        }
        self.motion.nodes = nodes;
    }

    pub(super) fn tick_node_transitions(
        &mut self,
        id: NodeId,
        node: &mut NodeMotion,
        dt: f32,
        reduced: bool,
    ) -> bool {
        let mut busy = false;
        let mut remove_shadow = [false; 2];
        let occupant = self.occupant_id(id);
        for transition in &mut node.transitions {
            if node.exit_phase.is_none() && occupant != Some(transition.occupant) {
                transition.running = None;
                transition.retained_for_reopen = false;
                transition.remove_shadow_on_end = false;
                continue;
            }
            if let Some(value) = transition.tick(dt, reduced) {
                let property = transition.property;
                busy |= if !matches!(property, MotionProperty::MaterialParam(_))
                    && let Some(player) = node.player.as_mut()
                {
                    player.apply_underlying(self, id, property, value)
                } else {
                    self.apply_transition_sample(id, property, value, node.player.as_deref_mut())
                };
                if transition.running.is_none() {
                    if std::mem::take(&mut transition.remove_shadow_on_end)
                        && let Some(shadow) = transition.property.shadow()
                    {
                        remove_shadow[usize::from(shadow.inset)] = true;
                    }
                    if node.exit_phase.is_some()
                        && let Some(epoch) = self.transition_epoch(id)
                    {
                        self.trigger_transition_completion(
                            id,
                            &EventKind::TransitionEnd,
                            ChangeSource::Programmatic,
                            self.event_seat(),
                            epoch,
                        );
                    } else {
                        let _ =
                            self.trigger(id, &EventKind::TransitionEnd, ChangeSource::Programmatic);
                    }
                }
            }
            if transition.running.is_none() && node.exit_phase.is_none() {
                transition.retained_for_reopen = false;
            }
        }
        node.transitions
            .retain(|track| !track.temporary || track.running.is_some());
        for inset in [false, true] {
            if !remove_shadow[usize::from(inset)]
                || node.transitions.iter().any(|track| {
                    track.running.is_some()
                        && track
                            .property
                            .shadow()
                            .is_some_and(|shadow| shadow.inset == inset)
                })
            {
                continue;
            }
            if let Some(player) = node
                .player
                .as_mut()
                .filter(|player| player.owns_shadow(inset))
            {
                player.base_shadow_absent[usize::from(inset)] = true;
            } else {
                busy |= self.remove_shadow_entry(id, inset);
            }
        }
        busy
    }

    fn tick_retained_motion(&mut self, deltas: [f32; 2]) -> bool {
        let reduced = self.reduced_motion();
        let mut busy = self.tick_layout_transitions(deltas);
        while let Some(id) = self.motion.starting.pop_first() {
            self.set_pseudo_state(id, PseudoState::STARTING, false);
            busy = true;
        }
        let mut nodes = std::mem::take(&mut self.motion.nodes);
        let mut active = std::mem::take(&mut self.motion.active);
        let marker_after = self.motion.marker_after;
        let mut finished_layers = SmallVec::<[_; 2]>::new();
        let mut invisible_exits = std::mem::take(&mut self.motion.invisible_exits);
        let mut budget = self.frame_marker_budget();
        self.drain_exit_markers(&mut budget);
        busy |= !self.motion.pending_exits.is_empty();
        let mut tick_node = |id| {
            let Some(node) = nodes.get_mut(&id) else {
                return false;
            };
            if node.frozen {
                return true;
            }
            let dt = deltas[node.clock.index()];
            let waiting_for_styles = node.exit_phase == Some(ExitPhase::AwaitingStyles)
                && !reduced
                && !node.transitions_suspended;
            let occupant = self.occupant_id(id);
            busy |= self.tick_node_transitions(id, node, dt, reduced);
            let (mut changed, timelines_running) =
                node.player.as_mut().map_or((false, false), |player| {
                    player.tick(self, id, dt, &mut budget)
                });
            let exit_running = node
                .player
                .as_ref()
                .is_some_and(|player| player.exit_running());
            let transitions_running = node.transitions_running();
            if node.exit_phase.is_some()
                && !waiting_for_styles
                && !transitions_running
                && !exit_running
            {
                node.settle_exit(occupant);
                if self.layers.contains(id) {
                    if let Some(player) = &mut node.player {
                        player.exits.clear();
                        changed = true;
                    }
                    finished_layers.push(id);
                }
            }
            if changed {
                busy |= node.update_player(self, id);
            }
            if node.exit_phase == Some(ExitPhase::Animating)
                && transitions_running != exit_running
                && if transitions_running {
                    node.exit_opacity_transition().is_some()
                } else {
                    node.player
                        .as_deref()
                        .is_some_and(AnimationPlayer::exit_can_retire)
                }
            {
                invisible_exits.push(id);
            }
            busy |= transitions_running || node.exit_needs_frame() || timelines_running;
            let keep_active = node.running();
            if node.is_empty() {
                nodes.remove(&id);
            }
            keep_active
        };
        if let Some(after) = marker_after {
            let mut prune = false;
            for &id in active
                .range((Excluded(after), Unbounded))
                .chain(active.range(..=after))
            {
                prune |= !tick_node(id);
            }
            if prune {
                active.retain(|id| nodes.get(id).is_some_and(NodeMotion::running));
            }
        } else {
            active.retain(|&id| tick_node(id));
        }
        self.motion.nodes = nodes;
        self.motion.active = active;
        if self.motion.marker_budget.is_some() {
            self.restore_frame_marker_budget(budget);
        } else {
            self.motion.marker_after = budget.rotate_after();
        }
        busy |= self.retire_invisible_exits(&mut invisible_exits, &mut finished_layers);
        self.motion.invisible_exits = invisible_exits;
        for id in finished_layers {
            let _ = self.finish_layer_exit(id);
            self.set_pseudo_state(id, PseudoState::ENDING | PseudoState::EXITING, false);
            busy = true;
        }
        busy
    }

    fn tick_text_effects(&mut self, delta_seconds: f32) -> bool {
        if self.reduced_motion() || self.text_effect_nodes.is_empty() {
            return false;
        }
        let Ok(delta) = Duration::try_from_secs_f32(delta_seconds) else {
            return self.has_text_effect_work();
        };
        if delta.is_zero() {
            return self.has_text_effect_work();
        }
        if !self.invalidate_visible_text_effects(true) {
            return false;
        }
        self.motion.text_effect_time = self.motion.text_effect_time.saturating_add(delta);
        true
    }
}
