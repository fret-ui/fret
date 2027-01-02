use super::{
    ActiveInputDevice, ButtonState, ChangeReason, ClipboardRequest, DropAllowed, FileMetadata,
    GestureCollector, GestureId, HitFilter, InputDeviceId, InputEvent, InputRoutingVerdict,
    InputSample, Modifiers, PointerCapture, PointerId, PointerPhase, PointerSequenceKey,
    RoutingEvent, ScrollPhase, SeatId, SeatStamp, TransactionId, WheelBubbleOutcome,
};
use crate::{
    NodeId, UiTree,
    behaviors::Interaction,
    tree::{NodeCapabilities as Caps, accessors, records},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReconcileScope {
    RoutePolicy,
    Unavailable,
    Target { root: NodeId, subtree: bool },
}

impl ReconcileScope {
    pub(super) fn targets(self, tree: &UiTree, node: NodeId) -> bool {
        matches!(self, Self::Target { root, subtree } if node == root || subtree && tree.is_within(node, root))
    }

    pub(super) fn rejects_pointer(
        self,
        tree: &UiTree,
        surface: NodeId,
        seat: SeatId,
        node: NodeId,
    ) -> bool {
        match self {
            Self::Target { .. } => self.targets(tree, node),
            Self::RoutePolicy | Self::Unavailable => {
                !tree
                    .input_route_policy_for_seat(surface, seat, node)
                    .allows_ui()
                    || self == Self::Unavailable
                        && !tree.can_interact_for_seat(surface, seat, node, Interaction::Pointer)
            }
        }
    }
}

pub(super) struct InputFilters<'a, 'b> {
    pub(super) files: &'a [FileMetadata],
    pub(super) drop: Option<&'a DropAllowed<'a>>,
    pub(super) hit: Option<&'a HitFilter<'a>>,
    pub(super) hover: HoverTracking,
    pub(super) pointer: PointerDispatchOptions<'b>,
    pub(super) press: Option<PointerSequenceKey>,
}

/// Host hook for registering custom candidates while the press route is being collected.
pub type GestureCollection<'a> = dyn FnMut(&mut GestureCollector<'_>) + 'a;

/// Pointer adapter credentials and an optional collection hook for this dispatch.
#[derive(Default)]
#[non_exhaustive]
pub struct PointerDispatchOptions<'a> {
    /// Identifies the input device. For keyboard and IME input, an explicit
    /// non-default device routes to the seat registered for that device.
    pub device: Option<InputDeviceId>,
    /// Invoked on a UI-owned primary press after built-in registrations and before the arena seals.
    pub collect_gestures: Option<&'a mut GestureCollection<'a>>,
}

impl<'a> PointerDispatchOptions<'a> {
    /// Applies caller overrides and returns the updated configuration.
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
}

impl std::fmt::Debug for PointerDispatchOptions<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PointerDispatchOptions")
            .field("device", &self.device)
            .field("collect_gestures", &self.collect_gestures.is_some())
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HoverTracking {
    Surface,
    Candidate,
    Preserve,
}

/// Caller policies used together for the duration of one input dispatch.
#[derive(Clone, Copy, Default)]
#[non_exhaustive]
pub struct DispatchOptions<'a> {
    /// Host observations in the same order as the external file paths.
    pub files: &'a [FileMetadata],
    /// Optional host validation of the model-level drop policy after core hit testing.
    pub drop_allowed: Option<&'a DropAllowed<'a>>,
    /// Optional additional admission filter for pointer hits.
    pub hit_filter: Option<&'a HitFilter<'a>>,
}

impl<'a> DispatchOptions<'a> {
    /// Attaches host file observations to this dispatch only.
    #[must_use]
    pub fn with_file_metadata(mut self, files: &'a [FileMetadata]) -> Self {
        self.files = files;
        self
    }

    /// Adds host validation for model-level drop destinations.
    #[must_use]
    pub fn with_drop_allowed(mut self, drop_allowed: &'a DropAllowed<'a>) -> Self {
        self.drop_allowed = Some(drop_allowed);
        self
    }

    /// Adds a host admission filter for pointer hits.
    #[must_use]
    pub fn with_hit_filter(mut self, hit_filter: &'a HitFilter<'a>) -> Self {
        self.hit_filter = Some(hit_filter);
        self
    }
}

impl std::fmt::Debug for DispatchOptions<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DispatchOptions")
            .field("drop_allowed", &self.drop_allowed.is_some())
            .field("hit_filter", &self.hit_filter.is_some())
            .finish()
    }
}

records! {
    #[derive(Clone, PartialEq, Copy, Default)]
    /// Routing result and platform follow-up requests from one input dispatch.
    #[non_exhaustive]
    pub struct InputResponse {
        /// The routing outcome for this event, including cleanup that did not execute a UI action.
        pub verdict: InputRoutingVerdict,
        /// The seat resolved by the input router, including the physical pointer's owner.
        pub seat: SeatId,
        /// The physical device of a pointer event. Unstamped pointers use the default device.
        pub pointer_device: InputDeviceId,
        /// The event was handled or blocked. The host should withhold it from underlying input.
        pub consumed: bool,
        /// A focused editor received the key and can accept its native text as a follow-up event.
        pub accepts_text: bool,
        /// An IME session claimed the key or text delivery.
        pub ime_owned: bool,
        /// An interactive owner handled Cancel or Escape. Route policy, focus traps,
        /// device feedback and cues alone do not claim a Back gesture.
        pub cancel_claimed: bool,
        /// Routing filtered out the sample, for example after touch emulation.
        pub suppressed: bool,
        /// Node selected by routing, when one was identified.
        pub target: Option<NodeId>,
        /// Interactive viewport and point mapped into its content coordinates, when hit.
        pub viewport_hit: Option<(NodeId, [f32; 2])>,
        /// Requests lock (`Some(true)`) or release (`Some(false)`) from the platform.
        pub pointer_lock: Option<bool>,
        /// An opted-in editor requested paste from the host's primary selection.
        pub primary_paste: Option<NodeId>,
        /// A text editor requested standard clipboard I/O from the presenter.
        pub clipboard: Option<ClipboardRequest>,
        pub(crate) controller_delta: Option<[f32; 2]>,
        pub(crate) released_capture: Option<ReleasedPointerCapture>,
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) struct ReleasedPointerCapture {
        pub(super) spec: PointerCapture,
        pub(super) token: Option<TransactionId>,
        pub(super) gesture: Option<GestureId>,
    }
}

impl InputResponse {
    /// Normalized remainder for the selected wheel controller after descendants scrolled.
    pub fn controller_delta(&self) -> Option<[f32; 2]> {
        self.controller_delta
    }

    /// Continue this dispatch at the next controller, preserving device and seat.
    pub fn resume_wheel(&mut self, bubble: WheelBubbleOutcome) {
        if let WheelBubbleOutcome::Controller { node, remaining } = bubble {
            self.target = Some(node);
            self.controller_delta = Some(remaining);
        }
    }

    /// Configures a routing response synthesized by a host or an extension.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// The capture Core removed while routing this pointer release.
    pub fn released_pointer_capture(&self) -> Option<PointerCapture> {
        self.released_capture.map(|capture| capture.spec)
    }

    accessors! {
        pub(super) fn routed(target: Option<NodeId>, blocked: bool) -> Self =
            Self { target, consumed: blocked || target.is_some(), ..Self::default() };
    }

    pub(super) fn with_verdict(mut self, verdict: InputRoutingVerdict) -> Self {
        self.verdict = verdict;
        self
    }

    pub(super) fn with_route_policy(mut self, policy: crate::InputRoutePolicy) -> Self {
        if policy == crate::InputRoutePolicy::UiOnly {
            self.consumed = true;
            if self.verdict == InputRoutingVerdict::PassToEngine {
                self.verdict = InputRoutingVerdict::ConsumedByUi;
            }
        }
        self
    }
}

/// Routing identity and hit policy resolved once for a surface-local input event.
#[derive(Clone, Copy)]
pub struct InputContext<'a> {
    pub(crate) surface: NodeId,
    pub(crate) seat: SeatId,
    pub(crate) device: InputDeviceId,
    pub(crate) hit_filter: Option<&'a HitFilter<'a>>,
}

impl<'a> InputContext<'a> {
    /// Routes the event on behalf of the given logical seat.
    #[must_use]
    pub const fn with_seat(mut self, seat: SeatId) -> Self {
        self.seat = seat;
        self
    }

    /// Routes input without an additional hit filter.
    pub const fn new(surface: NodeId, seat: SeatId, device: InputDeviceId) -> Self {
        Self {
            surface,
            seat,
            device,
            hit_filter: None,
        }
    }

    /// Routes the event to another presenting root.
    #[must_use]
    pub const fn with_surface(mut self, surface: NodeId) -> Self {
        self.surface = surface;
        self
    }

    /// Applies an additional hit admission policy.
    #[must_use]
    pub const fn with_hit_filter(mut self, hit_filter: Option<&'a HitFilter<'a>>) -> Self {
        self.hit_filter = hit_filter;
        self
    }

    /// Surface receiving the event, in its local coordinates.
    pub const fn surface(&self) -> NodeId {
        self.surface
    }

    /// Logical seat receiving the event.
    pub const fn seat(&self) -> SeatId {
        self.seat
    }

    /// Physical device supplying the event.
    pub const fn device(&self) -> InputDeviceId {
        self.device
    }

    /// Additional hit admission policy supplied for the event.
    pub const fn hit_filter(&self) -> Option<&'a HitFilter<'a>> {
        self.hit_filter
    }
}

impl std::fmt::Debug for InputContext<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("InputContext")
            .field("surface", &self.surface)
            .field("seat", &self.seat)
            .field("device", &self.device)
            .field("hit_filter", &self.hit_filter.is_some())
            .finish()
    }
}

impl InputContext<'_> {
    /// Repeats a hit test with this event's seat and hit policy.
    pub fn hit_at(self, tree: &UiTree, point: [f32; 2]) -> Option<NodeId> {
        tree.layer_hit::<false>(self.surface, self.seat, point, self.hit_filter)
            .0
    }

    /// Returns explicit key modifiers or the seat's current modifiers for other samples.
    pub fn modifiers(self, tree: &UiTree, event: &InputEvent) -> Modifiers {
        match event {
            InputEvent::KeyDown { stroke, .. } | InputEvent::KeyUp { stroke } => stroke.modifiers,
            InputEvent::GamepadButton { .. } => Modifiers::default(),
            _ => tree.input_modifiers_for_seat(self.surface, self.seat),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ActionOrigin {
    pub(super) surface: NodeId,
    pub(super) seat: SeatId,
    pub(super) pointer: Option<(InputDeviceId, PointerId)>,
    pub(super) tx: Option<TransactionId>,
}

pub(super) fn suppressed_input() -> InputResponse {
    InputResponse {
        verdict: InputRoutingVerdict::CleanupOnly,
        consumed: true,
        suppressed: true,
        ..InputResponse::default()
    }
}

impl UiTree {
    /// The device observed on this live presenting surface for the selected seat.
    pub fn input_device_on(&self, surface: NodeId, seat: SeatId) -> ActiveInputDevice {
        self.input
            .device_projections
            .get(surface)
            .and_then(|entries| entries.iter().find(|(id, _)| *id == seat))
            .map_or_else(ActiveInputDevice::default, |(_, device)| *device)
    }

    /// Retires a disconnected seat's input, focus, and owned layer state.
    /// Advances the seat generation so deferred deliveries can detect the retired session.
    pub fn retire_input_seat(&mut self, seat: SeatId) {
        self.cancel_text_sessions_for_seat(seat);
        self.retire_text_proposals(seat);
        self.retire_ime_seat(seat);
        let generation = self.input.seat_generations.entry(seat).or_default();
        *generation = generation.wrapping_add(1);
        self.clear_seat_pointer_hovers(seat);
        self.retire_seat_pointers(seat);
        self.retire_seat_scroll(seat);
        self.input.gestures.forget_seat_modifiers(seat);
        self.input.pointer_drift.remove(&seat);
        self.input.pointer_seats.retain(|_, owner| *owner != seat);
        self.scope_tree.forget_seat(seat);
        self.forget_gamepad_axes(seat);
        self.retire_keymap_seat(seat);
        self.clear_space_press_where(|_, _, press_seat, _| press_seat.seat == seat);
        self.retire_focus_seat(seat);
        self.retire_seat_layers(seat);
        for (_, entries) in &mut self.input.device_projections {
            entries.retain(|(id, _)| *id != seat);
        }
    }

    pub(crate) fn current_input_seat(&self) -> Option<SeatId> {
        self.input.action_origin.map(|origin| origin.seat)
    }

    /// Returns the seat's retirement serial, initially zero.
    pub fn input_seat_generation(&self, seat: SeatId) -> u64 {
        self.input
            .seat_generations
            .get(&seat)
            .copied()
            .unwrap_or_default()
    }

    /// Captures a seat together with its current retirement generation.
    pub fn seat_stamp(&self, seat: SeatId) -> SeatStamp {
        SeatStamp {
            seat,
            generation: self.input_seat_generation(seat),
        }
    }

    /// Returns whether a captured [`SeatStamp`] still belongs to the live seat generation.
    pub fn is_seat_stamp_live(&self, stamp: SeatStamp) -> bool {
        self.input_seat_generation(stamp.seat) == stamp.generation
    }

    pub(super) fn switch_device(&mut self, seat: SeatId, device: ActiveInputDevice) {
        self.switch_device_with_focus(seat, device, false);
    }

    pub(super) fn switch_device_with_focus(
        &mut self,
        seat: SeatId,
        device: ActiveInputDevice,
        preserve_focus_visible: bool,
    ) {
        if let Some(ActionOrigin { surface, .. }) = self.input.action_origin
            && self.kind(surface).is_some()
            && let Some(entry) = self.input.device_projections.entry(surface)
        {
            self.links[surface].note(Caps::INPUT);
            let entries = entry.or_default();
            if let Some((_, current)) = entries.iter_mut().find(|(id, _)| *id == seat) {
                *current = device;
            } else {
                entries.push((seat, device));
            }
        }
        if seat == SeatId::PRIMARY {
            self.input.activity = crate::tree::next_identity();
        }
        let now = self.input_clock().now();
        if device != self.active_input_device_for_seat(seat) || device == ActiveInputDevice::Gamepad
        {
            self.input.pointer_drift.entry(seat).or_default().reset(now);
        }
        if self.set_seat_device(seat, device, preserve_focus_visible) {
            self.clear_seat_pointer_hovers(seat);
            if device != ActiveInputDevice::Gamepad {
                self.cancel_gamepad_hold(seat);
            }
        }
    }

    /// Routes one surface-local input with the caller's current hit and drop policies.
    #[must_use]
    pub fn dispatch(
        &mut self,
        root: NodeId,
        event: impl Into<InputSample>,
        options: DispatchOptions<'_>,
    ) -> InputResponse {
        self.dispatch_with_pointer_options(root, event, options, PointerDispatchOptions::default())
    }

    /// Routes an input with physical pointer identity and pre-seal gesture collection.
    #[must_use]
    pub fn dispatch_with_pointer_options(
        &mut self,
        root: NodeId,
        event: impl Into<InputSample>,
        options: DispatchOptions<'_>,
        pointer: PointerDispatchOptions<'_>,
    ) -> InputResponse {
        let sample = event.into();
        let context = self.input_context(
            root,
            &sample.event,
            pointer.device.unwrap_or_default(),
            options.hit_filter,
        );
        self.dispatch_input_with_options(context, sample, options, pointer.collect_gestures, None)
    }

    /// Routes an adapter-stamped press through ordinary input and gesture collection.
    #[must_use]
    pub fn dispatch_with_pointer_sequence(
        &mut self,
        root: NodeId,
        event: impl Into<InputSample>,
        options: DispatchOptions<'_>,
        pointer: PointerDispatchOptions<'_>,
        key: PointerSequenceKey,
    ) -> InputResponse {
        let sample = event.into();
        let context = self.input_context(root, &sample.event, key.device, options.hit_filter);
        self.dispatch_input_with_options(
            context,
            sample,
            options,
            pointer.collect_gestures,
            Some(key),
        )
    }

    /// Routes a sample using the same context used by controller preprocessing.
    /// The context must be resolved for this event and any adapter-issued press key.
    #[must_use]
    pub fn dispatch_input_with_context<'a>(
        &mut self,
        context: InputContext<'_>,
        sample: InputSample,
        drop_allowed: Option<&DropAllowed<'_>>,
        collect_gestures: Option<&'a mut GestureCollection<'a>>,
        key: Option<PointerSequenceKey>,
    ) -> InputResponse {
        self.dispatch_input_with_options(
            context,
            sample,
            DispatchOptions {
                drop_allowed,
                ..Default::default()
            },
            collect_gestures,
            key,
        )
    }

    /// Routes a preclassified sample using the context's hit filter and the supplied drop policies.
    #[must_use]
    pub fn dispatch_input_with_options<'a>(
        &mut self,
        context: InputContext<'_>,
        sample: InputSample,
        options: DispatchOptions<'_>,
        collect_gestures: Option<&'a mut GestureCollection<'a>>,
        key: Option<PointerSequenceKey>,
    ) -> InputResponse {
        let InputContext {
            surface,
            seat,
            device,
            hit_filter,
        } = context;
        self.input.keymap_claimed = false;
        if key.is_some_and(|key| {
            key.device != device || !self.accepts_pointer_sequence(surface, &sample.event, key)
        }) || self.suppress_emulated_input(&sample.event, sample.origin)
        {
            self.start_number_wheel_dispatch();
            let mut response = suppressed_input();
            response.pointer_device = device;
            return self.finish_input_dispatch(surface, seat, response);
        }
        self.dispatch_classified_input_with(
            context,
            sample.event,
            InputFilters {
                files: options.files,
                drop: options.drop_allowed,
                hit: hit_filter,
                hover: HoverTracking::Surface,
                pointer: PointerDispatchOptions {
                    device: Some(device),
                    collect_gestures,
                },
                press: key,
            },
        )
    }

    /// Resolves the routing identity for a sample before input or controller preprocessing.
    pub fn input_context<'a>(
        &self,
        surface: NodeId,
        event: &InputEvent,
        device: InputDeviceId,
        hit_filter: Option<&'a HitFilter<'a>>,
    ) -> InputContext<'a> {
        InputContext {
            surface,
            seat: self.seat_for_input(event, device),
            device,
            hit_filter,
        }
    }

    /// Resolves an event's seat with the same physical-device mapping as dispatch.
    /// Callers capturing pre-dispatch state should supply the device they will dispatch with.
    pub fn seat_for_input(&self, event: &InputEvent, device: InputDeviceId) -> SeatId {
        if let Some(seat) = event.explicit_seat() {
            return seat;
        }
        if event.pointer_id().is_some()
            || device != InputDeviceId::DEFAULT
                && matches!(
                    event,
                    InputEvent::KeyDown { .. }
                        | InputEvent::KeyUp { .. }
                        | InputEvent::ImePreedit { .. }
                        | InputEvent::TextCommit(_)
                )
        {
            return self.pointer_device_seat(device);
        }
        SeatId::PRIMARY
    }

    pub(crate) fn end_input_frame(&mut self) {
        let now = self.input_time();
        self.input.ime.next_frame(now);
    }

    pub(super) fn dispatch_classified_input(
        &mut self,
        root: NodeId,
        event: InputEvent,
        options: DispatchOptions<'_>,
        hover: HoverTracking,
    ) -> InputResponse {
        let context = self.input_context(root, &event, InputDeviceId::DEFAULT, options.hit_filter);
        self.dispatch_classified_input_with(
            context,
            event,
            InputFilters {
                files: options.files,
                drop: options.drop_allowed,
                hit: context.hit_filter,
                hover,
                pointer: PointerDispatchOptions::default(),
                press: None,
            },
        )
    }

    pub(super) fn dispatch_classified_input_with(
        &mut self,
        context: InputContext<'_>,
        event: InputEvent,
        filters: InputFilters<'_, '_>,
    ) -> InputResponse {
        // A dismissed owner can hand off its press only before the next routed input.
        for press in &mut self.input.buttons {
            if matches!(press.state, ButtonState::Reclaimable { .. }) {
                press.state = ButtonState::Suppressed;
            }
        }
        let InputContext {
            surface: root,
            seat,
            device,
            hit_filter,
        } = context;
        self.start_number_wheel_dispatch();
        if let InputEvent::KeyedScrollCancel { mut sample, .. } = event {
            sample.phase = ScrollPhase::Cancelled;
            sample.delta = [0.0; 2];
            return self.dispatch_scroll_sample_with_options(
                root,
                sample,
                Modifiers::default(),
                DispatchOptions {
                    files: filters.files,
                    drop_allowed: filters.drop,
                    hit_filter,
                },
            );
        }
        self.reap_mount_interaction_scopes();
        self.reap_portals();
        if event.pointer_id().is_none() {
            self.note_seat_surface(root, seat);
        }
        let previous_device = self.set_wheel_device(device);
        let pointer = event.pointer_id().map(|id| (device, id));
        let mut response = self.with_action_origin(root, seat, pointer, |tree| {
            if tree.is_routing_trace_enabled(root)
                && let Some(kind) = RoutingEvent::of(&event)
            {
                return tree.trace_dispatch(root, kind, seat, |tree| {
                    tree.route_input::<true>(root, event, filters)
                });
            }
            tree.route_input::<false>(root, event, filters)
        });
        self.set_wheel_device(previous_device);
        response.pointer_device = device;
        self.finish_input_dispatch(root, seat, response)
    }

    pub(crate) fn finish_input_dispatch(
        &mut self,
        root: NodeId,
        seat: SeatId,
        mut response: InputResponse,
    ) -> InputResponse {
        self.finish_number_wheel_dispatch();
        response.seat = seat;
        if response.verdict == InputRoutingVerdict::PassToEngine && response.consumed {
            response.verdict = InputRoutingVerdict::ConsumedByUi;
        }
        self.input.keymap.last_routing_verdict = Some((root, seat, response.verdict));
        self.record_diagnostic(crate::FrameDiagnosticRecord::RoutingVerdict {
            surface_root: root,
            seat,
            verdict: response.verdict,
        });
        response
    }

    fn route_input<const TRACE: bool>(
        &mut self,
        root: NodeId,
        event: InputEvent,
        filters: InputFilters<'_, '_>,
    ) -> InputResponse {
        self.refresh_hit_bands();
        let hit_filter = filters.hit;
        let device = filters.pointer.device.unwrap_or_default();
        self.track_observation(|stats| stats.input_events += 1);
        let seat = self.event_seat();
        let primary = seat == SeatId::PRIMARY;
        let physical_pointer = event.pointer_id().is_some();
        self.note(root, Caps::INPUT);
        if primary {
            self.input.root = self.kind(root).is_some().then_some(root);
        }
        self.sync_focus_surface(root, seat);
        self.input.activation = None;
        self.input.control_key = None;
        self.input.navigation = None;
        self.input.shortcut_availability = None;
        self.reconcile_active_pointer_hover();
        self.refresh_affines();
        let mut path = std::mem::take(&mut self.input.ancestor_path);
        path.clear();
        let pointer = event.pointer();
        let has_pointer = pointer.is_some();
        let window_blurred = matches!(event, InputEvent::WindowFocus(false));
        let window_refocused =
            matches!(event, InputEvent::WindowFocus(true)) && !self.window_has_focus(root);
        let pressed_pointer = pointer.and_then(|pointer| {
            matches!(pointer.phase, PointerPhase::Down(_)).then_some(pointer.id)
        });
        let keyboard = matches!(event, InputEvent::KeyDown { .. });
        let previous_focus = self.focused_for_seat(seat);
        let cancel_tooltip = pressed_pointer.is_some()
            || event.scroll_delta().is_some()
            || matches!(
                event,
                InputEvent::ExternalFileHover { .. }
                    | InputEvent::ExternalFileDrop { .. }
                    | InputEvent::KeyDown { .. }
                    | InputEvent::GamepadButton { pressed: true, .. }
                    | InputEvent::Cancel { .. }
            );
        if pressed_pointer.is_some() {
            self.finish_ime_key_sequence_for_seat(root, seat);
        }
        let mut response = if let Some(pointer) = pointer {
            self.pointer::<TRACE>(root, pointer, &mut path, filters)
        } else if let (InputEvent::PointerCancel { .. }, Some(press)) = (&event, filters.press) {
            self.cancel_dispatched_press(root, press)
        } else {
            match event {
                InputEvent::PointerCancel { id } => {
                    self.forget_pointer_in_for_device(root, device, id);
                    let scrolled = self.cancel_smooth_wheel(root, id);
                    let cancelled = self.cancel_sequences_where(|tree, _, sequence| {
                        !tree.is_dispatched_sequence(sequence)
                            && sequence.surface == root
                            && sequence.key.device == device
                            && sequence.key.pointer == id
                    }) != 0;
                    if self.pointer_owned_elsewhere_for(root, device, id)
                        || self.input.buttons.iter().any(|press| {
                            press.device == device
                                && press.key.0 == id
                                && press.state != ButtonState::AwaitRelease
                                && press.surface.is_some_and(|surface| surface != root)
                        })
                    {
                        InputResponse::routed(None, scrolled || cancelled)
                            .with_verdict(InputRoutingVerdict::CleanupOnly)
                    } else {
                        self.break_pointer_clicks(root, device, id, None);
                        let mut response =
                            self.cancel_pointer_for(device, id, ChangeReason::CaptureLost);
                        self.release_buttons_for(device, id);
                        response.consumed |= scrolled || cancelled;
                        response.with_verdict(InputRoutingVerdict::CleanupOnly)
                    }
                }
                InputEvent::PointerLeave { id } => {
                    let ui_hover = self
                        .pointer_hit_in_for_device(root, device, id)
                        .is_some_and(|target| {
                            self.input_route_policy_for_seat(
                                root,
                                self.pointer_device_seat(device),
                                target,
                            ) != crate::InputRoutePolicy::EngineOnly
                        });
                    let mut cleared = false;
                    for index in 0..self.input.captures.len() {
                        let capture = &mut self.input.captures[index].route;
                        if capture.surface != root
                            || capture.spec.id != id
                            || capture.device != device
                        {
                            continue;
                        }
                        capture.point = None;
                        let capture = *capture;
                        self.retire_edge_scroll_capture(capture);
                        self.refresh_press_path(capture);
                        cleared = true;
                    }
                    self.forget_pointer_in_for_device(root, device, id);
                    cleared |= self.leave_transfer_pointer(root, device, id);
                    InputResponse::default().with_verdict(if cleared {
                        InputRoutingVerdict::CleanupOnly
                    } else if ui_hover && self.pointer_hit_in_for_device(root, device, id).is_none()
                    {
                        InputRoutingVerdict::ControlDefault
                    } else {
                        InputRoutingVerdict::PassToEngine
                    })
                }
                InputEvent::ExternalFileHover {
                    paths,
                    point: [x, y],
                } => self.hover_external_files(root, [x, y], &paths, filters.files, filters.hit),
                InputEvent::ExternalFileDrop {
                    paths,
                    point: [x, y],
                } => self.drop_external_files(root, [x, y], paths, filters.files, filters.hit),
                InputEvent::ExternalFileLeave => self.leave_external_files(root),
                InputEvent::GamepadAxis { seat, axis, value } => {
                    self.route_gamepad_axis(root, seat, axis, value)
                }
                InputEvent::GamepadNavigationHold { seat, direction } => {
                    self.route_gamepad_hold(root, seat, direction)
                }
                event => self.dispatch_keys::<TRACE>(root, event, &mut path, hit_filter, device),
            }
        };
        self.input.ancestor_path = path;
        if let Some(filter) = hit_filter {
            self.reconcile_pointer_hover_with_hit_filter(root, Some(filter));
        } else {
            self.reconcile_active_pointer_hover();
        }
        if window_refocused {
            self.suppress_restored_tooltips(root);
        } else if cancel_tooltip && !response.ime_owned {
            let new_focus = self
                .focused_for_seat(seat)
                .filter(|&id| keyboard && Some(id) != previous_focus);
            if !pressed_pointer.is_some_and(|pointer| {
                self.interactive_tooltip_contains_press(
                    root,
                    device,
                    pointer,
                    seat,
                    response.target,
                )
            }) {
                self.cancel_tooltip_for_target(
                    root,
                    response.target.or(previous_focus),
                    new_focus,
                    seat,
                );
            }
            if new_focus.is_some() {
                let _ = self.tick_tooltips(root, 0.0);
            }
        } else if !window_blurred && (has_pointer || self.has_tooltip_work()) {
            let _ = self.tick_tooltips(root, 0.0);
        }
        if primary || physical_pointer {
            response.pointer_lock = self.take_pointer_lock_request();
        }
        response
    }
}
