//! Native services for a retained custom text leaf. Editors own layout, selection and history.
use crate::{ClipboardService, ImePublication, session::HostedSurface};
use fret_a11y::Accessibility;
use fret_core::{
    DirtyFlags, InputEvent, InputResponse, KeyCode, KeyStroke, NavDirection, NodeId, PhysicalKey,
    PointerButton, SeatId, SeatStamp, ShortcutPlatform, UiTree, WakeDemand,
    behaviors::wake::{ScopedWakeLease, WakeReason},
    input::{ControlKeys, PointerLease, PointerRoute},
    text::{
        TextA11yAction, TextA11yProjectionMeta, TextA11ySource, TextInputError, TextInputOutcome,
        TextInputProjection, TextInputRequest, TextInputTarget, TextTargetStamp, Utf16Range,
    },
};
use std::borrow::Cow;

/// Default maximum UTF-8 byte length of a paste.
pub const MAX_PASTE_BYTES: usize = 1024 * 1024;

/// Outcome of a bounded plain-text clipboard read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardRead {
    /// Text that fit the requested budget.
    Ok(String),
    /// The complete text exceeds the read budget.
    OverLimit {
        /// Size of the available text in bytes.
        actual_bytes: usize,
        /// Maximum permitted size in bytes.
        max_bytes: usize,
    },
    /// The clipboard could not supply text.
    Error,
}

/// Plain-text clipboard operations used by a hosted text surface.
pub trait ClipboardPort {
    /// Read the complete string subject to a byte limit.
    fn read_text(&mut self, max_bytes: usize) -> ClipboardRead;
    /// Replace the clipboard text and report success.
    fn set_text(&mut self, text: &str) -> bool;
}

impl ClipboardPort for ClipboardService {
    fn read_text(&mut self, max_bytes: usize) -> ClipboardRead {
        match ClipboardService::get_text(self) {
            Ok(text) if text.len() > max_bytes => ClipboardRead::OverLimit {
                actual_bytes: text.len(),
                max_bytes,
            },
            Ok(text) => ClipboardRead::Ok(text),
            Err(_) => ClipboardRead::Error,
        }
    }

    fn set_text(&mut self, text: &str) -> bool {
        ClipboardService::set_text(self, text).is_ok()
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(crate) enum InputBatch {
    Pending(TextTargetStamp),
    Finishing(TextTargetStamp),
}

fn editor_control_keys(claim_tab: bool) -> ControlKeys {
    let base = ControlKeys::FOCUSED_KEYS_ONLY
        | ControlKeys::WHEEL
        | ControlKeys::HORIZONTAL
        | ControlKeys::VERTICAL
        | ControlKeys::EDGES
        | ControlKeys::PAGE
        | ControlKeys::SELECT_ALL
        | ControlKeys::ENTER
        | ControlKeys::SPACE
        | ControlKeys::BACKSPACE
        | ControlKeys::DELETE
        | ControlKeys::TYPEAHEAD;
    if claim_tab {
        base | ControlKeys::TAB
    } else {
        base
    }
}

/// Convert CRLF and bare carriage returns to LF, borrowing unchanged input.
pub fn normalize_lf(source: &str) -> Cow<'_, str> {
    if source.contains('\r') {
        Cow::Owned(source.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(source)
    }
}

fn matches_ascii_key(stroke: &KeyStroke, ascii: u8) -> bool {
    match &stroke.key {
        KeyCode::Character(text) if text.is_ascii() => {
            text.as_bytes().eq_ignore_ascii_case(&[ascii])
        }
        KeyCode::Character(_) | KeyCode::Unidentified => {
            stroke.physical_key.is_some() && stroke.physical_key == PhysicalKey::from_ascii(ascii)
        }
        _ => false,
    }
}

fn primary_shifted_letter(stroke: &KeyStroke, platform: ShortcutPlatform, letter: u8) -> bool {
    platform.is_primary(stroke.modifiers)
        && stroke.modifiers.shift
        && matches_ascii_key(stroke, letter)
}

fn is_printable_text_key(stroke: &KeyStroke, platform: ShortcutPlatform) -> bool {
    let mods = stroke.modifiers;
    if mods.ctrl || mods.meta || (mods.alt && platform != ShortcutPlatform::MacOs) {
        return false;
    }
    matches!(
        stroke.key,
        KeyCode::Character(_)
            | KeyCode::Space
            | KeyCode::Dead(_)
            | KeyCode::Numpad0
            | KeyCode::Numpad1
            | KeyCode::Numpad2
            | KeyCode::Numpad3
            | KeyCode::Numpad4
            | KeyCode::Numpad5
            | KeyCode::Numpad6
            | KeyCode::Numpad7
            | KeyCode::Numpad8
            | KeyCode::Numpad9
            | KeyCode::NumpadAdd
            | KeyCode::NumpadSubtract
            | KeyCode::NumpadMultiply
            | KeyCode::NumpadDivide
            | KeyCode::NumpadDecimal
    )
}

/// A resolved host gesture. The recipient owns document operations and hit testing.
#[derive(Debug)]
#[non_exhaustive]
pub enum TextGesture<'a> {
    /// Begin a primary pointer gesture.
    Press {
        /// Press location in logical coordinates.
        point: [f32; 2],
        /// Consecutive click count.
        clicks: u8,
        /// Extend the existing selection.
        extend: bool,
        /// Toggle a selection at the press location.
        toggle: bool,
        /// Begin a column selection.
        column: bool,
        /// Input timestamp in nanoseconds.
        time_ns: u64,
    },
    /// Update the active pointer gesture.
    Motion {
        /// Current logical pointer position.
        point: [f32; 2],
        /// Optional origin and timestamp of a column gesture.
        column_start: Option<([f32; 2], u64)>,
    },
    /// Primary pointer button released while captured.
    Release,
    /// Capture cancelled without accepting the gesture.
    Cancel,
    /// Scroll by logical pixel deltas.
    Scroll([f32; 2]),
    /// Copy selected text.
    Copy,
    /// Copy and remove the selection.
    Cut,
    /// Insert clipboard text.
    Paste,
    /// Undo the previous edit.
    Undo,
    /// Redo an undone edit.
    Redo,
    /// Select the entire document.
    SelectAll,
    /// Add the next occurrence to the selection.
    NextOccurrence,
    /// Select every matching occurrence.
    AllOccurrences,
    /// Toggle comments for the selected lines.
    ToggleComment,
    /// Delete backward.
    Backspace,
    /// Delete forward.
    Delete,
    /// Insert a line break.
    Newline,
    /// Handle forward tab or indent.
    Tab,
    /// Handle reverse tab or outdent.
    BackTab,
    /// Cancel the current interaction.
    Escape,
    /// Move horizontally, with `true` selecting right.
    Horizontal(bool),
    /// Move by a signed number of rows.
    Vertical(isize),
    /// Move one page, with `true` selecting down.
    Page(bool),
    /// Move to the line end when true or start when false.
    LineEdge(bool),
    /// Ordinary typing can fan out to multiple cursors. IME commits always use the primary target.
    Type(&'a str),
    /// An input operation has already updated the editor.
    InputApplied,
}

/// Per-axis accounting for a wheel or trackpad gesture, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WheelOutcome {
    bubble: fret_core::WheelBubbleOutcome,
    consumed: [f32; 2],
    remaining: [f32; 2],
}
impl WheelOutcome {
    /// The next controller and its normalized remainder, or the final routing result.
    pub fn bubble(self) -> fret_core::WheelBubbleOutcome {
        self.bubble
    }
    /// Effective movement of the child.
    pub fn consumed(self) -> [f32; 2] {
        self.consumed
    }
    /// Delta to offer to the parent, including partially clamped axes.
    pub fn remaining(self) -> [f32; 2] {
        self.remaining
    }
}

/// One bridge per retained slot. Stores no document text or editor references.
#[derive(Debug)]
pub struct TextSurfaceHostBridge {
    node: NodeId,
    seat: Option<SeatStamp>,
    wake: Option<ScopedWakeLease>,
    capture: Option<PointerLease>,
    alt: Option<([f32; 2], u64)>,
    last_tick: u64,
    before_key: Option<SeatStamp>,
    cancelled_escape: Option<SeatStamp>,
    escape: bool,
    limit: usize,
    copy_limit: usize,
    attachment: Option<TextTargetStamp>,
    ime: Option<(TextA11yProjectionMeta, (f64, f64))>,
    scroll: Option<(f64, f64)>,
    epoch: u64,
    multi_cursor: bool,
}
impl TextSurfaceHostBridge {
    /// Bind an editor bridge to the specified node.
    pub fn new(node: NodeId) -> Self {
        Self {
            node,
            seat: None,
            wake: None,
            capture: None,
            alt: None,
            last_tick: 0,
            before_key: None,
            cancelled_escape: None,
            escape: false,
            limit: MAX_PASTE_BYTES,
            copy_limit: usize::MAX,
            attachment: None,
            ime: None,
            scroll: None,
            epoch: 1,
            multi_cursor: false,
        }
    }
    /// Override the maximum incoming UTF-8 paste size.
    #[must_use]
    pub fn with_max_paste_bytes(mut self, limit: usize) -> Self {
        self.limit = limit;
        self
    }
    /// Limit outbound clipboard writes independently of the paste budget.
    #[must_use]
    pub fn with_max_copy_bytes(mut self, limit: usize) -> Self {
        self.copy_limit = limit;
        self
    }
    /// Delegate unmarked keyboard typing when a view must distribute it across cursors.
    /// The recipient should use `TextInputTarget::type_text` for delegated typing.
    /// Only the projection can authorize linked composition commits.
    pub fn set_multi_cursor(&mut self, active: bool) {
        if self.multi_cursor != active {
            self.ime = None;
            self.multi_cursor = active;
        }
    }
    /// Node associated with the bridge.
    pub fn node(&self) -> NodeId {
        self.node
    }
    /// Seat currently interacting with the editor.
    pub fn active_seat(&self) -> Option<SeatStamp> {
        self.seat
    }
    /// Install editor control keys on the target node.
    pub fn mount(&mut self, tree: &mut UiTree) {
        tree.set_control_keys(self.node, editor_control_keys(true));
    }
    /// Allow Tab to leave the editor or restore editor handling.
    pub fn release_tab(&mut self, tree: &mut UiTree, release: bool) {
        if self.escape != release {
            self.escape = release;
            tree.set_control_keys(self.node, editor_control_keys(!release));
        }
    }
    /// Observe default-device input before tree dispatch.
    pub fn observe_pre_dispatch(&mut self, tree: &UiTree, event: &InputEvent) {
        self.observe_device_input(tree, fret_core::InputDeviceId::DEFAULT, event);
    }
    /// Capture the seat using the same device mapping as retained dispatch.
    pub fn observe_device_input(
        &mut self,
        tree: &UiTree,
        device: fret_core::InputDeviceId,
        event: &InputEvent,
    ) {
        if matches!(event, InputEvent::KeyUp { stroke } if stroke.key == KeyCode::Escape)
            && self.cancelled_escape == Some(tree.seat_stamp(tree.seat_for_input(event, device)))
        {
            self.cancelled_escape = None;
        }
        if matches!(event, InputEvent::KeyDown { .. }) {
            let seat = tree.seat_for_input(event, device);
            self.before_key =
                (tree.focused_for_seat(seat) == Some(self.node)).then(|| tree.seat_stamp(seat));
        }
    }
    fn release(&mut self, tree: &mut UiTree) {
        if let Some(lease) = self.capture.take() {
            lease.release(tree);
        }
        self.alt = None;
    }
    /// An overlay claimed the press. Do not restart a column drag at slop.
    pub fn cancel_deferred_alt(&mut self) {
        self.alt = None;
    }
    /// Complete a routed `TextGesture::Scroll` using the actual before/after
    /// offsets. Offer the remainder to the parent even on partial consumption.
    pub fn finish_wheel(
        &self,
        ui: &mut HostedSurface,
        event: &InputEvent,
        response: &mut InputResponse,
        delta: [f32; 2],
        before: (f64, f64),
        after: (f64, f64),
    ) -> WheelOutcome {
        let movement = [(after.0 - before.0) as f32, (after.1 - before.1) as f32];
        let consumed: [f32; 2] =
            std::array::from_fn(|i| movement[i].clamp(delta[i].min(0.), delta[i].max(0.)));
        let remaining = std::array::from_fn(|i| delta[i] - consumed[i]);
        self.finish_wheel_remainder(ui, event, response, delta, remaining)
    }
    /// Complete a controller dispatch including any movement consumed by its popups.
    pub fn finish_wheel_remainder(
        &self,
        ui: &mut HostedSurface,
        event: &InputEvent,
        response: &mut InputResponse,
        delta: [f32; 2],
        remaining: [f32; 2],
    ) -> WheelOutcome {
        let consumed = std::array::from_fn(|i| delta[i] - remaining[i]);
        let bubble = ui.tree.bubble_wheel_after(
            ui.root,
            response.pointer_device,
            event,
            self.node,
            remaining,
        );
        response.resume_wheel(bubble);
        response.consumed |= consumed != [0.; 2]
            || match bubble {
                fret_core::WheelBubbleOutcome::Settled { consumed } => consumed,
                fret_core::WheelBubbleOutcome::Controller {
                    remaining: rest, ..
                } => rest != remaining,
            };
        WheelOutcome {
            bubble,
            consumed,
            remaining,
        }
    }
    /// Suspend a hidden text surface while preserving the view and its pending edits.
    /// Call `mount` and synchronize focus and geometry when the slot becomes visible.
    pub fn suspend(&mut self, ui: &mut HostedSurface, target: &mut dyn TextInputTarget) {
        ui.revoke_custom_ime(self.node, self.epoch);
        ui.tree.set_control_keys(self.node, ControlKeys::default());
        ui.tree.clear_focus_for_node(self.node);
        self.detach(&mut ui.tree, target);
    }
    /// Retire input now when the accessibility bridge is owned by the host.
    /// Omit the slot from the next complete custom text publication.
    pub fn retire(mut self, ui: &mut HostedSurface, target: &mut dyn TextInputTarget) {
        self.suspend(ui, target);
        target.retire_surface();
    }
    /// Retire this bridge before reusing its node. Drop capture, wake and native
    /// publications together. A replacement target supplies a fresh action incarnation.
    pub fn teardown(
        self,
        ui: &mut HostedSurface,
        accessibility: &mut Accessibility,
        target: &mut dyn TextInputTarget,
    ) {
        accessibility.clear_custom_text(self.node);
        self.retire(ui, target);
    }
    /// Release editor interaction state before removing the target.
    pub fn detach(&mut self, tree: &mut UiTree, target: &mut dyn TextInputTarget) {
        self.release(tree);
        self.wake = None;
        self.before_key = None;
        self.cancelled_escape = None;
        self.seat = None;
        self.attachment = None;
        self.ime = None;
        self.scroll = None;
        self.epoch = self.epoch.wrapping_add(1);
        let _ = Self::cancel(target);
    }
    /// Returns whether a revoked lease needs pointer-up cleanup in the view.
    pub fn sync_focus(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        target: &mut dyn TextInputTarget,
    ) -> bool {
        let seat = tree
            .focused_seats()
            .find(|&(_, n)| n == self.node && tree.window_has_focus(root))
            .map(|(seat, _)| tree.seat_stamp(seat));
        let revoke = self
            .capture
            .is_some_and(|l| Some(l.seat_stamp()) != seat || !l.has_capture(tree));
        if revoke {
            self.release(tree);
        }
        if self.seat != seat {
            if self.seat.is_some() {
                let _ = Self::cancel(target);
            }
            self.cancelled_escape = None;
            self.seat = seat;
            self.epoch = self.epoch.wrapping_add(1);
            self.ime = None;
            self.release_tab(tree, false);
            tree.mark_dirty(self.node, DirtyFlags::PAINT);
        }
        revoke
    }
    /// Update or retire the editor's scoped wake request.
    pub fn sync_wake(&mut self, tree: &UiTree, root: NodeId, demand: WakeDemand) {
        if demand == WakeDemand::Parked {
            self.wake = None;
        } else if !self
            .wake
            .as_ref()
            .is_some_and(|lease| lease.update(demand, None))
        {
            self.wake = tree.occupant_id(self.node).and_then(|owner| {
                tree.register_scoped_wake(root, owner, WakeReason::Controller, demand, None)
            });
        }
    }
    /// Advance the drag clock in milliseconds, capping a step at 50 ms.
    pub fn drag_elapsed_ms(&mut self, now: u64) -> Option<f32> {
        self.capture?;
        let dt = now.saturating_sub(self.last_tick);
        self.last_tick = now;
        Some((dt as f32 * 1e-6).min(50.))
    }
    /// The caller supplies the scroll offset because geometry can change without a document edit.
    pub fn publish(
        &mut self,
        tree: &UiTree,
        bridge: &mut Accessibility,
        source: &dyn TextA11ySource,
        scroll: (f64, f64),
    ) -> Result<(), TextInputError> {
        if self.scroll != Some(scroll) || !bridge.retain_custom_text(tree, self.node, source) {
            bridge.publish_custom_text(tree, self.node, source)?;
            self.scroll = Some(scroll);
        }
        Ok(())
    }
    /// Refresh both native projections after a sibling moves. Preserve the IME session epoch.
    pub fn invalidate_geometry(&mut self) {
        self.scroll = None;
        self.ime = None;
    }
    /// Run keys belong to the source (folds and inlays may have no UTF-16 equivalent).
    pub fn accessibility(
        &mut self,
        target: &mut (impl TextA11ySource + TextInputTarget),
        action: TextA11yAction,
    ) -> Result<TextInputOutcome, TextInputError> {
        use TextInputError::*;
        use TextInputRequest::*;
        if target.has_pending_input() {
            return Err(Rejected);
        }
        let meta = target.a11y_meta();
        if meta.is_protected() {
            return Err(Protected);
        }
        if meta.action_incarnation() != action.expected_action_incarnation() {
            return Err(StaleSession);
        }
        let TextInputProjection::Public(p) = target.input_projection() else {
            return Err(Protected);
        };
        let expected = p.stamp();
        if expected.target != meta.target_stamp()
            || expected.content != meta.content_stamp()
            || expected.composition != meta.composition_stamp()
        {
            return Err(StaleSession);
        }
        self.invalidate_geometry();
        if meta.is_readonly() || p.readonly() {
            return Err(ReadOnly);
        }
        if matches!(action, TextA11yAction::SetSelection { .. }) {
            return target.apply_a11y_action(action);
        }
        let request = match action {
            TextA11yAction::ReplaceSelectedText { text, .. }
                if text.as_str().len() <= self.limit =>
            {
                InsertText {
                    expected,
                    text: normalize_lf(text.as_str()).as_ref().into(),
                }
            }
            TextA11yAction::SetValue { text, .. }
                if meta.allows_set_value()
                    && p.covers_document()
                    && text.as_str().len() <= self.limit =>
            {
                ReplaceRange {
                    selection_after_utf16: None,
                    expected_target: expected.target,
                    expected_content: expected.content,
                    range_utf16: Utf16Range::new(0, p.text().encode_utf16().count()),
                    text: normalize_lf(text.as_str()).as_ref().into(),
                }
            }
            _ => return Err(Rejected),
        };
        target.apply_input(request)
    }
    /// Validate an already stamped native request without rebasing it to a newer selection.
    pub fn apply_input(
        &mut self,
        target: &mut dyn TextInputTarget,
        request: TextInputRequest,
    ) -> Result<TextInputOutcome, TextInputError> {
        // A queued request can still match the old stamp while the host decides.
        if target.has_pending_input()
            && !(matches!(request, TextInputRequest::CancelComposition { .. })
                && target.has_composition())
        {
            return Err(TextInputError::Rejected);
        }
        let status = target.input_status();
        if status.is_readonly() && !matches!(request, TextInputRequest::CancelComposition { .. }) {
            return Err(TextInputError::ReadOnly);
        }
        let stamp = status.stamp();
        if self.seat != Some(stamp.target.seat) {
            return Err(TextInputError::StaleSession);
        }
        request.validate_stamp(stamp)?;
        self.invalidate_geometry();
        target.apply_input(request)
    }
    fn cancel(target: &mut dyn TextInputTarget) -> Result<TextInputOutcome, TextInputError> {
        if !target.has_composition() {
            return Ok(TextInputOutcome::Unchanged);
        }
        let expected = target.input_status().stamp();
        let outcome = target.apply_input(TextInputRequest::CancelComposition { expected })?;
        if !target.has_composition() {
            target.finish_input_batch();
        }
        Ok(outcome)
    }
    /// Synchronize the focused target's input method projection.
    pub fn sync_ime(
        &mut self,
        ui: &mut HostedSurface,
        target: &mut (impl TextInputTarget + TextA11ySource),
        scroll: (f64, f64),
    ) {
        let mut flushed_batch = false;
        if let Some(InputBatch::Finishing(owner)) = ui.input_batch
            && target.input_status().stamp().target == owner
        {
            ui.input_batch = None;
            let before = target.input_status().stamp();
            target.finish_input_batch();
            if target.input_status().stamp() != before {
                flushed_batch = true;
                self.invalidate_geometry();
                ui.tree.mark_dirty(self.node, DirtyFlags::PAINT);
            }
        }
        let Some(mut meta) = target.try_a11y_meta() else {
            ui.withdraw_custom_ime(self.node);
            self.invalidate_geometry();
            return;
        };
        let attachment = meta.target_stamp();
        if self
            .attachment
            .replace(attachment)
            .is_some_and(|old| old != attachment)
        {
            self.epoch = self.epoch.wrapping_add(1);
            self.invalidate_geometry();
        }
        if let Some(admitted) = ui.discard_requested(self.node, attachment, self.epoch) {
            let expected = target.input_status().stamp();
            if expected.validate_selection(admitted).is_ok() && target.has_composition() {
                // Leave the stale native publication withdrawn. Retry only on a
                // normal sync, never by requesting another redraw here.
                if target.has_pending_input()
                    || !matches!(
                        target.apply_input(TextInputRequest::CancelComposition { expected }),
                        Ok(TextInputOutcome::Applied | TextInputOutcome::Unchanged)
                    )
                    || target.has_composition()
                {
                    return;
                }
                target.finish_input_batch();
                // CancelComposition ran after the app's `prepare_frame`, so
                // mark geometry stale unconditionally until the redraw settles.
                flushed_batch = true;
                self.epoch = self.epoch.wrapping_add(1);
                self.invalidate_geometry();
                ui.tree.mark_dirty(self.node, DirtyFlags::PAINT);
                meta = target.a11y_meta();
            }
            ui.finish_custom_ime_discard(self.node);
        }
        let rights = ui
            .tree
            .text_capabilities(ui.root, SeatId::PRIMARY, self.node)
            .intersect(meta.is_protected(), meta.is_readonly());
        let admitted = rights.can_edit_public()
            && ui.tree.window_has_focus(ui.root)
            && ui.tree.focused() == Some(self.node)
            && self.seat == Some(attachment.seat)
            && attachment.seat == ui.tree.seat_stamp(SeatId::PRIMARY);
        let status = admitted.then(|| target.input_status()).filter(|status| {
            !status.is_protected() && !status.is_readonly() && status.stamp().target == attachment
        });
        let pending = target.has_pending_input();
        if let Some(status) = status
            && self.ime == Some((meta, scroll))
            && ui.custom_ime().is_some_and(|s| {
                s.node() == self.node
                    && s.input_stamp() == status.stamp()
                    && s.pending == pending
                    && s.ime_epoch() == self.epoch
            })
        {
            return;
        }
        let projection = status.map(|_| target.input_projection());
        let Some(TextInputProjection::Public(p)) = projection.filter(|p| {
            matches!(p,
            TextInputProjection::Public(p) if !p.readonly() && p.stamp().target == attachment)
        }) else {
            if let Some(expected) = ui.revoke_custom_ime(self.node, self.epoch)
                && expected.target == attachment
                && target.has_composition()
            {
                let _ = target.apply_input(TextInputRequest::CancelComposition { expected });
                target.finish_input_batch();
                ui.tree.mark_dirty(self.node, DirtyFlags::PAINT);
                self.epoch = self.epoch.wrapping_add(1);
            }
            self.ime = None;
            return;
        };
        let area = p.composition_rect().unwrap_or_else(|| p.caret_rect());
        let bounds = meta.bounds();
        let clipped =
            p.clipped() || area.y + area.height < bounds.y || area.y > bounds.y + bounds.height;
        let caret = p.caret_rect();
        let composition = p.composition_rect();
        let mut snapshot = ImePublication::new(
            crate::ImeOwner::custom(self.node, self.epoch, attachment),
            p.with_geometry(caret, composition, clipped),
        );
        snapshot.pending = pending;
        #[cfg(target_os = "macos")]
        if ui.tree.has_settled_surface_layout(ui.root) {
            snapshot.capture_geometry(target);
        }
        ui.set_custom_ime(Some(snapshot));
        let needs_geometry = flushed_batch
            || (cfg!(target_os = "macos") && !ui.tree.has_settled_surface_layout(ui.root));
        self.ime = (!needs_geometry).then_some((meta, scroll));
    }
    /// Read clipboard text under the configured paste limit.
    pub fn paste(&self, clipboard: &mut impl ClipboardPort) -> ClipboardRead {
        match clipboard.read_text(self.limit) {
            ClipboardRead::Ok(s) if s.len() > self.limit => ClipboardRead::OverLimit {
                actual_bytes: s.len(),
                max_bytes: self.limit,
            },
            result => result,
        }
    }
    /// Copy an entire selection atomically. Only a successful write authorizes a cut.
    pub fn copy(
        &self,
        clipboard: &mut impl ClipboardPort,
        parts: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<bool, TextInputError> {
        let mut text = String::new();
        for part in parts {
            let part = part.as_ref();
            if part.len() > self.copy_limit - text.len() {
                return Err(TextInputError::Rejected);
            }
            text.push_str(part);
        }
        if text.is_empty() {
            return Ok(false);
        }
        clipboard
            .set_text(&text)
            .then_some(true)
            .ok_or(TextInputError::Unavailable)
    }
    /// Resolve capture, seat, drag slop and keyboard ownership after retained dispatch.
    pub fn route<'a>(
        &mut self,
        ui: &mut HostedSurface,
        event: &'a InputEvent,
        response: &mut InputResponse,
        target: &mut (impl TextInputTarget + TextA11ySource),
    ) -> Option<TextGesture<'a>> {
        use TextGesture::*;
        let composing = matches!(
            event,
            InputEvent::KeyDown { .. } | InputEvent::TextCommit(_)
        ) && ui.custom_ime().is_some_and(|p| {
            p.node() == self.node
                && p.is_composing()
                && p.input_stamp().target == target.a11y_meta().target_stamp()
        });
        let pending = target.has_pending_input();
        let tree = &mut ui.tree;
        let route = PointerRoute::from_response(ui.root, event, response);
        let hit = route.target() == Some(self.node) && !route.is_cleanup_only();
        let captured = self
            .capture
            .filter(|l| !l.is_stale_termination(tree, route));
        if captured.is_some_and(|l| l.matches_cancel(route)) {
            self.release(tree);
            return Some(Cancel);
        }
        let captured = captured.is_some_and(|l| l.matches_input(route));
        let now = tree.frame_monotonic_ns();
        let result = match *event {
            InputEvent::PointerDown {
                id,
                point,
                button: PointerButton::Primary,
            } if hit && self.capture.is_none() && !pending => {
                let mut lease = PointerLease::new_pointer_with_button(
                    tree,
                    route,
                    self.node,
                    PointerButton::Primary,
                )?;
                if !lease.claim_press(tree) {
                    return None;
                }
                let clicks = tree
                    .pointer_press_count_for_device(route.device(), id)
                    .unwrap_or(1);
                let mods = tree
                    .pointer_press_modifiers_for_device(route.device(), id)
                    .unwrap_or_default();
                self.capture = Some(lease);
                self.last_tick = now;
                let _ = tree.set_focus_for_seat(ui.root, route.seat(), self.node);
                let primary = tree.shortcut_platform().is_primary(mods);
                let alt = mods.alt && !mods.shift && !primary && clicks == 1;
                self.alt = alt.then_some((point, now));
                Press {
                    point,
                    clicks,
                    extend: mods.shift && !mods.alt,
                    toggle: primary || alt,
                    column: mods.alt && !alt,
                    time_ns: now,
                }
            }
            InputEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            } if captured => {
                self.release(tree);
                Release
            }
            // Core disclaims preedit for application-owned text leaves.
            _ if route.is_cleanup_only() && !matches!(event, InputEvent::ImePreedit { .. }) => {
                return None;
            }
            InputEvent::PointerMove { point, .. } if captured && !pending => {
                if let Some((origin, _)) = self.alt {
                    let dx = origin[0] - point[0];
                    let dy = origin[1] - point[1];
                    if dx * dx + dy * dy < 16. {
                        response.consumed = true;
                        return None;
                    }
                }
                Motion {
                    point,
                    column_start: self.alt.take(),
                }
            }
            InputEvent::PointerMove { point, .. } if self.capture.is_none() => {
                return Some(Motion {
                    point,
                    column_start: None,
                });
            }
            InputEvent::Wheel { modifiers, .. } | InputEvent::TrackpadScroll { modifiers, .. }
                if hit && !modifiers.ctrl =>
            {
                let delta = if matches!(
                    event,
                    InputEvent::TrackpadScroll {
                        phase: fret_core::ScrollPhase::Cancelled,
                        ..
                    }
                ) {
                    [0.; 2]
                } else {
                    response
                        .controller_delta()
                        .or_else(|| UiTree::normalize_wheel_delta(event))?
                };
                return Some(Scroll(delta));
            }
            _ if !tree.window_has_focus(ui.root)
                || tree.focused_for_seat(response.seat) != Some(self.node) =>
            {
                return None;
            }
            InputEvent::KeyDown { ref stroke, repeat } => {
                if self.before_key.take() != Some(tree.seat_stamp(response.seat)) {
                    return None;
                }
                // Escape dismisses one interaction per physical press, including IME cancel.
                if stroke.key == KeyCode::Escape
                    && (repeat || self.cancelled_escape == Some(tree.seat_stamp(response.seat)))
                {
                    response.consumed = true;
                    response.accepts_text = false;
                    return None;
                }
                if pending && !(composing && stroke.key == KeyCode::Escape) {
                    response.accepts_text = false;
                    response.consumed = true;
                    return None;
                }
                if stroke.key == KeyCode::Tab && self.escape {
                    let order = tree.sequential_focus_order(ui.root, response.seat);
                    let next = if stroke.modifiers.shift {
                        order.last()
                    } else {
                        order.first()
                    };
                    if let Some(&node) = next.filter(|&&id| id != self.node) {
                        let _ = tree.navigate_focus_for_seat(ui.root, response.seat, node);
                    } else {
                        tree.clear_focus_for_seat(response.seat);
                    }
                    response.consumed = true;
                    return None;
                }
                if composing {
                    response.consumed = true;
                    response.accepts_text = false;
                    if stroke.key != KeyCode::Escape {
                        return None;
                    }
                    Self::cancel(target).ok()?;
                    self.cancelled_escape = Some(tree.seat_stamp(response.seat));
                    self.invalidate_geometry();
                    return Some(InputApplied);
                }
                let (_, rights) = keyboard_rights(tree, ui.root, self.node, response.seat, target)?;
                let platform = tree.shortcut_platform();
                if is_printable_text_key(stroke, platform) {
                    self.release_tab(tree, false);
                    response.accepts_text = rights.can_edit();
                    response.consumed = true;
                    return None;
                }
                if stroke.key == KeyCode::Tab && tree.input_control_key() != Some(self.node) {
                    return None;
                }
                let gesture = key(stroke, platform)?;
                if (matches!(gesture, Copy | Cut) && !rights.can_export())
                    || (matches!(
                        gesture,
                        Cut | Paste
                            | Undo
                            | Redo
                            | ToggleComment
                            | Backspace
                            | Delete
                            | Newline
                            | Tab
                            | BackTab
                    ) && !rights.can_edit())
                {
                    response.consumed = true;
                    return None;
                }
                gesture
            }
            InputEvent::TextCommit(_) | InputEvent::ImePreedit { .. } if pending => {
                response.consumed = true;
                response.accepts_text = false;
                return None;
            }
            InputEvent::TextCommit(ref text) if !response.ime_owned && !composing => {
                let (expected, rights) =
                    keyboard_rights(tree, ui.root, self.node, response.seat, target)?;
                if text.is_empty() || !rights.can_edit() {
                    return None;
                }
                if self.multi_cursor {
                    Type(text)
                } else {
                    target.type_text(expected, &normalize_lf(text), now).ok()?;
                    self.invalidate_geometry();
                    InputApplied
                }
            }
            InputEvent::ImePreedit { .. } | InputEvent::TextCommit(_) => {
                let (stamp, rights) =
                    keyboard_rights(tree, ui.root, self.node, response.seat, target)?;
                if !rights.can_edit_public() {
                    return None;
                }
                let snapshot = ui
                    .custom_ime()
                    .filter(|p| p.node() == self.node && p.input_stamp().target == stamp.target)?;
                let request = ime_request(snapshot, event)?;
                let is_cancel = matches!(request, TextInputRequest::CancelComposition { .. });
                response.consumed = true;
                self.apply_input(target, request).ok()?;
                if is_cancel && !target.has_composition() {
                    target.finish_input_batch();
                }
                InputApplied
            }
            _ => return None,
        };
        self.release_tab(&mut ui.tree, false);
        response.consumed = true;
        Some(result)
    }
}
fn keyboard_rights(
    tree: &UiTree,
    root: NodeId,
    node: NodeId,
    seat: SeatId,
    target: &(impl TextInputTarget + TextA11ySource),
) -> Option<(fret_core::TextInputStamp, fret_core::TextCapabilities)> {
    let status = target.input_status();
    let stamp = status.stamp();
    let meta = target.a11y_meta();
    let rights = tree
        .text_capabilities(root, seat, node)
        .intersect(meta.is_protected(), meta.is_readonly())
        .intersect(status.is_protected(), status.is_readonly());
    (stamp.target == meta.target_stamp() && stamp.target.seat == tree.seat_stamp(seat))
        .then_some((stamp, rights))
}
pub(crate) fn ime_request(
    snapshot: &ImePublication,
    event: &InputEvent,
) -> Option<TextInputRequest> {
    native_ime_request(snapshot, event, None, &[])
}

pub(crate) fn native_ime_request(
    snapshot: &ImePublication,
    event: &InputEvent,
    replacement: Option<Utf16Range>,
    clauses: &[fret_core::text::PreeditClause],
) -> Option<TextInputRequest> {
    if snapshot.pending {
        return None;
    }
    let range = replacement
        .map(|r| snapshot.projection.absolute_range_utf16(r))
        .transpose()
        .ok()?;
    use TextInputRequest::*;
    let expected = snapshot.input_stamp();
    Some(match event {
        InputEvent::TextCommit(text) if range.is_some() => ReplaceRange {
            selection_after_utf16: None,
            expected_target: expected.target,
            expected_content: expected.content,
            range_utf16: range?,
            text: text.as_str().into(),
        },
        InputEvent::TextCommit(text) if text.is_empty() => {
            return snapshot
                .is_composing()
                .then_some(CancelComposition { expected });
        }
        InputEvent::TextCommit(text) if snapshot.is_composing() => CommitComposition {
            expected,
            text: text.as_str().into(),
        },
        InputEvent::TextCommit(text) => InsertText {
            expected,
            text: normalize_lf(text.as_str()).as_ref().into(),
        },
        InputEvent::ImePreedit { text, .. } if text.is_empty() && range.is_none() => {
            ClearMarkedText { expected }
        }
        InputEvent::ImePreedit {
            text,
            selection_utf16,
        } => {
            let end = text.encode_utf16().count();
            SetMarkedText {
                expected_target: expected.target,
                expected_content: expected.content,
                expected_composition: expected.composition,
                replace_range_utf16: range,
                text: text.as_str().into(),
                relative_selection_utf16: selection_utf16.map_or([end, end], |r| [r.start, r.end]),
                clauses: clauses.to_vec(),
            }
        }
        _ => return None,
    })
}
fn key(stroke: &KeyStroke, platform: ShortcutPlatform) -> Option<TextGesture<'static>> {
    use NavDirection::*;
    use TextGesture::*;
    for (letter, action) in [
        (b'c', Copy),
        (b'x', Cut),
        (b'v', Paste),
        (b'z', Undo),
        (b'y', Redo),
        (b'a', SelectAll),
        (b'd', NextOccurrence),
    ] {
        if stroke.primary_letter_for(platform, letter) {
            return Some(action);
        }
    }
    if primary_shifted_letter(stroke, platform, b'z') {
        return Some(Redo);
    }
    if primary_shifted_letter(stroke, platform, b'l') {
        return Some(AllOccurrences);
    }
    if platform.is_primary(stroke.modifiers)
        && !stroke.modifiers.shift
        && matches_ascii_key(stroke, b'/')
    {
        return Some(ToggleComment);
    }
    if stroke.modifiers.shortcut() {
        return None;
    }
    Some(match stroke.key {
        KeyCode::Backspace => Backspace,
        KeyCode::Delete => Delete,
        KeyCode::Tab if stroke.modifiers.shift => BackTab,
        KeyCode::Tab => Tab,
        KeyCode::Escape => Escape,
        KeyCode::Enter | KeyCode::NumpadEnter => Newline,
        KeyCode::Arrow(Left | Right) => Horizontal(stroke.key == KeyCode::Arrow(Right)),
        KeyCode::Arrow(Up | Down) => Vertical(if stroke.key == KeyCode::Arrow(Up) {
            -1
        } else {
            1
        }),
        KeyCode::PageUp | KeyCode::PageDown => Page(stroke.key == KeyCode::PageDown),
        KeyCode::Home | KeyCode::End => LineEdge(stroke.key == KeyCode::End),
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
