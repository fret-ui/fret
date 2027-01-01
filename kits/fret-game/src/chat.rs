//! Chat visibility, reading-position anchor tracking, and the HUD stack entry for interactive chat.

use fret_base::RowKey;
use fret_core::{NodeId, OccupantId, PointerFilter, SeatId, UiTree, UiValue, value::PathId};
use fret_data::DataStore;
use fret_render::Rect;
use smallvec::SmallVec;
use smol_str::{SmolStr, format_smolstr};

use crate::seconds;
use crate::stack::{ActivatableStack, InputRoutePolicy, StackError, set_pointer_filter};

/// Default authored node key for the chat log `scroll_view`.
pub const CHAT_LOG_KEY: &str = "hud-chat-log";
/// Default authored node key for the chat composer `text_input`.
pub const CHAT_INPUT_KEY: &str = "hud-chat-input";
/// Default authored node key for the jump-to-latest unread pill button.
pub const CHAT_JUMP_LATEST_KEY: &str = "hud-chat-jump-latest";

const DEFAULT_BOTTOM_EPSILON: f32 = 2.0;

/// Passive overlay timing after a chat message arrives. By default a message appears
/// immediately, stays visible for two seconds and fades out over half a second.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct ChatTiming {
    /// Seconds of renewed visibility before fading out.
    pub hold_seconds: f32,
    /// Seconds for opacity to rise from zero to full.
    pub fade_in_seconds: f32,
    /// Seconds for opacity to fall from full to zero.
    pub fade_out_seconds: f32,
}

impl Default for ChatTiming {
    fn default() -> Self {
        Self {
            hold_seconds: 2.0,
            fade_in_seconds: 0.0,
            fade_out_seconds: 0.5,
        }
    }
}

impl ChatTiming {
    /// Configures the hold time and both fade durations in seconds.
    pub const fn new(hold_seconds: f32, fade_in_seconds: f32, fade_out_seconds: f32) -> Self {
        Self {
            hold_seconds,
            fade_in_seconds,
            fade_out_seconds,
        }
    }
}

/// Visibility and input routing for one seat's chat overlay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChatProjection {
    opacity: f32,
    open: bool,
    pointer_filter: PointerFilter,
}

impl ChatProjection {
    /// Creates a chat overlay projection.
    pub const fn new(opacity: f32, open: bool, pointer_filter: PointerFilter) -> Self {
        Self {
            opacity,
            open,
            pointer_filter,
        }
    }

    /// Current fade multiplier from zero to one.
    pub const fn opacity(&self) -> f32 {
        self.opacity
    }

    /// Interactive chat stays open beneath another layer, which then owns routing.
    pub const fn open(&self) -> bool {
        self.open
    }

    /// Passes pointer input only while chat owns the active layer.
    pub const fn pointer_filter(&self) -> PointerFilter {
        self.pointer_filter
    }
}

/// Read-only projection of chat auto-follow, scroll-up ID anchor, and unread pill state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatScrollProjection {
    pinned_to_bottom: bool,
    anchor_message_id: Option<RowKey>,
    reveal_message_id: Option<RowKey>,
    unread_count: u32,
    show_unread_pill: bool,
}

impl ChatScrollProjection {
    /// Whether the chat log is currently auto-following new messages at the bottom.
    pub fn pinned_to_bottom(&self) -> bool {
        self.pinned_to_bottom
    }

    /// Stable message identity anchoring the viewport while scrolled up reading history.
    pub fn anchor_message_id(&self) -> Option<&RowKey> {
        self.anchor_message_id.as_ref()
    }

    /// Message identity to feed into `scroll_view`'s `ensure_visible_key`.
    pub fn reveal_message_id(&self) -> Option<&RowKey> {
        self.reveal_message_id.as_ref()
    }

    /// Number of incoming messages accumulated while the user is scrolled up.
    pub fn unread_count(&self) -> u32 {
        self.unread_count
    }

    /// Whether the interactive `"N new messages"` jump-to-latest pill should be visible.
    pub fn show_unread_pill(&self) -> bool {
        self.show_unread_pill
    }

    /// Default English unread pill label (`"1 new message"` / `"N new messages"`), or `None` when hidden.
    pub fn default_unread_label(&self) -> Option<SmolStr> {
        if !self.show_unread_pill || self.unread_count == 0 {
            return None;
        }
        Some(if self.unread_count == 1 {
            SmolStr::new_static("1 new message")
        } else {
            format_smolstr!("{} new messages", self.unread_count)
        })
    }

    /// Formats the unread pill label with a host-supplied formatter when the pill is visible.
    pub fn format_unread_label(&self, format: impl FnOnce(u32) -> SmolStr) -> Option<SmolStr> {
        (self.show_unread_pill && self.unread_count > 0).then(|| format(self.unread_count))
    }

    /// Encodes `anchor_message_id` as a `UiValue` (`UiValue::Null` when auto-following).
    pub fn anchor_value(&self) -> UiValue {
        self.anchor_message_id
            .as_ref()
            .map_or(UiValue::Null, RowKey::to_value)
    }

    /// Encodes `reveal_message_id` as a `UiValue` (`UiValue::Null` when empty).
    pub fn reveal_value(&self) -> UiValue {
        self.reveal_message_id
            .as_ref()
            .map_or(UiValue::Null, RowKey::to_value)
    }

    /// Publishes `pinned_to_bottom`, optional `anchor_message_id`, and `unread_count` into a `DataStore`.
    pub fn publish_to_store(
        &self,
        store: &mut DataStore,
        pinned_path: PathId,
        anchor_path: Option<PathId>,
        unread_count_path: PathId,
    ) -> bool {
        let mut changed = store.set(pinned_path, UiValue::Bool(self.pinned_to_bottom));
        if let Some(path) = anchor_path {
            changed |= store.set(path, self.anchor_value());
        }
        changed |= store.set(
            unread_count_path,
            UiValue::I64(i64::from(self.unread_count)),
        );
        changed
    }
}

/// Tracks passive auto-follow vs interactive scroll-up anchor preservation by stable `RowKey`.
///
/// Hosts can use this directly against any keyed chat `scroll_view`, or through [`ChatOverlay`].
#[derive(Debug, Clone)]
pub struct ChatScrollState {
    pinned_to_bottom: bool,
    anchor_message_id: Option<RowKey>,
    anchor_viewport_offset: f32,
    latest_message_id: Option<RowKey>,
    unread_count: u32,
    last_user_scroll_rev: Option<u64>,
    bottom_epsilon: f32,
    force_snap_to_bottom: bool,
    pending_incoming: u32,
    anchor_row: Option<(NodeId, OccupantId, u64)>,
    scratch: SmallVec<[NodeId; 16]>,
}

impl Default for ChatScrollState {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatScrollState {
    /// Creates a scroll tracker starting pinned to the latest message.
    pub fn new() -> Self {
        Self {
            pinned_to_bottom: true,
            anchor_message_id: None,
            anchor_viewport_offset: 0.0,
            latest_message_id: None,
            unread_count: 0,
            last_user_scroll_rev: None,
            bottom_epsilon: DEFAULT_BOTTOM_EPSILON,
            force_snap_to_bottom: true,
            pending_incoming: 0,
            anchor_row: None,
            scratch: SmallVec::new(),
        }
    }

    /// Sets the logical-pixel tolerance used to decide whether the viewport is pinned to the bottom.
    #[must_use]
    pub fn with_bottom_epsilon(mut self, epsilon: f32) -> Self {
        self.bottom_epsilon = if epsilon.is_finite() {
            epsilon.max(0.0)
        } else {
            0.0
        };
        self
    }

    /// Reports whether new messages should keep the viewport at the bottom.
    pub fn pinned_to_bottom(&self) -> bool {
        self.pinned_to_bottom
    }

    /// Returns the message identity anchoring the scrolled viewport, if any.
    pub fn anchor_message_id(&self) -> Option<&RowKey> {
        self.anchor_message_id.as_ref()
    }

    /// Returns the most recent known message identity.
    pub fn latest_message_id(&self) -> Option<&RowKey> {
        self.latest_message_id.as_ref()
    }

    /// Returns the number of arrivals awaiting attention while scrolled up.
    pub fn unread_count(&self) -> u32 {
        self.unread_count
    }

    /// Updates open/passive mode. Closing interactive chat returns to passive auto-follow.
    pub fn set_open(&mut self, open: bool) {
        if !open {
            self.pin_to_bottom();
        }
    }

    /// Inspects the chat log's current scroll position and user scroll revision to detect
    /// scrolling up into history or returning to the bottom.
    pub fn observe_scroll(&mut self, tree: &UiTree, log: NodeId, open: bool) {
        let user_rev = tree.user_scroll_revision(log);
        if !open {
            self.pin_to_bottom();
            self.last_user_scroll_rev = Some(user_rev);
            return;
        }
        if self.force_snap_to_bottom {
            // Explicit jumps and self-sends win. Passive arrivals yield to a newer scroll.
            if self.pending_incoming == 0 || self.last_user_scroll_rev.unwrap_or(0) == user_rev {
                return;
            }
            self.force_snap_to_bottom = false;
            self.unread_count = std::mem::take(&mut self.pending_incoming);
        }
        let limit_y = tree.scroll_limit(log)[1].max(0.0);
        if limit_y <= self.bottom_epsilon {
            self.pinned_to_bottom = true;
            self.anchor_message_id = None;
            self.unread_count = 0;
            self.last_user_scroll_rev = Some(user_rev);
            return;
        }
        let user_scrolled = match self.last_user_scroll_rev {
            Some(previous) => previous != user_rev,
            None => user_rev > 0,
        };
        let offset_y = tree.scroll_offset(log)[1];
        if user_scrolled {
            self.last_user_scroll_rev = Some(user_rev);
            if offset_y >= limit_y - self.bottom_epsilon {
                self.pinned_to_bottom = true;
                self.anchor_message_id = None;
                self.unread_count = 0;
            } else {
                self.pinned_to_bottom = false;
                if let Some((key, visual_top)) = capture_anchor(tree, log, &mut self.scratch) {
                    self.anchor_row = None;
                    self.anchor_message_id = Some(key);
                    self.anchor_viewport_offset = visual_top;
                }
            }
        } else if self.last_user_scroll_rev.is_none() {
            self.last_user_scroll_rev = Some(user_rev);
            if !self.pinned_to_bottom
                && self.anchor_message_id.is_none()
                && let Some((key, visual_top)) = capture_anchor(tree, log, &mut self.scratch)
            {
                self.anchor_row = None;
                self.anchor_message_id = Some(key);
                self.anchor_viewport_offset = visual_top;
            }
        }
    }

    /// Records a single incoming message. Auto-follows when passive or pinned at the bottom;
    /// preserves the reading anchor and increments `unread_count` when scrolled up.
    pub fn on_incoming_message(&mut self, id: RowKey, open: bool) {
        self.on_incoming_messages(1, id, open);
    }

    /// Records a batch of incoming messages ending with `latest_id`.
    pub fn on_incoming_messages(&mut self, count: u32, latest_id: RowKey, open: bool) {
        self.latest_message_id = Some(latest_id);
        if count == 0 {
            return;
        }
        if !open {
            self.pin_to_bottom();
        } else if self.pinned_to_bottom {
            if !self.force_snap_to_bottom || self.pending_incoming != 0 {
                self.force_snap_to_bottom = true;
                self.pending_incoming = self.pending_incoming.saturating_add(count);
            }
        } else {
            self.unread_count = self.unread_count.saturating_add(count);
        }
    }

    /// Observes live user scroll before recording an incoming message so a same-frame scroll-up
    /// is never overwritten by the incoming arrival.
    pub fn observe_and_notify_incoming(
        &mut self,
        tree: &UiTree,
        log: NodeId,
        id: RowKey,
        open: bool,
    ) {
        self.observe_scroll(tree, log, open);
        self.on_incoming_message(id, open);
    }

    /// Records a message accepted from the local player, always returning to auto-follow.
    pub fn on_self_send(&mut self, id: RowKey) {
        self.latest_message_id = Some(id);
        self.pin_to_bottom();
    }

    /// Snaps back to the latest message and resets `unread_count` to `0` (e.g. clicking `"N new messages"`).
    pub fn jump_to_latest(&mut self) {
        self.pin_to_bottom();
    }

    /// Reconciles the scroll offset after layout so auto-follow stays at the newest entry and
    /// scrolled-up reading preserves the anchored `RowKey`'s visual position even across top eviction.
    pub fn reconcile_scroll(&mut self, tree: &mut UiTree, log: NodeId, open: bool) -> bool {
        let limit_y = tree.scroll_limit(log)[1].max(0.0);
        let [scroll_x, scroll_y] = tree.scroll_offset(log);
        self.observe_scroll(tree, log, open);
        if !open || self.force_snap_to_bottom {
            self.pending_incoming = 0;
            self.pinned_to_bottom = true;
            self.anchor_message_id = None;
            self.unread_count = 0;
            self.force_snap_to_bottom = false;
        }
        if self.pinned_to_bottom {
            let moved = (scroll_y - limit_y).abs() > 0.001
                && tree.set_scroll_offset_for_reveal(log, [scroll_x, limit_y]);
            self.last_user_scroll_rev = Some(tree.user_scroll_revision(log));
            return moved;
        }

        let mut moved = false;
        let revision = tree.settled_layout_revision();
        let row = self.anchor_message_id.as_ref().and_then(|key| {
            self.anchor_row
                .filter(|(parent, id, rev)| {
                    *parent == log
                        && *rev == revision
                        && id.is_live_in(tree)
                        && tree.is_available(id.node())
                })
                .map(|(_, id, _)| id)
                .or_else(|| find_message_row(tree, log, key, &mut self.scratch))
        });
        if let Some(id) = row
            && let Some(log_bounds) = tree.bounds(log)
            && let Some(bounds) = tree.bounds(id.node())
        {
            self.anchor_row = Some((log, id, revision));
            let target =
                (bounds.y - log_bounds.y - self.anchor_viewport_offset).clamp(0.0, limit_y);
            moved = (scroll_y - target).abs() > 0.001
                && tree.set_scroll_offset_for_reveal(log, [scroll_x, target]);
        } else {
            self.anchor_row = None;
            self.anchor_message_id =
                capture_anchor(tree, log, &mut self.scratch).map(|(key, top)| {
                    self.anchor_viewport_offset = top;
                    key
                });
        }
        if tree.scroll_offset(log)[1] >= limit_y - self.bottom_epsilon {
            self.pinned_to_bottom = true;
            self.unread_count = 0;
            self.anchor_row = None;
            self.anchor_message_id = None;
        }
        moved
    }

    /// Projects the current auto-follow, anchor, and unread pill state for authored bindings.
    pub fn project(&self, open: bool) -> ChatScrollProjection {
        let pinned = !open || self.pinned_to_bottom;
        let anchor = (!pinned).then(|| self.anchor_message_id.clone()).flatten();
        let reveal = if pinned {
            self.latest_message_id.clone()
        } else {
            anchor.clone()
        };
        let unread_count = if pinned { 0 } else { self.unread_count };
        ChatScrollProjection {
            pinned_to_bottom: pinned,
            anchor_message_id: anchor,
            reveal_message_id: reveal,
            unread_count,
            show_unread_pill: open && !pinned && unread_count > 0,
        }
    }

    fn pin_to_bottom(&mut self) {
        self.pinned_to_bottom = true;
        self.anchor_message_id = None;
        self.unread_count = 0;
        self.force_snap_to_bottom = true;
        self.anchor_row = None;
        self.pending_incoming = 0;
    }
}

fn for_each_message_row(
    tree: &UiTree,
    log: NodeId,
    stack: &mut SmallVec<[NodeId; 16]>,
    mut visit: impl FnMut(NodeId, RowKey, Rect) -> bool,
) {
    stack.clear();
    stack.extend(tree.children(log).iter().rev().copied());
    while let Some(node) = stack.pop() {
        if tree.portal_host(node).is_some() || !tree.is_available(node) {
            continue;
        }
        if let Some(key) = tree.key(node).and_then(RowKey::from_focus_key)
            && let Some(bounds) = tree.bounds(node)
        {
            if visit(node, key, bounds) {
                return;
            }
            continue;
        }
        stack.extend(tree.children(node).iter().rev().copied());
    }
}

fn capture_anchor(
    tree: &UiTree,
    log: NodeId,
    scratch: &mut SmallVec<[NodeId; 16]>,
) -> Option<(RowKey, f32)> {
    let log_bounds = tree.bounds(log)?;
    let viewport = tree.scroll_viewport_rect(log)?;
    let scroll_y = tree.scroll_offset(log)[1];
    let view_top = viewport.y;
    let view_bottom = viewport.y + viewport.height;
    let mut best: Option<(RowKey, f32)> = None;
    let mut fallback: Option<(RowKey, f32)> = None;
    for_each_message_row(tree, log, scratch, |_, key, row_bounds| {
        let layout_y = row_bounds.y - log_bounds.y;
        let visual_top = layout_y - scroll_y;
        let visual_bottom = visual_top + row_bounds.height;
        if fallback.is_none() && visual_bottom > view_top {
            fallback = Some((key.clone(), visual_top));
        }
        if visual_bottom > view_top + 0.5 && visual_top < view_bottom {
            best = Some((key, visual_top));
            return true;
        }
        false
    });
    best.or(fallback)
}

fn find_message_row(
    tree: &UiTree,
    log: NodeId,
    target: &RowKey,
    scratch: &mut SmallVec<[NodeId; 16]>,
) -> Option<OccupantId> {
    let mut found = None;
    for_each_message_row(tree, log, scratch, |node, key, _| {
        if &key == target {
            found = tree.occupant_id(node);
            return true;
        }
        false
    });
    found
}

/// Drives chat opacity, pointer participation, and auto-follow / scroll-up anchor tracking.
/// The host or skin admits the composer while the chat is open and routes focus through Core.
#[derive(Debug)]
pub struct ChatOverlay {
    root: OccupantId,
    hold_seconds: f64,
    fade_in_seconds: f64,
    fade_out_seconds: f64,
    hold_remaining: f64,
    opacity: f64,
    scroll: ChatScrollState,
}

impl ChatOverlay {
    /// Binds a closed layer and disables pointer hits until chat becomes active.
    pub fn new(
        tree: &mut UiTree,
        stack: &ActivatableStack,
        root: NodeId,
        timing: ChatTiming,
    ) -> Result<Self, StackError> {
        let root = tree.occupant_id(root).ok_or(StackError::InvalidLayer)?;
        stack.check_layer(tree, root)?;
        if stack.has_layer_any_seat(tree, root) {
            return Err(StackError::LayerAlreadyOpen);
        }
        set_pointer_filter(tree, root, PointerFilter::IgnoreTree);
        Ok(Self {
            root,
            hold_seconds: f64::from(seconds(timing.hold_seconds)),
            fade_in_seconds: f64::from(seconds(timing.fade_in_seconds)),
            fade_out_seconds: f64::from(seconds(timing.fade_out_seconds)),
            hold_remaining: 0.0,
            opacity: 0.0,
            scroll: ChatScrollState::new(),
        })
    }

    /// Renews passive visibility from the current opacity.
    pub fn notify_message(&mut self) {
        self.hold_remaining = self.hold_seconds;
        if self.hold_remaining > 0.0 && self.fade_in_seconds == 0.0 {
            self.opacity = 1.0;
        }
    }

    /// Renews passive visibility and updates auto-follow / unread tracking for an incoming message.
    pub fn notify_incoming_message(&mut self, tree: &UiTree, stack: &ActivatableStack, id: RowKey) {
        self.notify_message();
        let open = stack.has_pointer_layer_any_seat(self.root);
        if let Some(log) = self.log_node(tree) {
            self.scroll.observe_and_notify_incoming(tree, log, id, open);
        } else {
            self.scroll.on_incoming_message(id, open);
        }
    }

    /// Renews passive visibility and pins auto-follow to the local player's newly sent message.
    pub fn notify_self_send(&mut self, id: RowKey) {
        self.notify_message();
        self.scroll.on_self_send(id);
    }

    /// Snaps back to the newest message and clears the unread pill counter.
    pub fn jump_to_latest(&mut self) {
        self.scroll.jump_to_latest();
    }

    /// Observes live user scroll on the chat log (`hud-chat-log`) without modifying scroll offsets.
    pub fn observe_scroll(&mut self, tree: &UiTree, stack: &ActivatableStack) {
        let open = stack.has_pointer_layer_any_seat(self.root);
        if let Some(log) = self.log_node(tree) {
            self.scroll.observe_scroll(tree, log, open);
        } else {
            self.scroll.set_open(open);
        }
    }

    /// Reconciles the chat log scroll position after layout for auto-follow or ID-anchored history.
    pub fn reconcile_scroll(&mut self, tree: &mut UiTree, stack: &ActivatableStack) -> bool {
        let open = stack.has_pointer_layer_any_seat(self.root);
        if let Some(log) = self.log_node(tree) {
            self.scroll.reconcile_scroll(tree, log, open)
        } else {
            self.scroll.set_open(open);
            false
        }
    }

    /// Borrows the underlying scroll & reading-position anchor tracker.
    pub fn scroll_state(&self) -> &ChatScrollState {
        &self.scroll
    }

    /// Mutably borrows the underlying scroll & reading-position anchor tracker.
    pub fn scroll_state_mut(&mut self) -> &mut ChatScrollState {
        &mut self.scroll
    }

    /// Enables interactive chat or removes its own layer, including while covered.
    pub fn set_open(
        &mut self,
        tree: &mut UiTree,
        stack: &mut ActivatableStack,
        open: bool,
    ) -> Result<bool, StackError> {
        self.set_open_for_seat(tree, stack, SeatId::PRIMARY, open)
    }

    /// Enables or removes interactive chat for one split-screen seat on this shared chat root.
    ///
    /// Hosts that want independent per-seat opacity and timers should bind separate
    /// `ChatOverlay` instances to distinct retained nodes.
    pub fn set_open_for_seat(
        &mut self,
        tree: &mut UiTree,
        stack: &mut ActivatableStack,
        seat: SeatId,
        open: bool,
    ) -> Result<bool, StackError> {
        stack.refresh(tree)?;
        let changed = if open {
            if stack.has_pointer_layer_for_seat(seat, self.root) {
                return Ok(false);
            }
            stack.push_layer_for_seat(
                tree,
                seat,
                self.root,
                InputRoutePolicy::UI_ONLY,
                Some(PointerFilter::Pass),
            )?;
            stack.request_autofocus(tree, seat, CHAT_INPUT_KEY);
            true
        } else {
            stack.remove_pointer_layer_for_seat(tree, seat, self.root)
        };
        if !stack.has_pointer_layer_any_seat(self.root) {
            self.scroll.set_open(false);
        }
        self.tick(stack, 0.0);
        Ok(changed)
    }

    /// Advances the shared passive hold and fade once per frame in seconds.
    ///
    /// The overlay stays visible whenever any split-screen seat has it open, including while
    /// covered by a higher layer.
    pub fn tick(&mut self, stack: &ActivatableStack, dt: f32) {
        let dt = f64::from(seconds(dt));
        let held = dt.min(self.hold_remaining);
        self.hold_remaining -= held;
        if stack.has_pointer_layer_any_seat(self.root) {
            self.fade_in(dt);
        } else {
            if held > 0.0 || self.hold_remaining > 0.0 {
                self.fade_in(held);
            }
            if self.hold_remaining == 0.0 {
                let fade = self.fade_out_seconds;
                self.opacity = if fade == 0.0 {
                    0.0
                } else {
                    (self.opacity - (dt - held) / fade).max(0.0)
                };
            }
        }
    }

    /// Projects opacity and stack-based pointer routing for the primary seat.
    pub fn project(&self, stack: &ActivatableStack) -> ChatProjection {
        self.project_for_seat(stack, SeatId::PRIMARY)
    }

    /// Projects chat participation for one split-screen seat.
    pub fn project_for_seat(&self, stack: &ActivatableStack, seat: SeatId) -> ChatProjection {
        let open = stack.has_pointer_layer_for_seat(seat, self.root);
        ChatProjection {
            opacity: self.opacity as f32,
            open,
            pointer_filter: if open && stack.active_node_for_seat(seat) == self.root.node() {
                PointerFilter::Pass
            } else {
                PointerFilter::IgnoreTree
            },
        }
    }

    /// Projects auto-follow, scroll anchor, and unread pill state for the primary seat.
    pub fn project_scroll(&self, stack: &ActivatableStack) -> ChatScrollProjection {
        self.project_scroll_for_seat(stack, SeatId::PRIMARY)
    }

    /// Projects auto-follow, scroll anchor, and unread pill state for one split-screen seat.
    pub fn project_scroll_for_seat(
        &self,
        stack: &ActivatableStack,
        seat: SeatId,
    ) -> ChatScrollProjection {
        let open = stack.has_pointer_layer_for_seat(seat, self.root);
        self.scroll.project(open)
    }

    fn log_node(&self, tree: &UiTree) -> Option<NodeId> {
        self.root
            .is_live_in(tree)
            .then(|| tree.find_by_key(self.root.node(), CHAT_LOG_KEY))
            .flatten()
    }

    fn fade_in(&mut self, dt: f64) {
        let fade = self.fade_in_seconds;
        self.opacity = if fade == 0.0 {
            1.0
        } else {
            (self.opacity + dt / fade).min(1.0)
        };
    }
}
