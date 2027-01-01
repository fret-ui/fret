use crate::controls::ControlAdmission;
use crate::controls::props::{TypedProps, pixel_property, scaled_pixels, value_props};
use fret_core::behaviors::{DragSpring, DragSpringConfig, PanelExit, PanelPresence};

use std::{collections::VecDeque, fmt, num::ParseIntError, str::FromStr, time::Duration};

use fret_core::{
    ActionId, ChangeSource, EditPhase, FocusMode, InputEvent, KeyCode, MotionSampleLease, NodeId,
    NodeKind, NodeStyle, OccupantId, PointerButton, PseudoState as P, SeatId, TransactionId,
    UiAction, UiTree, ValueSmoother,
    behaviors::{FocusScope, Interaction, MotionProperty, MountTimer},
    input::ControlKeys,
    layout::{ContainerTopology, GridPlacement, Line, Position},
    semantics::{LiveRegion, SemanticsFlags as Flags, SemanticsNode, SemanticsRole as Role},
    text::TextContent,
};
use fret_data::{
    DataStore, SandboxTags, UiValue,
    schema::{PropSpec, PropType},
};
use fret_render::Rect;
use smallvec::SmallVec;
use smol_str::SmolStr;

use super::layers::{Swipe, SwipeDirection, SwipeRelease, cancel_swipe, route_swipe};
use super::{BaseRuntime, RoutedInput, authored_order, within};
use crate::{
    ControlId, ControlKind, ControlPartSpec, ControlPortSpec, ControlProjector, ControlSpec,
    ControlState, EditKey, EditProposal, PartCardinality as Count, PartId, PortKind,
    controls::{Behavior, Feedback},
    hover::{HoverEntry, HoverTracker},
    projector::{Projection, activatable, activation},
    registry::{ITEM, TRIGGER, project, schema_parts, value_ports},
    runtime::PointerContact,
};

pub(crate) use crate::controls::meter::METER;

const MESSAGE: PartId = PartId("message");
const TOAST_ACTION: PartId = PartId("toast_action");
const TOAST_DISMISS: PartId = PartId("toast_dismiss");
/// One tone per physical authored `item` part in declaration order, with
/// `"neutral"` for unoccupied slots and toasts without an explicit tone.
pub(super) const SLOT_TONES: &str = "slot_tones";
const TOAST_PARTS: [ControlPartSpec; 5] = [
    ControlPartSpec::new(ITEM.0, Count::OneOrMore),
    ControlPartSpec::new(TRIGGER.0, Count::ZeroOrOne),
    ControlPartSpec::new(MESSAGE.0, Count::ZeroOrMore),
    ControlPartSpec::new(TOAST_ACTION.0, Count::ZeroOrMore),
    ControlPartSpec::new(TOAST_DISMISS.0, Count::ZeroOrMore),
];
const EXPANDED: ControlPortSpec = ControlPortSpec {
    phase: fret_data::schema::PortPhase::Value,
    name: "expanded",
    kind: PortKind::Bool,
    default_prop: Some("default-expanded"),
    request_action: Some("expanded_change"),
};
const TOAST_ATTRS: &[&str] = &[
    "data-state",
    "data-active",
    "data-toast-id",
    "data-depth",
    "data-stack-depth",
    "data-peek-offset",
    "data-timer",
    "data-tone",
    "data-urgent",
    "data-actionable",
    "data-swiping",
    "data-swipe-offset",
    "data-expanded",
];
pub(crate) const TOAST_VIEWPORT: ControlSpec = ControlSpec {
    tag: "toast_viewport",
    kind: ControlKind::ToastViewport,
    sandbox_tag: SandboxTags::BOX,
    parts: &TOAST_PARTS,
    schema_parts: &schema_parts(TOAST_PARTS),
    ports: &value_ports(EXPANDED),
    focus_owner: Some(TRIGGER),
    active_descendant_target: None,
    keyed_parts: &[ITEM],
    visual_outputs: TOAST_ATTRS,
    parked_input_keepalive: false,
    metadata: crate::spec::TagMetadata {
        scalar_coercions: &[
            pixel_property("peek-size"),
            pixel_property("swipe-threshold"),
        ],
        ..crate::spec::TagMetadata::EMPTY
    },
    properties: &[
        value_props(EXPANDED)[0],
        value_props(EXPANDED)[1],
        PropSpec::new("queue-capacity", PropType::Scalar),
        PropSpec::new("visible-count", PropType::Scalar),
        PropSpec::new("peek-size", PropType::Scalar),
        PropSpec::new("swipe-threshold", PropType::Scalar),
        PropSpec::new("swipe-motion", PropType::Bool),
        PropSpec::new(
            "swipe-direction",
            PropType::Enum(fret_data::runtime::controller_keywords::SWIPE_DIRECTION),
        ),
    ],
    projections: &[
        project(None, Role::Box, P::OPEN, &["data-state"]),
        project(Some(TRIGGER), Role::Button, P::OPEN, &["data-state"]),
        project(Some(ITEM), Role::Status, P::empty(), TOAST_ATTRS),
        project(
            Some(MESSAGE),
            Role::Text,
            P::empty(),
            &["data-tone", "data-urgent"],
        ),
        project(Some(TOAST_ACTION), Role::Button, P::empty(), &[]),
        project(Some(TOAST_DISMISS), Role::Button, P::empty(), &[]),
    ],
};

/// Identifies an individual toast, independent of the retained node presenting it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ToastId(u64);

impl fmt::Display for ToastId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, formatter)
    }
}

impl FromStr for ToastId {
    type Err = ParseIntError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        value.parse().map(Self)
    }
}

/// Notification data supplied by the caller. Urgent toasts and those with actions stay until dismissed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    message: SmolStr,
    timeout: Option<Duration>,
    urgent: bool,
    action: Option<ActionId>,
}

impl Toast {
    /// Sets the interactive countdown. Use `None` to keep the toast until dismissed.
    pub fn with_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.timeout = timeout.into();
        self
    }

    /// Enables or disables assertive announcement and persistence.
    pub fn with_urgent(mut self, urgent: bool) -> Self {
        self.urgent = urgent;
        self
    }

    /// Sets the card action. Actionable toasts remain until dismissed.
    pub fn with_action(mut self, action: impl Into<Option<ActionId>>) -> Self {
        self.action = action.into();
        self
    }

    /// Message shown on the card and announced for urgent notifications.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Countdown duration while the card is interactive. `None` keeps the toast until dismissed.
    pub fn timeout(&self) -> Option<Duration> {
        self.timeout
    }

    /// Requests an assertive announcement and disables automatic dismissal.
    pub fn urgent(&self) -> bool {
        self.urgent
    }

    /// Optional action invoked from the card. Toasts with an action stay until dismissed.
    pub fn action(&self) -> Option<ActionId> {
        self.action
    }

    /// Creates an ordinary notification that stays until dismissed.
    pub fn new(message: impl Into<SmolStr>) -> Self {
        Self {
            message: message.into(),
            timeout: None,
            urgent: false,
            action: None,
        }
    }

    fn countdown(&self) -> Option<Duration> {
        if self.urgent || self.action.is_some() {
            None
        } else {
            self.timeout
        }
    }
}

/// The final status of an asynchronously completed toast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastOutcome {
    /// Projects the `success` tone and announces the result politely.
    Success,
    /// Projects the `danger` tone and announces the error assertively.
    Error,
}

/// Effective timer state. Hover, focus and gestures pause an otherwise active card.
/// Queued and peek cards, hidden decks and inactive windows suspend timers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastTimer {
    /// Counts down the remaining time while the card is interactive.
    Running(Duration),
    /// Retains the remaining time while hover, focus, or a gesture holds the card.
    Paused(Duration),
    /// Retains the remaining time while the card or its surface is inactive.
    Suspended(Duration),
    /// The toast has no automatic dismissal timer.
    Persistent,
}

/// A caller-visible snapshot of a queue entry and its assigned skin slot.
#[derive(Debug, Clone, Copy)]
pub struct ToastPresentation<'a> {
    id: ToastId,
    toast: &'a Toast,
    node: Option<NodeId>,
    depth: Option<usize>,
    peek_offset: f32,
    interactive: bool,
    timer: ToastTimer,
}

impl<'a> ToastPresentation<'a> {
    /// Stable queue identity, independent of the assigned node.
    pub fn id(&self) -> ToastId {
        self.id
    }

    /// Notification payload borrowed from the queue.
    pub fn toast(&self) -> &'a Toast {
        self.toast
    }

    /// Assigned card root. A queued entry without a slot has no node.
    pub fn node(&self) -> Option<NodeId> {
        self.node
    }

    /// Zero-based position from the front of the presented stack, if assigned.
    pub fn depth(&self) -> Option<usize> {
        self.depth
    }

    /// Logical-pixel offset from the front card along the collapsed stack axis.
    pub fn peek_offset(&self) -> f32 {
        self.peek_offset
    }

    /// Whether the assigned card can receive input in the current stack state.
    pub fn interactive(&self) -> bool {
        self.interactive
    }

    /// Effective timer state at the caller's sampled time.
    pub fn timer(&self) -> ToastTimer {
        self.timer
    }
}

#[derive(Debug)]
struct Entry {
    id: ToastId,
    toast: Toast,
    tone: Option<SmolStr>,
    deadline: Option<ToastDeadline>,
    timer: Option<MountTimer>,
    node: Option<NodeId>,
    announcement: Option<NodeId>,
    settled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToastDeadline {
    Running(Duration),
    Remaining(Duration),
}

#[derive(Debug, Clone, Copy)]
struct Slot {
    node: NodeId,
    toast: ToastId,
    index: usize,
    stack_depth: usize,
}

#[derive(Debug)]
struct RetainedSlot {
    owner: OccupantId,
    stack_depth: Option<usize>,
    exit: Option<PanelExit>,
    deferred: Option<DeferredSlot>,
    translation: Option<SwipeTranslation>,
    flight: Option<SwipeSettle>,
    exit_hold: bool,
    bounds: Option<Rect>,
    fade: Option<f32>,
}

#[derive(Debug, Clone, Copy)]
struct DeferredSlot {
    contact: PointerContact,
    exit_bounds: Option<Rect>,
}

impl RetainedSlot {
    fn restore(&self, tree: &mut UiTree) {
        if let Some(translation) = self.translation {
            translation.channel.release(tree);
        }
        if self.exit_hold {
            tree.set_exit_transition(self.owner.node(), false);
        }
        if let Some(ticket) = self.exit {
            tree.cancel_panel_exit(ticket);
        }
        tree.set_panel_presence(self.owner, PanelPresence::InFlowReveal);
    }

    fn sync(&mut self, tree: &mut UiTree, deferred: bool) -> bool {
        if !deferred {
            self.deferred = None;
        }
        if !self.in_motion() {
            self.exit.take_if(|ticket| tree.settle_panel_exit(*ticket));
        }
        if self.deferred.is_some() && self.exit.is_none() {
            tree.set_panel_presence(
                self.owner,
                PanelPresence::Park {
                    reserve_layout: true,
                },
            );
        }
        self.exit.is_some() || self.deferred.is_some()
    }

    fn in_motion(&self) -> bool {
        self.flight.is_some_and(|flight| !flight.spring.settled())
            || self.fade.is_some_and(|time| time < STACK_FADE_SECONDS)
    }

    fn advance(&mut self, tree: &mut UiTree, seconds: f32, reduced: bool) {
        if let Some(flight) = &mut self.flight {
            if reduced {
                flight.spring = DragSpring::new(flight.spring.target(), flight.spring.config());
            } else {
                flight.spring.advance(seconds);
            }
            if let Some(translation) = self.translation {
                translation
                    .channel
                    .translate(tree, flight.spring.position());
            }
        }
        if let Some(fade) = &mut self.fade {
            *fade = if reduced {
                STACK_FADE_SECONDS
            } else {
                (*fade + seconds).min(STACK_FADE_SECONDS)
            };
        }
        if self.exit_hold && !self.in_motion() {
            tree.set_exit_transition(self.owner.node(), false);
            tree.finish_exit_transition(self.owner.node());
            self.exit_hold = false;
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct SampleChannel {
    lease: MotionSampleLease,
    base: f32,
}

impl SampleChannel {
    fn acquire(tree: &mut UiTree, node: NodeId, prop: MotionProperty) -> Option<Self> {
        Some(Self {
            lease: tree.lease_motion_sample(node, prop)?,
            base: tree.motion_sample(node, prop)?[0],
        })
    }

    fn write(self, tree: &mut UiTree, value: f32) {
        let _ = tree.write_leased_motion_sample(self.lease, Some([value, 0.0, 0.0, 0.0]));
    }

    fn translate(self, tree: &mut UiTree, offset: f32) {
        self.write(tree, self.base + offset);
    }

    fn release(self, tree: &mut UiTree) {
        let _ = tree.release_motion_sample(self.lease);
    }
}

#[derive(Debug, Clone, Copy)]
struct SwipeTranslation {
    channel: SampleChannel,
    direction: SwipeDirection,
}

impl SwipeTranslation {
    fn node(self) -> NodeId {
        self.channel.lease.occupant().node()
    }
}

const SWIPE_SAMPLE_WINDOW: Duration = Duration::from_millis(100);
const STACK_FADE_SECONDS: f32 = 0.12;

fn toast_swipe_spring_config() -> DragSpringConfig {
    let mut config = DragSpringConfig::default();
    config.response = 0.32;
    config.velocity_smoothing = 1.0;
    config
}

fn toast_swipe_spring() -> DragSpring {
    DragSpring::new(0.0, toast_swipe_spring_config())
}

fn swipe_axis(direction: SwipeDirection) -> MotionProperty {
    match direction {
        SwipeDirection::Up | SwipeDirection::Down => MotionProperty::TranslateY,
        SwipeDirection::Left | SwipeDirection::Right => MotionProperty::TranslateX,
    }
}

#[derive(Debug, Clone, Copy)]
struct SwipeSettle {
    owner: OccupantId,
    direction: SwipeDirection,
    spring: DragSpring,
}

impl SwipeSettle {
    fn from_release(release: SwipeRelease, target: f32) -> Self {
        let spring = DragSpring::from_motion(
            release.offset(),
            release.velocity(),
            target,
            toast_swipe_spring_config(),
        );
        Self {
            owner: release.lease.owner(),
            direction: release.direction,
            spring,
        }
    }

    fn fly_out(tree: &UiTree, root: NodeId, release: SwipeRelease) -> Option<Self> {
        let card = tree
            .visual_bounds(release.owner())
            .or_else(|| tree.bounds(release.owner()))?;
        let surface = tree.placement_viewport(tree.interaction_root(root))?;
        let (distance, sign) = match release.direction {
            SwipeDirection::Left => (card.x + card.width - surface.x, -1.0),
            SwipeDirection::Right => (surface.x + surface.width - card.x, 1.0),
            SwipeDirection::Up => (card.y + card.height - surface.y, -1.0),
            SwipeDirection::Down => (surface.y + surface.height - card.y, 1.0),
        };
        let target = release.offset() + (distance + 8.0).max(0.0) * sign;
        Some(Self::from_release(release, target))
    }
}

#[derive(Debug)]
struct HeldSwipe {
    owner: OccupantId,
    direction: SwipeDirection,
    spring: DragSpring,
    sample_at: Duration,
}

const STACK_RESPONSE: f32 = 0.26;
const STACK_CHANNELS: [MotionProperty; 4] = [
    MotionProperty::TranslateY,
    MotionProperty::ScaleX,
    MotionProperty::ScaleY,
    MotionProperty::Opacity,
];

#[derive(Debug)]
struct CardPaint {
    owner: OccupantId,
    channels: [Option<SampleChannel>; 4],
    pose: [ValueSmoother; 4],
    target: [f32; 4],
    measured: bool,
    entering: f32,
    authored_z: i32,
    applied_z: i32,
}

impl CardPaint {
    fn new(tree: &mut UiTree, owner: OccupantId, target: [f32; 4], reused: bool) -> Self {
        let authored_z = tree.style(owner.node()).map_or(0, |style| style.z_index);
        Self {
            owner,
            channels: STACK_CHANNELS.map(|prop| SampleChannel::acquire(tree, owner.node(), prop)),
            pose: target.map(|value| ValueSmoother::new(value, STACK_RESPONSE)),
            target,
            measured: true,
            entering: if reused { 0.0 } else { STACK_FADE_SECONDS },
            authored_z,
            applied_z: authored_z,
        }
    }

    fn retarget(&mut self, tree: &mut UiTree, target: [f32; 4], depth: usize, snap: bool) {
        self.target = target;
        if snap || !self.measured {
            self.pose = target.map(|value| ValueSmoother::new(value, STACK_RESPONSE));
        } else {
            for (value, target) in self.pose.iter_mut().zip(target) {
                value.retarget(target);
            }
        }
        self.measured = true;
        if let Some(current) = tree.style(self.owner.node()).map(|style| style.z_index) {
            if current != self.applied_z {
                self.authored_z = current;
            }
            let z = self
                .authored_z
                .saturating_sub(i32::try_from(depth).unwrap_or(i32::MAX));
            if current != z
                && let Ok(mut node) = tree.node_mut(self.owner.node())
            {
                let _ = node.apply_property("z-index", &UiValue::I64(i64::from(z)));
            }
            self.applied_z = z;
        }
    }

    fn advance(&mut self, seconds: f32, reduced: bool) {
        if reduced {
            self.entering = STACK_FADE_SECONDS;
            self.pose = self
                .target
                .map(|value| ValueSmoother::new(value, STACK_RESPONSE));
        } else {
            self.entering = (self.entering + seconds).min(STACK_FADE_SECONDS);
            for value in &mut self.pose {
                value.advance(seconds);
            }
        }
    }

    fn paint(&self, tree: &mut UiTree, swipe_y: f32, fade: f32) {
        let Some(bounds) = tree.bounds(self.owner.node()) else {
            return;
        };
        let [center, scale_x, scale_y, opacity] = self.pose.map(|value| value.value());
        if let Some(y) = self.channels[0] {
            y.translate(tree, center - (bounds.y + bounds.height * 0.5) + swipe_y);
        }
        for (channel, scale) in self.channels[1..3].iter().zip([scale_x, scale_y]) {
            if let Some(channel) = channel {
                channel.write(tree, channel.base * scale);
            }
        }
        if let Some(alpha) = self.channels[3] {
            let enter = 1.0 - (1.0 - self.entering / STACK_FADE_SECONDS).powi(2);
            alpha.write(tree, alpha.base * opacity * enter.max(0.01) * fade);
        }
    }

    fn restore(&self, tree: &mut UiTree) {
        for channel in self.channels.into_iter().flatten() {
            channel.release(tree);
        }
        if self.owner.is_live_in(tree)
            && self.applied_z != self.authored_z
            && tree
                .style(self.owner.node())
                .is_some_and(|style| style.z_index == self.applied_z)
            && let Ok(mut node) = tree.node_mut(self.owner.node())
        {
            let _ = node.apply_property("z-index", &UiValue::I64(i64::from(self.authored_z)));
        }
    }
}

#[derive(Debug, Default)]
struct StackPaint {
    cards: SmallVec<[CardPaint; 3]>,
    seen: SmallVec<[NodeId; 3]>,
    trigger_y: Option<SampleChannel>,
    front: Option<Rect>,
    gap: f32,
    trigger_gap: f32,
    trigger_above: bool,
    grows_up: bool,
    retarget: bool,
    snap: bool,
}

impl StackPaint {
    fn moving(&self, slots: &[Slot]) -> bool {
        self.retarget
            || self
                .cards
                .iter()
                .filter(|card| {
                    card.measured && slots.iter().any(|slot| slot.node == card.owner.node())
                })
                .any(|card| {
                    card.entering < STACK_FADE_SECONDS
                        || card.pose.iter().any(ValueSmoother::is_active)
                })
    }

    fn restore(&self, tree: &mut UiTree) {
        for card in &self.cards {
            card.restore(tree);
        }
        if let Some(trigger_y) = self.trigger_y {
            trigger_y.release(tree);
        }
    }
}

#[derive(Debug)]
struct SlotRow {
    owner: OccupantId,
    authored: i16,
    applied: i16,
}

impl SlotRow {
    fn read(tree: &UiTree, node: NodeId) -> Option<i16> {
        let Line {
            start: GridPlacement::Line(row),
            end: GridPlacement::Auto,
        } = tree.style(node)?.grid_row?
        else {
            return None;
        };
        Some(row)
    }

    fn apply(&mut self, tree: &mut UiTree, row: i16) {
        if self.applied != row
            && let Ok(mut node) = tree.node_mut(self.owner.node())
        {
            let _ = node.apply_property("grid-row", &UiValue::I64(i64::from(row)));
            self.applied = row;
        }
    }

    fn restore(&mut self, tree: &mut UiTree) {
        if self.owner.is_live_in(tree) && Self::read(tree, self.owner.node()) == Some(self.applied)
        {
            self.apply(tree, self.authored);
        }
    }
}

#[derive(Debug)]
pub(crate) struct Deck {
    queue: VecDeque<Entry>,
    slots: SmallVec<[Slot; 3]>,
    pub(super) slot_tones: UiValue,
    pub(super) slot_tones_pending: bool,
    retained: SmallVec<[RetainedSlot; 3]>,
    grid_rows: SmallVec<[SlotRow; 3]>,
    pointer_dismissed: Option<(ToastId, PointerContact)>,
    hover: HoverTracker<Option<OccupantId>>,
    capacity: usize,
    visible_count: usize,
    peek_size: f32,
    pinned_expanded: bool,
    fan_out: bool,
    expanded: bool,
    stack: Option<Box<StackPaint>>,
    paused: bool,
    suspended: bool,
    manually_suspended: bool,
    timer_time: Duration,
    timer_projection_dirty: bool,
    swipe: Option<Swipe>,
    release: Option<SwipeRelease>,
    held_swipe: Option<HeldSwipe>,
    recovery: Option<SwipeSettle>,
    swipe_direction: Option<SwipeDirection>,
    swipe_threshold: f32,
    swipe_motion: bool,
    swipe_config_changed: bool,
    swipe_translation: Option<SwipeTranslation>,
    tab_order: SmallVec<[NodeId; 8]>,
    prior_focus: SmallVec<[(SeatId, NodeId, u64); 1]>,
}

impl Default for Deck {
    fn default() -> Self {
        Self {
            queue: VecDeque::new(),
            slots: SmallVec::new(),
            slot_tones: UiValue::Null,
            slot_tones_pending: false,
            retained: SmallVec::new(),
            grid_rows: SmallVec::new(),
            pointer_dismissed: None,
            hover: HoverTracker::default(),
            capacity: 32,
            visible_count: 3,
            peek_size: 8.0,
            pinned_expanded: false,
            fan_out: false,
            expanded: false,
            stack: None,
            paused: false,
            suspended: false,
            manually_suspended: false,
            timer_time: Duration::ZERO,
            timer_projection_dirty: false,
            swipe: None,
            release: None,
            held_swipe: None,
            recovery: None,
            swipe_direction: None,
            swipe_threshold: 48.0,
            swipe_motion: false,
            swipe_config_changed: false,
            swipe_translation: None,
            tab_order: SmallVec::new(),
            prior_focus: SmallVec::new(),
        }
    }
}

impl Deck {
    fn sync_grid_rows(&mut self, tree: &mut UiTree, nodes: &[NodeId]) {
        let parent = nodes.first().and_then(|&node| tree.parent(node));
        let grid = parent
            .and_then(|id| tree.style(id))
            .and_then(|style| style.topology)
            == Some(ContainerTopology::Grid);
        let rows: SmallVec<[_; 3]> = nodes
            .iter()
            .filter_map(|&node| {
                let owner = tree.occupant_id(node)?;
                let actual = SlotRow::read(tree, node)?;
                let authored = self
                    .grid_rows
                    .iter()
                    .find(|row| row.owner.node() == node && row.applied == actual)
                    .map_or(actual, |row| row.authored);
                (tree.parent(node) == parent).then_some(SlotRow {
                    owner,
                    authored,
                    applied: actual,
                })
            })
            .collect();
        let distinct_rows = rows.iter().enumerate().all(|(index, row)| {
            !rows[..index]
                .iter()
                .any(|prior| prior.authored == row.authored)
        });
        for row in &mut self.grid_rows {
            if !grid
                || !distinct_rows
                || rows.len() != nodes.len()
                || !rows.iter().any(|current| current.owner == row.owner)
            {
                row.restore(tree);
            }
        }
        if !grid || !distinct_rows || rows.len() != nodes.len() {
            self.grid_rows.clear();
            return;
        }
        self.grid_rows = rows;
        let held: SmallVec<[_; 3]> = self
            .retained
            .iter()
            .filter(|slot| slot.deferred.is_some())
            .filter_map(|slot| {
                self.grid_rows
                    .iter()
                    .find(|row| row.owner == slot.owner)
                    .map(|row| row.applied)
            })
            .collect();
        let mut free = SmallVec::<[_; 3]>::new();
        free.extend(
            self.grid_rows
                .iter()
                .map(|row| row.authored)
                .filter(|row| !held.contains(row)),
        );
        let mut free = free.into_iter();
        for node in self.slots.iter().map(|slot| slot.node).chain(
            nodes
                .iter()
                .copied()
                .filter(|node| !self.slots.iter().any(|slot| slot.node == *node)),
        ) {
            if let Some(row) = self
                .grid_rows
                .iter_mut()
                .find(|row| row.owner.node() == node)
                && !self.retained.iter().any(|slot| slot.owner == row.owner)
                && let Some(next) = free.next()
            {
                row.apply(tree, next);
            }
        }
    }

    pub(crate) fn configure(&mut self, prop: TypedProps<impl Fn(&str) -> UiValue>) {
        let count = |name, default| {
            prop.finite_f64(name)
                .filter(|&value| value >= 1.0)
                .map_or(default, |value| value as usize)
        };
        self.capacity = count("queue-capacity", 32);
        self.visible_count = count("visible-count", 3).min(self.capacity);
        self.peek_size = prop.nonnegative_pixels("peek-size", 8.0);
        self.swipe_threshold = prop.nonnegative_pixels("swipe-threshold", 48.0).max(1.0);
        let motion = prop.bool("swipe-motion", false);
        let direction = match prop.smol_str("swipe-direction").as_deref() {
            Some("left") => Some(SwipeDirection::Left),
            Some("right") => Some(SwipeDirection::Right),
            Some("up") => Some(SwipeDirection::Up),
            Some("down") => Some(SwipeDirection::Down),
            _ => None,
        };
        self.swipe_config_changed |= self.swipe.is_some()
            && (self.swipe_motion != motion || self.swipe_direction != direction);
        self.swipe_motion = motion;
        self.swipe_direction = direction;
    }

    fn remove(&mut self, tree: &mut UiTree, id: ToastId) -> bool {
        let Some(index) = self.queue.iter().position(|entry| entry.id == id) else {
            return false;
        };
        if let Some(node) = self
            .queue
            .remove(index)
            .and_then(|entry| entry.announcement)
        {
            let _ = tree.remove_subtree(node);
        }
        true
    }

    fn presentation<'a>(
        &self,
        index: usize,
        entry: &'a Entry,
        now: Duration,
    ) -> ToastPresentation<'a> {
        let interactive = entry.node.is_some() && (self.fan_out || index == 0);
        let timer = match entry.deadline {
            None => ToastTimer::Persistent,
            Some(ToastDeadline::Running(deadline)) => {
                ToastTimer::Running(deadline.saturating_sub(now))
            }
            Some(ToastDeadline::Remaining(remaining)) if self.suspended || !interactive => {
                ToastTimer::Suspended(remaining)
            }
            Some(ToastDeadline::Remaining(remaining)) => ToastTimer::Paused(remaining),
        };
        ToastPresentation {
            id: entry.id,
            toast: &entry.toast,
            node: entry.node,
            depth: entry.node.map(|_| index),
            peek_offset: if self.expanded || entry.node.is_none() {
                0.0
            } else {
                let depth = self.slots.iter().find(|slot| slot.toast == entry.id);
                scaled_pixels(self.peek_size, depth.map_or(index, |slot| slot.stack_depth))
            },
            interactive,
            timer,
        }
    }

    fn entry_at(&self, tree: &UiTree, node: NodeId) -> Option<(usize, &Entry)> {
        let slot = self
            .slots
            .iter()
            .find(|slot| within(tree, node, slot.node))?;
        Some((slot.index, self.queue.get(slot.index)?))
    }

    pub(super) fn slot_tone(&self, node: NodeId) -> Option<&str> {
        self.slots
            .iter()
            .find(|slot| slot.node == node)
            .and_then(|slot| self.queue.get(slot.index))
            .and_then(|entry| entry.tone.as_deref())
    }

    fn sync_slot_tones(&mut self, nodes: &[NodeId]) -> bool {
        // The queue advances on dismissal, but surviving cards keep their authored nodes.
        let tones = nodes
            .iter()
            .map(|&node| self.slot_tone(node).unwrap_or("neutral"));
        if self.slot_tones.as_list().is_some_and(|previous| {
            previous
                .iter()
                .map(UiValue::as_str)
                .eq(tones.clone().map(Some))
        }) {
            return false;
        }
        self.slot_tones = UiValue::List(tones.map(UiValue::from).collect());
        self.slot_tones_pending = true;
        true
    }

    fn interactive_slots(&self) -> impl DoubleEndedIterator<Item = &Slot> + Clone + '_ {
        self.slots
            .iter()
            .filter(|slot| self.fan_out || slot.index == 0)
    }

    fn card(&self, tree: &UiTree, node: NodeId) -> Option<ToastPresentation<'_>> {
        let (index, entry) = self.entry_at(tree, node)?;
        Some(self.presentation(index, entry, self.timer_time))
    }

    fn hovered(&self, tree: &UiTree, root: NodeId) -> bool {
        tree.pseudo_state(root).contains(P::HOVERED)
            || self.hover.iter().any(|entry| {
                entry.live_position(tree).is_some_and(|point| {
                    Self::hover_contains(tree, root, entry, point, &self.retained)
                })
            })
    }

    fn focus_within(tree: &UiTree, root: NodeId) -> bool {
        tree.focused_seats()
            .any(|(_, focus)| within(tree, focus, root))
    }

    fn focus_within_slots(&self, tree: &UiTree) -> bool {
        tree.focused_seats()
            .any(|(_, focus)| self.slots.iter().any(|slot| within(tree, focus, slot.node)))
    }

    fn should_pause(&self, tree: &UiTree, root: NodeId) -> bool {
        self.hovered(tree, root)
            || self.swipe.is_some_and(|swipe| swipe.has_capture(tree))
            || Self::focus_within(tree, root)
    }

    fn wants_fan_out(&self, tree: &UiTree, root: NodeId) -> bool {
        self.pinned_expanded
            || self.stack.is_some()
                && !self.should_suspend(tree, root)
                && (self.hovered(tree, root) || self.focus_within_slots(tree))
    }

    fn collapse_finished(&self, tree: &UiTree) -> bool {
        self.expanded
            && !self.fan_out
            && (tree.reduced_motion()
                || self.slots.len() < 2
                || self
                    .stack
                    .as_ref()
                    .is_none_or(|stack| !stack.moving(&self.slots)))
    }

    fn sync_expansion(&mut self, tree: &UiTree, root: NodeId) {
        let fan_out = self.wants_fan_out(tree, root);
        if self.fan_out != fan_out
            && let Some(stack) = &mut self.stack
        {
            stack.retarget = true;
        }
        self.fan_out = fan_out;
        self.expanded = fan_out || self.expanded && !self.collapse_finished(tree);
    }

    fn should_suspend(&self, tree: &UiTree, root: NodeId) -> bool {
        self.manually_suspended
            || !tree.window_has_focus(tree.interaction_root(root))
            || tree
                .semantic_flags(root)
                .intersects(Flags::HIDDEN | Flags::DISABLED)
    }

    fn pause_state_changed(&self, tree: &UiTree, root: NodeId) -> bool {
        self.suspended != self.should_suspend(tree, root)
            || self.paused != self.should_pause(tree, root)
    }

    fn observe_timer_state(&mut self, tree: &UiTree, root: NodeId, now: Duration) -> bool {
        let paused = self.should_pause(tree, root);
        let suspended = self.should_suspend(tree, root);
        if (self.paused, self.suspended) == (paused, suspended) {
            return false;
        }
        self.paused = paused;
        self.suspended = suspended;
        self.sync_timers(now);
        true
    }

    fn needs_frame(&self) -> bool {
        self.retained.iter().any(|slot| slot.exit.is_some())
            || self.recovery.is_some()
            || self
                .stack
                .as_ref()
                .is_some_and(|stack| stack.moving(&self.slots))
    }

    fn hover_contains(
        tree: &UiTree,
        root: NodeId,
        entry: &HoverEntry<Option<OccupantId>>,
        point: [f32; 2],
        retained: &[RetainedSlot],
    ) -> bool {
        entry
            .metadata
            .is_some_and(|owner| owner.node() == root && owner.is_live_in(tree))
            && Self::in_viewport(
                tree,
                root,
                entry.surface.node(),
                entry.seat.seat,
                entry.contact,
                point,
                retained,
            )
    }

    fn in_viewport(
        tree: &UiTree,
        root: NodeId,
        surface: NodeId,
        seat: SeatId,
        contact: PointerContact,
        point: [f32; 2],
        retained: &[RetainedSlot],
    ) -> bool {
        let contains = |bounds: Rect| bounds.contains(point[0], point[1]);
        tree.interaction_root(root) == surface
            && ControlAdmission::Routed(surface, seat).allows(tree, root, Interaction::Pointer)
            && (tree
                .overlay_anchor_bounds(surface, root)
                .is_some_and(contains)
                || retained.iter().any(|slot| {
                    let Some(held) = slot.deferred.filter(|held| held.contact == contact) else {
                        return false;
                    };
                    if !slot.owner.is_live_in(tree) {
                        return false;
                    }
                    // Exit paint is outside layout and cannot be used as an interactive anchor.
                    let bounds = if slot.exit.is_some() {
                        held.exit_bounds
                            .zip(tree.placement_viewport(surface))
                            .and_then(|(bounds, viewport)| bounds.intersection(viewport))
                    } else {
                        tree.parked_panel_bounds(slot.owner)
                    };
                    bounds.is_some_and(contains)
                }))
    }

    fn retain_hover(&mut self, tree: &UiTree, root: NodeId) -> bool {
        let retained = &self.retained;
        self.hover.retain_live(tree, |entry, point| {
            Self::hover_contains(tree, root, entry, point, retained)
        })
    }

    fn update_hover(&mut self, input: &RoutedInput<'_>, root: NodeId) -> bool {
        let changed = match *input.event {
            InputEvent::PointerMove { id, .. }
            | InputEvent::PointerDown { id, .. }
            | InputEvent::PointerUp { id, .. }
                if input.physical_pointer =>
            {
                let contact = (input.pointer_device, id);
                let tree = &*input.tree;
                if tree
                    .pointer_position_in_for_device(input.surface, contact.0, id)
                    .is_some_and(|point| {
                        Self::in_viewport(
                            tree,
                            root,
                            input.surface,
                            input.seat,
                            contact,
                            point,
                            &self.retained,
                        )
                    })
                {
                    self.hover
                        .insert(tree, input.surface, contact, tree.occupant_id(root))
                } else {
                    self.hover.remove(contact)
                }
            }
            InputEvent::PointerLeave { id } | InputEvent::PointerCancel { id }
                if input.physical_pointer =>
            {
                self.hover.remove((input.pointer_device, id))
            }
            InputEvent::WindowFocus(false) => self.hover.clear_surface(input.surface),
            _ => false,
        };
        self.retain_hover(input.tree, root) || changed
    }

    fn needs_geometry_sync(&self, tree: &UiTree, root: NodeId) -> bool {
        self.timer_projection_dirty
            || self.fan_out != self.wants_fan_out(tree, root)
            || self.collapse_finished(tree)
            || self.pause_state_changed(tree, root)
            || self.hover.iter().any(|entry| {
                entry.live_position(tree).is_none_or(|point| {
                    !Self::hover_contains(tree, root, entry, point, &self.retained)
                })
            })
            || self.swipe.is_some_and(|swipe| !swipe.has_capture(tree))
            || self
                .retained
                .iter()
                .any(|slot| !slot.owner.is_live_in(tree))
    }

    fn countdowns(&self) -> impl Iterator<Item = ToastDeadline> + '_ {
        self.queue.iter().enumerate().filter_map(|(index, entry)| {
            (entry.node.is_some() && (self.fan_out || index == 0))
                .then_some(entry.deadline)
                .flatten()
        })
    }

    fn next_deadline(&self) -> Option<Duration> {
        self.countdowns()
            .filter_map(|timer| match timer {
                ToastDeadline::Running(deadline) => Some(deadline),
                ToastDeadline::Remaining(_) => None,
            })
            .min()
    }

    pub(super) fn rebase_deadlines(&mut self, old: Duration, now: Duration) {
        self.timer_time = now;
        for entry in &mut self.queue {
            if let Some(ToastDeadline::Running(deadline)) = &mut entry.deadline {
                *deadline = now.saturating_add(deadline.saturating_sub(old));
            }
        }
    }

    fn sync_slots(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        nodes: &[NodeId],
        reset_reflow: bool,
        now: Duration,
    ) {
        let mut recycled = SmallVec::<[NodeId; 3]>::new();
        self.retain_hover(tree, root);
        let hover = &self.hover;
        let holds_slot = |contact| !reset_reflow && hover.contains(contact);
        self.retained.retain_mut(|slot| {
            if !slot.owner.is_live_in(tree) {
                return false;
            }
            let node = slot.owner.node();
            let deferred = slot.deferred.is_some_and(|held| holds_slot(held.contact));
            if nodes.contains(&node) && slot.sync(tree, deferred) {
                return true;
            }
            slot.restore(tree);
            recycled.push(node);
            false
        });
        let pointer_dismissed = self.pointer_dismissed.take();
        let release = self.release.take();
        for &Slot {
            node,
            toast,
            stack_depth,
            ..
        } in &self.slots
        {
            if nodes.contains(&node)
                && !self.queue.iter().any(|entry| entry.id == toast)
                && let Some(owner) = tree.occupant_id(node)
            {
                let deferred = pointer_dismissed
                    .filter(|&(dismissed, contact)| {
                        dismissed == toast && self.expanded && holds_slot(contact)
                    })
                    .map(|(_, contact)| DeferredSlot {
                        contact,
                        exit_bounds: tree.overlay_anchor_bounds(tree.interaction_root(root), node),
                    });
                let flight = release
                    .filter(|release| release.lease.owner() == owner)
                    .and_then(|release| SwipeSettle::fly_out(tree, root, release));
                let fade = (!tree.reduced_motion()
                    && self.stack.as_ref().is_some_and(|stack| {
                        stack
                            .cards
                            .iter()
                            .any(|card| card.owner == owner && card.channels[3].is_some())
                    }))
                .then_some(0.0);
                let bounds = tree.bounds(node).filter(|bounds| bounds.height > 0.0);
                let exit_hold = (flight.is_some() || fade.is_some()) && !tree.can_retain_exit(node);
                if exit_hold {
                    tree.set_exit_transition(node, true);
                }
                let exit = tree.begin_pop_layout_exit(owner);
                if exit.is_some() || deferred.is_some() {
                    let translation = self
                        .swipe_translation
                        .take_if(|translation| exit.is_some() && translation.node() == node);
                    let slot = RetainedSlot {
                        owner,
                        stack_depth: Some(stack_depth),
                        exit,
                        deferred,
                        translation,
                        flight: exit.and(flight),
                        exit_hold,
                        bounds,
                        fade: exit.and(fade),
                    };
                    if deferred.is_some() && exit.is_none() {
                        tree.set_panel_presence(
                            owner,
                            PanelPresence::Park {
                                reserve_layout: true,
                            },
                        );
                    }
                    tree.set_touch_drag(node, false);
                    self.retained.push(slot);
                } else if exit_hold {
                    tree.set_exit_transition(node, false);
                }
            }
        }
        self.retained.sort_unstable_by_key(|slot| slot.stack_depth);
        let held = |node| self.retained.iter().any(|slot| slot.owner.node() == node);
        let visible = self.visible_count.min(nodes.len()).saturating_sub(
            self.retained
                .iter()
                .filter(|slot| slot.deferred.is_some())
                .count(),
        );
        let assigned = |node| {
            self.queue
                .iter()
                .take(visible)
                .any(|entry| entry.node == Some(node))
        };
        let mut available = nodes
            .iter()
            .copied()
            .filter(|&node| !assigned(node) && !held(node))
            .collect::<SmallVec<[_; 3]>>()
            .into_iter();
        for (index, entry) in self.queue.iter_mut().enumerate() {
            if index >= visible {
                entry.node = None;
            } else if entry.node.is_none_or(|node| !nodes.contains(&node)) {
                entry.node = available.next();
            }
        }
        let mut held_depths: SmallVec<[_; 3]> = self
            .retained
            .iter()
            .filter(|slot| slot.deferred.is_some())
            .filter_map(|slot| slot.stack_depth)
            .collect();
        held_depths.sort_unstable();
        let mut stack_depth = 0;
        let mut held_depths = held_depths.into_iter().peekable();
        let next: SmallVec<[_; 3]> = self
            .queue
            .iter()
            .take(visible)
            .enumerate()
            .filter_map(|(index, entry)| {
                let node = entry.node?;
                while held_depths.next_if_eq(&stack_depth).is_some() {
                    stack_depth += 1;
                }
                let depth = stack_depth;
                stack_depth += 1;
                Some(Slot {
                    node,
                    toast: entry.id,
                    index,
                    stack_depth: depth,
                })
            })
            .collect();
        recycled.extend(
            self.slots
                .iter()
                .filter(|old| {
                    !next
                        .iter()
                        .any(|slot| slot.node == old.node && slot.toast == old.toast)
                        && !held(old.node)
                })
                .map(|slot| slot.node),
        );
        if !recycled.is_empty() {
            if let Some(stack) = &mut self.stack {
                stack.cards.retain(|card| {
                    if recycled.contains(&card.owner.node()) {
                        card.restore(tree);
                        false
                    } else {
                        true
                    }
                });
            }
            tree.reset_interactive_subtrees(recycled.iter().copied());
            for node in recycled {
                let _ = tree.retire_occupant(node);
            }
        }
        self.slots = next;
        if self.swipe.is_some_and(|swipe| {
            !swipe.has_capture(tree)
                || !self
                    .interactive_slots()
                    .any(|slot| slot.node == swipe.owner())
        }) {
            self.rebound_lost_swipe(tree, now);
        }
    }

    fn clear_swipe_translation(&mut self, tree: &mut UiTree) {
        if let Some(translation) = self.swipe_translation.take() {
            translation.channel.release(tree);
        }
    }

    fn swipe_direction(&self, tree: &UiTree, root: NodeId) -> SwipeDirection {
        self.swipe_direction.unwrap_or_else(|| {
            if tree.resolved_layout_direction(root).is_rtl() {
                SwipeDirection::Left
            } else {
                SwipeDirection::Right
            }
        })
    }

    fn track_held_swipe(&mut self, tree: &UiTree, direction: SwipeDirection, now: Duration) {
        let Some(swipe) = self.swipe.filter(|_| self.swipe_motion) else {
            self.held_swipe = None;
            return;
        };
        let Some(owner) = tree.occupant_id(swipe.owner()) else {
            return;
        };
        let held = self.held_swipe.get_or_insert_with(|| HeldSwipe {
            owner,
            direction,
            spring: toast_swipe_spring(),
            sample_at: now,
        });
        let dt = now.saturating_sub(held.sample_at);
        if dt > SWIPE_SAMPLE_WINDOW {
            held.spring.begin_drag();
        }
        held.spring.track(
            swipe.offset(),
            if dt.is_zero() || dt > SWIPE_SAMPLE_WINDOW {
                0.0
            } else {
                dt.as_secs_f32().max(0.004)
            },
        );
        held.sample_at = now;
    }

    fn rebound_lost_swipe(&mut self, tree: &mut UiTree, now: Duration) {
        cancel_swipe(tree, &mut self.swipe);
        if let Some(held) = self.held_swipe.take().filter(|held| {
            !tree.reduced_motion()
                && held.owner.is_live_in(tree)
                && self.slots.iter().any(|slot| slot.node == held.owner.node())
        }) {
            let mut spring = held.spring;
            if now.saturating_sub(held.sample_at) > SWIPE_SAMPLE_WINDOW {
                spring.begin_drag();
            }
            spring.release(0.0);
            self.recovery = (!spring.settled()).then_some(SwipeSettle {
                owner: held.owner,
                direction: held.direction,
                spring,
            });
        }
    }

    fn swipe_sample(&self) -> Option<(NodeId, f32)> {
        self.swipe
            .filter(|swipe| swipe.claimed)
            .map(|swipe| (swipe.owner(), swipe.offset()))
            .or_else(|| {
                self.release
                    .map(|release| (release.owner(), release.offset()))
            })
    }

    fn swipe_paint(&self, tree: &UiTree, root: NodeId) -> Option<(NodeId, SwipeDirection, f32)> {
        if !self.swipe_motion || tree.reduced_motion() {
            return None;
        }
        self.swipe_sample()
            .map(|(node, offset)| (node, self.swipe_direction(tree, root), offset))
            .or_else(|| {
                self.recovery
                    .filter(|swipe| swipe.owner.is_live_in(tree))
                    .map(|swipe| (swipe.owner.node(), swipe.direction, swipe.spring.position()))
            })
    }

    fn sync_swipe_translation(&mut self, tree: &mut UiTree, root: NodeId) {
        let swipe = self.swipe_paint(tree, root).filter(|&(_, direction, _)| {
            self.stack.is_none() || swipe_axis(direction) != MotionProperty::TranslateY
        });
        if self.swipe_translation.as_ref().is_some_and(|translation| {
            swipe.is_none_or(|(node, direction, _)| {
                node != translation.node() || direction != translation.direction
            }) || !tree.motion_sample_lease_live(translation.channel.lease)
        }) {
            self.clear_swipe_translation(tree);
        }
        let Some((node, direction, offset)) = swipe else {
            return;
        };
        if self.swipe_translation.is_none() {
            self.swipe_translation = SampleChannel::acquire(tree, node, swipe_axis(direction))
                .map(|channel| SwipeTranslation { channel, direction });
        }
        if let Some(translation) = &self.swipe_translation {
            translation.channel.translate(tree, offset);
        }
    }

    fn sync_stack_geometry(&mut self, tree: &mut UiTree, root: NodeId, trigger: Option<NodeId>) {
        let Some(stack) = &mut self.stack else { return };
        stack.cards.retain(|card| {
            let assigned = self.slots.iter().any(|slot| slot.node == card.owner.node())
                || self.retained.iter().any(|slot| slot.owner == card.owner);
            if !assigned || !card.owner.is_live_in(tree) {
                card.restore(tree);
                false
            } else {
                true
            }
        });
        let measured = |node| {
            tree.bounds(node)
                .filter(|bounds| bounds.height > 0.0 && bounds.width > 0.0)
        };
        for card in &mut stack.cards {
            if measured(card.owner.node()).is_none() {
                card.measured = false;
                card.advance(0.0, true);
            }
        }
        let trigger_bounds = trigger.and_then(measured);
        let mut cards = self.slots.iter().filter_map(|slot| measured(slot.node));
        let Some(first) = cards.next() else {
            stack.retarget = false;
            stack.front = None;
            return;
        };
        let reserved = self
            .retained
            .iter()
            .any(|slot| slot.deferred.is_some() && slot.bounds.is_some());
        if !reserved || stack.front.is_none() {
            stack.front = Some(first);
        }
        if !reserved {
            if let Some(second) = cards.next() {
                stack.grows_up = second.y < first.y;
                stack.gap = if stack.grows_up {
                    first.y - (second.y + second.height)
                } else {
                    second.y - (first.y + first.height)
                }
                .max(0.0);
            }
            if let Some(trigger) = trigger_bounds {
                stack.trigger_above = trigger.y < first.y;
                let edge = self.slots.iter().filter_map(|slot| measured(slot.node));
                stack.trigger_gap = if stack.trigger_above {
                    edge.map(|bounds| bounds.y).fold(first.y, f32::min)
                        - (trigger.y + trigger.height)
                } else {
                    trigger.y
                        - edge
                            .map(|bounds| bounds.y + bounds.height)
                            .fold(first.y + first.height, f32::max)
                }
                .max(0.0);
            }
        }
        let front = stack.front.unwrap_or(first);
        let sign = if stack.grows_up { -1.0 } else { 1.0 };
        let mut edge = if stack.grows_up {
            front.y + front.height
        } else {
            front.y
        };
        let mut held = self
            .retained
            .iter()
            .filter(|slot| slot.deferred.is_some())
            .peekable();
        let snap = tree.reduced_motion() || std::mem::take(&mut stack.snap);
        for slot in &self.slots {
            let Some(bounds) = tree
                .bounds(slot.node)
                .filter(|bounds| bounds.height > 0.0 && bounds.width > 0.0)
            else {
                continue;
            };
            let Some(owner) = tree.occupant_id(slot.node) else {
                continue;
            };
            let depth = slot.stack_depth;
            while let Some(held) =
                held.next_if(|held| held.stack_depth.is_some_and(|held| held < depth))
            {
                if let Some(bounds) = held.bounds {
                    edge += sign * (bounds.height + stack.gap);
                }
            }
            let expanded_y = if reserved {
                edge + sign * bounds.height * 0.5
            } else {
                bounds.y + bounds.height * 0.5
            };
            edge += sign * (bounds.height + stack.gap);
            let target = if self.fan_out || depth == 0 {
                [expanded_y, 1.0, 1.0, 1.0]
            } else {
                let scale = 0.95_f32.powi(depth.min(12) as i32);
                let height = front.height * scale;
                let peek = scaled_pixels(self.peek_size, depth);
                let center = if stack.grows_up {
                    front.y - peek + height * 0.5
                } else {
                    front.y + front.height + peek - height * 0.5
                };
                [
                    center,
                    scale,
                    height / bounds.height,
                    0.94_f32.powi(depth.min(12) as i32),
                ]
            };
            let index = stack
                .cards
                .iter()
                .position(|card| card.owner == owner)
                .unwrap_or_else(|| {
                    let reused = stack.seen.contains(&slot.node);
                    if !reused {
                        stack.seen.push(slot.node);
                    }
                    let reduced = tree.reduced_motion();
                    stack
                        .cards
                        .push(CardPaint::new(tree, owner, target, reused && !reduced));
                    stack.cards.len() - 1
                });
            let card = &mut stack.cards[index];
            card.retarget(tree, target, depth, snap);
            if tree.reduced_motion() {
                card.entering = STACK_FADE_SECONDS;
            }
        }
        stack.retarget = false;
        if stack.trigger_y.is_some_and(|channel| {
            trigger != Some(channel.lease.occupant().node())
                || !tree.motion_sample_lease_live(channel.lease)
        }) && let Some(channel) = stack.trigger_y.take()
        {
            channel.release(tree);
        }
        if stack.trigger_y.is_none()
            && let Some(trigger) = trigger
        {
            stack.trigger_y = SampleChannel::acquire(tree, trigger, MotionProperty::TranslateY);
        }
        self.paint_stack(tree, root);
    }

    fn paint_stack(&self, tree: &mut UiTree, root: NodeId) {
        let Some(stack) = &self.stack else { return };
        let swipe = self.swipe_paint(tree, root);
        let mut rim: Option<f32> = None;
        for card in &stack.cards {
            let node = card.owner.node();
            let retained = self.retained.iter().find(|slot| slot.owner == card.owner);
            if !card.measured
                || !card.owner.is_live_in(tree)
                || retained.is_some_and(|slot| slot.exit.is_none())
            {
                continue;
            }
            let sample = retained
                .and_then(|slot| slot.flight)
                .map(|flight| (node, flight.direction, flight.spring.position()))
                .or(swipe);
            let swipe_y = sample
                .filter(|&(owner, direction, _)| {
                    owner == node && swipe_axis(direction) == MotionProperty::TranslateY
                })
                .map_or(0.0, |(_, _, offset)| offset);
            let fade = retained
                .and_then(|slot| slot.fade)
                .map_or(1.0, |time| 1.0 - time / STACK_FADE_SECONDS);
            card.paint(tree, swipe_y, fade);
            if let Some(bounds) = tree.bounds(node) {
                let half_height = bounds.height * card.pose[2].value() * 0.5;
                let center = card.pose[0].value();
                rim = Some(if stack.trigger_above {
                    let top = center - half_height;
                    rim.map_or(top, |old| old.min(top))
                } else {
                    let bottom = center + half_height;
                    rim.map_or(bottom, |old| old.max(bottom))
                });
            }
        }
        if let Some((channel, rim)) = stack.trigger_y.zip(rim)
            && let Some(bounds) = tree.bounds(channel.lease.occupant().node())
        {
            let y = if stack.trigger_above {
                rim - stack.trigger_gap - bounds.height
            } else {
                rim + stack.trigger_gap
            };
            channel.translate(tree, y - bounds.y);
        }
    }

    fn sync_timers(&mut self, now: Duration) {
        self.sync_timers_with_promotions(now, now, &[]);
    }

    fn sync_timers_with_promotions(
        &mut self,
        now: Duration,
        sampled: Duration,
        presented: &[ToastId],
    ) {
        self.timer_time = now;
        let expanded = self.fan_out;
        let running = !self.paused && !self.suspended;
        for (index, entry) in self.queue.iter_mut().enumerate() {
            let active = running && entry.node.is_some() && (expanded || index == 0);
            match (active, entry.deadline) {
                (true, Some(ToastDeadline::Remaining(remaining))) => {
                    let start = if presented.contains(&entry.id) {
                        now
                    } else {
                        sampled
                    };
                    entry.deadline = Some(ToastDeadline::Running(start.saturating_add(remaining)));
                }
                (false, Some(ToastDeadline::Running(deadline))) if deadline > now => {
                    entry.deadline = Some(ToastDeadline::Remaining(deadline - now));
                }
                _ => {}
            }
        }
    }

    fn sync_tab_order(&mut self, tree: &mut UiTree, root: NodeId, nodes: &[NodeId]) {
        let mut order = SmallVec::<[NodeId; 8]>::new();
        {
            let logical = self.interactive_slots().map(|slot| slot.node);
            let authored = nodes
                .iter()
                .copied()
                .filter(|node| logical.clone().any(|card| card == *node));
            if !logical.clone().eq(authored) {
                let mut cards = logical.clone();
                let mut pending = SmallVec::<[NodeId; 8]>::new();
                pending.push(root);
                while let Some(mut node) = pending.pop() {
                    if nodes.contains(&node) {
                        if !logical.clone().any(|card| card == node) {
                            continue;
                        }
                        node = cards
                            .next()
                            .expect("one traversal position per interactive card");
                    }
                    if node != root && tree.layers().is_layer_root(node) {
                        continue;
                    }
                    if tree.focus_mode(node) == FocusMode::All
                        && tree
                            .style(node)
                            .is_some_and(|style| style.tab_index.unwrap_or_default() >= 0)
                    {
                        order.push(node);
                    }
                    pending.extend(tree.children(node).iter().rev().copied());
                }
            }
        }
        if self.tab_order != order {
            tree.set_focus_scope(
                root,
                (!order.is_empty())
                    .then(|| FocusScope::default().with(|scope| scope.tab_order = order.to_vec())),
            );
            self.tab_order = order;
        }
    }

    pub(crate) fn project(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        let viewport = |expanded| Projection {
            pseudo: if expanded { P::OPEN } else { P::empty() },
            state: Some(if expanded { "expanded" } else { "collapsed" }),
            ..Default::default()
        };
        let mut root = viewport(self.expanded);
        root.semantics.live = Some(LiveRegion::Polite);
        projector.project(tree, control.spec, control.root, None, root);
        if let Some(trigger) = control.part(TRIGGER) {
            tree.set_control_hidden(trigger, self.queue.is_empty());
            activation(tree, trigger, FocusMode::All, ControlKeys::empty());
            let mut next = viewport(self.pinned_expanded);
            next.semantics.actions = activatable(control.writable() && !self.queue.is_empty());
            next.semantics
                .controls
                .extend(self.slots.iter().map(|slot| slot.node));
            projector.project(tree, control.spec, trigger, Some(TRIGGER), next);
        }
        for binding in &control.parts {
            let node = binding.node;
            if self
                .retained
                .iter()
                .any(|slot| within(tree, node, slot.owner.node()))
            {
                continue;
            }
            let part = binding.owner.part;
            let entry = self.entry_at(tree, node);
            let card = entry.map(|(index, entry)| self.presentation(index, entry, self.timer_time));
            let mut next = Projection::default();
            match part {
                ITEM => {
                    let Some(card) = card.filter(|card| card.node == Some(node)) else {
                        next.semantics.live_off = true;
                        if let Some(owner) = tree.occupant_id(node) {
                            tree.set_panel_presence(
                                owner,
                                PanelPresence::Park {
                                    reserve_layout: false,
                                },
                            );
                        }
                        tree.set_touch_drag(node, false);
                        projector.project(tree, control.spec, node, Some(part), next);
                        continue;
                    };
                    next.active = matches!(card.timer, ToastTimer::Running(_));
                    if card.toast.urgent || entry.is_some_and(|(_, entry)| entry.settled) {
                        next.semantics.live_off = true;
                    }
                    if let Some(owner) = tree.occupant_id(node) {
                        tree.set_panel_presence(owner, PanelPresence::InFlowReveal);
                    }
                    let fallback_focus = card.interactive
                        && tree
                            .style(node)
                            .is_some_and(|style| style.focus_mode == FocusMode::None);
                    tree.set_control_focus_mode(
                        node,
                        fallback_focus.then_some(FocusMode::Accessibility),
                    );
                    tree.set_touch_drag(node, card.interactive);
                    next.semantics.inert = !card.interactive;
                    next.state = Some(if card.interactive { "visible" } else { "peek" });
                    if self.expanded {
                        next.attr("data-expanded", "true");
                    }
                    next.attr("data-toast-id", card.id.to_string());
                    if let Some(depth) = card.depth {
                        next.attr("data-depth", depth.to_string());
                    }
                    if let Some(slot) = self.slots.iter().find(|slot| slot.node == node) {
                        next.attr("data-stack-depth", slot.stack_depth.to_string());
                    }
                    next.attr("data-peek-offset", card.peek_offset.to_string());
                    next.attr(
                        "data-timer",
                        match card.timer {
                            ToastTimer::Running(_) => "running",
                            ToastTimer::Paused(_) => "paused",
                            ToastTimer::Suspended(_) => "suspended",
                            ToastTimer::Persistent => "persistent",
                        },
                    );
                    if let Some(tone) = entry.and_then(|(_, entry)| entry.tone.as_ref()) {
                        next.attr("data-tone", tone.as_str());
                    }
                    if card.toast.urgent {
                        next.attr("data-urgent", "true");
                    }
                    if card.toast.action.is_some() {
                        next.attr("data-actionable", "true");
                    }
                    if let Some((_, offset)) =
                        self.swipe_sample().filter(|(owner, _)| *owner == node)
                    {
                        next.attr("data-swiping", "true");
                        next.attr("data-swipe-offset", offset.to_string());
                    }
                    next.semantics.label = Some(card.toast.message.clone());
                }
                MESSAGE => {
                    // The owning ITEM status node already announces the toast message once.
                    next.semantics.live_off = true;
                    if let Some(tone) = entry.and_then(|(_, entry)| entry.tone.as_ref()) {
                        next.attr("data-tone", tone.as_str());
                    }
                    if let Some(card) = card {
                        if card.toast.urgent {
                            next.attr("data-urgent", "true");
                        }
                        if !matches!(tree.text_content(node), Some(TextContent::Plain(text)) if text == card.toast.message)
                        {
                            let _ = tree
                                .node_mut(node)
                                .and_then(|mut node| node.set_text(card.toast.message.clone()));
                        }
                    }
                }
                TOAST_ACTION | TOAST_DISMISS => {
                    next.semantics.live_off = true;
                    let active = card
                        .is_some_and(|card| part == TOAST_DISMISS || card.toast.action.is_some());
                    tree.set_control_hidden(node, !active);
                    if active {
                        activation(tree, node, FocusMode::All, ControlKeys::empty());
                        next.semantics.actions =
                            activatable(card.is_some_and(|card| card.interactive));
                    }
                }
                _ => continue,
            }
            projector.project(tree, control.spec, node, Some(part), next);
        }
    }
}

impl BaseRuntime {
    pub(super) fn toast_deck(&self, viewport: ControlId) -> Option<&Deck> {
        let Behavior::Feedback(feedback) = &self.controls.get(viewport)?.behavior else {
            return None;
        };
        let Feedback::Toast(deck) = feedback.as_ref() else {
            return None;
        };
        Some(deck)
    }

    fn toast_deck_mut(&mut self, viewport: ControlId) -> Option<&mut Deck> {
        let Behavior::Feedback(feedback) = &mut self.controls.get_mut(viewport)?.behavior else {
            return None;
        };
        let Feedback::Toast(deck) = feedback.as_mut() else {
            return None;
        };
        Some(deck)
    }

    /// Enqueues a notification in arrival order. Returns `None` when the queue or mount timer budget is full.
    pub fn push_toast(
        &mut self,
        tree: &mut UiTree,
        viewport: ControlId,
        toast: Toast,
    ) -> Option<ToastId> {
        self.enqueue_toast(tree, viewport, toast, None)
    }

    /// Enqueues a notification with a per-item `data-tone` value for the skin.
    pub fn push_toast_with_tone(
        &mut self,
        tree: &mut UiTree,
        viewport: ControlId,
        toast: Toast,
        tone: impl Into<SmolStr>,
    ) -> Option<ToastId> {
        self.enqueue_toast(tree, viewport, toast, Some(tone.into()))
    }

    fn enqueue_toast(
        &mut self,
        tree: &mut UiTree,
        viewport: ControlId,
        toast: Toast,
        tone: Option<SmolStr>,
    ) -> Option<ToastId> {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return None;
        }
        let root = self.controls.get(viewport)?.root;
        self.sync_due_toasts(tree, viewport);
        let deck = self.toast_deck(viewport)?;
        if deck.queue.len() >= deck.capacity {
            return None;
        }
        let id = ToastId(TransactionId::allocate().0);
        let remaining = toast.countdown();
        let timer = if remaining.is_some() {
            tree.reserve_mount_timer(root).ok()?
        } else {
            None
        };
        let announcement = (toast.urgent && !toast.message.trim().is_empty())
            .then(|| {
                let node = tree.spawn(NodeKind::Box, NodeStyle::default());
                if let Ok(mut item) = tree.node_mut(node) {
                    let _ = item.edit_style(|style| style.position = Position::Absolute);
                    let _ = item.apply_property("width", &UiValue::F64(0.0));
                    let _ = item.apply_property("height", &UiValue::F64(0.0));
                    let _ = item.apply_property("pointer-filter", &UiValue::from("ignore-tree"));
                    let mut semantics = SemanticsNode::default();
                    semantics.role = Role::Alert;
                    semantics.label = Some(toast.message.clone());
                    semantics.live = Some(LiveRegion::Assertive);
                    let _ = item.set_semantics(Some(semantics));
                }
                if tree.append_child(root, node).is_ok() {
                    Some(node)
                } else {
                    let _ = tree.remove_subtree(node);
                    None
                }
            })
            .flatten();
        self.toast_deck_mut(viewport)?.queue.push_back(Entry {
            id,
            toast,
            tone,
            deadline: remaining.map(ToastDeadline::Remaining),
            timer,
            node: None,
            announcement,
            settled: false,
        });
        self.project(tree, viewport);
        Some(id)
    }

    /// Replaces a queued notification's payload in place, starting a fresh timeout if supplied.
    /// The first settlement wins. Returns false for a missing or settled ID, or when the mount's
    /// timer budget cannot admit the new timeout. A queued or covered card announces the result
    /// without waiting for its turn in the deck.
    pub fn settle_toast(
        &mut self,
        tree: &mut UiTree,
        viewport: ControlId,
        id: ToastId,
        outcome: ToastOutcome,
        toast: Toast,
    ) -> bool {
        if self.owner.is_none_or(|owner| owner.0 != tree.id())
            || !self.toast_deck(viewport).is_some_and(|deck| {
                deck.queue
                    .iter()
                    .any(|entry| entry.id == id && !entry.settled)
            })
        {
            return false;
        }
        self.sync_due_toasts(tree, viewport);
        let root = self.controls[viewport].root;
        let Some(entry) = self
            .toast_deck_mut(viewport)
            .and_then(|deck| deck.queue.iter_mut().find(|entry| entry.id == id))
        else {
            return false;
        };
        let countdown = toast.countdown();
        if countdown.is_none() {
            entry.timer = None;
        } else if entry.timer.is_none() {
            let Ok(timer) = tree.reserve_mount_timer(root) else {
                return false;
            };
            entry.timer = timer;
        }
        let (tone, priority) = match outcome {
            ToastOutcome::Success => ("success", LiveRegion::Polite),
            ToastOutcome::Error => ("danger", LiveRegion::Assertive),
        };
        if let Some(node) = entry.announcement.take() {
            let _ = tree.remove_subtree(node);
        }
        tree.announce(tree.interaction_root(root), &toast.message, priority);
        entry.toast = toast;
        entry.tone = Some(SmolStr::new_static(tone));
        entry.deadline = countdown.map(ToastDeadline::Remaining);
        entry.settled = true;
        self.project(tree, viewport);
        true
    }

    /// Removes a toast from the queue, retaining its painted slot until any exit completes.
    pub fn dismiss_toast(
        &mut self,
        tree: &mut UiTree,
        viewport: ControlId,
        toast: ToastId,
    ) -> bool {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return false;
        }
        if self
            .toast_deck_mut(viewport)
            .is_some_and(|deck| deck.remove(tree, toast))
        {
            self.project(tree, viewport);
            true
        } else {
            false
        }
    }

    /// Returns all queued entries in order, including those that have no current skin slot.
    pub fn toast_presentations(
        &self,
        viewport: ControlId,
    ) -> impl Iterator<Item = ToastPresentation<'_>> + '_ {
        self.toast_deck(viewport).into_iter().flat_map(|deck| {
            deck.queue.iter().enumerate().map(|(index, entry)| {
                deck.presentation(index, entry, self.timed.sampled_time().max(deck.timer_time))
            })
        })
    }

    /// Suspends automatic expiry until the caller resumes the viewport.
    /// Supply the transition time with [`Self::sample_timer_time`] between clocked frames.
    pub fn set_toast_suspended(
        &mut self,
        tree: &mut UiTree,
        viewport: ControlId,
        suspended: bool,
    ) -> bool {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return false;
        }
        self.sync_due_toasts(tree, viewport);
        let Some(deck) = self.toast_deck_mut(viewport) else {
            return false;
        };
        if deck.manually_suspended == suspended {
            return false;
        }
        deck.manually_suspended = suspended;
        self.project(tree, viewport);
        true
    }

    pub(super) fn sync_feedback(&mut self, tree: &mut UiTree, id: ControlId) {
        let now = self.timed.now(tree);
        let root = self.controls[id].root;
        let mut presented = SmallVec::<[_; 3]>::new();
        if let Some(deck) = self.toast_deck_mut(id) {
            deck.observe_timer_state(tree, root, now);
            presented.extend(deck.slots.iter().map(|slot| slot.toast));
        }
        while let Some(deadline) = self
            .toast_deck(id)
            .and_then(Deck::next_deadline)
            .filter(|&deadline| deadline <= now)
        {
            if let Some(deck) = self.toast_deck_mut(id) {
                deck.queue
                    .retain(|entry| entry.deadline != Some(ToastDeadline::Running(deadline)));
            }
            self.sync_feedback_at(tree, id, deadline, now, &presented);
        }
        self.sync_feedback_at(tree, id, now, now, &presented);
    }

    fn sync_due_toasts(&mut self, tree: &mut UiTree, id: ControlId) {
        if self
            .toast_deck(id)
            .and_then(Deck::next_deadline)
            .is_some_and(|deadline| deadline <= self.timed.now(tree))
        {
            self.project(tree, id);
        }
    }

    fn sync_feedback_at(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        now: Duration,
        sampled: Duration,
        presented: &[ToastId],
    ) {
        let control = &mut self.controls[id];
        let root = control.root;
        let Behavior::Feedback(feedback) = &mut control.behavior else {
            return;
        };
        let Feedback::Toast(deck) = feedback.as_mut() else {
            return;
        };
        if std::mem::take(&mut deck.swipe_config_changed) {
            cancel_swipe(tree, &mut deck.swipe);
            deck.held_swipe = None;
            deck.recovery = None;
            deck.clear_swipe_translation(tree);
        }
        tree.set_outside_dismiss_exempt(root, true);
        let mut nodes: SmallVec<[_; 3]> = control
            .parts
            .iter()
            .filter(|binding| binding.owner.part == ITEM && tree.kind(binding.node).is_some())
            .map(|binding| binding.node)
            .collect();
        nodes.sort_by_cached_key(|&node| authored_order(tree, root, node));
        let pinned = control.value_state.accepted == UiValue::Bool(true);
        let reset_reflow = pinned != deck.pinned_expanded;
        deck.pinned_expanded = pinned;
        deck.sync_expansion(tree, root);
        let displaced: SmallVec<[_; 2]> = tree
            .focused_seats()
            .filter_map(|(seat, focused)| {
                let slot = deck
                    .slots
                    .iter()
                    .find(|slot| within(tree, focused, slot.node))?;
                Some((seat, focused, *slot))
            })
            .collect();
        deck.sync_slots(tree, root, &nodes, reset_reflow, sampled);
        let tones_changed = deck.sync_slot_tones(&nodes);
        deck.sync_grid_rows(tree, &nodes);
        // Authored grid rows supply the measured expanded positions. Flow-based
        // viewports keep their existing explicit expansion behavior.
        if deck.grid_rows.is_empty() {
            if let Some(stack) = deck.stack.take() {
                stack.restore(tree);
            }
            self.index.toast_grids.remove(&id);
        } else {
            if deck.stack.is_none() && nodes.iter().all(|&node| !tree.can_retain_exit(node)) {
                deck.stack = Some(Box::default());
            }
            self.index.toast_grids.insert(id);
        }
        deck.sync_swipe_translation(tree, root);
        deck.paint_stack(tree, root);
        deck.sync_tab_order(tree, root, &nodes);
        let displaced: SmallVec<[_; 2]> = displaced
            .into_iter()
            .filter(|(_, _, old)| {
                !deck
                    .interactive_slots()
                    .any(|slot| slot.node == old.node && slot.toast == old.toast)
            })
            .collect();
        let returning_focus = !displaced.is_empty();
        if returning_focus && let Some(projector) = &self.projector {
            control.behavior.project(projector, tree, control);
            let Behavior::Feedback(feedback) = &control.behavior else {
                return;
            };
            let Feedback::Toast(deck) = feedback.as_ref() else {
                return;
            };
            let surface = tree.interaction_root(root);
            for (seat, old_focus, old) in displaced {
                let cards = deck
                    .interactive_slots()
                    .filter(|slot| slot.index >= old.index)
                    .chain(
                        deck.interactive_slots()
                            .rev()
                            .filter(|slot| slot.index < old.index),
                    );
                let mut restored = false;
                for card in cards {
                    let parts = |part| {
                        control.parts.iter().filter_map(move |binding| {
                            (binding.owner.part == part).then_some(binding.node)
                        })
                    };
                    if parts(TOAST_DISMISS)
                        .chain(parts(TOAST_ACTION))
                        .chain(std::iter::once(card.node))
                        .any(|node| {
                            within(tree, node, card.node)
                                && tree.set_focus_for_seat(surface, seat, node)
                        })
                    {
                        restored = true;
                        break;
                    }
                }
                if !restored {
                    let previous = deck
                        .prior_focus
                        .iter()
                        .find(|&&(owner, node, identity)| {
                            owner == seat
                                && tree.kind(node).is_some()
                                && tree.semantics_id(node) == identity
                        })
                        .map(|&(_, node, _)| node);
                    if !previous.is_some_and(|node| tree.set_focus_for_seat(surface, seat, node))
                        && !control
                            .part(TRIGGER)
                            .is_some_and(|node| tree.set_focus_for_seat(surface, seat, node))
                        && tree.focused_for_seat(seat) == Some(old_focus)
                    {
                        tree.clear_focus_for_seat(seat);
                    }
                }
            }
        }
        let Behavior::Feedback(feedback) = &mut control.behavior else {
            return;
        };
        let Feedback::Toast(deck) = feedback.as_mut() else {
            return;
        };
        if returning_focus && let Some(stack) = &mut deck.stack {
            stack.snap = true;
        }
        deck.paused = deck.should_pause(tree, root);
        deck.suspended = deck.should_suspend(tree, root);
        deck.timer_projection_dirty = false;
        deck.sync_timers_with_promotions(now, sampled, presented);
        if deck.hover.is_hovered()
            || deck.swipe.is_some()
            || deck.stack.is_some() && !deck.slots.is_empty()
            || (deck.paused || deck.suspended) && deck.countdowns().next().is_some()
        {
            self.active.paused_toasts.insert(id);
        } else {
            self.active.paused_toasts.remove(&id);
        }
        self.timed
            .schedule_toast_deck(tree, id, root, deck.next_deadline(), deck.needs_frame());
        if tones_changed {
            self.queue_value_output(id);
        }
    }

    pub(super) fn rebase_toast_control(
        &mut self,
        tree: &UiTree,
        id: ControlId,
        old: Duration,
        now: Duration,
    ) {
        if !self.timed.contains(&id) {
            return;
        }
        let root = self.controls[id].root;
        let Some(deck) = self.toast_deck_mut(id) else {
            return;
        };
        deck.rebase_deadlines(old, now);
        let deadline = deck.next_deadline();
        let exiting = deck.needs_frame();
        self.timed
            .schedule_toast_deck(tree, id, root, deadline, exiting);
    }

    pub(super) fn pause_elapsed_toasts(&mut self, tree: &mut UiTree) {
        // An elapsed-only frame can observe direct focus changes without an input sample.
        let mut paused: SmallVec<[_; 4]> = self
            .timed
            .toast_decks()
            .filter(|&id| {
                self.toast_deck(id).is_some_and(|deck| {
                    let root = self.controls[id].root;
                    deck.next_deadline().is_some()
                        && (deck.should_pause(tree, root) || deck.should_suspend(tree, root))
                })
            })
            .collect();
        paused.sort_unstable();
        for id in paused {
            self.project(tree, id);
        }
    }

    fn toast_lifecycle_decks(&self) -> impl Iterator<Item = ControlId> + '_ {
        self.timed.toast_decks().chain(
            self.active
                .paused_toasts
                .iter()
                .copied()
                .filter(|id| !self.timed.contains(id)),
        )
    }

    pub(super) fn sample_toast_timer_transitions(&mut self, tree: &UiTree, now: Duration) {
        let decks: SmallVec<[_; 4]> = self.toast_lifecycle_decks().collect();
        for id in decks {
            let root = self.controls[id].root;
            let Some(deck) = self.toast_deck_mut(id) else {
                continue;
            };
            if deck.observe_timer_state(tree, root, now) {
                deck.timer_projection_dirty = true;
                let deadline = deck.next_deadline();
                let exiting = deck.needs_frame();
                self.active.paused_toasts.insert(id);
                self.timed
                    .schedule_toast_deck(tree, id, root, deadline, exiting);
            }
        }
    }

    pub(super) fn sync_paused_toasts(&mut self, tree: &mut UiTree) {
        let mut changed: SmallVec<[_; 4]> = self
            .toast_lifecycle_decks()
            .filter(|&id| {
                self.toast_deck(id)
                    .is_some_and(|deck| deck.needs_geometry_sync(tree, self.controls[id].root))
            })
            .collect();
        changed.sort_unstable();
        for id in changed {
            self.project(tree, id);
        }
    }

    pub(super) fn sync_toast_grid_layout(&mut self, tree: &mut UiTree) {
        // A style projection can restore an authored grid line after the deck has reflowed.
        let changed: SmallVec<[_; 4]> = self
            .index
            .toast_grids
            .iter()
            .copied()
            .filter(|&id| {
                self.toast_deck(id).is_some_and(|deck| {
                    deck.grid_rows.iter().any(|row| {
                        !row.owner.is_live_in(tree)
                            || SlotRow::read(tree, row.owner.node()) != Some(row.applied)
                    })
                })
            })
            .collect();
        for id in changed {
            self.project(tree, id);
        }
        for &id in &self.index.toast_grids {
            let control = &mut self.controls[id];
            let trigger = control.part(TRIGGER);
            let Behavior::Feedback(feedback) = &mut control.behavior else {
                continue;
            };
            let Feedback::Toast(deck) = feedback.as_mut() else {
                continue;
            };
            if deck.stack.is_some() {
                deck.sync_stack_geometry(tree, control.root, trigger);
                self.timed.schedule_toast_deck(
                    tree,
                    id,
                    control.root,
                    deck.next_deadline(),
                    deck.needs_frame(),
                );
            }
        }
    }

    pub(super) fn retire_feedback(&mut self, tree: &mut UiTree, id: ControlId) {
        self.active.paused_toasts.remove(&id);
        self.index.toast_grids.remove(&id);
        let root = self.controls[id].root;
        tree.set_outside_dismiss_exempt(root, false);
        if let Some(deck) = self.toast_deck_mut(id) {
            cancel_swipe(tree, &mut deck.swipe);
            deck.clear_swipe_translation(tree);
            if let Some(stack) = &deck.stack {
                stack.restore(tree);
            }
            for mut row in deck.grid_rows.drain(..) {
                row.restore(tree);
            }
            if !deck.tab_order.is_empty() {
                tree.set_focus_scope(root, None);
            }
            for node in deck.queue.iter().filter_map(|entry| entry.announcement) {
                let _ = tree.remove_subtree(node);
            }
            for slot in &deck.slots {
                tree.set_touch_drag(slot.node, false);
            }
            for slot in &deck.retained {
                slot.restore(tree);
            }
        }
        self.timed.remove(&id);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn activate_feedback(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        id: ControlId,
        target: NodeId,
        seat: SeatId,
        source: ChangeSource,
    ) -> Option<EditKey> {
        let deck = self.toast_deck(id)?;
        let part = self.part_owner(target)?.part;
        if !ControlAdmission::Routed(surface, seat).allows(tree, target, Interaction::Activate) {
            return None;
        }
        if part == TRIGGER {
            let control = &self.controls[id];
            if deck.queue.is_empty() || !control.can_write(store) {
                return None;
            }
            let value = UiValue::Bool(!deck.pinned_expanded);
            let reason = fret_core::ChangeReason::TriggerToggle;
            return self.commit_atomic_edit_with(
                tree,
                store,
                id,
                crate::EditOrigin {
                    target,
                    surface,
                    seat,
                    source,
                },
                EditProposal::absolute(value, EditPhase::Commit, reason),
                |_, _, _, _| {},
            );
        }
        let card = deck.card(tree, target).filter(|card| card.interactive)?;
        let toast = card.id;
        let tx = TransactionId::allocate();
        let key = EditKey::new(id, self.controls[id].generation, seat, tx.0);
        if part == TOAST_ACTION {
            tree.emit_action(UiAction::Trigger {
                source: target,
                action: card.toast.action?,
                payload: Some(UiValue::from(toast.to_string().as_str())),
                source_kind: source,
                seat,
                surface: tree.surface_origin(surface),
                tx,
                point: None,
                command_context: None,
            });
        } else if part == TOAST_DISMISS {
            if !self.dismiss_toast(tree, id, toast) {
                return None;
            }
        } else {
            return None;
        }
        Some(key)
    }

    pub(super) fn cleanup_toast_hover(&mut self, input: &mut RoutedInput<'_>) {
        if !input.physical_pointer {
            return;
        }
        let tracked: SmallVec<[_; 4]> = self
            .active
            .paused_toasts
            .iter()
            .copied()
            .filter(|&id| {
                self.toast_deck(id).is_some_and(|deck| {
                    deck.hover
                        .iter()
                        .any(|entry| entry.surface.node() == input.surface)
                })
            })
            .collect();
        for id in tracked {
            let root = self.controls[id].root;
            if self
                .toast_deck_mut(id)
                .is_some_and(|deck| deck.update_hover(input, root))
            {
                self.project(input.tree, id);
            }
        }
    }

    pub(super) fn route_feedback(
        &mut self,
        input: &mut RoutedInput<'_>,
        escape_handled: bool,
    ) -> bool {
        super::carousel::Carousel::cancel_swipes_for_seat(self, input);
        let mut consumed = false;
        let now = self.timed.now(input.tree);
        let escape = !escape_handled
            && !input.cleanup_only
            && !input.composing
            && !input.confirmed_field_edit
            && matches!(input.event, InputEvent::KeyDown { stroke, repeat: false }
                if stroke.key == KeyCode::Escape && !stroke.modifiers.shortcut());
        let focused_toast = if escape
            && let Some(target) = input.before.filter(|&node| input.target == Some(node))
        {
            std::iter::successors(Some(target), |&node| input.tree.parent(node)).find_map(|node| {
                let owner = self.part_owner(node).filter(|owner| owner.part == ITEM)?;
                let card = self.toast_deck(owner.control)?.card(input.tree, node)?;
                card.interactive.then_some((owner.control, target, card.id))
            })
        } else {
            None
        };
        let activation = if !input.cleanup_only {
            input.tree.input_activation().and_then(|target| {
                let owner = self.part_owner(target)?;
                if !matches!(owner.part, TOAST_DISMISS | TOAST_ACTION) {
                    return None;
                }
                let card = self.toast_deck(owner.control)?.card(input.tree, target)?;
                Some((owner.control, target, card.id))
            })
        } else {
            None
        };
        let ids: SmallVec<[_; 4]> = self
            .controls
            .iter()
            .filter_map(|(id, control)| {
                let Behavior::Feedback(feedback) = &control.behavior else {
                    return None;
                };
                matches!(feedback.as_ref(), Feedback::Toast(deck) if !deck.slots.is_empty() || !deck.retained.is_empty())
                    .then_some(id)
                    .filter(|_| input.tree.interaction_root(control.root) == input.surface)
            })
            .collect();
        for id in ids {
            let root = self.controls[id].root;
            if !input.cleanup_only {
                self.sync_due_toasts(input.tree, id);
            }
            let Some(deck) = self.toast_deck_mut(id) else {
                continue;
            };
            let hover_changed = deck.update_hover(input, root);
            let target = input
                .target
                .filter(|&target| within(input.tree, target, root));
            let swipe_target = deck.swipe.map(Swipe::owner).or_else(|| {
                deck.card(input.tree, target?)
                    .filter(|card| card.interactive)?
                    .node
            });
            let mut swipe_changed = false;
            let mut dismissed = None;
            if let Some(node) = swipe_target {
                let direction = deck.swipe_direction(input.tree, root);
                let claimed = deck.swipe.is_some_and(|swipe| swipe.claimed);
                if !claimed
                    && deck.swipe_motion
                    && !input.tree.reduced_motion()
                    && let Some(swipe) = &mut deck.swipe
                    && let Some(recovery) = deck.recovery
                    && recovery.owner.node() == swipe.owner()
                    && recovery.owner.is_live_in(input.tree)
                    && swipe_axis(recovery.direction) == swipe_axis(direction)
                {
                    swipe.regrab_toast(recovery.spring.position());
                }
                let result = route_swipe(
                    input,
                    &mut deck.swipe,
                    node,
                    direction,
                    deck.swipe_threshold,
                    false,
                    now,
                );
                consumed |= result.consumed;
                swipe_changed = result.changed;
                if let Some(release) = result.release {
                    deck.held_swipe = None;
                    let motion = deck.swipe_motion && !input.tree.reduced_motion();
                    if release.dismissed
                        && !release.cancelled
                        && let Some(card) = deck.card(input.tree, node)
                    {
                        dismissed = Some(card.id);
                        deck.recovery = None;
                        deck.release = motion.then_some(release);
                        deck.sync_swipe_translation(input.tree, root);
                        deck.paint_stack(input.tree, root);
                    } else if motion && claimed && release.lease.owner().is_live_in(input.tree) {
                        let recovery = SwipeSettle::from_release(release, 0.0);
                        deck.recovery = (!recovery.spring.settled()).then_some(recovery);
                    }
                } else if swipe_changed {
                    if deck.swipe.is_some_and(|swipe| swipe.claimed) {
                        deck.recovery = None;
                    }
                    deck.track_held_swipe(input.tree, direction, now);
                }
            }
            let focused = input.tree.focused_for_seat(input.seat);
            let focus_changed = input.before != focused;
            if focus_changed
                && focused.is_some_and(|node| within(input.tree, node, root))
                && let Some(previous) = input.before.filter(|&node| !within(input.tree, node, root))
            {
                let seat = input.seat;
                deck.prior_focus.retain(|(owner, _, _)| *owner != seat);
                deck.prior_focus
                    .push((seat, previous, input.tree.semantics_id(previous)));
            }
            let window_changed = matches!(input.event, InputEvent::WindowFocus(_));
            let paused = deck.should_pause(input.tree, root);
            if let Some(toast) = dismissed {
                let _ = deck.remove(input.tree, toast);
                self.project(input.tree, id);
            } else if swipe_changed
                || focus_changed
                || window_changed
                || paused != deck.paused
                || hover_changed
            {
                self.project(input.tree, id);
            }
        }
        if let Some((id, target, toast)) = focused_toast {
            if input.tree.focused_for_seat(input.seat) == Some(target)
                && self
                    .toast_deck(id)
                    .and_then(|deck| deck.card(input.tree, target))
                    .is_some_and(|card| card.interactive && card.id == toast)
            {
                let _ = self.dismiss_toast(input.tree, id, toast);
            }
            return true;
        }
        // Core has already accepted the release. A due timer can recycle its slot before
        // Base handles the activation, including the generic action path after this router.
        if let Some((id, target, toast)) = activation
            && self
                .toast_deck(id)
                .and_then(|deck| deck.card(input.tree, target))
                .is_none_or(|card| card.id != toast)
        {
            return true;
        }
        if !consumed
            && !input.cleanup_only
            && input.physical_pointer
            && !input.composing
            && !input.confirmed_field_edit
            && let InputEvent::PointerUp {
                id: pointer,
                button: PointerButton::Primary,
                ..
            } = *input.event
            && let Some(target) = input.tree.input_activation()
            && let Some(owner) = self
                .part_owner(target)
                .filter(|owner| owner.part == TOAST_DISMISS)
            && ControlAdmission::Routed(input.surface, input.seat).allows(
                input.tree,
                target,
                Interaction::Activate,
            )
            && let Some(deck) = self.toast_deck_mut(owner.control)
            && deck.hover.contains((input.pointer_device, pointer))
            && let Some(card) = deck
                .card(input.tree, target)
                .filter(|card| card.interactive)
        {
            let toast = card.id;
            deck.pointer_dismissed = Some((toast, (input.pointer_device, pointer)));
            if deck.remove(input.tree, toast) {
                self.project(input.tree, owner.control);
                consumed = true;
            } else {
                deck.pointer_dismissed = None;
            }
        }
        consumed
    }

    pub(super) fn advance_feedback(
        &mut self,
        tree: &mut UiTree,
        _store: &mut DataStore,
        id: ControlId,
        elapsed: Duration,
    ) {
        let now = self.timed.now(tree);
        let root = self.controls[id].root;
        let Some(deck) = self.toast_deck_mut(id) else {
            return;
        };
        let seconds = elapsed.as_secs_f32();
        let reduced = tree.reduced_motion();
        if let Some(recovery) = &mut deck.recovery
            && (reduced || !recovery.owner.is_live_in(tree) || recovery.spring.advance(seconds))
        {
            deck.recovery = None;
        }
        for slot in &mut deck.retained {
            if slot.owner.is_live_in(tree) {
                slot.advance(tree, seconds, reduced);
            }
        }
        if let Some(stack) = &mut deck.stack {
            for card in &mut stack.cards {
                if deck.slots.iter().any(|slot| slot.node == card.owner.node()) {
                    card.advance(seconds, reduced);
                }
            }
        }
        if deck.needs_geometry_sync(tree, root)
            || deck.next_deadline().is_some_and(|deadline| deadline <= now)
            || deck.retained.iter().any(|slot| {
                slot.exit.is_some()
                    && !slot.in_motion()
                    && !tree.animation_running(slot.owner.node())
            })
        {
            self.project(tree, id);
        } else {
            deck.sync_swipe_translation(tree, root);
            deck.paint_stack(tree, root);
            let deadline = deck.next_deadline();
            let moving = deck.needs_frame();
            self.timed
                .schedule_toast_deck(tree, id, root, deadline, moving);
        }
    }
}

#[test]
fn toast_slot_tones_follow_authored_cards_through_reuse_and_settlement() {
    let source = r#"@fret(1)
export component Main() wraps headless::ToastViewport {
    col &deck(visible_count: 3) {
        frame @wire(headless::ToastViewport::Trigger) as export part trigger
        frame @wire(headless::ToastViewport::Item) as export part item
        frame @wire(headless::ToastViewport::Item) as export part item
        frame @wire(headless::ToastViewport::Item) as export part item
    }
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut base = BaseRuntime::default();
    let mut mount = base
        .mount(
            &mut tree,
            &mut store,
            fret_data::parse_blueprint(source).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let root = mount
        .live_nodes()
        .find(|&node| base.control(node).is_some())
        .unwrap();
    let id = base.control(root).unwrap();
    let instance = mount.root_instance();
    let nodes: Vec<_> = base.controls[id]
        .parts
        .iter()
        .filter(|part| part.owner.part == ITEM)
        .map(|part| part.node)
        .collect();
    let check = |base: &BaseRuntime, tree: &UiTree, expected: [&str; 3]| {
        let value = base
            .retained_controller_output(instance, root, SLOT_TONES)
            .unwrap();
        assert_eq!(value, UiValue::List(expected.map(UiValue::from).into()));
        for (&node, tone) in nodes.iter().zip(expected) {
            assert_eq!(
                tree.state_attr(node, "data-tone").unwrap_or("neutral"),
                tone
            );
        }
    };
    check(&base, &tree, ["neutral"; 3]);
    let first = base.push_toast(&mut tree, id, Toast::new("First")).unwrap();
    let [second, third, fourth, fifth, custom] = ["info", "warning", "success", "danger", "brand"]
        .map(|tone| {
            base.push_toast_with_tone(&mut tree, id, Toast::new(tone), tone)
                .unwrap()
        });
    check(&base, &tree, ["neutral", "info", "warning"]);
    assert!(base.settle_toast(
        &mut tree,
        id,
        first,
        ToastOutcome::Success,
        Toast::new("Saved")
    ));
    check(&base, &tree, ["success", "info", "warning"]);
    assert!(base.settle_toast(
        &mut tree,
        id,
        second,
        ToastOutcome::Error,
        Toast::new("Failed")
    ));
    check(&base, &tree, ["success", "danger", "warning"]);
    assert!(base.dismiss_toast(&mut tree, id, third));
    check(&base, &tree, ["success", "danger", "success"]);
    assert!(base.dismiss_toast(&mut tree, id, first));
    check(&base, &tree, ["danger", "danger", "success"]);
    assert!(base.dismiss_toast(&mut tree, id, second));
    check(&base, &tree, ["danger", "brand", "success"]);
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    let deck = base.toast_deck_mut(id).unwrap();
    let allocations = allocation_counter::measure(|| {
        for _ in 0..64 {
            assert!(!deck.sync_slot_tones(&nodes));
        }
    });
    assert_eq!(allocations.bytes_total, 0);
    assert!(!deck.slot_tones_pending);
    let trigger = base.controls[id].part(TRIGGER).unwrap();
    for expanded in [true, false] {
        base.handle(
            &mut tree,
            &mut store,
            mount.root(),
            crate::ControlInput::new(
                trigger,
                ChangeSource::Keyboard,
                SeatId::PRIMARY,
                crate::ControlEvent::Activate,
            ),
        )
        .unwrap();
        assert_eq!(base.toast_deck(id).unwrap().pinned_expanded, expanded);
        check(&base, &tree, ["danger", "brand", "success"]);
        assert!(!base.pending_value_outputs[&instance].contains(&id));
    }
    for toast in [fourth, fifth, custom] {
        assert!(base.dismiss_toast(&mut tree, id, toast));
    }
    check(&base, &tree, ["neutral"; 3]);
    let timeout = Duration::from_millis(50);
    base.push_toast_with_tone(
        &mut tree,
        id,
        Toast::new("Brief").with_timeout(timeout),
        "info",
    )
    .unwrap();
    check(&base, &tree, ["info", "neutral", "neutral"]);
    base.advance(&mut tree, &mut store, 1, timeout);
    check(&base, &tree, ["neutral"; 3]);
}

#[test]
fn toast_peek_offsets_stay_finite_for_large_steps() {
    let mut deck = Deck::default();
    deck.configure(TypedProps::new(|name: &str| match name {
        "peek-size" => UiValue::F64(2e38),
        _ => UiValue::Null,
    }));
    let node = UiTree::new().spawn(NodeKind::Box, NodeStyle::default());
    let entry = Entry {
        id: ToastId(1),
        toast: Toast::new("Stored"),
        tone: None,
        deadline: None,
        timer: None,
        node: Some(node),
        announcement: None,
        settled: false,
    };
    for (index, expected) in [(0, 0.0), (1, 2e38), (2, f32::MAX)] {
        assert_eq!(
            deck.presentation(index, &entry, Duration::ZERO).peek_offset,
            expected
        );
    }
}
