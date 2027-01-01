//! Route incoming scroll samples and issue per-axis write leases.

use super::{ScrollOwner, ScrollSession, WHEEL_IDLE_SECONDS, WheelLock, WheelSequence};
use crate::behaviors::Interaction;
use crate::input::{DispatchOptions, OwnerStamp, PointerPhase, ScrollPhase};
use crate::tree::NodeCapabilities as Caps;
use crate::tree::update_sparse;
use crate::{
    InputDeviceId, InputEvent, InputResponse, InputRoutingVerdict, Modifiers, NodeId, OccupantId,
    PointerId, ScrollSample, ScrollSessionState, ScrollSourceId, ScrollWriteLease, SeatId,
    SeatStamp, UiTree,
};
use std::mem;

impl UiTree {
    /// Dispatches one precise scroll sample with its original device, sequence, and clock.
    #[must_use]
    pub fn dispatch_scroll_sample(&mut self, root: NodeId, sample: ScrollSample) -> InputResponse {
        self.dispatch_scroll_sample_with_options(
            root,
            sample,
            Modifiers::default(),
            DispatchOptions::default(),
        )
    }

    /// Dispatches a precise scroll sample with explicit modifiers and routing options.
    #[must_use]
    pub fn dispatch_scroll_sample_with_options(
        &mut self,
        root: NodeId,
        sample: ScrollSample,
        modifiers: Modifiers,
        options: DispatchOptions<'_>,
    ) -> InputResponse {
        self.dispatch_scroll_sample_with(root, sample, modifiers, options, |_, _| None)
    }

    /// Lets a controller consume an admitted scroll update with its physical ownership in scope.
    #[must_use]
    pub fn dispatch_scroll_sample_with(
        &mut self,
        root: NodeId,
        sample: ScrollSample,
        modifiers: Modifiers,
        options: DispatchOptions<'_>,
        handle: impl FnOnce(&mut UiTree, &InputEvent) -> Option<InputResponse>,
    ) -> InputResponse {
        self.start_number_wheel_dispatch();
        let owner = ScrollOwner::physical(root, sample.source);
        if self
            .scroll_motion
            .sessions
            .get(&owner)
            .is_some_and(|session| !self.scroll_seat_live(owner, session.seat))
        {
            self.cancel_scroll_owner(owner);
        }
        let prior = self.scroll_motion.sessions.get(&owner);
        // A sample can be offered to multiple surfaces. Each receiver begins its own participation.
        if (sample.phase == ScrollPhase::Started) == prior.is_some() {
            let device = sample.source.device;
            let seat = self.pointer_device_seat(device);
            let consumed = prior.is_some()
                || sample.phase == ScrollPhase::Moved
                    && !self.wheel_hits_engine_only(root, seat, sample.point, options.hit_filter);
            return self.finish_input_dispatch(
                root,
                seat,
                InputResponse {
                    consumed,
                    pointer_device: device,
                    verdict: if consumed {
                        InputRoutingVerdict::CleanupOnly
                    } else {
                        InputRoutingVerdict::PassToEngine
                    },
                    ..Default::default()
                },
            );
        }
        if matches!(sample.phase, ScrollPhase::Moved | ScrollPhase::Ended)
            && let Some(prior) = prior
            && prior.state != ScrollSessionState::RetiredTail
            && prior.expired(sample.time_ns as f64 / 1e9)
        {
            let retired = prior.targets().next().map_or(root, |target| target.node);
            self.retire_wheel_gesture(owner, retired);
        }
        let event = PointerPhase::TrackpadScroll(sample.delta, modifiers, sample.phase)
            .at(sample.source.pointer, sample.point);
        let allow_controller = matches!(sample.phase, ScrollPhase::Started | ScrollPhase::Moved)
            && self.scroll_session_state(root, sample.source)
                != Some(ScrollSessionState::RetiredTail);
        self.dispatch_wheel_event_with(root, sample, event, options, false, |tree, event| {
            allow_controller.then(|| handle(tree, event)).flatten()
        })
    }

    /// Offers a discrete wheel sample to `handle` before falling back to tree dispatch.
    /// The sample's device and timestamp apply to either route.
    #[must_use]
    pub fn dispatch_discrete_scroll_with(
        &mut self,
        root: NodeId,
        sample: ScrollSample,
        modifiers: Modifiers,
        options: DispatchOptions<'_>,
        handle: impl FnOnce(&mut UiTree, &InputEvent) -> Option<InputResponse>,
    ) -> InputResponse {
        self.dispatch_discrete_scroll_with_glide(root, sample, modifiers, options, false, handle)
    }

    /// Offers a discrete sample to the controller first. When requested, enable glide
    /// just for the fallback route, preserving persistent per-viewport preferences.
    #[must_use]
    pub fn dispatch_discrete_scroll_with_glide(
        &mut self,
        root: NodeId,
        sample: ScrollSample,
        modifiers: Modifiers,
        options: DispatchOptions<'_>,
        glide: bool,
        handle: impl FnOnce(&mut UiTree, &InputEvent) -> Option<InputResponse>,
    ) -> InputResponse {
        let event =
            PointerPhase::Wheel(sample.delta, modifiers).at(sample.source.pointer, sample.point);
        self.dispatch_wheel_event_with(root, sample, event, options, glide, handle)
    }

    fn dispatch_wheel_event_with(
        &mut self,
        root: NodeId,
        sample: ScrollSample,
        event: InputEvent,
        options: DispatchOptions<'_>,
        glide: bool,
        handle: impl FnOnce(&mut UiTree, &InputEvent) -> Option<InputResponse>,
    ) -> InputResponse {
        self.start_number_wheel_dispatch();
        let previous = self.scroll_motion.sample.replace(sample);
        let context = self.input_context(root, &event, sample.source.device, options.hit_filter);
        let handled = self.with_pointer_input_origin(
            root,
            context.seat,
            context.device,
            sample.source.pointer,
            |tree| handle(tree, &event),
        );
        let response = if let Some(mut response) = handled {
            response.pointer_device = context.device;
            self.finish_input_dispatch(root, context.seat, response)
        } else {
            let mut enabled = smallvec::SmallVec::<[NodeId; 4]>::new();
            if glide && !self.reduced_motion() {
                let mut hit = context.hit_at(self, sample.point);
                while let Some(node) = hit {
                    let id = self.wheel_scroll_target(node);
                    if self.styles.flags[id].scroll_axes().contains(&true)
                        && !self.scroll_motion.wheel_glides.contains_key(id)
                    {
                        self.set_wheel_glide(id, true);
                        enabled.push(id);
                    }
                    if node == root
                        || self.layers.is_layer_root(node)
                        || self.styles.flags[node].stops_scroll_bubble()
                    {
                        break;
                    }
                    hit = self.parent(node);
                }
            }
            let response = self.dispatch_input_with_context(
                context,
                event.into(),
                options.drop_allowed,
                None,
                None,
            );
            for id in enabled {
                // Removing the temporary policy must leave the spring running.
                self.scroll_motion.wheel_glides.remove(id);
            }
            response
        };
        self.scroll_motion.sample = previous;
        response
    }

    /// Reports retained precise-scroll participation for a source on this surface.
    pub fn scroll_session_state(
        &self,
        root: NodeId,
        source: ScrollSourceId,
    ) -> Option<ScrollSessionState> {
        self.scroll_motion
            .sessions
            .get(&ScrollOwner::physical(root, source))
            .map(|session| session.state)
    }

    pub(super) fn wheel_owner(&self, root: NodeId, pointer: PointerId) -> ScrollOwner {
        self.scroll_motion.sample.map_or_else(
            || ScrollOwner::implicit(root, self.scroll_motion.wheel_device, pointer),
            |sample| ScrollOwner::physical(root, sample.source),
        )
    }

    // Native samples carry a physical sequence and timestamp absent from
    // InputEvent. Retain them only until the controller resumes this dispatch.
    pub(crate) fn defer_controller_sample(&mut self, root: NodeId, child: NodeId) {
        self.scroll_motion.controller_sample = self
            .occupant_id(child)
            .zip(self.scroll_motion.sample)
            .map(|(id, sample)| (root, id, sample));
        // The pending callback changes at each handoff. Every participant
        // remains a lifetime dependency of the physical sequence.
        if let Some((_, id, sample)) = self.scroll_motion.controller_sample
            && let Some(session) = self
                .scroll_motion
                .sessions
                .get_mut(&ScrollOwner::physical(root, sample.source))
            && !session.controllers.contains(&id)
        {
            session.controllers.push(id);
        }
    }
    pub(crate) fn resume_controller_sample(
        &mut self,
        root: NodeId,
        child: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
    ) -> Option<ScrollSample> {
        let sample = self
            .scroll_motion
            .controller_sample
            .take()
            .filter(|(surface, id, s)| {
                *surface == root
                    && id.node == child
                    && id.is_live_in(self)
                    && s.source.device == device
                    && s.source.pointer == pointer
            })
            .map(|(_, _, s)| s);
        mem::replace(&mut self.scroll_motion.sample, sample)
    }
    pub(crate) fn restore_scroll_sample(&mut self, previous: Option<ScrollSample>) {
        self.scroll_motion.sample = previous;
    }
    pub(crate) fn routing_scroll_sample(&self) -> bool {
        self.scroll_motion.sample.is_some()
    }

    pub(crate) fn scroll_sample_device(&self) -> InputDeviceId {
        self.scroll_motion
            .sample
            .map_or(self.scroll_motion.wheel_device, |sample| {
                sample.source.device
            })
    }

    pub(crate) fn set_wheel_device(&mut self, device: InputDeviceId) -> InputDeviceId {
        mem::replace(&mut self.scroll_motion.wheel_device, device)
    }

    pub(super) fn scroll_seat_live(&self, owner: ScrollOwner, seat: SeatStamp) -> bool {
        self.is_seat_stamp_live(seat) && self.pointer_device_seat(owner.device) == seat.seat
    }

    pub(super) fn scroll_target_eligible(&self, root: NodeId, seat: SeatId, node: NodeId) -> bool {
        self.can_interact_for_seat(root, seat, node, Interaction::Pointer)
            && self
                .input_route_policy_for_seat(root, seat, node)
                .allows_ui()
    }

    pub(super) fn wheel_session(
        &mut self,
        owner: ScrollOwner,
        sequence: WheelSequence,
    ) -> &mut ScrollSession {
        let now = self.scroll_input_time();
        let seat = self.seat_stamp(self.pointer_device_seat(owner.device));
        self.scroll_motion
            .insert_session(owner, sequence, now, seat)
    }

    /// Offers an eligible numeric control for the next wheel dispatch on this surface.
    /// An established scroll route, a wheel capture, or a retired tail has priority.
    pub fn set_number_wheel_candidate(&mut self, surface: NodeId, target: Option<NodeId>) {
        self.scroll_motion.number_candidate = target
            .and_then(|target| self.occupant_id(target))
            .map(|target| (surface, target));
        self.scroll_motion.number_sample = None;
    }

    /// Takes the control that owns the most recent numeric wheel sample on this surface.
    pub fn take_number_wheel_sample(&mut self, surface: NodeId) -> Option<NodeId> {
        let (root, target, seat) = self.scroll_motion.number_sample?;
        if root != surface {
            return None;
        }
        self.scroll_motion.number_sample = None;
        (self.is_seat_stamp_live(seat)
            && self.valid_number_wheel_target(surface, seat.seat, target))
        .then_some(target.node)
    }

    pub(crate) fn start_number_wheel_dispatch(&mut self) {
        self.scroll_motion.number_sample = None;
    }

    pub(crate) fn finish_number_wheel_dispatch(&mut self) {
        self.scroll_motion.number_candidate = None;
    }

    pub(crate) fn claim_number_wheel(
        &mut self,
        root: NodeId,
        seat: SeatId,
        pointer: PointerId,
        smooth: bool,
        path: &[NodeId],
    ) -> Option<NodeId> {
        let (surface, target) = self.scroll_motion.number_candidate?;
        if surface != root || !self.valid_number_wheel_target(root, seat, target) {
            return None;
        }
        let reachable = path
            .iter()
            .copied()
            .find(|&node| node == target.node || self.scroll_chain_boundary(root, node));
        if reachable != Some(target.node) {
            return None;
        }
        if smooth {
            let owner = self.wheel_owner(root, pointer);
            let session = self.wheel_session(owner, WheelSequence::Implied);
            session.lock = WheelLock::Number(target);
            self.refresh_smooth_wheel(root, pointer);
        }
        self.scroll_motion.number_sample = Some((root, target, self.seat_stamp(seat)));
        Some(target.node)
    }

    pub(crate) fn deliver_number_wheel(
        &mut self,
        root: NodeId,
        seat: SeatId,
        pointer: PointerId,
        target: NodeId,
    ) {
        self.scroll_motion.number_sample = self
            .occupant_id(target)
            .map(|target| (root, target, self.seat_stamp(seat)));
        self.refresh_smooth_wheel(root, pointer);
    }

    pub(super) fn valid_number_wheel_target(
        &self,
        root: NodeId,
        seat: SeatId,
        target: OccupantId,
    ) -> bool {
        target.is_live_in(self)
            && self
                .input_route_policy_for_seat(root, seat, target.node)
                .allows_ui()
            && self.can_interact_for_seat(root, seat, target.node, Interaction::Edit)
    }

    pub(super) fn scroll_input_time(&self) -> f64 {
        self.scroll_motion
            .sample
            .map_or_else(|| self.input_time(), |sample| sample.time_ns as f64 / 1e9)
    }

    pub(crate) fn scroll_handoff_open(last_ns: u64, now_ns: u64) -> bool {
        (now_ns.saturating_sub(last_ns) as f64 / 1e9) < f64::from(WHEEL_IDLE_SECONDS)
    }

    /// Returns the live writer lease of an active scroll track on axis `0` (x) or `1` (y).
    pub fn scroll_write_lease(&self, node: NodeId, axis: u8) -> Option<ScrollWriteLease> {
        let motion = self
            .scroll_motion
            .tracks
            .get(&node)?
            .axes
            .get(usize::from(axis))?;
        let lease = motion.lease?;
        (motion.active() && self.occupant_epoch(node) == Some(lease.owner().occupant))
            .then_some(lease)
    }

    pub(super) fn session_scroll_lease(
        &self,
        owner: ScrollOwner,
        node: NodeId,
        axis: usize,
    ) -> Option<ScrollWriteLease> {
        self.new_scroll_lease(
            node,
            axis,
            self.scroll_motion.sessions.get(&owner)?.generation,
        )
    }

    pub(super) fn new_scroll_lease(
        &self,
        node: NodeId,
        axis: usize,
        generation: u32,
    ) -> Option<ScrollWriteLease> {
        Some(ScrollWriteLease::new(
            node,
            axis as u8,
            OwnerStamp {
                node,
                occupant: self.occupant_epoch(node)?,
                registration_gen: generation,
            },
        ))
    }

    pub(crate) fn scroll_chain_boundary(&self, root: NodeId, node: NodeId) -> bool {
        node == root
            || self.layers.contains(node)
            || self
                .styles
                .flags
                .get(node)
                .is_none_or(|style| style.stops_scroll_bubble())
    }

    /// Routes wheel input over a scrollbar part to its sibling scroll viewport.
    pub fn set_wheel_scroll_target(&mut self, part: NodeId, target: Option<NodeId>) {
        let target = target.filter(|&target| self.valid_wheel_target(part, target));
        self.note(part, Caps::INPUT);
        update_sparse(&mut self.scroll_motion.wheel_targets, part, target);
    }

    pub(crate) fn remove_wheel_scroll_target(&mut self, part: NodeId) {
        self.scroll_motion.wheel_targets.remove(part);
        self.scroll_motion.wheel_glides.remove(part);
        self.scroll_motion.bounce_configs.remove(part);
    }

    pub(crate) fn wheel_scroll_target(&self, part: NodeId) -> NodeId {
        self.scroll_motion
            .wheel_targets
            .get(part)
            .copied()
            .filter(|&target| {
                self.valid_wheel_target(part, target)
                    && self.scroll_target_eligible(
                        self.interaction_root(part),
                        self.event_seat(),
                        target,
                    )
            })
            .unwrap_or(part)
    }

    fn valid_wheel_target(&self, part: NodeId, target: NodeId) -> bool {
        part != target
            && !self.layers.is_layer_root(part)
            && !self.layers.is_layer_root(target)
            && self
                .parent(part)
                .is_some_and(|parent| self.parent(target) == Some(parent))
            && self
                .styles
                .flags
                .get(target)
                .is_some_and(|style| style.scrolls())
    }
}
