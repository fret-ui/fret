use fret_core::text::{
    TextCompositionState, TextInputOutcome, TextInputProjection, TextInputRequest, TextInputTarget,
    TextLayoutCache,
};
use std::borrow::Cow;
use std::ops::Range;
use std::time::{Duration, Instant};

use fret_core::{
    ImePurpose, InputEvent, KeyCode, NodeId, OccupantId, SeatId, TreeId, Utf16Range,
    text::{DocRevision, TextTargetStamp},
};
#[cfg(any(
    test,
    all(
        not(target_os = "windows"),
        any(feature = "backend-cpu", feature = "backend-wgpu")
    )
))]
use fret_core::{ImeQuery, SurfaceMapping};
use fret_driver::native::{ImeHandoffSession, ImeWindowEvent};
use winit::event::Ime;

use super::super::{
    HostedSurface,
    input::{ime_input, native_ime_consumes_terminating_key},
};
#[cfg(any(test, not(target_os = "windows")))]
use super::window_seam::PlatformWindowSeam;
#[cfg(test)]
use super::{CaretClock, SurfaceCoordinates};
use super::{NativeWindow, PLATFORM_RETRY_DELAY};
use crate::{ImeOwner, ImePublication, SurfaceId, session::ImeKind};
use fret_core::text::{TextCompositionStamp, TextContentStamp, TextInputStamp};
mod builtin;
#[cfg(any(
    test,
    all(
        not(target_os = "windows"),
        any(feature = "backend-cpu", feature = "backend-wgpu")
    )
))]
use crate::{HostSessionDriver, PlatformEffect};
pub use builtin::BuiltinTextTarget;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(in crate::session) use macos::AppKitInput;
mod desktop;
#[cfg(target_os = "macos")]
pub(crate) use desktop::ImeSegment;
#[cfg(target_os = "windows")]
pub(in crate::session) use desktop::windows_clauses;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(all(target_os = "windows", test))]
pub(super) use windows::WindowsImeSeam;

/// Candidate rectangles sent to the platform use window logical pixels.
#[derive(Debug, PartialEq)]
pub(in crate::session) enum ImeUpdate {
    #[cfg(any(
        test,
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    Enable([f64; 4]),
    Disable,
    #[cfg(any(test, not(target_os = "windows")))]
    CursorArea([f64; 4]),
    #[cfg(any(
        test,
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    Surrounding {
        text: String,
        cursor: usize,
        anchor: usize,
    },
}

#[cfg(any(
    test,
    all(
        not(target_os = "windows"),
        any(feature = "backend-cpu", feature = "backend-wgpu")
    )
))]
#[derive(Clone, Copy)]
struct ImeArea {
    physical: [f32; 4],
    dpi: f32,
}

#[cfg(any(
    test,
    all(
        not(target_os = "windows"),
        any(feature = "backend-cpu", feature = "backend-wgpu")
    )
))]
impl ImeArea {
    fn window_logical(self) -> [f64; 4] {
        self.physical
            .map(|pixel| f64::from(pixel) / f64::from(self.dpi))
    }

    fn needs_update(self, last: Self) -> bool {
        // A fractional DPI conversion can make a one-pixel delta appear smaller.
        self.dpi != last.dpi
            || self
                .physical
                .into_iter()
                .zip(last.physical)
                .any(|(current, previous)| (current - previous).abs() >= 1.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ImeTarget {
    surface: SurfaceId,
    tree: TreeId,
    owner: ImeOwner,
    identity: u64,
    focus_revision: u64,
}

/// Only mutation credentials participate in native session comparisons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EditIdentity {
    kind: ImeKind,
    target: TextTargetStamp,
    content: TextContentStamp,
    composition: TextCompositionStamp,
}
impl EditIdentity {
    fn new(kind: ImeKind, stamp: TextInputStamp) -> Self {
        Self {
            kind,
            target: stamp.target,
            content: stamp.content,
            composition: stamp.composition,
        }
    }
    #[cfg(all(test, any(target_os = "macos", target_os = "windows")))]
    fn custom(stamp: TextInputStamp) -> Self {
        Self::new(ImeKind::Custom, stamp)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::session) struct ImeSessionStamp {
    surface: SurfaceId,
    occupant: OccupantId,
    ime_session_epoch: u64,
    doc_revision: EditIdentity,
}

// Capture the actual publication before application callbacks can replace it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WrittenInput {
    owner: ImeOwner,
    stamp: TextInputStamp,
    phase: TextCompositionState,
}
impl WrittenInput {
    fn current(ui: &HostedSurface) -> Option<Self> {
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
    fn recapture(self, ui: &HostedSurface) -> Option<Self> {
        Self::current(ui).filter(|now| {
            now.owner == self.owner
                && now.phase == self.phase
                && now.stamp.validate_selection(self.stamp).is_ok()
        })
    }

    fn discard_mark(self, ui: &mut HostedSurface) {
        if self.phase != TextCompositionState::Idle
            && let Some(current) = self.recapture(ui)
        {
            current.owner.discard(ui);
        }
    }
}

/// A successful target call is final even if the native projection cannot be reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::session) struct NativeInputResult {
    pub(in crate::session) outcome: TextInputOutcome,
    pub(in crate::session) shadow_valid: bool,
    written: Option<WrittenInput>,
}

impl NativeInputResult {
    fn capture(&mut self, ui: &HostedSurface) {
        if self.outcome != TextInputOutcome::Pending {
            self.written = WrittenInput::current(ui);
        }
    }

    #[cfg(any(test, target_os = "linux"))]
    fn invalidate(outcome: TextInputOutcome) -> Self {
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

#[derive(Debug)]
pub(in crate::session) struct NativePreedit {
    occupant: OccupantId,
    revision: DocRevision,
    epoch: u64,
    clauses: Vec<fret_core::text::PreeditClause>,
}

impl HostedSurface {
    fn composing_publication(&self) -> Option<&ImePublication> {
        let p = self.custom_ime.as_ref()?;
        (p.is_composing() && ImeOwner::current(self) == Some(p.owner)).then_some(p)
    }

    pub(in crate::session) fn has_active_ime(&self) -> bool {
        self.tree.active_ime_editors().next().is_some() || self.composing_publication().is_some()
    }

    pub(in crate::session) fn ime_owns_input(&self, event: &InputEvent) -> bool {
        self.tree.ime_owns_input(self.root, event) || self.custom_ime_owns_input(event)
    }

    fn custom_ime_owns_input(&self, event: &InputEvent) -> bool {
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
fn mark_matches(snapshot: &ImePublication, requested: &str) -> bool {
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
    fn same_document(self, other: Self) -> bool {
        let (a, b) = (self.doc_revision, other.doc_revision);
        a.kind == b.kind && a.target == b.target && a.content.doc_id == b.content.doc_id
    }
    pub(in crate::session) fn node(self) -> NodeId {
        self.occupant.node
    }
    fn resolve(self, ui: &HostedSurface) -> Option<(ImeOwner, TextInputStamp)> {
        let (owner, stamp) = ImeOwner::resolve(ui)?;
        (self.occupant.node == owner.node
            && self.occupant.is_live_in(&ui.tree)
            && self.doc_revision == EditIdentity::new(owner.kind, stamp))
        .then_some((owner, stamp))
    }

    /// App-owned targets publish through TextSurfaceHostBridge. Retained editors
    /// only need a transient document view between layout passes.
    fn publication(self, ui: &HostedSurface) -> Option<Cow<'_, ImePublication>> {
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
    fn prepared_publication<'a>(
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
    fn committed_window(self, ui: &HostedSurface) -> Option<(&str, [usize; 2], bool)> {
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
    fn with_text_input_target<R>(
        self,
        ui: &mut HostedSurface,
        app: &mut impl crate::session::HostApp,
        text: &mut TextLayoutCache,
        prepare: impl FnOnce(&ImePublication) -> Option<(TextInputRequest, R)>,
    ) -> Option<(TextInputOutcome, R)> {
        let (request, context) = prepare(self.publication(ui)?.as_ref())?;
        Some((self.apply_request(ui, app, text, request)?, context))
    }

    fn apply_request(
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
    fn token(self) -> [u64; 4] {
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
pub(super) fn ime_query_for(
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

#[derive(PartialEq, Eq)]
struct SurroundingSnapshot {
    stamp: ImeSessionStamp,
    excerpt: Range<usize>,
    selection: [usize; 2],
}

impl SurroundingSnapshot {
    #[cfg(any(
        test,
        target_os = "linux",
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    fn new(stamp: ImeSessionStamp, ui: &HostedSurface) -> Option<(Self, String)> {
        let (draft, [a, c], _) = stamp.committed_window(ui)?;
        let selection = a.min(c)..a.max(c);
        let spare = super::window_seam::IME_SURROUNDING_MAX_BYTES.checked_sub(selection.len())?;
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
    fn update(&self, text: String) -> ImeUpdate {
        let [anchor, cursor] = self.selection;
        ImeUpdate::Surrounding {
            text,
            cursor,
            anchor,
        }
    }

    fn surviving_excerpt(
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

    fn contains_delete(&self, before: usize, after: usize) -> bool {
        let [a, b] = self.selection;
        (before != 0 || after != 0) && before <= a.min(b) && after <= self.excerpt.len() - a.max(b)
    }
}

#[cfg(test)]
impl ImePublication {
    fn fixture(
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
    fn composing(self, ui: &HostedSurface) -> bool {
        match self.kind {
            ImeKind::Builtin => ui.tree.text_commit_is_ime(self.node),
            ImeKind::Custom => ui
                .custom_ime()
                .is_some_and(|p| p.owner == self && p.is_composing()),
        }
    }

    fn discard(self, ui: &mut HostedSurface) {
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

    fn resume(self, ui: &mut HostedSurface) {
        if !self.is_custom() {
            builtin::resume(ui, self.node);
        }
    }

    /// Resolve one focused text source before querying any public text.
    pub fn current(ui: &HostedSurface) -> Option<Self> {
        Some(Self::resolve(ui)?.0)
    }
    fn resolve(ui: &HostedSurface) -> Option<(Self, TextInputStamp)> {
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
    fn current(surface: SurfaceId, ui: &HostedSurface) -> Option<Self> {
        Some(Self::resolve(surface, ui)?.0)
    }
    fn resolve(surface: SurfaceId, ui: &HostedSurface) -> Option<(Self, EditIdentity)> {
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
    fn with_epoch(mut self, epoch: u64) -> Self {
        self.owner.epoch = epoch;
        self
    }
}

#[derive(Default)]
struct ImeConfirmKeys {
    ending: Option<(ImeTarget, Instant)>,
    held: Vec<fret_core::KeyStroke>,
    confirmed: Option<ImeTarget>,
}

impl ImeConfirmKeys {
    const HANDOFF: Duration = Duration::from_millis(120);

    fn observe(&mut self, target: ImeTarget, ime: &Ime, marked: bool, now: Instant, os: &str) {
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

    fn observe_phase(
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

    fn consume(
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

#[derive(Default)]
pub(super) struct ImeCache {
    handoff: ImeHandoffSession<Option<ImeTarget>>,
    #[cfg(target_os = "linux")]
    linux: fret_platform_linux::LinuxImeAdapter<ImeSessionStamp>,
    #[cfg(target_os = "linux")]
    linux_cancel_retry: Option<WrittenInput>,
    #[cfg(target_os = "macos")]
    appkit: Option<macos::Publication>,
    #[cfg(all(
        target_os = "macos",
        any(test, feature = "backend-cpu", feature = "backend-wgpu")
    ))]
    builtin_frame: Option<Box<ImePublication>>,
    #[cfg(target_os = "windows")]
    windows_stamp: Option<[u64; 4]>,
    enable_retry_at: Option<Instant>,
    target: Option<ImeTarget>,
    occupant: Option<OccupantId>,
    ime_session_epoch: u64,
    #[cfg(any(
        test,
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    last_sent_ime_area: Option<ImeArea>,
    #[cfg(target_os = "windows")]
    windows_area: Option<Option<fret_platform_windows::PhysicalRect>>,
    #[cfg(target_os = "windows")]
    imm_document: Option<ImeSessionStamp>,
    surrounding: Option<SurroundingSnapshot>,
    confirm_keys: ImeConfirmKeys,
}

impl ImeCache {
    #[cfg(any(
        test,
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    fn sync_target(
        &mut self,
        target: Option<ImeTarget>,
        query: Option<ImeQuery>,
        mapping: SurfaceMapping,
        mut send: impl FnMut(ImeUpdate) -> bool,
    ) {
        let target = target.filter(|_| {
            query
                .as_ref()
                .is_some_and(|query| query.purpose != ImePurpose::Password)
        });
        if self.target != target {
            self.retire(&mut send);
            if self.replacement_blocked() {
                return;
            }
            self.target = target;
        }
        self.sync_for_window(query, mapping, send);
    }

    #[cfg(any(
        test,
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    fn sync_for_window(
        &mut self,
        query: Option<ImeQuery>,
        mapping: SurfaceMapping,
        send: impl FnMut(ImeUpdate) -> bool,
    ) {
        let query = query.map(|mut query| {
            query.cursor_area = mapping.physical_rect(query.ime_anchor_rect());
            query
        });
        self.sync(query, mapping.dpi(), send);
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    fn replacement_blocked(&self) -> bool {
        self.handoff.replacement_blocked()
    }

    fn confirm_disable(&mut self, send: impl FnOnce(ImeUpdate) -> bool) -> bool {
        self.handoff.disable(|| send(ImeUpdate::Disable))
    }

    #[cfg(any(
        test,
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    fn sync(&mut self, query: Option<ImeQuery>, dpi: f32, mut send: impl FnMut(ImeUpdate) -> bool) {
        let Some(query) = query.filter(|query| query.purpose != ImePurpose::Password) else {
            self.retire(send);
            return;
        };
        if self.replacement_blocked() {
            return;
        }
        if query.clipped {
            // Keep a live composition, and wait for a visible area before opening or moving it.
            self.enable_retry_at = None;
            self.last_sent_ime_area = None;
            return;
        }
        let rect = query.ime_anchor_rect();
        let area = ImeArea {
            physical: [rect.x, rect.y, rect.width, rect.height.max(1.0)],
            dpi,
        };
        if self.handoff.reenable_pending() || !self.handoff.is_enabled() {
            if send(ImeUpdate::Enable(area.window_logical())) {
                self.enable_retry_at = None;
                self.handoff.enabled_for(self.target);
                self.last_sent_ime_area = Some(area);
                self.surrounding = None;
            } else {
                self.enable_retry_at = Some(Instant::now() + PLATFORM_RETRY_DELAY);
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
    fn publish_surrounding(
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

    fn invalidate_cursor_area(&mut self) -> bool {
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

    fn accepts_event(&mut self, event: &Ime) -> bool {
        let Some(event) = crate::session::native_ime_window_event(event) else {
            return false;
        };
        self.accepts_phase(event)
    }

    fn accepts_phase(&mut self, event: ImeWindowEvent) -> bool {
        if !self.handoff.admit(Some(self.target), event) {
            return false;
        }
        if self.handoff.is_active() {
            self.enable_retry_at = None;
        }
        true
    }

    fn native_disabled(&mut self, target: ImeTarget) {
        if self.target != Some(target) {
            self.ime_session_epoch += 1;
        }
        self.target = Some(target);
        self.handoff.refresh_owner(self.target);
        self.surrounding = None;
        self.invalidate_cursor_area();
    }

    fn matches_owner(&self, stamp: ImeSessionStamp, ui: &HostedSurface) -> bool {
        self.stamp(stamp.surface, ui).is_some_and(|current| {
            current.occupant == stamp.occupant
                && current.same_document(stamp)
                && current.ime_session_epoch == stamp.ime_session_epoch
        })
    }
    fn stamp(&self, surface: SurfaceId, ui: &HostedSurface) -> Option<ImeSessionStamp> {
        self.handoff.owns(Some(self.target)).then_some(())?;
        self.editor_stamp(surface, ui)
    }

    fn editor_stamp(&self, surface: SurfaceId, ui: &HostedSurface) -> Option<ImeSessionStamp> {
        let target = self.target?;
        let occupant = self.occupant?;
        let (current, doc_revision) = ImeTarget::resolve(surface, ui)?;
        (occupant.node == target.owner.node
            && occupant.tree == target.tree
            && occupant.is_live_in(&ui.tree)
            && current == target)
            .then_some(ImeSessionStamp {
                surface,
                occupant,
                ime_session_epoch: self.ime_session_epoch,
                doc_revision,
            })
    }

    fn admit_event(
        &mut self,
        surface: SurfaceId,
        ui: &HostedSurface,
        event: &Ime,
    ) -> Option<ImeSessionStamp> {
        let stamp = self.stamp(surface, ui)?;
        self.accepts_event(event).then_some(stamp)
    }

    fn retire(&mut self, send: impl FnOnce(ImeUpdate) -> bool) {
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

    fn validate_target(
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
    fn settle_target(
        &mut self,
        active: Option<(SurfaceId, &HostedSurface)>,
        query: Option<ImeQuery>,
        mapping: SurfaceMapping,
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
            self.sync_target(target, query, mapping, |update| platform.ime_update(update));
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
    fn finish_custom_batch(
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

    fn finish_event_batch(&mut self) -> bool {
        // Winit events carry no IME serial. Drain the disabled input context
        // before enabling a replacement target on a subsequent redraw.
        self.handoff.finish_event_batch()
    }

    fn enable_wake(&mut self, now: Instant, redraw: impl FnOnce()) -> Option<Instant> {
        if self.enable_retry_at? <= now {
            // Keep the retry armed if the requested redraw cannot settle IME yet.
            self.enable_retry_at = Some(now + PLATFORM_RETRY_DELAY);
            redraw();
        }
        self.enable_retry_at
    }

    pub(super) fn discard_retired_preedit(&self, ui: &mut HostedSurface) {
        if let Some(target) = self.target
            && self.occupant.is_some_and(|id| id.is_live_in(&ui.tree))
        {
            target.owner.discard(ui);
        }
    }

    fn disable_editor(&mut self, target: ImeTarget, ui: &mut HostedSurface, os: &str) {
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

    fn owns_key(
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
    fn refresh_ime_owner(&mut self, surface: SurfaceId, ui: &HostedSurface) {
        if let (Some(previous), Some(current)) = (self.target, ImeTarget::current(surface, ui))
            && current.with_epoch(previous.owner.epoch) == previous
        {
            self.target = Some(current);
            self.handoff.refresh_owner(self.target);
        }
    }

    #[cfg(any(test, target_os = "linux"))]
    fn advance_surrounding(&mut self, stamp: ImeSessionStamp, next: ImeSessionStamp) {
        if let Some(snapshot) = self.surrounding.as_mut().filter(|p| p.stamp == stamp) {
            snapshot.stamp = next;
        }
    }

    // Wayland deletes apply to committed text. Retire the provisional display
    // first, then prove that the original excerpt still belongs to this editor.
    #[cfg(any(test, target_os = "linux"))]
    fn prepare_linux_delete(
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

    fn delete_published_surrounding(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        app: &mut impl crate::session::HostApp,
        text: &mut fret_core::text::TextLayoutCache,
        before: usize,
        after: usize,
    ) -> Option<NativeInputResult> {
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

    fn delete_verified_surrounding(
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
        let query = active.and_then(|(surface, ui)| {
            let target = ImeTarget::current(surface, ui);
            ime_query_for(ui, text).and_then(|mut query| {
                if target.is_none() && query.purpose != ImePurpose::Password {
                    return None;
                }
                if let Some(pane) = self.pane_placement {
                    query.cursor_area.x += pane.layout_bounds.x;
                    query.cursor_area.y += pane.layout_bounds.y;
                }
                Some(query)
            })
        });
        let mapping = self.input_mapping();
        self.ime
            .settle_target(active, query, mapping, self.window.as_ref());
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

    fn retire_native_queue(&mut self) {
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

#[cfg(test)]
mod ime_session_tests {
    mod pending;
    mod recycle;

    use fret_core::{FocusMode, NodeKind, NodeStyle, UiTree, text::TextLayoutCache};

    use super::super::window_seam::tests::FakeWindow;
    use super::*;
    use crate::session::input::surface_input;

    const SURFACE: SurfaceId = SurfaceId::ROOT;

    mod linked {
        use super::*;
        use crate::TextSurfaceHostBridge;
        use fret_editor::{
            CompletionItem, CompletionSession, EditorView, SelectionRange, SelectionSet,
        };
        pub(in crate::session::window::ime) struct LinkedApp(
            pub(in crate::session::window::ime) EditorView,
            pub(in crate::session::window::ime) TextSurfaceHostBridge,
            bool,
        );
        impl LinkedApp {
            pub(in crate::session::window::ime) fn defer_settlement(&mut self) {
                self.2 = true;
            }
        }
        impl crate::session::HostApp for LinkedApp {
            fn custom_text_input(
                &mut self,
                _: SurfaceId,
                _: &mut HostedSurface,
                _: NodeId,
                req: fret_core::text::TextInputRequest,
            ) -> Result<TextInputOutcome, fret_core::text::TextInputError> {
                let outcome = self.1.apply_input(&mut self.0, req)?;
                if !self.2
                    && let Some(Ok(fret_editor::TransactionOutcome::Proposed(p))) =
                        self.0.last_commit_result()
                {
                    let decision = fret_editor::HostSettlementDecision::Applied {
                        canonical: p.changes().clone(),
                        revision: p.base_revision() + 1,
                    };
                    self.0
                        .settle_host_proposal(p.proposal_id(), decision)
                        .map_err(|_| fret_core::text::TextInputError::Rejected)?;
                    return Ok(TextInputOutcome::Applied);
                }
                Ok(outcome)
            }
            fn sync_custom_ime(
                &mut self,
                _: SurfaceId,
                ui: &mut HostedSurface,
                text: &mut fret_core::text::TextLayoutCache,
            ) {
                self.0
                    .prepare_frame(fret_render::Rect::new(0., 0., 240., 80.), text);
                self.1.sync_ime(ui, &mut self.0, (0., 0.));
            }
        }
        pub(in crate::session::window::ime) fn linked_editor(
            primary: usize,
        ) -> (HostedSurface, TextLayoutCache, LinkedApp, NodeId) {
            let (mut ui, mut text, _) = editors_with_text("");
            let node = ui
                .tree
                .spawn_child(
                    ui.root,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
                )
                .unwrap();
            ui.tree.set_focus(Some(node));
            let mut v = EditorView::from_text("|");
            v.attach_input(TextTargetStamp::new(
                9,
                1,
                ui.tree.seat_stamp(SeatId::PRIMARY),
            ));
            v.set_selection(SelectionSet::from_ranges(
                [SelectionRange::caret(0), SelectionRange::caret(1)],
                primary,
                v.rope(),
            ));
            v.start_completion(CompletionSession::new(
                vec![CompletionItem::snippet("demo", "${1:x}$0")],
                "",
            ));
            v.commit_completion_with_outcome(1).unwrap();
            let mut bridge = TextSurfaceHostBridge::new(node);
            bridge.mount(&mut ui.tree);
            bridge.sync_focus(&mut ui.tree, ui.root, &mut v);
            let mut app = LinkedApp(v, bridge, false);
            app.sync_custom_ime(SURFACE, &mut ui, &mut text);
            (ui, text, app, node)
        }
        pub(in crate::session::window::ime) fn hosted_linked_editor()
        -> (HostedSurface, TextLayoutCache, LinkedApp, NodeId) {
            use fret_core::text::TextInputTarget;
            use fret_editor::{
                CompletionItem, CompletionSession, EditorStore, EditorView, HostSettlementDecision,
                SettlementMode, TransactionOutcome,
            };
            let (mut ui, mut cache, mut app, node) = linked_editor(0);
            let surface = crate::SurfaceId::ROOT;
            let mut store = EditorStore::new();
            let d = store.open_document("", SettlementMode::HostSettled);
            let key = store.open_view(d).unwrap();
            let mut view =
                EditorView::from_store(std::rc::Rc::new(std::cell::RefCell::new(store)), key)
                    .unwrap();
            view.attach_input(app.0.input_status().stamp().target);
            view.start_completion(CompletionSession::new(
                vec![CompletionItem::snippet("x", "${1:x}|$1$0")],
                "",
            ));
            let TransactionOutcome::Proposed(p) = view.commit_completion_with_outcome(1).unwrap()
            else {
                panic!()
            };
            view.settle_host_proposal(
                p.proposal_id(),
                HostSettlementDecision::Applied {
                    canonical: p.changes().clone(),
                    revision: 1,
                },
            )
            .unwrap();
            app.0 = view;
            app.sync_custom_ime(surface, &mut ui, &mut cache);
            (ui, cache, app, node)
        }
    }
    #[cfg(target_os = "windows")]
    pub(super) use linked::LinkedApp;
    pub(super) use linked::{hosted_linked_editor, linked_editor};

    fn editors() -> (HostedSurface, TextLayoutCache, [NodeId; 2]) {
        editors_with_text("first")
    }

    pub(super) fn editors_with_text(first: &str) -> (HostedSurface, TextLayoutCache, [NodeId; 2]) {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let editors = [first, "second"].map(|label| {
            let editor = tree
                .spawn_child(
                    root,
                    NodeKind::Text(label.into()),
                    NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
                )
                .unwrap();
            tree.set_text_input(editor, Some(Default::default()));
            editor
        });
        tree.set_focus(Some(editors[0]));
        let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let mut text = TextLayoutCache::new();
        assert!(text.register_font_bytes(ttf_noto_sans::REGULAR) > 0);
        ui.layout(
            SurfaceCoordinates::new([240, 80], 1.0, 1.0).surface(),
            &mut text,
        )
        .unwrap();
        (ui, text, editors)
    }

    fn settle(
        cache: &mut ImeCache,
        ui: &HostedSurface,
        text: &mut TextLayoutCache,
    ) -> Vec<ImeUpdate> {
        let platform = FakeWindow::default();
        cache.settle_target(
            Some((SURFACE, ui)),
            ui.tree.ime_query(ui.root, text),
            SurfaceCoordinates::new([240, 80], 1.0, 1.0).mapping(),
            &platform,
        );
        platform.ime.into_inner()
    }

    fn enable(cache: &mut ImeCache, ui: &mut HostedSurface) -> ImeSessionStamp {
        let stamp = cache.admit_event(SURFACE, ui, &Ime::Enabled).unwrap();
        builtin::resume(ui, stamp.occupant.node);
        stamp
    }

    #[test]
    fn continuing_mark_does_not_claim_a_second_confirm_press() {
        fn exercise(
            mut ui: HostedSurface,
            mut text: TextLayoutCache,
            mut app: impl crate::session::HostApp,
        ) {
            let mut cache = ImeCache::default();
            cache.settle_target(
                Some((SURFACE, &ui)),
                ime_query_for(&ui, &mut text),
                SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
                &FakeWindow::default(),
            );
            let first = enable(&mut cache, &mut ui);
            let now = Instant::now();
            let stroke = fret_core::KeyStroke::logical(KeyCode::Enter, Default::default());
            let down = InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false,
            };
            let up = InputEvent::KeyUp { stroke };
            let target = cache.target.unwrap();
            for (phase, packet, continuing) in [
                (
                    ImeWindowEvent::Preedit,
                    Ime::Preedit("n".into(), None),
                    false,
                ),
                (
                    ImeWindowEvent::Preedit,
                    Ime::Preedit("ni".into(), None),
                    true,
                ),
                (ImeWindowEvent::Commit, Ime::Commit("你".into()), true),
            ] {
                cache
                    .confirm_keys
                    .observe_phase(target, phase, continuing, now, false);
                let stamp = cache.stamp(SURFACE, &ui).unwrap();
                stamp
                    .apply_ime_input(
                        &mut ui,
                        &mut app,
                        &mut text,
                        &ime_input(packet).unwrap(),
                        &[],
                    )
                    .unwrap();
                if stamp == first {
                    assert_eq!(
                        cache.owns_key(SURFACE, &mut ui, &down, now),
                        target.owner.is_custom()
                    );
                    assert_eq!(cache.confirm_keys.confirmed, Some(target));
                }
            }
            assert_eq!(
                cache.owns_key(SURFACE, &mut ui, &up, now),
                target.owner.is_custom()
            );
            assert!(!cache.owns_key(SURFACE, &mut ui, &down, now));
        }
        let (ui, text, _) = editors_with_text("");
        exercise(ui, text, ());
        let (ui, text, app, _) = linked_editor(0);
        exercise(ui, text, app);
    }

    #[test]
    fn builtin_handoff_precedes_delayed_commit_only_once() {
        for ranged in [true, false] {
            for key in [KeyCode::Enter, KeyCode::NumpadEnter] {
                let (mut ui, mut text, [node, _]) = editors_with_text("abc");
                let mut cache = ImeCache::default();
                settle(&mut cache, &ui, &mut text);
                enable(&mut cache, &mut ui);
                let target = cache.target.unwrap();
                let now = Instant::now();
                for value in ["n", ""] {
                    let event = ime_input(Ime::Preedit(value.into(), None)).unwrap();
                    cache
                        .stamp(SURFACE, &ui)
                        .unwrap()
                        .apply_ime_input(&mut ui, &mut (), &mut text, &event, &[])
                        .unwrap();
                }
                assert!(ui.tree.text_commit_is_ime(node));
                cache.confirm_keys.observe_phase(
                    target,
                    ImeWindowEvent::EmptyPreedit,
                    true,
                    now,
                    false,
                );
                let stroke = fret_core::KeyStroke::logical(key, Default::default());
                let down = InputEvent::KeyDown {
                    stroke: stroke.clone(),
                    repeat: false,
                };
                assert!(cache.owns_key(SURFACE, &mut ui, &down, now));
                assert!(cache.owns_key(SURFACE, &mut ui, &InputEvent::KeyUp { stroke }, now));
                let stamp = cache.stamp(SURFACE, &ui).unwrap();
                if ranged {
                    stamp
                        .with_text_input_target(&mut ui, &mut (), &mut text, |p| {
                            Some((
                                TextInputRequest::replace_range(
                                    p.input_stamp(),
                                    Utf16Range::new(3, 3),
                                    "字",
                                    Some([4; 2]),
                                ),
                                (),
                            ))
                        })
                        .unwrap();
                } else {
                    stamp
                        .apply_ime_input(
                            &mut ui,
                            &mut (),
                            &mut text,
                            &InputEvent::TextCommit("字".into()),
                            &[],
                        )
                        .unwrap();
                }
                assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "abc字");
                let later = now + Duration::from_millis(30);
                cache.confirm_keys.observe_phase(
                    target,
                    ImeWindowEvent::Commit,
                    true,
                    later,
                    false,
                );
                assert!(!cache.owns_key(SURFACE, &mut ui, &down, later));
                assert!(!ui.tree.ime_owns_input(ui.root, &down));
                assert!(!ui.ime_owns_input(&down));
                assert!(!surface_input(&mut ui, &down, |_| None).ime_owned);
            }
        }
    }

    pub(super) struct Gutter;
    impl fret_editor::GutterColumn for Gutter {
        fn width(&self, _: &fret_editor::PreparedViewportSnapshot) -> f32 {
            12.
        }
        fn paint(
            &self,
            _: &fret_editor::PreparedViewportSnapshot,
            _: fret_render::Rect,
            _: &mut fret_editor::EditorPaintContext<'_>,
        ) {
        }
    }

    #[test]
    fn relayout_recaptures_the_written_mark_for_discard() {
        let (mut ui, mut text, mut app, _) = linked_editor(0);
        app.0.add_gutter_column(Gutter);
        app.0
            .ime_begin_or_update(fret_editor::ActivePreedit::new(0, "a", 1..1))
            .unwrap();
        app.sync_custom_ime(SURFACE, &mut ui, &mut text);
        let first = WrittenInput::current(&ui).unwrap();
        app.sync_custom_ime(SURFACE, &mut ui, &mut text);
        let second = first.recapture(&ui).unwrap();
        assert_ne!(first.stamp.geometry, second.stamp.geometry);
        first.discard_mark(&mut ui);
        app.sync_custom_ime(SURFACE, &mut ui, &mut text);
        assert!(!app.0.has_composition());
    }

    #[test]
    fn retired_mark_guard_leaves_a_newer_composition_intact() {
        let (mut ui, mut text, [node, _]) = editors_with_text("");
        let mut cache = ImeCache::default();
        settle(&mut cache, &ui, &mut text);
        enable(&mut cache, &mut ui);
        let mut mark = |ui: &mut HostedSurface, value: &str| {
            let event = ime_input(Ime::Preedit(value.into(), None)).unwrap();
            cache
                .stamp(SURFACE, ui)
                .unwrap()
                .apply_ime_input(ui, &mut (), &mut text, &event, &[])
                .unwrap();
            WrittenInput::current(ui).unwrap()
        };
        let previous = mark(&mut ui, "a");
        let live = mark(&mut ui, "ab");
        previous.discard_mark(&mut ui);
        assert_eq!(WrittenInput::current(&ui), Some(live));
        assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "ab");
    }

    #[test]
    fn confirm_handoff_covers_one_physical_press_on_both_targets() {
        fn exercise(
            mut ui: HostedSurface,
            mut text: TextLayoutCache,
            mut app: impl crate::session::HostApp,
        ) {
            let mut cache = ImeCache::default();
            cache.settle_target(
                Some((SURFACE, &ui)),
                ime_query_for(&ui, &mut text),
                SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
                &FakeWindow::default(),
            );
            let stamp = enable(&mut cache, &mut ui);
            let mark = ime_input(Ime::Preedit("拼".into(), None)).unwrap();
            assert_eq!(
                stamp.apply_ime_input(&mut ui, &mut app, &mut text, &mark, &[]),
                Some(TextInputOutcome::Applied)
            );
            let stamp = cache.stamp(SURFACE, &ui).unwrap();
            let event = InputEvent::TextCommit("文".into());
            assert_eq!(
                stamp.apply_ime_input(&mut ui, &mut app, &mut text, &event, &[]),
                Some(TextInputOutcome::Applied)
            );
            let target = ImeTarget::current(SURFACE, &ui).unwrap();
            let now = Instant::now();
            for key in [KeyCode::Enter, KeyCode::NumpadEnter, KeyCode::Escape] {
                let stroke = fret_core::KeyStroke::logical(key, Default::default());
                let down = |repeat| InputEvent::KeyDown {
                    stroke: stroke.clone(),
                    repeat,
                };
                let up = InputEvent::KeyUp {
                    stroke: stroke.clone(),
                };
                let other = InputEvent::KeyUp {
                    stroke: fret_core::KeyStroke::logical(KeyCode::Tab, Default::default()),
                };
                for eaten in [false, true] {
                    cache.confirm_keys.observe_phase(
                        target,
                        ImeWindowEvent::Commit,
                        true,
                        now,
                        eaten,
                    );
                    if eaten {
                        builtin::finish_key_sequence(&mut ui);
                    }
                    assert_eq!(cache.owns_key(SURFACE, &mut ui, &down(false), now), !eaten);
                    assert!(!cache.owns_key(SURFACE, &mut ui, &other, now));
                    let late = now + Duration::from_secs(1);
                    assert_eq!(cache.owns_key(SURFACE, &mut ui, &down(true), late), !eaten);
                    assert_eq!(cache.owns_key(SURFACE, &mut ui, &up, late), !eaten);
                    assert!(!cache.owns_key(SURFACE, &mut ui, &down(false), late));
                    assert!(!ui.ime_owns_input(&down(false)));
                }
            }
        }
        let (ui, text, _) = editors_with_text("x|x");
        exercise(ui, text, ());
        let (ui, text, app, _) = linked_editor(0);
        exercise(ui, text, app);
    }

    #[test]
    fn native_clause_runs_are_scoped_to_the_focused_mark() {
        use fret_core::text::{PreeditClause, PreeditClauseStyle, TextDecorationStyle};
        let (mut ui, mut text, [editor, other]) = editors();
        let mut cache = ImeCache::default();
        settle(&mut cache, &ui, &mut text);
        let stamp = enable(&mut cache, &mut ui);
        let preedit = ime_input(Ime::Preedit("文😀".into(), None)).unwrap();
        let runs = [PreeditClause::new(
            Utf16Range::new(1, 3),
            PreeditClauseStyle::TargetSelected,
            TextDecorationStyle::Solid,
        )];
        assert_eq!(
            stamp.apply_ime_input(&mut ui, &mut (), &mut text, &preedit, &runs),
            Some(TextInputOutcome::Applied)
        );
        assert_eq!(ui.native_preedit_clauses(editor), runs);
        assert!(ui.native_preedit_clauses(other).is_empty());
        ui.tree.set_focus(Some(other));
        assert!(ui.native_preedit_clauses(editor).is_empty());
    }

    #[test]
    fn monitor_changes_republish_the_caret_without_retiring_preedit() {
        let (mut ui, mut text, [editor, _]) = editors();
        let mut cache = ImeCache::default();
        settle(&mut cache, &ui, &mut text);
        let stamp = enable(&mut cache, &mut ui);
        let event = Ime::Preedit("draft".into(), None);
        assert_eq!(cache.admit_event(SURFACE, &ui, &event), Some(stamp));
        assert!(surface_input(&mut ui, &ime_input(event).unwrap(), |_| None).consumed);
        #[cfg(target_os = "linux")]
        {
            cache
                .linux_input(stamp, Ime::Preedit("draft".into(), None))
                .unwrap();
            assert!(cache.accept_linux_revision(stamp, &ui));
        }
        let marked = ui.tree.marked_range_utf16(editor).unwrap();
        ui.layout(
            SurfaceCoordinates::new([240, 80], 1.0, 1.0).surface(),
            &mut text,
        )
        .unwrap();
        settle(&mut cache, &ui, &mut text);
        // Preedit changes the document revision before any monitor move.
        let composing = cache.stamp(SURFACE, &ui).unwrap();
        assert_eq!(composing.ime_session_epoch, stamp.ime_session_epoch);
        let rect = ui
            .tree
            .ime_query(ui.root, &mut text)
            .unwrap()
            .ime_anchor_rect();
        // First keep logical geometry fixed. Then compensate zoom to keep
        // physical pixels fixed, so only the cached DPI can trigger an update.
        for (dpi, zoom) in [
            (1.5, 1.0),
            (2.0, 1.0),
            (1.25, 1.0),
            (1.0, 1.0),
            (1.5, 1.0 / 1.5),
            (2.0, 0.5),
            (1.25, 0.8),
        ] {
            let platform = FakeWindow::default();
            let mapping = SurfaceCoordinates::new([480, 160], dpi, zoom).mapping();
            for repeated in [false, true] {
                cache.settle_target(
                    Some((SURFACE, &ui)),
                    ui.tree.ime_query(ui.root, &mut text),
                    mapping,
                    &platform,
                );
                let updates = platform.ime.take();
                if repeated {
                    assert!(updates.is_empty());
                } else {
                    let [ImeUpdate::CursorArea(area)] = updates.as_slice() else {
                        panic!("{updates:?}")
                    };
                    for (actual, logical) in
                        area.iter().zip([rect.x, rect.y, rect.width, rect.height])
                    {
                        assert!((actual - f64::from(logical) * zoom).abs() < 0.001);
                    }
                }
                assert_eq!(cache.stamp(SURFACE, &ui), Some(composing));
                assert_eq!(ui.tree.marked_range_utf16(editor).unwrap(), marked);
            }
        }
    }

    #[test]
    fn disabled_native_context_admits_only_one_trailing_commit() {
        let (mut ui, mut text, [editor, _]) = editors();
        let mut cache = ImeCache::default();
        settle(&mut cache, &ui, &mut text);
        enable(&mut cache, &mut ui);
        assert!(ui.tree.marked_range_utf16(editor).is_none());
        assert!(cache.admit_event(SURFACE, &ui, &Ime::Disabled).is_some());
        cache.disable_editor(cache.target.unwrap(), &mut ui, std::env::consts::OS);
        assert!(
            cache
                .admit_event(SURFACE, &ui, &Ime::Preedit(String::new(), None))
                .is_none()
        );
        assert!(
            cache
                .admit_event(SURFACE, &ui, &Ime::Commit("first".into()))
                .is_some()
        );
        assert!(
            cache
                .admit_event(SURFACE, &ui, &Ime::Commit("duplicate".into()))
                .is_none()
        );
        assert!(
            cache
                .admit_event(SURFACE, &ui, &Ime::Preedit("reopen".into(), None))
                .is_some()
        );
        assert!(
            cache
                .admit_event(SURFACE, &ui, &Ime::Commit("next".into()))
                .is_some()
        );
    }

    #[test]
    fn document_coverage_depends_on_publication_not_owner_kind() {
        let (ui, _, _) = editors();
        for (origin, clipped, full) in [(0, false, true), (1, false, false), (0, true, true)] {
            let mut p = ImePublication::fixture(ui.root, Default::default(), origin, "ab", [1, 1]);
            p.projection = p
                .projection
                .with_geometry(Default::default(), None, clipped);
            assert_eq!(p.projection.covers_document(), full);
        }
    }

    pub(super) fn exercise_public_deletes(
        mut delete: impl FnMut(
            ImeCache,
            &mut HostedSurface,
            &mut linked::LinkedApp,
            &mut TextLayoutCache,
            usize,
        ) -> bool,
    ) {
        use fret_core::text::TextInputTarget;
        use fret_editor::{EditorView, SelectionRange, SelectionSet};
        for (prefix, value, selection, before, expected, post) in [
            (0, "abcd", [1, 2], 1, "bcd", [0, 1]),
            (0, "abcd", [2, 1], 1, "bcd", [1, 0]),
            (0, "值🚀|值🚀", [7, 7], 4, "值|值🚀", [1, 1]),
            (400, "abcd", [1, 2], 1, "bcd", [400, 401]),
        ] {
            let (mut ui, mut text, mut app, _) = linked_editor(0);
            let target = app.0.input_status().stamp().target;
            let padding = "x".repeat(prefix);
            app.0 = EditorView::from_text(&format!("{padding}{value}"));
            app.0.attach_input(target);
            let mut config = app.0.config().clone();
            config.projection.max_window_bytes = value.len();
            app.0.set_config(config);
            app.0
                .set_selection(SelectionSet::single(SelectionRange::new(
                    prefix + selection[0],
                    prefix + selection[1],
                )));
            app.sync_custom_ime(SURFACE, &mut ui, &mut text);
            let p = ui.custom_ime().unwrap();
            let source = p.input_stamp();
            assert_ne!(source.geometry, Default::default());
            assert_eq!(p.projection.window_origin_utf16(), prefix);
            let mut cache = ImeCache::default();
            let platform = FakeWindow::default();
            let target = ImeTarget::current(SURFACE, &ui);
            let query = ime_query_for(&ui, &mut text);
            let mapping = SurfaceCoordinates::new([240, 80], 1., 1.).mapping();
            #[cfg(target_os = "linux")]
            cache.settle_linux(Some((SURFACE, &ui)), target, query, mapping, &platform);
            #[cfg(not(target_os = "linux"))]
            {
                assert!(target.is_some());
                cache.settle_target(Some((SURFACE, &ui)), query, mapping, &platform);
            }
            enable(&mut cache, &mut ui);
            assert!(delete(cache, &mut ui, &mut app, &mut text, before));
            assert_eq!(app.0.rope().to_string(), format!("{padding}{expected}"));
            let p = ui.custom_ime().unwrap();
            assert_ne!(p.input_stamp().content.doc_rev, source.content.doc_rev);
            assert_eq!(p.projection.selection_utf16(), post);
        }
    }
    use crate::TextSurfaceHostBridge;

    use crate::session::HostApp;
    use fret_rich_doc::{Block, BlockKind, DocPoint, DocumentId, RichDocument};
    use fret_rich_editor::RichEditorView;
    pub(super) struct RichApp(pub RichEditorView, TextSurfaceHostBridge);
    impl HostApp for RichApp {
        fn custom_text_input(
            &mut self,
            _: SurfaceId,
            _: &mut HostedSurface,
            node: NodeId,
            request: TextInputRequest,
        ) -> Result<TextInputOutcome, fret_core::text::TextInputError> {
            assert_eq!(node, self.1.node());
            self.1.apply_input(&mut self.0, request)
        }
        fn sync_custom_ime(
            &mut self,
            _: SurfaceId,
            ui: &mut HostedSurface,
            cache: &mut TextLayoutCache,
        ) {
            self.0
                .prepare_frame(fret_render::Rect::new(0., 0., 240., 80.), cache);
            self.1.sync_ime(ui, &mut self.0, (0., 0.));
        }
    }
    pub(super) fn rich_editor() -> (HostedSurface, TextLayoutCache, RichApp) {
        let (mut ui, mut text, _) = editors_with_text("");
        let node = ui
            .tree
            .spawn_child(
                ui.root,
                NodeKind::Box,
                NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
            )
            .unwrap();
        ui.tree.set_focus(Some(node));
        let doc = RichDocument::new(
            DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            vec![Block::new(BlockKind::Paragraph, "abtail")],
        )
        .unwrap();
        let block = doc.state().editable_at(0).unwrap().id();
        let mut app = RichApp(
            RichEditorView::new(doc, Default::default(), Default::default()),
            TextSurfaceHostBridge::new(node),
        );
        app.1.mount(&mut ui.tree);
        ui.layout(
            SurfaceCoordinates::new([240, 80], 1.0, 1.0).surface(),
            &mut text,
        )
        .unwrap();
        app.0.attach_input(TextTargetStamp::new(
            9,
            1,
            ui.tree.seat_stamp(SeatId::PRIMARY),
        ));
        app.1.sync_focus(&mut ui.tree, ui.root, &mut app.0);
        let p = DocPoint::new(block, 2);
        app.0.set_selection(p, p).unwrap();
        let id = SurfaceId::ROOT;
        app.sync_custom_ime(id, &mut ui, &mut text);
        (ui, text, app)
    }
    #[test]
    fn standalone_native_cancel_drains_only_at_batch_end() {
        let (mut ui, mut text, mut app) = rich_editor();
        let mut cache = ImeCache::default();
        cache.settle_target(
            Some((SURFACE, &ui)),
            ime_query_for(&ui, &mut text),
            SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
            &FakeWindow::default(),
        );
        let stamp = cache.admit_event(SURFACE, &ui, &Ime::Enabled).unwrap();
        stamp
            .apply_ime_input(
                &mut ui,
                &mut app,
                &mut text,
                &InputEvent::ImePreedit {
                    text: "x".into(),
                    selection_utf16: None,
                },
                &[],
            )
            .unwrap();
        let block = app.0.selection().unwrap()[0].block();
        app.0
            .queue_or_apply_stream_steps(vec![fret_rich_doc::Step::text(block, 6..6, "!")])
            .unwrap();
        let stamp = cache.stamp(SURFACE, &ui).unwrap();
        let expected = app.0.input_status().stamp();
        stamp
            .apply_request(
                &mut ui,
                &mut app,
                &mut text,
                TextInputRequest::CancelComposition { expected },
            )
            .unwrap();
        assert_eq!(app.0.state().revision(), expected.content.doc_rev);
        assert!(cache.finish_custom_batch(SURFACE, &mut ui, &mut app, &mut text));
        assert_eq!(ui.custom_ime().unwrap().surrounding_text(), "abtail!");
        assert!(app.0.bounds_for_range(Utf16Range::new(0, 2)).is_ok());
        #[cfg(target_os = "macos")]
        assert!(!ui.custom_ime().unwrap().geometry.is_empty());
        assert!(!cache.finish_custom_batch(SURFACE, &mut ui, &mut app, &mut text));
    }

    #[test]
    fn host_discard_and_revoke_flush_queued_stream_steps() {
        let (mut ui, mut text, mut app) = rich_editor();
        let mut cache = ImeCache::default();
        cache.settle_target(
            Some((SURFACE, &ui)),
            ime_query_for(&ui, &mut text),
            SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
            &FakeWindow::default(),
        );
        let stamp = cache.admit_event(SURFACE, &ui, &Ime::Enabled).unwrap();
        stamp
            .apply_ime_input(
                &mut ui,
                &mut app,
                &mut text,
                &InputEvent::ImePreedit {
                    text: "x".into(),
                    selection_utf16: None,
                },
                &[],
            )
            .unwrap();
        let block = app.0.selection().unwrap()[0].block();
        app.0
            .queue_or_apply_stream_steps(vec![fret_rich_doc::Step::text(block, 6..6, "!")])
            .unwrap();
        // Host-initiated discard (e.g. Escape) must cancel composition and flush buffered stream.
        let node = ui.custom_ime().unwrap().node();
        ui.request_custom_ime_discard(node);
        app.sync_custom_ime(SURFACE, &mut ui, &mut text);
        app.sync_custom_ime(SURFACE, &mut ui, &mut text);
        assert!(!app.0.is_composing());
        assert_eq!(ui.custom_ime().unwrap().surrounding_text(), "abtail!");
        assert!(app.0.bounds_for_range(Utf16Range::new(0, 2)).is_ok());
        #[cfg(target_os = "macos")]
        assert!(!ui.custom_ime().unwrap().geometry.is_empty());

        // AwaitingCommit discard without queued stream steps must still recapture macOS geometry.
        {
            let (mut ui, mut text, mut app) = rich_editor();
            let mut cache = ImeCache::default();
            cache.settle_target(
                Some((SURFACE, &ui)),
                ime_query_for(&ui, &mut text),
                SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
                &FakeWindow::default(),
            );
            let stamp = cache.admit_event(SURFACE, &ui, &Ime::Enabled).unwrap();
            stamp
                .apply_ime_input(
                    &mut ui,
                    &mut app,
                    &mut text,
                    &InputEvent::ImePreedit {
                        text: "y".into(),
                        selection_utf16: None,
                    },
                    &[],
                )
                .unwrap();
            let expected = app.0.input_status().stamp();
            cache
                .stamp(SURFACE, &ui)
                .unwrap()
                .apply_request(
                    &mut ui,
                    &mut app,
                    &mut text,
                    TextInputRequest::ClearMarkedText { expected },
                )
                .unwrap();
            let node = ui.custom_ime().unwrap().node();
            ui.request_custom_ime_discard(node);
            app.sync_custom_ime(SURFACE, &mut ui, &mut text);
            app.sync_custom_ime(SURFACE, &mut ui, &mut text);
            assert!(!app.0.is_composing());
            #[cfg(target_os = "macos")]
            assert!(!ui.custom_ime().unwrap().geometry.is_empty());
        }

        // Focus loss via bridge.sync_focus must cancel composition and flush queued stream steps.
        {
            let (mut ui, mut text, mut app) = rich_editor();
            let mut cache = ImeCache::default();
            cache.settle_target(
                Some((SURFACE, &ui)),
                ime_query_for(&ui, &mut text),
                SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
                &FakeWindow::default(),
            );
            let stamp = cache.admit_event(SURFACE, &ui, &Ime::Enabled).unwrap();
            stamp
                .apply_ime_input(
                    &mut ui,
                    &mut app,
                    &mut text,
                    &InputEvent::ImePreedit {
                        text: "z".into(),
                        selection_utf16: None,
                    },
                    &[],
                )
                .unwrap();
            let block = app.0.selection().unwrap()[0].block();
            let len = app.0.state().block_by_id(block).unwrap().end();
            app.0
                .queue_or_apply_stream_steps(vec![fret_rich_doc::Step::text(block, len..len, "?")])
                .unwrap();
            ui.tree.set_focus(None);
            app.1.sync_focus(&mut ui.tree, ui.root, &mut app.0);
            assert!(!app.0.is_composing());
            assert_eq!(app.0.state().block_by_id(block).unwrap().text(), "abtail?");
        }
    }
    #[test]
    fn wayland_rich_editor_delete_and_dependent_commit_precede_stream_flush() {
        use fret_rich_doc::Step;
        let (mut ui, mut text, mut app) = rich_editor();
        let block = app.0.selection().unwrap()[0].block();
        let id = SurfaceId::ROOT;
        let mut cache = ImeCache::default();
        cache.settle_target(
            Some((id, &ui)),
            ime_query_for(&ui, &mut text),
            SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
            &FakeWindow::default(),
        );
        let initial = cache.admit_event(id, &ui, &Ime::Enabled).unwrap();
        #[cfg(target_os = "linux")]
        cache.linux_input(initial, Ime::Enabled);
        assert_eq!(cache.surrounding.as_ref().unwrap().selection, [2; 2]);
        assert_eq!(initial.committed_window(&ui).unwrap().0, "abtail");
        let dispatch = |cache: &mut ImeCache,
                        ui: &mut HostedSurface,
                        app: &mut RichApp,
                        text: &mut TextLayoutCache,
                        event| {
            let stamp = cache.stamp(id, ui).unwrap();
            #[cfg(target_os = "linux")]
            let packet = cache.linux_input(stamp, event).unwrap();
            #[cfg(not(target_os = "linux"))]
            let packet = ime_input(event).unwrap();
            let (outcome, ()) = stamp
                .with_text_input_target(ui, app, text, |p| {
                    Some((crate::text_surface::ime_request(p, &packet)?, ()))
                })
                .unwrap();
            assert_eq!(outcome, TextInputOutcome::Applied);
            #[cfg(target_os = "linux")]
            assert!(cache.accept_linux_revision(stamp, ui));
            #[cfg(not(target_os = "linux"))]
            if app.0.is_composing() {
                cache.advance_surrounding(stamp, cache.stamp(id, ui).unwrap());
            }
        };
        dispatch(
            &mut cache,
            &mut ui,
            &mut app,
            &mut text,
            Ime::Preedit("x".into(), None),
        );
        assert!(app.0.is_composing());
        app.0
            .queue_or_apply_stream_steps(vec![
                Step::text(block, 6..6, "!"),
                Step::text(block, 7..7, "?"),
            ])
            .unwrap();
        let rev = app.0.state().revision();
        #[cfg(not(target_os = "linux"))]
        let result = {
            let stamp = cache.surrounding.as_ref().unwrap().stamp;
            assert_eq!(Some(stamp), cache.stamp(id, &ui));
            let admitted = cache
                .prepare_linux_delete(stamp, &mut ui, &mut app, &mut text, true)
                .ok()
                .unwrap();
            cache
                .delete_verified_surrounding(&mut ui, &mut app, &mut text, admitted, [1, 0])
                .unwrap()
        };
        #[cfg(target_os = "linux")]
        let result = cache
            .delete_published_surrounding(id, &mut ui, &mut app, &mut text, 1, 0)
            .unwrap();
        assert!(result.shadow_valid);
        assert!(!app.0.is_composing());
        assert_eq!(app.0.state().revision(), rev + 1);
        assert_eq!(app.0.state().block_by_id(block).unwrap().text(), "atail");
        #[cfg(target_os = "linux")]
        assert!(cache.accept_linux_revision(cache.linux.stamp().unwrap(), &ui));
        dispatch(
            &mut cache,
            &mut ui,
            &mut app,
            &mut text,
            Ime::Commit("OK".into()),
        );
        assert_eq!(app.0.state().block_by_id(block).unwrap().text(), "aOKtail");
        #[cfg(target_os = "linux")]
        assert!(!cache.finish_linux_batch(Some(&mut ui), &mut app, &mut text));
        assert!(cache.finish_custom_batch(id, &mut ui, &mut app, &mut text));
        assert_eq!(app.0.take_stream_error(), None);
        assert_eq!(app.0.state().revision(), rev + 3);
        assert_eq!(
            app.0.state().block_by_id(block).unwrap().text(),
            "aOKtail!?"
        );
    }

    #[test]
    fn wayland_delete_uses_pre_edit_boundaries_origin_direction_and_geometry() {
        exercise_public_deletes(|mut cache, ui, app, text, before| {
            cache
                .delete_published_surrounding(SURFACE, ui, app, text, before, 0)
                .is_some_and(|result| result.shadow_valid)
        });
    }

    #[test]
    fn surrounding_delete_preserves_delivery_but_fences_a_rewritten_caret() {
        use fret_editor::{EditorView, SelectionSet};

        struct MoveCaret(linked::LinkedApp);
        impl HostApp for MoveCaret {
            fn custom_text_input(
                &mut self,
                id: SurfaceId,
                ui: &mut HostedSurface,
                node: NodeId,
                request: TextInputRequest,
            ) -> Result<TextInputOutcome, fret_core::text::TextInputError> {
                let result = self.0.custom_text_input(id, ui, node, request)?;
                self.0.0.set_selection(SelectionSet::caret(0));
                Ok(result)
            }
            fn sync_custom_ime(
                &mut self,
                id: SurfaceId,
                ui: &mut HostedSurface,
                text: &mut TextLayoutCache,
            ) {
                self.0.sync_custom_ime(id, ui, text);
            }
        }

        let (mut ui, mut text, mut app, _) = linked_editor(0);
        let target = app.0.input_status().stamp().target;
        app.0 = EditorView::from_text("abc");
        app.0.attach_input(target);
        app.0.set_selection(SelectionSet::caret(3));
        app.sync_custom_ime(SURFACE, &mut ui, &mut text);
        let mut cache = ImeCache::default();
        let platform = FakeWindow::default();
        let publish = |cache: &mut ImeCache, ui: &HostedSurface, text: &mut TextLayoutCache| {
            cache.settle_target(
                Some((SURFACE, ui)),
                ime_query_for(ui, text),
                SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
                &platform,
            );
        };
        publish(&mut cache, &ui, &mut text);
        enable(&mut cache, &mut ui);
        let mut app = MoveCaret(app);
        let result = cache
            .delete_published_surrounding(SURFACE, &mut ui, &mut app, &mut text, 1, 0)
            .unwrap();
        assert_eq!(result.outcome, TextInputOutcome::Applied);
        assert!(!result.shadow_valid);
        assert!(cache.surrounding.is_none());
        assert_eq!(app.0.0.rope(), "ab");
        publish(&mut cache, &ui, &mut text);
        assert_eq!(cache.surrounding.as_ref().unwrap().selection, [0; 2]);
        #[cfg(target_os = "linux")]
        {
            let next = cache.stamp(SURFACE, &ui).unwrap();
            assert!(
                cache
                    .linux_input(next, Ime::Commit("late".into()))
                    .is_none()
            );
            assert_eq!(cache.linux.committed_surrounding(), Some(("ab", [0; 2])));
        }
    }

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    #[test]
    fn native_mark_matches_only_the_preedit_inside_a_joined_crlf() {
        use fret_editor::{EditorView, SelectionRange, SelectionSet};
        for (source, caret, value, visible) in
            [("a\rb", 2, "\n🌏", "\r\n🌏"), ("a\nb", 1, "🌏\r", "🌏\r\n")]
        {
            let (mut ui, mut text, mut app, _) = linked_editor(0);
            let target = app.0.input_status().stamp().target;
            app.0 = EditorView::from_text(source);
            app.0.attach_input(target);
            app.0
                .set_selection(SelectionSet::single(SelectionRange::caret(caret)));
            app.sync_custom_ime(SURFACE, &mut ui, &mut text);
            let mut cache = ImeCache::default();
            cache.settle_target(
                Some((SURFACE, &ui)),
                ime_query_for(&ui, &mut text),
                SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
                &FakeWindow::default(),
            );
            let stamp = enable(&mut cache, &mut ui);
            let event = ime_input(Ime::Preedit(value.into(), None)).unwrap();
            stamp
                .apply_ime_input(&mut ui, &mut app, &mut text, &event, &[])
                .unwrap();
            let snapshot = ui.custom_ime().unwrap();
            assert_eq!(snapshot.projection.marked_text(), Some(visible));
            assert!(mark_matches(snapshot, value));
            assert!(!mark_matches(snapshot, visible));
            assert!(!mark_matches(snapshot, "🌏"));
        }
    }

    #[test]
    fn surrounding_delete_requires_proof_at_the_right_window_edge() {
        use fret_editor::{
            ChangeSet, EditorStore, EditorView, SelectionRange, SelectionSet, SettlementMode,
            TextEdit, TransactionRejection, TransactionRewrite, TransactionRewriter,
            TransactionView,
        };
        struct ReplaceLast(SelectionRange);
        impl TransactionRewriter for ReplaceLast {
            fn rewrite(
                &self,
                _: &TransactionView<'_>,
            ) -> Result<Option<TransactionRewrite>, TransactionRejection> {
                let changes = ChangeSet::from_edits(5, [TextEdit::replace(4, 5, "Z")]).unwrap();
                Ok(Some(
                    TransactionRewrite::new(changes).with_selection(SelectionSet::single(self.0)),
                ))
            }
        }
        for selection in [SelectionRange::new(3, 4), SelectionRange::new(4, 3)] {
            for (source, rewrite, after, expected, valid) in [
                ("xabcd", false, 1, "xabc", true),
                ("xabcd", true, 1, "xabcZ", false),
                ("xabcdeZ", false, 2, "xabcZ", false),
                ("xabcdeZ", false, 1, "xabceZ", true),
            ] {
                let (mut ui, mut text, mut app, _) = linked_editor(0);
                let target = app.0.input_status().stamp().target;
                let mut store = EditorStore::new();
                let doc = store.open_document(source, SettlementMode::Standalone);
                let key = store.open_view(doc).unwrap();
                if rewrite {
                    store.add_rewriter(ReplaceLast(selection));
                }
                app.0 =
                    EditorView::from_store(std::rc::Rc::new(std::cell::RefCell::new(store)), key)
                        .unwrap();
                app.0.attach_input(target);
                let mut config = app.0.config().clone();
                config.projection.max_window_bytes = 4;
                app.0.set_config(config);
                app.0.set_selection(SelectionSet::single(selection));
                app.sync_custom_ime(SURFACE, &mut ui, &mut text);
                let p = &ui.custom_ime().unwrap().projection;
                assert!(!p.covers_document());
                assert_eq!(
                    p.window_origin_byte(),
                    if source == "xabcd" { 1 } else { 2 }
                );
                assert_eq!(p.covers_document_end(), source == "xabcd");
                assert_eq!(
                    p.text(),
                    if p.covers_document_end() {
                        "abcd"
                    } else {
                        "bcde"
                    }
                );
                let mut cache = ImeCache::default();
                cache.settle_target(
                    Some((SURFACE, &ui)),
                    ime_query_for(&ui, &mut text),
                    SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
                    &FakeWindow::default(),
                );
                enable(&mut cache, &mut ui);
                let result = cache
                    .delete_published_surrounding(SURFACE, &mut ui, &mut app, &mut text, 0, after)
                    .unwrap();
                assert_eq!(result.outcome, TextInputOutcome::Applied);
                assert_eq!(app.0.rope(), expected);
                assert_eq!(app.0.selection().primary(), selection);
                assert_eq!(
                    result.shadow_valid, valid,
                    "{source}, rewrite={rewrite}, after={after}"
                );
                #[cfg(target_os = "linux")]
                {
                    let previous = cache.linux.stamp().unwrap();
                    assert!(cache.accept_linux_revision(previous, &ui));
                    let next = cache.stamp(SURFACE, &ui).unwrap();
                    assert_eq!(
                        cache.linux_input(next, Ime::Commit("X".into())).is_some(),
                        valid
                    );
                }
            }
        }
    }

    #[test]
    fn rewritten_delete_with_matching_endpoints_fences_the_dependent_commit() {
        use fret_editor::{
            ChangeSet, EditorStore, EditorView, SelectionRange, SelectionSet, SettlementMode,
            TextEdit, TransactionRejection, TransactionRewrite, TransactionRewriter,
            TransactionView,
        };
        struct DeleteNext;
        impl TransactionRewriter for DeleteNext {
            fn rewrite(
                &self,
                _: &TransactionView<'_>,
            ) -> Result<Option<TransactionRewrite>, TransactionRejection> {
                let changes = ChangeSet::from_edits(4, [TextEdit::delete(2, 3)]).unwrap();
                Ok(Some(TransactionRewrite::new(changes).with_selection(
                    SelectionSet::single(SelectionRange::new(0, 1)),
                )))
            }
        }
        let (mut ui, mut text, mut app, _) = linked_editor(0);
        let target = app.0.input_status().stamp().target;
        let mut store = EditorStore::new();
        let doc = store.open_document("abcd", SettlementMode::Standalone);
        let key = store.open_view(doc).unwrap();
        store.add_rewriter(DeleteNext);
        app.0 =
            EditorView::from_store(std::rc::Rc::new(std::cell::RefCell::new(store)), key).unwrap();
        app.0.attach_input(target);
        app.0
            .set_selection(SelectionSet::single(SelectionRange::new(1, 2)));
        app.sync_custom_ime(SURFACE, &mut ui, &mut text);
        let mut cache = ImeCache::default();
        cache.settle_target(
            Some((SURFACE, &ui)),
            ime_query_for(&ui, &mut text),
            SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
            &FakeWindow::default(),
        );
        enable(&mut cache, &mut ui);
        let result = cache
            .delete_published_surrounding(SURFACE, &mut ui, &mut app, &mut text, 1, 0)
            .unwrap();
        assert_eq!(result.outcome, TextInputOutcome::Applied);
        assert!(!result.shadow_valid);
        assert_eq!(app.0.rope(), "abd");
        assert_eq!(app.0.selection().primary(), SelectionRange::new(0, 1));
        #[cfg(target_os = "linux")]
        {
            // Use current credentials so only the batch fence can reject X.
            let previous = cache.linux.stamp().unwrap();
            assert!(cache.accept_linux_revision(previous, &ui));
            let next = cache.stamp(SURFACE, &ui).unwrap();
            assert!(cache.linux_input(next, Ime::Commit("X".into())).is_none());
            assert!(cache.linux.finish_batch().is_none());
            assert!(cache.linux_input(next, Ime::Commit("Y".into())).is_some());
        }
    }

    #[test]
    fn surrounding_delete_keeps_the_editor_ready_for_the_same_batch_commit() {
        let (mut ui, mut text, [node, _]) = editors_with_text("a🐱");
        let mut cache = ImeCache::default();
        settle(&mut cache, &ui, &mut text);
        enable(&mut cache, &mut ui);
        assert!(
            cache
                .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 4, 0)
                .is_some_and(|result| result.shadow_valid)
        );
        let commit = Ime::Commit("文".into());
        assert!(cache.admit_event(SURFACE, &ui, &commit).is_some());
        assert!(surface_input(&mut ui, &ime_input(commit).unwrap(), |_| None).consumed);
        assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "a文");
    }

    #[test]
    fn surrounding_delete_validates_utf8_and_preserves_the_selection() {
        let (mut ui, mut text, [editor, _]) = editors_with_text("a🐱é中z");
        let mut cache = ImeCache::default();
        assert!(ui.tree.set_text_selection_utf16(editor, [4, 3]));
        assert!(
            settle(&mut cache, &ui, &mut text).contains(&ImeUpdate::Surrounding {
                text: "a🐱é中z".into(),
                cursor: 5,
                anchor: 7,
            })
        );
        assert!(
            cache
                .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 4, 3)
                .is_none()
        );
        enable(&mut cache, &mut ui);
        assert!(
            cache
                .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 1, 3)
                .is_none()
        );
        assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "a🐱é中z");
        assert!(
            cache
                .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 4, 3)
                .is_some_and(|result| result.shadow_valid)
        );
        let edit = ui.tree.text_edit(editor).unwrap();
        assert_eq!(edit.draft(), "aéz");
        assert_eq!(edit.selection(), 1..3);
        assert_eq!(edit.caret(), 1);
        assert!(
            cache
                .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 1, 1)
                .is_none()
        );
    }

    #[test]
    fn surrounding_delete_requires_a_current_published_excerpt_and_idle_composition() {
        let limit = super::super::window_seam::IME_SURROUNDING_MAX_BYTES;
        let label = "é".repeat(limit);
        let (mut ui, mut text, [editor, next]) = editors_with_text(&label);
        let mut cache = ImeCache::default();
        assert!(ui.tree.set_text_selection_utf16(editor, [1, 1]));
        settle(&mut cache, &ui, &mut text);
        enable(&mut cache, &mut ui);
        cache.surrounding = None;
        cache.publish_surrounding(SURFACE, &ui, |_| false);
        assert!(
            cache
                .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 2, 0)
                .is_none()
        );

        cache.publish_surrounding(SURFACE, &ui, |update| {
            let ImeUpdate::Surrounding {
                text,
                cursor,
                anchor,
            } = update
            else {
                panic!("expected surrounding text");
            };
            assert_eq!([cursor, anchor], [2; 2]);
            assert!(text.len() <= limit);
            assert!(text.len() < label.len());
            true
        });
        assert!(
            cache
                .delete_published_surrounding(
                    SURFACE,
                    &mut ui,
                    &mut (),
                    &mut text,
                    0,
                    label.len() - 2
                )
                .is_none()
        );

        assert!(ui.tree.set_text_selection_utf16(editor, [2, 2]));
        assert!(
            cache
                .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 2, 0)
                .is_none()
        );
        cache.publish_surrounding(SURFACE, &ui, |_| true);
        let marked = Ime::Preedit("か".into(), None);
        assert!(cache.admit_event(SURFACE, &ui, &marked).is_some());
        surface_input(&mut ui, &ime_input(marked).unwrap(), |_| None);
        assert!(
            cache
                .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 2, 0)
                .is_none()
        );
        assert!(ui.tree.marked_range_utf16(editor).is_some());

        assert!(ui.tree.set_focus_in(ui.root, next));
        assert!(
            cache
                .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 2, 0)
                .is_none()
        );
        assert_eq!(ui.tree.text_edit(next).unwrap().draft(), "second");
    }

    #[test]
    fn platform_ime_handoff_drains_the_retired_editor_before_enabling_the_next() {
        let platform = FakeWindow::default();
        let (mut ui, mut text, [first, next]) = editors();
        let mut cache = ImeCache::default();
        let mut settle = |cache: &mut ImeCache, ui: &HostedSurface| {
            cache.settle_target(
                Some((SURFACE, ui)),
                ui.tree.ime_query(ui.root, &mut text),
                platform.coordinates(1.0).mapping(),
                &platform,
            );
        };
        settle(&mut cache, &ui);
        assert!(matches!(
            platform.ime.borrow_mut().drain(..).next(),
            Some(ImeUpdate::Enable(_))
        ));
        assert_eq!(enable(&mut cache, &mut ui).occupant.node, first);

        assert!(ui.tree.set_focus_in(ui.root, next));
        assert!(cache.validate_target(Some((SURFACE, &mut ui)), |update| {
            platform.ime_update(update)
        }));
        settle(&mut cache, &ui);
        assert_eq!(*platform.ime.borrow(), [ImeUpdate::Disable]);
        assert!(
            cache
                .admit_event(SURFACE, &ui, &Ime::Commit("late".into()))
                .is_none()
        );
        assert!(cache.finish_event_batch());
        settle(&mut cache, &ui);
        assert!(matches!(
            platform.ime.borrow().as_slice(),
            [
                ImeUpdate::Disable,
                ImeUpdate::Enable(_),
                ImeUpdate::Surrounding { .. }
            ]
        ));
        assert_eq!(enable(&mut cache, &mut ui).occupant.node, next);
    }

    #[test]
    fn native_ime_rejects_passwords_including_after_switching_from_a_public_editor() {
        use fret_core::text::TextEditConfig;

        let (mut ui, mut text, [public, password]) = editors();
        ui.tree.set_text_input(
            password,
            Some(TextEditConfig::default().with(|config| {
                config.ime_purpose = ImePurpose::Password;
            })),
        );
        let mut cache = ImeCache::default();
        assert!(
            settle(&mut cache, &ui, &mut text)
                .iter()
                .any(|update| matches!(update, ImeUpdate::Enable(_)))
        );
        let _ = enable(&mut cache, &mut ui);
        let commit = Ime::Commit("native composition".into());
        let preedit = Ime::Preedit("native composition".into(), None);
        assert!(cache.admit_event(SURFACE, &ui, &commit).is_some());

        assert!(ui.tree.set_focus_in(ui.root, password));
        let revision = ui.tree.text_edit(password).unwrap().doc_revision();
        let mut updates = Vec::new();
        assert!(cache.validate_target(Some((SURFACE, &mut ui)), |update| {
            updates.push(update);
            true
        }));
        assert_eq!(updates, [ImeUpdate::Disable]);
        assert!(cache.finish_event_batch());
        let updates = settle(&mut cache, &ui, &mut text);
        assert!(
            !updates
                .iter()
                .any(|update| matches!(update, ImeUpdate::Enable(_)))
        );
        assert!(cache.target.is_none());
        for event in [&Ime::Enabled, &preedit, &commit, &Ime::Disabled, &commit] {
            assert!(cache.admit_event(SURFACE, &ui, event).is_none());
        }
        assert_eq!(ui.tree.focused(), Some(password));
        assert!(ui.tree.is_text_editing(password));
        assert_eq!(
            ui.tree.text_edit(password).unwrap().doc_revision(),
            revision
        );
        assert!(ui.tree.text_edit(password).unwrap().draft() == "second");
        assert!(ui.tree.marked_range_utf16(password).is_none());

        assert!(ui.tree.set_focus_in(ui.root, public));
        assert!(
            settle(&mut cache, &ui, &mut text)
                .iter()
                .any(|update| matches!(update, ImeUpdate::Enable(_)))
        );
        assert_eq!(enable(&mut cache, &mut ui).occupant.node, public);
    }

    #[test]
    fn standalone_native_ime_commit_is_bound_to_the_admitted_document() {
        let (mut ui, mut text, [editor, _]) = editors();
        let mut cache = ImeCache::default();
        settle(&mut cache, &ui, &mut text);
        enable(&mut cache, &mut ui);
        let commit = Ime::Commit("🐱".into());
        let admitted = cache.admit_event(SURFACE, &ui, &commit).unwrap();
        let ime_epoch = ui.tree.text_ime_epoch(editor);

        assert!(ui.tree.set_text_selection_utf16(editor, [0, 2]));
        assert_eq!(ui.tree.text_ime_epoch(editor), ime_epoch);
        let current = cache.stamp(SURFACE, &ui).unwrap();
        assert_eq!(current.occupant, admitted.occupant);
        assert_eq!(current.ime_session_epoch, admitted.ime_session_epoch);
        assert_ne!(current, admitted);

        assert_eq!(cache.admit_event(SURFACE, &ui, &commit), Some(current));
        assert!(surface_input(&mut ui, &ime_input(commit).unwrap(), |_| None).consumed);
        assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "🐱rst");
    }

    #[test]
    fn native_ime_commit_revalidates_after_preflush_and_interception() {
        use crate::session::{HostApp, frame_input, input::prepare_native_input};
        use fret_base::UiSurfaceRuntime;

        struct App {
            editor: NodeId,
            change_in_flush: bool,
            change_in_intercept: bool,
            intercepts: usize,
        }

        impl HostApp for App {
            fn flush_surface_mounts(
                &mut self,
                surface: SurfaceId,
                runtime: &mut UiSurfaceRuntime<'_>,
            ) -> Result<(), fret_data::BlueprintError> {
                if self.change_in_flush {
                    assert!(
                        runtime
                            .frame
                            .tree
                            .set_text_selection_utf16(self.editor, [0, 2])
                    );
                }
                runtime.flush(self.frame_mounts(surface))
            }

            fn intercept_input(
                &mut self,
                _: SurfaceId,
                ui: &mut HostedSurface,
                _: &InputEvent,
            ) -> bool {
                self.intercepts += 1;
                if self.change_in_intercept {
                    assert!(ui.tree.set_text_selection_utf16(self.editor, [0, 2]));
                }
                false
            }
        }

        for (change_in_flush, change_in_intercept) in [(true, false), (false, true), (false, false)]
        {
            let (mut ui, mut text, [editor, _]) = editors();
            let mut cache = ImeCache::default();
            settle(&mut cache, &ui, &mut text);
            enable(&mut cache, &mut ui);
            let ime = Ime::Commit("X".into());
            let stamp = cache.admit_event(SURFACE, &ui, &ime).unwrap();
            let sample = ime_input(ime).unwrap().into();
            let input = frame_input(
                ui.root,
                SurfaceCoordinates::new([240, 80], 1.0, 1.0).surface(),
                0.0,
            );
            let mut app = App {
                editor,
                change_in_flush,
                change_in_intercept,
                intercepts: 0,
            };
            let admitted = prepare_native_input(
                &mut ui,
                (SURFACE, Some(input)),
                &sample,
                &mut text,
                &mut app,
                |ui| cache.stamp(SURFACE, ui) == Some(stamp),
                |app, ui| app.intercept_input(SURFACE, ui, &sample.event),
            )
            .unwrap();
            assert_eq!(app.intercepts, usize::from(!change_in_flush));
            assert_eq!(
                admitted,
                (!change_in_flush && !change_in_intercept).then_some(false)
            );
            if admitted.is_some() {
                assert!(surface_input(&mut ui, &sample.event, |_| None).consumed);
                assert!(ui.tree.text_edit(editor).unwrap().draft().contains('X'));
            } else {
                assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "first");
                assert_eq!(
                    cache.stamp(SURFACE, &ui).unwrap().ime_session_epoch,
                    stamp.ime_session_epoch
                );
            }
        }
    }

    #[test]
    fn changing_editors_and_refocusing_retires_admitted_and_unstamped_commits() {
        let (mut ui, mut text, [first, second]) = editors();
        let mut cache = ImeCache::default();
        let late = Ime::Commit("late".into());
        let late_preedit = Ime::Preedit("late".into(), None);
        assert!(
            settle(&mut cache, &ui, &mut text)
                .iter()
                .any(|update| matches!(update, ImeUpdate::Enable(_)))
        );
        let initial = enable(&mut cache, &mut ui);
        assert_eq!(cache.admit_event(SURFACE, &ui, &late), Some(initial));

        for target in [second, first] {
            ui.tree.set_focus(Some(target));
            assert!(cache.admit_event(SURFACE, &ui, &late).is_none());
            let mut updates = Vec::new();
            assert!(cache.validate_target(Some((SURFACE, &mut ui)), |update| {
                updates.push(update);
                true
            }));
            assert_eq!(updates, [ImeUpdate::Disable]);
            assert!(settle(&mut cache, &ui, &mut text).is_empty());
            assert!(cache.admit_event(SURFACE, &ui, &Ime::Enabled).is_none());
            assert!(cache.admit_event(SURFACE, &ui, &late).is_none());

            assert!(cache.finish_event_batch());
            assert!(
                settle(&mut cache, &ui, &mut text)
                    .iter()
                    .any(|update| matches!(update, ImeUpdate::Enable(_)))
            );
            assert!(cache.admit_event(SURFACE, &ui, &late_preedit).is_none());
            assert!(cache.admit_event(SURFACE, &ui, &late).is_none());
            let stamp = enable(&mut cache, &mut ui);
            assert_eq!(stamp.occupant.node, target);
            assert_ne!(cache.stamp(SURFACE, &ui), Some(initial));
        }

        let reopened = cache.stamp(SURFACE, &ui).unwrap();
        assert_eq!(reopened.occupant, initial.occupant);
        assert!(reopened.ime_session_epoch > initial.ime_session_epoch);
        let fresh = Ime::Commit("fresh".into());
        assert_eq!(cache.admit_event(SURFACE, &ui, &fresh), Some(reopened));
        assert!(surface_input(&mut ui, &ime_input(fresh).unwrap(), |_| None).consumed);
        assert!(ui.tree.text_edit(first).unwrap().draft().contains("fresh"));
        assert_eq!(ui.tree.text_edit(second).unwrap().draft(), "second");
    }

    #[test]
    fn failed_disable_fences_old_events_until_retry_and_drain() {
        let (mut ui, mut text, [_, second]) = editors();
        let mut cache = ImeCache::default();
        settle(&mut cache, &ui, &mut text);
        enable(&mut cache, &mut ui);
        assert!(ui.tree.set_focus_in(ui.root, second));
        let mut attempts = 0;
        assert!(cache.validate_target(Some((SURFACE, &mut ui)), |update| {
            assert_eq!(update, ImeUpdate::Disable);
            attempts += 1;
            false
        }));
        assert!(!cache.finish_event_batch());
        assert!(settle(&mut cache, &ui, &mut text).is_empty());
        let late = Ime::Commit("retired".into());
        for event in [&Ime::Enabled, &late, &Ime::Disabled] {
            assert!(cache.admit_event(SURFACE, &ui, event).is_none());
        }
        assert!(cache.validate_target(Some((SURFACE, &mut ui)), |update| {
            assert_eq!(update, ImeUpdate::Disable);
            attempts += 1;
            true
        }));
        assert_eq!(attempts, 2);
        assert!(settle(&mut cache, &ui, &mut text).is_empty());
        assert!(cache.finish_event_batch());
        assert!(matches!(
            settle(&mut cache, &ui, &mut text).first(),
            Some(ImeUpdate::Enable(_))
        ));
        assert!(cache.admit_event(SURFACE, &ui, &late).is_none());
        assert_eq!(enable(&mut cache, &mut ui).occupant.node, second);
    }

    #[test]
    fn initial_enable_failure_wakes_an_idle_editor_and_blur_cancels_the_retry() {
        let (mut ui, mut text, [first, second]) = editors();
        ui.tree.set_reduced_motion(true);
        let platform = FakeWindow::default();
        let mapping = SurfaceCoordinates::new([240, 80], 1.0, 1.0).mapping();
        let mut cache = ImeCache::default();
        let mut retry = |cache: &mut ImeCache, ui: &HostedSurface| {
            cache.settle_target(
                Some((SURFACE, ui)),
                ui.tree.ime_query(ui.root, &mut text),
                mapping,
                &platform,
            );
        };
        platform.fail_ime_enable.set(true);
        retry(&mut cache, &ui);
        assert!(matches!(
            platform.ime.take().as_slice(),
            [ImeUpdate::Enable(_)]
        ));
        assert!(cache.admit_event(SURFACE, &ui, &Ime::Enabled).is_none());

        let due = cache.enable_retry_at.unwrap();
        assert_eq!(
            cache.enable_wake(due - Duration::from_millis(1), || unreachable!()),
            Some(due)
        );
        let mut redraw_requested = false;
        assert_eq!(
            cache.enable_wake(due, || redraw_requested = true),
            Some(due + PLATFORM_RETRY_DELAY)
        );
        assert!(redraw_requested);
        platform.fail_ime_enable.set(false);
        retry(&mut cache, &ui);
        assert!(matches!(
            platform.ime.take().first(),
            Some(ImeUpdate::Enable(_))
        ));
        assert_eq!(cache.enable_wake(due, || unreachable!()), None);
        assert_eq!(enable(&mut cache, &mut ui).occupant.node, first);

        assert!(cache.admit_event(SURFACE, &ui, &Ime::Disabled).is_some());
        platform.fail_ime_enable.set(true);
        retry(&mut cache, &ui);
        assert!(cache.enable_retry_at.is_some());
        assert!(cache.admit_event(SURFACE, &ui, &Ime::Enabled).is_some());
        assert_eq!(cache.enable_wake(due, || unreachable!()), None);

        assert!(ui.tree.set_focus_in(ui.root, second));
        assert!(cache.validate_target(Some((SURFACE, &mut ui)), |update| {
            platform.ime_update(update)
        }));
        assert!(cache.finish_event_batch());
        platform.fail_ime_enable.set(true);
        retry(&mut cache, &ui);
        assert!(cache.enable_retry_at.is_some());
        assert!(cache.validate_target(None, |_| unreachable!()));
        assert_eq!(cache.enable_wake(due, || unreachable!()), None);
        assert!(cache.admit_event(SURFACE, &ui, &Ime::Enabled).is_none());
    }

    #[test]
    fn recycled_editor_slot_rejects_its_previous_occupants_commit() {
        let (mut ui, mut text, [node, _]) = editors();
        let mut cache = ImeCache::default();
        settle(&mut cache, &ui, &mut text);
        let initial = enable(&mut cache, &mut ui);
        let late = Ime::Commit("retired".into());
        assert_eq!(cache.admit_event(SURFACE, &ui, &late), Some(initial));

        ui.tree.retire_occupant(node).unwrap();
        assert_eq!(ui.tree.focused(), Some(node));
        assert!(cache.admit_event(SURFACE, &ui, &late).is_none());
        let mut updates = Vec::new();
        assert!(cache.validate_target(Some((SURFACE, &mut ui)), |update| {
            updates.push(update);
            true
        }));
        assert_eq!(updates, [ImeUpdate::Disable]);

        assert!(cache.finish_event_batch());
        ui.tree.set_text_editing(node, true);
        settle(&mut cache, &ui, &mut text);
        assert!(cache.admit_event(SURFACE, &ui, &late).is_none());
        assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "first");

        let current = enable(&mut cache, &mut ui);
        assert_eq!(current.occupant.node, initial.occupant.node);
        assert_ne!(current.occupant.epoch, initial.occupant.epoch);
        assert!(current.ime_session_epoch > initial.ime_session_epoch);
        assert_ne!(cache.stamp(SURFACE, &ui), Some(initial));
        let fresh = Ime::Commit("replacement".into());
        assert_eq!(cache.admit_event(SURFACE, &ui, &fresh), Some(current));
        assert!(surface_input(&mut ui, &ime_input(fresh).unwrap(), |_| None).consumed);
        assert!(
            ui.tree
                .text_edit(node)
                .unwrap()
                .draft()
                .contains("replacement")
        );
    }
    #[test]
    fn ime_chaos_replay_same_node_replacement_retires_native_owner_and_discard() {
        use crate::TextSurfaceHostBridge;
        use fret_core::text::{TextInputProjection, TextInputRequest, TextInputTarget};
        use fret_editor::EditorView;
        let mut tree = UiTree::new();
        let node = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
        );
        tree.set_focus(Some(node));
        let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), node);
        let mut bridge = TextSurfaceHostBridge::new(node);
        bridge.mount(&mut ui.tree);
        let mut text = TextLayoutCache::new();
        text.register_font_bytes(ttf_noto_sans::REGULAR);
        let mut cache = ImeCache::default();
        let platform = FakeWindow::default();
        let mapping = SurfaceCoordinates::new([400, 180], 1., 1.).mapping();
        let mut previous = None;
        for (target_id, generation) in [(1, 1), (2, 1), (2, 2)] {
            let mut view = EditorView::from_text("ab");
            view.set_focused(true, 0);
            view.attach_input(TextTargetStamp::new(
                target_id,
                generation,
                ui.tree.seat_stamp(SeatId::PRIMARY),
            ));
            bridge.sync_focus(&mut ui.tree, node, &mut view);
            let bounds = fret_render::Rect::new(0., 0., 400., 180.);
            view.prepare_frame(bounds, &mut text);
            let TextInputProjection::Public(p) = view.input_projection() else {
                unreachable!()
            };
            let stamp = p.stamp();
            view.apply_input(TextInputRequest::SetMarkedText {
                expected_target: stamp.target,
                expected_content: stamp.content,
                expected_composition: stamp.composition,
                text: "ni".into(),
                replace_range_utf16: None,
                relative_selection_utf16: [2; 2],
                clauses: vec![],
            })
            .unwrap();
            view.prepare_frame(bounds, &mut text);
            bridge.invalidate_geometry();
            bridge.sync_ime(&mut ui, &mut view, (0., 0.));
            assert_eq!(view.active_preedit().unwrap().text, "ni");
            if let Some(old) = previous {
                assert!(
                    cache
                        .admit_event(SURFACE, &ui, &Ime::Commit("late".into()))
                        .is_none()
                );
                assert!(cache.validate_target(Some((SURFACE, &mut ui)), |update| {
                    platform.ime_update(update)
                }));
                assert!(cache.stamp(SURFACE, &ui).is_none());
                assert!(cache.finish_event_batch());
                assert_ne!(cache.ime_session_epoch, old);
                bridge.sync_ime(&mut ui, &mut view, (0., 0.));
                assert!(view.active_preedit().is_some());
            }
            cache.settle_target(
                Some((SURFACE, &ui)),
                ime_query_for(&ui, &mut text),
                mapping,
                &platform,
            );
            assert!(
                cache
                    .admit_event(SURFACE, &ui, &Ime::Commit("late".into()))
                    .is_none()
            );
            let current = cache.admit_event(SURFACE, &ui, &Ime::Enabled).unwrap();
            previous = Some(current.ime_session_epoch);
            cache.discard_retired_preedit(&mut ui);
        }
    }

    #[test]
    fn custom_editor_ime_target_admits_cjk_composition_commit_cancel_and_focus_handoff() {
        use crate::session::ImePublication;
        use fret_render::Rect;

        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let slot = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
            )
            .unwrap();
        let other = tree
            .spawn_child(
                root,
                NodeKind::Text("other".into()),
                NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
            )
            .unwrap();
        tree.set_text_input(other, Some(Default::default()));
        tree.set_focus(Some(slot));
        let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let mut text = TextLayoutCache::new();
        assert!(text.register_font_bytes(ttf_noto_sans::REGULAR) > 0);
        ui.layout(
            SurfaceCoordinates::new([320, 120], 1.0, 1.0).surface(),
            &mut text,
        )
        .unwrap();

        let anchor = Rect::new(24.0, 42.0, 2.0, 18.0);
        let mut source = TextInputStamp::default();
        source.target.seat = ui.tree.seat_stamp(SeatId::PRIMARY);
        source.content.doc_rev = 1;
        let mut publication = ImePublication::fixture(slot, source, 0, "let x = 1;", [4; 2]);
        publication.projection = publication.projection.with_geometry(anchor, None, false);
        ui.set_custom_ime(Some(publication));

        let mut cache = ImeCache::default();
        let platform = FakeWindow::default();
        let mapping = SurfaceCoordinates::new([320, 120], 1.0, 1.0).mapping();
        cache.settle_target(
            Some((SURFACE, &ui)),
            ime_query_for(&ui, &mut text),
            mapping,
            &platform,
        );
        let updates = platform.ime.take();
        assert!(updates.contains(&ImeUpdate::Enable([24.0, 42.0, 2.0, 18.0])));
        assert!(updates.contains(&ImeUpdate::Surrounding {
            text: "let x = 1;".into(),
            cursor: 4,
            anchor: 4,
        }));

        let stamp = cache.admit_event(SURFACE, &ui, &Ime::Enabled).unwrap();
        assert_eq!(stamp.occupant.node, slot);
        assert_eq!(
            cache.admit_event(SURFACE, &ui, &Ime::Preedit("nihao".into(), Some((0, 5)))),
            Some(stamp)
        );
        // Layout refreshes update geometry credentials without retiring edit ownership.
        source.geometry.layout_gen += 1;
        let refreshed = ImePublication::fixture(slot, source, 0, "let x = 1;", [4; 2]);
        ui.set_custom_ime(Some(refreshed));
        assert_eq!(cache.stamp(SURFACE, &ui), Some(stamp));
        assert_eq!(stamp.publication(&ui).unwrap().input_stamp(), source);
        // Simulate active composition moving candidate rect.
        let comp_rect = Rect::new(24.0, 42.0, 48.0, 18.0);
        source.composition.composition_gen += 1;
        source.content.window_rev += 1;
        let mut publication = ImePublication::fixture(slot, source, 0, "let nihao x = 1;", [4, 9]);
        publication.projection = publication
            .projection
            .with_geometry(anchor, Some(comp_rect), false)
            .with_marked(fret_core::text::MarkedRange::new(
                Utf16Range::new(4, 9),
                vec![],
            ))
            .unwrap();
        ui.set_custom_ime(Some(publication));
        #[cfg(target_os = "linux")]
        {
            cache
                .linux_input(stamp, Ime::Preedit("nihao".into(), Some((0, 5))))
                .unwrap();
            assert!(cache.accept_linux_revision(stamp, &ui));
        }
        let stamp = cache.stamp(SURFACE, &ui).unwrap();
        cache.settle_target(
            Some((SURFACE, &ui)),
            ime_query_for(&ui, &mut text),
            mapping,
            &platform,
        );
        assert_eq!(
            platform.ime.take(),
            [
                ImeUpdate::CursorArea([24.0, 42.0, 48.0, 18.0]),
                // Wayland keeps the committed excerpt until the mark settles.
                #[cfg(not(target_os = "linux"))]
                ImeUpdate::Surrounding {
                    text: String::new(),
                    cursor: 0,
                    anchor: 0,
                },
            ]
        );
        assert_eq!(
            cache.admit_event(SURFACE, &ui, &Ime::Commit("你好".into())),
            Some(stamp)
        );

        // Moving focus to a standard TextInput retires the custom IME target and discards preedit.
        ui.tree.set_focus(Some(other));
        assert!(cache.validate_target(Some((SURFACE, &mut ui)), |update| {
            platform.ime_update(update)
        }));
        assert!(ui.discard_requested(slot, source.target, 1).is_some());
        assert_eq!(platform.ime.take(), [ImeUpdate::Disable]);
        assert!(
            cache
                .admit_event(SURFACE, &ui, &Ime::Commit("stale".into()))
                .is_none()
        );
    }
}

#[cfg(test)]
#[path = "test_support/native_text.rs"]
mod native_text;

#[cfg(all(test, feature = "backend-cpu"))]
impl NativeWindow {
    /// Negotiate surrounding text independent of the desktop's actual transport.
    pub(in crate::session) fn publish_test_ime(
        &mut self,
        surface: SurfaceId,
        ui: &HostedSurface,
        text: &mut TextLayoutCache,
    ) -> Option<ImeSessionStamp> {
        let platform = super::window_seam::tests::FakeWindow::default();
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
