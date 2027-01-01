//! Native window event dispatch, key ownership and session retirement.

use super::*;

#[cfg(any(
    test,
    all(
        not(target_os = "windows"),
        any(feature = "backend-cpu", feature = "backend-wgpu")
    )
))]
pub(super) struct WinitGeometry {
    pub mapping: SurfaceMapping,
    pub pane: Option<fret_dockspace::PanePlacement>,
}

#[cfg(test)]
impl From<SurfaceMapping> for WinitGeometry {
    fn from(mapping: SurfaceMapping) -> Self {
        Self {
            mapping,
            pane: None,
        }
    }
}

#[cfg(any(
    test,
    all(
        not(target_os = "windows"),
        any(feature = "backend-cpu", feature = "backend-wgpu")
    )
))]
pub(super) fn winit_cursor_query(
    mut query: ImeQuery,
    mapping: SurfaceMapping,
    pane: Option<fret_dockspace::PanePlacement>,
) -> ImeQuery {
    // Match DesktopLayout::bounds in physical pixels, including thin carets.
    let mut clip = Some(mapping.physical_content_rect());
    let mut anchor = query.ime_anchor_rect();
    if let Some(pane) = pane {
        anchor = anchor.translated([pane.layout_bounds().x, pane.layout_bounds().y]);
        clip = clip.and_then(|bounds| bounds.intersection(mapping.physical_rect(pane.clip())));
    }
    let mut physical = mapping.physical_rect(anchor);
    physical.width = physical.width.max(1.);
    if let Some(bounds) = clip
        && let Some(mut visible) = bounds.intersection(physical)
    {
        // Grow a fractional intersection inward. A narrow viewport takes
        // precedence over the platform's preferred one-pixel minimum.
        visible.width = visible.width.max(1.).min(bounds.width);
        visible.height = visible.height.max(1.).min(bounds.height);
        visible.x = visible
            .x
            .min(bounds.x + bounds.width - visible.width)
            .max(bounds.x);
        visible.y = visible
            .y
            .min(bounds.y + bounds.height - visible.height)
            .max(bounds.y);
        query = query.with_cursor_area(visible);
    } else {
        // A hidden caret still owns its composition. Force a fresh area on reveal.
        query = query.with_clipped(true);
    }
    query
}

impl ImeConfirmKeys {
    const HANDOFF: Duration = Duration::from_millis(120);

    pub(super) fn observe(
        &mut self,
        target: ImeTarget,
        ime: &Ime,
        marked: bool,
        now: Instant,
        os: &str,
    ) {
        if let Some(phase) = crate::session::native_ime_window_event(ime) {
            self.observe_phase(
                target,
                phase,
                marked,
                now,
                native_ime_consumes_terminating_key(os, ime),
            );
        }
    }

    pub(super) fn observe_phase(
        &mut self,
        target: ImeTarget,
        phase: ImeWindowEvent,
        marked: bool,
        now: Instant,
        native_consumes_key: bool,
    ) {
        use ImeWindowEvent::*;
        if self.confirmed != Some(target) || native_consumes_key || phase == Preedit && !marked {
            self.confirmed = None;
        }
        if native_consumes_key || phase == Preedit {
            self.ending = None;
        } else if matches!(phase, EmptyPreedit | Commit) && marked {
            self.ending = (self.confirmed != Some(target)).then_some((target, now + Self::HANDOFF));
        }
    }

    pub(super) fn consume(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        event: &InputEvent,
        now: Instant,
    ) -> bool {
        let (stroke, repeat) = match event {
            InputEvent::KeyDown { stroke, repeat } => (stroke, *repeat),
            InputEvent::KeyUp { stroke } => (stroke, false),
            _ => return false,
        };
        let held = self
            .held
            .iter()
            .position(|key| match (key.physical_key, stroke.physical_key) {
                (Some(a), Some(b)) => a == b,
                _ => key.key == stroke.key,
            });
        if let Some(index) = held {
            if repeat {
                return true;
            }
            self.held.swap_remove(index);
        }
        if matches!(event, InputEvent::KeyUp { .. }) {
            return held.is_some();
        }
        let ending = self.ending.take();
        let custom = ui.composing_publication().is_some();
        if !matches!(
            stroke.key,
            KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Escape
        ) || stroke.modifiers.shortcut()
        {
            return custom;
        }
        let current = ImeTarget::current(surface, ui);
        let escape = stroke.key == KeyCode::Escape;
        let handoff = !repeat
            && ending.is_some_and(|(target, deadline)| {
                current == Some(target)
                    && (now < deadline || escape && ui.tree.text_commit_is_ime(target.owner.node))
            });
        if !custom && !handoff {
            // Core owns the entire press while a retained editor is composing.
            if ui.tree.ime_composing_for_seat(ui.root, SeatId::PRIMARY) {
                self.confirmed = current;
            }
            return false;
        }
        self.held.push(stroke.clone());
        self.confirmed = current;
        if escape
            && !repeat
            && let Some(target) = current
            && (custom || ui.tree.text_commit_is_ime(target.owner.node))
        {
            target.owner.discard(ui);
        }
        builtin::finish_key_sequence(ui);
        true
    }
}

impl NativeWindow {
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(in crate::session) fn settle_ime(
        &mut self,
        mut ui: Option<&mut HostedSurface>,
        text: &mut fret_core::text::TextLayoutCache,
    ) {
        self.validate_ime_session(ui.as_deref_mut());
        if self.ime.replacement_blocked() {
            return;
        }
        #[cfg(target_os = "windows")]
        {
            #[cfg(test)]
            if self.fake_winit_ime {
                self.settle_winit_ime(ui.as_deref(), text);
                return;
            }
            self.settle_windows_ime(ui, text);
        }
        #[cfg(target_os = "macos")]
        if self.macos_ime.is_some() {
            self.settle_appkit(ui, text);
            return;
        }
        #[cfg(not(target_os = "windows"))]
        self.settle_winit_ime(ui.as_deref(), text);
    }

    #[cfg(all(
        any(feature = "backend-cpu", feature = "backend-wgpu"),
        any(not(target_os = "windows"), test)
    ))]
    fn settle_winit_ime(
        &mut self,
        ui: Option<&HostedSurface>,
        text: &mut fret_core::text::TextLayoutCache,
    ) {
        let active = self.active.zip(ui).filter(|_| !self.retiring);
        let mapping = self.input_mapping();
        let query = active.and_then(|(surface, ui)| {
            let target = ImeTarget::current(surface, ui);
            ime_query_for(ui, text)
                .filter(|query| target.is_some() || query.purpose() == ImePurpose::Password)
        });
        self.ime.settle_target(
            active,
            query,
            WinitGeometry {
                mapping,
                pane: self.pane_placement,
            },
            self.window.as_ref(),
        );
    }

    pub(in crate::session) fn validate_ime_session(&mut self, ui: Option<&mut HostedSurface>) {
        let active = self.active.zip(ui).filter(|_| !self.retiring);
        #[cfg(target_os = "windows")]
        self.invalidate_pending_windows_layout(active.as_ref().map(|(_, ui)| &**ui));
        #[cfg(target_os = "windows")]
        let platform = &mut self.windows_ime;
        #[cfg(target_os = "windows")]
        let disable = |_| platform.as_mut().is_none_or(|ime| ime.disable());
        #[cfg(not(target_os = "windows"))]
        let window = &self.window;
        #[cfg(not(target_os = "windows"))]
        let disable = |update| {
            #[cfg(target_os = "macos")]
            if let Some(ime) = &self.macos_ime {
                ime.disable();
                return true;
            }
            window.ime_update(update)
        };
        if self.ime.validate_target(active, disable) {
            self.request_redraw();
        }
    }

    pub(in crate::session) fn invalidate_ime_session(&mut self) {
        #[cfg(target_os = "windows")]
        {
            let platform = &mut self.windows_ime;
            self.ime
                .retire(|_| platform.as_mut().is_none_or(|ime| ime.disable()));
        }
        #[cfg(not(target_os = "windows"))]
        {
            let window = &self.window;
            self.ime.retire(|update| {
                #[cfg(target_os = "macos")]
                if let Some(ime) = &self.macos_ime {
                    ime.disable();
                    return true;
                }
                window.ime_update(update)
            });
        }
    }

    pub(in crate::session) fn capture_native_write(
        &self,
        stamp: ImeSessionStamp,
        ui: &HostedSurface,
        result: &mut NativeInputResult,
    ) {
        if !self.matches_ime_owner(stamp, ui) {
            result.shadow_valid = false;
            return;
        }
        result.capture(ui);
        // The adapter has already interpreted the native packet. Freeze its
        // expected phase before application callbacks can change either side.
        #[cfg(target_os = "linux")]
        {
            result.shadow_valid &= result
                .written
                .is_some_and(|p| p.phase == self.ime.linux_phase());
        }
    }

    pub(in crate::session) fn retire_native_write(
        &mut self,
        stamp: ImeSessionStamp,
        delivered: Option<NativeInputResult>,
        ui: &mut HostedSurface,
    ) {
        if self.ime.ime_session_epoch == stamp.ime_session_epoch
            && self.ime.occupant == Some(stamp.occupant)
        {
            if self.matches_ime_owner(stamp, ui)
                && let Some(written) = delivered.and_then(|result| result.written)
            {
                written.discard_mark(ui);
            }
            self.retire_native_queue();
        } else {
            self.validate_ime_session(Some(ui));
        }
    }

    pub(super) fn retire_native_queue(&mut self) {
        self.invalidate_ime_session();
        self.request_redraw();
    }

    // A queue can outlive its marked text on the very same editor. Only a
    // packet admitted against the live revision can authorize cancellation.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub(in crate::session) fn reject_queued_ime(
        &mut self,
        admitted: Option<ImeSessionStamp>,
        ui: &mut HostedSurface,
    ) {
        if admitted.is_some_and(|stamp| self.matches_ime_session(stamp, ui)) {
            self.reject_native_edit(ui);
        } else {
            self.retire_native_queue();
        }
    }

    pub(in crate::session) fn reject_native_edit(&mut self, ui: &mut HostedSurface) {
        // A disabled store cannot enqueue more input. A blocked event loop may
        // revisit this path on every wait, including while disable is retried.
        let active = self.ime.target.is_some() || self.ime.handoff.is_enabled();
        if !active && !self.ime.handoff.replacement_blocked() {
            return;
        }
        self.cancel_ime_session(Some(ui));
        // The native stores synchronously clear their instance queues on
        // disable. Only untagged winit callbacks require a drain barrier.
        #[cfg(target_os = "macos")]
        if self.macos_ime.is_some() {
            self.ime.handoff.finish_event_batch();
        }
        #[cfg(target_os = "windows")]
        if self.has_windows_ime() {
            self.ime.handoff.finish_event_batch();
        }
        if active {
            self.request_redraw();
        }
    }

    pub(in crate::session) fn cancel_ime_session(&mut self, ui: Option<&mut HostedSurface>) {
        self.clear_ime_key_handoff();
        if let Some(ui) = ui {
            self.ime.discard_retired_preedit(ui);
        }
        self.invalidate_ime_session();
    }

    pub(in crate::session) fn finish_ime_event_batch(
        &mut self,
        ui: Option<&mut HostedSurface>,
        app: &mut impl crate::session::HostApp,
        text: &mut TextLayoutCache,
    ) {
        #[cfg(target_os = "linux")]
        let mut ui = ui;
        #[cfg(target_os = "linux")]
        if self.ime.finish_linux_batch(ui.as_deref_mut(), app, text) {
            self.request_redraw();
        }
        #[cfg(target_os = "windows")]
        if self.ime.handoff.replacement_blocked() {
            while self.pop_windows_ime().is_some() {}
        }
        if let Some((id, ui)) = self.active.zip(ui)
            && self.ime.finish_custom_batch(id, ui, app, text)
        {
            self.request_redraw();
        }
        if self.ime.finish_event_batch() && self.active.is_some() {
            self.request_redraw();
        }
    }

    pub(in crate::session) fn ime_disable_pending(&self) -> bool {
        self.ime.handoff.disable_pending()
    }

    pub(in crate::session) fn ime_enable_wake(&mut self, now: Instant) -> Option<Instant> {
        let mut redraw = false;
        let deadline = self.ime.enable_wake(now, || redraw = true);
        if redraw {
            self.request_redraw();
        }
        deadline
    }

    pub(in crate::session) fn clear_ime_key_handoff(&mut self) {
        self.ime.confirm_keys.ending = None;
        self.ime.confirm_keys.confirmed = None;
    }

    pub(in crate::session) fn consume_custom_gamepad(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        event: &InputEvent,
        app: &mut impl crate::session::HostApp,
        text: &mut TextLayoutCache,
    ) -> Option<fret_core::InputResponse> {
        if event.explicit_seat() != Some(SeatId::PRIMARY) || !ui.custom_ime_owns_input(event) {
            return None;
        }
        let node = ui.composing_publication()?.node();
        let cancel = matches!(
            event,
            InputEvent::Cancel { .. }
                | InputEvent::GamepadButton {
                    button: KeyCode::GamepadEast,
                    pressed: true,
                    repeat: false,
                    ..
                }
        );
        if cancel {
            ui.request_custom_ime_discard(node);
            app.sync_custom_ime(surface, ui, text);
            self.validate_ime_session(Some(ui));
            self.request_redraw();
        }
        Some(fret_core::InputResponse::default().with(|response| {
            response.target = Some(node);
            response.consumed = true;
            response.ime_owned = true;
            response.cancel_claimed = cancel;
        }))
    }

    pub(in crate::session) fn ime_owns_key(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        event: &InputEvent,
        app: &mut impl crate::session::HostApp,
        text: &mut TextLayoutCache,
    ) -> bool {
        self.validate_ime_session(Some(ui));
        let owned = self.ime.owns_key(surface, ui, event, Instant::now());
        if owned {
            if ui.custom_ime_discard.is_some() {
                app.sync_custom_ime(surface, ui, text);
            }
            self.validate_ime_session(Some(ui));
            self.request_redraw();
        }
        owned
    }

    pub(in crate::session) fn matches_ime_session(
        &self,
        stamp: ImeSessionStamp,
        ui: &HostedSurface,
    ) -> bool {
        self.active == Some(stamp.surface) && self.ime.stamp(stamp.surface, ui) == Some(stamp)
    }

    pub(in crate::session) fn matches_ime_owner(
        &self,
        stamp: ImeSessionStamp,
        ui: &HostedSurface,
    ) -> bool {
        self.active == Some(stamp.surface) && self.ime.matches_owner(stamp, ui)
    }

    pub(in crate::session) fn ime_event(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        event: Ime,
    ) -> Option<(InputEvent, ImeSessionStamp)> {
        self.validate_ime_session(Some(ui));
        #[cfg(target_os = "macos")]
        if self.macos_ime.is_some() {
            return None;
        }
        let stamp = self.ime.admit_event(surface, ui, &event)?;
        let target = self.ime.target?;
        // END follows a result as well as a cancellation. Only an outstanding
        // composition needs the empty commit that maps to CancelComposition.
        #[cfg(target_os = "windows")]
        if matches!(&event, Ime::Commit(text) if text.is_empty()) && !target.owner.composing(ui) {
            return None;
        }
        let marked = ui.tree.marked_range_utf16(target.owner.node).is_some()
            || ui.composing_publication().is_some();
        self.ime
            .confirm_keys
            .observe(target, &event, marked, Instant::now(), std::env::consts::OS);
        #[cfg(target_os = "linux")]
        match event {
            Ime::Enabled => {
                self.ime.linux_input(stamp, Ime::Enabled);
            }
            Ime::Disabled => {
                self.ime.linux_input(stamp, Ime::Disabled);
            }
            _ => {
                return self
                    .ime
                    .linux_input(stamp, event)
                    .map(|event| (event, stamp));
            }
        }
        match event {
            Ime::Enabled => {
                target.owner.resume(ui);
                self.invalidate_ime_area();
                self.request_redraw();
                None
            }
            Ime::Disabled => {
                self.ime.disable_editor(target, ui, std::env::consts::OS);
                #[cfg(target_os = "linux")]
                self.ime.accept_linux_revision(stamp, ui);
                self.request_redraw();
                None
            }
            _ => ime_input(event).map(|event| (event, stamp)),
        }
    }

    pub(in crate::session) fn invalidate_ime_area(&mut self) -> bool {
        let changed = self.ime.invalidate_cursor_area();
        #[cfg(target_os = "windows")]
        if let Some(platform) = self.windows_ime.as_mut()
            && platform.set_cursor_area(None)
        {
            self.ime.windows_area = Some(None);
        }
        changed
    }
}

#[cfg(all(test, feature = "backend-cpu"))]
impl NativeWindow {
    /// Negotiate surrounding text independent of the desktop's actual transport.
    pub(in crate::session) fn publish_test_ime(
        &mut self,
        surface: SurfaceId,
        ui: &HostedSurface,
        text: &mut TextLayoutCache,
    ) -> Option<ImeSessionStamp> {
        let platform = crate::session::window::window_seam::tests::FakeWindow::default();
        #[cfg(target_os = "linux")]
        if !self.ime.linux.capabilities().surrounding_text() {
            self.invalidate_ime_session();
        }
        self.ime.finish_event_batch();
        self.ime.settle_target(
            Some((surface, ui)),
            ime_query_for(ui, text),
            self.input_mapping(),
            &platform,
        );
        if self.ime.handoff.is_active() {
            return self.ime.stamp(surface, ui);
        }
        let stamp = self.ime.admit_event(surface, ui, &Ime::Enabled)?;
        #[cfg(target_os = "linux")]
        self.ime.linux_input(stamp, Ime::Enabled);
        Some(stamp)
    }
}
