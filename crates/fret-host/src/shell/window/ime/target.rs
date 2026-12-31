//! Editor identity, text publication, mutation credentials and input delivery.

use super::*;
use std::borrow::Cow;

impl EditIdentity {
    pub(super) fn new(kind: ImeKind, stamp: TextInputStamp) -> Self {
        Self {
            kind,
            target: stamp.target,
            content: stamp.content,
            composition: stamp.composition,
        }
    }
    #[cfg(all(test, any(target_os = "macos", target_os = "windows")))]
    pub(super) fn custom(stamp: TextInputStamp) -> Self {
        Self::new(ImeKind::Custom, stamp)
    }
}

impl WrittenInput {
    pub(super) fn current(ui: &HostedSurface) -> Option<Self> {
        let (owner, stamp) = ImeOwner::resolve(ui)?;
        let phase = if owner.is_custom() {
            ui.custom_ime()?.projection.composition_state()
        } else if ui.tree.marked_range_utf16(owner.node).is_some() {
            TextCompositionState::Marked
        } else if ui.tree.text_commit_is_ime(owner.node) {
            TextCompositionState::AwaitingCommit
        } else {
            TextCompositionState::Idle
        };
        Some(Self {
            owner,
            stamp,
            phase,
        })
    }

    // Layout may have advanced since the write. Reacquire the full publication
    // only if it still describes the same edit and composition phase.
    pub(super) fn recapture(self, ui: &HostedSurface) -> Option<Self> {
        Self::current(ui).filter(|now| {
            now.owner == self.owner
                && now.phase == self.phase
                && now.stamp.validate_selection(self.stamp).is_ok()
        })
    }

    pub(super) fn discard_mark(self, ui: &mut HostedSurface) {
        if self.phase != TextCompositionState::Idle
            && let Some(current) = self.recapture(ui)
        {
            current.owner.discard(ui);
        }
    }
}

impl NativeInputResult {
    pub(super) fn capture(&mut self, ui: &HostedSurface) {
        if self.outcome != TextInputOutcome::Pending {
            self.written = WrittenInput::current(ui);
        }
    }

    #[cfg(any(test, target_os = "linux"))]
    pub(super) fn invalidate(outcome: TextInputOutcome) -> Self {
        Self {
            outcome,
            written: None,
            shadow_valid: false,
        }
    }
}

impl From<TextInputOutcome> for NativeInputResult {
    fn from(outcome: TextInputOutcome) -> Self {
        Self {
            outcome,
            written: None,
            shadow_valid: outcome != TextInputOutcome::Pending,
        }
    }
}

impl HostedSurface {
    pub(super) fn composing_publication(&self) -> Option<&ImePublication> {
        let p = self.custom_ime.as_ref()?;
        (p.is_composing() && ImeOwner::current(self) == Some(p.owner)).then_some(p)
    }

    pub(in crate::session) fn has_active_ime(&self) -> bool {
        self.tree.active_ime_editors().next().is_some() || self.composing_publication().is_some()
    }

    pub(in crate::session) fn ime_owns_input(&self, event: &InputEvent) -> bool {
        self.tree.ime_owns_input(self.root, event) || self.custom_ime_owns_input(event)
    }

    pub(super) fn custom_ime_owns_input(&self, event: &InputEvent) -> bool {
        matches!(
            event,
            InputEvent::KeyDown { .. }
                | InputEvent::Navigate { .. }
                | InputEvent::Confirm { .. }
                | InputEvent::Cancel { .. }
                | InputEvent::GamepadButton {
                    button: KeyCode::GamepadSouth | KeyCode::GamepadEast,
                    ..
                }
                | InputEvent::GamepadNavigationHold { .. }
                | InputEvent::GamepadAxis {
                    axis: fret_core::GamepadAxis::LeftStickX | fret_core::GamepadAxis::LeftStickY,
                    ..
                }
        ) && event
            .explicit_seat()
            .is_none_or(|seat| seat == SeatId::PRIMARY)
            && self.composing_publication().is_some()
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn mark_matches(snapshot: &ImePublication, requested: &str) -> bool {
    let p = &snapshot.projection;
    if snapshot.pending || p.composition_state() != TextCompositionState::Marked {
        return false;
    }
    let (Some(mark), Some(visible)) = (p.marked(), p.marked_text()) else {
        return false;
    };
    let visible =
        &visible[usize::from(mark.leading_cr())..visible.len() - usize::from(mark.trailing_lf())];
    match mark.clipped_start_byte() {
        Some(start) => requested
            .get(start..)
            .is_some_and(|s| s.starts_with(visible)),
        None => visible == requested,
    }
}

impl ImeSessionStamp {
    pub(super) fn same_document(self, other: Self) -> bool {
        let (a, b) = (self.doc_revision, other.doc_revision);
        a.kind == b.kind && a.target == b.target && a.content.doc_id == b.content.doc_id
    }
    pub(in crate::session) fn node(self) -> NodeId {
        self.occupant.node
    }
    pub(super) fn resolve(self, ui: &HostedSurface) -> Option<(ImeOwner, TextInputStamp)> {
        let (owner, stamp) = ImeOwner::resolve(ui)?;
        (self.occupant.node == owner.node
            && self.occupant.is_live_in(&ui.tree)
            && self.doc_revision == EditIdentity::new(owner.kind, stamp))
        .then_some((owner, stamp))
    }

    /// App-owned targets publish through TextSurfaceHostBridge. Retained editors
    /// only need a transient document view between layout passes.
    pub(super) fn publication(self, ui: &HostedSurface) -> Option<Cow<'_, ImePublication>> {
        let (owner, _) = self.resolve(ui)?;
        if owner.is_custom() {
            return ui.custom_ime().map(Cow::Borrowed);
        }
        let TextInputProjection::Public(p) = builtin::projection(ui, owner.node, None) else {
            return None;
        };
        Some(Cow::Owned(ImePublication::new(owner, p)))
    }

    #[cfg(all(
        target_os = "macos",
        any(test, feature = "backend-cpu", feature = "backend-wgpu")
    ))]
    pub(super) fn prepared_publication<'a>(
        self,
        ui: &'a mut HostedSurface,
        text: &mut TextLayoutCache,
        cache: &'a mut Option<Box<ImePublication>>,
    ) -> Option<&'a ImePublication> {
        let (owner, stamp) = self.resolve(ui)?;
        if owner.is_custom() {
            return ui.custom_ime();
        }
        if !ui.tree.has_settled_surface_layout(ui.root) {
            *cache = None;
        }
        if cache
            .as_ref()
            .is_none_or(|p| p.owner != owner || p.input_stamp() != stamp)
        {
            let target = ui.builtin_text_target(text)?;
            let TextInputProjection::Public(p) = target.input_projection() else {
                return None;
            };
            let mut snapshot = ImePublication::new(owner, p);
            snapshot.capture_geometry(&target);
            *cache = Some(Box::new(snapshot));
        }
        cache.as_deref()
    }

    /// Borrow committed bytes without materializing the full retained draft.
    pub(super) fn committed_window(self, ui: &HostedSurface) -> Option<(&str, [usize; 2], bool)> {
        let (owner, _) = self.resolve(ui)?;
        if owner.composing(ui) {
            return None;
        }
        if owner.is_custom() {
            let p = &ui.custom_ime()?.projection;
            Some((p.text(), p.local_selection_bytes(), p.covers_document_end()))
        } else {
            let (draft, selection) = builtin::committed_window(ui, owner.node)?;
            Some((draft, selection, true))
        }
    }

    /// Release the publication borrow before invoking the editor or the app.
    pub(super) fn with_text_input_target<R>(
        self,
        ui: &mut HostedSurface,
        app: &mut impl crate::session::HostApp,
        text: &mut TextLayoutCache,
        prepare: impl FnOnce(&ImePublication) -> Option<(TextInputRequest, R)>,
    ) -> Option<(TextInputOutcome, R)> {
        let (request, context) = prepare(self.publication(ui)?.as_ref())?;
        Some((self.apply_request(ui, app, text, request)?, context))
    }

    pub(super) fn apply_request(
        self,
        ui: &mut HostedSurface,
        app: &mut impl crate::session::HostApp,
        text: &mut TextLayoutCache,
        request: TextInputRequest,
    ) -> Option<TextInputOutcome> {
        let node = self.node();
        let outcome = match self.doc_revision.kind {
            ImeKind::Builtin => BuiltinTextTarget::for_input(ui, node)?
                .apply_input(request)
                .ok()?,
            ImeKind::Custom => {
                let cancelled = matches!(request, TextInputRequest::CancelComposition { .. });
                let outcome = app
                    .custom_text_input(self.surface, ui, node, request)
                    .ok()?;
                if cancelled {
                    ui.input_batch = Some(crate::text_surface::InputBatch::Pending(
                        self.doc_revision.target,
                    ));
                }
                app.sync_custom_ime(self.surface, ui, text);
                outcome
            }
        };
        Some(outcome)
    }

    pub(in crate::session) fn apply_ime_input(
        self,
        ui: &mut HostedSurface,
        app: &mut impl crate::session::HostApp,
        text: &mut TextLayoutCache,
        event: &InputEvent,
        clauses: &[fret_core::text::PreeditClause],
    ) -> Option<TextInputOutcome> {
        self.apply_ime_input_with_target(ui, app, text, event, clauses)
            .map(|(outcome, _)| outcome)
    }

    pub(in crate::session) fn apply_ime_input_with_target(
        self,
        ui: &mut HostedSurface,
        app: &mut impl crate::session::HostApp,
        text: &mut TextLayoutCache,
        event: &InputEvent,
        clauses: &[fret_core::text::PreeditClause],
    ) -> Option<(TextInputOutcome, (Utf16Range, bool))> {
        self.with_text_input_target(ui, app, text, |p| {
            Some((
                crate::text_surface::native_ime_request(p, event, None, clauses)?,
                (p.projection.committed_target(), p.is_composing()),
            ))
        })
    }

    #[cfg(any(
        target_os = "macos",
        all(
            target_os = "windows",
            any(test, feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    pub(super) fn token(self) -> [u64; 4] {
        let revision = match self.doc_revision.kind {
            ImeKind::Builtin => self.doc_revision.composition.selection_gen,
            ImeKind::Custom => self.doc_revision.content.doc_rev,
        };
        [
            self.surface.0,
            self.occupant.epoch.get(),
            self.ime_session_epoch,
            revision,
        ]
    }
}

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
pub(in crate::session::window) fn ime_query_for(
    ui: &HostedSurface,
    text: &mut fret_core::text::TextLayoutCache,
) -> Option<fret_core::ImeQuery> {
    if let Some(query) = ui.tree.ime_query(ui.root, text) {
        return Some(query);
    }
    let snapshot = ui.custom_ime().filter(|p| !p.pending)?;
    let node = ui.tree.focused()?;
    if node != snapshot.node() || !ui.tree.window_has_focus(ui.root) {
        return None;
    }
    Some(fret_core::ImeQuery {
        node,
        purpose: ImePurpose::Normal,
        cursor_area: snapshot
            .composition_area()
            .unwrap_or(snapshot.cursor_area()),
        clipped: snapshot.is_clipped(),
        marked_range_utf16: None,
    })
}

#[cfg(test)]
impl ImePublication {
    pub(super) fn fixture(
        node: NodeId,
        stamp: TextInputStamp,
        origin: usize,
        text: &str,
        selection: [usize; 2],
    ) -> Self {
        let projection = fret_core::text::PublicTextInputProjection::new(
            stamp,
            text.into(),
            origin,
            selection.map(|i| i + stamp.content.window_origin_byte),
            text.len(),
        )
        .unwrap()
        .with_document_coverage(true);
        Self::new(ImeOwner::custom(node, 1, stamp.target), projection)
    }
}

impl ImeOwner {
    pub(super) fn composing(self, ui: &HostedSurface) -> bool {
        match self.kind {
            ImeKind::Builtin => ui.tree.text_commit_is_ime(self.node),
            ImeKind::Custom => ui
                .custom_ime()
                .is_some_and(|p| p.owner == self && p.is_composing()),
        }
    }

    pub(super) fn discard(self, ui: &mut HostedSurface) {
        match self.kind {
            ImeKind::Builtin => builtin::discard(ui, self.node, self.epoch),
            ImeKind::Custom => {
                if ui
                    .custom_ime()
                    .is_some_and(|p| !p.pending && p.owner == self)
                {
                    ui.request_custom_ime_discard(self.node);
                }
            }
        }
    }

    pub(super) fn resume(self, ui: &mut HostedSurface) {
        if !self.is_custom() {
            builtin::resume(ui, self.node);
        }
    }

    /// Resolve one focused text source before querying any public text.
    pub fn current(ui: &HostedSurface) -> Option<Self> {
        Some(Self::resolve(ui)?.0)
    }
    pub(super) fn resolve(ui: &HostedSurface) -> Option<(Self, TextInputStamp)> {
        let tree = &ui.tree;
        let node = tree.focused()?;
        if !tree.window_has_focus(ui.root) {
            return None;
        }
        if tree.is_text_editing(node) {
            let status = builtin::status(ui, node)?;
            if status.is_protected() || status.is_readonly() {
                return None;
            }
            return Some((
                Self {
                    kind: ImeKind::Builtin,
                    target: status.stamp().target,
                    node,
                    epoch: tree.text_ime_epoch(node)?,
                },
                status.stamp(),
            ));
        }
        let p = ui.custom_ime()?;
        (!p.pending
            && p.node() == node
            && p.input_stamp().target.seat == tree.seat_stamp(SeatId::PRIMARY)
            && !p.projection.readonly())
        .then_some((p.owner, p.input_stamp()))
    }
}
impl ImeTarget {
    pub(super) fn current(surface: SurfaceId, ui: &HostedSurface) -> Option<Self> {
        Some(Self::resolve(surface, ui)?.0)
    }
    pub(super) fn resolve(surface: SurfaceId, ui: &HostedSurface) -> Option<(Self, EditIdentity)> {
        let tree = &ui.tree;
        let (owner, stamp) = ImeOwner::resolve(ui)?;
        let target = Self {
            surface,
            tree: tree.id(),
            owner,
            identity: tree.semantics_id(owner.node),
            focus_revision: tree.focus_revision_for_seat(SeatId::PRIMARY),
        };
        Some((target, EditIdentity::new(owner.kind, stamp)))
    }
    pub(super) fn with_epoch(mut self, epoch: u64) -> Self {
        self.owner.epoch = epoch;
        self
    }
}
