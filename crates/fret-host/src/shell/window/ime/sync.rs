//! Caret geometry, target handoff and IME enable and disable retries.

use super::*;
#[cfg(any(
    test,
    all(
        not(target_os = "windows"),
        any(feature = "backend-cpu", feature = "backend-wgpu")
    )
))]
use super::super::window_seam::ImeEnableOutcome;

#[cfg(any(
    test,
    all(
        not(target_os = "windows"),
        any(feature = "backend-cpu", feature = "backend-wgpu")
    )
))]
impl ImeArea {
    pub(super) fn window_logical(self) -> [f64; 4] {
        self.physical
            .map(|pixel| f64::from(pixel) / f64::from(self.dpi))
    }

    pub(super) fn needs_update(self, last: Self) -> bool {
        // A fractional DPI conversion can make a one-pixel delta appear smaller.
        self.dpi != last.dpi
            || self
                .physical
                .into_iter()
                .zip(last.physical)
                .any(|(current, previous)| (current - previous).abs() >= 1.0)
    }
}

impl ImeCache {
    #[cfg(any(
        test,
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    pub(super) fn sync_target(
        &mut self,
        target: Option<ImeTarget>,
        query: Option<ImeQuery>,
        mapping: impl Into<dispatch::WinitGeometry>,
        enable: impl FnMut([f64; 4]) -> ImeEnableOutcome,
        mut send: impl FnMut(ImeUpdate) -> bool,
    ) {
        let target = target.filter(|_| {
            query
                .as_ref()
                .is_some_and(|query| query.purpose() != ImePurpose::Password)
        });
        if self.target != target {
            self.retire(&mut send);
            if self.replacement_blocked() {
                return;
            }
            self.target = target;
        }
        self.sync_for_window(query, mapping, enable, send);
    }

    #[cfg(any(
        test,
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    pub(super) fn sync_for_window(
        &mut self,
        query: Option<ImeQuery>,
        mapping: impl Into<dispatch::WinitGeometry>,
        enable: impl FnMut([f64; 4]) -> ImeEnableOutcome,
        send: impl FnMut(ImeUpdate) -> bool,
    ) {
        let dispatch::WinitGeometry { mapping, pane } = mapping.into();
        let query = query.map(|query| dispatch::winit_cursor_query(query, mapping, pane));
        self.sync(query, mapping.dpi(), enable, send);
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn replacement_blocked(&self) -> bool {
        self.handoff.replacement_blocked()
    }

    pub(super) fn confirm_disable(&mut self, send: impl FnOnce(ImeUpdate) -> bool) -> bool {
        self.handoff.disable(|| send(ImeUpdate::Disable))
    }

    #[cfg(any(
        test,
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    pub(super) fn sync(
        &mut self,
        query: Option<ImeQuery>,
        dpi: f32,
        mut enable: impl FnMut([f64; 4]) -> ImeEnableOutcome,
        mut send: impl FnMut(ImeUpdate) -> bool,
    ) {
        let Some(query) = query.filter(|query| query.purpose() != ImePurpose::Password) else {
            self.retire(send);
            return;
        };
        if self.replacement_blocked() {
            return;
        }
        if query.clipped() {
            // Keep a live composition, and wait for a visible area before opening or moving it.
            self.enable_retry_at = None;
            self.last_sent_ime_area = None;
            return;
        }
        let rect = query.ime_anchor_rect();
        // Only a degenerate anchor needs a fallback. Preserve fractional clips.
        let height = if rect.height == 0. { 1. } else { rect.height };
        let area = ImeArea {
            physical: [rect.x, rect.y, rect.width, height],
            dpi,
        };
        if self.handoff.reenable_pending() || !self.handoff.is_enabled() {
            match enable(area.window_logical()) {
                ImeEnableOutcome::EnabledPendingAck => {
                    self.enable_retry_at = None;
                    self.handoff.enabled_for(self.target);
                    self.last_sent_ime_area = Some(area);
                    self.surrounding = None;
                }
                ImeEnableOutcome::AlreadyActive => {
                    self.enable_retry_at = None;
                    self.handoff.activate_for(self.target);
                    self.last_sent_ime_area = Some(area);
                    self.surrounding = None;
                }
                ImeEnableOutcome::Failed => {
                    self.enable_retry_at = Some(Instant::now() + PLATFORM_RETRY_DELAY);
                }
            }
        } else if self
            .last_sent_ime_area
            .is_none_or(|last| area.needs_update(last))
        {
            let effects = HostSessionDriver::platform_effects(
                None,
                Some(area.window_logical()),
                false,
                false,
            );
            for effect in effects {
                if let PlatformEffect::SetImeCursorArea(rect) = effect
                    && send(ImeUpdate::CursorArea(rect))
                {
                    self.last_sent_ime_area = Some(area);
                }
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
    pub(super) fn publish_surrounding(
        &mut self,
        surface: SurfaceId,
        ui: &HostedSurface,
        send: impl FnOnce(ImeUpdate) -> bool,
    ) {
        let stamp = self.stamp(surface, ui);
        if self
            .surrounding
            .as_ref()
            .is_some_and(|s| Some(s.stamp) == stamp)
        {
            return;
        }
        let Some((snapshot, excerpt)) = stamp.and_then(|s| SurroundingSnapshot::new(s, ui)) else {
            if self.surrounding.take().is_some() {
                send(ImeUpdate::Surrounding {
                    text: String::new(),
                    cursor: 0,
                    anchor: 0,
                });
            }
            return;
        };
        #[cfg(target_os = "linux")]
        let update = snapshot.update(excerpt.clone());
        #[cfg(not(target_os = "linux"))]
        let update = snapshot.update(excerpt);
        self.surrounding = None;
        if send(update) {
            #[cfg(target_os = "linux")]
            self.linux
                .publish(snapshot.stamp, excerpt, snapshot.selection);
            self.surrounding = Some(snapshot);
        }
    }

    pub(super) fn invalidate_cursor_area(&mut self) -> bool {
        let changed = false;
        #[cfg(any(
            test,
            all(
                not(target_os = "windows"),
                any(feature = "backend-cpu", feature = "backend-wgpu")
            )
        ))]
        let changed = self.last_sent_ime_area.take().is_some() || changed;
        #[cfg(target_os = "windows")]
        let changed = self.windows_area.take().is_some() || changed;
        changed
    }

    pub(super) fn accepts_event(&mut self, event: &Ime) -> bool {
        let Some(event) = crate::session::native_ime_window_event(event) else {
            return false;
        };
        self.accepts_phase(event)
    }

    pub(super) fn accepts_phase(&mut self, event: ImeWindowEvent) -> bool {
        if !self.handoff.admit(Some(self.target), event) {
            return false;
        }
        if self.handoff.is_active() {
            self.enable_retry_at = None;
        }
        true
    }

    pub(super) fn native_disabled(&mut self, target: ImeTarget) {
        if self.target != Some(target) {
            self.ime_session_epoch += 1;
        }
        self.target = Some(target);
        self.handoff.refresh_owner(self.target);
        self.surrounding = None;
        self.invalidate_cursor_area();
    }

    pub(super) fn matches_owner(&self, stamp: ImeSessionStamp, ui: &HostedSurface) -> bool {
        self.stamp(stamp.surface, ui).is_some_and(|current| {
            current.occupant == stamp.occupant
                && current.same_document(stamp)
                && current.ime_session_epoch == stamp.ime_session_epoch
        })
    }
    pub(super) fn stamp(&self, surface: SurfaceId, ui: &HostedSurface) -> Option<ImeSessionStamp> {
        self.handoff.owns(Some(self.target)).then_some(())?;
        self.editor_stamp(surface, ui)
    }

    pub(super) fn editor_stamp(
        &self,
        surface: SurfaceId,
        ui: &HostedSurface,
    ) -> Option<ImeSessionStamp> {
        let target = self.target?;
        let occupant = self.occupant?;
        let (current, doc_revision) = ImeTarget::resolve(surface, ui)?;
        (occupant.node() == target.owner.node
            && occupant.tree() == target.tree
            && occupant.is_live_in(&ui.tree)
            && current == target)
            .then_some(ImeSessionStamp {
                surface,
                occupant,
                ime_session_epoch: self.ime_session_epoch,
                doc_revision,
            })
    }

    pub(super) fn admit_event(
        &mut self,
        surface: SurfaceId,
        ui: &HostedSurface,
        event: &Ime,
    ) -> Option<ImeSessionStamp> {
        let stamp = self.stamp(surface, ui)?;
        self.accepts_event(event).then_some(stamp)
    }

    pub(super) fn retire(&mut self, send: impl FnOnce(ImeUpdate) -> bool) {
        self.handoff.retire();
        #[cfg(target_os = "linux")]
        {
            self.linux.retire();
            self.linux_cancel_retry = None;
        }
        #[cfg(target_os = "macos")]
        {
            self.appkit = None;
            #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
            {
                self.builtin_frame = None;
            }
        }
        #[cfg(target_os = "windows")]
        {
            self.windows_stamp = None;
            self.imm_document = None;
        }
        if self.target.take().is_some() {
            self.ime_session_epoch += 1;
        }
        self.occupant = None;
        self.enable_retry_at = None;
        // The key handoff is bound to editor identity and focus revision. A
        // shadow-only rebind must not release an already delivered commit key.
        self.invalidate_cursor_area();
        self.surrounding = None;
        self.confirm_disable(send);
    }

    pub(super) fn validate_target(
        &mut self,
        active: Option<(SurfaceId, &mut HostedSurface)>,
        send: impl FnMut(ImeUpdate) -> bool,
    ) -> bool {
        let Some(target) = self.target else {
            return self.confirm_disable(send);
        };
        if active.as_ref().is_some_and(|(surface, ui)| {
            ImeTarget::current(*surface, ui) == Some(target)
                && self.occupant.is_some_and(|id| id.is_live_in(&ui.tree))
        }) {
            return false;
        }
        if let Some((_, ui)) = active {
            self.discard_retired_preedit(ui);
        }
        self.retire(send);
        true
    }

    #[cfg(any(
        test,
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    pub(super) fn settle_target(
        &mut self,
        active: Option<(SurfaceId, &HostedSurface)>,
        query: Option<ImeQuery>,
        mapping: impl Into<dispatch::WinitGeometry>,
        platform: &(impl PlatformWindowSeam + ?Sized),
    ) {
        if self.replacement_blocked() {
            return;
        }
        let target = active.and_then(|(surface, ui)| ImeTarget::current(surface, ui));
        // A pending layout can temporarily make the candidate rectangle unavailable.
        if target.is_some() && target == self.target && query.is_none() {
            return;
        }
        #[cfg(target_os = "linux")]
        self.settle_linux(active, target, query, mapping, platform);
        #[cfg(not(target_os = "linux"))]
        {
            self.sync_target(
                target,
                query,
                mapping,
                |area| platform.ime_enable(area),
                |update| platform.ime_update(update),
            );
            self.occupant = active.and_then(|(_, ui)| ui.tree.occupant_id(self.target?.owner.node));
            if platform.supports_surrounding_text()
                && let Some((surface, ui)) = active
            {
                self.publish_surrounding(surface, ui, |update| platform.ime_update(update));
            }
        }
    }

    // Publishing between native requests is necessary for admission, but only
    // the terminal sync may drain work deferred by a cancelled composition.
    pub(super) fn finish_custom_batch(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        app: &mut impl crate::session::HostApp,
        text: &mut TextLayoutCache,
    ) -> bool {
        use crate::text_surface::InputBatch;
        let Some(InputBatch::Pending(owner)) = ui.input_batch.take() else {
            return false;
        };
        let before = ui.custom_ime().map(ImePublication::input_stamp);
        ui.input_batch = Some(InputBatch::Finishing(owner));
        app.sync_custom_ime(surface, ui, text);
        ui.input_batch = None;
        if before == ui.custom_ime().map(ImePublication::input_stamp) {
            return false;
        }
        // `finish_input_batch` ran inside `sync_ime` after the app prepared
        // layout for the pre-flush revision. Re-sync once with no pending batch
        // so layout, caret, A11y runs, and macOS geometry settle immediately.
        app.sync_custom_ime(surface, ui, text);
        self.refresh_ime_owner(surface, ui);
        true
    }

    pub(super) fn finish_event_batch(&mut self) -> bool {
        // Winit events carry no IME serial. Drain the disabled input context
        // before enabling a replacement target on a subsequent redraw.
        self.handoff.finish_event_batch()
    }

    pub(super) fn enable_wake(&mut self, now: Instant, redraw: impl FnOnce()) -> Option<Instant> {
        if self.enable_retry_at? <= now {
            // Keep the retry armed if the requested redraw cannot settle IME yet.
            self.enable_retry_at = Some(now + PLATFORM_RETRY_DELAY);
            redraw();
        }
        self.enable_retry_at
    }

    pub(in crate::session::window) fn discard_retired_preedit(&self, ui: &mut HostedSurface) {
        if let Some(target) = self.target
            && self.occupant.is_some_and(|id| id.is_live_in(&ui.tree))
        {
            target.owner.discard(ui);
        }
    }

    pub(super) fn disable_editor(&mut self, target: ImeTarget, ui: &mut HostedSurface, os: &str) {
        if target.owner.composing(ui) {
            target.owner.discard(ui);
        }
        if native_ime_consumes_terminating_key(os, &Ime::Disabled) {
            builtin::finish_key_sequence(ui);
        }
        if let Some(target) = ImeTarget::current(target.surface, ui) {
            self.native_disabled(target);
        }
    }

    pub(super) fn owns_key(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        event: &InputEvent,
        now: Instant,
    ) -> bool {
        self.confirm_keys.consume(surface, ui, event, now)
    }
}

impl ImeCache {
    /// Cancellation can advance the editor's IME epoch without a focus handoff.
    pub(super) fn refresh_ime_owner(&mut self, surface: SurfaceId, ui: &HostedSurface) {
        if let (Some(previous), Some(current)) = (self.target, ImeTarget::current(surface, ui))
            && current.with_epoch(previous.owner.epoch) == previous
        {
            self.target = Some(current);
            self.handoff.refresh_owner(self.target);
        }
    }
}
