use super::{
    HostedSurface, ImeCache, ImeSessionStamp, ImeWindowEvent, InputEvent, NativeInputResult,
    NativeWindow, TextLayoutCache,
};
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use super::{ImeTarget, Instant, SurfaceId, desktop};
use crate::session::HostApp;
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_core::{ImeQuery, SurfaceMapping};
use fret_core::{Utf16Range, text::TextInputOutcome};
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_platform_windows::PhysicalRect;
use fret_platform_windows::{Win32ImeEvent, WindowsIme};

#[cfg(test)]
type WindowsAdapter = dyn WindowsImeSeam;
#[cfg(not(test))]
type WindowsAdapter = WindowsIme;

pub(in crate::session::window) trait WindowsImeSeam {
    fn complete_imm32(&mut self);
    fn pop_stamped(&mut self) -> Option<([u64; 4], Win32ImeEvent)>;

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    fn set_stamp(&mut self, stamp: [u64; 4]);
    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    fn enable(&mut self, area: Option<PhysicalRect>) -> bool;
    fn disable(&mut self) -> bool;
    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    fn set_cursor_area(&mut self, area: Option<PhysicalRect>) -> bool;
}

impl WindowsImeSeam for WindowsIme {
    fn complete_imm32(&mut self) {
        self.complete_imm32();
    }

    fn pop_stamped(&mut self) -> Option<([u64; 4], Win32ImeEvent)> {
        self.pop_stamped()
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    fn set_stamp(&mut self, stamp: [u64; 4]) {
        self.set_stamp(stamp);
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    fn enable(&mut self, area: Option<PhysicalRect>) -> bool {
        self.enable(area)
    }

    fn disable(&mut self) -> bool {
        self.disable()
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    fn set_cursor_area(&mut self, area: Option<PhysicalRect>) -> bool {
        self.set_cursor_area(area)
    }
}

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
fn candidate_area(
    query: ImeQuery,
    mapping: SurfaceMapping,
    pane: Option<fret_dockspace::PanePlacement>,
) -> Option<PhysicalRect> {
    if query.clipped() {
        return None;
    }
    let (rect, _) = desktop::DesktopLayout::new(mapping, pane).bounds(query.ime_anchor_rect())?;
    Some(PhysicalRect {
        left: rect.x.floor() as i32,
        top: rect.y.floor() as i32,
        right: (rect.x + rect.width).ceil() as i32,
        bottom: (rect.y + rect.height).ceil() as i32,
    })
}

/// Keep the insertion point distinct from the candidate's entire marked span.
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
fn caret_query(ui: &HostedSurface, text: &mut TextLayoutCache) -> Option<fret_core::ImeQuery> {
    let mut query = super::ime_query_for(ui, text)?;
    if let Some(s) = ui.custom_ime().filter(|s| s.node() == query.node()) {
        query = query.with_cursor_area(s.cursor_area());
    }
    Some(query)
}

impl ImeCache {
    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    fn settle_windows_target(
        &mut self,
        (surface, ui): (SurfaceId, &HostedSurface),
        area: Option<PhysicalRect>,
        platform: &mut (impl WindowsImeSeam + ?Sized),
    ) -> bool {
        if self.replacement_blocked() {
            return true;
        }
        let Some(target) = ImeTarget::current(surface, ui) else {
            return true;
        };
        if self.target != Some(target) {
            self.retire(|_| platform.disable());
            if self.replacement_blocked() {
                return true;
            }
            self.target = Some(target);
            self.occupant = ui.tree.occupant_id(target.owner.node);
        }
        let Some(stamp) = self.editor_stamp(surface, ui) else {
            return false;
        };
        let imm_changed = self.imm_document.is_some_and(|owner| owner != stamp);
        if imm_changed && (target.owner.composing(ui) || platform.pop_stamped().is_some()) {
            // A redraw must not re-stamp old native input onto a changed draft.
            return false;
        }
        if self.windows_stamp.is_none() || imm_changed {
            self.windows_stamp = Some(stamp.token());
            platform.set_stamp(stamp.token());
        }
        if self.handoff.reenable_pending() || !self.handoff.is_enabled() {
            if !platform.enable(area) {
                self.enable_retry_at = Some(Instant::now() + super::PLATFORM_RETRY_DELAY);
                return true;
            }
            self.enable_retry_at = None;
            self.handoff.enabled_for(self.target);
            self.windows_area = Some(area);
        }
        self.imm_document = Some(stamp);
        if self.windows_area != Some(area) && platform.set_cursor_area(area) {
            self.windows_area = Some(area);
        }
        true
    }

    fn pop_current(&self, platform: &mut (impl WindowsImeSeam + ?Sized)) -> Option<Win32ImeEvent> {
        while let Some((token, event)) = platform.pop_stamped() {
            if Some(token) == self.windows_stamp {
                return Some(event);
            }
        }
        None
    }

    // CPS_COMPLETE can synchronously enqueue a result. The adapter checks HWND
    // focus before requesting it. Already queued results still belong to the
    // published token, even when the editor revision advanced within the batch.
    fn drain_imm32_completion(
        &mut self,
        ui: &mut HostedSurface,
        platform: &mut (impl WindowsImeSeam + ?Sized),
        app: &mut impl HostApp,
        text: &mut TextLayoutCache,
    ) -> bool {
        let Some(owner) = self.imm_document else {
            return true;
        };
        if self.stamp(owner.surface, ui) != Some(owner) {
            return false;
        }
        platform.complete_imm32();
        let mut ended_composition = false;
        while let Some(event) = self.pop_current(platform) {
            if matches!(event, Win32ImeEvent::Enabled) {
                if self.accepts_phase(ImeWindowEvent::Enabled)
                    && let Some(target) = self.target
                {
                    target.owner.resume(ui);
                }
                continue;
            }
            let Some(owner) = self.imm_document else {
                return false;
            };
            if self.stamp(owner.surface, ui) != Some(owner) {
                return false;
            }
            let (is_commit, event) = match event {
                Win32ImeEvent::Commit(value) => (true, InputEvent::TextCommit(value.into())),
                Win32ImeEvent::Cancel => {
                    if ended_composition || !self.target.is_some_and(|t| t.owner.composing(ui)) {
                        continue;
                    }
                    // Like normal IMM32 dispatch, an empty commit requests cancellation.
                    (false, InputEvent::TextCommit(Default::default()))
                }
                _ => continue,
            };
            if !self.accepts_phase(ImeWindowEvent::Commit) {
                return false;
            }
            let Some(outcome) = owner.apply_ime_input(ui, app, text, &event, &[]) else {
                return false;
            };
            if outcome == TextInputOutcome::Pending {
                self.retire(|_| platform.disable());
                return true;
            }
            if !self.accept_imm32_revision(ui, owner, None) {
                return false;
            }
            if is_commit {
                ended_composition = true;
                // If the commit handler synchronously opened another composition,
                // retire the old native queue without discarding that new mark.
                if self.target.is_some_and(|t| t.owner.composing(ui)) {
                    self.retire(|_| platform.disable());
                    return true;
                }
            }
        }
        true
    }

    // Keep the native token stable for packets already queued by the same HWND.
    fn accept_imm32_revision(
        &mut self,
        ui: &HostedSurface,
        owner: ImeSessionStamp,
        preedit: Option<(&str, Utf16Range)>,
    ) -> bool {
        self.refresh_ime_owner(owner.surface, ui);
        if !self.matches_owner(owner, ui) {
            return false;
        }
        let next = self.stamp(owner.surface, ui);
        if let Some((text, target)) = preedit
            && !next.and_then(|s| s.publication(ui)).is_some_and(|p| {
                p.doc_revision() == owner.doc_revision.content.doc_rev
                    && p.projection.committed_target() == target
                    && if text.is_empty() {
                        p.projection.composition_state()
                            == super::TextCompositionState::AwaitingCommit
                    } else {
                        super::mark_matches(&p, text)
                    }
            })
        {
            return false;
        }
        if self.imm_document == Some(owner) {
            self.imm_document = next;
        }
        // Cancelling a mark can advance the editor epoch on the same focused node.
        if let Some((target, _)) = &mut self.confirm_keys.ending
            && let Some(current) = self.target
            && current.with_epoch(target.owner.epoch) == *target
        {
            *target = current;
        }
        true
    }

    fn record_imm32_input(
        &mut self,
        ui: &HostedSurface,
        owner: ImeSessionStamp,
        event: &InputEvent,
        (outcome, (target, was_composing)): (TextInputOutcome, (Utf16Range, bool)),
    ) -> NativeInputResult {
        let mut result = NativeInputResult::from(outcome);
        let preedit = match event {
            InputEvent::ImePreedit { text, .. } if !text.is_empty() || was_composing => {
                Some((text.as_str(), target))
            }
            _ => None,
        };
        if outcome != TextInputOutcome::Pending {
            result.shadow_valid = self.accept_imm32_revision(ui, owner, preedit);
        }
        result
    }
}

impl NativeWindow {
    pub(in crate::session) fn complete_imm32(
        &mut self,
        ui: &mut HostedSurface,
        app: &mut impl HostApp,
        text: &mut TextLayoutCache,
    ) {
        if self
            .ime
            .imm_document
            .is_none_or(|s| self.active != Some(s.surface))
        {
            return;
        }
        let (cache, platform) = self.windows_ime_parts();
        if let Some(platform) = platform
            && !cache.drain_imm32_completion(ui, platform, app, text)
        {
            self.reject_queued_ime(self.ime.imm_document, ui);
        }
    }

    pub(in crate::session) fn imm32_current(&self, ui: &HostedSurface) -> bool {
        self.ime
            .imm_document
            .is_none_or(|stamp| self.ime.stamp(stamp.surface, ui) == Some(stamp))
    }

    pub(in crate::session) fn record_imm32_input(
        &mut self,
        ui: &HostedSurface,
        stamp: ImeSessionStamp,
        event: &InputEvent,
        applied: (TextInputOutcome, (Utf16Range, bool)),
    ) -> NativeInputResult {
        self.ime.record_imm32_input(ui, stamp, event, applied)
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn settle_windows_ime(
        &mut self,
        ui: Option<&mut HostedSurface>,
        text: &mut TextLayoutCache,
    ) {
        let Some((surface, ui)) = self.active.zip(ui).filter(|_| !self.retiring) else {
            return;
        };
        let ready = !self.occluded && ui.tree.has_settled_surface_layout(ui.root);
        let area = if ready {
            caret_query(ui, text)
                .and_then(|query| candidate_area(query, self.input_mapping(), self.pane_placement))
        } else {
            None
        };
        let (cache, platform) = self.windows_ime_parts();
        if let Some(platform) = platform
            && !cache.settle_windows_target((surface, ui), area, platform)
        {
            self.reject_queued_ime(self.ime.imm_document, ui);
        }
    }

    pub(super) fn invalidate_pending_windows_layout(&mut self, active: Option<&HostedSurface>) {
        if self.has_windows_ime()
            && self.ime.windows_area.flatten().is_some()
            && active.is_none_or(|ui| {
                !ui.tree.has_settled_surface_layout(ui.root) || !self.imm32_current(ui)
            })
        {
            self.invalidate_ime_area();
        }
    }

    pub(in crate::session) fn has_windows_ime(&self) -> bool {
        self.windows_ime.is_some()
    }

    pub(in crate::session) fn pop_windows_ime(&mut self) -> Option<Win32ImeEvent> {
        let (cache, platform) = self.windows_ime_parts();
        cache.pop_current(platform?)
    }

    fn windows_ime_parts(&mut self) -> (&mut ImeCache, Option<&mut WindowsAdapter>) {
        #[cfg(test)]
        let platform = self.windows_ime.as_deref_mut();
        #[cfg(not(test))]
        let platform = self.windows_ime.as_mut();
        (&mut self.ime, platform)
    }

    #[cfg(all(test, feature = "backend-cpu"))]
    pub(in crate::session) fn use_synthetic_winit_ime(&mut self) {
        self.windows_ime = None;
        self.fake_winit_ime = true;
    }
}

#[cfg(test)]
mod tests;
