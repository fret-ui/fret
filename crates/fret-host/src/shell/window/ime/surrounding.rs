//! Published text excerpts and validated surrounding deletions.

use super::*;

impl SurroundingSnapshot {
    #[cfg(any(
        test,
        target_os = "linux",
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    pub(super) fn new(stamp: ImeSessionStamp, ui: &HostedSurface) -> Option<(Self, String)> {
        let (draft, [a, c], _) = stamp.committed_window(ui)?;
        let selection = a.min(c)..a.max(c);
        let spare = crate::session::window::window_seam::IME_SURROUNDING_MAX_BYTES
            .checked_sub(selection.len())?;
        let start = draft.ceil_char_boundary(selection.start.saturating_sub(spare / 2));
        let end = draft.floor_char_boundary(selection.end.saturating_add(spare - spare / 2));
        let origin = stamp.doc_revision.content.window_origin_byte;
        Some((
            Self {
                stamp,
                excerpt: origin.checked_add(start)?..origin.checked_add(end)?,
                selection: [a - start, c - start],
            },
            draft[start..end].to_owned(),
        ))
    }

    #[cfg(any(
        test,
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    pub(super) fn update(&self, text: String) -> ImeUpdate {
        let [anchor, cursor] = self.selection;
        ImeUpdate::Surrounding {
            text,
            cursor,
            anchor,
        }
    }

    pub(super) fn surviving_excerpt(
        &self,
        stamp: ImeSessionStamp,
        ui: &HostedSurface,
        before: usize,
        after: usize,
    ) -> Option<(String, bool, bool)> {
        let (draft, selection, covers_end) = stamp.committed_window(ui)?;
        let origin = stamp.doc_revision.content.window_origin_byte;
        let start = self.excerpt.start.checked_sub(origin)?;
        let end = self.excerpt.end.checked_sub(origin)?;
        let excerpt = draft.get(start..end)?;
        if selection != self.selection.map(|i| start + i) {
            return None;
        }
        let [a, b] = self.selection;
        let (lo, hi) = (a.min(b), a.max(b));
        // Retain only the published bytes that should survive the transaction.
        let prefix = excerpt.get(..lo.checked_sub(before)?)?;
        let selected = excerpt.get(lo..hi)?;
        let suffix = excerpt.get(hi.checked_add(after)?..)?;
        let at_end = covers_end && end == draft.len();
        // A deletion reaching a truncated edge leaves no suffix to verify.
        let unverifiable = !at_end && after > 0 && suffix.is_empty();
        Some(([prefix, selected, suffix].concat(), at_end, unverifiable))
    }

    pub(super) fn contains_delete(&self, before: usize, after: usize) -> bool {
        let [a, b] = self.selection;
        before <= a.min(b) && after <= self.excerpt.len() - a.max(b)
    }
}

impl ImeCache {
    #[cfg(any(test, target_os = "linux"))]
    pub(super) fn advance_surrounding(&mut self, stamp: ImeSessionStamp, next: ImeSessionStamp) {
        if let Some(snapshot) = self.surrounding.as_mut().filter(|p| p.stamp == stamp) {
            snapshot.stamp = next;
        }
    }

    // Wayland deletes apply to committed text. Retire the provisional display
    // first, then prove that the original excerpt still belongs to this editor.
    #[cfg(any(test, target_os = "linux"))]
    pub(super) fn prepare_linux_delete(
        &mut self,
        stamp: ImeSessionStamp,
        ui: &mut HostedSurface,
        app: &mut impl crate::session::HostApp,
        text: &mut TextLayoutCache,
        composing: bool,
    ) -> Result<(ImeSessionStamp, Option<NativeInputResult>), Option<TextInputOutcome>> {
        if !composing {
            return Ok((stamp, None));
        }
        let (_, expected) = stamp.resolve(ui).ok_or(None)?;
        let outcome = stamp
            .apply_request(
                ui,
                app,
                text,
                TextInputRequest::CancelComposition { expected },
            )
            .ok_or(None)?;
        let cancelled = Some(outcome);
        if outcome == TextInputOutcome::Pending {
            return Err(cancelled);
        }
        self.refresh_ime_owner(stamp.surface, ui);
        let next = self.stamp(stamp.surface, ui).ok_or(cancelled)?;
        // Cancellation may advance composition generations. The committed
        // document must be unchanged, and the caller rechecks the excerpt.
        if !self.matches_owner(stamp, ui)
            || stamp.doc_revision.content.doc_rev != next.doc_revision.content.doc_rev
        {
            return Err(cancelled);
        }
        Ok((next, cancelled.map(NativeInputResult::invalidate)))
    }

    pub(super) fn delete_published_surrounding(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        app: &mut impl crate::session::HostApp,
        text: &mut fret_core::text::TextLayoutCache,
        before: usize,
        after: usize,
    ) -> Option<NativeInputResult> {
        if before == 0 && after == 0 {
            return None;
        }
        let snapshot = self.surrounding.as_ref()?;
        let stamp = snapshot.stamp;
        if !self.handoff.is_active()
            || self.stamp(surface, ui) != Some(stamp)
            || !snapshot.contains_delete(before, after)
        {
            return None;
        }
        #[cfg(target_os = "linux")]
        let composing = self.admit_linux_delete(stamp, before, after)?;
        #[cfg(target_os = "linux")]
        let (stamp, cancelled) = match self.prepare_linux_delete(stamp, ui, app, text, composing) {
            Ok(admitted) => admitted,
            Err(result) => return result.map(NativeInputResult::invalidate),
        };
        #[cfg(not(target_os = "linux"))]
        let cancelled = None;
        self.delete_verified_surrounding(ui, app, text, (stamp, cancelled), [before, after])
    }

    pub(super) fn delete_verified_surrounding(
        &mut self,
        ui: &mut HostedSurface,
        app: &mut impl crate::session::HostApp,
        text: &mut TextLayoutCache,
        (stamp, cancelled): (ImeSessionStamp, Option<NativeInputResult>),
        [before, after]: [usize; 2],
    ) -> Option<NativeInputResult> {
        let surface = stamp.surface;
        let snapshot = self.surrounding.as_ref()?;
        let Some((survivors, at_end, unverifiable)) =
            snapshot.surviving_excerpt(stamp, ui, before, after)
        else {
            return cancelled;
        };
        let start = snapshot.excerpt.start;
        let selection = snapshot.selection.map(|i| start + i - before);
        self.surrounding = None;
        let edit = stamp.doc_revision;
        let request = TextInputRequest::DeleteSurrounding {
            expected_target: edit.target,
            expected_content: edit.content,
            expected_composition: edit.composition,
            before_bytes: before,
            after_bytes: after,
        };
        let Some(outcome) = stamp.apply_request(ui, app, text, request) else {
            return cancelled;
        };
        // A rewriter can preserve both endpoints while deleting different bytes.
        // Compare at the original document offset even if the window moved.
        let shadow_valid = outcome == TextInputOutcome::Applied
            && !unverifiable
            && self.stamp(surface, ui).is_some_and(|next| {
                if !next.same_document(stamp)
                    || next.doc_revision.content.doc_rev == edit.content.doc_rev
                {
                    return false;
                }
                let Some((draft, local, next_covers_end)) = next.committed_window(ui) else {
                    return false;
                };
                let origin = next.doc_revision.content.window_origin_byte;
                let Some(offset) = start.checked_sub(origin) else {
                    return false;
                };
                let end = offset + survivors.len();
                local.map(|i| origin + i) == selection
                    && draft.get(offset..end) == Some(survivors.as_str())
                    && (!at_end || next_covers_end && end == draft.len())
            });
        #[cfg(target_os = "linux")]
        if !shadow_valid {
            self.linux.reject_delete();
        }
        Some(NativeInputResult {
            outcome,
            written: None,
            shadow_valid,
        })
    }
}

impl NativeWindow {
    pub(in crate::session) fn surrounding_stamp(&self) -> Option<ImeSessionStamp> {
        Some(self.ime.surrounding.as_ref()?.stamp)
    }

    pub(in crate::session) fn delete_ime_surrounding(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        app: &mut impl crate::session::HostApp,
        text: &mut TextLayoutCache,
        before: usize,
        after: usize,
    ) -> Option<NativeInputResult> {
        self.ime
            .delete_published_surrounding(surface, ui, app, text, before, after)
    }
}
